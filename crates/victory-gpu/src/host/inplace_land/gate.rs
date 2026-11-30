//! The card gate of the storing step (ZEROCOPY-NEXT, REFUTE R9 and "Must
//! change" 6): the count pass with one change, a plain 32-bit store into
//! title memory of every dword whose four bytes all changed against the twin,
//! laid out as the count pass is (one thread per dword, 64 a group, 256
//! groups a piece of 64 KiB, one indirect record a piece). Built for these
//! tests only; the host never makes it. Both tests open the PC's card and are
//! run by name:
//!
//! ```text
//! cargo test -p victory-gpu --lib host::inplace_land::gate::card_race -- --ignored --nocapture --test-threads=1
//! cargo test -p victory-gpu --lib host::inplace_land::gate::card_bus -- --ignored --nocapture --test-threads=1
//! ```
//!
//! - `card_race_...`: the store pass lands again and again into a 2 MiB part
//!   of a committed section, opened as a heap on our view of the section
//!   (`crate::inplace::open`, `From::Part`), while CPU threads store into the
//!   dwords it must leave alone, through the title's view of the same pages:
//!   no CPU store may be undone and no dword the pass stores may be missing.
//!   `VICTORY_GATE_LANDINGS` (at least 2,000; 5,000) sets the landings a run.
//! - `card_bus_...`: what the pass costs storing into the card's memory and
//!   into title memory, and reading the card side from title memory.
//!   `VICTORY_CARD_BUS_PATTERNS=1` (off unless `1`) goes on to the store
//!   patterns ([`PATTERNS`]: 1 to 8 runs of stored dwords in a 64-byte line)
//!   by one pass, by one thread a line and by a dispatch a run, in ns a line.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;
use windows_sys::Win32::System::Memory as mem;

use super::gap::{Plan, Variants, Way, pattern, runs_of, size_name, variant_pass};
use super::rig::{Rig, card, shared};
use super::{COUNT_PASS, PIECE, RECORD_BYTES, pipeline};
use crate::host::transition;

pub(super) const PIECE_DWORDS: u32 = (PIECE / 4) as u32;

/// [`COUNT_PASS`] with the store: its fourth constant (unused there) is where
/// the piece begins in title memory (`u2`). Nothing reads title memory.
fn store_pass() -> String {
    let mut source = COUNT_PASS.to_owned();
    for (from, to) in [
        ("UAV(u0), UAV(u1)\"", "UAV(u0), UAV(u1), UAV(u2)\""),
        ("uint unused;", "uint title_lo;"),
        ("RWByteAddressBuffer results : register(u1);", "RWByteAddressBuffer results : register(u1); RWByteAddressBuffer title : register(u2);"),
        ("? 1u : 2u);", "? 1u : 2u); if (k == 0u) title.Store(title_lo + d * 4u, c);"),
    ] {
        assert_eq!(source.matches(from).count(), 1, "the count pass changed: {from}");
        source = source.replace(from, to);
    }
    source
}

/// Fills a card side (or a twin) for landing `landing`: dword `d` is
/// `key(d) ^ (splat(landing) & mask(kind, d))`, as [`value`].
const FILL: &str = r#"
#define RS "RootConstants(num32BitConstants=4, b0), UAV(u0)"
cbuffer Fill : register(b0) {
    uint landing;
    uint dwords;
    uint kind;
    uint unused;
};
RWByteAddressBuffer outbuf : register(u0);
uint mask_of(uint d) {
    if (kind >= 0x10000u) return ((kind >> (d & 15u)) & 1u) != 0u ? 0xFFFFFFFFu : 0u;
    if (kind == 1u) return 0xFFFFFFFFu;
    if (kind == 2u) return (d & 15u) == 0u ? 0xFFFFFFFFu : 0u;
    if (kind == 3u) return (d & 15u) < 8u ? 0xFFFFFFFFu : 0u;
    if (kind == 4u) return (d & 1u) == 0u ? 0xFFFFFFFFu : 0u;
    uint row = (d >> 4u) & 3u;
    if (row == 3u) return 0u;
    if (row == 2u) return 0xFFFFFFFFu;
    uint r = d & 3u;
    if (r == 0u || r == 2u) return 0xFFFFFFFFu;
    if (r == 1u) return 0u;
    uint p = (d >> 2u) & 3u;
    return p == 0u ? 0x0000FFFFu : (p == 1u ? 0xFFFF0000u : (p == 2u ? 0x0000FF00u : 0x00FF00FFu));
}
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 g : SV_GroupID, uint t : SV_GroupIndex) {
    uint d = (g.y * 4096u + g.x) * 64u + t;
    if (d >= dwords) return;
    outbuf.Store(d * 4u, (d * 2654435761u) ^ (((landing & 0xFFu) * 0x01010101u) & mask_of(d)));
}
"#;

/// The race's layout, per 64 dwords (four 64-byte lines): lines 0 and 1
/// mixed (dwords 0 and 2 of every 4 the pass's, 1 the CPU's, 3 changed in
/// part: the pass leaves it and the CPU stores its bytes), line 2 the pass's
/// whole, line 3 the CPU's whole.
pub(super) const RACE: u32 = 0;
/// Every dword changes all four bytes each landing.
pub(super) const DENSE: u32 = 1;
/// One dword in 16 does; the others never change.
pub(super) const SPARSE: u32 = 2;
/// The first 32 bytes of every 64-byte line do (no gap inside a run).
pub(super) const HALF_LINES: u32 = 3;
/// Every other dword does (a gap after each).
pub(super) const ALTERNATE: u32 = 4;
/// `LINE | m`: the dwords of every 64-byte line whose bit is set in the
/// 16-bit `m` (bit `i`, dword `i` of the line) change; the others never do.
pub(super) const LINE: u32 = 0x1_0000;

/// The bytes of dword `d` that change from one landing to the next.
pub(super) fn mask(kind: u32, d: u32) -> u32 {
    match kind {
        k if k >= LINE => {
            if (k >> (d % 16)) & 1 != 0 {
                u32::MAX
            } else {
                0
            }
        }
        DENSE => u32::MAX,
        SPARSE if d % 16 == 0 => u32::MAX,
        SPARSE => 0,
        HALF_LINES if d % 16 < 8 => u32::MAX,
        HALF_LINES => 0,
        ALTERNATE if d % 2 == 0 => u32::MAX,
        ALTERNATE => 0,
        _ => match (d >> 4) & 3 {
            3 => 0,
            2 => u32::MAX,
            _ => match d & 3 {
                0 | 2 => u32::MAX,
                1 => 0,
                _ => [0x0000_FFFF, 0xFFFF_0000, 0x0000_FF00, 0x00FF_00FF][((d >> 2) & 3) as usize],
            },
        },
    }
}

fn key(d: u32) -> u32 {
    d.wrapping_mul(2_654_435_761)
}

fn splat(landing: u32) -> u32 {
    (landing & 0xFF) * 0x0101_0101
}

/// Dword `d` of the card side at landing `landing` ([`FILL`]).
pub(super) fn value(kind: u32, landing: u32, d: u32) -> u32 {
    key(d) ^ (splat(landing) & mask(kind, d))
}

/// The store pass, its command signature (the count's records), the fill.
pub(super) struct Gate {
    root: ID3D12RootSignature,
    pass: ID3D12PipelineState,
    signature: ID3D12CommandSignature,
    fill_root: ID3D12RootSignature,
    fill: ID3D12PipelineState,
    /// The count's results, in the card's memory: 16 bytes a piece.
    pub(super) results: ID3D12Resource,
}

/// The count's command signature (`Kit::new`'s) on `root`: the constants,
/// the card side, the twin, the dispatch.
pub(super) fn count_signature(device: &ID3D12Device, root: &ID3D12RootSignature) -> ID3D12CommandSignature {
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
    unsafe { device.CreateCommandSignature(&desc, root, &mut signature).expect("the command signature") };
    signature.unwrap()
}

/// How a landing's store reaches title memory: the gate's store pass, or a
/// variant of it (`gap.rs`), for the race and the bus.
pub(super) trait Landing {
    /// The command lists a landing takes, and whether the fence is signalled
    /// between them.
    fn lists(&self) -> (usize, bool) {
        (1, false)
    }

    /// Records list `i` of the landing: the store over the first `pieces`
    /// records of `args` (in the common state) into title memory at `title`;
    /// timestamp 0 of `stamps` before the first dispatch, 1 after the last.
    ///
    /// # Safety
    /// An open list of ours; the buffers live until it has run.
    unsafe fn record(&self, i: usize, list: &ID3D12GraphicsCommandList, args: &ID3D12Resource, pieces: u32, title: u64, stamps: Option<&ID3D12QueryHeap>);
}

impl Landing for Gate {
    unsafe fn record(&self, _: usize, list: &ID3D12GraphicsCommandList, args: &ID3D12Resource, pieces: u32, title: u64, stamps: Option<&ID3D12QueryHeap>) {
        // SAFETY: the caller's.
        unsafe { self.record_pass(list, args, pieces, title, stamps) }
    }
}

impl Gate {
    pub(super) fn new(device: &ID3D12Device, pieces: u32) -> Gate {
        let (root, pass) = pipeline(device, &store_pass(), s!("main"), "inplace_land gate store").expect("the store pass compiles (FXC cs_5_1)");
        let (fill_root, fill) = pipeline(device, FILL, s!("main"), "inplace_land gate fill").expect("the fill compiles");
        // As `Kit::new`: the constants, the card side, the twin, the dispatch.
        let signature = count_signature(device, &root);
        Gate { root, pass, signature, fill_root, fill, results: card(device, u64::from(pieces) * 16) }
    }

    /// Fills `dwords` dwords at `at` for `landing`.
    ///
    /// # Safety
    /// An open list of ours; the buffer lives until it has run.
    pub(super) unsafe fn record_fill(&self, list: &ID3D12GraphicsCommandList, at: u64, dwords: u32, kind: u32, landing: u32) {
        let constants = [landing, dwords, kind, 0];
        let groups = dwords.div_ceil(64);
        // SAFETY: the caller's.
        unsafe {
            list.SetComputeRootSignature(&self.fill_root);
            list.SetPipelineState(&self.fill);
            list.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
            list.SetComputeRootUnorderedAccessView(1, at);
            list.Dispatch(groups.min(4096), groups.div_ceil(4096), 1);
        }
    }

    /// The store pass over the first `pieces` records of `args`, title memory
    /// at `title`; timestamps 0 and 1 of `stamps` around it.
    ///
    /// # Safety
    /// An open list of ours; the buffers live until it has run; `args` is in
    /// the common state.
    unsafe fn record_pass(&self, list: &ID3D12GraphicsCommandList, args: &ID3D12Resource, pieces: u32, title: u64, stamps: Option<&ID3D12QueryHeap>) {
        // SAFETY: the caller's.
        unsafe {
            list.ResourceBarrier(&[transition(args, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT)]);
            list.SetComputeRootSignature(&self.root);
            list.SetPipelineState(&self.pass);
            list.SetComputeRootUnorderedAccessView(3, self.results.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(4, title);
            if let Some(q) = stamps {
                list.EndQuery(q, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            }
            list.ExecuteIndirect(&self.signature, pieces, args, 0, None, 0);
            if let Some(q) = stamps {
                list.EndQuery(q, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            }
        }
    }
}

/// The count's records for `pieces` pieces from offset 0, in the card's
/// memory: card side `card_at`, twin `twin_at`, title memory at the same
/// offsets.
pub(super) fn records(rig: &mut Rig, card_at: u64, twin_at: u64, pieces: u32) -> ID3D12Resource {
    let bytes = u64::from(pieces) * RECORD_BYTES;
    let (staging, at) = shared(&rig.device, bytes);
    for k in 0..pieces {
        let lo = k * PIECE as u32;
        let record = [k, lo, PIECE_DWORDS, lo, card_at as u32, (card_at >> 32) as u32, twin_at as u32, (twin_at >> 32) as u32, PIECE_DWORDS / 64, 1, 1, 0];
        // SAFETY: inside the staging buffer's mapping.
        unsafe { at.add((u64::from(k) * RECORD_BYTES) as usize).cast::<[u32; 12]>().write_unaligned(record) };
    }
    let args = card(&rig.device, bytes);
    // SAFETY: our list; live buffers (they promote from common).
    rig.run(|list| unsafe { list.CopyBufferRegion(&args, 0, &staging, 0, bytes) });
    args
}

/// Two timestamps and where they are read.
pub(super) struct Stamps {
    pub(super) heap: ID3D12QueryHeap,
    back: ID3D12Resource,
    at: *mut u8,
    frequency: u64,
}

impl Stamps {
    pub(super) fn new(rig: &Rig) -> Stamps {
        let mut heap: Option<ID3D12QueryHeap> = None;
        let desc = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 };
        // SAFETY: plain creation.
        unsafe { rig.device.CreateQueryHeap(&desc, &mut heap).expect("a timestamp heap") };
        let (back, at) = shared(&rig.device, 16);
        Stamps { heap: heap.unwrap(), back, at, frequency: rig.frequency().expect("the queue's timestamp frequency") }
    }

    /// # Safety
    /// An open list of ours, after the two timestamps.
    pub(super) unsafe fn resolve(&self, list: &ID3D12GraphicsCommandList) {
        // SAFETY: the caller's.
        unsafe { list.ResolveQueryData(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &self.back, 0) };
    }

    /// Milliseconds between the two, once their list has run.
    pub(super) fn ms(&self) -> f64 {
        // SAFETY: the mapping's 16 bytes; the list that wrote them has run.
        let [t0, t1] = unsafe { std::ptr::read_volatile(self.at.cast::<[u64; 2]>()) };
        t1.saturating_sub(t0) as f64 * 1e3 / self.frequency as f64
    }
}

/// A committed section with the title's view and ours, a part of it opened
/// as a heap on our view and a buffer placed over the part, as `inplace_land`
/// opens title memory.
pub(super) struct HostMem {
    handle: windows_sys::Win32::Foundation::HANDLE,
    title: *mut u8,
    ours: *mut u8,
    part_at: usize,
    placed: Option<(ID3D12Resource, ID3D12Heap)>,
}

impl HostMem {
    pub(super) fn new(device: &ID3D12Device, section: usize, part_at: usize, part: usize) -> HostMem {
        let invalid = windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        // SAFETY: a section and views of the test's own.
        unsafe {
            let handle = mem::CreateFileMappingW(
                invalid,
                std::ptr::null(),
                mem::PAGE_READWRITE | mem::SEC_COMMIT,
                (section as u64 >> 32) as u32,
                section as u32,
                std::ptr::null(),
            );
            assert!(!handle.is_null(), "a committed section");
            let title = mem::MapViewOfFile(handle, mem::FILE_MAP_ALL_ACCESS, 0, 0, section).Value.cast::<u8>();
            let ours = mem::MapViewOfFile(handle, mem::FILE_MAP_ALL_ACCESS, 0, 0, 0).Value.cast::<u8>();
            assert!(!title.is_null() && !ours.is_null(), "two views of the section");
            let heap = crate::inplace::open(device, crate::inplace::From::Part(ours as usize + part_at, part))
                .expect("the part opens as a heap on our view (OpenExistingHeapFromAddress1)");
            let buffer = crate::inplace::place(device, &heap, 0, part as u64).expect("a buffer placed over the part");
            HostMem { handle, title, ours, part_at, placed: Some((buffer, heap)) }
        }
    }

    /// The placed buffer's GPU address.
    pub(super) fn gpu(&self) -> u64 {
        // SAFETY: a live buffer.
        unsafe { self.placed.as_ref().unwrap().0.GetGPUVirtualAddress() }
    }

    /// The buffer placed over the part.
    pub(super) fn buffer(&self) -> &ID3D12Resource {
        &self.placed.as_ref().unwrap().0
    }

    /// The part's first byte, through the title's view.
    pub(super) fn title_part(&self) -> *mut u8 {
        // SAFETY: inside the title's view.
        unsafe { self.title.add(self.part_at) }
    }
}

impl Drop for HostMem {
    fn drop(&mut self) {
        drop(self.placed.take());
        // SAFETY: the test's own views and section; our view is unmapped once
        // the heap has let go of it (a moment after its last reference).
        unsafe {
            let began = Instant::now();
            while mem::UnmapViewOfFile(mem::MEMORY_MAPPED_VIEW_ADDRESS { Value: self.ours.cast() }) == 0 && began.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(10));
            }
            mem::UnmapViewOfFile(mem::MEMORY_MAPPED_VIEW_ADDRESS { Value: self.title.cast() });
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

/// Whether the game runs now (it would share the card), as `tasklist` says.
pub(super) fn game_running() -> String {
    match std::process::Command::new("tasklist").args(["/FI", "IMAGENAME eq victory.exe", "/NH"]).output() {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout);
            let lines: Vec<&str> = text.lines().filter(|l| l.to_ascii_lowercase().starts_with("victory.exe")).collect();
            if lines.is_empty() { "no victory.exe running".to_owned() } else { format!("victory.exe RUNNING ({}): {}", lines.len(), lines.join(" | ")) }
        }
        Err(e) => format!("tasklist failed: {e}"),
    }
}

/// Stores a count into each of `mine` (dwords of `words`), round after round
/// until `stop`; before each store, looks whether the last one is still there
/// (an undone store), and once more after `stop`. Stores made, undone.
fn store_dwords(words: &[AtomicU32], mine: &[u32], stop: &AtomicBool) -> (u64, u64) {
    let mut last = vec![0u32; mine.len()];
    let (mut stores, mut undone) = (0u64, 0u64);
    loop {
        let stopping = stop.load(Relaxed);
        for (k, &d) in mine.iter().enumerate() {
            let w = &words[d as usize];
            undone += u64::from(w.load(Relaxed) != last[k]);
            if !stopping {
                last[k] = last[k].wrapping_add(1);
                w.store(last[k], Relaxed);
            }
        }
        if stopping {
            return (stores, undone);
        }
        stores += mine.len() as u64;
    }
}

/// [`store_dwords`] with byte stores into `mine` (bytes of `bytes`).
fn store_bytes(bytes: &[AtomicU8], mine: &[u32], stop: &AtomicBool) -> (u64, u64) {
    let mut last = vec![0u8; mine.len()];
    let (mut stores, mut undone) = (0u64, 0u64);
    loop {
        let stopping = stop.load(Relaxed);
        for (k, &i) in mine.iter().enumerate() {
            let b = &bytes[i as usize];
            undone += u64::from(b.load(Relaxed) != last[k]);
            if !stopping {
                last[k] = last[k].wrapping_add(1);
                b.store(last[k], Relaxed);
            }
        }
        if stopping {
            return (stores, undone);
        }
        stores += mine.len() as u64;
    }
}

/// One run of the race.
#[derive(Default, Debug)]
pub(super) struct Raced {
    pub(super) landings: u32,
    /// CPU stores made and found undone, by kind: dwords beside the pass's in
    /// its lines, dwords in lines of their own (same pages), bytes of dwords
    /// the pass leaves (changed in part on the card).
    pub(super) stores: [u64; 3],
    pub(super) undone: [u64; 3],
    /// Dwords the pass was to store not at its value after their landing.
    pub(super) missing: u64,
    /// The count's classes over all landings (whole, half, lone), and what
    /// the layout makes them.
    pub(super) counted: [u64; 3],
    pub(super) expected: [u64; 3],
    pub(super) secs: f64,
    /// GPU time of the passes, by timestamps.
    pub(super) pass_ms: f64,
}

/// Pieces of 64 KiB the race lands each time: 1 MiB of a 2 MiB part.
pub(super) const RACE_PIECES: u32 = 16;

fn race_once(rig: &mut Rig, gate: &Gate, landings: u32) -> Raced {
    race_with(rig, gate, gate, landings)
}

/// One run of the race, the store made by `way` (the gate's pass: [`race_once`]).
pub(super) fn race_with(rig: &mut Rig, gate: &Gate, way: &dyn Landing, landings: u32) -> Raced {
    const SECTION: usize = 4 << 20;
    const PART_AT: usize = 2 << 20;
    const PART: usize = 2 << 20;
    let dwords = RACE_PIECES * PIECE_DWORDS;
    let host = HostMem::new(&rig.device, SECTION, PART_AT, PART);
    let card_side = card(&rig.device, u64::from(dwords) * 4);
    let twin = card(&rig.device, u64::from(dwords) * 4);
    // SAFETY: live buffers.
    let (card_at, twin_at) = unsafe { (card_side.GetGPUVirtualAddress(), twin.GetGPUVirtualAddress()) };
    let args = records(rig, card_at, twin_at, RACE_PIECES);
    let stamps = Stamps::new(rig);
    let results_bytes = u64::from(RACE_PIECES) * 16;
    let (zeros, _) = shared(&rig.device, results_bytes);
    let (results_back, results_at) = shared(&rig.device, results_bytes);
    // The twin at landing 0, the count's results cleared.
    // SAFETY: our list; live buffers.
    rig.run(|list| unsafe {
        gate.record_fill(list, twin_at, dwords, RACE, 0);
        list.CopyBufferRegion(&gate.results, 0, &zeros, 0, results_bytes);
    });
    // SAFETY: the part through the title's view, touched as atomics only
    // (each dword or byte at one size only).
    let (words, bytes) = unsafe {
        (
            std::slice::from_raw_parts(host.title_part().cast::<AtomicU32>(), dwords as usize),
            std::slice::from_raw_parts(host.title_part().cast::<AtomicU8>(), dwords as usize * 4),
        )
    };
    let mut pass_dwords: Vec<(u32, u32)> = Vec::new();
    let (mut beside, mut own_lines, mut partial_bytes) = (Vec::new(), Vec::new(), Vec::new());
    let mut per_landing = [0u64; 3];
    for d in 0..dwords {
        match mask(RACE, d) {
            u32::MAX => {
                pass_dwords.push((d, key(d)));
                per_landing[0] += 1;
            }
            0 if (d >> 4) & 3 == 3 => own_lines.push(d),
            0 => beside.push(d),
            m => {
                partial_bytes.extend((0..4).map(|b| d * 4 + b));
                per_landing[if m == 0x0000_FFFF || m == 0xFFFF_0000 { 1 } else { 2 }] += 1;
            }
        }
    }
    let stop = AtomicBool::new(false);
    struct Stop<'a>(&'a AtomicBool);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Relaxed);
        }
    }
    let mut out = Raced { landings, expected: per_landing.map(|n| n * u64::from(landings)), ..Default::default() };
    let began = Instant::now();
    let cpu = std::thread::scope(|scope| {
        let threads = [
            scope.spawn(|| store_dwords(words, &beside, &stop)),
            scope.spawn(|| store_dwords(words, &own_lines, &stop)),
            scope.spawn(|| store_bytes(bytes, &partial_bytes, &stop)),
        ];
        let ending = Stop(&stop);
        // (The writers under way first.)
        std::thread::sleep(Duration::from_millis(20));
        let (lists, fenced) = way.lists();
        for landing in 1..=landings {
            // SAFETY: our lists; live buffers; `args` decays to common after each run.
            rig.run_lists(lists, fenced, |i, list| unsafe {
                if i == 0 {
                    gate.record_fill(list, card_at, dwords, RACE, landing);
                    list.ResourceBarrier(&[transition(&card_side, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)]);
                }
                way.record(i, list, &args, RACE_PIECES, host.gpu(), Some(&stamps.heap));
                if i + 1 == lists {
                    stamps.resolve(list);
                }
            });
            out.pass_ms += stamps.ms();
            let want = splat(landing);
            out.missing += pass_dwords.iter().filter(|&&(d, k)| words[d as usize].load(Relaxed) ^ k != want).count() as u64;
        }
        out.secs = began.elapsed().as_secs_f64();
        drop(ending);
        threads.map(|t| t.join().unwrap())
    });
    for (k, (stores, undone)) in cpu.into_iter().enumerate() {
        out.stores[k] = stores;
        out.undone[k] = undone;
    }
    // SAFETY: our list; live buffers.
    rig.run(|list| unsafe { list.CopyBufferRegion(&results_back, 0, &gate.results, 0, results_bytes) });
    for k in 0..RACE_PIECES as usize {
        // SAFETY: inside the mapping; the copy has run.
        let r = unsafe { std::ptr::read_volatile(results_at.add(k * 16).cast::<[u32; 4]>()) };
        for c in 0..3 {
            out.counted[c] += u64::from(r[c]);
        }
    }
    out
}

/// TEST 1, the race gate: 3 runs of at least 2,000 landings each of the
/// store pass into title memory opened in place, CPU threads storing all the
/// while into the dwords beside it (same 64-byte lines, other lines of the
/// same pages) and into the bytes of the dwords it leaves. Passes only with
/// 0 CPU stores undone and 0 pass dwords missing in all three.
#[test]
#[ignore = "the card gate: run it by name with --ignored --nocapture"]
fn card_race_plain_stores_into_title_memory_undo_no_cpu_store() {
    let landings: u32 = std::env::var("VICTORY_GATE_LANDINGS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(5_000);
    assert!(landings >= 2_000, "the gate wants at least 2,000 landings a run");
    let mut rig = Rig::on_card().expect("a card");
    eprintln!("card: {}; {}", rig.name, game_running());
    let gate = Gate::new(&rig.device, RACE_PIECES);
    eprintln!(
        "race layout: {RACE_PIECES} pieces of 64 KiB (1 MiB) of a 2 MiB part at 2 MiB of a 4 MiB committed section, heap on our view, CPU through the title's view; \
         per 64 dwords: 32 stored by the pass, 24 the CPU's (8 beside the pass's in its lines, 16 in a line of their own), 8 changed in part (4 half, 4 lone) whose bytes the CPU stores"
    );
    eprintln!(
        "| run | landings | CPU stores: beside / own lines / partial-dword bytes | CPU stores undone: beside / own lines / partial-dword bytes | shader dwords missing | counted whole / half / lone (expected) | wall s | pass GPU ms total (share of wall) |"
    );
    let mut runs = Vec::new();
    for run in 1..=3 {
        let r = race_once(&mut rig, &gate, landings);
        eprintln!(
            "| {run} | {} | {} / {} / {} (all {}) | {} / {} / {} | {} | {} / {} / {} ({} / {} / {}) | {:.1} | {:.1} ({:.2} %) |",
            r.landings,
            r.stores[0],
            r.stores[1],
            r.stores[2],
            r.stores.iter().sum::<u64>(),
            r.undone[0],
            r.undone[1],
            r.undone[2],
            r.missing,
            r.counted[0],
            r.counted[1],
            r.counted[2],
            r.expected[0],
            r.expected[1],
            r.expected[2],
            r.secs,
            r.pass_ms,
            100.0 * r.pass_ms / (r.secs * 1e3),
        );
        runs.push(r);
    }
    eprintln!("after: {}", game_running());
    for (i, r) in runs.iter().enumerate() {
        assert_eq!(r.counted, r.expected, "run {}: the store variant counts as the layout makes it", i + 1);
    }
    let undone: u64 = runs.iter().flat_map(|r| r.undone).sum();
    let missing: u64 = runs.iter().map(|r| r.missing).sum();
    assert!(runs.iter().all(|r| r.stores.iter().all(|&s| s > 0)), "every CPU writer stored");
    assert_eq!((undone, missing), (0, 0), "CPU stores undone, shader dwords missing over 3 runs");
}

/// No card: the store variant is the count pass with the store (FXC takes
/// it), and the race's layout is what the table says, per 64 dwords.
#[test]
fn the_store_variant_compiles_and_the_race_layout_is_as_said() {
    let source = store_pass();
    assert!(source.contains("if (k == 0u) title.Store(title_lo + d * 4u, c);"));
    assert!(!source.contains("title.Load"), "nothing reads title memory");
    crate::host::compile(&source, s!("main"), s!("cs_5_1")).expect("FXC takes the store variant");
    crate::host::compile(FILL, s!("main"), s!("cs_5_1")).expect("FXC takes the fill");
    let masks: Vec<u32> = (0..64).map(|d| mask(RACE, d)).collect();
    let count = |f: &dyn Fn(u32, u32) -> bool| (0..64u32).filter(|&d| f(d, masks[d as usize])).count();
    assert_eq!(count(&|_, m| m == u32::MAX), 32, "the pass's");
    assert_eq!(count(&|d, m| m == 0 && (d >> 4) & 3 != 3), 8, "the CPU's beside the pass's");
    assert_eq!(count(&|d, m| m == 0 && (d >> 4) & 3 == 3), 16, "the CPU's in a line of their own");
    assert_eq!(count(&|_, m| m == 0x0000_FFFF || m == 0xFFFF_0000), 4, "half");
    assert_eq!(count(&|_, m| m == 0x0000_FF00 || m == 0x00FF_00FF), 4, "lone");
    // From one landing to the next exactly the mask's bytes change.
    let changed = |x: u32| (0..4).fold(0u32, |m, i| if x >> (8 * i) & 0xFF != 0 { m | 0xFF << (8 * i) } else { m });
    for kind in [RACE, DENSE, SPARSE, HALF_LINES, ALTERNATE, LINE | 0x0F0F, LINE | 0xFFFB, LINE | 0x5555] {
        for landing in [0u32, 7, 255, 256] {
            for d in 0..64 {
                assert_eq!(changed(value(kind, landing, d) ^ value(kind, landing + 1, d)), mask(kind, d), "kind {kind}, landing {landing}, dword {d}");
            }
        }
    }
}

pub(super) fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 }
}

/// TEST 2, the bus: the store pass over 64 KiB, 1 MiB, 8 MiB and 64 MiB of
/// card side, every dword changed (dense), 1 in 16 (sparse), or as the race
/// lays them out (with no CPU thread: what the race's pass time owes to the
/// layout and not to the CPU's stores), and two that tell a gap inside a
/// 32-byte run from a part-written line (the first 32 bytes of each line;
/// every other dword), storing into the card's memory, into
/// title memory opened in place, and reading the card side from title memory
/// opened in place (storing into the card's memory). Per case 2 landings to
/// warm up, then 20: the time from the submit to the fence (median), and the
/// pass's GPU time by timestamps. With `VICTORY_CARD_BUS_PATTERNS=1` the store
/// patterns after it ([`bus_patterns`]).
#[test]
#[ignore = "the card gate: run it by name with --ignored --nocapture"]
fn card_bus_speed_of_the_store_pass_card_and_title_memory() {
    const MOST: u32 = 1024;
    const LANDINGS: usize = 20;
    const WARM: usize = 2;
    let mut rig = Rig::on_card().expect("a card");
    eprintln!("card: {}; {}", rig.name, game_running());
    let bytes = u64::from(MOST) * PIECE;
    let gate = Gate::new(&rig.device, MOST);
    let source = card(&rig.device, bytes);
    let twin = card(&rig.device, bytes);
    let out_card = card(&rig.device, bytes);
    let zeros = card(&rig.device, bytes);
    let out_host = HostMem::new(&rig.device, bytes as usize, 0, bytes as usize);
    let in_host = HostMem::new(&rig.device, bytes as usize, 0, bytes as usize);
    let (back, back_at) = shared(&rig.device, bytes);
    // SAFETY: live buffers.
    let (source_at, twin_at, out_card_at) = unsafe { (source.GetGPUVirtualAddress(), twin.GetGPUVirtualAddress(), out_card.GetGPUVirtualAddress()) };
    let args_card = records(&mut rig, source_at, twin_at, MOST);
    let args_host = records(&mut rig, in_host.gpu(), twin_at, MOST);
    let stamps = Stamps::new(&rig);
    // (case, the card side's address, its records, where it stores, into title memory)
    let cases: [(&str, u64, &ID3D12Resource, u64, bool); 3] = [
        ("store -> card memory", source_at, &args_card, out_card_at, false),
        ("store -> title memory (heap on host memory)", source_at, &args_card, out_host.gpu(), true),
        ("read card side from title memory (heap on host memory), store -> card memory", in_host.gpu(), &args_host, out_card_at, false),
    ];
    eprintln!(
        "| case | dwords looked at | changed | stored MB | ms per landing, submit to fence (median of {LANDINGS}; min-max) | pass GPU ms (timestamps, median) | GB/s stored, by submit-to-fence | GB/s stored, by GPU time | GB/s read from host memory, by GPU time | stores right |"
    );
    let mut landing = 0u32;
    for size in [64u64 << 10, 1 << 20, 8 << 20, 64 << 20] {
        let pieces = (size / PIECE) as u32;
        let dwords = pieces * PIECE_DWORDS;
        for kind in [DENSE, SPARSE, RACE, HALF_LINES, ALTERNATE] {
            for &(name, from_at, args, out_at, out_in_host) in &cases {
                // The stores' place cleared, the twin at the landing before.
                if out_in_host {
                    // SAFETY: inside the title's view of the section.
                    unsafe { std::ptr::write_bytes(out_host.title_part(), 0, size as usize) };
                }
                // SAFETY: our list; live buffers.
                rig.run(|list| unsafe {
                    gate.record_fill(list, twin_at, dwords, kind, landing);
                    if !out_in_host {
                        list.CopyBufferRegion(&out_card, 0, &zeros, 0, size);
                    }
                });
                let (mut walls, mut gpus) = (Vec::new(), Vec::new());
                for i in 0..WARM + LANDINGS {
                    landing += 1;
                    // SAFETY: as above.
                    rig.run(|list| unsafe { gate.record_fill(list, from_at, dwords, kind, landing) });
                    // SAFETY: as above.
                    let wall = rig.run_timed(|list| unsafe {
                        gate.record_pass(list, args, pieces, out_at, Some(&stamps.heap));
                        stamps.resolve(list);
                    });
                    if i >= WARM {
                        walls.push(wall);
                        gpus.push(stamps.ms());
                    }
                }
                // What the last landing stored.
                let stored_at = if out_in_host {
                    out_host.title_part().cast_const()
                } else {
                    // SAFETY: as above.
                    rig.run(|list| unsafe { list.CopyBufferRegion(&back, 0, &out_card, 0, size) });
                    back_at.cast_const()
                };
                // SAFETY: `size` bytes of a mapping; the card is idle.
                let got = unsafe { std::slice::from_raw_parts(stored_at.cast::<u32>(), dwords as usize) };
                let whole: Vec<u32> = (0..dwords).filter(|&d| mask(kind, d) == u32::MAX).collect();
                let right = whole.iter().all(|&d| got[d as usize] == value(kind, landing, d));
                let stored = whole.len() as u64 * 4;
                let (lo, hi) = (walls.iter().copied().fold(f64::MAX, f64::min), walls.iter().copied().fold(0.0, f64::max));
                let (wall, gpu) = (median(walls), median(gpus));
                let gbs = |b: u64, ms: f64| b as f64 / (ms * 1e-3) / 1e9;
                let read = if from_at == in_host.gpu() { format!("{:.1}", gbs(size, gpu)) } else { "-".to_owned() };
                eprintln!(
                    "| {name} | {} | {} | {:.3} | {wall:.3} ({lo:.3}-{hi:.3}) | {gpu:.3} | {:.1} | {:.1} | {read} | {right} |",
                    if size < 1 << 20 { format!("{} KiB", size >> 10) } else { format!("{} MiB", size >> 20) },
                    match kind {
                        DENSE => "every dword",
                        SPARSE => "1 dword in 16",
                        HALF_LINES => "first 32 B of each 64 B line",
                        ALTERNATE => "every other dword",
                        _ => "race layout (1/2 whole, 1/8 in part; no CPU threads)",
                    },
                    stored as f64 / 1e6,
                    gbs(stored, wall),
                    gbs(stored, gpu),
                );
                assert!(right, "{name}: the pass stored what it should");
            }
        }
    }
    if patterns_asked(std::env::var("VICTORY_CARD_BUS_PATTERNS").ok().as_deref()) {
        bus_patterns(&mut rig);
    }
    eprintln!("after: {}", game_running());
}

/// `VICTORY_CARD_BUS_PATTERNS`: whether `card_bus` goes on to the store
/// patterns ([`bus_patterns`]); off unless `1`.
fn patterns_asked(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// The store patterns, and the runs of stored dwords each 64-byte line has.
/// Two series change the runs and little else: runs of one dword, four dwords
/// apart (1, 2, 3 and 4 runs; `ALTERNATE`'s 8 are two apart), and 8 dwords
/// stored a line in 1, 2, 3, 4 and 8 runs (`HALF_LINES`, `0x0F0F`, `0x0737`,
/// `0x3333`, `ALTERNATE`). `0xFFFB` is a whole line but for a hole of one dword.
const PATTERNS: [(u32, u32); 10] = [
    (SPARSE, 1),
    (HALF_LINES, 1),
    (LINE | 0x0011, 2), // dwords 0, 4
    (LINE | 0x0F0F, 2), // 0-3, 8-11
    (LINE | 0xFFFB, 2), // 0-1, 3-15
    (LINE | 0x0111, 3), // 0, 4, 8
    (LINE | 0x0737, 3), // 0-2, 4-5, 8-10
    (LINE | 0x1111, 4), // 0, 4, 8, 12
    (LINE | 0x3333, 4), // 0-1, 4-5, 8-9, 12-13
    (ALTERNATE, 8),
];

/// How the patterns are stored: the gate's pass; the line's first thread, in
/// address order; a dispatch a run, dispatch `j` storing the `j`-th run of
/// each line, a UAV barrier between (`gap.rs`'s A, C1 and B1). None stores a
/// dword the pass does not own.
const PATTERN_WAYS: [Way; 3] = [Way::OnePass, Way::LineThread, Way::Split];

/// The byte the stores' place is cleared to: not 0, a stray store of which
/// would not show (group memory no thread wrote reads as 0 at times).
const CLEARED: u8 = 0xA5;

/// The store patterns ([`PATTERNS`], each by every one of [`PATTERN_WAYS`])
/// over 8 MiB and 64 MiB of card side, into title memory opened in place and
/// into the card's memory (what the passes cost with no bus): 2 landings to
/// warm up, then 20, and the pass's GPU time in ns a 64-byte line. After each
/// row every dword the pass owns is checked to hold the last landing's value,
/// and every other one to hold what it was cleared to ([`CLEARED`]). The ns a
/// line again at the end, a pattern a row.
fn bus_patterns(rig: &mut Rig) {
    const MOST: u32 = 1024;
    const LANDINGS: usize = 20;
    const WARM: usize = 2;
    let bytes = u64::from(MOST) * PIECE;
    let gate = Gate::new(&rig.device, MOST);
    let variants = Variants::new(&rig.device);
    let source = card(&rig.device, bytes);
    let twin = card(&rig.device, bytes);
    let out_card = card(&rig.device, bytes);
    let out_host = HostMem::new(&rig.device, bytes as usize, 0, bytes as usize);
    let (back, back_at) = shared(&rig.device, bytes);
    // SAFETY: live buffers.
    let (source_at, twin_at, out_card_at, results_at) =
        unsafe { (source.GetGPUVirtualAddress(), twin.GetGPUVirtualAddress(), out_card.GetGPUVirtualAddress(), gate.results.GetGPUVirtualAddress()) };
    let args = records(rig, source_at, twin_at, MOST);
    let stamps = Stamps::new(rig);
    let places = [("title memory", out_host.gpu(), true), ("card memory", out_card_at, false)];
    eprintln!("\nstore patterns (VICTORY_CARD_BUS_PATTERNS=1):");
    eprintln!(
        "| store into | way | runs a line | pattern (owned dwords of each 64 B line) | size | dispatches | pass GPU ms (timestamps, median of {LANDINGS}; min-max) | ns per line | submit to fence ms (median) | owned dwords right | other dwords untouched |"
    );
    let (mut landing, mut table, mut wrong) = (0u32, Vec::new(), Vec::new());
    for size in [8u64 << 20, 64 << 20] {
        let pieces = (size / PIECE) as u32;
        let dwords = pieces * PIECE_DWORDS;
        for (kind, runs) in PATTERNS {
            let mut ns = [[0f64; PATTERN_WAYS.len()]; 2];
            for (w, way) in PATTERN_WAYS.into_iter().enumerate() {
                let plan = (way != Way::OnePass).then(|| Plan::new(&variants, results_at, way, kind));
                let store: &dyn Landing = match &plan {
                    Some(plan) => plan,
                    None => &gate,
                };
                assert_eq!(store.lists(), (1, false), "{way:?} is one list");
                // (The places in turn: card rows alone are so short the card
                // lowers its clocks between them.)
                for (p, (place, out_at, in_title)) in places.into_iter().enumerate() {
                    // The stores' place cleared, the twin at the landing before.
                    let clear_at = if in_title { out_host.title_part() } else { back_at };
                    // SAFETY: inside the title's view of the section, or the mapping.
                    unsafe { std::ptr::write_bytes(clear_at, CLEARED, size as usize) };
                    // SAFETY: our list; live buffers.
                    rig.run(|list| unsafe {
                        gate.record_fill(list, twin_at, dwords, kind, landing);
                        if !in_title {
                            list.CopyBufferRegion(&out_card, 0, &back, 0, size);
                        }
                    });
                    let (mut walls, mut gpus) = (Vec::new(), Vec::new());
                    for i in 0..WARM + LANDINGS {
                        landing += 1;
                        // SAFETY: as above.
                        rig.run(|list| unsafe { gate.record_fill(list, source_at, dwords, kind, landing) });
                        // SAFETY: as above; `args` decays to common after each run.
                        let wall = rig.run_timed(|list| unsafe {
                            store.record(0, list, &args, pieces, out_at, Some(&stamps.heap));
                            stamps.resolve(list);
                        });
                        if i >= WARM {
                            walls.push(wall);
                            gpus.push(stamps.ms());
                        }
                    }
                    // What the last landing left.
                    let left_at = if in_title {
                        out_host.title_part().cast_const()
                    } else {
                        // SAFETY: as above.
                        rig.run(|list| unsafe { list.CopyBufferRegion(&back, 0, &out_card, 0, size) });
                        back_at.cast_const()
                    };
                    // SAFETY: `size` bytes of a mapping; the card is idle.
                    let left = unsafe { std::slice::from_raw_parts(left_at.cast::<u32>(), dwords as usize) };
                    let (mut right, mut untouched) = (true, true);
                    for (d, &got) in (0..dwords).zip(left) {
                        if mask(kind, d) == u32::MAX {
                            right &= got == value(kind, landing, d);
                        } else {
                            untouched &= got == u32::from_ne_bytes([CLEARED; 4]);
                        }
                    }
                    let (lo, hi) = (gpus.iter().copied().fold(f64::MAX, f64::min), gpus.iter().copied().fold(0.0, f64::max));
                    let (wall, gpu) = (median(walls), median(gpus));
                    ns[p][w] = gpu * 1e6 / (size as f64 / 64.0);
                    eprintln!(
                        "| {place} | {} | {runs} | {} | {} | {} | {gpu:.3} ({lo:.3}-{hi:.3}) | {:.2} | {wall:.3} | {right} | {untouched} |",
                        way.label(),
                        pattern(kind),
                        size_name(size),
                        if way == Way::Split { runs } else { 1 },
                        ns[p][w],
                    );
                    if !right || !untouched {
                        wrong.push(format!("{place} / {} / {} / {}", way.label(), pattern(kind), size_name(size)));
                    }
                }
            }
            table.push((size, kind, runs, ns));
        }
    }
    eprintln!(
        "\nns per line:\n| store into | size | runs a line | pattern (owned dwords of each 64 B line) | {} |",
        PATTERN_WAYS.map(Way::label).join(" | ")
    );
    for (p, (place, ..)) in places.into_iter().enumerate() {
        for &(size, kind, runs, ns) in &table {
            eprintln!("| {place} | {} | {runs} | {} | {} |", size_name(size), pattern(kind), ns[p].map(|ns| format!("{ns:.2}")).join(" | "));
        }
    }
    assert!(wrong.is_empty(), "rows that stored wrong or touched other dwords: {wrong:?}");
}

/// No card: the store patterns are off unless asked for, the passes that
/// store them compile (FXC cs_5_1) and read no title memory, and every
/// pattern has the runs said.
#[test]
fn the_bus_patterns_are_off_by_default_and_their_passes_compile() {
    assert!(!patterns_asked(None), "off when unset");
    for off in ["", "0", "2", "on", "true"] {
        assert!(!patterns_asked(Some(off)), "off at {off:?}");
    }
    assert!(patterns_asked(Some("1")) && patterns_asked(Some(" 1 ")));
    for way in PATTERN_WAYS {
        let source = if way == Way::OnePass { store_pass() } else { variant_pass(way.mode()) };
        assert!(!source.contains("title.Load"), "{way:?}: nothing reads title memory");
        assert_eq!(source.matches("title.").count(), 1, "{way:?}: one store into title memory");
        crate::host::compile(&source, s!("main"), s!("cs_5_1")).unwrap_or_else(|e| panic!("FXC takes {way:?}: {e}"));
    }
    for (kind, runs) in PATTERNS {
        assert_eq!(runs_of(kind), runs, "{}", pattern(kind));
        // As the split's shader counts them: owned dwords with none owned before.
        let line = (0..16).fold(0u32, |m, i| if mask(kind, i) == u32::MAX { m | 1 << i } else { m });
        assert_eq!((line & !(line << 1)).count_ones(), runs, "{}", pattern(kind));
        // Every line alike; a dword is owned whole or never changes.
        for d in 0..64 {
            assert_eq!(mask(kind, d), if line >> (d % 16) & 1 != 0 { u32::MAX } else { 0 }, "{} dword {d}", pattern(kind));
        }
    }
    for runs in [1, 2, 3, 4, 8] {
        assert!(PATTERNS.iter().any(|p| p.1 == runs), "{runs} runs a line");
    }
}
