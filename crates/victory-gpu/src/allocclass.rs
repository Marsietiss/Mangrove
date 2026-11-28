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
//! class ([`count`]); a range nobody noted has a bucket of its own.
//!
//! On in diagnostics builds unless `VICTORY_ALLOC_CLASS=0`; off (nothing
//! noted, nothing counted) in others.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock, RwLock};

/// Which runtime call handed the range out.
pub const VIRTUAL: u8 = 1;
pub const ALLOC: u8 = 2;
pub const PHYSICAL: u8 = 3;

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
    /// Of `XMemAlloc` attributes (also `XMemAllocatePhysicalPages`' flags):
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
        format!(
            "{source} type {:#x} allocator {} pages {page}{}{} gpu {:#x}",
            self.memtype,
            self.allocator,
            if self.wc { " WC" } else { "" },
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

    pub(crate) fn at(&self, address: usize) -> Option<Attrs> {
        self.map.range(..=(address, u8::MAX)).rev().take(LOOK_BACK).find(|(_, (end, _))| address < *end).map(|(_, (_, a))| *a)
    }
}

static RANGES: RwLock<Ranges> = RwLock::new(Ranges { map: BTreeMap::new() });

/// The runtime handed out `[at, at + len)` with `attrs`.
pub fn note(at: usize, len: usize, attrs: Attrs) {
    if on() {
        RANGES.write().unwrap_or_else(|e| e.into_inner()).note(at, len, attrs);
    }
}

/// The range noted at `at` was freed.
pub fn forget(at: usize) {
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

/// Bytes a class's copies moved, each way (refreshed up, fetched back),
/// since the last line. `None`: no range noted there.
static BYTES: Mutex<Option<HashMap<Option<Attrs>, [u64; 2]>>> = Mutex::new(None);

/// The last line's classes, most bytes first: (name, MB up, MB fetched a frame).
static LAST: Mutex<Vec<(String, f64, f64)>> = Mutex::new(Vec::new());

/// `bytes` of the copy at title address `address` went `way` (0 refreshed
/// up, 1 fetched back).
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
pub(crate) fn line(frames: f64) {
    if !on() {
        return;
    }
    let classes = take(frames);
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
