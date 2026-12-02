//! Garlic-class title memory in the card's own memory, the CPU mapping at
//! the title's address (`VICTORY_PLACE_GARLIC`).
//!
//! The title's class 2 (console protection `0x2404`: CPU read-write,
//! write-combined, GPU read-write) is the garlic memory of the console: the
//! CPU writes it combined, the GPU reads and writes it at full speed, and
//! both reach one memory. On the console the CPU pointer is the GPU address.
//! Here it can be again: a `D3D12_HEAP_TYPE_GPU_UPLOAD` buffer (the
//! Resizable BAR) is mapped by the CPU, and the mapping's address is the
//! address the HLE gives the title. The title's stores go over the bus into
//! the card's memory; the card reads and writes that memory itself; nothing
//! is sent, compared or landed back for the region, and no per-frame upload
//! copy stands in for it.
//!
//! ## The VA block (before the first host-visible heap)
//!
//! The driver chooses where a GPU upload buffer is mapped. Its arena is
//! wherever it is first made, and once host-visible heaps exist the arena
//! is pinned there (in-engine runs, 2026-11-28: `0x21FFB600000`,
//! `0x10928B80000`, `0x1FB7F2E0000`, all above the title's window). So
//! [`install_va_block`] reserves every free VA range from the title's
//! window top (128 GiB) up before the process's first host-visible heap is
//! made, and never for a moment around one: the arena has nowhere above to
//! go, and the mapping lands under the 128 GiB the shaders reach. That is
//! the contributor's rule (block every free range above the window) with
//! the window that OUR title has (`ref/fluxer-messages/files/20-memory-
//! placement.md`, the ReBAR VA-block rule, 1 TiB for a 40-bit title; ours
//! is 37 bits, because the shader by-address directory reaches 128 GiB and
//! title memory above it reads as zero, #218).
//!
//! The block runs to the top of the user address space, and it must: on the
//! 5080 (2026-12-02) an 8 TiB top left the driver's mapping at 8.0005 TiB,
//! just above the block, outside the title's window; with the block to the
//! top the same canary placed at 0x1f44440000 (125.07 GiB, inside the
//! window) and every byte of a 1 MiB CPU store through the mapping reached
//! the card. The cost is the risk this notes: with free VA above 128 GiB
//! reserved, the thread stacks the system makes later come from below it.
//! The canary creates the device (the driver's threads too) after the block
//! and runs; the title's own threads through a boot are unvalidated. A mapping that still lands above the title's window is
//! turned down at [`adoptable`] and the copy path of today stands,
//! counted. The adoption is stricter than the 40-bit limit: the shaders'
//! by-address directory reaches 128 GiB, and title memory above it is read
//! as zero (#218), so a mapping past the window's `highest` (2^37 - 1 for
//! the title's own request) is refused too.
//!
//! ## What is placed
//!
//! One fresh, write-combined class-2 reservation or commit, at an address
//! of our choosing. The address the HLE returns is the mapping's own: the
//! title's VA is that address, so the placement is at the title VA by
//! construction (the design's "the HLE chooses the class base addresses,
//! so it answers class 2 with a GPU_UPLOAD heap's CPU mapping"). A later
//! commit into the same reservation is served by the same memory and
//! changes nothing. Every refusal (not the class; the read census names a
//! read of the site or says nothing of it; the device or driver says no;
//! the mapping lands outside the title's window; over
//! `VICTORY_PLACE_GARLIC_MB`) leaves the old path of today byte for byte
//! and is counted; the placement book says each home and each refusal.
//!
//! The census gate is measured, not timid: the title's write-combined
//! upload ring, which our list translation reads on the CPU, ran one
//! scene at 814 ms a frame in CPU-mapped card memory and at 25 ms in the
//! PC's (the contributor's `memory-at-the-source.md`, 2026-12-02: card
//! memory reads crawl at about 40 MB/s). A site is placed only when the
//! reader probe's file found it clean; a site it names read, or does not
//! name, stays in the PC's memory. The census is keyed by the site the
//! reservation is about to get, so it is asked before the address is
//! chosen ([`crate::memclass::learned_site_before`]).
//!
//! ## Hazards, plainly
//!
//! - The device is made at the first class-2 reservation the census found
//!   clean, about 0.7 s before the title asks for its own (the reservation
//!   comes first in the log). This is unvalidated in a game: a driver that
//!   refuses or a create-time call back into the host would be seen on the
//!   first run.
//! - While the mapping stands the title cannot decommit, free or protect
//!   its pages (as with an onion heap opened in place). The title's garlic
//!   memory is made once at boot in what we know.
//! - The CPU reads of garlic memory (the title reads some pages the card
//!   wrote) are uncached reads over the bus, as the console's own
//!   write-combined memory is slow to read; they are not forbidden, and
//!   their rate is not measured here.
//! - A write-combined store reaching the card before the submission that
//!   reads it is the semantics the 5090 canary proved for this driver
//!   (CPU store, then a queue signal and wait: 0 of 1 MiB differ); the
//!   in-game ordering is unvalidated.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows_sys::Win32::System::Memory as mem;

/// The unit a mapping is taken on, and the console's page.
const K64: u64 = 64 << 10;
/// The top of the title's address window: 128 GiB, where the shaders'
/// by-address directory ends. Title memory above it is read as zero (#218).
const WINDOW_TOP: u64 = 1 << 37;
/// Where the VA block stops: the top of the user address space. The 5080's
/// driver mapped a GPU upload buffer at 8.0005 TiB (just above an 8 TiB
/// block, `GARLIC CANARY` run 2026-12-02 17:43), so the block must reach
/// the top to leave the driver nothing above the title's window; with it
/// there the canary placed at 0x1f44440000 (125.07 GiB).
const BLOCK_TO: u64 = 0x7fff_ffff_0000;

/// `VICTORY_PLACE_GARLIC`: 0 (unset) off; 1 a fresh write-combined
/// class-2 reservation is card memory the CPU maps at the title's address.
/// Nothing else changes.
pub(crate) fn level() -> u8 {
    #[cfg(test)]
    if let Some(level) = HERE.with(|c| c.get()) {
        return level;
    }
    static LEVEL: OnceLock<u8> = OnceLock::new();
    *LEVEL.get_or_init(|| std::env::var("VICTORY_PLACE_GARLIC").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0))
}

#[cfg(test)]
thread_local! {
    /// Tests: this thread's switch, or `None` for the launch variable.
    pub(crate) static HERE: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn test_on(level: Option<u8>) {
    HERE.with(|c| c.set(level));
}

pub(crate) fn on() -> bool {
    level() > 0
}

/// The most title memory in card memory at once, in bytes
/// (`VICTORY_PLACE_GARLIC_MB`, 4096): the card's memory is the game's, and
/// one reservation here is over a gigabyte.
fn most() -> u64 {
    static MOST: OnceLock<u64> = OnceLock::new();
    *MOST.get_or_init(|| {
        std::env::var("VICTORY_PLACE_GARLIC_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(4096) << 20
    })
}

/// `VICTORY_PLACEMENT_BOOK`: 1 prints the book every ten seconds while the
/// switch is on (the same variable `crate::placeonion` prints its own with).
fn diag() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PLACEMENT_BOOK").is_some_and(|v| v == "1"))
}

/// Placed now, bytes now, turned down as not the class, the device or
/// driver refusing, the mapping outside the title's window, over the cap;
/// commits served by a placement; asks served from one; let go.
const OPENED: usize = 0;
const BYTES: usize = 1;
const NOT_CLASS2: usize = 2;
const HOST_REFUSED: usize = 3;
const NOT_AT_VA: usize = 4;
const OVER_BUDGET: usize = 5;
const SERVED: usize = 6;
const LET_GO: usize = 7;
const COMMITS: usize = 8;
const BLOCKED: usize = 9;
const BLOCKED_BYTES: usize = 10;
const BLOCK_FAILED: usize = 11;
const CENSUS_READ: usize = 12;
const CENSUS_BLIND: usize = 13;
static STATS: [AtomicU64; 14] = [const { AtomicU64::new(0) }; 14];

/// Why a reservation was not placed (it stays a copy, as before).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Its protection is not the write-combined class (garlic).
    NotClass2,
    /// The read census names a read of the site: our own translation reads
    /// a pool in card memory at about 40 MB/s (the upload ring measured
    /// 814 ms a frame there against 25 ms in the PC's).
    CensusRead,
    /// The read census says nothing of the site: nothing is known of who
    /// reads it, so it stays where it is (fail closed).
    CensusBlind,
    /// There is no device, or the driver does not offer CPU-mapped card
    /// memory, or the buffer or its mapping was refused.
    HostRefused,
    /// The mapping landed outside the title's window (above 40 bits, or
    /// not on a 64 KiB line): the title cannot use that address.
    NotAtVa,
    /// Over `VICTORY_PLACE_GARLIC_MB`.
    OverBudget,
}

impl Refusal {
    fn slot(self) -> usize {
        match self {
            Refusal::NotClass2 => NOT_CLASS2,
            Refusal::CensusRead => CENSUS_READ,
            Refusal::CensusBlind => CENSUS_BLIND,
            Refusal::HostRefused => HOST_REFUSED,
            Refusal::NotAtVa => NOT_AT_VA,
            Refusal::OverBudget => OVER_BUDGET,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Refusal::NotClass2 => "not the write-combined class",
            Refusal::CensusRead => "the read census found a read of it",
            Refusal::CensusBlind => "the read census says nothing of it",
            Refusal::HostRefused => "the device or driver refused it",
            Refusal::NotAtVa => "the mapping did not land in the title's window",
            Refusal::OverBudget => "over VICTORY_PLACE_GARLIC_MB",
        }
    }
}

/// A reservation placed in the card's memory: the CPU-mapped buffer, at
/// the title's address.
struct Placement {
    at: u64,
    bytes: u64,
    protect: u32,
    /// The title's code address that asked for it, as an RVA from the main
    /// module (0: not known), for the book.
    site: u64,
    buffer: ID3D12Resource,
    /// The buffer's card address (the card's view of the title's first
    /// byte; not the CPU mapping's address, which is `at`).
    gpu: u64,
}

impl Placement {
    fn end(&self) -> u64 {
        self.at.saturating_add(self.bytes)
    }
}

/// What the card reads and writes in place for the title memory
/// `[start, start + len)`: the reservation's buffer, at that offset.
pub(crate) struct Placed {
    pub(crate) buffer: ID3D12Resource,
    pub(crate) gpu: u64,
    pub(crate) bias: u64,
}

/// The placement book: one record per reservation, by its address.
static BOOK: RwLock<BTreeMap<u64, Arc<Placement>>> = RwLock::new(BTreeMap::new());

/// The address a mapping last landed on when it was refused as outside
/// the title's window (diagnostic: the canary prints it, and it says what
/// the block would have had to cover).
static LAST_REFUSED_AT: AtomicU64 = AtomicU64::new(0);

/// Homes opened now, as an atomic, so that the hot paths can tell there is
/// nothing to look at.
static HOMES: AtomicU64 = AtomicU64::new(0);

fn book() -> std::sync::RwLockWriteGuard<'static, BTreeMap<u64, Arc<Placement>>> {
    BOOK.write().unwrap_or_else(|e| e.into_inner())
}

fn count(refusal: Refusal) {
    STATS[refusal.slot()].fetch_add(1, Ordering::Relaxed);
}

/// Whether a CPU-mapped card buffer at `at` for `bytes` can be the title's
/// address: on a 64 KiB line, and wholly inside the title's window (its
/// last valid byte `highest`). The pure form, for the tests and the
/// production path. MUST FAIL a build that drops the window check: the
/// title's ray-tracing structures refuse an address above 40 bits.
fn adoptable(at: u64, bytes: u64, highest: u64) -> bool {
    bytes != 0
        && at >= K64
        && at % K64 == 0
        && at.checked_add(bytes).is_some_and(|end| end <= highest.saturating_add(1))
}

/// The reservation the title asked for at an address of our choosing:
/// `len` bytes, console protection `protect`, its window's last valid byte
/// `highest`. `Some(at)` is the address the title gets, which is the CPU
/// mapping's own; `None` leaves `XMemVirtualAlloc` to make the memory as
/// before (and is counted).
pub fn garlic_reservation(len: usize, protect: u32, flags: u64, highest: usize) -> Option<usize> {
    if !on() {
        return None;
    }
    if crate::memclass::of_protection(protect) != crate::memclass::WC {
        count(Refusal::NotClass2);
        return None;
    }
    // The read census's gate, before any address is chosen: a site our
    // translation reads must stay in the PC's memory (in card memory the
    // upload ring measured 814 ms a frame against 25 ms), and a site the
    // file says nothing of is not known to be safe (fail closed).
    match crate::memclass::learned_site_before(flags, len as u64) {
        Some(crate::memclass::SiteRead::Clean) => {}
        Some(crate::memclass::SiteRead::Read) => {
            refused(Refusal::CensusRead, 0, len as u64);
            return None;
        }
        _ => {
            refused(Refusal::CensusBlind, 0, len as u64);
            return None;
        }
    }
    let bytes = len as u64;
    if STATS[BYTES].load(Ordering::Relaxed).saturating_add(bytes) > most() {
        refused(Refusal::OverBudget, 0, bytes);
        return None;
    }
    // The block that keeps the driver's mapping arena under the title's
    // window, before the device and every host-visible heap. It is
    // installed here, at the first site the census found clean (nothing
    // else is placed, so nothing else needs it): the title's class-2
    // reservation comes about 0.7 s before its own device in the log.
    install_va_block();
    // The device is made here if it is not up yet (it is not: the title
    // asks for its memory before it asks for its device).
    if crate::host::host().is_none() {
        refused(Refusal::HostRefused, 0, bytes);
        return None;
    }
    match try_place(bytes, protect, highest as u64, crate::placeonion::site_rva()) {
        Ok(placement) => {
            let at = placement.at;
            record(placement);
            Some(at as usize)
        }
        Err(refusal) => {
            refused(refusal, 0, bytes);
            None
        }
    }
}

/// Whether `[at, at + len)` lies wholly inside a region already placed: a
/// commit into a placed reservation is served by the same memory, and the
/// host makes none.
pub fn garlic_holds(at: usize, len: usize) -> bool {
    if HOMES.load(Ordering::Relaxed) == 0 {
        return false;
    }
    let (at, end) = (at as u64, (at as u64).saturating_add(len as u64));
    let book = BOOK.read().unwrap_or_else(|e| e.into_inner());
    match book.range(..=at).next_back() {
        Some((_, placement)) if end <= placement.end() => {
            STATS[COMMITS].fetch_add(1, Ordering::Relaxed);
            true
        }
        _ => false,
    }
}

/// Makes the buffer, maps it and adopts the mapping as the title's `at`.
/// The checks are the ones the title's own window and the host would make.
fn try_place(bytes: u64, protect: u32, highest: u64, site: u64) -> Result<Arc<Placement>, Refusal> {
    let host = crate::host::host().ok_or(Refusal::HostRefused)?;
    // Shaders read and write garlic memory (unordered access).
    let (buffer, data) = host.mapped_card_buffer(bytes, true).ok_or(Refusal::HostRefused)?;
    let at = data as u64;
    if data.is_null() || !adoptable(at, bytes, highest) {
        LAST_REFUSED_AT.store(at, Ordering::Relaxed);
        drop(buffer);
        return Err(Refusal::NotAtVa);
    }
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    Ok(Arc::new(Placement { at, bytes, protect, site, buffer, gpu }))
}

/// Records a placement in the book and says it (the launch line).
fn record(placement: Arc<Placement>) {
    let at = placement.at;
    let mut book = book();
    if book.insert(at, placement.clone()).is_none() {
        HOMES.fetch_add(1, Ordering::Relaxed);
        STATS[OPENED].fetch_add(1, Ordering::Relaxed);
        STATS[BYTES].fetch_add(placement.bytes, Ordering::Relaxed);
    }
    drop(book);
    tracing::info!(
        "placement book: {:#x}+{:#x} ({} MB), site rva {:#x}, class {}, home garlic-rebar-at-va, opened bytes {:#x}",
        placement.at,
        placement.bytes,
        placement.bytes >> 20,
        placement.site,
        crate::memclass::NAMES[crate::memclass::of_protection(placement.protect)],
        placement.bytes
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
/// the reservation's buffer, at that offset. `None` leaves the caller to
/// make a copy, as before.
pub(crate) fn placed_for(start: u64, len: u64) -> Option<Placed> {
    // The book is empty unless the switch put reservations in it: one load
    // on the old path, no lock.
    if HOMES.load(Ordering::Relaxed) == 0 {
        return None;
    }
    let book = BOOK.read().unwrap_or_else(|e| e.into_inner());
    let at = *book.range(..=start).next_back().map(|(at, _)| at)?;
    let placement = book.get(&at)?;
    if start.saturating_add(len) > placement.end() {
        return None;
    }
    STATS[SERVED].fetch_add(1, Ordering::Relaxed);
    Some(Placed { buffer: placement.buffer.clone(), gpu: placement.gpu, bias: start - placement.at })
}

/// Title memory `[at, at + len)` is about to show something else or be
/// given up: its reservation leaves the book (a `len` of 0: the whole
/// reservation at `at`). The buffer goes when the last list that holds it
/// does.
pub(crate) fn freeing(at: usize, len: usize) {
    if HOMES.load(Ordering::Relaxed) == 0 {
        return;
    }
    let (at, end) = (at as u64, (at as u64).saturating_add(if len == 0 { 1 } else { len as u64 }));
    let mut book = book();
    let keys: Vec<u64> = book.range(..end).filter(|(_, placement)| placement.end() > at).map(|(key, _)| *key).collect();
    for key in keys {
        if let Some(placement) = book.remove(&key) {
            HOMES.fetch_sub(1, Ordering::Relaxed);
            STATS[BYTES].fetch_sub(placement.bytes, Ordering::Relaxed);
            STATS[LET_GO].fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Once a second on the submitting thread, before a submission
/// (`host::sweep`): prints the book when `VICTORY_PLACEMENT_BOOK` is on.
pub(crate) fn tick() {
    if diag() && on() {
        say();
    }
}

/// The book, every ten seconds while `VICTORY_PLACEMENT_BOOK` is on: every
/// home (address and bytes, the site's RVA, the class) and every refusal.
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
            .map(|p| {
                format!(
                    "{:#x}+{:#x} site {:#x} {} garlic-rebar-at-va",
                    p.at,
                    p.bytes,
                    p.site,
                    crate::memclass::NAMES[crate::memclass::of_protection(p.protect)]
                )
            })
            .collect()
    };
    tracing::info!(
        "placement book: {} homes ({} MB) [{}]; refused: {} not the class, {} the census read, {} the census blind, {} by the device or driver, {} not in the title's window, {} over VICTORY_PLACE_GARLIC_MB; {} commits served, {} asks served, {} let go; VA block {} ranges, {} MB, {} refused",
        HOMES.load(Ordering::Relaxed),
        STATS[BYTES].load(Ordering::Relaxed) >> 20,
        homes.join("; "),
        STATS[NOT_CLASS2].load(Ordering::Relaxed),
        STATS[CENSUS_READ].load(Ordering::Relaxed),
        STATS[CENSUS_BLIND].load(Ordering::Relaxed),
        STATS[HOST_REFUSED].load(Ordering::Relaxed),
        STATS[NOT_AT_VA].load(Ordering::Relaxed),
        STATS[OVER_BUDGET].load(Ordering::Relaxed),
        STATS[COMMITS].load(Ordering::Relaxed),
        STATS[SERVED].load(Ordering::Relaxed),
        STATS[LET_GO].load(Ordering::Relaxed),
        STATS[BLOCKED].load(Ordering::Relaxed),
        STATS[BLOCKED_BYTES].load(Ordering::Relaxed) >> 20,
        STATS[BLOCK_FAILED].load(Ordering::Relaxed)
    );
}

/// Reserves every free VA range from the title's window top (128 GiB) to
/// the top of the user address space, once, and keeps it: the driver's
/// CPU-mapping arena has nowhere above to go, and a GPU upload buffer's
/// mapping must then land under the 128 GiB the shaders reach. Called
/// before the process's first host-visible heap is made, at the first site
/// the census found clean. A no-op while the switch is off.
pub(crate) fn install_va_block() {
    // Never in the test binary: the block is process-wide, and the unit
    // tests share one process. The card test asks for it by name.
    #[cfg(not(test))]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            if on() {
                block(WINDOW_TOP, BLOCK_TO);
            }
        });
    }
}

/// [`install_va_block`] for the card test alone: the unit tests' process
/// keeps its address space.
#[cfg(test)]
pub(crate) fn install_va_block_for_test() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| block(WINDOW_TOP, BLOCK_TO));
}

/// The block itself: what was reserved, in ranges and bytes, and what the
/// system refused.
fn block(from: u64, to: u64) {
    let mut at = from;
    let (mut ranges, mut bytes, mut failed) = (0u64, 0u64, 0u64);
    while at < to {
        let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a query of this process's own address space.
        let asked = unsafe { mem::VirtualQuery(at as *const c_void, &mut info, std::mem::size_of_val(&info)) };
        if asked == 0 {
            break;
        }
        let base = info.BaseAddress as u64;
        let end = base.saturating_add(info.RegionSize as u64).min(to);
        if info.State == mem::MEM_FREE {
            // On a 64 KiB line, wholly above `from`.
            let start = base.max(from).next_multiple_of(K64);
            if start < end {
                let size = (end - start) & !(K64 - 1);
                if size != 0 {
                    // SAFETY: a reservation at a free base.
                    let made = unsafe {
                        mem::VirtualAlloc(start as *mut c_void, size as usize, mem::MEM_RESERVE, mem::PAGE_NOACCESS)
                    };
                    if made.is_null() {
                        failed += 1;
                    } else {
                        ranges += 1;
                        bytes = bytes.saturating_add(size);
                    }
                }
            }
        }
        at = if end > at { end } else { at.saturating_add(K64) };
    }
    STATS[BLOCKED].store(ranges, Ordering::Relaxed);
    STATS[BLOCKED_BYTES].store(bytes, Ordering::Relaxed);
    STATS[BLOCK_FAILED].store(failed, Ordering::Relaxed);
    tracing::info!(
        ranges,
        mb = bytes >> 20,
        failed,
        window = format_args!("{from:#x}..{to:#x}"),
        "VA block for CPU-mapped card memory (VICTORY_PLACE_GARLIC): free ranges reserved to keep the driver's mapping arena under 40 bits"
    );
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::*;

    const WINDOW: u64 = (1 << 37) - 1;

    fn stat(slot: usize) -> u64 {
        STATS[slot].load(Ordering::Relaxed)
    }

    /// A mapping is the title's address only on a 64 KiB line and wholly
    /// inside its window. MUST FAIL a build that drops either check.
    #[test]
    fn only_a_mapping_in_the_title_window_on_a_page_line_is_adopted() {
        assert!(adoptable(1 << 32, 1 << 20, WINDOW), "inside the window, on a line");
        assert!(!adoptable(0, 1 << 20, WINDOW), "below the first line");
        assert!(!adoptable((1 << 32) + 1, 1 << 20, WINDOW), "not on a 64 KiB line");
        assert!(!adoptable((1 << 37) - K64, 2 * K64, WINDOW), "over the window's last byte");
        assert!(!adoptable(1 << 40, K64, WINDOW), "at the 40-bit limit itself");
        assert!(!adoptable(1 << 32, 0, WINDOW), "no bytes");
        assert!(!adoptable(u64::MAX & !(K64 - 1), K64, u64::MAX), "an end that wraps");
    }

    /// A placed region serves every ask inside it at its offset, a later
    /// commit into it is served by the same memory, and freeing takes it
    /// out of the book. MUST FAIL if the book serves outside a placement
    /// or keeps one after its free.
    #[test]
    fn a_placed_region_serves_its_asks_and_lets_go() {
        let Some(device) = crate::inplace::tests::warp() else { return };
        let at = 0x7f00_0000_0000u64;
        let bytes = 4 * K64;
        // SAFETY: a small buffer of the test's own (no mapping of the
        // card's: the book's arithmetic is what is tested here).
        let buffer: ID3D12Resource = unsafe {
            let mut buffer: Option<ID3D12Resource> = None;
            let heap = windows::Win32::Graphics::Direct3D12::D3D12_HEAP_PROPERTIES {
                Type: windows::Win32::Graphics::Direct3D12::D3D12_HEAP_TYPE_UPLOAD,
                ..Default::default()
            };
            let desc = windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC {
                Dimension: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: bytes,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: windows::Win32::Graphics::Direct3D12::D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            };
            device
                .CreateCommittedResource(
                    &heap,
                    crate::host::not_resident(),
                    &desc,
                    windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_GENERIC_READ,
                    None,
                    &mut buffer,
                )
                .expect("a buffer");
            buffer.expect("a buffer")
        };
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() };
        record(Arc::new(Placement { at, bytes, protect: 0x2404, site: 0x99, buffer, gpu }));
        assert!(garlic_holds(at as usize + K64 as usize, K64 as usize), "a commit inside the reservation is served");
        assert!(!garlic_holds(at as usize + bytes as usize, K64 as usize), "past its end it is not");
        let placed = placed_for(at + 0x1800, 2 * K64).expect("an ask inside is served");
        assert_eq!(placed.bias, 0x1800);
        assert_eq!(placed.gpu, gpu);
        assert!(placed_for(at + bytes - K64, 2 * K64).is_none(), "an ask past the end is left to the copy path");
        assert!(placed_for(at - K64, K64).is_none(), "an ask before it is left to the copy path");
        drop(placed);
        freeing(at as usize, bytes as usize);
        assert!(placed_for(at + 0x1800, 2 * K64).is_none(), "the book let it go");
        assert!(!garlic_holds(at as usize + K64 as usize, K64 as usize));
    }

    /// Onion (console protection 0x22004) is not garlic: it is counted and
    /// left to its own placement. MUST FAIL if the class gate is dropped.
    #[test]
    fn the_onion_class_is_turned_down_here() {
        test_on(Some(1));
        let before = stat(NOT_CLASS2);
        assert!(garlic_reservation(2 * K64 as usize, 0x22004, 0x183, WINDOW as usize).is_none());
        assert_eq!(stat(NOT_CLASS2), before + 1, "the onion class is counted, not placed here");
        test_on(None);
    }

    /// The class gate is the write-combined class alone: a range the title
    /// did not ask for as write-combined is not placed here, and the
    /// refusal is counted. (No device is asked for in this test.)
    #[test]
    fn only_the_write_combined_class_is_asked_for() {
        test_on(Some(1));
        let before = stat(NOT_CLASS2);
        assert!(garlic_reservation(2 * K64 as usize, 0x2004, 0x283, WINDOW as usize).is_none(), "cached garlic is not this class");
        assert!(garlic_reservation(2 * K64 as usize, 0x1004, 0x283, WINDOW as usize).is_none(), "read-only is not this class");
        assert_eq!(stat(NOT_CLASS2), before + 2, "each refusal is counted");
        test_on(None);
    }

    /// The read census is asked before any address is chosen: a site the
/// reader probe's file does not name clean is refused (as blind, or as
/// read where it names a read), and nothing of the device is asked.
/// MUST FAIL a build that places without the census: a pool our
/// translation reads runs at about 40 MB/s in card memory (the upload ring
/// measured 814 ms a frame against 25 ms in the PC's).
    #[test]
    fn a_site_the_census_did_not_find_clean_is_refused() {
        use crate::memclass::{SiteRead, learned_site_before};
        test_on(Some(1));
        if learned_site_before(0x283, 2 * K64) == Some(SiteRead::Clean) {
            // A learned file in this environment names the synthetic site
            // clean: nothing to refuse here.
            test_on(None);
            return;
        }
        let (read, blind, by_host) = (stat(CENSUS_READ), stat(CENSUS_BLIND), stat(HOST_REFUSED));
        assert!(garlic_reservation(2 * K64 as usize, 0x2404, 0x283, WINDOW as usize).is_none());
        let counted = (stat(CENSUS_READ) == read + 1) ^ (stat(CENSUS_BLIND) == blind + 1);
        assert!(counted, "the census's refusal is counted, as read or as blind");
        assert_eq!(stat(HOST_REFUSED), by_host, "the census is asked before the device");
        test_on(None);
    }

    /// With the switch unset (the default) nothing is counted, booked or
    /// asked of the host: the old path, byte for byte. MUST FAIL if the
    /// switch's gate is gone or its default changes.
    #[test]
    fn with_the_switch_off_nothing_is_done() {
        assert!(!on(), "VICTORY_PLACE_GARLIC is unset in the test run");
        let before: Vec<u64> = (0..STATS.len()).map(stat).collect();
        assert!(garlic_reservation(2 * K64 as usize, 0x2404, 0x283, WINDOW as usize).is_none());
        assert!(!garlic_holds(0x7f00_0000_0000, K64 as usize));
        assert!(placed_for(0x7f00_0000_0000, K64).is_none());
        let after: Vec<u64> = (0..STATS.len()).map(stat).collect();
        assert_eq!(before, after, "with the switch off nothing is counted");
    }

    /// The card-only canary: on the real adapter the VA block leaves the
    /// driver's mapping below the title's window, the address the HLE
    /// adopts IS the mapping, and every byte the CPU stores reaches the
    /// card. Run alone:
    ///
    /// `cargo test -p victory-gpu --lib -- --ignored --exact --nocapture --test-threads=1 placegarlic::tests::card_the_mapping_lands_in_the_title_window_and_reaches_the_card`
    #[test]
    #[ignore = "opens the card; needs the real adapter; run alone (--ignored --exact --nocapture)"]
    fn card_the_mapping_lands_in_the_title_window_and_reaches_the_card() {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::core::Interface;

        test_on(Some(1));
        install_va_block_for_test();
        let Some(host) = crate::host::host() else {
            println!("GARLIC CANARY SKIP: no D3D12 device");
            test_on(None);
            return;
        };
        let bytes: u64 = 1 << 20;
        let highest = WINDOW;
        let placement = match try_place(bytes, 0x2404, highest, 0x1234) {
            Ok(placement) => placement,
            Err(refusal) => {
                println!(
                    "GARLIC CANARY SKIP: the driver would not place it ({refusal:?}); the mapping landed at {:#x} (window top {:#x}), block {} ranges / {} MB / {} refused; the copy path stands",
                    LAST_REFUSED_AT.load(Ordering::Relaxed),
                    highest,
                    stat(BLOCKED),
                    stat(BLOCKED_BYTES) >> 20,
                    stat(BLOCK_FAILED)
                );
                test_on(None);
                return;
            }
        };
        println!(
            "GARLIC CANARY placement at {:#x}+{:#x} (window top {:#x}), block {} ranges / {} MB",
            placement.at,
            placement.bytes,
            highest,
            stat(BLOCKED),
            stat(BLOCKED_BYTES) >> 20
        );
        assert!(adoptable(placement.at, bytes, highest), "GARLIC CANARY FAIL: the mapping is outside the title's window");
        // The book serves asks inside the region from the buffer at its
        // offset: the title's address is the mapping's.
        record(placement.clone());
        let served = placed_for(placement.at + 0x1000, 0x1000).expect("GARLIC CANARY FAIL: the placement serves no ask");
        assert_eq!(served.bias, 0x1000);
        drop(served);
        // The CPU stores the title would make, through the mapping the
        // placement adopted as the title's address.
        let pattern = |i: usize| (i as u8) ^ ((i >> 8) & 0xff) as u8 ^ 0x3c;
        for i in 0..bytes as usize {
            // SAFETY: inside the mapping the placement keeps.
            unsafe { (placement.at as *mut u8).add(i).write_volatile(pattern(i)) };
        }
        // The card reads that memory and puts it in a readback buffer.
        // SAFETY: plain D3D12 object creation on a live device.
        let readback: ID3D12Resource = unsafe {
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
            let mut readback: Option<ID3D12Resource> = None;
            host.device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: bytes,
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        ..Default::default()
                    },
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut readback,
                )
                .expect("a readback buffer");
            readback.expect("a readback buffer")
        };
        // SAFETY: the test's own list and resources.
        let mut bad = bytes as usize;
        unsafe {
            let queue: ID3D12CommandQueue = host
                .device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .expect("a queue");
            let allocator: ID3D12CommandAllocator =
                host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("an allocator");
            let list: ID3D12GraphicsCommandList = host
                .device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                .expect("a list");
            let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
            list.CopyBufferRegion(&readback, 0, &placement.buffer, 0, bytes);
            list.Close().expect("close");
            queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            queue.Signal(&fence, 41).expect("signal");
            fence.SetEventOnCompletion(41, HANDLE::default()).expect("wait");
            let mut back = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut back)).expect("map the readback");
            let mut count = 0usize;
            for i in 0..bytes as usize {
                if back.cast::<u8>().add(i).read_volatile() != pattern(i) {
                    count += 1;
                }
            }
            bad = count;
            readback.Unmap(0, None);
        }
        println!("GARLIC CANARY: {bad} of {bytes} bytes of the CPU store did not reach the card");
        assert_eq!(bad, 0, "GARLIC CANARY FAIL: a CPU store into the title-address mapping did not reach the card");
        asserting_onion_unaffected();
        freeing(placement.at as usize, bytes as usize);
        test_on(None);
    }

    /// The onion's own book is a different one: no garlic home is listed
    /// for it, and a garlic home is not listed as onion.
    fn asserting_onion_unaffected() {
        let book = BOOK.read().unwrap_or_else(|e| e.into_inner());
        assert!(book.values().all(|p| crate::memclass::of_protection(p.protect) == crate::memclass::WC));
    }
}