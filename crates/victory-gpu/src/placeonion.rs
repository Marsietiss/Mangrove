//! Onion-class title memory read by the card in place
//! (`VICTORY_PLACE_ONION`).
//!
//! The title marks its onion heaps (classes 0, 4 and 5; console protection
//! `0x22004`: CPU read-write, GPU read-write, coherent) as cached memory
//! either processor may reach. On the console the CPU pointer is the GPU
//! address and there is one memory. Here the memory is the PC's own
//! write-back memory, and the card can read it directly once a heap is
//! opened on the whole committed allocation (`inplace::open`'s
//! `OpenExistingHeapFromAddress` form) and one buffer with
//! `ALLOW_CROSS_ADAPTER` is placed over it: the CPU writes the title's
//! memory, the card reads those very bytes over the bus, and shader writes
//! land in the title's memory where its CPU reads them (the console's
//! coherent behaviour). Nothing is sent, compared or landed back.
//!
//! Only the onion class is placed here. The write-combined class (garlic)
//! needs a different home and is a later stage; so are the stream pool and
//! textures. Every refusal (the memory is not one committed private
//! region, the host will not open it, or it is over
//! `VICTORY_PLACE_ONION_MB`) leaves the copy path of today exactly as it
//! was and is counted; [`placed_for`] then answers nothing and the caller
//! copies as before.
//!
//! A reservation is placed when the title makes it if the card is up by
//! then; otherwise it waits for the device and is opened at its first use
//! or on the submitting thread ([`tick`]), whichever comes first. While a
//! heap stands the title cannot decommit, free or protect those pages
//! (Windows refuses with error 87). The title's onion heaps are made at
//! boot and kept; [`freeing`] takes them out of the book before the
//! runtime's own free, and the heap itself goes when the last list that
//! holds it does.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Heap, ID3D12Resource};

/// The unit a placed buffer is cut on, and the console's page.
const K64: u64 = 64 << 10;

/// `VICTORY_PLACE_ONION`: 0 (unset) off; 1 an onion-class reservation is
/// a heap the card reads in place: the PC's write-back memory at the
/// title's address, covered by one cross-adapter placed buffer, stands
/// where the copies stand today. Nothing else changes.
pub(crate) fn level() -> u8 {
    static LEVEL: OnceLock<u8> = OnceLock::new();
    *LEVEL.get_or_init(|| std::env::var("VICTORY_PLACE_ONION").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0))
}

fn on() -> bool {
    level() > 0
}

/// The most title memory in place at once, in bytes
/// (`VICTORY_PLACE_ONION_MB`, 4096): opening locks every page into the
/// PC's memory, also those the title never touched.
fn most() -> u64 {
    static MOST: OnceLock<u64> = OnceLock::new();
    *MOST.get_or_init(|| std::env::var("VICTORY_PLACE_ONION_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(4096) << 20)
}

/// `VICTORY_PLACEMENT_BOOK`: 1 prints the book (every home and every
/// refusal) once ten seconds, from the submitting thread's [`tick`].
fn diag() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PLACEMENT_BOOK").is_some_and(|v| v == "1"))
}

/// `VICTORY_PLACE_RING_SITES`: a comma list of title code RVAs (hex, e.g.
/// `1e8649f`) whose write-combined reservation is host-opened in place, the
/// card reading the title's PC memory over the bus. The title's upload ring
/// (site `1e8649f`, ~185 MB) is the measured win: our own translation reads
/// it on the CPU, so card memory the CPU maps crawls (~40 MB/s, 814 ms a
/// frame) while PC memory reads at full speed and the card reads it about
/// once a frame (the contributor's 35->25 ms). Only the listed sites are
/// placed: a shader-written-many WC pool (`1e1d4db`) in PC memory measured
/// 91-100 ms (the card crosses the bus every read) and stays the copy path.
/// Unset (the default): no WC reservation is placed here.
fn ring_sites() -> &'static [u64] {
    static SITES: OnceLock<Vec<u64>> = OnceLock::new();
    SITES.get_or_init(|| {
        std::env::var("VICTORY_PLACE_RING_SITES")
            .unwrap_or_default()
            .split(',')
            .filter_map(|v| u64::from_str_radix(v.trim().trim_start_matches("0x"), 16).ok())
            .collect()
    })
}

/// `VICTORY_PLACE_RING_LEN`: the ring reservation's length in bytes (hex, e.g.
/// `ae00000` = the title's 174 MiB upload ring). The reliable identifier: the
/// stack-walk site RVA shifts with the build's inlining, but the reservation
/// length is stable for a title build. A fresh write-combined reservation of
/// exactly this length is host-opened in place. 0 (the default): no size gate.
fn ring_len() -> u64 {
    static LEN: OnceLock<u64> = OnceLock::new();
    *LEN.get_or_init(|| {
        std::env::var("VICTORY_PLACE_RING_LEN")
            .ok()
            .and_then(|v| u64::from_str_radix(v.trim().trim_start_matches("0x"), 16).ok())
            .unwrap_or(0)
    })
}

/// Whether a fresh GPU-visible non-coherent reservation is the ring to
/// host-open: its length is the configured ring length (the stable
/// identifier), or its site RVA is listed. The caller has already checked
/// `fresh` and that at least one gate is configured.
fn ring_wanted(len: u64, site: u64, rlen: u64, sites: &[u64]) -> bool {
    (rlen != 0 && len == rlen) || sites.contains(&site)
}

/// The book's home name for a placed reservation: the WC ring is host-opened
/// by site, the onion class by protection; both are the PC's memory the card
/// reads in place.
fn home_name(protect: u32) -> &'static str {
    if crate::memclass::of_protection(protect) == crate::memclass::WC {
        "ring-host-opened"
    } else {
        "onion-host-opened"
    }
}

/// Opened now, bytes now, turned down as not onion, not a fresh
/// reservation, not one committed private region, by the host, over the
/// cap; opened at first use; let go; asks served from a home.
const OPENED: usize = 0;
const BYTES: usize = 1;
const NOT_ONION: usize = 2;
const NOT_FRESH: usize = 3;
const NOT_WHOLE: usize = 4;
const HOST_REFUSED: usize = 5;
const OVER_BUDGET: usize = 6;
const LATE: usize = 7;
const LET_GO: usize = 8;
const SERVED: usize = 9;
static STATS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];

/// Why a reservation was not placed (it stays a copy, as before).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Its protection is not the onion class (garlic and the rest).
    NotOnion,
    /// Not a fresh reservation: a commit into one cannot be opened whole.
    NotFresh,
    /// Not one committed private read-write region: reserved only, split,
    /// decommitted, or not 64 KiB whole.
    NotWhole,
    /// Over `VICTORY_PLACE_ONION_MB`.
    OverBudget,
    /// The host refused the heap or the placed buffer.
    HostRefused,
}

impl Refusal {
    fn slot(self) -> usize {
        match self {
            Refusal::NotOnion => NOT_ONION,
            Refusal::NotFresh => NOT_FRESH,
            Refusal::NotWhole => NOT_WHOLE,
            Refusal::OverBudget => OVER_BUDGET,
            Refusal::HostRefused => HOST_REFUSED,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Refusal::NotOnion => "not the onion class",
            Refusal::NotFresh => "not a fresh reservation",
            Refusal::NotWhole => "not one committed private region",
            Refusal::OverBudget => "over VICTORY_PLACE_ONION_MB",
            Refusal::HostRefused => "the host refused it",
        }
    }
}

/// A reservation opened in place: the heap on the whole committed
/// allocation and the one buffer placed over it.
struct Placement {
    at: u64,
    bytes: u64,
    protect: u32,
    /// The title's code address that asked for it, as an RVA from the main
    /// module (0: not known), for the book.
    site: u64,
    heap: ID3D12Heap,
    buffer: ID3D12Resource,
    /// The buffer's GPU address (the title's first byte).
    gpu: u64,
}

impl Placement {
    fn end(&self) -> u64 {
        self.at.saturating_add(self.bytes)
    }
}

/// A reservation whose device was not up when the title asked: opened
/// whole at its first use or on the submitting thread.
#[derive(Clone, Copy)]
struct Waiting {
    at: u64,
    bytes: u64,
    protect: u32,
    site: u64,
}

impl Waiting {
    fn end(&self) -> u64 {
        self.at.saturating_add(self.bytes)
    }
}

enum Slot {
    Waiting(Waiting),
    Open(Arc<Placement>),
}

impl Slot {
    fn end(&self) -> u64 {
        match self {
            Slot::Waiting(w) => w.end(),
            Slot::Open(p) => p.end(),
        }
    }
}

/// The placement book: one record per reservation, by its address.
static BOOK: RwLock<BTreeMap<u64, Slot>> = RwLock::new(BTreeMap::new());

/// Homes opened now and reservations waiting for the device, as atomics, so
/// that the hot paths can tell there is nothing to look at.
static HOMES: AtomicU64 = AtomicU64::new(0);
static WAITING: AtomicU64 = AtomicU64::new(0);

fn book() -> std::sync::RwLockWriteGuard<'static, BTreeMap<u64, Slot>> {
    BOOK.write().unwrap_or_else(|e| e.into_inner())
}

fn count(refusal: Refusal) {
    STATS[refusal.slot()].fetch_add(1, Ordering::Relaxed);
}

/// The title made an onion-class reservation, committed whole, at `at`
/// (an address of our choosing). Place it if the card is up, else wait for
/// it; `fresh` says the call reserved the range itself.
pub fn title_memory_onion(at: usize, len: usize, protect: u32, fresh: bool) {
    let sites = ring_sites();
    let rlen = ring_len();
    if !on() && sites.is_empty() && rlen == 0 {
        return;
    }
    let class = crate::memclass::of_protection(protect);
    let gpu_noncoherent = class != crate::memclass::COHERENT && protect & (0x2000 | 0x1_0000) != 0;
    if gpu_noncoherent {
        // The WC upload ring (`VICTORY_PLACE_RING_LEN`, or `VICTORY_PLACE_RING_SITES`):
        // a GPU-visible non-coherent reservation is host-opened only when its
        // length is the ring's (the stable identifier; the stack-walk site RVA
        // shifts with the build's inlining) or its site is listed, so the card
        // reads the title's PC memory in place. A CPU-read pool must be PC
        // memory, never card memory (the ring measured 814 ms a frame in
        // CPU-mapped card memory against 25 ms in the PC's). Every other WC
        // reservation, and any commit into an existing one, stays the copy
        // path of today, counted.
        if !fresh || (sites.is_empty() && rlen == 0) {
            count(Refusal::NotOnion);
            return;
        }
        let site = if sites.is_empty() { 0 } else { site_rva() };
        if !ring_wanted(len as u64, site, rlen, sites) {
            count(Refusal::NotOnion);
            return;
        }
        place_reservation(at as u64, len as u64, protect, site);
        return;
    }
    // The onion class and CPU-only memory (`VICTORY_PLACE_ONION`).
    if !on() {
        return;
    }
    match candidate(protect, fresh) {
        Ok(()) => {}
        Err(refusal) => {
            count(refusal);
            return;
        }
    }
    let site = site_rva();
    place_reservation(at as u64, len as u64, protect, site);
}

/// Opens the reservation in place if the card is up, else books it to open
/// whole at its first use (the title asks for its memory before its device).
fn place_reservation(at: u64, bytes: u64, protect: u32, site: u64) {
    let Some(host) = crate::host::host() else {
        if book().insert(at, Slot::Waiting(Waiting { at, bytes, protect, site })).is_none() {
            WAITING.fetch_add(1, Ordering::Relaxed);
        }
        return;
    };
    match open_at(&host.device, at, bytes, protect, site) {
        Ok(placement) => record(placement, false),
        Err(refusal) => refused(refusal, at, bytes),
    }
}

/// Whether a protection and a call are what is placed here: the onion
/// class, on a fresh reservation. Other GPU-visible classes are counted
/// (garlic is not placed at this stage); CPU-only memory is not.
fn candidate(protect: u32, fresh: bool) -> Result<(), Refusal> {
    if crate::memclass::of_protection(protect) != crate::memclass::COHERENT {
        // 0x2000 and 0x1_0000: the GPU may reach it.
        if protect & (0x2000 | 0x1_0000) != 0 {
            return Err(Refusal::NotOnion);
        }
        return Ok(());
    }
    if !fresh {
        return Err(Refusal::NotFresh);
    }
    Ok(())
}

/// Opens `[at, at + bytes)` as a heap on the whole allocation and places
/// one buffer over it; the checks are the ones the host would make anyway.
fn open_at(device: &ID3D12Device, at: u64, bytes: u64, protect: u32, site: u64) -> Result<Arc<Placement>, Refusal> {
    if bytes == 0 || bytes % K64 != 0 {
        return Err(Refusal::NotWhole);
    }
    if STATS[BYTES].load(Ordering::Relaxed).saturating_add(bytes) > most() {
        return Err(Refusal::OverBudget);
    }
    if !crate::inplace::private_whole(at as usize, bytes as usize) {
        return Err(Refusal::NotWhole);
    }
    let heap = crate::inplace::open(device, crate::inplace::From::Region(at as usize)).map_err(|_| Refusal::HostRefused)?;
    let buffer = crate::inplace::place(device, &heap, 0, bytes).map_err(|_| Refusal::HostRefused)?;
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    Ok(Arc::new(Placement { at, bytes, protect, site, heap, buffer, gpu }))
}

/// Records a placement in the book and says it (the launch line); `late`
/// is a reservation opened at its first use instead of at its asking.
fn record(placement: Arc<Placement>, late: bool) {
    let at = placement.at;
    let mut book = book();
    let fresh = book.insert(at, Slot::Open(placement.clone())).is_none();
    if fresh {
        HOMES.fetch_add(1, Ordering::Relaxed);
        STATS[OPENED].fetch_add(1, Ordering::Relaxed);
        STATS[BYTES].fetch_add(placement.bytes, Ordering::Relaxed);
    }
    drop(book);
    if late && fresh {
        STATS[LATE].fetch_add(1, Ordering::Relaxed);
    }
    tracing::info!(
        "placement book: {:#x}+{:#x} ({} MB), site rva {:#x}, class {}, home {}, opened bytes {:#x}{}",
        placement.at,
        placement.bytes,
        placement.bytes >> 20,
        placement.site,
        crate::memclass::NAMES[crate::memclass::of_protection(placement.protect)],
        home_name(placement.protect),
        placement.bytes,
        if late { " (at its first use)" } else { "" }
    );
}

/// Counts a refusal and says its first eight.
fn refused(refusal: Refusal, at: u64, bytes: u64) {
    count(refusal);
    if STATS[refusal.slot()].load(Ordering::Relaxed) <= 8 {
        tracing::info!(
            "placement book: {at:#x}+{bytes:#x} is not placed ({}): the copy path, as before",
            refusal.name()
        );
    }
}

/// What the card reads in place for the title memory `[start, start + len)`:
/// the reservation's one placed buffer, at that offset. `None` leaves the
/// caller to make a copy, as before.
pub(crate) fn placed_for(start: u64, len: u64) -> Option<crate::inplace::Placed> {
    // The book is empty unless the switch put reservations in it: two loads
    // on the old path, no lock.
    if HOMES.load(Ordering::Relaxed) == 0 && WAITING.load(Ordering::Relaxed) == 0 {
        return None;
    }
    resolve_first_use(start);
    let book = book();
    let at = *book.range(..=start).next_back().map(|(at, _)| at)?;
    let Some(Slot::Open(placement)) = book.get(&at) else {
        return None;
    };
    if start.saturating_add(len) > placement.end() {
        return None;
    }
    STATS[SERVED].fetch_add(1, Ordering::Relaxed);
    let bias = start - placement.at;
    Some(crate::inplace::Placed {
        buffer: placement.buffer.clone(),
        heap: placement.heap.clone(),
        gpu: placement.gpu + bias,
        bias,
    })
}

/// If the reservation holding `start` waited for the device, open it now
/// (the first use came before a [`tick`]); a refusal takes it out of the
/// book and counts it, and the copy path is what is left.
fn resolve_first_use(start: u64) {
    let waiting = {
        let book = BOOK.read().unwrap_or_else(|e| e.into_inner());
        let Some(at) = book.range(..=start).next_back().map(|(at, _)| *at) else {
            return;
        };
        match book.get(&at) {
            Some(Slot::Waiting(w)) if start < w.end() => Some(*w),
            _ => None,
        }
    };
    let Some(waiting) = waiting else {
        return;
    };
    let Some(host) = crate::host::host() else {
        return;
    };
    match open_at(&host.device, waiting.at, waiting.bytes, waiting.protect, waiting.site) {
        Ok(placement) => {
            record(placement, true);
            let mut book = book();
            if book.remove(&waiting.at).is_some() {
                WAITING.fetch_sub(1, Ordering::Relaxed);
            }
        }
        Err(refusal) => {
            book().remove(&waiting.at);
            WAITING.fetch_sub(1, Ordering::Relaxed);
            refused(refusal, waiting.at, waiting.bytes);
        }
    }
}

/// Title memory `[at, at + len)` is about to show something else or be
/// given up: its reservation leaves the book (a `len` of 0: the whole
/// reservation at `at`). The heap goes when the last list that holds it
/// does.
pub(crate) fn freeing(at: usize, len: usize) {
    if HOMES.load(Ordering::Relaxed) == 0 && WAITING.load(Ordering::Relaxed) == 0 {
        return;
    }
    let (at, end) = (at as u64, (at as u64).saturating_add(if len == 0 { 1 } else { len as u64 }));
    let mut book = book();
    let keys: Vec<u64> = book.range(..end).filter(|(_, slot)| slot.end() > at).map(|(key, _)| *key).collect();
    for key in keys {
        let Some(slot) = book.remove(&key) else {
            continue;
        };
        match slot {
            Slot::Waiting(_) => {
                WAITING.fetch_sub(1, Ordering::Relaxed);
            }
            Slot::Open(placement) => {
                HOMES.fetch_sub(1, Ordering::Relaxed);
                STATS[BYTES].fetch_sub(placement.bytes, Ordering::Relaxed);
            }
        }
        STATS[LET_GO].fetch_add(1, Ordering::Relaxed);
    }
}

/// Opens the reservations that waited for the device, with `device` (the
/// submitting thread's, through [`tick`]); returns how many opened.
pub(crate) fn resolve_waiting_with(device: &ID3D12Device) -> u64 {
    let waiting: Vec<Waiting> = {
        let book = BOOK.read().unwrap_or_else(|e| e.into_inner());
        book.values()
            .filter_map(|slot| match slot {
                Slot::Waiting(w) => Some(*w),
                Slot::Open(_) => None,
            })
            .collect()
    };
    let mut opened = 0;
    for waiting in waiting {
        match open_at(device, waiting.at, waiting.bytes, waiting.protect, waiting.site) {
            Ok(placement) => {
                record(placement, true);
                if book().remove(&waiting.at).is_some() {
                    WAITING.fetch_sub(1, Ordering::Relaxed);
                }
                opened += 1;
            }
            Err(refusal) => {
                book().remove(&waiting.at);
                WAITING.fetch_sub(1, Ordering::Relaxed);
                refused(refusal, waiting.at, waiting.bytes);
            }
        }
    }
    opened
}

/// Once a second on the submitting thread, before a submission
/// (`host::sweep`): opens what waited for the device, and prints the book
/// when `VICTORY_PLACEMENT_BOOK` is on.
pub(crate) fn tick() {
    // The garlic placement book, printed by its own switch
    // (`VICTORY_PLACE_GARLIC`); this is its once-a-second caller.
    crate::placegarlic::tick();
    if !on() {
        return;
    }
    if WAITING.load(Ordering::Relaxed) > 0
        && let Some(host) = crate::host::host()
    {
        resolve_waiting_with(&host.device);
    }
    if diag() {
        say();
    }
}

/// The book, every ten seconds while `VICTORY_PLACEMENT_BOOK` is on: every
/// home (address and bytes, the site's RVA, the class, the home) and every
/// refusal's count.
fn say() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LAST.load(Ordering::Relaxed);
    if now < last + 10_000 || LAST.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    let homes: Vec<String> = {
        let book = BOOK.read().unwrap_or_else(|e| e.into_inner());
        book.values()
            .map(|slot| match slot {
                Slot::Waiting(w) => {
                    format!(
                        "{:#x}+{:#x} site {:#x} {} {}? waiting for the device",
                        w.at,
                        w.bytes,
                        w.site,
                        crate::memclass::NAMES[crate::memclass::of_protection(w.protect)],
                        home_name(w.protect)
                    )
                }
                Slot::Open(p) => format!(
                    "{:#x}+{:#x} site {:#x} {} {}",
                    p.at,
                    p.bytes,
                    p.site,
                    crate::memclass::NAMES[crate::memclass::of_protection(p.protect)],
                    home_name(p.protect)
                ),
            })
            .collect()
    };
    tracing::info!(
        "placement book: {} homes ({} MB) [{}]; refused: {} not onion, {} not a fresh reservation, {} not one committed private region, {} by the host, {} over VICTORY_PLACE_ONION_MB; {} opened at first use, {} let go, {} asks served",
        HOMES.load(Ordering::Relaxed),
        STATS[BYTES].load(Ordering::Relaxed) >> 20,
        homes.join("; "),
        STATS[NOT_ONION].load(Ordering::Relaxed),
        STATS[NOT_FRESH].load(Ordering::Relaxed),
        STATS[NOT_WHOLE].load(Ordering::Relaxed),
        STATS[HOST_REFUSED].load(Ordering::Relaxed),
        STATS[OVER_BUDGET].load(Ordering::Relaxed),
        STATS[LATE].load(Ordering::Relaxed),
        STATS[LET_GO].load(Ordering::Relaxed),
        STATS[SERVED].load(Ordering::Relaxed)
    );
}

/// The title's code address that asked for the reservation, as an RVA from
/// the main module (0: not found). Walks the stack once per onion
/// reservation, a handful a run.
pub(crate) fn site_rva() -> u64 {
    use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::ProcessStatus::{GetModuleInformation, MODULEINFO};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: plain queries of this process's own module and stack.
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        if module.is_null() {
            return 0;
        }
        let mut info: MODULEINFO = std::mem::zeroed();
        if GetModuleInformation(GetCurrentProcess(), module, &mut info, std::mem::size_of::<MODULEINFO>() as u32) == 0 {
            return 0;
        }
        let base = info.lpBaseOfDll as usize;
        let end = base.saturating_add(info.SizeOfImage as usize);
        let mut ips = [std::ptr::null_mut(); 8];
        // Skip this function and the one that asked it.
        let n = RtlCaptureStackBackTrace(2, ips.len() as u32, ips.as_mut_ptr(), std::ptr::null_mut());
        for ip in ips.iter().take(n as usize) {
            let at = *ip as usize;
            if (base..end).contains(&at) {
                return (at - base) as u64;
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use std::ffi::c_void;
    use std::sync::atomic::Ordering;

    use windows_sys::Win32::System::Memory as mem;

    use super::*;

    const K64: usize = 64 << 10;
    /// The host's write watching (not in windows-sys' memory module).
    const MEM_WRITE_WATCH: u32 = 0x20_0000;

    fn fill(at: *mut u8, len: usize, seed: u8) {
        for i in 0..len {
            // SAFETY: the caller's own committed memory of `len` bytes.
            unsafe { at.add(i).write((i as u8).wrapping_mul(31).wrapping_add(seed)) };
        }
    }

    fn stat(slot: usize) -> u64 {
        STATS[slot].load(Ordering::Relaxed)
    }

    /// An onion reservation is a heap the card reads in place: every byte
    /// the CPU writes is what the GPU reads, also after a later write (the
    /// card reads the title's memory, not a snapshot), and an ask inside
    /// the reservation is served from the same buffer at its offset.
    /// MUST FAIL if the card reads anything but the title's own bytes.
    #[test]
    fn the_card_reads_onion_host_memory_in_place_byte_for_byte() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else { return };
        // SAFETY: memory of the test's own.
        unsafe {
            let bytes = 4 * K64;
            let base = mem::VirtualAlloc(
                std::ptr::null(),
                bytes,
                mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH,
                mem::PAGE_READWRITE,
            ) as usize;
            assert!(base != 0, "no memory: {}", std::io::Error::last_os_error());
            fill(base as *mut u8, bytes, 11);
            let placement = attempt(&device, base as u64, bytes as u64, 0x22004, true, 0x1234).expect("the onion memory opens as a host heap");
            assert_eq!(placement.bytes, bytes as u64);
            // SAFETY: a live buffer.
            assert_eq!(placement.gpu, unsafe { placement.buffer.GetGPUVirtualAddress() });
            let mut rig = crate::inplace::Rig::new(&device).expect("a rig of the test's own");
            let want = std::slice::from_raw_parts(base as *const u8, bytes).to_vec();
            let got = rig.fetch(&placement.buffer, 0, bytes).expect("the card reads the heap");
            assert_eq!(got, want, "every byte the CPU wrote is what the card read");
            // A later CPU write is what the card reads next: the bytes are
            // the title's, not a copy taken at the open.
            fill(base as *mut u8, bytes, 23);
            let want = std::slice::from_raw_parts(base as *const u8, bytes).to_vec();
            let got = rig.fetch(&placement.buffer, 0, bytes).expect("the card reads the heap again");
            assert_eq!(got, want, "the card reads the title's memory as it is now");
            // An ask inside the reservation: the same buffer, that offset.
            let placed = placed_for(base as u64 + 0x1230, 2 * K64 as u64).expect("a sub-range is served from the same heap");
            assert_eq!(placed.bias, 0x1230);
            assert_eq!(placed.gpu, placement.gpu + 0x1230);
            let got = rig.fetch(&placed.buffer, placed.bias, 2 * K64).expect("the card reads at the ask's offset");
            assert_eq!(got, &want[0x1230..0x1230 + 2 * K64]);
            // A range that overruns the reservation is left to the copy path.
            assert!(placed_for(base as u64 + bytes as u64 - K64 as u64, 2 * K64 as u64).is_none());
            drop(placed);
            drop(placement);
            freeing(base, bytes);
            assert!(placed_for(base as u64 + 0x1230, 2 * K64 as u64).is_none(), "the book let it go");
            assert_ne!(mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE), 0, "the heap let go of the pages");
        }
    }

    /// A reservation that is not one committed private region is turned
    /// down without asking the host, is counted, and the copy path is what
    /// stays. MUST FAIL if it is placed anyway.
    #[test]
    fn a_reservation_not_committed_whole_is_turned_down_and_the_copy_path_stays() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else { return };
        // SAFETY: memory of the test's own (reserved only: nothing committed).
        unsafe {
            let bytes = 2 * K64;
            let base = mem::VirtualAlloc(std::ptr::null(), bytes, mem::MEM_RESERVE, mem::PAGE_READWRITE) as usize;
            assert!(base != 0);
            let before = stat(NOT_WHOLE);
            let refused = attempt(&device, base as u64, bytes as u64, 0x22004, true, 0);
            assert_eq!(refused.err(), Some(Refusal::NotWhole));
            assert_eq!(stat(NOT_WHOLE), before + 1, "the refusal is counted");
            assert!(placed_for(base as u64, bytes as u64).is_none(), "the copy path is what is left");
            assert_ne!(mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE), 0);
        }
    }

    /// Garlic (the write-combined class, console protection 0x2404) is not
    /// placed at this stage: it is counted and left to the copy path.
    /// MUST FAIL if a write-combined reservation is placed.
    #[test]
    fn garlic_is_not_placed_in_stage_one() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else { return };
        // SAFETY: memory of the test's own.
        unsafe {
            let bytes = 2 * K64;
            let base = mem::VirtualAlloc(
                std::ptr::null(),
                bytes,
                mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH,
                mem::PAGE_READWRITE,
            ) as usize;
            assert!(base != 0);
            let before = stat(NOT_ONION);
            let refused = attempt(&device, base as u64, bytes as u64, 0x2404, true, 0);
            assert_eq!(refused.err(), Some(Refusal::NotOnion));
            assert_eq!(stat(NOT_ONION), before + 1, "garlic is counted, not placed");
            assert!(placed_for(base as u64, bytes as u64).is_none());
            assert_ne!(mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE), 0);
        }
    }

    /// With the switch unset (the default) nothing is opened, counted or
    /// recorded: the old path, byte for byte. MUST FAIL if the switch's
    /// gate is gone or its default changes.
    #[test]
    fn with_the_switch_off_nothing_is_opened_or_booked() {
        let Some(device) = crate::inplace::tests::warp() else { return };
        assert!(!on(), "this test needs the default (off)");
        // SAFETY: memory of the test's own.
        unsafe {
            let bytes = 2 * K64;
            let base = mem::VirtualAlloc(
                std::ptr::null(),
                bytes,
                mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH,
                mem::PAGE_READWRITE,
            ) as usize;
            assert!(base != 0);
            let before: Vec<u64> = (0..STATS.len()).map(stat).collect();
            title_memory_onion(base, bytes, 0x22004, true);
            let after: Vec<u64> = (0..STATS.len()).map(stat).collect();
            assert_eq!(before, after, "with the switch off nothing is done");
            assert!(book().get(&(base as u64)).is_none(), "with the switch off nothing is booked");
            // The same memory does open when asked directly (the device the
            // test has): the switch is the only gate.
            let placement = attempt(&device, base as u64, bytes as u64, 0x22004, true, 0).expect("the memory itself opens");
            drop(placement);
            freeing(base, bytes);
            assert_ne!(mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE), 0);
        }
    }

    /// A reservation made before the card was up waits, is served by
    /// nothing until a device is there, and opens whole at its first use.
    /// MUST FAIL if a waiting reservation is served without being opened.
    #[test]
    fn a_reservation_that_waited_for_the_device_opens_at_its_first_use() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else { return };
        if crate::host::host().is_some() {
            // The book would open it through the process's own device first;
            // this test asks the waiting path alone.
            return;
        }
        // SAFETY: memory of the test's own.
        unsafe {
            let bytes = 2 * K64;
            let base = mem::VirtualAlloc(
                std::ptr::null(),
                bytes,
                mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH,
                mem::PAGE_READWRITE,
            ) as usize;
            assert!(base != 0);
            if book().insert(base as u64, Slot::Waiting(Waiting { at: base as u64, bytes: bytes as u64, protect: 0x22004, site: 0x77 })).is_none() {
                WAITING.fetch_add(1, Ordering::Relaxed);
            }
            assert!(placed_for(base as u64 + K64 as u64, K64 as u64).is_none(), "nothing is served until it is opened");
            assert!(resolve_waiting_with(&device) >= 1, "the waiting reservation opens");
            let placed = placed_for(base as u64 + K64 as u64, K64 as u64).expect("served once the device is here");
            assert_eq!(placed.bias, K64 as u64);
            drop(placed);
            freeing(base, bytes);
            assert_ne!(mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE), 0);
        }
    }

    /// [`attempt`]: the decision, the open and the book, with the device given
    /// (the runtime's own through [`title_memory_onion`]); every refusal is
    /// counted, as the production path counts it.
    fn attempt(device: &ID3D12Device, at: u64, bytes: u64, protect: u32, fresh: bool, site: u64) -> Result<Arc<Placement>, Refusal> {
        let made = candidate(protect, fresh).and_then(|()| open_at(device, at, bytes, protect, site));
        match &made {
            Ok(placement) => record(placement.clone(), false),
            Err(refusal) => count(*refusal),
        }
        made
    }

    /// [`attempt_ring`]: the ring decision (a fresh reservation at a listed
    /// site), the open and the book, with the device given; every refusal is
    /// counted, as the production ring path counts it.
    fn attempt_ring(device: &ID3D12Device, at: u64, bytes: u64, protect: u32, fresh: bool, site: u64, sites: &[u64]) -> Result<Arc<Placement>, Refusal> {
        if !fresh || !sites.contains(&site) {
            count(Refusal::NotOnion);
            return Err(Refusal::NotOnion);
        }
        let made = open_at(device, at, bytes, protect, site);
        match &made {
            Ok(placement) => record(placement.clone(), false),
            Err(refusal) => count(*refusal),
        }
        made
    }

    /// The ring gate: the reservation length match (the stable identifier) or
    /// a listed site; nothing else. MUST FAIL if a non-ring length or an
    /// unlisted site is wanted, or if an unset gate wants anything.
    #[test]
    fn the_ring_gate_wants_only_the_ring_length_or_a_listed_site() {
        // The size gate: the ring reservation length is wanted, another is not.
        assert!(ring_wanted(0xae00000, 0, 0xae00000, &[]));
        assert!(!ring_wanted(0x4fd00000, 0, 0xae00000, &[]), "the 1277 MB shader-written pool is not the ring");
        assert!(!ring_wanted(0xae00000, 0, 0, &[]), "no gate configured wants nothing");
        // The site gate: a listed site is wanted, an unlisted one is not.
        assert!(ring_wanted(0xae00000, 0x1e8649f, 0, &[0x1e8649f]));
        assert!(!ring_wanted(0xae00000, 0x1e1d4db, 0, &[0x1e8649f]));
        // The length match is the ring regardless of the (build-shifted) site.
        assert!(ring_wanted(0xae00000, 0x1fa476, 0xae00000, &[]));
    }

    /// A listed WC ring reservation is a heap the card reads in place: every
    /// byte the CPU writes is what the GPU reads, also after a later write,
    /// and an ask inside it is served from the same buffer at its offset.
    /// MUST FAIL if the card reads anything but the title's own bytes.
    #[test]
    fn the_wc_ring_reservation_is_host_opened_and_the_card_reads_it_byte_for_byte() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else { return };
        // SAFETY: memory of the test's own.
        unsafe {
            let bytes = 4 * K64;
            let base = mem::VirtualAlloc(
                std::ptr::null(),
                bytes,
                mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH,
                mem::PAGE_READWRITE,
            ) as usize;
            assert!(base != 0, "no memory: {}", std::io::Error::last_os_error());
            fill(base as *mut u8, bytes, 11);
            let placement = attempt_ring(&device, base as u64, bytes as u64, 0x2404, true, 0x1e8649f, &[0x1e8649f])
                .expect("the listed WC ring opens as a host heap");
            assert_eq!(placement.bytes, bytes as u64);
            // SAFETY: a live buffer.
            assert_eq!(placement.gpu, unsafe { placement.buffer.GetGPUVirtualAddress() });
            let mut rig = crate::inplace::Rig::new(&device).expect("a rig of the test's own");
            let want = std::slice::from_raw_parts(base as *const u8, bytes).to_vec();
            let got = rig.fetch(&placement.buffer, 0, bytes).expect("the card reads the ring heap");
            assert_eq!(got, want, "every byte the CPU wrote is what the card read");
            fill(base as *mut u8, bytes, 23);
            let want = std::slice::from_raw_parts(base as *const u8, bytes).to_vec();
            let got = rig.fetch(&placement.buffer, 0, bytes).expect("the card reads the ring again");
            assert_eq!(got, want, "the card reads the title's memory as it is now");
            let placed = placed_for(base as u64 + 0x1230, 2 * K64 as u64).expect("a sub-range is served from the same heap");
            assert_eq!(placed.bias, 0x1230);
            let got = rig.fetch(&placed.buffer, placed.bias, 2 * K64).expect("the card reads at the ask's offset");
            assert_eq!(got, &want[0x1230..0x1230 + 2 * K64]);
            drop(placed);
            drop(placement);
            freeing(base, bytes);
            assert!(placed_for(base as u64 + 0x1230, 2 * K64 as u64).is_none(), "the book let it go");
            assert_ne!(mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE), 0, "the heap let go of the pages");
        }
    }

    /// A WC site that is not listed (the shader-written-many `1e1d4db` pool)
    /// is turned down, counted, and left to the copy path. MUST FAIL if it is
    /// placed: PC memory for a pool the card reads many times a frame measured
    /// 91-100 ms.
    #[test]
    fn a_non_listed_wc_site_is_not_placed() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else { return };
        // SAFETY: memory of the test's own.
        unsafe {
            let bytes = 2 * K64;
            let base = mem::VirtualAlloc(
                std::ptr::null(),
                bytes,
                mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH,
                mem::PAGE_READWRITE,
            ) as usize;
            assert!(base != 0);
            let before = stat(NOT_ONION);
            let refused = attempt_ring(&device, base as u64, bytes as u64, 0x2404, true, 0x1e1d4db, &[0x1e8649f]);
            assert_eq!(refused.err(), Some(Refusal::NotOnion));
            assert_eq!(stat(NOT_ONION), before + 1, "the refusal is counted");
            assert!(placed_for(base as u64, bytes as u64).is_none(), "the copy path is what is left");
            assert_ne!(mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE), 0);
        }
    }

    /// A commit into an existing WC reservation (not fresh) is not opened
    /// whole. MUST FAIL if a non-fresh ring commit is placed.
    #[test]
    fn a_wc_commit_not_fresh_is_not_placed() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else { return };
        // SAFETY: memory of the test's own.
        unsafe {
            let bytes = 2 * K64;
            let base = mem::VirtualAlloc(
                std::ptr::null(),
                bytes,
                mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH,
                mem::PAGE_READWRITE,
            ) as usize;
            assert!(base != 0);
            let before = stat(NOT_ONION);
            let refused = attempt_ring(&device, base as u64, bytes as u64, 0x2404, false, 0x1e8649f, &[0x1e8649f]);
            assert_eq!(refused.err(), Some(Refusal::NotOnion));
            assert_eq!(stat(NOT_ONION), before + 1);
            assert!(placed_for(base as u64, bytes as u64).is_none());
            assert_ne!(mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE), 0);
        }
    }

    /// With no ring sites listed (the default) no WC reservation is placed.
    /// MUST FAIL if the empty list still places the ring.
    #[test]
    fn with_no_ring_sites_no_wc_reservation_is_placed() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else { return };
        // SAFETY: memory of the test's own.
        unsafe {
            let bytes = 2 * K64;
            let base = mem::VirtualAlloc(
                std::ptr::null(),
                bytes,
                mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH,
                mem::PAGE_READWRITE,
            ) as usize;
            assert!(base != 0);
            let before = stat(NOT_ONION);
            let refused = attempt_ring(&device, base as u64, bytes as u64, 0x2404, true, 0x1e8649f, &[]);
            assert_eq!(refused.err(), Some(Refusal::NotOnion));
            assert_eq!(stat(NOT_ONION), before + 1);
            assert!(placed_for(base as u64, bytes as u64).is_none());
            assert_ne!(mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE), 0);
        }
    }
}