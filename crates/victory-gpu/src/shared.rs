//! The PC's memory shared with the card (DXGI NON_LOCAL): the budget as we
//! treat it (`VICTORY_SHARED_BUDGET_MB` caps it, to try a 16 GB PC on a
//! larger one), the room left in it, and the order things are given back
//! when it runs short. A 16 GB tester's run (mod41) spent its 7491 MB budget
//! in 40 s on title windows, list scratch and staging, then every allocation
//! failed with E_OUTOFMEMORY and the device was removed.
//!
//! Pure math here; the host wires it to the allocators (`Host::shared_room`,
//! `Host::trim_shared`).
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

const MIB: u64 = 1 << 20;

/// `VICTORY_SHARED_BUDGET_MB`: the shared budget is at most this (unset: the
/// system's own).
pub(crate) fn cap() -> Option<u64> {
    static CAP: OnceLock<Option<u64>> = OnceLock::new();
    *CAP.get_or_init(|| cap_from(std::env::var("VICTORY_SHARED_BUDGET_MB").ok().as_deref()))
}

pub(crate) fn cap_from(raw: Option<&str>) -> Option<u64> {
    raw.and_then(|v| v.trim().parse::<u64>().ok()).filter(|&mb| mb > 0).map(|mb| mb.saturating_mul(MIB))
}

/// The budget we go by: the system's, or the cap when that is lower.
pub(crate) fn capped(real: u64, cap: Option<u64>) -> u64 {
    cap.map_or(real, |c| real.min(c))
}

/// `VICTORY_SHARED_RESERVE_MB` (512): what is kept free of the budget.
pub(crate) fn reserve() -> u64 {
    static RESERVE: OnceLock<u64> = OnceLock::new();
    *RESERVE.get_or_init(|| {
        std::env::var("VICTORY_SHARED_RESERVE_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(512)
            .saturating_mul(MIB)
    })
}

/// With a cap set, an allocation past it fails with E_OUTOFMEMORY as on the
/// small PC (`VICTORY_SHARED_BUDGET_HARD=0`: only the gates and trims see the cap).
pub(crate) fn hard() -> bool {
    static HARD: OnceLock<bool> = OnceLock::new();
    *HARD.get_or_init(|| cap().is_some() && std::env::var_os("VICTORY_SHARED_BUDGET_HARD").is_none_or(|v| v != "0"))
}

/// Whether `size` more bytes fit in what is left of `budget`, with `reserve` kept free.
pub(crate) fn fits(budget: u64, used: u64, size: u64, reserve: u64) -> bool {
    budget.saturating_sub(used) >= size.saturating_add(reserve)
}

/// Whether shared memory is low enough for the sweeps to run (and
/// `residency::pressured` to say so): fewer than the reserve or an eighth of
/// the budget left; and, once low, until half as much again is left.
pub(crate) fn low(was: bool, budget: u64, used: u64, reserve: u64) -> bool {
    if budget == 0 {
        return false;
    }
    let line = reserve.max(budget / 8);
    let left = budget.saturating_sub(used);
    if was { left < line + line / 2 } else { left < line }
}

// The last look at the system's numbers, and what we made since it.
static BUDGET: AtomicU64 = AtomicU64::new(0);
static USED: AtomicU64 = AtomicU64::new(0);
static AT: AtomicU64 = AtomicU64::new(0);
static PENDING: AtomicU64 = AtomicU64::new(0);
static LOW: AtomicBool = AtomicBool::new(false);
/// How long a look stays good, in ms.
const STALE_MS: u64 = 250;

/// Stores a fresh look (budget already capped).
pub(crate) fn store(budget: u64, used: u64) {
    BUDGET.store(budget, Relaxed);
    USED.store(used, Relaxed);
    PENDING.store(0, Relaxed);
    AT.store(crate::host::coarse_ms().max(1), Relaxed);
}

/// (budget, used) from the last look plus what we made since, and whether
/// the look is older than it should be.
pub(crate) fn cached() -> (u64, u64, bool) {
    let at = AT.load(Relaxed);
    let stale = at == 0 || crate::host::coarse_ms() >= at.saturating_add(STALE_MS);
    (BUDGET.load(Relaxed), USED.load(Relaxed).saturating_add(PENDING.load(Relaxed)), stale)
}

/// We made `size` bytes of it.
pub(crate) fn made(size: u64) {
    PENDING.fetch_add(size, Relaxed);
}

pub(crate) fn is_low() -> bool {
    LOW.load(Relaxed)
}

pub(crate) fn set_low(low: bool) {
    LOW.store(low, Relaxed);
}

/// Who made shared memory.
#[derive(Clone, Copy)]
pub(crate) enum Site {
    Windows,
    Stock,
    Scratch,
    Staging,
    Pools,
    Other,
}

static SITES: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// `size` bytes made by `site`, counted since the start.
pub(crate) fn note(site: Site, size: u64) {
    SITES[site as usize].fetch_add(size, Relaxed);
}

#[cfg(feature = "diagnostics")]
pub(crate) fn made_by() -> [u64; 6] {
    std::array::from_fn(|i| SITES[i].load(Relaxed))
}

/// Trims in the order they are tried: what nobody holds first, what is
/// rebuilt on the next ask last.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Step {
    TitleStock,
    UploadPool,
    ScratchSpare,
    Windows,
}

pub(crate) const ORDER: [Step; 4] = [Step::TitleStock, Step::UploadPool, Step::ScratchSpare, Step::Windows];

/// Runs the steps in [`ORDER`] until `need` bytes are given back (each returns
/// the bytes it let go); `then` runs once after, if any step ran (what was let
/// go is freed there). Returns the bytes given back and the steps run.
pub(crate) fn trim(need: u64, mut step: impl FnMut(Step) -> u64, then: impl FnOnce()) -> (u64, Vec<Step>) {
    let (mut freed, mut ran) = (0u64, Vec::new());
    for s in ORDER {
        if freed >= need {
            break;
        }
        freed = freed.saturating_add(step(s));
        ran.push(s);
    }
    if !ran.is_empty() {
        then();
    }
    (freed, ran)
}

/// Times memory ran out, for the counted warning.
pub(crate) static FULL: AtomicU64 = AtomicU64::new(0);


// ---- mod45b: no churn when memory is short ----

/// Shared buffers made, freed on purpose, and requests turned away or waited for
/// (the memory line shows them per frame).
pub(crate) static CREATES: AtomicU64 = AtomicU64::new(0);
pub(crate) static FREES: AtomicU64 = AtomicU64::new(0);
pub(crate) static WAITS: AtomicU64 = AtomicU64::new(0);
/// Bumped when a trim let go of bytes: a refused size may be tried again.
static EPOCH: AtomicU64 = AtomicU64::new(0);

/// `count` buffers (`bytes` in all) were let go on purpose.
pub(crate) fn freed(count: u64, bytes: u64) {
    FREES.fetch_add(count, Relaxed);
    if bytes > 0 {
        EPOCH.fetch_add(1, Relaxed);
    }
}

/// How long a refused size is left alone when nothing was freed, in ms.
pub(crate) const BACKOFF_MS: u64 = 250;

/// Sizes whose last try failed: (size, ms of the failure, epoch then).
static REFUSED: std::sync::Mutex<[(u64, u64, u64); 8]> = std::sync::Mutex::new([(0, 0, 0); 8]);

/// Whether a request for `size` bytes should not even be tried: it failed less
/// than [`BACKOFF_MS`] ago, nothing was freed since, and `room_now` (a look at
/// the system's numbers) says there is no room.
pub(crate) fn backed_off(size: u64, room_now: bool) -> bool {
    let epoch = EPOCH.load(Relaxed);
    let now = crate::host::coarse_ms();
    let t = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    backed_off_at(&t[..], size, now, epoch, room_now)
}

pub(crate) fn backed_off_at(t: &[(u64, u64, u64)], size: u64, now: u64, epoch: u64, room_now: bool) -> bool {
    !room_now
        && t.iter()
            .any(|&(s, at, e)| s == size && at != 0 && e == epoch && now < at.saturating_add(BACKOFF_MS))
}

/// A try for `size` failed after the trims.
pub(crate) fn refused(size: u64) {
    let (now, epoch) = (crate::host::coarse_ms().max(1), EPOCH.load(Relaxed));
    let mut t = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    refuse_at(&mut t[..], size, now, epoch);
}

pub(crate) fn refuse_at(t: &mut [(u64, u64, u64)], size: u64, now: u64, epoch: u64) {
    let slot = t
        .iter()
        .position(|e| e.0 == size)
        .or_else(|| t.iter().position(|e| e.0 == 0))
        .unwrap_or_else(|| (0..t.len()).min_by_key(|&i| t[i].1).unwrap_or(0));
    t[slot] = (size, now, epoch);
}

/// A try for `size` worked.
pub(crate) fn forgiven(size: u64) {
    let mut t = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    for e in t.iter_mut().filter(|e| e.0 == size) {
        *e = (0, 0, 0);
    }
}

static LAST_WAIT: AtomicU64 = AtomicU64::new(0);

/// Whether a request may wait for submissions to land now: at most one such
/// wait round every 40 ms, so a flood of requests does not each sleep.
pub(crate) fn may_wait() -> bool {
    let now = crate::host::coarse_ms().max(1);
    let last = LAST_WAIT.load(Relaxed);
    if now < last.saturating_add(40) {
        return false;
    }
    LAST_WAIT.store(now, Relaxed);
    true
}

/// Scratch bytes taken in the last few frames: (frame, bytes) in a ring.
static RECENT: std::sync::Mutex<[(u64, u64); 4]> = std::sync::Mutex::new([(0, 0); 4]);

/// `bytes` of scratch were taken in `frame`.
pub(crate) fn scratch_taken(frame: u64, bytes: u64) {
    let mut r = RECENT.lock().unwrap_or_else(|e| e.into_inner());
    note_recent(&mut r[..], frame, bytes);
}

pub(crate) fn note_recent(r: &mut [(u64, u64)], frame: u64, bytes: u64) {
    let i = (frame % r.len() as u64) as usize;
    if r[i].0 == frame {
        r[i].1 += bytes;
    } else {
        r[i] = (frame, bytes);
    }
}

/// The most scratch any of the last frames took (the frame in progress counts
/// only if it already took more): what is worth keeping spare.
pub(crate) fn scratch_floor(frame: u64) -> u64 {
    let r = RECENT.lock().unwrap_or_else(|e| e.into_inner());
    recent_peak(&r[..], frame)
}

pub(crate) fn recent_peak(r: &[(u64, u64)], frame: u64) -> u64 {
    r.iter().filter(|e| e.0 <= frame && frame - e.0 < r.len() as u64).map(|e| e.1).max().unwrap_or(0)
}

/// Most that is kept spare for that: a quarter of the budget, at most 256 MB.
pub(crate) fn floor_cap(budget: u64) -> u64 {
    (budget / 4).min(256 * MIB)
}

#[cfg(feature = "diagnostics")]
static SNAP: std::sync::Mutex<(u64, u64, u64, u64)> = std::sync::Mutex::new((0, 0, 0, 0));

/// "creates, frees, waits per frame" since the last call, for the memory line.
#[cfg(feature = "diagnostics")]
pub(crate) fn churn_line(frame: u64) -> String {
    let (c, f, w) = (CREATES.load(Relaxed), FREES.load(Relaxed), WAITS.load(Relaxed));
    let mut s = SNAP.lock().unwrap_or_else(|e| e.into_inner());
    let frames = frame.saturating_sub(s.0).max(1);
    let out = format!(
        "shared churn per frame: {} creates, {} frees, {} waits",
        per(c - s.1.min(c), frames),
        per(f - s.2.min(f), frames),
        per(w - s.3.min(w), frames)
    );
    *s = (frame, c, f, w);
    out
}

#[cfg(any(test, feature = "diagnostics"))]
pub(crate) fn per(n: u64, frames: u64) -> String {
    let t = n * 100 / frames.max(1);
    format!("{}.{:02}", t / 100, t % 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_parses_and_lowers_only() {
        assert_eq!(cap_from(None), None);
        assert_eq!(cap_from(Some("0")), None);
        assert_eq!(cap_from(Some("x")), None);
        assert_eq!(cap_from(Some(" 7400 ")), Some(7400 * MIB));
        assert_eq!(capped(32768 * MIB, Some(7400 * MIB)), 7400 * MIB);
        assert_eq!(capped(4096 * MIB, Some(7400 * MIB)), 4096 * MIB);
        assert_eq!(capped(4096 * MIB, None), 4096 * MIB);
    }

    #[test]
    fn room_keeps_the_reserve() {
        let (b, r) = (7400 * MIB, 512 * MIB);
        assert!(fits(b, 1000 * MIB, 4 * MIB, r));
        assert!(fits(b, 6884 * MIB, 4 * MIB, r));
        assert!(!fits(b, 6885 * MIB, 4 * MIB, r));
        assert!(!fits(b, 9000 * MIB, 0, r), "over budget never fits");
        assert!(!fits(0, 0, 1, r));
        assert!(fits(u64::MAX, 0, u64::MAX, 0));
    }

    #[test]
    fn low_has_hysteresis() {
        let (b, r) = (7400 * MIB, 512 * MIB);
        // line = 925 MB left; leaves low at 1387 MB left.
        assert!(!low(false, b, 6000 * MIB, r));
        assert!(low(false, b, 6500 * MIB, r));
        assert!(low(true, b, 6050 * MIB, r), "stays low until more is left");
        assert!(!low(true, b, 5900 * MIB, r));
        assert!(!low(false, 0, 0, r));
        // A big reserve beats an eighth.
        assert!(low(false, 4000 * MIB, 3000 * MIB, 1500 * MIB));
    }

    #[test]
    fn trims_cheapest_first_and_stops_when_enough() {
        let mut seen = Vec::new();
        let mut then = 0;
        let (freed, ran) = trim(
            100,
            |s| {
                seen.push(s);
                match s {
                    Step::TitleStock => 0,
                    Step::UploadPool => 60,
                    Step::ScratchSpare => 50,
                    Step::Windows => 1000,
                }
            },
            || then += 1,
        );
        assert_eq!(seen, vec![Step::TitleStock, Step::UploadPool, Step::ScratchSpare]);
        assert_eq!((freed, ran.len(), then), (110, 3, 1));
        // Nothing needed: nothing runs, nothing is freed after.
        let mut after = 0;
        let (freed, ran) = trim(0, |_| 1, || after += 1);
        assert_eq!((freed, ran.len(), after), (0, 0, 0));
        // Everything needed: all four, windows last.
        let (_, ran) = trim(u64::MAX, |_| 1, || {});
        assert_eq!(ran, ORDER.to_vec());
        assert_eq!(*ORDER.last().unwrap(), Step::Windows);
    }

    #[test]
    fn refused_size_waits_until_freed_or_time() {
        let mut t = [(0u64, 0u64, 0u64); 8];
        refuse_at(&mut t, 4 << 20, 1000, 5);
        assert!(backed_off_at(&t, 4 << 20, 1100, 5, false));
        assert!(!backed_off_at(&t, 4 << 20, 1100, 6, false), "something was freed");
        assert!(!backed_off_at(&t, 4 << 20, 1300, 5, false), "time passed");
        assert!(!backed_off_at(&t, 4 << 20, 1100, 5, true), "room is there");
        assert!(!backed_off_at(&t, 64 << 10, 1100, 5, false), "other size class");
    }

    #[test]
    fn refusals_reuse_slots() {
        let mut t = [(0u64, 0u64, 0u64); 8];
        for i in 1..=9u64 {
            refuse_at(&mut t, i * 10, i * 100, 0);
        }
        assert!(t.iter().all(|e| e.0 != 0));
        assert!(!t.iter().any(|e| e.0 == 10), "the oldest went");
        refuse_at(&mut t, 90, 2000, 1);
        assert_eq!(t.iter().filter(|e| e.0 == 90).count(), 1);
    }

    #[test]
    fn scratch_floor_follows_recent_frames() {
        let mut r = [(0u64, 0u64); 4];
        note_recent(&mut r, 10, 8 * MIB);
        note_recent(&mut r, 10, 4 * MIB);
        note_recent(&mut r, 11, 4 * MIB);
        assert_eq!(recent_peak(&r, 11), 12 * MIB);
        assert_eq!(recent_peak(&r, 13), 12 * MIB);
        assert_eq!(recent_peak(&r, 14), 4 * MIB, "frame 10 is out of the window");
        assert_eq!(recent_peak(&r, 15), 0);
        assert_eq!(floor_cap(7400 * MIB), 256 * MIB);
        assert_eq!(floor_cap(400 * MIB), 100 * MIB);
    }

    #[test]
    fn per_frame_numbers() {
        assert_eq!(per(0, 10), "0.00");
        assert_eq!(per(25, 10), "2.50");
        assert_eq!(per(1, 3), "0.33");
        assert_eq!(per(5, 0), "5.00");
    }
}
