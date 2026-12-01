//! Plans made again (HACKS1-REFUTE-REPLAN): what the count of
//! `VICTORY_REPLAN_COUNT` keeps, and the switches' one place.
//!
//! A submission's plan of [`crate::host`]'s `refresh_from_writers` is made
//! again once when the line moved after it (`LINE_MOVES`). The count says,
//! per frame, what became of those plans (sent, nothing under others any
//! more, waited), how many of the sent ones followed a rebuild of the line,
//! and for those the exposure of refute finding P0-1: bytes the first plan
//! gave the refreshed copy that the second one no longer does, of which the
//! ones a landing wrote into title memory *after the submission's standing
//! write-watch asking began*, through the title's own address, so that the
//! journal that answers the refresh says nothing of them (`watch::landing`
//! notes guards and a frame, never the journal). That count is address
//! overlap: an **upper bound**, not bytes. The count that says a wrong byte
//! stood is the second one: after the submission's last refreshes
//! (`batch.flush()`), the reader copy's CPU side of each dropped range is
//! compared with title memory by bytes ([`Replan::compared`],
//! `Shadow::stale_against_title`), split by what the journal or the marks
//! knew ([`StaleKind`]), with the copy and size of the stale ones logged. It
//! changes nothing: off (the default) is one cold load of the switch where a
//! hook is reached.
//!
//! [`Replan`] holds all of it so a test can use a private one; the game's is
//! [`GLOBAL`].

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// `VICTORY_REPLAN_COUNT` on (read at launch, or set live).
pub(crate) fn counting() -> bool {
    crate::perf::REPLAN_COUNT.on()
}

/// `VICTORY_REPLAN_ASK` on: the write watch is asked again after every plan
/// made again (P0-1).
pub(crate) fn ask() -> bool {
    crate::perf::REPLAN_ASK.on()
}

/// `VICTORY_REPLAN_TAKE` on: the relay's take of flights out of the line
/// leaves the line's move counter alone (E1); its rebuild still moves it.
pub(crate) fn take_left_out() -> bool {
    crate::perf::REPLAN_TAKE.on()
}

/// Why the line's move counter went up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bump {
    /// The relay took flights out of the line.
    Take = 0,
    /// The relay's rebuild of what is in the air after a landing.
    Rebuild = 1,
    /// A settle without the relay emptied the line.
    Settle = 2,
}

/// A piece of a plan: the refreshed copy's id, the title address, the bytes.
pub(crate) type Piece = (u64, usize, usize);

/// What became of a plan made again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Again {
    Send,
    Nothing,
    Wait,
}

// Slots of the frame line's tally.
pub(crate) const AGAIN_SEND: usize = 0;
pub(crate) const AGAIN_NOTHING: usize = 1;
pub(crate) const AGAIN_WAIT: usize = 2;
pub(crate) const SEND_AFTER_REBUILD: usize = 3;
pub(crate) const SEND_AFTER_TAKE: usize = 4;
pub(crate) const SEND_AFTER_SETTLE: usize = 5;
pub(crate) const DROPPED_PIECES: usize = 6;
pub(crate) const DROPPED_BYTES: usize = 7;
pub(crate) const EXPOSED_PLANS: usize = 8;
pub(crate) const EXPOSED_PIECES: usize = 9;
pub(crate) const EXPOSED_BYTES: usize = 10;
pub(crate) const TAKES: usize = 11;
pub(crate) const REBUILDS: usize = 12;
pub(crate) const SETTLES: usize = 13;
pub(crate) const TAKES_LEFT_OUT: usize = 14;
pub(crate) const ASKS_AGAIN: usize = 15;
pub(crate) const CHECKS: usize = 16;
pub(crate) const CHECK_US: usize = 17;
pub(crate) const BLOCKED: usize = 18;
pub(crate) const BLOCKED_US: usize = 19;
pub(crate) const LOG_FULL: usize = 20;
/// Dropped ranges compared by bytes, those not readable, bytes compared.
pub(crate) const COMPARED: usize = 21;
pub(crate) const UNREAD: usize = 22;
pub(crate) const COMPARED_BYTES: usize = 23;
/// Of them, the ones whose CPU side differs from title memory, and their bytes.
pub(crate) const STALE_PIECES: usize = 24;
pub(crate) const STALE_BYTES: usize = 25;
/// Stale pieces by [`StaleKind`] (four slots each), then their bytes.
pub(crate) const KIND_PIECES: usize = 26;
pub(crate) const KIND_BYTES: usize = 30;
const SLOTS: usize = 34;

/// What the standing asking and the marks knew of a range found stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StaleKind {
    /// The reader copy has a `card_ahead` mark on it: a refresh takes it
    /// whole from title memory or leaves the card's bytes.
    Marked = 0,
    /// The journal cannot answer for the range (not asked ahead): the kernel
    /// is asked at the refresh.
    Uncovered = 1,
    /// The journal noted a write to a page of it after the copy took it.
    Noted = 2,
    /// None of these: the only class that may be a wrong byte sent.
    None = 3,
}

impl StaleKind {
    pub(crate) const NAMES: [&'static str; 4] = ["marked", "uncovered", "noted", "none"];
}

/// What [`crate::shadow::Shadow::stale_against_title`] found: bytes of the
/// range (leaving out what shaders are writing) that differ, the first one's
/// title address, the bytes compared, and the class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StaleBytes {
    pub kind: StaleKind,
    pub bytes: usize,
    pub first: usize,
    pub compared: usize,
}

/// One stale range, for the log's top rows.
#[derive(Clone, Copy, Debug)]
struct Row {
    copy: u64,
    region: (u64, u64),
    at: usize,
    len: usize,
    stale: StaleBytes,
    exposed: bool,
}

/// Rows kept for the frame line (the most stale first).
const ROWS: usize = 8;

/// Landings kept between two askings (past it, the rest is counted as lost
/// to the log: [`LOG_FULL`]).
const LOG_MAX: usize = 8192;

pub(crate) struct Replan {
    tally: [AtomicU64; SLOTS],
    /// Moves of the line by [`Bump`], never reset.
    seen: [AtomicU64; 3],
    /// Landings into title memory since the last asking: `[at, end)`.
    log: Mutex<Vec<(usize, usize)>>,
    /// [`Replan::seen`] when the plan being checked was made.
    plan_seen: [AtomicU64; 3],
    /// The stalest ranges since the last frame line.
    rows: Mutex<Vec<Row>>,
}

pub(crate) static GLOBAL: Replan = Replan::new();

impl Replan {
    pub(crate) const fn new() -> Self {
        Self {
            tally: [const { AtomicU64::new(0) }; SLOTS],
            seen: [const { AtomicU64::new(0) }; 3],
            log: Mutex::new(Vec::new()),
            plan_seen: [const { AtomicU64::new(0) }; 3],
            rows: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn add(&self, slot: usize, n: u64) {
        self.tally[slot].fetch_add(n, Relaxed);
    }

    /// The tally since the last call, and zero again.
    pub(crate) fn take(&self) -> [u64; SLOTS] {
        std::array::from_fn(|i| self.tally[i].swap(0, Relaxed))
    }

    pub(crate) fn peek(&self, slot: usize) -> u64 {
        self.tally[slot].load(Relaxed)
    }

    /// The line's counter went up for `kind`.
    pub(crate) fn bumped(&self, kind: Bump) {
        self.seen[kind as usize].fetch_add(1, Relaxed);
        self.add(TAKES + kind as usize, 1);
    }

    fn seen_now(&self) -> [u64; 3] {
        std::array::from_fn(|i| self.seen[i].load(Relaxed))
    }

    /// A plan was made (under the line's lock): what has moved the line so
    /// far, for the check to compare with.
    pub(crate) fn plan_made(&self) {
        for (to, from) in self.plan_seen.iter().zip(self.seen_now()) {
            to.store(from, Relaxed);
        }
    }

    pub(crate) fn plan_seen(&self) -> [u64; 3] {
        std::array::from_fn(|i| self.plan_seen[i].load(Relaxed))
    }

    /// Shaders' bytes are going into title memory at `[at, at + len)` by the
    /// title's own address, which the journal of an asking never hears of.
    pub(crate) fn landed(&self, at: usize, len: usize) {
        let mut log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        if log.len() >= LOG_MAX {
            drop(log);
            self.add(LOG_FULL, 1);
        } else {
            log.push((at, at + len.max(1)));
        }
    }

    /// A write-watch asking began (`watch::ask_once`): what landed before it
    /// is in its journal, or in the bytes it compares.
    pub(crate) fn asked(&self) {
        self.log.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// A plan made again ended as `end`; `before` was the first plan, `after`
    /// the second (empty unless sent). `seen_at_plan` as [`Replan::plan_seen`]
    /// said when the first was made.
    pub(crate) fn again_ended(&self, end: Again, seen_at_plan: [u64; 3], before: &[Piece], after: &[Piece]) {
        match end {
            Again::Nothing => return self.add(AGAIN_NOTHING, 1),
            Again::Wait => return self.add(AGAIN_WAIT, 1),
            Again::Send => self.add(AGAIN_SEND, 1),
        }
        let now = self.seen_now();
        let moved = |kind: Bump| now[kind as usize] != seen_at_plan[kind as usize];
        self.add(
            if moved(Bump::Rebuild) {
                SEND_AFTER_REBUILD
            } else if moved(Bump::Settle) {
                SEND_AFTER_SETTLE
            } else {
                SEND_AFTER_TAKE
            },
            1,
        );
        let landed = self.log.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let e = exposure(before, after, &landed);
        self.add(DROPPED_PIECES, e.dropped_pieces);
        self.add(DROPPED_BYTES, e.dropped_bytes);
        if e.exposed_pieces > 0 {
            self.add(EXPOSED_PLANS, 1);
        }
        self.add(EXPOSED_PIECES, e.exposed_pieces);
        self.add(EXPOSED_BYTES, e.exposed_bytes);
    }

    /// The ranges of the first plan that the second no longer holds, for the
    /// same copy: `(copy, at, len, exposed)`, `exposed` if a landing since the
    /// asking began touches it (the upper bound's test).
    pub(crate) fn dropped_ranges(&self, before: &[Piece], after: &[Piece]) -> Vec<(u64, usize, usize, bool)> {
        let landed = self.log.lock().unwrap_or_else(|e| e.into_inner()).clone();
        dropped(before, after, &landed)
    }

    /// A dropped range `[at, at + len)` of reader copy `copy` (title region
    /// `region`: start, length) compared with title memory after the last
    /// refreshes: `found` is `None` if it could not be read.
    pub(crate) fn compared(&self, copy: u64, region: (u64, u64), at: usize, len: usize, exposed: bool, found: Option<StaleBytes>) {
        let Some(stale) = found else {
            return self.add(UNREAD, 1);
        };
        self.add(COMPARED, 1);
        self.add(COMPARED_BYTES, stale.compared as u64);
        if stale.bytes == 0 {
            return;
        }
        self.add(STALE_PIECES, 1);
        self.add(STALE_BYTES, stale.bytes as u64);
        self.add(KIND_PIECES + stale.kind as usize, 1);
        self.add(KIND_BYTES + stale.kind as usize, stale.bytes as u64);
        let mut rows = self.rows.lock().unwrap_or_else(|e| e.into_inner());
        rows.push(Row { copy, region, at, len, stale, exposed });
        rows.sort_by_key(|r| std::cmp::Reverse(r.stale.bytes));
        rows.truncate(ROWS);
    }

    /// The rows since the last call (the stalest first).
    fn take_rows(&self) -> Vec<Row> {
        std::mem::take(&mut *self.rows.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// With the first plan's moves as [`Replan::plan_made`] kept them.
    pub(crate) fn again_ended_here(&self, end: Again, before: &[Piece], after: &[Piece]) {
        self.again_ended(end, self.plan_seen(), before, after);
    }
}

/// The ranges of `before` the plan `after` does not hold for the same copy:
/// `(copy, at, len, exposed)`, `exposed` if `landed` touches the range.
pub(crate) fn dropped(before: &[Piece], after: &[Piece], landed: &[(usize, usize)]) -> Vec<(u64, usize, usize, bool)> {
    let landed = joined(landed.to_vec());
    let mut out = Vec::new();
    for &(copy, at, len) in before {
        let kept = joined(after.iter().filter(|p| p.0 == copy).map(|p| (p.1, p.1 + p.2)).collect());
        for r in minus((at, at + len), &kept) {
            let exposed = total(&minus(r, &landed)) != (r.1 - r.0) as u64;
            out.push((copy, r.0, r.1 - r.0, exposed));
        }
    }
    out
}

/// What a second plan no longer gives, and of that what landings the
/// asking's journal never heard of touched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Exposure {
    pub dropped_pieces: u64,
    pub dropped_bytes: u64,
    pub exposed_pieces: u64,
    pub exposed_bytes: u64,
}

/// The ranges `[a, e)` merged and sorted.
fn joined(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    ranges.retain(|r| r.0 < r.1);
    ranges.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::new();
    for r in ranges {
        match out.last_mut() {
            Some(last) if r.0 <= last.1 => last.1 = last.1.max(r.1),
            _ => out.push(r),
        }
    }
    out
}

/// `range` without `holes` (joined).
fn minus(range: (usize, usize), holes: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = range.0;
    for &(a, e) in holes {
        if e <= from || a >= range.1 {
            continue;
        }
        if a > from {
            out.push((from, a));
        }
        from = from.max(e);
    }
    if from < range.1 {
        out.push((from, range.1));
    }
    out
}

fn total(ranges: &[(usize, usize)]) -> u64 {
    ranges.iter().map(|r| (r.1 - r.0) as u64).sum()
}

/// Of the pieces of the plan before (`before`) those the plan after
/// (`after`) does not hold for the same copy, and of the bytes so left out
/// those inside `landed` (landings since the asking began).
pub(crate) fn exposure(before: &[Piece], after: &[Piece], landed: &[(usize, usize)]) -> Exposure {
    let landed = joined(landed.to_vec());
    let mut out = Exposure::default();
    for &(copy, at, len) in before {
        let kept = joined(after.iter().filter(|p| p.0 == copy).map(|p| (p.1, p.1 + p.2)).collect());
        let left = minus((at, at + len), &kept);
        let dropped = total(&left);
        if dropped == 0 {
            continue;
        }
        out.dropped_pieces += 1;
        out.dropped_bytes += dropped;
        let hit: u64 = left
            .iter()
            .map(|&r| {
                // `r` without what is not landed.
                let outside = minus(r, &landed);
                (r.1 - r.0) as u64 - total(&outside)
            })
            .sum();
        if hit > 0 {
            out.exposed_pieces += 1;
            out.exposed_bytes += hit;
        }
    }
    out
}

thread_local! {
    /// Set while this thread's check of a plan runs and the count is on.
    static IN_CHECK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The check of one plan (`plan_holds`, the title-wrote test): timed, with
/// the time its `merging.write` stood behind a landing ([`lock_write`]).
/// Reads the switch once; off, it does nothing.
pub(crate) struct CheckTimer {
    on: Option<std::time::Instant>,
}

impl CheckTimer {
    pub(crate) fn begin() -> Self {
        if counting() {
            IN_CHECK.set(true);
            Self { on: Some(std::time::Instant::now()) }
        } else {
            Self { on: None }
        }
    }
}

impl Drop for CheckTimer {
    fn drop(&mut self) {
        if let Some(began) = self.on {
            IN_CHECK.set(false);
            GLOBAL.add(CHECKS, 1);
            GLOBAL.add(CHECK_US, began.elapsed().as_micros() as u64);
        }
    }
}

/// `lock.write()`, and inside a check being counted the time it stood
/// behind another holder (a landing's merge) kept apart.
pub(crate) fn lock_write<T>(lock: &std::sync::RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    use std::sync::TryLockError;
    if !IN_CHECK.get() {
        return lock.write().unwrap_or_else(|e| e.into_inner());
    }
    match lock.try_write() {
        Ok(guard) => guard,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => {
            let began = std::time::Instant::now();
            let guard = lock.write().unwrap_or_else(|e| e.into_inner());
            GLOBAL.add(BLOCKED, 1);
            GLOBAL.add(BLOCKED_US, began.elapsed().as_micros() as u64);
            guard
        }
    }
}

/// The frame line, when any of the three switches is on.
pub(crate) fn log(frames: f64) {
    let n = GLOBAL.take();
    if !counting() {
        if ask() || take_left_out() {
            tracing::info!(
                "plans made again (VICTORY_REPLAN_ASK {}, VICTORY_REPLAN_TAKE {}), per frame: {:.2} asked again after a plan made \
                 again, {:.1} takes of flights left out of the line's moves",
                u8::from(ask()),
                u8::from(take_left_out()),
                n[ASKS_AGAIN] as f64 / frames,
                n[TAKES_LEFT_OUT] as f64 / frames
            );
        }
        return;
    }
    let f = |i: usize| n[i] as f64 / frames;
    let again = n[AGAIN_SEND] + n[AGAIN_NOTHING] + n[AGAIN_WAIT];
    tracing::info!(
        "plans made again (VICTORY_REPLAN_COUNT on, ask {}, take {}), per frame: {:.2} asked again, {:.2} in all: {:.2} sent ({:.2} after a rebuild of the line, {:.2} \
         after a settle, {:.2} after a take alone), {:.2} found nothing, {:.2} waited; of the sent: {:.2} pieces ({:.2} KB) the \
         second plan no longer holds, of them, UPPER BOUND by address overlap (not bytes; see the stale line) {:.3} plans / \
         {:.3} pieces / {:.3} KB under a landing the asking's journal never heard of ({:.0} landings lost to the log); moves of the line: {:.1} takes ({:.1} left out), {:.1} rebuilds, {:.2} settles; checks {:.1}, \
         {:.3} ms, {:.3} ms on merging.write behind a landing in {:.2} of them",
        u8::from(ask()),
        u8::from(take_left_out()),
        f(ASKS_AGAIN),
        again as f64 / frames,
        f(AGAIN_SEND),
        f(SEND_AFTER_REBUILD),
        f(SEND_AFTER_SETTLE),
        f(SEND_AFTER_TAKE),
        f(AGAIN_NOTHING),
        f(AGAIN_WAIT),
        f(DROPPED_PIECES),
        n[DROPPED_BYTES] as f64 / 1024.0 / frames,
        f(EXPOSED_PLANS),
        f(EXPOSED_PIECES),
        n[EXPOSED_BYTES] as f64 / 1024.0 / frames,
        n[LOG_FULL] as f64,
        f(TAKES),
        f(TAKES_LEFT_OUT),
        f(REBUILDS),
        f(SETTLES),
        f(CHECKS),
        n[CHECK_US] as f64 / 1000.0 / frames,
        n[BLOCKED_US] as f64 / 1000.0 / frames,
        f(BLOCKED),
    );
    let by_kind = |slots: usize, kb: bool| {
        StaleKind::NAMES
            .iter()
            .enumerate()
            .map(|(k, name)| {
                let v = n[slots + k] as f64;
                if kb { format!("{name} {:.3} KB", v / 1024.0 / frames) } else { format!("{name} {:.3}", v / frames) }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    tracing::info!(
        "plans made again, stale by BYTES (reader CPU side against title memory after the last refreshes, per frame): {:.3} dropped \
         ranges compared ({:.3} KB), {:.3} not readable; {:.3} stale ({:.3} KB): pieces [{}], KB [{}]",
        f(COMPARED),
        n[COMPARED_BYTES] as f64 / 1024.0 / frames,
        f(UNREAD),
        f(STALE_PIECES),
        n[STALE_BYTES] as f64 / 1024.0 / frames,
        by_kind(KIND_PIECES, false),
        by_kind(KIND_BYTES, true),
    );
    for r in GLOBAL.take_rows() {
        tracing::info!(
            "replan stale range: region {:#x}+{:#x} copy {} range {:#x}+{} stale {} B, first at {:#x} (+{:#x}), {}{}",
            r.region.0,
            r.region.1,
            r.copy,
            r.at,
            r.len,
            r.stale.bytes,
            r.stale.first,
            r.stale.first.wrapping_sub(r.at),
            StaleKind::NAMES[r.stale.kind as usize],
            if r.exposed { ", also in the overlap count" } else { "" },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: u64 = 7;

    /// Two writers' pieces over A and B; the first plan holds both, the
    /// second only B (W1 landed): A is dropped.
    fn pieces() -> (Vec<Piece>, Vec<Piece>) {
        (vec![(R, 0x1000, 0x400), (R, 0x9000, 0x200)], vec![(R, 0x9000, 0x200)])
    }

    #[test]
    fn exposure_counts_what_the_second_plan_drops_and_what_landed_there() {
        let (before, after) = pieces();
        // The planted case (the control): a landing noted in A since the
        // asking began must count exactly 1 piece, its bytes.
        let planted = exposure(&before, &after, &[(0x1100, 0x1180)]);
        assert_eq!(
            planted,
            Exposure { dropped_pieces: 1, dropped_bytes: 0x400, exposed_pieces: 1, exposed_bytes: 0x80 },
            "one planted landing, one exposed piece"
        );
        // The must-fail: the hook removed (nothing was written to the log)
        // gives 0, and the test says so: a zero is only worth what this
        // control shows the count can see.
        let blind = exposure(&before, &after, &[]);
        assert_eq!((blind.exposed_pieces, blind.exposed_bytes), (0, 0), "no hook, no exposure");
        assert_eq!(blind.dropped_pieces, 1, "the drop itself is seen without the hook");
        // A landing in B (kept by the second plan) or elsewhere is no exposure.
        assert_eq!(exposure(&before, &after, &[(0x9000, 0x9200), (0x5000, 0x6000)]).exposed_pieces, 0);
        // A plan that keeps the piece under another copy still drops it.
        assert_eq!(exposure(&before, &[(R + 1, 0x1000, 0x400), (R, 0x9000, 0x200)], &[(0x1000, 0x1001)]).exposed_pieces, 1);
        // Half kept: only the rest counts.
        let half = exposure(&[(R, 0, 0x100)], &[(R, 0, 0x80)], &[(0, 0x100)]);
        assert_eq!((half.dropped_bytes, half.exposed_bytes), (0x80, 0x80));
    }

    #[test]
    fn the_counts_sort_plans_made_again_by_outcome_and_by_what_moved_the_line() {
        let r = Replan::new();
        let (before, after) = pieces();
        r.plan_made();
        r.bumped(Bump::Take);
        r.bumped(Bump::Rebuild);
        r.landed(0x1100, 0x40);
        r.again_ended_here(Again::Send, &before, &after);
        let n = r.take();
        assert_eq!((n[AGAIN_SEND], n[SEND_AFTER_REBUILD], n[SEND_AFTER_TAKE], n[SEND_AFTER_SETTLE]), (1, 1, 0, 0));
        assert_eq!((n[EXPOSED_PLANS], n[EXPOSED_PIECES], n[EXPOSED_BYTES]), (1, 1, 0x40), "the planted case counts 1");
        assert_eq!((n[TAKES], n[REBUILDS]), (1, 1));
        // A take alone.
        r.plan_made();
        r.bumped(Bump::Take);
        r.again_ended_here(Again::Send, &before, &after);
        assert_eq!(r.take()[SEND_AFTER_TAKE], 1);
        // The ask clears the log: a landing before it is not exposed.
        r.plan_made();
        r.bumped(Bump::Rebuild);
        r.landed(0x1100, 0x40);
        r.asked();
        r.again_ended_here(Again::Send, &before, &after);
        let n = r.take();
        assert_eq!((n[AGAIN_SEND], n[EXPOSED_PLANS], n[EXPOSED_BYTES]), (1, 0, 0));
        r.again_ended_here(Again::Nothing, &before, &[]);
        r.again_ended_here(Again::Wait, &before, &[]);
        let n = r.take();
        assert_eq!((n[AGAIN_NOTHING], n[AGAIN_WAIT], n[AGAIN_SEND]), (1, 1, 0));
    }

    /// The hook in `watch::landing` writes to the game's log, and the
    /// asking clears it. (The count is switched on here; each test of the
    /// switch puts it back.)
    #[test]
    fn the_landing_hook_and_the_asking_feed_the_log() {
        let _on = SwitchOn::new(&crate::perf::REPLAN_COUNT);
        // (Another test's asking may clear the log between the two looks.)
        let noted = (0..200).any(|_| {
            crate::watch::landing(0x7000_0000, 0x40);
            GLOBAL.log.lock().unwrap().contains(&(0x7000_0000, 0x7000_0040))
        });
        assert!(noted, "watch::landing tells the count");
        // Direct: the same call the hook makes.
        let own = Replan::new();
        own.landed(1, 2);
        assert_eq!(own.log.lock().unwrap().len(), 1);
        own.asked();
        assert!(own.log.lock().unwrap().is_empty());
    }

    /// The clear in `watch::ask_once` (REPLAN-REVIEW-2 P1-2): a landing noted
    /// before the asking is in its journal, not exposed; the asking clears
    /// the log. Must fail with the clear out of `ask_once`: the planted
    /// landing is still in the log after the asking.
    #[test]
    fn the_real_ask_once_clears_the_landing_log() {
        let _on = SwitchOn::new(&crate::perf::REPLAN_COUNT);
        let memory = vec![0u8; 3 * 4096];
        let start = memory.as_ptr() as usize;
        let planted = (start + 16, start + 16 + 0x40);
        let in_log = || GLOBAL.log.lock().unwrap().contains(&planted);
        GLOBAL.landed(planted.0, 0x40);
        assert!(in_log(), "planted");
        crate::watch::ask_once(&[(start, start + memory.len())]);
        assert!(!in_log(), "ask_once clears the log: a landing before the asking is not exposed");
        GLOBAL.asked();
    }

    #[test]
    fn dropped_ranges_say_which_part_is_left_and_whether_a_landing_touched_it() {
        let (before, after) = pieces();
        // A (0x1000..0x1400) is dropped; a landing noted in 0x1100..0x1180.
        assert_eq!(dropped(&before, &after, &[(0x1100, 0x1180)]), vec![(R, 0x1000, 0x400, true)]);
        assert_eq!(dropped(&before, &after, &[]), vec![(R, 0x1000, 0x400, false)]);
        // Half kept: the other half is the range.
        assert_eq!(dropped(&[(R, 0, 0x100)], &[(R, 0, 0x80)], &[(0x90, 0xa0)]), vec![(R, 0x80, 0x80, true)]);
        assert!(dropped(&before, &before, &[]).is_empty());
    }

    #[test]
    fn the_byte_compare_is_counted_by_class_and_the_log_keeps_the_stalest_eight() {
        let r = Replan::new();
        let stale = |kind, bytes| Some(StaleBytes { kind, bytes, first: 0x1000, compared: 4096 });
        r.compared(7, (0x1000, 0x4000), 0x1000, 4096, true, stale(StaleKind::None, 100));
        r.compared(7, (0x1000, 0x4000), 0x2000, 4096, false, stale(StaleKind::Marked, 0));
        r.compared(7, (0x1000, 0x4000), 0x3000, 4096, false, None);
        for i in 0..12 {
            r.compared(8, (0x8000, 0x4000), 0x8000, 64, false, stale(StaleKind::Noted, 10 + i));
        }
        let n = r.take();
        assert_eq!((n[COMPARED], n[UNREAD], n[STALE_PIECES]), (14, 1, 13));
        assert_eq!(n[STALE_BYTES], 100 + (10..22).sum::<usize>() as u64);
        assert_eq!((n[KIND_PIECES + 3], n[KIND_PIECES + 2], n[KIND_PIECES]), (1, 12, 0));
        assert_eq!(n[COMPARED_BYTES], 4096 * 2 + 12 * 4096);
        let rows = r.take_rows();
        assert_eq!(rows.len(), ROWS);
        assert_eq!(rows[0].stale.bytes, 100);
        assert!(rows.windows(2).all(|w| w[0].stale.bytes >= w[1].stale.bytes));
        assert!(r.take_rows().is_empty());
    }

    #[test]
    fn off_counts_nothing() {
        // Outside a check being counted the lock is the plain one.
        assert!(!IN_CHECK.get());
        let lock = std::sync::RwLock::new(());
        drop(lock_write(&lock));
    }

    #[test]
    fn a_check_stands_on_the_lock_behind_a_holder_and_says_so() {
        let _on = SwitchOn::new(&crate::perf::REPLAN_COUNT);
        let lock = std::sync::Arc::new(std::sync::RwLock::new(()));
        let before = (GLOBAL.peek(BLOCKED), GLOBAL.peek(CHECKS));
        let timer = CheckTimer::begin();
        // A holder (a landing's merge) that lets go after a while.
        let held = lock.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _g = held.read().unwrap();
            tx.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(30));
        });
        rx.recv().unwrap();
        drop(lock_write(&*lock));
        holder.join().unwrap();
        drop(timer);
        assert!(GLOBAL.peek(BLOCKED) > before.0, "the wait behind the holder is counted");
        assert!(GLOBAL.peek(BLOCKED_US) >= 10_000);
        assert!(GLOBAL.peek(CHECKS) > before.1);
    }

    /// Puts a switch to 1 for a test and back.
    pub(crate) struct SwitchOn(&'static crate::perf::Live, #[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

    static FLIPPING: Mutex<()> = Mutex::new(());

    impl SwitchOn {
        /// (One test at a time flips a switch of this module.)
        pub(crate) fn new(live: &'static crate::perf::Live) -> Self {
            let only = FLIPPING.lock().unwrap_or_else(|e| e.into_inner());
            live.set("1").unwrap();
            Self(live, only)
        }
    }

    impl Drop for SwitchOn {
        fn drop(&mut self) {
            self.0.set("0").unwrap();
        }
    }
}
