//! Long-lived small buffers placed in heaps of [`HEAP`] bytes, each made
//! resident and waited for once, instead of committed resources of their own
//! (both default off):
//!
//! - `VICTORY_CARD_BUFFER_HEAPS=1`: the card sides of title buffers' copies
//!   and the hashes of their pieces (the card's memory);
//! - `VICTORY_TITLE_BUFFER_HEAPS=1`: title buffers' copies in the PC's memory
//!   shared with the card (the CPU maps them).
//!
//! Why: every committed one is a `MakeResident` and a mapping wait of its own
//! (a round trip on a queue of ours), and the world's entry makes thousands
//! in a second or two.
//!
//! A heap is filled front to back and a piece is never used again, so each
//! buffer starts as zeros, as a committed one does, and no two ever share
//! memory (no aliasing barriers). A heap goes once it is no longer filled and
//! none of its buffers is alive, a while after the last one went ([`trim`]).
//! The heap's region is mapped before a buffer is made in it: nothing new is
//! mapped for the card then.
//!
//! The price: a heap with one live buffer stays whole, so a title that frees
//! buffers all over its heaps leaves holes ([`totals`] says how full they
//! are).

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// A heap's bytes.
const HEAP: u64 = 32 << 20;
/// Larger buffers are committed ones as before.
pub(crate) const MOST: u64 = 4 << 20;
/// Buffers are placed on this line.
const LINE: u64 = 64 << 10;
/// An empty heap that is not being filled goes this long after its last
/// buffer did.
const REST_MS: u64 = 2500;

/// Which memory a heap is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    /// The card's own (shaders write the buffers).
    Card = 0,
    /// The PC's, shared with the card, mapped by the CPU (write-back).
    Title = 1,
}

const SWITCH: [&str; 2] = ["VICTORY_CARD_BUFFER_HEAPS", "VICTORY_TITLE_BUFFER_HEAPS"];
const WHAT: [&str; 2] = ["card", "title"];

/// Whether `kind`'s switch is `1`, read once.
pub(crate) fn on(kind: Kind) -> bool {
    static ON: [OnceLock<bool>; 2] = [const { OnceLock::new() }; 2];
    *ON[kind as usize].get_or_init(|| std::env::var(SWITCH[kind as usize]).is_ok_and(|v| v.trim() == "1"))
}

/// Which heaps are there, how far each is filled and what lives in it. The
/// heaps themselves are `H`.
struct Heaps<H> {
    blocks: Vec<Option<Block<H>>>,
    /// The one being filled.
    filling: Option<usize>,
}

struct Block<H> {
    heap: H,
    used: u64,
    alive: u32,
    alive_bytes: u64,
    /// When the last buffer in it went, ms.
    emptied: u64,
}

impl<H: Clone> Heaps<H> {
    const fn new() -> Self {
        Heaps { blocks: Vec::new(), filling: None }
    }

    /// The heap being filled and the offset in it for `size` bytes (a
    /// multiple of [`LINE`]), if it has the room.
    fn take(&mut self, size: u64) -> Option<(usize, u64, H)> {
        let at = self.filling?;
        let block = self.blocks[at].as_mut()?;
        if block.used + size > HEAP {
            return None;
        }
        let offset = block.used;
        block.used += size;
        block.alive += 1;
        block.alive_bytes += size;
        Some((at, offset, block.heap.clone()))
    }

    /// `heap`, new, is filled from now.
    fn add(&mut self, heap: H) {
        let block = Block { heap, used: 0, alive: 0, alive_bytes: 0, emptied: 0 };
        let at = match self.blocks.iter().position(Option::is_none) {
            Some(at) => {
                self.blocks[at] = Some(block);
                at
            }
            None => {
                self.blocks.push(Some(block));
                self.blocks.len() - 1
            }
        };
        self.filling = Some(at);
    }

    /// A buffer of `size` bytes of heap `at` went.
    fn gone(&mut self, at: usize, size: u64, now: u64) {
        if let Some(block) = self.blocks.get_mut(at).and_then(Option::as_mut) {
            block.alive = block.alive.saturating_sub(1);
            block.alive_bytes = block.alive_bytes.saturating_sub(size);
            if block.alive == 0 {
                block.emptied = now;
            }
        }
    }

    /// The heaps that can go now: empty, not being filled, rested.
    fn trim(&mut self, now: u64) -> Vec<H> {
        let mut gone = Vec::new();
        for (at, slot) in self.blocks.iter_mut().enumerate() {
            if self.filling == Some(at) {
                continue;
            }
            if slot.as_ref().is_some_and(|b| b.alive == 0 && now >= b.emptied + REST_MS)
                && let Some(block) = slot.take()
            {
                gone.push(block.heap);
            }
        }
        gone
    }

    /// Heaps alive, buffers alive in them, and those buffers' bytes.
    fn totals(&self) -> [u64; 3] {
        self.blocks
            .iter()
            .flatten()
            .fold([0; 3], |[h, n, bytes], b| [h + 1, n + u64::from(b.alive), bytes + b.alive_bytes])
    }
}

static HEAPS: [Mutex<Heaps<ID3D12Heap>>; 2] = [const { Mutex::new(Heaps::new()) }; 2];

/// Since the start, by kind: buffers placed, heaps made.
static MADE: [[AtomicU64; 2]; 2] = [const { [const { AtomicU64::new(0) }; 2] }; 2];

fn lock(kind: Kind) -> std::sync::MutexGuard<'static, Heaps<ID3D12Heap>> {
    HEAPS[kind as usize].lock().unwrap_or_else(|e| e.into_inner())
}

/// A new heap of `kind` for buffers, resident and mapped.
fn heap(device: &ID3D12Device, kind: Kind) -> Option<ID3D12Heap> {
    let properties = match kind {
        Kind::Card => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
        Kind::Title => D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        },
    };
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: HEAP,
        Properties: properties,
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | crate::host::not_resident(),
    };
    let mut made: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    if let Err(e) = unsafe { device.CreateHeap(&desc, &mut made) } {
        crate::residency::allocation_error(&e);
        tracing::warn!(error = %e, kind = WHAT[kind as usize], "no heap of buffers");
        return None;
    }
    let made = made?;
    if let Err(e) = crate::host::resident(device, &made).and_then(|()| crate::host::mapped(device)) {
        tracing::warn!(error = %e, kind = WHAT[kind as usize], "a heap of buffers is not resident");
        return None;
    }
    let n = MADE[kind as usize][1].fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        let [alive, buffers, bytes] = lock(kind).totals();
        tracing::info!(
            "{} buffers placed in heaps of {} MB ({}=1): {n} heaps made, {} buffers placed so far; before this one {alive} heaps alive with {buffers} buffers, {} MB",
            WHAT[kind as usize],
            HEAP >> 20,
            SWITCH[kind as usize],
            MADE[kind as usize][0].load(Ordering::Relaxed),
            bytes >> 20
        );
    }
    Some(made)
}

/// A buffer of `desc` (at most [`MOST`] bytes) in one of `kind`'s heaps;
/// `None`: the switch is off or it did not work, and the caller makes a
/// committed one.
///
/// # Safety
/// `desc` is a valid description of a buffer.
pub(crate) unsafe fn buffer(device: &ID3D12Device, kind: Kind, desc: &D3D12_RESOURCE_DESC) -> Option<ID3D12Resource> {
    if !on(kind) || desc.Width > MOST {
        return None;
    }
    let size = desc.Width.max(1).next_multiple_of(LINE);
    let piece = lock(kind).take(size);
    let (at, offset, heap) = match piece {
        Some(piece) => piece,
        None => {
            // Made outside the lock (it waits for the card). Two threads may
            // both make one: the first is then left part filled.
            let new = heap(device, kind)?;
            let mut heaps = lock(kind);
            match heaps.take(size) {
                Some(piece) => piece,
                None => {
                    heaps.add(new);
                    heaps.take(size)?
                }
            }
        }
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: the caller's description; the piece is no one else's, and the
    // heap is held while a buffer of it is alive.
    let result = unsafe { device.CreatePlacedResource(&heap, offset, desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made) };
    match (result, made) {
        (Ok(()), Some(made)) => {
            MADE[kind as usize][0].fetch_add(1, Ordering::Relaxed);
            tell_when_gone(&made, kind, at, size);
            Some(made)
        }
        (result, _) => {
            lock(kind).gone(at, size, crate::host::now_ms());
            if let Err(e) = result {
                tracing::warn!(error = %e, size, kind = WHAT[kind as usize], "no buffer in a heap");
            }
            None
        }
    }
}

/// Lets go of the heaps nothing is alive in (the sweep, once a second).
pub(crate) fn trim() {
    for kind in [Kind::Card, Kind::Title] {
        if on(kind) {
            let gone = lock(kind).trim(crate::host::now_ms());
            drop(gone);
        }
    }
}

/// `kind`'s heaps alive, the buffers alive in them and those buffers' bytes;
/// and the heaps' bytes.
pub(crate) fn totals(kind: Kind) -> [u64; 4] {
    let [heaps, buffers, bytes] = lock(kind).totals();
    [heaps, buffers, bytes, heaps * HEAP]
}

/// Our private data on a placed buffer: a COM object whose last release, as
/// the buffer goes, tells its heap.
#[repr(C)]
struct Gone {
    methods: &'static [*const (); 3],
    references: AtomicU32,
    kind: Kind,
    block: usize,
    size: u64,
}

struct Methods([*const (); 3]);
// SAFETY: function addresses only.
unsafe impl Sync for Methods {}
static METHODS: Methods = Methods([query as *const (), add_ref as *const (), release as *const ()]);

unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: COM's arguments.
    unsafe {
        if out.is_null() {
            return HRESULT(0x8000_4003_u32 as i32);
        }
        if iid.as_ref().is_some_and(|iid| *iid == IUnknown::IID) {
            add_ref(this);
            *out = this;
            return HRESULT(0);
        }
        *out = std::ptr::null_mut();
    }
    HRESULT(0x8000_4002_u32 as i32)
}

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    // SAFETY: one of ours, alive while a reference to it is.
    unsafe { (*this.cast::<Gone>()).references.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    // SAFETY: as above; the last reference frees the box it was made as.
    unsafe {
        let left = (*this.cast::<Gone>()).references.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            let gone = Box::from_raw(this.cast::<Gone>());
            // Only counted here: the heap goes at a later [`trim`].
            lock(gone.kind).gone(gone.block, gone.size, crate::host::now_ms());
        }
        left
    }
}

fn tell_when_gone(buffer: &ID3D12Resource, kind: Kind, block: usize, size: u64) {
    const KEY: GUID = GUID::from_u128(0x9a1c4f57_0e2b_4d7a_8c53_5b9e1f6a2d40);
    let made = Box::into_raw(Box::new(Gone { methods: &METHODS.0, references: AtomicU32::new(1), kind, block, size }));
    // SAFETY: a COM object of ours with one reference, which this takes and
    // drops at the end; the buffer takes its own.
    unsafe {
        let object = IUnknown::from_raw(made.cast());
        if buffer.SetPrivateDataInterface(&KEY, &object).is_err() {
            // Never told: the heap stays for good, nothing goes too soon.
            std::mem::forget(object);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heaps_fill_front_to_back_and_go_when_rested_and_empty() {
        let mut heaps: Heaps<u32> = Heaps::new();
        assert!(heaps.take(LINE).is_none(), "no heap yet");
        heaps.add(1);
        assert_eq!(heaps.take(LINE), Some((0, 0, 1)));
        assert_eq!(heaps.take(HEAP - 2 * LINE), Some((0, LINE, 1)));
        assert!(heaps.take(2 * LINE).is_none(), "no room");
        assert_eq!(heaps.take(LINE), Some((0, HEAP - LINE, 1)));
        heaps.add(2);
        assert_eq!(heaps.take(LINE), Some((1, 0, 2)));
        assert_eq!(heaps.totals(), [2, 4, HEAP + LINE]);
        // Nothing goes while a buffer of it is alive, or before the rest.
        heaps.gone(0, LINE, 10);
        heaps.gone(0, HEAP - 2 * LINE, 10);
        assert!(heaps.trim(10 + REST_MS).is_empty());
        assert_eq!(heaps.totals(), [2, 2, 2 * LINE]);
        heaps.gone(0, LINE, 20);
        assert!(heaps.trim(20 + REST_MS - 1).is_empty());
        assert_eq!(heaps.trim(20 + REST_MS), [1]);
        // The one being filled stays however empty; its slot-mate is reused.
        heaps.gone(1, LINE, 30);
        assert!(heaps.trim(30 + REST_MS).is_empty());
        heaps.add(3);
        assert_eq!(heaps.take(LINE), Some((0, 0, 3)));
        assert_eq!(heaps.trim(100_000), [2]);
        assert_eq!(heaps.totals(), [1, 1, LINE]);
    }

    fn buffer_desc(width: u64) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: width,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        }
    }

    /// Real buffers of a real device, in both kinds of heap: apart, on the
    /// line; the CPU's side maps, reads zeros and keeps what is written.
    #[test]
    fn placed_buffers_are_apart_zeroed_and_mappable() {
        let Some(host) = crate::host::host() else { return };
        let desc = buffer_desc(100_000);
        for kind in [Kind::Card, Kind::Title] {
            let mut heaps: Heaps<ID3D12Heap> = Heaps::new();
            heaps.add(heap(&host.device, kind).expect("a heap"));
            let mut make = || {
                let (_, offset, heap) = heaps.take(desc.Width.next_multiple_of(LINE)).expect("room");
                let mut made: Option<ID3D12Resource> = None;
                // SAFETY: a buffer's description; the piece is its own.
                unsafe { host.device.CreatePlacedResource(&heap, offset, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made) }
                    .expect("a placed buffer");
                made.expect("a placed buffer")
            };
            let (a, b) = (make(), make());
            // SAFETY: live buffers.
            let (a_at, b_at) = unsafe { (a.GetGPUVirtualAddress(), b.GetGPUVirtualAddress()) };
            assert_eq!(b_at - a_at, 2 * LINE, "{kind:?}");
            assert_eq!(a_at % LINE, 0);
            if kind == Kind::Title {
                let (mut p, mut q) = (std::ptr::null_mut(), std::ptr::null_mut());
                // SAFETY: CPU-visible memory, mapped while the buffers live;
                // 100,000 bytes are in each.
                unsafe {
                    a.Map(0, None, Some(&mut p)).expect("mapped");
                    b.Map(0, None, Some(&mut q)).expect("mapped");
                    let (p, q) = (p.cast::<u8>(), q.cast::<u8>());
                    assert!(std::slice::from_raw_parts(p, 100_000).iter().all(|&x| x == 0));
                    std::ptr::write_bytes(p, 0xa5, 100_000);
                    assert!(std::slice::from_raw_parts(q, 100_000).iter().all(|&x| x == 0));
                    assert_eq!(p.add(99_999).read(), 0xa5);
                }
            }
        }
        // SAFETY: a plain query.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
    }
}
