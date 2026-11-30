//! The title's frame waits held on the card's landings
//! (`VICTORY_FRAME_THROTTLE`, live `frame_throttle`: `0`, `flip`, `gate`;
//! default 0: the clock of `crate::frame`, as before). MAX-THROTTLE-1 with
//! its refute's amendments A2-A6; MAX-PASSFRAME-1.
//!
//! Kit (GDKX 10.0.26100.9661): the origin wait hands out a frame only when
//! earlier frames have finished on the card and reached the display, or
//! while their display deadlines are still ahead; a frame that misses its
//! deadline holds the next one until it is flipped
//! (`id3d12device_waitframeeventx.md`, `id3d12device_setframeintervalx.md`).
//! The flip event fires when presented planes are flipped
//! (`d3d12xbox_frame_event_type.md`), and a present is processed in queue
//! order behind its frame's work, so a flip of frame F means F's work is
//! done. Ours: origin and flip are clock ticks, and with
//! `VICTORY_FRAME_UNCAP=max` every wait ends at once.
//!
//! - `flip` (A2): a flip wait returns once the oldest presented frame not
//!   landed yet has landed: the console's next flip. With nothing presented
//!   and unlanded, at once (counted: nothing to flip).
//! - `gate` (A3, a frame-event gate: the title's frame N held until the
//!   card has completed N-1): the origin wait that hands out token T returns
//!   once the present whose plane token was T-1 has landed.
//!   Not called yet, on another thread than the one that presents: waited
//!   for (bounded). On the presenting thread itself, or when the planes'
//!   tokens are not the origin's: the newest present.
//!
//! What "landed" is: a frame's mark (A4) is recorded where its present is
//! handed to the card ([`sent`], before the host's present, frame generation
//! and their pacing), or, if that present flew nothing, as everything in the
//! line then. Flights the title gave in frame F that enter the line after
//! F's present (another queue's, held at a wait) raise F's mark (A6,
//! [`flight`]); one recorded after F's wait passed is counted.
//!
//! Every wait is bounded by [`MOST`] and counted when it gives up; give-ups
//! while draws are held for pipelines (`VICTORY_GATE_ALWAYS=3`), before the
//! world was entered or on a loading screen count apart (A5). Nothing here
//! waits under a lock of ours other than the book's own, which no landing
//! needs; the card's landings take neither.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long a frame wait is held at most.
pub(crate) const MOST: Duration = Duration::from_millis(250);

/// Presents and frames kept.
const KEPT: usize = 16;

/// What the card has landed (`crate::host::wait_landed`'s count).
pub(crate) trait Card {
    /// Things of the line landed so far (`u64::MAX`: everything).
    fn landed(&self) -> u64;
    /// Waits until `mark` things have landed, or `until`: whether they have.
    fn wait_landed(&self, mark: u64, until: Instant) -> bool;
}

#[derive(Clone, Copy, Debug)]
struct Present {
    /// The title's present count at it.
    frame: u64,
    /// Its plane token.
    token: u64,
    /// The line's count once it has landed (0: nothing to wait for), once
    /// recorded.
    mark: Option<u64>,
}

struct State {
    presents: VecDeque<Present>,
    /// Per frame the title gave flights in: the highest mark of them.
    flights: VecDeque<(u64, u64)>,
    /// Whether the last present's plane token was one of the origin's.
    ours: bool,
    /// The thread of the last present call.
    present_thread: u64,
    /// The newest frame a wait returned for.
    passed: u64,
}

/// Frames as the title presents them and the line hands them to the card.
pub(crate) struct Book {
    state: Mutex<State>,
    moved: Condvar,
    /// Flights recorded for a frame whose wait had passed (A6).
    late: AtomicU64,
    /// Presents whose plane token was not an origin token.
    unmatched: AtomicU64,
}

/// A frame's mark as far as it is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    Mark(u64),
    NotYet,
}

impl Book {
    pub(crate) const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                presents: VecDeque::new(),
                flights: VecDeque::new(),
                ours: false,
                present_thread: 0,
                passed: 0,
            }),
            moved: Condvar::new(),
            late: AtomicU64::new(0),
            unmatched: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The title called its present of frame `frame` with plane token `token`
    /// on `thread`; the origin had handed out `origin` tokens.
    pub(crate) fn called(&self, frame: u64, token: u64, thread: u64, origin: u64) {
        let mut st = self.lock();
        st.ours = token != 0 && token <= origin;
        if !st.ours {
            self.unmatched.fetch_add(1, Relaxed);
        }
        st.present_thread = thread;
        st.presents.push_back(Present { frame, token, mark: None });
        while st.presents.len() > KEPT {
            st.presents.pop_front();
        }
        drop(st);
        self.moved.notify_all();
    }

    /// Frame `frame`'s present was handed to the card: landed at `mark` (0:
    /// nothing to wait for). The first record stands.
    pub(crate) fn sent(&self, frame: u64, mark: u64) {
        let mut st = self.lock();
        match st.presents.iter().position(|p| p.frame == frame) {
            Some(i) if st.presents[i].mark.is_none() => st.presents[i].mark = Some(mark),
            Some(_) => return,
            // (A present nobody called: one of ours.)
            None if st.presents.back().is_none_or(|p| p.frame < frame) => {
                st.presents.push_back(Present { frame, token: 0, mark: Some(mark) });
                while st.presents.len() > KEPT {
                    st.presents.pop_front();
                }
            }
            None => return,
        }
        drop(st);
        self.moved.notify_all();
    }

    /// A flight the title gave in frame `frame` entered the line, landed at
    /// `mark`.
    pub(crate) fn flight(&self, frame: u64, mark: u64) {
        let mut st = self.lock();
        if frame <= st.passed {
            self.late.fetch_add(1, Relaxed);
        }
        match st.flights.iter_mut().find(|f| f.0 == frame) {
            Some(f) => f.1 = f.1.max(mark),
            None => {
                let at = st.flights.iter().position(|f| f.0 > frame).unwrap_or(st.flights.len());
                st.flights.insert(at, (frame, mark));
                while st.flights.len() > KEPT {
                    st.flights.pop_front();
                }
            }
        }
        drop(st);
        self.moved.notify_all();
    }

    /// Frame `frame`'s mark: its present's and its and older frames' flights'.
    fn look(st: &State, frame: u64) -> Look {
        if frame == 0 || st.presents.front().is_some_and(|p| frame < p.frame) {
            return Look::Mark(0);
        }
        let Some(mark) = st.presents.iter().find(|p| p.frame == frame).and_then(|p| p.mark) else {
            return Look::NotYet;
        };
        let flights = st.flights.iter().filter(|f| f.0 <= frame).map(|f| f.1).max().unwrap_or(0);
        Look::Mark(mark.max(flights))
    }

    /// Waits until frame `frame`'s mark is recorded, or `until`.
    fn wait_mark(&self, frame: u64, until: Instant) -> Option<u64> {
        let mut st = self.lock();
        loop {
            if let Look::Mark(m) = Self::look(&st, frame) {
                return Some(m);
            }
            let now = Instant::now();
            if now >= until {
                return None;
            }
            st = self.moved.wait_timeout(st, until - now).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Waits until the present with plane token `token` was called (or one
    /// after it), or `until`: its frame (`None`: not called).
    fn wait_token(&self, token: u64, until: Instant) -> Option<u64> {
        let mut st = self.lock();
        loop {
            if let Some(p) = st.presents.iter().find(|p| p.token == token) {
                return Some(p.frame);
            }
            if let Some(p) = st.presents.back().filter(|p| p.token > token || !st.ours) {
                return Some(p.frame);
            }
            let now = Instant::now();
            if now >= until {
                return None;
            }
            st = self.moved.wait_timeout(st, until - now).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// A wait returned for frame `frame`.
    fn passed(&self, frame: u64) {
        let mut st = self.lock();
        st.passed = st.passed.max(frame);
    }

    /// Presents not landed (or not handed to the card) by `landed`.
    fn unlanded(&self, landed: u64) -> u64 {
        let st = self.lock();
        st.presents
            .iter()
            .filter(|p| match Self::look(&st, p.frame) {
                Look::NotYet => true,
                Look::Mark(m) => m > landed,
            })
            .count() as u64
    }
}

/// How an origin wait found the frame it waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum How {
    /// By the previous token, on a present.
    Token,
    /// The newest present (the caller presents, or tokens are not ours).
    Newest,
    /// The present was not called yet: waited for the call.
    Called,
    /// Nothing to wait for.
    Nothing,
}

/// What a wait did.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Held {
    pub(crate) how: How,
    /// The frame waited for, and the mark it waited for.
    pub(crate) frame: u64,
    pub(crate) mark: u64,
    pub(crate) us: u64,
    pub(crate) gave_up: bool,
    /// Presents not landed when it began.
    pub(crate) behind: u64,
}

fn held(how: How, frame: u64, mark: u64, began: Instant, gave_up: bool, behind: u64) -> Held {
    Held { how, frame, mark, us: began.elapsed().as_micros() as u64, gave_up, behind }
}

/// `gate`: the origin wait about to hand out token `next`, on `thread`.
pub(crate) fn origin_wait(book: &Book, card: &dyn Card, next: u64, thread: u64, until: Instant) -> Held {
    let began = Instant::now();
    let behind = book.unlanded(card.landed());
    let want = next.saturating_sub(1);
    let (target, how) = {
        let st = book.lock();
        let newest = st.presents.back().map(|p| p.frame);
        let oldest_token = st.presents.iter().map(|p| p.token).filter(|&t| t != 0).min();
        match newest {
            _ if want == 0 => (None, How::Nothing),
            None => (None, How::Nothing),
            Some(n) if !st.ours => (Some(n), How::Newest),
            Some(n) => match st.presents.iter().find(|p| p.token == want) {
                Some(p) => (Some(p.frame), How::Token),
                None if oldest_token.is_some_and(|t| want < t) => (None, How::Nothing),
                None if st.present_thread == thread => (Some(n), How::Newest),
                None => (None, How::Called),
            },
        }
    };
    let frame = match (target, how) {
        (Some(f), _) => f,
        (None, How::Called) => match book.wait_token(want, until) {
            Some(f) => f,
            None => return held(How::Called, 0, 0, began, true, behind),
        },
        (None, _) => return held(How::Nothing, 0, 0, began, false, behind),
    };
    wait_frame(book, card, frame, how, began, until, behind)
}

/// `flip`: the flip wait: the oldest presented frame not landed yet.
pub(crate) fn flip_wait(book: &Book, card: &dyn Card, until: Instant) -> Held {
    let began = Instant::now();
    let landed = card.landed();
    let behind = book.unlanded(landed);
    let target = {
        let st = book.lock();
        st.presents
            .iter()
            .find(|p| match Book::look(&st, p.frame) {
                Look::NotYet => true,
                Look::Mark(m) => m > landed,
            })
            .map(|p| p.frame)
    };
    match target {
        Some(frame) => wait_frame(book, card, frame, How::Newest, began, until, behind),
        None => held(How::Nothing, 0, 0, began, false, behind),
    }
}

fn wait_frame(book: &Book, card: &dyn Card, frame: u64, how: How, began: Instant, until: Instant, behind: u64) -> Held {
    let Some(mark) = book.wait_mark(frame, until) else {
        return held(how, frame, 0, began, true, behind);
    };
    let landed = card.wait_landed(mark, until);
    book.passed(frame);
    held(how, frame, mark, began, !landed, behind)
}

/// Since the last frame line.
struct Stats {
    /// Origin (0), flip (1): waits, microseconds, most, given up, given up
    /// while held or loading, nothing to wait for.
    waits: [[AtomicU64; 6]; 2],
    /// Origin targets: by token, newest, waited for the call.
    how: [AtomicU64; 3],
    /// Presents not landed at the origin: summed, most.
    behind: [AtomicU64; 2],
}

const WAITS: usize = 0;
const US: usize = 1;
const MOST_US: usize = 2;
const GAVE_UP: usize = 3;
const GAVE_UP_HELD: usize = 4;
const NOTHING: usize = 5;

impl Stats {
    const fn new() -> Self {
        Self {
            waits: [const { [const { AtomicU64::new(0) }; 6] }; 2],
            how: [const { AtomicU64::new(0) }; 3],
            behind: [const { AtomicU64::new(0) }; 2],
        }
    }

    /// A wait (origin or flip) ended; `holding`: draws were held for
    /// pipelines or the title loads (asked only on a give-up).
    fn record(&self, origin: bool, h: &Held, holding: impl FnOnce() -> bool) {
        let w = &self.waits[usize::from(!origin)];
        w[WAITS].fetch_add(1, Relaxed);
        w[US].fetch_add(h.us, Relaxed);
        w[MOST_US].fetch_max(h.us, Relaxed);
        if h.gave_up {
            w[if holding() { GAVE_UP_HELD } else { GAVE_UP }].fetch_add(1, Relaxed);
        }
        if h.how == How::Nothing {
            w[NOTHING].fetch_add(1, Relaxed);
        }
        if origin {
            match h.how {
                How::Token => self.how[0].fetch_add(1, Relaxed),
                How::Newest => self.how[1].fetch_add(1, Relaxed),
                How::Called => self.how[2].fetch_add(1, Relaxed),
                How::Nothing => 0,
            };
            self.behind[0].fetch_add(h.behind, Relaxed);
            self.behind[1].fetch_max(h.behind, Relaxed);
        }
    }
}

static BOOK: Book = Book::new();
static STATS: Stats = Stats::new();

/// The first thread of the title's origin wait, flip wait, present.
static THREADS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

fn thread_id() -> u64 {
    // SAFETY: no arguments.
    u64::from(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() })
}

/// The live level: 0, 1 (flip), 2 (gate).
pub(crate) fn level() -> u8 {
    crate::perf::frame_throttle()
}

struct HostCard;

impl Card for HostCard {
    fn landed(&self) -> u64 {
        crate::host::landed_items()
    }

    fn wait_landed(&self, mark: u64, until: Instant) -> bool {
        crate::host::wait_landed(mark, until.saturating_duration_since(Instant::now()))
    }
}

/// The title calls its present of frame `frame` with plane token `token`.
pub(crate) fn called(frame: u64, token: u64) {
    let thread = thread_id();
    let _ = THREADS[2].compare_exchange(0, thread, Relaxed, Relaxed);
    BOOK.called(frame, token, thread, crate::frame::current());
}

/// Frame `frame`'s present was handed to the card, landed at `mark` (the
/// first record stands).
pub(crate) fn sent(frame: u64, mark: u64) {
    BOOK.sent(frame, mark);
}

/// A flight of the title's frame `frame` entered the line, landed at `mark`.
pub(crate) fn flight(frame: u64, mark: u64) {
    BOOK.flight(frame, mark);
}

/// The title's frame wait, on its thread, before the clock: an origin wait
/// about to hand out token `next` (`gate`), or a flip wait (`flip`).
pub(crate) fn frame_wait(origin: bool, next: u64) {
    let thread = thread_id();
    let _ = THREADS[usize::from(!origin)].compare_exchange(0, thread, Relaxed, Relaxed);
    let until = Instant::now() + MOST;
    let h = match (level(), origin) {
        (2, true) => {
            let _waiting = crate::timeline::span("the title's origin waits for its last frame to land");
            origin_wait(&BOOK, &HostCard, next, thread, until)
        }
        (1, false) => {
            let _waiting = crate::timeline::span("the title's flip waits for the oldest frame to land");
            flip_wait(&BOOK, &HostCard, until)
        }
        _ => return,
    };
    tracing::debug!(target: "victory_gpu::frame", origin, frame = h.frame, mark = h.mark, us = h.us, gave_up = h.gave_up, "frame wait held on the card");
    STATS.record(origin, &h, crate::pipeline::held_or_loading);
}

/// For the frame line.
pub(crate) fn line(frames: f64) {
    let per = |a: &AtomicU64| a.swap(0, Relaxed) as f64 / frames.max(1.0);
    let take = |a: &AtomicU64| a.swap(0, Relaxed);
    let [o, f] = &STATS.waits;
    let (ow, fw) = (take(&o[WAITS]), take(&f[WAITS]));
    let ms = |us: u64, n: u64| us as f64 / 1000.0 / n.max(1) as f64;
    let behind = take(&STATS.behind[0]);
    tracing::info!(
        "frame throttle per frame (VICTORY_FRAME_THROTTLE={}): origin waits {:.2}, held {:.2} ms each (most {:.1}), given up {} \
         (+{} while draws were held for pipelines or loading), nothing to wait for {:.2}; its frame by plane token {:.2}, the \
         newest present {:.2}, waited for the present call {:.2}; presents not landed at the origin {:.2} (most {}); flip waits \
         {:.2}, held {:.2} ms each (most {:.1}), given up {} (+{}), nothing to flip {:.2}; flights of a frame after its wait \
         passed {}; presents whose plane token was not an origin token {}; first threads: origin {}, flip {}, present {}",
        crate::perf::FRAME_THROTTLE.text(),
        ow as f64 / frames.max(1.0),
        ms(take(&o[US]), ow),
        take(&o[MOST_US]) as f64 / 1000.0,
        take(&o[GAVE_UP]),
        take(&o[GAVE_UP_HELD]),
        per(&o[NOTHING]),
        per(&STATS.how[0]),
        per(&STATS.how[1]),
        per(&STATS.how[2]),
        behind as f64 / ow.max(1) as f64,
        take(&STATS.behind[1]),
        fw as f64 / frames.max(1.0),
        ms(take(&f[US]), fw),
        take(&f[MOST_US]) as f64 / 1000.0,
        take(&f[GAVE_UP]),
        take(&f[GAVE_UP_HELD]),
        per(&f[NOTHING]),
        BOOK.late.swap(0, Relaxed),
        BOOK.unmatched.swap(0, Relaxed),
        THREADS[0].load(Relaxed),
        THREADS[1].load(Relaxed),
        THREADS[2].load(Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    /// A card that lands things of the line one by one.
    #[derive(Default)]
    struct Fake {
        landed: Mutex<u64>,
        moved: Condvar,
    }

    impl Fake {
        fn land_to(&self, n: u64) {
            let mut l = self.landed.lock().unwrap();
            *l = (*l).max(n);
            drop(l);
            self.moved.notify_all();
        }
    }

    impl Card for Fake {
        fn landed(&self) -> u64 {
            *self.landed.lock().unwrap()
        }

        fn wait_landed(&self, mark: u64, until: Instant) -> bool {
            let mut l = self.landed.lock().unwrap();
            while *l < mark {
                let now = Instant::now();
                if now >= until {
                    return false;
                }
                l = self.moved.wait_timeout(l, until - now).unwrap().0;
            }
            true
        }
    }

    fn soon(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }

    /// The origin handing out token T waits for the present with plane token
    /// T-1 and the flights of its frame, and for nothing newer.
    #[test]
    fn the_gate_waits_for_the_previous_tokens_frame_and_no_more() {
        let book = Book::new();
        let card = Fake::default();
        // Frames 1..3 presented with tokens 1..3: flights then the present.
        for f in 1..=3u64 {
            book.called(f, f, 7, f);
            book.flight(f, f * 10 - 2);
            book.sent(f, f * 10);
        }
        card.land_to(20);
        // Token 3 wants frame 2 (landed at 20): at once.
        let h = origin_wait(&book, &card, 3, 9, soon(50));
        assert_eq!((h.how, h.frame, h.mark, h.gave_up), (How::Token, 2, 20, false));
        // Token 4 wants frame 3 (30): held until it lands.
        let card = Arc::new(card);
        let c = card.clone();
        let lander = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            c.land_to(29);
            std::thread::sleep(Duration::from_millis(20));
            c.land_to(30);
        });
        let began = Instant::now();
        let h = origin_wait(&book, &*card, 4, 9, soon(2_000));
        assert_eq!((h.how, h.frame, h.mark, h.gave_up), (How::Token, 3, 30, false));
        assert!(card.landed() >= 30 && began.elapsed() >= Duration::from_millis(35));
        lander.join().unwrap();
        assert_eq!(book.unlanded(card.landed()), 0);
    }

    /// A4: a frame whose present was called but not handed to the card yet
    /// is waited for first, its mark is never taken from the frame before.
    #[test]
    fn a_present_not_handed_to_the_card_yet_is_waited_for_first() {
        let book = Arc::new(Book::new());
        let card = Arc::new(Fake::default());
        book.called(1, 1, 7, 1);
        book.sent(1, 5);
        book.called(2, 2, 7, 2);
        card.land_to(5);
        let (b, c) = (book.clone(), card.clone());
        let lane = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(15));
            b.flight(2, 8);
            b.sent(2, 9);
            std::thread::sleep(Duration::from_millis(15));
            c.land_to(9);
        });
        let h = origin_wait(&book, &*card, 3, 1, soon(2_000));
        assert_eq!((h.frame, h.mark, h.gave_up), (2, 9, false));
        assert!(card.landed() >= 9);
        lane.join().unwrap();
    }

    /// A3: the present of T-1 not called yet: another thread waits for the
    /// call; the presenting thread itself takes the newest present.
    #[test]
    fn the_previous_present_not_called_yet_is_waited_for_unless_the_caller_presents() {
        let book = Arc::new(Book::new());
        let card = Arc::new(Fake::default());
        book.called(1, 1, 7, 1);
        book.sent(1, 4);
        card.land_to(4);
        // On the presenting thread (7): the newest, frame 1.
        let h = origin_wait(&book, &*card, 3, 7, soon(50));
        assert_eq!((h.how, h.frame, h.gave_up), (How::Newest, 1, false));
        // On another thread: waits for the call of token 2, then its landing.
        let (b, c) = (book.clone(), card.clone());
        let presenter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(15));
            b.called(2, 2, 7, 3);
            b.sent(2, 6);
            std::thread::sleep(Duration::from_millis(10));
            c.land_to(6);
        });
        let h = origin_wait(&book, &*card, 3, 8, soon(2_000));
        assert_eq!((h.how, h.frame, h.mark, h.gave_up), (How::Called, 2, 6, false));
        presenter.join().unwrap();
        // Never called: given up at the bound, counted.
        let h = origin_wait(&book, &*card, 9, 8, soon(20));
        assert_eq!((h.how, h.gave_up), (How::Called, true));
        // Tokens that are not the origin's: the newest present.
        book.called(3, 0, 7, 3);
        book.sent(3, 6);
        let h = origin_wait(&book, &*card, 4, 8, soon(50));
        assert_eq!((h.how, h.frame, h.gave_up), (How::Newest, 3, false));
        assert_eq!(book.unmatched.load(Relaxed), 1);
    }

    /// A2: the flip waits for the oldest presented frame not landed yet; with
    /// none, at once.
    #[test]
    fn the_flip_waits_for_the_oldest_unlanded_frame_and_nothing_else() {
        let book = Book::new();
        let card = Arc::new(Fake::default());
        let h = flip_wait(&book, &*card, soon(50));
        assert_eq!((h.how, h.gave_up), (How::Nothing, false));
        for f in 1..=3u64 {
            book.called(f, f, 7, f);
            book.sent(f, f * 10);
        }
        card.land_to(10);
        let c = card.clone();
        let lander = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(15));
            c.land_to(20);
        });
        let h = flip_wait(&book, &*card, soon(2_000));
        assert_eq!((h.frame, h.mark, h.gave_up), (2, 20, false));
        assert_eq!(card.landed(), 20, "frame 3 not waited for");
        lander.join().unwrap();
        card.land_to(30);
        assert_eq!(flip_wait(&book, &*card, soon(50)).how, How::Nothing);
    }

    /// A6: a flight of frame F that enters the line after F's present
    /// raises F's mark; one after F's wait passed is counted.
    #[test]
    fn late_flights_raise_their_frames_mark_and_are_counted_after_its_wait() {
        let book = Book::new();
        let card = Fake::default();
        book.called(1, 1, 7, 1);
        book.sent(1, 10);
        book.flight(1, 12);
        card.land_to(12);
        let h = origin_wait(&book, &card, 2, 7, soon(50));
        assert_eq!((h.frame, h.mark), (1, 12));
        assert_eq!(book.late.load(Relaxed), 0);
        book.flight(1, 14);
        assert_eq!(book.late.load(Relaxed), 1);
        // Frame 2's wait covers frame 1's late flight too.
        book.called(2, 2, 7, 2);
        book.sent(2, 13);
        assert_eq!(Book::look(&book.lock(), 2), Look::Mark(14));
    }

    /// A stalled card: the wait gives up at its bound; counted apart when
    /// draws are held or the title loads (A5).
    #[test]
    fn a_stalled_card_gives_up_at_the_bound_and_counts_it_by_cause() {
        let book = Book::new();
        let card = Fake::default();
        book.called(1, 1, 7, 1);
        book.sent(1, 3);
        let began = Instant::now();
        let h = origin_wait(&book, &card, 2, 7, soon(30));
        assert!(h.gave_up && began.elapsed() >= Duration::from_millis(29) && began.elapsed() < Duration::from_secs(5));
        let s = Stats::new();
        s.record(true, &h, || false);
        s.record(true, &h, || true);
        s.record(false, &h, || true);
        assert_eq!((s.waits[0][GAVE_UP].load(Relaxed), s.waits[0][GAVE_UP_HELD].load(Relaxed)), (1, 1));
        assert_eq!((s.waits[1][GAVE_UP].load(Relaxed), s.waits[1][GAVE_UP_HELD].load(Relaxed)), (0, 1));
        assert_eq!(s.waits[0][WAITS].load(Relaxed), 2);
        // Asked only on a give-up.
        let ok = Held { gave_up: false, ..h };
        s.record(true, &ok, || panic!("asked without a give-up"));
    }

    /// The live switch at 0 does nothing (the clock as before), and its
    /// registry entry starts there.
    #[test]
    fn level_0_is_the_default_and_waits_for_nothing() {
        assert_eq!(crate::perf::FRAME_THROTTLE.choices[0], "0");
        if level() == 0 {
            let began = Instant::now();
            frame_wait(true, 5);
            frame_wait(false, 5);
            assert!(began.elapsed() < Duration::from_millis(50));
            assert_eq!(STATS.waits[0][WAITS].load(Relaxed) + STATS.waits[1][WAITS].load(Relaxed), 0);
        }
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n.max(1)
        }
    }

    /// What one timeline found.
    #[derive(Default, Debug)]
    struct Found {
        waits: u64,
        gave_up: u64,
    }

    /// One timeline: the title (origin with the gate, flip, present) on one
    /// thread, the line's thread `lag` presents behind (flights of the frame,
    /// the present, sometimes another queue's flight of the frame after its
    /// present), the card landing in order with random delays, stalled
    /// `stall` once if asked. At every return that did not give up: the
    /// frame's present and every flight of it recorded before its present
    /// have landed; for the origin, that frame is the previous token's.
    fn timeline(seed: u64, bound: Duration, stall: Option<Duration>) -> Found {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let frames = 4 + rng.below(9);
        let lag = rng.below(4);
        let book = Arc::new(Book::new());
        let card = Arc::new(Fake::default());
        let pushed = Arc::new(AtomicU64::new(0));
        // Per frame, the mark its wait must cover (present and the flights
        // before it), set by the line's thread before the present is sent.
        let due = Arc::new(Mutex::new(vec![0u64; frames as usize + 2]));
        let handled = Arc::new((Mutex::new(0u64), Condvar::new()));
        let (tx, rx) = std::sync::mpsc::channel::<u64>();
        let done = Arc::new(AtomicBool::new(false));
        let lane_seed = rng.next();
        let card_seed = rng.next();
        let stall_at = stall.map(|_| 1 + rng.below(frames * 3));
        let lane = {
            let (book, pushed, due, handled) = (book.clone(), pushed.clone(), due.clone(), handled.clone());
            std::thread::spawn(move || {
                let mut rng = Rng(lane_seed | 1);
                for f in rx {
                    let mut most = 0;
                    for _ in 0..rng.below(4) {
                        let m = pushed.fetch_add(1, Relaxed) + 1;
                        book.flight(f, m);
                        most = m;
                    }
                    let m = pushed.fetch_add(1, Relaxed) + 1;
                    due.lock().unwrap()[f as usize] = m.max(most);
                    book.sent(f, m);
                    if rng.below(4) == 0 {
                        // Another queue's flight of the frame, after its present.
                        let m = pushed.fetch_add(1, Relaxed) + 1;
                        book.flight(f, m);
                    }
                    let (n, cv) = &*handled;
                    *n.lock().unwrap() += 1;
                    cv.notify_all();
                }
            })
        };
        let lander = {
            let (card, pushed, done) = (card.clone(), pushed.clone(), done.clone());
            std::thread::spawn(move || {
                let mut rng = Rng(card_seed | 1);
                let mut landed = 0;
                loop {
                    if landed < pushed.load(Relaxed) {
                        if rng.below(3) == 0 {
                            std::thread::sleep(Duration::from_micros(rng.below(300)));
                        }
                        landed += 1;
                        if Some(landed) == stall_at {
                            std::thread::sleep(stall.unwrap_or_default());
                        }
                        card.land_to(landed);
                    } else if done.load(Relaxed) {
                        break;
                    } else {
                        std::thread::sleep(Duration::from_micros(50));
                    }
                }
            })
        };
        let mut found = Found::default();
        let mut check = |h: Held, origin_token: Option<u64>| {
            found.waits += 1;
            if h.gave_up {
                found.gave_up += 1;
                return;
            }
            if h.how == How::Nothing {
                return;
            }
            if let Some(t) = origin_token {
                assert_eq!(h.frame, t - 1, "seed {seed}: the gate's frame is the previous token's");
            }
            let due = due.lock().unwrap()[h.frame as usize];
            assert!(h.mark >= due, "seed {seed}: frame {} waited for {} of {due}", h.frame, h.mark);
            assert!(card.landed() >= h.mark, "seed {seed}: returned before frame {} landed", h.frame);
        };
        for f in 1..=frames {
            check(origin_wait(&book, &*card, f, 1, Instant::now() + bound), Some(f));
            check(flip_wait(&book, &*card, Instant::now() + bound), None);
            book.called(f, f, 1, f);
            tx.send(f).unwrap();
            // The line holds the title at most `lag` presents ahead.
            let (n, cv) = &*handled;
            let mut n = n.lock().unwrap();
            while f - *n > lag {
                n = cv.wait(n).unwrap();
            }
        }
        drop(tx);
        lane.join().unwrap();
        done.store(true, Relaxed);
        lander.join().unwrap();
        found
    }

    /// 2,000 random timelines: no origin or flip wait returns before its
    /// frame landed, the origin's frame is always the previous token's, and
    /// nothing gives up unless the card stalled longer than the bound (then
    /// it is counted). Under a watchdog.
    #[test]
    fn random_timelines_never_return_early() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut waits = 0;
            let mut stalled_give_ups = 0;
            for seed in 1..=2_000u64 {
                let stalled = seed % 100 == 0;
                let f = if stalled {
                    timeline(seed, Duration::from_millis(15), Some(Duration::from_millis(80)))
                } else {
                    timeline(seed, MOST, None)
                };
                waits += f.waits;
                if stalled {
                    stalled_give_ups += f.gave_up;
                } else {
                    assert_eq!(f.gave_up, 0, "seed {seed}: gave up without a stall");
                }
            }
            tx.send((waits, stalled_give_ups)).unwrap();
        });
        let (waits, stalled_give_ups) = rx.recv_timeout(Duration::from_secs(120)).expect("watchdog: the timelines hung");
        assert!(waits >= 2_000 * 8, "{waits}");
        // A stall shows where a wait was under way across it: in some of
        // the 20 stalled timelines at least.
        assert!(stalled_give_ups >= 1, "a stall longer than the bound was never given up on");
        eprintln!("random timelines: {waits} waits, {stalled_give_ups} given up in the 20 stalled ones, 0 elsewhere");
    }
}
