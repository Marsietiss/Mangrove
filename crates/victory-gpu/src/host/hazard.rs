//! Diagnostics only (mod42diag, CARD512.md): the `hazard` frame line. It
//! counts what `VICTORY_REFRESH_FROM_WRITERS` may leave stale at a high
//! `VICTORY_LATE_WAIT_LISTS`, without changing what is sent: reads of title
//! bytes under other copies' in-flight writes that no card plan covers (by
//! path), plans that went stale between their making and their send, whole
//! resends over in-flight bytes, and marks the fence look let go. Logged
//! under the target `victory_gpu::hazard` (`VICTORY_LOG=...,victory_gpu::hazard=info`).
//! `VICTORY_HAZARD_SCAN=0` disables the observer, not the fixes it measures.
#![cfg_attr(not(feature = "diagnostics"), allow(dead_code))]

use super::*;
use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::time::Instant;

type R = (usize, usize);

/// Paths of a read: a refresh step of another caller, a draw-time view (root,
/// table, vertex or index view), a draw-time heap pass view, a GpuWrite or
/// Host step, a title read of a fill/copy/plane, a view picked from the heap.
const PATHS: [&str; 6] = ["refresh", "draw-view", "heap-view", "gpuwrite/host", "fill/copy", "picked"];

/// Per path: reads under others, their bytes, uncovered reads, uncovered bytes.
static READS: [[AtomicU64; 4]; 6] = [const { [const { AtomicU64::new(0) }; 4] }; 6];
/// 0 scans, 1 whole resends under flights, 2 their step bytes, 3 under bytes, 4 covered by a plan.
static WHOLE: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// 0 plans sent, 1 moved since the plan, 2 moves in all, 3 pieces no longer under others,
/// 4 their bytes, 5 planned bytes.
static SEND: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
/// 0 marks let go by the pre-refresh fence look, 1 their bytes.
static DROPPED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Fix counters (mod42): 0 fill/copy waits, 1 their reads, 2 resend pieces split around
/// flights, 3 their bytes, 4 bytes still sent whole under flights (split off or not planned).
static FIX: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

static SCAN_NS: AtomicU64 = AtomicU64::new(0);
static TAKE_LOCK_NS: AtomicU64 = AtomicU64::new(0);
static TAG_LOCK_NS: AtomicU64 = AtomicU64::new(0);

/// A wait for writers of `reads` fill/copy reads (`VICTORY_CARD_FILL_COPY`).
pub(crate) fn fill_copy_wait(reads: usize) {
    if !crate::perf::hazard_scan() {
        return;
    }
    FIX[0].fetch_add(1, Ordering::Relaxed);
    FIX[1].fetch_add(reads as u64, Ordering::Relaxed);
}

/// A resend of `[from, to)` of `copy`: `split` bytes left to the card plan/landing around
/// flights, `whole` bytes under flights sent anyway.
pub(crate) fn resend(pieces: usize, split: usize, whole: usize) {
    FIX[2].fetch_add(pieces as u64, Ordering::Relaxed);
    FIX[3].fetch_add(split as u64, Ordering::Relaxed);
    FIX[4].fetch_add(whole as u64, Ordering::Relaxed);
}

/// The parts of `[from, to)` of `copy` that other copies' flights in `by` write and
/// that `busy` (left alone anyway) does not hold: what a split resend leaves out.
pub(super) fn resend_cut(by: &[CopyWrites], copy: u64, from: usize, to: usize, busy: &[R]) -> Vec<R> {
    subtract(&under_ranges(by, copy, from, to), busy)
}

/// Draw-time refresh steps by (copy, at, len): the path that asked.
static TAGS: Mutex<Option<HashMap<(u64, usize, usize), u8>>> = Mutex::new(None);

/// A live change publishes the new choice with TAGS held so a writer that
/// raced the off flip cannot restore an old entry. No gameplay state lives here.
#[cfg(feature = "diagnostics")]
pub(crate) fn switch_scan(set: impl FnOnce()) {
    let mut tags = TAGS.lock().unwrap_or_else(|e| e.into_inner());
    let before = crate::perf::hazard_scan();
    set();
    if before != crate::perf::hazard_scan() {
        *tags = None;
    }
}

pub(crate) fn tag(copy: u64, at: usize, len: usize, path: u8) {
    if !crate::perf::hazard_scan() {
        return;
    }
    let start = Instant::now();
    let mut guard = TAGS.lock().unwrap_or_else(|e| e.into_inner());
    let waited = start.elapsed().as_nanos() as u64;
    if !crate::perf::hazard_scan() {
        return;
    }
    let tags = guard.get_or_insert_with(HashMap::new);
    if tags.len() > 65536 {
        tags.clear();
    }
    tags.insert((copy, at, len), path);
    drop(guard);
    TAG_LOCK_NS.fetch_add(waited, Ordering::Relaxed);
}

fn take_tag(copy: u64, at: usize, len: usize, wait_ns: &mut u64) -> usize {
    let start = Instant::now();
    let mut t = TAGS.lock().unwrap_or_else(|e| e.into_inner());
    *wait_ns += start.elapsed().as_nanos() as u64;
    t.as_mut().and_then(|t| t.remove(&(copy, at, len))).map_or(0, usize::from)
}

/// A mark the look before the refreshes let go (`fence_let_go`).
pub(crate) fn dropped(bytes: impl FnOnce() -> usize) {
    if !crate::perf::hazard_scan() {
        return;
    }
    DROPPED[0].fetch_add(1, Ordering::Relaxed);
    DROPPED[1].fetch_add(bytes() as u64, Ordering::Relaxed);
}

/// `ranges` (sorted, joined) cut to `[from, to)`.
pub(super) fn clip(ranges: &[R], from: usize, to: usize) -> Vec<R> {
    let at = ranges.partition_point(|r| r.1 <= from);
    ranges[at..].iter().take_while(|r| r.0 < to).map(|r| (r.0.max(from), r.1.min(to))).collect()
}

/// `a` (sorted, joined) less `cut` (any order).
pub(super) fn subtract(a: &[R], cut: &[R]) -> Vec<R> {
    let mut joined = Vec::new();
    join_ranges(&mut joined, cut.iter().copied());
    let mut out = Vec::new();
    for &(mut from, to) in a {
        for &(c0, c1) in &joined {
            if c0 >= to || c1 <= from {
                continue;
            }
            if c0 > from {
                out.push((from, c0));
            }
            from = from.max(c1);
        }
        if from < to {
            out.push((from, to));
        }
    }
    out
}

pub(super) fn total(r: &[R]) -> u64 {
    r.iter().map(|r| (r.1 - r.0) as u64).sum()
}

/// Of `[from, to)`, the bytes other copies than `copy` write in the air (`by`),
/// less what `copy` writes itself (a refresh leaves those alone): sorted, joined.
pub(super) fn under_ranges(by: &[CopyWrites], copy: u64, from: usize, to: usize) -> Vec<R> {
    if from >= to {
        return Vec::new();
    }
    let mut others = Vec::new();
    for w in by.iter().filter(|w| w.copy != copy) {
        others.extend(clip(&w.ranges, from, to));
    }
    let mut joined = Vec::new();
    join_ranges(&mut joined, others);
    match by.iter().find(|w| w.copy == copy) {
        Some(own) => subtract(&joined, &own.ranges),
        None => joined,
    }
}

/// `refreshes` less the ranges the card plan (copy, at, to) serves: what is
/// sent from title memory alone. Pieces keep the refresh's copy and span.
pub(super) fn leftover(refreshes: &[Refreshed], planned: &[(u64, usize, usize)]) -> Vec<Refreshed> {
    let mut out = Vec::new();
    for &(copy, span, from, to) in refreshes {
        let cut: Vec<R> = planned.iter().filter(|p| p.0 == copy).map(|p| (p.1, p.2)).collect();
        for (a, e) in subtract(&[(from, to)], &cut) {
            out.push((copy, span, a, e));
        }
    }
    out
}

fn count(path: usize, under: u64, uncovered: u64) {
    READS[path][0].fetch_add(1, Ordering::Relaxed);
    READS[path][1].fetch_add(under, Ordering::Relaxed);
    if uncovered > 0 {
        READS[path][2].fetch_add(1, Ordering::Relaxed);
        READS[path][3].fetch_add(uncovered, Ordering::Relaxed);
    }
}

/// After the submission's waits, before its refreshes: every read of title
/// bytes its lists make, under other copies' writes in the air, minus what
/// `planned` serves on the card.
pub(super) fn scan(runs: &[&HostList], planned: &[FromWriter], taken: impl Fn(&HostList, usize) -> bool) {
    if !crate::perf::hazard_scan() {
        return;
    }
    let start = Instant::now();
    let mut wait_ns = 0;
    scan_lists(runs, planned, taken, &mut wait_ns);
    SCAN_NS.fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
    TAKE_LOCK_NS.fetch_add(wait_ns, Ordering::Relaxed);
    WHOLE[0].fetch_add(1, Ordering::Relaxed);
}

fn scan_lists(runs: &[&HostList], planned: &[FromWriter], taken: impl Fn(&HostList, usize) -> bool, wait_ns: &mut u64) {
    let by = line().by_copy.clone();
    if by.is_empty() {
        return;
    }
    let plan: Vec<(u64, usize, usize)> = planned.iter().map(|(to, _, at, len)| (to.id(), *at, *at + *len)).collect();
    let mut seen = std::collections::HashSet::new();
    let other = |copy: u64, from: usize, to: usize, path: usize| {
        let under = under_ranges(&by, copy, from, to);
        if !under.is_empty() {
            count(path, total(&under), total(&under));
        }
    };
    for list in runs {
        for (i, step) in list.deferred().copies.iter().enumerate() {
            match step {
                Step::Refresh(shadow, at, len) if !shadow.in_place() => {
                    if !seen.insert((shadow.id(), *at, *len)) {
                        continue;
                    }
                    let path = take_tag(shadow.id(), *at, *len, wait_ns);
                    let under = under_ranges(&by, shadow.id(), *at, *at + *len);
                    if under.is_empty() {
                        continue;
                    }
                    let cut: Vec<R> = plan.iter().filter(|p| p.0 == shadow.id()).map(|p| (p.1, p.2)).collect();
                    let open = subtract(&under, &cut);
                    count(path, total(&under), total(&open));
                    WHOLE[1].fetch_add(1, Ordering::Relaxed);
                    WHOLE[2].fetch_add(*len as u64, Ordering::Relaxed);
                    WHOLE[3].fetch_add(total(&under), Ordering::Relaxed);
                    WHOLE[4].fetch_add(total(&under) - total(&open), Ordering::Relaxed);
                }
                Step::GpuWrite(shadow, at, len) => other(shadow.id(), *at, *at + *len, 3),
                Step::Host(_, (from, to)) => other(u64::MAX, *from, *to, 3),
                // (Those the card does read what the card holds: not counted.)
                Step::Fill(_, src, n, _) | Step::Copy(_, src, n) if !taken(list, i) => other(u64::MAX, *src, *src + *n, 4),
                Step::Plane((from, to), _) => other(u64::MAX, *from, *to, 4),
                _ => {}
            }
        }
    }
}

/// Views picked from the heap (declared or looked at): under others, never
/// covered by a plan (a plan refuses them).
pub(super) fn picked(ranges: &crate::picked::Ranges) {
    if !crate::perf::hazard_scan() {
        return;
    }
    let by = line().by_copy.clone();
    for (shadow, at, len) in ranges.written.iter().chain(&ranges.looked) {
        let under = under_ranges(&by, shadow.id(), *at, *at + *len);
        if !under.is_empty() {
            count(5, total(&under), total(&under));
        }
    }
}

/// Just before the plan is sent: moves since the plan, and pieces of it no
/// longer under any other copy's writes.
pub(super) fn at_send(plan: &FromWriters) {
    if !crate::perf::hazard_scan() {
        return;
    }
    let by = line().by_copy.clone();
    SEND[0].fetch_add(1, Ordering::Relaxed);
    let now = line_moves();
    if now != plan.3 {
        SEND[1].fetch_add(1, Ordering::Relaxed);
        SEND[2].fetch_add(now.wrapping_sub(plan.3), Ordering::Relaxed);
    }
    for (to, _, at, len) in &plan.0 {
        SEND[5].fetch_add(*len as u64, Ordering::Relaxed);
        if under_ranges(&by, to.id(), *at, *at + *len).is_empty() {
            SEND[3].fetch_add(1, Ordering::Relaxed);
            SEND[4].fetch_add(*len as u64, Ordering::Relaxed);
        }
    }
}

/// The frame line.
pub(super) fn log(frames: f64) {
    let drain = |s: &AtomicU64| s.swap(0, Ordering::Relaxed);
    let whole = WHOLE.each_ref().map(drain);
    let send = SEND.each_ref().map(drain);
    let fix = FIX.each_ref().map(drain);
    let dropped = DROPPED.each_ref().map(drain);
    let reads = READS.each_ref().map(|r| r.each_ref().map(drain));
    let [scan, take, tag] = [&SCAN_NS, &TAKE_LOCK_NS, &TAG_LOCK_NS].map(drain);
    if !crate::perf::hazard_scan() {
        return;
    }
    if whole[0] > 0 || tag > 0 {
        let ms = |ns: u64| ns as f64 / 1_000_000.0 / frames;
        // Scan includes the take-side waits. Refresh threads' waits can overlap it.
        tracing::info!(target: "victory_gpu::hazard",
            "hazard scan per frame (ms): scan {:.3}, tags lock {:.3}, calls {} (take {:.3}, tag {:.3})",
            ms(scan), ms(take + tag), whole[0], ms(take), ms(tag));
    }
    if whole[0] == 0 && send[0] == 0 {
        return;
    }
    let f = |n: u64| n as f64 / frames;
    let kb = |n: u64| n as f64 / 1024.0 / frames;
    let per: Vec<String> = PATHS
        .iter()
        .zip(&reads)
        .map(|(name, r)| format!("{name} {:.2} ({:.1} KB) uncovered {:.2} ({:.1} KB)", f(r[0]), kb(r[1]), f(r[2]), kb(r[3])))
        .collect();
    let unc: u64 = reads.iter().map(|r| r[3]).sum();
    tracing::info!(
        target: "victory_gpu::hazard",
        "hazard per frame (mod42diag; mode {}, cap {}): UNCOVERED {:.1} KB under other copies' writes with no card plan; reads under \
         others by path (count (bytes) uncovered count (bytes)): {}; whole resends from title memory over in-flight bytes: {:.2} \
         ({:.1} KB of step, {:.1} KB under flights, {:.1} KB of that on a plan); plans sent {:.2}, {:.2} stale at send ({:.2} landings \
         between plan and send), {:.2} pieces ({:.1} of {:.1} KB) no longer under others at send; marks dropped by the pre-refresh \
         fence look {:.2} ({:.1} KB); {:.2} scans; fix (mod42): {:.2} fill/copy waits for {:.2} reads, resends split around flights          {:.2} pieces ({:.1} KB left to plan/landing), {:.1} KB still sent whole under flights",
        refresh_from_writers_mode(),
        late_most_asked(),
        unc as f64 / 1024.0 / frames,
        per.join("; "),
        f(whole[1]),
        kb(whole[2]),
        kb(whole[3]),
        kb(whole[4]),
        f(send[0]),
        f(send[1]),
        f(send[2]),
        f(send[3]),
        kb(send[4]),
        kb(send[5]),
        f(dropped[0]),
        kb(dropped[1]),
        f(whole[0]),
        f(fix[0]),
        f(fix[1]),
        f(fix[2]),
        kb(fix[3]),
        kb(fix[4]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cw(copy: u64, ranges: &[R]) -> CopyWrites {
        CopyWrites { copy, span: (0, 1 << 20), ranges: ranges.to_vec() }
    }

    #[test]
    fn subtract_cuts_pieces_out_of_ranges() {
        assert_eq!(subtract(&[(0, 100)], &[(10, 20), (50, 60)]), vec![(0, 10), (20, 50), (60, 100)]);
        assert_eq!(subtract(&[(0, 100)], &[(0, 100)]), vec![]);
        assert_eq!(subtract(&[(0, 10), (20, 30)], &[(5, 25)]), vec![(0, 5), (25, 30)]);
        assert_eq!(subtract(&[(0, 10)], &[]), vec![(0, 10)]);
        assert_eq!(total(&[(0, 10), (20, 25)]), 15);
    }

    #[test]
    fn clip_keeps_what_lies_inside() {
        assert_eq!(clip(&[(0, 10), (20, 30), (40, 50)], 5, 45), vec![(5, 10), (20, 30), (40, 45)]);
        assert_eq!(clip(&[(0, 10)], 10, 20), vec![]);
    }

    #[test]
    fn under_ranges_are_other_copies_less_the_copys_own() {
        let by = [cw(1, &[(100, 200)]), cw(2, &[(150, 300)]), cw(3, &[(0, 10)])];
        assert_eq!(under_ranges(&by, 1, 0, 1000), vec![(0, 10), (200, 300)]);
        assert_eq!(under_ranges(&by, 9, 120, 160), vec![(120, 160)]);
        assert_eq!(under_ranges(&by, 9, 400, 500), vec![]);
        assert_eq!(under_ranges(&by, 9, 5, 5), vec![]);
    }

    #[test]
    fn leftover_is_the_refresh_less_the_plan_of_its_copy() {
        let r: Vec<Refreshed> = vec![(1, (0, 1000), 100, 400), (2, (0, 1000), 100, 400)];
        let planned = [(1u64, 150usize, 200usize), (1, 300, 500), (7, 0, 1000)];
        let left = leftover(&r, &planned);
        assert_eq!(left, vec![(1, (0, 1000), 100, 150), (1, (0, 1000), 200, 300), (2, (0, 1000), 100, 400)]);
        assert_eq!(leftover(&r, &[(1, 0, 1000), (2, 0, 1000)]), vec![]);
    }

    #[test]
    fn resend_cut_is_what_other_flights_write_less_the_busy() {
        let by = [cw(1, &[(100, 200)]), cw(2, &[(150, 300)])];
        // Copy 1 resends 0..400: copy 2's bytes outside its own writes, 150..300 less 100..200 own.
        assert_eq!(resend_cut(&by, 1, 0, 400, &[]), vec![(200, 300)]);
        assert_eq!(resend_cut(&by, 9, 0, 400, &[(120, 180)]), vec![(100, 120), (180, 300)]);
        assert_eq!(resend_cut(&by, 9, 300, 400, &[]), vec![]);
    }

    #[test]
    fn fill_copy_reads_keep_only_those_under_other_writes() {
        let by = [cw(1, &[(100, 200)])];
        let r = fill_copy_reads(&by, [(0, 50), (150, 10), (190, 100), (300, 0), (200, 5)]);
        assert_eq!(r, vec![(u64::MAX, (0, 0), 150, 160), (u64::MAX, (0, 0), 190, 290)]);
        assert!(fill_copy_reads(&[], [(0, 50)]).is_empty());
    }

    #[cfg(feature = "diagnostics")]
    #[test]
    fn hazard_scan_live_flip_keeps_refresh_and_fill_copy_decisions() {
        const CHILD: &str = "VICTORY_TEST_HAZARD_SCAN_CHILD";
        // Isolate the live switch, counters and simulated flights from other tests.
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "host::hazard::tests::hazard_scan_live_flip_keeps_refresh_and_fill_copy_decisions", "--nocapture"])
                .env(CHILD, "1")
                .env_remove("VICTORY_HAZARD_SCAN")
                .env("VICTORY_REFRESH_FROM_WRITERS", "1")
                .env("VICTORY_LATE_WAIT", "0")
                .env("VICTORY_RELAY", "0")
                .output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && stdout.contains("1 passed;"), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
            return;
        }
        let flip = |value| modmenu::apply(modmenu::parse_change("hazard_scan", value).unwrap()).unwrap();
        assert_eq!(modmenu::switch_value("hazard_scan").as_deref(), Some("1"));
        let host = host().expect("a D3D12 device: no game or GPU submission");
        let shadow = crate::shadow::hazard_test_shadow(host, 0x10000, 0x10000);
        let at = 0x1ff00;
        let run = |on| {
            line().by_copy = vec![cw(shadow.id() + 1, &[(at, at + 0x100)])];
            let list = host.new_list().unwrap();
            shadow.refresh_as(&list, at as u64, 0x200, 2);
            list.defer_copy(0x30000 as *mut u8, at as *const u8, 0x20);
            assert!(matches!(&list.deferred().copies[..], [Step::Refresh(s, a, 0x100), Step::Copy(_, src, 0x20)]
                if s.id() == shadow.id() && *a == at && *src == at));
            assert_eq!(crate::host::resend_cut(shadow.id(), at, at + 0x100, &[], true), vec![(at, at + 0x100)]);
            assert!(crate::host::resend_cut(shadow.id(), at, at + 0x100, &[], false).is_empty());
            let ranges = crate::picked::Ranges { written: vec![], looked: vec![(shadow.clone(), at, 0x100)] };
            let plan = (vec![], host.make_prelude().unwrap(), 0, line_moves());
            let n = u64::from(on);
            let before = |s: &AtomicU64| s.load(Ordering::Relaxed);
            let picks = before(&READS[5][0]);
            let sends = before(&SEND[0]);
            let scans = before(&WHOLE[0]);
            let tags = before(&READS[2][0]);
            let waits = before(&FIX[0]);
            let marks = before(&DROPPED[0]);
            let fence_looks = before(&FENCE_LOOKS[2]);
            let bytes = std::cell::Cell::new(0);
            fence_let_go(u64::MAX, || {
                bytes.set(0x100);
                bytes.get()
            });
            assert_eq!(before(&FENCE_LOOKS[2]), fence_looks + 1);
            assert_eq!(bytes.get(), if on { 0x100 } else { 0 }, "dropped bytes are computed only with the observer on");
            scan(&[&list], &[], |_, _| false);
            picked(&ranges);
            at_send(&plan);
            assert!(host.fill_copy_wait::<false>(&mut 0, &[&list], None, true, None));
            assert_eq!(before(&WHOLE[0]) - scans, n, "scans");
            assert_eq!(before(&READS[2][0]) - tags, n, "refresh path tag");
            assert_eq!(before(&FIX[0]) - waits, n, "fill/copy wait count");
            assert_eq!(before(&READS[5][0]) - picks, n, "picked count");
            assert_eq!(before(&SEND[0]) - sends, n, "send count");
            assert_eq!(before(&DROPPED[0]) - marks, n, "dropped mark count");
        };
        run(true);
        // Leave an outstanding tag that only the old enabled interval saw.
        tag(77, at, 0x100, 2);
        flip("0");
        assert_eq!(modmenu::switch_value("hazard_scan").as_deref(), Some("0"));
        assert!(TAGS.lock().unwrap().is_none(), "off flip kept old tags");
        let read = |s: &AtomicU64| s.load(Ordering::Relaxed);
        let fixes = read(&FIX[2]);
        let timers = [&SCAN_NS, &TAKE_LOCK_NS, &TAG_LOCK_NS];
        let before = timers.map(read);
        run(false);
        assert_eq!(read(&FIX[2]), fixes, "resend split count");
        assert_eq!(timers.map(read), before, "off path recorded timings");
        assert!(TAGS.lock().unwrap().as_ref().is_none_or(|tags| tags.is_empty()), "off refresh recorded a tag");
        flip("1");
        assert_eq!(modmenu::switch_value("hazard_scan").as_deref(), Some("1"));
        let mut wait_ns = 0;
        assert_eq!(take_tag(77, at, 0x100, &mut wait_ns), 0, "old tag survived the flip");
        tag(77, 10, 20, 2);
        assert_eq!(take_tag(77, 10, 20, &mut wait_ns), 2);
        assert_eq!(take_tag(77, 10, 20, &mut wait_ns), 0);
        assert_eq!(take_tag(78, 10, 20, &mut wait_ns), 0);
        run(true);
    }
}
