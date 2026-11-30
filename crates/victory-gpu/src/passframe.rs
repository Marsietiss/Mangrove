//! Which frame a once-a-frame pass of ours belongs to (`VICTORY_PASS_FRAME`,
//! live `pass_frame`, default 0: the title's origin count, as before).
//!
//! Three passes of ours run once a frame:
//! - the heap pass (`crate::draw`, `heap_buffers`): the first list of a frame
//!   that runs a shader picking buffers from the view heap refreshes them all,
//!   the frame's later lists do not;
//! - the picked-view turn (`crate::picked::declare`, `VICTORY_PICKED_WRITES`);
//! - the frame of `refresh_from_writers` 2's marks
//!   (`crate::shadow::record_ahead_frame`, `extend_ahead_for_frame`).
//!
//! At 0 each takes "the frame" to be [`crate::frame::current`], the count of
//! the title's origin waits. The title polls the origin with a time-out of 0
//! and "token on time-out", and with `VICTORY_FRAME_UNCAP=max` that wait ends
//! at once (`crate::frame`), so the count runs ahead of the lists that are
//! being translated and prepared: the heap pass is decided where a list is
//! translated (`VICTORY_THIN`: by our threads, behind the title), the other
//! two where a submission is prepared (`queue::behind`: at least a present
//! behind the title). When the count steps in the middle of frame N's lists,
//! "frame N+1"'s pass fires on N's last lists and N+1's own lists skip it:
//! what the title wrote for N+1 reaches them a frame late.
//!
//! At 1 ("lane") a pass is keyed by the frame of the lists it serves, in the
//! order the queue runs them: the frame a list belongs to is the present that
//! ends it. Kit (GDKX 10.0.26100.9661): the frame pipeline token names a frame
//! from its origin to its present (`d3d12xbox_frame_pipeline_token.md`);
//! PresentX ends the stream of a frame's tokens, in order, no frame dropped or
//! moved (`id3d12commandqueue_presentx.md`, Remarks); ExecuteCommandLists2X
//! names the frame an execute contributes to
//! (`id3d12commandqueue_executecommandlists2x_x.md`); a queue runs its work
//! in the order it was given. Nothing of the console reads title memory "once
//! a frame": the card reads it when the list runs. A pass of ours standing in
//! for that read therefore belongs to its lists' frame, never to the origin,
//! which only throttles the title's start (`id3d12device_waitframeeventx.md`).
//! - The heap pass: the list's own frame, [`list_frame`]: one plus the
//!   presents the title had made when it began recording the list (taken on
//!   the title's thread at the list's reset; `list::thin` hands it to the
//!   thread that translates). A list begun after present N-1 cannot be
//!   submitted before it; the counters say how often a list is submitted a
//!   frame after the one it was begun in.
//! - The picked turn and the marks' frame: [`line_frame`], one plus the
//!   presents the thread that prepares submissions has prepared.
//!
//! Counted whatever the switch (a frame line): passes fired while their
//! lists' frame was behind the title's origin count, per kind; per frame in
//! line order, frames whose lists wanted the heap pass or the picked turn and
//! got none (skipped) or more than one (doubled); lists prepared before
//! their frame's pass; lists submitted in a frame other than the one they
//! were begun in; how far the origin count ran ahead of the line.

use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The passes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Heap = 0,
    Picked = 1,
    Ahead = 2,
}

/// Whether passes are keyed by their lists' frame now.
pub(crate) fn lane() -> bool {
    crate::perf::pass_frame()
}

/// Presents prepared in line order (by the line's thread, or by the title's
/// thread without the line).
static PREPARED: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// Set by the thread that translates a recording: the recording's frame.
    static LIST_FRAME: Cell<u64> = const { Cell::new(0) };
    /// Set by the line's thread while it does an entry: the frame the title
    /// gave the entry in (`queue::behind`).
    static ENTRY_FRAME: Cell<u64> = const { Cell::new(0) };
}

/// The frame the title is giving lists for now: one plus its presents.
pub(crate) fn issued_frame() -> u64 {
    crate::queue::issued() + 1
}

/// The frame of the list being recorded or translated on this thread.
pub(crate) fn list_frame() -> u64 {
    match LIST_FRAME.get() {
        0 => issued_frame(),
        f => f,
    }
}

/// Runs `f` with [`list_frame`] at `frame` (a translating thread).
pub(crate) fn with_list_frame<R>(frame: u64, f: impl FnOnce() -> R) -> R {
    let was = LIST_FRAME.replace(frame);
    let r = f();
    LIST_FRAME.set(was);
    r
}

/// The frame the title gave the submission being prepared on this thread
/// (`crate::throttle` marks flights by it).
pub(crate) fn entry_frame() -> u64 {
    match ENTRY_FRAME.get() {
        0 => issued_frame(),
        f => f,
    }
}

/// Runs `f` with [`entry_frame`] at `frame` (the line's thread).
pub(crate) fn with_entry_frame<R>(frame: u64, f: impl FnOnce() -> R) -> R {
    let was = ENTRY_FRAME.replace(frame);
    let r = f();
    ENTRY_FRAME.set(was);
    r
}

/// The frame of the submission being prepared: one plus the presents
/// prepared before it.
pub(crate) fn line_frame() -> u64 {
    PREPARED.load(Relaxed) + 1
}

/// The key of a pass done where submissions are prepared.
pub(crate) fn key(kind: Kind) -> u64 {
    key_with(lane(), crate::frame::current(), line_frame(), kind)
}

fn key_with(lane: bool, title: u64, own: u64, kind: Kind) -> u64 {
    let _ = kind;
    if lane { own } else { title }
}

/// A pass of `kind` fired, keyed `key`; its lists' own frame is `own` and
/// the title's origin count `title`.
pub(crate) fn fired(kind: Kind, title: u64, own: u64) {
    fired_in(&COUNTS, kind, title, own);
}

fn fired_in(c: &Counts, kind: Kind, title: u64, own: u64) {
    let k = kind as usize;
    c.fired[k].fetch_add(1, Relaxed);
    if title > own {
        c.ahead[k].fetch_add(1, Relaxed);
        c.ahead_most[k].fetch_max(title - own, Relaxed);
    }
}

/// Of a heap (its strides table's address): the frames that had their pass
/// lately (with [`lane`]). Lists of two frames are translated at once, so a
/// list of an older frame may come after a newer one's pass.
pub(crate) struct Gate(Mutex<[u64; 8]>);

impl Gate {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new([0; 8]))
    }

    /// Whether `frame` gets its pass now: the first ask for it, and not older
    /// than every frame kept.
    pub(crate) fn first(&self, frame: u64) -> bool {
        let mut kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if kept.contains(&frame) {
            return false;
        }
        let (at, oldest) = kept.iter().copied().enumerate().min_by_key(|&(_, f)| f).unwrap_or((0, 0));
        if oldest != 0 && frame < oldest {
            return false;
        }
        kept[at] = frame;
        true
    }
}

/// The heap pass's decision for a list of frame `own`: the key it runs under,
/// or `None` (the frame had it). At 0 exactly as before: `last` swapped to the
/// title's origin count `title`.
pub(crate) fn heap_due(lane: bool, title: u64, own: u64, last: &std::sync::atomic::AtomicU64, gate: &Gate) -> Option<u64> {
    if lane {
        gate.first(own).then_some(own)
    } else if last.swap(title, Relaxed) == title {
        None
    } else {
        Some(title)
    }
}

/// A list's note ([`crate::host::HostList`]): the frame it wanted the heap
/// pass in (0: it did not), and the heap and key of the pass it carries.
#[derive(Default)]
pub(crate) struct Note {
    wanted: AtomicU64,
    fired: AtomicU64,
    heap: AtomicU64,
}

impl Note {
    pub(crate) fn clear(&self) {
        self.wanted.store(0, Relaxed);
        self.fired.store(0, Relaxed);
        self.heap.store(0, Relaxed);
    }

    /// The list asks for the heap pass (first ask kept), in frame `own`.
    pub(crate) fn wants(&self, own: u64) {
        let _ = self.wanted.compare_exchange(0, own, Relaxed, Relaxed);
    }

    /// The list carries the pass of `heap`.
    pub(crate) fn carries(&self, heap: u64) {
        self.fired.store(1, Relaxed);
        self.heap.store(heap, Relaxed);
    }

    fn read(&self) -> (u64, Option<u64>) {
        let fired = self.fired.load(Relaxed) != 0;
        (self.wanted.load(Relaxed), fired.then(|| self.heap.load(Relaxed)))
    }
}

/// What the frame being prepared had of each pass.
#[derive(Default)]
struct Tally {
    /// Heaps whose pass a list of the frame carried (one entry per pass).
    heap_fired: Vec<u64>,
    heap_wanted: bool,
    picked_fired: u64,
    picked_wanted: bool,
}

/// Since the last frame line.
struct Counts {
    fired: [AtomicU64; 3],
    ahead: [AtomicU64; 3],
    ahead_most: [AtomicU64; 3],
    /// Heap, picked: frames that wanted and got none, that got more than one.
    skipped: [AtomicU64; 2],
    doubled: [AtomicU64; 2],
    /// Lists that wanted the heap pass, prepared before their frame's.
    before: AtomicU64,
    /// Lists prepared in a frame other than the one they were begun in.
    misframed: AtomicU64,
    /// Frames prepared, and the origin count ahead of the line at their
    /// presents: summed, most.
    frames: AtomicU64,
    lag: AtomicU64,
    lag_most: AtomicU64,
    tally: Mutex<Tally>,
}

impl Counts {
    const fn new() -> Self {
        Self {
            fired: [const { AtomicU64::new(0) }; 3],
            ahead: [const { AtomicU64::new(0) }; 3],
            ahead_most: [const { AtomicU64::new(0) }; 3],
            skipped: [const { AtomicU64::new(0) }; 2],
            doubled: [const { AtomicU64::new(0) }; 2],
            before: AtomicU64::new(0),
            misframed: AtomicU64::new(0),
            frames: AtomicU64::new(0),
            lag: AtomicU64::new(0),
            lag_most: AtomicU64::new(0),
            tally: Mutex::new(Tally { heap_fired: Vec::new(), heap_wanted: false, picked_fired: 0, picked_wanted: false }),
        }
    }

    fn tally(&self) -> std::sync::MutexGuard<'_, Tally> {
        self.tally.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A submission of lists with these notes is prepared in frame `line`.
    fn prepared<'a>(&self, line: u64, notes: impl Iterator<Item = &'a Note>) {
        let mut t = None;
        for note in notes {
            let (wanted, fired) = note.read();
            if wanted == 0 {
                continue;
            }
            let t = t.get_or_insert_with(|| self.tally());
            if wanted != line {
                self.misframed.fetch_add(1, Relaxed);
            }
            t.heap_wanted = true;
            match fired {
                Some(heap) => t.heap_fired.push(heap),
                None if t.heap_fired.is_empty() => {
                    self.before.fetch_add(1, Relaxed);
                }
                None => {}
            }
        }
    }

    fn picked(&self, turned: bool) {
        let mut t = self.tally();
        t.picked_wanted = true;
        t.picked_fired += u64::from(turned);
    }

    /// The frame's present was prepared; the title's origin count is `title`
    /// and the frame `line`.
    fn present(&self, title: u64, line: u64) {
        let mut t = self.tally();
        if t.heap_wanted {
            let mut heaps = t.heap_fired.clone();
            heaps.sort_unstable();
            heaps.dedup();
            if heaps.is_empty() {
                self.skipped[0].fetch_add(1, Relaxed);
            }
            self.doubled[0].fetch_add((t.heap_fired.len() - heaps.len()) as u64, Relaxed);
        }
        if t.picked_wanted {
            match t.picked_fired {
                0 => self.skipped[1].fetch_add(1, Relaxed),
                n => self.doubled[1].fetch_add(n - 1, Relaxed),
            };
        }
        *t = Tally::default();
        drop(t);
        let lag = title.saturating_sub(line);
        self.frames.fetch_add(1, Relaxed);
        self.lag.fetch_add(lag, Relaxed);
        self.lag_most.fetch_max(lag, Relaxed);
    }
}

static COUNTS: Counts = Counts::new();

/// A submission of these lists is being prepared (before its passes).
pub(crate) fn prepared<'a>(notes: impl Iterator<Item = &'a Note>) {
    COUNTS.prepared(line_frame(), notes);
}

/// The picked turn was asked for by a submission of the frame being
/// prepared; `turned`: it turned.
pub(crate) fn picked(turned: bool) {
    COUNTS.picked(turned);
}

/// A present was prepared, in line order: the frame ends.
pub(crate) fn present_prepared() {
    COUNTS.present(crate::frame::current(), line_frame());
    PREPARED.fetch_add(1, Relaxed);
}

/// For the frame line.
pub(crate) fn line(frames: f64) {
    let c = &COUNTS;
    let take = |a: &AtomicU64| a.swap(0, Relaxed);
    let per = |a: &AtomicU64| take(a) as f64 / frames.max(1.0);
    let fired: Vec<f64> = c.fired.iter().map(per).collect();
    let ahead: Vec<f64> = c.ahead.iter().map(per).collect();
    let most: Vec<u64> = c.ahead_most.iter().map(take).collect();
    let prepared = take(&c.frames);
    let lag = take(&c.lag) as f64 / prepared.max(1) as f64;
    tracing::info!(
        "passes once a frame (VICTORY_PASS_FRAME={}), per frame: heap pass {:.2} fired, {:.2} of them while the title's origin \
         count was ahead of their lists' frame (by up to {}); frames in line order that wanted it and got none {}, got it \
         twice or more {}; lists prepared before their frame's pass {:.2}; lists prepared in a frame other than they were \
         begun in {:.2}. Picked turn {:.2} fired ({:.2} ahead, up to {}), frames with none {}, twice or more {}. \
         From-writers marks' frame {:.2} recorded ({:.2} ahead, up to {}). The origin count ahead of the line at its \
         presents: {:.2} frames on average, most {}",
        crate::perf::PASS_FRAME.text(),
        fired[0],
        ahead[0],
        most[0],
        take(&c.skipped[0]),
        take(&c.doubled[0]),
        per(&c.before),
        per(&c.misframed),
        fired[1],
        ahead[1],
        most[1],
        take(&c.skipped[1]),
        take(&c.doubled[1]),
        fired[2],
        ahead[2],
        most[2],
        lag,
        take(&c.lag_most),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One list as the line prepares it: its frame (the present that ends
    /// it), and the title's origin count where its pass is decided.
    struct At {
        frame: u64,
        title: u64,
    }

    /// The title's frames 1..=frames, `lists` lists each, prepared in line
    /// order by the other thread while the title's origin count is `lag(f, j)`
    /// frames ahead of list j of frame f.
    fn timeline(frames: u64, lists: u64, lag: impl Fn(u64, u64) -> u64) -> Vec<At> {
        let mut out = Vec::new();
        let mut title = 0;
        for f in 1..=frames {
            for j in 0..lists {
                // The origin count never goes back.
                title = (f + lag(f, j)).max(title);
                out.push(At { frame: f, title });
            }
        }
        out
    }

    /// For each frame: the passes its own lists carried, and the passes keyed
    /// to it that ran on another frame's lists.
    fn run(lane: bool, at: &[At], frames: u64) -> (Vec<u64>, u64, Counts) {
        let last = AtomicU64::new(u64::MAX);
        let gate = Gate::new();
        let counts = Counts::new();
        let mut own = vec![0u64; frames as usize + 1];
        let mut wrong = 0;
        let mut line = 1;
        for a in at {
            while line < a.frame {
                counts.present(a.title, line);
                line += 1;
            }
            let note = Note::default();
            note.wants(a.frame);
            if let Some(key) = heap_due(lane, a.title, a.frame, &last, &gate) {
                note.carries(1);
                fired_in(&counts, Kind::Heap, a.title, a.frame);
                if key == a.frame {
                    own[a.frame as usize] += 1;
                } else {
                    wrong += 1;
                }
            }
            counts.prepared(line, std::iter::once(&note));
        }
        counts.present(at.last().map_or(0, |a| a.title), line);
        (own, wrong, counts)
    }

    /// The origin count running 0 to 3 frames ahead of the line, stepping in
    /// the middle of a frame's lists: keyed by it (0) the pass fires on the
    /// frame before's lists for the next frame, and frames are left without
    /// one; keyed by the lists' frame (1) every frame has exactly one, on its
    /// own first list.
    #[test]
    fn passes_keyed_by_the_origin_count_fire_for_the_wrong_frame_and_lane_keys_never_do() {
        const FRAMES: u64 = 40;
        const LISTS: u64 = 12;
        for ahead in 0..=3u64 {
            // The title's origin count steps a list or more before the line's
            // frame does (it starts its next frame while the line prepares
            // this one's last lists), plus `ahead` whole frames.
            let lag = |_f: u64, j: u64| ahead + u64::from(j >= LISTS - 3);
            let at = timeline(FRAMES, LISTS, lag);
            let (own, wrong, counts) = run(false, &at, FRAMES);
            // The old path: every frame's pass is keyed to a frame other
            // than the lists it runs on; no frame after the first has one
            // on its own lists (the first only when the title is not ahead).
            assert!(wrong >= FRAMES, "ahead {ahead}: {wrong} passes on another frame's lists");
            assert!(own[2..].iter().all(|&n| n == 0), "ahead {ahead}: {own:?}");
            assert_eq!(own[1], u64::from(ahead == 0), "ahead {ahead}");
            assert!(counts.ahead[0].load(Relaxed) >= FRAMES, "ahead {ahead}");
            // The counters see it: the frames' lists prepared before a pass
            // of their own, and the origin count ahead of the line.
            assert!(counts.before.load(Relaxed) >= (FRAMES - 1) * (LISTS - 3), "ahead {ahead}");
            assert_eq!(counts.misframed.load(Relaxed), 0);
            assert!(counts.lag_most.load(Relaxed) > ahead);
            let (own, wrong, counts) = run(true, &at, FRAMES);
            assert_eq!(wrong, 0, "ahead {ahead}");
            assert!(own[1..].iter().all(|&n| n == 1), "ahead {ahead}: {own:?}");
            assert_eq!(counts.skipped[0].load(Relaxed), 0);
            assert_eq!(counts.doubled[0].load(Relaxed), 0);
            assert_eq!(counts.before.load(Relaxed), 0, "the frame's first list carries it");
            assert_eq!(counts.fired[0].load(Relaxed), FRAMES);
        }
    }

    /// The origin count stepping by a frame in the middle of a frame (lag 0
    /// before, 1 after): with the old key that frame's pass lands on its
    /// last lists, the next frame's lists find "their" frame done and have
    /// none: the next frame's bytes reach them a frame late. Counted as
    /// lists before their frame's pass.
    #[test]
    fn a_mid_frame_origin_step_leaves_the_next_frames_first_lists_without_their_pass() {
        const LISTS: u64 = 10;
        let at = timeline(6, LISTS, |_f, j| u64::from(j >= 7));
        let (own, wrong, counts) = run(false, &at, 6);
        // Frame 1's first list fires keyed 1 (own); its 8th fires keyed 2
        // (frame 2's pass, on frame 1's lists); frame 2's lists then skip.
        assert_eq!(own[1], 1);
        assert!(own[2..].iter().all(|&n| n == 0), "{own:?}");
        assert_eq!(wrong, 6);
        // Frames 2.. prepared every list before a pass of their own.
        assert!(counts.before.load(Relaxed) >= 5 * 7, "{}", counts.before.load(Relaxed));
        let (own, wrong, counts) = run(true, &at, 6);
        assert_eq!((own[1..].to_vec(), wrong), (vec![1; 6], 0));
        assert_eq!(counts.before.load(Relaxed), 0);
    }

    /// Lists of two frames translated at once: an older frame's list after a
    /// newer one's pass gets its own frame's pass if that frame had none, and
    /// never a second one.
    #[test]
    fn the_gate_gives_each_frame_one_pass_in_any_order() {
        let g = Gate::new();
        assert!(g.first(5));
        assert!(g.first(7));
        assert!(!g.first(5));
        assert!(g.first(6), "frame 6's first list came after frame 7's");
        assert!(!g.first(6) && !g.first(7));
        for f in 8..=20 {
            assert!(g.first(f));
        }
        assert!(!g.first(9), "older than every frame kept, and had it");
        assert!(!g.first(3), "older than every frame kept");
        assert!(g.first(21));
    }

    /// At 0 the decision is the old one, step for step: the origin count
    /// swapped into the heap's frame, no other state read or written.
    #[test]
    fn at_0_the_heap_decision_is_the_old_one() {
        let last = AtomicU64::new(u64::MAX);
        let old = AtomicU64::new(u64::MAX);
        let gate = Gate::new();
        let mut state = 0x1234_5678u64;
        for _ in 0..10_000 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let title = (state >> 40) % 16;
            let own = (state >> 20) % 16 + 1;
            let was = old.swap(title, Relaxed) == title;
            assert_eq!(heap_due(false, title, own, &last, &gate), (!was).then_some(title));
        }
        assert_eq!(*gate.0.lock().unwrap(), [0; 8], "the gate is not touched at 0");
        assert_eq!(key_with(false, 9, 4, Kind::Picked), 9);
        assert_eq!(key_with(true, 9, 4, Kind::Ahead), 4);
    }

    /// The picked turn's frames in line order: none and doubles counted.
    #[test]
    fn picked_turns_are_tallied_per_frame() {
        let c = Counts::new();
        c.picked(true);
        c.picked(false);
        c.present(3, 1);
        c.picked(false);
        c.present(4, 2);
        c.picked(true);
        c.picked(true);
        c.present(5, 3);
        c.present(5, 4);
        assert_eq!((c.skipped[1].load(Relaxed), c.doubled[1].load(Relaxed)), (1, 1));
        assert_eq!((c.frames.load(Relaxed), c.lag.load(Relaxed), c.lag_most.load(Relaxed)), (4, 2 + 2 + 2 + 1, 2));
    }
}
