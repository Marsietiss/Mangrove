//! MAX-BURYASIDE-1: what [`super::bury`] does on the thread that lands a
//! flight (or settles, or submits synchronously) is done by a thread of
//! its own (`bury_aside`, `VICTORY_BURY_ASIDE`, default 0: as before).
//!
//! As before, the objects past their lag are dropped by `victory-drops`
//! already (`super::drop_aside`), but the thread that lands still takes
//! them out of the sixteen lists first: it holds each list's lock, moves
//! some 20,000 entries a frame into a new vector and sends that through a
//! channel with no bound. Here:
//!
//! - `1`: the landing thread only posts the number buried up to (a lock
//!   held for a few stores, one wake). `victory-bury` takes what is due out
//!   of the lists and drops it.
//! - `2`: the landing thread takes what is due, as before, and hands the
//!   batch to `victory-bury` through a line of at most [`MOST`] batches.
//!
//! Either way the thread may be at most [`MOST`] buries behind: beyond
//! that the caller takes and drops what is due itself, in place (the
//! objects are the card's memory: a thread that cannot keep up must not
//! let them pile up without a bound).
//!
//! What stays as it was: an object is dropped only once a bury was asked
//! for a number its own is not above, less the lag
//! ([`super::bury_lag`]); the number posted is that of the call, made
//! after the flight landed and the title was told; within a list objects
//! go in number order. Only the thread and the moment (later, never
//! earlier) change. [`super::bury_now`] (memory wanted back at once) is
//! not touched.

use super::Retired;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

pub(super) type Shard = Mutex<VecDeque<(u64, Retired)>>;
type Batch = Vec<(u64, Retired)>;

/// The buries (mode 1) or batches (mode 2) the thread may be behind.
pub(super) const MOST: usize = 64;

/// Where [`super::bury`] is called: where the relay lands flights, where a
/// settle lands them, after a synchronous submission.
pub(super) const RELAY: usize = 0;
pub(super) const SETTLE: usize = 1;
pub(super) const SUBMIT: usize = 2;
const SITES: usize = 3;

/// Since the last frame line.
pub(super) struct Counts {
    /// [`super::bury`] calls and their nanoseconds, by site.
    calls: [AtomicU64; SITES],
    caller_ns: [AtomicU64; SITES],
    /// Objects handed on as before (mode 0, or no thread).
    old: AtomicU64,
    /// Numbers posted (mode 1) and batches handed over (mode 2).
    posts: AtomicU64,
    batches: AtomicU64,
    /// Buries the caller did in place, the thread being [`MOST`] behind
    /// (or ended); their objects and nanoseconds.
    full: AtomicU64,
    inline_objects: AtomicU64,
    inline_ns: AtomicU64,
    /// The thread's: objects dropped, nanoseconds in all and of them
    /// taking the objects out of the lists, times it had work.
    aside_objects: AtomicU64,
    aside_ns: AtomicU64,
    aside_take_ns: AtomicU64,
    rounds: AtomicU64,
    /// How far behind the thread was at each bury: summed, and the most.
    depth_sum: AtomicU64,
    depth_most: AtomicU64,
    /// Lists whose descriptor tables' dynamic slots were given back where
    /// flights land, and the nanoseconds of that.
    tables: AtomicU64,
    tables_ns: AtomicU64,
}

impl Counts {
    pub(super) const fn new() -> Self {
        Self {
            calls: [const { AtomicU64::new(0) }; SITES],
            caller_ns: [const { AtomicU64::new(0) }; SITES],
            old: AtomicU64::new(0),
            posts: AtomicU64::new(0),
            batches: AtomicU64::new(0),
            full: AtomicU64::new(0),
            inline_objects: AtomicU64::new(0),
            inline_ns: AtomicU64::new(0),
            aside_objects: AtomicU64::new(0),
            aside_ns: AtomicU64::new(0),
            aside_take_ns: AtomicU64::new(0),
            rounds: AtomicU64::new(0),
            depth_sum: AtomicU64::new(0),
            depth_most: AtomicU64::new(0),
            tables: AtomicU64::new(0),
            tables_ns: AtomicU64::new(0),
        }
    }
}

static COUNTS: Counts = Counts::new();

/// The switch was seen at a choice other than 0 since the start.
static SEEN_ON: AtomicBool = AtomicBool::new(false);

/// Whether the line is kept: the variable was given at launch (any value,
/// `0` too: an A/B wants the old path's numbers) or the switch has been
/// on. Else nothing here reads a clock and nothing is counted.
pub(super) fn measuring() -> bool {
    static GIVEN: OnceLock<bool> = OnceLock::new();
    SEEN_ON.load(Relaxed) || *GIVEN.get_or_init(|| std::env::var_os("VICTORY_BURY_ASIDE").is_some())
}

/// The start of a [`super::bury`] call under `mode`, if it is timed.
pub(super) fn began(mode: usize) -> Option<Instant> {
    if mode != 0 && !SEEN_ON.load(Relaxed) {
        SEEN_ON.store(true, Relaxed);
    }
    measuring().then(Instant::now)
}

/// The end of a [`super::bury`] call at `site` that began at `began`.
pub(super) fn spent(site: usize, began: Option<Instant>) {
    if let Some(began) = began {
        COUNTS.calls[site].fetch_add(1, Relaxed);
        COUNTS.caller_ns[site].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    }
}

/// `n` objects went the old way (`super::drop_aside`).
pub(super) fn handed_old(n: usize) {
    if measuring() {
        COUNTS.old.fetch_add(n as u64, Relaxed);
    }
}

/// The start of giving a landed flight's descriptor tables back, if timed.
pub(super) fn tables_began() -> Option<Instant> {
    measuring().then(Instant::now)
}

/// `lists` lists gave their tables' dynamic slots back since `began`.
pub(super) fn tables_spent(lists: usize, began: Option<Instant>) {
    if let Some(began) = began {
        COUNTS.tables.fetch_add(lists as u64, Relaxed);
        COUNTS.tables_ns.fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    }
}

/// What waits for the thread.
#[derive(Default)]
struct Waiting {
    /// The highest number posted: entries not above it are due.
    up_to: u64,
    /// Numbers posted since the thread last took [`Waiting::up_to`].
    posts: usize,
    /// Batches handed over and not begun.
    batches: VecDeque<Batch>,
    /// The thread is taking or dropping.
    busy: bool,
    /// No more is taken: callers bury in place.
    closed: bool,
}

/// The thread that buries, and what waits for it.
pub(super) struct Grave {
    shards: &'static [Shard],
    counts: &'static Counts,
    waiting: Mutex<Waiting>,
    /// Something was posted (or the grave closed): the thread's.
    posted: Condvar,
    /// The thread has nothing left: for [`Grave::rest`].
    rested: Condvar,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

/// The entries of `shards` numbered `up_to` or below, taken out: each
/// list's prefix (they are in number order), list after list, onto `into`.
fn take_due(shards: &[Shard], up_to: u64, into: &mut Batch) {
    for shard in shards {
        let mut retired = shard.lock().unwrap_or_else(|e| e.into_inner());
        let n = retired.iter().take_while(|(at, _)| *at <= up_to).count();
        if n > 0 {
            into.extend(retired.drain(..n));
        }
    }
}

impl Grave {
    /// A grave over `shards` and its thread, named `name`; `None` if the
    /// thread cannot be made.
    pub(super) fn open(shards: &'static [Shard], counts: &'static Counts, name: &str) -> Option<&'static Grave> {
        let grave: &'static Grave = Box::leak(Box::new(Grave {
            shards,
            counts,
            waiting: Mutex::new(Waiting::default()),
            posted: Condvar::new(),
            rested: Condvar::new(),
            thread: Mutex::new(None),
        }));
        let thread = std::thread::Builder::new().name(name.into()).spawn(move || grave.run()).ok()?;
        *grave.thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(thread);
        Some(grave)
    }

    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The thread: batches first (they were taken earlier), then what the
    /// number posted makes due.
    fn run(&self) {
        // Kept between rounds: no allocation of some hundred kilobytes a
        // frame.
        let mut due = Batch::new();
        let mut waiting = self.lock();
        loop {
            if let Some(batch) = waiting.batches.pop_front() {
                waiting.busy = true;
                drop(waiting);
                let began = Instant::now();
                let n = batch.len() as u64;
                drop(batch);
                self.counts.aside_objects.fetch_add(n, Relaxed);
                self.counts.aside_ns.fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
                self.counts.rounds.fetch_add(1, Relaxed);
                waiting = self.lock();
                continue;
            }
            if waiting.posts > 0 {
                let up_to = waiting.up_to;
                waiting.posts = 0;
                waiting.busy = true;
                drop(waiting);
                let began = Instant::now();
                take_due(self.shards, up_to, &mut due);
                let taken = began.elapsed();
                let n = due.len() as u64;
                due.clear();
                self.counts.aside_objects.fetch_add(n, Relaxed);
                self.counts.aside_take_ns.fetch_add(taken.as_nanos() as u64, Relaxed);
                self.counts.aside_ns.fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
                self.counts.rounds.fetch_add(1, Relaxed);
                waiting = self.lock();
                continue;
            }
            waiting.busy = false;
            self.rested.notify_all();
            if waiting.closed {
                return;
            }
            waiting = self.posted.wait(waiting).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// How far behind the thread is, noted for the line.
    fn depth(&self, waiting: &Waiting) -> usize {
        let depth = waiting.posts + waiting.batches.len();
        self.counts.depth_sum.fetch_add(depth as u64, Relaxed);
        self.counts.depth_most.fetch_max(depth as u64, Relaxed);
        depth
    }

    /// The caller buries up to `up_to` itself: the thread is [`MOST`]
    /// behind, or ended.
    fn in_place(&self, up_to: u64, taken: Option<Batch>) {
        let began = Instant::now();
        let due = taken.unwrap_or_else(|| {
            let mut due = Batch::new();
            take_due(self.shards, up_to, &mut due);
            due
        });
        let n = due.len() as u64;
        drop(due);
        self.counts.full.fetch_add(1, Relaxed);
        self.counts.inline_objects.fetch_add(n, Relaxed);
        self.counts.inline_ns.fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    }

    /// Mode 1: what is numbered `up_to` or below (the lag taken off
    /// already) is due; the thread takes and drops it.
    pub(super) fn post(&self, up_to: u64) {
        let mut waiting = self.lock();
        if waiting.closed || self.depth(&waiting) >= MOST {
            drop(waiting);
            return self.in_place(up_to, None);
        }
        waiting.up_to = waiting.up_to.max(up_to);
        waiting.posts += 1;
        drop(waiting);
        self.counts.posts.fetch_add(1, Relaxed);
        self.posted.notify_one();
    }

    /// Mode 2: the caller takes what is numbered `up_to` or below and the
    /// thread drops it.
    pub(super) fn hand(&self, up_to: u64) {
        let mut due = Batch::new();
        take_due(self.shards, up_to, &mut due);
        if due.is_empty() {
            return;
        }
        let mut waiting = self.lock();
        if waiting.closed || self.depth(&waiting) >= MOST {
            drop(waiting);
            return self.in_place(up_to, Some(due));
        }
        waiting.batches.push_back(due);
        drop(waiting);
        self.counts.batches.fetch_add(1, Relaxed);
        self.posted.notify_one();
    }

    /// Waits until the thread has dropped all that was posted or handed
    /// over before the call, `within` at most; whether it has.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn rest(&self, within: Duration) -> bool {
        let until = Instant::now() + within;
        let mut waiting = self.lock();
        while waiting.posts > 0 || !waiting.batches.is_empty() || waiting.busy {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            waiting = self.rested.wait_timeout(waiting, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        true
    }

    /// The thread drops what was posted or handed over and ends; buries
    /// after this are done by their callers, in place.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn close(&self) {
        self.lock().closed = true;
        self.posted.notify_all();
        if let Some(thread) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = thread.join();
        }
    }
}

/// The process's grave, made at the first bury with the switch on.
fn grave() -> Option<&'static Grave> {
    static GRAVE: OnceLock<Option<&'static Grave>> = OnceLock::new();
    *GRAVE.get_or_init(|| Grave::open(&super::RETIRED, &COUNTS, "victory-bury"))
}

/// [`super::bury`] under `mode` (1 or 2) of what is numbered `up_to` or
/// below; `false`: there is no thread, and the caller buries as before.
pub(super) fn bury(up_to: u64, mode: usize) -> bool {
    let Some(grave) = grave() else {
        return false;
    };
    if mode == 2 { grave.hand(up_to) } else { grave.post(up_to) }
    true
}

/// For the frame line: what burying did per frame since the last one.
pub(super) fn line(frames: f64) {
    if !measuring() {
        return;
    }
    let take = |n: &AtomicU64| n.swap(0, Relaxed);
    let per = |n: u64| n as f64 / frames;
    let ms = |ns: u64| ns as f64 / 1e6 / frames;
    let c = &COUNTS;
    let calls = c.calls.each_ref().map(take);
    let caller = c.caller_ns.each_ref().map(take);
    let (old, posts, batches, full) = (take(&c.old), take(&c.posts), take(&c.batches), take(&c.full));
    let (inline_objects, inline_ns) = (take(&c.inline_objects), take(&c.inline_ns));
    let (aside_objects, aside_ns, aside_take_ns, rounds) =
        (take(&c.aside_objects), take(&c.aside_ns), take(&c.aside_take_ns), take(&c.rounds));
    let (depth_sum, depth_most) = (take(&c.depth_sum), take(&c.depth_most));
    let (tables, tables_ns) = (take(&c.tables), take(&c.tables_ns));
    let asked = posts + batches + full;
    tracing::info!(
        "retired objects per frame (bury_aside={}): {:.0} dropped, {:.0} of them handed on as before, {:.0} by the thread that \
         buries in {:.2} ms ({:.2} of it taking them out of the lists; {:.1} rounds), {:.0} by the caller in place in {:.2} ms \
         as that thread was {MOST} behind ({full} times since the last line); burying on the calling threads {:.3} ms where \
         flights land (the relay; {:.1} calls), {:.3} ms at settles ({:.1}), {:.3} ms at synchronous submissions ({:.1}); \
         numbers posted {:.1}, batches handed over {:.1}; that thread was {:.2} behind at a bury, {depth_most} at most; \
         descriptor tables of {:.1} landed lists given back in {:.3} ms where flights land",
        crate::perf::BURY_ASIDE.text(),
        per(old + aside_objects + inline_objects),
        per(old),
        per(aside_objects),
        ms(aside_ns),
        ms(aside_take_ns),
        per(rounds),
        per(inline_objects),
        ms(inline_ns),
        ms(caller[RELAY]),
        per(calls[RELAY]),
        ms(caller[SETTLE]),
        per(calls[SETTLE]),
        ms(caller[SUBMIT]),
        per(calls[SUBMIT]),
        per(posts),
        per(batches),
        if asked > 0 { depth_sum as f64 / asked as f64 } else { 0.0 },
        per(tables),
        ms(tables_ns),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    fn shards(n: usize) -> &'static [Shard] {
        Box::leak((0..n).map(|_| Mutex::new(VecDeque::new())).collect::<Vec<_>>().into_boxed_slice())
    }

    fn counts() -> &'static Counts {
        Box::leak(Box::new(Counts::new()))
    }

    /// What the tests retire: at its drop it says which thread dropped it
    /// and whether a bury for its number had been asked by then.
    struct Tracked {
        number: u64,
        lag: u64,
        /// The highest number a bury was asked for, set before the call.
        asked: Arc<AtomicU64>,
        dropped: Arc<AtomicUsize>,
        early: Arc<AtomicUsize>,
        by: Arc<Mutex<Vec<Option<String>>>>,
    }

    impl Drop for Tracked {
        fn drop(&mut self) {
            if self.number > self.asked.load(Relaxed).saturating_sub(self.lag) {
                self.early.fetch_add(1, Relaxed);
            }
            self.by.lock().unwrap().push(std::thread::current().name().map(str::to_string));
            self.dropped.fetch_add(1, Relaxed);
        }
    }

    #[derive(Clone, Default)]
    struct Watch {
        asked: Arc<AtomicU64>,
        dropped: Arc<AtomicUsize>,
        early: Arc<AtomicUsize>,
        by: Arc<Mutex<Vec<Option<String>>>>,
    }

    impl Watch {
        fn retire(&self, shards: &[Shard], shard: usize, number: u64, lag: u64) {
            let object = Tracked {
                number,
                lag,
                asked: self.asked.clone(),
                dropped: self.dropped.clone(),
                early: self.early.clone(),
                by: self.by.clone(),
            };
            let entry = (number, Retired::Any(Box::new(object)));
            let mut queue = shards[shard].lock().unwrap();
            let at = queue.partition_point(|e| e.0 <= entry.0);
            queue.insert(at, entry);
        }

        /// A bury for `finished` is about to be asked.
        fn ask(&self, finished: u64) {
            self.asked.fetch_max(finished, Relaxed);
        }

        fn dropped(&self) -> usize {
            self.dropped.load(Relaxed)
        }

        fn by(&self, name: &str) -> usize {
            self.by.lock().unwrap().iter().filter(|t| t.as_deref() == Some(name)).count()
        }
    }

    fn left(shards: &[Shard]) -> Vec<u64> {
        let mut left: Vec<u64> = shards.iter().flat_map(|s| s.lock().unwrap().iter().map(|e| e.0).collect::<Vec<_>>()).collect();
        left.sort_unstable();
        left
    }

    /// A small generator: the tests are the same every run.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self, below: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % below
        }
    }

    /// The thread, not the caller, drops what a posted number makes due
    /// (#1358's test passed with the hand-off taken out: this one names
    /// the thread), and nothing above the number goes.
    #[test]
    fn the_thread_drops_what_is_due_and_nothing_else() {
        for mode in [1, 2] {
            let (shards, counts, watch) = (shards(4), counts(), Watch::default());
            let grave = Grave::open(shards, counts, "bury-test-due").unwrap();
            for n in 0..40u64 {
                watch.retire(shards, (n % 4) as usize, n, 0);
            }
            watch.ask(24);
            if mode == 1 { grave.post(24) } else { grave.hand(24) }
            assert!(grave.rest(Duration::from_secs(10)));
            assert_eq!(watch.dropped(), 25, "mode {mode}");
            assert_eq!(watch.by("bury-test-due"), 25, "mode {mode}: dropped by the burying thread");
            assert_eq!(watch.early.load(Relaxed), 0);
            assert_eq!(left(shards), (25..40).collect::<Vec<_>>());
            assert_eq!(counts.aside_objects.load(Relaxed), 25);
            assert_eq!(counts.full.load(Relaxed), 0);
            grave.close();
        }
    }

    /// Whatever the order of retirements and buries, in either mode and
    /// with the caller burying in place now and then: no object is dropped
    /// before a bury was asked for a number its own is not above, less the
    /// lag; and every object that is due by the end is dropped, no other.
    #[test]
    fn objects_are_never_released_before_their_lag() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for round in 0..60u64 {
            let lag = [0, 1, 2, 16, 64][(round % 5) as usize];
            let mode = 1 + (round % 2) as usize;
            let (shards, counts, watch) = (shards(16), counts(), Watch::default());
            let grave = Grave::open(shards, counts, "bury-test-lag").unwrap();
            let (mut started, mut finished, mut retired) = (0u64, 0u64, Vec::new());
            for _ in 0..400 {
                match rng.next(10) {
                    // The title lets objects go: numbered as `retire` does
                    // (the newest submission begun), now and then a little
                    // lower (a thread that was overtaken).
                    0..=5 => {
                        for _ in 0..rng.next(6) {
                            let number = started.saturating_sub(rng.next(3)).max(finished);
                            watch.retire(shards, rng.next(16) as usize, number, lag);
                            retired.push(number);
                        }
                    }
                    6 | 7 => started += 1 + rng.next(3),
                    // Flights land: FINISHED moves, then the bury.
                    _ => {
                        finished = (finished + rng.next(4)).min(started);
                        watch.ask(finished);
                        let up_to = finished.saturating_sub(lag);
                        match rng.next(8) {
                            0 => grave.in_place(up_to, None),
                            _ if mode == 1 => grave.post(up_to),
                            _ => grave.hand(up_to),
                        }
                    }
                }
            }
            // A last bury: what was let go after the last one is looked at.
            watch.ask(finished);
            if mode == 1 { grave.post(finished.saturating_sub(lag)) } else { grave.hand(finished.saturating_sub(lag)) }
            assert!(grave.rest(Duration::from_secs(10)));
            let due = retired.iter().filter(|&&n| n <= watch.asked.load(Relaxed).saturating_sub(lag)).count();
            assert_eq!(watch.early.load(Relaxed), 0, "round {round}, lag {lag}, mode {mode}: dropped before its lag");
            assert_eq!(watch.dropped(), due, "round {round}, lag {lag}, mode {mode}");
            assert_eq!(left(shards).len(), retired.len() - due);
            grave.close();
        }
    }

    /// An object whose drop stands until the test lets it go (or, in a
    /// build that drops it on the test's own thread, for 20 s: the test
    /// then fails at what it checks, not by standing for ever).
    struct Held(std::sync::mpsc::Receiver<()>, Arc<AtomicBool>);
    impl Drop for Held {
        fn drop(&mut self) {
            self.1.store(true, Relaxed);
            let _ = self.0.recv_timeout(Duration::from_secs(20));
        }
    }

    /// The thread stuck in one drop: [`MOST`] buries queue up behind it,
    /// the next ones are done by their caller in place (counted), and
    /// what queued is dropped by the thread once it moves again.
    #[test]
    fn the_caller_buries_in_place_when_the_thread_is_too_far_behind() {
        for mode in [1usize, 2] {
            let (shards, counts, watch) = (shards(4), counts(), Watch::default());
            let grave = Grave::open(shards, counts, "bury-test-full").unwrap();
            let (go, wait) = std::sync::mpsc::channel();
            let entered = Arc::new(AtomicBool::new(false));
            shards[0].lock().unwrap().push_back((0, Retired::Any(Box::new(Held(wait, entered.clone())))));
            if mode == 1 { grave.post(0) } else { grave.hand(0) }
            while !entered.load(Relaxed) {
                std::thread::yield_now();
            }
            // The thread stands in that drop. One object for each bury.
            let me = std::thread::Builder::new().name("bury-test-caller".into());
            let (w, c) = (watch.clone(), counts);
            me.spawn(move || {
                for n in 1..=(MOST as u64 + 3) {
                    w.retire(shards, (n % 4) as usize, n, 0);
                    w.ask(n);
                    if mode == 1 { grave.post(n) } else { grave.hand(n) }
                    let full = c.full.load(Relaxed);
                    assert_eq!(full, n.saturating_sub(MOST as u64), "bury {n}, mode {mode}");
                }
            })
            .unwrap()
            .join()
            .unwrap();
            assert_eq!(counts.depth_most.load(Relaxed), MOST as u64);
            assert_eq!(counts.full.load(Relaxed), 3);
            assert!(!grave.rest(Duration::from_millis(20)), "the thread still stands in the drop");
            // In place: mode 1 takes all that is due by then (the queued
            // numbers' objects too: they are due); mode 2 its own batch.
            let in_place = watch.by("bury-test-caller");
            assert_eq!(in_place, if mode == 1 { MOST + 3 } else { 3 }, "mode {mode}");
            assert_eq!(counts.inline_objects.load(Relaxed), in_place as u64);
            assert_eq!(watch.early.load(Relaxed), 0);
            go.send(()).unwrap();
            assert!(grave.rest(Duration::from_secs(10)));
            assert_eq!(watch.dropped(), MOST + 3);
            assert_eq!(watch.by("bury-test-full"), MOST + 3 - in_place);
            assert!(left(shards).is_empty());
            grave.close();
        }
    }

    /// Closing drops everything posted or handed over before, ends the
    /// thread, and leaves later buries to their callers: nothing is lost.
    /// (The thread stands in a drop until the close has been asked: what
    /// it finds when it moves again is a closed grave with work waiting.)
    #[test]
    fn shutdown_drains() {
        for mode in [1usize, 2] {
            let (shards, counts, watch) = (shards(8), counts(), Watch::default());
            let grave = Grave::open(shards, counts, "bury-test-close").unwrap();
            let (go, wait) = std::sync::mpsc::channel();
            let entered = Arc::new(AtomicBool::new(false));
            shards[0].lock().unwrap().push_back((0, Retired::Any(Box::new(Held(wait, entered.clone())))));
            if mode == 1 { grave.post(0) } else { grave.hand(0) }
            while !entered.load(Relaxed) {
                std::thread::yield_now();
            }
            for n in 0..5000u64 {
                watch.retire(shards, (n % 8) as usize, n / 50, 0);
            }
            for finished in 0..60u64 {
                watch.ask(finished);
                if mode == 1 { grave.post(finished) } else { grave.hand(finished) }
            }
            assert_eq!(watch.dropped(), 0);
            let closing = std::thread::spawn(move || grave.close());
            while !grave.lock().closed {
                std::thread::yield_now();
            }
            go.send(()).unwrap();
            closing.join().unwrap();
            assert!(grave.thread.lock().unwrap().is_none(), "joined");
            assert_eq!(watch.dropped(), 3000, "mode {mode}: all that was due at the close");
            assert_eq!(watch.by("bury-test-close"), 3000);
            assert_eq!(watch.early.load(Relaxed), 0);
            assert_eq!(counts.full.load(Relaxed), 0);
            // After the close: in place, by the caller.
            watch.ask(99);
            if mode == 1 { grave.post(99) } else { grave.hand(99) }
            assert_eq!(watch.dropped(), 5000);
            assert!(left(shards).is_empty());
            assert_eq!(counts.full.load(Relaxed), 1);
            assert!(grave.rest(Duration::from_millis(1)));
            grave.close();
        }
    }

    /// The process's own grave, over the lists `retire` fills: a bury
    /// under mode 1 is taken (there is a thread) and `victory-bury` drops
    /// what is due. (Number 0: due whatever has finished, as what
    /// `drop_later` sends is; nothing another test keeps.)
    #[test]
    fn the_process_grave_buries_what_retire_listed() {
        let watch = Watch::default();
        watch.retire(&super::super::RETIRED, 3, 0, 0);
        assert!(bury(0, 1), "a thread to bury");
        let until = Instant::now() + Duration::from_secs(10);
        while watch.dropped() == 0 {
            assert!(Instant::now() < until, "not dropped");
            std::thread::yield_now();
        }
        assert_eq!(watch.by("victory-bury"), 1);
        assert_eq!(watch.early.load(Relaxed), 0);
    }

    /// Several threads bury and retire at once (the relay, a settle, the
    /// title's threads): every object dropped once, none early.
    #[test]
    fn buries_from_several_threads_drop_each_object_once() {
        let (shards, counts, watch) = (shards(16), counts(), Watch::default());
        let grave = Grave::open(shards, counts, "bury-test-many").unwrap();
        let finished = Arc::new(AtomicU64::new(0));
        let lag = 2;
        let threads: Vec<_> = (0..6u64)
            .map(|t| {
                let (watch, finished) = (watch.clone(), finished.clone());
                std::thread::spawn(move || {
                    let mut rng = Rng(0xA5A5_0000 + t);
                    for i in 0..3000u64 {
                        if t < 4 {
                            // Numbered at or above what has finished, as
                            // `retire` numbers (STARTED is never below).
                            let number = finished.load(Relaxed) + rng.next(3);
                            watch.retire(shards, rng.next(16) as usize, number, lag);
                        } else {
                            let now = finished.fetch_add(i % 2, Relaxed) + i % 2;
                            watch.ask(now);
                            let up_to = now.saturating_sub(lag);
                            if t == 4 { grave.post(up_to) } else { grave.hand(up_to) }
                        }
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let last = finished.load(Relaxed) + 10;
        watch.ask(last);
        grave.post(last - lag);
        grave.close();
        assert_eq!(watch.early.load(Relaxed), 0);
        assert_eq!(watch.dropped(), 4 * 3000);
        assert!(left(shards).is_empty());
    }
}
