//! Host-memory admission for speculative texture work and reusable upload storage.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
static PRESSURED: AtomicBool = AtomicBool::new(false);
static HEADROOM: AtomicU64 = AtomicU64::new(u64::MAX);
static LAST_PHYSICAL: AtomicU64 = AtomicU64::new(u64::MAX);
static LAST_COMMIT: AtomicU64 = AtomicU64::new(u64::MAX);

fn memory_status() -> Option<MEMORYSTATUSEX> {
    // SAFETY: the API initializes the fields of a correctly sized structure.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status)
}

// The texture sweep may run for seconds inside a single submitted frame.
static NEXT_COMMIT_SAMPLE: AtomicU64 = AtomicU64::new(0);
static AVAILABLE_COMMIT: AtomicU64 = AtomicU64::new(u64::MAX);
static AVAILABLE_PHYS: AtomicU64 = AtomicU64::new(u64::MAX);
static RETRY_UPLOAD_AT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn allocation_error(error: &windows::core::Error) {
    if error.code() == windows::Win32::Foundation::E_OUTOFMEMORY {
        RETRY_UPLOAD_AT.fetch_max(crate::host::coarse_ms().saturating_add(500), Ordering::Relaxed);
    }
}

thread_local! {
    static STAGING_DEFERRED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn note_staging_deferred() {
    STAGING_DEFERRED.set(true);
}

pub(crate) fn take_staging_deferred() -> bool {
    STAGING_DEFERRED.replace(false)
}

pub(crate) fn upload_refused() -> bool {
    crate::host::coarse_ms() < RETRY_UPLOAD_AT.load(Ordering::Relaxed)
}

pub(crate) fn effective_commit(physical: u64, pagefile: u64) -> u64 {
    // Dynamic Windows pagefiles can report < 4 GiB before expanding even when
    // plenty of physical RAM is free; include free physical headroom above 2 GiB
    // when > 6 GiB RAM is free so speculative prefetch isn't falsely clamped.
    if physical > 6 * GIB {
        pagefile.max(physical.saturating_sub(2 * GIB))
    } else {
        pagefile
    }
}

fn sample_memory(now: u64) -> (u64, u64) {
    let next = NEXT_COMMIT_SAMPLE.load(Ordering::Relaxed);
    if now >= next
        && NEXT_COMMIT_SAMPLE
            .compare_exchange(next, now.saturating_add(32), Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        && let Some(status) = memory_status()
    {
        AVAILABLE_PHYS.store(status.ullAvailPhys, Ordering::Relaxed);
        AVAILABLE_COMMIT.store(
            effective_commit(status.ullAvailPhys, status.ullAvailPageFile),
            Ordering::Relaxed,
        );
    }
    (
        AVAILABLE_PHYS.load(Ordering::Relaxed),
        AVAILABLE_COMMIT.load(Ordering::Relaxed),
    )
}

fn sample_commit(now: u64) -> u64 {
    sample_memory(now).1
}

fn has_upload_reserve(commit: u64, bake: bool) -> bool {
    // Keep a protective floor against Rust/game OOM aborts without starving
    // bindless world textures or one-shot ped decoration bakes when steady-state
    // commit headroom sits in the 1-4 GiB range on 32 GiB hosts.
    commit >= if bake { 256 * MIB } else { 512 * MIB }
}

fn has_growth_reserve(commit: u64, bake: bool) -> bool {
    // Growing a fresh 64 MiB upload block for speculative bindless prefetch
    // requires more headroom than reusing slices already committed inside the
    // staging pool.
    commit >= if bake { 256 * MIB } else { 1024 * MIB }
}

/// Leave commit for game allocations and submissions already in flight while
/// still letting bindless textures and one-shot material bakes upload.
pub(crate) fn admit_texture_pass(bake: bool) -> bool {
    let now = crate::host::coarse_ms();
    if now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) {
        return false;
    }
    has_upload_reserve(sample_commit(now), bake)
}

/// Whether the staging allocator may commit a brand-new OS upload buffer
/// (reusing existing free ranges in already-committed pool blocks stays open
/// whenever `admit_texture_pass` is true).
pub(crate) fn allow_staging_growth(bake: bool) -> bool {
    let now = crate::host::coarse_ms();
    if now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) {
        return false;
    }
    has_growth_reserve(sample_commit(now), bake)
}

pub(crate) fn limited_host_ram() -> bool {
    static LIMITED: OnceLock<bool> = OnceLock::new();
    *LIMITED.get_or_init(|| memory_status().is_some_and(|s| s.ullTotalPhys <= 32 * GIB))
}

fn physical_only() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PRESSURE_PHYSICAL").is_some_and(|v| v == "1"))
}

fn next_pressure_for(was: bool, physical: u64, commit: u64, physical_low: bool) -> bool {
    if physical_low {
        if was {
            physical < 2560 * MIB || commit < 6 * GIB
        } else {
            physical <= 1536 * MIB || commit <= 4 * GIB
        }
    } else if was {
        physical < 5 * GIB || commit < 6 * GIB
    } else {
        physical <= 3 * GIB || commit <= 4 * GIB
    }
}

fn next_pressure(was: bool, physical: u64, commit: u64) -> bool {
    next_pressure_for(was, physical, commit, physical_only())
}

/// Host-RAM-pressure idle timeout override for unmapped host texture copies
/// (trustno1 PR #394). Stops private RAM from climbing to ~28 GB when VRAM
/// sits below `vram_keep`'s 88% threshold.
pub(crate) fn host_texture_idle_for(
    pressure: bool,
    critical: bool,
    physical: u64,
    commit: u64,
) -> Option<u64> {
    if critical || physical < 1024 * MIB || commit < 8 * GIB {
        Some(1_500)
    } else if pressure {
        Some(5_000)
    } else {
        None
    }
}

/// Effective host-pressure idle timeout for `resource::let_go_idle`, if any
/// (`VICTORY_HOST_TEXTURE_RECLAIM=0` disables).
pub(crate) fn host_texture_idle_ms() -> Option<u64> {
    static ON: OnceLock<bool> = OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("VICTORY_HOST_TEXTURE_RECLAIM").is_none_or(|v| v != "0")) {
        return None;
    }
    let physical = LAST_PHYSICAL.load(Ordering::Relaxed);
    let commit = LAST_COMMIT.load(Ordering::Relaxed);
    if physical == u64::MAX || commit == u64::MAX {
        return None;
    }
    host_texture_idle_for(pressured(), critical_commit(), physical, commit)
}

/// Called by the once-per-second submission sweep. A failed sample keeps the last good state.
pub(crate) fn refresh() {
    let Some(status) = memory_status() else { return };
    let physical = status.ullAvailPhys;
    let commit = effective_commit(physical, status.ullAvailPageFile);
    LAST_PHYSICAL.store(physical, Ordering::Relaxed);
    LAST_COMMIT.store(commit, Ordering::Relaxed);
    HEADROOM.store(physical.min(commit), Ordering::Relaxed);
    shared_pressure();
    let was = PRESSURED.load(Ordering::Relaxed);
    let pressure = next_pressure(was, physical, commit);
    if pressure != was {
        PRESSURED.store(pressure, Ordering::Relaxed);
        if pressure {
            tracing::warn!(
                pid = std::process::id(),
                frame = crate::frame::current(),
                physical_free_mib = physical >> 20,
                available_commit_mib = commit >> 20,
                buffer_mirror_span_mib = crate::shadow::live_span_bytes() >> 20,
                texture_staging_mib = crate::texture::live_staging_bytes() >> 20,
                spare_scratch_mib = crate::host::ALIVE[4].load(Ordering::Relaxed) >> 20,
                game_filled_gpu_texture_mib = crate::resource::KINDS[1].load(Ordering::Relaxed) >> 20,
                "host memory pressure: limiting texture prefetch and idle upload storage"
            );
        } else {
            tracing::info!(physical_free_mib = physical >> 20, available_commit_mib = commit >> 20, "host memory pressure cleared");
            crate::pipeline::wake_workers();
        }
    }
}

pub(crate) fn headroom() -> Option<u64> {
    let bytes = HEADROOM.load(Ordering::Relaxed);
    (bytes != u64::MAX).then_some(bytes)
}

pub(crate) fn pressured() -> bool {
    PRESSURED.load(Ordering::Relaxed) || crate::shared::is_low()
}

/// Low room in the PC's memory shared with the card (`crate::shared::low`)
/// is a third source of pressure, next to physical memory and commit.
fn shared_pressure() {
    let Some([_, _, budget, used]) = crate::host::host().and_then(|h| h.video_memory()) else { return };
    let was = crate::shared::is_low();
    let now = crate::shared::low(was, budget, used, crate::shared::reserve());
    if now == was {
        return;
    }
    crate::shared::set_low(now);
    if now {
        tracing::warn!(
            frame = crate::frame::current(),
            shared_budget_mb = budget >> 20,
            shared_used_mb = used >> 20,
            "shared memory low: limiting texture prefetch and idle upload storage, sweeping idle windows"
        );
    } else {
        tracing::info!(shared_budget_mb = budget >> 20, shared_used_mb = used >> 20, "shared memory low cleared");
        crate::pipeline::wake_workers();
    }
}

/// True when OS commit headroom is critically low (< 1.5 GiB) or an allocation
/// just failed with `E_OUTOFMEMORY`, requiring emergency throttling.
pub(crate) fn critical_commit() -> bool {
    let now = crate::host::coarse_ms();
    now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) || sample_commit(now) < 1536 * MIB
}

/// A soft per-frame admission limit. A single texture can cross it. The
/// queue retains unserved slots so they can be retried on later frames.
pub(crate) fn prefetch_limit(bytes: u64, pressure: bool, critical: bool, limited: bool, staging: u64) -> u64 {
    if critical {
        bytes.min(16 << 20)
    } else if pressure || (limited && staging >= GIB) {
        bytes.min(64 << 20)
    } else {
        bytes
    }
}

/// `VICTORY_PIPELINE_PRESSURE=1` (trustno1-coder/VIctory-NVIDIA #1173; off by
/// default): pipeline workers and speculative prewarming follow host memory.
fn pipeline_pressure_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_PIPELINE_PRESSURE").is_ok_and(|v| v.trim() == "1"))
}

/// Maximum number of concurrent general pipeline workers allowed and whether
/// speculative `EARLY` / `slow` prewarming may run under the given host memory state.
///
/// - Critical commit (`refused`, `commit < 1536 MiB`, or `physical < 1536 MiB`):
///   one general worker for requested draws, no speculative prewarming.
/// - Host memory pressure (`pressured`, `physical <= 3 GiB`, or `commit <= 4 GiB`):
///   at most 2 general workers (`(workers / 4).clamp(1, 2)`), no speculative prewarming.
/// - Moderate headroom on limited-RAM hosts (`limited && (physical <= 4 GiB || commit <= 6 GiB)`):
///   half of the general workers (`(workers / 2).max(2)`), prewarming allowed.
/// - Otherwise: all `workers` and prewarming allowed.
pub(crate) fn pipeline_policy(
    workers: usize,
    physical: u64,
    commit: u64,
    pressured: bool,
    refused: bool,
    limited: bool,
) -> (usize, bool) {
    let workers = workers.max(1);
    if refused || commit < 1536 * MIB || physical < 1536 * MIB {
        (1, false)
    } else if pressured || physical <= 3 * GIB || commit <= 4 * GIB {
        ((workers / 4).clamp(1, 2).min(workers), false)
    } else if limited && (physical <= 4 * GIB || commit <= 6 * GIB) {
        ((workers / 2).max(2).min(workers), true)
    } else {
        (workers, true)
    }
}

/// Current `(active_worker_limit, allow_speculative_prewarm)` for the general
/// pipeline worker pool of size `workers`; unlimited unless
/// `VICTORY_PIPELINE_PRESSURE=1`.
pub(crate) fn pipeline_limits(workers: usize) -> (usize, bool) {
    if !pipeline_pressure_on() {
        return (usize::MAX, true);
    }
    let now = crate::host::coarse_ms();
    let (physical, commit) = sample_memory(now);
    let refused = now < RETRY_UPLOAD_AT.load(Ordering::Relaxed);
    pipeline_policy(workers, physical, commit, pressured(), refused, limited_host_ram())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bake_and_lookahead_leave_room_for_live_game_allocations() {
        for (commit, bake, lookahead, growth) in [
            (128 * MIB, false, false, false),
            (256 * MIB, true, false, false),
            (512 * MIB, true, true, false),
            (768 * MIB, true, true, false),
            (1024 * MIB, true, true, true),
        ] {
            assert_eq!(has_upload_reserve(commit, true), bake);
            assert_eq!(has_upload_reserve(commit, false), lookahead);
            assert_eq!(has_growth_reserve(commit, false), growth);
        }
    }

    #[test]
    fn either_constraint_enters_pressure_and_both_must_recover() {
        assert!(next_pressure(false, 12 * GIB, 4 * GIB));
        assert!(next_pressure(false, 3 * GIB, 16 * GIB));
        assert!(next_pressure(true, 4 * GIB, 7 * GIB));
        assert!(next_pressure(true, 6 * GIB, 5 * GIB));
        assert!(!next_pressure(true, 5 * GIB, 6 * GIB));
        assert!(!next_pressure(false, 4 * GIB, 5 * GIB));
    }

    #[test]
    fn prefetch_respects_existing_budgets_and_resumes_after_recovery() {
        assert_eq!(prefetch_limit(512 << 20, false, false, true, GIB), 64 << 20);
        assert_eq!(prefetch_limit(512 << 20, false, false, true, GIB - 1), 512 << 20);
        assert_eq!(prefetch_limit(512 << 20, false, false, false, 2 * GIB), 512 << 20);
        assert_eq!(prefetch_limit(0, true, true, false, 0), 0);
        assert_eq!(prefetch_limit(8 << 20, true, true, false, 0), 8 << 20);
        assert_eq!(prefetch_limit(512 << 20, true, false, false, 0), 64 << 20);
        assert_eq!(prefetch_limit(512 << 20, true, true, false, 0), 16 << 20);
        assert_eq!(prefetch_limit(192 << 20, false, false, false, 0), 192 << 20);
    }

    #[test]
    fn effective_commit_uses_abundant_physical_ram_against_unexpanded_pagefile() {
        assert_eq!(effective_commit(22 * GIB, 1200 * MIB), 20 * GIB);
        assert_eq!(effective_commit(22 * GIB, 24 * GIB), 24 * GIB);
        assert_eq!(effective_commit(5 * GIB, 1200 * MIB), 1200 * MIB);
        assert!(!next_pressure(false, 22 * GIB, effective_commit(22 * GIB, 1200 * MIB)));
    }

    #[test]
    fn physical_pressure_mode_avoids_standby_cache_latch_while_honoring_commit() {
        assert!(!next_pressure_for(false, 2600 * MIB, 41 * GIB, true));
        assert!(next_pressure_for(false, 1536 * MIB, 41 * GIB, true));
        assert!(next_pressure_for(true, 2000 * MIB, 41 * GIB, true));
        assert!(!next_pressure_for(true, 2560 * MIB, 6 * GIB, true));
        assert!(next_pressure_for(false, 8 * GIB, 4 * GIB, true));
    }

    #[test]
    fn host_texture_reclaim_tightens_idle_window_under_host_pressure() {
        assert_eq!(host_texture_idle_for(false, false, 4 * GIB, 16 * GIB), None);
        assert_eq!(host_texture_idle_for(true, false, 2 * GIB, 16 * GIB), Some(5_000));
        assert_eq!(host_texture_idle_for(false, false, 900 * MIB, 16 * GIB), Some(1_500));
        assert_eq!(host_texture_idle_for(false, false, 4 * GIB, 7 * GIB), Some(1_500));
        assert_eq!(host_texture_idle_for(true, true, 4 * GIB, 16 * GIB), Some(1_500));
    }

    #[test]
    fn pipeline_policy_throttles_workers_and_pauses_prewarm_under_pressure() {
        assert_eq!(pipeline_policy(8, 12 * GIB, 12 * GIB, false, false, true), (8, true));
        assert_eq!(pipeline_policy(8, 8 * GIB, 5 * GIB, false, false, true), (4, true));
        assert_eq!(pipeline_policy(16, 8 * GIB, 5 * GIB, false, false, false), (16, true));
        assert_eq!(pipeline_policy(8, 8 * GIB, 4 * GIB, false, false, true), (2, false));
        assert_eq!(pipeline_policy(16, 6 * GIB, 5 * GIB, true, false, false), (2, false));
        assert_eq!(pipeline_policy(8, 8 * GIB, 1024 * MIB, true, false, true), (1, false));
        assert_eq!(pipeline_policy(8, 8 * GIB, 8 * GIB, false, true, true), (1, false));
    }
}
