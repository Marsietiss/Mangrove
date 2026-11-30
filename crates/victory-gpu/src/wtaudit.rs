//! `VICTORY_WRITE_TRACK_AUDIT=1` (default off): what tracking the title's
//! writes costs, split by the memory the title asked for
//! ([`crate::allocclass`]): write faults on guarded blocks and the time in
//! them, protection changes (guarding and opening), pages the kernel's write
//! watch reports written, 64 KiB blocks written a frame, and title bytes
//! copied into host copies.
//!
//! Why: the title writes memory the card reads in more than one way. Cached
//! memory the GPU does not snoop it must flush itself before the GPU reads it
//! (so a hook on its flush routine could stand for the guards there); cached
//! GPU-coherent and write-combined memory it need not.
//!
//! A line every 5 s, target `victory_gpu::wtaudit`. Off, one cached look at
//! the environment per hook and nothing else. The numbers are for sizing,
//! not for timing: with it on every copy run is timed.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::allocclass::{ALLOC, Attrs};

const BLOCK: usize = crate::watch::PAGE;
const KERNEL_PAGE: u64 = 4096;
const MB: f64 = (1u64 << 20) as f64;

/// `VICTORY_WRITE_TRACK_AUDIT=1`, read once ([`crate::watch::install`] reads
/// it before its handler can).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_WRITE_TRACK_AUDIT").is_ok_and(|v| v.trim() == "1"))
}

pub(crate) const CLASSES: usize = 6;
const NAMES: [&str; CLASSES] = [
    "cached, GPU not coherent",
    "cached, GPU coherent",
    "write-combined",
    "no GPU access",
    "XMemAlloc cached",
    "not recorded",
];
const NOT_RECORDED: usize = 5;

/// The class of memory with `attrs`. The GPU bits are the console
/// protection's shifted down by 11: 0x40 is coherent, 0x3e any access.
pub(crate) fn class_of(attrs: Option<Attrs>) -> usize {
    let Some(a) = attrs else { return NOT_RECORDED };
    if a.is_wc() {
        2
    } else if a.source == ALLOC {
        if a.memtype == 0 { 3 } else { 4 }
    } else if a.gpu & 0x40 != 0 {
        1
    } else if a.gpu & 0x3e != 0 {
        0
    } else {
        3
    }
}

/// The class at `address`, without waiting: for the fault handler.
fn class_now(address: usize) -> usize {
    class_of(crate::allocclass::range_try(address).map(|(_, _, a)| a))
}

/// What is counted for each class.
#[derive(Clone, Copy)]
enum What {
    Faults,
    FaultNs,
    /// Faults that found the block open already, or waited for its opening.
    Spurious,
    /// Stores done beside the guards (`VICTORY_STORE_BESIDE`).
    Beside,
    GuardCalls,
    GuardBlocks,
    OpenCalls,
    OpenBlocks,
    /// 4 KiB pages the write watch reported written.
    WatchPages,
    CopyRuns,
    CopyBytes,
    CopyNs,
}

const WHATS: usize = 12;
static COUNTS: [[AtomicU64; CLASSES]; WHATS] = [const { [const { AtomicU64::new(0) }; CLASSES] }; WHATS];

fn add(what: What, class: usize, n: u64) {
    COUNTS[what as usize][class].fetch_add(n, Relaxed);
}

/// Blocks faulted on since the last frame began: filled by the fault handler,
/// so a fixed ring and no lock.
const RING: usize = 1 << 14;
static FAULTED: [AtomicUsize; RING] = [const { AtomicUsize::new(0) }; RING];
static FAULTED_N: AtomicUsize = AtomicUsize::new(0);

/// Pages the write watch reported since the last frame began (block number,
/// written 4 KiB parts).
static WATCHED: Mutex<Vec<(usize, u16)>> = Mutex::new(Vec::new());

/// A write fault at `at` opened its block; `began` when the handler took it.
pub(crate) fn fault(at: usize, began: Option<Instant>) {
    let Some(began) = began else { return };
    let class = class_now(at);
    add(What::Faults, class, 1);
    add(What::FaultNs, class, began.elapsed().as_nanos() as u64);
    let i = FAULTED_N.fetch_add(1, Relaxed);
    if i < RING {
        FAULTED[i].store(at / BLOCK, Relaxed);
    }
}

/// A write fault found its block open, or another thread opening it.
pub(crate) fn spurious(at: usize) {
    if on() {
        add(What::Spurious, class_now(at), 1);
    }
}

/// A faulting store was done beside the guards.
pub(crate) fn beside(at: usize) {
    if on() {
        add(What::Beside, class_now(at), 1);
    }
}

/// `blocks` blocks from `block` on were made read-only (`guard`) or writable,
/// by one protection change.
pub(crate) fn protected(block: usize, blocks: usize, guard: bool) {
    if !on() {
        return;
    }
    let class = class_now(block * BLOCK);
    let (calls, count) = if guard { (What::GuardCalls, What::GuardBlocks) } else { (What::OpenCalls, What::OpenBlocks) };
    add(calls, class, 1);
    add(count, class, blocks as u64);
}

/// The write watch reported these pages (block number, written 4 KiB parts).
pub(crate) fn watch_written(pages: &[(usize, u16)]) {
    if !on() || pages.is_empty() {
        return;
    }
    WATCHED.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(pages);
}

/// Times a copy of title memory into a host copy; counted when dropped.
pub(crate) fn copying(from: usize, bytes: usize) -> Option<Copying> {
    on().then(|| Copying { from, bytes, began: Instant::now() })
}

pub(crate) struct Copying {
    from: usize,
    bytes: usize,
    began: Instant,
}

impl Drop for Copying {
    fn drop(&mut self) {
        let ns = self.began.elapsed().as_nanos() as u64;
        let class = class_of(crate::allocclass::class_at(self.from));
        add(What::CopyRuns, class, 1);
        add(What::CopyBytes, class, self.bytes as u64);
        add(What::CopyNs, class, ns);
    }
}

/// The blocks written in the frames of one line.
#[derive(Default)]
pub(crate) struct Written {
    frames: u64,
    /// Per class: blocks written in a frame, summed over the frames, and
    /// every block written at all.
    in_frames: [u64; CLASSES],
    ever: [HashSet<usize>; CLASSES],
    /// Faults past the ring's room.
    lost: u64,
}

impl Written {
    /// One frame's writes: the blocks faulted on and those the write watch
    /// reported; `class` names a block's.
    pub(crate) fn frame(
        &mut self,
        faulted: impl Iterator<Item = usize>,
        watched: &[(usize, u16)],
        class: impl Fn(usize) -> usize,
    ) -> [u64; CLASSES] {
        let mut now: HashSet<usize> = faulted.collect();
        let mut pages = [0u64; CLASSES];
        for &(block, parts) in watched {
            now.insert(block);
            pages[class(block)] += u64::from(parts.count_ones());
        }
        self.frames += 1;
        for block in now {
            let c = class(block);
            self.in_frames[c] += 1;
            self.ever[c].insert(block);
        }
        pages
    }
}

struct Line {
    since: Instant,
    written: Written,
}

static LINE: Mutex<Option<Line>> = Mutex::new(None);

/// A frame began (the title's frame wait).
pub(crate) fn frame_begun() {
    if !on() {
        return;
    }
    let n = FAULTED_N.swap(0, Relaxed);
    let watched = std::mem::take(&mut *WATCHED.lock().unwrap_or_else(|e| e.into_inner()));
    let mut line = LINE.lock().unwrap_or_else(|e| e.into_inner());
    let line = line.get_or_insert_with(|| Line { since: Instant::now(), written: Written::default() });
    let faulted = FAULTED.iter().take(n.min(RING)).map(|b| b.load(Relaxed));
    let class = |block: usize| class_of(crate::allocclass::class_at(block * BLOCK));
    let pages = line.written.frame(faulted, &watched, class);
    for (c, n) in pages.into_iter().enumerate() {
        add(What::WatchPages, c, n);
    }
    line.written.lost += n.saturating_sub(RING) as u64;
    let seconds = line.since.elapsed().as_secs_f64();
    if seconds < 5.0 {
        return;
    }
    let counts: [[u64; CLASSES]; WHATS] = std::array::from_fn(|w| std::array::from_fn(|c| COUNTS[w][c].swap(0, Relaxed)));
    tracing::info!(
        frame = crate::frame::current(),
        "write tracking by memory class (VICTORY_WRITE_TRACK_AUDIT=1), per frame over {} frames in {seconds:.1} s: {}{}",
        line.written.frames,
        text(&counts, &line.written),
        if line.written.lost > 0 { format!("; {} faults past the ring", line.written.lost) } else { String::new() },
    );
    line.since = Instant::now();
    line.written = Written::default();
}

/// The classes' parts of the line.
fn text(counts: &[[u64; CLASSES]; WHATS], written: &Written) -> String {
    let frames = written.frames.max(1) as f64;
    let per = |what: What, c: usize| counts[what as usize][c] as f64 / frames;
    let parts: Vec<String> = (0..CLASSES)
        .filter(|&c| counts.iter().any(|w| w[c] > 0) || written.in_frames[c] > 0)
        .map(|c| {
            format!(
                "[{}: {:.1} faults ({:.3} ms) and {:.1} found open, {:.1} stores beside; guarded {:.1} calls {:.1} blocks, \
                 opened {:.1} calls {:.1} blocks; write watch {:.2} MB; {:.1} blocks of 64 KiB written ({} different in the line); \
                 copied in {:.2} MB in {:.1} runs, {:.3} ms of threads]",
                NAMES[c],
                per(What::Faults, c),
                per(What::FaultNs, c) / 1e6,
                per(What::Spurious, c),
                per(What::Beside, c),
                per(What::GuardCalls, c),
                per(What::GuardBlocks, c),
                per(What::OpenCalls, c),
                per(What::OpenBlocks, c),
                per(What::WatchPages, c) * KERNEL_PAGE as f64 / MB,
                written.in_frames[c] as f64 / frames,
                written.ever[c].len(),
                per(What::CopyBytes, c) / MB,
                per(What::CopyRuns, c),
                per(What::CopyNs, c) / 1e6,
            )
        })
        .collect();
    if parts.is_empty() { "nothing written".to_string() } else { parts.join(" ") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocclass::{PHYSICAL, VIRTUAL};

    /// The console protections the title asks for, as the classes split them.
    #[test]
    fn classes_follow_the_protection_the_title_asked_for() {
        let view = |protect: u32| Attrs::of_virtual(false, true, 0x23, protect);
        // Read-write; GPU read-write: cached, not coherent.
        assert_eq!(class_of(Some(view(0x2004))), 0);
        // With the coherent bit (0x20000).
        assert_eq!(class_of(Some(view(0x2_2004))), 1);
        // Write-combined (0x400), whatever the GPU may.
        assert_eq!(class_of(Some(view(0x2404))), 2);
        assert_eq!(class_of(Some(view(0x4_2404))), 2);
        // No GPU bits; GPU no access (0x800).
        assert_eq!(class_of(Some(view(0x4))), 3);
        assert_eq!(class_of(Some(view(0x804))), 3);
        // Pages mapped into a view carry the view's bits.
        let pages = Attrs { source: PHYSICAL, gpu: view(0x2004).gpu, ..Attrs::default() };
        assert_eq!(class_of(Some(pages)), 0);
        assert_eq!(class_of(Some(Attrs { source: VIRTUAL, gpu: 0x2, ..Attrs::default() })), 0);
        assert_eq!(class_of(Some(Attrs { source: ALLOC, ..Attrs::default() })), 3);
        assert_eq!(class_of(Some(Attrs { source: ALLOC, memtype: 3, ..Attrs::default() })), 4);
        assert_eq!(class_of(Some(Attrs { source: ALLOC, memtype: 1, ..Attrs::default() })), 2);
        assert_eq!(class_of(None), NOT_RECORDED);
    }

    #[test]
    fn a_block_counts_once_a_frame_however_it_was_found_written() {
        let class = |block: usize| usize::from(block >= 100);
        let mut written = Written::default();
        // Block 1 faulted twice and was reported by the watch; 100 reported.
        let pages = written.frame([1, 1, 2].into_iter(), &[(1, 0b11), (100, 0b1)], class);
        assert_eq!(pages, [2, 1, 0, 0, 0, 0]);
        written.frame([1].into_iter(), &[], class);
        assert_eq!(written.frames, 2);
        assert_eq!(written.in_frames, [3, 1, 0, 0, 0, 0]);
        assert_eq!(written.ever[0].len(), 2);
        let mut counts = [[0u64; CLASSES]; WHATS];
        counts[What::CopyBytes as usize][0] = 4 << 20;
        counts[What::Faults as usize][1] = 6;
        let line = text(&counts, &written);
        assert!(line.contains("[cached, GPU not coherent: 0.0 faults"), "{line}");
        assert!(line.contains("1.5 blocks of 64 KiB written (2 different in the line); copied in 2.00 MB"), "{line}");
        assert!(line.contains("[cached, GPU coherent: 3.0 faults"), "{line}");
        assert!(!line.contains("write-combined"), "{line}");
    }
}
