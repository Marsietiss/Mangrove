//! `VICTORY_LOW_PRIVATE_WATCH` (the runtime's `xmem::lowprivate`): the
//! title's 32-bit graphics reservation shows each mapping call through a
//! write-watched private allocation of its own (a "run"), with placeholders
//! between them. The kernel refuses an asking across two allocations, and a
//! refused asking means "not write-watched": the copy over them (the 174 MB
//! heap of the game spans three of them and a 2 MB hole) was taken and sent
//! whole at every refresh, 3.1 GB a frame (run 20261130-135943). Here such an
//! asking is made run by run, from the runtime's table of runs: a hole holds
//! nothing to tell; a view there refuses the whole, as before.
//!
//! Cost (this PC, 12 busy threads beside, as in the game): an asking with
//! reset walks the range, 14 us for 1 MB, 154 us for 27 MB, 477 us for 100
//! MB; `VirtualQuery` on such a region walks it too (90-130 us), so the runs
//! come from the runtime's table, never from the host. Inside the
//! reservation, ranges a submission asks about are joined only across gaps
//! under [`GAP`] (elsewhere 8 MiB): what is walked is what is read.
//!
//! Also counted: the 4 KiB pages the kernel names there, split into those a
//! landing of ours wrote this frame or the last (`LANDED`; the refresh then
//! compares them and sends only what differs, `shadow::land_echo`) and the
//! others (the title's). An asking cannot tell our write from the title's
//! in the same page, so nothing it names is dropped: that would lose a
//! title write made beside a landing.

use std::collections::BTreeMap;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use super::{KERNEL_PAGE, LANDED, PAGE, PARTS};

/// Reservations noted by the runtime: address and bytes.
static RANGES: RwLock<Vec<(usize, usize)>> = RwLock::new(Vec::new());
/// The runs in them now: address to bytes.
static RUNS: RwLock<BTreeMap<usize, usize>> = RwLock::new(BTreeMap::new());
/// Runs going back to views: address to bytes, held from before the run
/// leaves [`RUNS`] until its pages are freed or restored
/// ([`title_memory_low_private_going_back`]). Only [`going_back_covering`]
/// (and through it `prepare_rw`) reads this; the asking and the candidate
/// pick keep today's view of [`RUNS`].
static GOING_BACK: RwLock<BTreeMap<usize, usize>> = RwLock::new(BTreeMap::new());
/// Whether one was ever noted (nothing else is looked at before).
static ANY: AtomicBool = AtomicBool::new(false);

/// Ranges a submission asks about inside a noted reservation are joined
/// across gaps up to this, in 64 KiB pages (1 MiB: about what one more
/// asking costs to walk).
pub(super) const GAP: usize = (1 << 20) / PAGE;

/// The runtime shows `[at, at + len)` (a reservation) through write-watched
/// private allocations, one per mapping call (`VICTORY_LOW_PRIVATE_WATCH=1`).
pub fn title_memory_low_private(at: usize, len: usize) {
    if len == 0 {
        return;
    }
    RANGES.write().unwrap_or_else(|e| e.into_inner()).push((at, len));
    ANY.store(true, std::sync::atomic::Ordering::Release);
}

/// The reservation at `at` is gone.
pub fn title_memory_low_private_gone(at: usize) {
    if ANY.load(std::sync::atomic::Ordering::Acquire) {
        RANGES.write().unwrap_or_else(|e| e.into_inner()).retain(|r| r.0 != at);
    }
}

/// A run `[at, at + len)` is there (`true`: told after it is made) or is
/// about to go (`false`: told before it is let go).
pub fn title_memory_low_private_run(at: usize, len: usize, there: bool) {
    let mut runs = RUNS.write().unwrap_or_else(|e| e.into_inner());
    if there {
        runs.insert(at, len);
    } else {
        runs.remove(&at);
    }
}

/// The run `[at, at + len)` is going back to views (`there`: told before its
/// [`RUNS`] note is dropped) or has been let go or restored (`false`: told
/// after the free or the restore).
///
/// `xmem::lowprivate::back` keeps this note across the whole window in which
/// the run is private and promoted read-only but no longer in [`RUNS`], so
/// [`going_back_covering`] keeps `prepare_rw` off its pages throughout: that
/// read-only page is the guard a concurrent title store faults on, and
/// restoring it read-write would let the store land in memory about to be
/// freed. Never consulted by [`runs_in`], [`run_covers`] or
/// [`by_allocation`]: the asking and the candidate pick keep today's view (a
/// mid-back run is not a candidate and is not walked).
pub fn title_memory_low_private_going_back(at: usize, len: usize, there: bool) {
    let mut going = GOING_BACK.write().unwrap_or_else(|e| e.into_inner());
    if there {
        going.insert(at, len);
    } else {
        going.remove(&at);
    }
}

/// Whether `at` lies in a run going back to views ([`GOING_BACK`], a leaf
/// read). `prepare_rw` skips these pages beside [`run_covering`]: the run is
/// private and read-only there, and its read-only guard must stay until it
/// is freed or restored.
pub(crate) fn going_back_covering(at: u64) -> bool {
    let at = at.min(usize::MAX as u64) as usize;
    let going = GOING_BACK.read().unwrap_or_else(|e| e.into_inner());
    going.range(..=at).next_back().is_some_and(|(&base, &len)| at < base + len)
}

/// The noted private runs intersecting `[at, at + len)`, in address order:
/// each intersection's start and bytes ([`RUNS`] read; empty when none).
///
/// `VICTORY_LOW_L0_DMA`'s per-run heap asks this: a buffer the host will not
/// open whole (the substrate makes one allocation per mapping call) may open
/// on one of its runs, which is one allocation.
pub(crate) fn runs_in(at: u64, len: u64) -> Vec<(u64, u64)> {
    if len == 0 {
        return Vec::new();
    }
    let end = at.saturating_add(len);
    let mut out = Vec::new();
    let runs = RUNS.read().unwrap_or_else(|e| e.into_inner());
    for (&base, &n) in runs.range(..end.min(usize::MAX as u64) as usize) {
        let run_end = (base as u64).saturating_add(n as u64);
        let from = (base as u64).max(at);
        let to = run_end.min(end);
        if from < to {
            out.push((from, to - from));
        }
    }
    out
}

/// Whether `at` lies in a noted private run ([`RUNS`], a leaf read).
///
/// `prepare_rw` skips these pages: a run going back to views is promoted
/// read-only (`xmem::lowprivate::back`) so a title store faults and waits
/// for the remap; restoring it read-write would remove that guard and the
/// store could land in memory about to be freed.
pub(crate) fn run_covering(at: u64) -> bool {
    let at = at.min(usize::MAX as u64) as usize;
    let runs = RUNS.read().unwrap_or_else(|e| e.into_inner());
    runs.range(..=at).next_back().is_some_and(|(&base, &len)| at < base + len)
}

/// Whether the whole of `[at, at + len)` lies inside ONE noted private run
/// ([`RUNS`], a leaf read): the span is memory the runtime made write-watched
/// (`xmem::lowprivate::make` reserves each run with the write watch).
///
/// `VICTORY_LOW_L0_DMA`'s post-open watch probe asks this before it asks the
/// kernel: only a span known write-watched is probed, so a plain allocation
/// (the original whole-buffer path on memory the runtime did not make) keeps
/// today's behaviour.
pub(crate) fn run_covers(at: u64, len: u64) -> bool {
    if len == 0 || at >= usize::MAX as u64 {
        return false;
    }
    let (at, end) = (at as usize, at.saturating_add(len).min(usize::MAX as u64) as usize);
    let runs = RUNS.read().unwrap_or_else(|e| e.into_inner());
    runs.range(..=at).next_back().is_some_and(|(&base, &n)| end <= base.saturating_add(n))
}

/// `VICTORY_LOW_L0_DMA`: let go of any heap the card opened on the private
/// run `[at, at + len)` and wait for the flights that read it, before the
/// runtime protects or releases the pages (a heap open on them makes those
/// calls fail, error 87). Nothing when no reservation was noted.
pub fn title_memory_low_private_let_go(at: usize, len: usize) {
    if ANY.load(std::sync::atomic::Ordering::Acquire) {
        crate::shadow::l0_dma_let_go(at as u64, len as u64);
    }
}

/// Whether `[start, end)` touches a noted reservation.
pub(super) fn touches(start: usize, end: usize) -> bool {
    ANY.load(std::sync::atomic::Ordering::Acquire)
        && RANGES.read().unwrap_or_else(|e| e.into_inner()).iter().any(|&(at, len)| start < at + len && at < end)
}

/// The noted reservation that holds the whole of `[start, end)`, as a page
/// range (`[first, last)` pages). `None` when none does, or the range only
/// overlaps one: a range reaching past a reservation stays with the per-copy
/// path, which asks it whole. Reads [`RANGES`].
pub(super) fn reservation_covering(start: usize, end: usize) -> Option<(usize, usize)> {
    if start >= end || !ANY.load(std::sync::atomic::Ordering::Acquire) {
        return None;
    }
    let ranges = RANGES.read().unwrap_or_else(|e| e.into_inner());
    ranges
        .iter()
        .find(|&&(at, len)| at <= start && end <= at + len)
        .map(|&(at, len)| (at / PAGE, (at + len).div_ceil(PAGE)))
}

/// Whether any reservation was ever noted (the gate for [`coalesce_by_res`]).
pub(super) fn any() -> bool {
    ANY.load(std::sync::atomic::Ordering::Acquire)
}

/// a contributor's `ask_once_by_res` coalescing (foxhound #413): merge the page-ranges
/// that touch the same noted reservation into one range spanning their union,
/// so one asking walks the reservation's runs ONCE instead of once per span,
/// and the journal's `ahead` then covers the union (the flush's copies answer
/// from it, the dirty caching, instead of re-walking per copy: ~147 askings /
/// ~3.9 GB walked = ~21 full walks of the 185 MiB reservation a frame). Ranges
/// touching no reservation are left as they are. The union of the ASKED pieces
/// is walked, not the whole reservation when nothing asks its far end; a
/// straddling piece is still handled run by run ([`by_allocation`], P1-A).
/// Called only with `VICTORY_ASK_FLUSH=1` and a reservation noted; off =
/// byte-identical. Re-asking each flush is the caller's (it does not skip
/// covered ranges), so a write between two flushes is still found.
pub(super) fn coalesce_by_res(pieces: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    if !ANY.load(std::sync::atomic::Ordering::Acquire) || pieces.is_empty() {
        return pieces;
    }
    let ranges = RANGES.read().unwrap_or_else(|e| e.into_inner());
    if ranges.is_empty() {
        return pieces;
    }
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut used = vec![false; pieces.len()];
    for &(at, len) in ranges.iter() {
        let (r0, r1) = (at / PAGE, (at + len).div_ceil(PAGE));
        let (mut first, mut last, mut any) = (usize::MAX, 0usize, false);
        for (i, &(a, b)) in pieces.iter().enumerate() {
            if a < r1 && r0 < b {
                first = first.min(a);
                last = last.max(b);
                used[i] = true;
                any = true;
            }
        }
        if any {
            out.push((first, last));
        }
    }
    for (i, &p) in pieces.iter().enumerate() {
        if !used[i] {
            out.push(p);
        }
    }
    drop(ranges);
    super::disjoint(out)
}

/// The pages of `[start, end)` written since last asked, as `ask` gives them
/// for one range, asked run by run ([`RUNS`]): holes tell nothing. `None`
/// if a hole holds a view the runtime told of, or the kernel refuses a run
/// (one let go meanwhile).
pub(super) fn by_allocation(
    start: usize,
    end: usize,
    mut ask: impl FnMut(usize, usize) -> Option<Vec<(usize, u16)>>,
) -> Option<Vec<(usize, u16)>> {
    let began = std::time::Instant::now();
    BY[0].fetch_add(1, Relaxed);
    let parts: Vec<(usize, usize, bool)> = {
        let runs = RUNS.read().unwrap_or_else(|e| e.into_inner());
        let mut parts = Vec::new();
        let mut at = start;
        while at < end {
            if let Some((&base, &len)) = runs.range(..=at).next_back()
                && at < base + len
            {
                let to = (base + len).min(end);
                parts.push((at, to, true));
                at = to;
            } else {
                let to = runs.range(at..).next().map_or(end, |(&base, _)| base.min(end));
                parts.push((at, to, false));
                at = to;
            }
        }
        parts
    };
    let mut out: Vec<(usize, u16)> = Vec::new();
    let mut refused = false;
    for (at, to, run) in parts {
        if !run {
            // A hole WHOLLY INSIDE a noted reservation holds nothing (a
            // placeholder), unless the runtime mapped a view there. A part
            // outside the reservation is not known empty — it may be private
            // non-view memory (descriptor / pipeline / command allocations) a
            // straddling range reached (`touches` only needs an overlap). Ask
            // it and refuse on `None`, so a partial answer is never taken as
            // the whole written set and title writes outside are not lost
            // (P1-A). Before this, such a part was skipped as an empty hole.
            let inside = RANGES
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|&(base, len)| base <= at && to <= base + len);
            if inside {
                if crate::inplace::any_view(at, to) {
                    refused = true;
                    break;
                }
                continue;
            }
        }
        BY[1].fetch_add(1, Relaxed);
        BY[4].fetch_add((to - at) as u64, Relaxed);
        let Some(pages) = ask(at, to) else {
            refused = true;
            break;
        };
        for (page, parts) in pages {
            // (A 64 KiB page cut between two runs.)
            match out.last_mut() {
                Some((last, have)) if *last == page => *have |= parts,
                _ => out.push((page, parts)),
            }
        }
    }
    BY[3].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    if refused {
        BY[2].fetch_add(1, Relaxed);
        return None;
    }
    Some(out)
}

/// Since the last frame line: askings made run by run, the runs asked in
/// them, those refused (a view there, or a run the kernel would not tell),
/// nanoseconds in them (the kernel's walks and the rest), bytes walked.
static BY: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// Since the last frame line: 4 KiB pages named written there that a
/// landing of ours wrote this frame or the last; and the others.
static NAMED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Since the last frame line, under `VICTORY_ASK_FLUSH=1` and a noted
/// reservation: whole-reservation walks made, per-copy askings inside one,
/// and those answered from the journal without a walk. The last should be
/// nearly all of the middle, so the per-copy walks go away (S3).
static RES: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// One walk of a whole noted reservation was made.
pub(super) fn note_reservation_walk() {
    RES[0].fetch_add(1, Relaxed);
}

/// A per-copy asking inside a noted reservation was made.
pub(super) fn note_copy_asking() {
    RES[1].fetch_add(1, Relaxed);
}

/// A per-copy asking inside a noted reservation answered from the journal,
/// with no kernel call.
pub(super) fn note_copy_covered() {
    RES[2].fetch_add(1, Relaxed);
}

/// Counts what an asking there named ([`NAMED`]).
pub(super) fn count(pages: &[(usize, u16)]) {
    let now = crate::frame::current();
    let since = now.saturating_sub(1);
    let (mut ours, mut title) = (0u64, 0u64);
    for &(page, parts) in pages {
        for part in 0..PARTS {
            if parts >> part & 1 == 0 {
                continue;
            }
            let kernel_page = (page * PAGE + part * KERNEL_PAGE) / KERNEL_PAGE;
            if LANDED.since(kernel_page, since, now) {
                ours += 1;
            } else {
                title += 1;
            }
        }
    }
    NAMED[0].fetch_add(ours, Relaxed);
    NAMED[1].fetch_add(title, Relaxed);
}

/// The frame line, once a reservation is noted.
pub(crate) fn line(frames: f64) -> Option<String> {
    if !ANY.load(std::sync::atomic::Ordering::Acquire) {
        return None;
    }
    let per = |a: &AtomicU64| a.swap(0, Relaxed) as f64 / frames.max(1.0);
    let [askings, runs, refused, ns, bytes] = BY.each_ref().map(per);
    let [ours, title] = NAMED.each_ref().map(per);
    let [walks, asks, covered] = RES.each_ref().map(per);
    Some(format!(
        "write watch over the 32-bit private runs per frame (VICTORY_LOW_PRIVATE_WATCH): {askings:.1} askings made run by run \
         ({runs:.1} runs asked, {refused:.1} refused: a view there or a run gone), {:.2} ms in them, {:.0} MB walked; {:.0} 4 KiB pages named written: \
         {ours:.0} landed by us this frame or the last (compared by the refresh, only what differs is sent), {title:.0} the title's; \
         {walks:.1} whole-reservation walks, {asks:.1} per-copy askings inside one ({covered:.1} from the journal)",
        ns / 1e6,
        bytes / 1048576.0,
        ours + title
    ))
}

#[cfg(test)]
mod tests;
