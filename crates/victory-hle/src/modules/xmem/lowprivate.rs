//! `VICTORY_LOW_PRIVATE_WATCH` (launch only; unset or 0: the old path, byte
//! for byte): the title's 32-bit graphics reservation (one of 185 MB in the
//! game, physical pages mapped into it) shows its pages through write-watched
//! private memory instead of views of their sections, so the GPU side asks
//! the kernel what the title wrote there (`GetWriteWatch`) instead of
//! guarding it (read-only views, a fault per first write, the guards' lock).
//! After POMXARK's `LOW_PRIVATE_WATCH` (trustno1-coder/VIctory-NVIDIA
//! discussion #3556, patch 4e591de), done another way: the reservation stays
//! a placeholder, as before, and each mapping call into it is made private
//! by itself, only when it can be done without changing what the title sees.
//!
//! What the console promises (the console SDK contract set,
//! `reference\system\xmem\functions\xmemmapphysicalpages.md`): one physical
//! page may be shown at several addresses, a write through one is a write at
//! all of them, a page mapped again shows what it held, and a mapping over
//! mapped pages replaces them. Private memory is one copy per address, so:
//!
//! - A mapping call is made private only if none of its pages is shown
//!   anywhere else (nor twice in the call). Its bytes are copied in from the
//!   pages first (what DirectStorage or an earlier mapping put there).
//! - When a page shown privately is to be shown elsewhere too (a mapping
//!   call, a page-mapping copy from it, a scatter), its whole private run
//!   goes back to views of the sections first: the bytes are copied out
//!   into the pages, the run is made read-only for that moment (a title
//!   write then waits for the change and is made again, `victory_gpu`'s
//!   `came_back`, so none is lost), released to a placeholder, and the
//!   pages mapped there as views, as before. From then on that range is
//!   the old path.
//! - Unmapping (or mapping over) part of a private run does the same; all
//!   of it releases it, its bytes copied out into the pages, which keep
//!   them as the console's do.
//! - DirectStorage writes into a page shown privately go to its address.
//!
//! A run is never made private while a DirectStorage write into pages is
//! under way ([`GATE`]): it waits for one at most [`BUSY_MS`], then stays
//! views (counted, said).

use std::collections::HashSet;
use std::sync::atomic::AtomicBool;

use windows_sys::Win32::System::Memory::{PAGE_READONLY, VirtualProtect};

use super::*;

victory_core::launch_var!("VICTORY_LOW_PRIVATE_WATCH", "0", "The 32-bit graphics reservation's mappings through write-watched private memory where no other address shows the page (1; launch only, default 0: views as before)");

/// The switch: read once, at the reservation.
pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = HERE.get() {
        return on;
    }
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var("VICTORY_LOW_PRIVATE_WATCH").is_ok_and(|v| v.trim() == "1"));
    *ON
}

#[cfg(test)]
thread_local! {
    /// Tests: this thread's [`on`], or `None` for the launch variable.
    pub(super) static HERE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// The reservations whose mappings may be made private: address and bytes.
static RANGES: RwLock<Vec<(usize, usize)>> = RwLock::new(Vec::new());
/// Whether [`RANGES`] ever had one (nothing else is looked at before).
static ANY: AtomicBool = AtomicBool::new(false);

pub(super) fn any() -> bool {
    ANY.load(Ordering::Acquire)
}

/// `XMemVirtualAlloc` made a reservation: the 32-bit graphics placeholder of
/// 16 to 512 MiB is noted, with the switch on.
pub(super) fn reserved(at: usize, size: usize, host_kind: u32, flags: u64) {
    if at == 0
        || !on()
        || flags & ADDRESS_32BIT == 0
        || flags & GRAPHICS != GRAPHICS
        || host_kind & MEM_COMMIT != 0
        || host_kind & MEM_RESERVE_PLACEHOLDER == 0
        || !(16 * MIB..=512 * MIB).contains(&size)
    {
        return;
    }
    RANGES.write().unwrap_or_else(|e| e.into_inner()).push((at, size));
    ANY.store(true, Ordering::Release);
    // The GPU side asks the kernel about it allocation by allocation.
    victory_gpu::title_memory_low_private(at, size);
    tracing::info!(
        at = format_args!("{at:#x}"),
        mb = size >> 20,
        "VICTORY_LOW_PRIVATE_WATCH=1: pages mapped into this 32-bit graphics reservation are shown through write-watched private memory where no other address shows them"
    );
}

/// The title released the reservation at `at`.
pub(super) fn released(at: usize) {
    if any() {
        RANGES.write().unwrap_or_else(|e| e.into_inner()).retain(|r| r.0 != at);
        victory_gpu::title_memory_low_private_gone(at);
    }
}

/// Whether `[at, at + len)` lies in one noted reservation.
pub(super) fn inside(at: usize, len: usize) -> bool {
    any()
        && len != 0
        && RANGES
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|&(base, size)| at >= base && at.saturating_add(len) <= base + size)
}

/// A mapping call shown through private memory: its bytes and pages.
pub(super) struct Run {
    pub(super) len: usize,
    pub(super) slices: Vec<Slice>,
}

/// A page by its section and index.
fn key(slice: &Slice) -> (usize, usize) {
    (Arc::as_ptr(&slice.section) as usize, slice.index)
}

/// Where each page shown privately is ([`key`] to address). Read by
/// DirectStorage's writes for as long as they copy into such a page;
/// written while a run is made or let go.
static PAGES_AT: LazyLock<RwLock<HashMap<(usize, usize), usize>>> = LazyLock::new(Default::default);

/// Held shared by every DirectStorage write into pages (a window of
/// [`super::page_window`] for its whole life); a run is made private only if
/// it can be taken alone within [`BUSY_MS`] (tried, never blocked on), so a
/// write in progress into a section never misses the copy into the private
/// memory, and nothing can wait on the mapping call that waits here.
static GATE: RwLock<()> = RwLock::new(());

pub(super) type Gate = RwLockReadGuard<'static, ()>;

pub(super) fn gate() -> Option<Gate> {
    any().then(|| GATE.read().unwrap_or_else(|e| e.into_inner()))
}

/// Since the start: runs made private, their pages, pages copied in;
/// runs gone back to views (an alias, a page-mapping copy from them, a
/// partial unmap), runs let go (unmapped whole), pages copied out; mapping
/// calls kept as views because a page is shown elsewhere, because a write
/// into pages was under way, because the host refused.
static STATS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
const MADE: usize = 0;
const MADE_PAGES: usize = 1;
const COPIED_IN: usize = 2;
const BACK: usize = 3;
const LET_GO: usize = 4;
const COPIED_OUT: usize = 5;
const SHOWN_ELSEWHERE: usize = 6;
const BUSY: usize = 7;
const REFUSED: usize = 8;

/// How long [`make`] waits for writes into pages under way.
const BUSY_MS: u64 = 50;

#[cfg(test)]
pub(super) fn stats() -> [u64; 9] {
    STATS.each_ref().map(|s| s.load(Ordering::Relaxed))
}

fn count(at: usize, n: u64) -> u64 {
    STATS[at].fetch_add(n, Ordering::Relaxed) + n
}

fn same_page(a: &Slice, b: &Slice) -> bool {
    Arc::ptr_eq(&a.section, &b.section) && a.index == b.index
}

/// Whether the page has bytes in its section (else it is zero).
fn committed(slice: &Slice) -> bool {
    slice.section.committed[slice.index / 64].load(Ordering::Acquire) >> (slice.index % 64) & 1 != 0
}

/// Copies one page between its section and `at`: `out` from `at` into the
/// section, else the other way (a page never committed is zero: nothing
/// to copy in). Whether bytes were copied.
fn copy_page(slice: &Slice, at: usize, out: bool) -> bool {
    if !out && !committed(slice) {
        return false;
    }
    let mut own = None;
    let there = match slice.section.window(slice.index, 1) {
        Some(there) => there,
        None => match View::map(slice, 1) {
            Some(mut view) => {
                let there = view.bytes().as_mut_ptr() as usize;
                own = Some(view);
                there
            }
            None => {
                tracing::warn!(at = format_args!("{at:#x}"), out, "VICTORY_LOW_PRIVATE_WATCH: a page's section could not be reached");
                return false;
            }
        },
    };
    let (from, to) = if out { (at, there) } else { (there, at) };
    // SAFETY: one committed page at each end: private memory of ours at `at`,
    // the section's view at `there`.
    unsafe { std::ptr::copy_nonoverlapping(from as *const u8, to as *mut u8, PAGE) };
    drop(own);
    true
}

/// The mapping of `slices` at `base` is the private run there already
/// (the call changes nothing).
pub(super) fn same(physical: &Physical, base: usize, slices: &[Slice]) -> bool {
    let Some((&at, run)) = physical.private.range(..=base).next_back() else {
        return false;
    };
    let first = (base - at) / PAGE;
    base % PAGE == at % PAGE
        && !slices.is_empty()
        && first + slices.len() <= run.slices.len()
        && slices.iter().zip(&run.slices[first..]).all(|(a, b)| same_page(a, b))
}

/// Before a change of mapping: the private runs it touches go back to views
/// (`keep`) or are let go. `replaced`: address ranges unmapped or mapped
/// over; `sources`: ranges whose pages are to be shown elsewhere too (a
/// page-mapping copy from them); `slices`: pages to be shown elsewhere. A
/// run wholly inside a replaced range and none of the others is let go; any
/// other touched run goes back to views. False if the host refused.
pub(super) fn clear(physical: &mut Physical, replaced: &[(usize, usize)], sources: &[(usize, usize)], slices: &[Slice]) -> bool {
    if physical.private.is_empty() {
        return true;
    }
    let touches = |at: usize, len: usize, r: &(usize, usize)| r.1 != 0 && at < r.0.saturating_add(r.1) && r.0 < at + len;
    let keys: HashSet<(usize, usize)> = slices.iter().map(key).collect();
    let todo: Vec<(usize, bool, &'static str)> = physical
        .private
        .iter()
        .filter_map(|(&at, run)| {
            let source = sources.iter().any(|r| touches(at, run.len, r));
            let aliased = !keys.is_empty() && run.slices.iter().any(|s| keys.contains(&key(s)));
            let target = replaced.iter().any(|r| touches(at, run.len, r));
            let whole = replaced.iter().any(|r| r.0 <= at && at + run.len <= r.0.saturating_add(r.1));
            if source {
                Some((at, true, "a page-mapping copy shows its pages elsewhere"))
            } else if whole {
                Some((at, false, "unmapped or mapped over whole"))
            } else if aliased {
                Some((at, true, "a page of it is mapped at another address too"))
            } else if target {
                Some((at, true, "part of it unmapped or mapped over"))
            } else {
                None
            }
        })
        .collect();
    todo.into_iter().all(|(at, keep, why)| back(physical, at, keep, why))
}

/// The private run at `at`: its bytes copied out into its pages, then the
/// pages mapped there as views (`keep`), or the range left a placeholder.
fn back(physical: &mut Physical, at: usize, keep: bool, why: &str) -> bool {
    let Some(run) = physical.private.remove(&at) else {
        return true;
    };
    let len = run.len;
    // `VICTORY_LOW_L0_DMA`: a heap the card opened on this run (it reads the
    // title's bytes straight from it) makes the protect and release below
    // fail (error 87) while it stands. Let it go and wait for the flights
    // that read it first, here where only [`PHYSICAL`] is held: no lock a
    // landing takes is held while we wait (FOX-ALL-REVIEW-1 P2-4).
    if !victory_gpu::title_memory_low_private_let_go(at, len) {
        physical.private.insert(at, run);
        return false;
    }
    // No read of title memory in place meets the change; a title thread's
    // access waits for its end (`victory_gpu`'s `came_back`).
    let changing = victory_gpu::title_memory_remapping_in(|| changing_ranges(physical, [(at, len)]));
    // The run leaves the asking's view below, but a read of title memory in
    // place (`prepare_rw` before a heap open) must not restore the read-only
    // guard this window relies on: the note is taken here, before the run
    // leaves `RUNS`, and held until the pages are freed or restored below.
    victory_gpu::title_memory_low_private_going_back(at, len, true);
    // No asking of the GPU side's takes it for a run from here on.
    victory_gpu::title_memory_low_private_run(at, len, false);
    victory_gpu::title_memory_unmapping(at, len);
    let mut old = 0;
    // A title thread that writes on while the bytes are copied out would
    // lose its write: read-only until the views are there.
    // SAFETY: our private memory, `len` bytes.
    let guarded = keep && unsafe { VirtualProtect(at as *const c_void, len, PAGE_READONLY, &mut old) } != 0;
    let copied = {
        let mut map = PAGES_AT.write().unwrap_or_else(|e| e.into_inner());
        for slice in &run.slices {
            map.remove(&key(slice));
        }
        run.slices.iter().enumerate().filter(|&(i, slice)| copy_page(slice, at + i * PAGE, true)).count()
    };
    count(COPIED_OUT, copied as u64);
    {
        let mut shown = shown_mut();
        for (i, slice) in run.slices.iter().enumerate() {
            shown.forget(at + i * PAGE, PAGE, slice);
        }
    }
    // SAFETY: our private allocation, made in place of a placeholder.
    let freed = unsafe { VirtualFree(at as *mut c_void, len, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) } != 0;
    if freed {
        // The pages are a placeholder now: nothing left to guard.
        victory_gpu::title_memory_low_private_going_back(at, len, false);
    }
    if !freed {
        let error = std::io::Error::last_os_error();
        // Still private: as it was (the bytes are in the pages too).
        if guarded {
            // SAFETY: as above.
            unsafe { VirtualProtect(at as *const c_void, len, PAGE_READWRITE, &mut old) };
        }
        {
            let mut map = PAGES_AT.write().unwrap_or_else(|e| e.into_inner());
            for (i, slice) in run.slices.iter().enumerate() {
                map.insert(key(slice), at + i * PAGE);
            }
        }
        {
            let mut shown = shown_mut();
            for (i, slice) in run.slices.iter().enumerate() {
                shown.note(at + i * PAGE, PAGE, slice);
            }
        }
        physical.private.insert(at, run);
        victory_gpu::title_memory_low_private_run(at, len, true);
        // The run is in `RUNS` again (read-write, or as it was): the note
        // taken before the run left it ends here, with no gap in coverage.
        victory_gpu::title_memory_low_private_going_back(at, len, false);
        drop(changing);
        tracing::error!(at = format_args!("{at:#x}"), len, %error, why, "VICTORY_LOW_PRIVATE_WATCH: a private run could not be let go");
        return false;
    }
    let mut ok = true;
    if keep {
        let mut i = 0;
        while i < run.slices.len() {
            let first = &run.slices[i];
            let n = 1 + run.slices[i + 1..]
                .iter()
                .zip(1..)
                .take_while(|&(s, k)| Arc::ptr_eq(&s.section, &first.section) && s.index == first.index + k)
                .count();
            note_physical(at + i * PAGE, n * PAGE, first.section.flags);
            ok &= map(physical, at + i * PAGE, n * PAGE, first.clone());
            i += n;
        }
        count(BACK, 1);
        tracing::warn!(
            at = format_args!("{at:#x}"),
            pages = run.slices.len(),
            copied,
            ok,
            why,
            "VICTORY_LOW_PRIVATE_WATCH: a private run goes back to views (the fallback; guarded as before from now on)"
        );
    } else {
        physical.holes.insert(at, len);
        count(LET_GO, 1);
        tracing::info!(
            at = format_args!("{at:#x}"),
            pages = run.slices.len(),
            copied,
            why,
            "VICTORY_LOW_PRIVATE_WATCH: a private run let go, its bytes kept in its pages"
        );
    }
    drop(changing);
    ok
}

/// `slices` mapped at `base` (in a noted reservation, nothing mapped there
/// now) through write-watched private memory, if none of them is shown
/// anywhere and no write into pages is under way. False: nothing done, the
/// caller maps views as before. With [`PHYSICAL`] and the change of mapping
/// held.
pub(super) fn make(physical: &mut Physical, base: usize, slices: &[Slice]) -> bool {
    let len = slices.len() * PAGE;
    if slices.is_empty() || !inside(base, len) {
        return false;
    }
    {
        let shown = SHOWN.read().unwrap_or_else(|e| e.into_inner());
        let mut seen = HashSet::new();
        if slices.iter().any(|s| !seen.insert(key(s)) || !shown.at(s).is_empty()) {
            let n = count(SHOWN_ELSEWHERE, 1);
            if n.is_power_of_two() {
                tracing::info!(n, at = format_args!("{base:#x}"), "VICTORY_LOW_PRIVATE_WATCH: a mapping kept as views: a page of it is shown elsewhere too");
            }
            return false;
        }
    }
    // Writes into pages end on their own (a read and a copy): waited for, a
    // while at most, without blocking on the lock (a write under way may
    // wait for a change of mapping, and this one holds one).
    let began = std::time::Instant::now();
    let gate = loop {
        if let Ok(gate) = GATE.try_write() {
            break gate;
        }
        if began.elapsed() > std::time::Duration::from_millis(BUSY_MS) {
            let n = count(BUSY, 1);
            if n.is_power_of_two() {
                tracing::info!(n, at = format_args!("{base:#x}"), "VICTORY_LOW_PRIVATE_WATCH: a mapping kept as views: DirectStorage kept writing into pages for {BUSY_MS} ms");
            }
            return false;
        }
        std::thread::sleep(std::time::Duration::from_micros(200));
    };
    physical.holes.retain(|&at, &mut n| at + n <= base || at >= base + len);
    split(base, len);
    // SAFETY: the placeholder `[base, base + len)` of the title's
    // reservation, replaced by memory of ours.
    let at = unsafe {
        VirtualAlloc2(
            GetCurrentProcess(),
            base as *const c_void,
            len,
            MEM_RESERVE | MEM_COMMIT | MEM_REPLACE_PLACEHOLDER | MEM_WRITE_WATCH,
            PAGE_READWRITE,
            std::ptr::null_mut(),
            0,
        )
    };
    if at as usize != base {
        let n = count(REFUSED, 1);
        if n.is_power_of_two() {
            tracing::warn!(n, at = format_args!("{base:#x}"), len, error = %std::io::Error::last_os_error(), "VICTORY_LOW_PRIVATE_WATCH: the host refused private memory there; views as before");
        }
        return false;
    }
    let copied = {
        let mut map = PAGES_AT.write().unwrap_or_else(|e| e.into_inner());
        for (i, slice) in slices.iter().enumerate() {
            map.insert(key(slice), base + i * PAGE);
        }
        slices.iter().enumerate().filter(|&(i, slice)| copy_page(slice, base + i * PAGE, false)).count()
    };
    drop(gate);
    {
        let mut shown = shown_mut();
        for (i, slice) in slices.iter().enumerate() {
            shown.note(base + i * PAGE, PAGE, slice);
        }
    }
    let mut i = 0;
    while i < slices.len() {
        let first = &slices[i];
        let n = 1 + slices[i + 1..].iter().take_while(|s| Arc::ptr_eq(&s.section, &first.section)).count();
        note_physical(base + i * PAGE, n * PAGE, first.section.flags);
        i += n;
    }
    physical.private.insert(base, Run { len, slices: slices.to_vec() });
    // The GPU side asks the kernel about it as a run of its own.
    victory_gpu::title_memory_low_private_run(base, len, true);
    // New contents, read-write and write-watched: no view, nothing guarded.
    victory_gpu::title_memory_remapped(base, len);
    victory_gpu::title_memory_allocated(base, len);
    count(MADE, 1);
    count(MADE_PAGES, slices.len() as u64);
    count(COPIED_IN, copied as u64);
    tracing::info!(
        at = format_args!("{base:#x}"),
        pages = slices.len(),
        mb = len >> 20,
        copied,
        "VICTORY_LOW_PRIVATE_WATCH: pages shown through write-watched private memory (no guards there)"
    );
    true
}

/// The private addresses of the pages under bytes `[offset, offset + len)`
/// of `runs` (as [`super::runs`] gives them), one per page, `None` where a
/// page is not private. Empty if none is. With [`PAGES_AT`] read.
fn private_pages(map: &HashMap<(usize, usize), usize>, runs: &[(Slice, usize)]) -> Vec<Option<usize>> {
    let out: Vec<Option<usize>> = runs
        .iter()
        .flat_map(|(first, n)| (0..*n).map(move |k| (Arc::as_ptr(&first.section) as usize, first.index + k)))
        .map(|key| map.get(&key).copied())
        .collect();
    if out.iter().all(Option::is_none) { Vec::new() } else { out }
}

/// [`super::write_physical`] where a page is shown privately: each page's
/// bytes go to its private address, or to its section. `None`: no page is
/// private (the caller writes as before, [`Gate`] held).
pub(super) fn write(runs: &[(Slice, usize)], offset: usize, data: &[u8]) -> Option<bool> {
    let map = PAGES_AT.read().unwrap_or_else(|e| e.into_inner());
    if map.is_empty() {
        return None;
    }
    let at = private_pages(&map, runs);
    if at.is_empty() {
        return None;
    }
    let slices: Vec<Slice> = runs
        .iter()
        .flat_map(|(first, n)| (0..*n).map(move |k| Slice { section: first.section.clone(), index: first.index + k }))
        .collect();
    let (mut within, mut done) = (offset % PAGE, 0);
    for (slice, at) in slices.iter().zip(at) {
        let k = (PAGE - within).min(data.len() - done);
        let to = match at {
            Some(at) => at,
            None => match slice.section.window(slice.index, 1) {
                Some(there) => there,
                None => {
                    let Some(mut view) = View::map(slice, 1) else {
                        return Some(false);
                    };
                    view.bytes()[within..within + k].copy_from_slice(&data[done..done + k]);
                    (within, done) = (0, done + k);
                    continue;
                }
            },
        };
        // SAFETY: a committed page: private memory of ours (held by
        // `PAGES_AT` read), or the section's view.
        unsafe { std::ptr::copy_nonoverlapping(data[done..].as_ptr(), (to + within) as *mut u8, k) };
        (within, done) = (0, done + k);
    }
    Some(true)
}

/// Whether a page of `runs` is shown privately ([`super::page_window`] is
/// then not given).
pub(super) fn any_private(runs: &[(Slice, usize)]) -> bool {
    let map = PAGES_AT.read().unwrap_or_else(|e| e.into_inner());
    !map.is_empty() && !private_pages(&map, runs).is_empty()
}

/// Whether the title's `VirtualFree` of `[at, at + size)` (size 0: from
/// `at` on) meets a private run: refused then, as the host refuses it on a
/// view.
pub(super) fn refuses_free(physical: &Physical, at: usize, size: usize) -> bool {
    let end = if size == 0 { at + 1 } else { at.saturating_add(size) };
    physical.private.iter().any(|(&base, run)| base < end && at < base + run.len)
}

#[cfg(test)]
mod tests;
