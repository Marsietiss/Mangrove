//! What ran out when an allocation of the PC's memory shared with the card
//! fails: one structured record per failure with the stage that failed, the
//! real HRESULT (or "none: refused by us" when our own gate or backoff said
//! no, which must never read as a driver failure), and a fresh snapshot of
//! the PC, the process, the system's video memory counts, what we hold, and
//! the pipelines being made. Diagnostics only: nothing here changes what is
//! allocated, trimmed or retried, and nothing here runs on the normal path
//! (only after a failure; the snapshot never waits on a lock).
//!
//! Grep the log for `allocation failed #` (one full record), `allocation
//! failures continue` (the rate-limited summary) and `state at failure` (a
//! command list that did not close, or a removed device).
//!
//! Built with and without the `diagnostics` feature.
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(test)]
const MIB: u64 = 1 << 20;

/// The log target of the memory lines, so a log that shows only that target has these too.
const TARGET: &str = "victory_gpu::host";

/// Full records for this many failures, then one summary at most every [`SUMMARY_MS`].
pub(crate) const FULL_MAX: u32 = 4;
pub(crate) const SUMMARY_MS: u64 = 5000;

/// Where an allocation stopped.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Stage {
    /// Our own backoff turned the request away; the driver was not asked.
    RefusedBackoff,
    /// Our own `VICTORY_SHARED_BUDGET_MB` cap (hard) turned the request away; the driver was not asked.
    RefusedCap,
    /// `CreateCommittedResource` failed.
    Create,
    /// It said yes but gave no object.
    CreateNoObject,
    /// `MakeResident` failed.
    MakeResident,
    /// The wait for the new memory to be mapped failed.
    MappedWait,
    /// `Map` failed.
    Map,
}

pub(crate) const STAGES: [Stage; 7] = [
    Stage::RefusedBackoff,
    Stage::RefusedCap,
    Stage::Create,
    Stage::CreateNoObject,
    Stage::MakeResident,
    Stage::MappedWait,
    Stage::Map,
];

impl Stage {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Stage::RefusedBackoff => "refused-by-our-backoff",
            Stage::RefusedCap => "refused-by-our-budget-cap",
            Stage::Create => "CreateCommittedResource",
            Stage::CreateNoObject => "CreateCommittedResource-returned-no-object",
            Stage::MakeResident => "MakeResident",
            Stage::MappedWait => "mapped-wait",
            Stage::Map => "Map",
        }
    }

    /// Whether our own code turned the request away (the driver was not asked).
    pub(crate) fn ours(self) -> bool {
        matches!(self, Stage::RefusedBackoff | Stage::RefusedCap)
    }

    fn index(self) -> usize {
        STAGES.iter().position(|s| *s == self).unwrap_or(0)
    }
}

/// A stage and its HRESULT; `None` when no driver call failed (we refused).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Staged {
    pub(crate) stage: Stage,
    pub(crate) hr: Option<i32>,
}

impl Staged {
    pub(crate) fn ours(stage: Stage) -> Self {
        Self { stage, hr: None }
    }

    pub(crate) fn driver(stage: Stage, error: &windows::core::Error) -> Self {
        Self { stage, hr: Some(error.code().0) }
    }

    /// The error as the driver gave it (for the plain warning lines).
    pub(crate) fn error(self) -> windows::core::Error {
        match self.hr {
            Some(h) => windows::core::Error::from(windows::core::HRESULT(h)),
            None => windows::core::Error::empty(),
        }
    }

    /// Whether the driver or system said out of memory.
    pub(crate) fn is_oom(self) -> bool {
        self.hr == Some(E_OUTOFMEMORY)
    }

    /// "none: refused by us" or the HRESULT as the driver gave it.
    pub(crate) fn hresult_text(self) -> String {
        match self.hr {
            _ if self.stage.ours() => "none: refused by us".to_string(),
            Some(h) => hresult_text(h),
            None => "none: no error code".to_string(),
        }
    }
}

pub(crate) const E_OUTOFMEMORY: i32 = 0x8007000Eu32 as i32;

/// "0x8007000E (E_OUTOFMEMORY)" with a name for the ones we know.
pub(crate) fn hresult_text(h: i32) -> String {
    let name = match h as u32 {
        0x8007000E => " (E_OUTOFMEMORY)",
        0x80004005 => " (E_FAIL)",
        0x80070057 => " (E_INVALIDARG)",
        0x887A0005 => " (DXGI_ERROR_DEVICE_REMOVED)",
        0x887A0006 => " (DXGI_ERROR_DEVICE_HUNG)",
        0x887A0007 => " (DXGI_ERROR_DEVICE_RESET)",
        0x887A0020 => " (DXGI_ERROR_DRIVER_INTERNAL_ERROR)",
        _ => "",
    };
    format!("0x{:08X}{}", h as u32, name)
}

/// The fatal message when a host command list does not close, by what the
/// code says: out of memory is the driver's memory running out while the list
/// was recorded, not an invalid command (a 16 GB PC's log said "invalid" for
/// 0x8007000E).
pub(crate) fn close_failed_text(h: i32) -> String {
    let why = match h as u32 {
        0x8007000E => "the driver ran out of memory while it was recorded (the PC's memory shared with the card, or the card's own); \
                       not an invalid command",
        0x80070057 => "a command recorded into it was invalid",
        0x887A0005..=0x887A0007 => "the device was lost",
        _ => "the driver refused it",
    };
    format!("a host command list did not close ({}): {why}", hresult_text(h))
}

/// What `GetDeviceRemovedReason` said, where it applies.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Removed {
    /// Not asked: our own refusal, or no device.
    NotAsked,
    Alive,
    Gone(i32),
}

impl Removed {
    fn text(self) -> String {
        match self {
            Removed::NotAsked => "n/a".to_string(),
            Removed::Alive => "no (device alive)".to_string(),
            Removed::Gone(h) => format!("YES {}", hresult_text(h)),
        }
    }
}

/// How the retry after the trims went.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Retry {
    /// No trim or retry ran (our backoff, or an error that is not out-of-memory).
    NotTried,
    Ok { tries: u32 },
    Failed { tries: u32, last: Staged },
}

/// The bytes each trim step gave back, in [`crate::shared::ORDER`].
pub(crate) const STEP_NAMES: [&str; 4] = ["title stock", "upload pool", "scratch spare", "windows"];

/// Everything we can read about memory at the moment, each `None` where its
/// call failed or could not be made safely (printed as "unknown", never 0).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) phys_total: Option<u64>,
    pub(crate) phys_free: Option<u64>,
    pub(crate) load: Option<u32>,
    pub(crate) commit_limit: Option<u64>,
    pub(crate) commit_free: Option<u64>,
    pub(crate) private: Option<u64>,
    pub(crate) working: Option<u64>,
    /// [budget, in use] of the card's own memory and of the PC's shared with it (as the system counts them).
    pub(crate) local: Option<[u64; 2]>,
    pub(crate) nonlocal: Option<[u64; 2]>,
    /// `VICTORY_SHARED_BUDGET_MB`, if set.
    pub(crate) cap: Option<u64>,
    pub(crate) windows: Option<(u64, u64)>,
    /// The CPU's sides of title buffers' copies that have a card side
    /// (`crate::shadow::card_cpu_side_bytes`), in the shared memory.
    pub(crate) card_cpu: Option<u64>,
    pub(crate) stock: Option<u64>,
    pub(crate) scratch: Option<u64>,
    pub(crate) spare: Option<u64>,
    pub(crate) staging: Option<u64>,
    pub(crate) pools: Option<u64>,
    pub(crate) compiling: Option<u64>,
    pub(crate) queued: Option<u64>,
    /// Host copies of textures the title fills (alive, bytes).
    pub(crate) textures: Option<(u64, u64)>,
    /// `VICTORY_LOW_RAM`: (on, shedding now, free RAM as it sees it,
    /// [`crate::residency::LOW_RAM_COUNTS`]).
    pub(crate) low: Option<(bool, bool, u64, [u64; crate::residency::LOW_RAM_N])>,
    /// Whether the card offers GPU upload heaps (`crate::host::upload_heaps`).
    pub(crate) upload_heaps: Option<bool>,
}

fn mb(v: Option<u64>) -> String {
    v.map_or_else(|| "unknown".to_string(), |v| (v >> 20).to_string())
}

fn mb_pair(v: Option<[u64; 2]>) -> String {
    v.map_or_else(
        || "unknown".to_string(),
        |[budget, used]| format!("{} in use of {} budget, {} left", used >> 20, budget >> 20, budget.saturating_sub(used) >> 20),
    )
}

fn count(v: Option<u64>) -> String {
    v.map_or_else(|| "unknown".to_string(), |v| v.to_string())
}

impl Snapshot {
    /// What the shared memory holds that is not one of the named parts; `None` if any part is unknown.
    pub(crate) fn other(&self) -> Option<u64> {
        let used = self.nonlocal?[1];
        let named = self.windows?.1 + self.card_cpu? + self.stock? + self.scratch? + self.staging? + self.pools?;
        Some(used.saturating_sub(named))
    }

    pub(crate) fn text(&self) -> String {
        let commit_used = match (self.commit_limit, self.commit_free) {
            (Some(l), Some(f)) => Some(l.saturating_sub(f)),
            _ => None,
        };
        format!(
            "RAM {} MB total, {} MB free, load {}%; commit {} MB used of {} MB limit ({} MB left); process private {} MB, working set {} MB; \
             DXGI local (card) {}; DXGI non-local (shared) {}{}; shared parts: windows {} MB ({} alive), CPU sides of card copies {} MB, title stock {} MB, list scratch {} MB ({} spare), staging {} MB, upload pools {} MB, other {} MB; \
             pipelines {} compiling now, {} queued; host texture copies {} MB ({} alive); low RAM: {}; GPU upload heaps {}",
            mb(self.phys_total),
            mb(self.phys_free),
            self.load.map_or_else(|| "unknown".to_string(), |l| l.to_string()),
            mb(commit_used),
            mb(self.commit_limit),
            mb(self.commit_free),
            mb(self.private),
            mb(self.working),
            mb_pair(self.local),
            mb_pair(self.nonlocal),
            match self.cap {
                Some(c) => format!(" (capped by VICTORY_SHARED_BUDGET_MB={})", c >> 20),
                None => String::new(),
            },
            mb(self.windows.map(|w| w.1)),
            count(self.windows.map(|w| w.0)),
            mb(self.card_cpu),
            mb(self.stock),
            mb(self.scratch),
            mb(self.spare),
            mb(self.staging),
            mb(self.pools),
            mb(self.other()),
            count(self.compiling),
            count(self.queued),
            mb(self.textures.map(|t| t.1)),
            count(self.textures.map(|t| t.0)),
            match self.low {
                None => "unknown".to_string(),
                Some((on, shedding, free, c)) => format!(
                    "{}, {} MB free as it sees it, {}",
                    match (on, shedding) {
                        (false, _) => "off (VICTORY_LOW_RAM)",
                        (true, false) => "on, not shedding",
                        (true, true) => "on, SHEDDING",
                    },
                    free >> 20,
                    crate::residency::counts_text(&c)
                ),
            },
            crate::host::upload_heaps_text(self.upload_heaps),
        )
    }
}

/// One failure, ready to print.
pub(crate) struct Record {
    pub(crate) n: u64,
    pub(crate) what: &'static str,
    pub(crate) heap: &'static str,
    pub(crate) size: u64,
    pub(crate) frame: u64,
    pub(crate) first: Staged,
    pub(crate) removed: Removed,
    /// Bytes each trim step gave back (all steps summed over every try), if trims ran.
    pub(crate) trimmed: Option<[u64; 4]>,
    pub(crate) retry: Retry,
    pub(crate) before: Snapshot,
    pub(crate) after: Option<Snapshot>,
}

pub(crate) fn format_record(r: &Record) -> String {
    let who = if r.first.stage.ours() { "OUR OWN REFUSAL, the driver was not asked" } else { "the system/driver said no" };
    let trimmed = match r.trimmed {
        Some(t) => format!(
            "trimmed (MB) {} {}, {} {}, {} {}, {} {}; {} MB in all",
            STEP_NAMES[0],
            t[0] >> 20,
            STEP_NAMES[1],
            t[1] >> 20,
            STEP_NAMES[2],
            t[2] >> 20,
            STEP_NAMES[3],
            t[3] >> 20,
            t.iter().fold(0u64, |a, b| a.saturating_add(*b)) >> 20
        ),
        None => "no trim ran".to_string(),
    };
    let retry = match r.retry {
        Retry::NotTried => "not tried".to_string(),
        Retry::Ok { tries } => format!("ok after {tries} tries"),
        Retry::Failed { tries, last } => format!(
            "FAILED after {tries} tries, last: stage {}, hresult {}",
            last.stage.name(),
            last.hresult_text()
        ),
    };
    let mut s = format!(
        "allocation failed #{}: {} ({}) of {} bytes ({} MB), heap {}, frame {}; first try: stage {}, hresult {}; device removed: {}; {}; retry: {}; snapshot before trimming: {}",
        r.n,
        r.what,
        who,
        r.size,
        r.size >> 20,
        r.heap,
        r.frame,
        r.first.stage.name(),
        r.first.hresult_text(),
        r.removed.text(),
        trimmed,
        retry,
        r.before.text(),
    );
    if let Some(a) = &r.after {
        s.push_str("; snapshot after the failed retry: ");
        s.push_str(&a.text());
    }
    s
}

/// What the limiter says to do with a failure.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Decision {
    /// Print the full record, number `n`.
    Full(u64),
    /// Print one summary: failures since the last report, in all, and by stage.
    Summary { since: u64, total: u64, by_stage: [u64; 7] },
    Quiet,
}

/// The first [`FULL_MAX`] failures get a full record; then at most one
/// summary every [`SUMMARY_MS`].
#[derive(Debug)]
pub(crate) struct Limiter {
    total: u64,
    full: u32,
    quiet: u64,
    by_stage: [u64; 7],
    last_summary: u64,
}

impl Limiter {
    pub(crate) const fn new() -> Self {
        Self { total: 0, full: 0, quiet: 0, by_stage: [0; 7], last_summary: 0 }
    }

    pub(crate) fn decide(&mut self, now_ms: u64, stage: Stage) -> Decision {
        self.total += 1;
        if self.full < FULL_MAX {
            self.full += 1;
            if self.full == FULL_MAX {
                self.last_summary = now_ms;
            }
            return Decision::Full(self.total);
        }
        self.quiet += 1;
        self.by_stage[stage.index()] += 1;
        if now_ms >= self.last_summary.saturating_add(SUMMARY_MS) {
            let d = Decision::Summary { since: self.quiet, total: self.total, by_stage: self.by_stage };
            self.quiet = 0;
            self.by_stage = [0; 7];
            self.last_summary = now_ms;
            return d;
        }
        Decision::Quiet
    }
}

pub(crate) fn format_summary(ours: bool, since: u64, total: u64, by_stage: &[u64; 7]) -> String {
    let parts: Vec<String> = STAGES
        .iter()
        .zip(by_stage.iter())
        .filter(|(_, n)| **n > 0)
        .map(|(s, n)| format!("{} {}", s.name(), n))
        .collect();
    format!(
        "allocation failures continue ({}): {} more since the last report, {} in all; by stage: {}",
        if ours { "our own refusals" } else { "the system/driver said no" },
        since,
        total,
        if parts.is_empty() { "none".to_string() } else { parts.join(", ") }
    )
}

// Two limiters: our own refusals must not use up the full records of the driver's failures.
static DRIVER: Mutex<Limiter> = Mutex::new(Limiter::new());
static OURS: Mutex<Limiter> = Mutex::new(Limiter::new());

/// The limiter's answer for a failure at `stage`; if the limiter is busy, quiet.
pub(crate) fn decide(stage: Stage) -> Decision {
    let limiter = if stage.ours() { &OURS } else { &DRIVER };
    let now = crate::host::coarse_ms().max(1);
    match limiter.try_lock() {
        Ok(mut l) => l.decide(now, stage),
        Err(_) => Decision::Quiet,
    }
}

/// Logs the summary if that is what the limiter said; returns whether a full record is due (its number).
pub(crate) fn gate(stage: Stage) -> Option<u64> {
    match decide(stage) {
        Decision::Full(n) => Some(n),
        Decision::Summary { since, total, by_stage } => {
            tracing::warn!(target: TARGET, "{}", format_summary(stage.ours(), since, total, &by_stage));
            None
        }
        Decision::Quiet => None,
    }
}

/// A failure being followed through its trims and retry.
pub(crate) struct Pending {
    pub(crate) n: u64,
    pub(crate) what: &'static str,
    pub(crate) heap: &'static str,
    pub(crate) size: u64,
    pub(crate) frame: u64,
    pub(crate) first: Staged,
    pub(crate) removed: Removed,
    pub(crate) before: Snapshot,
}

impl Pending {
    pub(crate) fn into_record(self, trimmed: Option<[u64; 4]>, retry: Retry, after: Option<Snapshot>) -> Record {
        Record {
            n: self.n,
            what: self.what,
            heap: self.heap,
            size: self.size,
            frame: self.frame,
            first: self.first,
            removed: self.removed,
            trimmed,
            retry,
            before: self.before,
            after,
        }
    }
}

pub(crate) fn emit(r: &Record) {
    tracing::warn!(target: TARGET, "{}", format_record(r));
}

/// The two states that get one snapshot each, whatever else was logged.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum StateKind {
    CloseFailed,
    DeviceRemoved,
    /// A state prelude could not be made or recorded (retried, then dropped).
    PreludeFailed,
}

impl StateKind {
    fn name(self) -> &'static str {
        match self {
            StateKind::CloseFailed => "a command list did not close",
            StateKind::DeviceRemoved => "the device was removed",
            StateKind::PreludeFailed => "a state prelude could not be made or recorded",
        }
    }
}

static STATE_SEEN: [AtomicBool; 3] = [const { AtomicBool::new(false) }; 3];

/// True the first time for each kind.
pub(crate) fn first_of(kind: StateKind) -> bool {
    !STATE_SEEN[kind as usize].swap(true, Ordering::Relaxed)
}

pub(crate) fn format_state(kind: StateKind, hr: Option<i32>, frame: u64, snap: &Snapshot) -> String {
    format!(
        "state at failure ({}): hresult {}, frame {}; the error itself follows in the failure report; snapshot: {}",
        kind.name(),
        hr.map_or_else(|| "unknown".to_string(), hresult_text),
        frame,
        snap.text()
    )
}

/// Logs the snapshot for `kind` once (the first time only); the caller then reports the original error as before.
pub(crate) fn state(host: &crate::host::Host, kind: StateKind, hr: Option<i32>) {
    if !first_of(kind) {
        return;
    }
    let snap = take(Some(host));
    tracing::error!(target: TARGET, "{}", format_state(kind, hr, crate::frame::current(), &snap));
}

/// The numbers the system gives about the PC: (RAM total, free, load, commit limit, commit free).
fn system() -> (Option<u64>, Option<u64>, Option<u32>, Option<u64>, Option<u64>) {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data the call fills in.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a sized structure.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return (None, None, None, None, None);
    }
    (Some(m.ullTotalPhys), Some(m.ullAvailPhys), Some(m.dwMemoryLoad), Some(m.ullTotalPageFile), Some(m.ullAvailPageFile))
}

/// (private bytes, working set) of the process.
fn process() -> (Option<u64>, Option<u64>) {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: our own process and a sized structure.
    if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) } == 0 {
        return (None, None);
    }
    (Some(c.PagefileUsage as u64), Some(c.WorkingSetSize as u64))
}

/// A fresh look now. Never waits on a lock (a failure can come while the
/// thread holds the very table it would read) and allocates only a few small strings.
pub(crate) fn take(host: Option<&crate::host::Host>) -> Snapshot {
    let (phys_total, phys_free, load, commit_limit, commit_free) = system();
    let (private, working) = process();
    let (compiling, queued) = crate::pipeline::counts();
    let mut s = Snapshot {
        phys_total,
        phys_free,
        load,
        commit_limit,
        commit_free,
        private,
        working,
        cap: crate::shared::cap(),
        windows: crate::shadow::windows_try(),
        card_cpu: Some(crate::shadow::card_cpu_side_bytes()),
        scratch: Some(crate::host::ALIVE[2].load(Ordering::Relaxed)),
        spare: Some(crate::host::ALIVE[4].load(Ordering::Relaxed)),
        staging: Some(crate::texture::live_staging_bytes()),
        pools: crate::host::upload_pool_try(),
        compiling: Some(compiling),
        queued: Some(queued),
        textures: Some((
            crate::resource::KINDS[0].load(Ordering::Relaxed),
            crate::resource::KINDS[1].load(Ordering::Relaxed),
        )),
        low: Some((
            crate::residency::low_ram_on(),
            crate::residency::shedding(),
            crate::residency::memory_status().map_or(0, |m| m.ullAvailPhys),
            crate::residency::low_ram_counts(),
        )),
        upload_heaps: crate::host::upload_heaps(),
        ..Snapshot::default()
    };
    if let Some(h) = host {
        let [local, nonlocal] = h.video_memory_raw();
        s.local = local;
        s.nonlocal = nonlocal;
        s.stock = Some(h.title_stock_bytes());
    }
    s
}

/// ", commit {used} of {limit} MB, pipelines {n} compiling / {m} queued", appended to the
/// memory line after everything it had; "unknown" where a call failed.
#[cfg(feature = "diagnostics")]
pub(crate) fn brief_tail() -> String {
    let (_, _, _, limit, free) = system();
    let (compiling, queued) = crate::pipeline::counts();
    format!("; commit {}", commit_text(limit, free)) + &format!(", pipelines {compiling} compiling / {queued} queued")
}

#[cfg(any(test, feature = "diagnostics"))]
pub(crate) fn commit_text(limit: Option<u64>, free: Option<u64>) -> String {
    let used = match (limit, free) {
        (Some(l), Some(f)) => Some(l.saturating_sub(f)),
        _ => None,
    };
    format!("{} of {} MB", mb(used), mb(limit))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec() -> Record {
        Record {
            n: 1,
            what: "shared buffer",
            heap: "custom L0 write-back",
            size: 4 * MIB,
            frame: 77,
            first: Staged { stage: Stage::MakeResident, hr: Some(E_OUTOFMEMORY) },
            removed: Removed::Alive,
            trimmed: Some([0, 2 * MIB, 0, 8 * MIB]),
            retry: Retry::Failed { tries: 9, last: Staged { stage: Stage::Create, hr: Some(E_OUTOFMEMORY) } },
            before: Snapshot::default(),
            after: Some(Snapshot::default()),
        }
    }

    #[test]
    fn hresults_read_as_hex_with_names() {
        assert_eq!(hresult_text(E_OUTOFMEMORY), "0x8007000E (E_OUTOFMEMORY)");
        assert_eq!(hresult_text(0x887A0005u32 as i32), "0x887A0005 (DXGI_ERROR_DEVICE_REMOVED)");
        assert_eq!(hresult_text(0x12345678), "0x12345678");
    }

    #[test]
    fn a_list_that_did_not_close_is_named_by_its_code() {
        let oom = close_failed_text(E_OUTOFMEMORY);
        assert!(oom.starts_with("a host command list did not close (0x8007000E (E_OUTOFMEMORY)): the driver ran out of memory"), "{oom}");
        assert!(!oom.contains("was invalid"), "{oom}");
        assert!(close_failed_text(0x80070057u32 as i32).ends_with("a command recorded into it was invalid"));
        assert!(close_failed_text(0x887A0005u32 as i32).ends_with("the device was lost"));
        assert!(close_failed_text(0x80004005u32 as i32).ends_with("the driver refused it"));
    }

    #[test]
    fn our_refusals_never_look_like_driver_errors() {
        for stage in [Stage::RefusedBackoff, Stage::RefusedCap] {
            let s = Staged::ours(stage);
            assert!(stage.ours());
            assert_eq!(s.hresult_text(), "none: refused by us");
            assert!(!s.is_oom());
        }
        // Even a stray code on a refusal prints as ours.
        let s = Staged { stage: Stage::RefusedCap, hr: Some(E_OUTOFMEMORY) };
        assert_eq!(s.hresult_text(), "none: refused by us");
        for stage in [Stage::Create, Stage::CreateNoObject, Stage::MakeResident, Stage::MappedWait, Stage::Map] {
            assert!(!stage.ours());
        }
        let d = Staged { stage: Stage::Create, hr: Some(E_OUTOFMEMORY) };
        assert!(d.is_oom());
        assert!(d.hresult_text().contains("E_OUTOFMEMORY"));
        let mut r = rec();
        r.first = Staged::ours(Stage::RefusedBackoff);
        r.removed = Removed::NotAsked;
        r.trimmed = None;
        r.retry = Retry::NotTried;
        let text = format_record(&r);
        assert!(text.contains("OUR OWN REFUSAL, the driver was not asked"));
        assert!(text.contains("hresult none: refused by us"));
        assert!(text.contains("device removed: n/a"));
        assert!(text.contains("no trim ran"));
        assert!(text.contains("retry: not tried"));
        assert!(!text.contains("E_OUTOFMEMORY"));
    }

    #[test]
    fn a_driver_failure_record_has_every_field() {
        let text = format_record(&rec());
        for want in [
            "allocation failed #1:",
            "shared buffer",
            "the system/driver said no",
            "4194304 bytes (4 MB)",
            "heap custom L0 write-back",
            "frame 77",
            "stage MakeResident, hresult 0x8007000E (E_OUTOFMEMORY)",
            "device removed: no (device alive)",
            "title stock 0, upload pool 2, scratch spare 0, windows 8; 10 MB in all",
            "FAILED after 9 tries, last: stage CreateCommittedResource",
            "snapshot before trimming:",
            "snapshot after the failed retry:",
        ] {
            assert!(text.contains(want), "missing {want:?} in {text}");
        }
        let mut r = rec();
        r.after = None;
        r.retry = Retry::Ok { tries: 1 };
        r.removed = Removed::Gone(0x887A0005u32 as i32);
        let text = format_record(&r);
        assert!(!text.contains("after the failed retry"));
        assert!(text.contains("retry: ok after 1 tries"));
        assert!(text.contains("device removed: YES 0x887A0005"));
    }

    #[test]
    fn failed_calls_print_unknown_never_zero() {
        let text = Snapshot::default().text();
        for want in [
            "RAM unknown MB total, unknown MB free, load unknown%",
            "commit unknown MB used of unknown MB limit (unknown MB left)",
            "process private unknown MB, working set unknown MB",
            "DXGI local (card) unknown",
            "DXGI non-local (shared) unknown",
            "windows unknown MB (unknown alive)",
            "other unknown MB",
            "pipelines unknown compiling now, unknown queued",
        ] {
            assert!(text.contains(want), "missing {want:?} in {text}");
        }
        // A real zero stays a zero.
        let s = Snapshot { phys_free: Some(0), compiling: Some(0), ..Snapshot::default() };
        let text = s.text();
        assert!(text.contains("unknown MB total, 0 MB free"));
        assert!(text.contains("pipelines 0 compiling now, unknown queued"));
        assert_eq!(commit_text(None, Some(5)), "unknown of unknown MB");
        assert_eq!(commit_text(Some(40 * MIB), Some(10 * MIB)), "30 of 40 MB");
    }

    #[test]
    fn snapshot_numbers_and_other() {
        let s = Snapshot {
            phys_total: Some(16 * 1024 * MIB),
            phys_free: Some(386 * MIB),
            load: Some(98),
            commit_limit: Some(60 * 1024 * MIB),
            commit_free: Some(40 * 1024 * MIB),
            private: Some(9000 * MIB),
            working: Some(5900 * MIB),
            local: Some([15000 * MIB, 6000 * MIB]),
            nonlocal: Some([7451 * MIB, 6600 * MIB]),
            cap: Some(7451 * MIB),
            windows: Some((585, 2464 * MIB)),
            card_cpu: Some(990 * MIB),
            stock: Some(0),
            scratch: Some(100 * MIB),
            spare: Some(0),
            staging: Some(36 * MIB),
            pools: Some(0),
            compiling: Some(8),
            queued: Some(736),
            textures: Some((22329, 1841 * MIB)),
            low: Some((true, true, 83 * MIB, [12, 48 * MIB, 0, 3, 1, 5, 20 * MIB, 0, 7, 2])),
            upload_heaps: Some(false),
        };
        let text = s.text();
        for want in [
            "host texture copies 1841 MB (22329 alive)",
            "low RAM: on, SHEDDING, 83 MB free as it sees it, windows shed 12 (48 MB), textures shed 5 (20 MB), used lately when let go 0, \
             draws without their window 0, made past the caps 3 windows / 7 texture copies, pauses 2, preludes dropped 1",
        ] {
            assert!(text.contains(want), "missing {want:?} in {text}");
        }
        assert!(Snapshot::default().text().contains("host texture copies unknown MB (unknown alive); low RAM: unknown; GPU upload heaps unknown"));
        // The CPU sides of card copies are named, not in "other".
        assert_eq!(s.other(), Some((6600 - 2464 - 990 - 100 - 36) * MIB));
        assert!(text.contains("windows 2464 MB (585 alive), CPU sides of card copies 990 MB, title stock 0 MB"), "{text}");
        assert!(text.ends_with("; GPU upload heaps no"), "{text}");
        assert_eq!(Snapshot { card_cpu: None, ..s }.other(), None);
        for want in [
            "RAM 16384 MB total, 386 MB free, load 98%",
            "commit 20480 MB used of 61440 MB limit (40960 MB left)",
            "process private 9000 MB, working set 5900 MB",
            "DXGI local (card) 6000 in use of 15000 budget, 9000 left",
            "DXGI non-local (shared) 6600 in use of 7451 budget, 851 left (capped by VICTORY_SHARED_BUDGET_MB=7451)",
            "windows 2464 MB (585 alive)",
            "pipelines 8 compiling now, 736 queued",
        ] {
            assert!(text.contains(want), "missing {want:?} in {text}");
        }
        // One part unknown: the rest is unknown too, not a made-up number.
        let t = Snapshot { pools: None, ..s };
        assert_eq!(t.other(), None);
    }

    #[test]
    fn full_records_then_one_summary_per_five_seconds() {
        let mut l = Limiter::new();
        for i in 1..=4u64 {
            assert_eq!(l.decide(1000 + i, Stage::Create), Decision::Full(i));
        }
        // Within 5 s of the fourth: quiet.
        assert_eq!(l.decide(1100, Stage::Create), Decision::Quiet);
        assert_eq!(l.decide(5000, Stage::MakeResident), Decision::Quiet);
        // At 5 s: one summary with what was held back (this one too).
        let mut by = [0u64; 7];
        by[Stage::Create.index()] = 1;
        by[Stage::MakeResident.index()] = 1;
        by[Stage::Map.index()] = 1;
        assert_eq!(l.decide(6004, Stage::Map), Decision::Summary { since: 3, total: 7, by_stage: by });
        // The next one has to wait another 5 s, and starts counting afresh.
        assert_eq!(l.decide(6005, Stage::Create), Decision::Quiet);
        assert_eq!(l.decide(9000, Stage::Create), Decision::Quiet);
        let mut by = [0u64; 7];
        by[Stage::Create.index()] = 3;
        assert_eq!(l.decide(11004, Stage::Create), Decision::Summary { since: 3, total: 10, by_stage: by });
    }

    #[test]
    fn summary_text_names_stages_and_who() {
        let mut by = [0u64; 7];
        by[Stage::RefusedBackoff.index()] = 12;
        by[Stage::Create.index()] = 3;
        let t = format_summary(true, 15, 19, &by);
        assert!(t.contains("our own refusals"));
        assert!(t.contains("15 more since the last report, 19 in all"));
        assert!(t.contains("refused-by-our-backoff 12, CreateCommittedResource 3"));
        assert!(!t.contains("MakeResident"));
        assert!(format_summary(false, 1, 5, &[0; 7]).contains("by stage: none"));
    }

    #[test]
    fn state_snapshot_is_logged_once_per_kind() {
        assert!(first_of(StateKind::CloseFailed));
        assert!(!first_of(StateKind::CloseFailed));
        assert!(!first_of(StateKind::CloseFailed));
        assert!(first_of(StateKind::DeviceRemoved), "the other kind has its own");
        assert!(!first_of(StateKind::DeviceRemoved));
        let t = format_state(StateKind::CloseFailed, Some(E_OUTOFMEMORY), 5, &Snapshot::default());
        assert!(t.starts_with("state at failure (a command list did not close): hresult 0x8007000E (E_OUTOFMEMORY), frame 5"));
        assert!(t.contains("unknown"));
        let t = format_state(StateKind::DeviceRemoved, None, 5, &Snapshot::default());
        assert!(t.contains("hresult unknown"));
    }
}
