//! Which Direct3D 12 runtime this process runs on, said once when the host
//! device is made: the `D3D12Core.dll` loaded (Windows' own in System32, or
//! Microsoft's newer one from `D3D12\` beside victory.exe), its file version,
//! the Agility SDK version the program asked for (its `D3D12SDKVersion`
//! export, apps/victory/src/d3d12_runtime.rs) and whether the runtime beside
//! the program is there.

use std::path::{Path, PathBuf};

use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW, GetProcAddress};

/// The line, after the device was made or refused (a refused one loaded no
/// runtime: `core=none`).
pub(crate) fn log() {
    let core = loaded_core();
    let core_version = core.as_deref().and_then(file_version_of).map_or_else(|| "unknown".to_owned(), dotted);
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("D3D12").join("D3D12Core.dll")))
        .filter(|p| p.is_file());
    let beside = match beside {
        None => "absent".to_owned(),
        Some(p) => file_version_of(&p).map_or_else(|| "unreadable".to_owned(), dotted),
    };
    // Under the host's target, which every launcher's VICTORY_LOG has on.
    tracing::info!(
        target: "victory_gpu::host",
        core = %core.as_deref().map_or_else(|| "none".to_owned(), |p| p.display().to_string()),
        core_version = %core_version,
        sdk_asked = %asked().map_or_else(|| "none".to_owned(), |v| v.to_string()),
        beside = %beside,
        "d3d12 runtime"
    );
}

/// The file of the loaded `D3D12Core.dll`; `None` before Direct3D 12 made a
/// device.
fn loaded_core() -> Option<PathBuf> {
    let name: Vec<u16> = "D3D12Core.dll".encode_utf16().chain([0]).collect();
    // SAFETY: a NUL-terminated module name; the file name goes into a buffer
    // of the size given.
    unsafe {
        let module = GetModuleHandleW(name.as_ptr());
        if module.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let len = GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) as usize;
        (len > 0 && len < buf.len()).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..len])))
    }
}

/// The `D3D12SDKVersion` this program exports; `None` for a program without
/// it (the tests).
fn asked() -> Option<u32> {
    // SAFETY: this program's own module; a NUL-terminated name. The export
    // is a 4-byte value (an AtomicU32 in victory.exe) that lives as long as
    // the program; read once, as Windows does.
    unsafe {
        let exe = GetModuleHandleW(std::ptr::null());
        let at = GetProcAddress(exe, c"D3D12SDKVersion".as_ptr().cast())?;
        Some(std::ptr::read_volatile(at as *const u32))
    }
}

/// A file's version (VS_FIXEDFILEINFO's file version) from its bytes.
fn file_version_of(path: &Path) -> Option<[u16; 4]> {
    file_version(&std::fs::read(path).ok()?)
}

/// The file version of a PE image's version resource: the first
/// VS_FIXEDFILEINFO (signature 0xFEEF04BD, structure version 1.0).
fn file_version(image: &[u8]) -> Option<[u16; 4]> {
    let signature = 0xFEEF_04BD_u32.to_le_bytes();
    let mut from = 0;
    while let Some(found) = image[from..].windows(4).position(|w| w == signature) {
        let at = from + found;
        let word = |o: usize| Some(u32::from_le_bytes(image.get(at + o..at + o + 4)?.try_into().ok()?));
        if word(4) == Some(0x0001_0000) {
            let (most, least) = (word(8)?, word(12)?);
            return Some([(most >> 16) as u16, most as u16, (least >> 16) as u16, least as u16]);
        }
        from = at + 4;
    }
    None
}

fn dotted(v: [u16; 4]) -> String {
    format!("{}.{}.{}.{}", v[0], v[1], v[2], v[3])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_version_is_read_from_the_fixed_file_info() {
        let mut image = vec![0u8; 64];
        // A stray signature without the structure version is skipped.
        image[4..8].copy_from_slice(&0xFEEF_04BD_u32.to_le_bytes());
        image[20..24].copy_from_slice(&0xFEEF_04BD_u32.to_le_bytes());
        image[24..28].copy_from_slice(&0x0001_0000_u32.to_le_bytes());
        image[28..32].copy_from_slice(&((1u32 << 16) | 614).to_le_bytes());
        image[32..36].copy_from_slice(&(1u32 << 16).to_le_bytes());
        assert_eq!(file_version(&image), Some([1, 614, 1, 0]));
        assert_eq!(dotted([1, 614, 1, 0]), "1.614.1.0");
        assert_eq!(file_version(&image[..30]), None);
        assert_eq!(file_version(b"no version here"), None);
    }

    #[test]
    fn windows_own_runtime_has_a_windows_file_version() {
        let system = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_default();
        let core = system.join("System32").join("D3D12Core.dll");
        if core.is_file() {
            let v = file_version_of(&core).expect("a version resource");
            assert_eq!(v[0], 10, "{v:?}");
        }
    }

    #[test]
    fn a_test_program_asks_for_no_version() {
        assert_eq!(asked(), None);
    }
}
