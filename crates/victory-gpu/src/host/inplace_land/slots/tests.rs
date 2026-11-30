//! The slot table: its bookkeeping alone (no device); on the software
//! adapter, views read and stored through, a released slot never stored
//! through, parts bound and found by section page; and, `#[ignore]`d, a probe
//! on the PC's card (REFUTE 2 change 8, O9): about 2,800 parts of a reserved
//! section opened in place by the part cache, bound, read in one dispatch.
//! Sections, views and buffers of the tests' own.
//!
//! ```text
//! cargo test -p victory-gpu --lib host::inplace_land::slots::tests::card_probe -- --ignored --nocapture --test-threads=1
//! ```

use std::time::{Duration, Instant};

use windows::core::{Interface, s};
use windows_sys::Win32::System::Memory as mem;

use super::super::parts::{Got, PageAt, Parts, REFUSED_BIG, REFUSED_PAGE, REFUSED_PLACE};
use super::super::rig::{Rig, card, shared};
use super::*;

const K64: u64 = 64 << 10;

fn part(section: usize, offset: u64, big: bool) -> Key {
    Key::Part { section, offset, big }
}

// The bookkeeping.

/// Given out with an odd generation, the key's own slot asked again; let go:
/// stale at once for every use, not given out again before its last plan is
/// done; then the same index with the next odd generation, the old handle
/// still stale.
#[test]
fn slots_are_given_released_and_given_again_with_a_new_generation() {
    let mut map = Map::new(SLOTS);
    let (a, fresh) = map.alloc(part(1, 0, false), K64).unwrap();
    assert!(fresh);
    assert_eq!(a, Slot { index: 0, generation: 1 });
    assert_eq!(map.alloc(part(1, 0, false), K64), Ok((a, false)), "the key's slot, not a new one");
    let (b, _) = map.alloc(Key::Twin(7), 4 * K64).unwrap();
    assert_eq!(b, Slot { index: 1, generation: 1 });
    assert_eq!(map.get(&Key::Twin(7)), Some(b));
    assert_eq!(map.key_of(a), Some(part(1, 0, false)));
    let t = map.target(b, 3 * K64 + 8).unwrap();
    assert_eq!(t, Target { slot: b, at: (3 * K64 + 8) as u32 });
    assert_eq!(t.words(), [1, 1, (3 * K64 + 8) as u32], "a record's slot, generation, offset");
    assert_eq!(map.target(b, 4 * K64), None, "past its bytes");
    // Let go: stale at once, for every use.
    assert_eq!(map.release(a, 5), Ok(2), "an even generation");
    assert_eq!(map.get(&part(1, 0, false)), None);
    assert_eq!(map.page(1, 0), None);
    assert_eq!(map.key_of(a), None);
    assert_eq!(map.target(a, 0), None);
    assert!(!map.pin(a));
    assert_eq!(map.release(a, 9), Err(Refused::Stale));
    assert_eq!(map.counts().stale, 4);
    // Not given out again before plan 5 is done.
    assert_eq!(map.reclaim(4), Vec::<u32>::new());
    let (c, _) = map.alloc(part(1, K64, false), K64).unwrap();
    assert_eq!(c.index, 2, "a slot never given out, not the retiring one");
    assert_eq!(map.reclaim(5), vec![0]);
    let (d, _) = map.alloc(part(2, 0, false), K64).unwrap();
    assert_eq!(d, Slot { index: 0, generation: 3 }, "the same index, the next odd generation");
    assert_eq!(map.key_of(a), None, "the old handle stays stale");
    assert_eq!(map.key_of(d), Some(part(2, 0, false)));
    let n = map.counts();
    assert_eq!((n.live, n.retiring, n.free, n.bound, n.reclaimed, n.stale), (3, 0, SLOTS - 3, 4, 1, 5));
}

/// With every slot bound a new key is refused and counted, a bound key is
/// not; a slot let go comes back only when its plan is done. A view longer
/// than the API allows is refused too.
#[test]
fn a_full_table_refuses_and_counts_until_a_slot_comes_back() {
    let mut map = Map::new(SLOTS);
    let given: Vec<Slot> = (0..u64::from(SLOTS)).map(|k| map.alloc(part(1, k * K64, false), K64).unwrap().0).collect();
    assert_eq!((map.counts().free, map.counts().live), (0, SLOTS));
    assert_eq!(map.alloc(part(2, 0, false), K64), Err(Refused::Full));
    assert_eq!(map.alloc(Key::Twin(1), K64), Err(Refused::Full));
    assert_eq!(map.counts().full, 2);
    assert_eq!(map.alloc(part(1, 5 * K64, false), K64), Ok((given[5], false)), "a key bound needs no free slot");
    map.release(given[100], 1).unwrap();
    assert_eq!(map.alloc(part(2, 0, false), K64), Err(Refused::Full), "not before its plan is done");
    assert_eq!(map.reclaim(1), vec![100]);
    assert_eq!(map.alloc(part(2, 0, false), K64).map(|(s, fresh)| (s.index, fresh)), Ok((100, true)));
    assert_eq!(map.counts().full, 3);
    map.release(given[7], 2).unwrap();
    map.reclaim(2);
    assert_eq!(map.alloc(Key::Twin(2), MOST_BYTES + 4), Err(Refused::TooLong));
    assert_eq!(map.alloc(Key::Twin(2), MOST_BYTES).map(|(s, _)| s.index), Ok(7));
    assert_eq!(map.counts().too_long, 1);
}

/// A byte of a section is found in its 2 MiB part, else in its page's part,
/// at its offset in that part; by section and offset only (another section
/// at the same offset is another slot); not past a part cut at the
/// section's end.
#[test]
fn the_page_map_is_keyed_by_section_and_offset() {
    let mut map = Map::new(SLOTS);
    let (big, _) = map.alloc(part(1, 2 << 20, true), 2 << 20).unwrap();
    let (page, _) = map.alloc(part(1, 3 * K64, false), K64).unwrap();
    let (cut, _) = map.alloc(part(1, 4 << 20, true), 1 << 20).unwrap();
    let (other, _) = map.alloc(part(2, 3 * K64, false), K64).unwrap();
    assert_eq!(map.page(1, (2 << 20) + 5 * K64), Some(Target { slot: big, at: (5 * K64) as u32 }));
    assert_eq!(map.page(1, (2 << 20) + 5 * K64 + 12), Some(Target { slot: big, at: (5 * K64 + 12) as u32 }), "any byte");
    assert_eq!(map.page(1, 3 * K64), Some(Target { slot: page, at: 0 }));
    assert_eq!(map.page(1, 3 * K64 + 40), Some(Target { slot: page, at: 40 }));
    assert_eq!(map.page(2, 3 * K64), Some(Target { slot: other, at: 0 }), "the same offset in another section");
    assert_eq!(map.page(1, 4 * K64), None, "no part");
    assert_eq!(map.page(3, 3 * K64), None, "no such section");
    assert_eq!(map.page(1, (4 << 20) + 15 * K64), Some(Target { slot: cut, at: (15 * K64) as u32 }));
    assert_eq!(map.page(1, (4 << 20) + 16 * K64), None, "past the part cut at the section's end");
}

/// A slot with a card block in its part is not let go (refused, counted)
/// until every pin is undone.
#[test]
fn a_pinned_slot_is_not_released() {
    let mut map = Map::new(SLOTS);
    let (a, _) = map.alloc(part(1, 0, true), 2 << 20).unwrap();
    assert!(map.pin(a) && map.pin(a));
    assert_eq!(map.release(a, 1), Err(Refused::Pinned));
    assert!(map.unpin(a));
    assert_eq!(map.release(a, 1), Err(Refused::Pinned), "one block still lies in it");
    assert!(map.unpin(a));
    assert!(!map.unpin(a), "not pinned");
    assert_eq!(map.counts().pinned, 2);
    assert_eq!(map.release(a, 1), Ok(a.generation + 1));
    assert!(!map.unpin(a), "stale");
}

/// A section gone lets go of its slots, pinned ones too (counted), and of no
/// other section's or twin's; they come back when its last plan is done.
#[test]
fn a_section_gone_lets_go_of_its_slots_only() {
    let mut map = Map::new(SLOTS);
    let (low, _) = map.alloc(part(0, 0, false), K64).unwrap();
    let (a, _) = map.alloc(part(1, 0, true), 2 << 20).unwrap();
    let (b, _) = map.alloc(part(1, 70 * K64, false), K64).unwrap();
    let (c, _) = map.alloc(part(2, 0, true), 2 << 20).unwrap();
    let (d, _) = map.alloc(Key::Twin(1), K64).unwrap();
    assert!(map.pin(b));
    let mut gone = map.section_gone(1, 4);
    gone.sort_unstable();
    assert_eq!(gone, vec![(a.index, a.generation + 1), (b.index, b.generation + 1)]);
    assert_eq!(map.counts().gone_pinned, 1, "b was pinned: the settle at unmap must keep this at 0");
    assert_eq!((map.page(1, 0), map.page(1, 70 * K64)), (None, None));
    assert_eq!(map.page(0, 0).map(|t| t.slot), Some(low));
    assert_eq!(map.page(2, K64), Some(Target { slot: c, at: K64 as u32 }));
    assert_eq!(map.get(&Key::Twin(1)), Some(d));
    assert_eq!(map.section_gone(1, 4), Vec::new(), "nothing left of it");
    assert_eq!(map.reclaim(3), Vec::<u32>::new());
    let mut back = map.reclaim(4);
    back.sort_unstable();
    assert_eq!(back, vec![a.index, b.index]);
}

/// Slots let go after different plans come back each when its own plan is
/// done, whatever order they were let go in; the lowest is given out first.
#[test]
fn a_slot_comes_back_only_when_its_last_plan_is_done() {
    let mut map = Map::new(SLOTS);
    let (a, _) = map.alloc(Key::Twin(1), K64).unwrap();
    let (b, _) = map.alloc(Key::Twin(2), K64).unwrap();
    map.release(a, 5).unwrap();
    map.release(b, 3).unwrap();
    assert_eq!(map.reclaim(2), Vec::<u32>::new());
    assert_eq!(map.reclaim(4), vec![b.index]);
    assert_eq!(map.counts().retiring, 1);
    assert_eq!(map.reclaim(5), vec![a.index]);
    assert_eq!(map.counts().retiring, 0);
    assert_eq!(map.alloc(Key::Twin(3), K64).unwrap().0.index, 0);
    assert_eq!(map.alloc(Key::Twin(4), K64).unwrap().0.index, 1);
}

// On a device.

/// Reads (and with `store`, first stores `value ^ i`) one dword through the
/// table per read: slot, generation, byte offset in the view, unused. A read
/// whose generation is not its slot's generation word goes through nothing.
/// Out, per read: the dword and 1, or 0 and 2.
const PROBE: &str = r#"
#define RS "RootConstants(num32BitConstants=4, b0), DescriptorTable(UAV(u0, space=1, numDescriptors=8192, flags=DESCRIPTORS_VOLATILE)), SRV(t0), SRV(t1), UAV(u1)"
cbuffer Probe : register(b0) {
    uint n;
    uint store;
    uint value;
    uint unused;
};
RWByteAddressBuffer slots[8192] : register(u0, space1);
ByteAddressBuffer reads : register(t0);
ByteAddressBuffer generations : register(t1);
RWByteAddressBuffer outbuf : register(u1);
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint i = id.x;
    if (i >= n) return;
    uint4 r = reads.Load4(i * 16u);
    if (r.x >= 8192u || generations.Load(r.x * 4u) != r.y) {
        outbuf.Store2(i * 8u, uint2(0u, 2u));
        return;
    }
    if (store != 0u) slots[NonUniformResourceIndex(r.x)].Store(r.z, value ^ i);
    outbuf.Store2(i * 8u, uint2(slots[NonUniformResourceIndex(r.x)].Load(r.z), 1u));
}
"#;

#[test]
fn the_probe_pass_compiles_with_the_tables_size() {
    assert!(PROBE.contains(&format!("numDescriptors={SLOTS},")) && PROBE.contains(&format!("slots[{SLOTS}]")));
    crate::host::compile(PROBE, s!("main"), s!("cs_5_1")).expect("FXC takes the probe");
}

struct Probe {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

impl Probe {
    fn new(device: &ID3D12Device) -> Probe {
        let (root, pso) = super::super::pipeline(device, PROBE, s!("main"), "inplace_land slots probe").expect("the probe pass");
        Probe { root, pso }
    }

    /// # Safety
    /// An open list of ours; the buffers and the table live until it has run.
    unsafe fn record(&self, list: &ID3D12GraphicsCommandList, slots: &Slots, n: u32, store: Option<u32>, reads: u64, out: u64, stamps: Option<&ID3D12QueryHeap>) {
        let constants = [n, u32::from(store.is_some()), store.unwrap_or(0), 0];
        // SAFETY: the caller's.
        unsafe {
            list.SetComputeRootSignature(&self.root);
            list.SetPipelineState(&self.pso);
            list.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
            slots.bind_table(list, 1);
            list.SetComputeRootShaderResourceView(2, reads);
            list.SetComputeRootShaderResourceView(3, slots.generations());
            list.SetComputeRootUnorderedAccessView(4, out);
            if let Some(q) = stamps {
                list.EndQuery(q, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            }
            list.Dispatch(n.div_ceil(64), 1, 1);
            if let Some(q) = stamps {
                list.EndQuery(q, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            }
        }
    }
}

/// The reads in a buffer the card reads, where they come out, and the PC's
/// copy of that.
struct Reads {
    n: u32,
    reads: ID3D12Resource,
    out: ID3D12Resource,
    back: ID3D12Resource,
    back_at: *mut u8,
}

impl Reads {
    fn new(rig: &Rig, reads: &[[u32; 4]]) -> Reads {
        let n = reads.len() as u32;
        let (buffer, at) = shared(&rig.device, u64::from(n) * 16);
        for (i, r) in reads.iter().enumerate() {
            // SAFETY: inside the mapping.
            unsafe { at.add(i * 16).cast::<[u32; 4]>().write_unaligned(*r) };
        }
        let (back, back_at) = shared(&rig.device, u64::from(n) * 8);
        Reads { n, reads: buffer, out: card(&rig.device, u64::from(n) * 8), back, back_at }
    }

    /// # Safety
    /// As [`Probe::record`].
    unsafe fn record(&self, list: &ID3D12GraphicsCommandList, probe: &Probe, slots: &Slots, store: Option<u32>, stamps: Option<&ID3D12QueryHeap>) {
        // SAFETY: the caller's; live buffers.
        unsafe { probe.record(list, slots, self.n, store, self.reads.GetGPUVirtualAddress(), self.out.GetGPUVirtualAddress(), stamps) };
    }

    /// What came out of the last run (copied back now).
    fn got(&self, rig: &mut Rig) -> Vec<[u32; 2]> {
        // SAFETY: our list; live buffers (promoted from common, decayed after each run).
        rig.run(|list| unsafe { list.CopyBufferRegion(&self.back, 0, &self.out, 0, u64::from(self.n) * 8) });
        // SAFETY: inside the mapping; the copy has run.
        (0..self.n as usize).map(|i| unsafe { std::ptr::read_volatile(self.back_at.add(i * 8).cast::<[u32; 2]>()) }).collect()
    }
}

/// One run of the probe over `reads`.
fn probe_once(rig: &mut Rig, probe: &Probe, slots: &Slots, reads: &[[u32; 4]], store: Option<u32>) -> Vec<[u32; 2]> {
    let r = Reads::new(rig, reads);
    // SAFETY: our list; the buffers and the table outlive the run.
    rig.run(|list| unsafe { r.record(list, probe, slots, store, None) });
    r.got(rig)
}

fn record(t: Target) -> [u32; 4] {
    let [slot, generation, at] = t.words();
    [slot, generation, at, 0]
}

/// The software adapter's rig; `None` (said) without one.
fn warp() -> Option<Rig> {
    let rig = Rig::new();
    if rig.is_none() {
        eprintln!("SKIPPED: no software adapter");
    }
    rig
}

/// The table on the rig's device; `None` (said) below binding tier 3.
fn table(rig: &Rig) -> Option<Slots> {
    match Slots::new(&rig.device, &|size| Some(shared(&rig.device, size))) {
        Ok(slots) => Some(slots),
        Err(e) if e.code() == windows::Win32::Graphics::Dxgi::DXGI_ERROR_UNSUPPORTED => {
            eprintln!("SKIPPED: {}", e.message());
            None
        }
        Err(e) => panic!("the slot table: {e}"),
    }
}

/// Dword `d` of a buffer filled for `tag`.
fn pattern(tag: u32, d: u32) -> u32 {
    (tag << 28) ^ (d.wrapping_mul(2_654_435_761) >> 4)
}

/// The tag [`commit`] fills page `k` with.
fn tag(k: usize) -> u32 {
    ((k as u32) & 0xF) ^ 0x5
}

fn fill(at: *mut u8, bytes: u64, tag: u32) {
    for d in 0..(bytes / 4) as u32 {
        // SAFETY: inside the caller's mapping.
        unsafe { at.cast::<u32>().add(d as usize).write_volatile(pattern(tag, d)) };
    }
}

fn dword(at: *const u8, offset: u64) -> u32 {
    // SAFETY: inside the caller's mapping; the card is idle.
    unsafe { std::ptr::read_volatile(at.add(offset as usize).cast::<u32>()) }
}

/// On the software adapter, with buffers of the PC's memory bound as a part
/// and a twin: both read and stored through the table; once let go, the
/// same record goes through nothing on the card at once (nothing stored);
/// once its plan is done, the slot is a null view (reads 0, stores dropped);
/// given out again, it shows the new buffer under the next generation, and
/// the old record still goes through nothing.
#[test]
fn warp_a_released_slot_is_never_stored_through_and_comes_back_with_a_new_generation() {
    let Some(mut rig) = warp() else { return };
    let Some(mut slots) = table(&rig) else { return };
    // SAFETY: a plain query.
    assert_eq!(unsafe { slots.heap().GetDesc() }.NumDescriptors, SLOTS);
    let probe = Probe::new(&rig.device);
    let (a, a_at) = shared(&rig.device, K64);
    let (b, b_at) = shared(&rig.device, K64);
    fill(a_at, K64, 0xA);
    fill(b_at, K64, 0xB);
    let sa = slots.bind(part(7, 0, false), &a, K64).unwrap();
    let sb = slots.bind(Key::Twin(99), &b, K64).unwrap();
    assert_eq!(slots.bind(part(7, 0, false), &a, K64), Ok(sa), "bound once");
    assert_eq!(slots.map().get(&Key::Twin(99)), Some(sb));
    assert!(slots.pin(sb) && slots.unpin(sb));
    let ta = slots.page(7, 0x40).unwrap();
    assert_eq!(ta, Target { slot: sa, at: 0x40 });
    let tb = slots.target(sb, 0x80).unwrap();
    let reads = [record(ta), record(tb)];
    assert_eq!(probe_once(&mut rig, &probe, &slots, &reads, None), vec![[pattern(0xA, 0x10), 1], [pattern(0xB, 0x20), 1]]);
    assert_eq!(probe_once(&mut rig, &probe, &slots, &reads, Some(0x5000_0000)), vec![[0x5000_0000, 1], [0x5000_0001, 1]]);
    assert_eq!((dword(a_at, 0x40), dword(b_at, 0x80)), (0x5000_0000, 0x5000_0001), "stored through while bound");
    // Let go: the same record goes through nothing, at once.
    slots.release(sa, 3).unwrap();
    assert_eq!(slots.page(7, 0x40), None);
    assert_eq!(probe_once(&mut rig, &probe, &slots, &reads, Some(0x6000_0000)), vec![[0, 2], [0x6000_0001, 1]]);
    assert_eq!(dword(a_at, 0x40), 0x5000_0000, "nothing stored through the slot let go");
    // Not back before plan 3 is done; then a null view.
    assert_eq!(slots.reclaim(2), 0);
    assert_eq!(slots.reclaim(3), 1);
    let now = [sa.index, sa.generation + 1, 0x40, 0];
    assert_eq!(probe_once(&mut rig, &probe, &slots, &[now], Some(0x7000_0000)), vec![[0, 1]], "a null view: reads 0, the store dropped");
    assert_eq!(dword(a_at, 0x40), 0x5000_0000);
    // Given out again.
    let (c, c_at) = shared(&rig.device, K64);
    fill(c_at, K64, 0xC);
    let sc = slots.bind(part(8, 0, false), &c, K64).unwrap();
    assert_eq!(sc, Slot { index: sa.index, generation: sa.generation + 2 });
    let tc = slots.page(8, 0x40).unwrap();
    assert_eq!(probe_once(&mut rig, &probe, &slots, &[record(ta), record(tc)], None), vec![[0, 2], [pattern(0xC, 0x10), 1]]);
    let n = slots.counts();
    assert_eq!((n.live, n.bound, n.reclaimed), (2, 3, 1));
    drop((a, b, c));
    eprintln!("software adapter ({}): 6 probe runs through the table, a released slot stored through 0 times, {n:?}", rig.name);
}

/// A section of `bytes` (made reserved or committed) and our view of all of
/// it, as `crate::inplace::beside` maps it: handle, view.
fn section(bytes: usize, committed: bool) -> (usize, usize) {
    let invalid = windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    let kind = if committed { mem::SEC_COMMIT } else { mem::SEC_RESERVE };
    // SAFETY: a section and a view of the test's own.
    unsafe {
        let handle = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | kind, 0, bytes as u32, std::ptr::null());
        assert!(!handle.is_null());
        let view = mem::MapViewOfFile(handle, mem::FILE_MAP_WRITE, 0, 0, bytes);
        assert!(!view.Value.is_null());
        (handle as usize, view.Value as usize)
    }
}

/// Commits page `k` of a reserved view and fills it for `k`.
fn commit(base: usize, k: usize) {
    let at = base + k * K64 as usize;
    // SAFETY: a page of the test's own view of its section.
    let done = unsafe { mem::VirtualAlloc(at as *const _, K64 as usize, mem::MEM_COMMIT, mem::PAGE_READWRITE) };
    assert!(!done.is_null(), "page {k} committed");
    fill(at as *mut u8, K64, tag(k));
}

/// Where in page `k` its read is, in bytes.
fn spot(k: usize) -> u64 {
    ((k as u64 * 1031) % (K64 / 4)) * 4
}

/// The dword at [`spot`] of page `k`, as [`commit`] filled it.
fn expected(k: usize) -> u32 {
    pattern(tag(k), (spot(k) / 4) as u32)
}

/// Unmaps our view once nothing holds it any more (a heap lets go of it a
/// moment after its last reference); the error if it never does in 5 s.
fn unmap(view: usize) -> Result<(), u32> {
    let began = Instant::now();
    loop {
        // SAFETY: a view of the test's own.
        if unsafe { mem::UnmapViewOfFile(mem::MEMORY_MAPPED_VIEW_ADDRESS { Value: view as *mut _ }) } != 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
        if began.elapsed() > Duration::from_secs(5) {
            return Err(error);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn close(handle: usize) {
    // SAFETY: the test's own handle.
    unsafe { windows_sys::Win32::Foundation::CloseHandle(handle as _) };
}

/// On the software adapter, a reserved section as the title's page pool is
/// made, pages 0, 1, 5 and all of its second 2 MiB committed: the part cache
/// opens the three pages alone and the second 2 MiB whole; each is bound to
/// a slot by its key, and a read in each committed page through the page map
/// finds the page's bytes. The section goes with one slot pinned (counted):
/// the card sees every slot of it stale at once, and once the parts and what
/// the slots held are dropped our view unmaps (no error 87).
#[test]
fn warp_parts_are_read_through_the_page_map_and_a_section_gone_gives_the_view_back() {
    let Some(mut rig) = warp() else { return };
    if rig.device.cast::<ID3D12Device13>().is_err() {
        eprintln!("SKIPPED: no ID3D12Device13: parts cannot be opened");
        return;
    }
    let Some(mut slots) = table(&rig) else { return };
    const BYTES: usize = 4 << 20;
    let (handle, base) = section(BYTES, false);
    let committed: Vec<usize> = [0usize, 1, 5].into_iter().chain(32..64).collect();
    for &k in &committed {
        commit(base, k);
    }
    let mut parts = Parts::default();
    let mut opens = 64;
    for &k in &committed {
        let at = PageAt { section: handle, offset: k as u64 * K64, base, section_bytes: BYTES as u64 };
        assert!(matches!(parts.get(&rig.device, at, &mut opens, &|_| true), Got::Opened | Got::Open), "page {k}");
    }
    let mut keys: Vec<(usize, u64, bool)> = parts.open_parts().map(|(key, _)| key).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec![(handle, 0, false), (handle, K64, false), (handle, 5 * K64, false), (handle, 2 << 20, true)]);
    assert!(parts.refusals().iter().any(|&(what, _, n)| what == REFUSED_BIG && n == 1), "the first 2 MiB refused once: {:?}", parts.refusals());
    for (key, p) in parts.open_parts() {
        slots.bind_part(key, p).unwrap();
    }
    assert_eq!(slots.counts().live, 4);
    assert_eq!(slots.page(handle, 3 * K64), None, "a page never committed has no slot");
    let whole = slots.page(handle, 2 << 20).unwrap().slot;
    assert!(committed[3..].iter().all(|&k| slots.page(handle, k as u64 * K64).unwrap().slot == whole), "one slot for the 2 MiB part");
    let reads: Vec<[u32; 4]> = committed.iter().map(|&k| record(slots.page(handle, k as u64 * K64 + spot(k)).unwrap())).collect();
    let probe = Probe::new(&rig.device);
    let got = probe_once(&mut rig, &probe, &slots, &reads, None);
    for (i, &k) in committed.iter().enumerate() {
        assert_eq!(got[i], [expected(k), 1], "page {k}");
    }
    // The section goes, with a card block still in page 0's part.
    assert!(slots.pin(slots.page(handle, 0).unwrap().slot));
    let held = slots.section_gone(handle, 1);
    assert_eq!((held.len(), slots.counts().gone_pinned, slots.counts().live), (4, 1, 0));
    assert!(probe_once(&mut rig, &probe, &slots, &reads, Some(1)).iter().all(|r| *r == [0, 2]), "every slot of it stale on the card");
    for &k in &committed {
        assert_eq!(dword((base + k * K64 as usize) as *const u8, spot(k)), expected(k), "page {k} as it was");
    }
    // The parts and what the slots held go (`retire` in the host), then our view.
    let gone = parts.section_gone(handle);
    assert_eq!(gone.len(), 4);
    drop((gone, held));
    assert_eq!(slots.reclaim(1), 4);
    assert_eq!(unmap(base), Ok(()), "our view goes once the parts and what the slots held have");
    close(handle);
    eprintln!("software adapter ({}): {} pages read through 4 part slots, refusals {:?}", rig.name, committed.len(), parts.refusals());
}

// The probe on the card.

/// Whether the game runs now (it would share the card), as `tasklist` says.
fn game_running() -> String {
    match std::process::Command::new("tasklist").args(["/FI", "IMAGENAME eq victory.exe", "/NH"]).output() {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout);
            let lines: Vec<&str> = text.lines().filter(|l| l.to_ascii_lowercase().starts_with("victory.exe")).collect();
            if lines.is_empty() { "no victory.exe running".to_owned() } else { format!("victory.exe RUNNING ({}): {}", lines.len(), lines.join(" | ")) }
        }
        Err(e) => format!("tasklist failed: {e}"),
    }
}

/// Two timestamps and where they are read.
struct Stamps {
    heap: ID3D12QueryHeap,
    back: ID3D12Resource,
    at: *mut u8,
    frequency: u64,
}

impl Stamps {
    fn new(rig: &Rig) -> Stamps {
        let mut heap: Option<ID3D12QueryHeap> = None;
        let desc = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 };
        // SAFETY: plain creation.
        unsafe { rig.device.CreateQueryHeap(&desc, &mut heap).expect("a timestamp heap") };
        let (back, at) = shared(&rig.device, 16);
        Stamps { heap: heap.unwrap(), back, at, frequency: rig.frequency().expect("the queue's timestamp frequency") }
    }

    /// # Safety
    /// An open list of ours, after the two timestamps.
    unsafe fn resolve(&self, list: &ID3D12GraphicsCommandList) {
        // SAFETY: the caller's.
        unsafe { list.ResolveQueryData(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &self.back, 0) };
    }

    /// Milliseconds between the two, once their list has run.
    fn ms(&self) -> f64 {
        // SAFETY: the mapping's 16 bytes; the list that wrote them has run.
        let [t0, t1] = unsafe { std::ptr::read_volatile(self.at.cast::<[u64; 2]>()) };
        t1.saturating_sub(t0) as f64 * 1e3 / self.frequency as f64
    }
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n == 0 {
        0.0
    } else if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

fn hresult(code: i32) -> String {
    format!("0x{:08X} ({})", code as u32, windows::core::HRESULT(code).message())
}

/// REFUTE 2 change 8 (O9): opening title memory in place at the count R6
/// names, on the PC's card. A reserved section of 91 x 2 MiB (182 MiB, as
/// the title's page pool is made), in each 2 MiB every page but the last
/// committed, so the part cache (`Parts::get`, as the host asks) is refused
/// each 2 MiB part and opens 2,821 pages of 64 KiB alone, on our view. Each
/// part is bound to a slot of the table; one dispatch reads one dword of
/// each page through the page map (a different offset in each, checked
/// against what the CPU wrote). Said: what opened, the time to open (all,
/// per part), refusals with their HRESULT, the table's and the binding's
/// time, the dispatch's time (2 to warm up, then 20: submit to fence and
/// timestamps, medians), and every read right.
#[test]
#[ignore = "the card probe: run it by name with --ignored --nocapture"]
fn card_probe_2800_parts_opened_in_place_and_read_through_the_slot_table() {
    const BIG_PARTS: usize = 91;
    const BYTES: usize = BIG_PARTS << 21;
    const WARM: usize = 2;
    const DISPATCHES: usize = 20;
    let mut rig = Rig::on_card().expect("a card");
    eprintln!("card: {}; {}", rig.name, game_running());
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query into a struct of ours of its size.
    unsafe { rig.device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, (&raw mut options).cast(), size_of_val(&options) as u32) }.unwrap();
    eprintln!("resource binding tier {} (3 needed for {SLOTS} views in one table)", options.ResourceBindingTier.0);
    let (handle, base) = section(BYTES, false);
    let pages: Vec<usize> = (0..BIG_PARTS).flat_map(|p| (0..31).map(move |q| p * 32 + q)).collect();
    let began = Instant::now();
    for &k in &pages {
        commit(base, k);
    }
    eprintln!(
        "section: {} MiB reserved, {} pages of 64 KiB committed and written ({:.1} ms); in each 2 MiB the last page left reserved",
        BYTES >> 20,
        pages.len(),
        began.elapsed().as_secs_f64() * 1e3
    );
    // Open, as the host asks the part cache: page by page.
    let mut parts = Parts::default();
    let mut opens = usize::MAX;
    let (mut opened, mut opened_first, mut found, mut refused, mut other) = (Vec::new(), Vec::new(), 0, 0, 0);
    let began = Instant::now();
    for &k in &pages {
        let at = PageAt { section: handle, offset: k as u64 * K64, base, section_bytes: BYTES as u64 };
        let t = Instant::now();
        let got = parts.get(&rig.device, at, &mut opens, &|_| true);
        let ms = t.elapsed().as_secs_f64() * 1e3;
        match got {
            // (The first page of each 2 MiB also asks for the 2 MiB part.)
            Got::Opened if k % 32 == 0 => opened_first.push(ms),
            Got::Opened => opened.push(ms),
            Got::Open => found += 1,
            Got::Refused => refused += 1,
            Got::Budget | Got::Waiting => other += 1,
        }
    }
    let open_ms = began.elapsed().as_secs_f64() * 1e3;
    let (big, small) = parts.open_parts().fold((0usize, 0usize), |(b, s), ((_, _, is_big), _)| if is_big { (b + 1, s) } else { (b, s + 1) });
    let (n_opened, n_first) = (opened.len(), opened_first.len());
    let (most, most_first) = (opened.iter().copied().fold(0.0, f64::max), opened_first.iter().copied().fold(0.0, f64::max));
    let sum: f64 = opened.iter().sum::<f64>() + opened_first.iter().sum::<f64>();
    eprintln!(
        "opened: {} parts ({big} of 2 MiB, {small} of 64 KiB), {found} pages found in a part open, {refused} refused, {other} over budget or waiting; \
         {open_ms:.1} ms in all ({:.3} ms a part opened); a page alone: median {:.3} ms, max {most:.3} ms ({n_opened}); \
         the first page of a 2 MiB (with its 2 MiB refusal): median {:.3} ms, max {most_first:.3} ms ({n_first})",
        big + small,
        sum / (big + small).max(1) as f64,
        median(opened),
        median(opened_first),
    );
    let refusals = parts.refusals();
    if refusals.is_empty() {
        eprintln!("refusals: none");
    }
    for (what, code, n) in &refusals {
        let what = match *what {
            REFUSED_BIG => "a 2 MiB part",
            REFUSED_PAGE => "a 64 KiB page",
            REFUSED_PLACE => "the buffer placed over a part",
            _ => "?",
        };
        eprintln!("refused: {what}, {n} times, HRESULT {}", hresult(*code));
    }
    // The table, and every part bound.
    let t = Instant::now();
    let mut slots = match Slots::new(&rig.device, &|size| Some(shared(&rig.device, size))) {
        Ok(slots) => slots,
        Err(e) => panic!("the slot table refused: HRESULT {} {}", hresult(e.code().0), e.message()),
    };
    let table_ms = t.elapsed().as_secs_f64() * 1e3;
    let t = Instant::now();
    let mut bind_refused: Vec<Refused> = Vec::new();
    for (key, p) in parts.open_parts() {
        if let Err(why) = slots.bind_part(key, p) {
            bind_refused.push(why);
        }
    }
    let bind_ms = t.elapsed().as_secs_f64() * 1e3;
    let n = slots.counts();
    eprintln!(
        "slots: table of {SLOTS} made in {table_ms:.2} ms (null views written); {} bound in {bind_ms:.2} ms ({:.4} ms a slot), refused {} {:?}",
        n.live,
        bind_ms / f64::from(n.live.max(1)),
        bind_refused.len(),
        bind_refused
    );
    // One read in each committed page, through the page map.
    let mut want = Vec::new();
    let mut reads = Vec::new();
    for &k in &pages {
        if let Some(t) = slots.page(handle, k as u64 * K64 + spot(k)) {
            reads.push(record(t));
            want.push([expected(k), 1]);
        }
    }
    eprintln!("reads: {} of {} pages have a slot", reads.len(), pages.len());
    let probe = Probe::new(&rig.device);
    let r = Reads::new(&rig, &reads);
    let stamps = Stamps::new(&rig);
    let (mut walls, mut gpus) = (Vec::new(), Vec::new());
    for i in 0..WARM + DISPATCHES {
        // SAFETY: our list; the buffers, the parts and the table outlive the run.
        let wall = rig.run_timed(|list| unsafe {
            r.record(list, &probe, &slots, None, Some(&stamps.heap));
            stamps.resolve(list);
        });
        if i >= WARM {
            walls.push(wall);
            gpus.push(stamps.ms());
        }
    }
    let got = r.got(&mut rig);
    let right = got.iter().zip(&want).filter(|(g, w)| g == w).count();
    let (lo, hi) = (walls.iter().copied().fold(f64::MAX, f64::min), walls.iter().copied().fold(0.0, f64::max));
    eprintln!(
        "dispatch: {} reads, {} groups; submit to fence median {:.3} ms ({lo:.3}-{hi:.3}), GPU (timestamps) median {:.4} ms, of {DISPATCHES}; reads right {right} of {}",
        reads.len(),
        reads.len().div_ceil(64),
        median(walls),
        median(gpus),
        reads.len()
    );
    if let Some((i, (g, w))) = got.iter().zip(&want).enumerate().find(|(_, (g, w))| g != w) {
        eprintln!("first wrong read: {i}: got {g:08X?}, wanted {w:08X?}");
    }
    // The section goes: slots, parts, then our view.
    let held = slots.section_gone(handle, 0);
    let gone = parts.section_gone(handle);
    drop((gone, held, slots, r));
    let unmapped = unmap(base);
    close(handle);
    eprintln!("our view unmapped after: {unmapped:?}; after: {}", game_running());
    assert_eq!((big + small, right), (reads.len(), reads.len()), "every part opened has a slot, and every read through it is right");
    assert!(reads.len() >= 2_800, "about 2,800 parts opened: {}", reads.len());
    assert_eq!(unmapped, Ok(()));
}
