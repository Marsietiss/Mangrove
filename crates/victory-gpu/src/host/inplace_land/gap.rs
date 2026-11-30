//! Lines with gaps (ZEROCOPY-GAP): ways to land a 64-byte line whose stored
//! dwords have gaps between them at close to the price of a line written in
//! one run, without storing a dword the pass does not own (that would undo
//! title CPU writes; only F does, to size the damage). Each is a variant of
//! the gate's store pass (`gate.rs`), made the same way, by text substitution
//! of [`COUNT_PASS`]. Built for these tests only; the host never makes them.
//! The card tests are run by name:
//!
//! ```text
//! cargo test -p victory-gpu --lib host::inplace_land::gap::card_gap_bus -- --ignored --nocapture --test-threads=1
//! cargo test -p victory-gpu --lib host::inplace_land::gap::card_gap_race -- --ignored --nocapture --test-threads=1
//! ```
//!
//! - `VICTORY_GAP_ONLY` (bus): the [`Way`]s measured, by key, comma-separated
//!   (`one,split,split_lists,split_fenced,line,page,columns,copy,fill,runloop,runloop_free,split_free`); all when unset.
//!   `VICTORY_GAP_SIZES` (bus): the sizes of the rows in KiB (`8192,65536`).
//! - `VICTORY_GAP_RACE` (race): the ways raced (`split,split_free,line,page,columns,fill`
//!   when unset); `VICTORY_GATE_LANDINGS` the landings of the one run (2,000).

use std::collections::HashMap;

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

use super::gate::{
    ALTERNATE, DENSE, Gate, HALF_LINES, HostMem, LINE, Landing, PIECE_DWORDS, RACE, Raced, SPARSE, Stamps, count_signature, game_running, mask, median, race_with,
    records, value,
};
use super::rig::{Rig, card};
use super::{COUNT_PASS, PIECE, pipeline};
use crate::host::transition;

/// How a landing's store reaches title memory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Way {
    /// A: the gate's store pass: one dispatch, a thread per dword, each owned
    /// dword stored by its thread.
    OnePass,
    /// B1: a dispatch per run index, a UAV barrier between: dispatch `j`
    /// stores only the `j`-th run of each line.
    Split,
    /// B2: B1 with one ExecuteCommandLists per dispatch.
    SplitLists,
    /// B3: B2 with the fence signalled after each list.
    SplitFenced,
    /// C1: one thread per line stores the line's owned dwords in address
    /// order.
    LineThread,
    /// C2: one thread per 4 KiB page stores the page's owned dwords in
    /// address order (its own compare); then the count, a second dispatch.
    PageThread,
    /// D: 16 dispatches, a UAV barrier between: dispatch `i` stores column
    /// `i` of every line (1 dword in 16).
    Columns,
    /// E: no store; one CopyBufferRegion per run of each line, card side to
    /// title memory.
    CopyRuns,
    /// F: a thread per line loads the title's line, puts the owned dwords in
    /// and stores the whole line in one run. Undoes CPU stores by design.
    GapFill,
    /// G1: one dispatch; each group stores run 0 of its lines, then run 1,
    /// and so on, a device-memory barrier with group sync between.
    RunLoop,
    /// G1b: G1 with no barrier between the runs.
    RunLoopFree,
    /// G2: B1 with no barrier between the store dispatches; the twin and the
    /// counts change in one more dispatch, after a UAV barrier (without it
    /// the last store dispatch could change the twin under an earlier one).
    SplitFree,
}

impl Way {
    const ALL: [Way; 12] = [
        Way::OnePass,
        Way::Split,
        Way::SplitLists,
        Way::SplitFenced,
        Way::LineThread,
        Way::PageThread,
        Way::Columns,
        Way::CopyRuns,
        Way::GapFill,
        Way::RunLoop,
        Way::RunLoopFree,
        Way::SplitFree,
    ];

    fn key(self) -> &'static str {
        match self {
            Way::OnePass => "one",
            Way::Split => "split",
            Way::SplitLists => "split_lists",
            Way::SplitFenced => "split_fenced",
            Way::LineThread => "line",
            Way::PageThread => "page",
            Way::Columns => "columns",
            Way::CopyRuns => "copy",
            Way::GapFill => "fill",
            Way::RunLoop => "runloop",
            Way::RunLoopFree => "runloop_free",
            Way::SplitFree => "split_free",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Way::OnePass => "A one pass (gate store)",
            Way::Split => "B1 split, dispatch per run + UAV barrier",
            Way::SplitLists => "B2 split, ExecuteCommandLists per run",
            Way::SplitFenced => "B3 split, ExecuteCommandLists + fence signal per run",
            Way::LineThread => "C1 thread per 64 B line, in order",
            Way::PageThread => "C2 thread per 4 KiB page, in order (+ count dispatch)",
            Way::Columns => "D 16 dispatches by dword column + UAV barrier",
            Way::CopyRuns => "E CopyBufferRegion per run",
            Way::GapFill => "F thread per line: title load, whole-line store (unsafe)",
            Way::RunLoop => "G1 one dispatch, runs in turn, device barrier + group sync",
            Way::RunLoopFree => "G1b one dispatch, runs in turn, no barrier",
            Way::SplitFree => "G2 split, no barrier between runs (+ count dispatch)",
        }
    }

    /// The variant's mode in [`variant_pass`] (0: none, the gate's pass or
    /// copies).
    pub(super) fn mode(self) -> u32 {
        match self {
            Way::Split | Way::SplitLists | Way::SplitFenced | Way::SplitFree => 1,
            Way::Columns => 2,
            Way::LineThread => 3,
            Way::GapFill => 4,
            Way::PageThread => 5,
            Way::RunLoop => 6,
            Way::RunLoopFree => 7,
            Way::OnePass | Way::CopyRuns => 0,
        }
    }
}

/// The declarations the variants add after the count's results.
const HEADER: &str = r#"RWByteAddressBuffer results : register(u1);
RWByteAddressBuffer title : register(u2);
cbuffer Step : register(b1) {
    uint pass_no; // this dispatch of the landing's
    uint passes;  // the landing's dispatches: the twin and the counts change in the last only
    uint runs;    // the most runs a line has (G1)
    uint spare;
};
// A bit per dword of each of the group's four lines whose four bytes all
// changed (the dwords the pass owns), and the card side of those.
groupshared uint owned[4];
groupshared uint vals[64];
bool whole(uint x) {
    return (x & 0x000000FFu) != 0u && (x & 0x0000FF00u) != 0u && (x & 0x00FF0000u) != 0u && (x & 0xFF000000u) != 0u;
}"#;

/// What every mode knows after the group's barrier: the lines' owned dwords;
/// `run` is which run of its line a thread's dword is in (0 the first).
const STORE_HEAD: &str = r#"    // The store, the lines' owned dwords and their values known.
    uint line_m = owned[t >> 4u];
    uint i = t & 15u;
    bool mine = d < dwords && ((line_m >> i) & 1u) != 0u;
    uint run = countbits((line_m & ~(line_m << 1u)) & ((2u << i) - 1u)) - 1u;
"#;

/// What mode `mode` ([`Way::mode`]) stores, after [`STORE_HEAD`]; only this
/// mode's code goes into its source.
fn store_body(mode: u32) -> String {
    match mode {
        // B: dispatch `pass_no` stores the `pass_no`-th run of each line.
        1 => "    if (mine && run == pass_no) title.Store(title_lo + d * 4u, vals[t]);\n".to_owned(),
        // D: dispatch `pass_no` stores column `pass_no` of each line.
        2 => "    if (mine && i == pass_no) title.Store(title_lo + d * 4u, vals[t]);\n".to_owned(),
        // C1: the line's first thread stores its owned dwords in order.
        3 => r#"    if (d < dwords && i == 0u) {
        [loop] for (uint j = 0u; j < 16u; j++) {
            if (((line_m >> j) & 1u) != 0u) title.Store(title_lo + (d + j) * 4u, vals[t + j]);
        }
    }
"#
        .to_owned(),
        // F: the line's first thread loads the title's line (unless the pass
        // owns all of it), puts the owned dwords in and stores it whole.
        4 => {
            let fill: String = (0..4)
                .map(|q| {
                    let parts: Vec<String> = (0..4)
                        .map(|j| format!("((line_m >> {i}u) & 1u) != 0u ? vals[t + {i}u] : w{q}.{c}", i = q * 4 + j, c = ["x", "y", "z", "w"][j]))
                        .collect();
                    format!("        title.Store4(a + {}u, uint4({}));\n", q * 16, parts.join(", "))
                })
                .collect();
            format!(
                r#"    if (d < dwords && i == 0u && line_m != 0u) {{
        uint a = title_lo + d * 4u;
        uint4 w0 = uint4(0u, 0u, 0u, 0u);
        uint4 w1 = w0;
        uint4 w2 = w0;
        uint4 w3 = w0;
        if (line_m != 0xFFFFu) {{
            w0 = title.Load4(a);
            w1 = title.Load4(a + 16u);
            w2 = title.Load4(a + 32u);
            w3 = title.Load4(a + 48u);
        }}
{fill}    }}
"#
            )
        }
        // C2: in the first dispatch, the page's first thread compares its
        // page itself (the twin is not yet stored) and stores in order.
        5 => r#"    if (pass_no == 0u && t == 0u && (g.x & 15u) == 0u && d < dwords) {
        [loop] for (uint l = 0u; l < 64u; l++) {
            uint e = d + l * 16u;
            [unroll] for (uint q = 0u; q < 4u; q++) {
                uint4 c4 = card.Load4(lo + (e + q * 4u) * 4u);
                uint4 x4 = c4 ^ twin.Load4(lo + (e + q * 4u) * 4u);
                [unroll] for (uint j = 0u; j < 4u; j++) {
                    if (whole(x4[j])) title.Store(title_lo + (e + q * 4u + j) * 4u, c4[j]);
                }
            }
        }
    }
"#
        .to_owned(),
        // G1 (6) and G1b (7): run 0 of the group's lines, then run 1, ...
        6 | 7 => format!(
            r#"    [loop] for (uint q = 0u; q < runs; q++) {{
        if (mine && run == q) title.Store(title_lo + d * 4u, vals[t]);
{}    }}
"#,
            if mode == 6 { "        DeviceMemoryBarrierWithGroupSync();\n" } else { "" }
        ),
        _ => panic!("no store variant {mode}"),
    }
}

/// The store variant `mode` ([`Way::mode`]): [`COUNT_PASS`] with title
/// memory (`u2`, its start in the piece's fourth constant as in the gate's
/// variant) and a second set of constants (`b1`); the owned dwords of each
/// line gathered in group memory, the store made after the group's barrier.
/// A landing may take several dispatches (`pass_no` of `passes`): the twin
/// and the class counts change in the last only, so every dispatch sees the
/// same owned dwords.
pub(super) fn variant_pass(mode: u32) -> String {
    let stores = format!("    // Variant {mode}.\n{STORE_HEAD}{}", store_body(mode));
    let mut source = COUNT_PASS.to_owned();
    let swaps: [(&str, String); 7] = [
        ("UAV(u0), UAV(u1)\"", "UAV(u0), UAV(u1), UAV(u2), RootConstants(num32BitConstants=4, b1)\"".to_owned()),
        ("uint unused;", "uint title_lo;".to_owned()),
        ("RWByteAddressBuffer results : register(u1);", HEADER.to_owned()),
        ("if (t < 3u) counts[t] = 0u;", "if (t < 3u) counts[t] = 0u;\n    if (t < 4u) owned[t] = 0u;".to_owned()),
        ("twin.Store(at, c);", "if (pass_no + 1u == passes) twin.Store(at, c);".to_owned()),
        (
            "InterlockedAdd(counts[k], 1u, was);",
            "if (pass_no + 1u == passes) InterlockedAdd(counts[k], 1u, was);\n            if (k == 0u) InterlockedOr(owned[t >> 4u], 1u << (t & 15u));\n            vals[t] = c;"
                .to_owned(),
        ),
        ("    if (t < 3u && counts[t] != 0u) {", format!("{stores}    if (t < 3u && counts[t] != 0u) {{")),
    ];
    for (from, to) in swaps {
        assert_eq!(source.matches(from).count(), 1, "the count pass changed: {from}");
        source = source.replace(from, &to);
    }
    source
}

/// A variant's pipeline and its command signature (the count's records).
struct Variant {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    signature: ID3D12CommandSignature,
}

/// The variants by mode.
pub(super) struct Variants(HashMap<u32, Variant>);

impl Variants {
    pub(super) fn new(device: &ID3D12Device) -> Variants {
        Variants(
            (1..=7)
                .map(|mode| {
                    let (root, pso) = pipeline(device, &variant_pass(mode), s!("main"), "inplace_land gap variant")
                        .unwrap_or_else(|e| panic!("the store variant {mode} compiles (FXC cs_5_1): {e}"));
                    let signature = count_signature(device, &root);
                    (mode, Variant { root, pso, signature })
                })
                .collect(),
        )
    }
}

/// The most runs of owned dwords a 64-byte line of `kind` has.
pub(super) fn runs_of(kind: u32) -> u32 {
    (0..4u32)
        .map(|line| {
            let owned = |i: u32| mask(kind, line * 16 + i) == u32::MAX;
            (0..16).filter(|&i| owned(i) && (i == 0 || !owned(i - 1))).count() as u32
        })
        .max()
        .unwrap()
}

/// The runs of owned dwords of each line over `dwords` dwords of `kind`, as
/// (first byte, bytes); a run ends at its line's end.
fn runs_in(kind: u32, dwords: u32) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut open: Option<u32> = None;
    for d in 0..=dwords {
        let owned = d < dwords && mask(kind, d) == u32::MAX;
        if let Some(first) = open
            && (!owned || d % 16 == 0)
        {
            out.push((u64::from(first) * 4, u64::from(d - first) * 4));
            open = None;
        }
        if owned && open.is_none() {
            open = Some(d);
        }
    }
    out
}

/// One dispatch of a landing.
#[derive(Clone, Copy)]
struct Step {
    mode: u32,
    pass_no: u32,
    passes: u32,
    runs: u32,
    /// A UAV barrier before it (when not the first of its list).
    barrier: bool,
}

/// A landing by a variant: its dispatches, by command list.
pub(super) struct Plan<'a> {
    variants: &'a Variants,
    /// The count's results.
    results: u64,
    lists: Vec<Vec<Step>>,
    fenced: bool,
}

impl<'a> Plan<'a> {
    pub(super) fn new(variants: &'a Variants, results: u64, way: Way, kind: u32) -> Plan<'a> {
        let runs = runs_of(kind);
        let mode = way.mode();
        let step = |pass_no: u32, passes: u32| Step { mode, pass_no, passes, runs, barrier: true };
        let (lists, fenced) = match way {
            Way::Split => (vec![(0..runs).map(|j| step(j, runs)).collect()], false),
            // Runs 0 to k-1 back to back, then the twin and the counts (a
            // dispatch whose run, k, no line has).
            Way::SplitFree => (vec![(0..=runs).map(|j| Step { barrier: j == runs, ..step(j, runs + 1) }).collect()], false),
            Way::SplitLists | Way::SplitFenced => ((0..runs).map(|j| vec![step(j, runs)]).collect(), way == Way::SplitFenced),
            Way::Columns => (vec![(0..16).map(|j| step(j, 16)).collect()], false),
            Way::PageThread => (vec![vec![step(0, 2), step(1, 2)]], false),
            Way::LineThread | Way::GapFill | Way::RunLoop | Way::RunLoopFree => (vec![vec![step(0, 1)]], false),
            Way::OnePass | Way::CopyRuns => unreachable!("{way:?} is not a variant of the pass"),
        };
        Plan { variants, results, lists, fenced }
    }
}

impl Landing for Plan<'_> {
    fn lists(&self) -> (usize, bool) {
        (self.lists.len(), self.fenced)
    }

    unsafe fn record(&self, i: usize, list: &ID3D12GraphicsCommandList, args: &ID3D12Resource, pieces: u32, title: u64, stamps: Option<&ID3D12QueryHeap>) {
        // SAFETY: the caller's.
        unsafe {
            list.ResourceBarrier(&[transition(args, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT)]);
            if let (0, Some(q)) = (i, stamps) {
                list.EndQuery(q, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            }
            for (j, step) in self.lists[i].iter().enumerate() {
                if j > 0 && step.barrier {
                    list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() }]);
                }
                let v = &self.variants.0[&step.mode];
                let constants = [step.pass_no, step.passes, step.runs, 0];
                list.SetComputeRootSignature(&v.root);
                list.SetPipelineState(&v.pso);
                list.SetComputeRootUnorderedAccessView(3, self.results);
                list.SetComputeRootUnorderedAccessView(4, title);
                list.SetComputeRoot32BitConstants(5, 4, constants.as_ptr().cast(), 0);
                list.ExecuteIndirect(&v.signature, pieces, args, 0, None, 0);
            }
            if let (true, Some(q)) = (i + 1 == self.lists.len(), stamps) {
                list.EndQuery(q, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            }
        }
    }
}

/// E: the runs copied from the card side to title memory, a copy a run.
struct Copier<'a> {
    card_side: &'a ID3D12Resource,
    title: &'a ID3D12Resource,
    runs: Vec<(u64, u64)>,
}

impl Landing for Copier<'_> {
    unsafe fn record(&self, _: usize, list: &ID3D12GraphicsCommandList, _: &ID3D12Resource, _: u32, _: u64, stamps: Option<&ID3D12QueryHeap>) {
        // SAFETY: the caller's; the card side and the part are at the same
        // offsets (the part from 0, the card side from 0).
        unsafe {
            if let Some(q) = stamps {
                list.EndQuery(q, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            }
            for &(at, bytes) in &self.runs {
                list.CopyBufferRegion(self.title, at, self.card_side, at, bytes);
            }
            if let Some(q) = stamps {
                list.EndQuery(q, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            }
        }
    }
}

/// A pattern's name in the tables.
pub(super) fn pattern(kind: u32) -> String {
    match kind {
        DENSE => "every dword (1 run of 64 B)".to_owned(),
        SPARSE => "dword 0 (1 run of 4 B, 1 in 16)".to_owned(),
        HALF_LINES => "dwords 0-7 (1 run of 32 B)".to_owned(),
        ALTERNATE => "every other dword (8 runs of 4 B)".to_owned(),
        RACE => "race layout (2 lines in 4 of 8 runs, 1 whole, 1 none)".to_owned(),
        k => {
            let runs = runs_in(k, 16);
            let named: Vec<String> = runs
                .iter()
                .map(|&(at, bytes)| if bytes == 4 { format!("{}", at / 4) } else { format!("{}-{}", at / 4, (at + bytes) / 4 - 1) })
                .collect();
            // Whether each 32-byte half holds at most one run.
            let halves_one = (0..2u32).all(|h| (0..8u32).filter(|&i| (k >> (h * 8 + i)) & 1 != 0 && (i == 0 || (k >> (h * 8 + i - 1)) & 1 == 0)).count() <= 1);
            format!(
                "dwords {} ({} runs; {})",
                named.join(","),
                runs.len(),
                if halves_one { "each 32 B half one run at most" } else { "a gap inside a 32 B half" }
            )
        }
    }
}

pub(super) fn size_name(size: u64) -> String {
    if size < 1 << 20 { format!("{} KiB", size >> 10) } else { format!("{} MiB", size >> 20) }
}

/// One row of the bus table.
struct Row {
    way: Way,
    kind: u32,
    size: u64,
    dispatches: usize,
    lists: usize,
    /// Landings measured (after 2 to warm up).
    n: usize,
    /// Pass GPU ms by timestamps: median, least, most.
    gpu: f64,
    lo: f64,
    hi: f64,
    /// Submit to fence, median.
    wall: f64,
    /// CPU ms recording the landing's lists, median.
    record: f64,
    /// Every owned dword holds the last landing's value; every other dword
    /// still holds the 0 it was cleared to.
    right: bool,
    untouched: bool,
}

/// Title memory (64 MiB, one heap on our view of a section), the card side,
/// the twin and the records, for the bus rows.
struct Bench<'a> {
    gate: &'a Gate,
    variants: &'a Variants,
    card_side: &'a ID3D12Resource,
    card_at: u64,
    twin_at: u64,
    out: &'a HostMem,
    args: &'a ID3D12Resource,
    stamps: &'a Stamps,
    landing: u32,
    /// The one-run price (the gate's pass, dword 0 of each line) by size.
    one_run: HashMap<u64, f64>,
    rows: Vec<Row>,
}

impl Bench<'_> {
    fn row(&mut self, rig: &mut Rig, way: Way, kind: u32, size: u64) {
        const WARM: usize = 2;
        const LANDINGS: usize = 20;
        let pieces = (size / PIECE) as u32;
        let dwords = pieces * PIECE_DWORDS;
        let results = {
            // SAFETY: a live buffer.
            unsafe { self.gate.results.GetGPUVirtualAddress() }
        };
        let (plan, copier);
        let landing: &dyn Landing = match way {
            Way::OnePass => self.gate,
            Way::CopyRuns => {
                copier = Copier { card_side: self.card_side, title: self.out.buffer(), runs: runs_in(kind, dwords) };
                &copier
            }
            _ => {
                plan = Plan::new(self.variants, results, way, kind);
                &plan
            }
        };
        let (lists, fenced) = landing.lists();
        let dispatches = match way {
            Way::OnePass => 1,
            Way::CopyRuns => runs_in(kind, dwords).len(),
            _ => Plan::new(self.variants, results, way, kind).lists.iter().map(Vec::len).sum(),
        };
        // The stores' place cleared, the twin at the landing before.
        // SAFETY: inside the title's view of the section.
        unsafe { std::ptr::write_bytes(self.out.title_part(), 0, size as usize) };
        let (gate, twin_at, card_at) = (self.gate, self.twin_at, self.card_at);
        let now = self.landing;
        // SAFETY: our list; live buffers.
        rig.run(|list| unsafe { gate.record_fill(list, twin_at, dwords, kind, now) });
        let (mut gpus, mut walls, mut records) = (Vec::new(), Vec::new(), Vec::new());
        let mut n = LANDINGS;
        let mut i = 0;
        while i < WARM + n {
            self.landing += 1;
            let now = self.landing;
            // SAFETY: as above.
            rig.run(|list| unsafe { gate.record_fill(list, card_at, dwords, kind, now) });
            let (args, title, stamps) = (self.args, self.out.gpu(), self.stamps);
            let (record, wall) = rig.run_lists_timed(lists, fenced, |j, list| {
                // SAFETY: as above; `args` decays to common after each run.
                unsafe {
                    landing.record(j, list, args, pieces, title, Some(&stamps.heap));
                    if j + 1 == lists {
                        stamps.resolve(list);
                    }
                }
            });
            let gpu = self.stamps.ms();
            // A landing of more than 0.4 s: 5 measured, not 20.
            if i == 0 && gpu > 400.0 {
                n = 5;
            }
            if i >= WARM {
                gpus.push(gpu);
                walls.push(wall);
                records.push(record);
            }
            i += 1;
        }
        // SAFETY: `size` bytes of the title's view; the card is idle.
        let got = unsafe { std::slice::from_raw_parts(self.out.title_part().cast_const().cast::<u32>(), dwords as usize) };
        let right = (0..dwords).filter(|&d| mask(kind, d) == u32::MAX).all(|d| got[d as usize] == value(kind, self.landing, d));
        let untouched = (0..dwords).filter(|&d| mask(kind, d) != u32::MAX).all(|d| got[d as usize] == 0);
        let (lo, hi) = (gpus.iter().copied().fold(f64::MAX, f64::min), gpus.iter().copied().fold(0.0, f64::max));
        let row = Row { way, kind, size, dispatches, lists, n, gpu: median(gpus), lo, hi, wall: median(walls), record: median(records), right, untouched };
        if way == Way::OnePass && kind == SPARSE {
            self.one_run.insert(size, row.gpu);
        }
        eprintln!("{}", self.line(&row));
        self.rows.push(row);
    }

    fn line(&self, r: &Row) -> String {
        let lines = r.size as f64 / 64.0;
        let per_64 = r.gpu * (64u64 << 20) as f64 / r.size as f64;
        let times = self.one_run.get(&r.size).map_or("-".to_owned(), |one| format!("{:.1}", r.gpu / one));
        format!(
            "| {} | {} | {} | {} in {} list(s) | {:.3} ({:.3}-{:.3}, n={}) | {:.2} | {:.1} | {} | {:.3} | {:.3} | {} | {} |",
            r.way.label(),
            pattern(r.kind),
            size_name(r.size),
            r.dispatches,
            r.lists,
            r.gpu,
            r.lo,
            r.hi,
            r.n,
            per_64,
            r.gpu * 1e6 / lines,
            times,
            r.wall,
            r.record,
            r.right,
            r.untouched,
        )
    }
}

const HEAD: &str = "| way | pattern (owned dwords of each 64 B line) | size | dispatches | GPU ms, median (min-max, n) | GPU ms per 64 MiB | ns per line | x vs one run | submit to fence ms | CPU record ms | stored dwords right | other dwords untouched |";

/// `VICTORY_GAP_SIZES`: the sizes (KiB, comma-separated, multiples of 64)
/// of the one-run, A and B-G rows instead of `default`.
fn sizes(default: &[u64]) -> Vec<u64> {
    match std::env::var("VICTORY_GAP_SIZES") {
        Ok(v) if !v.trim().is_empty() => v
            .split(',')
            .map(|k| {
                let kib: u64 = k.trim().parse().expect("VICTORY_GAP_SIZES: KiB");
                assert!(kib % 64 == 0 && (64..=65536).contains(&kib), "VICTORY_GAP_SIZES: 64 KiB to 64 MiB in pieces of 64 KiB");
                kib << 10
            })
            .collect(),
        _ => default.to_vec(),
    }
}

fn wanted(var: &str, default: &[Way]) -> Vec<Way> {
    match std::env::var(var) {
        Ok(v) if !v.trim().is_empty() => {
            let keys: Vec<&str> = v.split(',').map(str::trim).collect();
            for k in &keys {
                assert!(Way::ALL.iter().any(|w| w.key() == *k), "{var}: no way {k}");
            }
            Way::ALL.into_iter().filter(|w| keys.contains(&w.key())).collect()
        }
        _ => default.to_vec(),
    }
}

/// The bus: each way's GPU time landing 8 MiB and 64 MiB of card side into
/// title memory opened in place, per pattern of owned dwords in a line, 2
/// landings to warm up and 20 measured (5 when one takes over 0.4 s); every
/// owned dword checked afterwards, and every other one checked untouched.
/// The one-run price (the gate's pass, dword 0 of each line) first, at 1, 8
/// and 64 MiB.
#[test]
#[ignore = "the card gate: run it by name with --ignored --nocapture"]
fn card_gap_bus_store_variants_into_title_memory() {
    const MOST: u32 = 1024;
    let ways = wanted("VICTORY_GAP_ONLY", &Way::ALL);
    let mut rig = Rig::on_card().expect("a card");
    eprintln!("card: {}; {}", rig.name, game_running());
    eprintln!("ways: {:?}", ways.iter().map(|w| w.key()).collect::<Vec<_>>());
    let bytes = u64::from(MOST) * PIECE;
    let gate = Gate::new(&rig.device, MOST);
    let variants = Variants::new(&rig.device);
    let card_side = card(&rig.device, bytes);
    let twin = card(&rig.device, bytes);
    let out = HostMem::new(&rig.device, bytes as usize, 0, bytes as usize);
    // SAFETY: live buffers.
    let (card_at, twin_at) = unsafe { (card_side.GetGPUVirtualAddress(), twin.GetGPUVirtualAddress()) };
    let args = records(&mut rig, card_at, twin_at, MOST);
    let stamps = Stamps::new(&rig);
    let mut bench = Bench {
        gate: &gate,
        variants: &variants,
        card_side: &card_side,
        card_at,
        twin_at,
        out: &out,
        args: &args,
        stamps: &stamps,
        landing: 0,
        one_run: HashMap::new(),
        rows: Vec::new(),
    };
    const MIB: u64 = 1 << 20;
    eprintln!("{HEAD}");
    let row_sizes = sizes(&[8 * MIB, 64 * MIB]);
    eprintln!("sizes: {:?}", row_sizes.iter().map(|&s| size_name(s)).collect::<Vec<_>>());
    for size in sizes(&[MIB, 8 * MIB, 64 * MIB]) {
        bench.row(&mut rig, Way::OnePass, SPARSE, size);
    }
    if ways.contains(&Way::OnePass) {
        let kinds = [
            DENSE,
            HALF_LINES,
            LINE | 0x0101,
            LINE | 0x0F0F,
            LINE | 0xFC3F,
            LINE | 0x0011,
            LINE | 0xFFFB,
            LINE | 0x0111,
            LINE | 0x1111,
            LINE | 0x3333,
            ALTERNATE,
            RACE,
        ];
        for &size in &row_sizes {
            for kind in kinds {
                bench.row(&mut rig, Way::OnePass, kind, size);
            }
        }
    }
    for way in [
        Way::Split,
        Way::SplitLists,
        Way::SplitFenced,
        Way::LineThread,
        Way::PageThread,
        Way::Columns,
        Way::GapFill,
        Way::RunLoop,
        Way::RunLoopFree,
        Way::SplitFree,
    ] {
        if ways.contains(&way) {
            for &size in &row_sizes {
                for kind in [SPARSE, LINE | 0xFFFB, LINE | 0x0F0F, ALTERNATE] {
                    bench.row(&mut rig, way, kind, size);
                }
            }
        }
    }
    if ways.contains(&Way::CopyRuns) {
        for size in [MIB, 8 * MIB] {
            for kind in [SPARSE, LINE | 0xFFFB, ALTERNATE] {
                bench.row(&mut rig, Way::CopyRuns, kind, size);
            }
        }
    }
    eprintln!("after: {}", game_running());
    eprintln!("\nAll rows again:\n{HEAD}");
    for r in &bench.rows {
        eprintln!("{}", bench.line(r));
    }
    let wrong: Vec<String> = bench.rows.iter().filter(|r| !r.right || !r.untouched).map(|r| format!("{} / {} / {}", r.way.label(), pattern(r.kind), size_name(r.size))).collect();
    assert!(wrong.is_empty(), "rows that stored wrong or touched other dwords: {wrong:?}");
}

/// The race (TEST 1's logic, one run) with the store made by other ways:
/// CPU threads store into the dwords beside the pass's, lines of their own
/// and the bytes of dwords changed in part while the way lands. Every way
/// but F must undo 0 CPU stores and miss 0 owned dwords; F (which stores
/// what it loaded) is measured, not judged.
#[test]
#[ignore = "the card gate: run it by name with --ignored --nocapture"]
fn card_gap_race_of_the_variants() {
    let landings: u32 = std::env::var("VICTORY_GATE_LANDINGS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(2_000);
    let ways = wanted("VICTORY_GAP_RACE", &[Way::Split, Way::SplitFree, Way::LineThread, Way::PageThread, Way::Columns, Way::GapFill]);
    assert!(!ways.contains(&Way::CopyRuns), "copies are not raced");
    let mut rig = Rig::on_card().expect("a card");
    eprintln!("card: {}; {}", rig.name, game_running());
    let gate = Gate::new(&rig.device, super::gate::RACE_PIECES);
    let variants = Variants::new(&rig.device);
    // SAFETY: a live buffer.
    let results = unsafe { gate.results.GetGPUVirtualAddress() };
    eprintln!(
        "| way | dispatches | landings | CPU stores: beside / own lines / partial-dword bytes | undone: beside / own lines / partial-dword bytes | undone per million CPU stores | shader dwords missing | counted whole / half / lone (expected) | wall s | pass GPU ms total (per landing) |"
    );
    let mut raced: Vec<(Way, Raced)> = Vec::new();
    for way in ways {
        let (r, dispatches) = if way == Way::OnePass {
            (race_with(&mut rig, &gate, &gate, landings), 1)
        } else {
            let plan = Plan::new(&variants, results, way, RACE);
            let dispatches: usize = plan.lists.iter().map(Vec::len).sum();
            (race_with(&mut rig, &gate, &plan, landings), dispatches)
        };
        let stores: u64 = r.stores.iter().sum();
        let undone: u64 = r.undone.iter().sum();
        eprintln!(
            "| {} | {dispatches} | {} | {} / {} / {} (all {stores}) | {} / {} / {} | {:.3} | {} | {} / {} / {} ({} / {} / {}) | {:.1} | {:.1} ({:.3}) |",
            way.label(),
            r.landings,
            r.stores[0],
            r.stores[1],
            r.stores[2],
            r.undone[0],
            r.undone[1],
            r.undone[2],
            undone as f64 * 1e6 / stores.max(1) as f64,
            r.missing,
            r.counted[0],
            r.counted[1],
            r.counted[2],
            r.expected[0],
            r.expected[1],
            r.expected[2],
            r.secs,
            r.pass_ms,
            r.pass_ms / f64::from(r.landings.max(1)),
        );
        raced.push((way, r));
    }
    eprintln!("after: {}", game_running());
    for (way, r) in &raced {
        assert_eq!(r.counted, r.expected, "{}: counts as the layout makes them", way.label());
        assert_eq!(r.missing, 0, "{}: shader dwords missing", way.label());
        assert!(r.stores.iter().all(|&s| s > 0), "{}: every CPU writer stored", way.label());
        if *way != Way::GapFill {
            assert_eq!(r.undone, [0; 3], "{}: CPU stores undone", way.label());
        }
    }
}

/// No card: every variant compiles (FXC cs_5_1), only F reads title memory,
/// and the runs are counted as the shader counts them.
#[test]
fn the_gap_variants_compile_and_count_runs_as_said() {
    for mode in 1..=7 {
        let source = variant_pass(mode);
        crate::host::compile(&source, s!("main"), s!("cs_5_1")).unwrap_or_else(|e| panic!("FXC takes variant {mode}: {e}"));
        assert_eq!(source.contains("title.Load"), mode == 4, "variant {mode}: only the gap fill reads title memory");
    }
    for (kind, runs) in [(SPARSE, 1), (DENSE, 1), (HALF_LINES, 1), (ALTERNATE, 8), (RACE, 8), (LINE | 0xFFFB, 2), (LINE | 0x0F0F, 2), (LINE | 0x0111, 3), (LINE | 0x1111, 4)] {
        assert_eq!(runs_of(kind), runs, "{}", pattern(kind));
    }
    assert_eq!(runs_in(LINE | 0xFFFB, 32), [(0, 8), (12, 52), (64, 8), (76, 52)]);
    assert_eq!(runs_in(DENSE, 32), [(0, 64), (64, 64)]);
    assert_eq!(runs_in(ALTERNATE, 16).len(), 8);
    // The shader's run index: run starts up to and including dword i, less 1.
    let run = |m: u32, i: u32| ((m & !(m << 1)) & ((2u32 << i) - 1)).count_ones() - 1;
    for kind in [ALTERNATE, RACE, LINE | 0xFFFB, LINE | 0x0F0F, LINE | 0x0111, LINE | 0xFC3F] {
        for line in 0..4 {
            let m = (0..16).fold(0u32, |m, i| if mask(kind, line * 16 + i) == u32::MAX { m | 1 << i } else { m });
            let mut seen = Vec::new();
            for i in (0..16).filter(|&i| m >> i & 1 != 0) {
                seen.push(run(m, i));
            }
            seen.dedup();
            assert_eq!(seen, (0..seen.len() as u32).collect::<Vec<_>>(), "{} line {line}", pattern(kind));
            assert!(seen.len() as u32 <= runs_of(kind));
        }
    }
}
