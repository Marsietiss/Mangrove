//! `VICTORY_AUTO_TRIM` (default 0: off): while the PC's free physical memory
//! is under `VICTORY_AUTO_TRIM_MB` (2560), the process's working set is
//! emptied (`K32EmptyWorkingSet`), at most once every
//! `VICTORY_AUTO_TRIM_EVERY_S` seconds (8), on a thread of its own, so no
//! frame waits on the call. After trustno1-coder/VIctory-NVIDIA #3749.
//!
//! Free memory is the pressure logic's (`crate::residency::memory_status`),
//! so `VICTORY_SIMULATE_RAM_MB` tries it on a larger PC as on a 16 GB one.
//!
//! What it gives back: pages of the working set go to the PC's lists. Clean
//! ones (file views, title files read in, pages written out already) are
//! free memory at once; dirty private ones are free once written to the page
//! file. Nothing is lost: what is touched again comes back by a fault, a soft
//! one while the page is still in memory, a read of the page file if it was
//! written out and its memory given to someone else. That is the cost, and
//! the risk: the title's own memory, which on its console is never out of
//! memory, now faults back in on the threads that touch it. Each trim's line
//! says what came back in the 2 s after it.
//!
//! What it leaves as it was: pages locked in memory (none of ours are; the
//! card's heaps in the PC's memory and title memory opened as a card heap,
//! `crate::inplace`, are the graphics kernel's, locked while the card may
//! use them), page protections (the guards of `crate::watch`), and the
//! kernel's write-watch bits (a page written before the trim is still told
//! as written after it: `tests::emptying_the_working_set_keeps_write_watch_and_protection`).
//! Asked after a trim, `QueryWorkingSetEx` says "not in the working set" of
//! nearly every page, which `crate::texture`'s committed check
//! (`VICTORY_COMMITTED_QUERY=1`) then reads through the kernel one page at
//! a time, and `crate::copystat`'s memory map counts as not in memory.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

const MIB: u64 = 1 << 20;

/// Trims done since the start.
pub(crate) static TRIMS: AtomicU64 = AtomicU64::new(0);

fn number(value: Option<&str>, default: u64) -> u64 {
    value.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(default)
}

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_AUTO_TRIM").is_ok_and(|v| v.trim() == "1"))
}

/// The free physical memory under which it trims (`VICTORY_AUTO_TRIM_MB`).
fn line() -> u64 {
    static LINE: OnceLock<u64> = OnceLock::new();
    *LINE.get_or_init(|| number(std::env::var("VICTORY_AUTO_TRIM_MB").ok().as_deref(), 2560) * MIB)
}

/// The least time between two trims (`VICTORY_AUTO_TRIM_EVERY_S`), in ms.
fn every_ms() -> u64 {
    static EVERY: OnceLock<u64> = OnceLock::new();
    *EVERY.get_or_init(|| number(std::env::var("VICTORY_AUTO_TRIM_EVERY_S").ok().as_deref(), 8).max(1) * 1000)
}

/// Whether to trim now: free under `line`, and `every` ms since the last.
fn due(free: u64, line: u64, now: u64, last: Option<u64>, every: u64) -> bool {
    line > 0 && free < line && last.is_none_or(|last| now >= last + every)
}

/// How long the thread sleeps: a quarter second while free memory is under
/// twice the line (it can fall a GB in a few seconds), else a second.
fn sleep_ms(free: u64, line: u64) -> u64 {
    if free < line.saturating_mul(2) { 250 } else { 1000 }
}

/// Starts the thread, once, if `VICTORY_AUTO_TRIM=1` (the once-a-second
/// sweep calls it).
pub(crate) fn start() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    if cfg!(test) || !on() || line() == 0 {
        return;
    }
    ONCE.call_once(|| {
        tracing::info!(
            line_mb = line() >> 20,
            every_s = every_ms() / 1000,
            "working-set trims on (VICTORY_AUTO_TRIM): under the line of free physical memory"
        );
        if let Err(e) = std::thread::Builder::new().name("victory-auto-trim".into()).spawn(run) {
            tracing::warn!(error = %e, "no thread for working-set trims (VICTORY_AUTO_TRIM)");
        }
    });
}

fn free_now() -> Option<u64> {
    crate::residency::memory_status().map(|s| s.ullAvailPhys)
}

/// The process's (working set, page faults since the start).
fn process() -> (u64, u64) {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: our own process and a structure of the size given.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) } != 0;
    if ok { (c.WorkingSetSize as u64, u64::from(c.PageFaultCount)) } else { (0, 0) }
}

/// Empties the working set; how long the call took, in ms, and whether it worked.
fn empty() -> (f64, bool) {
    use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let t = std::time::Instant::now();
    // SAFETY: our own process's pseudo handle.
    let ok = unsafe { K32EmptyWorkingSet(GetCurrentProcess()) } != 0;
    (t.elapsed().as_secs_f64() * 1e3, ok)
}

fn run() {
    let (line, every) = (line(), every_ms());
    let mut last: Option<u64> = None;
    // The page faults a second before the trim, for the rate it compares with.
    let mut before = (crate::host::now_ms(), process().1);
    loop {
        let free = free_now().unwrap_or(u64::MAX);
        let now = crate::host::now_ms();
        let (set, faults) = process();
        if due(free, line, now, last, every) {
            last = Some(now);
            let rate = faults.saturating_sub(before.1) as f64 * 1000.0 / (now - before.0).max(1) as f64;
            let (took, ok) = empty();
            let (set_after, faults_after) = process();
            let free_after = free_now().unwrap_or(0);
            std::thread::sleep(std::time::Duration::from_secs(2));
            let (set_back, faults_back) = process();
            let n = TRIMS.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::info!(
                "working set trimmed (VICTORY_AUTO_TRIM, {n}{}): free {} MB under {} MB; {} MB out of the working set ({} -> {} MB) \
                 in {took:.1} ms, free {} MB after it; in the 2 s after: {} page faults ({:.0}/s, {rate:.0}/s before), \
                 working set back to {} MB",
                if ok { "" } else { ", the call failed" },
                free >> 20,
                line >> 20,
                set.saturating_sub(set_after) >> 20,
                set >> 20,
                set_after >> 20,
                free_after >> 20,
                faults_back.saturating_sub(faults_after),
                faults_back.saturating_sub(faults_after) as f64 / 2.0,
                set_back >> 20,
            );
        }
        let sleep = sleep_ms(free, line);
        if now >= before.0 + 1000 {
            before = (now, faults);
        }
        std::thread::sleep(std::time::Duration::from_millis(sleep));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    #[test]
    fn trims_come_under_the_line_and_not_too_often() {
        let line = 2560 * MIB;
        assert!(!due(3 * GIB, line, 0, None, 8000));
        assert!(due(2 * GIB, line, 0, None, 8000));
        assert!(!due(2 * GIB, line, 7999, Some(0), 8000));
        assert!(due(2 * GIB, line, 8000, Some(0), 8000));
        assert!(!due(0, 0, 0, None, 8000), "0 is off");
        assert_eq!(sleep_ms(4 * GIB, line), 250);
        assert_eq!(sleep_ms(6 * GIB, line), 1000);
        assert_eq!(number(None, 2560), 2560);
        assert_eq!(number(Some(" 0 "), 2560), 0);
        assert_eq!(number(Some("x"), 8), 8);
    }

    /// What a trim must not change: the kernel's write-watch bits (pages
    /// written before it are still told as written, pages only read after
    /// it are not), page protections, and the bytes.
    #[test]
    fn emptying_the_working_set_keeps_write_watch_and_protection() {
        use windows_sys::Win32::System::Memory::{
            GetWriteWatch, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_READONLY, PAGE_READWRITE, ResetWriteWatch,
            VirtualAlloc, VirtualFree, VirtualProtect, VirtualQuery,
        };
        const MEM_WRITE_WATCH: u32 = 0x20_0000;
        const PAGE: usize = 4096;
        const PAGES: usize = 16;
        // SAFETY: a fresh allocation of our own, used inside its bounds and released at the end.
        unsafe {
            let at = VirtualAlloc(std::ptr::null(), PAGES * PAGE, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE).cast::<u8>();
            assert!(!at.is_null());
            let written = |flags: u32| {
                let mut pages = [std::ptr::null_mut(); PAGES];
                let (mut n, mut granularity) = (PAGES, 0u32);
                assert_eq!(GetWriteWatch(flags, at.cast(), PAGES * PAGE, pages.as_mut_ptr(), &mut n, &mut granularity), 0);
                pages[..n].iter().map(|&p| (p as usize - at as usize) / PAGE).collect::<Vec<_>>()
            };
            for page in 0..PAGES {
                at.add(page * PAGE).write_volatile(page as u8);
            }
            assert_eq!(ResetWriteWatch(at.cast(), PAGES * PAGE), 0);
            at.add(PAGE + 5).write_volatile(0xa1);
            at.add(9 * PAGE).write_volatile(0xa9);
            let mut was = 0;
            assert_ne!(VirtualProtect(at.add(12 * PAGE).cast(), PAGE, PAGE_READONLY, &mut was), 0);
            assert!(empty().1);
            assert_eq!(written(0), [1, 9], "written before the trim");
            // Read back in after the trim, written by nobody.
            assert_eq!(at.add(3 * PAGE).read_volatile(), 3);
            assert_eq!(at.add(PAGE + 5).read_volatile(), 0xa1);
            assert_eq!(at.add(9 * PAGE).read_volatile(), 0xa9);
            assert_eq!(written(0), [1, 9], "reads after the trim are not writes");
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            assert_ne!(VirtualQuery(at.add(12 * PAGE).cast(), &mut info, size_of::<MEMORY_BASIC_INFORMATION>()), 0);
            assert_eq!(info.Protect, PAGE_READONLY);
            assert_eq!(at.add(12 * PAGE).read_volatile(), 12);
            // Reset, trimmed again, then written: only that.
            assert_eq!(ResetWriteWatch(at.cast(), PAGES * PAGE), 0);
            assert!(empty().1);
            at.add(4 * PAGE).write_volatile(0xb4);
            assert!(empty().1);
            assert_eq!(written(0), [4]);
            assert_ne!(VirtualFree(at.cast(), 0, MEM_RELEASE), 0);
        }
    }
}
