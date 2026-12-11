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
//! the next present (`LARP_CPU_HELP_MS=auto`: the budget is raised a step at
//! a time while the frame time, the hitches over 33 ms and the other
//! threads' processor time a frame are no worse than at the last budget,
//! and backed off at once when they are; `LARP_CPU_HELP_MS_MAX` caps it). A
//! window whose spending passed the budget is an overrun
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
//!    With `LARP_KEEP_GRAPHICS_PIPELINES=1` (user 12-11 10:5x), new graphics
//!    pipelines are not kept while RAM is low either: used and dropped as
//!    with that switch off, until available memory is over the mark plus
//!    1024 MB; each pause and resume is a line with its counts.
//! 4. `LARP_CPU_HELP_CARD=1|count|0` (default 1 with the master): the card's
//!    copy of a title texture object's upload into its host copy is left out
//!    when the host copy holds those bytes already: CPU hashing in place of
//!    the card's copy. Bit-equal by the D3D12 rules plus a hooked observer of
//!    every copy, resolve, tile copy and discard (sec. "Class 4" below);
//!    `count` decides and counts but copies.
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
    /// `LARP_CPU_HELP_MS=auto`: the budget follows the frame ([`Auto`]), up
    /// to `max_us` (`LARP_CPU_HELP_MS_MAX`, default 16 ms).
    pub auto: bool,
    pub max_us: u64,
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

fn parse_auto(v: Option<&str>) -> bool {
    v.is_some_and(|v| v.trim().eq_ignore_ascii_case("auto"))
}

fn parse_class(v: Option<&str>) -> bool {
    !v.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

fn parse_card(v: Option<&str>) -> CardMode {
    match v.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false" | "no") => CardMode::Off,
        Some("count") => CardMode::Count,
        _ => CardMode::Skip,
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
        budget_us: if parse_auto(get("LARP_CPU_HELP_MS").as_deref()) {
            AUTO_START_US
        } else {
            parse_budget_ms(get("LARP_CPU_HELP_MS").as_deref()) * 1000
        },
        auto: parse_auto(get("LARP_CPU_HELP_MS").as_deref()),
        max_us: get("LARP_CPU_HELP_MS_MAX").and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(16).clamp(1, 100) * 1000,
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
pub(crate) const KEEP: usize = 5;
const CLASSES: usize = 6;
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
        "card copies of uploads",
        &[
            "uploads",
            "copy left out (same bytes)",
            "same bytes, count mode: copied",
            "first upload seen",
            "bytes changed",
            "written outside our sends",
            "writable by the card",
            "not committed (may share memory)",
            "no digest: budget",
            "no digest: too large",
            "observer incomplete or not yet trusted",
            "a card write during the send: copied",
        ],
    ),
    ("keep graphics pipelines", &["made", "kept", "paused: not kept (memory low)"]),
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

/// The items of `class` still queued at a window's end (slot `slot`): the
/// window's line counts them; the run's totals do not (the same item waits
/// through many windows: run d2-on 12-11 summed 50,859 "still queued"
/// stream items from a queue of ~3), and the summary shows the queue now.
pub(crate) fn still_queued(class: usize, slot: usize, n: u64) {
    QUEUED_NOW[class].store(n, Relaxed);
    if n > 0 {
        WINDOW[class][0].fetch_add(n, Relaxed);
        WINDOW[class][slot].fetch_add(n, Relaxed);
    }
}
static QUEUED_NOW: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];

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
    budget_us().saturating_sub(USED_US.load(Relaxed))
}

/// Whether a window that spent `used` of `budget` overran it.
fn overran(used: u64, budget: u64) -> bool {
    used > budget
}

fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

// ---------------------------------------------------------------------------
// LARP_CPU_HELP_MS=auto: the budget follows what the frame can take (user
// 12-11 11:0x: "add as much work the cpu can take without reducing the
// overall frame time").
// ---------------------------------------------------------------------------

/// The budget now (µs): the fixed one, or the controller's.
static BUDGET_US: AtomicU64 = AtomicU64::new(0);

/// The window's budget (µs).
pub(crate) fn budget_us() -> u64 {
    let s = switches();
    if s.auto { BUDGET_US.load(Relaxed) } else { s.budget_us }
}

/// Present-to-present intervals since the controller's last epoch: their
/// sum (µs), count, and those over 33 ms (hitches).
static FRAME_SUM_US: AtomicU64 = AtomicU64::new(0);
static FRAME_COUNT: AtomicU64 = AtomicU64::new(0);
static FRAME_HITCHES: AtomicU64 = AtomicU64::new(0);
static LAST_PRESENT_US: AtomicU64 = AtomicU64::new(0);
const HITCH_US: u64 = 33_333;

fn clock_us() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    micros(EPOCH.get_or_init(Instant::now).elapsed()).max(1)
}

/// One present (from [`frame`]): its interval since the last one.
fn note_present() {
    let now = clock_us();
    let last = LAST_PRESENT_US.swap(now, Relaxed);
    if last != 0 && now > last {
        let d = now - last;
        FRAME_SUM_US.fetch_add(d, Relaxed);
        FRAME_COUNT.fetch_add(1, Relaxed);
        if d > HITCH_US {
            FRAME_HITCHES.fetch_add(1, Relaxed);
        }
    }
}

/// One epoch's measurement: frames, their mean present-to-present time,
/// the hitches over 33 ms, the processor time a frame of every thread of
/// the process but the helper (reported only: it follows the scene's work,
/// and spinning threads inflate it; run d2-on 12-11 backed off 8 times on
/// it with nothing else worse), and the processors idle on average across
/// the whole machine (the helper takes core time from another thread only
/// when none is idle).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Sample {
    frames: u64,
    mean_ms: f64,
    hitches: u64,
    others_ms: f64,
    idle_cores: f64,
}

impl Sample {
    fn hitch_rate(&self) -> f64 {
        self.hitches as f64 / self.frames.max(1) as f64
    }
}

/// A budget change and its reason.
#[derive(Clone, Debug, PartialEq)]
struct Change {
    from_us: u64,
    to_us: u64,
    why: String,
    before: Option<Sample>,
    after: Sample,
}

/// The controller: probes one step up, keeps it while the epoch at the new
/// budget is no worse than the reference (the last accepted budget's),
/// and backs off at once (one step under the reference, held a while) when
/// it is worse.
#[derive(Clone, Debug)]
struct Auto {
    budget_us: u64,
    max_us: u64,
    step_us: u64,
    /// The last accepted budget's measurement (followed while there).
    reference: Option<(u64, Sample)>,
    /// The first epoch after a change is not judged.
    settle: bool,
    /// Epochs to wait before probing again after a back-off.
    hold: u32,
}

const AUTO_EPOCH: Duration = Duration::from_secs(2);
const AUTO_MIN_FRAMES: u64 = 30;
const AUTO_HOLD: u32 = 5;
const AUTO_START_US: u64 = 1000;
const AUTO_STEP_US: u64 = 1000;
/// A probe is judged on hitches only from this many in its epoch (one in
/// ~170 frames is noise at a standing spawn: run d2-on 12-11).
const AUTO_MIN_HITCHES: u64 = 2;
/// Under this many idle processors on average the machine has no spare
/// core: a probe that takes it there backs off.
const AUTO_SPARE_CORES: f64 = 1.0;

impl Auto {
    fn new(max_us: u64) -> Self {
        Auto {
            budget_us: AUTO_START_US.min(max_us),
            max_us,
            step_us: AUTO_STEP_US,
            reference: None,
            settle: true,
            hold: 0,
        }
    }

    /// Why `s` is worse than the reference `r`, if it is.
    fn worse(s: &Sample, r: &Sample) -> Option<String> {
        if s.mean_ms > r.mean_ms * 1.02 + 0.2 {
            return Some(format!("frame time {:.2} ms against {:.2} ms", s.mean_ms, r.mean_ms));
        }
        if s.hitches >= AUTO_MIN_HITCHES && s.hitch_rate() > r.hitch_rate() + 0.005 {
            return Some(format!(
                "hitches over 33 ms {} in {} frames against {} in {}",
                s.hitches, s.frames, r.hitches, r.frames
            ));
        }
        if s.idle_cores < AUTO_SPARE_CORES && s.idle_cores < r.idle_cores - 0.5 {
            return Some(format!(
                "spare processors {:.1} against {:.1} (other threads would wait for a core)",
                s.idle_cores, r.idle_cores
            ));
        }
        None
    }

    /// One epoch: a change of budget, if any.
    fn epoch(&mut self, s: Sample) -> Option<Change> {
        if s.frames < AUTO_MIN_FRAMES {
            return None;
        }
        if std::mem::replace(&mut self.settle, false) {
            return None;
        }
        let Some((at, r)) = self.reference else {
            self.reference = Some((self.budget_us, s));
            return None;
        };
        let from = self.budget_us;
        if from > at {
            // A probe: judged against the reference.
            if let Some(why) = Self::worse(&s, &r) {
                let to = at.saturating_sub(self.step_us);
                return Some(self.set(to, format!("backed off: {why}"), Some(r), s, AUTO_HOLD));
            }
            self.reference = Some((from, s));
        } else {
            // At the reference: much worse here (the scene, or others) backs
            // off too; else the reference follows the scene.
            if s.mean_ms > r.mean_ms * 1.10 + 0.5 && from > 0 {
                let to = from.saturating_sub(self.step_us);
                return Some(self.set(
                    to,
                    format!("backed off at the reference: frame time {:.2} ms against {:.2} ms", s.mean_ms, r.mean_ms),
                    Some(r),
                    s,
                    AUTO_HOLD,
                ));
            }
            self.reference = Some((from, s));
        }
        if self.hold > 0 {
            self.hold -= 1;
            return None;
        }
        if from < self.max_us {
            let to = (from + self.step_us).min(self.max_us);
            return Some(self.set(to, "raised: no worse than the reference".into(), self.reference.map(|r| r.1), s, 0));
        }
        None
    }

    fn set(&mut self, to: u64, why: String, before: Option<Sample>, after: Sample, hold: u32) -> Change {
        let from = self.budget_us;
        self.budget_us = to;
        self.settle = true;
        self.hold = hold;
        if to < self.reference.map_or(0, |r| r.0) {
            // Measured again at the new budget.
            self.reference = None;
        }
        Change { from_us: from, to_us: to, why, before, after }
    }
}

/// The idle time (µs) of all the machine's processors together.
fn system_idle_us() -> u64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetSystemTimes;
    let z = || FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut idle, mut k, mut u) = (z(), z(), z());
    // SAFETY: our own out structs.
    if unsafe { GetSystemTimes(&mut idle, &mut k, &mut u) } == 0 {
        return 0;
    }
    ((u64::from(idle.dwHighDateTime) << 32) | u64::from(idle.dwLowDateTime)) / 10
}

/// The processor time (µs) of the whole process, and of this thread.
fn cpu_times_us() -> (u64, u64) {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetThreadTimes};
    let ft = |f: FILETIME| ((u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime)) / 10;
    let z = || FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut c, mut e, mut k, mut u) = (z(), z(), z(), z());
    // SAFETY: pseudo handles of this process and thread; our own out structs.
    let process = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) } != 0;
    let p = if process { ft(k) + ft(u) } else { 0 };
    let (mut c2, mut e2, mut k2, mut u2) = (z(), z(), z(), z());
    // SAFETY: as above.
    let thread = unsafe { GetThreadTimes(GetCurrentThread(), &mut c2, &mut e2, &mut k2, &mut u2) } != 0;
    let t = if thread { ft(k2) + ft(u2) } else { 0 };
    (p, t)
}

/// The controller on the helper thread: an epoch every 2 s.
struct AutoRun {
    auto: Auto,
    last: Instant,
    cpu: (u64, u64),
    idle_us: u64,
    changes: u64,
}

/// LARP_CPU_HELP_PLANT: the next probe's frame time is read 25% higher (it
/// must back off).
static PLANT_RISE: AtomicBool = AtomicBool::new(false);

impl AutoRun {
    fn new(max_us: u64) -> Self {
        let auto = Auto::new(max_us);
        BUDGET_US.store(auto.budget_us, Relaxed);
        AutoRun { auto, last: Instant::now(), cpu: cpu_times_us(), idle_us: system_idle_us(), changes: 0 }
    }

    fn step(&mut self) {
        if self.last.elapsed() < AUTO_EPOCH {
            return;
        }
        let wall_us = micros(self.last.elapsed()).max(1);
        self.last = Instant::now();
        let idle = system_idle_us();
        let idle_cores = idle.saturating_sub(self.idle_us) as f64 / wall_us as f64;
        self.idle_us = idle;
        let sum = FRAME_SUM_US.swap(0, Relaxed);
        let frames = FRAME_COUNT.swap(0, Relaxed);
        let hitches = FRAME_HITCHES.swap(0, Relaxed);
        let cpu = cpu_times_us();
        let others_us = (cpu.0.saturating_sub(self.cpu.0)).saturating_sub(cpu.1.saturating_sub(self.cpu.1));
        self.cpu = cpu;
        let mut s = Sample {
            frames,
            mean_ms: sum as f64 / frames.max(1) as f64 / 1000.0,
            hitches,
            others_ms: others_us as f64 / frames.max(1) as f64 / 1000.0,
            idle_cores,
        };
        let probing = self.auto.reference.is_some_and(|(at, _)| self.auto.budget_us > at) && !self.auto.settle;
        let planted = probing && PLANT_RISE.swap(false, Relaxed);
        if planted {
            s.mean_ms *= 1.25;
        }
        if let Some(c) = self.auto.epoch(s) {
            self.changes += 1;
            BUDGET_US.store(c.to_us, Relaxed);
            tracing::info!(
                from_ms = c.from_us as f64 / 1000.0,
                to_ms = c.to_us as f64 / 1000.0,
                frame_ms_before = c.before.map_or(-1.0, |b| b.mean_ms),
                frame_ms_after = c.after.mean_ms,
                hitches_before = c.before.map_or(0, |b| b.hitches),
                hitches_after = c.after.hitches,
                others_cpu_ms_before = c.before.map_or(-1.0, |b| b.others_ms),
                others_cpu_ms_after = c.after.others_ms,
                spare_cores_before = c.before.map_or(-1.0, |b| b.idle_cores),
                spare_cores_after = c.after.idle_cores,
                planted,
                "cpu-help auto budget {}: {:.0} -> {:.0} ms ({}{}); frame {:.2} ms at the reference, {:.2} ms now; \
                 hitches >33 ms {} -> {}; other threads' processor time {:.2} -> {:.2} ms a frame; spare processors {:.1} -> {:.1}",
                self.changes,
                c.from_us as f64 / 1000.0,
                c.to_us as f64 / 1000.0,
                c.why,
                if planted { "; PLANTED 25% rise" } else { "" },
                c.before.map_or(f64::NAN, |b| b.mean_ms),
                c.after.mean_ms,
                c.before.map_or(0, |b| b.hitches),
                c.after.hitches,
                c.before.map_or(f64::NAN, |b| b.others_ms),
                c.after.others_ms,
                c.before.map_or(f64::NAN, |b| b.idle_cores),
                c.after.idle_cores,
            );
        }
    }
}

/// The controller's decisions on a planted run of epochs, in the shipping
/// build (`LARP_CPU_HELP_PLANT`): a steady frame raises, a 25% rise at the
/// probe backs off. Whether both happened.
fn auto_plant() -> bool {
    let mut a = Auto::new(4000);
    let s = |ms: f64| Sample { frames: 100, mean_ms: ms, hitches: 0, others_ms: 10.0, idle_cores: 8.0 };
    a.epoch(s(25.0)); // settle
    a.epoch(s(25.0)); // reference
    let raised = a.epoch(s(25.0)).is_some_and(|c| c.to_us > c.from_us);
    a.epoch(s(25.0)); // settle
    let backed = a.epoch(s(25.0 * 1.25)).is_some_and(|c| c.to_us < c.from_us);
    raised && backed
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
    note_present();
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
        auto = s.auto,
        max_ms = s.max_us / 1000,
        pipelines = s.pipelines,
        driver_cache = s.driver_cache,
        stream = s.stream,
        memory = s.memory,
        card = ?s.card,
        mem_low_mb = s.mem_low_mb,
        cache_floor_mb = s.cache_floor_mb,
        ahead = s.ahead,
        plant = s.plant,
        "cpu-help (LARP_CPU_HELP=1): the helper starts: LARP_CPU_HELP_MS={} (auto {}, max {} ms) PIPELINES={} DRIVER_CACHE={} STREAM={} \
         MEM={} CARD={:?} MEM_LOW_MB={} CACHE_FLOOR_MB={} AHEAD={} PLANT={}",
        s.budget_us / 1000,
        s.auto,
        s.max_us / 1000,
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
const WINDOW_LINE_MAX: u64 = 20;
static WINDOW_LINES: AtomicU64 = AtomicU64::new(0);

fn run(s: Switches) {
    let mut seen_tick = 0u64;
    let mut last_summary = Instant::now();
    let mut keeper = Keeper::new();
    let mut auto = s.auto.then(|| AutoRun::new(s.max_us));
    if !s.auto {
        BUDGET_US.store(s.budget_us, Relaxed);
    }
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
        close_window(budget_us(), presented);
        if let Some(a) = auto.as_mut() {
            a.step();
        }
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
            still_queued(STREAM, 4, left);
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
    // The first windows' lines only: the summary carries the run's totals
    // every 5 s (run d2-on 12-11 logged a line nearly every frame).
    if counts.iter().any(|c| c[0] > 0) && WINDOW_LINES.fetch_add(1, Relaxed) < WINDOW_LINE_MAX {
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
        "cpu-help summary: budget {:.0} ms{}, windows {} ({} with a present), overruns {}, spent {:.1} ms in all; driver cache: {} views \
         ({} MB: {}), last sweep {:.1} s ago; memory: available {} MB, low {}, reliefs {}; {}; queued now: pipelines {},          stream {}; since start: {}",
        budget_us() as f64 / 1000.0,
        if switches().auto { " (auto)" } else { "" },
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
        card_observer(),
        QUEUED_NOW[PIPELINES].load(Relaxed),
        QUEUED_NOW[STREAM].load(Relaxed),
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
                if clear {
                    set_low(false, avail, s.mem_low_mb, "available memory is back");
                }
            }
            Look::Cooldown => {
                set_low(true, avail, s.mem_low_mb, "under the low mark again (a relief is cooling down)");
                candidate(MEMORY, 1);
                outcome(MEMORY, 2, 1);
            }
            Look::Relieve => {
                candidate(MEMORY, 1);
                let newly_low = set_low(true, avail, s.mem_low_mb, "under the low mark");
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
// Class 4: the card's copies of same-bytes texture object uploads, left out.
// ---------------------------------------------------------------------------
//
// The card work: `crate::host` `object_send` copies each upload of a title
// texture object's bytes into its host copy (card row "uploads into texture
// objects", 0.13-0.32 ms a frame; LARP-RQ-CPU-1). The CPU work in its place:
// a digest of the title's bytes at the feed (`crate::texevents` `feed_made`,
// under the budget) and a decision at the send. A copy into a host copy that
// holds these bytes already is not recorded (`LARP_CPU_HELP_CARD=1`, the
// default with the master switch; `count` decides, counts and copies).
//
// Why the texture then holds what the copy would have written (bit-equal):
// - D3D12: a texture with none of the render-target, depth-stencil and
//   unordered-access flags is written by no draw, dispatch or clear, and in a
//   default heap the CPU cannot map it. What is left: a copy, resolve, tile
//   copy or discard recorded into a command list, a discarding barrier (none
//   in our crates), and another resource sharing its memory.
// - Only committed host copies take part ([`note_committed`] marks them in
//   their private data at creation). One placed in the alias pool's heap or
//   in the title's heaps shares memory and is never left out.
// - Every list method that copies, resolves, copies tiles or discards is
//   hooked in the host lists' method table ([`seal_list`], every list the
//   allocators make; a list with another table stops every skip). A texture
//   named as a destination outside our own sends is never left out again in
//   the run (sticky), in whatever order its list runs.
// - So our sends are its only writer, in submission order on one queue. "The
//   last upload recorded into it had this digest" then means "it holds these
//   bytes". A write recorded between a send's decision and its submission is
//   caught under [`SEND`] (a hooked write into a watched texture waits for
//   it), and those left-out copies are recorded after all (counted).
// - The hook checks itself in the shipping build: a send that records copies
//   must see each of them pass through the hook. Nothing is left out until
//   one send has seen them all; a send that misses one stops every skip for
//   the run ("observer incomplete").

/// What the feed found for one upload ([`card_tag`]): its digest, or the
/// reason (a slot) it has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CardTag {
    pub(crate) digest: Option<[u8; 32]>,
    pub(crate) why: usize,
}

/// The card class's verdict for one upload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CardVerdict {
    /// Copy it (the slot of the reason, 2..).
    Upload(usize),
    /// Leave the copy out: the host copy holds these bytes already.
    Skip,
}

const C_SKIPPED: usize = 1;
const C_COUNT: usize = 2;
const C_FIRST: usize = 3;
const C_CHANGED: usize = 4;
const C_CARD_WROTE: usize = 5;
const C_WRITABLE: usize = 6;
const C_NOT_COMMITTED: usize = 7;
const C_BUDGET: usize = 8;
const C_LARGE: usize = 9;
const C_INCOMPLETE: usize = 10;
const C_RACED: usize = 11;

/// The largest upload the class hashes (bigger ones are copied as before).
const CARD_MAX_BYTES: u64 = 64 << 20;

/// The decision, pure so it is testable. `tag`: what the feed found (none:
/// fed before the class looked); `sticky`: a write outside our sends was seen
/// into the texture; `trusted`: the hook has seen a send's copies and never
/// missed one; `last`: the digest of the last upload recorded into it (this
/// send's earlier uploads included).
fn send_verdict(
    mode: CardMode,
    tag: Option<CardTag>,
    sticky: bool,
    trusted: bool,
    last: Option<[u8; 32]>,
) -> CardVerdict {
    let Some(tag) = tag else {
        return CardVerdict::Upload(C_FIRST);
    };
    let Some(now) = tag.digest else {
        return CardVerdict::Upload(tag.why.clamp(C_CARD_WROTE, C_LARGE));
    };
    if sticky {
        return CardVerdict::Upload(C_CARD_WROTE);
    }
    match last {
        None => CardVerdict::Upload(C_FIRST),
        Some(last) if last != now => CardVerdict::Upload(C_CHANGED),
        Some(_) if !trusted => CardVerdict::Upload(C_INCOMPLETE),
        Some(_) if mode == CardMode::Skip => CardVerdict::Skip,
        Some(_) => CardVerdict::Upload(C_COUNT),
    }
}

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

fn card_writable(t: &windows::Win32::Graphics::Direct3D12::ID3D12Resource) -> bool {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    };
    // SAFETY: a plain query of a live resource.
    let flags = unsafe { t.GetDesc() }.Flags.0;
    flags
        & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0
            | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0
            | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0)
        != 0
}

/// The private-data key of the mark [`note_committed`] leaves on a texture.
const COMMITTED_KEY: windows::core::GUID = windows::core::GUID::from_u128(0x6c1f3e2a_9b4d_4f7e_a1c2_5d8e0b3f7a91);

/// A committed host copy of a title texture object was made
/// (`crate::resource`): marked, so the card class may leave its copies out,
/// and watched by the hook. Not called while the class is off.
pub(crate) fn note_committed(t: &windows::Win32::Graphics::Direct3D12::ID3D12Resource) {
    use windows::core::Interface;
    if card_mode() == CardMode::Off {
        return;
    }
    let one = 1u8;
    // SAFETY: a live object; one byte of our own, copied by the call.
    if unsafe { t.SetPrivateData(&COMMITTED_KEY, 1, Some((&raw const one).cast())) }.is_ok() {
        watch(t.as_raw() as usize);
    }
}

fn committed(t: &windows::Win32::Graphics::Direct3D12::ID3D12Resource) -> bool {
    let (mut v, mut n) = (0u8, 1u32);
    // SAFETY: a live object; at most one byte into our own.
    unsafe { t.GetPrivateData(&COMMITTED_KEY, &mut n, Some((&raw mut v).cast())) }.is_ok() && n == 1 && v == 1
}

/// The card class's look at an upload at the feed (`crate::texevents`
/// `feed_made`): the digest of the title's bytes it copies, or why none.
pub(crate) fn card_tag(
    host: &crate::resource::HostTexture,
    card_wrote: bool,
    first: u32,
    size: u64,
    runs: &[(u64, u64)],
    tiled: &[u8],
) -> CardTag {
    use windows::core::Interface;
    let t = Instant::now();
    let bytes: u64 = runs.iter().map(|r| r.1).sum();
    let why = if card_writable(&host.texture) {
        C_WRITABLE
    } else if !committed(&host.texture) {
        C_NOT_COMMITTED
    } else if card_wrote || sticky(host.texture.as_raw() as usize) {
        C_CARD_WROTE
    } else if bytes > CARD_MAX_BYTES {
        C_LARGE
    } else if left_us() == 0 {
        C_BUDGET
    } else {
        0
    };
    // A run past the bytes read has no digest: counted with the too large.
    let digest = if why == 0 { digest(first, size, runs, tiled) } else { None };
    let why = if why == 0 && digest.is_none() { C_LARGE } else { why };
    spend(CARD, micros(t.elapsed()));
    CardTag { digest, why }
}

// The observer: the host lists' copy, resolve, tile copy and discard methods.

const WATCH_BITS: u32 = 20;
/// The committed host copies ([`note_committed`]), by a hash of their
/// address: a hooked write into one not set is not looked at further.
static WATCH: [AtomicU64; (1 << WATCH_BITS) / 64] = [const { AtomicU64::new(0) }; (1 << WATCH_BITS) / 64];

fn bit(raw: usize) -> (usize, u64) {
    let h = ((raw as u64) >> 4).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (64 - WATCH_BITS);
    ((h / 64) as usize, 1u64 << (h % 64))
}

fn watch(raw: usize) {
    let (w, b) = bit(raw);
    WATCH[w].fetch_or(b, Relaxed);
}

fn watched(raw: usize) -> bool {
    let (w, b) = bit(raw);
    WATCH[w].load(Relaxed) & b != 0
}

/// Textures a write outside our sends was recorded into: never left out
/// again in the run. A freed texture's address stays (a new texture there is
/// only never left out).
static STICKY: Mutex<std::collections::BTreeSet<usize>> = Mutex::new(std::collections::BTreeSet::new());
const STICKY_CAP: usize = 1 << 20;

fn sticky(raw: usize) -> bool {
    STICKY.lock().unwrap_or_else(|e| e.into_inner()).contains(&raw)
}

/// Held by a send from its last look at [`STICKY`] to its submission.
static SEND: Mutex<()> = Mutex::new(());

thread_local! {
    /// This thread records one of our sends' lists.
    static IN_SEND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Our sends' copies that passed the hook; writes outside them; those into
/// a watched texture; sends that saw all their copies.
static OURS_SEEN: AtomicU64 = AtomicU64::new(0);
static OTHER_WRITES: AtomicU64 = AtomicU64::new(0);
static STICKY_WRITES: AtomicU64 = AtomicU64::new(0);
static SENDS_SEEN: AtomicU64 = AtomicU64::new(0);
/// A send saw all its copies pass the hook, and none missed one since.
static TRUSTED: AtomicBool = AtomicBool::new(false);
/// The observer is not complete (a list of another method table, a missed
/// copy, a full sticky set): nothing is left out for the rest of the run.
static INCOMPLETE: AtomicBool = AtomicBool::new(false);

fn lose(why: &str) {
    TRUSTED.store(false, Relaxed);
    if !INCOMPLETE.swap(true, Relaxed) {
        tracing::warn!("cpu-help card: the write observer is not complete ({why}): no copy is left out for the rest of the run");
    }
}

/// A list method that writes the texture at `raw` was recorded.
fn wrote(raw: usize, copy_texture: bool) {
    if raw == 0 {
        return;
    }
    if IN_SEND.with(std::cell::Cell::get) {
        if copy_texture {
            OURS_SEEN.fetch_add(1, Relaxed);
        }
        return;
    }
    OTHER_WRITES.fetch_add(1, Relaxed);
    if !watched(raw) {
        return;
    }
    let _send = SEND.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = STICKY.lock().unwrap_or_else(|e| e.into_inner());
    if s.len() >= STICKY_CAP && !s.contains(&raw) {
        drop(s);
        lose("the set of textures the card wrote is full");
        return;
    }
    if s.insert(raw) {
        STICKY_WRITES.fetch_add(1, Relaxed);
    }
}

type CopyTexture = unsafe extern "system" fn(
    *mut core::ffi::c_void,
    *const windows::Win32::Graphics::Direct3D12::D3D12_TEXTURE_COPY_LOCATION,
    u32,
    u32,
    u32,
    *const windows::Win32::Graphics::Direct3D12::D3D12_TEXTURE_COPY_LOCATION,
    *const windows::Win32::Graphics::Direct3D12::D3D12_BOX,
);
type CopyResource = unsafe extern "system" fn(*mut core::ffi::c_void, *mut core::ffi::c_void, *mut core::ffi::c_void);
type Resolve = unsafe extern "system" fn(
    *mut core::ffi::c_void,
    *mut core::ffi::c_void,
    u32,
    *mut core::ffi::c_void,
    u32,
    windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
);
type CopyTiles = unsafe extern "system" fn(
    *mut core::ffi::c_void,
    *mut core::ffi::c_void,
    *const windows::Win32::Graphics::Direct3D12::D3D12_TILED_RESOURCE_COORDINATE,
    *const windows::Win32::Graphics::Direct3D12::D3D12_TILE_REGION_SIZE,
    *mut core::ffi::c_void,
    u64,
    windows::Win32::Graphics::Direct3D12::D3D12_TILE_COPY_FLAGS,
);
type Discard = unsafe extern "system" fn(
    *mut core::ffi::c_void,
    *mut core::ffi::c_void,
    *const windows::Win32::Graphics::Direct3D12::D3D12_DISCARD_REGION,
);
type ResolveRegion = unsafe extern "system" fn(
    *mut core::ffi::c_void,
    *mut core::ffi::c_void,
    u32,
    u32,
    u32,
    *mut core::ffi::c_void,
    u32,
    *const windows::Win32::Foundation::RECT,
    windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    windows::Win32::Graphics::Direct3D12::D3D12_RESOLVE_MODE,
);

struct Orig {
    copy_texture: CopyTexture,
    copy_resource: CopyResource,
    resolve: Resolve,
    copy_tiles: CopyTiles,
    discard: Discard,
    resolve_region: ResolveRegion,
}
/// How many method tables can be hooked: one per list type the driver
/// gives its own table (direct and copy lists measured as two on the 5080,
/// run d2-on 12-11: "a host list with another method table" at 2.6 s).
const SEAL_SLOTS: usize = 8;
/// The method tables hooked, in slot order (0: free). Each slot's table and
/// originals are set before that table's entries point at the hooks.
static SEAL_TABLES: [AtomicUsize; SEAL_SLOTS] = [const { AtomicUsize::new(0) }; SEAL_SLOTS];
static ORIGS: [OnceLock<Orig>; SEAL_SLOTS] = [const { OnceLock::new() }; SEAL_SLOTS];
/// A table could not be hooked (no free slot, not writable, a second
/// interface of another object): every skip stops.
static SEAL_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SEAL_LOCK: Mutex<()> = Mutex::new(());

/// The slot of a hooked table, if it is one.
fn seal_slot(table: usize) -> Option<usize> {
    SEAL_TABLES.iter().position(|t| t.load(Relaxed) == table)
}

/// The originals of the table the calling list `this` uses.
fn orig(this: *mut core::ffi::c_void) -> &'static Orig {
    // SAFETY: an interface pointer points at its method table's address.
    let table = unsafe { *(this as *const usize) };
    seal_slot(table)
        .and_then(|i| ORIGS[i].get())
        .expect("cpu-help card: a hook ran for a table that was not saved")
}

unsafe extern "system" fn hook_copy_texture(
    this: *mut core::ffi::c_void,
    to: *const windows::Win32::Graphics::Direct3D12::D3D12_TEXTURE_COPY_LOCATION,
    x: u32,
    y: u32,
    z: u32,
    from: *const windows::Win32::Graphics::Direct3D12::D3D12_TEXTURE_COPY_LOCATION,
    part: *const windows::Win32::Graphics::Direct3D12::D3D12_BOX,
) {
    if !to.is_null() {
        // SAFETY: the caller's location; its first field is the resource's
        // interface pointer.
        wrote(unsafe { (&raw const (*to).pResource).cast::<usize>().read() }, true);
    }
    // SAFETY: the call as it was made, to the method it was made for.
    unsafe { (orig(this).copy_texture)(this, to, x, y, z, from, part) }
}

unsafe extern "system" fn hook_copy_resource(this: *mut core::ffi::c_void, to: *mut core::ffi::c_void, from: *mut core::ffi::c_void) {
    wrote(to as usize, false);
    // SAFETY: as above.
    unsafe { (orig(this).copy_resource)(this, to, from) }
}

unsafe extern "system" fn hook_resolve(
    this: *mut core::ffi::c_void,
    to: *mut core::ffi::c_void,
    to_part: u32,
    from: *mut core::ffi::c_void,
    from_part: u32,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
) {
    wrote(to as usize, false);
    // SAFETY: as above.
    unsafe { (orig(this).resolve)(this, to, to_part, from, from_part, format) }
}

unsafe extern "system" fn hook_copy_tiles(
    this: *mut core::ffi::c_void,
    tiled: *mut core::ffi::c_void,
    at: *const windows::Win32::Graphics::Direct3D12::D3D12_TILED_RESOURCE_COORDINATE,
    size: *const windows::Win32::Graphics::Direct3D12::D3D12_TILE_REGION_SIZE,
    buffer: *mut core::ffi::c_void,
    offset: u64,
    flags: windows::Win32::Graphics::Direct3D12::D3D12_TILE_COPY_FLAGS,
) {
    // Either direction: counted as a write of the tiled resource.
    wrote(tiled as usize, false);
    // SAFETY: as above.
    unsafe { (orig(this).copy_tiles)(this, tiled, at, size, buffer, offset, flags) }
}

unsafe extern "system" fn hook_discard(
    this: *mut core::ffi::c_void,
    resource: *mut core::ffi::c_void,
    region: *const windows::Win32::Graphics::Direct3D12::D3D12_DISCARD_REGION,
) {
    wrote(resource as usize, false);
    // SAFETY: as above.
    unsafe { (orig(this).discard)(this, resource, region) }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn hook_resolve_region(
    this: *mut core::ffi::c_void,
    to: *mut core::ffi::c_void,
    to_part: u32,
    x: u32,
    y: u32,
    from: *mut core::ffi::c_void,
    from_part: u32,
    rect: *const windows::Win32::Foundation::RECT,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    mode: windows::Win32::Graphics::Direct3D12::D3D12_RESOLVE_MODE,
) {
    wrote(to as usize, false);
    // SAFETY: as above.
    unsafe { (orig(this).resolve_region)(this, to, to_part, x, y, from, from_part, rect, format, mode) }
}

/// A host list was made (`crate::allocators`, `crate::host` own pairs,
/// card zones, frame generation): its method table's writing methods are
/// hooked, once per table. The driver may give each list type its own table
/// (direct and copy lists are two on the 5080), so every table is hooked in
/// a slot of its own and each hook calls the originals of the calling list's
/// table. A table that cannot be hooked means some writes are not seen:
/// every skip stops. Nothing while the card class is off.
pub(crate) fn seal_list(list: &windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList) {
    use windows::Win32::Graphics::Direct3D12::{ID3D12GraphicsCommandList1, ID3D12GraphicsCommandList1_Vtbl};
    use windows::core::Interface;
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    if card_mode() == CardMode::Off {
        return;
    }
    // SAFETY: an interface pointer points at its method table's address.
    let table = unsafe { *(list.as_raw() as *const usize) };
    if seal_slot(table).is_some() {
        return;
    }
    let _one = SEAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if seal_slot(table).is_some() {
        return;
    }
    let Some(slot) = seal_slot(0) else {
        SEAL_FAILED.store(true, Relaxed);
        lose("more host list method tables than the observer has slots");
        return;
    };
    // The second interface's methods must be in the same table.
    if list.cast::<ID3D12GraphicsCommandList1>().map(|l| l.as_raw() != list.as_raw()).unwrap_or(true) {
        SEAL_FAILED.store(true, Relaxed);
        lose("the host list's second interface is another object");
        return;
    }
    let size = size_of::<ID3D12GraphicsCommandList1_Vtbl>();
    // SAFETY: the table holds the second interface's methods (checked
    // above); it is made writable, the originals saved in the slot, the
    // slot published, and only then the entries replaced and its protection
    // put back (a hook that runs at once finds its originals).
    unsafe {
        let t = &mut *(table as *mut ID3D12GraphicsCommandList1_Vtbl);
        // A table whose entries are already our hooks (memory shared with a
        // hooked one) would call itself: refuse it.
        if t.base__.CopyTextureRegion as usize == hook_copy_texture as usize {
            SEAL_FAILED.store(true, Relaxed);
            lose("a host list method table already points at the hooks");
            return;
        }
        let mut old = 0;
        if VirtualProtect(table as *const core::ffi::c_void, size, PAGE_READWRITE, &mut old) == 0 {
            SEAL_FAILED.store(true, Relaxed);
            lose("the host list's method table cannot be written");
            return;
        }
        let l0 = &t.base__;
        let _ = ORIGS[slot].set(Orig {
            copy_texture: l0.CopyTextureRegion,
            copy_resource: l0.CopyResource,
            resolve: l0.ResolveSubresource,
            copy_tiles: l0.CopyTiles,
            discard: l0.DiscardResource,
            resolve_region: t.ResolveSubresourceRegion,
        });
        SEAL_TABLES[slot].store(table, Relaxed);
        let l0 = &mut t.base__;
        l0.CopyTextureRegion = hook_copy_texture;
        l0.CopyResource = hook_copy_resource;
        l0.ResolveSubresource = hook_resolve;
        l0.CopyTiles = hook_copy_tiles;
        l0.DiscardResource = hook_discard;
        t.ResolveSubresourceRegion = hook_resolve_region;
        VirtualProtect(table as *const core::ffi::c_void, size, old, &mut old);
    }
    tracing::info!(
        table = format_args!("{table:#x}"),
        slot,
        "cpu-help card: the host lists' copy, resolve, tile copy and discard methods are watched (one more method table)"
    );
}

/// The last upload recorded into each host copy (by the texture's address,
/// with a weak reference so a new copy at a freed one's address is not
/// taken for it).
struct Held {
    host: Weak<crate::resource::HostTexture>,
    digest: [u8; 32],
}
static HELD: Mutex<BTreeMap<usize, Held>> = Mutex::new(BTreeMap::new());

/// A send's verdict slots, in upload order: what each texture holds moves
/// with the send's own uploads (`held(i)`: what upload `i`'s texture held
/// before the send). Pure, so it is testable.
fn decide(
    mode: CardMode,
    trusted: bool,
    items: &[(usize, Option<CardTag>)],
    sticky: &std::collections::BTreeSet<usize>,
    held: impl Fn(usize) -> Option<[u8; 32]>,
) -> Vec<usize> {
    let mut holds: BTreeMap<usize, Option<[u8; 32]>> = BTreeMap::new();
    let mut slots = Vec::with_capacity(items.len());
    for (i, &(raw, tag)) in items.iter().enumerate() {
        let last = *holds.entry(raw).or_insert_with(|| held(i));
        let slot = match send_verdict(mode, tag, sticky.contains(&raw), trusted, last) {
            CardVerdict::Skip => C_SKIPPED,
            CardVerdict::Upload(slot) => slot,
        };
        if slot != C_SKIPPED {
            holds.insert(raw, tag.and_then(|c| c.digest));
        }
        slots.push(slot);
    }
    slots
}

/// The left-out uploads to record after all at the seal: those whose
/// texture was written outside our sends since the decision, or all of them
/// when the hook missed one of the send's copies.
fn redo(skip: &[bool], raws: &[usize], missed: bool, sticky: &std::collections::BTreeSet<usize>) -> Vec<usize> {
    (0..skip.len()).filter(|&i| skip[i] && (missed || sticky.contains(&raws[i]))).collect()
}

/// One send's decisions ([`card_send_begin`] .. [`CardSend::sent`]).
pub(crate) struct CardSend {
    skip: Vec<bool>,
    /// Each upload's outcome slot (counted once, at the seal or the drop).
    slots: Vec<usize>,
    counted: bool,
    raws: Vec<usize>,
    recorded: u64,
    seen_from: u64,
    guard: Option<std::sync::MutexGuard<'static, ()>>,
    done: bool,
}

/// A send of uploads into texture objects begins (`crate::host`
/// `object_send`, on the thread that records its list): which copies to
/// leave out. `None` while the class is off.
pub(crate) fn card_send_begin(uploads: &[crate::texevents::ObjectUpload]) -> Option<CardSend> {
    use windows::core::Interface;
    let mode = card_mode();
    if mode == CardMode::Off {
        return None;
    }
    let trusted = TRUSTED.load(Relaxed) && !INCOMPLETE.load(Relaxed);
    let raws: Vec<usize> = uploads.iter().map(|u| u.host.texture.as_raw() as usize).collect();
    let items: Vec<(usize, Option<CardTag>)> = raws.iter().zip(uploads).map(|(&r, u)| (r, u.card)).collect();
    let slots = {
        let held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        let sticky_set = STICKY.lock().unwrap_or_else(|e| e.into_inner());
        decide(mode, trusted, &items, &sticky_set, |i| {
            held.get(&raws[i])
                .filter(|h| h.host.upgrade().is_some_and(|x| Arc::ptr_eq(&x, &uploads[i].host)))
                .map(|h| h.digest)
        })
    };
    let skip = slots.iter().map(|&s| s == C_SKIPPED).collect();
    IN_SEND.with(|c| c.set(true));
    Some(CardSend { skip, slots, counted: false, raws, recorded: 0, seen_from: OURS_SEEN.load(Relaxed), guard: None, done: false })
}

impl CardSend {
    /// Whether upload `i`'s copies are left out.
    pub(crate) fn skip(&self, i: usize) -> bool {
        self.skip[i]
    }

    /// `n` copies of the send were recorded.
    pub(crate) fn recorded(&mut self, n: u64) {
        self.recorded += n;
    }

    /// Before the list closes: holds [`SEND`] until [`CardSend::sent`], and
    /// says which left-out uploads must be recorded after all (their texture
    /// was written outside our sends since the decision, or the hook missed
    /// one of this send's copies).
    pub(crate) fn seal(&mut self) -> Vec<usize> {
        let missed = self.recorded > 0 && OURS_SEEN.load(Relaxed).saturating_sub(self.seen_from) < self.recorded;
        if missed {
            lose("a copy of our own send did not pass the hook");
        } else if self.recorded > 0 && !INCOMPLETE.load(Relaxed) {
            SENDS_SEEN.fetch_add(1, Relaxed);
            TRUSTED.store(true, Relaxed);
        }
        self.guard = Some(SEND.lock().unwrap_or_else(|e| e.into_inner()));
        let redo = redo(&self.skip, &self.raws, missed, &STICKY.lock().unwrap_or_else(|e| e.into_inner()));
        for &i in &redo {
            self.skip[i] = false;
            self.slots[i] = if missed { C_INCOMPLETE } else { C_RACED };
        }
        self.count();
        redo
    }

    fn count(&mut self) {
        if std::mem::replace(&mut self.counted, true) {
            return;
        }
        candidate(CARD, self.slots.len() as u64);
        for &slot in &self.slots {
            outcome(CARD, slot, 1);
        }
    }

    /// The send was submitted (`ok`) or failed: what each texture holds now
    /// is recorded, and [`SEND`] is let go.
    pub(crate) fn sent(mut self, uploads: &[crate::texevents::ObjectUpload], ok: bool) {
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        for (i, u) in uploads.iter().enumerate() {
            let raw = self.raws[i];
            match (ok, self.skip[i], u.card.and_then(|c| c.digest)) {
                (true, true, _) => {}
                (true, false, Some(d)) => {
                    held.insert(raw, Held { host: Arc::downgrade(&u.host), digest: d });
                }
                _ => {
                    held.remove(&raw);
                }
            }
        }
        if held.len() > 65_536 {
            held.retain(|_, h| h.host.strong_count() > 0);
        }
        drop(held);
        self.done = true;
    }
}

impl Drop for CardSend {
    fn drop(&mut self) {
        IN_SEND.with(|c| c.set(false));
        self.count();
        if !self.done {
            // Not known to have been submitted: forget what these hold.
            let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
            for raw in &self.raws {
                held.remove(raw);
            }
        }
        self.guard.take();
    }
}

/// The observer's state for the summary line.
fn card_observer() -> String {
    let tables: Vec<String> =
        SEAL_TABLES.iter().map(|t| t.load(Relaxed)).filter(|&t| t != 0).map(|t| format!("{t:#x}")).collect();
    format!(
        "card observer: {}, {} sends seen whole, {} of our copies seen, {} writes outside our sends ({} into a watched \
         texture: never left out again), {}",
        match (SEAL_FAILED.load(Relaxed), tables.len()) {
            (true, _) => format!("NOT all tables hooked ({} hooked: {})", tables.len(), tables.join(" ")),
            (false, 0) => "no list hooked yet".to_string(),
            (false, n) => format!("{n} table(s) hooked: {}", tables.join(" ")),
        },
        SENDS_SEEN.load(Relaxed),
        OURS_SEEN.load(Relaxed),
        OTHER_WRITES.load(Relaxed),
        STICKY_WRITES.load(Relaxed),
        if INCOMPLETE.load(Relaxed) {
            "INCOMPLETE: nothing left out"
        } else if TRUSTED.load(Relaxed) {
            "trusted"
        } else {
            "not yet trusted (no send seen whole)"
        }
    )
}

// ---------------------------------------------------------------------------
// The KEEP pause: LARP_KEEP_GRAPHICS_PIPELINES=1 stops keeping new graphics
// pipelines while the memory class says RAM is low (user 12-11 10:5x).
// ---------------------------------------------------------------------------

/// Whether `LARP_KEEP_GRAPHICS_PIPELINES=1` is paused now: RAM is low by the
/// memory class (never set while the helper or the class is off).
pub(crate) fn keep_paused() -> bool {
    RAM_LOW.load(Relaxed)
}

/// Since the last pause or resume: graphics pipelines made with the keep
/// switch on, kept, and made but not kept (paused).
static KEEP_SINCE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// A graphics pipeline was made with `LARP_KEEP_GRAPHICS_PIPELINES=1`
/// (`crate::pipeline::make`), kept or not (`paused`).
pub(crate) fn keep_noted(paused: bool) {
    candidate(KEEP, 1);
    outcome(KEEP, if paused { 2 } else { 1 }, 1);
    KEEP_SINCE[usize::from(paused)].fetch_add(1, Relaxed);
}

/// Sets or clears the low mark; on a change, says so (the pause line of
/// `LARP_KEEP_GRAPHICS_PIPELINES`, with its counts since the last change).
/// Whether it changed.
fn set_low(low: bool, avail_mb: u64, mark_mb: u64, why: &str) -> bool {
    if RAM_LOW.swap(low, Relaxed) == low {
        return false;
    }
    let kept = KEEP_SINCE[0].swap(0, Relaxed);
    let unkept = KEEP_SINCE[1].swap(0, Relaxed);
    let keep_all = crate::pipeline::make::keeps_all_graphics();
    if low {
        tracing::info!(
            available_mb = avail_mb,
            mark_mb,
            keep_graphics_pipelines = keep_all,
            kept_since_last_change = kept,
            "cpu-help memory: {why}: available {avail_mb} MB under {mark_mb} MB: pipeline retention PAUSED \
             (LARP_KEEP_GRAPHICS_PIPELINES {}: new graphics pipelines are used and dropped, not kept; the drawn, \
             quad, world-load and ahead keeps too), driver-cache touch stopped; {kept} graphics pipelines kept since \
             the last change",
            if keep_all { "on, paused" } else { "off" }
        );
    } else {
        tracing::info!(
            available_mb = avail_mb,
            mark_mb,
            keep_graphics_pipelines = keep_all,
            made_unkept_while_paused = unkept,
            "cpu-help memory: {why}: available {avail_mb} MB, over {} MB: pipeline retention RESUMED \
             (LARP_KEEP_GRAPHICS_PIPELINES {}), driver-cache touch resumes; {unkept} graphics pipelines made and not \
             kept while paused",
            mark_mb + LOW_HYSTERESIS_MB,
            if keep_all { "on, keeping again" } else { "off" }
        );
    }
    true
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
                // The card decision on a planted same-bytes pair, and on the
                // same pair once a write outside our sends was seen; the
                // observer's marking path on a planted address.
                let d = Some([7u8; 32]);
                let tag = Some(CardTag { digest: d, why: 0 });
                let planted = PLANT_RAW;
                watch(planted);
                wrote(planted, false);
                let seen = sticky(planted);
                let same = send_verdict(card_mode(), tag, false, true, d);
                let written = send_verdict(card_mode(), tag, seen, true, d);
                candidate(CARD, 2);
                for v in [same, written] {
                    outcome(CARD, if let CardVerdict::Upload(s) = v { s } else { C_SKIPPED }, 1);
                }
                tracing::info!(
                    same_bytes = ?same,
                    after_a_write = ?written,
                    planted_write_seen = seen,
                    "cpu-help plant: card decisions on a planted same-bytes pair (must be Skip with LARP_CPU_HELP_CARD=1, \
                     Upload(2) with count) and on the same pair after a planted write outside our sends (must be \
                     Upload(5)); the planted write must be seen"
                );
                // An item that overruns the budget: the overrun line must name it.
                timed(PIPELINES, || std::thread::sleep(Duration::from_micros(budget_us() + 2000)));
                // The adaptive budget's decisions on planted epochs, and a
                // planted rise at the next live probe (it must back off).
                let planted_ok = auto_plant();
                if switches().auto {
                    PLANT_RISE.store(true, Relaxed);
                }
                tracing::info!(
                    raised_then_backed_off = planted_ok,
                    live = switches().auto,
                    "cpu-help plant: the auto budget on planted epochs raised and then backed off at a 25% rise (must be \
                     true); with LARP_CPU_HELP_MS=auto the next live probe reads 25% higher and must back off"
                );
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
                // The KEEP pause on a planted low reading: a new graphics
                // pipeline must not be kept now (with the keep switch on).
                let s = switches();
                let avail = available_mb().unwrap_or(0);
                set_low(true, avail, s.mem_low_mb, "planted low reading (LARP_CPU_HELP_PLANT)");
                let kept = crate::pipeline::make::graphics_kept_now();
                tracing::info!(
                    keep_graphics_pipelines = crate::pipeline::make::keeps_all_graphics(),
                    kept_now = kept,
                    "cpu-help plant: under the planted low reading a new graphics pipeline is {} (must be 'not kept' \
                     with LARP_KEEP_GRAPHICS_PIPELINES=1)",
                    if kept { "KEPT" } else { "not kept" }
                );
            }
            2 if since >= Duration::from_secs(22) => {
                self.stage = 3;
                // The planted reading ends (a real low reading sets it again
                // at the memory class's next look).
                let s = switches();
                set_low(false, available_mb().unwrap_or(0), s.mem_low_mb, "planted low reading over");
                tracing::info!(
                    kept_now = crate::pipeline::make::graphics_kept_now(),
                    "cpu-help plant: the planted low reading is over: retention resumes unless memory is really low"
                );
            }
            3 if since >= Duration::from_secs(60) => {
                self.stage = 4;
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
/// The address the card plant marks written: no resource is there (kernel
/// addresses are not handed to us).
const PLANT_RAW: usize = 0xffff_8000_0000_1000;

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
        assert_eq!(s.card, CardMode::Skip, "the measured arm leaves copies out");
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

    fn tag(d: Option<[u8; 32]>) -> Option<CardTag> {
        Some(CardTag { digest: d, why: 0 })
    }

    #[test]
    fn a_card_copy_is_left_out_only_for_the_same_bytes_into_a_texture_only_our_sends_write() {
        let (a, b) = (Some([1u8; 32]), Some([2u8; 32]));
        assert_eq!(send_verdict(CardMode::Skip, tag(a), false, true, a), CardVerdict::Skip);
        assert_eq!(send_verdict(CardMode::Count, tag(a), false, true, a), CardVerdict::Upload(C_COUNT));
        assert_eq!(send_verdict(CardMode::Skip, tag(a), false, true, None), CardVerdict::Upload(C_FIRST));
        assert_eq!(send_verdict(CardMode::Skip, tag(a), false, true, b), CardVerdict::Upload(C_CHANGED));
        // Must fail: a texture written outside our sends, an observer not
        // trusted yet, an upload with no digest, are never left out.
        assert_ne!(send_verdict(CardMode::Skip, tag(a), true, true, a), CardVerdict::Skip);
        assert_ne!(send_verdict(CardMode::Skip, tag(a), false, false, a), CardVerdict::Skip);
        for why in [C_CARD_WROTE, C_WRITABLE, C_NOT_COMMITTED, C_BUDGET, C_LARGE] {
            let t = Some(CardTag { digest: None, why });
            assert_eq!(send_verdict(CardMode::Skip, t, false, true, a), CardVerdict::Upload(why));
        }
        assert_eq!(send_verdict(CardMode::Skip, None, false, true, a), CardVerdict::Upload(C_FIRST));
    }

    #[test]
    fn a_send_follows_what_each_texture_holds_through_its_own_uploads() {
        let (a, b) = (Some([1u8; 32]), Some([2u8; 32]));
        let none = std::collections::BTreeSet::new();
        // Texture 1 holds a: a (left out), b (copied), b (left out), a (copied).
        let items = [(1, tag(a)), (1, tag(b)), (1, tag(b)), (1, tag(a)), (2, tag(a))];
        let slots = decide(CardMode::Skip, true, &items, &none, |i| if items[i].0 == 1 { a } else { None });
        assert_eq!(slots, vec![C_SKIPPED, C_CHANGED, C_SKIPPED, C_CHANGED, C_FIRST]);
        // An upload with no digest leaves its texture's contents unknown.
        let items = [(1, Some(CardTag { digest: None, why: C_LARGE })), (1, tag(a))];
        assert_eq!(decide(CardMode::Skip, true, &items, &none, |_| a), vec![C_LARGE, C_FIRST]);
        // Must fail: texture 1 written outside our sends: nothing left out.
        let sticky: std::collections::BTreeSet<usize> = [1].into_iter().collect();
        let items = [(1, tag(a)), (1, tag(a))];
        assert!(decide(CardMode::Skip, true, &items, &sticky, |_| a).iter().all(|&s| s != C_SKIPPED));
    }

    #[test]
    fn a_write_seen_before_the_submission_brings_the_left_out_copy_back() {
        let skip = [true, false, true];
        let raws = [10, 11, 12];
        let none = std::collections::BTreeSet::new();
        assert!(redo(&skip, &raws, false, &none).is_empty());
        let written: std::collections::BTreeSet<usize> = [12].into_iter().collect();
        assert_eq!(redo(&skip, &raws, false, &written), vec![2]);
        // Must fail: the hook missed one of the send's copies: every left-out
        // copy is recorded after all.
        assert_eq!(redo(&skip, &raws, true, &none), vec![0, 2]);
    }

    #[test]
    fn the_observer_makes_a_watched_texture_written_outside_our_sends_sticky_and_not_ours() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let raw = 0x7ff1_2345_6000usize;
        watch(raw);
        assert!(watched(raw));
        let ours = OURS_SEEN.load(Relaxed);
        IN_SEND.with(|c| c.set(true));
        wrote(raw, true);
        IN_SEND.with(|c| c.set(false));
        assert_eq!(OURS_SEEN.load(Relaxed) - ours, 1, "our send's copy passed the hook");
        assert!(!sticky(raw), "our own send does not make it sticky");
        // Must fail: a write outside our sends makes it sticky.
        wrote(raw, false);
        assert!(sticky(raw));
        // A texture not watched is only counted.
        let mut other = raw + 0x1000;
        while watched(other) {
            other += 0x1000;
        }
        let writes = OTHER_WRITES.load(Relaxed);
        wrote(other, false);
        assert!(!sticky(other) && OTHER_WRITES.load(Relaxed) > writes);
    }

    #[test]
    fn keep_graphics_is_paused_under_a_planted_low_reading_and_resumes_over_the_clear_mark() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        set_low(false, 0, 0, "test");
        assert!(!keep_paused());
        assert!(crate::pipeline::make::always_keep(false, true, keep_paused()));
        // A planted low reading, through the memory class's decision.
        assert_eq!(look(1000, 4096, None), Look::Relieve);
        assert!(set_low(true, 1000, 4096, "test"));
        assert!(keep_paused());
        // Must fail if the pause is not honoured: a graphics pipeline made now is not kept.
        assert!(!crate::pipeline::make::always_keep(false, true, keep_paused()));
        assert!(crate::pipeline::make::always_keep(true, true, keep_paused()), "compute stays kept");
        // Between the mark and the clear mark: still paused.
        assert_eq!(look(4500, 4096, None), Look::Fine { clear: false });
        assert!(keep_paused());
        let before = totals(KEEP);
        keep_noted(true);
        keep_noted(false);
        let after = totals(KEEP);
        assert_eq!(delta(&after, &before)[..3], [2, 1, 1]);
        check_accounted(&delta(&after, &before));
        // Over the clear mark: resumed.
        assert_eq!(look(5200, 4096, None), Look::Fine { clear: true });
        assert!(set_low(false, 5200, 4096, "test"));
        assert!(!keep_paused());
        assert!(crate::pipeline::make::always_keep(false, true, keep_paused()));
        // The keep switch off is never kept, paused or not.
        assert!(!crate::pipeline::make::always_keep(false, false, false));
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
    fn items_still_queued_count_in_the_window_not_in_the_run_totals() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let before = totals(STREAM);
        let window_before = take(&WINDOW, false)[STREAM];
        // The same 3 items wait through 5 windows.
        for _ in 0..5 {
            still_queued(STREAM, 4, 3);
        }
        assert_eq!(totals(STREAM), before, "the run's totals do not grow with a waiting item");
        assert_eq!(QUEUED_NOW[STREAM].load(Relaxed), 3);
        // Must fail: the window's line does count them (its own figure).
        let window_after = take(&WINDOW, false)[STREAM];
        assert_eq!(window_after[4] - window_before[4], 15);
        check_accounted(&delta(&window_after, &window_before));
        still_queued(STREAM, 4, 0);
        assert_eq!(QUEUED_NOW[STREAM].load(Relaxed), 0);
    }

    /// On the rig's card: the driver gives each list type its own method
    /// table (run d2-on 12-11: "a host list with another method table" 2.6 s
    /// in, so no copy was ever left out). Every table is hooked and a write
    /// on each list passes its hook. Must fail on the one-table observer: the
    /// second table's write is not seen.
    #[test]
    fn the_observer_hooks_every_list_types_table_and_sees_a_write_on_each() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::core::Interface;
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        set_switches_for_test(Some(on_switches(8)));
        assert_ne!(card_mode(), CardMode::Off, "the card class is on with the master");
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation on the default adapter.
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.expect("D3D12CreateDevice (the rig's card)");
        let device = device.expect("device");
        let buffer = || -> ID3D12Resource {
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: 65_536,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            };
            let mut made: Option<ID3D12Resource> = None;
            // SAFETY: plain object creation.
            unsafe {
                device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made)
            }
            .expect("CreateCommittedResource");
            made.expect("buffer")
        };
        let (from, to) = (buffer(), buffer());
        let mut tables = Vec::new();
        for (kind, one) in [(D3D12_COMMAND_LIST_TYPE_DIRECT, false), (D3D12_COMMAND_LIST_TYPE_COPY, false), (D3D12_COMMAND_LIST_TYPE_DIRECT, true)] {
            // SAFETY: plain object creation and recording (never executed).
            unsafe {
                let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).expect("allocator");
                let list: ID3D12GraphicsCommandList = if one {
                    let l: ID3D12GraphicsCommandList =
                        device.cast::<ID3D12Device4>().expect("Device4").CreateCommandList1(0, kind, D3D12_COMMAND_LIST_FLAG_NONE).expect("list1");
                    l.Reset(&allocator, None).expect("reset");
                    l
                } else {
                    device.CreateCommandList(0, kind, &allocator, None).expect("list")
                };
                seal_list(&list);
                let table = *(list.as_raw() as *const usize);
                assert!(seal_slot(table).is_some(), "list type {kind:?} (CreateCommandList1 {one}): its table {table:#x} is hooked");
                let before = OTHER_WRITES.load(Relaxed);
                list.CopyResource(&to, &from);
                assert_eq!(OTHER_WRITES.load(Relaxed) - before, 1, "list type {kind:?}: its copy passed the hook");
                list.Close().expect("close");
                tables.push(table);
            }
        }
        assert!(!SEAL_FAILED.load(Relaxed), "every table was hooked");
        eprintln!(
            "cpu-help card test: method tables direct {:#x}, copy {:#x}, direct (CreateCommandList1) {:#x}: {}",
            tables[0],
            tables[1],
            tables[2],
            if tables[0] == tables[1] { "ONE table for both types on this driver (the two-table case NOT OBSERVED here)" } else { "two tables" }
        );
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
    fn the_adaptive_budget_rises_while_no_worse_and_backs_off_at_a_planted_rise() {
        let s = switches_from(env(&[("LARP_CPU_HELP", "1"), ("LARP_CPU_HELP_MS", "auto"), ("LARP_CPU_HELP_MS_MAX", "3")]));
        assert!(s.auto && s.max_us == 3000 && s.budget_us == AUTO_START_US);
        assert!(!switches_from(env(&[("LARP_CPU_HELP", "1"), ("LARP_CPU_HELP_MS", "5")])).auto, "fixed stays fixed");
        let at = |ms: f64, hitches: u64, idle: f64| Sample { frames: 100, mean_ms: ms, hitches, others_ms: 10.0, idle_cores: idle };
        let mut a = Auto::new(3000);
        assert_eq!(a.epoch(at(25.0, 0, 8.0)), None, "the first epoch settles");
        assert_eq!(a.epoch(at(25.0, 0, 8.0)), None, "the reference");
        let c = a.epoch(at(25.0, 0, 8.0)).expect("raised");
        assert_eq!((c.from_us, c.to_us), (1000, 2000));
        assert_eq!(a.epoch(at(25.0, 0, 8.0)), None, "settles at the probe");
        let c = a.epoch(at(25.1, 0, 8.0)).expect("no worse: raised again");
        assert_eq!((c.from_us, c.to_us), (2000, 3000));
        assert_eq!(a.epoch(at(25.0, 0, 8.0)), None);
        // At the ceiling: stays.
        assert_eq!(a.epoch(at(25.0, 0, 8.0)), None);
        assert_eq!(a.budget_us, 3000);
        // Must fail: a planted frame-time rise at a probe backs off at once.
        let mut b = Auto::new(8000);
        for _ in 0..2 {
            b.epoch(at(25.0, 0, 8.0));
        }
        assert!(b.epoch(at(25.0, 0, 8.0)).is_some_and(|c| c.to_us == 2000));
        b.epoch(at(25.0, 0, 8.0));
        let c = b.epoch(at(25.0 * 1.25, 0, 8.0)).expect("backed off");
        assert!(c.to_us < c.from_us && c.to_us == 0, "{c:?}");
        assert_eq!(b.hold, AUTO_HOLD);
        // Hitches, or no spare processor left, back off too.
        for (s, what) in [(at(25.0, 5, 8.0), "hitches"), (at(25.0, 0, 0.4), "processor")] {
            let mut c = Auto::new(8000);
            for _ in 0..2 {
                c.epoch(at(25.0, 0, 8.0));
            }
            c.epoch(at(25.0, 0, 8.0));
            c.epoch(at(25.0, 0, 8.0));
            let ch = c.epoch(s).expect(what);
            assert!(ch.to_us < ch.from_us && ch.why.contains(if what == "hitches" { "hitches" } else { "processor" }));
        }
        // Must not back off: the other threads' processor time rising with
        // the scene (run d2-on: 289 -> 371 ms a frame) while processors stay
        // spare; one hitch in an epoch; spare processors falling but still
        // above the floor.
        for (s, what) in [
            (Sample { frames: 100, mean_ms: 25.0, hitches: 0, others_ms: 13.0, idle_cores: 8.0 }, "others up"),
            (at(25.0, 1, 8.0), "one hitch"),
            (at(25.0, 0, 2.0), "fewer spare, above the floor"),
        ] {
            let mut c = Auto::new(8000);
            for _ in 0..4 {
                c.epoch(at(25.0, 0, 8.0));
            }
            let ch = c.epoch(s).expect(what);
            assert!(ch.to_us > ch.from_us, "{what}: {ch:?}");
        }
        // Too few frames (a menu, a load) are not judged.
        let mut d = Auto::new(8000);
        assert_eq!(d.epoch(Sample { frames: 5, mean_ms: 400.0, hitches: 5, others_ms: 1.0, idle_cores: 0.0 }), None);
        assert!(auto_plant(), "the shipping plant's run of epochs");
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
