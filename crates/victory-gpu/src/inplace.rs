//! Title memory as the card's own memory: a host heap opened on memory
//! the title already has, and a buffer placed in it, so that shaders read
//! and write the title's bytes themselves and no host copy stands between
//! (the console's one memory). This file holds the two openings Direct3D
//! has, a probe that says what this PC's driver makes of them
//! (`VICTORY_INPLACE_PROBE`), and a census of which title memory could be
//! opened.
//!
//! What the Direct3D runtime and the kernel answer, measured on this PC
//! with the software adapter (the rules are theirs, not the adapter's;
//! what the card's driver adds is what the probe is for):
//!
//! - `OpenExistingHeapFromAddress` takes the base address of a whole
//!   `VirtualAlloc` allocation and nothing inside it; every page must be
//!   committed and have one protection. Opening locks every page into the
//!   PC's memory at once (256 MiB never touched: 70 ms and 256 MB of
//!   working set).
//! - `OpenExistingHeapFromAddress1` (`ID3D12Device13`) takes any committed
//!   part of an allocation, with the same rule for its pages; parts may
//!   overlap, and the whole may be opened beside them. It also takes a
//!   committed view of a section.
//! - `OpenExistingHeapFromFileMapping` takes a section made with
//!   `SEC_COMMIT` and refuses one made with `SEC_RESERVE` (how `xmem`
//!   makes the title's page pool today). The heap is the section, not a
//!   view of it: views may be unmapped, mapped elsewhere or made
//!   read-only, and the section's handle closed, with the heap alive.
//!   Opening it locks nothing (256 MiB: 0.2 ms, no working set).
//! - The heap is a custom heap in the PC's memory (write-back pages, pool
//!   L0), shared and cross-adapter shared, 64 KiB aligned. A buffer in it
//!   must have `ALLOW_CROSS_ADAPTER`; unordered access beside it is taken.
//!   A texture must be row-major with one level. Tile mappings into such
//!   a heap are refused and REMOVE THE DEVICE: never call them.
//! - While a heap opened from an address stands, the title cannot
//!   decommit, release or protect the pages in it (`VirtualFree` and
//!   `VirtualProtect` fail with error 87), nor unmap a view in it. Pages
//!   outside the opened part are free to change.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Interface, s};
use windows_sys::Win32::System::Memory as mem;

/// The unit heaps and placed buffers are cut on, and the console's page.
const K64: usize = 64 << 10;
/// The host's write watching (not in windows-sys' memory module).
const MEM_WRITE_WATCH: u32 = 0x20_0000;

/// `VICTORY_INPLACE_PROBE`: 0 (unset) nothing; 1 the probe on memory of
/// its own at the first sweep, and the census 30 and 150 seconds later;
/// 2 also opens one part of the title's own memory for a moment at the
/// first census.
pub(crate) fn probe_level() -> u8 {
    static LEVEL: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| std::env::var("VICTORY_INPLACE_PROBE").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0))
}

/// `VICTORY_INPLACE`: 0 (unset) off. 1: a window of title memory outside
/// buffers that lies in private memory committed whole is not copied: a
/// part of the title's allocation is opened as a host heap and the window
/// is a buffer placed over it ([`place_for`]). 2: title buffers too,
/// except the big ones in the card's memory.
///
/// What stage 1 covers is private memory (`XMemVirtualAlloc`'s). View
/// memory (the page pool) is turned down here: its section is made
/// reserved, which the host refuses, and what a view shows changes when
/// the title maps pages.
///
/// What it assumes, for 2: nothing reads title memory that a submission
/// not yet run writes through such a buffer. With every submission waited
/// for (the default) that holds; with `VICTORY_LATE_WAIT` it does not,
/// since the flights' rules know shader writes only by the ranges copies
/// declare. Do not combine 2 with late wait.
///
/// shortcut: while a window is in place the title cannot decommit, free
/// or protect its pages (the call fails with error 87; the probe shows
/// it). The title's heaps are allocated once and kept, and nothing of the
/// kind was seen; [`title_memory_freeing`] is there for the runtime to
/// call before such a call once it takes them over.
pub(crate) fn level() -> u8 {
    static LEVEL: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| std::env::var("VICTORY_INPLACE").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0))
}

/// The most title memory in place at once, in bytes
/// (`VICTORY_INPLACE_MB`, 4096): opening locks the pages into the PC's
/// memory, also those the title never touched.
fn most() -> u64 {
    static MOST: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MOST.get_or_init(|| std::env::var("VICTORY_INPLACE_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(4096) << 20)
}

/// In place now: windows and their bytes, title buffers and their bytes;
/// then, since the start: asks turned down because the memory is a view
/// or not private memory committed whole, because the host refused,
/// because of [`most`]; and what was let go because its memory changed.
static STATS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

/// A buffer placed over title memory, and its heap.
pub(crate) struct Placed {
    pub(crate) buffer: ID3D12Resource,
    pub(crate) heap: ID3D12Heap,
    /// The host GPU address of the title memory's first byte.
    pub(crate) gpu: u64,
    /// Bytes from the buffer's first byte to the title memory's first.
    pub(crate) bias: u64,
}

/// Opens the 64 KiB pages that hold title memory `[start, start + len)`
/// as a heap of their own and places one buffer over all of them. `Err`
/// with nothing if the memory is not private memory committed whole
/// (nothing was asked of the host), with the host's error if it refused.
pub(crate) fn place_part(device: &ID3D12Device, start: u64, len: u64) -> Result<Placed, Option<windows::core::Error>> {
    let at = start & !(K64 as u64 - 1);
    let bytes = (start + len.max(1)).next_multiple_of(K64 as u64) - at;
    if !private_whole(at as usize, bytes as usize) {
        return Err(None);
    }
    let heap = open(device, From::Part(at as usize, bytes as usize)).map_err(Some)?;
    let buffer = place(device, &heap, 0, bytes).map_err(Some)?;
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() } + (start - at);
    Ok(Placed { buffer, heap, gpu, bias: start - at })
}

/// Title memory `[start, start + len)` in place, for a window outside
/// buffers or a title buffer, if [`level`] asks for it and the memory can
/// be opened; `None` leaves the caller to make a copy, as before.
pub(crate) fn place_for(start: u64, len: u64, window: bool) -> Option<Placed> {
    if level() < if window { 1 } else { 2 } {
        return None;
    }
    // View memory: known from the runtime without asking Windows.
    if cover(start as usize, len as usize) != Cover::None {
        STATS[4].fetch_add(1, Ordering::Relaxed);
        return None;
    }
    if STATS[1].load(Ordering::Relaxed) + STATS[3].load(Ordering::Relaxed) + len > most() {
        STATS[6].fetch_add(1, Ordering::Relaxed);
        return None;
    }
    let host = crate::host::host()?;
    match place_part(&host.device, start, len) {
        Ok(placed) => {
            let at = if window { 0 } else { 2 };
            STATS[at].fetch_add(1, Ordering::Relaxed);
            STATS[at + 1].fetch_add(len, Ordering::Relaxed);
            Some(placed)
        }
        Err(None) => {
            STATS[4].fetch_add(1, Ordering::Relaxed);
            None
        }
        Err(Some(e)) => {
            if STATS[5].fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::warn!(start = format_args!("{start:#x}"), len, error = %e, "title memory not opened in place: a copy instead");
            }
            None
        }
    }
}

/// What [`place_for`] gave is gone.
pub(crate) fn gone(window: bool, bytes: u64) {
    let at = if window { 0 } else { 2 };
    STATS[at].fetch_sub(1, Ordering::Relaxed);
    STATS[at + 1].fetch_sub(bytes, Ordering::Relaxed);
}

/// Title memory `[at, at + len)` is about to show something else, or the
/// title is about to decommit, free or protect it: what is in place there
/// is let go (the tables forget it; its heap goes when the last list and
/// slot that hold it do). Called for memory the runtime maps anew; for
/// the runtime to call before the title's own `VirtualFree` once it takes
/// that call over.
pub fn title_memory_freeing(at: usize, len: usize) {
    // An onion reservation opened in place (`crate::placeonion`) leaves the
    // book before the runtime's own free reaches the pages; a garlic
    // reservation in the card's memory (`crate::placegarlic`) too.
    crate::placeonion::freeing(at, len);
    crate::placegarlic::freeing(at, len);
    if STATS[0].load(Ordering::Relaxed) + STATS[2].load(Ordering::Relaxed) == 0 {
        return;
    }
    let gone = crate::shadow::in_place_let_go(at as u64, len as u64);
    STATS[7].fetch_add(gone, Ordering::Relaxed);
}

/// The line of what is in place, every ten seconds while [`level`] is on.
fn say() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LAST.load(Ordering::Relaxed);
    if now < last + 10_000 || LAST.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    let s: Vec<u64> = STATS.iter().map(|s| s.load(Ordering::Relaxed)).collect();
    tracing::info!(
        "title memory in place: {} windows {} MB, {} title buffers {} MB (no copy, no refresh, no copy-back); turned down: {} view memory or not private memory committed whole, \
         {} refused by the host, {} over VICTORY_INPLACE_MB; {} let go because their memory changed",
        s[0],
        s[1] >> 20,
        s[2],
        s[3] >> 20,
        s[4],
        s[5],
        s[6],
        s[7]
    );
}

/// What a heap is opened on.
pub(crate) enum From {
    /// A whole `VirtualAlloc` allocation, by its base address.
    Region(usize),
    /// A committed part of one: address and bytes.
    Part(usize, usize),
    /// A section made with `SEC_COMMIT`, by its handle.
    Section(usize),
}

/// Opens a heap on memory the process has.
pub(crate) fn open(device: &ID3D12Device, from: From) -> windows::core::Result<ID3D12Heap> {
    // SAFETY: the calls take an address or a handle and check both
    // themselves; a refusal is an error code.
    unsafe {
        match from {
            From::Region(at) => device.cast::<ID3D12Device3>()?.OpenExistingHeapFromAddress(at as *const c_void),
            From::Part(at, bytes) => device.cast::<ID3D12Device13>()?.OpenExistingHeapFromAddress1(at as *const c_void, bytes),
            From::Section(handle) => open_section(device, handle, section_by_view()),
        }
    }
}

/// Whether a heap on a section is opened on a view of the whole section
/// (`OpenExistingHeapFromAddress`) instead of on the section itself
/// (`OpenExistingHeapFromFileMapping`); `VICTORY_SECTION_BY_VIEW=0` goes
/// back to the section itself. Launch only.
///
/// After trustno1-coder/VIctory-NVIDIA pull request #3650 (part 1, the
/// section heap): measured there on an RTX 3080 (driver 617.42), a heap
/// opened on the section itself kept the section's whole commit charge
/// after the process ended, whether the heap and section were closed or
/// not; a heap opened on a view of the same section kept none. The heap
/// and the title's views show the same pages either way. Here (RTX 5080,
/// driver 616.56, `section_heap_commit_after_the_process_ends`): a 256 MiB
/// section's heap on the section itself left 239 MB of system commit after
/// its process ended, one on a view none (-19 MB, noise).
///
/// Here only the in-place probe (`VICTORY_INPLACE_PROBE`) opens a heap on
/// a section: the page pool is made reserved on Windows (`xmem`), which no
/// heap takes.
pub(crate) fn section_by_view() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SECTION_BY_VIEW").is_none_or(|v| v != "0"))
}

/// The views [`open_section`] made for heaps: section, view base.
static SECTION_VIEWS: std::sync::Mutex<Vec<(usize, usize)>> = std::sync::Mutex::new(Vec::new());

/// Heaps opened on sections since the start, and their bytes: on a view,
/// on the section itself ([`section_by_view`]). The probe says them.
static SECTION_HEAPS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// A heap on the whole of `section`: on a view of it of ours, kept mapped
/// until the section goes ([`section_view_gone`]), if `by_view`; else on
/// the section itself.
///
/// # Safety
/// `section` is a live section handle.
pub(crate) unsafe fn open_section(device: &ID3D12Device, section: usize, by_view: bool) -> windows::core::Result<ID3D12Heap> {
    let device3 = device.cast::<ID3D12Device3>()?;
    // SAFETY: the caller's handle; the view is ours and lives until
    // `section_view_gone`, after the heap.
    unsafe {
        if !by_view {
            let heap: ID3D12Heap = device3.OpenExistingHeapFromFileMapping(HANDLE(section as *mut c_void))?;
            SECTION_HEAPS[2].fetch_add(1, Ordering::Relaxed);
            SECTION_HEAPS[3].fetch_add(heap.GetDesc().SizeInBytes, Ordering::Relaxed);
            return Ok(heap);
        }
        let view = mem::MapViewOfFile(section as _, mem::FILE_MAP_ALL_ACCESS, 0, 0, 0);
        if view.Value.is_null() {
            return Err(windows::core::Error::from_thread());
        }
        match device3.OpenExistingHeapFromAddress::<ID3D12Heap>(view.Value.cast_const()) {
            Ok(heap) => {
                SECTION_VIEWS.lock().unwrap_or_else(|e| e.into_inner()).push((section, view.Value as usize));
                SECTION_HEAPS[0].fetch_add(1, Ordering::Relaxed);
                SECTION_HEAPS[1].fetch_add(heap.GetDesc().SizeInBytes, Ordering::Relaxed);
                Ok(heap)
            }
            Err(e) => {
                // Not on the section instead: that heap would keep its
                // commit past the process. (A view above 4 GiB is refused,
                // E_INVALIDARG, as are reserved pages.)
                mem::UnmapViewOfFile(view);
                Err(e)
            }
        }
    }
}

/// A view of a section made for a heap, unmapped when dropped.
struct SectionView(usize);

impl Drop for SectionView {
    fn drop(&mut self) {
        // SAFETY: a view `open_section` mapped; nothing else unmaps it.
        unsafe { mem::UnmapViewOfFile(mem::MEMORY_MAPPED_VIEW_ADDRESS { Value: self.0 as *mut c_void }) };
    }
}

/// `section` goes, and with it the heaps opened on it: the views made for
/// them are unmapped once the submissions sent until now have run
/// (`crate::host::retire`; at once when none runs). Call after the heaps
/// are dropped.
pub(crate) fn section_view_gone(section: usize) {
    let gone: Vec<usize> = {
        let mut views = SECTION_VIEWS.lock().unwrap_or_else(|e| e.into_inner());
        let gone = views.iter().filter(|(s, _)| *s == section).map(|&(_, v)| v).collect();
        views.retain(|(s, _)| *s != section);
        gone
    };
    for view in gone {
        crate::host::retire(SectionView(view));
    }
}

fn buffer_desc(size: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    }
}

/// A buffer of `size` bytes at `offset` (a multiple of 64 KiB) of an
/// opened heap, which shaders may read and write, in the common state.
pub(crate) fn place(device: &ID3D12Device, heap: &ID3D12Heap, offset: u64, size: u64) -> windows::core::Result<ID3D12Resource> {
    let mut placed: Option<ID3D12Resource> = None;
    // The heap is cross-adapter shared, so the buffer must say so too.
    let flags = D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    // SAFETY: plain creation in a live heap.
    unsafe { device.CreatePlacedResource(heap, offset, &buffer_desc(size, flags), D3D12_RESOURCE_STATE_COMMON, None, &mut placed)? };
    placed.ok_or_else(windows::core::Error::empty)
}

// The title's views of its physical pages, as the runtime maps them: the
// census needs them to say which view memory is one run of a section (one
// placed buffer could show it) and which is scattered pages.

struct Views {
    /// By address: bytes, the section's handle, the offset in it.
    views: BTreeMap<usize, (usize, usize, u64)>,
    /// By section and byte offset of a 64 KiB page: the address of that
    /// page in every view that shows it. A write through one view of a
    /// page is a write of the bytes every other view shows
    /// (`crate::watch` guards them all).
    pages: BTreeMap<(usize, u64), Vec<usize>>,
    /// Of those, how many are shown more than once.
    pages_twice: usize,
    /// Sections by handle: bytes, and whether made committed.
    sections: Vec<(usize, u64, bool)>,
    /// Our own view of a whole section, by its handle (0: the host gave
    /// none), made when first asked for ([`beside`]) and kept.
    whole: Vec<(usize, usize)>,
}

/// Read by many threads at once (write faults, landings), changed when the
/// runtime maps or unmaps.
static VIEWS: std::sync::RwLock<Views> = std::sync::RwLock::new(Views {
    views: BTreeMap::new(),
    pages: BTreeMap::new(),
    pages_twice: 0,
    sections: Vec::new(),
    whole: Vec::new(),
});

fn views() -> std::sync::RwLockReadGuard<'static, Views> {
    VIEWS.read().unwrap_or_else(|e| e.into_inner())
}

fn views_mut() -> std::sync::RwLockWriteGuard<'static, Views> {
    VIEWS.write().unwrap_or_else(|e| e.into_inner())
}

/// The views' lock held for writing, until dropped: for the tests that time
/// a wait for it (on the thread that took it).
#[cfg(test)]
pub(crate) fn views_held_for_test() -> impl Sized {
    views_mut()
}

/// The runtime made a section of `bytes` for physical pages; `committed`
/// if with `SEC_COMMIT` (only such a section can be opened as a heap).
pub fn title_memory_section(section: usize, bytes: u64, committed: bool) {
    let mut v = views_mut();
    v.sections.retain(|s| s.0 != section);
    // A handle's number given out again: the view was of the section that
    // had it before (it stays mapped: someone may be writing through it).
    v.whole.retain(|w| w.0 != section);
    v.sections.push((section, bytes, committed));
}

/// The runtime lets go of a section, and of its handle: no view the title
/// sees is of it any more, and [`beside`]'s view goes.
pub fn title_memory_section_gone(section: usize) {
    let whole = {
        let mut v = views_mut();
        let at = v.whole.iter().position(|w| w.0 == section);
        at.map(|i| v.whole.swap_remove(i).1)
    };
    if let Some(base) = whole.filter(|&base| base != 0) {
        // SAFETY: a view of ours. Who writes through it found the section
        // in a view the title saw and holds off its unmapping
        // (`crate::watch::title_memory_reading`), which came before this.
        unsafe { mem::UnmapViewOfFile(mem::MEMORY_MAPPED_VIEW_ADDRESS { Value: base as *mut c_void }) };
    }
}

/// The runtime mapped `[at, at + len)` as a view of `section` from
/// `offset` on. Call after [`crate::title_memory_remapped`] of the range.
pub fn title_memory_view(at: usize, len: usize, section: usize, offset: u64) {
    {
        let mut v = views_mut();
        v.views.insert(at, (len, section, offset));
        for k in 0..len.div_ceil(K64) {
            let shown = v.pages.entry((section, offset + (k * K64) as u64)).or_default();
            shown.push(at + k * K64);
            let twice = shown.len() == 2;
            v.pages_twice += usize::from(twice);
        }
    }
    // This view is writable from now on: a guard over the same bytes at
    // another view must look at them again, and the pages are noted written
    // there (`crate::watch`).
    crate::watch::views_mapped(section, offset, len);
}

/// What `[at, at + len)` showed is gone ([`crate::title_memory_remapped`]):
/// the views that touch it are forgotten (the runtime tells again those it
/// maps anew).
pub(crate) fn views_gone(at: usize, len: usize) {
    if len == 0 {
        return;
    }
    let mut v = views_mut();
    if v.views.is_empty() {
        return;
    }
    let end = at.saturating_add(len);
    let first = v.views.range(..=at).next_back().filter(|(base, view)| *base + view.0 > at).map(|(base, _)| *base);
    let gone: Vec<usize> = first.into_iter().chain(v.views.range(at.saturating_add(1)..end).map(|(base, _)| *base)).collect();
    for base in gone {
        let Some((bytes, section, offset)) = v.views.remove(&base) else {
            continue;
        };
        for k in 0..bytes.div_ceil(K64) {
            let key = (section, offset + (k * K64) as u64);
            if let Some(pages) = v.pages.get_mut(&key) {
                let page = base + k * K64;
                let before = pages.len();
                pages.retain(|&shown| shown != page);
                let after = pages.len();
                if after == 0 {
                    v.pages.remove(&key);
                }
                v.pages_twice = v.pages_twice.saturating_sub(usize::from(before >= 2 && after < 2));
            }
        }
    }
}

/// Whether a view the runtime told of holds any byte of `[start, end)`.
pub(crate) fn any_view(start: usize, end: usize) -> bool {
    let v = views();
    start < end
        && (v.views.range(..=start).next_back().is_some_and(|(base, view)| *base + view.0 > start)
            || v.views.range(start..end).next().is_some())
}

/// Whether any page of `[start, end)` has another title view, including
/// pages shared too widely to enumerate for write watching.
pub(crate) fn has_alias(start: usize, end: usize) -> bool {
    let v = views();
    if start >= end || v.pages_twice == 0 {
        return false;
    }
    let first = v.views.range(..=start).next_back()
        .filter(|(base, view)| *base + view.0 > start).map(|(base, _)| *base);
    v.views.range(first.unwrap_or(start)..end).any(|(&base, &(bytes, section, offset))| {
        let page = start.max(base) & !(K64 - 1);
        (page..end.min(base + bytes)).step_by(K64).any(|page| {
            v.pages.get(&(section, offset + (page - base) as u64))
                .is_some_and(|shown| shown.len() > 1)
        })
    })
}

/// The 64 KiB pages of `[start, end)` that the title shows at other
/// addresses too, in address order, each with those; not the ones it shows
/// in very many views (`crate::watch::MANY_VIEWS`).
pub(crate) fn shown_elsewhere(start: usize, end: usize) -> Vec<(usize, Vec<usize>)> {
    let v = views();
    let mut out = Vec::new();
    if start >= end || v.pages_twice == 0 {
        return out;
    }
    let first = v.views.range(..=start).next_back().filter(|(base, view)| *base + view.0 > start).map(|(base, _)| *base);
    for (&base, &(bytes, section, offset)) in v.views.range(first.unwrap_or(start)..end) {
        let from = start.max(base) & !(K64 - 1);
        for page in (from..end.min(base + bytes)).step_by(K64) {
            let Some(shown) = v.pages.get(&(section, offset + (page - base) as u64)) else {
                continue;
            };
            if (2..=crate::watch::MANY_VIEWS).contains(&shown.len()) {
                out.push((page, shown.iter().copied().filter(|&at| at != page).collect()));
            }
        }
    }
    out
}

/// The address of the 64 KiB page shown at `page` in every title view that
/// shows it, `page`'s own address included; empty if `page` is not a view.
pub(crate) fn pages_of(page: usize) -> Vec<usize> {
    let v = views();
    let Some((&base, &(bytes, section, offset))) = v.views.range(..=page).next_back() else {
        return Vec::new();
    };
    let within = page.wrapping_sub(base);
    if within >= bytes || !within.is_multiple_of(K64) {
        return Vec::new();
    }
    v.pages.get(&(section, offset + within as u64)).cloned().unwrap_or_default()
}

/// The title views that show any of the physical bytes `[offset, offset +
/// len)` of `section`, as `(address, bytes)` ranges in address order; not
/// those of a page shown in very many views (`MANY_VIEWS`).
pub(crate) fn views_of_section(section: usize, offset: u64, len: usize) -> Vec<(usize, usize)> {
    if len == 0 {
        return Vec::new();
    }
    let v = views();
    let end = offset.saturating_add(len as u64);
    let mut pages: Vec<usize> = Vec::new();
    let mut at = offset - offset % K64 as u64;
    while at < end {
        if let Some(shown) = v.pages.get(&(section, at))
            && shown.len() <= crate::watch::MANY_VIEWS
        {
            pages.extend(shown.iter().copied());
        }
        match at.checked_add(K64 as u64) {
            Some(next) => at = next,
            None => break,
        }
    }
    pages.sort_unstable();
    pages.dedup();
    let mut runs: Vec<(usize, usize)> = Vec::with_capacity(pages.len());
    for page in pages {
        match runs.last_mut() {
            Some((first, bytes)) if *first + *bytes == page => *bytes += K64,
            _ => runs.push((page, K64)),
        }
    }
    runs
}

/// How many bytes of `[at, at + len)` views of physical pages show; `None`
/// if no view touches it (nothing is mapped there, or memory of another
/// kind). The runtime's own record of what it mapped: no question to the
/// host.
pub(crate) fn shown_bytes(at: usize, len: usize) -> Option<u64> {
    let end = at.saturating_add(len);
    let v = views();
    let first = v.views.range(..=at).next_back();
    let rest = v.views.range(at.saturating_add(1)..end.max(at.saturating_add(1)));
    let (mut there, mut any) = (0u64, false);
    for (&base, view) in first.into_iter().chain(rest) {
        let (from, to) = (base.max(at), base.saturating_add(view.0).min(end));
        if from < to {
            there += (to - from) as u64;
            any = true;
        }
    }
    any.then_some(there)
}

/// What of `[at, at + len)` views of physical pages show, in order, pieces
/// that touch as one: (address, bytes). Empty: nothing, or memory of another
/// kind.
pub(crate) fn shown_runs(at: usize, len: usize) -> Vec<(usize, usize)> {
    let end = at.saturating_add(len);
    let v = views();
    let first = v.views.range(..=at).next_back();
    let rest = v.views.range(at.saturating_add(1)..end.max(at.saturating_add(1)));
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (&base, view) in first.into_iter().chain(rest) {
        let (from, to) = (base.max(at), base.saturating_add(view.0).min(end));
        if from >= to {
            continue;
        }
        match runs.last_mut() {
            Some((run, bytes)) if *run + *bytes == from => *bytes += to - from,
            _ => runs.push((from, to - from)),
        }
    }
    runs
}

/// How the views cover `[at, at + len)`.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Cover {
    /// No view holds its first byte.
    None,
    /// Views hold a part of it only.
    Holes,
    /// Views hold all of it, from more than one place.
    Scattered,
    /// All of it is one run of one section: the section and the offset of
    /// `at` in it.
    Run(usize, u64),
}

fn cover_in(views: &BTreeMap<usize, (usize, usize, u64)>, at: usize, len: usize) -> Cover {
    let end = at + len.max(1);
    let Some((&base, &(bytes, section, offset))) = views.range(..=at).next_back().filter(|(base, view)| *base + view.0 > at) else {
        return Cover::None;
    };
    let first = (section, offset + (at - base) as u64);
    let (mut reached, mut one) = (base + bytes, true);
    while reached < end {
        let Some(&(bytes, s, o)) = views.get(&reached) else {
            return Cover::Holes;
        };
        one &= s == first.0 && o == first.1 + (reached - at) as u64;
        reached += bytes;
    }
    if one { Cover::Run(first.0, first.1) } else { Cover::Scattered }
}

/// [`Cover`] of `[at, at + len)` by the title's views as they are now.
pub(crate) fn cover(at: usize, len: usize) -> Cover {
    cover_in(&views().views, at, len)
}

/// Another address of the title memory `[at, at + len)`, if it is a view of
/// the title's pages, all of it one run of a section: in a view of ours of
/// the whole section, which is never guarded (`crate::watch`) nor changed.
///
/// The section's pages are reserved and the runtime commits each before it
/// shows it, which holds for every view of the section. The caller holds
/// `crate::watch::title_memory_reading`: until it lets go the title sees
/// the same pages at `at`.
pub(crate) fn beside(at: usize, len: usize) -> Option<usize> {
    let known = {
        let v = views();
        let Cover::Run(section, offset) = cover_in(&v.views, at, len) else {
            return None;
        };
        v.whole.iter().find(|w| w.0 == section).map(|w| (w.1, offset))
    };
    if let Some((base, offset)) = known {
        return (base != 0).then(|| base + offset as usize);
    }
    let mut v = views_mut();
    let Cover::Run(section, offset) = cover_in(&v.views, at, len) else {
        return None;
    };
    let base = match v.whole.iter().find(|w| w.0 == section) {
        Some(w) => w.1,
        None => {
            let &(_, bytes, _) = v.sections.iter().find(|s| s.0 == section)?;
            // SAFETY: the whole of a section the runtime made; a view the
            // title sees is of it, so its handle is open.
            let base = unsafe { mem::MapViewOfFile(section as _, mem::FILE_MAP_WRITE, 0, 0, bytes as usize) }.Value as usize;
            if base == 0 {
                tracing::warn!(error = %std::io::Error::last_os_error(), "no view of the title's pages beside its own");
            }
            v.whole.push((section, base));
            base
        }
    };
    (base != 0).then(|| base + offset as usize)
}

/// Our own address of the 64 KiB page the title sees at `page` ([`beside`]),
/// and every address the title sees it at (0: no more); `None` if the page is
/// in no view of a section, or in very many. While the caller holds
/// `crate::watch::title_memory_reading`.
pub(crate) fn beside_page(page: usize) -> Option<(usize, [usize; 8])> {
    for asked in [false, true] {
        {
            let v = views();
            let (&base, &(bytes, section, offset)) = v.views.range(..=page).next_back()?;
            let within = page.wrapping_sub(base);
            if within >= bytes || !within.is_multiple_of(K64) {
                return None;
            }
            let offset = offset + within as u64;
            if let Some(whole) = v.whole.iter().find(|w| w.0 == section) {
                let mut shown = [0; 8];
                let all = v.pages.get(&(section, offset))?;
                shown.get_mut(..all.len())?.copy_from_slice(all);
                return (whole.1 != 0).then(|| (whole.1 + offset as usize, shown));
            }
        }
        if asked || beside(page, K64).is_none() {
            return None;
        }
    }
    None
}

/// Whether `[at, at + len)` is private memory, all committed and
/// read-write: what [`From::Part`] takes. One question to Windows (it
/// walks the page tables to the end of the pages that share the first
/// one's state: a millisecond in the title's big blocks, so ask when a
/// copy is made, not when it is used).
pub(crate) fn private_whole(at: usize, len: usize) -> bool {
    // SAFETY: plain data filled in by the query.
    let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { mem::VirtualQuery(at as *const c_void, &mut info, size_of_val(&info)) };
    n != 0
        && info.State == mem::MEM_COMMIT
        && info.Type == mem::MEM_PRIVATE
        && info.Protect == mem::PAGE_READWRITE
        && (info.BaseAddress as usize).saturating_add(info.RegionSize) >= at.saturating_add(len)
}

/// What the write watch says about a span just opened in place
/// ([`write_watch_probe`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WatchAnswer {
    /// This many 4 KiB pages are named written (0: the watch answered and
    /// named nothing since it was last asked).
    Pages(u32),
    /// More written pages than the probe's small buffer holds
    /// (`ERROR_INSUFFICIENT_BUFFER`): pages are there.
    Many,
    /// The kernel refused the span (not write-watched memory, or more than
    /// one allocation).
    Refused,
}

/// `VICTORY_LOW_L0_DMA`'s creation-time watch check: ask the write watch
/// about the whole 4 KiB pages of `[start, start + len)` ONCE, with flags 0
/// (no reset: the title's own written bits are never dropped), into room for
/// 64 pages.
///
/// Opening a write-watched allocation in place names all its pages without a
/// store (MEASURED on the card, 1,277 MiB in 20 parts: all 326,912 pages; a
/// 2 MiB part opened alone: its 512 pages). So `Pages(0)` or `Refused` over
/// a span the runtime made write-watched means the watch is not answering on
/// heap-opened memory: the refresh would send nothing for it and the card
/// would keep stale bytes with no counter pointing at it. The caller fails
/// closed (the copy path) on either.
pub(crate) fn write_watch_probe(start: u64, len: u64) -> WatchAnswer {
    /// Pages the probe holds: enough to tell "some" from "none", never the
    /// whole span (the open names every page of it).
    const WATCH_PROBE_PAGES: usize = 64;
    /// `ERROR_INSUFFICIENT_BUFFER`: more written pages than the buffer holds.
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    let len = len & !4095;
    if len == 0 || start % 4096 != 0 {
        return WatchAnswer::Refused;
    }
    let mut found = [std::ptr::null_mut::<c_void>(); WATCH_PROBE_PAGES];
    let mut count = WATCH_PROBE_PAGES;
    let mut granularity = 0;
    // SAFETY: an out array of `count` entries; the span is committed
    // write-watched memory of one allocation (the caller opened it).
    let rc = unsafe { mem::GetWriteWatch(0, start as *const c_void, len as usize, found.as_mut_ptr(), &mut count, &mut granularity) };
    if rc == 0 {
        WatchAnswer::Pages(count as u32)
    } else if rc == ERROR_INSUFFICIENT_BUFFER {
        WatchAnswer::Many
    } else {
        WatchAnswer::Refused
    }
}

fn hr<T>(result: &windows::core::Result<T>) -> String {
    match result {
        Ok(_) => "ok".to_owned(),
        Err(e) => format!("REFUSED {:#010x} ({})", e.code().0, e.message().trim()),
    }
}

/// A queue, a list and a fence of the probe's own on `device`: nothing of
/// the host's submissions is touched.
pub(crate) struct Rig {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    done: u64,
    event: HANDLE,
}

impl Drop for Rig {
    fn drop(&mut self) {
        // SAFETY: our event.
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.event);
        }
    }
}

impl Rig {
    pub(crate) fn new(device: &ID3D12Device) -> windows::core::Result<Rig> {
        // SAFETY: plain creation of objects of our own.
        unsafe {
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })?;
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            list.Close()?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let event = CreateEventW(None, false, false, None)?;
            Ok(Rig { device: device.clone(), queue, allocator, list, fence, done: 0, event })
        }
    }

    /// Records with `record`, runs it and waits (ten seconds at most).
    pub(crate) fn run(&mut self, record: impl FnOnce(&ID3D12GraphicsCommandList)) -> windows::core::Result<()> {
        // SAFETY: our own list and queue, one run at a time.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            record(&self.list);
            self.list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
            self.done += 1;
            self.queue.Signal(&self.fence, self.done)?;
            self.fence.SetEventOnCompletion(self.done, self.event)?;
            if WaitForSingleObject(self.event, 10_000).0 != 0 {
                return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL));
            }
            self.device.GetDeviceRemovedReason()
        }
    }

    pub(crate) fn committed(&self, kind: D3D12_HEAP_TYPE, size: u64, state: D3D12_RESOURCE_STATES) -> windows::core::Result<ID3D12Resource> {
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe {
            self.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &buffer_desc(size, D3D12_RESOURCE_FLAG_NONE), state, None, &mut buffer)?
        };
        buffer.ok_or_else(windows::core::Error::empty)
    }

    /// What the GPU reads of `size` bytes of `resource` from `offset`.
    pub(crate) fn fetch(&mut self, resource: &ID3D12Resource, offset: u64, size: usize) -> windows::core::Result<Vec<u8>> {
        let back = self.committed(D3D12_HEAP_TYPE_READBACK, size as u64, D3D12_RESOURCE_STATE_COPY_DEST)?;
        // SAFETY: two live buffers, the range inside both.
        self.run(|list| unsafe { list.CopyBufferRegion(&back, 0, resource, offset, size as u64) })?;
        let mut data = std::ptr::null_mut();
        // SAFETY: the mapping holds `size` bytes until unmapped.
        unsafe {
            back.Map(0, None, Some(&mut data))?;
            let bytes = std::slice::from_raw_parts(data.cast::<u8>(), size).to_vec();
            back.Unmap(0, None);
            Ok(bytes)
        }
    }

    /// The GPU writes `bytes` at `offset` of `resource` (a copy).
    pub(crate) fn store(&mut self, resource: &ID3D12Resource, offset: u64, bytes: &[u8]) -> windows::core::Result<()> {
        let up = self.committed(D3D12_HEAP_TYPE_UPLOAD, bytes.len() as u64, D3D12_RESOURCE_STATE_GENERIC_READ)?;
        let mut data = std::ptr::null_mut();
        // SAFETY: the mapping holds the buffer's bytes until unmapped.
        unsafe {
            up.Map(0, None, Some(&mut data))?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), data.cast::<u8>(), bytes.len());
            up.Unmap(0, None);
        }
        // SAFETY: two live buffers, the range inside both.
        self.run(|list| unsafe { list.CopyBufferRegion(resource, offset, &up, 0, bytes.len() as u64) })
    }

    /// A compute shader stores, through a root unordered-access view at
    /// `gpu`, the sum of the buffer's first two words in its third.
    fn shade(&mut self, gpu: u64) -> windows::core::Result<()> {
        const SOURCE: &str = "#define RS \"UAV(u0)\"\nRWByteAddressBuffer b : register(u0);\n[RootSignature(RS)]\n[numthreads(1, 1, 1)]\nvoid main() { b.Store(8, b.Load(0) + b.Load(4)); }\n";
        let mut code: Option<ID3DBlob> = None;
        // SAFETY: the source and names live through the call; then the
        // blob's own bytes, which hold the root signature too.
        let (root, pso): (ID3D12RootSignature, ID3D12PipelineState) = unsafe {
            D3DCompile(SOURCE.as_ptr().cast(), SOURCE.len(), s!("inplace"), None, None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, None)?;
            let code = code.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
            let root: ID3D12RootSignature = crate::pipeline::create_root_signature(&self.device, bytes, "inplace")?;
            let pso = self.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
                ..Default::default()
            })?;
            (root, pso)
        };
        // SAFETY: an open list of ours; the view names a live buffer.
        self.run(|list| unsafe {
            list.SetComputeRootSignature(&root);
            list.SetPipelineState(&pso);
            list.SetComputeRootUnorderedAccessView(0, gpu);
            list.Dispatch(1, 1, 1);
        })
    }

    /// Milliseconds the card takes to copy `bytes` of `from` into its own
    /// memory, the best of three.
    fn copy_ms(&mut self, from: &ID3D12Resource, bytes: u64) -> windows::core::Result<f64> {
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut to: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe {
            self.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &buffer_desc(bytes, D3D12_RESOURCE_FLAG_NONE), D3D12_RESOURCE_STATE_COMMON, None, &mut to)?
        };
        let to = to.ok_or_else(windows::core::Error::empty)?;
        let mut best = f64::MAX;
        for _ in 0..3 {
            let started = std::time::Instant::now();
            // SAFETY: two live buffers of `bytes` bytes or more.
            self.run(|list| unsafe { list.CopyBufferRegion(&to, 0, from, 0, bytes) })?;
            best = best.min(started.elapsed().as_secs_f64() * 1000.0);
        }
        Ok(best)
    }
}

fn fill(at: *mut u8, len: usize, seed: u8) {
    for i in 0..len {
        // SAFETY: the caller's own committed memory of `len` bytes.
        unsafe { at.add(i).write((i as u8).wrapping_mul(31).wrapping_add(seed)) };
    }
}

fn same(at: *const u8, bytes: &[u8]) -> bool {
    // SAFETY: the caller's own committed memory of that length.
    unsafe { std::slice::from_raw_parts(at, bytes.len()) == bytes }
}

/// The process's working set in MB.
fn working_set_mb() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    let mut counters = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(windows_sys::Win32::System::Threading::GetCurrentProcess(), &mut counters, counters.cb) };
    counters.WorkingSetSize as u64 >> 20
}

/// What the probe found. The lines are the whole account; the flags are
/// what the stages build on.
#[derive(Default)]
pub(crate) struct Probe {
    pub(crate) lines: Vec<String>,
    /// A part of private, write-watched memory opens, a buffer in it shows
    /// the memory's bytes to the GPU, also those the CPU wrote afterwards.
    pub(crate) part_reads: bool,
    /// What the GPU writes there (a copy, and a shader through unordered
    /// access) the CPU reads at the memory's address.
    pub(crate) part_writes: bool,
    /// The same two for a committed section, through a view of it.
    pub(crate) section_reads: bool,
    pub(crate) section_writes: bool,
    /// The section's heap outlives the view: the GPU's write with no view
    /// mapped shows in a view mapped afterwards.
    pub(crate) section_outlives_views: bool,
    /// A section made with `SEC_RESERVE` (as `xmem` makes the page pool)
    /// was refused.
    pub(crate) reserved_section_refused: bool,
}

/// Tries the openings on memory of the probe's own, made the way `xmem`
/// makes title memory, with a queue of its own on `device`; `memory`
/// gives the card's memory account (`Host::video_memory`) where there is
/// one. Nothing of the title's is touched. `mb` is the size of the cost
/// measurement (0 leaves it out).
pub(crate) fn probe(device: &ID3D12Device, memory: &dyn Fn() -> Option<[u64; 4]>, mb: usize) -> Probe {
    let mut p = Probe::default();
    let mut rig = match Rig::new(device) {
        Ok(rig) => rig,
        Err(e) => {
            p.lines.push(format!("no queue of its own: {e}"));
            return p;
        }
    };
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query that fills our structure.
    let _ = unsafe { device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, (&raw mut options).cast(), size_of_val(&options) as u32) };
    p.lines.push(format!(
        "the device: ID3D12Device3 {}, ID3D12Device13 {} (parts of an allocation); cross-adapter row-major textures {}; heap tier {}",
        device.cast::<ID3D12Device3>().is_ok(),
        device.cast::<ID3D12Device13>().is_ok(),
        options.CrossAdapterRowMajorTextureSupported.as_bool(),
        options.ResourceHeapTier.0
    ));
    // SAFETY: memory of the probe's own, made and released here; every
    // address used lies inside it.
    unsafe {
        private(&mut p, &mut rig);
        section(&mut p, &mut rig, section_by_view());
        if mb > 0 {
            cost(&mut p, &mut rig, memory, mb);
        }
    }
    p.lines.push(format!(
        "VERDICT: private memory in place: reads {}, writes {}; the page pool's section in place: reads {}, writes {}, whatever the views do {}; \
         a reserved section is refused {} (the pool must be made committed to be opened)",
        p.part_reads, p.part_writes, p.section_reads, p.section_writes, p.section_outlives_views, p.reserved_section_refused
    ));
    let heaps = SECTION_HEAPS.each_ref().map(|n| n.load(Ordering::Relaxed));
    p.lines.push(format!(
        "heaps on sections since the start: {} on a view of the section ({} MB), {} on the section itself ({} MB; their commit outlives the process, VICTORY_SECTION_BY_VIEW=0)",
        heaps[0],
        heaps[1] >> 20,
        heaps[2],
        heaps[3] >> 20
    ));
    p
}

/// How a heap on a section is opened ([`open_section`]).
fn how(by_view: bool) -> &'static str {
    if by_view { "OpenExistingHeapFromAddress on a view of the whole section" } else { "OpenExistingHeapFromFileMapping" }
}

fn describe(heap: &ID3D12Heap) -> String {
    // SAFETY: a plain query.
    let d = unsafe { heap.GetDesc() };
    format!(
        "heap of {} KiB: type {} (4 = custom), CPU pages {} (3 = write-back), pool {} (1 = the PC's memory), alignment {}, flags {:#x} (0x1 shared, 0x20 cross-adapter, 0x200 write watch, 0x400 shader atomics)",
        d.SizeInBytes >> 10,
        d.Properties.Type.0,
        d.Properties.CPUPageProperty.0,
        d.Properties.MemoryPoolPreference.0,
        d.Alignment,
        d.Flags.0
    )
}

/// Private memory, reserved as `xmem` reserves the title's heaps
/// (committed, read-write, write-watched): a part of it opened.
unsafe fn private(p: &mut Probe, rig: &mut Rig) {
    const SIZE: usize = 64 * K64;
    // SAFETY (the whole function): the allocation below, `SIZE` bytes.
    unsafe {
        let base = mem::VirtualAlloc(std::ptr::null(), SIZE, mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH, mem::PAGE_READWRITE).cast::<u8>();
        if base.is_null() {
            p.lines.push("private memory: none to try with".to_owned());
            return;
        }
        // The part: 16 pages from the 16th on.
        let (at, bytes) = (base.add(16 * K64), 16 * K64);
        let whole = open(&rig.device, From::Region(base as usize));
        p.lines.push(format!("private memory, the whole allocation (OpenExistingHeapFromAddress): {}", hr(&whole)));
        drop(whole);
        let opened = open(&rig.device, From::Part(at as usize, bytes));
        p.lines.push(format!("private memory, a part of it (OpenExistingHeapFromAddress1): {}", hr(&opened)));
        if let Ok(heap) = &opened {
            p.lines.push(format!("  {}", describe(heap)));
            let placed = place(&rig.device, heap, K64 as u64, 4 * K64 as u64);
            p.lines.push(format!("  a buffer placed in it (cross-adapter, unordered access): {}", hr(&placed)));
            if let Ok(buffer) = &placed {
                let memory = at.add(K64);
                fill(memory, 4 * K64, 1);
                let first = rig.fetch(buffer, 0, 4 * K64).is_ok_and(|got| same(memory, &got));
                fill(memory, 4 * K64, 77);
                let second = rig.fetch(buffer, 0, 4 * K64).is_ok_and(|got| same(memory, &got));
                p.part_reads = first && second;
                p.lines.push(format!("  the GPU reads the memory's bytes: {first}; and those the CPU wrote afterwards, with no call in between: {second}"));
                mem::ResetWriteWatch(base.cast(), SIZE);
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x5a).collect();
                let copied = rig.store(buffer, 4096, &new).is_ok() && same(memory.add(4096), &new);
                let (mut found, mut count, mut granularity) = ([0usize; 64], 64usize, 0u32);
                let watched = mem::GetWriteWatch(0, base.cast(), SIZE, found.as_mut_ptr().cast(), &mut count, &mut granularity) == 0;
                memory.cast::<[u32; 3]>().write([40, 2, 0]);
                let shaded = rig.shade(buffer.GetGPUVirtualAddress());
                let shader = shaded.is_ok() && memory.cast::<[u32; 3]>().read()[2] == 42;
                p.part_writes = copied && shader;
                p.lines.push(format!(
                    "  the CPU reads at the memory's address what the GPU wrote: by a copy {copied}; by a shader through unordered access {shader} ({}); \
                     write watching saw {} of the copy's 16 pages{}",
                    hr(&shaded),
                    if watched { count } else { 0 },
                    if watched { "" } else { " (the asking failed)" }
                ));
            }
            // What the title can still do with the pages while the heap stands.
            let mut old = 0;
            let protect_in = mem::VirtualProtect(at.add(8 * K64).cast(), K64, mem::PAGE_READONLY, &mut old) != 0;
            if protect_in {
                mem::VirtualProtect(at.add(8 * K64).cast(), K64, mem::PAGE_READWRITE, &mut old);
            }
            let decommit_in = mem::VirtualFree(at.add(9 * K64).cast(), K64, mem::MEM_DECOMMIT) != 0;
            let decommit_out = mem::VirtualFree(base.add(40 * K64).cast(), K64, mem::MEM_DECOMMIT) != 0;
            p.lines.push(format!(
                "  with the heap standing, the title's own calls: read-only inside the part {protect_in}, decommit inside {decommit_in}, decommit outside {decommit_out} \
                 (false inside means the heap must go before the title frees or guards those pages)"
            ));
            drop(placed);
        }
        drop(opened);
        let freed = mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE) != 0;
        p.lines.push(format!("  released after the heap went: {freed}"));
    }
}

/// A section and a view of it in a placeholder, as `xmem` maps physical
/// pages: reserved (as it is made today) and committed; the heap on the
/// section opened on a view of it if `by_view` ([`open_section`]).
unsafe fn section(p: &mut Probe, rig: &mut Rig, by_view: bool) {
    const SIZE: usize = 32 * K64;
    // SAFETY (the whole function): the sections, placeholder and views
    // made below.
    unsafe {
        let process = windows_sys::Win32::System::Threading::GetCurrentProcess();
        let invalid = windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        let reserved = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_RESERVE, 0, SIZE as u32, std::ptr::null());
        if !reserved.is_null() {
            let opened = open_section(&rig.device, reserved as usize, by_view);
            p.reserved_section_refused = opened.is_err();
            p.lines.push(format!("a section made reserved, as the page pool is today ({}): {}", how(by_view), hr(&opened)));
            drop(opened);
            section_view_gone(reserved as usize);
            windows_sys::Win32::Foundation::CloseHandle(reserved);
        }
        let handle = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_COMMIT, 0, SIZE as u32, std::ptr::null());
        let hole = mem::VirtualAlloc2(process, std::ptr::null(), SIZE, mem::MEM_RESERVE | mem::MEM_RESERVE_PLACEHOLDER, mem::PAGE_NOACCESS, std::ptr::null_mut(), 0).cast::<u8>();
        if handle.is_null() || hole.is_null() {
            p.lines.push("a committed section: none to try with".to_owned());
            return;
        }
        // Pages 4..12 of the section at the placeholder's start.
        mem::VirtualFree(hole.cast(), 8 * K64, mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER);
        let view = mem::MapViewOfFile3(handle, process, hole.cast(), (4 * K64) as u64, 8 * K64, mem::MEM_REPLACE_PLACEHOLDER, mem::PAGE_READWRITE, std::ptr::null_mut(), 0);
        let opened = open_section(&rig.device, handle as usize, by_view);
        p.lines.push(format!("a section made committed ({}): {}", how(by_view), hr(&opened)));
        let mut unmapped = false;
        if let (Ok(heap), false) = (&opened, view.Value.is_null()) {
            p.lines.push(format!("  {}", describe(heap)));
            // The section's page 5 is the view's second page.
            let placed = place(&rig.device, heap, 5 * K64 as u64, 2 * K64 as u64);
            p.lines.push(format!("  a buffer placed at the section's offset of a view's pages: {}", hr(&placed)));
            if let Ok(buffer) = &placed {
                let memory = hole.add(K64);
                fill(memory, 2 * K64, 3);
                p.section_reads = rig.fetch(buffer, 0, 2 * K64).is_ok_and(|got| same(memory, &got));
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x33).collect();
                p.section_writes = rig.store(buffer, 0, &new).is_ok() && same(memory, &new);
                // The guard of `watch.rs`: the view read-only.
                let mut old = 0;
                let guarded = mem::VirtualProtect(memory.cast(), K64, mem::PAGE_READONLY, &mut old) != 0;
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x44).collect();
                let through = rig.store(buffer, 0, &new).is_ok() && same(memory, &new);
                // The view goes; the GPU writes; another view shows it.
                unmapped = mem::UnmapViewOfFile2(process, view, mem::MEM_PRESERVE_PLACEHOLDER) != 0;
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x55).collect();
                let stored = rig.store(buffer, 0, &new).is_ok();
                let other = mem::MapViewOfFile(handle, mem::FILE_MAP_WRITE, 0, (5 * K64) as u32, K64);
                p.section_outlives_views = unmapped && stored && !other.Value.is_null() && same(other.Value.cast(), &new);
                p.lines.push(format!(
                    "  the GPU reads the view's bytes {}; the CPU reads through the view what the GPU wrote {}; the view made read-only under the heap {guarded}, \
                     and the GPU writes it all the same {through}; the view unmapped under the heap {unmapped}, the GPU's write then shows in a view mapped afterwards {}",
                    p.section_reads, p.section_writes, p.section_outlives_views
                ));
                if !other.Value.is_null() {
                    mem::UnmapViewOfFile(other);
                }
            }
        }
        drop(opened);
        section_view_gone(handle as usize);
        if !unmapped && !view.Value.is_null() {
            mem::UnmapViewOfFile2(process, view, mem::MEM_PRESERVE_PLACEHOLDER);
        }
        windows_sys::Win32::Foundation::CloseHandle(handle);
        // The placeholder was split in two: each half is released.
        mem::VirtualFree(hole.cast(), 0, mem::MEM_RELEASE);
        mem::VirtualFree(hole.add(8 * K64).cast(), 0, mem::MEM_RELEASE);
    }
}

/// What opening costs, on `mb` MB each of private memory never touched
/// and of a committed section never touched: the time, the working set,
/// the card's account of the PC's memory shared with it; and how fast the
/// card copies out of such a heap against a shared buffer of today's kind.
unsafe fn cost(p: &mut Probe, rig: &mut Rig, memory: &dyn Fn() -> Option<[u64; 4]>, mb: usize) {
    let bytes = mb << 20;
    let shared = || memory().map_or(0, |m| m[3] >> 20);
    let ms = |speed: Option<f64>| speed.map_or("?".to_owned(), |ms| format!("{ms:.1}"));
    // SAFETY (the whole function): the allocation and the section below.
    unsafe {
        let base = mem::VirtualAlloc(std::ptr::null(), bytes, mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH, mem::PAGE_READWRITE).cast::<u8>();
        if !base.is_null() {
            let (set, account, started) = (working_set_mb(), shared(), std::time::Instant::now());
            let opened = open(&rig.device, From::Part(base as usize, bytes));
            let took = started.elapsed().as_secs_f64() * 1000.0;
            let placed = opened.as_ref().ok().and_then(|heap| place(&rig.device, heap, 0, bytes as u64).ok());
            let speed = placed.as_ref().and_then(|buffer| rig.copy_ms(buffer, bytes as u64).ok());
            p.lines.push(format!(
                "cost, {mb} MB of private memory never touched: {}; opened in {took:.1} ms; working set {set} -> {} MB; shared with the card {account} -> {} MB; \
                 the card copies it out in {} ms",
                hr(&opened),
                working_set_mb(),
                shared(),
                ms(speed)
            ));
            drop((placed, opened));
            mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE);
        }
        let invalid = windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        let handle = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_COMMIT, (bytes as u64 >> 32) as u32, bytes as u32, std::ptr::null());
        if !handle.is_null() {
            let (set, account, started) = (working_set_mb(), shared(), std::time::Instant::now());
            let opened = open(&rig.device, From::Section(handle as usize));
            let took = started.elapsed().as_secs_f64() * 1000.0;
            let (set_opened, account_opened) = (working_set_mb(), shared());
            let placed = opened.as_ref().ok().and_then(|heap| place(&rig.device, heap, 0, bytes as u64).ok());
            let speed = placed.as_ref().and_then(|buffer| rig.copy_ms(buffer, bytes as u64).ok());
            p.lines.push(format!(
                "cost, {mb} MB of a committed section never touched: {}; opened in {took:.1} ms; working set {set} -> {set_opened} -> after the card read all of it {} MB; \
                 shared with the card {account} -> {account_opened} -> {} MB; the card copies it out in {} ms",
                hr(&opened),
                working_set_mb(),
                shared(),
                ms(speed)
            ));
            drop((placed, opened));
            section_view_gone(handle as usize);
            windows_sys::Win32::Foundation::CloseHandle(handle);
        }
        // Today's kind of host copy, for the comparison.
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        let made = rig.device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &buffer_desc(bytes as u64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut buffer,
        );
        if let (Ok(()), Some(buffer)) = (made, buffer) {
            let speed = rig.copy_ms(&buffer, bytes as u64).ok();
            p.lines.push(format!("cost, for comparison: the card copies {mb} MB out of a shared buffer of today's kind in {} ms", ms(speed)));
        }
    }
}

// The census: which of the title memory that has host copies today could
// be opened, and by which opening.

/// Counts and bytes by kind, in the order of [`KINDS`].
#[derive(Default, Clone, Copy)]
struct Tally([(u64, u64); 6]);

const KINDS: [&str; 6] = [
    "private, committed whole (a part can be opened)",
    "view memory, one run of a section (one placed buffer)",
    "view memory, scattered pages",
    "view memory with unmapped pages",
    "private but not committed whole, or guarded",
    "other",
];

fn kind_of(at: usize, len: usize, known: &mut Vec<(usize, usize)>) -> usize {
    match cover(at, len) {
        Cover::Run(..) => return 1,
        Cover::Scattered => return 2,
        Cover::Holes => return 3,
        Cover::None => {}
    }
    let end = at + len;
    if known.iter().any(|&(from, to)| from <= at && end <= to) {
        return 0;
    }
    // SAFETY: plain data filled in by the query.
    let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { mem::VirtualQuery(at as *const c_void, &mut info, size_of_val(&info)) };
    if n == 0 {
        return 5;
    }
    let reach = (info.BaseAddress as usize).saturating_add(info.RegionSize);
    if info.Type == mem::MEM_PRIVATE && info.State == mem::MEM_COMMIT && info.Protect == mem::PAGE_READWRITE {
        known.push((info.BaseAddress as usize, reach));
        return if reach >= end { 0 } else { 4 };
    }
    match info.Type {
        mem::MEM_PRIVATE => 4,
        mem::MEM_MAPPED => 3,
        _ => 5,
    }
}

/// The census lines for `spans` (start, bytes, whether a window outside
/// buffers).
fn census_of(spans: &[(u64, u64, bool)]) -> Vec<String> {
    let mut known = Vec::new();
    let (mut buffers, mut windows) = (Tally::default(), Tally::default());
    for &(start, len, window) in spans {
        let kind = kind_of(start as usize, len as usize, &mut known);
        let tally = if window { &mut windows } else { &mut buffers };
        tally.0[kind].0 += 1;
        tally.0[kind].1 += len;
    }
    let mut lines = Vec::new();
    for (name, tally) in [("title buffers", buffers), ("windows outside buffers", windows)] {
        let all = tally.0.iter().fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        lines.push(format!("census, {name}: {} of {} MB", all.0, all.1 >> 20));
        for (kind, &(n, bytes)) in KINDS.iter().zip(&tally.0) {
            if n > 0 {
                lines.push(format!("census,   {kind}: {n} of {} MB", bytes >> 20));
            }
        }
    }
    let v = views();
    let (count, bytes) = (v.views.len(), v.views.values().map(|view| view.0 as u64).sum::<u64>());
    let pages = v.views.values().filter(|view| view.0 == K64).count();
    let big = v.views.values().map(|view| view.0).max().unwrap_or(0);
    lines.push(format!(
        "census, the title's views of physical pages: {count} of {} MB; {pages} of them one 64 KiB page; the longest {} MB",
        bytes >> 20,
        big >> 20
    ));
    for &(_, bytes, committed) in &v.sections {
        lines.push(format!(
            "census, a section of {} MB, {}",
            bytes >> 20,
            if committed { "committed: it can be opened as one heap" } else { "reserved: refused as a heap until it is made with SEC_COMMIT" }
        ));
    }
    lines
}

/// With [`probe_level`] 2: one part of the title's own private memory
/// (the start of the biggest such title buffer, 4 MiB at most) is opened
/// for a moment, a buffer placed, 64 KiB read by the GPU and compared
/// with what the CPU reads there (the title may be writing it meanwhile:
/// the count of equal bytes is given), and all of it released. While the
/// heap stands (milliseconds) a `VirtualFree` of the title's on those
/// pages would fail.
fn real_part(spans: &[(u64, u64, bool)]) -> Vec<String> {
    // A copy run's own probe of title memory (R0's reader kind, R1's
    // exemption).
    let _kind = crate::readcensus::with_kind(crate::readcensus::Kind::CopyRun);
    let Some(host) = crate::host::host() else {
        return Vec::new();
    };
    let mut known = Vec::new();
    let found = spans
        .iter()
        .filter(|s| !s.2 && s.1 >= 2 * K64 as u64)
        .filter(|s| kind_of(s.0 as usize, s.1 as usize, &mut known) == 0)
        .max_by_key(|s| s.1);
    let Some(&(start, len, _)) = found else {
        return vec!["the title's memory: no title buffer in private, committed memory to try".to_owned()];
    };
    let at = (start as usize).next_multiple_of(K64);
    let bytes = ((start + len) as usize).saturating_sub(at).min(4 << 20) & !(K64 - 1);
    if bytes == 0 || !private_whole(at, bytes) {
        return vec!["the title's memory: the buffer found holds no whole 64 KiB page that is still committed".to_owned()];
    }
    let mut lines = Vec::new();
    let (set, started) = (working_set_mb(), std::time::Instant::now());
    let opened = open(&host.device, From::Part(at, bytes));
    lines.push(format!(
        "the title's memory, {} KiB at {at:#x} (of the title buffer {start:#x}+{len:#x}): {}; in {:.1} ms; working set {set} -> {} MB",
        bytes >> 10,
        hr(&opened),
        started.elapsed().as_secs_f64() * 1000.0,
        working_set_mb()
    ));
    if let Ok(heap) = &opened {
        let placed = place(&host.device, heap, 0, bytes as u64);
        lines.push(format!("  a buffer placed over it: {}", hr(&placed)));
        if let (Ok(buffer), Ok(mut rig)) = (&placed, Rig::new(&host.device)) {
            let mut before = vec![0u8; K64];
            crate::host::copy_mapped(before.as_mut_ptr(), at as *const u8, K64, false);
            let got = rig.fetch(buffer, 0, K64);
            let mut after = vec![0u8; K64];
            crate::host::copy_mapped(after.as_mut_ptr(), at as *const u8, K64, false);
            match got {
                Ok(got) => {
                    let equal = (0..K64).filter(|&i| got[i] == before[i] || got[i] == after[i]).count();
                    let zeros = got.iter().filter(|&&b| b == 0).count();
                    lines.push(format!(
                        "  the GPU read 64 KiB of the title's own bytes: {equal} of {K64} equal to what the CPU read just before or just after ({zeros} of them zero)"
                    ));
                }
                Err(e) => lines.push(format!("  the GPU's read failed: {e}")),
            }
        }
    }
    lines
}

/// Called once a second by the thread that submits, before a submission
/// (`host::sweep`): with [`probe_level`], the probe at the first call, the
/// census (on a thread of its own: it asks Windows about every copy) 30
/// and 150 seconds later.
pub(crate) fn tick() {
    if level() > 0 {
        say();
    }
    if probe_level() == 0 {
        return;
    }
    static STARTED: AtomicU64 = AtomicU64::new(0);
    static DONE: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms().max(1);
    let started = match STARTED.compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed) {
        Ok(_) => {
            let Some(host) = crate::host::host() else {
                return;
            };
            let mb = std::env::var("VICTORY_INPLACE_PROBE_MB").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(64usize);
            let took = std::time::Instant::now();
            let probe = probe(&host.device, &|| host.video_memory(), mb.min(1024));
            for line in &probe.lines {
                tracing::info!("in place probe: {line}");
            }
            tracing::info!("in place probe: took {:.0} ms", took.elapsed().as_secs_f64() * 1000.0);
            now
        }
        Err(started) => started,
    };
    let due = match DONE.load(Ordering::Relaxed) {
        0 => now >= started + 30_000,
        1 => now >= started + 150_000,
        _ => false,
    };
    if due {
        let which = DONE.fetch_add(1, Ordering::Relaxed);
        std::thread::spawn(move || {
            let spans = crate::shadow::spans();
            for line in census_of(&spans) {
                tracing::info!("in place {line}");
            }
            if which == 0 && probe_level() >= 2 {
                for line in real_part(&spans) {
                    tracing::info!("in place probe: {line}");
                }
            }
        });
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Views as the runtime tells them: a range inside one view, or over
    /// views that continue each other in one section, is one run; over
    /// views from elsewhere it is scattered; over a gap it has holes.
    #[test]
    fn the_views_say_how_much_of_a_range_is_there() {
        const K64: usize = 64 << 10;
        // Addresses nothing has: only the record is asked.
        let at = 0x7ff1_0000_0000_usize;
        for (block, blocks) in [(0, 1), (1, 1), (4, 2)] {
            super::title_memory_view(at + block * K64, blocks * K64, 7, 0);
        }
        let shown = |from: usize, len: usize| super::shown_bytes(at + from, len);
        assert_eq!(shown(0, 8 * K64), Some(4 * K64 as u64));
        assert_eq!(shown(100, K64), Some(K64 as u64));
        assert_eq!(shown(K64 + 100, 2 * K64), Some(K64 as u64 - 100));
        assert_eq!(shown(5 * K64 + 1, 10), Some(10));
        assert_eq!(shown(2 * K64, 2 * K64), None);
        assert_eq!(shown(6 * K64, 2 * K64), None);
        // The same as runs: views that touch are one, cut to the range.
        let runs = |from: usize, len: usize| super::shown_runs(at + from, len);
        assert_eq!(runs(0, 8 * K64), vec![(at, 2 * K64), (at + 4 * K64, 2 * K64)]);
        assert_eq!(runs(100, K64), vec![(at + 100, K64)]);
        assert_eq!(runs(5 * K64 + 1, 10), vec![(at + 5 * K64 + 1, 10)]);
        assert_eq!(runs(2 * K64, 2 * K64), vec![]);
        super::views_gone(at + K64, K64);
        assert_eq!(shown(0, 2 * K64), Some(K64 as u64));
        assert_eq!(runs(0, 2 * K64), vec![(at, K64)]);
        super::views_gone(at, 8 * K64);
        assert_eq!(shown(0, 8 * K64), None);
    }

    #[test]
    fn views_say_what_one_placed_buffer_could_show() {
        let mut views = BTreeMap::new();
        let at = 0x7_0000_0000usize;
        views.insert(at, (4 * K64, 9, 16 * K64 as u64));
        // Continues the first in the section.
        views.insert(at + 4 * K64, (2 * K64, 9, 20 * K64 as u64));
        // Follows in address, from elsewhere in the section.
        views.insert(at + 6 * K64, (K64, 9, 3 * K64 as u64));
        // After a gap of one page.
        views.insert(at + 8 * K64, (K64, 9, 4 * K64 as u64));
        assert_eq!(cover_in(&views, at + K64, 2 * K64), Cover::Run(9, 17 * K64 as u64));
        assert_eq!(cover_in(&views, at + K64, 5 * K64), Cover::Run(9, 17 * K64 as u64));
        assert_eq!(cover_in(&views, at, 7 * K64), Cover::Scattered);
        assert_eq!(cover_in(&views, at + 6 * K64, 3 * K64), Cover::Holes);
        assert_eq!(cover_in(&views, at + 7 * K64, K64), Cover::None);
        assert_eq!(cover_in(&views, at - K64, 2 * K64), Cover::None);
    }

    /// What the runtime forgets when memory is mapped anew.
    #[test]
    fn remapped_memory_forgets_its_views() {
        let at = 0x7_4000_0000usize;
        title_memory_view(at, 4 * K64, 77, 0);
        title_memory_view(at + 4 * K64, K64, 77, 4 * K64 as u64);
        assert_eq!(cover(at, 5 * K64), Cover::Run(77, 0));
        // One page inside the first view goes: the whole view is forgotten
        // (the runtime maps and tells again what stays of it).
        views_gone(at + K64, K64);
        assert_eq!(cover(at, K64), Cover::None);
        assert_eq!(cover(at + 4 * K64, K64), Cover::Run(77, 4 * K64 as u64));
        views_gone(at + 4 * K64, K64);
        assert_eq!(cover(at + 4 * K64, K64), Cover::None);
    }

    /// Only private memory committed whole, read-write, is taken for a part.
    #[test]
    fn only_private_memory_committed_whole_is_a_part() {
        // SAFETY: an allocation of the test's own.
        unsafe {
            let base = mem::VirtualAlloc(std::ptr::null(), 8 * K64, mem::MEM_RESERVE, mem::PAGE_NOACCESS).cast::<u8>();
            assert!(!base.is_null());
            assert!(!private_whole(base as usize, K64), "reserved only");
            mem::VirtualAlloc(base.cast(), 4 * K64, mem::MEM_COMMIT, mem::PAGE_READWRITE);
            assert!(private_whole(base as usize, 4 * K64));
            assert!(private_whole(base as usize + K64, 2 * K64));
            assert!(!private_whole(base as usize, 5 * K64), "reaches into the reserved half");
            let mut old = 0;
            mem::VirtualProtect(base.cast(), K64, mem::PAGE_READONLY, &mut old);
            assert!(!private_whole(base as usize, 2 * K64), "a guarded page");
            mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE);
        }
    }

    /// Diagnostic for a contributor's L0 DMA (foxhound #413): the 174 MiB Card buffer is
    /// three CONTIGUOUS private runs, each its own mapping call's allocation
    /// (`xmem::lowprivate::make` replaces a placeholder sub-range per call).
    /// `private_whole` is ONE `VirtualQuery`: does it span two adjacent private
    /// write-watched runs of one reservation, or stop at the first run's end?
    /// This is the runtime fact that decides whether the L0 heap can open on the
    /// whole buffer with our per-call substrate (printed, `--nocapture`); each
    /// run alone is whole (the positive control).
    #[test]
    fn private_whole_over_two_adjacent_private_runs() {
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: a placeholder reservation of ours, two adjacent private runs.
        unsafe {
            let base = mem::VirtualAlloc2(
                GetCurrentProcess(),
                std::ptr::null(),
                4 * K64,
                mem::MEM_RESERVE | mem::MEM_RESERVE_PLACEHOLDER,
                mem::PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            ) as usize;
            assert_ne!(base, 0);
            // Split off the front half; the remainder [2,4) stays a placeholder.
            assert_ne!(mem::VirtualFree(base as *mut _, 2 * K64, mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER), 0);
            for (a, b) in [(0usize, 2usize), (2, 4)] {
                let at = mem::VirtualAlloc2(
                    GetCurrentProcess(),
                    (base + a * K64) as *const _,
                    (b - a) * K64,
                    mem::MEM_RESERVE | mem::MEM_COMMIT | mem::MEM_REPLACE_PLACEHOLDER | 0x20_0000,
                    mem::PAGE_READWRITE,
                    std::ptr::null_mut(),
                    0,
                ) as usize;
                assert_eq!(at, base + a * K64, "private write-watched run in the placeholder");
            }
            assert!(private_whole(base, 2 * K64), "the first run alone is whole");
            assert!(private_whole(base + 2 * K64, 2 * K64), "the second run alone is whole");
            // Asserts the premise, not a print: one VirtualQuery does not
            // span two allocations. A host change that made it span them
            // would flip the L0 per-run fallback's need for no gain, and
            // this line must then be revisited, not pass silently.
            assert!(
                !private_whole(base, 4 * K64),
                "a span over two adjacent private runs is not one region (private_whole refuses it)"
            );
            mem::VirtualFree(base as *mut _, 0, mem::MEM_RELEASE);
        }
    }

    /// Decisive for a contributor's L0 DMA on OUR per-call substrate (foxhound #413):
    /// the 174 MiB Card buffer is contiguous private runs, each its own
    /// allocation, and `private_whole` (one `VirtualQuery`) refuses a
    /// multi-allocation span (the diagnostic above). Does
    /// `OpenExistingHeapFromAddress1` ITSELF accept it? If yes, `private_whole`
    /// can be generalized to contiguous private committed read-write runs and
    /// the heap opens on the whole buffer; if no, the substrate must make the
    /// buffer one allocation. WARP (software adapter), not a game run.
    #[test]
    fn warp_opens_a_heap_over_two_adjacent_private_runs() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = warp() else { return };
        if device.cast::<ID3D12Device13>().is_err() {
            return;
        }
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: a placeholder reservation of ours, two adjacent private runs.
        unsafe {
            let base = mem::VirtualAlloc2(
                GetCurrentProcess(),
                std::ptr::null(),
                4 * K64,
                mem::MEM_RESERVE | mem::MEM_RESERVE_PLACEHOLDER,
                mem::PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            ) as usize;
            assert_ne!(base, 0);
            assert_ne!(mem::VirtualFree(base as *mut _, 2 * K64, mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER), 0);
            for (a, b) in [(0usize, 2usize), (2, 4)] {
                let at = mem::VirtualAlloc2(
                    GetCurrentProcess(),
                    (base + a * K64) as *const _,
                    (b - a) * K64,
                    mem::MEM_RESERVE | mem::MEM_COMMIT | mem::MEM_REPLACE_PLACEHOLDER | MEM_WRITE_WATCH,
                    mem::PAGE_READWRITE,
                    std::ptr::null_mut(),
                    0,
                ) as usize;
                assert_eq!(at, base + a * K64);
            }
            fill(base as *mut u8, 4 * K64, 9);
            // Open directly (bypassing `private_whole`) over the whole span:
            // MUST be refused, so the L0 fallback's premise is asserted, not
            // printed (a host change would otherwise flip it silently).
            match open(&device, From::Part(base, 4 * K64)) {
                Ok(heap) => {
                    drop(heap);
                    panic!("OpenExistingHeapFromAddress1 accepted a span over two adjacent private runs; the L0 per-run fallback's premise changed");
                }
                Err(e) => {
                    assert_eq!(
                        e.code().0 as u32,
                        0x8007_0057,
                        "MUST FAIL if the host stops refusing a span over two private runs with the invalid-parameter code: {e}"
                    );
                }
            }
            mem::VirtualFree(base as *mut _, 0, mem::MEM_RELEASE);
        }
    }

    pub(crate) fn warp() -> Option<ID3D12Device> {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Dxgi::*;
        // SAFETY: plain DXGI queries and device creation on the software
        // adapter; a card is never opened.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().ok()?;
            let desc = adapter.cast::<IDXGIAdapter1>().ok()?.GetDesc1().ok()?;
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
                return None;
            }
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
            device
        }
    }

    /// The probe, whole, on the software adapter: the same calls the card
    /// gets. The runtime's and the kernel's rules hold there; the card's
    /// driver is what a run with `VICTORY_INPLACE_PROBE=1` adds.
    #[test]
    fn warp_probe_opens_title_like_memory_and_the_gpu_sees_its_bytes() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = warp() else { return };
        if device.cast::<ID3D12Device13>().is_err() {
            eprintln!("no ID3D12Device13 here: parts of an allocation cannot be opened");
            return;
        }
        let probe = probe(&device, &|| None, 4);
        for line in &probe.lines {
            eprintln!("in place probe: {line}");
        }
        assert!(probe.part_reads, "the GPU reads private memory in place");
        assert!(probe.part_writes, "GPU writes land in private memory");
        assert!(probe.section_reads && probe.section_writes, "a committed section in place");
        assert!(probe.section_outlives_views, "the section's heap does not depend on views");
        assert!(probe.reserved_section_refused, "a reserved section is refused");
    }

    /// A heap on a committed section, opened on a view of ours
    /// (`VICTORY_SECTION_BY_VIEW`, #3650 part 1) and on the section itself:
    /// the same answers to every question the probe asks (the GPU reads
    /// the title view's bytes, the CPU reads what the GPU wrote, a guard
    /// does not stop the GPU, the heap outlives the title's view, a
    /// reserved section is refused), and the view of ours is gone after.
    #[test]
    fn warp_a_section_heap_on_a_view_shows_what_one_on_the_section_shows() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = warp() else { return };
        let mut rig = Rig::new(&device).unwrap();
        let mut answers = Vec::new();
        for by_view in [false, true] {
            let mut p = Probe::default();
            // SAFETY: memory of the probe's own.
            unsafe { section(&mut p, &mut rig, by_view) };
            for line in &p.lines {
                eprintln!("by view {by_view}: {line}");
            }
            answers.push([p.section_reads, p.section_writes, p.section_outlives_views, p.reserved_section_refused]);
        }
        assert_eq!(answers[0], [true; 4], "on the section itself, as the probe found before");
        assert_eq!(answers[1], answers[0], "on a view: the same");
        assert!(SECTION_VIEWS.lock().unwrap().is_empty(), "the views of ours went with the sections");
    }

    /// The system's commit charge, in bytes: what the page file and memory
    /// hold for every process (`GlobalMemoryStatusEx`).
    fn system_commit() -> u64 {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        // SAFETY: a structure of its size.
        unsafe { GlobalMemoryStatusEx(&mut m) };
        m.ullTotalPageFile - m.ullAvailPageFile
    }

    const CHILD: &str = "VICTORY_TEST_SECTION_HEAP_CHILD";
    const CHILD_MB: usize = 256;

    /// The child of [`section_heap_commit_after_the_process_ends`]: with
    /// `VICTORY_TEST_SECTION_HEAP_CHILD` = `view` or `section`, opens a heap
    /// of that kind on a committed section of 256 MiB on the PC's first
    /// adapter (the card), places a buffer in it, lets everything go, and
    /// returns. `none`: the same without the heap. Unset: nothing.
    #[test]
    #[ignore = "the child of section_heap_commit_after_the_process_ends"]
    fn section_heap_commit_child() {
        let Ok(kind) = std::env::var(CHILD) else { return };
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: device creation on the default adapter, and memory of the
        // test's own.
        unsafe {
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
            let device = device.unwrap();
            let bytes = CHILD_MB << 20;
            let invalid = windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
            let handle = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_COMMIT, 0, bytes as u32, std::ptr::null());
            assert!(!handle.is_null());
            if kind != "none" {
                let heap = open_section(&device, handle as usize, kind == "view").unwrap();
                let placed = place(&device, &heap, 0, bytes as u64).unwrap();
                drop((placed, heap));
                section_view_gone(handle as usize);
            }
            windows_sys::Win32::Foundation::CloseHandle(handle);
        }
        println!("child {kind}: done");
    }

    /// The commit a heap on a section leaves behind once its process has
    /// ended: run on the card with `--ignored --exact`, one child process
    /// per kind, the system's commit charge before and after each. On a view
    /// it must leave nothing (within the noise of other programs, a quarter
    /// of the section); on the section itself the figure is printed (#3650:
    /// all of it, on an RTX 3080, until the PC restarts).
    #[test]
    #[ignore = "opens the card in child processes; on the section itself it may leave 256 MB of commit until restart"]
    fn section_heap_commit_after_the_process_ends() {
        let exe = std::env::current_exe().unwrap();
        let run = |kind: &str| -> i64 {
            let before = system_commit();
            let out = std::process::Command::new(&exe)
                .args(["--exact", "inplace::tests::section_heap_commit_child", "--ignored", "--nocapture", "--test-threads=1"])
                .env(CHILD, kind)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && text.contains("done"), "child {kind}: {text}{}", String::from_utf8_lossy(&out.stderr));
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let after = system_commit();
            let delta = after as i64 - before as i64;
            eprintln!("{kind}: system commit {} -> {} MB ({:+} MB) after the child ended", before >> 20, after >> 20, delta >> 20);
            delta
        };
        let quarter = (CHILD_MB << 20) as i64 / 4;
        let none = run("none");
        let view = run("view");
        let on_section = if std::env::var_os("VICTORY_TEST_SECTION_HEAP_OLD").is_some() { Some(run("section")) } else { None };
        eprintln!(
            "left behind: no heap {:+} MB, heap on a view {:+} MB, heap on the section {}",
            none >> 20,
            view >> 20,
            on_section.map_or("not run (VICTORY_TEST_SECTION_HEAP_OLD=1 runs it)".to_owned(), |d| format!("{:+} MB", d >> 20))
        );
        assert!(view - none < quarter, "a heap on a view left {} MB of commit behind", (view - none) >> 20);
    }

    /// Stage 1's own call on the software adapter: a title buffer that
    /// begins and ends off the 64 KiB lines is placed over its pages, the
    /// GPU reads the buffer's bytes at the offset the views use, and its
    /// write lands at the title's address. Memory that is not committed
    /// whole is turned down without asking the host.
    #[test]
    fn warp_a_title_buffer_in_place_shows_its_bytes_at_its_offset() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = warp() else { return };
        if device.cast::<ID3D12Device13>().is_err() {
            return;
        }
        // SAFETY: an allocation of the test's own.
        unsafe {
            let base = mem::VirtualAlloc(std::ptr::null(), 8 * K64, mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH, mem::PAGE_READWRITE).cast::<u8>();
            let (start, len) = (base as u64 + K64 as u64 + 0x1230, 2 * K64 as u64 + 5);
            let placed = place_part(&device, start, len).unwrap_or_else(|e| panic!("not placed: {e:?}"));
            assert_eq!(placed.bias, 0x1230);
            assert_eq!(placed.gpu, placed.buffer.GetGPUVirtualAddress() + 0x1230);
            assert_eq!(placed.buffer.GetDesc().Width, 3 * K64 as u64, "the pages that hold the buffer");
            let mut rig = Rig::new(&device).unwrap();
            fill(start as *mut u8, len as usize, 7);
            let got = rig.fetch(&placed.buffer, placed.bias, len as usize).unwrap();
            assert!(same(start as *const u8, &got), "the GPU reads the title buffer's bytes");
            rig.store(&placed.buffer, placed.bias + 16, &[0xa5; 64]).unwrap();
            assert!(same((start + 16) as *const u8, &[0xa5; 64]), "the GPU's write is at the title's address");
            drop(placed);
            // Half of it decommitted: turned down, the host not asked.
            // The heap lets go of the pages a moment after its last
            // reference, if the adapter is busy with other tests' work.
            let gone = (0..500).any(|_| {
                let done = mem::VirtualFree(base.add(2 * K64).cast(), K64, mem::MEM_DECOMMIT) != 0;
                if !done {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                done
            });
            assert!(gone, "the heap keeps the pages");
            assert!(matches!(place_part(&device, start, len), Err(None)));
            mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE);
        }
    }

    /// The census names each kind of memory.
    #[test]
    fn census_tells_private_memory_from_views() {
        // SAFETY: an allocation of the test's own.
        unsafe {
            let base = mem::VirtualAlloc(std::ptr::null(), 8 * K64, mem::MEM_RESERVE | mem::MEM_COMMIT, mem::PAGE_READWRITE) as u64;
            let view = 0x7_8000_0000u64;
            title_memory_view(view as usize, 2 * K64, 5, 0);
            title_memory_view(view as usize + 2 * K64, K64, 5, 9 * K64 as u64);
            let lines = census_of(&[(base, 2 * K64 as u64, false), (base + 4 * K64 as u64, K64 as u64, true), (view, K64 as u64, true), (view, 3 * K64 as u64, false)]);
            let text = lines.join("\n");
            assert!(text.contains("census, title buffers: 2 of"), "{text}");
            assert!(text.contains("census,   private, committed whole (a part can be opened): 1 of"), "{text}");
            assert!(text.contains("census,   view memory, scattered pages: 1 of"), "{text}");
            assert!(text.contains("census,   view memory, one run of a section (one placed buffer): 1 of"), "{text}");
            views_gone(view as usize, 3 * K64);
            mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE);
        }
    }

    /// Memory as the runtime shows the title's 32-bit reservation with
    /// `VICTORY_LOW_PRIVATE_WATCH=1` (xmem `lowprivate`): a placeholder piece
    /// replaced by committed, write-watched private memory. A part of it
    /// opens as a heap (`OpenExistingHeapFromAddress1`); the GPU reads the
    /// CPU's bytes and its write is at the title's address; the write watch
    /// still names every 4 KiB page the CPU writes (randomized), the heap
    /// standing; once the heap is gone the memory goes back to a placeholder.
    /// Lines, and `Err` with what failed.
    fn low_private_part(device: &ID3D12Device) -> Result<Vec<String>, String> {
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        const SIZE: usize = 64 * K64;
        let mut lines = Vec::new();
        // SAFETY (the whole function): memory of the test's own, `2 * SIZE`
        // bytes of placeholder, the first half replaced by private memory.
        unsafe {
            let base = mem::VirtualAlloc2(
                GetCurrentProcess(),
                std::ptr::null(),
                2 * SIZE,
                mem::MEM_RESERVE | mem::MEM_RESERVE_PLACEHOLDER,
                mem::PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            ) as usize;
            if base == 0 {
                return Err("no placeholder".into());
            }
            if mem::VirtualFree(base as *mut c_void, SIZE, mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER) == 0 {
                return Err("placeholder not split".into());
            }
            let at = mem::VirtualAlloc2(
                GetCurrentProcess(),
                base as *const c_void,
                SIZE,
                mem::MEM_RESERVE | mem::MEM_COMMIT | mem::MEM_REPLACE_PLACEHOLDER | MEM_WRITE_WATCH,
                mem::PAGE_READWRITE,
                std::ptr::null_mut(),
                0,
            ) as usize;
            if at != base {
                return Err(format!("write-watched private memory not made in the placeholder: {}", std::io::Error::last_os_error()));
            }
            let (start, len) = (base + K64 + 0x40, 16 * K64);
            let placed = place_part(device, start as u64, len as u64).map_err(|e| format!("not opened in place: {e:?}"))?;
            let mut rig = Rig::new(device).map_err(|e| format!("rig: {e:?}"))?;
            fill(start as *mut u8, len, 3);
            let got = rig.fetch(&placed.buffer, placed.bias, len).map_err(|e| format!("fetch: {e:?}"))?;
            if !same(start as *const u8, &got) {
                return Err("the GPU does not read the CPU's bytes".into());
            }
            lines.push("the GPU reads the CPU's bytes in place: true".into());
            // Randomized CPU writes, the heap standing: every page named.
            let mut seed = 0x2545_f491_4f6c_dd1du64;
            let mut next = move || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed
            };
            let (mut missed, mut extra, mut rounds_writes) = (0usize, 0usize, 0usize);
            for _ in 0..200 {
                mem::ResetWriteWatch(base as *const c_void, SIZE);
                let mut want: Vec<usize> = Vec::new();
                for _ in 0..(1 + next() % 32) {
                    let byte = base + next() as usize % SIZE;
                    (byte as *mut u8).write_volatile(next() as u8);
                    want.push(byte & !4095);
                }
                want.sort_unstable();
                want.dedup();
                rounds_writes += want.len();
                let mut found = vec![std::ptr::null_mut::<c_void>(); SIZE / 4096];
                let (mut count, mut granularity) = (found.len(), 0u32);
                if mem::GetWriteWatch(0, base as *const c_void, SIZE, found.as_mut_ptr(), &mut count, &mut granularity) != 0 {
                    return Err("the write watch refused, the heap standing".into());
                }
                let got: Vec<usize> = found[..count].iter().map(|&a| a as usize).collect();
                missed += want.iter().filter(|w| !got.contains(w)).count();
                extra += got.iter().filter(|g| !want.contains(g)).count();
            }
            lines.push(format!("the write watch, the heap standing: {rounds_writes} pages written in 200 rounds, {missed} missed, {extra} named unwritten"));
            if missed != 0 || extra != 0 {
                return Err(lines.join("; "));
            }
            mem::ResetWriteWatch(base as *const c_void, SIZE);
            rig.store(&placed.buffer, placed.bias + 4096, &[0x3c; 256]).map_err(|e| format!("store: {e:?}"))?;
            if !same((start + 4096) as *const u8, &[0x3c; 256]) {
                return Err("the GPU's write is not at the title's address".into());
            }
            let mut found = vec![std::ptr::null_mut::<c_void>(); SIZE / 4096];
            let (mut count, mut granularity) = (found.len(), 0u32);
            let watched = mem::GetWriteWatch(0, base as *const c_void, SIZE, found.as_mut_ptr(), &mut count, &mut granularity) == 0;
            lines.push(format!(
                "the GPU's write is at the title's address: true; the write watch names {} pages for it (the software adapter writes with the CPU; a card's own writes are the question)",
                if watched { count.to_string() } else { "no answer".into() }
            ));
            drop(placed);
            drop(rig);
            // The heap lets go of the pages a moment after its last reference.
            let back = (0..500).any(|_| {
                let done = mem::VirtualFree(base as *mut c_void, SIZE, mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER) != 0;
                if !done {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                done
            });
            lines.push(format!("back to a placeholder once the heap is gone: {back}"));
            mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE);
            mem::VirtualFree((base + SIZE) as *mut c_void, 0, mem::MEM_RELEASE);
            if !back {
                return Err(lines.join("; "));
            }
        }
        Ok(lines)
    }

    /// [`low_private_part`] on the software adapter.
    #[test]
    fn warp_low_private_memory_opens_in_place_and_stays_watched() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = warp() else { return };
        if device.cast::<ID3D12Device13>().is_err() {
            return;
        }
        for line in low_private_part(&device).unwrap_or_else(|e| panic!("{e}")) {
            eprintln!("low private, software adapter: {line}");
        }
    }

    /// [`low_private_part`] on the PC's first adapter (the card): run with
    /// `--ignored --exact --nocapture`.
    #[test]
    #[ignore = "opens the card"]
    fn card_low_private_memory_opens_in_place_and_stays_watched() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: device creation on the default adapter.
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap() };
        let device = device.unwrap();
        for line in low_private_part(&device).unwrap_or_else(|e| panic!("{e}")) {
            eprintln!("low private, card: {line}");
        }
    }

    // ---- card canaries: L0 byte exactness and the flight snapshot ----

    use windows::Win32::Graphics::Direct3D12::{ID3D12CommandList, ID3D12Resource};

    /// The PC's first adapter (the card), with `ID3D12Device13` (a heap on a
    /// part of an allocation). A canary that finds neither says so in one
    /// line and fails: a silent return would read as a pass.
    fn card_device() -> ID3D12Device {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Direct3D12::{D3D12CreateDevice, ID3D12Device13};
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: device creation on the default adapter.
        if let Err(e) = unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) } {
            eprintln!("CANARY INCONCLUSIVE: the real adapter could not be created: {e}");
            panic!("CANARY INCONCLUSIVE: no card device");
        }
        let device = device.unwrap_or_else(|| panic!("CANARY INCONCLUSIVE: D3D12CreateDevice gave no device"));
        if let Err(e) = device.cast::<ID3D12Device13>() {
            eprintln!("CANARY INCONCLUSIVE: the card has no ID3D12Device13 (a part of an allocation): {e}");
            panic!("CANARY INCONCLUSIVE: no ID3D12Device13");
        }
        device
    }

    /// A private write-watched allocation of `bytes`, below 4 GiB if the host
    /// places it there (the L0 gate's 32-bit reservation), else anywhere.
    /// Returns the base and whether it is below 4 GiB.
    pub(crate) fn card_low_allocation(bytes: usize) -> (usize, bool) {
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        const LOW: [usize; 8] = [
            0x3000_0000, 0x3800_0000, 0x4000_0000, 0x4800_0000, 0x5000_0000, 0x5800_0000, 0x6000_0000, 0x6800_0000,
        ];
        for hint in LOW {
            // SAFETY: an allocation of the canary's own at a hint address.
            let at = unsafe {
                mem::VirtualAlloc2(
                    GetCurrentProcess(),
                    hint as *const c_void,
                    bytes,
                    mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH,
                    mem::PAGE_READWRITE,
                    std::ptr::null_mut(),
                    0,
                )
            } as usize;
            if at == hint {
                return (at, true);
            }
            if at != 0 {
                // SAFETY: ours.
                unsafe { mem::VirtualFree(at as *mut c_void, 0, mem::MEM_RELEASE) };
            }
        }
        // SAFETY: anywhere the host likes.
        let at = unsafe {
            mem::VirtualAlloc2(
                GetCurrentProcess(),
                std::ptr::null(),
                bytes,
                mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH,
                mem::PAGE_READWRITE,
                std::ptr::null_mut(),
                0,
            )
        } as usize;
        (at, false)
    }

    /// Frees an allocation of [`card_low_allocation`] once its heaps are gone.
    pub(crate) fn card_release(base: usize) {
        for _ in 0..500 {
            // SAFETY: the canary's own allocation.
            if unsafe { mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE) } != 0 {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the allocation did not go after its heaps were dropped");
    }

    /// Every 8-byte word of `[at, at + bytes)` is a pattern of its offset:
    /// a wrong offset of even one page reads different bytes.
    fn fill_offsets(at: usize, bytes: usize) {
        for w in 0..(bytes / 8) {
            // SAFETY: the canary's own committed memory.
            unsafe { (at as *mut u64).add(w).write_volatile((w as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)) };
        }
    }

    /// Every 8-byte word of `[at, at + bytes)` is a pattern of its offset and
    /// `epoch`: an epoch change alters every word.
    fn fill_epoch(at: usize, bytes: usize, epoch: u64) {
        for w in 0..(bytes / 8) {
            // SAFETY: the canary's own committed memory.
            unsafe {
                (at as *mut u64).add(w).write_volatile(
                    (w as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ epoch.wrapping_mul(0x0123_4567_89AB_CDEF),
                )
            };
        }
    }

    /// The bytes of `[at, at + bytes)` as the CPU sees them.
    fn cpu_bytes(at: usize, bytes: usize) -> Vec<u8> {
        // SAFETY: the canary's own committed memory.
        unsafe { std::slice::from_raw_parts(at as *const u8, bytes).to_vec() }
    }

    /// Compares `got` with `expect` (the source's bytes captured before the
    /// copy), printing the first differing bytes; returns how many differ.
    fn compare_bytes(expect: &[u8], got: &[u8], title_at: usize) -> usize {
        let mut bad = 0usize;
        for (i, (&w, &g)) in expect.iter().zip(got.iter()).enumerate() {
            if w != g {
                bad += 1;
                if bad <= 8 {
                    eprintln!("  MISMATCH at title {:#x} (byte {i}): want {w:#04x}, got {g:#04x}", title_at + i);
                }
            }
        }
        bad
    }

    /// Records one `CopyBufferRegion` on the rig's own list, closed, not
    /// submitted: the caller may change the source before [`execute`].
    fn record_copy(rig: &mut Rig, dest: &ID3D12Resource, dest_at: u64, src: &ID3D12Resource, src_at: u64, n: u64) {
        // SAFETY: the rig's own allocator and list, nothing in flight on them.
        unsafe {
            rig.allocator.Reset().expect("allocator reset");
            rig.list.Reset(&rig.allocator, None).expect("list reset");
            rig.list.CopyBufferRegion(dest, dest_at, src, src_at, n);
            rig.list.Close().expect("list close");
        }
    }

    /// Submits what [`record_copy`] recorded, without waiting.
    fn execute(rig: &mut Rig) {
        // SAFETY: the rig's own queue, list and fence.
        unsafe {
            rig.queue.ExecuteCommandLists(&[Some(rig.list.cast::<ID3D12CommandList>().expect("list as a command list"))]);
            rig.done += 1;
            rig.queue.Signal(&rig.fence, rig.done).expect("fence signal");
            rig.fence.SetEventOnCompletion(rig.done, rig.event).expect("fence event");
        }
    }

    /// Waits for the list [`execute`] submitted (ten seconds at most).
    fn wait(rig: &mut Rig) {
        use windows::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: the rig's own event and device.
        unsafe {
            let rc = WaitForSingleObject(rig.event, 10_000).0;
            assert_eq!(rc, 0, "the fence did not signal within ten seconds");
            rig.device.GetDeviceRemovedReason().expect("the device stayed");
        }
    }

    /// An upload buffer holding `bytes`, as the CPU path snapshots a copy at
    /// its prepare.
    fn snapshot(rig: &Rig, bytes: &[u8]) -> ID3D12Resource {
        use windows::Win32::Graphics::Direct3D12::{D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ};
        let up = rig
            .committed(D3D12_HEAP_TYPE_UPLOAD, bytes.len() as u64, D3D12_RESOURCE_STATE_GENERIC_READ)
            .expect("an upload buffer");
        let mut data = std::ptr::null_mut();
        // SAFETY: the mapping holds the buffer's bytes until unmapped.
        unsafe {
            up.Map(0, None, Some(&mut data)).expect("map");
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), data.cast::<u8>(), bytes.len());
            up.Unmap(0, None);
        }
        up
    }

    /// Two readers of disjoint ranges still hold the same guest page. One
    /// retirement cannot make the page writable while the other can read it.
    #[test]
    #[ignore = "opens a two-view section on the real GPU"]
    fn card_l0_dual_view_shared_page_survives_first_retirement() {
        use windows::Win32::Graphics::Direct3D12::{D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON};
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE as RawHandle, INVALID_HANDLE_VALUE};

        const SECTION_BYTES: usize = 32 * K64;
        const PAGE_BYTES: usize = 4096;
        const HALF: usize = PAGE_BYTES / 2;

        struct Section(RawHandle);
        impl Drop for Section {
            fn drop(&mut self) {
                // SAFETY: this test owns the handle.
                unsafe { CloseHandle(self.0) };
            }
        }

        struct ReaderGate(ID3D12Fence);
        impl Drop for ReaderGate {
            fn drop(&mut self) {
                // SAFETY: our own fence, released even when an assertion fails.
                let _ = unsafe { self.0.Signal(1) };
            }
        }

        assert!(crate::safecopy::on(), "the protection probe needs the safe-copy fault handler");
        let device = card_device();
        // SAFETY: new unnamed section of our own, with the whole range committed.
        let handle = unsafe {
            mem::CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_COMMIT, 0, SECTION_BYTES as u32, std::ptr::null())
        };
        assert!(!handle.is_null(), "create the committed section: {}", std::io::Error::last_os_error());
        let section = Section(handle);
        let gpu = [0x3000_0000usize, 0x4000_0000, 0x5000_0000, 0x6000_0000].into_iter().find_map(|hint| {
            // SAFETY: maps our section only if the requested low address is free.
            let address = unsafe { mem::MapViewOfFileEx(section.0, mem::FILE_MAP_ALL_ACCESS, 0, 0, SECTION_BYTES, hint as *const c_void).Value };
            (!address.is_null()).then(|| SectionView(address as usize))
        }).unwrap_or_else(|| panic!("map the low section view: {}", std::io::Error::last_os_error()));
        // SAFETY: a separately chosen address for another view of our section.
        let view = unsafe { mem::MapViewOfFile(section.0, mem::FILE_MAP_WRITE, 0, 0, SECTION_BYTES).Value };
        assert!(!view.is_null(), "map the guest section view: {}", std::io::Error::last_os_error());
        let guest = SectionView(view as usize);
        assert_ne!(gpu.0, guest.0, "two distinct views of the section");
        let heap = open(&device, From::Region(gpu.0)).expect("open the low-address section view");
        let source = place(&device, &heap, 0, SECTION_BYTES as u64).expect("placed source buffer");
        let protect = |protection| {
            let mut old = 0;
            // SAFETY: this page belongs to the guest view and the heap uses the other view.
            assert_ne!(unsafe { mem::VirtualProtect(guest.0 as *const c_void, PAGE_BYTES, protection, &mut old) }, 0, "change the guest page protection");
            old
        };
        let retire = |rig: &mut Rig| {
            wait(rig);
            // SAFETY: the live native fence of this rig, signalled once per copy.
            assert_eq!(unsafe { rig.fence.GetCompletedValue() }, rig.done, "the consuming fence is confirmed");
        };

        for early_release in [false, true] {
            fill_epoch(guest.0, PAGE_BYTES, 1);
            let original = cpu_bytes(guest.0, PAGE_BYTES);
            let mut readers = 2;
            let writable = protect(mem::PAGE_READONLY);
            let mut first = Rig::new(&device).expect("first hardware reader");
            let mut second = Rig::new(&device).expect("second hardware reader");
            let first_dest = first.committed(D3D12_HEAP_TYPE_DEFAULT, HALF as u64, D3D12_RESOURCE_STATE_COMMON).expect("first destination");
            let second_dest = second.committed(D3D12_HEAP_TYPE_DEFAULT, HALF as u64, D3D12_RESOURCE_STATE_COMMON).expect("second destination");
            // SAFETY: our own fence ahead of the second reader on its private queue.
            let gate = ReaderGate(unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("native gate") });
            unsafe { second.queue.Wait(&gate.0, 1).expect("hold the second reader") };
            record_copy(&mut second, &second_dest, 0, &source, HALF as u64, HALF as u64);
            execute(&mut second);
            record_copy(&mut first, &first_dest, 0, &source, 0, HALF as u64);
            execute(&mut first);
            retire(&mut first);
            readers -= 1;

            // SAFETY: this is the private native fence after the still-blocked copy.
            assert_eq!(unsafe { second.fence.GetCompletedValue() }, 0, "second reader remains in flight");
            if early_release || readers == 0 {
                protect(writable);
            }
            let replacement = vec![0xA7u8; HALF];
            // SAFETY: the write targets our guest view, and safe-copy reports a protection fault.
            let write_guest = || unsafe { crate::safecopy::copy((guest.0 + HALF) as *mut u8, replacement.as_ptr(), HALF) };
            assert_eq!(write_guest(), early_release, "the intervening guest write must fail while a reader holds the page");

            // SAFETY: the gate releases only the second reader.
            unsafe { gate.0.Signal(1).expect("release the second reader") };
            retire(&mut second);
            readers -= 1;
            if readers == 0 {
                protect(writable);
            }
            assert!(write_guest(), "the guest can write after the last reader retired");
            let first_bytes = first.fetch(&first_dest, 0, HALF).expect("read back first destination");
            let second_bytes = second.fetch(&second_dest, 0, HALF).expect("read back second destination");
            assert_eq!(first_bytes, original[..HALF], "first reader saw its original bytes");
            assert_eq!(second_bytes, if early_release { &replacement } else { &original[HALF..] }, "second reader's bytes");
            eprintln!("CANARY PASS (dual-view shared page): early release={early_release}, both {HALF}-byte readers confirmed");
        }
    }

    /// Brackets an actual L0 read on the hardware queue around an emulated
    /// guest fence publication. The guest allocator is exercised separately.
    #[test]
    #[ignore = "opens a heap on the real GPU"]
    fn card_l0_guest_reuse_signal_order() {
        use windows::Win32::Graphics::Direct3D12::{D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON};

        const SPAN: usize = 16 << 20;
        const OFFSET: usize = 4096;
        const LEN: usize = 4096;
        const TOKEN: u64 = (1 << 56) | 7;
        let device = card_device();
        let (base, low) = card_low_allocation(SPAN);
        assert!(base != 0 && low, "a 32-bit private allocation");
        let placed = place_part(&device, base as u64, SPAN as u64).expect("a heap on that allocation");
        let mut rig = Rig::new(&device).expect("a hardware queue");
        let dest = rig.committed(D3D12_HEAP_TYPE_DEFAULT, LEN as u64, D3D12_RESOURCE_STATE_COMMON).expect("destination");

        let begin = std::time::Instant::now();
        let tick = || begin.elapsed().as_nanos();
        // Adjacent CPU actions can land in the same clock tick. Sample a
        // later tick before starting the next measured action.
        let next_tick = |previous| loop {
            let now = tick();
            if now > previous {
                break now;
            }
            std::hint::spin_loop();
        };
        let reached = |value: u64| value.wrapping_sub(TOKEN) & (1 << 55) == 0;
        for (flight, early) in [(1, false), (2, true)] {
            let at = base + OFFSET;
            fill_epoch(at, LEN, 1);
            let original = cpu_bytes(at, LEN);

            let mut guest = std::ptr::null();
            assert_eq!(crate::fence::create(std::ptr::null(), 6, 0, &crate::fence::FENCE_IIDS[0], &mut guest), crate::object::S_OK);
            assert!(!guest.is_null());
            // SAFETY: the successful constructor returned an owned guest fence interface.
            let guest_fence = unsafe { ID3D12Fence::from_raw(guest.cast_mut().cast()) };
            // SAFETY: plain creation of a native fence for controlling when the copy can run.
            let gate: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("native gate") };
            assert!(!reached(unsafe { guest_fence.GetCompletedValue() }));

            record_copy(&mut rig, &dest, 0, &placed.buffer, placed.bias + OFFSET as u64, LEN as u64);
            // SAFETY: a private queue and a live unsignalled gate ahead of the copy.
            unsafe { rig.queue.Wait(&gate, 1).expect("enqueue the read gate") };
            let submit = tick();
            execute(&mut rig);

            let mut open_gate = |previous| {
                let read_lower = next_tick(previous);
                // SAFETY: this is the CPU signal that releases this arm's read.
                unsafe { gate.Signal(1).expect("open the read gate") };
                wait(&mut rig);
                (read_lower, tick())
            };
            let publish = || {
                let lower = tick();
                crate::fence::set(guest, 7);
                let upper = tick();
                // SAFETY: our live guest interface. This is the token threshold used by the allocator.
                assert!(reached(unsafe { guest_fence.GetCompletedValue() }));
                (lower, upper)
            };
            let reuse = |previous| {
                let lower = next_tick(previous);
                fill_epoch(at, LEN, 2);
                (lower, tick())
            };

            let ((read_lower, retire), (done_lower, done_upper), (reuse_lower, reuse_upper)) = if early {
                let done = publish();
                let reuse = reuse(done.1);
                let read = open_gate(reuse.1);
                assert!(done.1 < reuse.0 && reuse.1 < read.0, "the native gate brackets the early reuse");
                (read, done, reuse)
            } else {
                let read = open_gate(submit);
                let done = publish();
                let reuse = reuse(done.1);
                assert!(read.1 <= done.0, "the consuming fence must precede publication");
                (read, done, reuse)
            };

            let got = rig.fetch(&dest, 0, LEN).expect("read back the copy");
            let expected = if early { cpu_bytes(at, LEN) } else { original };
            assert!(got == expected, "the expected epoch reaches the real card");
            let key = format!("{flight}:{base}:{flight}:{at}:{}", at + LEN);
            eprintln!(
                "LEAN_ORDER early={early} submit:{submit}:{submit}:{key} read:{read_lower}:{retire}:{key} retire:{retire}:{retire}:{key} verified-done:{done_lower}:{done_upper}:{key} reuse:{reuse_lower}:{reuse_upper}:{key}"
            );
        }
        drop(placed);
        drop(rig);
        card_release(base);
    }

    /// REAL-CARD canary: the L0 direct copy is byte exact on the 5080.
    ///
    /// The patchy, stale road-tile picture after a live session could be the
    /// L0 direct path reading the wrong bytes. The existing byte-exact test is
    /// on the software adapter (`warp_direct_copy_from_a_sub_span_heap_is_byte_exact`),
    /// and a software pass does not clear the card. This test does the same
    /// compare on the PC's adapter: a heap on the SECOND 16 MiB of a 32 MiB
    /// private write-watched allocation (off = 16 MiB) and a heap on the whole
    /// buffer (off = 0), a copy read through the heap on a real queue, a wait
    /// on its fence, and every byte compared with the title's bytes captured
    /// before the copy.
    ///
    /// Also: the write watch after the open (a CPU store is named, a GPU copy
    /// into the span names nothing: the DMA blindness), two overlapping heaps
    /// over one backing (case C), the bytes just outside a copied run (case
    /// D), and every compare after the fence (case E). MUST FAIL on the old
    /// formula `bias + off + a` (out of the placed span here; a one-page
    /// shift in range is shown to change the bytes).
    #[test]
    #[ignore = "opens the card"]
    fn card_l0_sub_span_copy_is_byte_exact_canary() {
        const MIB: usize = 1 << 20;
        const BYTES: usize = 32 * MIB;
        const SPAN: usize = 16 * MIB;
        const OFF: u64 = SPAN as u64;

        let device = card_device();
        let (base, low) = card_low_allocation(BYTES);
        assert_ne!(base, 0, "CANARY INCONCLUSIVE: no private write-watched allocation");
        eprintln!("card canary: {BYTES} bytes at {base:#x}..{:#x}, below 4 GiB: {low}", base + BYTES);
        fill_offsets(base, BYTES);
        let mut rig = Rig::new(&device).expect("a rig of the canary's own");
        let mut compared = 0usize;
        let mut runs = 0usize;
        let mut mismatches = 0usize;

        // The whole-buffer heap (off 0): today's path, the positive control.
        {
            let placed = place_part(&device, base as u64, BYTES as u64).unwrap_or_else(|e| {
                eprintln!("CANARY INCONCLUSIVE: the card refused the heap on the whole 32 MiB: {e:?}");
                panic!("CANARY INCONCLUSIVE: whole-buffer open refused");
            });
            assert_eq!(placed.bias, 0, "a 64 KiB aligned start: bias 0");
            let before = mismatches;
            for (a, n) in [(0x1000usize, 0x8000usize), (SPAN + 0x2000, 0x1_0000usize)] {
                let src = crate::shadow::l0_source_offset(placed.bias, 0, a);
                let expect = cpu_bytes(base + a, n);
                let got = rig.fetch(&placed.buffer, src, n).expect("a copy at the whole-buffer offset");
                compared += n;
                runs += 1;
                mismatches += compare_bytes(&expect, &got, base + a);
            }
            eprintln!(
                "CASE whole-buffer (off=0): {}; {} bytes, {} mismatches",
                if mismatches == before { "PASS" } else { "FAIL" },
                compared,
                mismatches - before
            );
            drop(placed);
        }

        // The watch is clean before the open, so a probe that names pages
        // after it is the open's doing (MEASURED on the card, one part).
        unsafe { mem::ResetWriteWatch(base as *const c_void, BYTES) };
        let placed = place_part(&device, (base + SPAN) as u64, SPAN as u64).unwrap_or_else(|e| {
            eprintln!("CANARY INCONCLUSIVE: the card refused the heap on the second 16 MiB: {e:?}");
            panic!("CANARY INCONCLUSIVE: per-run open refused");
        });
        assert_eq!(placed.bias, 0, "a 64 KiB aligned start: bias 0");
        let probe = write_watch_probe((base + SPAN) as u64, SPAN as u64);
        eprintln!("post-open write watch over the opened 16 MiB: {probe:?}");
        assert!(
            matches!(probe, WatchAnswer::Pages(n) if n > 0) || probe == WatchAnswer::Many,
            "MUST FAIL if the watch names nothing after the open: the refresh would send nothing for it"
        );

        // The per-run runs. a is the buffer offset; the source offset is the
        // production helper bias + a - off.
        let mut out_of_range = 0usize;
        let before = mismatches;
        for (a, n) in [
            (SPAN, 0x8000usize),
            (SPAN + 4 * MIB + 0x2000, 0x1_0000usize),
            (SPAN + 15 * MIB, 0x1000usize),
        ] {
            let src = crate::shadow::l0_source_offset(placed.bias, OFF, a);
            let wrong = placed.bias + OFF + a as u64;
            assert_ne!(wrong, src, "the old formula differs when off is not 0");
            if wrong >= SPAN as u64 {
                out_of_range += 1;
            }
            let expect = cpu_bytes(base + a, n);
            let guards = (cpu_bytes(base + a - 64, 64), cpu_bytes(base + a + n, 64));
            let got = rig.fetch(&placed.buffer, src, n).expect("a copy from the second 16 MiB at the production offset");
            compared += n;
            runs += 1;
            mismatches += compare_bytes(&expect, &got, base + a);
            // CASE D: the bytes just outside the run are untouched.
            assert_eq!(cpu_bytes(base + a - 64, 64), guards.0, "CASE D FAIL: the 64 bytes before a={a:#x} changed");
            assert_eq!(cpu_bytes(base + a + n, 64), guards.1, "CASE D FAIL: the 64 bytes after a={a:#x} changed");
        }
        eprintln!(
            "CASE sub-span (off=16 MiB): {}; {} bytes, {} mismatches; old formula out of the placed span for {out_of_range}/3 runs",
            if mismatches == before { "PASS" } else { "FAIL" },
            compared,
            mismatches - before
        );
        assert_eq!(out_of_range, 3, "the old formula bias+off+a must read out of the placed span");

        // The byte compare itself can fail in range: a one-page shift of the
        // source offset must read different bytes.
        eprintln!("negative control: a one-page shift of the source offset");
        let src0 = crate::shadow::l0_source_offset(placed.bias, OFF, SPAN);
        let expect0 = cpu_bytes(base + SPAN, 0x8000);
        let shifted = rig.fetch(&placed.buffer, src0 + 4096, 0x8000).expect("a one-page shifted read");
        assert!(compare_bytes(&expect0, &shifted, base + SPAN) > 0, "the byte compare must tell a one-page shift apart");
        eprintln!("CASE shift: PASS (an in-range wrong offset gives different bytes)");

        // CASE C: a second, overlapping heap over the same backing resolves
        // the same bytes at the shared pages.
        {
            let nested_at = base + SPAN + K64;
            let nested_len = 8 * MIB;
            let nested = place_part(&device, nested_at as u64, nested_len as u64).unwrap_or_else(|e| {
                eprintln!("CASE C FAIL: the card refused a nested heap over the opened span: {e:?}");
                panic!("CASE C FAIL: nested open refused");
            });
            assert_eq!(nested.bias, 0, "a 64 KiB aligned start: bias 0");
            let shared_at = nested_at + MIB;
            let n = 0x1_0000usize;
            let a_parent = shared_at - base;
            let src_parent = crate::shadow::l0_source_offset(placed.bias, OFF, a_parent);
            let src_nested = (shared_at - nested_at) as u64;
            let got_parent = rig.fetch(&placed.buffer, src_parent, n).expect("the parent heap's read");
            let got_nested = rig.fetch(&nested.buffer, src_nested, n).expect("the nested heap's read");
            let cpu = cpu_bytes(shared_at, n);
            assert!(got_parent == cpu, "CASE C FAIL: the parent heap diverges from the CPU at the shared pages");
            assert!(got_nested == cpu, "CASE C FAIL: the nested heap diverges from the CPU at the shared pages");
            assert!(got_parent == got_nested, "CASE C FAIL: two heaps over one backing disagree");
            eprintln!("CASE C (overlapping heaps, one backing): PASS");
            drop(nested);
        }

        // A CPU store with the heap standing is named by the write watch.
        unsafe { mem::ResetWriteWatch(base as *const c_void, BYTES) };
        unsafe {
            (base as *mut u8).write_volatile(0x11);
            ((base + SPAN + 4096) as *mut u8).write_volatile(0x22);
        }
        let mut found = vec![std::ptr::null_mut::<c_void>(); BYTES / 4096];
        let (mut count, mut granularity) = (found.len(), 0u32);
        let rc = unsafe { mem::GetWriteWatch(0, base as *const c_void, BYTES, found.as_mut_ptr(), &mut count, &mut granularity) };
        assert_eq!(rc, 0, "the watch answers with the heap standing");
        let named: Vec<usize> = found[..count].iter().map(|&p| p as usize).collect();
        eprintln!(
            "CPU stores with the heap standing: {count} pages named (outside the heap: {}, inside the opened span: {})",
            named.contains(&base),
            named.contains(&(base + SPAN + 4096))
        );
        assert!(named.contains(&base), "MUST FAIL if the watch goes silent: a CPU page outside the heap");
        assert!(named.contains(&(base + SPAN + 4096)), "MUST FAIL if the watch goes silent: a CPU page inside the opened span");

        // A GPU copy into the opened span lands at the title's address and
        // names no page: the DMA blindness (landings are declared for this).
        unsafe { mem::ResetWriteWatch(base as *const c_void, BYTES) };
        let a_gpu = SPAN + 4096;
        let src_gpu = crate::shadow::l0_source_offset(placed.bias, OFF, a_gpu);
        rig.store(&placed.buffer, src_gpu, &[0x3c; 256]).expect("a GPU copy into the opened span");
        assert!(same((base + a_gpu) as *const u8, &[0x3c; 256]), "the GPU's write is at the title's address through the heap");
        let (mut count, mut granularity) = (found.len(), 0u32);
        let rc = unsafe { mem::GetWriteWatch(0, base as *const c_void, BYTES, found.as_mut_ptr(), &mut count, &mut granularity) };
        assert_eq!(rc, 0, "the watch answers after a GPU write");
        eprintln!("GPU DMA write into the opened span: {count} pages named (the DMA blindness: expected 0)");
        assert_eq!(count, 0, "MUST FAIL if the card's own DMA is named: the watch cannot see it");

        // CASE E: Rig::fetch waits on the fence before it maps the readback;
        // every compare above is against the bytes captured before the copy.
        eprintln!("CASE E (every compare after the fence): PASS");

        drop(placed);
        drop(rig);
        card_release(base);
        eprintln!(
            "CANARY {} (L0 byte exactness on the card): {compared} bytes in {runs} runs, {mismatches} mismatching bytes; old formula out of range 3/3; a one-page shift differs",
            if mismatches == 0 { "PASS" } else { "FAIL" }
        );
        assert_eq!(mismatches, 0, "CANARY FAIL: the L0 direct copy is not byte exact on the card (see the mismatches above)");
    }

    /// REAL-CARD canary: what an L0 direct copy samples, the bytes at its
    /// recording or the title's live memory when the flight runs.
    ///
    /// The CPU path copies the bytes into an upload buffer when the copy is
    /// prepared, so the flight holds the bytes of the frame that laid it out.
    /// An L0 direct copy names the title's own memory, so the card reads it
    /// when the flight runs. A title ring reused between prepare and execution
    /// would then be read at the newer value, or half old and half new. This
    /// canary records the copy, rewrites the source, then submits: the
    /// snapshot rule wants the bytes of the recording; live memory gives the
    /// rewrite. The upload-snapshot copy is the control (it must hold the
    /// recording's bytes).
    ///
    /// Case letters follow the peer review: A the single flight, B two flights
    /// on one ring slot, F the ordered CPU/GPU collision. The A FAIL is the
    /// finding: an L0 direct copy from a reused ring is not a snapshot.
    #[test]
    #[ignore = "opens the card"]
    fn card_l0_flight_snapshot_canary() {
        use windows::Win32::Graphics::Direct3D12::{D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON};
        const MIB: usize = 1 << 20;
        const BYTES: usize = 16 * MIB;
        const SLOT: usize = 0x1000;
        const N: usize = 4096;

        let device = card_device();
        let (base, low) = card_low_allocation(BYTES);
        assert_ne!(base, 0, "CANARY INCONCLUSIVE: no private write-watched allocation");
        eprintln!("card canary (flight snapshot): {BYTES} bytes at {base:#x}, below 4 GiB: {low}");
        let placed = place_part(&device, base as u64, BYTES as u64).unwrap_or_else(|e| {
            eprintln!("CANARY INCONCLUSIVE: the card refused the heap: {e:?}");
            panic!("CANARY INCONCLUSIVE: open refused");
        });
        assert_eq!(placed.bias, 0, "a 64 KiB aligned start: bias 0");
        let mut rig = Rig::new(&device).expect("a rig of the canary's own");

        // Use the production predicate with an otherwise eligible GPU-RO range.
        let routes_l0 = |immutable_source| {
            crate::shadow::l0_run_allowed(true, immutable_source, true, false, false, false, true, SLOT, SLOT + N, BYTES as u64, 0, BYTES as u64)
        };
        assert!(!routes_l0(false), "MUST FAIL if the classifier admits a mutable source to live L0 (PB-18)");
        assert!(routes_l0(true), "MUST FAIL if the classifier excludes an immutable source (positive control)");

        // ---- A: the MUTABLE source (the default). It is NOT routed direct:
        // the snapshot the CPU path makes at prepare goes to the card, and
        // the destination at its own fence holds the recording, though the
        // source was rewritten between record and execute. The destination
        // against the snapshot decides; no source comparison does.
        fill_epoch(base + SLOT, N, 1);
        let recorded = cpu_bytes(base + SLOT, N);
        let up_a = snapshot(&rig, &recorded);
        let dest = rig
            .committed(D3D12_HEAP_TYPE_DEFAULT, N as u64, D3D12_RESOURCE_STATE_COMMON)
            .expect("a destination buffer");
        assert!(!routes_l0(false), "the mutable source takes the snapshot path");
        record_copy(&mut rig, &dest, 0, &up_a, 0, N as u64);
        fill_epoch(base + SLOT, N, 2);
        execute(&mut rig);
        wait(&mut rig);
        let got = rig.fetch(&dest, 0, N).expect("the flight's readback");
        let a_recording = got == recorded;
        eprintln!(
            "CASE A (mutable source excluded from L0; snapshot at prepare): destination at its own fence holds the recording: {a_recording}"
        );

        // ---- A2: the IMMUTABLE source (declared). It IS routed direct; an
        // immutable source is not rewritten, so the destination holds the
        // recording. The positive control that the L0 path still carries the
        // epoch when the class says it may.
        fill_epoch(base + SLOT, N, 1);
        let recorded2 = cpu_bytes(base + SLOT, N);
        let dest2 = rig
            .committed(D3D12_HEAP_TYPE_DEFAULT, N as u64, D3D12_RESOURCE_STATE_COMMON)
            .expect("a destination buffer");
        assert!(routes_l0(true), "the immutable source routes direct (positive control)");
        record_copy(&mut rig, &dest2, 0, &placed.buffer, SLOT as u64, N as u64);
        execute(&mut rig);
        wait(&mut rig);
        let got2 = rig.fetch(&dest2, 0, N).expect("the immutable source's readback");
        let stable_ok = got2 == recorded2;
        eprintln!("CASE A2 (immutable source routed to L0; not rewritten): destination holds the recording: {stable_ok}");

        // ---- A3: the PB-18 pin. A source LABELLED stable but rewritten
        // between record and execute reaches the card at the newer epoch, so
        // the label is load-bearing and a wrong one corrupts: the gate, not
        // history, is what makes L0 legal.
        fill_epoch(base + SLOT, N, 1);
        let recorded3 = cpu_bytes(base + SLOT, N);
        let dest3 = rig
            .committed(D3D12_HEAP_TYPE_DEFAULT, N as u64, D3D12_RESOURCE_STATE_COMMON)
            .expect("a destination buffer");
        record_copy(&mut rig, &dest3, 0, &placed.buffer, SLOT as u64, N as u64);
        fill_epoch(base + SLOT, N, 2);
        let rewritten = cpu_bytes(base + SLOT, N);
        execute(&mut rig);
        wait(&mut rig);
        let got3 = rig.fetch(&dest3, 0, N).expect("the labelled-stable source's readback");
        let pin = got3 != recorded3 && got3 == rewritten;
        eprintln!(
            "CASE A3 (PB-18 pin: LABELLED stable but rewritten between record and execute): destination holds the rewrite: {pin}; the classifier is what prevents this, not history"
        );

        // ---- B: two flights on one ring slot, both recorded before either
        // ran, the MUTABLE class: each takes its own snapshot, so each holds
        // its own epoch.
        let mut rig_n = Rig::new(&device).expect("a rig");
        let mut rig_n1 = Rig::new(&device).expect("a rig");
        fill_epoch(base + SLOT, N, 1);
        let s1 = cpu_bytes(base + SLOT, N);
        fill_epoch(base + SLOT, N, 2);
        let s2 = cpu_bytes(base + SLOT, N);
        let up_n = snapshot(&rig, &s1);
        let up_n1 = snapshot(&rig, &s2);
        let c_n = rig_n
            .committed(D3D12_HEAP_TYPE_DEFAULT, N as u64, D3D12_RESOURCE_STATE_COMMON)
            .expect("a destination buffer");
        let c_n1 = rig_n1
            .committed(D3D12_HEAP_TYPE_DEFAULT, N as u64, D3D12_RESOURCE_STATE_COMMON)
            .expect("a destination buffer");
        record_copy(&mut rig_n, &c_n, 0, &up_n, 0, N as u64);
        record_copy(&mut rig_n1, &c_n1, 0, &up_n1, 0, N as u64);
        execute(&mut rig_n);
        execute(&mut rig_n1);
        wait(&mut rig_n);
        wait(&mut rig_n1);
        let got_cn = rig_n.fetch(&c_n, 0, N).expect("flight N's readback");
        let got_cn1 = rig_n1.fetch(&c_n1, 0, N).expect("flight N+1's readback");
        let b_snap = got_cn == s1 && got_cn1 == s2;
        eprintln!("CASE B (two mutable flights, one snapshot each): both flights hold their own epoch: {b_snap}");

        // ---- B2: the PB-18 pin for two flights. Two DIRECT copies on one
        // slot, both recorded before either ran: the later epoch reaches both
        // (flight N reads the next flight's bytes). The fail-closed
        // classifier is what keeps this shape off.
        fill_epoch(base + SLOT, N, 1);
        let n_bytes = cpu_bytes(base + SLOT, N);
        let dest_n = rig_n
            .committed(D3D12_HEAP_TYPE_DEFAULT, N as u64, D3D12_RESOURCE_STATE_COMMON)
            .expect("a destination buffer");
        record_copy(&mut rig_n, &dest_n, 0, &placed.buffer, SLOT as u64, N as u64);
        fill_epoch(base + SLOT, N, 2);
        let n1_bytes = cpu_bytes(base + SLOT, N);
        let dest_n1 = rig_n1
            .committed(D3D12_HEAP_TYPE_DEFAULT, N as u64, D3D12_RESOURCE_STATE_COMMON)
            .expect("a destination buffer");
        record_copy(&mut rig_n1, &dest_n1, 0, &placed.buffer, SLOT as u64, N as u64);
        execute(&mut rig_n);
        execute(&mut rig_n1);
        wait(&mut rig_n);
        wait(&mut rig_n1);
        let got_n = rig_n.fetch(&dest_n, 0, N).expect("direct flight N's readback");
        let got_n1 = rig_n1.fetch(&dest_n1, 0, N).expect("direct flight N+1's readback");
        let b_direct_n = got_n == n_bytes;
        let b_direct_n1 = got_n1 == n1_bytes;
        eprintln!(
            "CASE B2 (PB-18 pin: two direct flights on one slot, both recorded before either ran): flight N holds its own epoch: {b_direct_n}; flight N+1 holds its own epoch: {b_direct_n1}"
        );

        // ---- F: a CPU store and a GPU write to one byte, in a stated order.
        // The later one wins: the CPU after the GPU's fence, and the GPU after
        // the CPU store.
        rig.store(&placed.buffer, 0x800, &[0xAA; 8]).expect("a GPU store");
        // SAFETY: the canary's own committed memory.
        let cpu_after_gpu = unsafe {
            *((base + 0x800) as *mut u8) = 0xBB;
            *((base + 0x800) as *const u8)
        };
        // SAFETY: the canary's own committed memory.
        unsafe { *((base + 0x900) as *mut u8) = 0xCC };
        rig.store(&placed.buffer, 0x900, &[0xDD; 8]).expect("a GPU store");
        // SAFETY: the canary's own committed memory.
        let gpu_after_cpu = unsafe { *((base + 0x900) as *const u8) };
        let control_f = cpu_after_gpu == 0xBB && gpu_after_cpu == 0xDD;
        eprintln!(
            "CASE F (same byte, ordered): CPU after the GPU's fence gives {cpu_after_gpu:#04x} (declared 0xbb); GPU after the CPU store gives {gpu_after_cpu:#04x} (declared 0xdd)"
        );

        drop(rig_n1);
        drop(rig_n);
        drop(rig);
        drop(placed);
        card_release(base);
        let pass = a_recording && stable_ok && pin && b_snap && !b_direct_n && b_direct_n1 && control_f;
        eprintln!(
            "CANARY {} (flight snapshot on the card, by injectable class): A mutable excluded, snapshot held {a_recording}; A2 immutable routed, held {stable_ok}; A3 wrong label corrupts {pin}; B two snapshots held {b_snap}; B2 direct flight N contaminated {}, N+1 held {b_direct_n1}; F ordered collision {control_f}",
            if pass { "PASS" } else { "FAIL" },
            !b_direct_n
        );
        assert!(control_f, "CANARY FAIL (control): an ordered CPU/GPU collision broke coherence");
        assert!(
            a_recording,
            "CANARY FAIL (fail-closed): a mutable source left out of L0 did not keep its recording through the snapshot at its own fence"
        );
        assert!(
            stable_ok,
            "CANARY FAIL (positive control): an immutable source routed to L0 did not hold its recording"
        );
        assert!(
            pin,
            "CANARY FAIL (pin): a source labelled stable but rewritten between record and execute did not read the newer epoch; the PB-18 violation is no longer modelled"
        );
        assert!(b_snap, "CANARY FAIL: the two snapshots did not hold their epochs");
        assert!(
            !b_direct_n && b_direct_n1,
            "CANARY FAIL (pin): two direct flights on one slot did not cross-contaminate as measured before"
        );
    }

    #[test]
    fn views_gone_empty_range_leaves_existing_views_alone() {
        let base = 0x7_9000_0000usize;
        let section = 0x77_0001usize;
        title_memory_view(base, K64, section, 0);
        views_gone(base, 0);
        assert_eq!(cover(base, K64), Cover::Run(section, 0));
        views_gone(base, K64);
        assert_eq!(cover(base, K64), Cover::None);
    }
/// T6 (a pin, REFUTE B P1-4): while a heap opened on a private
    /// write-watched run stands, the runtime's release (as `back` calls it)
    /// fails with the invalid-parameter code; the restore keeps the run
    /// private with its bytes; once the heap is gone the release goes. Pins
    /// the restore path of the open/let-go race (the title's remap is
    /// skipped and retried, no bytes lost).
    #[test]
    fn a_heap_open_on_a_private_run_refuses_the_free_and_the_restore_keeps_it() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = warp() else { return };
        if device.cast::<ID3D12Device13>().is_err() {
            return;
        }
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: a placeholder of ours with one private write-watched part.
        unsafe {
            let base = mem::VirtualAlloc2(
                GetCurrentProcess(),
                std::ptr::null(),
                2 * K64,
                mem::MEM_RESERVE | mem::MEM_RESERVE_PLACEHOLDER,
                mem::PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            ) as usize;
            assert_ne!(base, 0);
            assert_ne!(mem::VirtualFree(base as *mut c_void, K64, mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER), 0);
            let at = mem::VirtualAlloc2(
                GetCurrentProcess(),
                base as *const c_void,
                K64,
                mem::MEM_RESERVE | mem::MEM_COMMIT | mem::MEM_REPLACE_PLACEHOLDER | MEM_WRITE_WATCH,
                mem::PAGE_READWRITE,
                std::ptr::null_mut(),
                0,
            ) as usize;
            assert_eq!(at, base);
            fill(base as *mut u8, K64, 5);
            let placed = place_part(&device, base as u64, K64 as u64).expect("a heap on the private part");
            // back()'s release under the standing heap (it lets the heap go
            // first, `l0_dma_let_go`; here it stands): refused with 87.
            assert_eq!(
                mem::VirtualFree(base as *mut c_void, K64, mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER),
                0,
                "MUST FAIL: a release under a standing heap is refused"
            );
            assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(87), "error 87, as back() sees it");
            // The heap goes (as let_go takes it), then back()'s restore:
            // read-write again, the run private with its bytes.
            drop(placed);
            let mut old = 0;
            let restored = (0..500).any(|_| {
                let done = mem::VirtualProtect(base as *const c_void, K64, mem::PAGE_READWRITE, &mut old) != 0;
                if !done {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                done
            });
            assert!(restored, "the restore goes once the heap is gone");
            let want: Vec<u8> = (0..K64).map(|i| (i as u8).wrapping_mul(31).wrapping_add(5)).collect();
            assert!(same(base as *const u8, &want), "the restore keeps the run private with its bytes");
            let gone = (0..500).any(|_| {
                let done =
                    mem::VirtualFree(base as *mut c_void, K64, mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER) != 0;
                if !done {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                done
            });
            assert!(gone, "the release goes once the heap is gone");
            mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE);
        }
    }

    /// P1-2 (S2-REVIEW-1): the post-open watch probe tells the three states
    /// apart that the production fallback acts on. A fresh write-watched
    /// span names nothing (`Pages(0)`); a heap opened in place on it names
    /// its pages (`Pages(n)`, n > 0: the open writes every page, MEASURED on
    /// the card and here); a span NOT made write-watched is refused
    /// (`Refused`, error 87 on the card). The probe does not reset: a second
    /// ask names the same pages (the title's written bits are never
    /// dropped). MUST FAIL if the probe reads nothing after an open (the
    /// production fallback would then never open any heap) or if it resets.
    #[test]
    fn warp_the_watch_probe_tells_a_fresh_span_a_refusal_and_an_open_apart() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = warp() else { return };
        if device.cast::<ID3D12Device13>().is_err() {
            return;
        }
        // SAFETY: allocations of ours, freed at the end.
        unsafe {
            let base = mem::VirtualAlloc(
                std::ptr::null(),
                2 * K64,
                mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH,
                mem::PAGE_READWRITE,
            ) as usize;
            assert_ne!(base, 0);
            assert_eq!(
                write_watch_probe(base as u64, K64 as u64),
                WatchAnswer::Pages(0),
                "a fresh write-watched span with no store names nothing"
            );
            let placed = place_part(&device, base as u64, K64 as u64).expect("a heap on the span");
            let after = write_watch_probe(base as u64, K64 as u64);
            assert!(
                matches!(after, WatchAnswer::Pages(n) if n > 0) || after == WatchAnswer::Many,
                "MUST FAIL if the watch reads nothing after an open ({after:?}): every page the open touched is named"
            );
            assert_eq!(
                write_watch_probe(base as u64, K64 as u64),
                after,
                "flags 0 does not reset: the second ask names the same pages (the title's bits stay)"
            );
            drop(placed);
            let gone = (0..500).any(|_| {
                let done = mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE) != 0;
                if !done {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                done
            });
            assert!(gone, "the heap lets go");
            let plain = mem::VirtualAlloc(std::ptr::null(), K64, mem::MEM_RESERVE | mem::MEM_COMMIT, mem::PAGE_READWRITE) as usize;
            assert_ne!(plain, 0);
            assert_eq!(
                write_watch_probe(plain as u64, K64 as u64),
                WatchAnswer::Refused,
                "MUST FAIL if a span not made write-watched is not told apart (the card refuses it, error 87)"
            );
            mem::VirtualFree(plain as *mut c_void, 0, mem::MEM_RELEASE);
        }
    }

    /// T10 (REFUTE A P1-3): the write watch still names CPU-written pages
    /// after a heap opens on a SUB-SPAN of the same allocation (off > 0): a
    /// page outside the heap and a page inside the opened run are both named.
    /// MUST FAIL if the watch goes silent after the open (the dangerous
    /// stale-geometry case). The GPU half is the card's: a GPU
    /// `CopyBufferRegion` into the run names nothing there (MEASURED, card
    /// row 3), why landings are declared (PB-19); WARP implements copies on
    /// the CPU, so its count is reported, not asserted.
    #[test]
    fn warp_write_watch_still_names_pages_after_a_heap_open() {
        use windows_sys::Win32::System::Memory::{GetWriteWatch, ResetWriteWatch};
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = warp() else { return };
        if device.cast::<ID3D12Device13>().is_err() {
            return;
        }
        // SAFETY: a private write-watched allocation of ours, 128 KiB.
        unsafe {
            let base = mem::VirtualAlloc(
                std::ptr::null(),
                2 * K64,
                mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH,
                mem::PAGE_READWRITE,
            ) as usize;
            assert_ne!(base, 0);
            // A heap on the SECOND half only (a sub-span, as the per-run open).
            let placed = place_part(&device, (base + K64) as u64, K64 as u64).expect("a heap on the second half");
            let mut found = vec![std::ptr::null_mut::<c_void>(); 2 * K64 / 4096];
            let (mut count, mut granularity) = (found.len(), 0u32);
            assert_eq!(ResetWriteWatch(base as *const c_void, 2 * K64), 0);
            (base as *mut u8).write_volatile(0x11); // outside the heap
            ((base + K64) as *mut u8).write_volatile(0x22); // inside the opened run
            assert_eq!(
                GetWriteWatch(0, base as *const c_void, 2 * K64, found.as_mut_ptr(), &mut count, &mut granularity),
                0,
                "the watch answers, the heap standing"
            );
            let named: Vec<usize> = found[..count].iter().map(|&a| a as usize).collect();
            assert!(named.contains(&base), "MUST FAIL if the watch goes silent after the open: a CPU page outside the heap");
            assert!(
                named.contains(&(base + K64)),
                "MUST FAIL if the watch goes silent after the open: a CPU page inside the opened run"
            );
            // A GPU (WARP: CPU-implemented) copy into the opened run.
            let mut rig = Rig::new(&device).unwrap();
            assert_eq!(ResetWriteWatch(base as *const c_void, 2 * K64), 0);
            rig.store(&placed.buffer, placed.bias + 4096, &[0x3c; 256]).unwrap();
            let (mut count, mut granularity) = (found.len(), 0u32);
            let answered =
                GetWriteWatch(0, base as *const c_void, 2 * K64, found.as_mut_ptr(), &mut count, &mut granularity) == 0;
            eprintln!(
                "write watch after a GPU copy on the software adapter: {} pages (a card's own DMA names none)",
                if answered { count.to_string() } else { "no answer".into() }
            );
            drop(placed);
            drop(rig);
            let gone = (0..500).any(|_| {
                let done = mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE) != 0;
                if !done {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                done
            });
            assert!(gone, "the heap lets go");
        }
    }
}
