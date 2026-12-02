//! Diagnostics (ALLOCATTR): what the title said of its memory when it asked
//! for it, by address, and how many bytes of host copies cross the bus a
//! frame for each kind of it. Nothing here changes what is copied: it only
//! counts.
//!
//! The runtime (`victory_hle`'s XMem) notes each range it hands out with
//! the attributes the title gave ([`note`]): the memory type, allocator and
//! page size of an `XMemAlloc`, the console protection's write-combined,
//! uncached and GPU-access bits of an `XMemVirtualAlloc`, the flags of the
//! physical pages mapped into a view. The copies' traffic accounting asks
//! [`class_at`] for a copy's title address and adds its bytes to that
//! class; a range nobody noted has a bucket of its own.
//!
//! On in diagnostics builds unless `VICTORY_ALLOC_CLASS=0`; off (nothing
//! noted, nothing counted) in others.

use std::collections::BTreeMap;
#[cfg(all(windows, feature = "diagnostics"))]
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, RwLock};

/// Which runtime call handed the range out.
pub const VIRTUAL: u8 = 1;
pub const ALLOC: u8 = 2;
pub const PHYSICAL: u8 = 3;

/// A range's class for the copy-back split ([`Attrs::kind`]); a copy
/// nobody noted is [`Kind::Unknown`] (not an `Attrs` at all).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    WriteCombine = 0,
    GpuReadOnly = 1,
    Cached = 2,
    CpuHeap = 3,
    Unknown = 4,
}

/// The names of the kinds, in order, for the log.
pub const KIND_NAMES: [&str; 5] = ["write-combine", "gpu-read-only", "cached", "cpu-heap", "unknown"];

/// What the title said of a range of its memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Attrs {
    /// [`VIRTUAL`], [`ALLOC`] or [`PHYSICAL`].
    pub source: u8,
    /// `XMemAlloc`'s memory type (attribute bits 29-32); of a virtual
    /// allocation, the low byte of its XMem flags.
    pub memtype: u8,
    /// `XMemAlloc`'s allocator id (attribute bits 16-23).
    pub allocator: u8,
    /// log2 of the page size: 12, 16 or 21.
    pub page: u8,
    /// Write-combined (console protection 0x400).
    pub wc: bool,
    /// Uncached (console protection 0x200).
    pub nocache: bool,
    /// The console protection's GPU access bits (0x800-0x40000), shifted down.
    pub gpu: u8,
}

impl Attrs {
    /// Of `XMemAlloc` attributes (`XALLOC_ATTRIBUTES`):
    /// page size at bits 14-15 (0 4 KiB, 1 64 KiB, 2 2 MiB... as the console
    /// numbers them), allocator id at 16, memory type at 29.
    pub fn of_alloc(source: u8, attributes: u64) -> Attrs {
        let page = match attributes >> 14 & 3 {
            0 => 12,
            1 => 16,
            2 => 21,
            _ => 30,
        };
        Attrs {
            source,
            memtype: (attributes >> 29 & 0xf) as u8,
            allocator: (attributes >> 16 & 0xff) as u8,
            page,
            ..Attrs::default()
        }
    }

    /// Of the flags of `XMemAllocatePhysicalPages`: XMem flags (CPU/graphics
    /// in the low bits, bandwidth class above), not the attribute bits of an
    /// `XMemAlloc`. The pages' cache mode is the one of the view they are
    /// mapped into (the caller copies that over).
    pub fn of_xmem_flags(source: u8, flags: u64) -> Attrs {
        Attrs { source, memtype: (flags & 0xff) as u8, page: 16, ..Attrs::default() }
    }

    /// Whether the title maps this memory write-combined: the protection
    /// bit of a view, or one of the memory types of an `XMemAlloc` (1, 2, 5,
    /// 8, 0xC).
    pub fn is_wc(&self) -> bool {
        match self.source {
            ALLOC => matches!(self.memtype, 1 | 2 | 5 | 8 | 0xc),
            _ => self.wc,
        }
    }

    /// Whether the GPU cannot write this memory at all: `XMemAlloc` types
    /// 2, 4, 5, 6, 0xB and 0xC are read-only to it. Only an `XMemAlloc`
    /// says so: for views the answer is no.
    pub fn is_gpu_read_only(&self) -> bool {
        self.source == ALLOC && matches!(self.memtype, 2 | 4 | 5 | 6 | 0xb | 0xc)
    }

    /// The class for the copy-back split: read-only to the GPU first, then
    /// write-combined, then plain CPU memory (an `XMemAlloc` of type 0, or
    /// an XMem allocation of the CPU kind), else cached graphics memory.
    pub fn kind(&self) -> Kind {
        if self.is_gpu_read_only() {
            Kind::GpuReadOnly
        } else if self.is_wc() {
            Kind::WriteCombine
        } else if (self.source == ALLOC && self.memtype == 0) || (self.source != ALLOC && self.memtype & 3 == 1) {
            Kind::CpuHeap
        } else {
            Kind::Cached
        }
    }

    /// Of `XMemVirtualAlloc`'s arguments: `large` 2 MiB pages, `medium` 64
    /// KiB pages (else 4 KiB), the XMem `flags` and the console `protect`.
    pub fn of_virtual(large: bool, medium: bool, flags: u64, protect: u32) -> Attrs {
        Attrs {
            source: VIRTUAL,
            memtype: (flags & 0xff) as u8,
            allocator: 0,
            page: if medium {
                16
            } else if large {
                21
            } else {
                12
            },
            wc: protect & 0x400 != 0,
            nocache: protect & 0x200 != 0,
            gpu: (protect >> 11 & 0xff) as u8,
        }
    }

    /// The class's name in the log.
    pub fn label(&self) -> String {
        let source = match self.source {
            VIRTUAL => "virtual",
            ALLOC => "alloc",
            PHYSICAL => "physical",
            _ => "?",
        };
        let page = match self.page {
            12 => "4K".to_string(),
            16 => "64K".to_string(),
            21 => "2M".to_string(),
            p => format!("2^{p}"),
        };
        // (An XMemAlloc's memory type, or the XMem flags of a view's.)
        let what = if self.source == ALLOC { "type" } else { "flags" };
        format!(
            "{source} {what} {:#x} allocator {} pages {page}{}{}{} gpu {:#x}",
            self.memtype,
            self.allocator,
            if self.is_wc() { " WC" } else { "" },
            if self.is_gpu_read_only() { " GPU-RO" } else { "" },
            if self.nocache { " NC" } else { "" },
            self.gpu
        )
    }
}

/// Whether ranges are noted and copies counted.
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cfg!(feature = "diagnostics") && std::env::var_os("VICTORY_ALLOC_CLASS").is_none_or(|v| v != "0"))
}

/// The noted ranges: start -> (end, attributes). Ranges may lie inside
/// others (a block of a pool, pages mapped into a reservation): the one
/// that starts last before an address and holds it is its class.
#[derive(Default)]
pub(crate) struct Ranges {
    /// By (start, source): a view and the pages mapped at its start are two.
    map: BTreeMap<(usize, u8), (usize, Attrs)>,
}

/// Ranges whose start lies further back than this are not looked at for an
/// address: a pool of more noted blocks than this before an address counts
/// as unknown there.
const LOOK_BACK: usize = 16;

impl Ranges {
    pub(crate) fn note(&mut self, at: usize, len: usize, attrs: Attrs) {
        if len != 0 {
            self.map.insert((at, attrs.source), (at.saturating_add(len), attrs));
        }
    }

    /// Forgets the allocation noted at `at` (not pages mapped there).
    pub(crate) fn forget(&mut self, at: usize) {
        self.map.remove(&(at, ALLOC));
        self.map.remove(&(at, VIRTUAL));
    }

    /// Forgets the physical pages noted as mapped in `[at, at + len)` (the
    /// view they were mapped into stays).
    pub(crate) fn forget_within(&mut self, at: usize, len: usize) {
        let gone: Vec<(usize, u8)> =
            self.map.range((at, 0)..(at.saturating_add(len), 0)).filter(|(k, _)| k.1 == PHYSICAL).map(|(&k, _)| k).collect();
        for k in gone {
            self.map.remove(&k);
        }
    }

    /// Like [`Ranges::at`], with the range's start and end.
    pub(crate) fn at_range(&self, address: usize) -> Option<(usize, usize, Attrs)> {
        self.map
            .range(..=(address, u8::MAX))
            .rev()
            .take(LOOK_BACK)
            .find(|(_, (end, _))| address < *end)
            .map(|(&(start, _), &(end, a))| (start, end, a))
    }

    /// Runs of whole 4 KiB pages (start, end, length of the allocation they
    /// lie in) whose innermost noted range is one of the kinds in `mask` (bit
    /// `1 << Kind as u8`), at least `min_len` long, and, unless `physical`,
    /// not pages of physical views. Only the pages of the innermost range
    /// count: a block of another kind in a pool leaves the pool's pages.
    pub(crate) fn runs(&self, mask: u8, physical: bool, min_len: usize) -> Vec<(usize, usize, usize)> {
        const PAGE: usize = 4096;
        let wanted = |a: &Attrs| mask >> a.kind() as u8 & 1 != 0 && (physical || a.source != PHYSICAL);
        let mut out = Vec::new();
        for (&(start, source), &(end, attrs)) in &self.map {
            if end - start < min_len || !wanted(&attrs) {
                continue;
            }
            let (first, last) = (start.next_multiple_of(PAGE), end & !(PAGE - 1));
            if first >= last {
                continue;
            }
            let inner = self.map.range((start, 0)..(end, 0)).any(|(&k, _)| k != (start, source));
            if !inner {
                out.push((first, last, end - start));
                continue;
            }
            let mut run: Option<usize> = None;
            for page in (first..last).step_by(PAGE) {
                let mine = self.at_range(page).is_some_and(|(s, e, a)| s == start && e == end && a.source == source);
                match (mine, run) {
                    (true, None) => run = Some(page),
                    (false, Some(from)) => {
                        out.push((from, page, end - start));
                        run = None;
                    }
                    _ => {}
                }
            }
            if let Some(from) = run {
                out.push((from, last, end - start));
            }
        }
        out
    }

    pub(crate) fn at(&self, address: usize) -> Option<Attrs> {
        self.map.range(..=(address, u8::MAX)).rev().take(LOOK_BACK).find(|(_, (end, _))| address < *end).map(|(_, (_, a))| *a)
    }
}

static RANGES: RwLock<Ranges> = RwLock::new(Ranges { map: BTreeMap::new() });

/// The runtime handed out `[at, at + len)` with `attrs`.
pub fn note(at: usize, len: usize, attrs: Attrs) {
    // (`VICTORY_WRITE_TRACK_AUDIT` keeps the reservations itself.)
    #[cfg(windows)]
    if attrs.source == VIRTUAL {
        crate::wtaudit::reserved(at, len, attrs);
    }
    if on() {
        RANGES.write().unwrap_or_else(|e| e.into_inner()).note(at, len, attrs);
    }
}

/// The range noted at `at` was freed.
pub fn forget(at: usize) {
    #[cfg(windows)]
    crate::wtaudit::released(at);
    if on() {
        RANGES.write().unwrap_or_else(|e| e.into_inner()).forget(at);
    }
}

/// The physical pages mapped into `[at, at + len)` were unmapped or replaced.
pub fn forget_within(at: usize, len: usize) {
    if on() {
        RANGES.write().unwrap_or_else(|e| e.into_inner()).forget_within(at, len);
    }
}

/// The class of title address `address`, if a range there was noted.
pub fn class_at(address: usize) -> Option<Attrs> {
    if !on() {
        return None;
    }
    RANGES.read().unwrap_or_else(|e| e.into_inner()).at(address)
}

/// For `crate::probe`: the runs of pages of the kinds in `mask`
/// ([`Ranges::runs`]).
pub(crate) fn runs_of(mask: u8, physical: bool, min_len: usize) -> Vec<(usize, usize, usize)> {
    if !on() {
        return Vec::new();
    }
    RANGES.read().unwrap_or_else(|e| e.into_inner()).runs(mask, physical, min_len)
}

/// For `crate::probe`'s fault handler: the range at `address` without
/// waiting for a lock (None: none, or the lock was busy).
pub(crate) fn range_try(address: usize) -> Option<(usize, usize, Attrs)> {
    if !on() {
        return None;
    }
    RANGES.try_read().ok()?.at_range(address)
}

/// The kind of the range at title address `address` ([`Kind::Unknown`] if
/// none was noted, or the classes are off).
pub fn kind_at(address: usize) -> Kind {
    class_at(address).map_or(Kind::Unknown, |a| a.kind())
}

/// Bytes fetched back since the last line, by [`Kind`].
#[cfg(all(windows, feature = "diagnostics"))]
static BACK_KIND: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// The last line's MB fetched back a frame, by [`Kind`].
static LAST_KIND: Mutex<[f64; 5]> = Mutex::new([0.0; 5]);

/// `bytes` fetched back at title address `address`, for the split by kind.
#[cfg(all(windows, feature = "diagnostics"))]
pub(crate) fn count_back_kind(address: usize, bytes: u64) {
    if on() && bytes != 0 {
        BACK_KIND[kind_at(address) as usize].fetch_add(bytes, Relaxed);
    }
}

/// For `get_stats`: the last line's MB fetched back a frame by [`Kind`]
/// (write-combine, GPU-read-only, cached, CPU heap, unknown).
pub(crate) fn back_by_kind() -> [f64; 5] {
    *LAST_KIND.lock().unwrap_or_else(|e| e.into_inner())
}

/// Cumulative, for `get_stats`: pieces and bytes `attr_skip` left on the
/// card, pieces fetched anyway to verify, and of those how many the card's
/// bytes differed from the CPU side's.
pub(crate) static SKIPPED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
pub(crate) const SKIPPED_PIECES: usize = 0;
pub(crate) const SKIPPED_BYTES: usize = 1;
pub(crate) const VERIFIED: usize = 2;
pub(crate) const MISMATCH: usize = 3;

/// In verify mode, one skippable piece in this many is fetched anyway.
pub(crate) const VERIFY_EVERY: u64 = 8;

/// Whether `kind` is one `attr_skip` at `mode` leaves out: 1 the GPU's
/// read-only memory, 2 and 3 the write-combined too.
pub(crate) fn skippable(mode: u8, kind: Kind) -> bool {
    match kind {
        Kind::GpuReadOnly => mode >= 1,
        Kind::WriteCombine => mode >= 2,
        _ => false,
    }
}

/// `attr_skip`: whether the piece of `bytes` bytes at title address
/// `address` is left out of the fetch back (the write guard and watch are
/// untouched: only the fetch is). Only memory whose kind the title itself
/// gave is left out; a range nobody noted is never.
pub(crate) fn skip_back(address: usize, bytes: usize) -> bool {
    let mode = crate::perf::attr_skip();
    if mode == 0 || !skippable(mode, kind_at(address)) {
        return false;
    }
    static SEEN: AtomicU64 = AtomicU64::new(0);
    if mode == 3 && SEEN.fetch_add(1, Relaxed).is_multiple_of(VERIFY_EVERY) {
        return false;
    }
    SKIPPED[SKIPPED_PIECES].fetch_add(1, Relaxed);
    SKIPPED[SKIPPED_BYTES].fetch_add(bytes as u64, Relaxed);
    true
}

/// Whether the fetched pieces are to be compared ([`verify`]).
pub(crate) fn verifying() -> bool {
    on() && crate::perf::attr_skip() == 3
}

/// Verify mode: a fetched piece of a skippable kind at title address
/// `address` (so one of those fetched anyway) differs, or not, from the
/// CPU side's bytes: if it does, skipping it would have left the title's
/// memory unlike what the card holds.
pub(crate) fn verify(address: usize, differs: bool) {
    if skippable(2, kind_at(address)) {
        SKIPPED[VERIFIED].fetch_add(1, Relaxed);
        if differs {
            SKIPPED[MISMATCH].fetch_add(1, Relaxed);
        }
    }
}

/// Bytes a class's copies moved, each way (refreshed up, fetched back),
/// since the last line. `None`: no range noted there.
#[cfg(all(windows, feature = "diagnostics"))]
static BYTES: Mutex<Option<HashMap<Option<Attrs>, [u64; 2]>>> = Mutex::new(None);

/// The last line's classes, most bytes first: (name, MB up, MB fetched a frame).
static LAST: Mutex<Vec<(String, f64, f64)>> = Mutex::new(Vec::new());

/// `bytes` of the copy at title address `address` went `way` (0 refreshed
/// up, 1 fetched back).
#[cfg(all(windows, feature = "diagnostics"))]
pub(crate) fn count(way: usize, address: u64, bytes: u64) {
    if !on() || bytes == 0 {
        return;
    }
    let class = class_at(address as usize);
    let mut all = BYTES.lock().unwrap_or_else(|e| e.into_inner());
    all.get_or_insert_with(Default::default).entry(class).or_default()[way.min(1)] += bytes;
}

/// The classes by bytes moved, most first, as (name, up, fetched) per frame
/// over `frames`, and clears the counts.
#[cfg(all(windows, feature = "diagnostics"))]
fn take(frames: f64) -> Vec<(String, f64, f64)> {
    let all = BYTES.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
    let mut all: Vec<_> = all.into_iter().collect();
    all.sort_by_key(|(_, b)| std::cmp::Reverse(b[0] + b[1]));
    let mb = |b: u64| b as f64 / 1e6 / frames.max(1.0);
    all.into_iter()
        .map(|(class, b)| (class.map_or_else(|| "unrecorded".to_string(), |a| a.label()), mb(b[0]), mb(b[1])))
        .collect()
}

/// The log line over `frames` frames (with the copies' traffic line).
#[cfg(all(windows, feature = "diagnostics"))]
pub(crate) fn line(frames: f64) {
    if !on() {
        return;
    }
    #[cfg(windows)]
    crate::probe::roll(frames);
    let classes = take(frames);
    let mut kinds = [0.0; 5];
    for (k, b) in kinds.iter_mut().zip(&BACK_KIND) {
        *k = b.swap(0, Relaxed) as f64 / 1e6 / frames.max(1.0);
    }
    *LAST_KIND.lock().unwrap_or_else(|e| e.into_inner()) = kinds;
    tracing::info!(
        "MB fetched per frame by memory class: {}; attr_skip left {} pieces ({} MB) on the card since the start, verified {} of which {} differed",
        KIND_NAMES.iter().zip(kinds).map(|(n, mb)| format!("{n} {mb:.2}")).collect::<Vec<_>>().join(", "),
        SKIPPED[SKIPPED_PIECES].load(Relaxed),
        SKIPPED[SKIPPED_BYTES].load(Relaxed) >> 20,
        SKIPPED[VERIFIED].load(Relaxed),
        SKIPPED[MISMATCH].load(Relaxed),
    );
    let ranges = RANGES.read().unwrap_or_else(|e| e.into_inner()).map.len();
    let text: Vec<String> = classes.iter().take(8).map(|(name, up, back)| format!("[{name}: {up:.2} up, {back:.2} fetched]")).collect();
    tracing::info!(
        ranges,
        "MB refreshed / fetched per frame by allocation class (memtype, allocator, page size, WC): {}",
        if text.is_empty() { "none moved".to_string() } else { text.join(" ") }
    );
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = classes;
}

/// For `get_stats`: the last line's `n` classes that moved most, as
/// (name, MB refreshed, MB fetched) a frame.
pub(crate) fn top(n: usize) -> Vec<(String, f64, f64)> {
    LAST.lock().unwrap_or_else(|e| e.into_inner()).iter().take(n).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The attributes' fields come out of the bits the console puts them in.
    #[test]
    fn attributes_are_decoded_from_their_bits() {
        let a = Attrs::of_alloc(ALLOC, (0x5u64 << 29) | (0x2a << 16) | (1 << 14) | (12 << 24));
        assert_eq!((a.memtype, a.allocator, a.page), (5, 0x2a, 16));
        let v = Attrs::of_virtual(true, false, 3, 0x04 | 0x400 | 0x800);
        assert_eq!((v.page, v.wc, v.nocache, v.gpu, v.memtype), (21, true, false, 1, 3));
        assert!(v.label().contains("WC") && v.label().contains("2M"));
    }

    /// Memory type 1 is write-combined (it was shown as cached); the
    /// GPU-read-only types are told apart; physical pages' flags are XMem
    /// flags, not attribute bits.
    #[test]
    fn kinds_follow_the_memory_types() {
        let of = |t: u64| Attrs::of_alloc(ALLOC, t << 29);
        assert_eq!(of(1).kind(), Kind::WriteCombine);
        assert!(of(1).label().contains("WC") && of(1).label().contains("type 0x1"));
        for t in [2, 4, 5, 6, 0xb, 0xc] {
            assert_eq!(of(t).kind(), Kind::GpuReadOnly, "type {t}");
        }
        assert_eq!(of(8).kind(), Kind::WriteCombine);
        assert_eq!(of(0).kind(), Kind::CpuHeap);
        assert_eq!(of(3).kind(), Kind::Cached);
        let mut pages = Attrs::of_xmem_flags(PHYSICAL, 0x283);
        assert_eq!((pages.memtype, pages.page, pages.kind()), (0x83, 16, Kind::Cached));
        pages.wc = true;
        assert_eq!(pages.kind(), Kind::WriteCombine);
        assert_eq!(Attrs::of_virtual(false, true, 1, 0x04).kind(), Kind::CpuHeap);
    }

    /// `attr_skip`'s modes: 1 the GPU-read-only, 2 and 3 the write-combined
    /// too; nothing else, nothing unknown.
    #[test]
    fn modes_leave_out_their_kinds() {
        for kind in [Kind::Cached, Kind::CpuHeap, Kind::Unknown] {
            assert!((0..=3).all(|m| !skippable(m, kind)));
        }
        assert_eq!([0, 1, 2, 3].map(|m| skippable(m, Kind::GpuReadOnly)), [false, true, true, true]);
        assert_eq!([0, 1, 2, 3].map(|m| skippable(m, Kind::WriteCombine)), [false, false, true, true]);
    }

    /// The page runs of a kind: only pages whose innermost range is of the
    /// wanted kind, physical views left out unless asked for, short
    /// allocations left out.
    #[test]
    fn runs_follow_the_innermost_kind() {
        let wc = Attrs::of_alloc(ALLOC, 1 << 29);
        let cached = Attrs::of_alloc(ALLOC, 3 << 29);
        let ro = Attrs::of_alloc(ALLOC, 2 << 29);
        let mut r = Ranges::default();
        r.note(0x1000_0000, 0x10_0000, wc);
        r.note(0x1004_0000, 0x1_0000, cached);
        r.note(0x2000_0000, 0x2_0000, ro);
        r.note(0x3000_0000, 0x1000, wc);
        r.note(0x4000_0000, 0x2_0000, Attrs { wc: true, ..Attrs::of_xmem_flags(PHYSICAL, 0) });
        let mask = 1 << Kind::WriteCombine as u8 | 1 << Kind::GpuReadOnly as u8;
        let mut runs = r.runs(mask, false, 0x1_0000);
        runs.sort();
        assert_eq!(
            runs,
            [(0x1000_0000, 0x1004_0000, 0x10_0000), (0x1005_0000, 0x1010_0000, 0x10_0000), (0x2000_0000, 0x2002_0000, 0x2_0000)]
        );
        assert_eq!(r.runs(1 << Kind::GpuReadOnly as u8, false, 0).len(), 1);
        assert_eq!(r.runs(mask, true, 0x1_0000).len(), 4);
        assert_eq!(r.at_range(0x1004_0800), Some((0x1004_0000, 0x1005_0000, cached)));
    }

    /// An address finds the innermost noted range that holds it; a freed
    /// or unmapped one is gone; an address nobody noted has none.
    #[test]
    fn an_address_finds_its_range() {
        let mut r = Ranges::default();
        let pool = Attrs::of_virtual(false, true, 3, 0x04);
        let block = Attrs::of_alloc(ALLOC, 7 << 29);
        r.note(0x1000_0000, 0x100_0000, pool);
        r.note(0x1010_0000, 0x1000, block);
        assert_eq!(r.at(0x1010_0800), Some(block));
        assert_eq!(r.at(0x1020_0000), Some(pool));
        assert_eq!(r.at(0x0fff_ffff), None);
        assert_eq!(r.at(0x1100_0000), None);
        r.forget(0x1010_0000);
        assert_eq!(r.at(0x1010_0800), Some(pool));
        let pages = Attrs::of_alloc(PHYSICAL, 1 << 14);
        r.note(0x1030_0000, 0x10000, pages);
        assert_eq!(r.at(0x1030_0000), Some(pages));
        r.forget_within(0x1030_0000, 0x10000);
        assert_eq!(r.at(0x1030_0000), Some(pool));
        // Unmapping at the view's own start leaves the view.
        r.note(0x1000_0000, 0x10000, pages);
        r.forget_within(0x1000_0000, 0x10000);
        assert_eq!(r.at(0x1000_0000), Some(pool));
    }
}
