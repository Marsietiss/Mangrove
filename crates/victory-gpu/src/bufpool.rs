//! Diagnostics only (the counters of 8c1b9d4d7, none of its pool): who makes
//! host buffers, and how long new memory and the mapping lock were waited
//! for, on the frame line and in `get_stats`.
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Buffers made and reused since the frame line before; and by whom
/// (file:line of the caller), since the start.
static COUNTS: AtomicU64 = AtomicU64::new(0);
static REUSED: AtomicU64 = AtomicU64::new(0);
type Maker = (&'static str, u32, &'static str);
static MAKERS: Mutex<BTreeMap<Maker, u64>> = Mutex::new(BTreeMap::new());

pub(crate) fn made(at: &'static std::panic::Location<'static>, kind: &'static str) {
    COUNTS.fetch_add(1, Ordering::Relaxed);
    *MAKERS.lock().unwrap_or_else(|e| e.into_inner()).entry((at.file(), at.line(), kind)).or_default() += 1;
}

pub(crate) fn reused() {
    REUSED.fetch_add(1, Ordering::Relaxed);
}

/// The frame line: buffers made and reused a second, the time new memory was
/// waited for and the mapping lock a frame, and who made buffers (the three most).
pub(crate) fn line(frames: f64) {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    static WAITED: AtomicU64 = AtomicU64::new(0);
    let now = std::time::Instant::now();
    let seconds =
        LAST.lock().unwrap_or_else(|e| e.into_inner()).replace(now).map_or(1.0, |t| (now - t).as_secs_f64()).max(0.001);
    let made = COUNTS.swap(0, Ordering::Relaxed);
    let reused = REUSED.swap(0, Ordering::Relaxed);
    let total = crate::host::resident_waited_us();
    let new_ms = total.saturating_sub(WAITED.swap(total, Ordering::Relaxed)) as f64 / 1000.0 / frames;
    let (map_us, takings) = crate::watch::take_mapping_waits();
    let map_ms = map_us as f64 / 1000.0 / frames;
    crate::perf::set_prep(
        crate::perf::prep::BUFFERS,
        &[made as f64 / seconds, reused as f64 / seconds, new_ms, map_ms],
    );
    if made == 0 && reused == 0 && map_us < 1000 {
        return;
    }
    let mut top: Vec<_> = MAKERS.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(k, v)| (*v, *k)).collect();
    top.sort_by_key(|a| std::cmp::Reverse(a.0));
    let top: Vec<String> = top.iter().take(3).map(|(n, (f, l, k))| format!("{k} {f}:{l} x{n}")).collect();
    tracing::info!(
        "host buffers: {:.1} made, {:.1} reused a second; {new_ms:.2} ms a frame waited for new memory; mapping lock: {map_ms:.2} ms a frame waited over {takings} takings (VICTORY_MAPPING_STRIPES={}); most made so far: {}",
        made as f64 / seconds,
        reused as f64 / seconds,
        crate::watch::mapping_stripes(),
        top.join(", ")
    );
}
