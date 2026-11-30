//! The journal of [`crate::watch`] as a table of atomics: for each 64 KiB
//! page, the number of the last asking that noted it written, of the last
//! that noted it written whole, and of the last that noted each of its
//! sixteen 4 KiB parts. Noted and read without the journal's lock
//! (`VICTORY_WRITTEN_EPOCHS=1`, live switch `written_epochs`; default 0: the
//! map behind the lock, as before).
//!
//! After trustno1-coder/VIctory-NVIDIA #3756 (ScymicX, 88a0f30d), which
//! serves the journal's notes and answers from the radix table of #1094
//! instead of the map under the journal's lock. Kept from it: the three
//! levels (32,768 x 64 x 1,024 pages: 128 TiB), a bit per page for "noted",
//! scans by those bits, numbers kept as the largest noted.
//!
//! Changed, so that no note is lost:
//!
//! * A note and the number of an answer are ordered by a count of notes
//!   under way, one per leaf (64 MiB). A writer counts itself in on every
//!   leaf it notes into before it takes its number, and out after its last
//!   store; an answer takes its number first and then waits, leaf by leaf,
//!   for none to be under way before it reads. So every note under a lower
//!   number is in what it reads. (Upstream an answer took its number after
//!   its scan, and a writer stored after taking its number: a note under a
//!   number below the answer's could be missing from it, and the copy then
//!   holds the page as taken after a write it never copied.)
//! * The parts are atomics too: a part's number is the larger of its own
//!   and the page's whole-page number. Upstream kept them in the locked
//!   map, and a whole-page note fixed them up after its number was in the
//!   table, between which a refresh could be told that no part was written.
//!
//! What the title or the card sees does not change: the answers are those
//! of the map (the tests in `crate::watch` compare them), only the lock is
//! gone. A leaf, a part block and the levels above are never freed (as
//! upstream); a static table lives as long as the process.

use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering};

/// The parts of a page.
pub(crate) const PARTS: usize = 16;
/// All of them.
pub(crate) const WHOLE: u16 = u16::MAX;

const L0_LEN: usize = 1 << 15;
const L1_LEN: usize = 1 << 6;
/// The pages of a leaf: 64 MiB.
pub(crate) const LEAF: usize = 1 << 10;
const L1_SHIFT: usize = 10;
const L0_SHIFT: usize = 16;
/// Pages past this are not kept (128 TiB, what a process has).
pub(crate) const MAX_PAGES: usize = L0_LEN * L1_LEN * LEAF;
const WORDS: usize = LEAF / 64;

/// The numbers of 1,024 pages.
pub(crate) struct Leaf {
    /// Notes under way into this leaf ([`Noting`]).
    writers: AtomicU32,
    /// A bit per page noted at least once.
    present: [AtomicU64; WORDS],
    /// The last note of the page, whole or of parts.
    any: [AtomicU64; LEAF],
    /// The last note of the whole page.
    whole: [AtomicU64; LEAF],
    /// The last note of each part, for pages noted by parts at least once.
    parts: [AtomicPtr<PartNumbers>; LEAF],
}

type PartNumbers = [AtomicU64; PARTS];
type Mid = [AtomicPtr<Leaf>; L1_LEN];

/// The table: 32,768 pointers to 64 pointers to leaves.
pub(crate) struct Table {
    mids: [AtomicPtr<Mid>; L0_LEN],
}

/// A zeroed `T` on the heap, never moved.
fn made<T>() -> *mut T {
    let layout = std::alloc::Layout::new::<T>();
    // SAFETY: `T` (`Mid`, `Leaf`, `PartNumbers`) is made of atomics and atomic
    // pointers only, for which all zero bits are valid; none is zero-sized.
    let raw = unsafe { std::alloc::alloc_zeroed(layout) };
    if raw.is_null() {
        std::alloc::handle_alloc_error(layout);
    }
    raw.cast()
}

/// What is at `slot`, made (zeroed) and put there first if nothing is.
fn there_or_made<T>(slot: &AtomicPtr<T>) -> &T {
    let at = slot.load(Ordering::Acquire);
    if !at.is_null() {
        // SAFETY: what is put in a slot stays until the table is dropped.
        return unsafe { &*at };
    }
    let fresh = made::<T>();
    // Sequentially consistent: a change of mode (`crate::watch`) looks for
    // the leaves after it said so, and a writer for the mode after it put
    // its leaf in (one of the two sees the other).
    match slot.compare_exchange(std::ptr::null_mut(), fresh, Ordering::SeqCst, Ordering::Acquire) {
        // SAFETY: made just now, and now in the slot.
        Ok(_) => unsafe { &*fresh },
        Err(there) => {
            // SAFETY: made just now with this layout, never shared.
            unsafe { std::alloc::dealloc(fresh.cast(), std::alloc::Layout::new::<T>()) };
            // SAFETY: as above, another thread's.
            unsafe { &*there }
        }
    }
}

/// The bits of a word of 64 pages from `base` for pages in `[from, to)`.
fn in_word(base: usize, from: usize, to: usize) -> u64 {
    let lo = from.saturating_sub(base).min(64);
    let hi = to.saturating_sub(base).min(64);
    if lo >= hi {
        return 0;
    }
    let upto = if hi == 64 { u64::MAX } else { (1u64 << hi) - 1 };
    upto & !((1u64 << lo) - 1)
}

/// How a reader treats notes under way into a leaf it reads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Under {
    /// Waits until there are none (what it reads then holds every note made
    /// under a number taken before it began).
    Wait,
    /// Gives up: the answer is unknown.
    GiveUp,
}

/// Notes under way into some leaves ([`Table::noting`]): counted out when
/// dropped.
pub(crate) struct Noting<'a> {
    /// The leaves (by page number >> 10) counted in, in order.
    leaves: Vec<(usize, &'a Leaf)>,
}

impl Drop for Noting<'_> {
    fn drop(&mut self) {
        for (_, leaf) in &self.leaves {
            // Release: a reader that sees the count go to none sees the notes.
            leaf.writers.fetch_sub(1, Ordering::Release);
        }
    }
}

impl Noting<'_> {
    /// Whether another writer than this one is under way into the leaf of
    /// `page` (asked after this one's number was taken: one with a lower
    /// number may not have noted yet). `true` for a leaf not counted in.
    pub(crate) fn others_under_way(&self, page: usize) -> bool {
        let id = page >> L1_SHIFT;
        match self.leaves.binary_search_by_key(&id, |l| l.0) {
            Ok(at) => self.leaves[at].1.writers.load(Ordering::Acquire) > 1,
            Err(_) => true,
        }
    }
}

impl Leaf {
    /// Notes page `i` of the leaf written by asking `now`: the parts in
    /// `parts` (a bit each; [`WHOLE`]: the whole page). The page's last note
    /// before (0: none).
    fn note(&self, i: usize, parts: u16, now: u64) -> u64 {
        use Ordering::Relaxed;
        if parts == WHOLE {
            self.whole[i].fetch_max(now, Relaxed);
        } else {
            let numbers = there_or_made(&self.parts[i]);
            for (k, at) in numbers.iter().enumerate() {
                if parts >> k & 1 != 0 {
                    at.fetch_max(now, Relaxed);
                }
            }
        }
        // Last: what reads this number finds the parts in.
        let before = self.any[i].fetch_max(now, Ordering::Release);
        let bit = 1u64 << (i % 64);
        if before == 0 && self.present[i / 64].load(Relaxed) & bit == 0 {
            self.present[i / 64].fetch_or(bit, Ordering::Release);
        }
        before
    }

    /// Of page `i`, the parts written by an asking after `taken` ([`WHOLE`]
    /// for a page never noted by parts, as the map said).
    fn parts_since(&self, i: usize, taken: u64) -> u16 {
        // SAFETY: null, or numbers that stay until the table is dropped.
        let Some(numbers) = (unsafe { self.parts[i].load(Ordering::Acquire).as_ref() }) else {
            return WHOLE;
        };
        let whole = self.whole[i].load(Ordering::Acquire);
        numbers.iter().enumerate().filter(|(_, at)| at.load(Ordering::Acquire).max(whole) > taken).fold(0, |m, (k, _)| m | 1 << k)
    }

    /// Waits for, or gives up on, notes under way.
    fn settled(&self, under: Under, waits: &mut Waits) -> bool {
        if self.writers.load(Ordering::Acquire) == 0 {
            return true;
        }
        if under == Under::GiveUp {
            waits.gave_up += 1;
            return false;
        }
        let began = std::time::Instant::now();
        let mut spins = 0u32;
        while self.writers.load(Ordering::Acquire) != 0 {
            spins += 1;
            if spins < 64 {
                std::hint::spin_loop();
            } else if spins < 256 {
                std::thread::yield_now();
            } else {
                std::thread::sleep(std::time::Duration::from_micros(20));
            }
        }
        waits.waited += 1;
        waits.ns += began.elapsed().as_nanos() as u64;
        #[cfg(test)]
        WAITED_IN_TESTS.fetch_add(1, Ordering::Relaxed);
        true
    }
}

/// Leaves readers waited for, since the process began (tests: that the
/// randomized ones met notes under way).
#[cfg(test)]
pub(crate) static WAITED_IN_TESTS: AtomicU64 = AtomicU64::new(0);

/// What a read waited for.
#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct Waits {
    /// Leaves waited for.
    pub waited: u64,
    /// Nanoseconds of it.
    pub ns: u64,
    /// Leaves given up on.
    pub gave_up: u64,
}

impl Default for Table {
    fn default() -> Self {
        Self::new()
    }
}

impl Table {
    pub(crate) const fn new() -> Self {
        Self { mids: [const { AtomicPtr::new(std::ptr::null_mut()) }; L0_LEN] }
    }

    /// The leaf of `page`, if one was made.
    fn leaf(&self, page: usize) -> Option<&Leaf> {
        let mid = self.mids.get(page >> L0_SHIFT)?.load(Ordering::Acquire);
        // SAFETY: null, or a level that stays until the table is dropped.
        let mid = unsafe { mid.as_ref() }?;
        // SAFETY: as above.
        unsafe { mid[(page >> L1_SHIFT) & (L1_LEN - 1)].load(Ordering::Acquire).as_ref() }
    }

    /// The leaf of `page`, made if none was.
    fn leaf_made(&self, page: usize) -> Option<&Leaf> {
        let mid = there_or_made(self.mids.get(page >> L0_SHIFT)?);
        Some(there_or_made(&mid[(page >> L1_SHIFT) & (L1_LEN - 1)]))
    }

    /// Counts a writer in on every leaf of `pages` (each once), before it
    /// takes its number. Pages past [`MAX_PAGES`] are not kept.
    pub(crate) fn noting(&self, pages: impl Iterator<Item = usize>) -> Noting<'_> {
        let mut ids: Vec<usize> = Vec::new();
        for page in pages {
            if page >= MAX_PAGES {
                continue;
            }
            let id = page >> L1_SHIFT;
            if ids.last() != Some(&id) {
                ids.push(id);
            }
        }
        ids.sort_unstable();
        ids.dedup();
        let mut leaves = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(leaf) = self.leaf_made(id << L1_SHIFT) {
                // Before the number: a reader that took a higher one finds
                // the count (or what was noted, once it is down again).
                leaf.writers.fetch_add(1, Ordering::SeqCst);
                leaves.push((id, leaf));
            }
        }
        Noting { leaves }
    }

    /// Notes `page` written by asking `now` (the parts in `parts`), within
    /// a [`Noting`] of it. The page's last note before (0: none).
    pub(crate) fn note(&self, page: usize, parts: u16, now: u64) -> u64 {
        match self.leaf_made(page).filter(|_| page < MAX_PAGES) {
            Some(leaf) => leaf.note(page & (LEAF - 1), parts, now),
            None => 0,
        }
    }

    /// Of `page`, the parts written by an asking after `taken`.
    pub(crate) fn parts_since(&self, page: usize, taken: u64) -> u16 {
        match self.leaf(page) {
            Some(leaf) => leaf.parts_since(page & (LEAF - 1), taken),
            None => WHOLE,
        }
    }

    /// The last note of `page` (0: none).
    #[cfg(test)]
    pub(crate) fn last(&self, page: usize) -> u64 {
        self.leaf(page).map_or(0, |leaf| leaf.any[page & (LEAF - 1)].load(Ordering::Acquire))
    }

    /// Calls `visit(page, last note)` for each noted page of `[first,
    /// last)` in order, until it says `false`. Each leaf is read once its
    /// notes under way are done (`under`), or the answer is `None`.
    /// `Some(false)`: `visit` stopped it.
    pub(crate) fn scan(&self, first: usize, last: usize, under: Under, waits: &mut Waits, mut visit: impl FnMut(usize, u64) -> bool) -> Option<bool> {
        let last = last.min(MAX_PAGES);
        let mut page = first;
        while page < last {
            let leaf_base = page >> L1_SHIFT << L1_SHIFT;
            let leaf_end = (leaf_base + LEAF).min(last);
            let Some(leaf) = self.leaf(page) else {
                // (A leaf made after this look holds only notes made under
                // numbers taken after it was made: see `crate::watch`.)
                page = leaf_end;
                continue;
            };
            if !leaf.settled(under, waits) {
                return None;
            }
            let (from, to) = (page - leaf_base, leaf_end - leaf_base);
            for w in from / 64..to.div_ceil(64) {
                let mut bits = leaf.present[w].load(Ordering::Acquire) & in_word(w * 64, from, to);
                while bits != 0 {
                    let i = w * 64 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    let at = leaf.any[i].load(Ordering::Acquire);
                    if at != 0 && !visit(leaf_base + i, at) {
                        return Some(false);
                    }
                }
            }
            page = leaf_end;
        }
        Some(true)
    }

    /// The noted pages of `[first, last)` and their last notes, in order,
    /// once the notes under way into their leaves are done.
    pub(crate) fn list(&self, first: usize, last: usize, waits: &mut Waits) -> Vec<(usize, u64)> {
        let mut out = Vec::new();
        self.scan(first, last, Under::Wait, waits, |page, at| {
            out.push((page, at));
            true
        });
        out
    }

    /// Every leaf made, by its first page (sequentially consistent loads:
    /// see [`there_or_made`]).
    fn leaves(&self) -> impl Iterator<Item = (usize, &Leaf)> {
        self.mids.iter().enumerate().flat_map(|(l0, mid)| {
            // SAFETY: null, or a level that stays until the table is dropped.
            let mid = unsafe { mid.load(Ordering::SeqCst).as_ref() };
            mid.into_iter().flat_map(move |mid| {
                mid.iter().enumerate().filter_map(move |(l1, leaf)| {
                    // SAFETY: as above.
                    unsafe { leaf.load(Ordering::SeqCst).as_ref() }.map(|leaf| ((l0 << L0_SHIFT) | (l1 << L1_SHIFT), leaf))
                })
            })
        })
    }

    /// Waits until no note is under way into any leaf (a change of mode,
    /// after it said so: a writer that counted itself in before that sees
    /// it, or is waited for here).
    pub(crate) fn settle_all(&self) {
        let mut waits = Waits::default();
        for (_, leaf) in self.leaves() {
            while leaf.writers.load(Ordering::SeqCst) != 0 {
                leaf.settled(Under::Wait, &mut waits);
            }
        }
    }

    /// Every noted page: its last note, its last whole-page note, and its
    /// parts' own last notes if it was ever noted by parts.
    pub(crate) fn for_each_noted(&self, mut f: impl FnMut(usize, u64, u64, Option<[u64; PARTS]>)) {
        for (base, leaf) in self.leaves() {
            for w in 0..WORDS {
                let mut bits = leaf.present[w].load(Ordering::Acquire);
                while bits != 0 {
                    let i = w * 64 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    // SAFETY: null, or numbers that stay until the table is dropped.
                    let parts = unsafe { leaf.parts[i].load(Ordering::Acquire).as_ref() }.map(|n| n.each_ref().map(|a| a.load(Ordering::Acquire)));
                    f(base + i, leaf.any[i].load(Ordering::Acquire), leaf.whole[i].load(Ordering::Acquire), parts);
                }
            }
        }
    }

    /// Puts a page's notes in as the map kept them (a change of mode): its
    /// last note, and either its parts (the map's numbers for each) or, for
    /// a page the map held whole, the last note as the whole page's. Kept as
    /// the larger of what is there and this.
    pub(crate) fn put(&self, page: usize, last: u64, parts: Option<&[u64; PARTS]>) {
        let Some(leaf) = self.leaf_made(page).filter(|_| page < MAX_PAGES && last != 0) else {
            return;
        };
        let i = page & (LEAF - 1);
        match parts {
            Some(parts) => {
                let numbers = there_or_made(&leaf.parts[i]);
                for (at, &n) in numbers.iter().zip(parts) {
                    at.fetch_max(n, Ordering::Relaxed);
                }
            }
            None => {
                leaf.whole[i].fetch_max(last, Ordering::Relaxed);
            }
        }
        leaf.any[i].fetch_max(last, Ordering::Release);
        leaf.present[i / 64].fetch_or(1 << (i % 64), Ordering::Release);
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        for slot in &self.mids {
            let mid = slot.load(Ordering::Acquire);
            if mid.is_null() {
                continue;
            }
            // SAFETY: the table is going: nothing else holds its levels.
            for leaf in unsafe { &*mid } {
                let leaf = leaf.load(Ordering::Acquire);
                if leaf.is_null() {
                    continue;
                }
                // SAFETY: as above.
                for parts in unsafe { &(*leaf).parts } {
                    let parts = parts.load(Ordering::Acquire);
                    if !parts.is_null() {
                        // SAFETY: made by `made` with this layout.
                        unsafe { std::alloc::dealloc(parts.cast(), std::alloc::Layout::new::<PartNumbers>()) };
                    }
                }
                // SAFETY: as above.
                unsafe { std::alloc::dealloc(leaf.cast(), std::alloc::Layout::new::<Leaf>()) };
            }
            // SAFETY: as above.
            unsafe { std::alloc::dealloc(mid.cast(), std::alloc::Layout::new::<Mid>()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> Box<Table> {
        Box::new(Table::new())
    }

    /// The steps of `crate::watch`'s test of the map's parts
    /// (`the_parts_of_a_page_written_since_it_was_taken`), with the same
    /// answers; then notes made out of their numbers' order, which writers
    /// without the lock make.
    #[test]
    fn a_page_s_parts_as_the_map_kept_them() {
        let t = table();
        assert_eq!(t.parts_since(7, 0), WHOLE);
        assert_eq!(t.note(7, WHOLE, 3), 0);
        assert_eq!(t.note(7, 0b10_0001, 4), 3);
        assert_eq!(t.note(7, 0b10_0000, 6), 4);
        assert_eq!(t.parts_since(7, 2), WHOLE);
        assert_eq!(t.parts_since(7, 3), 0b10_0001);
        assert_eq!(t.parts_since(7, 4), 0b10_0000);
        assert_eq!(t.parts_since(7, 5), 0b10_0000);
        assert_eq!(t.parts_since(7, 6), 0);
        assert_eq!(t.note(7, WHOLE, 8), 6);
        assert_eq!(t.parts_since(7, 7), WHOLE);
        assert_eq!(t.note(9, 0b100, 9), 0);
        assert_eq!(t.parts_since(9, 5), 0b100);
        // A note under a lower number after a higher one: the larger stays,
        // for the page and for each part.
        assert_eq!(t.note(9, 0b1000, 7), 9);
        assert_eq!(t.last(9), 9);
        assert_eq!(t.parts_since(9, 6), 0b1100);
        assert_eq!(t.parts_since(9, 7), 0b100);
        // And the whole page under 8, below the page's 9: every part is
        // written after 7 all the same.
        assert_eq!(t.note(9, WHOLE, 8), 9);
        assert_eq!(t.parts_since(9, 7), WHOLE);
        assert_eq!(t.parts_since(9, 8), 0b100);
    }

    #[test]
    fn a_scan_finds_the_noted_pages_in_order_across_leaves() {
        let t = table();
        let high = (1 << L0_SHIFT) + LEAF + 5;
        for (page, at) in [(10, 5), (LEAF - 1, 6), (LEAF, 7), (high, 9)] {
            t.note(page, WHOLE, at);
        }
        let mut w = Waits::default();
        assert_eq!(t.list(0, 11, &mut w), [(10, 5)]);
        assert_eq!(t.list(10, LEAF + 1, &mut w), [(10, 5), (LEAF - 1, 6), (LEAF, 7)]);
        assert_eq!(t.list(11, high + 1, &mut w), [(LEAF - 1, 6), (LEAF, 7), (high, 9)]);
        assert_eq!(t.list(11, LEAF - 1, &mut w), []);
        assert_eq!(t.list(high + 1, high + 3 * LEAF, &mut w), []);
        let mut seen = 0;
        let stopped = t.scan(0, high + 1, Under::Wait, &mut w, |_, at| {
            seen += 1;
            at < 6
        });
        assert_eq!((stopped, seen), (Some(false), 2));
        // Past the table: nothing kept, nothing found.
        assert_eq!(t.note(MAX_PAGES, WHOLE, 3), 0);
        assert_eq!(t.list(MAX_PAGES - 1, MAX_PAGES + 5, &mut w), []);
        assert_eq!(w.waited + w.gave_up, 0);
    }

    #[test]
    fn a_reader_waits_for_a_note_under_way_or_gives_up() {
        let t = table();
        let page = 3 * LEAF + 2;
        let noting = t.noting([page].into_iter());
        let mut w = Waits::default();
        assert_eq!(t.scan(page, page + 1, Under::GiveUp, &mut w, |_, _| true), None);
        assert_eq!(w.gave_up, 1);
        // Another leaf is not held up.
        assert_eq!(t.scan(page + LEAF, page + LEAF + 1, Under::GiveUp, &mut w, |_, _| true), Some(true));
        let (ready, go) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            let reader = s.spawn(|| {
                let mut w = Waits::default();
                ready.send(()).unwrap();
                t.list(page, page + 1, &mut w)
            });
            go.recv().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
            t.note(page, WHOLE, 11);
            drop(noting);
            assert_eq!(reader.join().unwrap(), [(page, 11)], "the reader read before the note was in");
        });
        // Writers on the same leaf see each other; a leaf not counted in is
        // taken as busy.
        let a = t.noting([page, page + LEAF].into_iter());
        assert!(!a.others_under_way(page));
        let b = t.noting([page + 1].into_iter());
        assert!(a.others_under_way(page));
        assert!(!a.others_under_way(page + LEAF));
        assert!(a.others_under_way(page + 7 * LEAF));
        drop(b);
        assert!(!a.others_under_way(page));
        drop(a);
        t.settle_all();
    }

    #[test]
    fn notes_put_from_the_map_answer_as_the_map() {
        let t = table();
        // Held whole at 9 by the map; page 6 by parts: part 2 at 8, the rest 3.
        t.put(5, 9, None);
        let mut parts = [3u64; PARTS];
        parts[2] = 8;
        t.put(6, 8, Some(&parts));
        assert_eq!(t.parts_since(5, 8), WHOLE);
        assert_eq!(t.parts_since(6, 3), 0b100);
        assert_eq!(t.parts_since(6, 2), WHOLE);
        let mut seen = Vec::new();
        t.for_each_noted(|page, last, whole, parts| seen.push((page, last, whole, parts)));
        assert_eq!(seen, [(5, 9, 9, None), (6, 8, 0, Some(parts))]);
        // What is there stays where it is larger.
        t.put(5, 4, None);
        assert_eq!(t.last(5), 9);
    }
}
