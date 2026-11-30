//! What flight N's shaders left in copies in the card's memory, captured at
//! N's end in queue order (`VICTORY_FLIGHT_CAPTURE`, MAX-FENCE-1 s3,
//! MAX-FLIGHT-1).
//!
//! With [`relay_copy`] a landing's fetch runs on the copy queue once N's
//! fence is crossed, beside N+1, N+2 ... on the drawing queue. It reads the
//! card side as it is at that moment, which later sends of title bytes and
//! later flights' shaders keep changing, and `Shadow::card_merge_relay`
//! takes every byte that differs from the CPU's side for N's shaders'. The
//! console has no such read: work on another engine is ordered only by a
//! fence, and nothing versions memory for an older list.
//!
//! With the switch, the compare that runs after N's lists, in N's own place
//! on the drawing queue, also copies each piece it flags, of the copies in
//! the class ([`Shadow::capture_wanted`]), into a slot of a buffer of ours
//! in the card's memory (the arena): the piece as N left it. The copy-queue
//! fetch reads the slot instead of the live card side, and the merge takes
//! the bytes with the sends N ran behind (its plan's `sent_as`). A plan's
//! slots are its own from its recording until its landing has merged
//! (`Host::card_done`): the landing waited for the fetch, the fetch for N's
//! fence. No slot left (the arena full, or more pieces flagged than the
//! plan was given): the piece comes the old way, counted.

use std::collections::HashMap;
use std::sync::atomic::AtomicU64;

use super::*;

/// The switch in effect (`VICTORY_FLIGHT_CAPTURE`, live; 0: as before) and
/// what it needs: the relay, with fetches on the copy queue.
pub(super) fn on() -> bool {
    crate::perf::FLIGHT_CAPTURE.on() && relay() && relay_copy()
}

/// Bytes ahead of the slots: one counter per plan in the air.
pub(super) const HEADER: u64 = 64 << 10;
/// Counters in [`HEADER`].
pub(super) const COUNTERS: u32 = (HEADER / 4) as u32;
/// A slot: a piece as the compare hashes it (64 KiB, widened to 16 bytes at
/// both ends, so up to 32 bytes more), rounded up.
pub(super) const SLOT: u64 = (64 << 10) + 256;

/// The arena's bytes: `VICTORY_FLIGHT_CAPTURE_MB` (64 unset, 1 to 256) of
/// slots, and the header.
pub(super) fn arena_bytes() -> u64 {
    static MB: OnceLock<u64> = OnceLock::new();
    let mb = *MB.get_or_init(|| {
        std::env::var("VICTORY_FLIGHT_CAPTURE_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(64).clamp(1, 256)
    });
    HEADER + (mb << 20) / SLOT * SLOT
}

/// The slots an arena of `bytes` holds.
pub(super) fn slots_in(bytes: u64) -> u32 {
    (bytes.saturating_sub(HEADER) / SLOT) as u32
}

/// Where the bytes of a piece's offset `lo` lie in the arena, the piece
/// being in `slot` from its hashed start `from` on.
pub(super) fn offset(slot: u32, from: usize, lo: usize) -> u64 {
    HEADER + u64::from(slot) * SLOT + (lo - from) as u64
}

/// A plan's part of the arena.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Taken {
    pub(super) id: u64,
    /// Its counter in the header.
    pub(super) counter: u32,
    /// Its first slot, and how many.
    pub(super) base: u32,
    pub(super) cap: u32,
}

/// Which slots and counters are whose.
pub(super) struct Arena {
    slots: u32,
    /// In use, by first slot: (first, how many, plan).
    live: Vec<(u32, u32, u64)>,
    /// Counters free, and whose the others are.
    free: Vec<u32>,
    owner: Vec<(u64, u32)>,
    next: u64,
    peak: u32,
}

impl Arena {
    pub(super) fn new(slots: u32, counters: u32) -> Arena {
        Arena { slots, live: Vec::new(), free: (0..counters).rev().collect(), owner: Vec::new(), next: 1, peak: 0 }
    }

    /// Room for `want` pieces: the first gap that holds them all, else the
    /// largest gap. `None`: no slot or no counter free.
    pub(super) fn reserve(&mut self, want: u32) -> Option<Taken> {
        if want == 0 || self.free.is_empty() {
            return None;
        }
        let mut fit: Option<(u32, u32)> = None;
        let mut largest = (0u32, 0u32);
        let mut at = 0u32;
        let ends = self.live.iter().map(|&(base, len, _)| (base, base + len)).chain(std::iter::once((self.slots, self.slots)));
        for (base, end) in ends {
            let gap = base.saturating_sub(at);
            if gap >= want && fit.is_none() {
                fit = Some((at, gap));
            }
            if gap > largest.1 {
                largest = (at, gap);
            }
            at = at.max(end);
        }
        let (base, gap) = fit.unwrap_or(largest);
        if gap == 0 {
            return None;
        }
        let cap = gap.min(want);
        let counter = self.free.pop()?;
        let id = self.next;
        self.next += 1;
        let i = self.live.partition_point(|l| l.0 < base);
        self.live.insert(i, (base, cap, id));
        self.owner.push((id, counter));
        self.peak = self.peak.max(self.used());
        Some(Taken { id, counter, base, cap })
    }

    /// The plan's compare took `used` of its slots (it has run): the rest is
    /// free for later plans.
    pub(super) fn shrink(&mut self, id: u64, used: u32) {
        if let Some(l) = self.live.iter_mut().find(|l| l.2 == id) {
            l.1 = l.1.min(used);
        }
    }

    /// The plan's landing has merged: its slots and counter are free.
    pub(super) fn release(&mut self, id: u64) {
        self.live.retain(|l| l.2 != id);
        if let Some(i) = self.owner.iter().position(|o| o.0 == id) {
            let (_, counter) = self.owner.swap_remove(i);
            self.free.push(counter);
        }
    }

    /// Slots in use now.
    pub(super) fn used(&self) -> u32 {
        self.live.iter().map(|l| l.1).sum()
    }

    /// The most slots in use since the last call.
    pub(super) fn take_peak(&mut self) -> u32 {
        let used = self.used();
        std::mem::replace(&mut self.peak, used)
    }

    pub(super) fn slots(&self) -> u32 {
        self.slots
    }
}

/// What a plan's compare said of a piece it compared or fetched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Seen {
    /// Flagged and captured, in this slot.
    Captured(u32),
    /// Flagged (or not compared), not captured: its end is on the card only.
    Changed,
    /// Compared and not flagged: as the plan before left it, sends between
    /// them aside.
    Same,
}

/// For a landing, of each piece: the capture to fetch it from, and the
/// sends it was taken behind. Fed the plans oldest first: the newest
/// capture of a piece stands; a later plan that changed the piece without
/// a capture leaves none (only the card holds that end); a later plan that
/// found it the same keeps the older capture, whose bytes differ from the
/// later end only by title bytes sent in between, which the merge leaves
/// out by the older plan's `sent_as`.
#[derive(Default)]
pub(super) struct Sources(HashMap<torn::Piece, (u32, u64)>);

impl Sources {
    pub(super) fn see(&mut self, piece: torn::Piece, sent_as: u64, seen: Seen) {
        match seen {
            Seen::Captured(slot) => {
                self.0.insert(piece, (slot, sent_as));
            }
            Seen::Changed => {
                self.0.remove(&piece);
            }
            Seen::Same => {}
        }
    }

    /// The slot of the piece, and the sends it ran behind.
    pub(super) fn of(&self, piece: torn::Piece) -> Option<(u32, u64)> {
        if self.0.is_empty() { None } else { self.0.get(&piece).copied() }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Of each part fetched (`(copy, lo, hi)`, in order): where it comes from,
/// the arena's offset or the live side (`None`), and the sends it is
/// merged behind (`behind` for the live side). The order is the parts'.
pub(super) fn sourced(
    parts: impl Iterator<Item = (u64, u32, usize, usize)>,
    sources: &Sources,
    behind: u64,
) -> Vec<(Option<u64>, u64)> {
    parts
        .map(|(copy, piece, from, lo)| match sources.of((copy, piece)) {
            Some((slot, sent_as)) => (Some(offset(slot, from, lo)), sent_as),
            None => (None, behind),
        })
        .collect()
}

/// What the switch has besides the compare's own: its pipelines, a result
/// dword per compared piece (slot + 1, 0 none; PC memory, mapped, as the
/// compare's), the arena in the card's memory and who holds what of it.
pub(super) struct Gear {
    pub(super) pipeline: CardPipeline,
    pub(super) captured: (ID3D12Resource, usize, u64),
    pub(super) arena: ID3D12Resource,
    pub(super) alloc: Arena,
}

// SAFETY: as `CardWork`, which holds it.
unsafe impl Send for Gear {}

/// Since the last frame line: plans that captured, pieces captured and
/// their bytes, pieces of the class flagged with no slot (the arena full or
/// the plan's room taken), pieces of the class fetched from the live side,
/// plans of the class given no room.
pub(super) static STATS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
pub(super) const PLANS: usize = 0;
pub(super) const PIECES: usize = 1;
pub(super) const BYTES: usize = 2;
pub(super) const OVERFLOW: usize = 3;
pub(super) const LIVE: usize = 4;
pub(super) const NO_ROOM: usize = 5;

/// The frame line's part (with the arena's peak and size).
pub(super) fn log(frames: f64) {
    let peak_slots;
    let slots;
    {
        let mut work = CARD_WORK.lock().unwrap_or_else(|e| e.into_inner());
        let Some(gear) = work.as_mut().and_then(|w| w.capture.as_mut()) else {
            for s in &STATS {
                s.store(0, Ordering::Relaxed);
            }
            return;
        };
        peak_slots = gear.alloc.take_peak();
        slots = gear.alloc.slots();
    }
    let t: Vec<f64> = STATS.iter().map(|s| s.swap(0, Ordering::Relaxed) as f64 / frames).collect();
    let suspects = torn::STATS[1].load(Ordering::Relaxed) as f64 / frames;
    tracing::info!(
        "flight capture per frame (VICTORY_FLIGHT_CAPTURE={}): plans {:.1}, pieces {:.1} ({:.2} MB), overflow {:.2}, \
         live-fetched-in-class {:.2}, plans given no room {:.2}, FETCH_CHECK suspects {:.2}; arena peak {:.1} of {:.0} MB",
        crate::perf::FLIGHT_CAPTURE.now_text(),
        t[PLANS],
        t[PIECES],
        t[BYTES] / (1 << 20) as f64,
        t[OVERFLOW],
        t[LIVE],
        t[NO_ROOM],
        suspects,
        (u64::from(peak_slots) * SLOT) as f64 / (1 << 20) as f64,
        (u64::from(slots) * SLOT) as f64 / (1 << 20) as f64,
    );
}

/// The compare ([`CARD_COMPARE`], not batched) that also captures, for
/// ranges of copies in the class. Root: 9 constants, the card side, its
/// hashes, the compare's results, the capture's results, the arena.
/// `compare` 1 or 2 as the compare's; 3: the plan's counter is cleared
/// (one group, before the barrier ahead of the passes). A piece flagged
/// takes the next of the plan's slots (`base` on, `cap` of them) and all
/// the group's threads copy its hashed bytes there; its capture dword gets
/// slot + 1, or 0 (not flagged, or no slot left). The hash and the flag are
/// the compare's, made the same way (`torn::hash`, WIDE `torn::hash_wide`).
pub(crate) const CARD_COMPARE_CAPTURE: &str = r#"
#define RS "RootConstants(num32BitConstants=9, b0), SRV(t0), UAV(u0), UAV(u1), UAV(u2), UAV(u3)"
#define HEADER 65536u
#define SLOT 65792u
cbuffer Span : register(b0) {
    uint first;    // the first piece
    uint skew;     // where the copy starts in its piece 0
    uint size;     // the bytes hashed of the copy's buffer
    uint pieces;
    uint out_at;   // the first piece's dword in `differs` and `captured`, in bytes
    uint compare;  // 1: compared; 2: compared and stored; 3: the counter cleared
    uint counter;  // the plan's counter in the arena's header
    uint base;     // the plan's first slot
    uint cap;      // and how many it has
};
ByteAddressBuffer now : register(t0);
RWByteAddressBuffer hashes : register(u0);
RWByteAddressBuffer differs : register(u1);
RWByteAddressBuffer captured : register(u2);
RWByteAddressBuffer arena : register(u3);
groupshared uint4 parts[64];
groupshared uint slot_of;
uint4 mix4(uint4 h, uint4 v) {
    h = (h ^ v) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
    return h.yzwx ^ (h >> 15);
}
// On thread 0, the piece's hash made: the compare's results, and a slot.
void finish(uint piece, uint slot_at, uint4 h) {
    uint folded = h.x ^ (h.y * 3u) ^ (h.z * 5u) ^ (h.w * 7u);
    bool differ = any(h != hashes.Load4(piece * 16u));
    differs.Store(slot_at, (folded << 1u) | (differ ? 1u : 0u));
    if (compare == 2u) hashes.Store4(piece * 16u, h);
    uint slot = 0u;
    if (differ) {
        uint index;
        arena.InterlockedAdd(counter * 4u, 1u, index);
        if (index < cap) slot = base + index + 1u;
    }
    captured.Store(slot_at, slot);
    slot_of = slot;
}
// Every thread: the piece's hashed bytes into its slot.
void keep(uint lo, uint hi, uint thread, uint threads) {
    uint slot = slot_of;
    if (slot == 0u) return;
    uint to = HEADER + (slot - 1u) * SLOT;
    [loop]
    for (uint at = lo + thread * 16u; at < hi; at += threads * 16u) {
        arena.Store4(to + (at - lo), now.Load4(at));
    }
}
#if !WIDE
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_GroupID, uint thread : SV_GroupIndex) {
    if (compare == 3u) {
        if (id.x == 0u && thread == 0u) arena.Store(counter * 4u, 0u);
        return;
    }
    uint piece = first + id.x;
    uint slot_at = out_at + id.x * 4u;
    uint lo = piece * 65536u;
    lo = lo > skew ? lo - skew : 0u;
    uint hi = min((piece + 1u) * 65536u - skew, size);
    lo = lo & ~15u;
    hi = (hi + 15u) & ~15u;
    uint4 h = uint4(0x9E3779B9u, 0x85EBCA6Bu, 0xC2B2AE35u, 0x27D4EB2Fu) + thread;
    uint at = lo + thread * 16u;
    [loop]
    for (; at + 7168u < hi; at += 8192u) {
        uint4 v0 = now.Load4(at + 0u);
        uint4 v1 = now.Load4(at + 1024u);
        uint4 v2 = now.Load4(at + 2048u);
        uint4 v3 = now.Load4(at + 3072u);
        uint4 v4 = now.Load4(at + 4096u);
        uint4 v5 = now.Load4(at + 5120u);
        uint4 v6 = now.Load4(at + 6144u);
        uint4 v7 = now.Load4(at + 7168u);
        h = mix4(h, v0);
        h = mix4(h, v1);
        h = mix4(h, v2);
        h = mix4(h, v3);
        h = mix4(h, v4);
        h = mix4(h, v5);
        h = mix4(h, v6);
        h = mix4(h, v7);
    }
    [loop]
    for (; at < hi; at += 1024u) {
        h = mix4(h, now.Load4(at));
    }
    parts[thread] = h;
    GroupMemoryBarrierWithGroupSync();
    if (thread == 0u) {
        h = parts[0];
        [loop]
        for (uint i = 1u; i < 64u; ++i) {
            h = mix4(h, parts[i]);
        }
        finish(piece, slot_at, h);
    }
    GroupMemoryBarrierWithGroupSync();
    keep(lo, hi, thread, 64u);
}
#else
groupshared uint4 quarters[256];
[RootSignature(RS)]
[numthreads(256, 1, 1)]
void main(uint3 id : SV_GroupID, uint t : SV_GroupIndex) {
    if (compare == 3u) {
        if (id.x == 0u && t == 0u) arena.Store(counter * 4u, 0u);
        return;
    }
    uint lane = t & 63u;
    uint q = t >> 6u;
    uint piece = first + id.x;
    uint slot_at = out_at + id.x * 4u;
    uint lo = piece * 65536u;
    lo = lo > skew ? lo - skew : 0u;
    uint hi = min((piece + 1u) * 65536u - skew, size);
    lo = lo & ~15u;
    hi = (hi + 15u) & ~15u;
    uint4 h = uint4(0x9E3779B9u, 0x85EBCA6Bu, 0xC2B2AE35u, 0x27D4EB2Fu) + t;
    [loop]
    for (uint s = q * 4u; s < q * 4u + 4u; s += 2u) {
        uint base4 = lo + s * 4096u + lane * 16u;
        if (base4 + 7168u < hi) {
            uint4 v0 = now.Load4(base4 + 0u);
            uint4 v1 = now.Load4(base4 + 1024u);
            uint4 v2 = now.Load4(base4 + 2048u);
            uint4 v3 = now.Load4(base4 + 3072u);
            uint4 v4 = now.Load4(base4 + 4096u);
            uint4 v5 = now.Load4(base4 + 5120u);
            uint4 v6 = now.Load4(base4 + 6144u);
            uint4 v7 = now.Load4(base4 + 7168u);
            h = mix4(h, v0);
            h = mix4(h, v1);
            h = mix4(h, v2);
            h = mix4(h, v3);
            h = mix4(h, v4);
            h = mix4(h, v5);
            h = mix4(h, v6);
            h = mix4(h, v7);
        } else {
            [loop]
            for (uint i = 0u; i < 8u; ++i) {
                uint one = base4 + i * 1024u;
                if (one >= hi) break;
                h = mix4(h, now.Load4(one));
            }
        }
    }
    quarters[t] = h;
    GroupMemoryBarrierWithGroupSync();
    if (t < 64u) {
        uint4 l = quarters[t];
        l = mix4(l, quarters[64u + t]);
        l = mix4(l, quarters[128u + t]);
        l = mix4(l, quarters[192u + t]);
        parts[t] = l;
    }
    GroupMemoryBarrierWithGroupSync();
    if (t == 0u) {
        h = parts[0];
        [loop]
        for (uint i = 1u; i < 64u; ++i) {
            h = mix4(h, parts[i]);
        }
        finish(piece, slot_at, h);
    }
    GroupMemoryBarrierWithGroupSync();
    keep(lo, hi, t, 256u);
}
#endif
"#;

impl Host {
    /// The switch's pipelines and buffers, made at its first use. `None`
    /// (said once): the switch does nothing.
    /// `results`: the bytes of the compare's results, which the capture's
    /// match dword for dword.
    pub(super) fn make_capture_gear(&self, results: u64) -> Option<Gear> {
        let made = (|| -> windows::core::Result<Gear> {
            let pipeline = self.make_capture_pipeline()?;
            let (captured, data) = self.shared_buffer(results).ok_or_else(windows::core::Error::empty)?;
            name(&captured, || "card compare, captured slots".into());
            let bytes = arena_bytes();
            let arena = self.uav_buffer(bytes).ok_or_else(windows::core::Error::empty)?;
            name(&arena, || "card copies at their flights' ends".into());
            Ok(Gear { pipeline, captured: (captured, data as usize, results), arena, alloc: Arena::new(slots_in(bytes), COUNTERS) })
        })();
        match made {
            Ok(gear) => {
                tracing::info!(
                    "flight capture (VICTORY_FLIGHT_CAPTURE): arena of {} slots ({} MB) in the card's memory",
                    gear.alloc.slots(),
                    arena_bytes() >> 20
                );
                Some(gear)
            }
            Err(e) => {
                tracing::warn!(error = %e, "no flight capture (VICTORY_FLIGHT_CAPTURE): its pipelines or buffers could not be made");
                None
            }
        }
    }

    /// [`CARD_COMPARE_CAPTURE`] built narrow and WIDE ([`compare_wide`]).
    fn make_capture_pipeline(&self) -> windows::core::Result<CardPipeline> {
        use windows::Win32::Graphics::Direct3D::D3D_SHADER_MACRO;
        use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
        use windows::Win32::Graphics::Direct3D::ID3DBlob;
        let compile = |wide: bool| -> windows::core::Result<ID3DBlob> {
            let defines = [
                D3D_SHADER_MACRO { Name: windows::core::s!("WIDE"), Definition: if wide { windows::core::s!("1") } else { windows::core::s!("0") } },
                D3D_SHADER_MACRO::default(),
            ];
            let mut code: Option<ID3DBlob> = None;
            // SAFETY: the source, names and defines live through the call;
            // the out pointer is ours.
            unsafe {
                D3DCompile(
                    CARD_COMPARE_CAPTURE.as_ptr().cast(),
                    CARD_COMPARE_CAPTURE.len(),
                    windows::core::s!("card compare and capture"),
                    Some(defines.as_ptr()),
                    None,
                    windows::core::s!("main"),
                    windows::core::s!("cs_5_1"),
                    0,
                    0,
                    &mut code,
                    None,
                )?;
            }
            code.ok_or_else(windows::core::Error::empty)
        };
        let (code, wide_code) = (compile(false)?, compile(true)?);
        // SAFETY: the blobs' own bytes; the root signature is in the shader.
        unsafe {
            let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
            let wide_bytes = std::slice::from_raw_parts(wide_code.GetBufferPointer().cast::<u8>(), wide_code.GetBufferSize());
            let root: ID3D12RootSignature = crate::pipeline::create_root_signature(&self.device, bytes, "card compare and capture")?;
            let make = |bytes: &[u8]| -> windows::core::Result<ID3D12PipelineState> {
                self.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
                    ..Default::default()
                })
            };
            let (pso, pso_wide) = (make(bytes)?, make(wide_bytes)?);
            name(&pso, || "card compare and capture".into());
            name(&pso_wide, || "card compare and capture, wide".into());
            Ok(CardPipeline { root, pso, pso_wide })
        }
    }
}

/// One pass of [`CARD_COMPARE_CAPTURE`] over a span's pieces, as
/// [`card_pass`].
///
/// # Safety
/// The list is open with the capture's root signature, pipeline and buffers
/// set, and the pieces lie in the buffer.
pub(super) unsafe fn capture_pass(list: &ID3D12GraphicsCommandList, span: &crate::shadow::CardSpan, size: u32, at: u32, mode: u32, taken: &Taken) {
    const MOST: u32 = D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION;
    let mut done = 0;
    while done < span.pieces {
        let n = (span.pieces - done).min(MOST);
        let constants = [span.first + done, span.skew, size, n, (at + done) * 4, mode, taken.counter, taken.base, taken.cap];
        // SAFETY: the caller's.
        unsafe {
            list.SetComputeRoot32BitConstants(0, 9, constants.as_ptr().cast(), 0);
            list.Dispatch(n, 1, 1);
        }
        done += n;
    }
}

/// The plan's counter cleared, before the barrier ahead of its passes.
///
/// # Safety
/// As [`capture_pass`].
pub(super) unsafe fn capture_clear(list: &ID3D12GraphicsCommandList, taken: &Taken) {
    let constants = [0u32, 0, 0, 0, 0, 3, taken.counter, 0, 0];
    // SAFETY: the caller's.
    unsafe {
        list.SetComputeRoot32BitConstants(0, 9, constants.as_ptr().cast(), 0);
        list.Dispatch(1, 1, 1);
    }
}

/// Binds the capture's pipeline and buffers (the card side and its hashes
/// are the caller's, per copy).
///
/// # Safety
/// An open list; live buffers.
pub(super) unsafe fn capture_bind(list: &ID3D12GraphicsCommandList, gear: &Gear, differs: &ID3D12Resource) {
    // SAFETY: the caller's.
    unsafe {
        list.SetComputeRootSignature(&gear.pipeline.root);
        list.SetPipelineState(if compare_wide() { &gear.pipeline.pso_wide } else { &gear.pipeline.pso });
        list.SetComputeRootUnorderedAccessView(3, differs.GetGPUVirtualAddress());
        list.SetComputeRootUnorderedAccessView(4, gear.captured.0.GetGPUVirtualAddress());
        list.SetComputeRootUnorderedAccessView(5, gear.arena.GetGPUVirtualAddress());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plans take room in the order they are made; a slot is given again only
    /// after the plan that held it is released; a full arena gives a part,
    /// then nothing.
    #[test]
    fn the_arena_gives_room_in_order_and_takes_it_back_only_at_release() {
        let mut arena = Arena::new(10, 4);
        let a = arena.reserve(4).expect("room");
        let b = arena.reserve(4).expect("room");
        assert_eq!((a.base, a.cap, b.base, b.cap), (0, 4, 4, 4));
        assert_ne!(a.counter, b.counter);
        // Two left: a part of what is asked.
        let c = arena.reserve(5).expect("a part");
        assert_eq!((c.base, c.cap), (8, 2));
        // Full: nothing, until a release.
        assert_eq!(arena.reserve(1), None);
        assert_eq!(arena.used(), 10);
        // A landed plan's slots are not given while it holds them, in
        // whatever order the plans land.
        arena.release(b.id);
        let d = arena.reserve(3).expect("b's room");
        assert_eq!((d.base, d.cap), (4, 3));
        assert!(d.base + d.cap <= c.base && d.base >= a.base + a.cap);
        // Counters: four, each held until its plan is released.
        let e = arena.reserve(1).expect("the last slot and counter");
        assert_eq!((e.base, e.cap), (7, 1));
        arena.release(a.id);
        assert!(arena.reserve(1).is_some(), "a's counter and slots are free again");
        assert_eq!(arena.take_peak(), 10);
    }

    /// A plan whose compare took fewer slots than it was given gives the rest
    /// back at once; its counter stays its own until release.
    #[test]
    fn a_shrunk_plan_frees_its_tail_and_keeps_its_counter() {
        let mut arena = Arena::new(8, 2);
        let a = arena.reserve(8).expect("room");
        arena.shrink(a.id, 3);
        assert_eq!(arena.used(), 3);
        let b = arena.reserve(5).expect("the tail");
        assert_eq!((b.base, b.cap), (3, 5));
        // Two counters, both held: nothing more whatever the slots.
        arena.shrink(b.id, 0);
        assert_eq!(arena.reserve(1), None, "no counter free");
        arena.release(a.id);
        let c = arena.reserve(2).expect("a's counter and slots");
        assert_eq!((c.counter, c.base), (a.counter, 0));
        // A slot of a released plan is given only after the release (fence
        // order modelled: plans land 1, 2, 3; a slot never has two holders).
        let mut arena = Arena::new(6, 8);
        let mut holders: Vec<Option<u64>> = vec![None; 6];
        let mut held: Vec<Taken> = Vec::new();
        for round in 0..200u32 {
            if let Some(t) = arena.reserve(1 + round % 4) {
                for s in t.base..t.base + t.cap {
                    assert_eq!(holders[s as usize], None, "round {round}: slot {s} given twice");
                    holders[s as usize] = Some(t.id);
                }
                held.push(t);
            }
            if held.len() > 2 || (round % 3 == 0 && !held.is_empty()) {
                let t = held.remove(0);
                arena.release(t.id);
                for h in holders.iter_mut().filter(|h| **h == Some(t.id)) {
                    *h = None;
                }
            }
        }
    }

    /// The newest capture of a piece stands; a later change without one
    /// leaves the live side; a later same keeps the older capture with its
    /// own sends.
    #[test]
    fn a_landing_fetches_the_newest_end_it_has() {
        let (x, y, z) = ((1u64, 0u32), (1, 1), (2, 0));
        let mut sources = Sources::default();
        assert!(sources.is_empty());
        sources.see(x, 10, Seen::Captured(3));
        sources.see(y, 10, Seen::Captured(4));
        sources.see(z, 10, Seen::Changed);
        // The next plan of the landing: x again, y changed with no slot, z same.
        sources.see(x, 11, Seen::Captured(7));
        sources.see(y, 11, Seen::Changed);
        sources.see(z, 11, Seen::Same);
        assert_eq!(sources.of(x), Some((7, 11)));
        assert_eq!(sources.of(y), None, "only the card holds y's newest end");
        assert_eq!(sources.of(z), None);
        // A third: x the same: 11's capture stands, merged behind 11's sends.
        sources.see(x, 12, Seen::Same);
        assert_eq!(sources.of(x), Some((7, 11)));
    }

    /// With a slot a part is read from the arena at its offset in the piece,
    /// without one from the live side; the parts keep their order.
    #[test]
    fn parts_come_from_their_slot_or_the_live_side_in_order() {
        let mut sources = Sources::default();
        sources.see((5, 2), 40, Seen::Captured(9));
        sources.see((5, 4), 41, Seen::Captured(0));
        let parts = [(5u64, 2u32, 131_056usize, 131_072usize), (5, 3, 196_592, 196_600), (6, 2, 0, 0), (5, 4, 262_128, 262_128 + 100)];
        let got = sourced(parts.iter().copied(), &sources, 50);
        assert_eq!(
            got,
            vec![
                (Some(HEADER + 9 * SLOT + 16), 40),
                (None, 50),
                (None, 50),
                (Some(HEADER + 100), 41),
            ]
        );
        // A piece as hashed (64 KiB widened by 16 at both ends) fits a slot,
        // and the shader lays the arena out as this module does.
        assert!(65_536 + 32 <= SLOT);
        assert!(CARD_COMPARE_CAPTURE.contains(&format!("#define HEADER {HEADER}u")));
        assert!(CARD_COMPARE_CAPTURE.contains(&format!("#define SLOT {SLOT}u")));
        assert_eq!(slots_in(HEADER + 3 * SLOT + 5), 3);
        assert_eq!(arena_bytes() % SLOT, HEADER % SLOT);
    }

    /// The switch is a live one, off at launch unless asked; off it needs
    /// nothing (no relay in tests: off whatever it says).
    #[test]
    fn the_switch_is_off_by_default_and_needs_the_copy_queue() {
        assert_eq!(crate::perf::FLIGHT_CAPTURE.choices[0], "0");
        assert!(crate::perf::find("flight_capture").is_some());
        if std::env::var_os("VICTORY_FLIGHT_CAPTURE").is_none() && std::env::var_os("VICTORY_RELAY_COPY").is_none() {
            assert!(!on());
        }
    }
}
