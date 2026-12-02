//! Fingerprints the shader translator, so that cached translations
//! (`src/shader_cache.rs`) last until the translator itself changes and not
//! only until the next build of anything.

use std::path::{Path, PathBuf};
use std::{env,fs,process::Command};

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}

// This is Mangrove's own tiny post-pass. Only the build host needs DXC;
// the renderer never runs an external compiler or changes the game's cache.
fn native_finish_shader(here: &Path) {
    const SOURCE: &str = "src/native_sr_finish.hlsl";
    println!("cargo:rerun-if-changed={SOURCE}");
    println!("cargo:rerun-if-env-changed=VICTORY_PC_DXC");
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let ps = output.join("native_sr_finish.ps.dxil");
    let rs = output.join("native_sr_finish.rsig");
    // Only opt-in builds invoke a host compiler. An explicitly configured
    // compiler that fails is a build error; ordinary builds emit empty markers.
    let finish_disabled = || {
        fs::write(&ps, []).expect("empty native finish shader marker");
        fs::write(&rs, []).expect("empty native finish root marker");
    };
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        finish_disabled();
        return;
    }
    let Some(dxc) = env::var_os("VICTORY_PC_DXC").map(PathBuf::from) else {
        finish_disabled();
        return;
    };
    assert!(dxc.is_absolute() && dxc.is_file(), "invalid VICTORY_PC_DXC path: {}", dxc.display());
    println!("cargo:rerun-if-changed={}",dxc.display());
    let status = Command::new(&dxc)
        .args(["-nologo","-T","ps_6_0","-E","ps","-Fo"])
        .arg(&ps).arg("-Frs").arg(&rs).arg(here.join(SOURCE))
        .status().expect("run PC DXC for the native SR finish");
    assert!(status.success(), "PC DXC rejected the native SR finish ps_6_0 shader");
    assert!(fs::metadata(&ps).is_ok_and(|x| x.len()>=64) && fs::metadata(&rs).is_ok_and(|x|x.len()>=32),
            "PC DXC did not produce the authored PS and its root signature");
}

fn main() {
    let here = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    native_finish_shader(&here);
    let crates = here.join("..");
    let root = crates.join("..");
    // The translator, what it is built from, and the form entries are kept in.
    let mut all = vec![
        crates.join("victory-shader/Cargo.toml"),
        here.join("src/shader_cache.rs"),
        root.join("Cargo.lock"),
        root.join("rust-toolchain.toml"),
    ];
    let source = crates.join("victory-shader/src");
    println!("cargo:rerun-if-changed={}", source.display());
    files(&source, &mut all);
    all.sort();
    let mut hash = blake3::Hasher::new();
    for path in &all {
        println!("cargo:rerun-if-changed={}", path.display());
        // Names and line endings as they are in every checkout.
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let bytes: Vec<u8> = std::fs::read(path).unwrap_or_default().into_iter().filter(|&b| b != 13).collect();
        hash.update(name.as_bytes());
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(&bytes);
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-env=VICTORY_TRANSLATOR={}", hash.finalize().to_hex());
}
