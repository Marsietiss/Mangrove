//! `LARP_CPU_HELP=1` (CPU-HELP-1): spend the CPU the card-bound frame leaves
//! idle on work that removes hitches, under a per-frame budget.
//!
//! Off by default (unset or anything but `1`): no thread starts, every hook
//! returns at its first check of [`on`] and the old path runs as before.
//!
//! On, one helper thread (`larp-cpu-help`) runs below the title's threads
//! (`THREAD_PRIORITY_LOWEST`), on the processors the title's threads are not
//! bound to (`LARP_CORES=fast` binds them to the better cores; the helper takes
//! the rest of the process's processors, or all of them where nothing is
//! bound). Each present starts a window; the helper works in it until the
//! window's budget `LARP_CPU_HELP_MS` (default 8 ms) is spent, then waits for
//! the next present. A window whose spending passed the budget is an overrun
//! and is logged (an item is not cut short: a driver create can take longer
//! than the budget). Work classes, each with its own switch (all default on
//! while the master switch is on, the card class `count`):
//!
//! 1. `LARP_CPU_HELP_PIPELINES`: pipelines made ahead of their first draw.
//!    When a draw first asks for a pipeline in play, its successors in the
//!    first-use order of earlier runs (`drawn-pipelines.txt`, kept in the order
//!    the draws first asked; `LARP_CPU_HELP_AHEAD` successors, default 32) are
//!    the prediction: the title draws the same area's pipelines together. One
//!    the title created and that is not made is made on the helper
//!    (`crate::pipeline::make::ahead_step`), and kept, under the same commit
//!    guard as the drawn ones.
//!    `LARP_CPU_HELP_DRIVER_CACHE`: the driver's own pipeline cache file
//!    (`*.nvph`, mapped into the process by the NVIDIA driver), whose page-in at
//!    a create took 6-14 s in upstream #3977 and came back after streaming
//!    evicted it: the pages the driver used are kept in the working set
//!    (touched again, a sweep at most every 30 s), and pages it used that were
//!    trimmed since are brought back while the PC has more than
//!    `LARP_CPU_HELP_CACHE_FLOOR_MB` (default 8192) available. Pages the driver
//!    never touched are left alone (no new memory), and nothing is touched while
//!    the memory class says RAM is low.
//! 2. `LARP_CPU_HELP_STREAM`: a streamed mip change's host texture is made on
//!    the helper when the change is opened (the read issued), ahead of the read
//!    landing, instead of on the storage worker that lands the last bytes (which
//!    delays the title's poll) or the submit thread.
//! 3. `LARP_CPU_HELP_MEM`: when available physical memory falls under
//!    `LARP_CPU_HELP_MEM_LOW_MB` (default 4096): give back the arena pages kept
//!    committed (`LARP_ARENA_KEEP`), pause the retention of further guarded
//!    pipelines (as the commit guard does) and stop the driver-cache touch;
//!    process hard faults/s are measured over 5 s before and after.
//! 4. `LARP_CPU_HELP_CARD=0|count|1`: a title texture object's upload whose
//!    bytes are the same as the last upload into the same host copy, which the
//!    card cannot have written since (no render-target, depth or unordered
//!    flag, no copy or resolve into it), is skipped: CPU hashing in place of
//!    the card's copy. `count` (default) decides and counts but uploads; `1`
//!    skips.
//!
//! Admission: every window with a candidate prints one line,
//! `candidates = done + refused by reason` per class, and `unaccounted`, which
//! is 0 unless a candidate left without an outcome; every 5 s a summary line
//! with the totals, the windows and the overruns (so a zero is told apart from
//! a helper that never ran).
//!
//! Positive controls in the shipping build: `LARP_CPU_HELP_PLANT=1` maps a
//! 16 MB file named `*.nvph` that the driver-cache keeper must find, keep warm
//! and, once it is trimmed (`VirtualUnlock`), bring back; puts one planted item
//! through the pipeline and stream queues; runs one planted memory relief with
//! its fault measurement; runs the card decision on a planted pair that must
//! come out "same bytes"; and plants one item that overruns the budget, which
//! the overrun line must name.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Switches.
// ---------------------------------------------------------------------------

/// What `LARP_CPU_HELP_CARD` asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CardMode {
    Off,
    Count,
    Skip,
}

/// The switches, read once.
#[derive(Clone, Debug)]
pub(crate) struct Switches {
    pub on: bool,
    pub budget_us: u64,
    pub pipelines: bool,
    pub driver_cache: bool,
    pub stream: bool,
    pub memory: bool,
    pub card: CardMode,
    pub mem_low_mb: u64,
    pub cache_floor_mb: u64,
    pub ahead: usize,
    pub plant: bool,
}

fn parse_master(v: Option<&str>) -> bool {
    v.is_some_and(|v| v.trim() == "1")
}

fn parse_budget_ms(v: Option<&str>) -> u64 {
    v.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(8).clamp(1, 100)
}

fn parse_class(v: Option<&str>) -> bool {
    !v.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

fn parse_card(v: Option<&str>) -> CardMode {
    match v.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false" | "no") => CardMode::Off,
        Some("1" | "on" | "skip") => CardMode::Skip,
        _ => CardMode::Count,
    }
}

fn parse_mb(v: Option<&str>, default: u64) -> u64 {
    v.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(default)
}

/// The switches from `get` (the environment in the exe).
fn switches_from(get: impl Fn(&str) -> Option<String>) -> Switches {
    let on = parse_master(get("LARP_CPU_HELP").as_deref());
    let class = |k: &str| on && parse_class(get(k).as_deref());
    Switches {
        on,
        budget_us: parse_budget_ms(get("LARP_CPU_HELP_MS").as_deref()) * 1000,
        pipelines: class("LARP_CPU_HELP_PIPELINES"),
        driver_cache: class("LARP_CPU_HELP_DRIVER_CACHE"),
        stream: class("LARP_CPU_HELP_STREAM"),
        memory: class("LARP_CPU_HELP_MEM"),
        card: if on { parse_card(get("LARP_CPU_HELP_CARD").as_deref()) } else { CardMode::Off },
        mem_low_mb: parse_mb(get("LARP_CPU_HELP_MEM_LOW_MB").as_deref(), 4096),
        cache_floor_mb: parse_mb(get("LARP_CPU_HELP_CACHE_FLOOR_MB").as_deref(), 8192),
        ahead: parse_mb(get("LARP_CPU_HELP_AHEAD").as_deref(), 32).clamp(1, 512) as usize,
        plant: on && parse_master(get("LARP_CPU_HELP_PLANT").as_deref()),
    }
}

#[cfg(test)]
static TEST_SWITCHES: Mutex<Option<Switches>> = Mutex::new(None);

/// Test-only: the switches every call sees until set back with `None`.
#[cfg(test)]
pub(crate) fn set_switches_for_test(s: Option<Switches>) {
    *TEST_SWITCHES.lock().unwrap_or_else(|e| e.into_inner()) = s;
}

pub(crate) fn switches() -> Switches {
    #[cfg(test)]
    if let Some(s) = TEST_SWITCHES.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return s;
    }
    static S: OnceLock<Switches> = OnceLock::new();
    S.get_or_init(|| switches_from(|k| std::env::var(k).ok())).clone()
}

/// Whether the helper is on (`LARP_CPU_HELP=1`).
pub fn on() -> bool {
    #[cfg(test)]
    if let Some(s) = TEST_SWITCHES.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return s.on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switches().on)
}

pub(crate) fn pipelines_on() -> bool {
    on() && switches().pipelines
}
pub(crate) fn stream_on() -> bool {
    on() && switches().stream
}
pub(crate) fn card_mode() -> CardMode {
    if on() { switches().card } else { CardMode::Off }
}

// ---------------------------------------------------------------------------
// Admission: per class, candidates = done + refused by reason.
// ---------------------------------------------------------------------------

pub(crate) const PIPELINES: usize = 0;
pub(crate) const DRIVER_CACHE: usize = 1;
pub(crate) const STREAM: usize = 2;
pub(crate) const MEMORY: usize = 3;
pub(crate) const CARD: usize = 4;
const CLASSES: usize = 5;
const SLOTS: usize = 12;

/// Slot 0 is the candidates, slot 1 the done; the rest are the refusals.
const NAMES: [(&str, &[&str]); CLASSES] = [
    (
        "pipelines ahead",
        &[
            "candidates",
            "made ahead",
            "made already",
            "taken by a worker or a draw",
            "compute",
            "memory low",
            "budget (still queued)",
            "not in play",
            "not made (failed or left out)",
            "not created yet",
            "queue full",
        ],
    ),
    (
        "driver cache pages",
        &[
            "pages",
            "kept warm",
            "brought back",
            "never used by the driver",
            "below the RAM floor",
            "memory low (not touched)",
            "read failed",
        ],
    ),
    (
        "stream ahead",
        &["candidates", "texture made ahead", "made already", "not made (transient or no memory)", "budget (still queued)", "queue full"],
    ),
    ("memory relief", &["low looks", "relieved", "cooldown", "nothing to give back"]),
    (
        "card uploads",
        &[
            "uploads",
            "skipped (same bytes)",
            "same bytes, count mode: uploaded",
            "first feed",
            "bytes changed",
            "card wrote it",
            "writable by the card",
            "budget",
            "too large",
        ],
    ),
];

static WINDOW: [[AtomicU64; SLOTS]; CLASSES] = [const { [const { AtomicU64::new(0) }; SLOTS] }; CLASSES];
static TOTAL: [[AtomicU64; SLOTS]; CLASSES] = [const { [const { AtomicU64::new(0) }; SLOTS] }; CLASSES];

/// A candidate of `class` enters (its outcome follows with [`outcome`]).
pub(crate) fn candidate(class: usize, n: u64) {
    WINDOW[class][0].fetch_add(n, Relaxed);
    TOTAL[class][0].fetch_add(n, Relaxed);
}

/// `n` candidates of `class` ended in `slot` (1 = done, 2.. = a refusal).
pub(crate) fn outcome(class: usize, slot: usize, n: u64) {
    debug_assert!(slot >= 1 && slot < NAMES[class].1.len());
    WINDOW[class][slot].fetch_add(n, Relaxed);
    TOTAL[class][slot].fetch_add(n, Relaxed);
}

/// Candidates that left without an outcome (the admission rule: must be 0).
fn unaccounted(counts: &[u64]) -> i64 {
    counts[0] as i64 - counts[1..].iter().map(|&c| c as i64).sum::<i64>()
}

/// Panics when a class's counts do not add up (tests; the exe prints the
/// figure instead).
#[cfg(test)]
fn check_accounted(counts: &[u64]) {
    assert_eq!(unaccounted(counts), 0, "cpu-help admission: candidates without an outcome: {counts:?}");
}

/// One class's part of a line: `name: C = done D + reason R ...; unaccounted U`.
fn part(class: usize, counts: &[u64]) -> String {
    let (name, slots) = NAMES[class];
    let mut s = format!("{name}: {} {} = {} {}", counts[0], slots[0], counts[1], slots[1]);
    for (i, label) in slots.iter().enumerate().skip(2) {
        if counts[i] > 0 {
            s.push_str(&format!(" + {label} {}", counts[i]));
        }
    }
    s.push_str(&format!("; unaccounted {}", unaccounted(counts)));
    s
}

fn take(counters: &[[AtomicU64; SLOTS]; CLASSES], swap: bool) -> [[u64; SLOTS]; CLASSES] {
    let mut out = [[0u64; SLOTS]; CLASSES];
    for c in 0..CLASSES {
        for s in 0..SLOTS {
            out[c][s] = if swap { counters[c][s].swap(0, Relaxed) } else { counters[c][s].load(Relaxed) };
        }
    }
    out
}

// ---------------------------------------------------------------------------
// The budget.
// ---------------------------------------------------------------------------

/// Microseconds spent in the current window (the helper's and the card
/// class's on the feeding threads).
static USED_US: AtomicU64 = AtomicU64::new(0);
static WINDOWS: AtomicU64 = AtomicU64::new(0);
static WINDOWS_WITH_PRESENT: AtomicU64 = AtomicU64::new(0);
static OVERRUNS: AtomicU64 = AtomicU64::new(0);
static SPENT_US_TOTAL: AtomicU64 = AtomicU64::new(0);
/// The longest single item (µs) of the current window, and its class.
static LONGEST_US: AtomicU64 = AtomicU64::new(0);
static LONGEST_CLASS: AtomicUsize = AtomicUsize::new(usize::MAX);

/// Adds `us` of class `class`'s work to the window.
pub(crate) fn spend(class: usize, us: u64) {
    USED_US.fetch_add(us, Relaxed);
    SPENT_US_TOTAL.fetch_add(us, Relaxed);
    if LONGEST_US.fetch_max(us, Relaxed) < us {
        LONGEST_CLASS.store(class, Relaxed);
    }
}

/// What is left of the window's budget (µs).
pub(crate) fn left_us() -> u64 {
    switches().budget_us.saturating_sub(USED_US.load(Relaxed))
}

/// Whether a window that spent `used` of `budget` overran it.
fn overran(used: u64, budget: u64) -> bool {
    used > budget
}

fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

// ---------------------------------------------------------------------------
// The frame tick and the helper thread.
// ---------------------------------------------------------------------------

static TICKS: Mutex<u64> = Mutex::new(0);
static TICKED: Condvar = Condvar::new();
static STARTED: AtomicBool = AtomicBool::new(false);
/// The processors the title's threads are bound to (`LARP_CORES=fast`), 0 if
/// none ([`title_processors`]).
static TITLE_MASK: AtomicUsize = AtomicUsize::new(0);

/// The title's threads are bound to `mask` (called by the placement module).
pub fn title_processors(mask: usize) {
    TITLE_MASK.store(mask, Relaxed);
}

/// The title's present begins: a new window. Starts the helper the first time.
pub fn frame() {
    if !on() {
        return;
    }
    if !STARTED.swap(true, Relaxed) {
        start();
    }
    let mut t = TICKS.lock().unwrap_or_else(|e| e.into_inner());
    *t += 1;
    TICKED.notify_one();
}

/// The helper's processors: the process's less the title's, unless that is
/// none (then all of them).
fn helper_mask(process: usize, title: usize) -> usize {
    let rest = process & !title;
    if rest == 0 { process } else { rest }
}

fn place_this_thread() -> (bool, usize) {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, GetProcessAffinityMask, SetThreadAffinityMask, SetThreadPriority,
        THREAD_PRIORITY_LOWEST,
    };
    // SAFETY: pseudo-handles of this process and thread.
    unsafe {
        let lowered = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) != 0;
        let (mut process, mut system) = (0usize, 0usize);
        let mut mask = 0;
        if GetProcessAffinityMask(GetCurrentProcess(), &mut process, &mut system) != 0 {
            mask = helper_mask(process, TITLE_MASK.load(Relaxed));
            if mask != process && SetThreadAffinityMask(GetCurrentThread(), mask) == 0 {
                mask = process;
            }
        }
        (lowered, mask)
    }
}

fn start() {
    let s = switches();
    tracing::info!(
        budget_ms = s.budget_us / 1000,
        pipelines = s.pipelines,
        driver_cache = s.driver_cache,
        stream = s.stream,
        memory = s.memory,
        card = ?s.card,
        mem_low_mb = s.mem_low_mb,
        cache_floor_mb = s.cache_floor_mb,
        ahead = s.ahead,
        plant = s.plant,
        "cpu-help (LARP_CPU_HELP=1): the helper starts: LARP_CPU_HELP_MS={} PIPELINES={} DRIVER_CACHE={} STREAM={} \
         MEM={} CARD={:?} MEM_LOW_MB={} CACHE_FLOOR_MB={} AHEAD={} PLANT={}",
        s.budget_us / 1000,
        u8::from(s.pipelines),
        u8::from(s.driver_cache),
        u8::from(s.stream),
        u8::from(s.memory),
        s.card,
        s.mem_low_mb,
        s.cache_floor_mb,
        s.ahead,
        u8::from(s.plant),
    );
    let spawned = std::thread::Builder::new().name("larp-cpu-help".into()).spawn(move || {
        let (lowered, mask) = place_this_thread();
        tracing::info!(
            lowest_priority = lowered,
            processors = format_args!("{mask:#x}"),
            title_processors = format_args!("{:#x}", TITLE_MASK.load(Relaxed)),
            "cpu-help: the helper runs below the title's threads on the processors the title's are not bound to"
        );
        run(s);
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cpu-help: the helper thread did not start; nothing is helped");
    }
}

/// A window without a present lasts this long (loading screens, the menu).
const IDLE_WINDOW: Duration = Duration::from_millis(50);
const SUMMARY_EVERY: Duration = Duration::from_secs(5);
const OVERRUN_LINES: u64 = 20;

fn run(s: Switches) {
    let mut seen_tick = 0u64;
    let mut last_summary = Instant::now();
    let mut keeper = Keeper::new();
    let mut memory = Memory::new();
    let started = Instant::now();
    let mut plants = Plants::new(s.plant);
    loop {
        // Wait for the next present (or the idle window).
        let presented = {
            let t = TICKS.lock().unwrap_or_else(|e| e.into_inner());
            let (t, _) =
                TICKED.wait_timeout_while(t, IDLE_WINDOW, |t| *t == seen_tick).unwrap_or_else(|e| e.into_inner());
            let new = *t != seen_tick;
            seen_tick = *t;
            new
        };
        close_window(s.budget_us, presented);
        if last_summary.elapsed() >= SUMMARY_EVERY {
            last_summary = Instant::now();
            summary(&keeper, &memory);
        }
        plants.step(started.elapsed(), &mut keeper, &mut memory);
        // Memory first (its low mark gates the others), then the classes in
        // the brief's order: pipelines, the driver cache, streaming.
        if s.memory {
            timed(MEMORY, || memory.step(&s));
        }
        if s.pipelines {
            while left_us() > 0 && timed(PIPELINES, crate::pipeline::make::ahead_step) {}
            crate::pipeline::make::ahead_budget_left();
        }
        if s.driver_cache {
            keeper.step(&s);
        }
        if s.stream {
            while left_us() > 0 {
                let Some(job) = STREAM_QUEUE.lock().unwrap_or_else(|e| e.into_inner()).pop_front() else { break };
                timed(STREAM, || stream_job(job));
            }
            let left = STREAM_QUEUE.lock().unwrap_or_else(|e| e.into_inner()).len() as u64;
            if left > 0 {
                candidate(STREAM, left);
                outcome(STREAM, 4, left);
            }
        }
    }
}

/// Runs `f`, counting its time to `class` in the window.
fn timed<R>(class: usize, f: impl FnOnce() -> R) -> R {
    let t = Instant::now();
    let r = f();
    spend(class, micros(t.elapsed()));
    r
}

/// Ends the window that ran: its admission line (if it had a candidate) and
/// its overrun line (if it passed the budget); starts the next.
fn close_window(budget_us: u64, presented: bool) {
    let used = USED_US.swap(0, Relaxed);
    let longest = LONGEST_US.swap(0, Relaxed);
    let longest_class = LONGEST_CLASS.swap(usize::MAX, Relaxed);
    let window = WINDOWS.fetch_add(1, Relaxed);
    if presented {
        WINDOWS_WITH_PRESENT.fetch_add(1, Relaxed);
    }
    let counts = take(&WINDOW, true);
    if overran(used, budget_us) {
        let n = OVERRUNS.fetch_add(1, Relaxed) + 1;
        if n <= OVERRUN_LINES || n % 100 == 0 {
            tracing::warn!(
                window,
                used_ms = used as f64 / 1000.0,
                budget_ms = budget_us as f64 / 1000.0,
                longest_item_ms = longest as f64 / 1000.0,
                longest_class = NAMES.get(longest_class).map_or("?", |n| n.0),
                overruns = n,
                "cpu-help: a window overran its budget (the item is not cut short; the next window starts at 0)"
            );
        }
    }
    if counts.iter().any(|c| c[0] > 0) {
        let parts: Vec<String> = (0..CLASSES).filter(|&c| counts[c][0] > 0).map(|c| part(c, &counts[c])).collect();
        tracing::info!(
            "cpu-help window {window}: used {:.2} of {:.0} ms{}; {}",
            used as f64 / 1000.0,
            budget_us as f64 / 1000.0,
            if presented { "" } else { " (no present: idle window)" },
            parts.join("; ")
        );
    }
}

fn summary(keeper: &Keeper, memory: &Memory) {
    let totals = take(&TOTAL, false);
    let parts: Vec<String> = (0..CLASSES).map(|c| part(c, &totals[c])).collect();
    tracing::info!(
        "cpu-help summary: windows {} ({} with a present), overruns {}, spent {:.1} ms in all; driver cache: {} views \
         ({} MB: {}), last sweep {:.1} s ago; memory: available {} MB, low {}, reliefs {}; since start: {}",
        WINDOWS.load(Relaxed),
        WINDOWS_WITH_PRESENT.load(Relaxed),
        OVERRUNS.load(Relaxed),
        SPENT_US_TOTAL.load(Relaxed) as f64 / 1000.0,
        keeper.views.len(),
        keeper.views.iter().map(|v| v.len >> 20).sum::<usize>(),
        keeper.views.iter().map(|v| v.name.rsplit('\\').next().unwrap_or("?")).collect::<Vec<_>>().join(", "),
        keeper.sweep_done.map_or(-1.0, |t| t.elapsed().as_secs_f64()),
        memory.avail_mb,
        RAM_LOW.load(Relaxed),
        memory.reliefs,
        parts.join("; ")
    );
}

// ---------------------------------------------------------------------------
// Class 2: stream ahead.
// ---------------------------------------------------------------------------

pub(crate) enum StreamJob {
    Hosted(Arc<crate::texevents::Hosted>),
    Plant,
}

static STREAM_QUEUE: Mutex<VecDeque<StreamJob>> = Mutex::new(VecDeque::new());
const STREAM_CAP: usize = 4096;

/// A streamed mip change was opened (`crate::mips` `open_change`): its host
/// texture, if not made, is made on the helper ahead of the read landing.
pub(crate) fn stream_ahead(hosted: &Arc<crate::texevents::Hosted>) {
    if !stream_on() || hosted.made().is_some() {
        return;
    }
    push_stream(StreamJob::Hosted(hosted.clone()));
}

fn push_stream(job: StreamJob) {
    let mut q = STREAM_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if q.len() >= STREAM_CAP {
        drop(q);
        candidate(STREAM, 1);
        outcome(STREAM, 5, 1);
        return;
    }
    q.push_back(job);
}

fn stream_job(job: StreamJob) {
    candidate(STREAM, 1);
    match job {
        StreamJob::Plant => {
            tracing::info!("cpu-help plant: a planted stream item went through the helper's stream queue");
            outcome(STREAM, 1, 1);
        }
        StreamJob::Hosted(h) => {
            if h.made().is_some() {
                outcome(STREAM, 2, 1);
            } else if h.unmade() {
                outcome(STREAM, 3, 1);
            } else if h.try_precreate() {
                outcome(STREAM, 1, 1);
            } else if h.made().is_some() {
                // Made meanwhile by the landing worker or the submit thread.
                outcome(STREAM, 2, 1);
            } else {
                outcome(STREAM, 3, 1);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Class 3: memory relief.
// ---------------------------------------------------------------------------

/// Available physical memory is under the low mark ([`Memory::step`]): the
/// pipeline retention pauses (`crate::pipeline::make`) and the driver-cache
/// keeper touches nothing.
static RAM_LOW: AtomicBool = AtomicBool::new(false);

/// Whether the memory class says RAM is low now.
pub(crate) fn ram_low() -> bool {
    RAM_LOW.load(Relaxed)
}

fn available_mb() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: a correctly sized struct.
    (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then_some(m.ullAvailPhys >> 20)
}

/// The decision of one memory look, pure so it is testable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    /// Not low: nothing to do (not a candidate); clears the low mark above
    /// the mark plus the hysteresis.
    Fine { clear: bool },
    Relieve,
    Cooldown,
}

const RELIEF_COOLDOWN: Duration = Duration::from_secs(10);
const LOW_HYSTERESIS_MB: u64 = 1024;

fn look(avail_mb: u64, low_mb: u64, since_relief: Option<Duration>) -> Look {
    if avail_mb >= low_mb {
        return Look::Fine { clear: avail_mb >= low_mb + LOW_HYSTERESIS_MB };
    }
    match since_relief {
        Some(d) if d < RELIEF_COOLDOWN => Look::Cooldown,
        _ => Look::Relieve,
    }
}

/// Hard faults/s of a 5 s window from two samples of the process's count.
fn rate(before: (Instant, u64), after: (Instant, u64)) -> f64 {
    let s = after.0.saturating_duration_since(before.0).as_secs_f64();
    if s <= 0.0 { 0.0 } else { after.1.saturating_sub(before.1) as f64 / s }
}

struct Memory {
    last_look: Option<Instant>,
    last_relief: Option<Instant>,
    avail_mb: u64,
    reliefs: u64,
    /// The process's hard-fault count, sampled every 5 s (the window before a
    /// relief), and a relief's sample waiting for its 5 s after.
    faults: Option<(Instant, u64)>,
    faults_prev: Option<(Instant, u64)>,
    after: Option<(Instant, u64, f64, String)>,
}

impl Memory {
    fn new() -> Self {
        Memory { last_look: None, last_relief: None, avail_mb: 0, reliefs: 0, faults: None, faults_prev: None, after: None }
    }

    fn sample_faults(&mut self) {
        if self.faults.is_some_and(|(t, _)| t.elapsed() < Duration::from_secs(5)) {
            return;
        }
        if let Some(n) = crate::stallwatch::hard_faults_now() {
            self.faults_prev = self.faults;
            self.faults = Some((Instant::now(), n));
        }
    }

    fn step(&mut self, s: &Switches) {
        if self.last_look.is_some_and(|t| t.elapsed() < Duration::from_millis(250)) {
            return;
        }
        self.last_look = Some(Instant::now());
        self.sample_faults();
        self.finish_after();
        let Some(avail) = available_mb() else { return };
        self.avail_mb = avail;
        match look(avail, s.mem_low_mb, self.last_relief.map(|t| t.elapsed())) {
            Look::Fine { clear } => {
                if clear && RAM_LOW.swap(false, Relaxed) {
                    tracing::info!(available_mb = avail, "cpu-help memory: available memory is back over the low mark; retention and the driver-cache touch resume");
                }
            }
            Look::Cooldown => {
                candidate(MEMORY, 1);
                outcome(MEMORY, 2, 1);
            }
            Look::Relieve => {
                candidate(MEMORY, 1);
                let newly_low = !RAM_LOW.swap(true, Relaxed);
                let given = crate::pager::give_back_kept();
                let why = format!("available {avail} MB < {} MB", s.mem_low_mb);
                self.relieve(newly_low, given, why);
            }
        }
    }

    /// One relief: counted, its hard-fault rate before taken, and its rate
    /// after measured 5 s later ([`Memory::finish_after`]).
    fn relieve(&mut self, newly_low: bool, given_bytes: u64, why: String) {
        self.last_relief = Some(Instant::now());
        if !newly_low && given_bytes == 0 {
            outcome(MEMORY, 3, 1);
            return;
        }
        outcome(MEMORY, 1, 1);
        self.reliefs += 1;
        let before = match (self.faults_prev, self.faults) {
            (Some(a), Some(b)) => rate(a, b),
            _ => -1.0,
        };
        let text = format!(
            "{why}: gave back {} MB of kept arena pages, pipeline retention {}, driver-cache touch {}",
            given_bytes >> 20,
            if newly_low { "paused" } else { "already paused" },
            if newly_low { "stopped" } else { "already stopped" },
        );
        if let Some(n) = crate::stallwatch::hard_faults_now() {
            self.after = Some((Instant::now(), n, before, text));
        } else {
            tracing::info!(
                "cpu-help memory relief {}: {text}; hard faults not measured (the loader's counter is not wired)",
                self.reliefs
            );
        }
    }

    fn finish_after(&mut self) {
        let Some((t, n, before, _)) = &self.after else { return };
        if t.elapsed() < Duration::from_secs(5) {
            return;
        }
        let Some(now) = crate::stallwatch::hard_faults_now() else { return };
        let after = rate((*t, *n), (Instant::now(), now));
        let before = *before;
        let (_, _, _, text) = self.after.take().unwrap_or((Instant::now(), 0, 0.0, String::new()));
        tracing::info!(
            relief = self.reliefs,
            hard_faults_per_s_before = before,
            hard_faults_per_s_after = after,
            "cpu-help memory relief {}: {text}; process hard faults/s: {} the 5 s before, {:.0} the 5 s after",
            self.reliefs,
            if before < 0.0 { "not sampled yet".to_string() } else { format!("{before:.0}") },
            after
        );
    }
}

// ---------------------------------------------------------------------------
// Class 1b: the driver's pipeline cache file kept in the working set.
// ---------------------------------------------------------------------------

const PAGE: usize = 4096;
/// Pages asked about in one working-set query.
const CHUNK: usize = 512;
/// A full sweep at most this often.
const SWEEP_EVERY: Duration = Duration::from_secs(30);
/// The address space is walked again this often (views come and go).
const SCAN_EVERY: Duration = Duration::from_secs(30);

struct View {
    base: usize,
    len: usize,
    name: String,
    /// Pages the driver had in the working set at some sweep.
    seen: Vec<u64>,
    planted: bool,
}

struct Keeper {
    views: Vec<View>,
    /// The view and page the sweep is at.
    at: (usize, usize),
    sweep_started: Option<Instant>,
    sweep_done: Option<Instant>,
    /// The address-space walk: where it is, what it found so far, when it
    /// last finished.
    scan_at: usize,
    scanning: Vec<(usize, usize, String)>,
    scanned: Option<Instant>,
    scratch: Vec<u8>,
    plant_base: usize,
}

/// Whether a mapped file is the driver's pipeline cache (or the plant).
fn is_cache_file(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".nvph")
}

/// The decision for one page of a view, pure so it is testable: slot of
/// the outcome (1 kept warm, 2 brought back, 3 never used, 4 floor, 5 memory
/// low).
fn page_decision(valid: bool, seen: bool, ram_low: bool, above_floor: bool) -> usize {
    match (valid, seen) {
        (true, _) if ram_low => 5,
        (true, _) => 1,
        (false, false) => 3,
        (false, true) if ram_low => 5,
        (false, true) if !above_floor => 4,
        (false, true) => 2,
    }
}

fn mapped_name(at: usize) -> Option<String> {
    use windows_sys::Win32::System::ProcessStatus::K32GetMappedFileNameW;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut buf = [0u16; 520];
    // SAFETY: a buffer of the length given.
    let n = unsafe { K32GetMappedFileNameW(GetCurrentProcess(), at as *const _, buf.as_mut_ptr(), buf.len() as u32) };
    (n > 0).then(|| String::from_utf16_lossy(&buf[..n as usize]))
}

impl Keeper {
    fn new() -> Self {
        Keeper {
            views: Vec::new(),
            at: (0, 0),
            sweep_started: None,
            sweep_done: None,
            scan_at: 0,
            scanning: Vec::new(),
            scanned: None,
            scratch: vec![0; CHUNK * PAGE],
            plant_base: 0,
        }
    }

    /// One window's share: the walk for views, then the sweep, within the
    /// budget.
    fn step(&mut self, s: &Switches) {
        if self.scanned.is_none_or(|t| t.elapsed() >= SCAN_EVERY) {
            timed(DRIVER_CACHE, || self.scan());
        }
        if self.views.is_empty() {
            return;
        }
        if self.sweep_started.is_none() {
            if self.sweep_done.is_some_and(|t| t.elapsed() < SWEEP_EVERY) {
                return;
            }
            self.sweep_started = Some(Instant::now());
            self.at = (0, 0);
        }
        let above_floor = available_mb().is_some_and(|mb| mb >= s.cache_floor_mb);
        while left_us() > 0 {
            let done = timed(DRIVER_CACHE, || self.chunk(above_floor));
            if done {
                self.sweep_started = None;
                self.sweep_done = Some(Instant::now());
                break;
            }
        }
    }

    /// Walks the address space for mapped views of `*.nvph`, a slice of it
    /// per call (within the budget); the views found replace the list when
    /// the walk ends (keeping what was seen of a view that stays).
    fn scan(&mut self) {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_MAPPED, MEMORY_BASIC_INFORMATION, VirtualQuery};
        const TOP: usize = 0x7fff_ffff_0000;
        let mut asked = 0u32;
        let t = Instant::now();
        while self.scan_at < TOP {
            let mut m = MEMORY_BASIC_INFORMATION::default();
            // SAFETY: a query of this process's address space into a sized struct.
            let got = unsafe { VirtualQuery(self.scan_at as *const _, &mut m, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) };
            if got == 0 || m.RegionSize == 0 {
                self.scan_at = TOP;
                break;
            }
            let (base, size, alloc) = (m.BaseAddress as usize, m.RegionSize, m.AllocationBase as usize);
            if m.Type == MEM_MAPPED && m.State == MEM_COMMIT {
                match self.scanning.last_mut() {
                    Some((b, len, _)) if *b == alloc && *b + *len == base => *len += size,
                    _ => {
                        if base == alloc
                            && let Some(name) = mapped_name(base)
                            && is_cache_file(&name)
                        {
                            self.scanning.push((base, size, name));
                        }
                    }
                }
            }
            self.scan_at = base.saturating_add(size);
            asked += 1;
            if asked % 256 == 0 && micros(t.elapsed()) >= left_us() {
                return;
            }
        }
        // The walk ended.
        let found = std::mem::take(&mut self.scanning);
        let mut old = std::mem::take(&mut self.views);
        for (base, len, name) in found {
            let pages = len / PAGE;
            let kept = old.iter().position(|v| v.base == base && v.len == len).map(|i| old.swap_remove(i));
            let view = kept.unwrap_or_else(|| {
                tracing::info!(
                    base = format_args!("{base:#x}"),
                    mb = len >> 20,
                    file = %name,
                    "cpu-help driver cache: a view of the driver's pipeline cache file is kept warm from now on"
                );
                View { base, len, planted: base == self.plant_base, name, seen: vec![0; pages.div_ceil(64)] }
            });
            self.views.push(view);
        }
        self.scan_at = 0;
        self.scanned = Some(Instant::now());
        if self.at.0 >= self.views.len() {
            self.at = (0, 0);
        }
    }

    /// One chunk of the sweep; whether the sweep ended.
    fn chunk(&mut self, above_floor: bool) -> bool {
        use windows_sys::Win32::System::Memory::{PrefetchVirtualMemory, WIN32_MEMORY_RANGE_ENTRY};
        use windows_sys::Win32::System::ProcessStatus::{K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let (vi, first) = self.at;
        let Some(view) = self.views.get_mut(vi) else { return true };
        let pages = view.len / PAGE;
        if first >= pages {
            self.at = (vi + 1, 0);
            return self.at.0 >= self.views.len();
        }
        let n = CHUNK.min(pages - first);
        let mut info: Vec<PSAPI_WORKING_SET_EX_INFORMATION> = (0..n)
            .map(|i| PSAPI_WORKING_SET_EX_INFORMATION {
                VirtualAddress: (view.base + (first + i) * PAGE) as *mut _,
                ..Default::default()
            })
            .collect();
        // SAFETY: an array of entries of the size given, of this process.
        let ok = unsafe {
            K32QueryWorkingSetEx(
                GetCurrentProcess(),
                info.as_mut_ptr().cast(),
                (n * std::mem::size_of::<PSAPI_WORKING_SET_EX_INFORMATION>()) as u32,
            )
        } != 0;
        self.at = (vi, first + n);
        if !ok {
            candidate(DRIVER_CACHE, n as u64);
            outcome(DRIVER_CACHE, 6, n as u64);
            return false;
        }
        let low = ram_low();
        let mut slots = [0u64; 8];
        // Runs of pages to read (touch), by start page and length.
        let mut runs: Vec<(usize, usize, usize)> = Vec::new();
        for (i, e) in info.iter().enumerate() {
            let page = first + i;
            // SAFETY: the union's flag word.
            let valid = unsafe { e.VirtualAttributes.Flags } & 1 != 0;
            let (w, b) = (page / 64, page % 64);
            let seen = view.seen[w] & (1 << b) != 0;
            let slot = page_decision(valid, seen, low, above_floor || view.planted);
            if valid {
                view.seen[w] |= 1 << b;
            }
            slots[slot] += 1;
            if slot == 1 || slot == 2 {
                match runs.last_mut() {
                    Some((s, len, k)) if *s + *len == page && *k == slot => *len += 1,
                    _ => runs.push((page, 1, slot)),
                }
            }
        }
        candidate(DRIVER_CACHE, n as u64);
        let process = unsafe { GetCurrentProcess() };
        for (start, len, slot) in runs {
            let at = view.base + start * PAGE;
            if slot == 2 {
                let range = WIN32_MEMORY_RANGE_ENTRY { VirtualAddress: at as *mut _, NumberOfBytes: len * PAGE };
                // SAFETY: a range of this process's view; a hint that may fail.
                unsafe { PrefetchVirtualMemory(process, 1, &range, 0) };
            }
            let mut read = 0usize;
            // SAFETY: a read of this process's memory that fails, not faults,
            // if the view went away meanwhile.
            let ok = unsafe {
                windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory(
                    process,
                    at as *const _,
                    self.scratch.as_mut_ptr().cast(),
                    len * PAGE,
                    &mut read,
                )
            } != 0;
            if !ok {
                slots[slot] -= len as u64;
                slots[6] += len as u64;
            }
        }
        for (slot, &k) in slots.iter().enumerate().skip(1) {
            if k > 0 {
                outcome(DRIVER_CACHE, slot, k);
            }
        }
        if view.planted && slots[2] > 0 {
            PLANT_BROUGHT_BACK.fetch_add(slots[2], Relaxed);
        }
        if view.planted && slots[1] > 0 {
            PLANT_WARM.fetch_add(slots[1], Relaxed);
        }
        false
    }
}

static PLANT_WARM: AtomicU64 = AtomicU64::new(0);
static PLANT_BROUGHT_BACK: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// Class 4: same-bytes texture object uploads.
// ---------------------------------------------------------------------------

/// The card class's verdict for one upload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CardVerdict {
    /// Upload it (the slot of the reason, 2..).
    Upload(usize),
    /// Skip it: the host copy holds these bytes already.
    Skip,
}

/// The largest upload the class hashes (bigger ones upload as before).
const CARD_MAX_BYTES: u64 = 64 << 20;

/// The decision, pure so it is testable. `last`: the digest of the last
/// upload into this host copy, if this class saw it.
fn card_verdict(
    mode: CardMode,
    writable: bool,
    card_wrote: bool,
    budget_left: bool,
    bytes: u64,
    last: Option<[u8; 32]>,
    now: Option<[u8; 32]>,
) -> CardVerdict {
    if writable {
        return CardVerdict::Upload(6);
    }
    if card_wrote {
        return CardVerdict::Upload(5);
    }
    if bytes > CARD_MAX_BYTES {
        return CardVerdict::Upload(8);
    }
    let Some(now) = now else {
        return CardVerdict::Upload(7);
    };
    if !budget_left {
        return CardVerdict::Upload(7);
    }
    match last {
        None => CardVerdict::Upload(3),
        Some(last) if last != now => CardVerdict::Upload(4),
        Some(_) if mode == CardMode::Skip => CardVerdict::Skip,
        Some(_) => CardVerdict::Upload(2),
    }
}

/// The last upload's digest per host copy (by its address, with a weak
/// reference so a new copy at a freed one's address is not taken for it).
struct Fed {
    host: Weak<crate::resource::HostTexture>,
    digest: [u8; 32],
}
static CARD_FED: Mutex<BTreeMap<usize, Fed>> = Mutex::new(BTreeMap::new());

/// What an upload's bytes are: its first level, layout size, the runs and
/// their bytes.
fn digest(first: u32, size: u64, runs: &[(u64, u64)], bytes: &[u8]) -> Option<[u8; 32]> {
    let mut h = blake3::Hasher::new();
    h.update(&first.to_le_bytes());
    h.update(&size.to_le_bytes());
    for &(at, len) in runs {
        let (a, b) = (usize::try_from(at).ok()?, usize::try_from(at + len).ok()?);
        h.update(&at.to_le_bytes());
        h.update(&len.to_le_bytes());
        h.update(bytes.get(a..b)?);
    }
    Some(*h.finalize().as_bytes())
}

/// The card class's look at an upload into a title texture object's host
/// copy (`crate::texevents` `feed_made`): whether to skip it, and the digest
/// to record once it is queued ([`card_fed`]).
pub(crate) fn card_look(
    host: &Arc<crate::resource::HostTexture>,
    card_wrote: bool,
    first: u32,
    size: u64,
    runs: &[(u64, u64)],
    tiled: &[u8],
) -> (CardVerdict, Option<[u8; 32]>) {
    let mode = card_mode();
    candidate(CARD, 1);
    let t = Instant::now();
    // SAFETY: a plain query of a live resource.
    let flags = unsafe { host.texture.GetDesc() }.Flags;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    };
    let writable = (flags.0
        & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0
            | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0
            | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0))
        != 0;
    let bytes: u64 = runs.iter().map(|r| r.1).sum();
    let budget_left = left_us() > 0;
    let now = (!writable && !card_wrote && bytes <= CARD_MAX_BYTES && budget_left)
        .then(|| digest(first, size, runs, tiled))
        .flatten();
    let key = Arc::as_ptr(host) as usize;
    let last = {
        let fed = CARD_FED.lock().unwrap_or_else(|e| e.into_inner());
        fed.get(&key).filter(|f| f.host.upgrade().is_some_and(|h| Arc::ptr_eq(&h, host))).map(|f| f.digest)
    };
    let verdict = card_verdict(mode, writable, card_wrote, budget_left, bytes, last, now);
    spend(CARD, micros(t.elapsed()));
    match verdict {
        CardVerdict::Skip => outcome(CARD, 1, 1),
        CardVerdict::Upload(slot) => outcome(CARD, slot, 1),
    }
    (verdict, now)
}

/// The upload with `digest` was queued into `host`: the next same-bytes one
/// may be skipped. One with no digest forgets the host copy's last.
pub(crate) fn card_fed(host: &Arc<crate::resource::HostTexture>, digest: Option<[u8; 32]>) {
    let key = Arc::as_ptr(host) as usize;
    let mut fed = CARD_FED.lock().unwrap_or_else(|e| e.into_inner());
    match digest {
        Some(d) => {
            fed.insert(key, Fed { host: Arc::downgrade(host), digest: d });
        }
        None => {
            fed.remove(&key);
        }
    }
    if fed.len() > 65_536 {
        fed.retain(|_, f| f.host.strong_count() > 0);
    }
}

// ---------------------------------------------------------------------------
// Positive controls (LARP_CPU_HELP_PLANT=1), in the shipping build.
// ---------------------------------------------------------------------------

struct Plants {
    on: bool,
    stage: u32,
    file: Option<(std::fs::File, isize, usize)>,
}

impl Plants {
    fn new(on: bool) -> Self {
        Plants { on, stage: 0, file: None }
    }

    fn step(&mut self, since: Duration, keeper: &mut Keeper, memory: &mut Memory) {
        if !self.on {
            return;
        }
        match self.stage {
            0 => {
                self.stage = 1;
                self.map_cache_plant(keeper);
                crate::pipeline::make::ahead_plant();
                push_stream(StreamJob::Plant);
                // The card decision on a planted same-bytes pair.
                let d = Some([7u8; 32]);
                candidate(CARD, 1);
                let v = card_verdict(card_mode(), false, false, true, 4096, d, d);
                match v {
                    CardVerdict::Skip => outcome(CARD, 1, 1),
                    CardVerdict::Upload(s) => outcome(CARD, s, 1),
                }
                tracing::info!(verdict = ?v, "cpu-help plant: the card decision on a planted same-bytes pair (count mode: uploaded; 1: skipped)");
                // An item that overruns the budget: the overrun line must name it.
                timed(PIPELINES, || std::thread::sleep(Duration::from_micros(switches().budget_us + 2000)));
                tracing::info!("cpu-help plant: an item of the budget plus 2 ms ran (the next window's overrun line must say so)");
            }
            1 if since >= Duration::from_secs(20) => {
                self.stage = 2;
                // The planted view's pages taken out of the working set: the
                // keeper must bring them back at its next sweep.
                if let Some((_, _, base)) = &self.file {
                    // SAFETY: a range of our own planted view; VirtualUnlock on
                    // unlocked pages takes them out of the working set.
                    unsafe { windows_sys::Win32::System::Memory::VirtualUnlock(*base as *const _, PLANT_BYTES) };
                    keeper.sweep_done = None;
                    tracing::info!("cpu-help plant: the planted cache view was trimmed (VirtualUnlock); the keeper must bring it back");
                }
                // One planted memory relief, with its fault measurement.
                candidate(MEMORY, 1);
                let given = crate::pager::give_back_kept();
                memory.relieve(false, given.max(1), "planted relief (LARP_CPU_HELP_PLANT)".into());
            }
            2 if since >= Duration::from_secs(60) => {
                self.stage = 3;
                tracing::info!(
                    warm_pages = PLANT_WARM.load(Relaxed),
                    brought_back_pages = PLANT_BROUGHT_BACK.load(Relaxed),
                    "cpu-help plant: the planted cache view: pages kept warm and brought back (both must be over 0)"
                );
            }
            _ => {}
        }
    }

    fn map_cache_plant(&mut self, keeper: &mut Keeper) {
        use std::io::Write;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY};
        let path = std::env::temp_dir().join(format!("larp-cpu-help-plant-{}.nvph", std::process::id()));
        let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).and_then(
            |mut f| {
                f.write_all(&vec![0x5au8; PLANT_BYTES])?;
                f.flush()?;
                Ok(f)
            },
        );
        let Ok(file) = file else {
            tracing::warn!(path = %path.display(), "cpu-help plant: the planted cache file could not be written");
            return;
        };
        // SAFETY: a file handle we own; a read-only mapping of its whole size.
        let base = unsafe {
            let mapping = CreateFileMappingW(file.as_raw_handle() as _, std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null());
            if mapping.is_null() {
                0
            } else {
                MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0).Value as usize
            }
        };
        if base == 0 {
            tracing::warn!("cpu-help plant: the planted cache file could not be mapped");
            return;
        }
        // Touched once, as the driver's create would.
        let mut sum = 0u64;
        for p in (0..PLANT_BYTES).step_by(PAGE) {
            // SAFETY: inside the view just mapped.
            sum += u64::from(unsafe { std::ptr::read_volatile((base + p) as *const u8) });
        }
        keeper.plant_base = base;
        keeper.scanned = None;
        tracing::info!(
            base = format_args!("{base:#x}"),
            path = %path.display(),
            touched = sum > 0,
            "cpu-help plant: a 16 MB file named *.nvph is mapped; the driver-cache keeper must find it"
        );
        self.file = Some((file, 0, base));
    }
}

const PLANT_BYTES: usize = 16 << 20;

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: std::collections::HashMap<String, String> =
            pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn off_unless_one_and_every_class_off_with_the_master() {
        let s = switches_from(env(&[]));
        assert!(!s.on && !s.pipelines && !s.driver_cache && !s.stream && !s.memory && s.card == CardMode::Off && !s.plant);
        let s = switches_from(env(&[("LARP_CPU_HELP", "yes"), ("LARP_CPU_HELP_PIPELINES", "1")]));
        assert!(!s.on && !s.pipelines, "only 1 turns it on");
        let s = switches_from(env(&[("LARP_CPU_HELP", "1")]));
        assert!(s.on && s.pipelines && s.driver_cache && s.stream && s.memory);
        assert_eq!(s.card, CardMode::Count);
        assert_eq!(s.budget_us, 8000);
        let s = switches_from(env(&[
            ("LARP_CPU_HELP", "1"),
            ("LARP_CPU_HELP_MS", "3"),
            ("LARP_CPU_HELP_STREAM", "0"),
            ("LARP_CPU_HELP_CARD", "1"),
        ]));
        assert_eq!(s.budget_us, 3000);
        assert!(!s.stream && s.memory);
        assert_eq!(s.card, CardMode::Skip);
        assert_eq!(parse_budget_ms(Some("0")), 1);
        assert_eq!(parse_budget_ms(Some("1000")), 100);
    }

    #[test]
    fn admission_adds_up_and_names_every_refusal() {
        let counts = [10, 4, 3, 0, 0, 0, 3, 0, 0, 0, 0, 0];
        check_accounted(&counts);
        let line = part(PIPELINES, &counts);
        assert!(line.contains("10 candidates = 4 made ahead + made already 3 + budget (still queued) 3; unaccounted 0"), "{line}");
    }

    /// The must-fail case: a candidate that left without an outcome.
    #[test]
    #[should_panic(expected = "candidates without an outcome")]
    fn a_candidate_without_an_outcome_must_fail_the_admission_check() {
        check_accounted(&[3, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn a_window_over_its_budget_is_an_overrun_and_one_at_it_is_not() {
        assert!(overran(8001, 8000));
        assert!(!overran(8000, 8000));
        // Must fail: an under-budget window counted as an overrun.
        assert!(!overran(10, 8000));
    }

    #[test]
    fn the_helper_takes_the_processors_the_title_is_not_bound_to() {
        assert_eq!(helper_mask(0xffff_ffff, 0x0000_ffff), 0xffff_0000);
        assert_eq!(helper_mask(0xff, 0), 0xff, "nothing bound: all of them");
        assert_eq!(helper_mask(0xff, 0xff), 0xff, "all bound: all of them rather than none");
    }

    #[test]
    fn driver_cache_pages_never_used_are_left_and_used_ones_kept_or_brought_back() {
        assert_eq!(page_decision(true, false, false, true), 1);
        assert_eq!(page_decision(true, true, false, false), 1);
        assert_eq!(page_decision(false, true, false, true), 2);
        assert_eq!(page_decision(false, true, false, false), 4);
        assert_eq!(page_decision(false, false, false, true), 3);
        // Must fail: a page the driver never used is never brought back (no
        // new memory), and nothing is touched while RAM is low.
        assert_ne!(page_decision(false, false, false, true), 2);
        assert_eq!(page_decision(true, true, true, true), 5);
        assert_eq!(page_decision(false, true, true, true), 5);
        assert!(is_cache_file(r"\Device\HarddiskVolume3\Users\x\AppData\Local\NVIDIA\DXCache\abc.NVPH"));
        assert!(!is_cache_file(r"\Device\HarddiskVolume3\x\nvph.dll"));
    }

    #[test]
    fn memory_relief_fires_under_the_mark_once_per_cooldown() {
        assert_eq!(look(5000, 4096, None), Look::Fine { clear: false });
        assert_eq!(look(5200, 4096, None), Look::Fine { clear: true });
        assert_eq!(look(3000, 4096, None), Look::Relieve);
        assert_eq!(look(3000, 4096, Some(Duration::from_secs(3))), Look::Cooldown);
        assert_eq!(look(3000, 4096, Some(Duration::from_secs(11))), Look::Relieve);
        // Must fail: plenty of memory never relieves.
        assert_ne!(look(20_000, 4096, None), Look::Relieve);
        let t = Instant::now();
        assert!((rate((t, 100), (t + Duration::from_secs(5), 600)) - 100.0).abs() < 1e-9);
    }

    #[test]
    fn card_uploads_are_skipped_only_for_the_same_bytes_into_a_copy_the_card_cannot_write() {
        let a = Some([1u8; 32]);
        let b = Some([2u8; 32]);
        assert_eq!(card_verdict(CardMode::Skip, false, false, true, 100, a, a), CardVerdict::Skip);
        assert_eq!(card_verdict(CardMode::Count, false, false, true, 100, a, a), CardVerdict::Upload(2));
        assert_eq!(card_verdict(CardMode::Skip, false, false, true, 100, None, a), CardVerdict::Upload(3));
        assert_eq!(card_verdict(CardMode::Skip, false, false, true, 100, a, b), CardVerdict::Upload(4));
        // Must fail: the same bytes into a copy the card wrote, or can write,
        // are never skipped (the copy may hold the card's bytes).
        assert_ne!(card_verdict(CardMode::Skip, false, true, true, 100, a, a), CardVerdict::Skip);
        assert_ne!(card_verdict(CardMode::Skip, true, false, true, 100, a, a), CardVerdict::Skip);
        assert_eq!(card_verdict(CardMode::Skip, false, false, false, 100, a, None), CardVerdict::Upload(7));
        assert_eq!(card_verdict(CardMode::Skip, false, false, true, CARD_MAX_BYTES + 1, a, a), CardVerdict::Upload(8));
    }

    #[test]
    fn the_digest_covers_the_runs_their_bytes_and_the_level() {
        let bytes: Vec<u8> = (0..4096u32).map(|i| i as u8).collect();
        let d1 = digest(0, 4096, &[(0, 1024)], &bytes);
        assert_eq!(d1, digest(0, 4096, &[(0, 1024)], &bytes));
        assert_ne!(d1, digest(1, 4096, &[(0, 1024)], &bytes));
        assert_ne!(d1, digest(0, 4096, &[(0, 1023)], &bytes));
        let mut other = bytes.clone();
        other[512] ^= 1;
        assert_ne!(d1, digest(0, 4096, &[(0, 1024)], &other));
        assert_eq!(digest(0, 4096, &[(4000, 1000)], &bytes), None, "a run past the bytes is no digest");
    }

    /// The tests below move the process-wide counters: one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn on_switches(budget_ms: u64) -> Switches {
        let mut s = switches_from(env(&[("LARP_CPU_HELP", "1")]));
        s.budget_us = budget_ms * 1000;
        s
    }

    fn totals(class: usize) -> [u64; SLOTS] {
        take(&TOTAL, false)[class]
    }

    fn delta(after: &[u64; SLOTS], before: &[u64; SLOTS]) -> Vec<u64> {
        after.iter().zip(before.iter()).map(|(a, b)| a - b).collect()
    }

    /// The pipeline class's queue in the shipping path (`make::ahead_plant`,
    /// `make::ahead_step`): a planted item is taken, counted made ahead, and
    /// the class adds up.
    #[test]
    fn the_pipeline_queue_takes_a_planted_item_and_accounts_for_it() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        set_switches_for_test(Some(on_switches(8)));
        let before = totals(PIPELINES);
        crate::pipeline::make::ahead_plant();
        assert!(crate::pipeline::make::ahead_step(), "the planted item must be looked at");
        let after = totals(PIPELINES);
        assert_eq!((after[0] - before[0], after[1] - before[1]), (1, 1));
        check_accounted(&delta(&after, &before));
        // Must fail: an empty queue looks at nothing.
        assert!(!crate::pipeline::make::ahead_step());
        set_switches_for_test(None);
    }

    #[test]
    fn the_stream_queue_takes_a_planted_item_and_accounts_for_it() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        set_switches_for_test(Some(on_switches(8)));
        let before = totals(STREAM);
        push_stream(StreamJob::Plant);
        let job = STREAM_QUEUE.lock().unwrap_or_else(|e| e.into_inner()).pop_front().expect("queued");
        stream_job(job);
        let after = totals(STREAM);
        assert_eq!((after[0] - before[0], after[1] - before[1]), (1, 1));
        check_accounted(&delta(&after, &before));
        set_switches_for_test(None);
    }

    #[test]
    fn a_relief_is_counted_and_one_with_nothing_to_give_back_is_refused() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = Memory::new();
        let before = totals(MEMORY);
        candidate(MEMORY, 1);
        m.relieve(false, 64 << 20, "test".into());
        candidate(MEMORY, 1);
        m.relieve(false, 0, "test".into());
        let after = totals(MEMORY);
        assert_eq!(after[1] - before[1], 1, "relieved");
        assert_eq!(after[3] - before[3], 1, "nothing to give back");
        assert_eq!(m.reliefs, 1);
        check_accounted(&delta(&after, &before));
    }

    #[test]
    fn a_window_that_spent_past_its_budget_is_counted_an_overrun() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        set_switches_for_test(Some(on_switches(1)));
        close_window(1000, true);
        let before = OVERRUNS.load(Relaxed);
        spend(PIPELINES, 600);
        assert!(left_us() > 0);
        spend(PIPELINES, 600);
        assert_eq!(left_us(), 0, "the budget is spent");
        close_window(1000, true);
        assert_eq!(OVERRUNS.load(Relaxed) - before, 1);
        // Must fail: a window within its budget is no overrun.
        spend(PIPELINES, 500);
        close_window(1000, true);
        assert_eq!(OVERRUNS.load(Relaxed) - before, 1);
        set_switches_for_test(None);
    }

    #[test]
    fn the_class_switch_off_takes_the_class_off() {
        let s = switches_from(env(&[("LARP_CPU_HELP", "1"), ("LARP_CPU_HELP_CARD", "0"), ("LARP_CPU_HELP_MEM", "off")]));
        assert_eq!(s.card, CardMode::Off);
        assert!(!s.memory);
        assert_eq!(parse_card(Some("count")), CardMode::Count);
        assert_eq!(parse_card(Some("skip")), CardMode::Skip);
    }
}
