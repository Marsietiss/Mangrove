//! The present as a drain (`VICTORY_PRESENT_DRAIN`, live `present_drain`,
//! default 0: the old path).
//!
//! With the present sent ahead ([`super::late_free_present`]) the thread
//! that prepares submissions goes on with frame N+1 while frame N's flights
//! are still on the card. Testers of trustno1-coder/VIctory-NVIDIA#2185
//! found that this cross-frame overlap is what brings the one-frame
//! stretched polygons: overlap inside one frame (about 17 flights, a cap of
//! 256 lists) was clean, and so was the title recording frame N+1 while N
//! ran; what broke was frame N+1 being prepared and sent before frame N had
//! landed. Their local patch (bemfavivaEC807E52, reproduced by MagroDaniel)
//! sends the present through the synchronous path, so each present settles
//! every flight in the air once: 0 broken polygons over 6,913 DLSS frames
//! at 256 lists on an RTX 4090, 0/100 on an RTX 3070.
//!
//! What it does here, with the switch at 1:
//! - [`super::Host::present_planes`] takes the synchronous path: the copy to
//!   the back buffer is run and waited for, and before it every flight in
//!   the air is settled (timed here as the drain).
//! - The line of the thread that prepares submissions (`queue::behind`)
//!   ends at its first present until that present has been done, so no
//!   entry the title gave after the present (frame N+1) is prepared or
//!   taken along before the drain. If nothing before the present can go for
//!   [`HOLD_MS`], what is behind it is let through (counted), so the line
//!   never stands for good.
//! - The cap on lists in the air (`late_wait_lists`) still holds inside a
//!   frame; with the drain it can be raised (`VICTORY_LATE_WAIT_LISTS_UNLOCK=1`).
//!
//! At 2 (not the testers' patch; ours, from the console's frame contract):
//! the card and the thread that prepares submissions still overlap frames,
//! but the title's present of frame F returns only once frame
//! F-[`gate_frames`] has landed ([`gate`]). On the console the frame period
//! bounds how far the title records ahead of the card, and a frame begun
//! early cannot present before its origin, which waits for past frames to
//! finish (`id3d12device_waitframeeventx.md`, `id3d12device_setframeintervalx.md`);
//! our origin and flip events are clock ticks and our present returns once
//! the one before it was handed to the card. If 2 is clean, the cross-frame
//! state is title memory the title rewrites for frame F+1 while an older
//! frame's flights still read or land it; if only 1 is, it is ours (what
//! preparing frame N+1 changes while frame N is on the card).
//!
//! Counted per frame whatever the switch: the peak of lists in the air, the
//! settles inside the frame (and their wait), with 1 the wait of the drain
//! at the present, with 2 the title's wait at the gate.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// How long the line stands behind a present that cannot go before what is
/// behind it is let through (`queue::behind`).
pub(crate) const HOLD_MS: u64 = 250;

/// Whether presents drain the flights now (level 1).
pub(crate) fn on() -> bool {
    crate::perf::present_drain() == 1
}

/// Level 2: how many frames before the one presented may be unlanded when
/// the title's present returns (`VICTORY_PRESENT_GATE_FRAMES`, 1 to 3; 1).
/// The title's frame period P would allow P-1 (our log: period 3, so 2).
pub(crate) fn gate_frames() -> u64 {
    static N: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("VICTORY_PRESENT_GATE_FRAMES")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(1)
            .clamp(1, 3)
    })
}

/// How long the gate waits at most before it lets the title go (counted).
const GATE_MOST: std::time::Duration = std::time::Duration::from_millis(500);

/// Of the latest presents sent ahead: the title's frame number and the
/// line's count of things once it has landed (`super::wait_landed`).
pub(crate) struct Marks {
    marks: std::sync::Mutex<std::collections::VecDeque<(u64, u64)>>,
}

impl Marks {
    pub(crate) const fn new() -> Self {
        Self {
            marks: std::sync::Mutex::new(std::collections::VecDeque::new()),
        }
    }

    /// Frame `frame`'s present was sent ahead: landed at `mark`.
    pub(crate) fn sent(&self, frame: u64, mark: u64) {
        let mut marks = self.marks.lock().unwrap_or_else(|e| e.into_inner());
        marks.push_back((frame, mark));
        while marks.len() > 8 {
            marks.pop_front();
        }
    }

    /// What the line must have landed for frame `frame` and all before it:
    /// the mark of the latest present sent ahead at or before `frame` (one
    /// not sent ahead was waited for). `None`: nothing to wait for.
    pub(crate) fn through(&self, frame: u64) -> Option<u64> {
        let marks = self.marks.lock().unwrap_or_else(|e| e.into_inner());
        marks
            .iter()
            .rev()
            .find(|(f, _)| *f <= frame)
            .map(|&(_, mark)| mark)
    }
}

static MARKS: Marks = Marks::new();

/// The present of the title's frame `frame` was sent ahead, to have landed
/// once the line has landed `mark` things.
pub(super) fn sent_ahead(frame: u64, mark: u64) {
    MARKS.sent(frame, mark);
}

/// Since the last frame line, with level 2: the title's waits at the gate,
/// their microseconds, and those given up after [`GATE_MOST`].
static GATE: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Level 2, on the title's thread as its present of frame `frame` returns:
/// waits until frame `frame - gate_frames()` (and all before it) has landed.
pub(crate) fn gate(frame: u64) {
    if crate::perf::present_drain() != 2 || !super::relay() {
        return;
    }
    let Some(mark) = frame
        .checked_sub(gate_frames())
        .and_then(|f| MARKS.through(f))
    else {
        return;
    };
    let began = std::time::Instant::now();
    let _waiting = crate::timeline::span("the title's present waits for an older frame to land");
    let landed = super::wait_landed(mark, GATE_MOST);
    GATE[0].fetch_add(1, Relaxed);
    GATE[1].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
    if !landed {
        GATE[2].fetch_add(1, Relaxed);
    }
}

thread_local! {
    /// This thread is draining at a present: its settles are the drain's,
    /// not the frame's.
    static DRAINING: Cell<bool> = const { Cell::new(false) };
}

/// Per frame counts, kept between presents and summed for the frame line.
pub(crate) struct Frames {
    /// The frame being recorded: its peak of lists in the air, its settles
    /// and their microseconds.
    peak: AtomicU64,
    settles: AtomicU64,
    settled_us: AtomicU64,
    /// Since the last frame line: frames, the sum and the most of the
    /// peaks, settles inside frames and their microseconds, drains, the sum
    /// and the most of their microseconds, the frames whose drain found
    /// lists in the air.
    sum: [AtomicU64; 9],
}

const FRAMES: usize = 0;
const PEAK_SUM: usize = 1;
const PEAK_MOST: usize = 2;
const SETTLES: usize = 3;
const SETTLED_US: usize = 4;
const DRAINS: usize = 5;
const DRAIN_US: usize = 6;
const DRAIN_MOST: usize = 7;
const DRAINED_SOME: usize = 8;

/// What [`Frames::take`] gives: per frame, over the frames since the last.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Summary {
    pub frames: u64,
    pub peak_mean: f64,
    pub peak_most: u64,
    pub settles: f64,
    pub settled_ms: f64,
    pub drains: u64,
    pub drain_ms: f64,
    pub drain_most_ms: f64,
    pub drained_some: u64,
}

impl Frames {
    pub(crate) const fn new() -> Self {
        Self {
            peak: AtomicU64::new(0),
            settles: AtomicU64::new(0),
            settled_us: AtomicU64::new(0),
            sum: [const { AtomicU64::new(0) }; 9],
        }
    }

    /// `n` lists are in the air now.
    pub(crate) fn in_air(&self, n: u64) {
        self.peak.fetch_max(n, Relaxed);
    }

    /// A settle inside the frame waited `us`.
    pub(crate) fn settled(&self, us: u64) {
        self.settles.fetch_add(1, Relaxed);
        self.settled_us.fetch_add(us, Relaxed);
    }

    /// A present: the frame ends. `drained`: the drain's wait, and whether
    /// it found lists in the air; `None` without the drain.
    pub(crate) fn present(&self, drained: Option<(u64, bool)>) {
        let peak = self.peak.swap(0, Relaxed);
        let s = &self.sum;
        s[FRAMES].fetch_add(1, Relaxed);
        s[PEAK_SUM].fetch_add(peak, Relaxed);
        s[PEAK_MOST].fetch_max(peak, Relaxed);
        s[SETTLES].fetch_add(self.settles.swap(0, Relaxed), Relaxed);
        s[SETTLED_US].fetch_add(self.settled_us.swap(0, Relaxed), Relaxed);
        if let Some((us, some)) = drained {
            s[DRAINS].fetch_add(1, Relaxed);
            s[DRAIN_US].fetch_add(us, Relaxed);
            s[DRAIN_MOST].fetch_max(us, Relaxed);
            s[DRAINED_SOME].fetch_add(u64::from(some), Relaxed);
        }
    }

    /// The sums since the last call, per frame.
    pub(crate) fn take(&self) -> Summary {
        let s: Vec<u64> = self.sum.iter().map(|a| a.swap(0, Relaxed)).collect();
        let frames = s[FRAMES];
        let per = |v: u64| {
            if frames == 0 {
                0.0
            } else {
                v as f64 / frames as f64
            }
        };
        Summary {
            frames,
            peak_mean: per(s[PEAK_SUM]),
            peak_most: s[PEAK_MOST],
            settles: per(s[SETTLES]),
            settled_ms: per(s[SETTLED_US]) / 1000.0,
            drains: s[DRAINS],
            drain_ms: if s[DRAINS] == 0 {
                0.0
            } else {
                s[DRAIN_US] as f64 / s[DRAINS] as f64 / 1000.0
            },
            drain_most_ms: s[DRAIN_MOST] as f64 / 1000.0,
            drained_some: s[DRAINED_SOME],
        }
    }
}

static COUNTS: Frames = Frames::new();

/// `n` lists are in the air (after a submission joined the line).
pub(super) fn in_air(n: usize) {
    COUNTS.in_air(n as u64);
}

/// A settle (or a wait for landings) waited `us`: the frame's, unless this
/// thread is draining at a present.
pub(super) fn settled(us: u64) {
    settled_in(&COUNTS, us);
}

fn settled_in(f: &Frames, us: u64) {
    if !DRAINING.get() {
        f.settled(us);
    }
}

/// At a present with the drain: runs `drain` (it settles every flight in
/// the air and runs the present's copy) as the drain, its settles not
/// counted as the frame's. `in_air`: lists in the air as it began. Then
/// the frame ends.
pub(super) fn at_present<R>(in_air: usize, drain: impl FnOnce() -> R) -> R {
    at_present_in(&COUNTS, in_air, drain)
}

fn at_present_in<R>(f: &Frames, in_air: usize, drain: impl FnOnce() -> R) -> R {
    let was = DRAINING.replace(true);
    let began = std::time::Instant::now();
    let r = drain();
    let us = began.elapsed().as_micros() as u64;
    DRAINING.set(was);
    f.present(Some((us, in_air > 0)));
    r
}

/// A present without the drain: the frame ends.
pub(super) fn presented() {
    COUNTS.present(None);
}

/// For the frame line.
pub(super) fn line(late_most: usize) {
    let s = COUNTS.take();
    let (held, through) = crate::queue::drain_holds();
    let g: Vec<u64> = GATE.iter().map(|a| a.swap(0, Relaxed)).collect();
    let frames = s.frames.max(1) as f64;
    tracing::info!(
        "present drain per frame (VICTORY_PRESENT_DRAIN={}): lists in the air peak {:.1} (most {}; cap {late_most}), \
         settles inside the frame {:.2} waiting {:.2} ms; drains {} of {} frames, waiting {:.2} ms at the present \
         (most {:.1}; {} found lists in the air); next-frame entries held behind a present {held}, let through after \
         {HOLD_MS} ms {through}; title held at its present until frame -{} landed: {:.2} times waiting {:.2} ms, \
         {} let go after {} ms",
        crate::perf::PRESENT_DRAIN.text(),
        s.peak_mean,
        s.peak_most,
        s.settles,
        s.settled_ms,
        s.drains,
        s.frames,
        s.drain_ms,
        s.drain_most_ms,
        s.drained_some,
        gate_frames(),
        g[0] as f64 / frames,
        g[1] as f64 / 1000.0 / frames,
        g[2],
        GATE_MOST.as_millis(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each frame's peak and settles are its own; the drain's wait is apart
    /// from the frame's settles, and settles of the draining thread are not
    /// the frame's.
    #[test]
    fn counts_are_per_frame_and_the_drain_is_apart() {
        let f = Frames::new();
        // Frame 1: up to 40 lists, two settles inside, no drain.
        for n in [10, 40, 25] {
            f.in_air(n);
        }
        f.settled(2_000);
        f.settled(1_000);
        f.present(None);
        // Frame 2: up to 200 lists, no settle inside, a drain of 8 ms.
        f.in_air(200);
        f.present(Some((8_000, true)));
        let s = f.take();
        assert_eq!(s.frames, 2);
        assert_eq!(s.peak_mean, 120.0);
        assert_eq!(s.peak_most, 200);
        assert_eq!(s.settles, 1.0);
        assert_eq!(s.settled_ms, 1.5);
        assert_eq!(
            (s.drains, s.drain_ms, s.drain_most_ms, s.drained_some),
            (1, 8.0, 8.0, 1)
        );
        // Taken: all back to zero; a frame with nothing in the air.
        f.present(Some((0, false)));
        let s = f.take();
        assert_eq!((s.frames, s.peak_most, s.drained_some), (1, 0, 0));
        assert_eq!(f.take().frames, 0);
    }

    /// The gate's mark for a frame is that of the latest present sent ahead
    /// at or before it; older ones are let go of.
    #[test]
    fn the_gate_waits_for_the_latest_present_sent_at_or_before_the_frame() {
        let m = Marks::new();
        assert_eq!(m.through(5), None);
        m.sent(3, 100);
        m.sent(4, 140);
        // Frame 5 was presented the old way (waited for): nothing of its own.
        m.sent(6, 210);
        assert_eq!(m.through(2), None);
        assert_eq!(m.through(3), Some(100));
        assert_eq!(m.through(5), Some(140));
        assert_eq!(m.through(9), Some(210));
        for f in 10..30 {
            m.sent(f, f * 10);
        }
        assert_eq!(m.through(6), None, "kept: the last 8");
        assert_eq!(m.through(29), Some(290));
    }

    /// A settle on the thread that drains is the drain's; before and after
    /// the drain, and on another thread meanwhile, the frame's.
    #[test]
    fn the_drains_own_settles_are_not_the_frames() {
        let f: &'static Frames = Box::leak(Box::new(Frames::new()));
        settled_in(f, 1_000);
        at_present_in(f, 3, || {
            assert!(DRAINING.get());
            settled_in(f, 500);
            // Another thread's settle meanwhile is the next frame's.
            std::thread::spawn(move || settled_in(f, 7)).join().unwrap();
        });
        assert!(!DRAINING.get());
        settled_in(f, 20);
        f.present(None);
        let s = f.take();
        assert_eq!(s.frames, 2);
        assert_eq!(
            (s.settles, s.settled_ms),
            (1.5, 0.5135),
            "1,000 + 7 + 20 us in 3 settles over 2 frames; the drain's 500 left out"
        );
        assert_eq!(s.drains, 1);
    }
}
