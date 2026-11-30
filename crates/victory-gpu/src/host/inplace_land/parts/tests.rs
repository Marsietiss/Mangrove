//! The part cache on the software adapter: scattered pages, the budget, a
//! section gone with a part open, the cut at a section's end. Sections and
//! views of the test's own; nothing is written through a part.

use std::sync::atomic::Ordering::Relaxed;

use windows::core::Interface;
use windows_sys::Win32::System::Memory as mem;

use super::super::rig::Rig;
use super::*;

const K64: usize = 64 << 10;

/// A section of `bytes` (made reserved or committed) and our view of all of
/// it, as `crate::inplace::beside` maps it: handle, view.
fn section(bytes: usize, committed: bool) -> (usize, usize) {
    let invalid = windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    let kind = if committed { mem::SEC_COMMIT } else { mem::SEC_RESERVE };
    // SAFETY: a section and a view of the test's own.
    unsafe {
        let handle = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | kind, 0, bytes as u32, std::ptr::null());
        assert!(!handle.is_null());
        let view = mem::MapViewOfFile(handle, mem::FILE_MAP_WRITE, 0, 0, bytes);
        assert!(!view.Value.is_null());
        (handle as usize, view.Value as usize)
    }
}

fn unmap(view: usize) -> Result<(), u32> {
    // SAFETY: a view of the test's own (or none: the call says so).
    let done = unsafe { mem::UnmapViewOfFile(mem::MEMORY_MAPPED_VIEW_ADDRESS { Value: view as *mut _ }) } != 0;
    if done { Ok(()) } else { Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32) }
}

fn close(handle: usize) {
    // SAFETY: the test's own handle.
    unsafe { windows_sys::Win32::Foundation::CloseHandle(handle as _) };
}

fn page(handle: usize, base: usize, bytes: usize, at: usize) -> PageAt {
    PageAt { section: handle, offset: at as u64, base, section_bytes: bytes as u64 }
}

fn gauges() -> [u64; 3] {
    PARTS_OPEN.each_ref().map(|n| n.load(Relaxed))
}

fn rig() -> Option<Rig> {
    let rig = Rig::new()?;
    if rig.device.cast::<ID3D12Device13>().is_err() {
        eprintln!("SKIPPED: no ID3D12Device13: parts cannot be opened");
        return None;
    }
    Some(rig)
}

/// A reserved section (as the title's page pool is made) with pages 0, 1
/// and 5 committed in its first 2 MiB and all of its second: the first 2 MiB
/// part is refused (a page in it was never committed), so each page is
/// opened alone, and a page never committed is refused; the second opens
/// whole. Pages already open are found, the refusals are not asked again,
/// and the section's bytes are as they were.
#[test]
fn warp_scattered_pages_open_alone_where_two_mib_are_refused() {
    let Some(rig) = rig() else { return };
    const BYTES: usize = 4 << 20;
    let (handle, base) = section(BYTES, false);
    for k in [0usize, 1, 5].into_iter().chain(32..64) {
        // SAFETY: pages of the test's own view of its section.
        let done = unsafe { mem::VirtualAlloc((base + k * K64) as *const _, K64, mem::MEM_COMMIT, mem::PAGE_READWRITE) };
        assert!(!done.is_null(), "page {k} committed");
        // SAFETY: just committed.
        unsafe { std::ptr::write_bytes((base + k * K64) as *mut u8, k as u8 ^ 0x5a, K64) };
    }
    let before = gauges();
    let mut parts = Parts::default();
    let mut opens = 16;
    let all = |_: u64| true;
    let at = |k: usize| page(handle, base, BYTES, k * K64);
    assert_eq!(parts.get(&rig.device, at(0), &mut opens, &all), Got::Opened, "page 0, alone");
    assert!(parts.refused.contains(&(handle, 0, true)), "its 2 MiB part was refused");
    assert_eq!(parts.get(&rig.device, at(1), &mut opens, &all), Got::Opened, "page 1, alone (2 MiB not asked again)");
    assert_eq!(parts.get(&rig.device, at(3), &mut opens, &all), Got::Refused, "page 3 was never committed");
    assert_eq!(parts.get(&rig.device, at(5), &mut opens, &all), Got::Opened);
    assert_eq!(parts.get(&rig.device, at(0), &mut opens, &all), Got::Open, "found");
    assert_eq!(parts.get(&rig.device, at(40), &mut opens, &all), Got::Opened, "the second 2 MiB, whole");
    assert_eq!(parts.get(&rig.device, at(33), &mut opens, &all), Got::Open, "in it");
    assert_eq!(parts.get(&rig.device, at(3), &mut opens, &all), Got::Refused, "not asked again");
    let now = gauges();
    assert_eq!([now[0] - before[0], now[1] - before[1], now[2] - before[2]], [1, 3, (2 << 20) + 3 * K64 as u64]);
    for k in [0usize, 1, 5].into_iter().chain(32..64) {
        // SAFETY: committed pages of the view.
        let bytes = unsafe { std::slice::from_raw_parts((base + k * K64) as *const u8, K64) };
        assert!(bytes.iter().all(|&b| b == k as u8 ^ 0x5a), "page {k} as it was");
    }
    let gone = parts.section_gone(handle);
    assert_eq!(gone.len(), 4);
    assert!(parts.open.is_empty() && parts.refused.is_empty(), "nothing of the section is kept");
    drop(gone);
    assert_eq!(gauges(), before);
    unmap(base).expect("our view goes once its parts have");
    close(handle);
}

/// Over the budget a part is not opened: with room for 64 KiB only, the
/// page alone where its 2 MiB part would fit the host; with none, nothing;
/// with no opening left for the plan, it waits.
#[test]
fn warp_parts_over_the_budget_are_not_opened() {
    let Some(rig) = rig() else { return };
    const BYTES: usize = 4 << 20;
    let (handle, base) = section(BYTES, true);
    let before = gauges();
    let mut parts = Parts::default();
    let at = |k: usize| page(handle, base, BYTES, k * K64);
    let mut opens = 8;
    assert_eq!(parts.get(&rig.device, at(2), &mut opens, &|_| false), Got::Budget);
    assert_eq!(parts.get(&rig.device, at(2), &mut opens, &|bytes| bytes <= K64 as u64), Got::Opened, "the page alone");
    assert!(parts.open.contains_key(&(handle, 2 * K64 as u64, false)) && parts.refused.is_empty());
    let mut none = 0;
    assert_eq!(parts.get(&rig.device, at(40), &mut none, &|_| true), Got::Waiting, "no opening left");
    assert_eq!(parts.get(&rig.device, at(2), &mut none, &|_| true), Got::Open, "an open one needs none");
    drop(parts.section_gone(handle));
    assert_eq!(gauges(), before);
    unmap(base).unwrap();
    close(handle);
}

/// The section goes with a part open: our view cannot be unmapped while the
/// part stands (error 87, as the probe found: why the parts go first), and
/// can once the parts the section's going handed back are dropped.
#[test]
fn warp_a_section_gone_with_a_part_open_gives_the_parts_before_the_view() {
    let Some(rig) = rig() else { return };
    const BYTES: usize = 4 << 20;
    let (handle, base) = section(BYTES, true);
    let mut parts = Parts::default();
    let mut opens = 4;
    assert_eq!(parts.get(&rig.device, page(handle, base, BYTES, 0), &mut opens, &|_| true), Got::Opened);
    assert_eq!(unmap(base), Err(87), "our view is locked while the part stands");
    let gone = parts.section_gone(handle);
    assert_eq!(gone.len(), 1);
    drop(gone);
    assert_eq!(unmap(base), Ok(()), "and free once it is gone");
    close(handle);
}

/// A 2 MiB part is cut at the section's end; a last piece of less than a
/// page is never asked for as a part of its own.
#[test]
fn warp_the_last_part_is_cut_at_the_sections_end() {
    let Some(rig) = rig() else { return };
    const BYTES: usize = 3 << 20;
    let (handle, base) = section(BYTES, true);
    let before = gauges();
    let mut parts = Parts::default();
    let mut opens = 4;
    assert_eq!(parts.get(&rig.device, page(handle, base, BYTES, (5 << 19) as usize), &mut opens, &|_| true), Got::Opened);
    let now = gauges();
    assert_eq!((now[0] - before[0], now[2] - before[2]), (1, 1 << 20), "2 MiB to 3 MiB: 1 MiB");
    drop(parts.section_gone(handle));
    unmap(base).unwrap();
    close(handle);
}
