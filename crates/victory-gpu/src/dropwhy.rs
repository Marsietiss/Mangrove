//! Why the host did not run what the title recorded, by reason, for the
//! frame line (`VICTORY_DROP_REASONS=1`, read at launch; default off).
//!
//! The frame line says "dropped N without a host pipeline (M being made)
//! and K indirect": N counts the draws, mesh dispatches and dispatches not
//! run (`crate::draw`'s `DROPPED`), K the indirect executions not run
//! (`crate::list`'s `INDIRECT`). Every site that adds to either adds here
//! in the same call ([`dropped`], [`indirect_dropped`]), under what was not
//! run ([`Op`]) and why ([`Why`]): a second's reasons add up to that
//! second's N and K (but for the few recorded between the two swaps). Beside
//! them: draws run anyway with a vertex buffer view left empty (its slot
//! unset, or no host copy of its buffer) or with the sample-mask twin
//! ([`drawn_anyway`]), and drops in neither count ([`Uncounted`]).
//!
//! Counting is always on: one relaxed add per drop, per such draw. The
//! switch only prints, and logs up to [`SAMPLES`] samples of each kind a run
//! ([`sample`]) with the pipeline's shaders and the title address of the
//! missing buffer. Host-side only: nothing the title sees changes.
// (Without a host GPU nothing draws: the indirect count alone is used.)
#![cfg_attr(not(windows), allow(dead_code))]

use std::fmt::Write as _;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

/// What was not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Draw,
    Indexed,
    Mesh,
    Dispatch,
    /// An indirect execution whose kind is not one of the above.
    Other,
}

impl Op {
    const ALL: usize = 5;
    const NAMES: [&'static str; Op::ALL] = ["draw", "indexed", "mesh", "dispatch", "other"];

    /// An indirect signature's kind (PC numbering: 0 draw, 1 indexed draw,
    /// 2 dispatch, 10 mesh dispatch; the console's single-pass dispatch,
    /// 105, runs as a dispatch).
    pub(crate) fn of_kind(kind: u32) -> Op {
        match kind {
            0 => Op::Draw,
            1 => Op::Indexed,
            2 | 105 => Op::Dispatch,
            10 => Op::Mesh,
            _ => Op::Other,
        }
    }
}

/// Why it was not run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Why {
    /// No site said why: a path these counters miss.
    #[default]
    Unattributed,
    /// `VICTORY_SKIP_PIPELINES` (diagnostics builds).
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    Skipped,
    /// A stage of the ray-tracing structure builder, which is off.
    BuilderOff,
    /// No pipeline set.
    NoPipeline,
    /// Left out on purpose (`pipeline::make::left_out`): ray-tracing
    /// resolve without BVH, water transmission, ray activation, another.
    LeftOutRtResolve,
    LeftOutWater,
    LeftOutActivateRays,
    LeftOutOther,
    /// The host refused the pipeline, or a shader of it does not translate.
    Refused,
    /// Still being made after the frame's wait.
    Pending,
    /// A draw with a compute pipeline, a mesh dispatch with a vertex one...
    WrongKind,
    /// Binding failed: a descriptor table found no free slots.
    BindTableSlots,
    /// Binding failed: title memory by address without a view heap.
    BindMemoryNoHeap,
    /// Binding failed: a root view (SRV or UAV table) without a view heap.
    BindRootViewNoHeap,
    /// Binding failed: a root UAV with nothing to bind (direct root views).
    BindRootUavNothing,
    /// Binding failed: no dynamic slot for a root view (`alloc_dynamic`).
    BindNoDynamicSlot,
    /// A split console dispatch past the host's X limit.
    SplitTooLarge,
    /// Mesh draws switched off (`VICTORY_MESH_TEST`).
    MeshOff,
    /// The host list is not a List6 (no mesh dispatch).
    NoList6,
    /// An indexed draw whose index buffer has no host copy.
    IndexShadow,
    /// Rectangles that could not be expanded or drawn.
    Rects,
    /// Indirect: the arguments outside the title's buffers.
    ArgumentsOutside,
    /// Indirect: the count outside the title's buffers.
    CountOutside,
    /// Indirect: no host signature for the kind and stride.
    NoSignature,
    /// Indirect: not bounded (no clamp, or arguments not 4-byte aligned).
    NotBounded,
    /// Indirect: a signature of more than one argument, or another first one.
    SignatureNotOne,
    /// Indirect: the argument buffer is none of ours.
    ArgumentBufferUnknown,
    /// Indirect: the count buffer is none of ours.
    CountBufferUnknown,
    /// Indirect: the list records nowhere (no host list).
    NoHostList,
}

impl Why {
    const ALL: usize = 29;
    const NAMES: [&'static str; Why::ALL] = [
        "unattributed",
        "skipped",
        "builder-off",
        "no-pipeline-set",
        "left-out-rt-resolve",
        "left-out-water-transmission",
        "left-out-activate-rays",
        "left-out-other",
        "refused",
        "pending",
        "wrong-kind",
        "bind-table-slots",
        "bind-memory-no-heap",
        "bind-root-view-no-heap",
        "bind-root-uav-nothing",
        "bind-no-dynamic-slot",
        "split-too-large",
        "mesh-off",
        "no-list6",
        "index-shadow",
        "rectangles",
        "arguments-outside",
        "count-outside",
        "no-signature",
        "not-bounded",
        "signature-not-one",
        "argument-buffer-unknown",
        "count-buffer-unknown",
        "no-host-list",
    ];
}

/// Not run, and in neither N nor K.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Uncounted {
    /// A dispatch with a graphics pipeline.
    DispatchGraphicsPipeline,
    /// The alpha cascade pass skipped on purpose (live `cascade_alpha`),
    /// direct or indirect.
    CascadeAlphaSkipped,
    /// `DispatchMeshX` with its group count in GPU memory.
    MeshXIndirect,
    /// `ExecuteIndirect` with a signature whose layout is not known.
    IndirectUnknownLayout,
}

impl Uncounted {
    const ALL: usize = 4;
    const NAMES: [&'static str; Uncounted::ALL] = [
        "dispatch-graphics-pipeline",
        "cascade-alpha-skipped",
        "mesh-x-indirect",
        "indirect-unknown-layout",
    ];
}

/// [`drawn_anyway`]'s flags: a vertex slot the pipeline reads was empty
/// (no address or no size), had no host copy of its buffer, the draw took
/// the sample-mask twin.
pub(crate) const SLOT_EMPTY: u8 = 1;
pub(crate) const SHADOW_MISSING: u8 = 2;
pub(crate) const MASKED: u8 = 4;

/// Samples logged per kind a run.
pub(crate) const SAMPLES: u32 = 8;

/// What [`sample`] counts.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Sample {
    SlotEmpty,
    ShadowMissing,
    IndexShadow,
    Masked,
}

/// The counters. One table for the process ([`TABLE`]); tests make their own.
struct Table {
    drops: [[AtomicU64; Why::ALL]; Op::ALL],
    indirect: [[AtomicU64; Why::ALL]; Op::ALL],
    uncounted: [AtomicU64; Uncounted::ALL],
    /// Draws run with an empty vertex view, of them with a slot empty and
    /// with a copy missing, their vertices (indices; direct draws), and
    /// draws run with the masked twin.
    drawn: [AtomicU64; 5],
}

/// A second's counts, taken from a [`Table`].
#[derive(Clone, Debug, PartialEq, Eq)]
struct Snapshot {
    drops: [[u64; Why::ALL]; Op::ALL],
    indirect: [[u64; Why::ALL]; Op::ALL],
    uncounted: [u64; Uncounted::ALL],
    drawn: [u64; 5],
}

impl Table {
    const fn new() -> Table {
        Table {
            drops: [const { [const { AtomicU64::new(0) }; Why::ALL] }; Op::ALL],
            indirect: [const { [const { AtomicU64::new(0) }; Why::ALL] }; Op::ALL],
            uncounted: [const { AtomicU64::new(0) }; Uncounted::ALL],
            drawn: [const { AtomicU64::new(0) }; 5],
        }
    }

    fn dropped(&self, total: &AtomicU64, op: Op, why: Why) {
        total.fetch_add(1, Relaxed);
        self.drops[op as usize][why as usize].fetch_add(1, Relaxed);
    }

    fn indirect_dropped(&self, total: &AtomicU64, op: Op, why: Why) {
        total.fetch_add(1, Relaxed);
        self.indirect[op as usize][why as usize].fetch_add(1, Relaxed);
    }

    fn drawn_anyway(&self, flags: u8, vertices: u64) {
        if flags & (SLOT_EMPTY | SHADOW_MISSING) != 0 {
            self.drawn[0].fetch_add(1, Relaxed);
            self.drawn[3].fetch_add(vertices, Relaxed);
            if flags & SLOT_EMPTY != 0 {
                self.drawn[1].fetch_add(1, Relaxed);
            }
            if flags & SHADOW_MISSING != 0 {
                self.drawn[2].fetch_add(1, Relaxed);
            }
        }
        if flags & MASKED != 0 {
            self.drawn[4].fetch_add(1, Relaxed);
        }
    }

    fn take(&self) -> Snapshot {
        let swap = |a: &AtomicU64| a.swap(0, Relaxed);
        Snapshot {
            drops: self.drops.each_ref().map(|row| row.each_ref().map(swap)),
            indirect: self.indirect.each_ref().map(|row| row.each_ref().map(swap)),
            uncounted: self.uncounted.each_ref().map(swap),
            drawn: self.drawn.each_ref().map(swap),
        }
    }
}

impl Snapshot {
    /// The cells of `table` that are not 0, most first (then in table
    /// order), as "op why n".
    fn reasons(text: &mut String, table: &[[u64; Why::ALL]; Op::ALL], frames: f64) {
        let total: u64 = table.iter().flatten().sum();
        let _ = write!(text, "total {:.1}", total as f64 / frames);
        let mut cells: Vec<(u64, usize, usize)> = Vec::new();
        for (op, row) in table.iter().enumerate() {
            for (why, &n) in row.iter().enumerate() {
                if n != 0 {
                    cells.push((n, op, why));
                }
            }
        }
        cells.sort_by(|a, b| b.0.cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
        for (i, &(n, op, why)) in cells.iter().enumerate() {
            text.push_str(if i == 0 { ": " } else { ", " });
            let _ = write!(text, "{} {} {:.1}", Op::NAMES[op], Why::NAMES[why], n as f64 / frames);
        }
    }

    /// The frame line's segment, per frame over `frames` frames.
    fn line(&self, frames: f64) -> String {
        let frames = frames.max(1.0);
        let per = |n: u64| n as f64 / frames;
        let mut text = String::from("drops by reason, per frame: ");
        Self::reasons(&mut text, &self.drops, frames);
        let [any, empty, missing, vertices, masked] = self.drawn;
        let _ = write!(
            text,
            "; drawn with an empty vertex view {:.1} (slot empty {:.1}, shadow missing {:.1}; {:.0} vertices or indices in direct draws), masked twin {:.1}",
            per(any),
            per(empty),
            per(missing),
            per(vertices),
            per(masked)
        );
        text.push_str("; indirect not run by reason: ");
        Self::reasons(&mut text, &self.indirect, frames);
        text.push_str("; not run and in neither count: ");
        let mut none = true;
        for (i, &n) in self.uncounted.iter().enumerate() {
            if n != 0 {
                let _ = write!(text, "{}{} {:.1}", if none { "" } else { ", " }, Uncounted::NAMES[i], per(n));
                none = false;
            }
        }
        if none {
            text.push_str("none");
        }
        text
    }
}

static TABLE: Table = Table::new();

/// `VICTORY_DROP_REASONS=1`: the line and the samples (read once).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_DROP_REASONS").is_some_and(|v| v == "1"))
}

/// A drop that adds to `total` (the frame line's N), counted under `op`
/// and `why` in the same call.
#[inline]
pub(crate) fn dropped(total: &AtomicU64, op: Op, why: Why) {
    TABLE.dropped(total, op, why);
}

/// An indirect execution not run, added to `total` (the frame line's K)
/// and counted under `op` and `why` in the same call.
#[inline]
pub(crate) fn indirect_dropped(total: &AtomicU64, op: Op, why: Why) {
    TABLE.indirect_dropped(total, op, why);
}

/// Something not run that neither N nor K counts.
#[inline]
pub(crate) fn uncounted(what: Uncounted) {
    TABLE.uncounted[what as usize].fetch_add(1, Relaxed);
}

/// A draw run with `flags` ([`SLOT_EMPTY`], [`SHADOW_MISSING`],
/// [`MASKED`]; 0: nothing to count) over `vertices` vertices or indices
/// (with its instances; 0 where not known).
#[inline]
pub(crate) fn drawn_anyway(flags: u8, vertices: u64) {
    if flags != 0 {
        TABLE.drawn_anyway(flags, vertices);
    }
}

/// Whether to log one more sample of `what`: the switch is on and fewer
/// than [`SAMPLES`] were logged this run.
pub(crate) fn sample(what: Sample) -> bool {
    static LOGGED: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];
    let n = &LOGGED[what as usize];
    on() && n.load(Relaxed) < SAMPLES && n.fetch_add(1, Relaxed) < SAMPLES
}

/// With the switch on: the frame line's segment over the counts since the
/// last call, per frame over `frames` frames (taken with the frame line's
/// N and K). Off: `None`, and nothing is taken.
pub(crate) fn take(frames: f64) -> Option<String> {
    on().then(|| TABLE.take().line(frames))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cover_every_reason() {
        assert_eq!(Why::NAMES.len(), Why::NoHostList as usize + 1);
        assert_eq!(Op::NAMES.len(), Op::Other as usize + 1);
        assert_eq!(Uncounted::NAMES.len(), Uncounted::IndirectUnknownLayout as usize + 1);
        // Names are single words for grep: no spaces, none twice.
        for names in [&Why::NAMES[..], &Op::NAMES[..], &Uncounted::NAMES[..]] {
            for (i, n) in names.iter().enumerate() {
                assert!(!n.contains(' ') && !n.is_empty(), "{n}");
                assert!(!names[..i].contains(n), "{n} twice");
            }
        }
    }

    /// A model of a second of recording: every N and K site goes through
    /// the paired calls, so the reasons add up to the totals.
    #[test]
    fn reasons_add_up_to_the_totals() {
        let table = Table::new();
        let (dropped, indirect) = (AtomicU64::new(0), AtomicU64::new(0));
        let ops = [Op::Draw, Op::Indexed, Op::Mesh, Op::Dispatch, Op::Other];
        let whys = [Why::Pending, Why::LeftOutRtResolve, Why::Refused, Why::BindTableSlots, Why::IndexShadow, Why::Unattributed];
        // A fixed, uneven spread (a linear congruential walk).
        let mut x = 7u32;
        for _ in 0..5_000 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let (op, why) = (ops[(x >> 8) as usize % ops.len()], whys[(x >> 16) as usize % whys.len()]);
            if x & 1 == 0 {
                table.dropped(&dropped, op, why);
            } else {
                table.indirect_dropped(&indirect, op, why);
            }
            if x & 6 == 6 {
                table.drawn_anyway(SLOT_EMPTY | MASKED, 3);
            }
        }
        let s = table.take();
        let n = dropped.swap(0, Relaxed);
        let k = indirect.swap(0, Relaxed);
        assert_eq!(s.drops.iter().flatten().sum::<u64>(), n);
        assert_eq!(s.indirect.iter().flatten().sum::<u64>(), k);
        assert_eq!(n + k, 5_000);
        assert!(n > 0 && k > 0);
        // Taken: all 0 now, and the next second starts from 0.
        assert_eq!(table.take(), Snapshot { drops: [[0; Why::ALL]; Op::ALL], indirect: [[0; Why::ALL]; Op::ALL], uncounted: [0; 4], drawn: [0; 5] });
    }

    #[test]
    fn drawn_anyway_counts_each_draw_once() {
        let table = Table::new();
        table.drawn_anyway(SLOT_EMPTY | SHADOW_MISSING, 300);
        table.drawn_anyway(SHADOW_MISSING, 30);
        table.drawn_anyway(MASKED, 1_000);
        table.drawn_anyway(0, 5);
        assert_eq!(table.take().drawn, [2, 1, 2, 330, 1]);
    }

    #[test]
    fn the_line_lists_what_is_not_zero_most_first() {
        let table = Table::new();
        let total = AtomicU64::new(0);
        for _ in 0..600 {
            table.dropped(&total, Op::Dispatch, Why::Pending);
        }
        for _ in 0..30 {
            table.dropped(&total, Op::Indexed, Why::IndexShadow);
        }
        for _ in 0..60 {
            table.dropped(&total, Op::Dispatch, Why::LeftOutRtResolve);
        }
        let k = AtomicU64::new(0);
        for _ in 0..4 {
            table.indirect_dropped(&k, Op::Mesh, Why::MeshOff);
        }
        table.drawn_anyway(SLOT_EMPTY, 120);
        table.drawn_anyway(SHADOW_MISSING | SLOT_EMPTY, 60);
        for _ in 0..8 {
            table.drawn_anyway(MASKED, 0);
        }
        table.uncounted[Uncounted::MeshXIndirect as usize].fetch_add(2, Relaxed);
        let line = table.take().line(2.0);
        assert_eq!(
            line,
            "drops by reason, per frame: total 345.0: dispatch pending 300.0, dispatch left-out-rt-resolve 30.0, \
             indexed index-shadow 15.0; drawn with an empty vertex view 1.0 (slot empty 1.0, shadow missing 0.5; \
             90 vertices or indices in direct draws), masked twin 4.0; indirect not run by reason: total 2.0: \
             mesh mesh-off 2.0; not run and in neither count: mesh-x-indirect 1.0"
        );
        // A quiet second.
        assert_eq!(
            table.take().line(60.0),
            "drops by reason, per frame: total 0.0; drawn with an empty vertex view 0.0 (slot empty 0.0, \
             shadow missing 0.0; 0 vertices or indices in direct draws), masked twin 0.0; indirect not run \
             by reason: total 0.0; not run and in neither count: none"
        );
        // No frames counted: per frame over one.
        assert!(table.take().line(0.0).starts_with("drops by reason, per frame: total 0.0;"));
    }

    /// Every site that adds to N or K goes through [`dropped`] or
    /// [`indirect_dropped`]: no bare add to either counter is left.
    #[test]
    fn no_bare_adds_to_the_totals() {
        let draw = include_str!("draw.rs");
        let list = include_str!("list.rs");
        assert!(!draw.contains("DROPPED.fetch_add"), "a bare add to DROPPED in draw.rs");
        assert!(!list.contains("INDIRECT.fetch_add"), "a bare add to INDIRECT in list.rs");
        assert!(draw.contains("crate::dropwhy::dropped(&DROPPED"));
        assert!(list.contains("crate::dropwhy::indirect_dropped(&INDIRECT"));
    }
}
