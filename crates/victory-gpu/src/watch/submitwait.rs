//! `VICTORY_GUARD_SUBMIT_WAIT=1` (default off; counts only): the waits for the
//! guards' lock split by who waited.
//!
//! The frame line's "guards' lock per frame, all threads" sums every thread,
//! the title's write faults among them, and cannot say whether a frame would
//! be shorter without the wait. This says how much of it was a submitting
//! thread's: inside its submissions, which a frame waits for; the same thread
//! outside them (the title's own writes on it among those); the kept threads
//! while they do a submission's work (they run side by side, so their sum is
//! an upper bound of what it costs the frame); and all other threads.
//!
//! A submitting thread is one that has sent a submission. Only contended takes
//! are timed, as in the all-threads line, and the waits for a block being
//! opened outside the lock (`guard_lock_split`) are listed beside them.

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// `VICTORY_GUARD_SUBMIT_WAIT=1`, read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_GUARD_SUBMIT_WAIT").is_ok_and(|v| v.trim() == "1"))
}

/// Who waited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Who {
    InSubmission,
    SubmitterOutside,
    Helper,
    Other,
}

thread_local! {
    /// How many submissions' entry points this thread is inside.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    /// It has sent a submission before.
    static SUBMITTER: Cell<bool> = const { Cell::new(false) };
    /// It runs a piece of a submission's work for another thread.
    static HELPING: Cell<bool> = const { Cell::new(false) };
}

fn who(depth: u32, helping: bool, submitter: bool) -> Who {
    if depth > 0 {
        Who::InSubmission
    } else if helping {
        Who::Helper
    } else if submitter {
        Who::SubmitterOutside
    } else {
        Who::Other
    }
}

fn here() -> Who {
    who(DEPTH.get(), HELPING.get(), SUBMITTER.get())
}

/// Per [`Who`]: waits, their nanoseconds, waits for an opening, theirs.
struct Waits {
    by: [[AtomicU64; 4]; 4],
    /// The longest wait inside a submission since the last line.
    longest: AtomicU64,
}

impl Waits {
    const fn new() -> Waits {
        Waits { by: [const { [const { AtomicU64::new(0) }; 4] }; 4], longest: AtomicU64::new(0) }
    }

    fn note(&self, who: Who, opening: bool, ns: u64) {
        let at = 2 * usize::from(opening);
        self.by[who as usize][at].fetch_add(1, Ordering::Relaxed);
        self.by[who as usize][at + 1].fetch_add(ns, Ordering::Relaxed);
        if who == Who::InSubmission && !opening {
            self.longest.fetch_max(ns, Ordering::Relaxed);
        }
    }

    /// The line's text per frame; the counts are taken.
    fn take(&self, frames: f64, submitters: u64) -> String {
        let frames = frames.max(1.0);
        let longest = self.longest.swap(0, Ordering::Relaxed);
        let part = |who: Who| {
            let [n, ns, opens, open_ns] = [0, 1, 2, 3].map(|i| self.by[who as usize][i].swap(0, Ordering::Relaxed) as f64 / frames);
            format!("{n:.1} waits {:.3} ms (and {opens:.1} for an opening {:.3} ms)", ns / 1e6, open_ns / 1e6)
        };
        format!(
            "guards' lock waits by thread per frame (VICTORY_GUARD_SUBMIT_WAIT=1): submitting threads inside submissions {}, longest \
             in the window {:.3} ms; submitting threads outside them {}; a submission's helper threads {}; all other threads {}; \
             threads that have submitted {submitters}",
            part(Who::InSubmission),
            longest as f64 / 1e6,
            part(Who::SubmitterOutside),
            part(Who::Helper),
            part(Who::Other),
        )
    }
}

static WAITS: Waits = Waits::new();
static SUBMITTERS: AtomicU64 = AtomicU64::new(0);

/// While held, this thread is inside a submission.
pub(crate) struct Submitting;

impl Drop for Submitting {
    fn drop(&mut self) {
        DEPTH.set(DEPTH.get().saturating_sub(1));
    }
}

/// Marks this thread as submitting until the guard goes; nothing with the
/// switch off.
pub(crate) fn submitting() -> Option<Submitting> {
    if !on() {
        return None;
    }
    if !SUBMITTER.replace(true) {
        SUBMITTERS.fetch_add(1, Ordering::Relaxed);
    }
    DEPTH.set(DEPTH.get() + 1);
    Some(Submitting)
}

/// Whether this thread is inside a submission (false with the switch off).
pub(crate) fn in_submission() -> bool {
    on() && DEPTH.get() > 0
}

/// While held, this thread does a piece of a submission's work.
pub(crate) struct Helping(bool);

impl Drop for Helping {
    fn drop(&mut self) {
        HELPING.set(self.0);
    }
}

pub(crate) fn helping() -> Helping {
    Helping(HELPING.replace(true))
}

/// A contended take of the guards' lock that began at `began`.
pub(crate) fn note(began: Instant) {
    if on() {
        WAITS.note(here(), false, began.elapsed().as_nanos() as u64);
    }
}

/// A wait for a block being opened outside the lock that began at `began`.
pub(crate) fn note_opening(began: Instant) {
    if on() {
        WAITS.note(here(), true, began.elapsed().as_nanos() as u64);
    }
}

/// For the frame line; `None` with the switch off.
pub(crate) fn line(frames: f64) -> Option<String> {
    on().then(|| WAITS.take(frames, SUBMITTERS.load(Ordering::Relaxed)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_inside_a_submission_comes_first() {
        assert_eq!(who(1, true, true), Who::InSubmission);
        assert_eq!(who(0, true, true), Who::Helper);
        assert_eq!(who(0, false, true), Who::SubmitterOutside);
        assert_eq!(who(0, false, false), Who::Other);
    }

    #[test]
    fn the_line_splits_per_frame_and_starts_over() {
        let waits = Waits::new();
        waits.note(Who::InSubmission, false, 3_000_000);
        waits.note(Who::InSubmission, false, 1_000_000);
        waits.note(Who::InSubmission, true, 9_000_000);
        waits.note(Who::Other, false, 20_000_000);
        let line = waits.take(2.0, 1);
        assert!(line.contains("inside submissions 1.0 waits 2.000 ms (and 0.5 for an opening 4.500 ms), longest in the window 3.000 ms"), "{line}");
        assert!(line.contains("all other threads 0.5 waits 10.000 ms"), "{line}");
        assert!(line.contains("threads that have submitted 1"), "{line}");
        let line = waits.take(2.0, 1);
        assert!(line.contains("inside submissions 0.0 waits 0.000 ms"), "{line}");
        assert!(line.contains("longest in the window 0.000 ms"), "{line}");
    }

    #[test]
    fn marks_nest_and_come_off() {
        DEPTH.set(1);
        {
            let _inner = Submitting;
            DEPTH.set(2);
        }
        assert_eq!(DEPTH.get(), 1);
        DEPTH.set(0);
        {
            let _outer = helping();
            let _again = helping();
            assert!(HELPING.get());
        }
        assert!(!HELPING.get());
    }
}
