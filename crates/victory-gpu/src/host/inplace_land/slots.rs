//! S2 of the storing step (ZEROCOPY-Z1-STORES section 6, REFUTE 2 changes 8
//! and 10): descriptor slots for the title parts opened in place and for the
//! twins, and the map from a section page to its slot. Nothing calls it yet:
//! the store pass (S3) binds the table and puts a [`Target`] into each
//! candidate's record; the lease (S1) pins the slot of each card block.
//!
//! What holds (DESIGN unless labelled):
//!
//! - One shader-visible heap of [`SLOTS`] raw unordered access views, ours
//!   alone (the host's heaps are not touched). 174 MB in 64 KiB pages is about
//!   2,800 parts (ZEROCOPY-NEXT R6). So many views in one table need resource
//!   binding tier 3: [`Slots::new`] refuses less. A pass declares the table
//!   with volatile descriptors, so a free slot may be written while lists that
//!   bind the table, and do not use that slot, are in the air.
//! - Keyed by section and offset in it, never by title address. KIT (the
//!   page of XMemMapPhysicalPages, its remarks; in our words): the
//!   same physical pages may be mapped at several addresses at once, mapping
//!   over mapped pages unmaps them, and mappings are made in 64 KiB pages or
//!   2 MiB clusters. So one page has one slot whatever address the title
//!   uses, and the lease's key (section, offset / 64 KiB; REFUTE 2 O11) finds
//!   it with [`Map::page`].
//! - A slot given out is a [`Slot`]: index and generation, odd while bound.
//!   Release makes the generation even at once: the handle resolves to
//!   nothing and cannot be pinned, so no new record names it; and its
//!   generation word (in the PC's memory, read by the card) no longer
//!   matches, so a pass that checks the word (section 4's epoch check) stores
//!   nothing through a record made before. The view itself stays until every
//!   plan that may have recorded the slot is done ([`Slots::reclaim`]); then
//!   it is made a null view (reads give 0, stores are dropped) and the index
//!   may be given out again, with the next odd generation.
//! - A slot is pinned while a card block lies in its part: a pinned slot is
//!   not released (refused, counted). Only a section gone releases a pinned
//!   slot, and counts it: the settle at unmap (S6b) must keep that count 0.
//! - The table holds a reference to each bound resource until the slot is
//!   reclaimed, so no view it gave out outlives its buffer. A section gone
//!   hands those references back ([`Slots::section_gone`]), to be retired with
//!   the section's parts ahead of our view of it (else unmapping the view
//!   fails with error 87, `parts::tests`).

use std::collections::BTreeMap;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_TYPELESS;

use super::PIECE;
use super::parts::{PART, Part};

/// Views in the table.
pub(crate) const SLOTS: u32 = 8192;
/// The longest raw view: 2^27 dwords (the API's limit on a buffer view's
/// elements), 512 MiB.
const MOST_BYTES: u64 = 4 << 27;

/// What a slot shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Key {
    /// A part of a section opened in place ([`super::parts::Parts`]): the
    /// section, the part's first byte in it, whether 2 MiB (else one 64 KiB
    /// page).
    Part { section: usize, offset: u64, big: bool },
    /// A twin in the card's memory, by an id of the caller's.
    Twin(u64),
}

/// A slot given out: its index in the table and the generation it was
/// given out in (odd).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Slot {
    pub(crate) index: u32,
    pub(crate) generation: u32,
}

/// Where a byte of a section is for a pass: its slot, and its byte offset in
/// the view the slot shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) slot: Slot,
    pub(crate) at: u32,
}

impl Target {
    /// As a record carries it: slot, generation, byte offset in the part.
    pub(crate) fn words(self) -> [u32; 3] {
        [self.slot.index, self.slot.generation, self.at]
    }
}

/// Why a slot was not given or let go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// No free slot (all bound, or waiting for their plans).
    Full,
    /// The handle's generation is not the slot's now.
    Stale,
    /// A card block lies in its part.
    Pinned,
    /// The part has no buffer placed over it.
    NoBuffer,
    /// Longer than one raw view can show.
    TooLong,
}

/// The table's numbers: now, and since it was made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub(crate) live: u32,
    pub(crate) retiring: u32,
    pub(crate) free: u32,
    /// Slots given out.
    pub(crate) bound: u64,
    /// Refused: no free slot.
    pub(crate) full: u64,
    /// Refused: longer than a view.
    pub(crate) too_long: u64,
    /// Releases refused: pinned.
    pub(crate) pinned: u64,
    /// A stale handle asked for (target, pin, unpin, release).
    pub(crate) stale: u64,
    /// Pinned slots released by a section gone (0 once the unmap settles).
    pub(crate) gone_pinned: u64,
    /// Slots back for reuse.
    pub(crate) reclaimed: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Free,
    Live,
    Retiring,
}

#[derive(Clone, Copy)]
struct Entry {
    generation: u32,
    state: State,
    key: Option<Key>,
    bytes: u64,
    pins: u32,
    /// While retiring: the last plan that may have recorded it.
    after: u64,
}

/// The slots' bookkeeping, with no D3D12 object: what is bound where, by key
/// and by section page; generations, pins, and when a slot comes back.
pub(crate) struct Map {
    entries: Vec<Entry>,
    /// Free indices; the last is given out next.
    free: Vec<u32>,
    retiring: Vec<u32>,
    keys: BTreeMap<Key, u32>,
    counts: Counts,
}

impl Map {
    pub(crate) fn new(capacity: u32) -> Map {
        Map {
            entries: vec![Entry { generation: 0, state: State::Free, key: None, bytes: 0, pins: 0, after: 0 }; capacity as usize],
            free: (0..capacity).rev().collect(),
            retiring: Vec::new(),
            keys: BTreeMap::new(),
            counts: Counts::default(),
        }
    }

    /// The slot `key` is bound to.
    pub(crate) fn get(&self, key: &Key) -> Option<Slot> {
        let &index = self.keys.get(key)?;
        Some(Slot { index, generation: self.entries[index as usize].generation })
    }

    /// A slot for `key` showing `bytes`: the one it has (`false`), or a free
    /// one given out now (`true`).
    pub(crate) fn alloc(&mut self, key: Key, bytes: u64) -> Result<(Slot, bool), Refused> {
        if let Some(slot) = self.get(&key) {
            return Ok((slot, false));
        }
        if bytes > MOST_BYTES {
            self.counts.too_long += 1;
            return Err(Refused::TooLong);
        }
        let Some(index) = self.free.pop() else {
            self.counts.full += 1;
            return Err(Refused::Full);
        };
        let e = &mut self.entries[index as usize];
        debug_assert_eq!((e.state, e.generation % 2), (State::Free, 0));
        e.generation = e.generation.wrapping_add(1);
        e.state = State::Live;
        e.key = Some(key);
        e.bytes = bytes;
        e.pins = 0;
        self.keys.insert(key, index);
        self.counts.bound += 1;
        Ok((Slot { index, generation: e.generation }, true))
    }

    /// The entry of `slot` if it is bound in that generation; else counted.
    fn live(&mut self, slot: Slot) -> Option<&mut Entry> {
        match self.entries.get_mut(slot.index as usize) {
            Some(e) if e.state == State::Live && e.generation == slot.generation => Some(e),
            _ => {
                self.counts.stale += 1;
                None
            }
        }
    }

    /// What `slot` shows, if it is still bound in its generation.
    pub(crate) fn key_of(&mut self, slot: Slot) -> Option<Key> {
        self.live(slot).and_then(|e| e.key)
    }

    /// Byte `at` of what `slot` shows, if it is still bound and that long.
    pub(crate) fn target(&mut self, slot: Slot, at: u64) -> Option<Target> {
        let e = self.live(slot)?;
        (at < e.bytes).then_some(Target { slot, at: at as u32 })
    }

    /// Where byte `offset` of `section` is: in the 2 MiB part around it, else
    /// in its 64 KiB page's part; `None` if neither is bound (or the part, cut
    /// at the section's end, stops before it).
    pub(crate) fn page(&self, section: usize, offset: u64) -> Option<Target> {
        [(offset & !(PART - 1), true), (offset & !(PIECE - 1), false)].into_iter().find_map(|(from, big)| {
            let &index = self.keys.get(&Key::Part { section, offset: from, big })?;
            let e = &self.entries[index as usize];
            (offset - from < e.bytes).then_some(Target { slot: Slot { index, generation: e.generation }, at: (offset - from) as u32 })
        })
    }

    /// A card block lies in `slot`'s part from now on: it is not released
    /// until as many [`Map::unpin`]. `false` if the slot is stale.
    pub(crate) fn pin(&mut self, slot: Slot) -> bool {
        self.live(slot).map(|e| e.pins += 1).is_some()
    }

    /// One card block less in `slot`'s part. `false` if stale or not pinned.
    pub(crate) fn unpin(&mut self, slot: Slot) -> bool {
        self.live(slot).is_some_and(|e| {
            let was = e.pins;
            e.pins = was.saturating_sub(1);
            was > 0
        })
    }

    /// Lets `slot` go: stale from now on; given out again once plan `after`
    /// (the last that may have recorded it) is done ([`Map::reclaim`]). The
    /// slot's generation now.
    pub(crate) fn release(&mut self, slot: Slot, after: u64) -> Result<u32, Refused> {
        let Some(e) = self.live(slot) else {
            return Err(Refused::Stale);
        };
        if e.pins > 0 {
            self.counts.pinned += 1;
            return Err(Refused::Pinned);
        }
        Ok(self.retire(slot.index, after))
    }

    fn retire(&mut self, index: u32, after: u64) -> u32 {
        let e = &mut self.entries[index as usize];
        e.generation = e.generation.wrapping_add(1);
        e.state = State::Retiring;
        e.pins = 0;
        e.after = after;
        if let Some(key) = e.key.take() {
            self.keys.remove(&key);
        }
        self.retiring.push(index);
        e.generation
    }

    /// Every plan up to `done` is done: the slots let go after no later plan
    /// are free again. Their indices.
    pub(crate) fn reclaim(&mut self, done: u64) -> Vec<u32> {
        let mut back = Vec::new();
        let entries = &mut self.entries;
        self.retiring.retain(|&index| {
            let e = &mut entries[index as usize];
            if e.after > done {
                return true;
            }
            e.state = State::Free;
            e.bytes = 0;
            back.push(index);
            false
        });
        // Given out again lowest first.
        back.sort_unstable_by(|a, b| b.cmp(a));
        self.free.extend_from_slice(&back);
        self.counts.reclaimed += back.len() as u64;
        back
    }

    /// The runtime lets go of `section`: every slot of its parts is let go
    /// as by [`Map::release`], pinned ones too (counted). Their indices and
    /// generations now.
    pub(crate) fn section_gone(&mut self, section: usize, after: u64) -> Vec<(u32, u32)> {
        let from = Key::Part { section, offset: 0, big: false };
        let to = Key::Part { section, offset: u64::MAX, big: true };
        let gone: Vec<u32> = self.keys.range(from..=to).map(|(_, &index)| index).collect();
        gone.into_iter()
            .map(|index| {
                if self.entries[index as usize].pins > 0 {
                    self.counts.gone_pinned += 1;
                }
                (index, self.retire(index, after))
            })
            .collect()
    }

    pub(crate) fn counts(&self) -> Counts {
        Counts { live: self.keys.len() as u32, retiring: self.retiring.len() as u32, free: self.free.len() as u32, ..self.counts }
    }
}

/// The table on a device: the heap of views, the generation words the card
/// reads, the resources bound, and the [`Map`].
pub(crate) struct Slots {
    device: ID3D12Device,
    heap: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: usize,
    generations: ID3D12Resource,
    generations_data: usize,
    held: Vec<Option<ID3D12Resource>>,
    map: Map,
}

// SAFETY: D3D12 objects (free-threaded) and a persistent mapping, written
// only through `&mut self`.
unsafe impl Send for Slots {}
// SAFETY: as above; `&self` only reads.
unsafe impl Sync for Slots {}

/// A raw view of the first `bytes` of `resource`, or a null one.
fn raw_view(bytes: u64) -> D3D12_UNORDERED_ACCESS_VIEW_DESC {
    D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: DXGI_FORMAT_R32_TYPELESS,
        ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
            Buffer: D3D12_BUFFER_UAV {
                FirstElement: 0,
                NumElements: (bytes / 4).max(1) as u32,
                StructureByteStride: 0,
                CounterOffsetInBytes: 0,
                Flags: D3D12_BUFFER_UAV_FLAG_RAW,
            },
        },
    }
}

impl Slots {
    /// The table on `device`; `shared` makes a buffer in the PC's memory the
    /// CPU maps (the generation words). Refused below resource binding tier 3.
    pub(crate) fn new(device: &ID3D12Device, shared: &dyn Fn(u64) -> Option<(ID3D12Resource, *mut u8)>) -> windows::core::Result<Slots> {
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
        // SAFETY: a plain query into a struct of ours of its size.
        unsafe { device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, (&raw mut options).cast(), size_of_val(&options) as u32)? };
        if options.ResourceBindingTier.0 < D3D12_RESOURCE_BINDING_TIER_3.0 {
            return Err(windows::core::Error::new(
                windows::Win32::Graphics::Dxgi::DXGI_ERROR_UNSUPPORTED,
                format!("resource binding tier {}: {SLOTS} views in one table need tier 3", options.ResourceBindingTier.0),
            ));
        }
        let desc = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: SLOTS,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        };
        // SAFETY: plain creation and queries of the heap made.
        let (heap, cpu, gpu, step) = unsafe {
            let heap: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&desc)?;
            let (cpu, gpu) = (heap.GetCPUDescriptorHandleForHeapStart().ptr, heap.GetGPUDescriptorHandleForHeapStart().ptr);
            (heap, cpu, gpu, device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize)
        };
        crate::host::name(&heap, || "inplace_land slots".into());
        let (generations, data) =
            shared(u64::from(SLOTS) * 4).ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_OUTOFMEMORY))?;
        crate::host::name(&generations, || "inplace_land slot generations".into());
        // SAFETY: the mapping's bytes, ours.
        unsafe { std::ptr::write_bytes(data, 0, SLOTS as usize * 4) };
        let slots = Slots {
            device: device.clone(),
            heap,
            cpu,
            gpu,
            step,
            generations,
            generations_data: data as usize,
            held: vec![None; SLOTS as usize],
            map: Map::new(SLOTS),
        };
        for index in 0..SLOTS {
            slots.view(index, None, 4);
        }
        Ok(slots)
    }

    pub(crate) fn map(&self) -> &Map {
        &self.map
    }

    pub(crate) fn counts(&self) -> Counts {
        self.map.counts()
    }

    /// The heap, to be set on a list before the table is bound.
    pub(crate) fn heap(&self) -> &ID3D12DescriptorHeap {
        &self.heap
    }

    /// The table: the heap's first view.
    pub(crate) fn table(&self) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.gpu }
    }

    /// The generation words' address (a dword per slot, the slot's
    /// generation now).
    pub(crate) fn generations(&self) -> u64 {
        // SAFETY: a live buffer.
        unsafe { self.generations.GetGPUVirtualAddress() }
    }

    /// Sets the heap on `list` and binds the table at root parameter `root`
    /// of its compute root signature.
    ///
    /// # Safety
    /// An open list of ours, its compute root signature set, with a table of
    /// [`SLOTS`] views at `root`; the list runs before the table drops. The
    /// list's other descriptor heaps are set anew behind this.
    pub(crate) unsafe fn bind_table(&self, list: &ID3D12GraphicsCommandList, root: u32) {
        // SAFETY: the caller's.
        unsafe {
            list.SetDescriptorHeaps(&[Some(self.heap.clone())]);
            list.SetComputeRootDescriptorTable(root, self.table());
        }
    }

    /// Writes view `index`: of the first `bytes` of `resource`, or null.
    fn view(&self, index: u32, resource: Option<&ID3D12Resource>, bytes: u64) {
        let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + index as usize * self.step };
        // SAFETY: a slot of our heap; a live buffer of at least `bytes`, or
        // none (a null view, which a description allows).
        unsafe { self.device.CreateUnorderedAccessView(resource, None::<&ID3D12Resource>, Some(&raw_view(bytes)), at) };
    }

    fn put_generation(&self, index: u32, generation: u32) {
        // SAFETY: a dword of the mapping, ours.
        unsafe { std::ptr::write_volatile((self.generations_data as *mut u32).add(index as usize), generation) };
    }

    /// A slot showing the first `bytes` of `resource` for `key`: the one it
    /// has, or a free one bound now.
    pub(crate) fn bind(&mut self, key: Key, resource: &ID3D12Resource, bytes: u64) -> Result<Slot, Refused> {
        let (slot, fresh) = self.map.alloc(key, bytes)?;
        if fresh {
            self.view(slot.index, Some(resource), bytes);
            self.held[slot.index as usize] = Some(resource.clone());
            self.put_generation(slot.index, slot.generation);
        }
        Ok(slot)
    }

    /// [`Slots::bind`] for a part of `parts` (its key there).
    pub(crate) fn bind_part(&mut self, (section, offset, big): (usize, u64, bool), part: &Part) -> Result<Slot, Refused> {
        let buffer = part.buffer().ok_or(Refused::NoBuffer)?;
        self.bind(Key::Part { section, offset, big }, buffer, part.bytes())
    }

    /// [`Map::page`].
    pub(crate) fn page(&self, section: usize, offset: u64) -> Option<Target> {
        self.map.page(section, offset)
    }

    /// [`Map::target`].
    pub(crate) fn target(&mut self, slot: Slot, at: u64) -> Option<Target> {
        self.map.target(slot, at)
    }

    /// [`Map::pin`].
    pub(crate) fn pin(&mut self, slot: Slot) -> bool {
        self.map.pin(slot)
    }

    /// [`Map::unpin`].
    pub(crate) fn unpin(&mut self, slot: Slot) -> bool {
        self.map.unpin(slot)
    }

    /// [`Map::release`]; the card sees the slot stale at once.
    pub(crate) fn release(&mut self, slot: Slot, after: u64) -> Result<(), Refused> {
        let generation = self.map.release(slot, after)?;
        self.put_generation(slot.index, generation);
        Ok(())
    }

    /// [`Map::reclaim`]: those slots become null views and drop what they
    /// held. How many.
    pub(crate) fn reclaim(&mut self, done: u64) -> usize {
        let back = self.map.reclaim(done);
        for &index in &back {
            self.view(index, None, 4);
            self.held[index as usize] = None;
        }
        back.len()
    }

    /// [`Map::section_gone`]; the card sees those slots stale at once. What
    /// they held, for the caller to retire with the section's parts, ahead of
    /// our view of it.
    pub(crate) fn section_gone(&mut self, section: usize, after: u64) -> Vec<ID3D12Resource> {
        let gone = self.map.section_gone(section, after);
        gone.into_iter()
            .filter_map(|(index, generation)| {
                self.put_generation(index, generation);
                self.held[index as usize].take()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
