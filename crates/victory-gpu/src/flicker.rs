//! Diagnostics only (feature `diagnostics`): per-frame counters that can prove
//! or rule out the causes (2: draws without buffer shadows,
//! 3: masked twin not ready or refused, 4: masks the translation ignores,
//! 5: indirect draws refused). They change nothing the host does.
//!
//! How a count reaches a frame:
//! - Each title list's draw state ([`crate::draw::State`]) holds a [`Counts`]
//!   it writes while its draws are translated, with plain adds: the draw path
//!   takes no lock, allocates nothing and logs nothing. Off, it costs one
//!   relaxed load of [`epoch`] a draw.
//! - When the list is taken for a submission (`crate::list::detach`,
//!   `detach_parts`: on the title's thread, or, with `VICTORY_THIN=1`, on the
//!   thread that serves the line of submissions once the list is translated)
//!   its counts go into the bucket of frame `presented() + 1`, the present
//!   that follows the submission ([`submitted`]). That is one lock a list,
//!   not a draw.
//! - Each present adds the running totals of the masked twins to its bucket
//!   ([`present`]).
//!
//! Resets and late draws: [`epoch`] is 0 when nothing collects. Starting a
//! capture ([`Capture::begin`]) or logging takes a new, higher epoch and
//! clears the buckets. A [`Counts`] carries the epoch it was written under: a
//! list still recording when a capture starts or ends has its counts wiped
//! at its next draw (another epoch) or dropped at its submission ([`submitted`]
//! refuses an epoch that is not current), so a late draw cannot leak into a
//! later capture.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Pipeline hashes kept for each list of them.
pub(crate) const HASHES: usize = 5;
/// Frames the buckets hold (a capture is at most 16 frames 8 presents apart).
const SLOTS: usize = 256;
/// Seconds between two summary lines of the log.
const LOG_EVERY_MS: u64 = 5000;
/// The log target of the summary line.
pub(crate) const LOG_TARGET: &str = "victory_gpu::flicker";

/// What is counted. One draw adds to at most one of the `Skip*` counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum C {
    /// Lists with counted draws submitted for the frame.
    Lists,
    /// Draws and mesh dispatches that reached `prepare_for` (an indirect
    /// execution is one), plus indexed rectangle draws dropped before it.
    Draws,
    /// Draws made while a sample mask that leaves pixels out was set and the
    /// translation honours it (`pixel_mask` is `Some`).
    MaskedDraws,
    /// Of those, drawn with the masked twin.
    TwinUsed,
    /// Of those, drawn with the plain pipeline: the twin is queued or being
    /// made (a twin made between the call and the look counts here too).
    PlainTwinPending,
    /// Of those, plain pipeline: the twin was refused (stays plain for good).
    PlainTwinRefused,
    /// Of those, plain pipeline: no twin can exist (no pixel shader, or the
    /// pipeline is left out of the host).
    PlainNoTwin,
    /// A mask is set but ignored: `VICTORY_COVERAGE_FIX=0`.
    MaskIgnoredFixOff,
    /// A mask is set but ignored: all four pixels' sample 0 bits are set, so
    /// the mask only leaves out other samples (`pixel_mask` is `None`).
    MaskIgnoredPixelsFull,
    /// Skipped: no host pipeline (refused or being made; the DROPPED report
    /// also lists it, by reason).
    SkipNoPipeline,
    /// Skipped: `VICTORY_SKIP_PIPELINES` (the DROPPED report also lists it).
    SkipSkippedShader,
    /// Skipped: the pipeline is not of the kind of the draw (no other report).
    SkipWrongKind,
    /// Skipped: `bind` could not give a root view (no other report).
    SkipBindFailed,
    /// Skipped: an indexed draw whose index buffer has no shadow (the DROPPED
    /// total counts it, with no reason).
    SkipIndexShadow,
    /// Skipped: indexed rectangles with no geometry stage, or rectangles that
    /// could not be expanded.
    SkipRects,
    /// NOT skipped: a bound vertex buffer has no shadow; the draw goes on
    /// with an empty view.
    VertexShadowMissing,
    /// NOT skipped: a vertex slot the layout reads has no buffer bound.
    VertexSlotUnbound,
    /// Indirect draws (not dispatches) handed to `ExecuteIndirect`.
    IndirectIssued,
    /// Indirect draws with a maximum count of 0 (known without a readback).
    IndirectMaxZero,
    /// Indirect draws refused because the arguments could not be bounded.
    IndirectUnbounded,
    /// Indirect draws refused for another reason known before the clamp
    /// (kind mismatch, arguments outside title buffers, no signature...).
    IndirectRefused,
}

pub(crate) const N: usize = 21;
const _: () = assert!(C::IndirectRefused as usize + 1 == N);

pub(crate) const NAMES: [&str; N] = [
    "lists",
    "draws",
    "masked_draws",
    "twin_used",
    "plain_twin_pending",
    "plain_twin_refused",
    "plain_no_twin",
    "mask_ignored_fix_off",
    "mask_ignored_pixels_full",
    "skip_no_pipeline",
    "skip_skipped_shader",
    "skip_wrong_kind",
    "skip_bind_failed",
    "skip_index_shadow",
    "skip_rects",
    "vertex_shadow_missing_drawn",
    "vertex_slot_unbound_drawn",
    "indirect_issued",
    "indirect_max_zero",
    "indirect_unbounded",
    "indirect_refused",
];

/// Up to [`HASHES`] distinct pipeline hashes with their draw counts; the
/// draws of any more go to `other`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Hashes {
    pub hash: [u64; HASHES],
    pub draws: [u32; HASHES],
    pub len: u8,
    pub other: u32,
}

impl Hashes {
    const EMPTY: Hashes = Hashes { hash: [0; HASHES], draws: [0; HASHES], len: 0, other: 0 };

    pub(crate) fn add(&mut self, hash: u64, n: u32) {
        let len = usize::from(self.len);
        if let Some(i) = self.hash[..len].iter().position(|&h| h == hash) {
            self.draws[i] = self.draws[i].saturating_add(n);
        } else if len < HASHES {
            self.hash[len] = hash;
            self.draws[len] = n;
            self.len += 1;
        } else {
            self.other = self.other.saturating_add(n);
        }
    }

    fn merge(&mut self, o: &Hashes) {
        for i in 0..usize::from(o.len) {
            self.add(o.hash[i], o.draws[i]);
        }
        self.other = self.other.saturating_add(o.other);
    }

    pub(crate) fn entries(&self) -> impl Iterator<Item = (u64, u32)> + '_ {
        (0..usize::from(self.len)).map(|i| (self.hash[i], self.draws[i]))
    }
}

/// The counts of one list (then of a frame): fixed size, no heap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    /// The epoch they were written under (0: nothing written).
    pub epoch: u64,
    pub v: [u32; N],
    /// (a) pipelines of masked draws that fell back to the plain pipeline or
    /// whose mask was ignored for full pixel bits.
    pub masked: Hashes,
    /// (b) pipelines of skipped draws, and of draws that went on with a
    /// missing vertex shadow.
    pub skipped: Hashes,
}

impl Counts {
    const EMPTY: Counts = Counts { epoch: 0, v: [0; N], masked: Hashes::EMPTY, skipped: Hashes::EMPTY };

    /// Makes these counts belong to `epoch`, wiping what an older one wrote.
    #[inline]
    pub(crate) fn bind(&mut self, epoch: u64) {
        if self.epoch != epoch {
            *self = Counts { epoch, ..Counts::EMPTY };
        }
    }

    #[inline]
    pub(crate) fn add(&mut self, c: C) {
        let v = &mut self.v[c as usize];
        *v = v.saturating_add(1);
    }

    /// A draw counted under `c` that is one of (b): its pipeline is listed.
    pub(crate) fn skip(&mut self, c: C, hash: u64) {
        self.add(c);
        self.skipped.add(hash, 1);
    }

    /// A masked draw counted under `c` that is one of (a).
    pub(crate) fn fallback(&mut self, c: C, hash: u64) {
        self.add(c);
        self.masked.add(hash, 1);
    }

    pub(crate) fn get(&self, c: C) -> u32 {
        self.v[c as usize]
    }

    fn merge(&mut self, o: &Counts) {
        for (a, b) in self.v.iter_mut().zip(&o.v) {
            *a = a.saturating_add(*b);
        }
        self.masked.merge(&o.masked);
        self.skipped.merge(&o.skipped);
    }
}

/// How far a masked twin is, from a look that starts nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Twin {
    Made,
    Pending,
    Refused,
    LeftOut,
    NoPixelShader,
}

#[derive(Clone, Copy)]
struct Slot {
    frame: u64,
    counts: Counts,
    twins: Option<[u32; 5]>,
}

impl Slot {
    const EMPTY: Slot = Slot { frame: 0, counts: Counts::EMPTY, twins: None };
}

/// The buckets: one frame to a slot, in a fixed array.
struct Ring {
    epoch: u64,
    /// The present that followed the start: frames up to the one after it
    /// may hold lists submitted before the start.
    first_frame: u64,
    slots: [Slot; SLOTS],
    /// Everything folded since the last summary line.
    log: Counts,
    presents: u32,
}

impl Ring {
    const EMPTY: Ring = Ring { epoch: 0, first_frame: 0, slots: [Slot::EMPTY; SLOTS], log: Counts::EMPTY, presents: 0 };

    fn begin(&mut self, epoch: u64, first_frame: u64) {
        for s in &mut self.slots {
            *s = Slot::EMPTY;
        }
        self.epoch = epoch;
        self.first_frame = first_frame;
        self.log = Counts::EMPTY;
        self.presents = 0;
    }

    fn slot(&mut self, frame: u64) -> &mut Slot {
        let s = &mut self.slots[(frame % SLOTS as u64) as usize];
        if s.frame != frame {
            *s = Slot { frame, ..Slot::EMPTY };
        }
        s
    }

    /// A submitted list's counts, for `frame`. Counts of another epoch are a
    /// late draw of an earlier capture (or of none): dropped.
    fn fold(&mut self, frame: u64, c: &Counts) -> bool {
        if self.epoch == 0 || c.epoch != self.epoch {
            return false;
        }
        let s = self.slot(frame);
        s.counts.merge(c);
        s.counts.add(C::Lists);
        self.log.merge(c);
        self.log.add(C::Lists);
        true
    }

    fn twins(&mut self, frame: u64, t: [u32; 5]) {
        if self.epoch != 0 {
            self.slot(frame).twins = Some(t);
        }
    }

    fn report(&self, frame: u64) -> Report {
        let s = &self.slots[(frame % SLOTS as u64) as usize];
        let mine = s.frame == frame;
        Report {
            frame,
            counts: if mine { s.counts } else { Counts::EMPTY },
            twins: if mine { s.twins } else { None },
            partial_start: frame <= self.first_frame.saturating_add(1),
            kept: mine,
        }
    }
}

static RING: Mutex<Ring> = Mutex::new(Ring::EMPTY);
/// The epoch counts are written under; 0: nothing collects.
static ON: AtomicU64 = AtomicU64::new(0);
static NEXT: AtomicU64 = AtomicU64::new(1);
static LAST_LOG_MS: AtomicU64 = AtomicU64::new(0);

fn ring() -> std::sync::MutexGuard<'static, Ring> {
    RING.lock().unwrap_or_else(|e| e.into_inner())
}

/// The epoch to write counts under, 0 when nothing collects: the only cost
/// of the counters while off, one relaxed load a draw.
#[inline]
pub(crate) fn epoch() -> u64 {
    ON.load(Ordering::Relaxed)
}

fn start(first_frame: u64) {
    let mut r = ring();
    let e = NEXT.fetch_add(1, Ordering::Relaxed);
    r.begin(e, first_frame);
    ON.store(e, Ordering::Relaxed);
}

fn stop() {
    let mut r = ring();
    if logging() {
        let e = NEXT.fetch_add(1, Ordering::Relaxed);
        r.begin(e, 0);
        ON.store(e, Ordering::Relaxed);
    } else {
        ON.store(0, Ordering::Relaxed);
        r.begin(0, 0);
    }
}

/// `VICTORY_FLICKER_LOG=1`: collect all the time and log a summary every 5 s.
fn logging() -> bool {
    static LOG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LOG.get_or_init(|| std::env::var("VICTORY_FLICKER_LOG").is_ok_and(|v| v.trim() == "1"))
}

/// A list's counts at its submission, to the bucket of `frame` (the present
/// that shows what it draws).
pub(crate) fn submitted(counts: Counts, frame: u64) {
    let e = epoch();
    if e == 0 || counts.epoch != e {
        return;
    }
    ring().fold(frame, &counts);
}

/// The title's present number `frame` begins: the masked twins' totals
/// ([queued, made, refused, pending, left out]) at this point go to its
/// bucket; with logging, a summary line at most every 5 s.
pub(crate) fn present(frame: u64, twins: impl FnOnce() -> [u32; 5]) {
    if logging() && epoch() == 0 {
        start(0);
    }
    if epoch() == 0 {
        return;
    }
    let t = twins();
    let line = {
        let mut r = ring();
        r.twins(frame, t);
        r.presents += 1;
        if logging() && due(LAST_LOG_MS.load(Ordering::Relaxed), now_ms()) {
            LAST_LOG_MS.store(now_ms(), Ordering::Relaxed);
            let line = summary(&r.log, r.presents, t);
            r.log = Counts { epoch: r.epoch, ..Counts::EMPTY };
            r.presents = 0;
            Some(line)
        } else {
            None
        }
    };
    if let Some(line) = line {
        tracing::info!(target: LOG_TARGET, frame, "{line}");
    }
}

fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

fn due(last_ms: u64, now_ms: u64) -> bool {
    now_ms.saturating_sub(last_ms) >= LOG_EVERY_MS
}

fn hex_list(h: &Hashes) -> String {
    let mut out = String::new();
    for (hash, n) in h.entries() {
        out.push_str(&format!("{hash:016x}:{n},"));
    }
    if h.other > 0 {
        out.push_str(&format!("more:{}", h.other));
    }
    out
}

/// The summary line: the non-zero counters since the last one. The basis is
/// in the text: lists are attributed to the present after their submission,
/// and the line sums `presents` of them.
fn summary(c: &Counts, presents: u32, twins: [u32; 5]) -> String {
    let mut out = format!("since the last line, {presents} presents (counts are by list submission): ");
    for (name, v) in NAMES.iter().zip(&c.v) {
        if *v > 0 {
            out.push_str(&format!("{name}={v} "));
        }
    }
    out.push_str(&format!(
        "twins queued={} made={} refused={} pending={} left_out={} masked_fallback_pipelines=[{}] skipped_or_unshadowed_pipelines=[{}]",
        twins[0],
        twins[1],
        twins[2],
        twins[3],
        twins[4],
        hex_list(&c.masked),
        hex_list(&c.skipped)
    ));
    out
}

/// One frame's counts, as read for a capture.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Report {
    #[allow(dead_code)]
    pub frame: u64,
    pub counts: Counts,
    /// Masked twins [queued, made, refused, pending, left out] at the start
    /// of the frame's present.
    pub twins: Option<[u32; 5]>,
    /// The capture began around this frame: lists submitted before it are
    /// not in the counts.
    pub partial_start: bool,
    /// The frame's bucket existed (some list was folded or its present seen).
    pub kept: bool,
}

/// What a frame's counts cover, in words; `thin` is `VICTORY_THIN`'s line of
/// submissions.
pub(crate) fn basis(thin: bool) -> &'static str {
    if thin {
        "lists taken from the line of submissions after translation (VICTORY_THIN), counted for the present that follows that moment; a list can trail its title submission by the depth of the line, so a frame may hold lists the title submitted for an earlier one"
    } else {
        "lists the title submitted (ExecuteCommandLists) after present N-1 began and before present N began, counted for N; draws are counted when recorded; off by one frame only if a list is submitted from another thread while a present begins"
    }
}

impl Report {
    /// The frame's entry for frames.json: one JSON object.
    pub(crate) fn to_json(&self, thin: bool) -> String {
        let c = &self.counts;
        let mut o = String::from("{");
        o.push_str(&format!("\"basis\":\"{}\",", basis(thin)));
        o.push_str(&format!("\"partial_start\":{},", self.partial_start));
        o.push_str(&format!("\"bucket_found\":{},", self.kept));
        for (name, v) in NAMES.iter().zip(&c.v) {
            o.push_str(&format!("\"{name}\":{v},"));
        }
        let list = |h: &Hashes| {
            let mut s = String::from("[");
            for (i, (hash, n)) in h.entries().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                s.push_str(&format!("{{\"pipeline\":\"{hash:016x}\",\"draws\":{n}}}"));
            }
            s.push(']');
            s
        };
        o.push_str(&format!("\"masked_fallback_pipelines\":{},", list(&c.masked)));
        o.push_str(&format!("\"masked_fallback_pipelines_more_draws\":{},", c.masked.other));
        o.push_str(&format!("\"skipped_or_unshadowed_pipelines\":{},", list(&c.skipped)));
        o.push_str(&format!("\"skipped_or_unshadowed_pipelines_more_draws\":{},", c.skipped.other));
        match self.twins {
            Some(t) => o.push_str(&format!(
                "\"twins\":{{\"queued\":{},\"made\":{},\"refused\":{},\"pending\":{},\"left_out\":{}}}",
                t[0], t[1], t[2], t[3], t[4]
            )),
            None => o.push_str("\"twins\":null"),
        }
        o.push('}');
        o
    }
}

/// A capture's counting: begun after the request started, ended when dropped
/// (also on an early return or a timeout).
pub(crate) struct Capture(());

impl Capture {
    /// `presented` is the count of presents so far.
    pub(crate) fn begin(presented: u64) -> Capture {
        start(presented + 1);
        Capture(())
    }

    pub(crate) fn reports(&self, frames: &[u64]) -> Vec<Report> {
        let r = ring();
        frames.iter().map(|&f| r.report(f)).collect()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(epoch: u64, draws: u32) -> Counts {
        let mut c = Counts::default();
        c.bind(epoch);
        for _ in 0..draws {
            c.add(C::Draws);
        }
        c
    }

    #[test]
    fn names_match_the_counters() {
        assert_eq!(NAMES.len(), N);
        assert_eq!(NAMES[C::Lists as usize], "lists");
        assert_eq!(NAMES[C::IndirectRefused as usize], "indirect_refused");
        assert_eq!(NAMES[C::SkipIndexShadow as usize], "skip_index_shadow");
        assert_eq!(NAMES[C::VertexShadowMissing as usize], "vertex_shadow_missing_drawn");
    }

    #[test]
    fn a_draw_counts_once_and_binding_wipes_an_older_epoch() {
        let mut c = Counts::default();
        c.bind(3);
        c.skip(C::SkipIndexShadow, 0xabc);
        assert_eq!((c.get(C::SkipIndexShadow), c.get(C::SkipNoPipeline)), (1, 0));
        c.bind(3);
        assert_eq!(c.get(C::SkipIndexShadow), 1, "same epoch keeps");
        c.bind(4);
        assert_eq!(c.get(C::SkipIndexShadow), 0);
        assert_eq!(c.skipped.len, 0);
        assert_eq!(c.epoch, 4);
    }

    #[test]
    fn hashes_keep_five_and_count_the_rest() {
        let mut h = Hashes::default();
        for i in 0..8u64 {
            h.add(i, 1);
        }
        h.add(2, 4);
        h.add(7, 2);
        assert_eq!(h.len, 5);
        assert_eq!(h.entries().collect::<Vec<_>>(), [(0, 1), (1, 1), (2, 5), (3, 1), (4, 1)]);
        assert_eq!(h.other, 3 + 2);
        let mut m = Hashes::default();
        m.add(9, 3);
        m.merge(&h);
        assert_eq!(m.len, 5);
        assert_eq!(m.other, 5 + 1, "the sixth distinct hash of the merge is an other");
    }

    #[test]
    fn counters_saturate() {
        let mut c = counts(1, 0);
        c.v[C::Draws as usize] = u32::MAX;
        c.add(C::Draws);
        assert_eq!(c.get(C::Draws), u32::MAX);
    }

    #[test]
    fn a_frame_gets_the_lists_folded_for_it() {
        let mut r = Ring::EMPTY;
        r.begin(5, 100);
        assert!(r.fold(103, &counts(5, 7)));
        assert!(r.fold(103, &counts(5, 2)));
        assert!(r.fold(104, &counts(5, 1)));
        let a = r.report(103);
        assert_eq!((a.counts.get(C::Draws), a.counts.get(C::Lists)), (9, 2));
        assert!(a.kept && !a.partial_start);
        assert_eq!(r.report(104).counts.get(C::Draws), 1);
        let none = r.report(105);
        assert!(!none.kept);
        assert_eq!(none.counts.get(C::Draws), 0);
    }

    #[test]
    fn the_first_frames_are_marked_partial() {
        let mut r = Ring::EMPTY;
        r.begin(1, 50);
        assert!(r.report(50).partial_start);
        assert!(r.report(51).partial_start);
        assert!(!r.report(52).partial_start);
    }

    #[test]
    fn a_late_draw_of_an_older_epoch_is_dropped() {
        let mut r = Ring::EMPTY;
        r.begin(2, 10);
        assert!(!r.fold(12, &counts(1, 99)), "written before this capture began");
        assert!(!r.fold(12, &counts(0, 99)), "never written");
        assert!(!r.fold(12, &counts(3, 99)), "written for a later epoch");
        assert!(!r.report(12).kept);
        r.begin(3, 20);
        assert!(!r.fold(21, &counts(2, 5)));
        assert!(r.fold(21, &counts(3, 5)));
        assert_eq!(r.report(21).counts.get(C::Draws), 5);
        r.begin(0, 0);
        assert!(!r.fold(21, &counts(3, 5)), "off: nothing is kept");
    }

    #[test]
    fn begin_clears_the_buckets_and_slots_are_reused() {
        let mut r = Ring::EMPTY;
        r.begin(1, 0);
        r.fold(7, &counts(1, 4));
        r.begin(2, 0);
        assert!(!r.report(7).kept);
        r.fold(7, &counts(2, 1));
        r.fold(7 + SLOTS as u64, &counts(2, 3));
        assert!(!r.report(7).kept, "the slot now holds the later frame");
        assert_eq!(r.report(7 + SLOTS as u64).counts.get(C::Draws), 3);
    }

    #[test]
    fn twins_go_to_the_present_frame() {
        let mut r = Ring::EMPTY;
        r.begin(1, 0);
        r.twins(9, [10, 7, 1, 2, 0]);
        assert_eq!(r.report(9).twins, Some([10, 7, 1, 2, 0]));
        assert_eq!(r.report(8).twins, None);
    }

    #[test]
    fn folds_from_threads_add_up() {
        let mut r = Ring::EMPTY;
        r.begin(1, 0);
        let ring = Mutex::new(r);
        std::thread::scope(|s| {
            for t in 0..4u64 {
                let ring = &ring;
                s.spawn(move || {
                    for i in 0..500u64 {
                        let c = counts(1, 2);
                        ring.lock().unwrap().fold(1 + (i + t) % 3, &c);
                    }
                });
            }
        });
        let r = ring.lock().unwrap();
        let total: u32 = (1..=3).map(|f| r.report(f).counts.get(C::Draws)).sum();
        let lists: u32 = (1..=3).map(|f| r.report(f).counts.get(C::Lists)).sum();
        assert_eq!((total, lists), (4 * 500 * 2, 4 * 500));
    }

    #[test]
    fn the_log_is_due_every_five_seconds() {
        assert!(!due(0, 4999));
        assert!(due(0, 5000));
        assert!(!due(10_000, 12_000));
        assert!(due(10_000, 15_000));
        assert!(!due(20_000, 1), "a clock behind the last line is not due");
    }

    #[test]
    fn the_summary_names_what_moved() {
        let mut c = counts(1, 3);
        c.fallback(C::PlainTwinPending, 0xdead_beef);
        c.skip(C::SkipIndexShadow, 0x1);
        let line = summary(&c, 12, [5, 3, 1, 1, 0]);
        assert!(line.contains("draws=3 "), "{line}");
        assert!(line.contains("plain_twin_pending=1 "), "{line}");
        assert!(line.contains("skip_index_shadow=1 "), "{line}");
        assert!(!line.contains("skip_rects"), "{line}");
        assert!(line.contains("12 presents"), "{line}");
        assert!(line.contains("masked_fallback_pipelines=[00000000deadbeef:1,]"), "{line}");
        assert!(line.contains("twins queued=5 made=3 refused=1 pending=1"), "{line}");
    }

    #[test]
    fn the_json_has_the_keys_and_a_basis() {
        let mut r = Ring::EMPTY;
        r.begin(1, 0);
        let mut c = counts(1, 4);
        c.fallback(C::PlainTwinRefused, 0xabcdef);
        c.skip(C::SkipIndexShadow, 0x42);
        r.fold(30, &c);
        r.twins(30, [9, 6, 2, 1, 0]);
        let j = r.report(30).to_json(false);
        assert!(j.starts_with("{\"basis\":\"lists the title submitted"), "{j}");
        for key in NAMES {
            assert!(j.contains(&format!("\"{key}\":")), "{key} in {j}");
        }
        assert!(j.contains("\"draws\":4,"), "{j}");
        assert!(j.contains("\"plain_twin_refused\":1,"), "{j}");
        assert!(j.contains("\"masked_fallback_pipelines\":[{\"pipeline\":\"0000000000abcdef\",\"draws\":1}]"), "{j}");
        assert!(j.contains("\"skipped_or_unshadowed_pipelines\":[{\"pipeline\":\"0000000000000042\",\"draws\":1}]"), "{j}");
        assert!(j.contains("\"twins\":{\"queued\":9,\"made\":6,\"refused\":2,\"pending\":1,\"left_out\":0}"), "{j}");
        assert!(j.contains("\"partial_start\":false"), "{j}");
        assert!(j.ends_with('}'));
        let thin = r.report(30).to_json(true);
        assert!(thin.contains("VICTORY_THIN"), "{thin}");
        let missing = r.report(31).to_json(false);
        assert!(missing.contains("\"bucket_found\":false") && missing.contains("\"twins\":null"), "{missing}");
        // Braces and brackets balance.
        for s in [&j, &thin, &missing] {
            let open = s.matches(|c| c == '{' || c == '[').count();
            let close = s.matches(|c| c == '}' || c == ']').count();
            assert_eq!(open, close, "{s}");
        }
    }

    /// The only test that touches the global state: off costs nothing and
    /// counts, a capture's start and end, and a draw of an older capture.
    #[test]
    fn a_capture_starts_ends_and_ignores_older_counts() {
        assert_eq!(epoch(), 0);
        submitted(counts(1, 9), 5);
        assert_eq!(epoch(), 0, "off: nothing started");
        let first = {
            let cap = Capture::begin(40);
            let e1 = epoch();
            assert_ne!(e1, 0);
            submitted(counts(e1, 3), 41);
            submitted(counts(e1, 2), 42);
            submitted(counts(e1 + 1000, 50), 42);
            let got = cap.reports(&[41, 42, 43]);
            assert_eq!(got[0].counts.get(C::Draws), 3);
            assert_eq!(got[1].counts.get(C::Draws), 2);
            assert!(!got[2].kept);
            assert!(got[0].partial_start && got[1].partial_start && !got[2].partial_start);
            e1
        };
        assert_eq!(epoch(), 0, "dropped: off again");
        submitted(counts(first, 7), 44);
        let cap = Capture::begin(100);
        let e2 = epoch();
        assert!(e2 > first);
        submitted(counts(first, 7), 101);
        assert_eq!(cap.reports(&[101])[0].counts.get(C::Draws), 0, "a late draw of the earlier capture");
        submitted(counts(e2, 1), 101);
        assert_eq!(cap.reports(&[101])[0].counts.get(C::Draws), 1);
        present(101, || [1, 1, 0, 0, 0]);
        assert_eq!(cap.reports(&[101])[0].twins, Some([1, 1, 0, 0, 0]));
        drop(cap);
        assert_eq!(epoch(), 0);
    }
}
