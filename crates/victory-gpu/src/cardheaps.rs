//! `VICTORY_CARD_BUFFER_HEAPS=1` (default off): the small buffers of the
//! card's own memory that shaders write (`Host::uav_buffer`: the card sides
//! of title buffers' copies and their pieces' hashes) are placed in heaps of
//! [`HEAP`] bytes, each made resident and waited for once, instead of being
//! committed resources of their own.
//!
//! Why: every committed one is a `MakeResident` and a mapping wait of its own
//! (a round trip on a queue of ours), and the world's entry makes thousands
//! in a second or two.
//!
//! A heap is filled front to back and a piece is never used again, so each
//! buffer starts as zeros, as a committed one does, and no two ever share
//! memory (no aliasing barriers). A heap goes once it is full or no longer
//! filled and none of its buffers is alive, a while after the last one went
//! ([`trim`]). A buffer's heap region is mapped before the buffer is made:
//! nothing new is mapped for the card at the buffer's creation.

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

/// `VICTORY_CARD_BUFFER_HEAPS=1`, read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_CARD_BUFFER_HEAPS").is_ok_and(|v| v.trim() == "1"))
}

/// Where buffers of `size` bytes go in the heaps: which heaps are there, how
/// far each is filled and what lives in it. The heaps themselves are `H`.
struct Heaps<H> {
    blocks: Vec<Option<Block<H>>>,
    /// The one being filled.
    filling: Option<usize>,
}

struct Block<H> {
    heap: H,
    used: u64,
    alive: u32,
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
        Some((at, offset, block.heap.clone()))
    }

    /// `heap`, new, is filled from now.
    fn add(&mut self, heap: H) {
        let block = Block { heap, used: 0, alive: 0, emptied: 0 };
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

    /// A buffer of heap `at` went.
    fn gone(&mut self, at: usize, now: u64) {
        if let Some(block) = self.blocks.get_mut(at).and_then(Option::as_mut) {
            block.alive = block.alive.saturating_sub(1);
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

    fn count(&self) -> usize {
        self.blocks.iter().flatten().count()
    }
}

static HEAPS: Mutex<Heaps<ID3D12Heap>> = Mutex::new(Heaps::new());

/// Since the start: buffers placed, heaps made.
static MADE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn lock() -> std::sync::MutexGuard<'static, Heaps<ID3D12Heap>> {
    HEAPS.lock().unwrap_or_else(|e| e.into_inner())
}

/// A new heap of buffers, resident and mapped.
fn heap(device: &ID3D12Device) -> Option<ID3D12Heap> {
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: HEAP,
        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | crate::host::not_resident(),
    };
    let mut made: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    if let Err(e) = unsafe { device.CreateHeap(&desc, &mut made) } {
        crate::residency::allocation_error(&e);
        tracing::warn!(error = %e, "no heap of card buffers");
        return None;
    }
    let made = made?;
    if let Err(e) = crate::host::resident(device, &made).and_then(|()| crate::host::mapped(device)) {
        tracing::warn!(error = %e, "a heap of card buffers is not resident");
        return None;
    }
    let n = MADE[1].fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::info!(
            "card buffers placed in heaps of {} MB (VICTORY_CARD_BUFFER_HEAPS=1): {n} heaps made, {} buffers placed so far, {} heaps alive",
            HEAP >> 20,
            MADE[0].load(Ordering::Relaxed),
            lock().count() + 1
        );
    }
    Some(made)
}

/// A buffer of `desc` (at most [`MOST`] bytes) in one of the heaps; `None`:
/// the caller makes a committed one.
///
/// # Safety
/// `desc` is a valid description of a buffer.
pub(crate) unsafe fn buffer(device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC, state: D3D12_RESOURCE_STATES) -> Option<ID3D12Resource> {
    if !on() || desc.Width > MOST {
        return None;
    }
    let size = desc.Width.max(1).next_multiple_of(LINE);
    let piece = lock().take(size);
    let (at, offset, heap) = match piece {
        Some(piece) => piece,
        None => {
            // Made outside the lock (it waits for the card). Two threads may
            // both make one: the first is then left part filled.
            let new = heap(device)?;
            let mut heaps = lock();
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
    let result = unsafe { device.CreatePlacedResource(&heap, offset, desc, state, None, &mut made) };
    match (result, made) {
        (Ok(()), Some(made)) => {
            MADE[0].fetch_add(1, Ordering::Relaxed);
            tell_when_gone(&made, at);
            Some(made)
        }
        (result, _) => {
            lock().gone(at, crate::host::now_ms());
            if let Err(e) = result {
                tracing::warn!(error = %e, size, "no card buffer in a heap");
            }
            None
        }
    }
}

/// Lets go of the heaps nothing is alive in (the sweep, once a second).
pub(crate) fn trim() {
    if !on() {
        return;
    }
    let gone = lock().trim(crate::host::now_ms());
    drop(gone);
}

/// Our private data on a placed buffer: a COM object whose last release, as
/// the buffer goes, tells its heap.
#[repr(C)]
struct Gone {
    methods: &'static [*const (); 3],
    references: AtomicU32,
    block: usize,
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
            lock().gone(gone.block, crate::host::now_ms());
        }
        left
    }
}

fn tell_when_gone(buffer: &ID3D12Resource, block: usize) {
    const KEY: GUID = GUID::from_u128(0x9a1c4f57_0e2b_4d7a_8c53_5b9e1f6a2d40);
    let made = Box::into_raw(Box::new(Gone { methods: &METHODS.0, references: AtomicU32::new(1), block }));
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
        // Nothing goes while a buffer of it is alive, or before the rest.
        heaps.gone(0, 10);
        heaps.gone(0, 10);
        assert!(heaps.trim(10 + REST_MS).is_empty());
        heaps.gone(0, 20);
        assert!(heaps.trim(20 + REST_MS - 1).is_empty());
        assert_eq!(heaps.trim(20 + REST_MS), [1]);
        // The one being filled stays however empty; its slot-mate is reused.
        heaps.gone(1, 30);
        assert!(heaps.trim(30 + REST_MS).is_empty());
        heaps.add(3);
        assert_eq!(heaps.take(LINE), Some((0, 0, 3)));
        assert_eq!(heaps.trim(100_000), [2]);
        assert_eq!(heaps.count(), 1);
    }

    /// Real buffers of a real device: apart, on the line, and counted off
    /// when they go.
    #[test]
    fn placed_buffers_are_apart_and_tell_when_they_go() {
        let Some(host) = crate::host::host() else { return };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: 100_000,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut heaps: Heaps<ID3D12Heap> = Heaps::new();
        heaps.add(heap(&host.device).expect("a heap"));
        let make = |heaps: &mut Heaps<ID3D12Heap>| {
            let (at, offset, heap) = heaps.take(desc.Width.next_multiple_of(LINE)).expect("room");
            let mut made: Option<ID3D12Resource> = None;
            // SAFETY: a buffer's description; the piece is its own.
            unsafe { host.device.CreatePlacedResource(&heap, offset, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made) }
                .expect("a placed buffer");
            (at, made.expect("a placed buffer"))
        };
        let (_, a) = make(&mut heaps);
        let (_, b) = make(&mut heaps);
        // SAFETY: live buffers.
        let (a_at, b_at) = unsafe { (a.GetGPUVirtualAddress(), b.GetGPUVirtualAddress()) };
        assert_eq!(b_at - a_at, 2 * LINE);
        assert_eq!(a_at % LINE, 0);
        // SAFETY: a plain query.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
    }
}
