//! Where the title's CPU meets the previous frame's flights
//! (`VICTORY_THROTTLE_PROBE=1`; off by default, then one load per call),
//! beside `frame_throttle`.
//!
//! Per frame line: the title's writes that fault on a guarded block or are
//! done beside its guard (`crate::watch`'s handler: the block's opening, or a
//! store put in beside it), and of them those that hit a 64 KiB block that a
//! flight still in the air reads or writes, by the flight's frame: the
//! previous one (the title's frame minus one), older, or the title's own.
//! For the previous frame it says whether the flight writes that block when
//! it lands (a copy-back, read-back, bottom-of-pipe write, a copy done on the
//! card) or only read it when it was prepared (refreshes, fills, the title's
//! buffer copies, textures, movie planes, copies at their place), and names
//! the blocks hit most. What the kernel's write watch sees (no fault) is not
//! counted.
//!
//! The handler only ever tries the lock: a write while it is held is
//! counted as not looked at.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// The unit looked at (the console's page, `crate::watch::PAGE`).
const BLOCK: usize = 64 << 10;

/// Flights kept at most (the oldest go first).
const KEPT: usize = 4096;

/// Whether the probe is on (`VICTORY_THROTTLE_PROBE=1`).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_THROTTLE_PROBE").is_some_and(|v| v == "1"))
}

/// One flight in the air: its frame, its mark, the blocks (first, last) it
/// read when prepared and those it writes when it lands, joined.
struct Entry {
    frame: u64,
    mark: u64,
    reads: Vec<(usize, usize)>,
    writes: Vec<(usize, usize)>,
}

/// [`Probe::counts`]' places.
const WROTE: usize = 0;
const PREV_WRITES: usize = 1;
const PREV_READS: usize = 2;
const OLDER: usize = 3;
const OWN: usize = 4;
const BUSY: usize = 5;
const FLIGHTS: usize = 6;
const COUNTS: usize = 7;

/// Blocks hit most, kept per line.
const TOP: usize = 16;

pub(crate) struct Probe {
    air: Mutex<VecDeque<Entry>>,
    landed: AtomicU64,
    counts: [AtomicU64; COUNTS],
    top: [(AtomicUsize, AtomicU64); TOP],
}

/// What one write hit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Hit {
    pub(crate) prev_writes: bool,
    pub(crate) prev_reads: bool,
    pub(crate) older: bool,
    pub(crate) own: bool,
    pub(crate) busy: bool,
}

/// `ranges` (address, end) as 64 KiB blocks (first, last), in order, joined.
fn blocks(ranges: impl IntoIterator<Item = (usize, usize)>) -> Vec<(usize, usize)> {
    let mut b: Vec<(usize, usize)> =
        ranges.into_iter().filter(|r| r.0 < r.1).map(|(from, to)| (from / BLOCK, (to - 1) / BLOCK)).collect();
    b.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(b.len());
    for (first, last) in b {
        match out.last_mut() {
            Some(l) if first <= l.1 + 1 => l.1 = l.1.max(last),
            _ => out.push((first, last)),
        }
    }
    out
}

fn has(blocks: &[(usize, usize)], block: usize) -> bool {
    let at = blocks.partition_point(|b| b.1 < block);
    blocks.get(at).is_some_and(|b| b.0 <= block)
}

impl Probe {
    pub(crate) const fn new() -> Self {
        Self {
            air: Mutex::new(VecDeque::new()),
            landed: AtomicU64::new(0),
            counts: [const { AtomicU64::new(0) }; COUNTS],
            top: [const { (AtomicUsize::new(0), AtomicU64::new(0)) }; TOP],
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<Entry>> {
        self.air.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn prune(air: &mut VecDeque<Entry>, landed: u64) {
        while air.front().is_some_and(|e| e.mark <= landed) || air.len() > KEPT {
            air.pop_front();
        }
    }

    /// A flight of frame `frame` entered the line, landed at `mark` (marks
    /// only go up): the title memory it read when prepared and writes when
    /// it lands.
    pub(crate) fn flight(
        &self,
        frame: u64,
        mark: u64,
        reads: impl IntoIterator<Item = (usize, usize)>,
        writes: impl IntoIterator<Item = (usize, usize)>,
    ) {
        let (reads, writes) = (blocks(reads), blocks(writes));
        self.counts[FLIGHTS].fetch_add(1, Relaxed);
        let mut air = self.lock();
        Self::prune(&mut air, self.landed.load(Relaxed));
        if reads.is_empty() && writes.is_empty() {
            return;
        }
        air.push_back(Entry { frame, mark, reads, writes });
    }

    /// `n` things of the line have landed.
    pub(crate) fn landed(&self, n: u64) {
        self.landed.fetch_max(n, Relaxed);
        if let Ok(mut air) = self.air.try_lock() {
            Self::prune(&mut air, n);
        }
    }

    /// The title wrote `at` while giving lists for frame `frame` (its
    /// presents plus one). Never waits.
    pub(crate) fn wrote(&self, at: usize, frame: u64) -> Hit {
        self.counts[WROTE].fetch_add(1, Relaxed);
        let mut hit = Hit::default();
        let Ok(air) = self.air.try_lock() else {
            self.counts[BUSY].fetch_add(1, Relaxed);
            hit.busy = true;
            return hit;
        };
        let landed = self.landed.load(Relaxed);
        let block = at / BLOCK;
        let prev = frame.saturating_sub(1);
        for e in air.iter().filter(|e| e.mark > landed) {
            let writes = has(&e.writes, block);
            let touches = writes || has(&e.reads, block);
            if !touches {
                continue;
            }
            match e.frame {
                f if f == prev && writes => hit.prev_writes = true,
                f if f == prev => hit.prev_reads = true,
                f if f < prev => hit.older = true,
                _ => hit.own = true,
            }
        }
        drop(air);
        for (on, at) in [(hit.prev_writes, PREV_WRITES), (hit.prev_reads, PREV_READS), (hit.older, OLDER), (hit.own, OWN)] {
            if on {
                self.counts[at].fetch_add(1, Relaxed);
            }
        }
        if hit.prev_writes || hit.prev_reads {
            self.top_add(block);
        }
        hit
    }

    fn top_add(&self, block: usize) {
        let key = block + 1;
        let start = key.wrapping_mul(0x9e37_79b9) % TOP;
        for i in 0..TOP {
            let (b, n) = &self.top[(start + i) % TOP];
            match b.compare_exchange(0, key, Relaxed, Relaxed) {
                Ok(_) => {
                    n.fetch_add(1, Relaxed);
                    return;
                }
                Err(k) if k == key => {
                    n.fetch_add(1, Relaxed);
                    return;
                }
                Err(_) => {}
            }
        }
    }

    /// The counts since the last call (and the blocks hit most, address and
    /// writes), cleared.
    fn take(&self) -> ([u64; COUNTS], Vec<(usize, u64)>) {
        let counts = std::array::from_fn(|i| self.counts[i].swap(0, Relaxed));
        let mut top: Vec<(usize, u64)> = self
            .top
            .iter()
            .filter_map(|(b, n)| {
                let key = b.swap(0, Relaxed);
                let n = n.swap(0, Relaxed);
                (key != 0 && n > 0).then(|| ((key - 1) * BLOCK, n))
            })
            .collect();
        top.sort_unstable_by_key(|a| std::cmp::Reverse(a.1));
        top.truncate(4);
        (counts, top)
    }
}

static PROBE: Probe = Probe::new();

/// A flight of the title's frame `frame` entered the line, landed at `mark`.
pub(crate) fn flight(
    frame: u64,
    mark: u64,
    reads: impl IntoIterator<Item = (usize, usize)>,
    writes: impl IntoIterator<Item = (usize, usize)>,
) {
    if on() {
        PROBE.flight(frame, mark, reads, writes);
    }
}

/// `n` things of the line have landed.
pub(crate) fn landed(n: u64) {
    if on() {
        PROBE.landed(n);
    }
}

/// The title wrote `at` (a guarded block opened, or a store put in beside
/// its guard). From the fault handler: never waits.
pub(crate) fn wrote(at: usize) {
    if on() {
        PROBE.wrote(at, crate::queue::issued() + 1);
    }
}

/// For the frame line.
pub(crate) fn line(frames: f64) {
    if !on() {
        return;
    }
    let (c, top) = PROBE.take();
    let per = |n: u64| n as f64 / frames.max(1.0);
    let top: Vec<String> = top.iter().map(|(at, n)| format!("{at:#x} x{n}")).collect();
    tracing::info!(
        "throttle probe per frame (VICTORY_THROTTLE_PROBE=1): title writes that opened a guarded block or went beside it \
         {:.1}; of them on a block a flight in the air of the previous frame writes when it lands {:.2}, only read when it \
         was prepared {:.2}; of an older frame {:.2}; of the title's own frame {:.2}; not looked at (busy) {:.2}; flights \
         {:.1}; blocks hit most (previous frame): {}",
        per(c[WROTE]),
        per(c[PREV_WRITES]),
        per(c[PREV_READS]),
        per(c[OLDER]),
        per(c[OWN]),
        per(c[BUSY]),
        per(c[FLIGHTS]),
        if top.is_empty() { "none".to_owned() } else { top.join(", ") },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A write is told apart by the frame of the flight in the air whose
    /// blocks it hits, and by whether that flight writes or only read them;
    /// landed flights are not counted.
    #[test]
    fn writes_are_told_by_the_frame_and_kind_of_the_flight_they_hit() {
        let p = Probe::new();
        const B: usize = BLOCK;
        // Frame 4: one flight that read block 10 and writes block 20.
        p.flight(4, 5, [(10 * B, 10 * B + 8)], [(20 * B + 100, 21 * B)]);
        // Frame 3: one that writes block 30. Frame 5: one that read 40.
        p.flight(3, 3, [], [(30 * B, 30 * B + 1)]);
        p.flight(5, 7, [(40 * B, 40 * B + 1)], []);
        // The title gives frame 5: the previous frame is 4.
        assert_eq!(p.wrote(20 * B + 7, 5), Hit { prev_writes: true, ..Hit::default() });
        assert_eq!(p.wrote(10 * B, 5), Hit { prev_reads: true, ..Hit::default() });
        assert_eq!(p.wrote(30 * B + 9, 5), Hit { older: true, ..Hit::default() });
        assert_eq!(p.wrote(40 * B, 5), Hit { own: true, ..Hit::default() });
        assert_eq!(p.wrote(50 * B, 5), Hit::default());
        // Up to mark 5 landed: frames 3 and 4 are not in the air any more.
        p.landed(5);
        assert_eq!(p.wrote(20 * B, 5), Hit::default());
        assert_eq!(p.wrote(40 * B, 5), Hit { own: true, ..Hit::default() });
        let (c, top) = p.take();
        assert_eq!((c[WROTE], c[PREV_WRITES], c[PREV_READS], c[OLDER], c[OWN], c[FLIGHTS]), (7, 1, 1, 1, 2, 3));
        assert_eq!(top.len(), 2);
        assert!(top.iter().any(|&(at, n)| at == 20 * B && n == 1));
        assert_eq!(p.take().0[WROTE], 0, "cleared");
    }

    /// The handler's path never waits: with the lock held elsewhere a write
    /// is counted as not looked at.
    #[test]
    fn a_write_while_the_lock_is_held_is_not_waited_for() {
        let p = Probe::new();
        p.flight(1, 9, [], [(0, BLOCK)]);
        let held = p.lock();
        let began = std::time::Instant::now();
        assert!(p.wrote(0, 2).busy);
        assert!(began.elapsed() < std::time::Duration::from_millis(100));
        drop(held);
        assert!(p.wrote(0, 2).prev_writes);
    }

    #[test]
    fn blocks_join_and_find() {
        let b = blocks([(3 * BLOCK, 3 * BLOCK + 1), (BLOCK, 2 * BLOCK), (2 * BLOCK, 2 * BLOCK + 5), (9, 9)]);
        assert_eq!(b, vec![(1, 3)]);
        assert!(has(&b, 1) && has(&b, 3) && !has(&b, 0) && !has(&b, 4));
        // The probe is off unless asked for.
        if std::env::var_os("VICTORY_THROTTLE_PROBE").is_none() {
            assert!(!on());
        }
    }
}
