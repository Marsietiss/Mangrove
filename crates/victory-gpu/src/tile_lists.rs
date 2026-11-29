//! The title's GPU-made tile lists (SHADOW-TILES-1, 2026-11-29).
//!
//! Two chains of the title build lists of screen tiles on the card each
//! frame and run a pass per class of tile from indirect arguments the
//! chain wrote:
//! - the sun's cascade shadow tiles: CS_ShadowUnifiedClearRaster resets
//!   the 25 argument records (x 0, y 1, z 1) and clears the tile mask;
//!   CS_ShadowTileClassify writes the per-tile flag planes of one buffer
//!   (four planes of 80x45 dwords, the old flags read back as history);
//!   the list passes after it (BalanceRTCost, CalcRasterClassification-
//!   ListCounts, CopyShadowTileCounts, WriteRasterClassificationResults)
//!   write the lists and the counts into the records; then the 22
//!   CS_ShadowRenderTiled* passes run one 16x16 tile per console group, and
//!   CS_ShadowRenderTiledCascadesAlphaCBPPPC (f133e35e) sets bit 14 of its
//!   tiles' flag word in plane 2;
//! - the fog and cloud ray tiles: CS_ResetRayTileArgs, then
//!   CS_GenerateRayCoords, then about 64 indirect dispatches a frame.
//!
//! None of those bytes is the title CPU's: the card makes them and the card
//! reads them, within the frame (and the flags of the frame before). Their
//! host copies are still title buffers to us, brought up to date from title
//! memory where the write watch says title memory changed, and where a
//! flight's shader writes are in the air the title's changed bytes are put
//! in under them. Title memory there holds only what our copy-back put
//! there: of an older flight when the copy-back lands late (the relay) or
//! when a page also holds bytes the CPU writes (the cascade records share
//! their 4 KiB page with a table the CPU fills each frame). Such bytes over
//! the card's are a frame-old list, count or flag word: 16-pixel tiles of
//! another frame's shading, which come and go with the load.
//!
//! The live switch `tile_lists` (`crate::perf::TILE_LISTS`): `off` counts
//! only; `keep` leaves title bytes out of these ranges once their copy was
//! written by shaders; `fence` waits for every earlier shader write before
//! each pass of the chains (and after the makers); `both`. The ranges are
//! the buffer views of unordered access the makers bind, as they bind them.

use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// The chains' makers: their buffers of unordered access are tile data.
pub(crate) const MAKERS: &[(&str, &str)] = &[
    ("0c028454b58543f0", "CS_ShadowUnifiedClearRaster"),
    ("9991e29feaa26e3e", "CS_ShadowTileClassify"),
    ("7b2c3c1db2298f44", "CS_ShadowTileBalanceRTCost"),
    ("eae3498e6553afa8", "CS_CalcRasterClassificationListCounts"),
    ("1b665832ef2a0ca6", "CS_CopyShadowTileCounts"),
    ("b8f3f7979d6bbc50", "CS_WriteRasterClassificationResults"),
    ("6a00f3f2f3518924", "CS_ResetRayTileArgs"),
    ("022eb4531da1421b", "CS_GenerateRayCoords"),
];

/// At most this many ranges are kept track of, each at most [`LARGEST`]
/// bytes (the cascade chain's are 58,368 and 800 bytes, the ray tiles'
/// 1,024 and 64): a view of a big shared heap is no tile list.
const MOST_RANGES: usize = 64;
const LARGEST: u64 = 1 << 20;

/// The tile data's title ranges `[start, end)`, sorted, not overlapping.
static RANGES: RwLock<Vec<(usize, usize)>> = RwLock::new(Vec::new());
/// Whether [`RANGES`] holds any (looked at before its lock is taken).
static ANY: AtomicBool = AtomicBool::new(false);

/// Whether `hash` (16 hex digits) is one of [`MAKERS`].
pub(crate) fn is_maker(hash: &str) -> bool {
    MAKERS.iter().any(|(h, _)| *h == hash)
}

/// `keep` or `both`.
pub(crate) fn keeps() -> bool {
    #[cfg(test)]
    if let Some(keep) = KEEP_HERE.with(std::cell::Cell::get) {
        return keep;
    }
    matches!(crate::perf::TILE_LISTS.now_text(), "keep" | "both")
}

#[cfg(test)]
thread_local! {
    /// Tests: [`keeps`] on this thread alone, whatever the switch says.
    pub(crate) static KEEP_HERE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Tests: lets `[at, at + len)` go again (a range held whole only).
#[cfg(test)]
pub(crate) fn forget(at: u64, len: u64) {
    let (from, to) = (at as usize, (at + len) as usize);
    let mut ranges = RANGES.write().unwrap_or_else(|e| e.into_inner());
    ranges.retain(|&r| r != (from, to));
    ANY.store(!ranges.is_empty(), Relaxed);
}

/// `fence` or `both`.
pub(crate) fn fences() -> bool {
    matches!(crate::perf::TILE_LISTS.now_text(), "fence" | "both")
}

/// Takes `[at, at + len)` as tile data. False if it is too big, empty, or
/// the list is full; true if it is held (now or before).
pub(crate) fn note_range(at: u64, len: u64) -> bool {
    if len == 0 || len > LARGEST {
        return false;
    }
    let (from, to) = (at as usize, (at + len) as usize);
    if ANY.load(Relaxed) {
        let ranges = RANGES.read().unwrap_or_else(|e| e.into_inner());
        if ranges.iter().any(|&(a, e)| a <= from && to <= e) {
            return true;
        }
    }
    let mut ranges = RANGES.write().unwrap_or_else(|e| e.into_inner());
    let added = insert(&mut ranges, (from, to), MOST_RANGES);
    if added {
        ANY.store(true, Relaxed);
        add(C::Ranges, 1);
    }
    added
}

/// Puts `range` into the sorted, disjoint `ranges`, joining what it touches.
/// False if it would make more than `most`.
fn insert(ranges: &mut Vec<(usize, usize)>, (mut from, mut to): (usize, usize), most: usize) -> bool {
    if ranges.iter().any(|&(a, e)| a <= from && to <= e) {
        return true;
    }
    let mut kept = Vec::with_capacity(ranges.len() + 1);
    for &(a, e) in ranges.iter() {
        if e < from || a > to {
            kept.push((a, e));
        } else {
            from = from.min(a);
            to = to.max(e);
        }
    }
    if kept.len() >= most {
        return false;
    }
    kept.push((from, to));
    kept.sort_unstable();
    *ranges = kept;
    true
}

/// Whether any range is held (no lock taken).
pub(crate) fn held() -> bool {
    ANY.load(Relaxed)
}

/// The title freed, unmapped, mapped anew or reserved anew `[from, to)`
/// (`crate::watch`'s hooks of those calls): what was tile data there is no
/// longer known to be, and the next memory at the address may be the CPU's.
/// Every held range that overlaps it goes, whole; if it is still tile data
/// the makers' next bind takes it again ([`note_range`]). So `keep` holds
/// bytes out of their refresh only while the memory the makers bound is
/// still the one there, never for the rest of the session. How many went.
pub(crate) fn let_go(from: usize, to: usize) -> usize {
    if !ANY.load(Relaxed) || from >= to {
        return 0;
    }
    if !RANGES.read().unwrap_or_else(|e| e.into_inner()).iter().any(|&(a, e)| a < to && e > from) {
        return 0;
    }
    let mut ranges = RANGES.write().unwrap_or_else(|e| e.into_inner());
    let went = drop_overlapping(&mut ranges, from, to);
    ANY.store(!ranges.is_empty(), Relaxed);
    drop(ranges);
    if went != 0 {
        add(C::LetGo, went as u64);
    }
    went
}

/// Takes out of `ranges` every range overlapping `[from, to)` (touching is
/// not overlapping); how many.
fn drop_overlapping(ranges: &mut Vec<(usize, usize)>, from: usize, to: usize) -> usize {
    let before = ranges.len();
    ranges.retain(|&(a, e)| a >= to || e <= from);
    before - ranges.len()
}

/// The tile data in `[from, to)`, cut to it; empty (and no lock taken)
/// while there is none.
pub(crate) fn owned_in(from: usize, to: usize) -> Vec<(usize, usize)> {
    if !ANY.load(Relaxed) || from >= to {
        return Vec::new();
    }
    let ranges = RANGES.read().unwrap_or_else(|e| e.into_inner());
    cut(&ranges, from, to)
}

fn cut(ranges: &[(usize, usize)], from: usize, to: usize) -> Vec<(usize, usize)> {
    ranges.iter().filter(|&&(a, e)| a < to && e > from).map(|&(a, e)| (a.max(from), e.min(to))).collect()
}

/// `busy` without the parts in `owned` (both lists of `[start, end)`).
pub(crate) fn without(busy: Vec<(usize, usize)>, owned: &[(usize, usize)]) -> Vec<(usize, usize)> {
    if owned.is_empty() {
        return busy;
    }
    let mut out = Vec::with_capacity(busy.len());
    for (a, e) in busy {
        let mut parts = vec![(a, e)];
        for &(oa, oe) in owned {
            let mut rest = Vec::with_capacity(parts.len() + 1);
            for (pa, pe) in parts {
                if oe <= pa || oa >= pe {
                    rest.push((pa, pe));
                    continue;
                }
                if pa < oa {
                    rest.push((pa, oa));
                }
                if oe < pe {
                    rest.push((oe, pe));
                }
            }
            parts = rest;
        }
        out.extend(parts);
    }
    out
}

/// What is counted, since the last line.
#[derive(Clone, Copy)]
pub(crate) enum C {
    /// Refreshes of a shader-written copy over tile data.
    Asks,
    /// Of them, those that put title bytes into the copy (somewhere in the
    /// range asked; with `keep` only outside the tile data).
    Copied,
    /// The bytes those copied.
    Bytes,
    /// Refreshes that left the tile data out (`keep`).
    Kept,
    /// Ranges under flights' writes over tile data whose pages the title
    /// (or our copy-back) wrote: title bytes put in under the card's.
    Under,
    /// The same left out (`keep`).
    UnderKept,
    /// Waits recorded before the chains' passes (`fence`).
    Fences,
    /// Executions of CS_ShadowRenderTiledCascadesAlphaCBPPPC (f133e35e).
    AlphaRuns,
    /// Executions of the other passes reading the cascade lists' records.
    TileRuns,
    /// Tile data ranges taken (since the start).
    Ranges,
    /// Held ranges let go because the title freed, unmapped, remapped or
    /// reserved their memory anew ([`let_go`]; since the start).
    LetGo,
}

const COUNTS: usize = 11;

/// The counts kept since the start (not per frame).
fn since_start(i: usize) -> bool {
    i == C::Ranges as usize || i == C::LetGo as usize
}
static COUNTED: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

pub(crate) fn add(c: C, n: u64) {
    COUNTED[c as usize].fetch_add(n, Relaxed);
}

/// For the frame lines: what was counted per frame (none if nothing was
/// counted and no range is held).
pub(crate) fn line(frames: f64) -> Option<String> {
    let mut c = [0u64; COUNTS];
    for (i, n) in c.iter_mut().enumerate() {
        *n = if since_start(i) { COUNTED[i].load(Relaxed) } else { COUNTED[i].swap(0, Relaxed) };
    }
    let held = if ANY.load(Relaxed) { RANGES.read().unwrap_or_else(|e| e.into_inner()).len() } else { 0 };
    text(&c, frames, crate::perf::TILE_LISTS.now_text(), held)
}

fn text(c: &[u64; COUNTS], frames: f64, mode: &str, held: usize) -> Option<String> {
    if c.iter().all(|&n| n == 0) {
        return None;
    }
    let f = frames.max(1e-9);
    let per = |i: C| c[i as usize] as f64 / f;
    Some(format!(
        "GPU tile lists (VICTORY_TILE_LISTS={mode}, SHADOW-TILES-1), per frame: {:.2} runs of the alpha cascade pass f133e35e and {:.1} of the other shadow tile passes; title bytes over tile data: {:.2} refreshes ({:.2} of them copied, {:.0} bytes in the ranges asked; {:.2} left out); {:.2} put in under flights' writes, {:.2} left out; {:.1} waits before the chains' passes; {} ranges held ({} taken, {} let go with their memory since the start)",
        per(C::AlphaRuns),
        per(C::TileRuns),
        per(C::Asks),
        per(C::Copied),
        per(C::Bytes),
        per(C::Kept),
        per(C::Under),
        per(C::UnderKept),
        per(C::Fences),
        held,
        c[C::Ranges as usize],
        c[C::LetGo as usize],
    ))
}

/// The cascade shadow tile passes (`CS_ShadowRenderTiled*`) but f133e35e,
/// for [`C::TileRuns`]: the 21 hashes of the cascade list's other records.
pub(crate) const TILE_PASSES: &[&str] = &[
    "a1b20bc47e3c9597",
    "17829ac71aab4e8d",
    "e8c962358d862e3f",
    "afeea48bbb9913ad",
    "191ecaed66eea3b1",
    "65de113e23fa4fdd",
    "be6ce5d849d51127",
    "804b342cb4b9d1e9",
    "ab5455fc6abb804f",
    "922e1d0ee1e19a85",
    "31d703207b51549a",
    "240cb516c1af0bc3",
    "1d44a723bdebbf27",
    "ce79e9eba7ae0348",
    "466ec41d3f9d24c0",
    "20b78ee12ecdb57d",
    "56f3bf2d9388e5a7",
    "d7db57731ada919b",
    "fa0bd10a35bfef3c",
    "b4b0427232707598",
    "abd7a22106898c66",
];

/// Whether `hash` is a pass of the chains (a cascade tile pass, f133e35e
/// included); the ray tiles' passes are told by their records lying in
/// tile data ([`args_owned`]).
pub(crate) fn is_tile_pass(hash: &str) -> bool {
    hash == crate::pipeline::CASCADE_ALPHA || TILE_PASSES.contains(&hash)
}

/// Whether indirect records at `[at, at + len)` lie in tile data.
pub(crate) fn args_owned(at: u64, len: u64) -> bool {
    !owned_in(at as usize, (at + len.max(1)) as usize).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_join_and_stay_few() {
        let mut r = Vec::new();
        assert!(insert(&mut r, (100, 200), 4));
        assert!(insert(&mut r, (150, 160), 4), "inside one held");
        assert_eq!(r, [(100, 200)]);
        assert!(insert(&mut r, (200, 300), 4), "touching: joined");
        assert_eq!(r, [(100, 300)]);
        assert!(insert(&mut r, (10, 20), 4));
        assert!(insert(&mut r, (500, 600), 4));
        assert!(insert(&mut r, (700, 800), 4));
        assert_eq!(r.len(), 4);
        assert!(!insert(&mut r, (900, 950), 4), "full");
        assert!(insert(&mut r, (590, 710), 4), "joins two, no new one");
        assert_eq!(r, [(10, 20), (100, 300), (500, 800)]);
    }

    #[test]
    fn owned_parts_are_cut_and_taken_out_of_busy() {
        let r = [(100, 200), (300, 400)];
        assert_eq!(cut(&r, 150, 350), [(150, 200), (300, 350)]);
        assert!(cut(&r, 200, 300).is_empty());
        assert_eq!(without(vec![(0, 500)], &[(100, 200), (300, 400)]), [(0, 100), (200, 300), (400, 500)]);
        assert_eq!(without(vec![(120, 180)], &[(100, 200)]), []);
        assert_eq!(without(vec![(0, 50), (90, 110)], &[(100, 200)]), [(0, 50), (90, 100)]);
        assert_eq!(without(vec![(0, 50)], &[]), [(0, 50)]);
    }

    #[test]
    fn the_cascade_chain_is_known() {
        assert!(is_maker("9991e29feaa26e3e") && is_maker("1b665832ef2a0ca6") && is_maker("6a00f3f2f3518924"));
        assert!(!is_maker("f133e35efed2a48a"), "the alpha pass reads the lists, it does not make them");
        assert!(is_tile_pass("f133e35efed2a48a") && is_tile_pass("abd7a22106898c66"));
        assert_eq!(TILE_PASSES.len(), 21);
        assert!(!is_tile_pass("9991e29feaa26e3e"));
    }

    #[test]
    fn the_line_says_what_was_counted() {
        let mut c = [0u64; COUNTS];
        assert!(text(&c, 10.0, "off", 0).is_none());
        c[C::AlphaRuns as usize] = 10;
        c[C::Asks as usize] = 40;
        c[C::Copied as usize] = 5;
        c[C::Bytes as usize] = 1200;
        c[C::Ranges as usize] = 4;
        c[C::LetGo as usize] = 1;
        let t = text(&c, 10.0, "keep", 3).unwrap();
        assert!(t.contains("VICTORY_TILE_LISTS=keep"), "{t}");
        assert!(t.contains("1.00 runs of the alpha cascade pass"), "{t}");
        assert!(t.contains("4.00 refreshes (0.50 of them copied, 120 bytes"), "{t}");
        assert!(t.contains("3 ranges held (4 taken, 1 let go with their memory"), "{t}");
        assert!(since_start(C::Ranges as usize) && since_start(C::LetGo as usize) && !since_start(C::Asks as usize));
    }

    #[test]
    fn overlapping_ranges_are_dropped_whole() {
        let mut r = vec![(100, 200), (300, 400), (500, 600)];
        assert_eq!(drop_overlapping(&mut r, 200, 300), 0, "touching both ends: no overlap");
        assert_eq!(drop_overlapping(&mut r, 350, 351), 1, "a byte inside lets the whole range go");
        assert_eq!(r, [(100, 200), (500, 600)]);
        assert_eq!(drop_overlapping(&mut r, 0, 1000), 2);
        assert!(r.is_empty());
    }

    /// Nit 1 of TILE-LISTS-REVIEW: a kept range goes when the title frees,
    /// unmaps, remaps or reserves its memory anew (the hooks in
    /// `crate::watch`), and the makers' next bind takes it again. Addresses
    /// of their own (no other test notes ranges up here), at console
    /// addresses no allocation of the test process is at.
    #[test]
    fn kept_ranges_go_with_their_memory() {
        const BASE: usize = 0x7f3_0000_0000;
        let held = |at: usize, len: usize| !owned_in(at, at + len).is_empty();
        assert!(note_range(BASE as u64, 800));
        assert!(note_range((BASE + 0x1_0000) as u64, 64));
        assert!(held(BASE, 800) && held(BASE + 0x1_0000, 64));
        assert_eq!(let_go(BASE + 0x2_0000, BASE + 0x3_0000), 0, "other memory: nothing goes");
        assert_eq!(let_go(BASE + 0x100, BASE + 0x200), 1, "part of a range freed: all of it goes");
        assert!(!held(BASE, 800) && held(BASE + 0x1_0000, 64));
        assert!(note_range(BASE as u64, 800), "bound again: taken again");
        assert!(held(BASE, 800));

        // Through the runtime's hooks, as the title's calls reach them.
        crate::title_memory_unmapping(BASE, 0x1000);
        assert!(!held(BASE, 800), "unmapped");
        assert!(note_range(BASE as u64, 800));
        crate::title_memory_freed(BASE, 0x1000);
        assert!(!held(BASE, 800), "freed");
        assert!(note_range(BASE as u64, 800));
        crate::title_memory_allocated(BASE, 0x1000);
        assert!(!held(BASE, 800), "reserved anew");
        assert!(note_range(BASE as u64, 800));
        crate::title_memory_freed(BASE, 0);
        assert!(!held(BASE, 800), "freed whole (no length)");
        assert!(held(BASE + 0x1_0000, 64), "the other range's memory was not touched");
        crate::title_memory_unmapping(BASE + 0x1_0000, 0x1000);
        assert!(!held(BASE + 0x1_0000, 64));
    }

    #[test]
    fn the_switch_is_live_and_off_first() {
        let sw = &crate::perf::TILE_LISTS;
        assert_eq!(sw.choices[0], "off");
        let was = sw.now_text();
        sw.set("keep").unwrap();
        assert!(keeps() && !fences());
        sw.set("fence").unwrap();
        assert!(!keeps() && fences());
        sw.set("both").unwrap();
        assert!(keeps() && fences());
        sw.set("off").unwrap();
        assert!(!keeps() && !fences());
        assert!(sw.set("maybe").is_err());
        sw.set(was).unwrap();
    }
}
