//! STRETCH-CAP.md: the mesh stretch above 32 lists in flight.
//!
//! `VICTORY_STRETCH_CHECK=1` (live `stretch_check`, default 0) counts, per
//! frame, each class of read that can give a copy title bytes from before a
//! flight in the air landed, the only thing that grows with the cap:
//!
//! - `exact`: bytes a refresh left in a copy ([`crate::shadow::Shadow::update`])
//!   under other copies' writes in the air and not copied over by this
//!   submission's card plan, kept as they were sent and compared with title
//!   memory once every flight older than the submission has landed (what
//!   the CPU path, waiting for them, would have sent). `stale` = bytes that
//!   differ: the copy held another frame's bytes for this submission's draws.
//!   Split by how they went: plain sends, resends of card marks, and resends
//!   of marks only the second fence look let go ("dropped marks").
//! - `plans at send`: card plans whose line moved after their last check,
//!   and plans whose writer copies the title wrote since (the copy then puts
//!   the writer's older bytes over newer title bytes).
//! - `dropped marks`: marks let go only by the fence look just before the
//!   refreshes (`fence_let_go`).
//! - `cut lock missed`: whole-resend cuts skipped because the line was busy
//!   (`resend_cut`'s `try_lock`).
//! - `narrow let through`: submissions whose CPU reads the full declared
//!   writes in the air would have held but the narrowed set
//!   (`VICTORY_LAZY_NARROW`) let go.
//!
//! `VICTORY_STRETCH_FIX` (live `stretch_fix`, default 0): `1` marks are let
//! go only by the submission's first fence look, and the resend cut waits
//! briefly for a busy line instead of skipping; `2` also checks the CPU
//! reads against the full declared writes, not the narrowed set.

use super::*;
use std::sync::atomic::AtomicU64;

type R = (usize, usize);

/// Pieces larger than this are not kept (counted).
const PIECE_MOST: usize = 1 << 20;
/// Bytes kept in all.
const KEPT_MOST: usize = 32 << 20;

/// Whether the check is on.
#[inline]
pub(crate) fn on() -> bool {
    crate::perf::STRETCH_CHECK.now() == 1
}

/// The fix level in effect (0 off).
#[inline]
pub(crate) fn fix() -> usize {
    crate::perf::STRETCH_FIX.now()
}

struct Note {
    copy: u64,
    /// Title bytes as left in the copy, per piece (at, bytes).
    pieces: Vec<(usize, Vec<u8>)>,
    /// The submission whose refresh sent them.
    upto: u64,
    /// 0 plain, 1 resent card marks, 2 marks only the second fence look let go.
    class: usize,
    /// The submission's plan is known.
    resolved: bool,
}

static NOTES: Mutex<Vec<Note>> = Mutex::new(Vec::new());
static KEPT: AtomicU64 = AtomicU64::new(0);
static RESOLVED: AtomicU64 = AtomicU64::new(0);

const CLASSES: [&str; 3] = ["plain", "mark resend", "dropped mark"];

/// Per class: pieces noted, bytes noted, pieces checked, pieces stale, bytes stale.
static EXACT: [[AtomicU64; 5]; 3] = [const { [const { AtomicU64::new(0) }; 5] }; 3];
/// 0 bytes covered by the plan, 1 pieces too big, 2 notes missed (line busy or full), 3 unreadable.
static EXACT_LEFT: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// 0 plans sent, 1 moved since the check, 2 writers the title wrote (bytes), 3 their bytes,
/// 4 writers with only their page written or unknown.
static SEND: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// 0 dropped marks, 1 their bytes, 2 cut lock missed, 3 cut lock waited for (fix),
/// 4 submissions looked at for narrow, 5 narrow let through.
static OTHER: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

thread_local! {
    /// A mark of the update on this thread was let go only by the second look.
    static DROPPED_HERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `fence_let_go` counted a mark of `bytes`.
pub(crate) fn dropped(bytes: usize) {
    if !on() {
        return;
    }
    OTHER[0].fetch_add(1, Ordering::Relaxed);
    OTHER[1].fetch_add(bytes as u64, Ordering::Relaxed);
    DROPPED_HERE.with(|d| d.set(true));
}

/// Before a [`crate::shadow::Shadow::update`]'s sends.
pub(crate) fn update_begins() {
    DROPPED_HERE.with(|d| d.set(false));
}

/// The line, tried for a short while (refreshes may run where the line is
/// held: never a blocking take).
fn line_soon(spins: u32) -> Option<std::sync::MutexGuard<'static, Line>> {
    for i in 0..=spins {
        if let Ok(line) = LINE.try_lock() {
            return Some(line);
        }
        if i < spins {
            std::thread::yield_now();
        }
    }
    None
}

/// `resend_cut`'s take of the line: with the fix, a short wait instead of a skip.
pub(super) fn cut_line() -> Option<std::sync::MutexGuard<'static, Line>> {
    if let Ok(line) = LINE.try_lock() {
        return Some(line);
    }
    let fixed = fix() >= 1;
    let line = if fixed { line_soon(2000) } else { None };
    if on() {
        OTHER[if line.is_some() { 3 } else { 2 }].fetch_add(1, Ordering::Relaxed);
    }
    line
}

/// After [`crate::shadow::Shadow::update`] of `[from, to)` of `copy`, `busy` left alone:
/// the bytes under other copies' writes in the air, as the copy now holds them.
pub(crate) fn note(copy: u64, from: usize, to: usize, busy: &[R], had_marks: bool) {
    let dropped = DROPPED_HERE.with(|d| d.replace(false));
    let pieces = {
        let Some(line) = line_soon(200) else {
            EXACT_LEFT[2].fetch_add(1, Ordering::Relaxed);
            return;
        };
        if line.by_copy.is_empty() {
            return;
        }
        hazard::resend_cut(&line.by_copy, copy, from, to, busy)
    };
    if pieces.is_empty() {
        return;
    }
    let class = if dropped {
        2
    } else if had_marks {
        1
    } else {
        0
    };
    let mut kept = Vec::with_capacity(pieces.len());
    let mut bytes = 0usize;
    for (a, e) in pieces {
        let n = e - a;
        if n > PIECE_MOST || KEPT.load(Ordering::Relaxed) as usize + n > KEPT_MOST {
            EXACT_LEFT[1].fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let mut b = vec![0u8; n];
        if !read_into(a as *const u8, &mut b) {
            EXACT_LEFT[3].fetch_add(1, Ordering::Relaxed);
            continue;
        }
        bytes += n;
        kept.push((a, b));
    }
    if kept.is_empty() {
        return;
    }
    EXACT[class][0].fetch_add(kept.len() as u64, Ordering::Relaxed);
    EXACT[class][1].fetch_add(bytes as u64, Ordering::Relaxed);
    KEPT.fetch_add(bytes as u64, Ordering::Relaxed);
    let upto = crate::shadow::prepared();
    let resolved = upto <= RESOLVED.load(Ordering::Acquire);
    NOTES.lock().unwrap_or_else(|e| e.into_inner()).push(Note { copy, pieces: kept, upto, class, resolved });
}

/// Submission `number`'s plan is sent (or it has none): what it copies over
/// is not what its draws read.
pub(crate) fn submitted(number: u64, plan: Option<&FromWriters>) {
    RESOLVED.fetch_max(number, Ordering::AcqRel);
    let mut notes = NOTES.lock().unwrap_or_else(|e| e.into_inner());
    if notes.is_empty() {
        return;
    }
    let planned: Vec<(u64, usize, usize)> =
        plan.map(|p| p.0.iter().map(|(to, _, at, len)| (to.id(), *at, *at + *len)).collect()).unwrap_or_default();
    let mut freed = 0u64;
    for n in notes.iter_mut().filter(|n| !n.resolved && n.upto <= number) {
        n.resolved = true;
        if planned.is_empty() || n.upto != number {
            continue;
        }
        let mut left = Vec::new();
        for (at, bytes) in std::mem::take(&mut n.pieces) {
            let cut: Vec<R> =
                planned.iter().filter(|p| p.0 == n.copy).map(|p| (p.1, p.2)).collect();
            let keep = hazard::subtract(&[(at, at + bytes.len())], &{
                let mut c = cut;
                c.sort_unstable();
                c
            });
            let kept: usize = keep.iter().map(|r| r.1 - r.0).sum();
            freed += (bytes.len() - kept) as u64;
            EXACT_LEFT[0].fetch_add((bytes.len() - kept) as u64, Ordering::Relaxed);
            for (a, e) in keep {
                left.push((a, bytes[a - at..e - at].to_vec()));
            }
        }
        n.pieces = left;
    }
    if freed > 0 {
        KEPT.fetch_sub(freed.min(KEPT.load(Ordering::Relaxed)), Ordering::Relaxed);
    }
    notes.retain(|n| !n.pieces.is_empty());
}

/// At a submission's start: notes whose older flights have all landed are
/// compared with title memory now.
pub(crate) fn check() {
    let (oldest, floor) = {
        let Some(line) = line_soon(200) else { return };
        let oldest = line.line.iter().filter_map(|l| if let Late::Run(f) = l { Some(f.number) } else { None }).min();
        (oldest.unwrap_or(u64::MAX), LANDING_FLOOR.load(Ordering::Acquire))
    };
    let mut notes = NOTES.lock().unwrap_or_else(|e| e.into_inner());
    if notes.is_empty() {
        return;
    }
    let mut freed = 0u64;
    notes.retain(|n| {
        if !n.resolved || oldest < n.upto || floor < n.upto {
            return true;
        }
        let c = &EXACT[n.class];
        for (at, bytes) in &n.pieces {
            freed += bytes.len() as u64;
            let mut now = vec![0u8; bytes.len()];
            if !read_into(*at as *const u8, &mut now) {
                EXACT_LEFT[3].fetch_add(1, Ordering::Relaxed);
                continue;
            }
            c[2].fetch_add(1, Ordering::Relaxed);
            let differ = now.iter().zip(bytes).filter(|(a, b)| a != b).count();
            if differ > 0 {
                c[3].fetch_add(1, Ordering::Relaxed);
                c[4].fetch_add(differ as u64, Ordering::Relaxed);
            }
        }
        false
    });
    // Notes that cannot be resolved any more (a lost submission) do not pile up.
    if notes.len() > 8192 {
        let drop = notes.len() - 8192;
        for n in notes.drain(..drop) {
            freed += n.pieces.iter().map(|p| p.1.len() as u64).sum::<u64>();
            EXACT_LEFT[2].fetch_add(1, Ordering::Relaxed);
        }
    }
    drop(notes);
    if freed > 0 {
        KEPT.fetch_sub(freed.min(KEPT.load(Ordering::Relaxed)), Ordering::Relaxed);
    }
}

/// Just before a plan is sent.
pub(crate) fn at_send(plan: &FromWriters) {
    use crate::shadow::TitleWrote;
    SEND[0].fetch_add(1, Ordering::Relaxed);
    if line_moves() != plan.3 {
        SEND[1].fetch_add(1, Ordering::Relaxed);
    }
    for (_, writer, at, len) in &plan.0 {
        match writer.title_wrote_in(*at, *len) {
            TitleWrote::Untouched => {}
            TitleWrote::Bytes => {
                SEND[2].fetch_add(1, Ordering::Relaxed);
                SEND[3].fetch_add(*len as u64, Ordering::Relaxed);
            }
            TitleWrote::PageNotBytes | TitleWrote::Unknown => {
                SEND[4].fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// The CPU reads of `runs` against the full declared writes in the air and
/// the narrowed set.
pub(crate) fn narrow(runs: &[&HostList]) {
    if !lazy::narrow() {
        return;
    }
    let (full, narrow) = {
        let Some(line) = line_soon(200) else { return };
        if line.written.is_empty() {
            return;
        }
        (line.written.clone(), line.narrow.clone())
    };
    OTHER[4].fetch_add(1, Ordering::Relaxed);
    if blocked_by(&full, runs, false).is_some() && blocked_by(&narrow, runs, false).is_none() {
        OTHER[5].fetch_add(1, Ordering::Relaxed);
    }
}

/// The frame line (`victory_gpu::host`).
pub(crate) fn log(frames: f64) {
    let drain = |s: &AtomicU64| s.swap(0, Ordering::Relaxed);
    let exact = EXACT.each_ref().map(|c| c.each_ref().map(drain));
    let left = EXACT_LEFT.each_ref().map(drain);
    let send = SEND.each_ref().map(drain);
    let other = OTHER.each_ref().map(drain);
    if !on() || frames <= 0.0 {
        return;
    }
    let f = |n: u64| n as f64 / frames;
    let kb = |n: u64| n as f64 / 1024.0 / frames;
    let stale: u64 = exact.iter().map(|c| c[4]).sum();
    let per: Vec<String> = CLASSES
        .iter()
        .zip(&exact)
        .map(|(name, c)| {
            format!("{name} noted {:.2} ({:.1} KB) checked {:.2} STALE {:.2} ({:.2} KB)", f(c[0]), kb(c[1]), f(c[2]), f(c[3]), kb(c[4]))
        })
        .collect();
    tracing::info!(
        "stretch check per frame (VICTORY_STRETCH_CHECK; mode {}, cap {}, resend_split {}, fix {}): STALE {:.2} KB in copies for their \
         draws (title bytes sent under other copies' writes in the air, off the card plan, unlike title memory once the flights \
         ahead landed); {}; covered by the plan {:.1} KB, too big {:.2}, missed {:.2}, unreadable {:.2}, kept {} KB; plans at send \
         {:.2}: MOVED since check {:.2}, TITLE WROTE writer bytes {:.2} ({:.1} KB), page/unknown {:.2}; DROPPED marks {:.2} ({:.1} KB); \
         cut LOCK MISSED {:.2} (waited {:.2}); NARROW let through {:.2} of {:.2} submissions",
        refresh_from_writers_mode(),
        late_most_asked(),
        crate::perf::resend_split() as u8,
        fix(),
        kb(stale),
        per.join("; "),
        kb(left[0]),
        f(left[1]),
        f(left[2]),
        f(left[3]),
        KEPT.load(Ordering::Relaxed) / 1024,
        f(send[0]),
        f(send[1]),
        f(send[2]),
        kb(send[3]),
        f(send[4]),
        f(other[0]),
        kb(other[1]),
        f(other[2]),
        f(other[3]),
        f(other[5]),
        f(other[4]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_without_a_plan_is_resolved_whole() {
        let _lock = crate::host::fence_test_lock();
        NOTES.lock().unwrap().clear();
        let mut title = vec![7u8; 64];
        let at = title.as_mut_ptr() as usize;
        NOTES.lock().unwrap().push(Note { copy: 9, pieces: vec![(at, title.clone())], upto: u64::MAX - 1, class: 0, resolved: false });
        // No plan for that copy: kept whole and resolved.
        submitted(u64::MAX - 1, None);
        let notes = NOTES.lock().unwrap();
        assert_eq!(notes.len(), 1);
        assert!(notes[0].resolved);
        assert_eq!(notes[0].pieces[0].1.len(), 64);
        drop(notes);
        NOTES.lock().unwrap().clear();
    }

    #[test]
    fn subtract_leaves_the_unplanned_edges() {
        assert_eq!(hazard::subtract(&[(0, 100)], &[(10, 20), (50, 60)]), vec![(0, 10), (20, 50), (60, 100)]);
    }
}
