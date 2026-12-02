//! `prep_split`: where a frame's "preparing" goes, measured only (the
//! live switch `prep_split`, `VICTORY_PREP_SPLIT`; 0 by default: no clock
//! is read and nothing is counted, and nothing anywhere does other work for
//! any value).
//!
//! The frame line's "preparing" is the submitting thread's time in
//! `Host::submit` (`crate::host`) from the write-watch asking to the lists
//! going to the queue, the settles inside it left out. Its "copies" are the
//! title memory copies and refreshes inside it ([`crate::host::PREPARING`]).
//!
//! With `prep_split` 1 that time is cut into [`STAGES`], one clock read at
//! each boundary, each stage with the copies' time that fell inside it: what
//! is left of a stage is its time that is not copies. Beside it, on the same
//! thread, the rest of `Host::submit` and what follows it ([`BESIDE`]).
//! Inside the stages, timed by call: parts of the submitting thread's work
//! ([`SUB`]), and parts done on any thread, by whose they are ([`ANY`],
//! [`ROLES`]); a submission's spreads over the kept threads ([`fan_begin`]).
//! The list steps are counted by kind.
//!
//! With 2, also every list step's time by kind ([`STEP_KINDS`]; one clock
//! read where the kind changes) and, on the threads that record the title's
//! lists, each draw's and dispatch's parts ([`DRAW_PARTS`]).
//!
//! One line a second, under `victory_gpu::host` ([`line`]), with the clock
//! reads it made and what they cost here ([`clock_ns`]).

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering::Relaxed};
use std::time::Instant;

/// The level in effect ([`refresh`]): 0 off, 1 the stages, 2 also steps and
/// draws.
static LEVEL: AtomicU8 = AtomicU8::new(0);

/// The level in effect now.
#[inline]
pub(crate) fn level() -> u8 {
    LEVEL.load(Relaxed)
}

/// Whether anything is timed.
#[inline]
pub(crate) fn on() -> bool {
    level() != 0
}

/// Read again from the live switch ([`crate::perf::PREP_SPLIT`]): at every
/// submission and every line.
pub(crate) fn refresh() -> u8 {
    let level = crate::perf::PREP_SPLIT.now().min(2) as u8;
    LEVEL.store(level, Relaxed);
    level
}

#[cfg(test)]
thread_local! {
    /// The clock reads this thread made (tests).
    static READS_HERE: Cell<u64> = const { Cell::new(0) };
}

/// The clock: the one place this module reads it.
#[inline]
fn clock() -> Instant {
    #[cfg(test)]
    READS_HERE.set(READS_HERE.get() + 1);
    Instant::now()
}

fn ns_between(from: Instant, to: Instant) -> u64 {
    to.saturating_duration_since(from).as_nanos() as u64
}

/// The copies' microseconds so far (the frame line's "copies").
#[inline]
fn copies_us() -> u64 {
    crate::host::PREPARING[0].load(Relaxed)
}

/// The stages of a submission's preparing, in the order they come
/// (`Host::submit`): what to ask the write watch about; the asking; title
/// bytes under flights' writes (their settles left out, as the frame line
/// leaves them); what flights in the air write, the fence, the planned
/// copies' guard; the refreshes in front of the steps; the lists' steps;
/// the last fills and refreshes and the asking's end; the snapshots; the
/// writes declared (picked views, pass notes, shader writes); the copies in
/// the card's memory (gathered and recorded, or taken); the other writers'
/// bytes copied on the card; the placed copies' bytes noted; and the tail:
/// the heaps' records and the slots that waited (or, published, the
/// read-backs and writes noted).
pub(crate) const STAGES: [&str; 13] =
    ["gather", "ask", "under", "air", "front", "steps", "flush", "snapshots", "declare", "card", "writers", "placed", "tail"];

/// [`STAGES`] by name.
pub(crate) mod stage {
    pub(crate) const GATHER: usize = 0;
    pub(crate) const ASK: usize = 1;
    pub(crate) const UNDER: usize = 2;
    pub(crate) const AIR: usize = 3;
    pub(crate) const FRONT: usize = 4;
    pub(crate) const STEPS: usize = 5;
    pub(crate) const FLUSH: usize = 6;
    pub(crate) const SNAPSHOTS: usize = 7;
    pub(crate) const DECLARE: usize = 8;
    pub(crate) const CARD: usize = 9;
    pub(crate) const WRITERS: usize = 10;
    pub(crate) const PLACED: usize = 11;
    pub(crate) const TAIL: usize = 12;
}

/// The submitting thread's time beside the preparing: in `Host::submit`
/// ahead of it (the submission lock and wait for what was sent, the steps
/// planned for the card, the waits for flights, the sweep and the other
/// copies' writers), the settles inside it, the sending after it; and after
/// `Host::submit`, the flight noted in the line and what follows (settles,
/// landed lists reset).
pub(crate) const BESIDE: [&str; 7] = ["lock", "card_plan", "waits", "sweep", "settles", "sending", "after"];

/// [`BESIDE`] by name.
pub(crate) mod beside {
    pub(crate) const LOCK: usize = 0;
    pub(crate) const CARD_PLAN: usize = 1;
    pub(crate) const WAITS: usize = 2;
    pub(crate) const SWEEP: usize = 3;
    pub(crate) const SETTLES: usize = 4;
    pub(crate) const SENDING: usize = 5;
    pub(crate) const AFTER: usize = 6;
}

/// Parts of the submitting thread's stages, timed by call (with the copies
/// inside them): the front's spans gathered from every step; the flushes
/// before our own title writes (`written_at`, `keep_ahead`); the copies in
/// the card's memory gathered, recorded, or taken (published); the wait for
/// the heaps' records; the slots made that waited for a texture.
pub(crate) const SUB: [&str; 7] =
    ["front_spans", "written_at", "card_gather", "card_record", "card_take", "heaps_wait", "make_waiting"];

/// [`SUB`] by name.
pub(crate) mod sub {
    pub(crate) const FRONT_SPANS: usize = 0;
    pub(crate) const WRITTEN_AT: usize = 1;
    pub(crate) const CARD_GATHER: usize = 2;
    pub(crate) const CARD_RECORD: usize = 3;
    pub(crate) const CARD_TAKE: usize = 4;
    pub(crate) const HEAPS_WAIT: usize = 5;
    pub(crate) const MAKE_WAITING: usize = 6;
}

/// Parts done on any thread, timed by call: the kernel's write watch asked
/// (`GetWriteWatch`); the guards asked and armed again before a copy; a
/// refresh's asking (either of those, and the journal); the stale runs
/// found (bookkeeping); the bytes taken (the copying itself); the title's
/// write faults on guarded blocks handled (opening).
pub(crate) const ANY: [&str; 6] = ["kernel_asks", "guards", "refresh_ask", "stale_runs", "take", "faults"];

/// [`ANY`] by name.
pub(crate) mod any {
    pub(crate) const KERNEL_ASKS: usize = 0;
    pub(crate) const GUARDS: usize = 1;
    pub(crate) const REFRESH_ASK: usize = 2;
    pub(crate) const STALE_RUNS: usize = 3;
    pub(crate) const TAKE: usize = 4;
    pub(crate) const FAULTS: usize = 5;
}

/// Whose thread a part of [`ANY`] ran on: the submitting thread while it
/// prepares, the kept threads on its spread work, any other.
pub(crate) const ROLES: [&str; 3] = ["submitting", "helpers", "others"];
const SUBMITTING: u8 = 0;
const HELPER: u8 = 1;
const OTHER: u8 = 2;

thread_local! {
    /// This thread's [`ROLES`] entry.
    static ROLE: Cell<u8> = const { Cell::new(OTHER) };
}

/// The kinds of a list's steps (`crate::host`'s `Step`), in the order
/// `Host::run_deferred` meets them.
pub(crate) const STEP_KINDS: [&str; 9] = ["refresh", "fill", "copy", "placed", "run", "host", "texture", "gpu_write", "plane"];

/// [`STEP_KINDS`] by name.
pub(crate) mod step {
    pub(crate) const REFRESH: usize = 0;
    pub(crate) const FILL: usize = 1;
    pub(crate) const COPY: usize = 2;
    pub(crate) const PLACED: usize = 3;
    pub(crate) const RUN: usize = 4;
    pub(crate) const HOST: usize = 5;
    pub(crate) const TEXTURE: usize = 6;
    pub(crate) const GPU_WRITE: usize = 7;
    pub(crate) const PLANE: usize = 8;
}

/// A draw's or dispatch's parts on the thread that records it (level 2):
/// the host pipeline looked up; the textures picked by index made ready
/// (`early_textures`); heaps, root signature and pipeline set; descriptor
/// tables written; title memory views and the root constants; root views;
/// vertex and index buffers and target states (draws).
pub(crate) const DRAW_PARTS: [&str; 7] =
    ["pipeline", "early_textures", "set", "tables", "constants", "root_views", "vertex_index"];

/// [`DRAW_PARTS`] by name.
pub(crate) mod draw {
    pub(crate) const PIPELINE: usize = 0;
    pub(crate) const EARLY_TEXTURES: usize = 1;
    pub(crate) const SET: usize = 2;
    pub(crate) const TABLES: usize = 3;
    pub(crate) const CONSTANTS: usize = 4;
    pub(crate) const ROOT_VIEWS: usize = 5;
    pub(crate) const VERTEX_INDEX: usize = 6;
}

/// Since the last line: per stage nanoseconds and copies' microseconds.
static STAGE_NS: [AtomicU64; 13] = [const { AtomicU64::new(0) }; 13];
static STAGE_COPIES_US: [AtomicU64; 13] = [const { AtomicU64::new(0) }; 13];
/// Per [`BESIDE`] entry, nanoseconds.
static BESIDE_NS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
/// Per [`SUB`] entry: calls, nanoseconds, copies' microseconds.
static SUB_N: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
static SUB_NS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
static SUB_COPIES_US: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
/// Per [`ANY`] entry and [`ROLES`] entry: calls, nanoseconds.
static ANY_N: [[AtomicU64; 3]; 6] = [const { [const { AtomicU64::new(0) }; 3] }; 6];
static ANY_NS: [[AtomicU64; 3]; 6] = [const { [const { AtomicU64::new(0) }; 3] }; 6];
/// Per [`STEP_KINDS`] entry: steps (level 1 and 2), nanoseconds (level 2).
static STEP_N: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
static STEP_NS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
/// The submitting thread's spreads over the kept threads while it prepares:
/// spreads, their jobs, nanoseconds from handing out to the last done (the
/// spreading thread's), nanoseconds of the jobs on all threads, spreads run
/// on this thread alone (fewer than two pieces), jobs the spreading thread
/// ran itself.
static FAN: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
const FAN_COUNT: usize = 0;
const FAN_JOBS: usize = 1;
const FAN_WALL: usize = 2;
const FAN_SUMMED: usize = 3;
const FAN_INLINE: usize = 4;
const FAN_SELF: usize = 5;
/// Per [`DRAW_PARTS`] entry nanoseconds, then draws and dispatches timed.
static DRAW_NS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
/// Submissions whose preparing was timed whole.
static TIMED: AtomicU64 = AtomicU64::new(0);
/// Clock reads of the laps and the steps (the parts' are their calls, two
/// each), and of the draws.
static READS: AtomicU64 = AtomicU64::new(0);
static DRAW_READS: AtomicU64 = AtomicU64::new(0);

/// A submission's clock on the submitting thread: each boundary of
/// [`STAGES`] and [`BESIDE`], summed here and added once, when it goes.
/// With the switch off it holds no time and never reads the clock.
pub(crate) struct Lap {
    at: Option<(Instant, u64)>,
    stage_ns: [u64; 13],
    stage_us: [u64; 13],
    beside_ns: [u64; 7],
    reads: u64,
    prepared: bool,
}

impl Lap {
    /// At `Host::submit`'s start (the level is read again here).
    pub(crate) fn begin() -> Lap {
        Lap::begin_at(refresh())
    }

    fn begin_at(level: u8) -> Lap {
        let at = (level != 0).then(|| (clock(), copies_us()));
        Lap { at, stage_ns: [0; 13], stage_us: [0; 13], beside_ns: [0; 7], reads: u64::from(at.is_some()), prepared: false }
    }

    /// Nanoseconds and copies' microseconds since the last boundary, which
    /// is now.
    #[inline]
    fn take(&mut self) -> Option<(u64, u64)> {
        let (at, copies) = self.at.as_mut()?;
        let (now, copies_now) = (clock(), copies_us());
        let took = (ns_between(*at, now), copies_now.saturating_sub(*copies));
        (*at, *copies) = (now, copies_now);
        self.reads += 1;
        Some(took)
    }

    /// What came since the last boundary was stage `i` ([`stage`]).
    #[inline]
    pub(crate) fn stage(&mut self, i: usize) {
        if let Some((ns, us)) = self.take() {
            self.stage_ns[i] += ns;
            self.stage_us[i] += us;
        }
    }

    /// What came since the last boundary was `i` of [`BESIDE`].
    #[inline]
    pub(crate) fn beside(&mut self, i: usize) {
        if let Some((ns, _)) = self.take() {
            self.beside_ns[i] += ns;
        }
    }

    /// The preparing begins: this thread's parts of [`ANY`] and its spreads
    /// are the submitting thread's until [`Lap::prepared`].
    pub(crate) fn preparing(&mut self) {
        if self.at.is_some() {
            ROLE.set(SUBMITTING);
        }
    }

    /// The preparing ended (the frame line's preparing is taken here).
    pub(crate) fn prepared(&mut self) {
        if self.at.is_some() {
            ROLE.set(OTHER);
            self.prepared = true;
        }
    }

    /// Whether this submission is timed.
    #[cfg(test)]
    fn timed(&self) -> bool {
        self.at.is_some()
    }
}

impl Drop for Lap {
    fn drop(&mut self) {
        if self.at.is_none() {
            return;
        }
        ROLE.set(OTHER);
        add_all(&STAGE_NS, &self.stage_ns);
        add_all(&STAGE_COPIES_US, &self.stage_us);
        add_all(&BESIDE_NS, &self.beside_ns);
        if self.prepared {
            TIMED.fetch_add(1, Relaxed);
        }
        READS.fetch_add(self.reads, Relaxed);
    }
}

fn add_all(to: &[AtomicU64], from: &[u64]) {
    for (t, &f) in to.iter().zip(from) {
        if f != 0 {
            t.fetch_add(f, Relaxed);
        }
    }
}

/// A moment on the submitting thread, for an entry of [`BESIDE`] outside
/// `Host::submit` ([`Since::beside`]).
pub(crate) struct Since(Option<Instant>);

/// Now, if anything is timed.
#[inline]
pub(crate) fn since() -> Since {
    Since(on().then(clock))
}

impl Since {
    /// The time since it was `i` of [`BESIDE`].
    pub(crate) fn beside(self, i: usize) {
        if let Some(at) = self.0 {
            BESIDE_NS[i].fetch_add(ns_between(at, clock()), Relaxed);
            READS.fetch_add(2, Relaxed);
        }
    }
}

/// A part of [`SUB`] while it lives ([`sub`]).
pub(crate) struct Sub {
    id: usize,
    at: Option<(Instant, u64)>,
}

/// Times part `id` of [`SUB`] until the guard goes.
#[inline]
pub(crate) fn sub(id: usize) -> Sub {
    Sub { id, at: on().then(|| (clock(), copies_us())) }
}

impl Drop for Sub {
    fn drop(&mut self) {
        if let Some((at, copies)) = self.at {
            SUB_N[self.id].fetch_add(1, Relaxed);
            SUB_NS[self.id].fetch_add(ns_between(at, clock()), Relaxed);
            SUB_COPIES_US[self.id].fetch_add(copies_us().saturating_sub(copies), Relaxed);
        }
    }
}

/// A part of [`ANY`] while it lives ([`any`]).
pub(crate) struct Any {
    id: usize,
    at: Option<Instant>,
}

/// Times part `id` of [`ANY`] until the guard goes, on whatever thread.
#[inline]
pub(crate) fn any(id: usize) -> Any {
    Any { id, at: on().then(clock) }
}

impl Drop for Any {
    fn drop(&mut self) {
        if let Some(at) = self.at {
            let role = usize::from(ROLE.get());
            ANY_N[self.id][role].fetch_add(1, Relaxed);
            ANY_NS[self.id][role].fetch_add(ns_between(at, clock()), Relaxed);
        }
    }
}

/// The steps of one list's `run_deferred`: counted by kind (level 1), and
/// at level 2 timed by kind with one clock read where the kind changes
/// (a run of one kind is one interval). Added when it goes.
pub(crate) struct Steps {
    level: u8,
    kind: usize,
    at: Option<Instant>,
    n: [u32; 9],
    ns: [u64; 9],
    reads: u64,
}

impl Steps {
    pub(crate) fn begin() -> Steps {
        Steps::begin_at(level())
    }

    fn begin_at(level: u8) -> Steps {
        let at = (level >= 2).then(clock);
        Steps { level, kind: usize::MAX, at, n: [0; 9], ns: [0; 9], reads: u64::from(at.is_some()) }
    }

    /// A step of `kind` ([`step`]) begins.
    #[inline]
    pub(crate) fn step(&mut self, kind: usize) {
        if self.level == 0 {
            return;
        }
        self.n[kind] += 1;
        if kind != self.kind {
            self.close();
            self.kind = kind;
        }
    }

    /// The run of [`Steps::kind`] ends now.
    #[inline]
    fn close(&mut self) {
        if let Some(at) = &mut self.at {
            let now = clock();
            if let Some(ns) = self.ns.get_mut(self.kind) {
                *ns += ns_between(*at, now);
            }
            *at = now;
            self.reads += 1;
        }
    }
}

impl Drop for Steps {
    fn drop(&mut self) {
        if self.level == 0 {
            return;
        }
        self.close();
        for (t, &n) in STEP_N.iter().zip(&self.n) {
            if n != 0 {
                t.fetch_add(u64::from(n), Relaxed);
            }
        }
        add_all(&STEP_NS, &self.ns);
        if self.reads != 0 {
            READS.fetch_add(self.reads, Relaxed);
        }
    }
}

/// A spread over the kept threads begins on this thread: timed if this is
/// the submitting thread preparing (`crate::shadow`'s `wide`).
#[inline]
pub(crate) fn fan_begin() -> Option<Instant> {
    (on() && ROLE.get() == SUBMITTING).then(clock)
}

/// The spread [`fan_begin`] began, of `jobs` pieces, is done.
pub(crate) fn fan_end(began: Option<Instant>, jobs: usize) {
    if let Some(at) = began {
        FAN[FAN_WALL].fetch_add(ns_between(at, clock()), Relaxed);
        FAN[FAN_COUNT].fetch_add(1, Relaxed);
        FAN[FAN_JOBS].fetch_add(jobs as u64, Relaxed);
    }
}

/// A spread that ran on this thread alone (fewer than two pieces).
#[inline]
pub(crate) fn fan_inline() {
    if on() && ROLE.get() == SUBMITTING {
        FAN[FAN_INLINE].fetch_add(1, Relaxed);
    }
}

/// A job of a timed spread begins on this thread (`timed`: its spread was):
/// on another thread than the submitting one, it is a helper's meanwhile.
#[inline]
pub(crate) fn job_begin(timed: bool) -> Option<(Instant, u8)> {
    timed.then(|| {
        let was = ROLE.get();
        if was != SUBMITTING {
            ROLE.set(HELPER);
        }
        (clock(), was)
    })
}

/// The job [`job_begin`] began is done.
#[inline]
pub(crate) fn job_end(begun: Option<(Instant, u8)>) {
    if let Some((at, was)) = begun {
        FAN[FAN_SUMMED].fetch_add(ns_between(at, clock()), Relaxed);
        if was == SUBMITTING {
            FAN[FAN_SELF].fetch_add(1, Relaxed);
        }
        ROLE.set(was);
    }
}

thread_local! {
    /// This recording thread's draw parts not yet added to [`DRAW_NS`]
    /// (nanoseconds per part, draws, clock reads).
    static DRAW_HERE: [Cell<u64>; 9] = const { [const { Cell::new(0) }; 9] };
}

/// Draws a recording thread sums before it adds them to the line's.
const DRAWS_ADDED: u64 = 64;

/// A draw's or dispatch's clock on the thread that records it (level 2):
/// nothing otherwise.
pub(crate) struct DrawLap(Option<Instant>);

impl DrawLap {
    /// A clock that reads nothing (a bind that is not a draw's).
    pub(crate) const fn none() -> DrawLap {
        DrawLap(None)
    }

    /// Since the last part (or the start) was part `i` ([`draw`]).
    #[inline]
    pub(crate) fn part(&mut self, i: usize) {
        if let Some(at) = &mut self.0 {
            let now = clock();
            let ns = ns_between(*at, now);
            *at = now;
            DRAW_HERE.with(|d| {
                d[i].set(d[i].get() + ns);
                d[8].set(d[8].get() + 1);
            });
        }
    }

    /// The draw is done: counted, and every [`DRAWS_ADDED`] the thread's
    /// sums go to the line's.
    pub(crate) fn done(self) {
        if self.0.is_none() {
            return;
        }
        DRAW_HERE.with(|d| {
            d[7].set(d[7].get() + 1);
            if d[7].get() >= DRAWS_ADDED {
                for (i, c) in d.iter().enumerate() {
                    let v = c.replace(0);
                    if v == 0 {
                        continue;
                    }
                    if i == 8 {
                        DRAW_READS.fetch_add(v, Relaxed);
                    } else {
                        DRAW_NS[i].fetch_add(v, Relaxed);
                    }
                }
            }
        });
    }
}

/// A draw's or dispatch's clock begins (level 2).
#[inline]
pub(crate) fn draw_lap() -> DrawLap {
    let lap = DrawLap((level() >= 2).then(clock));
    if lap.0.is_some() {
        DRAW_HERE.with(|d| d[8].set(d[8].get() + 1));
    }
    lap
}

/// Nanoseconds a clock read costs here: measured once, the first time a
/// line asks.
pub(crate) fn clock_ns() -> f64 {
    static NS: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *NS.get_or_init(|| measure_clock(4096))
}

/// Nanoseconds per clock read over `n` reads, the least of three tries.
fn measure_clock(n: u32) -> f64 {
    let mut best = f64::MAX;
    for _ in 0..3 {
        let began = Instant::now();
        let mut last = began;
        for _ in 0..n {
            last = std::hint::black_box(Instant::now());
        }
        best = best.min(ns_between(began, last) as f64 / f64::from(n.max(1)));
    }
    best
}

/// What [`line`] takes: everything since the last line, per frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Taken {
    pub level: u8,
    /// Per frame: the frame line's preparing and copies, ms.
    pub preparing: f64,
    pub copies: f64,
    /// Submissions started per frame, and those timed whole.
    pub submissions: f64,
    pub timed: f64,
    /// Per [`STAGES`] entry, ms and copies' ms per frame.
    pub stage: [(f64, f64); 13],
    /// Per [`BESIDE`] entry, ms per frame.
    pub beside: [f64; 7],
    /// Per [`SUB`] entry: calls, ms, copies' ms per frame.
    pub sub: [(f64, f64, f64); 7],
    /// Per [`ANY`] entry and [`ROLES`] entry: calls, ms per frame.
    pub any: [[(f64, f64); 3]; 6],
    /// Per [`STEP_KINDS`] entry: steps, ms per frame.
    pub steps: [(f64, f64); 9],
    /// Spreads, jobs, wall ms, summed ms, inline, jobs on the spreading
    /// thread, per frame.
    pub fan: [f64; 6],
    /// Per [`DRAW_PARTS`] entry ms per frame, and draws timed per frame.
    pub draw: [f64; 7],
    pub draws: f64,
    /// Clock reads per frame (all threads) and on the submitting thread.
    pub reads: f64,
    pub reads_submitting: f64,
    /// Nanoseconds per clock read here.
    pub clock_ns: f64,
}

/// Submissions started at the last line (`crate::host`'s count).
static STARTED_BEFORE: AtomicU64 = AtomicU64::new(u64::MAX);

/// Takes everything since the last line, per frame (`frames` frames);
/// `preparing` and `copies` are the frame line's ms per frame over the same
/// frames, `started` the submissions started so far.
fn take(frames: f64, preparing: f64, copies: f64, started: u64) -> Taken {
    let f = frames.max(1.0);
    let ms = |ns: u64| ns as f64 / 1e6 / f;
    let us_ms = |us: u64| us as f64 / 1e3 / f;
    let n = |n: u64| n as f64 / f;
    let before = STARTED_BEFORE.swap(started, Relaxed);
    let submissions = if before == u64::MAX { 0.0 } else { n(started.saturating_sub(before)) };
    let mut t = Taken { level: level(), preparing, copies, submissions, timed: n(TIMED.swap(0, Relaxed)), ..Taken::default() };
    for i in 0..13 {
        t.stage[i] = (ms(STAGE_NS[i].swap(0, Relaxed)), us_ms(STAGE_COPIES_US[i].swap(0, Relaxed)));
    }
    for i in 0..7 {
        t.beside[i] = ms(BESIDE_NS[i].swap(0, Relaxed));
        t.sub[i] = (n(SUB_N[i].swap(0, Relaxed)), ms(SUB_NS[i].swap(0, Relaxed)), us_ms(SUB_COPIES_US[i].swap(0, Relaxed)));
        t.draw[i] = ms(DRAW_NS[i].swap(0, Relaxed));
    }
    t.draws = n(DRAW_NS[7].swap(0, Relaxed));
    let mut calls = [0.0f64; 3];
    for i in 0..6 {
        for r in 0..3 {
            let c = n(ANY_N[i][r].swap(0, Relaxed));
            t.any[i][r] = (c, ms(ANY_NS[i][r].swap(0, Relaxed)));
            calls[r] += c;
        }
    }
    for i in 0..9 {
        t.steps[i] = (n(STEP_N[i].swap(0, Relaxed)), ms(STEP_NS[i].swap(0, Relaxed)));
    }
    for i in 0..6 {
        t.fan[i] = if i == FAN_WALL || i == FAN_SUMMED { ms(FAN[i].swap(0, Relaxed)) } else { n(FAN[i].swap(0, Relaxed)) };
    }
    let laps = n(READS.swap(0, Relaxed));
    let draws = n(DRAW_READS.swap(0, Relaxed));
    let subs: f64 = t.sub.iter().map(|s| s.0).sum();
    // Two reads a call, a spread and a job; the laps', steps' and draws' as
    // counted. Of them the submitting thread's: all but the helpers' and
    // the others' calls, the other threads' jobs and the draws.
    let jobs_elsewhere = (t.fan[FAN_JOBS] - t.fan[FAN_SELF]).max(0.0);
    let submitting = laps + 2.0 * (subs + calls[0] + t.fan[FAN_COUNT] + t.fan[FAN_SELF]);
    t.reads = submitting + draws + 2.0 * (calls[1] + calls[2] + jobs_elsewhere);
    t.reads_submitting = submitting;
    t.clock_ns = clock_ns();
    t
}

/// The line, or `None` with the switch off and nothing timed since the
/// last.
pub(crate) fn line(frames: f64, preparing: f64, copies: f64, started: u64) -> Option<String> {
    let level = refresh();
    let had = TIMED.load(Relaxed) != 0 || READS.load(Relaxed) != 0 || DRAW_READS.load(Relaxed) != 0;
    if level == 0 && !had {
        STARTED_BEFORE.store(started, Relaxed);
        return None;
    }
    Some(text(&take(frames, preparing, copies, started)))
}

/// `x` with two decimals, as the line gives ms.
fn ms2(x: f64) -> String {
    format!("{x:.2}")
}

/// The line's text ([`line`]).
pub(crate) fn text(t: &Taken) -> String {
    let mut out = format!(
        "preparing split per frame (prep_split={}, {:.1} of {:.1} submissions timed): preparing {} ms = copies {} + the rest {}; \
         the rest by stage (ms, +copies):",
        t.level,
        t.timed,
        t.submissions,
        ms2(t.preparing),
        ms2(t.copies),
        ms2(t.preparing - t.copies)
    );
    let mut summed = 0.0;
    for (i, &(ms, copies)) in t.stage.iter().enumerate() {
        summed += ms;
        out.push_str(&format!(" {} {}", STAGES[i], ms2(ms - copies)));
        if copies > 0.005 {
            out.push_str(&format!(" (+{})", ms2(copies)));
        }
        out.push(',');
    }
    out.push_str(&format!(" unattributed {} (preparing minus the stages' {})", ms2(t.preparing - summed), ms2(summed)));
    out.push_str("; in the stages, by call (calls, ms, +copies):");
    for (i, &(n, ms, copies)) in t.sub.iter().enumerate() {
        out.push_str(&format!(" {} {n:.1} {}", SUB[i], ms2(ms)));
        if copies > 0.005 {
            out.push_str(&format!(" (+{})", ms2(copies)));
        }
        out.push(',');
    }
    out.pop();
    out.push_str("; list steps (count");
    out.push_str(if t.level >= 2 { ", ms):" } else { "; ms with prep_split=2):" });
    for (i, &(n, ms)) in t.steps.iter().enumerate() {
        out.push_str(&format!(" {} {n:.0}", STEP_KINDS[i]));
        if t.level >= 2 {
            out.push_str(&format!(" {}", ms2(ms)));
        }
        out.push(',');
    }
    out.pop();
    out.push_str(&format!("; any thread by call (calls, ms; {}):", ROLES.join("/")));
    for (i, roles) in t.any.iter().enumerate() {
        out.push_str(&format!(" {}", ANY[i]));
        for (r, &(n, ms)) in roles.iter().enumerate() {
            out.push_str(&format!("{}{n:.0} {}", if r == 0 { " " } else { "/" }, ms2(ms)));
        }
        out.push(',');
    }
    out.pop();
    let [count, jobs, wall, summed_fan, inline, own] = t.fan;
    out.push_str(&format!(
        "; spreads while preparing: {count:.1} ({jobs:.1} jobs, {own:.1} run by the submitting thread), wall {} ms, jobs {} ms on all \
         threads, {inline:.1} run alone",
        ms2(wall),
        ms2(summed_fan)
    ));
    let host: f64 = t.beside.iter().take(6).sum::<f64>() + summed;
    out.push_str("; beside the preparing on the submitting thread (ms):");
    for (i, ms) in t.beside.iter().enumerate() {
        out.push_str(&format!(" {} {},", BESIDE[i], ms2(*ms)));
    }
    out.push_str(&format!(" Host::submit in all {}", ms2(host)));
    if t.level >= 2 {
        out.push_str(&format!("; recording threads per draw ({:.0} draws and dispatches, us):", t.draws));
        let per = |ms: f64| if t.draws > 0.0 { ms * 1e3 / t.draws } else { 0.0 };
        for (i, &ms) in t.draw.iter().enumerate() {
            out.push_str(&format!(" {} {:.2},", DRAW_PARTS[i], per(ms)));
        }
        out.push_str(&format!(" in all {} ms a frame", ms2(t.draw.iter().sum())));
    }
    let cost = |reads: f64| reads * t.clock_ns / 1e6;
    out.push_str(&format!(
        "; clock reads {:.0} a frame ({} ms at {:.1} ns), {:.0} on the submitting thread ({} ms)",
        t.reads,
        ms2(cost(t.reads)),
        t.clock_ns,
        t.reads_submitting,
        ms2(cost(t.reads_submitting))
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests here set the live switch: one at a time.
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn reads_here() -> u64 {
        READS_HERE.get()
    }

    /// Runs every probe of the module once, as the code does.
    fn every_probe() {
        let mut lap = Lap::begin();
        lap.beside(beside::LOCK);
        lap.preparing();
        lap.stage(stage::GATHER);
        {
            let _s = sub(sub::WRITTEN_AT);
            let _a = any(any::KERNEL_ASKS);
        }
        let mut steps = Steps::begin();
        steps.step(step::REFRESH);
        steps.step(step::FILL);
        drop(steps);
        let fan = fan_begin();
        let job = job_begin(fan.is_some());
        job_end(job);
        fan_inline();
        fan_end(fan, 1);
        let mut draw = draw_lap();
        draw.part(draw::PIPELINE);
        draw.done();
        lap.stage(stage::TAIL);
        lap.prepared();
        lap.beside(beside::SENDING);
        drop(lap);
        since().beside(beside::AFTER);
    }

    /// Off (the default): not one clock read, and nothing counted.
    #[test]
    fn the_switch_off_reads_no_clock() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        crate::perf::PREP_SPLIT.set("0").unwrap();
        assert_eq!(refresh(), 0);
        let before = reads_here();
        every_probe();
        assert_eq!(reads_here(), before, "no clock read with prep_split 0");
        assert!(!Lap::begin().timed());
        assert!(fan_begin().is_none() && job_begin(false).is_none());
        let mut steps = Steps::begin_at(0);
        steps.step(step::HOST);
        assert_eq!(steps.n, [0; 9], "nothing counted either");
        assert_eq!(ROLE.get(), OTHER);
        assert_eq!(reads_here(), before);
    }

    /// On: the stages and the parts are timed, the role is the submitting
    /// thread's only while it prepares, and the steps are counted (timed at 2).
    #[test]
    fn the_switch_on_times_the_stages() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        crate::perf::PREP_SPLIT.set("1").unwrap();
        let before = reads_here();
        {
            let mut lap = Lap::begin();
            assert!(lap.timed());
            lap.preparing();
            assert_eq!(ROLE.get(), SUBMITTING);
            assert!(fan_begin().is_some(), "a spread of the preparing is timed");
            std::thread::sleep(std::time::Duration::from_millis(2));
            lap.stage(stage::STEPS);
            assert!(lap.stage_ns[stage::STEPS] >= 1_000_000, "{:?}", lap.stage_ns);
            lap.prepared();
            assert_eq!(ROLE.get(), OTHER);
            assert!(fan_begin().is_none(), "not after the preparing");
        }
        assert!(reads_here() > before);
        let mut steps = Steps::begin();
        steps.step(step::REFRESH);
        steps.step(step::REFRESH);
        steps.step(step::HOST);
        assert_eq!((steps.n[step::REFRESH], steps.n[step::HOST]), (2, 1));
        assert!(steps.at.is_none(), "steps are timed only at 2");
        drop(steps);
        crate::perf::PREP_SPLIT.set("2").unwrap();
        assert_eq!(refresh(), 2);
        let mut steps = Steps::begin();
        let reads = reads_here();
        steps.step(step::REFRESH);
        steps.step(step::REFRESH);
        steps.step(step::REFRESH);
        assert_eq!(reads_here(), reads + 1, "one read where the kind changes, none within a run");
        steps.step(step::FILL);
        assert_eq!(reads_here(), reads + 2);
        drop(steps);
        crate::perf::PREP_SPLIT.set("0").unwrap();
        refresh();
    }

    /// A helper's job is the helpers' while it runs; one the submitting
    /// thread runs stays its own.
    #[test]
    fn jobs_of_the_preparing_are_the_helpers() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let begun = job_begin(true);
        assert_eq!(ROLE.get(), HELPER);
        job_end(begun);
        assert_eq!(ROLE.get(), OTHER);
        ROLE.set(SUBMITTING);
        let begun = job_begin(true);
        assert_eq!(ROLE.get(), SUBMITTING);
        job_end(begun);
        ROLE.set(OTHER);
    }

    /// The line: every stage in order, the rest per stage, unattributed as
    /// preparing minus the stages, the copies beside.
    #[test]
    fn the_line_says_each_stage_and_what_is_unattributed() {
        let mut t = Taken { level: 1, preparing: 21.5, copies: 10.4, submissions: 17.0, timed: 17.0, clock_ns: 26.0, ..Taken::default() };
        t.stage[stage::GATHER] = (0.4, 0.0);
        t.stage[stage::FRONT] = (5.0, 4.5);
        t.stage[stage::STEPS] = (6.0, 1.9);
        t.stage[stage::FLUSH] = (4.0, 4.0);
        t.stage[stage::CARD] = (2.0, 0.0);
        t.sub[sub::WRITTEN_AT] = (30.0, 0.25, 0.1);
        t.steps[step::REFRESH] = (20000.0, 1.2);
        t.any[any::KERNEL_ASKS] = [(120.0, 0.9), (30.0, 0.2), (80.0, 0.5)];
        t.fan = [80.0, 700.0, 4.0, 14.0, 12.0, 80.0];
        t.beside[beside::LOCK] = 0.1;
        t.reads = 1500.0;
        t.reads_submitting = 900.0;
        let line = text(&t);
        assert!(line.starts_with("preparing split per frame (prep_split=1, 17.0 of 17.0 submissions timed): preparing 21.50 ms = copies 10.40 + the rest 11.10;"), "{line}");
        let mut at = 0;
        for name in STAGES {
            let found = line[at..].find(&format!(" {name} ")).unwrap_or_else(|| panic!("{name} in order: {line}"));
            at += found + 1;
        }
        assert!(line.contains(" front 0.50 (+4.50),"), "{line}");
        assert!(line.contains(" steps 4.10 (+1.90),"), "{line}");
        assert!(line.contains(" flush 0.00 (+4.00),"), "{line}");
        assert!(line.contains(" unattributed 4.10 (preparing minus the stages' 17.40)"), "{line}");
        assert!(line.contains(" written_at 30.0 0.25 (+0.10)"), "{line}");
        assert!(line.contains("ms with prep_split=2): refresh 20000,"), "{line}");
        assert!(line.contains(" kernel_asks 120 0.90/30 0.20/80 0.50,"), "{line}");
        assert!(line.contains("spreads while preparing: 80.0 (700.0 jobs, 80.0 run by the submitting thread), wall 4.00 ms, jobs 14.00 ms"), "{line}");
        assert!(line.contains(" lock 0.10,"), "{line}");
        assert!(line.contains("clock reads 1500 a frame (0.04 ms at 26.0 ns), 900 on the submitting thread (0.02 ms)"), "{line}");
        assert!(!line.contains("recording threads"), "draws only at 2");
        t.level = 2;
        t.draws = 5000.0;
        t.draw[draw::TABLES] = 5.0;
        let line = text(&t);
        assert!(line.contains("refresh 20000 1.20,"), "{line}");
        assert!(line.contains("recording threads per draw (5000 draws and dispatches, us): pipeline 0.00, early_textures 0.00, set 0.00, tables 1.00,"), "{line}");
    }

    /// The live switch is `prep_split`, 0 first (nothing timed, as before).
    #[test]
    fn the_switch_is_registered_off_first() {
        let l = crate::perf::find("prep_split").expect("registered");
        assert_eq!((l.var, l.choices), ("VICTORY_PREP_SPLIT", &["0", "1", "2"][..]));
    }

    /// `prep_split`'s overhead micro test: the cost of a probe off and
    /// on, and what a frame's probes cost at level 1 against a 35 ms frame
    /// in an optimized build. The debug suite checks that an off probe does
    /// not read the clock separately; unoptimized wall time is not a
    /// release overhead measurement. Run with `--release` and `--nocapture`.
    #[test]
    #[cfg_attr(debug_assertions, ignore = "absolute timing budget requires an optimized build")]
    fn a_frames_probes_cost_under_one_percent() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        const N: u32 = 200_000;
        crate::perf::PREP_SPLIT.set("0").unwrap();
        refresh();
        let began = Instant::now();
        for _ in 0..N {
            drop(std::hint::black_box(sub(sub::WRITTEN_AT)));
        }
        let off = began.elapsed().as_nanos() as f64 / f64::from(N);
        crate::perf::PREP_SPLIT.set("1").unwrap();
        refresh();
        let began = Instant::now();
        for _ in 0..N {
            drop(std::hint::black_box(any(any::TAKE)));
        }
        let on = began.elapsed().as_nanos() as f64 / f64::from(N);
        let mut lap = Lap::begin();
        let began = Instant::now();
        for _ in 0..N {
            lap.stage(stage::STEPS);
        }
        let mark = began.elapsed().as_nanos() as f64 / f64::from(N);
        drop(lap);
        crate::perf::PREP_SPLIT.set("0").unwrap();
        refresh();
        let _ = take(1.0, 0.0, 0.0, 0);
        // Level 1 at the heavy spot (as measured): on the submitting
        // thread 35 submissions of ~22 boundaries, ~100 parts of its own,
        // ~700 parts of any thread's, ~100 spreads and ~100 jobs it runs
        // itself; on the other threads ~4,300 parts and ~800 jobs.
        let submitting_ns = 35.0 * 22.0 * mark + (100.0 + 700.0 + 100.0 + 100.0) * on;
        let all_ns = submitting_ns + (4300.0 + 800.0) * on;
        let share = submitting_ns / 35e6;
        println!(
            "prep_split probes: off {off:.2} ns a probe, on {on:.1} ns a timed call, {mark:.1} ns a lap boundary; a level-1 frame \
             adds {:.3} ms on the submitting thread = {:.3} % of 35 ms ({:.3} ms of CPU on all threads); the clock {:.1} ns a read",
            submitting_ns / 1e6,
            share * 100.0,
            all_ns / 1e6,
            measure_clock(4096)
        );
        assert!(off < 5.0, "off: {off} ns a probe");
        assert!(share < 0.01, "a level-1 frame's probes cost {:.3} % of 35 ms on the submitting thread", share * 100.0);
    }
}
