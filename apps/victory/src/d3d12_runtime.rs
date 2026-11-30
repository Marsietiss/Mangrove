//! Microsoft's newer Direct3D 12 runtime (`D3D12\D3D12Core.dll` beside
//! victory.exe, from the NuGet package Microsoft.Direct3D.D3D12; the release
//! fetches it, the repository never holds it).
//!
//! Windows' own runtime on Windows 11 23H2 and older offers no GPU upload
//! heaps (`host capabilities ... upload_heaps=false`), so
//! `VICTORY_WINDOWS_BAR_MB` and `VICTORY_SEND_BAR` cannot work there. Windows
//! reads two values this program exports, `D3D12SDKVersion` and
//! `D3D12SDKPath` (build.rs has the linker export them), and loads the
//! `D3D12Core.dll` under that path when the version asked for is newer than
//! its own. After trustno1-coder/VIctory-NVIDIA 0f0ada190 and e69e39c55 and
//! gurvancampion/VIctory-NVIDIA 7ef182e7d, re-implemented.
//!
//! What [`choose`] asks for (MEASURED on Windows 11 build 26200, whose own
//! runtime is 616, with a probe that sets the value at run time before
//! `d3d12.dll` is loaded: any version up to 616 gave Windows' own
//! `D3D12Core.dll`, the runtime's SDK version 616 and the same answers to
//! every feature query as a program without the exports; 618 without the
//! folder refused the device, 0x887E0003; 618 with a 1.618 runtime in the
//! folder loaded that one):
//! - the folder's runtime is newer than Windows' own: its version, so Windows
//!   loads it;
//! - otherwise (no folder, an older or the same runtime there, or an
//!   unreadable file): Windows' own version, so Windows keeps its own, as
//!   without the exports.
//!
//! Windows reads `D3D12SDKVersion` when `d3d12.dll` is loaded, so build.rs
//! delay-loads it: the first Direct3D 12 call, after [`choose`] ran first in
//! `main`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// The Agility SDK version this program asks Windows for. The value before
/// [`choose`] is never read (d3d12.dll is delay-loaded); 4, the first SDK
/// version, is at most every runtime's own, so it would keep Windows' own.
/// (An atomic: the same bytes as a `u32`, in memory that can be written.)
#[unsafe(no_mangle)]
#[used]
#[allow(non_upper_case_globals)]
pub static D3D12SDKVersion: AtomicU32 = AtomicU32::new(4);

/// `D3D12SDKPath`'s value: a pointer to a C string.
#[repr(transparent)]
pub struct SdkPath(*const std::ffi::c_char);
// SAFETY: it points at a string literal, never written.
unsafe impl Sync for SdkPath {}

/// Where the newer `D3D12Core.dll` is, from victory.exe's folder.
#[unsafe(no_mangle)]
#[used]
#[allow(non_upper_case_globals)]
pub static D3D12SDKPath: SdkPath = SdkPath(c".\\D3D12\\".as_ptr());

/// Sets [`D3D12SDKVersion`] from the runtime beside this program and
/// Windows' own. First thing in `main`, before any Direct3D 12 call.
pub(crate) fn choose() {
    let system = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("System32")
        .join("D3D12Core.dll");
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("D3D12").join("D3D12Core.dll")));
    let version = pick(sdk_version_of(&system), beside.as_deref().and_then(sdk_version_of));
    D3D12SDKVersion.store(version, Relaxed);
}

/// The version to ask for: the runtime beside this program where it is
/// newer than Windows' own (or Windows' own cannot be read), else Windows'
/// own; 4 where neither can be read (Windows before 10 2004 reads no
/// version; on any other, 4 keeps its own).
fn pick(system: Option<u32>, beside: Option<u32>) -> u32 {
    match (system, beside) {
        (Some(own), Some(ours)) if ours > own => ours,
        (Some(own), _) => own,
        (None, Some(ours)) => ours,
        (None, None) => 4,
    }
}

/// The `D3D12SDKVersion` a `D3D12Core.dll` exports (Windows' own says its
/// version too: 616 on Windows 11 build 26200); `None` where the file is
/// missing or is not one.
fn sdk_version_of(path: &Path) -> Option<u32> {
    exported_u32(&std::fs::read(path).ok()?, b"D3D12SDKVersion").filter(|&v| v > 0)
}

/// The `u32` a PE32+ image's named data export holds, read from the file.
fn exported_u32(image: &[u8], name: &[u8]) -> Option<u32> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(image.get(at..at.checked_add(2)?)?.try_into().ok()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(image.get(at..at.checked_add(4)?)?.try_into().ok()?));
    let pe = u32_at(0x3c)? as usize;
    if image.get(pe..pe.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    let sections = usize::from(u16_at(pe + 6)?);
    let optional = pe + 24;
    // PE32+ only; its export directory is the first data directory, at 112.
    if u16_at(optional)? != 0x20b {
        return None;
    }
    let table = optional + usize::from(u16_at(pe + 20)?);
    // A virtual address to a file offset, through the section that holds it.
    let file_offset = |rva: u32| -> Option<usize> {
        (0..sections).find_map(|i| {
            let s = table + i * 40;
            let (virtual_size, va, raw_size, raw) = (u32_at(s + 8)?, u32_at(s + 12)?, u32_at(s + 16)?, u32_at(s + 20)?);
            let end = va.checked_add(virtual_size.max(raw_size))?;
            (va <= rva && rva < end).then(|| (rva - va) as usize + raw as usize)
        })
    };
    let exports = file_offset(u32_at(optional + 112)?)?;
    let names = u32_at(exports + 24)? as usize;
    let functions = file_offset(u32_at(exports + 28)?)?;
    let name_table = file_offset(u32_at(exports + 32)?)?;
    let ordinals = file_offset(u32_at(exports + 36)?)?;
    (0..names).find_map(|i| {
        let at = file_offset(u32_at(name_table + 4 * i)?)?;
        if image.get(at..at.checked_add(name.len())?)? != name || image.get(at + name.len()) != Some(&0) {
            return None;
        }
        let ordinal = usize::from(u16_at(ordinals + 2 * i)?);
        u32_at(file_offset(u32_at(functions + 4 * ordinal)?)?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newer_runtime_is_asked_for_only_where_it_is_newer() {
        // Windows 11 23H2-like (own older than ours): ours.
        assert_eq!(pick(Some(610), Some(614)), 614);
        // Windows 11 build 26200 (own 616): its own, as without the folder.
        assert_eq!(pick(Some(616), Some(614)), 616);
        assert_eq!(pick(Some(614), Some(614)), 614);
        // No folder: Windows' own.
        assert_eq!(pick(Some(610), None), 610);
        assert_eq!(pick(Some(616), None), 616);
        // Windows' own unreadable: ours where there, else the first version.
        assert_eq!(pick(None, Some(614)), 614);
        assert_eq!(pick(None, None), 4);
    }

    #[test]
    fn a_file_that_is_no_pe_image_has_no_version() {
        assert_eq!(exported_u32(b"", b"D3D12SDKVersion"), None);
        assert_eq!(exported_u32(&[0u8; 512], b"D3D12SDKVersion"), None);
        let mut short = vec![0u8; 0x40];
        short[0x3c..0x40].copy_from_slice(&0xffff_fff0u32.to_le_bytes());
        assert_eq!(exported_u32(&short, b"D3D12SDKVersion"), None);
    }

    /// A PE32+ image with one data export, `D3D12SDKVersion` = `value`, laid
    /// out by hand: headers at 0, one section at file offset 0x200 mapped at
    /// 0x1000.
    fn image_exporting(value: u32) -> Vec<u8> {
        let mut f = vec![0u8; 0x400];
        let put32 = |f: &mut Vec<u8>, at: usize, v: u32| f[at..at + 4].copy_from_slice(&v.to_le_bytes());
        let put16 = |f: &mut Vec<u8>, at: usize, v: u16| f[at..at + 2].copy_from_slice(&v.to_le_bytes());
        put32(&mut f, 0x3c, 0x80);
        f[0x80..0x84].copy_from_slice(b"PE\0\0");
        put16(&mut f, 0x80 + 6, 1); // one section
        put16(&mut f, 0x80 + 20, 240); // size of the optional header
        let optional = 0x80 + 24;
        put16(&mut f, optional, 0x20b);
        put32(&mut f, optional + 112, 0x1000); // export directory
        let section = optional + 240;
        put32(&mut f, section + 8, 0x200);
        put32(&mut f, section + 12, 0x1000);
        put32(&mut f, section + 16, 0x200);
        put32(&mut f, section + 20, 0x200);
        // Export directory at 0x1000 (file 0x200): one name.
        let dir = 0x200;
        put32(&mut f, dir + 24, 1); // NumberOfNames
        put32(&mut f, dir + 28, 0x1040); // AddressOfFunctions
        put32(&mut f, dir + 32, 0x1050); // AddressOfNames
        put32(&mut f, dir + 36, 0x1060); // AddressOfNameOrdinals
        put32(&mut f, 0x240, 0x1100); // function 0 -> the value
        put32(&mut f, 0x250, 0x1080); // name 0
        put16(&mut f, 0x260, 0);
        f[0x280..0x280 + 16].copy_from_slice(b"D3D12SDKVersion\0");
        put32(&mut f, 0x300, value);
        f
    }

    #[test]
    fn the_exported_version_is_read() {
        assert_eq!(exported_u32(&image_exporting(614), b"D3D12SDKVersion"), Some(614));
        assert_eq!(exported_u32(&image_exporting(614), b"D3D12SDKPath"), None);
        // A name that only starts the same is another export.
        assert_eq!(exported_u32(&image_exporting(614), b"D3D12SDKVersio"), None);
    }

    #[test]
    fn windows_own_runtime_says_its_version() {
        // Only where Windows has one (10 2004 and later).
        let system = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_default();
        let core = system.join("System32").join("D3D12Core.dll");
        if core.is_file() {
            let v = sdk_version_of(&core).expect("Windows' own D3D12Core.dll exports its version");
            assert!((4..2000).contains(&v), "{v}");
        }
    }
}
