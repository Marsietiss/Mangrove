//! Embeds the window's application manifest (common controls v6, system DPI
//! awareness, asInvoker) and the app icon. Both are made here into OUT_DIR:
//! the repository policy allows no `.manifest` or image files. The icon is
//! drawn by `src/art.rs` (the same code that draws the mark in the window) at
//! 16, 24, 32, 48 and 256 pixels, packed into a compiled resource file
//! (`.res`, written byte by byte below) that the linker takes as an input.

#[allow(dead_code)]
#[path = "src/art.rs"]
mod art;
#[allow(dead_code)]
#[path = "src/png.rs"]
mod png;

use std::{env, fs, path::PathBuf};

/// Icon sizes in the exe; 256 is stored as PNG (as Windows expects).
const ICON_SIZES: [usize; 5] = [16, 24, 32, 48, 256];

/// One icon image as stored in an .ico / RT_ICON: a 32-bit DIB (BGRA rows
/// bottom to top, then the 1-bit AND mask), or PNG for 256.
fn icon_image(size: usize) -> Vec<u8> {
    let rgba = art::mark(size);
    if size >= 256 {
        return png::rgba(size as u32, size as u32, &rgba);
    }
    let mask_row = size.div_ceil(32) * 4;
    let mut b = Vec::new();
    for v in [40u32, size as u32, 2 * size as u32] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&32u16.to_le_bytes());
    let image = (size * size * 4 + mask_row * size) as u32;
    for v in [0u32, image, 0, 0, 0, 0] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    for y in (0..size).rev() {
        for x in 0..size {
            let o = (y * size + x) * 4;
            b.extend_from_slice(&[rgba[o + 2], rgba[o + 1], rgba[o], rgba[o + 3]]);
        }
    }
    for y in (0..size).rev() {
        let mut row = vec![0u8; mask_row];
        for x in 0..size {
            if rgba[(y * size + x) * 4 + 3] == 0 {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        b.extend_from_slice(&row);
    }
    b
}

/// One resource entry with numeric type and name (header 32 bytes).
fn res_entry(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&name.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // data version
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&0x0409u16.to_le_bytes()); // language
    out.extend_from_slice(&0u32.to_le_bytes()); // version
    out.extend_from_slice(&0u32.to_le_bytes()); // characteristics
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

/// The icon as a `.res` (group 1 = the exe's icon) and as an `.ico` file.
fn icon_files() -> (Vec<u8>, Vec<u8>) {
    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;
    let images: Vec<Vec<u8>> = ICON_SIZES.iter().map(|&s| icon_image(s)).collect();
    let dir_entry = |out: &mut Vec<u8>, size: usize, len: usize| {
        let b = if size >= 256 { 0 } else { size as u8 };
        out.extend_from_slice(&[b, b, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(len as u32).to_le_bytes());
    };
    let count = (images.len() as u16).to_le_bytes();
    // .res: the empty first entry, each RT_ICON, then the group.
    let mut res = vec![0u8; 0];
    res.extend_from_slice(&0u32.to_le_bytes());
    res.extend_from_slice(&32u32.to_le_bytes());
    res.extend_from_slice(&[0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0]);
    res.extend_from_slice(&[0u8; 16]);
    let mut group = vec![0, 0, 1, 0, count[0], count[1]];
    for (i, (img, &size)) in images.iter().zip(ICON_SIZES.iter()).enumerate() {
        res_entry(&mut res, RT_ICON, i as u16 + 1, 0x1010, img);
        dir_entry(&mut group, size, img.len());
        group.extend_from_slice(&(i as u16 + 1).to_le_bytes());
    }
    res_entry(&mut res, RT_GROUP_ICON, 1, 0x1030, &group);
    // .ico: the same images behind a file directory.
    let mut ico = vec![0, 0, 1, 0, count[0], count[1]];
    let mut offset = 6 + 16 * images.len();
    for (img, &size) in images.iter().zip(ICON_SIZES.iter()) {
        dir_entry(&mut ico, size, img.len());
        ico.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += img.len();
    }
    for img in &images {
        ico.extend_from_slice(img);
    }
    (res, ico)
}

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="Mangrove.Launcher" version="1.0.0.0" processorArchitecture="amd64"/>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true</dpiAware>
    </windowsSettings>
  </application>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/art.rs");
    println!("cargo:rerun-if-changed=src/png.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    let dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let (res, ico) = icon_files();
    let res_path = dir.join("mangrove-icon.res");
    fs::write(&res_path, res).expect("write icon resource");
    // The .ico itself, for looking at; not linked.
    fs::write(dir.join("mangrove.ico"), ico).expect("write icon file");
    println!("cargo:rustc-link-arg-bins={}", res_path.display());
    let out = dir.join("mangrove.manifest");
    fs::write(&out, MANIFEST).expect("write manifest");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", out.display());
    println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:NO");
    // Only the file name of the debug-info file goes into the exe, not the
    // build folder (which may sit under the user's profile).
    println!("cargo:rustc-link-arg-bins=/PDBALTPATH:%_PDB%");
}
