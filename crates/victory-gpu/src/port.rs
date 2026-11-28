//! Use the section behind a low graphics reservation as a shader buffer.
//!
//! The heap is opened on a second view of the same pages. Opening on the
//! title's views instead would pin those addresses against unmap and
//! protection changes. There are no uploads, readbacks or compare/hash
//! passes for this buffer. Never use this heap for tile mappings.
//!
//! CPU fills/copies still read title memory. This assumes they read CPU
//! writes, not writes of a flight still in the air: the shared buffer has
//! no copied writer declarations to make those reads wait.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;
use windows_sys::Win32::System::Memory as mem;

use crate::inplace::Placed;

const K64: u64 = 64 << 10;
const LOW: u64 = 1 << 32;
const MIN: u64 = 64 << 20;
const MOST: u64 = 512 << 20;

/// Read once, before any part of the backing or allocation can change.
pub fn port_constants_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_PORT_CONSTANTS").is_ok_and(|v| v.trim() == "1"))
}

fn low(at: u64, len: u64) -> bool {
    len != 0 && at.checked_add(len).is_some_and(|end| end <= LOW)
}

/// Page numbers packed together so the off/overlap paths need one load.
static RESERVED: AtomicU64 = AtomicU64::new(0);
static ACTIVE: AtomicU64 = AtomicU64::new(0);
static PLACE_REFUSALS: AtomicU64 = AtomicU64::new(0);
static PENDING_RETRIES: AtomicU64 = AtomicU64::new(0);
static COPIES_BEFORE_OPEN: AtomicU64 = AtomicU64::new(0);
static COPIES_WHILE_OPEN: AtomicU64 = AtomicU64::new(0);
static SAID: OnceLock<()> = OnceLock::new();

fn packed(at: u64, len: u64) -> u64 {
    ((at + len) / K64) << 32 | (at / K64)
}

fn bounds(p: u64) -> (u64, u64) {
    ((p as u32 as u64) * K64, (p >> 32) * K64)
}

struct Region {
    start: u64,
    heap: ID3D12Heap,
}

// SAFETY: D3D12 buffers and heaps are free-threaded.
unsafe impl Send for Region {}

impl Region {
    fn at(&self, device: &ID3D12Device, start: u64, len: u64) -> Result<Placed, String> {
        let at = start & !(K64 - 1);
        let bytes = (start + len).next_multiple_of(K64) - at;
        // Preserve the logical buffer's alignment relative to FirstElement
        // of structured views. A single buffer starting at the reservation
        // would shift their byte offsets by an unrelated multiple of 64 KiB.
        let buffer = crate::inplace::place(device, &self.heap, at - self.start, bytes)
            .map_err(|e| format!("CreatePlacedResource refused: {e}"))?;
        let bias = start - at;
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() } + bias;
        Ok(Placed { buffer, heap: self.heap.clone(), gpu, bias, port: true })
    }
}

#[derive(Default)]
enum State {
    #[default]
    Unseen,
    Pending,
    Open(Region),
    Refused,
}

static STATE: Mutex<State> = Mutex::new(State::Unseen);

/// HLE has reserved a low graphics placeholder. Ignore small allocations;
/// keep at most one reservation, as the heap pins this much system memory.
pub fn port_constants_register(at: usize, len: usize) {
    let (at, len) = (at as u64, len as u64);
    if !low(at, len) || len < MIN || !port_constants_enabled() {
        return;
    }
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(*state, State::Unseen) {
        return;
    }
    if len > MOST || at % K64 != 0 || len % K64 != 0 {
        refuse(&mut state, "low graphics reservation is not 64 KiB aligned or exceeds 512 MiB");
        return;
    }
    *state = State::Pending;
    RESERVED.store(packed(at, len), Ordering::Release);
}

/// The chosen reservation if it contains the mapping or shadow request.
pub fn port_constants_range(at: usize, len: usize) -> Option<(usize, usize)> {
    let p = RESERVED.load(Ordering::Acquire);
    let (start, end) = bounds(p);
    (p != 0 && len != 0 && start <= at as u64 && (at as u64).saturating_add(len as u64) <= end)
        .then(|| (start as usize, (end - start) as usize))
}

fn say_refused(reason: &str) {
    SAID.get_or_init(|| tracing::warn!(target: "victory_gpu::host", "port 1: not in place: {reason}"));
}

fn refuse(state: &mut State, reason: &str) {
    *state = State::Refused;
    RESERVED.store(0, Ordering::Release);
    say_refused(reason);
}

/// XMem cannot order the slices without changing already-observed backing.
pub fn port_constants_refuse(reason: &str) {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if matches!(*state, State::Pending) {
        refuse(&mut state, reason);
    }
}

/// Try only before constructing a shadow, so a refusal keeps its old path.
pub(crate) fn place_for(start: u64, len: u64, window: bool) -> Option<Placed> {
    if !low(start, len) {
        return None;
    }
    let Some((at, bytes)) = port_constants_range(start as usize, len as usize) else {
        if !window && len >= MIN && port_constants_enabled() {
            let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(*state, State::Unseen) {
                refuse(&mut state, "no recognized low graphics reservation contains the buffer (check XMem reservation kind)");
            }
        }
        return None;
    };
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let result = match &*state {
        State::Open(region) => {
            // Placement uses our view only. The caller still holds its
            // shadow table through insertion; forget retires this state
            // before taking either table to remove the placed shadows.
            match crate::host::host().and_then(|host| region.at(&host.device, start, len).ok()) {
                Some(placed) => Ok(placed),
                None => {
                    PLACE_REFUSALS.fetch_add(1, Ordering::Relaxed);
                    return None;
                }
            }
        }
        State::Pending => {
            // A mapping writer can be waiting for the caller's table or
            // STATE. Try only; if busy this lookup copies, but a later one
            // may still import. Hold the permit through ACTIVE publication.
            let Some(_reading) = crate::watch::reading_range_now(at, bytes) else {
                PENDING_RETRIES.fetch_add(1, Ordering::Relaxed);
                return None;
            };
            #[cfg(feature = "diagnostics")]
            if crate::replay::record::on() {
                refuse(&mut state, "capture cannot recreate a heap opened from title memory");
                return None;
            }
            let make = crate::host::host().ok_or_else(|| "no host device".to_owned()).and_then(|host| {
                let (region, view, ms) = open_region(&host.device, at as u64, bytes as u64)?;
                match region.at(&host.device, start, len) {
                    // Keep the successful view for the process: lists and
                    // descriptors can outlive the region.
                    Ok(placed) => Ok((region, placed, ms)),
                    Err(error) => {
                        drop(region);
                        unmap(view);
                        Err(error)
                    }
                }
            });
            match make {
                Ok((region, placed, ms)) => {
                    *state = State::Open(region);
                    ACTIVE.store(packed(at as u64, bytes as u64), Ordering::Release);
                    SAID.get_or_init(|| {
                        let mib = bytes as f64 / (1 << 20) as f64;
                        tracing::info!(target: "victory_gpu::host", "port 1: the title's low graphics reservation {at:#x}+{bytes:#x} is in place ({mib:.1} MiB, heap opened in {ms:.2} ms)");
                    });
                    Ok(placed)
                }
                Err(reason) => Err(reason),
            }
        }
        _ => return None,
    };
    match result {
        Ok(placed) => Some(placed),
        Err(reason) => {
            refuse(&mut state, &reason);
            None
        }
    }
}

/// Import the complete reservation on a view we own, then place each
/// logical resource at its aligned offset in the shared heap.
fn open_region(device: &ID3D12Device, start: u64, bytes: u64) -> Result<(Region, mem::MEMORY_MAPPED_VIEW_ADDRESS, f64), String> {
    let d13 = device.cast::<ID3D12Device13>().map_err(|e| format!("ID3D12Device13 is unavailable: {e}"))?;
    let view = crate::inplace::map_port_view(start as usize, bytes as usize)?;
    if !committed(view.Value as usize, bytes as usize) {
        unmap(view);
        return Err("section pages are not all committed in the secondary view".into());
    }
    let mark = std::time::Instant::now();
    // SAFETY: an aligned, committed section view of our own, kept below.
    let heap = match unsafe { d13.OpenExistingHeapFromAddress1(view.Value.cast_const(), bytes as usize) } {
        Ok(heap) => heap,
        Err(e) => {
            unmap(view);
            return Err(format!("OpenExistingHeapFromAddress1 refused: {e}"));
        }
    };
    let ms = mark.elapsed().as_secs_f64() * 1000.0;
    Ok((Region { start, heap }, view, ms))
}

fn unmap(view: mem::MEMORY_MAPPED_VIEW_ADDRESS) {
    // SAFETY: our secondary view after a refusal, with no surviving heap.
    unsafe { mem::UnmapViewOfFile(view) };
}

fn committed(at: usize, len: usize) -> bool {
    let mut here = at;
    while here < at + len {
        // SAFETY: a plain out parameter filled by VirtualQuery.
        let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { mem::VirtualQuery(here as *const _, &mut info, size_of_val(&info)) } == 0 || info.State != mem::MEM_COMMIT {
            return false;
        }
        let next = (info.BaseAddress as usize).saturating_add(info.RegionSize);
        if next <= here {
            return false;
        }
        here = next;
    }
    true
}

fn overlaps(p: u64, at: usize, len: usize) -> bool {
    let (first, end) = bounds(p);
    len != 0 && (at as u64) < end && (at as u64).saturating_add(len as u64) > first
}

/// Called by the shadow table just before publishing a copied backing.
/// Count successful fallback allocations, not cache hits or refused copies.
/// Only fully contained ranges count; a loose window at an edge is separate.
pub(crate) fn copied(start: u64, len: u64) {
    if port_constants_range(start as usize, len as usize).is_none() {
        return;
    }
    let state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    match &*state {
        State::Pending => COPIES_BEFORE_OPEN.fetch_add(1, Ordering::Relaxed),
        State::Open(_) => COPIES_WHILE_OPEN.fetch_add(1, Ordering::Relaxed),
        _ => 0,
    };
}

/// Card-step and placed-copy planners must not pick another backing for
/// reads/writes touching the imported bytes.
pub(crate) fn intersects(at: usize, len: usize) -> bool {
    overlaps(ACTIVE.load(Ordering::Relaxed), at, len)
}

pub(crate) fn copy_intersects(dst: usize, src: usize, len: usize) -> bool {
    let active = ACTIVE.load(Ordering::Relaxed);
    active != 0 && (overlaps(active, src, len) || overlaps(active, dst, len))
}

/// A change in any view drops the import as a whole. Old lists keep the
/// resources and view, but a new lookup must not reuse any of those shadows.
pub(crate) fn forget(at: usize, len: usize) -> Option<(usize, usize)> {
    let p = ACTIVE.load(Ordering::Acquire);
    if !overlaps(p, at, len) {
        return None;
    }
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(*state, State::Open(_)) {
        return None;
    }
    ACTIVE.store(0, Ordering::Release);
    refuse(&mut state, "the low graphics reservation was remapped");
    tracing::info!(target: "victory_gpu::host", "port 1: the low graphics reservation was remapped; future lookups use copies");
    let (first, end) = bounds(p);
    Some((first as usize, (end - first) as usize))
}

#[cfg(feature = "diagnostics")]
pub(crate) use stats::{cpu_read, log, submission};

#[cfg(feature = "diagnostics")]
mod stats {
    use super::*;
    use std::cell::Cell;

    // 0: outside a submission, 1: submitting, 2: read the range.
    thread_local! { static SUBMISSION: Cell<u8> = const { Cell::new(0) }; }
    static READS: AtomicU64 = AtomicU64::new(0);
    static SUBMISSIONS: AtomicU64 = AtomicU64::new(0);

    pub(crate) struct Submission(Option<u8>);

    pub(crate) fn submission() -> Submission {
        Submission(port_constants_enabled().then(|| SUBMISSION.replace(1)))
    }

    impl Drop for Submission {
        fn drop(&mut self) {
            if let Some(was) = self.0 {
                if SUBMISSION.replace(was) == 2 {
                    SUBMISSIONS.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    pub(crate) fn cpu_read(at: usize, len: usize) {
        if intersects(at, len) {
            READS.fetch_add(1, Ordering::Relaxed);
            if SUBMISSION.get() == 1 {
                SUBMISSION.set(2);
            }
        }
    }

    pub(crate) fn log(frames: f64) {
        if !port_constants_enabled() {
            return;
        }
        let used = ACTIVE.load(Ordering::Relaxed) != 0;
        let reads = READS.swap(0, Ordering::Relaxed);
        let submits = SUBMISSIONS.swap(0, Ordering::Relaxed);
        let refused = PLACE_REFUSALS.load(Ordering::Relaxed);
        let retries = PENDING_RETRIES.load(Ordering::Relaxed);
        let before = COPIES_BEFORE_OPEN.load(Ordering::Relaxed);
        let mixed = COPIES_WHILE_OPEN.load(Ordering::Relaxed);
        tracing::info!(target: "victory_gpu::host", "port 1 per frame: shared={used}, shared backing bytes sent up=0 fetched back=0, CPU read attempts={:.1}, submissions with a CPU read={:.2}; since start: subsequent placement refusals={refused}, pending retries={retries}, copies made before the import opened={before}, copies made over imported bytes={mixed}", reads as f64 / frames, submits as f64 / frames);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_only_wants_nonempty_reservations_wholly_below_4_gib() {
        assert!(low(0x3431_0000, 0xb9_00000));
        assert!(!low(0xffff_0000, 0x2_0000));
        assert!(!low(0xe_1c80_0000, 0x1000));
        assert!(!low(u64::MAX, 2));
        assert!(!low(K64, 0));
    }

    #[test]
    #[ignore = "requires Windows D3D12 with Device13 and section-address heap import"]
    fn port_reserved_section_is_coherent_through_a_secondary_view() {
        let _turn = crate::indirect::tests::warp_turn();
        let device = crate::inplace::tests::warp().expect("WARP device");
        let k = K64 as usize;
        // SAFETY: the test owns the section and both title views for the
        // lifetime of every CPU and GPU access in this block.
        unsafe {
            let process = windows_sys::Win32::System::Threading::GetCurrentProcess();
            let section = mem::CreateFileMappingW(
                windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE,
                std::ptr::null(),
                mem::PAGE_READWRITE | mem::SEC_RESERVE,
                0,
                (8 * k) as u32,
                std::ptr::null(),
            );
            assert!(!section.is_null());
            let hole = mem::VirtualAlloc2(
                process, std::ptr::null_mut(), 8 * k, mem::MEM_RESERVE | mem::MEM_RESERVE_PLACEHOLDER,
                mem::PAGE_NOACCESS, std::ptr::null_mut(), 0,
            ).cast::<u8>();
            assert!(!hole.is_null());
            assert_ne!(mem::VirtualFree(hole.cast(), 3 * k, mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER), 0);
            let mut views = Vec::new();
            for (page, n) in [(0, 3), (3, 5)] {
                let view = mem::MapViewOfFile3(
                    section, process, hole.add(page * k).cast(), (page * k) as u64, n * k,
                    mem::MEM_REPLACE_PLACEHOLDER, mem::PAGE_READWRITE, std::ptr::null_mut(), 0,
                );
                assert!(!view.Value.is_null(), "{}", std::io::Error::last_os_error());
                assert!(!mem::VirtualAlloc(view.Value, n * k, mem::MEM_COMMIT, mem::PAGE_READWRITE).is_null());
                crate::inplace::title_memory_view(view.Value as usize, n * k, section as usize, (page * k) as u64);
                views.push(view);
            }
            let base = hole as u64;
            let (region, secondary, _) = open_region(&device, base, 8 * k as u64).expect("section-address heap");
            let start = base + k as u64 + 0x40;
            let len = 5 * k;
            let placed = region.at(&device, start, len as u64).expect("placed buffer");
            assert_eq!(placed.bias, 0x40);
            let mut rig = crate::inplace::Rig::new(&device).unwrap();
            for (i, b) in std::slice::from_raw_parts_mut(start as *mut u8, len).iter_mut().enumerate() {
                *b = (i * 7 + 3) as u8;
            }
            assert_eq!(rig.fetch(&placed.buffer, placed.bias, len).unwrap(), std::slice::from_raw_parts(start as *const u8, len));
            rig.store(&placed.buffer, placed.bias + 3 * k as u64, &[0x5a; 256]).unwrap();
            assert_eq!(std::slice::from_raw_parts((start as usize + 3 * k) as *const u8, 256), &[0x5a; 256]);
            let second = region.at(&device, base + 7 * k as u64, 100).expect("second placed buffer");
            assert_eq!(second.heap.as_raw(), placed.heap.as_raw());
            assert_eq!(second.bias, 0);
            for view in views {
                assert_ne!(mem::UnmapViewOfFile2(process, view, mem::MEM_PRESERVE_PLACEHOLDER), 0);
            }
            crate::inplace::views_gone(base as usize, 8 * k);
            mem::VirtualFree(hole.cast(), 0, mem::MEM_RELEASE);
            mem::VirtualFree(hole.add(3 * k).cast(), 0, mem::MEM_RELEASE);
            windows_sys::Win32::Foundation::CloseHandle(section);
            assert_eq!(rig.fetch(&placed.buffer, placed.bias + 3 * k as u64, 256).unwrap(), &[0x5a; 256]);
            drop((rig, placed, second, region));
            unmap(secondary);
        }
    }
}
