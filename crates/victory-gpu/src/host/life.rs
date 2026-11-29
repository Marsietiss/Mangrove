//! STRETCH-CAP-2.md: reads of a submission that no wait covers, and that
//! grow with how long flights stay unlanded (the cap on lists in flight).
//!
//! **Full-set reads** (`VICTORY_FULL_WAIT`, live `full_wait`, default 0).
//! With `VICTORY_LAZY_NARROW` the CPU's reads wait only for the pieces of
//! big copies written lately ([`Line::blocking`]), but whether a placed
//! copy puts its bytes into title memory is decided by every declared
//! write in the air (`free` in `HostList::run_deferred`). A source or
//! destination in the second set and not in the first: title memory is not
//! given the copy, and nothing waits for the flights. A step behind it
//! that reads the destination on the CPU takes the bytes from before the
//! copy, against the rule of [`place`]. The same set lets other CPU reads
//! of bytes flights may write through. `VICTORY_STRETCH_FIX=2` does not
//! close this: its wait begins by the full set and ends by the narrowed
//! one, so with the relay's second stage it ends at once. `1` waits, after
//! the old wait, until the full set holds nothing that the steps not done
//! on the card read on the CPU.
//!
//! **Refreshes of another host copy behind a placed copy**
//! (`VICTORY_PLACED_REFRESH_WAIT`, live `placed_refresh_wait`, default 0).
//! [`place::read_by`] does not count a refresh as a reader. Behind a placed
//! copy that is left to the landing, a refresh of another host copy of its
//! destination takes the bytes from before the copy. `card_steps` refuses
//! that case for its own copies; a placed copy is not looked at, and the
//! other checks see only flights already in the line. `1` waits until the
//! placed copy can be put into title memory. A source written earlier in
//! the same submission is not helped by a wait.
//!
//! `VICTORY_LIFE_CHECK=1` (live `life_check`, default 0) counts both and
//! adds no wait: how many submissions and bytes, the waits of the switches
//! above, the lists in flight at each send (a wait that lowers them can hide
//! any race, so a clean picture counts only if they stay up), and, for what
//! went without a wait, whether the bytes it took differ from title memory
//! once the flights behind them landed. A difference may also be a later
//! write of the title or of a later flight; none is no proof, as big copies
//! are compared late (`VICTORY_LAZY_COMPARE_MB`) and pieces are cut at
//! [`PIECE_MOST`].

use super::*;
use std::sync::atomic::AtomicU64;

type R = (usize, usize);

/// Of a larger piece only this much is kept (counted).
const PIECE_MOST: usize = 64 << 10;
/// Bytes kept in all, and pieces.
const KEPT_MOST: (usize, usize) = (8 << 20, 512);

#[inline]
fn on() -> bool {
    crate::perf::LIFE_CHECK.now() == 1
}

/// A step of a submission, as [`look`] sees it, in the lists' order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Does {
    /// The CPU reads (or, of a copy, writes) title memory; `late`: the
    /// submission is to wait for flights that may write it.
    Cpu { at: R, late: bool },
    /// A copy at its place in a list, into host copy `copy`; `upload`: it
    /// reads its source on the CPU.
    Placed { copy: u64, src: R, dst: R, upload: bool },
    /// Host copy `copy` is brought up to date.
    Refresh { copy: u64, at: R },
}

/// What [`look`] found, as title ranges.
#[derive(Debug, Default, PartialEq, Eq)]
struct Found {
    /// Read on the CPU while flights may write it.
    reads: Vec<R>,
    /// Read on the CPU behind a placed copy left to the landing.
    placed: Vec<R>,
    /// Refreshed into another host copy behind one.
    refreshed: Vec<R>,
}

impl Found {
    /// Whether a wait is due with `full` ([`crate::perf::FULL_WAIT`]) and
    /// `refreshes` ([`crate::perf::PLACED_REFRESH_WAIT`]).
    fn due(&self, full: bool, refreshes: bool) -> bool {
        (full && !(self.reads.is_empty() && self.placed.is_empty())) || (refreshes && !self.refreshed.is_empty())
    }
}

/// The steps of a submission against `written`, all that flights may write
/// (in order, joined): what the wait by the narrowed set does not cover.
fn look(steps: &[Does], written: &[R]) -> Found {
    let meets = |r: R| touches(written, r.0, r.1);
    let cut = |a: R, b: R| (a.0.max(b.0), a.1.min(b.1));
    let mut found = Found::default();
    // Destinations left to the landing so far, by host copy.
    let mut left: Vec<(u64, R)> = Vec::new();
    for step in steps {
        match *step {
            Does::Cpu { at, late } => {
                if late && meets(at) {
                    found.reads.push(at);
                }
                found.placed.extend(left.iter().map(|&(_, d)| cut(d, at)).filter(|r| r.0 < r.1));
            }
            Does::Placed { copy, src, dst, upload } => {
                if upload {
                    if meets(src) {
                        found.reads.push(src);
                    }
                    found.placed.extend(left.iter().map(|&(_, d)| cut(d, src)).filter(|r| r.0 < r.1));
                }
                // As `free` in `HostList::run_deferred`.
                if meets(src) || meets(dst) {
                    left.push((copy, dst));
                }
            }
            Does::Refresh { copy, at } => {
                found.refreshed.extend(left.iter().filter(|d| d.0 != copy).map(|&(_, d)| cut(d, at)).filter(|r| r.0 < r.1));
            }
        }
    }
    found
}

/// The steps of `runs` for [`look`], but for those `taken` by the card.
fn steps_of(runs: &[&HostList], taken: &impl Fn(&HostList, usize) -> bool) -> Vec<Does> {
    let mut out = Vec::new();
    for &list in runs {
        for (i, step) in list.deferred().copies.iter().enumerate() {
            match step {
                Step::Copy(..) | Step::Fill(..) if taken(list, i) => {}
                &Step::Copy(dst, src, len) => {
                    // (As `copy_blocked`: its destination too.)
                    out.push(Does::Cpu { at: (src, src + len), late: !fill_is_titles(src, len) });
                    out.push(Does::Cpu { at: (dst, dst + len), late: true });
                }
                &Step::Fill(_, src, len, _) => {
                    out.push(Does::Cpu { at: (src, src + len), late: !fill_is_titles(src, len) });
                }
                Step::Texture(staging) => {
                    let (at, len) = staging.memory();
                    out.push(Does::Cpu { at: (at, at + len), late: true });
                }
                &Step::Plane((at, len), _) => out.push(Does::Cpu { at: (at, at.saturating_add(len)), late: true }),
                // Flights are not waited for, a placed copy is (`place::read_by`).
                &Step::Host(_, at) => out.push(Does::Cpu { at, late: false }),
                Step::Placed(p) => out.push(Does::Placed {
                    copy: p.shadow.id(),
                    src: (p.src, p.src + p.len),
                    dst: (p.dst, p.dst + p.len),
                    upload: p.reads_upload(),
                }),
                Step::Refresh(shadow, at, len) => out.push(Does::Refresh { copy: shadow.id(), at: (*at, *at + *len) }),
                Step::Run(_) | Step::GpuWrite(..) => {}
            }
        }
    }
    out
}

/// Since the last frame line: submissions waited, microseconds of it.
static WAITED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Lists in flight at a send: how many sends, their sum, the most.
static DEPTH: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Submissions behind flights looked at just before their steps.
static LOOKED: AtomicU64 = AtomicU64::new(0);
const CLASSES: [&str; 3] = ["CPU reads", "reads behind a placed copy", "refreshes of another copy behind a placed copy"];
/// Per class: submissions and bytes not waited for; of them bytes checked
/// and bytes of pieces that differ.
static LET: [[AtomicU64; 4]; 3] = [const { [const { AtomicU64::new(0) }; 4] }; 3];
/// Pieces cut or not kept, and not readable.
static LEFT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// With the two wait switches, after the old wait: waits for the flights
/// they name. Whether it waited (title memory was written: the write watch
/// is asked again). Nothing is looked at with both off.
pub(super) fn wait(runs: &[&HostList], taken: impl Fn(&HostList, usize) -> bool) -> bool {
    let full = crate::perf::FULL_WAIT.now() == 1;
    let refreshes = crate::perf::PLACED_REFRESH_WAIT.now() == 1;
    if !(full || refreshes) || !relay_exact() {
        return false;
    }
    let written = line().written.clone();
    if written.is_empty() {
        return false;
    }
    let steps = steps_of(runs, &taken);
    if !look(&steps, &written).due(full, refreshes) {
        return false;
    }
    let began = std::time::Instant::now();
    relay_wait(WHY_READ, |line| !look(&steps, &line.written).due(full, refreshes));
    if on() {
        WAITED[0].fetch_add(1, Ordering::Relaxed);
        WAITED[1].fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
    }
    true
}

/// Title bytes a step takes, and when title memory must hold the right ones.
struct Note {
    at: usize,
    bytes: Vec<u8>,
    class: usize,
    /// The last submission that may write them.
    upto: u64,
}

static NOTES: Mutex<Vec<Note>> = Mutex::new(Vec::new());

/// [`on`]: just before the steps of submission `number` run, what they take
/// without a wait, with `air` as `run_deferred` gets it. Adds no wait.
pub(super) fn note(runs: &[&HostList], air: &[R], number: u64, taken: impl Fn(&HostList, usize) -> bool) {
    if !on() {
        return;
    }
    check(FINISHED.load(Ordering::Acquire));
    if air.is_empty() {
        return;
    }
    LOOKED.fetch_add(1, Ordering::Relaxed);
    let found = look(&steps_of(runs, &taken), air);
    for (class, mut ranges) in [found.reads, found.placed, found.refreshed].into_iter().enumerate() {
        if ranges.is_empty() {
            continue;
        }
        join_ranges(&mut ranges, []);
        LET[class][0].fetch_add(1, Ordering::Relaxed);
        LET[class][1].fetch_add(ranges.iter().map(|r| (r.1 - r.0) as u64).sum::<u64>(), Ordering::Relaxed);
        // Flights ahead of this submission write the first; its own placed
        // copy writes the others.
        let upto = if class == 0 { number - 1 } else { number };
        for (from, to) in ranges {
            keep(from, to, class, upto);
        }
    }
}

fn keep(from: usize, to: usize, class: usize, upto: u64) {
    let mut bytes = vec![0u8; (to - from).min(PIECE_MOST)];
    if bytes.len() < to - from {
        LEFT[0].fetch_add(1, Ordering::Relaxed);
    }
    if !read_into(from as *const u8, &mut bytes) {
        LEFT[1].fetch_add(1, Ordering::Relaxed);
        return;
    }
    let mut notes = NOTES.lock().unwrap_or_else(|e| e.into_inner());
    if notes.len() >= KEPT_MOST.1 || notes.iter().map(|n| n.bytes.len()).sum::<usize>() + bytes.len() > KEPT_MOST.0 {
        LEFT[0].fetch_add(1, Ordering::Relaxed);
        return;
    }
    notes.push(Note { at: from, bytes, class, upto });
}

/// Compares what [`note`] kept for submissions up to `finished` (landed).
fn check(finished: u64) {
    let due: Vec<Note> = {
        let mut notes = NOTES.lock().unwrap_or_else(|e| e.into_inner());
        let (due, rest): (Vec<Note>, Vec<Note>) = std::mem::take(&mut *notes).into_iter().partition(|n| n.upto <= finished);
        *notes = rest;
        due
    };
    for note in due {
        let mut now = vec![0u8; note.bytes.len()];
        if !read_into(note.at as *const u8, &mut now) {
            LEFT[1].fetch_add(1, Ordering::Relaxed);
            continue;
        }
        LET[note.class][2].fetch_add(now.len() as u64, Ordering::Relaxed);
        if now != note.bytes {
            LET[note.class][3].fetch_add(now.len() as u64, Ordering::Relaxed);
        }
    }
}

/// `flying` lists are in flight behind a send.
pub(super) fn sent(flying: usize) {
    if on() {
        DEPTH[0].fetch_add(1, Ordering::Relaxed);
        DEPTH[1].fetch_add(flying as u64, Ordering::Relaxed);
        DEPTH[2].fetch_max(flying as u64, Ordering::Relaxed);
    }
}

/// The frame line.
pub(super) fn log(frames: f64) {
    let drain = |s: &AtomicU64| s.swap(0, Ordering::Relaxed);
    let waited = WAITED.each_ref().map(drain);
    let depth = DEPTH.each_ref().map(drain);
    let looked = drain(&LOOKED);
    let let_go = LET.each_ref().map(|c| c.each_ref().map(drain));
    let left = LEFT.each_ref().map(drain);
    if !on() {
        // (What was kept while it was on is old by the time it is on again.)
        NOTES.lock().unwrap_or_else(|e| e.into_inner()).clear();
        return;
    }
    if frames <= 0.0 {
        return;
    }
    let f = |n: u64| n as f64 / frames;
    let kb = |n: u64| n as f64 / 1024.0 / frames;
    let per: Vec<String> = CLASSES
        .iter()
        .zip(&let_go)
        .map(|(name, c)| {
            format!("{name}: {:.2} submissions ({:.1} KB), checked {:.1} KB, DIFFERS {:.1} KB", f(c[0]), kb(c[1]), kb(c[2]), kb(c[3]))
        })
        .collect();
    tracing::info!(
        "life check per frame (VICTORY_LIFE_CHECK; cap {}, full_wait {}, placed_refresh_wait {}): lists in flight at a send mean {:.1} \
         most {}; waits added {:.2}, {:.2} ms; taken without a wait, {:.2} submissions looked at: {}; pieces cut or not kept {:.2}, \
         unreadable {:.2}",
        late_most_asked(),
        crate::perf::FULL_WAIT.now(),
        crate::perf::PLACED_REFRESH_WAIT.now(),
        depth[1] as f64 / depth[0].max(1) as f64,
        depth[2],
        f(waited[0]),
        waited[1] as f64 / 1000.0 / frames,
        f(looked),
        per.join("; "),
        f(left[0]),
        f(left[1]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: R = (100, 200);
    const DST: R = (1000, 1100);
    const PLACED: Does = Does::Placed { copy: 1, src: SRC, dst: DST, upload: false };

    #[test]
    fn a_read_the_narrowed_set_lets_go_is_found_by_the_full_one() {
        let steps = [Does::Cpu { at: (40, 60), late: true }];
        // The narrowed set: another piece of the same copy.
        assert_eq!(look(&steps, &[(0, 10)]), Found::default());
        let found = look(&steps, &[(0, 4096)]);
        assert_eq!(found.reads, vec![(40, 60)]);
        assert!(found.due(true, false) && !found.due(false, true) && !found.due(false, false));
    }

    #[test]
    fn a_placed_copy_left_to_the_landing_is_read_only_behind_it() {
        let read = Does::Cpu { at: (1050, 1200), late: true };
        // Flights may write its source only.
        let air = [(150, 160)];
        assert_eq!(look(&[read, PLACED], &air), Found::default());
        let found = look(&[PLACED, read], &air);
        assert!(found.reads.is_empty());
        assert_eq!(found.placed, vec![(1050, 1100)]);
        assert!(found.due(true, false) && !found.due(false, true));
        // Nothing in the air at either end: title memory has the copy.
        assert_eq!(look(&[PLACED, read], &[(5000, 6000)]), Found::default());
        // A step flights are not waited for reads it too.
        assert_eq!(look(&[PLACED, Does::Cpu { at: (1000, 1010), late: false }], &air).placed, vec![(1000, 1010)]);
    }

    #[test]
    fn only_a_refresh_of_another_copy_behind_it_takes_the_older_bytes() {
        let air = [(150, 160)];
        let refresh = |copy| Does::Refresh { copy, at: (900, 1020) };
        assert_eq!(look(&[PLACED, refresh(1)], &air), Found::default());
        assert_eq!(look(&[refresh(2), PLACED], &air), Found::default());
        let found = look(&[PLACED, refresh(2)], &air);
        assert_eq!(found.refreshed, vec![(1000, 1020)]);
        assert!(found.due(false, true) && !found.due(true, false));
        // The flights landed.
        assert!(!look(&[PLACED, refresh(2)], &[]).due(true, true));
    }

    #[test]
    fn a_placed_copy_out_of_upload_memory_reads_its_source() {
        let from_cpu = Does::Placed { copy: 1, src: SRC, dst: DST, upload: true };
        assert_eq!(look(&[from_cpu], &[SRC]).reads, vec![SRC]);
        assert!(look(&[PLACED], &[SRC]).reads.is_empty());
    }
}
