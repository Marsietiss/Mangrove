//! Submissions prepared and sent by a thread of ours, in order, instead of by
//! the thread of the title that submits them (`VICTORY_ASYNC_SUBMIT=1`).
//!
//! The idea and the argument are fxceless/victory-fork's, commit f85101b6
//! (GPL-3.0-or-later, as this): a profile had the title's render thread inside
//! `queue::execute` for 202 of 292 ms of a frame while its recording threads
//! and the card stood idle, and the title does nothing with the result of that
//! work: it only has to be done before the lists run, in order. (Here, at
//! 77-79 ms a frame: 58 ms of it in the submit calls, the card idle for 37 ms
//! behind them.) What differs from that commit: one line for all queues, kept
//! in the order of the title's calls; the present stands in it too; nobody but
//! our thread runs what is in it.
//!
//! With the switch a submission's lists are taken from the title's lists (as
//! they are for every flight, `crate::list::detach`) and put in the [`Lane`],
//! with what they wait for, the queues' fence waits and signals, and the
//! presents. [`Lane::serve`], on a thread of ours, takes from it whatever is
//! free to run, the oldest first; within a queue the order is the title's,
//! always. What tells the title that work is done (fence values,
//! bottom-of-pipe writes) is told by the flights as before, when the card has
//! run them: later than the title's call by more than before, never earlier.
//!
//! What the title may do between its submit call and the moment our thread
//! prepares the lists, and why that is all right:
//!
//! - Reset or release the lists and allocators: their host sides, upload
//!   memory and draw state were taken out of them.
//! - Write upload memory, descriptors, constants for later lists: those of
//!   lists submitted are the card's to read until a fence behind them is
//!   reached, on the console as here; no fence behind them is reached before
//!   the lists have run ([`signal`] goes into the line behind them).
//! - Signal, wait, present on the queue: in the line behind them.
//! - Write a fence or a value in memory by the CPU: at once; our thread looks
//!   at what it stands at again ([`wake`], and every millisecond).
//! - Map pages (`CopyPageMappingsBatchX`): at once, as before, where the lists
//!   on the card may be reading them too; the bytes of uploads were read when
//!   the lists were recorded.
//! - Ask for something that has to see earlier submissions done (a read-back,
//!   a fence waited for without an event): [`drain`] first.
//! - Release a texture or a view's memory: what is retired waits for what is
//!   in the line too ([`queued`]).
//!
//! The line is bounded: a present returns when the one before it was shown
//! ([`frames_most`]), and a submission when at most [`runs_most`] are in the
//! line.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use super::This;

/// One thing in the line: what it stands at, if it does, and what it does.
pub(super) trait Work: Send {
    /// What has to be met before it goes.
    type Ask;
    fn ask(&self) -> Option<Self::Ask>;
    fn met(ask: &Self::Ask) -> bool;
    /// Whether it is a present: everything before it goes first, met or not.
    fn shows(&self) -> bool;
    /// Whether it is a submission.
    fn runs(&self) -> bool;
    /// Whether it stands for other work, which takes its place in the line
    /// once it is free to go ([`Work::unfold`]).
    fn folded(&self) -> bool {
        false
    }
    fn unfold(self) -> Vec<Self>
    where
        Self: Sized,
    {
        vec![self]
    }
    /// Waits until a folded one is free to go.
    fn settle(_: &Self::Ask) {}
    /// Takes `next`, what its queue was given behind it, along to be done with
    /// it; or gives it back. Whether it is a submission that was taken.
    fn take_along(&mut self, next: Self) -> Result<bool, Self>
    where
        Self: Sized,
    {
        Err(next)
    }
    /// Whether what is taken along may come from every queue, not only the
    /// first entry's, and a folded entry may be waited for a while
    /// ([`Lane::gather`]; `VICTORY_MERGE_SUBMISSIONS=1`).
    fn merges() -> bool {
        false
    }
    /// With [`Work::merges`]: how long, from the start of a gathering, a
    /// folded entry may be waited for.
    fn window() -> Duration {
        Duration::ZERO
    }
    /// Waits until a folded one is free to go, or until `until`: whether it is.
    fn hold(_: &Self::Ask, _until: Instant) -> bool {
        false
    }
    /// Whether a present drains the flights (`VICTORY_PRESENT_DRAIN`): then
    /// the line ends at its first present until that present has been done
    /// ([`Lane::step`]), so nothing the title gave after it is prepared, or
    /// taken along, before it.
    fn drains() -> bool {
        false
    }
    /// Does it. `forced`: its wait was not met.
    fn go(self, forced: bool);
}

struct Entry<W> {
    number: u64,
    queue: usize,
    what: W,
    /// When the title put it in the line (`crate::descriptor::heap_ticket`).
    stamp: u64,
    /// The title's frame then: one plus its presents (`crate::passframe`).
    frame: u64,
}

struct State<W> {
    /// In the order of the title's calls, whatever queue they were made on.
    items: VecDeque<Entry<W>>,
    /// The number the next entry gets.
    next: u64,
    /// The queue whose entry is being done now (it is no longer in `items`;
    /// what that queue is given stays behind it all the same).
    running: Option<usize>,
    /// With [`Work::merges`]: the other queues whose entries are being taken
    /// along with the one being done; what they are given stays behind it
    /// too.
    along: Vec<usize>,
    /// Times a look at the line was asked for, and the last of them that a
    /// whole look has followed.
    asked: u64,
    served: u64,
    /// Presents and submissions in the line or being done.
    presents: usize,
    runs: usize,
    /// With [`Work::drains`]: the present the line ends at while entries
    /// behind it wait.
    hold: Option<Hold>,
}

/// [`State::hold`]: the present's number, since when nothing before it could
/// go, and whether what is behind it was let through.
#[derive(Clone, Copy)]
struct Hold {
    present: u64,
    stuck: Option<Instant>,
    released: bool,
}

/// See the module's text.
pub(super) struct Lane<W: Work> {
    state: Mutex<State<W>>,
    /// Something to look at.
    work: Condvar,
    /// Something was done, or a look at the line ended.
    moved: Condvar,
}

impl<W: Work> Lane<W> {
    pub(super) const fn new() -> Self {
        Lane {
            state: Mutex::new(State {
                items: VecDeque::new(),
                next: 0,
                running: None,
                along: Vec::new(),
                asked: 0,
                served: 0,
                presents: 0,
                runs: 0,
                hold: None,
            }),
            work: Condvar::new(),
            moved: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State<W>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn put(state: &mut State<W>, queue: usize, what: W) {
        state.presents += usize::from(what.shows());
        state.runs += usize::from(what.runs());
        let number = state.next;
        state.next += 1;
        let stamp = crate::descriptor::sync_clock();
        let frame = crate::passframe::issued_frame();
        state.items.push_back(Entry { number, queue, what, stamp, frame });
    }

    /// Adds to the end of the line, and has it looked at.
    pub(super) fn push(&self, queue: usize, what: impl IntoIterator<Item = W>) {
        let mut state = self.lock();
        for what in what {
            Self::put(&mut state, queue, what);
        }
        state.asked += 1;
        drop(state);
        self.work.notify_one();
    }

    /// Adds `what` if `queue` has anything in the line or being done (or
    /// `always`); else does `now`, with nothing of the queue's able to come
    /// in between.
    pub(super) fn push_behind(&self, queue: usize, always: bool, what: W, now: impl FnOnce()) {
        let mut state = self.lock();
        if always
            || state.running == Some(queue)
            || state.along.contains(&queue)
            || state.items.iter().any(|e| e.queue == queue)
        {
            Self::put(&mut state, queue, what);
        } else {
            now();
        }
        state.asked += 1;
        drop(state);
        self.work.notify_one();
    }

    /// Has the line looked at: something an entry stands at may have moved.
    pub(super) fn wake(&self) {
        let mut state = self.lock();
        if state.items.is_empty() {
            return;
        }
        state.asked += 1;
        drop(state);
        self.work.notify_one();
    }

    /// Waits until everything in the line that is free to run has been done
    /// (what comes in after this call may not be).
    pub(super) fn drain(&self) {
        let folded: Vec<W::Ask> =
            self.lock().items.iter().filter(|e| e.what.folded()).filter_map(|e| e.what.ask()).collect();
        folded.iter().for_each(W::settle);
        let mut state = self.lock();
        if state.items.is_empty() && state.running.is_none() {
            return;
        }
        state.asked += 1;
        let ticket = state.asked;
        self.work.notify_one();
        while state.served < ticket {
            state = self.moved.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Waits until at most `most` presents are in the line.
    pub(super) fn wait_presents(&self, most: usize) {
        let mut state = self.lock();
        while state.presents > most {
            state = self.moved.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Waits until at most `most` submissions are in the line, or what is
    /// left of it stands at something.
    pub(super) fn wait_runs(&self, most: usize) {
        let mut state = self.lock();
        while state.runs > most && state.served < state.asked {
            state = self.moved.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Looks at the line for as long as the process runs.
    fn serve(&self) -> ! {
        loop {
            let (asked, limit) = {
                let mut state = self.lock();
                while state.asked == state.served {
                    if state.items.is_empty() {
                        state = self.work.wait(state).unwrap_or_else(|e| e.into_inner());
                    } else {
                        // It stands at something the CPU may write without
                        // a call of ours.
                        let (back, out) =
                            self.work.wait_timeout(state, Duration::from_millis(1)).unwrap_or_else(|e| e.into_inner());
                        state = back;
                        if out.timed_out() {
                            break;
                        }
                    }
                }
                (state.asked, state.next)
            };
            self.look(limit);
            let mut state = self.lock();
            state.served = state.served.max(asked);
            drop(state);
            self.moved.notify_all();
        }
    }

    /// Does what is free to run of the entries before number `limit`.
    pub(super) fn look(&self, limit: u64) {
        while self.step(limit) {}
    }

    /// The parts of `entry`, which stands for them, in place `at`.
    fn unfold(state: &mut State<W>, at: usize, entry: Entry<W>) {
        let (number, queue, runs, stamp, frame) =
            (entry.number, entry.queue, usize::from(entry.what.runs()), entry.stamp, entry.frame);
        let parts = entry.what.unfold();
        state.runs -= runs;
        state.runs += parts.iter().filter(|p| p.runs()).count();
        for (i, what) in parts.into_iter().enumerate() {
            state.items.insert(at + i, Entry { number, queue, what, stamp, frame });
        }
    }

    /// With [`Work::drains`]: the line, for this step, ends at its first
    /// present (before `limit`), if anything stands behind it; once that
    /// present was let through ([`Lane::drain_stuck`]), not any more.
    fn drain_limit(&self, limit: u64) -> u64 {
        if !W::drains() {
            return limit;
        }
        let mut state = self.lock();
        let found = {
            let mut ahead = state.items.iter().take_while(|e| e.number < limit);
            ahead.find(|e| e.what.shows()).map(|e| (e.number, ahead.next().is_some()))
        };
        let Some((present, behind)) = found else {
            state.hold = None;
            return limit;
        };
        if !behind {
            return limit;
        }
        let now_held = state.hold;
        match now_held {
            Some(Hold { present: p, released: true, .. }) if p == present => limit,
            Some(Hold { present: p, .. }) if p == present => present + 1,
            _ => {
                DRAIN_HOLDS[0].fetch_add(1, Relaxed);
                state.hold = Some(Hold { present, stuck: None, released: false });
                present + 1
            }
        }
    }

    /// Something before the held present went: it is not stuck.
    fn drain_moved(&self) {
        if let Some(hold) = self.lock().hold.as_mut() {
            hold.stuck = None;
        }
    }

    /// Nothing before the held present could go, at `now`: whether it has
    /// stood `crate::host::drain::HOLD_MS` so, and what is behind it is let
    /// through now (counted).
    fn drain_stuck(&self, now: Instant) -> bool {
        let mut state = self.lock();
        let Some(hold) = state.hold.as_mut().filter(|h| !h.released) else {
            return false;
        };
        let since = *hold.stuck.get_or_insert(now);
        if now.duration_since(since) < Duration::from_millis(crate::host::drain::HOLD_MS) {
            return false;
        }
        hold.released = true;
        DRAIN_HOLDS[1].fetch_add(1, Relaxed);
        true
    }

    /// Does one entry: the oldest that is the first of its queue and free to
    /// run. Whether there was one. Only one thread calls this.
    fn step(&self, limit: u64) -> bool {
        let full = limit;
        let limit = self.drain_limit(full);
        if limit == full {
            return self.step_within(full);
        }
        if self.step_within(limit) {
            self.drain_moved();
            return true;
        }
        self.drain_stuck(Instant::now()) && self.step_within(full)
    }

    /// [`Lane::step`] within `limit`.
    fn step_within(&self, limit: u64) -> bool {
        // Each queue's first entry, oldest first.
        let mut heads: Vec<(u64, usize, Option<W::Ask>, bool)> = Vec::new();
        // Whether one of them stands for others not known yet.
        let mut folded = false;
        {
            let state = self.lock();
            for e in state.items.iter().take_while(|e| e.number < limit) {
                if !heads.iter().any(|h| h.1 == e.queue) {
                    heads.push((e.number, e.queue, e.what.ask(), e.what.shows()));
                    folded |= e.what.folded();
                }
            }
        }
        let Some(&(first, ..)) = heads.first() else {
            return false;
        };
        let ready = heads.iter().find(|(number, _, ask, shows)| match ask {
            Some(ask) => W::met(ask),
            // A present comes behind everything given before it.
            None => !shows || *number == first || !super::forces(),
        });
        let (number, forced) = match ready {
            Some(head) => (head.0, false),
            None => {
                // Nothing is free to run. With a present in the line the
                // oldest goes on regardless: a wait is not kept across
                // frames (`super::present`). (Not while there is work whose
                // parts are not known: it may be what is waited for.)
                if folded {
                    return false;
                }
                let state = self.lock();
                if !super::forces() || !state.items.iter().any(|e| e.number < limit && e.what.shows()) {
                    return false;
                }
                (first, true)
            }
        };
        let mut entry = {
            let mut state = self.lock();
            let Some(at) = state.items.iter().position(|e| e.number == number) else {
                return false;
            };
            let Some(entry) = state.items.remove(at) else {
                return false;
            };
            state.running = Some(entry.queue);
            entry
        };
        let (shows, mut runs) = (entry.what.shows(), usize::from(entry.what.runs()));
        let mut stamp = entry.stamp;
        if entry.what.folded() {
            // Its parts take its place: behind everything before it, before
            // everything after it (they share its number; the first of them
            // is found first).
            let mut state = self.lock();
            state.running = None;
            let at = state.items.iter().position(|e| e.number > entry.number).unwrap_or(state.items.len());
            Self::unfold(&mut state, at, entry);
            drop(state);
            self.moved.notify_all();
            return true;
        }
        // With `VICTORY_MERGE_SUBMISSIONS=1`: what can go with it from every
        // queue ([`Lane::gather`]).
        if runs > 0 && !forced && W::merges() {
            runs += self.gather(&mut entry, limit, &mut stamp);
        }
        // What follows it in its queue, if that can go with it. (Nobody else
        // takes anything out, and what comes in goes to the end.)
        while runs > 0 && !forced && !W::merges() {
            let next = {
                let mut state = self.lock();
                let at = state.items.iter().position(|e| e.queue == entry.queue && e.number < limit);
                at.and_then(|at| Some((at, state.items.remove(at)?)))
            };
            let Some((at, next)) = next else {
                break;
            };
            // (Back where it was: parts of one submission share a number.)
            if next.what.folded() {
                let free = next.what.ask().is_none_or(|ask| W::met(&ask));
                let mut state = self.lock();
                if free {
                    Self::unfold(&mut state, at, next);
                    continue;
                }
                state.items.insert(at, next);
                break;
            }
            let Entry { number, queue, what, stamp: next_stamp, frame } = next;
            match entry.what.take_along(what) {
                Ok(run) => {
                    runs += usize::from(run);
                    stamp = stamp.max(next_stamp);
                }
                Err(what) => {
                    self.lock().items.insert(at, Entry { number, queue, what, stamp: next_stamp, frame });
                    break;
                }
            }
        }
        if runs > 0 {
            STATS[SENT].fetch_add(1, Relaxed);
        }
        crate::descriptor::preparing_put_at(stamp);
        // Flights it makes are of the frame the title gave it in (the
        // oldest entry's: `crate::throttle` waits for them with that frame).
        crate::passframe::with_entry_frame(entry.frame, || entry.what.go(forced));
        crate::descriptor::preparing_put_at(0);
        {
            let mut state = self.lock();
            state.running = None;
            state.along.clear();
            state.presents -= usize::from(shows);
            state.runs -= runs;
        }
        self.moved.notify_all();
        true
    }

    /// [`Work::merges`]: takes along with `entry` (being done, of queue
    /// `entry.queue`) what can go with it from every queue, in the line's
    /// order and never more than each queue's first entry, so the title's
    /// order within a queue stays. An entry that cannot go holds what its
    /// queue has behind it; of the other queues nothing behind a present is
    /// taken (the entry's own queue goes on past other queues' presents, as
    /// without the switch). A wait passed over is looked at again once
    /// something more was taken: a signal or a bottom-of-pipe write taken
    /// along may meet it. A folded entry not translated yet is waited for
    /// once, at most [`Work::window`] from the start, when nothing else can
    /// be taken. The submissions taken.
    fn gather(&self, entry: &mut Entry<W>, limit: u64, stamp: &mut u64) -> usize {
        let began = Instant::now();
        let until = began + W::window();
        let mut held = W::window().is_zero();
        let mut runs = 0;
        // Queues that give nothing more in this gathering, and those whose
        // first entry is a wait not met yet (looked at again after a take).
        let mut hard: Vec<usize> = Vec::new();
        let mut soft: Vec<usize> = Vec::new();
        // Runs refused: past a few, the rest of the line is not tried.
        let mut refused = 0;
        let mut stop = MERGE_EMPTY;
        'look: loop {
            let mut waiting: Option<W::Ask> = None;
            let mut passed: Vec<usize> = hard.iter().chain(&soft).copied().collect();
            let mut across = true;
            let mut at = 0;
            loop {
                // The next entry that may be taken, at `at`, found under one
                // hold of the lock.
                let next = {
                    let mut state = self.lock();
                    loop {
                        let Some(e) = state.items.get(at) else {
                            break None;
                        };
                        if e.number >= limit {
                            break None;
                        }
                        let queue = e.queue;
                        let ours = queue == entry.queue;
                        if passed.contains(&queue) || (!across && !ours) {
                            passed.push(queue);
                            at += 1;
                            continue;
                        }
                        if e.what.shows() && !ours {
                            // What is behind it goes to the card after it.
                            across = false;
                            passed.push(queue);
                            stop = MERGE_PRESENT;
                            at += 1;
                            continue;
                        }
                        if e.what.folded() {
                            let ask = e.what.ask();
                            if ask.as_ref().is_none_or(|ask| W::met(ask)) {
                                // Its parts take its place.
                                let Some(folded) = state.items.remove(at) else {
                                    break None;
                                };
                                Self::unfold(&mut state, at, folded);
                                continue;
                            }
                            if waiting.is_none() {
                                waiting = ask;
                            }
                            passed.push(queue);
                            stop = MERGE_FOLDED;
                            at += 1;
                            continue;
                        }
                        if !ours && !state.along.contains(&queue) {
                            state.along.push(queue);
                        }
                        break state.items.remove(at);
                    }
                };
                let Some(next) = next else {
                    break;
                };
                let ours = next.queue == entry.queue;
                let Entry { number, queue, what, stamp: next_stamp, frame } = next;
                let asks = what.ask().is_some();
                let kind = if what.shows() {
                    MERGE_PRESENT
                } else if what.runs() {
                    MERGE_REFUSED
                } else {
                    MERGE_WAIT
                };
                match entry.what.take_along(what) {
                    Ok(run) => {
                        runs += usize::from(run);
                        // (As for what follows in the entry's own queue: the
                        // heaps as the latest taken along left them.)
                        *stamp = (*stamp).max(next_stamp);
                        if !ours {
                            MERGE_STATS[MERGE_ACROSS].fetch_add(1, Relaxed);
                        }
                        if asks && !ours {
                            MERGE_STATS[MERGE_WAITS_ACROSS].fetch_add(1, Relaxed);
                        }
                        if !soft.is_empty() {
                            // A wait passed over may be met now.
                            soft.clear();
                            continue 'look;
                        }
                        // (The next entry is at `at` now.)
                    }
                    Err(what) => {
                        self.lock().items.insert(at, Entry { number, queue, what, stamp: next_stamp, frame });
                        if asks {
                            soft.push(queue);
                        } else {
                            hard.push(queue);
                        }
                        passed.push(queue);
                        stop = kind;
                        at += 1;
                        if kind == MERGE_REFUSED {
                            refused += 1;
                            if refused >= 3 {
                                break 'look;
                            }
                        }
                    }
                }
            }
            // Nothing more can be taken now: once, a part not translated yet
            // is waited for a while.
            match waiting {
                Some(ask) if !held && Instant::now() < until => {
                    held = true;
                    let waited = Instant::now();
                    let free = W::hold(&ask, until);
                    MERGE_STATS[MERGE_HELD_US].fetch_add(waited.elapsed().as_micros() as u64, Relaxed);
                    MERGE_STATS[if free { MERGE_HELD_MET } else { MERGE_HELD_OUT }].fetch_add(1, Relaxed);
                    if !free {
                        break 'look;
                    }
                }
                _ => break 'look,
            }
        }
        MERGE_STATS[stop].fetch_add(1, Relaxed);
        runs
    }
}

type Recordings = std::sync::Arc<[std::sync::Arc<crate::list::thin::Recording>]>;

/// What the title's queues put in the line.
enum Job {
    /// The queue waits for the fence (its address) to reach the value.
    Wait(usize, u64),
    /// A part of a submission waits for a memory value.
    Value(crate::list::ValueWait),
    /// A submission, or a part of one: the lists' host sides and the order
    /// they run in.
    Run(usize, Vec<crate::list::Detached>, Vec<usize>),
    /// A submission whose lists are being translated ([`crate::list::thin`]):
    /// the parts of it are known when they are.
    Lists(usize, Recordings),
    /// Parts taken along with a submission ([`crate::host::joins`]): where they
    /// begin in the order, and the signals given behind them.
    Joined(usize, Vec<crate::list::Detached>, Vec<usize>, Vec<usize>, Vec<(usize, u64)>),
    /// A signal of the queue's.
    Signal(usize, u64),
    /// A frame is shown: the base texture (and optional overlay plane) and the states their lists leave them in.
    Present(
        Option<(std::sync::Arc<crate::resource::HostTexture>, u32)>,
        Option<(std::sync::Arc<crate::resource::HostTexture>, u32)>,
        super::Shown,
    ),
}

// SAFETY: D3D12 objects are free-threaded; a job is touched by whoever put it
// in the line and then, once it is taken out, by our thread alone (the flights
// it becomes are handed to other threads the same way).
unsafe impl Send for Job {}

enum Ask {
    Wait(usize, u64),
    Value(crate::list::ValueWait),
    Lists(Recordings),
}

impl Work for Job {
    type Ask = Ask;

    fn ask(&self) -> Option<Ask> {
        match self {
            &Job::Wait(fence, value) => Some(Ask::Wait(fence, value)),
            Job::Value(wait) => Some(Ask::Value(*wait)),
            Job::Lists(_, lists) => Some(Ask::Lists(lists.clone())),
            _ => None,
        }
    }

    fn folded(&self) -> bool {
        matches!(self, Job::Lists(..))
    }

    fn unfold(self) -> Vec<Self> {
        let Job::Lists(queue, recordings) = self else {
            return vec![self];
        };
        let lists: Vec<This> = recordings.iter().map(|r| r.back()).collect();
        let jobs = jobs_of(queue as This, &lists);
        // It stood for one submission not begun.
        let runs = jobs.iter().filter(|j| j.runs()).count() as u64;
        QUEUED.fetch_add(runs, Relaxed);
        QUEUED.fetch_sub(1, Relaxed);
        STATS[RUNS].fetch_add(runs, Relaxed);
        jobs
    }

    fn settle(ask: &Ask) {
        if let Ask::Lists(recordings) = ask {
            recordings.iter().for_each(|r| r.wait());
        }
    }

    fn merges() -> bool {
        merge_on()
    }

    fn drains() -> bool {
        crate::host::drain::on()
    }

    fn window() -> Duration {
        merge_window()
    }

    fn hold(ask: &Ask, until: Instant) -> bool {
        match ask {
            Ask::Lists(recordings) => recordings.iter().all(|r| r.wait_until(until)),
            _ => false,
        }
    }

    fn met(ask: &Ask) -> bool {
        match ask {
            &Ask::Wait(fence, value) => crate::fence::completed(fence as This) >= value,
            Ask::Value(wait) => super::value_met(wait),
            Ask::Lists(recordings) => recordings.iter().all(|r| r.done()),
        }
    }

    fn shows(&self) -> bool {
        matches!(self, Job::Present(..))
    }

    fn runs(&self) -> bool {
        matches!(self, Job::Run(..) | Job::Joined(..) | Job::Lists(..))
    }

    fn take_along(&mut self, next: Job) -> Result<bool, Job> {
        if crate::streamline::strict_router::director::staged::enabled(){
          let marked=|j:&Job|match j{
            Job::Run(_,ls,order)|Job::Joined(_,ls,order,..)=>order.iter().any(|&i|ls.get(i).is_some_and(|l|l.host().sr_mark.has())),
            _=>false
          };if marked(self)||marked(&next){return Err(next)}
        }
        if crate::streamline::strict_router::requested() {
            // Before a protected run is known, disallow crossing any queue or
            // wait/signal when combining, so an eventual span cannot inherit it.
            let owner=match &*self {Job::Run(q,..)|Job::Joined(q,..)=>*q,_=>return Err(next)};
            if !matches!(&next,Job::Run(q,..) if *q==owner){return Err(next)}
        }
        let (most, most_lists) = crate::host::joins();
        if most < 2 {
            return Err(next);
        }
        // Nothing but waits and signals that a submission may follow.
        let (count, lists, signals) = match self {
            Job::Run(_, lists, order) => (1, (&*lists, &*order), &[][..]),
            Job::Joined(_, lists, order, parts, signals) => (1 + parts.len(), (&*lists, &*order), &signals[..]),
            _ => return Err(next),
        };
        let hosts = || lists.1.iter().map(|&i| lists.0[i].host());
        match &next {
            Job::Value(wait) => {
                let met = wait.met()
                    || crate::host::late_met_known(wait) == Some(true)
                    || hosts().any(|list| crate::host::will_meet(list, wait));
                if !met {
                    return Err(next);
                }
            }
            &Job::Wait(fence, value) => {
                if crate::fence::completed(fence as This) < value && !signals.iter().any(|&(f, v)| f == fence && v >= value) {
                    return Err(next);
                }
            }
            Job::Signal(..) => {}
            Job::Run(_, more, order) => {
                let runs: Vec<&crate::host::HostList> = order.iter().map(|&i| more[i].host()).collect();
                if count >= most || lists.1.len() + runs.len() > most_lists || !crate::host::joinable(hosts(), &runs) {
                    return Err(next);
                }
            }
            Job::Joined(..) | Job::Present(..) | Job::Lists(..) => return Err(next),
        }
        let taken = std::mem::replace(self, Job::Wait(0, 0));
        let (queue, mut lists, mut order, mut parts, mut signals) = match taken {
            Job::Run(queue, lists, order) => (queue, lists, order, Vec::new(), Vec::new()),
            Job::Joined(queue, lists, order, parts, signals) => (queue, lists, order, parts, signals),
            other => {
                *self = other;
                return Err(next);
            }
        };
        let run = matches!(next, Job::Run(..));
        match next {
            Job::Run(_, more, then) => {
                parts.push(order.len());
                order.extend(then.into_iter().map(|i| i + lists.len()));
                lists.extend(more);
                STATS[JOINED].fetch_add(1, Relaxed);
            }
            Job::Signal(fence, value) => signals.push((fence, value)),
            _ => {}
        }
        *self = Job::Joined(queue, lists, order, parts, signals);
        Ok(run)
    }

    fn go(self, forced: bool) {
        let began = Instant::now();
        let sr_q=match &self {Job::Run(q,..)|Job::Joined(q,..)=>*q,_=>0};
        let _sr_lane=crate::streamline::strict_router::requested().then(||crate::streamline::strict_router::base::enter(sr_q));
        let _doing = crate::timeline::span(match self {
            Job::Run(..) => "the line: a submission",
            Job::Joined(..) => "the line: submissions joined",
            Job::Present(..) => "the line: a present",
            Job::Signal(..) => "the line: a signal",
            _ => "the line: a wait that is met",
        });
        if forced {
            STATS[FORCED].fetch_add(1, Relaxed);
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::Forced, 1);
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!("a queue still stood at a wait at a present: it was not met"));
        }
        match self {
            // (A folded one is unfolded, never done.)
            Job::Wait(..) | Job::Value(..) | Job::Lists(..) => {}
            Job::Run(queue, lists, order) => {
                let _ = queue;
                #[cfg(feature = "diagnostics")]
                crate::capture::op(queue, || format!("RUN submission of {} lists (its thread's)", order.len()));
                match crate::host::host() {
                    Some(host) => host.execute_late(lists, order),
                    None => drop(lists),
                }
                QUEUED.fetch_sub(1, Relaxed);
            }
            Job::Joined(queue, lists, order, parts, signals) => {
                let _ = queue;
                #[cfg(feature = "diagnostics")]
                crate::capture::op(queue, || {
                    format!("RUN {} parts of submissions in one, {} lists (its thread's)", 1 + parts.len(), order.len())
                });
                match crate::host::host() {
                    Some(host) => host.execute_parts(lists, order, &parts),
                    None => drop(lists),
                }
                // (A part that had no list is one all the same.)
                QUEUED.fetch_sub(1 + parts.len() as u64, Relaxed);
                for (fence, value) in signals {
                    if !crate::host::late_signal(fence, value) {
                        crate::fence::set(fence as This, value);
                    }
                }
            }
            Job::Signal(fence, value) => {
                if !crate::host::late_signal(fence, value) {
                    crate::fence::set(fence as This, value);
                }
            }
            Job::Present(texture, overlay, shown) => {
                crate::streamline::strict_router::base::before_display(shown.frame,texture.as_ref().map(|(a,_)|a),overlay.is_some());
                if let Some((texture, state)) = texture {
                    // (Where its lists were not translated when the title
                    // presented: the state they left it in.)
                    let state = if state == u32::MAX { texture.state.load(Relaxed) } else { state };
                    let over = overlay.as_ref().map(|(ov, ov_state)| {
                        let st = if *ov_state == u32::MAX { ov.state.load(Relaxed) } else { *ov_state };
                        (&ov.texture, st)
                    });
                    super::show_planes(&texture.texture, state, over, shown);
                }
                // Its mark, if the host's present made none (no host copy):
                // everything in the line now.
                crate::throttle::sent(shown.frame, crate::host::line_mark());
                crate::passframe::present_prepared();
                QUEUED.fetch_sub(1, Relaxed);
            }
        }
        STATS[BUSY].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
    }
}

const CONSUMER_SIGNAL_PREFIX:usize=16;
fn after_same_lane_signals<'a,T:'a>(
    entries:impl Iterator<Item=(usize,&'a T)>, lane:usize, fence_only:impl Fn(&T)->bool
)->Result<(&'a T,usize),&'static str>{
    let mut signals=0;
    for (owner,work) in entries{
        if owner!=lane{return Err("consumer_head_foreign_queue")}
        if !fence_only(work){return Ok((work,signals))}
        if signals==CONSUMER_SIGNAL_PREFIX{return Err("consumer_signal_prefix_limit")}
        signals+=1;
    }
    Err("consumer_head_absent")
}
#[cfg(test)]
mod consumer_signal_tests {
 use super::*;
 #[derive(Clone,Copy,Debug,PartialEq,Eq)] enum Work { Fence, Wait, Present, Graphics }
 fn probe(jobs:&[(usize,Work)])->Result<(&Work,usize),&'static str>{
     after_same_lane_signals(jobs.iter().map(|(lane,work)|(*lane,work)),2,|w|*w==Work::Fence)
 }
 #[test] fn next_graphics_can_be_after_ordered_fence_signals(){
     let j=[(2,Work::Fence),(2,Work::Fence),(2,Work::Graphics),(2,Work::Present)];
     assert_eq!(probe(&j),Ok((&Work::Graphics,2)));
     assert_eq!(j[0],(2,Work::Fence)); // virtual observation only
 }
 #[test] fn lookahead_stops_at_wait_present_or_foreign_lane(){
     for barrier in [Work::Wait,Work::Present] {
         assert_eq!(probe(&[(2,Work::Fence),(2,barrier),(2,Work::Graphics)]),Ok((&barrier,1)));
     }
     assert_eq!(probe(&[(2,Work::Fence),(3,Work::Fence),(2,Work::Graphics)]),Err("consumer_head_foreign_queue"));
 }
 #[test] fn no_consuming_job_is_invented_after_only_signals(){
     assert_eq!(probe(&[(2,Work::Fence)]),Err("consumer_head_absent"));
     let mut too_many=vec![(2,Work::Fence);17];too_many.push((2,Work::Graphics));
     assert_eq!(probe(&too_many),Err("consumer_signal_prefix_limit"));
 }
}

// Single line worker. Observe queued same-lane fence-only signal packets
// without popping, executing, or reordering any. Their bottom-of-pipe fence
// writes still happen on the normal path, between producer and consumer.
// The first non-signal item must already prove the exact consumer; never
// look through waits, graphics, present, opaque joins or a different lane.
pub(super) fn next_owned_sr_graphics(frame:u64,t:&(windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList,u64),f:&(windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList,u64),h:&(windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList,u64))->Result<(),&'static str>{
 let q=crate::streamline::strict_router::base::current_lane();
 if q==0{return Err("consumer_no_producer_line_scope")}
 if t==f||f==h||t==h{return Err("consumer_aliases_distinct_roles")}
 let s=LANE.lock();
 if s.running!=Some(q){return Err("consumer_not_the_running_line")}
 let (entry,signals)=after_same_lane_signals(s.items.iter().map(|e|(e.queue,&e.what)),q,
     |job|matches!(job,Job::Signal(fence,_) if *fence!=0))?;
 let ordered=match entry{
   Job::Run(lane,ls,order) if *lane==q=>order.iter().map(|&i|
      ls.get(i).and_then(|l|Some(((l.host().list.clone(),l.host().sr_choice_id()),l.host().sr_mark.peek_staged_kind()?))))
         .collect::<Option<Vec<_>>>().ok_or("consumer_head_run_unreadable")?,
   Job::Lists(lane,rec) if *lane==q=>rec.iter().map(|r|r.sr_uncut_once())
         .collect::<Option<Vec<_>>>().ok_or("consumer_head_folded_not_ready")?,
   Job::Signal(..)=>return Err("consumer_head_signal"),
   Job::Wait(..)|Job::Value(..)=>return Err("consumer_head_wait"),
   Job::Present(..)=>return Err("consumer_head_present"),
   Job::Joined(..)=>return Err("consumer_head_already_joined"),
   _=>return Err("consumer_head_lane_changed"),
 };
 if !crate::streamline::strict_router::director::staged::consumer_matches(&ordered,frame,t,f,h){
     return Err("consumer_mismatched_exact_lists")
 }
 if signals>0{
     static OBSERVED:AtomicU64=AtomicU64::new(0);
     let n=OBSERVED.fetch_add(1,Relaxed);
     if n<24 || n%128==0{
         tracing::info!(target:"victory_gpu::streamline",frame,signals,
           "NTS_CONSUMER_AFTER_SIGNAL exact graphics behind unchanged fence-only work");
     }
 }
 Ok(())
}
static LANE: Lane<Job> = Lane::new();

/// Submissions and presents in the line that have not been given to the host
/// yet.
static QUEUED: AtomicU64 = AtomicU64::new(0);

/// Since the last frame-rate line: submissions put in the line, presents, the
/// times they found things in it (the sum of their numbers) and the most; what
/// threads of the title waited, in microseconds, for room in the line, at a
/// present, and for a drain, and the drains; what our thread worked; waits
/// not met at a present.
static STATS: [AtomicU64; 12] = [const { AtomicU64::new(0) }; 12];
const RUNS: usize = 0;
const PRESENTS: usize = 1;
const DEPTH: usize = 2;
const DEEPEST: usize = 3;
const ROOM: usize = 4;
const AT_PRESENT: usize = 5;
const DRAINING: usize = 6;
const DRAINS: usize = 7;
const BUSY: usize = 8;
const FORCED: usize = 9;
/// Parts prepared together with the one before them.
const JOINED: usize = 10;
/// Host submissions the line's thread made of submissions (one for a part
/// alone, one for parts joined).
const SENT: usize = 11;

/// With [`merge_on`], since the last frame-rate line: why gatherings ended
/// (nothing more in the line, a present of another queue, a part not
/// translated yet, a part not joinable or too many, a wait not met);
/// entries taken from other queues than the first's, waits among them;
/// waits for parts not translated: microseconds, met, timed out.
static MERGE_STATS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];

/// With [`Work::drains`], since the last frame line: presents the line
/// ended at with entries behind them, and of those the ones let through
/// after standing ([`Lane::drain_limit`]).
static DRAIN_HOLDS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// [`DRAIN_HOLDS`], taken.
pub(super) fn drain_holds() -> (u64, u64) {
    (DRAIN_HOLDS[0].swap(0, Relaxed), DRAIN_HOLDS[1].swap(0, Relaxed))
}
const MERGE_EMPTY: usize = 0;
const MERGE_PRESENT: usize = 1;
const MERGE_FOLDED: usize = 2;
const MERGE_REFUSED: usize = 3;
const MERGE_WAIT: usize = 4;
const MERGE_ACROSS: usize = 5;
const MERGE_WAITS_ACROSS: usize = 6;
const MERGE_HELD_US: usize = 7;
const MERGE_HELD_MET: usize = 8;
const MERGE_HELD_OUT: usize = 9;

/// Whether the line's thread takes along, with a submission, what can go
/// with it from every queue and not only its own, and waits a moment for a
/// part not translated yet (`VICTORY_MERGE_SUBMISSIONS=1`; off by default;
/// needs `VICTORY_JOIN_PARTS` of 2 or more, which bounds a gathering as it
/// does without it).
///
/// The idea is LooperSalty's, pull request 337 by Skyfrye (one host
/// submission for consecutive title submissions: there, 28 a frame became
/// about 10.5 and preparing went from 48-52 to 40-46 ms a frame). Here the
/// line does the holding already ([`Lane`]) and a part takes along what
/// follows it in its queue ([`Work::take_along`]); what is new:
///
/// - entries of the other queues, each queue's first only and in the line's
///   order, so the title's order within each queue stays: a wait of another
///   queue for a fence that a signal taken along sets (or that is reached
///   already) goes with them, and what that queue has behind it too; a wait
///   passed over is looked at again after each take;
/// - none of the other queues past a present (what follows a present goes
///   to the card after it);
/// - a part whose lists are still being translated is waited for once, at
///   most [`merge_window`] from the start of the gathering, when nothing
///   else can be taken.
///
/// Why the title cannot tell: everything taken was given by the title
/// already and stands at nothing that is not met (a wait taken along is met
/// by memory, by a fence's value now, or by a signal or bottom-of-pipe
/// write taken along before it, which goes to the card before it in the
/// same host submission, each part in a call of its own, as
/// `VICTORY_JOIN_PARTS` sends them). The signals taken along are set once
/// the whole host submission has run ([`Job::Joined`]): later than before,
/// never earlier, and no part in it waits for them on the CPU's side, nor
/// for anything the title's threads do next. What a part reads on the CPU
/// while it is prepared is checked against what the parts before it in the
/// gathering give their shaders, as before (`crate::host::joinable`).
fn merge_on() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_MERGE_SUBMISSIONS") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MERGE_SUBMISSIONS").is_some_and(|v| v == "1"))
}

/// The longest a gathering waits for a part not translated yet
/// (`VICTORY_MERGE_SUBMISSIONS_US`, 200 microseconds; 0: never).
fn merge_window() -> Duration {
    static US: OnceLock<u64> = OnceLock::new();
    Duration::from_micros(*US.get_or_init(|| number("VICTORY_MERGE_SUBMISSIONS_US").map_or(200, |us| us as u64)))
}

/// How many submissions may be in the line when a submit call returns
/// (`VICTORY_SUBMIT_DEPTH`; 64: about two frames of the title's).
fn runs_most() -> usize {
    static MOST: OnceLock<usize> = OnceLock::new();
    *MOST.get_or_init(|| number("VICTORY_SUBMIT_DEPTH").unwrap_or(64).max(1))
}

/// How many presents may be in the line when a present call returns
/// (`VICTORY_SUBMIT_FRAMES`; 1: the frame before is sent, this one may not be;
/// 0: both are).
fn frames_most() -> usize {
    static MOST: OnceLock<usize> = OnceLock::new();
    *MOST.get_or_init(|| number("VICTORY_SUBMIT_FRAMES").unwrap_or(1))
}

fn number(name: &str) -> Option<usize> {
    std::env::var(name).ok()?.trim().parse().ok()
}

thread_local! {
    /// This is the thread that does what is in the line.
    static OURS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether submissions are prepared by a thread of ours
/// (`VICTORY_ASYNC_SUBMIT=1`; needs flights with the present sent ahead, as
/// the relay has them, and lists cut at their waits).
pub(super) fn on() -> bool {
    // Diagnostics: on and off while the title runs (`crate::ab`).
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_ASYNC_SUBMIT") {
        return on && started();
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        (std::env::var_os("VICTORY_ASYNC_SUBMIT").is_some_and(|v| v == "1") || crate::list::thin::wanted()) && started()
    })
}

/// The line is about to be left for the way without it: everything in it is
/// done first. (At a present, by the title's thread that submits.)
#[cfg(feature = "diagnostics")]
pub(super) fn leave() {
    LANE.wait_presents(0);
    LANE.drain();
}

/// Starts the thread, once: whether there is one.
fn started() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        if !crate::host::late_free_present() || !super::cuts() {
            tracing::warn!("VICTORY_ASYNC_SUBMIT=1 needs the relay and lists cut at their waits: submissions are prepared by the thread that makes them");
            return false;
        }
        let worker = || {
            use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority};
            // SAFETY: this thread's own priority (above normal; the list
            // translators' cap follows it, `cores::keep_list_worker`).
            unsafe { SetThreadPriority(GetCurrentThread(), crate::cores::SUBMIT_PRIORITY) };
            crate::cores::keep_on_fast_cores("victory-submit");
            OURS.set(true);
            let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| LANE.serve()));
            if ended.is_err() {
                // Nothing would ever be sent again, and the title's thread
                // would stand at its next present for good.
                crate::host::fail(format_args!("the thread that prepares and sends submissions panicked"));
            }
        };
        match std::thread::Builder::new().name("victory-submit".into()).spawn(worker) {
            Ok(_) => {
                tracing::info!(
                    frames = frames_most(),
                    runs = runs_most(),
                    "submissions are prepared and sent by a thread of ours, not by the thread that submits (VICTORY_ASYNC_SUBMIT=1)"
                );
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "no thread to prepare submissions: the threads that make them do");
                false
            }
        }
    })
}

/// Submissions in the line that the host has not begun
/// (`crate::host::retire` waits for them too).
pub(super) fn queued() -> u64 {
    QUEUED.load(Relaxed)
}

/// Something a queue may stand at moved.
pub(super) fn wake() {
    LANE.wake();
}

/// This thread does work the line waits for.
pub(super) fn no_drain_here() {
    OURS.set(true);
}

/// Before something that has to see the submissions made so far sent: they
/// are, as far as they are free to run. Not on our own thread, which is
/// inside one of them.
pub(super) fn drain() {
    if OURS.get() {
        return;
    }
    let began = Instant::now();
    LANE.drain();
    STATS[DRAINING].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
    STATS[DRAINS].fetch_add(1, Relaxed);
}

/// A submission of `lists` to queue `this`.
pub(super) fn submit(this: This, lists: &[This]) {
    let queue = this as usize;
    if crate::list::thin::on() {
        let recordings = crate::list::thin::submitted(lists);
        if recordings.is_empty() {
            return;
        }
        let before = QUEUED.fetch_add(1, Relaxed);
        STATS[DEPTH].fetch_add(before, Relaxed);
        STATS[DEEPEST].fetch_max(before + 1, Relaxed);
        if crate::streamline::strict_router::director::staged::enabled(){for r in recordings.iter(){r.sr_on_queue();}}
        LANE.push(queue, [Job::Lists(queue, recordings)]);
        room(before + 1);
        return;
    }
    let jobs = jobs_of(this, lists);
    let runs = jobs.iter().filter(|j| j.runs()).count() as u64;
    let before = QUEUED.fetch_add(runs, Relaxed);
    STATS[RUNS].fetch_add(runs, Relaxed);
    STATS[DEPTH].fetch_add(before, Relaxed);
    STATS[DEEPEST].fetch_max(before + runs, Relaxed);
    LANE.push(queue, jobs);
    room(before + runs);
}

/// Waits for room in the line, with `queued` submissions in it.
fn room(queued: u64) {
    if queued > runs_most() as u64 {
        let began = Instant::now();
        let _waiting = crate::timeline::span("a submission waits for room in the line");
        LANE.wait_runs(runs_most());
        STATS[ROOM].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
    }
}

/// What a submission of `lists` is in the line.
fn jobs_of(this: This, lists: &[This]) -> Vec<Job> {
    let queue = this as usize;
    // In one piece up to the first list that waits for a memory value, as
    // `super::submit_cut` runs them; the rest part by part.
    let first = lists.iter().position(|&l| crate::list::cut_list(l)).unwrap_or(lists.len());
    #[cfg(feature = "diagnostics")]
    crate::capture::op(queue, || {
        let named: Vec<String> = lists
            .iter()
            .map(|&l| match crate::list::host_list(l) {
                Some(h) => format!("{:#x}", std::ptr::from_ref(h) as usize),
                None => format!("title {l:?}"),
            })
            .collect();
        format!(
            "SUBMIT queue kind {} lists {named:?} to the line (the first {first} in one piece)",
            super::queue(this).kind
        )
    });
    let mut jobs: Vec<Job> = Vec::new();
    if first > 0 {
        let (taken, order) = crate::list::detach(&lists[..first]);
        jobs.push(Job::Run(queue, taken, order));
    }
    if first < lists.len() {
        for (waits, taken, order) in crate::list::detach_parts(&lists[first..]) {
            jobs.extend(waits.into_iter().map(Job::Value));
            jobs.push(Job::Run(queue, taken, order));
        }
    }
    jobs
}

/// A signal of queue `this`: behind what it has in the line; if that is
/// nothing, behind the flights in the air, or now.
pub(super) fn signal(this: This, fence: This, value: u64) {
    let fence = fence as usize;
    LANE.push_behind(this as usize, false, Job::Signal(fence, value), || {
        if !crate::host::late_signal(fence, value) {
            crate::fence::set(fence as This, value);
        }
    });
}

/// Queue `this` waits for `fence`: nothing if it has nothing in the line and
/// the fence is there already.
pub(super) fn wait(this: This, fence: This, value: u64) {
    let always = crate::fence::completed(fence) < value;
    LANE.push_behind(this as usize, always, Job::Wait(fence as usize, value), || {});
}

/// A present on queue `this` of `texture`, in the state the lists recorded so
/// far leave it in.
pub(super) fn present(
    this: This,
    texture: Option<(std::sync::Arc<crate::resource::HostTexture>, u32)>,
    overlay: Option<(std::sync::Arc<crate::resource::HostTexture>, u32)>,
    shown: super::Shown,
) {
    QUEUED.fetch_add(1, Relaxed);
    STATS[PRESENTS].fetch_add(1, Relaxed);
    crate::streamline::strict_router::base::queued(shown.frame,this as usize,texture.as_ref().map(|(a,_)|a),overlay.is_some());
    LANE.push(this as usize, [Job::Present(texture, overlay, shown)]);
    let began = Instant::now();
    let _waiting = crate::timeline::span("a present waits for the one before it to be sent");
    LANE.wait_presents(frames_most());
    STATS[AT_PRESENT].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
}

/// For the frame-rate line.
pub(super) fn line(frames: f64) {
    let s: Vec<f64> = STATS.iter().map(|s| s.swap(0, Relaxed) as f64).collect();
    let ms = |i: usize| s[i] / 1000.0 / frames;
    tracing::info!(
        "submissions prepared by a thread of ours, per frame (VICTORY_ASYNC_SUBMIT): {:.1} in {:.1} presents, {:.1} in the line \
         when one was added (at most {:.0}); that thread worked {:.1} ms; threads of the title waited {:.1} ms for room in the \
         line, {:.1} ms at presents, {:.1} ms in {:.1} drains; waits not met at a present {:.2}; {:.1} of the \
         submissions were prepared together with the one before them (VICTORY_JOIN_PARTS)",
        s[RUNS] / frames,
        s[PRESENTS] / frames,
        s[DEPTH] / s[RUNS].max(1.0),
        s[DEEPEST],
        ms(BUSY),
        ms(ROOM),
        ms(AT_PRESENT),
        ms(DRAINING),
        s[DRAINS] / frames,
        s[FORCED] / frames,
        s[JOINED] / frames
    );
    let m: Vec<f64> = MERGE_STATS.iter().map(|s| s.swap(0, Relaxed) as f64 / frames).collect();
    tracing::info!(
        "host submissions per frame from the line: {:.1} for {:.1} submissions given (VICTORY_MERGE_SUBMISSIONS=1 \
         gathers across queues: now {}); gatherings ended at: nothing more {:.1}, a present of another queue {:.1}, \
         a part not translated {:.1}, a part not joinable or too many {:.1}, a wait not met {:.1}; {:.1} entries \
         taken from other queues ({:.1} of them waits); waited {:.2} ms for parts not translated, {:.1} times in \
         time and {:.1} not",
        s[SENT] / frames,
        s[RUNS] / frames,
        merge_on(),
        m[MERGE_EMPTY],
        m[MERGE_PRESENT],
        m[MERGE_FOLDED],
        m[MERGE_REFUSED],
        m[MERGE_WAIT],
        m[MERGE_ACROSS],
        m[MERGE_WAITS_ACROSS],
        m[MERGE_HELD_US] / 1000.0,
        m[MERGE_HELD_MET],
        m[MERGE_HELD_OUT],
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    type Log = Arc<Mutex<Vec<String>>>;

    /// A job of a test: what it stands at, and what it does.
    enum T {
        /// Stands until the fence has the value.
        Wait(usize, u64),
        Run(&'static str, Log),
        /// Runs once the gate is open: a submission that takes long.
        Slow(&'static str, Log, Arc<(Mutex<bool>, Condvar)>),
        Signal(usize, u64, Log),
        Present(&'static str, Log),
        /// Takes others of its kind, waits that are met, and signals along.
        Group(Vec<&'static str>, Log, Vec<(usize, u64)>),
        /// Stands for `parts` not known yet (lists not translated): free once
        /// the fence has the value.
        Folded(usize, u64, Vec<T>),
        /// The drain model ([`Model`]): a flight of frame N sent ahead, and
        /// a present of frame N that waits until every flight has landed.
        Flight(u64, Arc<Model>),
        Drain(u64, Arc<Model>),
    }

    impl Work for T {
        type Ask = (usize, u64);
        fn ask(&self) -> Option<(usize, u64)> {
            match self {
                &T::Wait(fence, value) | &T::Folded(fence, value, _) => Some((fence, value)),
                _ => None,
            }
        }
        fn folded(&self) -> bool {
            matches!(self, T::Folded(..))
        }
        fn unfold(self) -> Vec<T> {
            match self {
                T::Folded(_, _, parts) => parts,
                other => vec![other],
            }
        }
        fn drains() -> bool {
            DRAINS_HERE.get()
        }
        fn met(ask: &(usize, u64)) -> bool {
            crate::fence::completed(ask.0 as This) >= ask.1
        }
        fn shows(&self) -> bool {
            matches!(self, T::Present(..) | T::Drain(..))
        }
        fn runs(&self) -> bool {
            matches!(self, T::Run(..) | T::Slow(..) | T::Group(..) | T::Folded(..) | T::Flight(..))
        }
        fn take_along(&mut self, next: T) -> Result<bool, T> {
            let T::Group(names, _, signals) = self else {
                return Err(next);
            };
            match next {
                T::Group(more, ..) if names.len() < 3 => {
                    names.extend(more);
                    Ok(true)
                }
                T::Wait(f, v) if crate::fence::completed(f as This) >= v || signals.contains(&(f, v)) => Ok(false),
                T::Signal(f, v, _) => {
                    signals.push((f, v));
                    Ok(false)
                }
                other => Err(other),
            }
        }
        fn merges() -> bool {
            MERGES_HERE.get()
        }
        fn go(self, forced: bool) {
            match self {
                T::Wait(..) => {
                    if forced {
                        FORCED_HERE.with(|f| f.set(f.get() + 1));
                    }
                }
                T::Run(name, log) | T::Present(name, log) => log.lock().unwrap().push(name.into()),
                T::Slow(name, log, gate) => {
                    let mut open = gate.0.lock().unwrap();
                    while !*open {
                        open = gate.1.wait(open).unwrap();
                    }
                    log.lock().unwrap().push(name.into());
                }
                T::Signal(fence, value, log) => {
                    log.lock().unwrap().push(format!("signal {value}"));
                    crate::fence::set(fence as This, value);
                }
                T::Group(names, log, signals) => {
                    log.lock().unwrap().push(names.join("+"));
                    for (fence, value) in signals {
                        crate::fence::set(fence as This, value);
                    }
                }
                T::Folded(..) => unreachable!("unfolded before it goes"),
                T::Flight(frame, model) => model.send(frame),
                T::Drain(frame, model) => model.drain(frame),
            }
        }
    }

    thread_local! {
        static FORCED_HERE: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
        /// This test's line gathers across queues (`Work::merges`).
        static MERGES_HERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// This test's line drains at presents (`Work::drains`).
        static DRAINS_HERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Gathering across queues: a wait of another queue met by a signal
    /// taken along goes with it, and what that queue has behind it; the
    /// queues keep their order; nothing of another queue past a present.
    #[test]
    fn a_gathering_takes_other_queues_behind_a_signal_it_carries() {
        MERGES_HERE.set(true);
        let lane = Lane::new();
        let log: Log = Default::default();
        let f = fence();
        let part = |name| T::Group(vec![name], log.clone(), Vec::new());
        lane.push(2, [T::Wait(f, 1), part("x")]);
        lane.push(1, [part("a"), T::Signal(f, 1, log.clone()), part("b")]);
        look(&lane);
        assert_eq!(*log.lock().unwrap(), ["a+x+b"]);
        assert_eq!(value(f), 1);
        // A present of another queue: what is behind it waits for it.
        lane.push(1, [part("c")]);
        lane.push(3, [T::Present("present", log.clone())]);
        lane.push(4, [part("y")]);
        look(&lane);
        assert_eq!(*log.lock().unwrap(), ["a+x+b", "c", "present", "y"]);
        let state = lane.lock();
        assert_eq!((state.presents, state.runs, state.items.len(), state.along.len()), (0, 0, 0, 0));
        drop(state);
        MERGES_HERE.set(false);
        // Without it, the other queue goes on its own.
        let log2: Log = Default::default();
        let g = fence();
        let part = |name| T::Group(vec![name], log2.clone(), Vec::new());
        lane.push(2, [T::Wait(g, 1), part("x")]);
        lane.push(1, [part("a"), T::Signal(g, 1, log2.clone()), part("b")]);
        look(&lane);
        assert_eq!(*log2.lock().unwrap(), ["a+b", "x"]);
    }

    fn fence() -> usize {
        let mut f = std::ptr::null();
        assert_eq!(crate::fence::create(std::ptr::null(), 0, 0, &crate::fence::FENCE_IIDS[0], &mut f), super::super::S_OK);
        f as usize
    }

    fn value(f: usize) -> u64 {
        crate::fence::completed(f as This)
    }

    fn look(lane: &Lane<T>) {
        let limit = lane.lock().next;
        lane.look(limit);
    }

    /// A queue's order is kept, a wait for another queue's signal holds only
    /// what is behind it on its own queue, and the oldest goes first.
    #[test]
    fn queues_keep_their_order_and_wait_for_each_others_fences() {
        let lane = Lane::new();
        let log: Log = Default::default();
        let f = fence();
        let run = |name| T::Run(name, log.clone());
        // The compute queue waits for what the graphics queue signals later.
        lane.push(2, [T::Wait(f, 1), run("compute")]);
        lane.push(1, [run("draw 1")]);
        lane.push_behind(1, false, T::Signal(f, 1, log.clone()), || panic!("the queue is not empty"));
        lane.push(1, [run("draw 2")]);
        look(&lane);
        assert_eq!(*log.lock().unwrap(), ["draw 1", "signal 1", "compute", "draw 2"]);
        assert_eq!(value(f), 1);
        // Nothing in the line: a signal is at once.
        let mut done = false;
        lane.push_behind(1, false, T::Signal(f, 2, log.clone()), || done = true);
        assert!(done);
    }

    /// A submission takes what follows it in its queue along, up to what it
    /// cannot take, which stays at its place; the counts come out even.
    #[test]
    fn submissions_take_those_behind_them_along() {
        let lane = Lane::new();
        let log: Log = Default::default();
        let f = fence();
        let part = |name| T::Group(vec![name], log.clone(), Vec::new());
        lane.push(1, [part("a"), T::Wait(f, 0), part("b")]);
        lane.push(2, [part("other queue"), T::Wait(f, 1), part("behind a's signal")]);
        lane.push(1, [T::Signal(f, 1, log.clone()), T::Wait(f, 1), part("c"), part("d")]);
        lane.push(1, [T::Wait(f, 9), part("held"), T::Present("present", log.clone()), part("next frame")]);
        // What came after the look was asked for is not touched.
        let limit = lane.lock().next;
        lane.push(1, [part("later")]);
        lane.look(limit);
        assert_eq!(
            *log.lock().unwrap(),
            ["a+b+c", "other queue+behind a's signal", "d", "held", "present", "next frame"],
            "{:?}",
            lane.lock().items.len()
        );
        look(&lane);
        assert_eq!(log.lock().unwrap().last().unwrap(), "later");
        let state = lane.lock();
        assert_eq!((state.presents, state.runs, state.items.len()), (0, 0, 0));
    }

    /// A wait that nothing meets holds its queue until a present, which
    /// comes behind everything given before it and before what comes after.
    #[test]
    fn a_present_goes_behind_everything_before_it_met_or_not() {
        let lane = Lane::new();
        let log: Log = Default::default();
        let f = fence();
        let run = |name| T::Run(name, log.clone());
        lane.push(2, [T::Wait(f, 9), run("held")]);
        lane.push(1, [run("draw")]);
        look(&lane);
        assert_eq!(*log.lock().unwrap(), ["draw"], "the wait holds its queue and no other");
        lane.push(1, [T::Present("present", log.clone())]);
        lane.push(1, [run("next frame")]);
        lane.push(2, [T::Wait(f, 10), run("held again")]);
        look(&lane);
        assert_eq!(*log.lock().unwrap(), ["draw", "held", "present", "next frame"]);
        assert_eq!(FORCED_HERE.get(), 1);
        // The second wait is met by a signal of the CPU.
        crate::fence::set(f as This, 10);
        look(&lane);
        assert_eq!(log.lock().unwrap().last().unwrap(), "held again");
        assert_eq!(FORCED_HERE.get(), 1);
        let state = lane.lock();
        assert_eq!((state.presents, state.runs, state.items.len()), (0, 0, 0));
    }

    /// With the thread: a fence behind a submission is not reached before the
    /// submission has been done, presents hold the title back a frame later,
    /// and a drain comes back when everything was done.
    #[test]
    fn the_title_goes_on_and_is_told_in_order() {
        let lane: &'static Lane<T> = Box::leak(Box::new(Lane::new()));
        std::thread::spawn(|| lane.serve());
        let log: Log = Default::default();
        let f = fence();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        lane.push(1, [T::Slow("slow", log.clone(), gate.clone())]);
        lane.push_behind(1, false, T::Signal(f, 1, log.clone()), || panic!("behind the submission"));
        lane.push(1, [T::Present("present 1", log.clone())]);
        // One present may be in the line: this returns with it there.
        lane.wait_presents(1);
        assert_eq!(value(f), 0);
        assert!(log.lock().unwrap().is_empty());
        // A fence behind a submission being done (no longer in the line).
        while lane.lock().running.is_none() {
            std::thread::yield_now();
        }
        lane.push(1, [T::Run("second", log.clone())]);
        lane.push(1, [T::Present("present 2", log.clone())]);
        let opener = {
            let gate = gate.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                *gate.0.lock().unwrap() = true;
                gate.1.notify_all();
            })
        };
        lane.wait_presents(1);
        assert!(value(f) == 1, "the first frame was done");
        lane.drain();
        assert_eq!(*log.lock().unwrap(), ["slow", "signal 1", "present 1", "second", "present 2"]);
        opener.join().unwrap();
        // A wait the CPU meets without telling anybody; a drain does not
        // stand at it.
        lane.push(1, [T::Wait(f, 5), T::Run("after the wait", log.clone())]);
        lane.drain();
        assert_eq!(log.lock().unwrap().len(), 5);
        lane.wait_runs(0);
        crate::fence::set(f as This, 5);
        while log.lock().unwrap().len() < 6 {
            std::thread::yield_now();
        }
    }

    /// The present drain: with it, nothing of frame 2 is prepared before
    /// frame 1's present, even where frame 1 has a wait not met on another
    /// queue (without it, frame 2's first submission of a third queue goes
    /// first: the cross-frame overlap of trustno1-coder/VIctory-NVIDIA#2185).
    #[test]
    fn with_the_drain_nothing_of_the_next_frame_goes_before_the_present() {
        let order = |drains: bool| {
            DRAINS_HERE.set(drains);
            let lane = Lane::new();
            let log: Log = Default::default();
            let f = fence();
            let run = |name| T::Run(name, log.clone());
            lane.push(2, [T::Wait(f, 9), run("frame 1 compute")]);
            lane.push(1, [run("frame 1 draw"), T::Present("present 1", log.clone())]);
            lane.push(3, [run("frame 2 first")]);
            look(&lane);
            DRAINS_HERE.set(false);
            let state = lane.lock();
            assert_eq!((state.presents, state.runs, state.items.len()), (0, 0, 0));
            drop(state);
            let log = log.lock().unwrap().clone();
            log
        };
        assert_eq!(order(false), ["frame 1 draw", "frame 2 first", "frame 1 compute", "present 1"]);
        assert_eq!(order(true), ["frame 1 draw", "frame 1 compute", "present 1", "frame 2 first"]);
    }

    /// With the drain a submission takes nothing along from behind another
    /// queue's present: neither its own queue's next (`take_along`) nor, with
    /// the gathering across queues, anything (`Lane::gather`).
    #[test]
    fn with_the_drain_nothing_behind_a_present_is_taken_along() {
        let order = |drains: bool, merges: bool| {
            DRAINS_HERE.set(drains);
            MERGES_HERE.set(merges);
            let lane = Lane::new();
            let log: Log = Default::default();
            let part = |name| T::Group(vec![name], log.clone(), Vec::new());
            lane.push(1, [part("a")]);
            lane.push(3, [T::Present("present", log.clone())]);
            lane.push(1, [part("b")]);
            lane.push(2, [part("c")]);
            look(&lane);
            DRAINS_HERE.set(false);
            MERGES_HERE.set(false);
            let log = log.lock().unwrap().clone();
            log
        };
        assert_eq!(order(false, false), ["a+b", "present", "c"]);
        assert_eq!(order(false, true), ["a+b", "present", "c"]);
        assert_eq!(order(true, false), ["a", "present", "b", "c"]);
        assert_eq!(order(true, true), ["a", "present", "b+c"]);
    }

    /// A present that cannot go because what is before it stands at lists
    /// not translated: what is behind it waits `HOLD_MS` and is then let
    /// through, once; the line never stands for good.
    #[test]
    fn a_held_present_lets_the_next_frame_through_after_a_while() {
        DRAINS_HERE.set(true);
        let lane = Lane::new();
        let log: Log = Default::default();
        let f = fence();
        lane.push(2, [T::Folded(f, 1, vec![T::Run("frame 1 late", log.clone())])]);
        lane.push(1, [T::Present("present 1", log.clone())]);
        lane.push(3, [T::Run("frame 2", log.clone())]);
        look(&lane);
        assert!(log.lock().unwrap().is_empty(), "held");
        assert!(lane.lock().hold.is_some_and(|h| h.present == 1 && h.stuck.is_some() && !h.released));
        std::thread::sleep(Duration::from_millis(crate::host::drain::HOLD_MS + 50));
        look(&lane);
        assert_eq!(*log.lock().unwrap(), ["frame 2"], "let through");
        assert!(lane.lock().hold.is_some_and(|h| h.released));
        crate::fence::set(f as This, 1);
        look(&lane);
        assert_eq!(*log.lock().unwrap(), ["frame 2", "frame 1 late", "present 1"]);
        assert!(lane.lock().hold.is_none());
        DRAINS_HERE.set(false);
    }

    /// The drain model: flights sent ahead are landed by a thread of their
    /// own (the relay), which takes the guards' lock to merge into title
    /// memory (as `map_decouple=3` keeps it: never waited under) and the
    /// capture arena's lock to give a landed flight's room back (flight
    /// capture's `card_done`), and sets the fence a later wait stands at
    /// (`late_signal`). A present waits until nothing is in the air.
    struct Model {
        state: Mutex<ModelState>,
        moved: Condvar,
        guards: Mutex<()>,
        arena: Mutex<u64>,
        fence: usize,
    }

    #[derive(Default)]
    struct ModelState {
        /// The frames of the flights in the air; flights sent.
        air: Vec<u64>,
        sent: u64,
        /// The last frame presented (drained).
        presented: u64,
        /// A flight of frame N sent while one of an earlier frame was in the
        /// air, or before frame N-1's present.
        crossed: Vec<(u64, u64)>,
        /// The most in the air at once.
        most: usize,
        presents: u64,
        done: bool,
    }

    impl Model {
        fn send(&self, frame: u64) {
            let mut s = self.state.lock().unwrap();
            if let Some(&older) = s.air.iter().find(|&&f| f < frame) {
                s.crossed.push((frame, older));
            }
            if s.presented + 1 < frame {
                let presented = s.presented;
                s.crossed.push((frame, presented));
            }
            s.air.push(frame);
            s.sent += 1;
            s.most = s.most.max(s.air.len());
            drop(s);
            self.moved.notify_all();
        }

        fn drain(&self, frame: u64) {
            let mut s = self.state.lock().unwrap();
            while !s.air.is_empty() {
                s = self.moved.wait(s).unwrap();
            }
            s.presented = frame;
            s.presents += 1;
        }

        /// The relay: lands the oldest flight a moment after it was sent.
        fn land(&self) {
            loop {
                let mut s = self.state.lock().unwrap();
                while s.air.is_empty() && !s.done {
                    s = self.moved.wait(s).unwrap();
                }
                if s.done {
                    return;
                }
                drop(s);
                std::thread::sleep(Duration::from_micros(200));
                let merged = self.guards.lock().unwrap();
                *self.arena.lock().unwrap() += 1;
                drop(merged);
                let mut s = self.state.lock().unwrap();
                let frame = s.air.remove(0);
                if !s.air.contains(&frame) {
                    // That frame's flights in the air have all landed: its signal.
                    crate::fence::set(self.fence as This, frame);
                }
                drop(s);
                self.moved.notify_all();
            }
        }
    }

    /// With the drain, the relay, the guards' lock and flight capture's
    /// arena (as modelled in [`Model`]): 40 frames of flights on two queues,
    /// the second waiting for the first's signal, all go; no flight of a
    /// frame is sent before the frame before it has been presented and
    /// landed; and nobody stands for good (a watchdog of 30 s).
    #[test]
    fn with_the_drain_the_line_and_the_landings_never_stand_for_each_other() {
        let lane: &'static Lane<T> = Box::leak(Box::new(Lane::new()));
        std::thread::spawn(|| {
            DRAINS_HERE.set(true);
            lane.serve()
        });
        let model = Arc::new(Model {
            state: Mutex::default(),
            moved: Condvar::new(),
            guards: Mutex::new(()),
            arena: Mutex::new(0),
            fence: fence(),
        });
        let relay = {
            let model = model.clone();
            std::thread::spawn(move || model.land())
        };
        const FRAMES: u64 = 40;
        let (done, finished) = std::sync::mpsc::channel();
        let title = {
            let model = model.clone();
            std::thread::spawn(move || {
                for frame in 1..=FRAMES {
                    for i in 0..6 {
                        // A write fault of the title's: the guards' lock,
                        // not waited under (a push never waits).
                        let fault = model.guards.lock().unwrap();
                        lane.push(1, [T::Flight(frame, model.clone())]);
                        drop(fault);
                        if i == 2 {
                            // Compute behind graphics' signal of this frame
                            // (set once its flights in the air have landed).
                            lane.push(2, [T::Wait(model.fence, frame), T::Flight(frame, model.clone())]);
                        }
                    }
                    lane.push(1, [T::Drain(frame, model.clone())]);
                    lane.wait_presents(1);
                }
                lane.wait_presents(0);
                lane.drain();
                done.send(()).unwrap();
            })
        };
        finished.recv_timeout(Duration::from_secs(30)).expect("the line, the drain and the landings stood for each other");
        title.join().unwrap();
        let mut s = model.state.lock().unwrap();
        assert_eq!(s.sent, FRAMES * 7);
        assert_eq!((s.presented, s.presents), (FRAMES, FRAMES));
        assert!(s.crossed.is_empty(), "flights of a frame sent across the present before: {:?}", s.crossed);
        assert!(s.air.is_empty());
        assert!(s.most >= 2, "flights overlap inside a frame ({})", s.most);
        assert_eq!(*model.arena.lock().unwrap(), FRAMES * 7);
        s.done = true;
        drop(s);
        model.moved.notify_all();
        relay.join().unwrap();
    }

}
