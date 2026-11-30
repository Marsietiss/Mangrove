//! `inplace_land` (`VICTORY_INPLACE_LAND`; ZEROCOPY-NEXT Z1, parts (a) and
//! (b) only, COUNT ONLY): what a landing of shader writes in place on the
//! card would find, measured with no store into title memory and none into a
//! copy's CPU side. With the switch at `0` (the default) nothing here runs and
//! the host does as before; with `count` the only effects are work on the
//! card (a twin per copy, copies into it, a pass after each flight's compare),
//! title pages opened as heaps on a view of ours (counted, never written
//! through) and log lines. `1`, the storing step, is refused
//! (`crate::perf::INPLACE_LAND`).
//!
//! After lxcky77's zero-copy stage 1/2 design: parts of title memory opened on
//! our own view of the whole section, 2 MiB at a time (their Task B), the pass
//! at the flight's end, before the fence, through an indirect dispatch (their
//! Task C), and our view of the section given up through `retire` only after
//! the parts on it (their stage 2 doc, section 3). Re-made here; none of their
//! code is taken. The twin in the card's memory, the count-only mode, the
//! piece-level handover of placed copies and the views generation follow the
//! REFUTE of ZEROCOPY-NEXT (items 3, 4, 5, 7).
//!
//! What it does, per flight (DESIGN):
//!
//! - (a) Parts. For each piece in scope, the title page's section and offset
//!   ([`crate::inplace::page_section`]); the part that holds it is opened on
//!   our whole view of the section ([`crate::inplace::whole_of`]): 2 MiB, or
//!   the one 64 KiB page if the 2 MiB part is refused (a page in it was never
//!   committed). Counted (2 MiB, 64 KiB, refused, over budget, locked MB);
//!   nothing is written through them. When the runtime lets go of the section
//!   its parts go through `retire` first, and our view after them
//!   ([`section_gone`]).
//! - (b) Twin. A buffer in the card's memory as long as the copy's card side:
//!   the card side's bytes as they were when the flight's shaders began. Filled
//!   whole from the card side the first time; follows every send to the card
//!   side (the sent ranges are copied card to twin after the sync list);
//!   pieces a flight changes on the card by a copy (placed copies, card steps,
//!   copies from writers), or that a flight does not count, are marked stale
//!   and refilled, piece by piece, before the next counted flight's lists.
//!   With the switch at `0` (the `alt` half), a flight marks every piece it
//!   may touch stale.
//! - Count pass, after the flight's compare, in its check list: a compaction
//!   (one thread per compared piece of a piece in scope, each piece once
//!   however many ranges hold it) builds an indirect dispatch; one thread per
//!   dword compares the card side with the twin, counts whole / half / lone
//!   changed dwords, and puts the card's dword into the twin; a sum pass and
//!   one small copy give each plan's totals back.
//!
//! The rule per dword (`c` the card side, `r` the twin; as ZEROCOPY-NEXT 3c
//! step 6, without its stores): equal, nothing; else `m` is the mask of the
//! bytes that differ, the twin takes `c`, and the dword counts as whole if
//! `m` is `0xFFFFFFFF`, as half if `m` is `0x0000FFFF` or `0xFFFF0000`, else as
//! lone. A piece with whole dwords and no other is one a storing step could
//! land with no CPU fetch.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use super::{CardRange, Host};
use crate::shadow::Shadow;

mod parts;
pub(crate) use parts::section_gone;
// S2 of the storing step (descriptor slots and the page map): only its tests
// use it until the store pass (S3) binds the table.
#[cfg_attr(not(test), allow(dead_code))]
mod slots;

// The store half's lease (ZEROCOPY-Z1-STORES 1c-1d, part S1): a model of who
// owns each title block, the CPU or the card. Nothing calls it yet (parts S5
// and S6 do, behind `store`), so the levels `0` and `count` are as before.
#[cfg_attr(not(test), allow(dead_code))]
mod lease;

/// A piece: 64 KiB of title memory, as the compare cuts copies.
const PIECE: u64 = 64 << 10;
/// What the storing step's descriptor heap would hold (ZEROCOPY-NEXT 3c
/// step 1); counted against, no heap is made here.
const SLOTS: u64 = 2048;
/// Candidates (pieces in scope) the arena holds for the plans in the air.
const CANDS: u32 = 32768;
/// (compared piece, candidate) pairs the arena holds.
const ENTRIES: u32 = 65536;
/// Plans in the air with totals of their own.
const PLAN_SLOTS: u32 = 1024;

// The arena's layout. `cands` (the PC's memory, written by the CPU):
// candidates of 32 bytes, then entries of 8. `args` (the card's): a count per
// plan slot (16 bytes each), then indirect records of 48. `results` (the
// card's): 16 bytes per candidate, then 64 per plan slot. `back` (the PC's):
// 64 bytes per plan slot, 48 of totals and two timestamps.
const CAND_BYTES: u64 = 32;
const ENTRY_BYTES: u64 = 8;
const RECORD_BYTES: u64 = 48;
const ENTRIES_AT: u64 = CANDS as u64 * CAND_BYTES;
const RECORDS_AT: u64 = PLAN_SLOTS as u64 * 16;
const TOTALS_AT: u64 = CANDS as u64 * 16;
const SLOT_BYTES: u64 = 64;

/// Why a declared piece is not in scope (and the order the line names them).
pub(crate) mod why {
    /// Not a page a view of the title's sections shows (private memory, or
    /// nothing mapped).
    pub(crate) const NOT_VIEW: u8 = 0;
    /// GPU read-only or uncached memory (`crate::memclass`).
    pub(crate) const CLASS: u8 = 1;
    pub(crate) const PICKED: u8 = 2;
    pub(crate) const LAZY: u8 = 3;
    pub(crate) const CAPTURE: u8 = 4;
    /// Its range was not compared on the card.
    pub(crate) const NOT_COMPARED: u8 = 5;
    pub(crate) const ATTR_SKIP: u8 = 6;
    /// Written on the card by a copy of the flight's own: a placed copy, a
    /// card step, a copy from other flights' writers.
    pub(crate) const PLACED: u8 = 7;
    pub(crate) const CARD_STEPS: u8 = 8;
    pub(crate) const FROM_WRITERS: u8 = 9;
    /// No twin: over `VICTORY_INPLACE_LAND_MB`, memory pressure, or none made.
    pub(crate) const NO_TWIN: u8 = 10;
    /// No room in the arena or no plan slot.
    pub(crate) const NO_ROOM: u8 = 11;
    pub(crate) const COUNT: usize = 12;
    pub(crate) const NAMES: [&str; COUNT] = [
        "not view memory",
        "class",
        "picked",
        "lazy",
        "capture",
        "not compared",
        "attr_skip",
        "placed copy",
        "card steps",
        "from_writers",
        "no twin",
        "no room",
    ];
}

/// Since the last frame line.
mod st {
    pub(super) const PLANS: usize = 0;
    pub(super) const PLANS_OFF: usize = 1;
    pub(super) const IN_SCOPE: usize = 2;
    pub(super) const LISTED: usize = 3;
    pub(super) const WHOLE: usize = 4;
    pub(super) const HALF: usize = 5;
    pub(super) const LONE: usize = 6;
    pub(super) const CLEAN: usize = 7;
    pub(super) const CLEAN_DWORDS: usize = 8;
    pub(super) const EQUAL: usize = 9;
    pub(super) const EXPECTED: usize = 10;
    pub(super) const MISMATCH: usize = 11;
    pub(super) const PASS_US: usize = 12;
    pub(super) const PASS_PLANS: usize = 13;
    pub(super) const VIEWS_MOVED: usize = 14;
    pub(super) const VIEWS_TOUCHED: usize = 15;
    pub(super) const FILL_BYTES: usize = 16;
    pub(super) const REFILL_BYTES: usize = 17;
    pub(super) const SEND_BYTES: usize = 18;
    pub(super) const TWINS_MADE: usize = 19;
    pub(super) const TWINS_REFUSED: usize = 20;
    pub(super) const PARTS_REFUSED_BIG: usize = 21;
    pub(super) const PARTS_REFUSED_PAGE: usize = 22;
    pub(super) const PARTS_BUDGET: usize = 23;
    pub(super) const PARTS_WAITING: usize = 24;
    pub(super) const PIECES_IN_PART: usize = 25;
    pub(super) const CPU_PIECES: usize = 26;
    pub(super) const CPU_VIEW_PIECES: usize = 27;
    pub(super) const CPU_WHOLE: usize = 28;
    pub(super) const CPU_HALF: usize = 29;
    pub(super) const CPU_LONE: usize = 30;
    pub(super) const CPU_CLEAN: usize = 31;
    pub(super) const CPU_CLEAN_BYTES: usize = 32;
    pub(super) const NO_KIT: usize = 33;
    pub(super) const COUNT: usize = 34;
}

static STATS: [AtomicU64; st::COUNT] = [const { AtomicU64::new(0) }; st::COUNT];
/// Out of scope since the last frame line, by [`why`]: declared, flagged.
static OUT: [[AtomicU64; why::COUNT]; 2] = [const { [const { AtomicU64::new(0) }; why::COUNT] }; 2];
/// Twins now: how many, their bytes.
static TWINS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Parts open now: 2 MiB, 64 KiB, the bytes they lock.
static PARTS_OPEN: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

fn add(at: usize, n: u64) {
    if n != 0 {
        STATS[at].fetch_add(n, Relaxed);
    }
}

/// Whether the count runs for the flight being prepared: `inplace_land` is
/// `count`, or `alt` in its `count` half.
pub(crate) fn counting() -> bool {
    crate::perf::INPLACE_LAND.now_text() == "count"
}

/// Whether anything of this is in use: the switch is not at `0`, or twins
/// are left from when it was not. While neither holds every hook returns at
/// once and the host does as before.
pub(crate) fn active() -> bool {
    crate::perf::INPLACE_LAND.chosen() != 0 || TWINS[0].load(Relaxed) != 0 || PARTS_OPEN[2].load(Relaxed) != 0
}

/// `VICTORY_INPLACE_LAND_MB` (launch; 1024): the twins in the card's memory
/// and the title memory the parts lock, together.
fn budget() -> u64 {
    static MB: OnceLock<u64> = OnceLock::new();
    *MB.get_or_init(|| parse_budget_mb(std::env::var("VICTORY_INPLACE_LAND_MB").ok().as_deref())) << 20
}

/// [`budget`]'s variable, in MB.
pub(crate) fn parse_budget_mb(value: Option<&str>) -> u64 {
    value.and_then(|v| v.trim().parse().ok()).unwrap_or(1024)
}

/// Whether `add` more bytes fit: none while the PC's commit is critical, half
/// the budget under memory pressure (after lxcky77's part budget).
fn room(add: u64) -> bool {
    room_of(add, budget(), crate::residency::pressured(), crate::residency::critical_commit())
}

fn room_of(add: u64, budget: u64, pressured: bool, critical: bool) -> bool {
    let cap = if critical {
        0
    } else if pressured {
        budget / 2
    } else {
        budget
    };
    TWINS[1].load(Relaxed) + PARTS_OPEN[2].load(Relaxed) + add <= cap
}

// The passes. FXC (`cs_5_1`), as the compare.

/// The count, one thread per dword of a listed piece: `cand` is the piece's
/// candidate, `lo` its first byte in the copy, `dwords` its length.
pub(crate) const COUNT_PASS: &str = r#"
#define RS "RootConstants(num32BitConstants=4, b0), SRV(t0), UAV(u0), UAV(u1)"
cbuffer Piece : register(b0) {
    uint cand;
    uint lo;
    uint dwords;
    uint unused;
};
ByteAddressBuffer card : register(t0);
RWByteAddressBuffer twin : register(u0);
RWByteAddressBuffer results : register(u1);
groupshared uint counts[3];
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 g : SV_GroupID, uint t : SV_GroupIndex) {
    if (t < 3u) counts[t] = 0u;
    GroupMemoryBarrierWithGroupSync();
    uint d = g.x * 64u + t;
    if (d < dwords) {
        uint at = lo + d * 4u;
        uint c = card.Load(at);
        uint r = twin.Load(at);
        uint x = c ^ r;
        if (x != 0u) {
            uint m = ((x & 0x000000FFu) != 0u ? 0x000000FFu : 0u)
                   | ((x & 0x0000FF00u) != 0u ? 0x0000FF00u : 0u)
                   | ((x & 0x00FF0000u) != 0u ? 0x00FF0000u : 0u)
                   | ((x & 0xFF000000u) != 0u ? 0xFF000000u : 0u);
            twin.Store(at, c);
            uint k = m == 0xFFFFFFFFu ? 0u : ((m == 0x0000FFFFu || m == 0xFFFF0000u) ? 1u : 2u);
            uint was;
            InterlockedAdd(counts[k], 1u, was);
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (t < 3u && counts[t] != 0u) {
        uint was;
        results.InterlockedAdd(cand * 16u + t * 4u, counts[t], was);
    }
}
"#;

/// The clear, the compaction and the sum, over a plan's part of the arena.
pub(crate) const PLAN_PASSES: &str = r#"
#define RS "RootConstants(num32BitConstants=8, b0), SRV(t0), UAV(u0), UAV(u1), UAV(u2)"
cbuffer Plan : register(b0) {
    uint cbase;      // the plan's first candidate
    uint n;          // its candidates
    uint ebase;      // its first entry
    uint m;          // its entries
    uint slot;       // its plan slot
    uint entries_at; // where the entries begin in `cands`, bytes
    uint totals_at;  // where the totals begin in `results`, bytes
    uint records_at; // where the records begin in `args`, bytes
};
// Candidates: card side's address (2), twin's (2), first byte, dwords, groups,
// unused. Entries: the compare's dword, the candidate (from `cbase`).
ByteAddressBuffer cands : register(t0);
RWByteAddressBuffer differs : register(u0);
// Per candidate: whole, half, lone, listed. Per plan slot: the totals.
RWByteAddressBuffer results : register(u1);
// Per plan slot a count; then the indirect records.
RWByteAddressBuffer args : register(u2);

[RootSignature(RS)]
[numthreads(64, 1, 1)]
void clear(uint3 id : SV_DispatchThreadID) {
    uint i = id.x;
    if (i < n) results.Store4((cbase + i) * 16u, uint4(0u, 0u, 0u, 0u));
    if (i < 3u) results.Store4(totals_at + slot * 64u + i * 16u, uint4(0u, 0u, 0u, 0u));
    if (i == 0u) args.Store(slot * 16u, 0u);
}

[RootSignature(RS)]
[numthreads(64, 1, 1)]
void compact(uint3 id : SV_DispatchThreadID) {
    uint i = id.x;
    if (i >= m) return;
    uint2 e = cands.Load2(entries_at + (ebase + i) * 8u);
    if ((differs.Load(e.x * 4u) & 1u) == 0u) return;
    uint c = cbase + e.y;
    uint was;
    // Each piece once, whichever of its ranges flagged it.
    results.InterlockedOr(c * 16u + 12u, 1u, was);
    if (was != 0u) return;
    uint k;
    args.InterlockedAdd(slot * 16u, 1u, k);
    uint4 va = cands.Load4(c * 32u);
    uint4 piece = cands.Load4(c * 32u + 16u);
    // The record: the count's constants, the card side's and the twin's
    // addresses, the dispatch (`Kit::new`'s signature).
    uint at = records_at + (cbase + k) * 48u;
    args.Store4(at, uint4(c, piece.x, piece.y, 0u));
    args.Store4(at + 16u, va);
    args.Store4(at + 32u, uint4(piece.z, 1u, 1u, 0u));
}

groupshared uint sums[7];
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void sum(uint3 id : SV_DispatchThreadID, uint t : SV_GroupIndex) {
    if (t < 7u) sums[t] = 0u;
    GroupMemoryBarrierWithGroupSync();
    uint i = id.x;
    if (i < n) {
        uint4 r = results.Load4((cbase + i) * 16u);
        if (r.w != 0u) {
            uint was;
            InterlockedAdd(sums[0], 1u, was);
            InterlockedAdd(sums[1], r.x, was);
            InterlockedAdd(sums[2], r.y, was);
            InterlockedAdd(sums[3], r.z, was);
            if (r.x != 0u && r.y + r.z == 0u) {
                InterlockedAdd(sums[4], 1u, was);
                InterlockedAdd(sums[5], cands.Load((cbase + i) * 32u + 20u), was);
            }
            if (r.x + r.y + r.z == 0u) InterlockedAdd(sums[6], 1u, was);
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (t < 7u && sums[t] != 0u) {
        uint was;
        results.InterlockedAdd(totals_at + slot * 64u + t * 4u, sums[t], was);
    }
}
"#;

/// The GPU objects and the arena: made once.
pub(crate) struct Kit {
    misc_root: ID3D12RootSignature,
    clear: ID3D12PipelineState,
    compact: ID3D12PipelineState,
    sum: ID3D12PipelineState,
    count_root: ID3D12RootSignature,
    count: ID3D12PipelineState,
    signature: ID3D12CommandSignature,
    cands: ID3D12Resource,
    cands_data: usize,
    args: ID3D12Resource,
    results: ID3D12Resource,
    back: ID3D12Resource,
    back_data: usize,
    queries: Option<ID3D12QueryHeap>,
    /// Timestamp ticks a second (0: no timestamps).
    frequency: u64,
}

// SAFETY: D3D12 objects (free-threaded) and persistent mappings; the
// arena's regions are written by one plan each (`Alloc`).
unsafe impl Send for Kit {}
// SAFETY: as above.
unsafe impl Sync for Kit {}

fn pipeline(device: &ID3D12Device, source: &str, entry: windows::core::PCSTR, what: &str) -> windows::core::Result<(ID3D12RootSignature, ID3D12PipelineState)> {
    let code = super::compile(source, entry, windows::core::s!("cs_5_1"))?;
    // SAFETY: the blob's bytes, with its root signature; plain creation.
    unsafe {
        let root = crate::pipeline::create_root_signature(device, &code, what)?;
        let pso: ID3D12PipelineState = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        })?;
        Ok((root, pso))
    }
}

impl Kit {
    /// The passes and the arena on `device`: `shared` makes a buffer in the
    /// PC's memory the CPU maps, `local` one in the card's memory that shaders
    /// write; `frequency` the queue's timestamp ticks (`None`: no timing).
    pub(crate) fn new(
        device: &ID3D12Device,
        frequency: Option<u64>,
        shared: &dyn Fn(u64) -> Option<(ID3D12Resource, *mut u8)>,
        local: &dyn Fn(u64) -> Option<ID3D12Resource>,
    ) -> windows::core::Result<Kit> {
        use windows::core::s;
        let none = || windows::core::Error::from_hresult(windows::Win32::Foundation::E_OUTOFMEMORY);
        // Which step refused, in the error.
        let at = |step: &'static str| move |e: windows::core::Error| windows::core::Error::new(e.code(), format!("{step}: {}", e.message()));
        let (misc_root, clear) = pipeline(device, PLAN_PASSES, s!("clear"), "inplace_land clear").map_err(at("the clear"))?;
        let (_, compact) = pipeline(device, PLAN_PASSES, s!("compact"), "inplace_land compact").map_err(at("the compaction"))?;
        let (_, sum) = pipeline(device, PLAN_PASSES, s!("sum"), "inplace_land sum").map_err(at("the sum"))?;
        let (count_root, count) = pipeline(device, COUNT_PASS, s!("main"), "inplace_land count").map_err(at("the count"))?;
        // In the order of their root parameters (the runtime refuses another,
        // MEASURED on the software adapter): the constants, the card side, the
        // twin, the dispatch. 44 bytes, 48 with the padding.
        let described = [
            D3D12_INDIRECT_ARGUMENT_DESC {
                Type: D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT,
                Anonymous: D3D12_INDIRECT_ARGUMENT_DESC_0 {
                    Constant: D3D12_INDIRECT_ARGUMENT_DESC_0_1 { RootParameterIndex: 0, DestOffsetIn32BitValues: 0, Num32BitValuesToSet: 4 },
                },
            },
            D3D12_INDIRECT_ARGUMENT_DESC {
                Type: D3D12_INDIRECT_ARGUMENT_TYPE_SHADER_RESOURCE_VIEW,
                Anonymous: D3D12_INDIRECT_ARGUMENT_DESC_0 { ShaderResourceView: D3D12_INDIRECT_ARGUMENT_DESC_0_3 { RootParameterIndex: 1 } },
            },
            D3D12_INDIRECT_ARGUMENT_DESC {
                Type: D3D12_INDIRECT_ARGUMENT_TYPE_UNORDERED_ACCESS_VIEW,
                Anonymous: D3D12_INDIRECT_ARGUMENT_DESC_0 { UnorderedAccessView: D3D12_INDIRECT_ARGUMENT_DESC_0_4 { RootParameterIndex: 2 } },
            },
            D3D12_INDIRECT_ARGUMENT_DESC { Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, ..Default::default() },
        ];
        let desc = D3D12_COMMAND_SIGNATURE_DESC {
            ByteStride: RECORD_BYTES as u32,
            NumArgumentDescs: described.len() as u32,
            pArgumentDescs: described.as_ptr(),
            NodeMask: 0,
        };
        let mut signature: Option<ID3D12CommandSignature> = None;
        // SAFETY: a description of ours, the root signature it changes.
        unsafe { device.CreateCommandSignature(&desc, &count_root, &mut signature).map_err(at("the command signature"))? };
        let signature = signature.ok_or_else(none)?;
        let (cands, cands_data) = shared(ENTRIES_AT + u64::from(ENTRIES) * ENTRY_BYTES).ok_or_else(none)?;
        let args = local(RECORDS_AT + u64::from(CANDS) * RECORD_BYTES).ok_or_else(none)?;
        let results = local(TOTALS_AT + u64::from(PLAN_SLOTS) * SLOT_BYTES).ok_or_else(none)?;
        let (back, back_data) = shared(u64::from(PLAN_SLOTS) * SLOT_BYTES).ok_or_else(none)?;
        let queries = frequency.filter(|&f| f > 0).and_then(|_| {
            let mut heap: Option<ID3D12QueryHeap> = None;
            let desc = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2 * PLAN_SLOTS, NodeMask: 0 };
            // SAFETY: plain creation.
            unsafe { device.CreateQueryHeap(&desc, &mut heap) }.ok().and(heap)
        });
        super::name(&cands, || "inplace_land candidates".into());
        super::name(&args, || "inplace_land indirect records".into());
        super::name(&results, || "inplace_land results".into());
        super::name(&back, || "inplace_land totals".into());
        Ok(Kit {
            misc_root,
            clear,
            compact,
            sum,
            count_root,
            count,
            signature,
            cands,
            cands_data: cands_data as usize,
            args,
            results,
            back,
            back_data: back_data as usize,
            frequency: if queries.is_some() { frequency.unwrap_or(0) } else { 0 },
            queries,
        })
    }
}

/// The host's kit, made at the first counted flight; `None` if it could not
/// be (said once, and the flights are counted as such).
fn kit(host: &Host) -> Option<Arc<Kit>> {
    static KIT: OnceLock<Option<Arc<Kit>>> = OnceLock::new();
    KIT.get_or_init(|| {
        // SAFETY: a plain query of our queue.
        let frequency = unsafe { host.queue.GetTimestampFrequency() }.ok();
        match Kit::new(&host.device, frequency, &|size| host.shared_buffer(size), &|size| host.uav_buffer(size)) {
            Ok(kit) => Some(Arc::new(kit)),
            Err(error) => {
                tracing::warn!(%error, "inplace_land: the count pass could not be made; nothing is counted");
                None
            }
        }
    })
    .clone()
}

/// A first-in, first-out ring of `cap` units: each plan takes a run and gives
/// it back when done; the run of a plan done ahead of an older one comes back
/// when that one does.
#[derive(Default)]
struct Ring {
    cap: u32,
    /// Plan, first unit, units, given back.
    live: VecDeque<(u64, u32, u32, bool)>,
}

impl Ring {
    fn new(cap: u32) -> Ring {
        Ring { cap, live: VecDeque::new() }
    }

    fn take(&mut self, id: u64, len: u32) -> Option<u32> {
        if len == 0 || len > self.cap {
            return None;
        }
        let base = match (self.live.front(), self.live.back()) {
            (Some(&(_, old, _, _)), Some(&(_, new, new_len, _))) => {
                let end = new + new_len;
                if new >= old {
                    if self.cap - end >= len {
                        end
                    } else if old >= len {
                        0
                    } else {
                        return None;
                    }
                } else if old - end >= len {
                    end
                } else {
                    return None;
                }
            }
            _ => 0,
        };
        self.live.push_back((id, base, len, false));
        Some(base)
    }

    fn give(&mut self, id: u64) {
        if let Some(e) = self.live.iter_mut().find(|e| e.0 == id) {
            e.3 = true;
        }
        while self.live.front().is_some_and(|e| e.3) {
            self.live.pop_front();
        }
    }
}

/// What the plans in the air hold of the arena.
struct Alloc {
    cands: Ring,
    entries: Ring,
    slots: Vec<u32>,
    next: u64,
}

static ALLOC: LazyLock<Mutex<Alloc>> = LazyLock::new(|| {
    Mutex::new(Alloc { cands: Ring::new(CANDS), entries: Ring::new(ENTRIES), slots: (0..PLAN_SLOTS).rev().collect(), next: 1 })
});

fn alloc() -> std::sync::MutexGuard<'static, Alloc> {
    ALLOC.lock().unwrap_or_else(|e| e.into_inner())
}

// (b) Twins.

/// A copy's twin in the card's memory ([`Shadow::land_twin`]).
#[derive(Default)]
pub(crate) struct TwinSlot(Mutex<Option<Twin>>);

impl TwinSlot {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Twin>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// For tests: the twin's buffer.
    #[cfg(test)]
    pub(crate) fn buffer(&self) -> Option<ID3D12Resource> {
        self.lock().as_ref().map(|t| t.buffer.clone())
    }
}

/// The card side's bytes as they were when the last counted flight's shaders
/// began, per piece, unless the piece is stale.
pub(crate) struct Twin {
    buffer: ID3D12Resource,
    gpu: u64,
    size: u64,
    /// To be filled whole before it is used.
    whole: bool,
    /// Pieces whose twin bytes are not the card side's: a bit each.
    stale: Vec<u64>,
    stale_any: bool,
}

impl Twin {
    fn new(buffer: ID3D12Resource, size: u64, pieces: usize) -> Twin {
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() };
        TWINS[0].fetch_add(1, Relaxed);
        TWINS[1].fetch_add(size, Relaxed);
        Twin { buffer, gpu, size, whole: true, stale: vec![0; pieces.div_ceil(64)], stale_any: false }
    }

    fn mark(&mut self, piece: u32) {
        if let Some(word) = self.stale.get_mut(piece as usize / 64) {
            *word |= 1 << (piece % 64);
            self.stale_any = true;
        }
    }

    fn stale_pieces(&self) -> impl Iterator<Item = u32> + '_ {
        self.stale.iter().enumerate().flat_map(|(i, &w)| (0..64).filter(move |b| w >> b & 1 != 0).map(move |b| (i * 64 + b) as u32))
    }
}

impl Drop for Twin {
    fn drop(&mut self) {
        TWINS[0].fetch_sub(1, Relaxed);
        TWINS[1].fetch_sub(self.size, Relaxed);
        super::retire_resource(self.buffer.clone());
    }
}

/// The pieces of a copy (piece 0 holds offset 0).
fn pieces_of(shadow: &Shadow) -> usize {
    shadow.card_run(0, usize::MAX).pieces as usize
}

/// A piece's bytes in the card side as the count and the refills take them:
/// the compare's (widened to 16 bytes), inside the twin.
fn piece_bytes(shadow: &Shadow, piece: u32, size: u64) -> (u64, u64) {
    let (lo, hi) = shadow.card_hashed(piece);
    ((lo as u64).min(size), (hi as u64).min(size))
}

/// The title page piece `piece` of `shadow` lies in.
fn title_page(shadow: &Shadow, piece: u32) -> usize {
    ((shadow.span().0 / PIECE + u64::from(piece)) * PIECE) as usize
}

/// Whether memory classes `classes` keep a piece out: any uncached byte (the
/// fence and label words stay the CPU's), or all of it GPU read-only.
fn class_out(classes: &[(u64, u64, usize)]) -> bool {
    use crate::memclass as m;
    classes.iter().any(|c| c.2 == m::UNCACHED) || !classes.is_empty() && classes.iter().all(|c| c.2 == m::GPU_RO)
}

/// Makes the copy's twin if it has none and may: card side compared, some of
/// it view memory, not all of a class kept out, room. Else why not.
fn ensure_twin(shadow: &Shadow, make: &dyn Fn(u64) -> Option<ID3D12Resource>) -> Result<(), u8> {
    let Some(slot) = shadow.land_twin() else {
        return Err(why::NOT_VIEW);
    };
    let mut twin = slot.lock();
    if twin.is_some() {
        return Ok(());
    }
    let Some((_, before, size)) = shadow.card_sides() else {
        return Err(why::NOT_VIEW);
    };
    if before.is_none() {
        return Err(why::NOT_COMPARED);
    }
    let (start, len) = shadow.span();
    if crate::inplace::shown_bytes(start as usize, len as usize).is_none() {
        return Err(why::NOT_VIEW);
    }
    if let (_, Some(class)) = shadow.land_classes(start, len)
        && class_out(&[(start, start + len, class)])
    {
        return Err(why::CLASS);
    }
    if !room(size) {
        add(st::TWINS_REFUSED, 1);
        return Err(why::NO_TWIN);
    }
    let Some(buffer) = make(size) else {
        add(st::TWINS_REFUSED, 1);
        return Err(why::NO_TWIN);
    };
    super::name(&buffer, || "inplace_land twin".into());
    *twin = Some(Twin::new(buffer, size, pieces_of(shadow)));
    add(st::TWINS_MADE, 1);
    Ok(())
}

/// Marks the pieces of `[from, to)` (offsets in the copy) stale.
fn mark_offsets(shadow: &Shadow, twin: &mut Twin, from: usize, to: usize) {
    if from >= to {
        return;
    }
    let run = shadow.card_run(from, to);
    for p in run.first..run.first + run.pieces {
        twin.mark(p);
    }
}

/// The title ranges a flight changes on the card side by copies of its own
/// (placed copies, card steps, copies from other flights' writers), with
/// [`why`]: the twin does not see them, so their pieces are not counted and
/// are refilled after the flight.
pub(crate) type Written = Vec<(Arc<Shadow>, usize, usize, u8)>;

/// [`Written`] of a submission's lists (`runs`), its card steps and its copies
/// from writers. Only while [`active`].
pub(super) fn written(
    runs: &[&super::HostList],
    own: Option<&super::card_steps::Taken>,
    from_writers: Option<&super::FromWriters>,
) -> Written {
    let mut out = Written::new();
    for list in runs {
        for step in &list.deferred().copies {
            if let super::Step::Placed(p) = step
                && p.shadow.carded()
            {
                out.push((p.shadow.clone(), p.dst, p.dst + p.len, why::PLACED));
            }
        }
    }
    if let Some(own) = own {
        for (shadow, from, to) in own.copied_ranges() {
            if shadow.carded() {
                out.push((shadow.clone(), *from, *to, why::CARD_STEPS));
            }
        }
    }
    if let Some((planned, ..)) = from_writers {
        for (to, _, at, len) in planned {
            if to.carded() {
                out.push((to.clone(), *at, at + len, why::FROM_WRITERS));
            }
        }
    }
    out
}

/// A flight with no plan of copies in the card's memory wrote `written`:
/// their pieces are stale.
pub(crate) fn mark_stale(written: &Written) {
    for (shadow, from, to, _) in written {
        if let Some(slot) = shadow.land_twin()
            && let Some(twin) = slot.lock().as_mut()
        {
            let (a, b) = shadow.inside_of(*from, to - from);
            mark_offsets(shadow, twin, a, b);
        }
    }
}

/// A flight run with the switch at `0` (the `alt` half): every piece it may
/// change on a twinned copy's card side is stale.
pub(super) fn mark_off(ranges: &[CardRange], dirty: &[(Arc<Shadow>, crate::shadow::DirtyRanges)], written: &Written) {
    if TWINS[0].load(Relaxed) == 0 {
        return;
    }
    add(st::PLANS_OFF, 1);
    for r in ranges {
        if let Some(slot) = r.shadow.land_twin()
            && let Some(twin) = slot.lock().as_mut()
        {
            for p in r.span.first..r.span.first + r.span.pieces {
                twin.mark(p);
            }
        }
    }
    for (shadow, runs) in dirty {
        if let Some(slot) = shadow.land_twin()
            && let Some(twin) = slot.lock().as_mut()
        {
            for &(a, b) in runs.iter() {
                mark_offsets(shadow, twin, a, b);
            }
        }
    }
    mark_stale(written);
}

/// One copy's copies card side to twin, after the sync list.
struct Follow {
    shadow: Arc<Shadow>,
    card: ID3D12Resource,
    twin: ID3D12Resource,
    /// Offsets, joined, in order.
    runs: Vec<(u64, u64)>,
}

/// A plan's count: its part of the arena.
#[derive(Debug, Clone, Copy)]
struct Count {
    cbase: u32,
    n: u32,
    ebase: u32,
    m: u32,
    slot: u32,
}

/// What a plan of copies in the card's memory does for `inplace_land`:
/// copies into the twins after the sync list, the count after the compare,
/// and what is read when the flight has landed.
pub(crate) struct LandPlan {
    kit: Arc<Kit>,
    id: u64,
    follow: Vec<Follow>,
    count: Option<Count>,
    /// The views generation when recorded, and when the fence was seen.
    generation: u64,
    fenced: AtomicU64,
    /// The title pages of its candidates, sorted.
    pages: Vec<usize>,
    /// Out-of-scope pieces that were compared: why, and their compare dwords
    /// (`out_slots[from..to]`).
    out: Vec<(u8, u32, u32)>,
    out_slots: Vec<u32>,
}

// SAFETY: D3D12 objects (free-threaded); the rest is plain data.
unsafe impl Send for LandPlan {}
// SAFETY: as above; `fenced` is atomic.
unsafe impl Sync for LandPlan {}

impl Drop for LandPlan {
    fn drop(&mut self) {
        if let Some(c) = self.count {
            let mut a = alloc();
            a.cands.give(self.id);
            a.entries.give(self.id);
            a.slots.push(c.slot);
        }
    }
}

impl LandPlan {
    /// Whether it has copies into twins to do.
    pub(crate) fn follows(&self) -> bool {
        self.follow.iter().any(|f| !f.runs.is_empty())
    }

    /// Its copies into twins could not go to the card: those twins are
    /// filled whole before they are counted again.
    pub(crate) fn follow_failed(&self) {
        for f in &self.follow {
            if let Some(slot) = f.shadow.land_twin()
                && let Some(twin) = slot.lock().as_mut()
            {
                twin.whole = true;
            }
        }
    }

    /// Records the copies into the twins (card side to twin).
    ///
    /// # Safety
    /// An open list of ours, run after the plan's sync list (in another call
    /// of `ExecuteCommandLists`), before the flight's lists; the buffers are
    /// in the common state.
    pub(crate) unsafe fn record_follow(&self, list: &ID3D12GraphicsCommandList) {
        for f in &self.follow {
            for &(a, b) in &f.runs {
                // SAFETY: the caller's; both buffers hold `b` bytes.
                unsafe { list.CopyBufferRegion(&f.twin, a, &f.card, a, b - a) };
            }
        }
    }

    /// Records the count after the compare.
    ///
    /// # Safety
    /// An open list of ours, after the plan's compare passes (which wrote
    /// `differs`); the compute root signature is set anew behind this.
    pub(crate) unsafe fn record_count(&self, list: &ID3D12GraphicsCommandList, differs: &ID3D12Resource) {
        let Some(c) = self.count else {
            return;
        };
        let kit = &self.kit;
        let uav = || D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER { pResource: std::mem::ManuallyDrop::new(None) }),
            },
        };
        let constants = [c.cbase, c.n, c.ebase, c.m, c.slot, ENTRIES_AT as u32, TOTALS_AT as u32, RECORDS_AT as u32];
        // SAFETY: the caller's; our own buffers, the plan's regions of them.
        unsafe {
            let bind = |pso: &ID3D12PipelineState| {
                list.SetComputeRootSignature(&kit.misc_root);
                list.SetPipelineState(pso);
                list.SetComputeRoot32BitConstants(0, constants.len() as u32, constants.as_ptr().cast(), 0);
                list.SetComputeRootShaderResourceView(1, kit.cands.GetGPUVirtualAddress());
                list.SetComputeRootUnorderedAccessView(2, differs.GetGPUVirtualAddress());
                list.SetComputeRootUnorderedAccessView(3, kit.results.GetGPUVirtualAddress());
                list.SetComputeRootUnorderedAccessView(4, kit.args.GetGPUVirtualAddress());
            };
            // What the compare wrote, first.
            list.ResourceBarrier(&[uav()]);
            if let Some(q) = &kit.queries {
                list.EndQuery(q, D3D12_QUERY_TYPE_TIMESTAMP, c.slot * 2);
            }
            bind(&kit.clear);
            list.Dispatch(c.n.max(3).div_ceil(64), 1, 1);
            list.ResourceBarrier(&[uav()]);
            list.SetPipelineState(&kit.compact);
            list.Dispatch(c.m.div_ceil(64), 1, 1);
            list.ResourceBarrier(&[uav(), super::transition(&kit.args, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT)]);
            list.SetComputeRootSignature(&kit.count_root);
            list.SetPipelineState(&kit.count);
            list.SetComputeRootUnorderedAccessView(3, kit.results.GetGPUVirtualAddress());
            list.ExecuteIndirect(
                &kit.signature,
                c.n,
                &kit.args,
                RECORDS_AT + u64::from(c.cbase) * RECORD_BYTES,
                &kit.args,
                u64::from(c.slot) * 16,
            );
            // (The sum binds the records' buffer as the others do, unread.)
            list.ResourceBarrier(&[uav(), super::transition(&kit.args, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
            bind(&kit.sum);
            list.Dispatch(c.n.div_ceil(64), 1, 1);
            list.ResourceBarrier(&[super::transition(&kit.results, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            let at = u64::from(c.slot) * SLOT_BYTES;
            list.CopyBufferRegion(&kit.back, at, &kit.results, TOTALS_AT + at, 48);
            if let Some(q) = &kit.queries {
                list.EndQuery(q, D3D12_QUERY_TYPE_TIMESTAMP, c.slot * 2 + 1);
                list.ResolveQueryData(q, D3D12_QUERY_TYPE_TIMESTAMP, c.slot * 2, 2, &kit.back, at + 48);
            }
        }
    }

    /// The flight's fence was seen (the relay or the copy-back is at it): the
    /// views generation then.
    pub(crate) fn fenced(&self) {
        let _ = self.fenced.compare_exchange(u64::MAX, crate::inplace::views_generation(), Relaxed, Relaxed);
    }

    /// What the CPU makes of the same compare as the compaction: the
    /// candidates flagged under any of their compare dwords, each once.
    pub(crate) fn listed_by_cpu(&self, differs: &[u32]) -> u64 {
        let Some(c) = self.count else {
            return 0;
        };
        let mut listed = vec![false; c.n as usize];
        // SAFETY: the plan's entries in the mapping, written before the plan
        // was recorded and not given out again until it drops.
        let entries = unsafe {
            std::slice::from_raw_parts(
                (self.kit.cands_data as *const u8).add((ENTRIES_AT + u64::from(c.ebase) * ENTRY_BYTES) as usize).cast::<[u32; 2]>(),
                c.m as usize,
            )
        };
        for e in entries {
            if differs.get(e[0] as usize).is_some_and(|&d| d & 1 != 0)
                && let Some(l) = listed.get_mut(e[1] as usize)
            {
                *l = true;
            }
        }
        listed.iter().filter(|&&l| l).count() as u64
    }

    /// The flight has landed and nothing of ours is on the card for it: its
    /// totals, and the out-of-scope pieces its compare flagged, counted.
    /// `differs` is the compare's results, still the plan's.
    pub(crate) fn done(self, differs: Option<&[u32]>) {
        let fenced = match self.fenced.load(Relaxed) {
            u64::MAX => crate::inplace::views_generation(),
            g => g,
        };
        if fenced != self.generation {
            add(st::VIEWS_MOVED, 1);
            if crate::inplace::views_removed_over(self.generation, &self.pages) != Some(false) {
                add(st::VIEWS_TOUCHED, 1);
            }
        }
        let flagged = |at: u32| differs.and_then(|d| d.get(at as usize)).is_some_and(|&d| d & 1 != 0);
        for &(reason, from, to) in &self.out {
            if self.out_slots[from as usize..to as usize].iter().any(|&s| flagged(s)) {
                OUT[1][usize::from(reason)].fetch_add(1, Relaxed);
            }
        }
        let Some(c) = self.count else {
            return;
        };
        let expected = self.listed_by_cpu(differs.unwrap_or_default());
        // SAFETY: the plan's slot of the totals; the card wrote it before
        // the fence, which was reached.
        let totals = unsafe {
            std::ptr::read_volatile((self.kit.back_data as *const u8).add((u64::from(c.slot) * SLOT_BYTES) as usize).cast::<[u32; 16]>())
        };
        add(st::PLANS, 1);
        add(st::EXPECTED, expected);
        add(st::LISTED, u64::from(totals[0]));
        add(st::WHOLE, u64::from(totals[1]));
        add(st::HALF, u64::from(totals[2]));
        add(st::LONE, u64::from(totals[3]));
        add(st::CLEAN, u64::from(totals[4]));
        add(st::CLEAN_DWORDS, u64::from(totals[5]));
        add(st::EQUAL, u64::from(totals[6]));
        if u64::from(totals[0]) != expected {
            add(st::MISMATCH, 1);
        }
        if self.kit.frequency > 0 {
            let (t0, t1) = (u64::from(totals[12]) | u64::from(totals[13]) << 32, u64::from(totals[14]) | u64::from(totals[15]) << 32);
            if t1 > t0 {
                add(st::PASS_US, (t1 - t0) * 1_000_000 / self.kit.frequency);
                add(st::PASS_PLANS, 1);
            }
        }
    }
}

/// For tests: the plan's totals as the card left them (listed, whole, half,
/// lone, clean pieces, their dwords, equal).
#[cfg(test)]
pub(crate) fn totals_of(plan: &LandPlan) -> Option<[u32; 7]> {
    let c = plan.count?;
    // SAFETY: as in `done`.
    let t = unsafe { std::ptr::read_volatile((plan.kit.back_data as *const u8).add((u64::from(c.slot) * SLOT_BYTES) as usize).cast::<[u32; 7]>()) };
    Some(t)
}

/// A plan's number, and room in the arena for `records` (candidates) and
/// `entries` (compare dword, candidate), written there; no count if there is
/// no room (or nothing to count).
fn reserve(kit: &Kit, records: &[[u32; 8]], entries: &[[u32; 2]]) -> (u64, Option<Count>) {
    let mut a = alloc();
    let id = a.next;
    a.next += 1;
    if records.is_empty() || entries.is_empty() {
        return (id, None);
    }
    let (n, m) = (records.len() as u32, entries.len() as u32);
    let slot = a.slots.pop();
    let cbase = slot.and_then(|_| a.cands.take(id, n));
    let ebase = cbase.and_then(|_| a.entries.take(id, m));
    let (Some(slot), Some(cbase), Some(ebase)) = (slot, cbase, ebase) else {
        a.cands.give(id);
        a.entries.give(id);
        if let Some(slot) = slot {
            a.slots.push(slot);
        }
        return (id, None);
    };
    drop(a);
    // SAFETY: the plan's regions of the mapping, given to no other plan until
    // it drops; the card reads them when the check list runs, recorded after.
    unsafe {
        let base = kit.cands_data as *mut u8;
        for (k, record) in records.iter().enumerate() {
            base.add(((u64::from(cbase) + k as u64) * CAND_BYTES) as usize).cast::<[u32; 8]>().write_unaligned(*record);
        }
        for (k, e) in entries.iter().enumerate() {
            base.add((ENTRIES_AT + (u64::from(ebase) + k as u64) * ENTRY_BYTES) as usize).cast::<[u32; 2]>().write_unaligned(*e);
        }
    }
    (id, Some(Count { cbase, n, ebase, m, slot }))
}

/// Accumulated per piece while a plan is made.
#[derive(Default)]
struct Acc {
    /// Its compare dwords, under any range.
    slots: Vec<u32>,
    /// Under a range in scope (not picked, lazy, captured; compared).
    scope: bool,
    /// The first range-level reason it was found out under.
    reason: Option<u8>,
}

/// The plan of a counted flight, made with the plan of copies in the card's
/// memory (`Host::card_record`): twins made where they may be, the copies
/// into them, the candidates of the count written into the arena, the parts
/// of their pages opened (with `device`; `None` leaves that census out).
pub(super) fn plan(
    kit: &Arc<Kit>,
    ranges: &[CardRange],
    dirty: &[(Arc<Shadow>, crate::shadow::DirtyRanges)],
    written: &Written,
    make_twin: &dyn Fn(u64) -> Option<ID3D12Resource>,
    device: Option<&ID3D12Device>,
) -> LandPlan {
    let ptr = |s: &Arc<Shadow>| Arc::as_ptr(s) as usize;
    // Twins for the copies declared; why not, per copy.
    let mut refusal: HashMap<usize, u8> = HashMap::new();
    for r in ranges {
        if !refusal.contains_key(&ptr(&r.shadow))
            && let Err(why) = ensure_twin(&r.shadow, make_twin)
        {
            refusal.insert(ptr(&r.shadow), why);
        }
    }
    // The copies into twins, before the flight's lists: whole, stale pieces,
    // what this flight sends.
    let mut copies: Vec<&Arc<Shadow>> = Vec::new();
    for s in ranges.iter().map(|r| &r.shadow).chain(dirty.iter().map(|d| &d.0)).chain(written.iter().map(|w| &w.0)) {
        if !copies.iter().any(|c| Arc::ptr_eq(c, s)) {
            copies.push(s);
        }
    }
    let mut follow = Vec::new();
    for shadow in &copies {
        let Some(slot) = shadow.land_twin() else { continue };
        let mut guard = slot.lock();
        let Some(twin) = guard.as_mut() else { continue };
        let mut runs: Vec<(u64, u64)> = Vec::new();
        if twin.whole {
            runs.push((0, twin.size));
            add(st::FILL_BYTES, twin.size);
            twin.whole = false;
            twin.stale.fill(0);
            twin.stale_any = false;
        } else {
            if twin.stale_any {
                for p in twin.stale_pieces() {
                    let (lo, hi) = piece_bytes(shadow, p, twin.size);
                    if lo < hi {
                        runs.push((lo, hi));
                        add(st::REFILL_BYTES, hi - lo);
                    }
                }
                twin.stale.fill(0);
                twin.stale_any = false;
            }
            for (_, sent) in dirty.iter().filter(|d| Arc::ptr_eq(&d.0, shadow)) {
                for &(a, b) in sent.iter() {
                    let (a, b) = ((a as u64) & !3, ((b as u64 + 3) & !3).min(twin.size));
                    if a < b {
                        runs.push((a, b));
                        add(st::SEND_BYTES, b - a);
                    }
                }
            }
        }
        if !runs.is_empty() {
            runs.sort_unstable();
            let mut joined: Vec<(u64, u64)> = Vec::with_capacity(runs.len());
            for (a, b) in runs {
                match joined.last_mut() {
                    Some(last) if a <= last.1 => last.1 = last.1.max(b),
                    _ => joined.push((a, b)),
                }
            }
            follow.push(Follow { shadow: (*shadow).clone(), card: shadow.buffer.clone(), twin: twin.buffer.clone(), runs: joined });
        }
    }
    // The pieces each copy's own copies write in this flight.
    let mut by_copy: HashMap<(usize, u32), u8> = HashMap::new();
    for (shadow, from, to, reason) in written {
        let (a, b) = shadow.inside_of(*from, to - from);
        if a < b {
            let run = shadow.card_run(a, b);
            for p in run.first..run.first + run.pieces {
                by_copy.entry((ptr(shadow), p)).or_insert(*reason);
            }
        }
    }
    // Every declared piece once, with its compare dwords under any range.
    let mut accs: HashMap<(usize, u32), (usize, Acc)> = HashMap::new();
    for (i, r) in ranges.iter().enumerate() {
        let range_reason = if r.picked {
            Some(why::PICKED)
        } else if r.lazy {
            Some(why::LAZY)
        } else if r.capture {
            Some(why::CAPTURE)
        } else if !r.compared {
            Some(why::NOT_COMPARED)
        } else {
            None
        };
        for p in 0..r.span.pieces {
            let (_, acc) = accs.entry((ptr(&r.shadow), r.span.first + p)).or_insert_with(|| (i, Acc::default()));
            if r.compared {
                acc.slots.push(r.at + p);
            }
            match range_reason {
                None => acc.scope = true,
                Some(why) => {
                    acc.reason.get_or_insert(why);
                }
            }
        }
    }
    let mut keys: Vec<(usize, u32)> = accs.keys().copied().collect();
    keys.sort_unstable();
    // Whether the title pages of the pieces left are view memory, under one
    // look at the views.
    let attr = crate::perf::attr_skip();
    let mut first_pass: Vec<((usize, u32), Option<u8>)> = Vec::with_capacity(keys.len());
    for &key in &keys {
        let (i, acc) = &accs[&key];
        let shadow = &ranges[*i].shadow;
        let reason = if let Some(&why) = refusal.get(&key.0) {
            Some(why)
        } else if let Some(&why) = by_copy.get(&key) {
            Some(why)
        } else {
            let page = title_page(shadow, key.1);
            let (start, len) = shadow.span();
            let from = (page as u64).max(start);
            let to = (page as u64 + PIECE).min(start + len);
            let classes = if from < to { shadow.land_classes(from, to - from).0 } else { Vec::new() };
            if class_out(&classes) {
                Some(why::CLASS)
            } else if attr != 0 && crate::allocclass::skippable(attr, crate::allocclass::kind_at(page.max(start as usize))) {
                Some(why::ATTR_SKIP)
            } else if !acc.scope || acc.slots.is_empty() {
                Some(acc.reason.unwrap_or(why::NOT_COMPARED))
            } else {
                None
            }
        };
        first_pass.push((key, reason));
    }
    let pages: Vec<usize> =
        first_pass.iter().filter(|(_, r)| r.is_none()).map(|(key, _)| title_page(&ranges[accs[key].0].shadow, key.1)).collect();
    let sections = crate::inplace::page_sections(&pages);
    let mut sections = sections.into_iter();
    // Candidates, entries, out-of-scope pieces.
    struct Cand {
        key: (usize, u32),
        card: u64,
        twin: u64,
        lo: u32,
        dwords: u32,
        page: usize,
        at: (usize, u64),
    }
    let mut cands: Vec<Cand> = Vec::new();
    let mut entries: Vec<[u32; 2]> = Vec::new();
    let mut out: Vec<(u8, u32, u32)> = Vec::new();
    let mut out_slots: Vec<u32> = Vec::new();
    let mut stale: Vec<(usize, u32)> = Vec::new();
    for (key, reason) in first_pass {
        let (i, acc) = &accs[&key];
        let shadow = &ranges[*i].shadow;
        let reason = match reason {
            Some(why) => Some(why),
            None => match sections.next().flatten() {
                None => Some(why::NOT_VIEW),
                Some(at) => match shadow.land_twin().and_then(|s| s.lock().as_ref().map(|t| (t.gpu, t.size))) {
                    Some((gpu, size)) => {
                        let (lo, hi) = piece_bytes(shadow, key.1, size);
                        let c = cands.len() as u32;
                        for &s in &acc.slots {
                            entries.push([s, c]);
                        }
                        // SAFETY: a live buffer.
                        let card = unsafe { shadow.buffer.GetGPUVirtualAddress() };
                        let (lo, dwords) = (lo as u32, ((hi - lo) / 4) as u32);
                        cands.push(Cand { key, card, twin: gpu, lo, dwords, page: title_page(shadow, key.1), at });
                        None
                    }
                    None => Some(why::NO_TWIN),
                },
            },
        };
        if let Some(why) = reason {
            OUT[0][usize::from(why)].fetch_add(1, Relaxed);
            if !acc.slots.is_empty() {
                let from = out_slots.len() as u32;
                out_slots.extend_from_slice(&acc.slots);
                out.push((why, from, out_slots.len() as u32));
            }
            stale.push(key);
        }
    }
    // Room in the arena for the candidates, and their records written there.
    let records: Vec<[u32; 8]> = cands
        .iter()
        .map(|c| [c.card as u32, (c.card >> 32) as u32, c.twin as u32, (c.twin >> 32) as u32, c.lo, c.dwords, c.dwords.div_ceil(64), 0])
        .collect();
    let (id, count) = reserve(kit, &records, &entries);
    match count {
        Some(c) => add(st::IN_SCOPE, u64::from(c.n)),
        None if !cands.is_empty() => {
            // No room: out, and stale, all of them.
            OUT[0][usize::from(why::NO_ROOM)].fetch_add(cands.len() as u64, Relaxed);
            let from = out_slots.len() as u32;
            out_slots.extend(entries.iter().map(|e| e[0]));
            out.push((why::NO_ROOM, from, out_slots.len() as u32));
            stale.extend(cands.iter().map(|c| c.key));
            cands.clear();
        }
        None => {}
    }
    // What is not counted is refilled before the next counted flight.
    for (copy, piece) in stale {
        if let Some((i, _)) = accs.get(&(copy, piece))
            && let Some(slot) = ranges[*i].shadow.land_twin()
            && let Some(twin) = slot.lock().as_mut()
        {
            twin.mark(piece);
        }
    }
    // (a) The parts of the candidates' pages.
    if let Some(device) = device {
        parts::census(device, cands.iter().map(|c| (c.page, c.at)));
    }
    let mut pages: Vec<usize> = cands.iter().map(|c| c.page).collect();
    pages.sort_unstable();
    pages.dedup();
    LandPlan {
        kit: kit.clone(),
        id,
        follow,
        count,
        generation: crate::inplace::views_generation(),
        fenced: AtomicU64::new(u64::MAX),
        pages,
        out,
        out_slots,
    }
}

/// [`plan`] for the host, for the flight being recorded: `None` while not
/// [`counting`] (then pieces the flight may change are marked stale) or
/// when the count pass could not be made.
pub(super) fn plan_for(
    host: &Host,
    ranges: &[CardRange],
    dirty: &[(Arc<Shadow>, crate::shadow::DirtyRanges)],
    written: &Written,
) -> Option<LandPlan> {
    if !counting() {
        mark_off(ranges, dirty, written);
        return None;
    }
    let Some(kit) = kit(host) else {
        add(st::NO_KIT, 1);
        return None;
    };
    Some(plan(&kit, ranges, dirty, written, &|size| host.uav_buffer(size), Some(&host.device)))
}

/// The plan's copies into twins go to the queue, behind its sync list (the
/// caller holds the queue's order); `prelude` comes back, for the plan's lists.
/// Without a list (`None`), or if it fails, the twins are filled whole later.
pub(super) fn send_follow(host: &Host, plan: &LandPlan, prelude: Option<super::Prelude>) -> Option<super::Prelude> {
    let Some(prelude) = prelude else {
        plan.follow_failed();
        return None;
    };
    match follow_list(plan, &prelude) {
        // SAFETY: a closed list of ours; its buffers are the plan's, held
        // until the plan is done.
        Ok(cmd) => unsafe { host.queue.ExecuteCommandLists(&[Some(cmd)]) },
        Err(error) => {
            tracing::warn!(%error, "inplace_land: the twins' copies could not be recorded; they are filled whole later");
            plan.follow_failed();
        }
    }
    Some(prelude)
}

/// The plan's copies into twins, as a list of ours run after its sync list.
fn follow_list(plan: &LandPlan, prelude: &super::Prelude) -> windows::core::Result<ID3D12CommandList> {
    let (allocator, list) = prelude;
    // SAFETY: the prelude's last run is done (it came back with its plan);
    // live buffers, held by the plan.
    unsafe {
        allocator.Reset()?;
        list.Reset(allocator, None)?;
        plan.record_follow(list);
        list.Close()?;
    }
    list.cast()
}

// The CPU's cross-check: the same classes, of the pieces the CPU merges.

/// Of `now` against `held` (the same length), the changed dwords: whole,
/// half, lone (as the count pass takes them). A dword cut by the end is taken
/// with its missing bytes unchanged.
pub(crate) fn classes(now: &[u8], held: &[u8]) -> [u64; 3] {
    let mut out = [0u64; 3];
    for (n, h) in now.chunks(4).zip(held.chunks(4)) {
        let mut m = 0u32;
        for (i, (a, b)) in n.iter().zip(h).enumerate() {
            if a != b {
                m |= 0xff << (8 * i);
            }
        }
        if m != 0 {
            out[class_of_mask(m)] += 1;
        }
    }
    out
}

/// 0 whole, 1 half, 2 lone.
fn class_of_mask(m: u32) -> usize {
    match m {
        0xFFFF_FFFF => 0,
        0x0000_FFFF | 0xFFFF_0000 => 1,
        _ => 2,
    }
}

/// [`classes`] of raw bytes the caller holds.
///
/// # Safety
/// Both point at `len` readable bytes.
pub(crate) unsafe fn classes_at(now: *const u8, held: *const u8, len: usize) -> [u64; 3] {
    let mut out = [0u64; 3];
    let mut at = 0;
    while at + 4 <= len {
        // SAFETY: the caller's.
        let (a, b) = unsafe { (now.add(at).cast::<u32>().read_unaligned(), held.add(at).cast::<u32>().read_unaligned()) };
        let x = a ^ b;
        if x != 0 {
            let m = (0..4).fold(0u32, |m, i| if x >> (8 * i) & 0xff != 0 { m | 0xff << (8 * i) } else { m });
            out[class_of_mask(m)] += 1;
        }
        at += 4;
    }
    if at < len {
        // SAFETY: the caller's.
        let (n, h) = unsafe { (std::slice::from_raw_parts(now.add(at), len - at), std::slice::from_raw_parts(held.add(at), len - at)) };
        let tail = classes(n, h);
        for (o, t) in out.iter_mut().zip(tail) {
            *o += t;
        }
    }
    out
}

/// A piece the CPU merged: its classes, its bytes, whether it is view memory.
pub(crate) fn cpu_merged(c: [u64; 3], bytes: u64, view: bool) {
    if c == [0; 3] {
        return;
    }
    add(st::CPU_PIECES, 1);
    add(st::CPU_VIEW_PIECES, u64::from(view));
    add(st::CPU_WHOLE, c[0]);
    add(st::CPU_HALF, c[1]);
    add(st::CPU_LONE, c[2]);
    if c[0] > 0 && c[1] + c[2] == 0 {
        add(st::CPU_CLEAN, 1);
        add(st::CPU_CLEAN_BYTES, bytes);
    }
}

/// The frame line (`victory_gpu::host`), while [`active`].
pub(crate) fn line(frames: f64) -> Option<String> {
    if !active() {
        return None;
    }
    let s: Vec<u64> = STATS.iter().map(|n| n.swap(0, Relaxed)).collect();
    let out: Vec<[u64; 2]> = (0..why::COUNT).map(|i| [OUT[0][i].swap(0, Relaxed), OUT[1][i].swap(0, Relaxed)]).collect();
    let f = frames.max(1.0);
    let per = |n: u64| n as f64 / f;
    let mb = |n: u64| n as f64 / f / 1e6;
    let changed = s[st::WHOLE] + s[st::HALF] + s[st::LONE];
    let share = |part: u64, all: u64| if all == 0 { 0.0 } else { 100.0 * part as f64 / all as f64 };
    let cpu_changed = s[st::CPU_WHOLE] + s[st::CPU_HALF] + s[st::CPU_LONE];
    let mut why_out = String::new();
    for (i, name) in why::NAMES.iter().enumerate() {
        if out[i] != [0, 0] {
            why_out.push_str(&format!("{}{name} {:.1}/{:.1}", if why_out.is_empty() { "" } else { ", " }, per(out[i][1]), per(out[i][0])));
        }
    }
    if why_out.is_empty() {
        why_out.push_str("none");
    }
    let parts = PARTS_OPEN.each_ref().map(|n| n.load(Relaxed));
    let pass = if s[st::PASS_PLANS] > 0 { format!("{:.3} ms", s[st::PASS_US] as f64 / 1000.0 / f) } else { "not timed".to_owned() };
    Some(format!(
        "land in place per frame (count only; inplace_land={}, budget {} MB): {:.1} pieces flagged in scope of {:.1} declared in scope, \
         changed dwords whole {:.0} / half {:.0} / lone {:.0} (whole {:.1}%), pieces with no partial dword {:.1} ({:.2} MB: what a storing step could save), \
         flagged but equal to the twin {:.1}, GPU/CPU listed mismatch in {} plans; out of scope, flagged/declared pieces: {}; \
         parts {} of 2 MiB + {} of 64 KiB open ({} MB locked; slots over {}: {}), refused by the host {:.1} of 2 MiB / {:.1} of 64 KiB, over budget {:.1}, \
         waiting {:.1}, pages with a part {:.1}; twins {} ({} MB on the card; made {}, refused {}; filled {:.2} MB, refilled {:.2} MB, followed sends {:.2} MB); \
         plans {:.1} counted, {:.1} off, {:.1} with no kit, views moved before the fence in {:.1} ({:.1} touched their pages); pass on the card {}; \
         CPU merges (cross-check): {:.1} pieces ({:.1} view memory), whole {:.0} / half {:.0} / lone {:.0} (whole {:.1}%), no partial dword {:.1} ({:.2} MB)",
        crate::perf::INPLACE_LAND.text(),
        budget() >> 20,
        per(s[st::LISTED]),
        per(s[st::IN_SCOPE]),
        per(s[st::WHOLE]),
        per(s[st::HALF]),
        per(s[st::LONE]),
        share(s[st::WHOLE], changed),
        per(s[st::CLEAN]),
        mb(s[st::CLEAN_DWORDS] * 4),
        per(s[st::EQUAL]),
        s[st::MISMATCH],
        why_out,
        parts[0],
        parts[1],
        parts[2] >> 20,
        SLOTS,
        (parts[0] + parts[1]).saturating_sub(SLOTS),
        per(s[st::PARTS_REFUSED_BIG]),
        per(s[st::PARTS_REFUSED_PAGE]),
        per(s[st::PARTS_BUDGET]),
        per(s[st::PARTS_WAITING]),
        per(s[st::PIECES_IN_PART]),
        TWINS[0].load(Relaxed),
        TWINS[1].load(Relaxed) >> 20,
        s[st::TWINS_MADE],
        s[st::TWINS_REFUSED],
        mb(s[st::FILL_BYTES]),
        mb(s[st::REFILL_BYTES]),
        mb(s[st::SEND_BYTES]),
        per(s[st::PLANS]),
        per(s[st::PLANS_OFF]),
        per(s[st::NO_KIT]),
        per(s[st::VIEWS_MOVED]),
        per(s[st::VIEWS_TOUCHED]),
        pass,
        per(s[st::CPU_PIECES]),
        per(s[st::CPU_VIEW_PIECES]),
        per(s[st::CPU_WHOLE]),
        per(s[st::CPU_HALF]),
        per(s[st::CPU_LONE]),
        share(s[st::CPU_WHOLE], cpu_changed),
        per(s[st::CPU_CLEAN]),
        mb(s[st::CPU_CLEAN_BYTES]),
    ))
}

#[cfg(test)]
mod gap;
#[cfg(test)]
mod gate;
#[cfg(test)]
mod rig;
#[cfg(test)]
mod tests;
