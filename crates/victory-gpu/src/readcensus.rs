//! `VICTORY_READ_CENSUS` (diagnostic, off by default): a live census of the
//! title memory our own code reads on the CPU, the evidence
//! `VICTORY_HOME_REBAR` (`crate::home`) and `VICTORY_WC_BAR=3`'s size arm
//! need before they place a portion in card memory the CPU maps.
//!
//! The learned file (`VICTORY_UNIFIED_READ_BLOCKS`) is a reader probe's
//! snapshot of one run. It says nothing of our own code paths that read title
//! memory ([`crate::host::read_into`], [`crate::host::copy_mapped`], the
//! texture refresh that reads a texture in place), and nothing of a site a
//! later run reserves. This module records every such read as it happens:
//!
//! - [`record`] marks the 4 KiB pages of a title range our code read, with
//!   the kind of reader ([`Kind`]) that read it;
//! - [`cover`] names a title reservation the census watches from its
//!   creation ([`crate::memclass`] calls it for every fresh reservation while
//!   the census is on);
//! - [`asked`] answers for a portion: `Read` (one of our readers touched a
//!   page of it; a read wins over coverage), `Clear` (the whole portion is
//!   watched and no page of it was read), or `Blind` (not all of it is
//!   watched). [`crate::memclass::read_census`] combines it with the learned
//!   file: a live read overrides a learned clean, and a portion the live
//!   census does not watch is blind, fail closed.
//!
//! # Reader kinds (R0, `VICTORY_READER_CLASS`)
//!
//! A **producer** read builds a copy and never consumes it: the refresh
//! that copies title memory into a copy, a send, a compare, a landing and a
//! copy run ([`Kind`]). A **consumer** read is every other one: the
//! translation reading descriptors, constants, lists and textures, and the
//! probes. Untagged call sites are consumers (fail closed).
//!
//! With `VICTORY_READER_CLASS=1` the frame line prints, per kind, the reads,
//! bytes and 4 KiB pages a frame, and a copy the size arm turns down for a
//! read says its range and the kinds found there.
//!
//! # The production exemption (R1, `VICTORY_CENSUS_PRODUCER_EXEMPT`)
//!
//! A producer read is the copy's own production: title memory is its truth,
//! and there is no other side to read. With the switch on, a producer-only
//! page is not `Read` for the placement gate
//! ([`census_read_consumers`], [`asked_consumers`]); a consumer read still
//! is. Off, the gate reads every kind as before.
//!
//! Off, [`record`], [`cover`] and [`uncover`] return before any lock is taken
//! and [`asked`] is `None`: the old path, byte for byte. On, a read costs one
//! look in the watched ranges (a read outside them, of our own memory, marks
//! nothing); the write lock is taken only when a page of the range is new, so
//! a page already marked costs no allocation. The census is diagnostic: the
//! look and the counters are not free, and the frame line says so.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{OnceLock, RwLock};

use crate::memclass::Census;

victory_core::launch_var!("VICTORY_READ_CENSUS", "0", "A live census of the title memory our own code reads, for the home placement (diag; unset/0 off)");
victory_core::launch_var!("VICTORY_READER_CLASS", "0", "Count our title memory reads by kind (refresh/send/compare/land/copy-run/consumer) on the read census's frame line, and say a turned-down copy's range and readers (diag; needs VICTORY_READ_CENSUS=1; unset/0 off)");
victory_core::launch_var!("VICTORY_CENSUS_PRODUCER_EXEMPT", "0", "A producer read (refresh/send/compare/land/copy-run) does not mark a portion read for the placement gate; consumer reads still do (fail closed; unset/0 off)");
victory_core::launch_var!("VICTORY_CENSUS_PIECE_GATE", "0", "The placement gate asks per memory piece: a GPU read-only piece needs no read check (MEM-A29/LD-A12), a write-combined piece must be clear (unset/0 off)");

/// The census's unit: a 4 KiB page of title memory (the grain of a portion
/// and of the placement's question).
const PAGE: u64 = 4096;

/// Who read title memory, for the production exemption and the per-kind
/// count. `Other` is the consumer kind: every site not tagged a producer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Kind {
    Refresh = 0,
    Send = 1,
    Compare = 2,
    Land = 3,
    CopyRun = 4,
    Other = 5,
}

impl Kind {
    pub(crate) const COUNT: usize = 6;
    pub(crate) const NAMES: [&'static str; Kind::COUNT] = ["refresh", "send", "compare", "land", "copy-run", "consumer"];

    /// The page bit of this kind.
    const fn bit(self) -> u8 {
        1 << (self as u8)
    }

    /// Whether a read of this kind builds a copy and never consumes it.
    const fn producer(self) -> bool {
        !matches!(self, Kind::Other)
    }
}

/// Every producer kind's bits (the test's), and the consumer kind's.
#[cfg(test)]
const PRODUCERS: u8 = 0b01_1111;
const CONSUMER: u8 = 1 << 5;

static ON: OnceLock<bool> = OnceLock::new();

/// Whether the census is on (read once at launch, not a live switch).
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_ON.with(|on| on.get()) {
        return on;
    }
    *ON.get_or_init(|| env_one("VICTORY_READ_CENSUS"))
}

/// Whether the per-kind count is on (`VICTORY_READER_CLASS`).
pub(crate) fn class_on() -> bool {
    #[cfg(test)]
    if let Some(on) = test_switch(0) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| env_one("VICTORY_READER_CLASS"))
}

/// Whether a producer read is exempt from the placement gate
/// (`VICTORY_CENSUS_PRODUCER_EXEMPT`).
pub(crate) fn producer_exempt() -> bool {
    #[cfg(test)]
    if let Some(on) = test_switch(1) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| env_one("VICTORY_CENSUS_PRODUCER_EXEMPT"))
}

/// Whether the gate asks per memory piece (`VICTORY_CENSUS_PIECE_GATE`).
pub(crate) fn piece_gate() -> bool {
    #[cfg(test)]
    if let Some(on) = test_switch(2) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| env_one("VICTORY_CENSUS_PIECE_GATE"))
}

/// Whether reads are tagged with their kind: the per-kind count needs it, and
/// so does the exemption.
pub(crate) fn kinds_on() -> bool {
    class_on() || producer_exempt()
}

fn env_one(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| v == "1")
}

thread_local! {
    /// The kind of the read being made on this thread ([`with_kind`]).
    static KIND: Cell<u8> = const { Cell::new(Kind::Other.bit()) };
}

/// Sets this thread's reader kind for as long as the guard lives, and puts
/// the previous one back on drop. Nothing is set (and no thread-local is
/// touched) when [`kinds_on`] is false: the old path, byte for byte.
#[must_use = "the kind is set only while the guard lives"]
pub(crate) struct KindGuard {
    prev: u8,
    armed: bool,
}

impl Drop for KindGuard {
    fn drop(&mut self) {
        if self.armed {
            KIND.with(|kind| kind.set(self.prev));
        }
    }
}

/// Records the reads made on this thread from here on as `kind`; see
/// [`KindGuard`].
pub(crate) fn with_kind(kind: Kind) -> KindGuard {
    if !kinds_on() {
        return KindGuard { prev: 0, armed: false };
    }
    let prev = KIND.with(|cell| {
        let prev = cell.get();
        cell.set(kind.bit());
        prev
    });
    KindGuard { prev, armed: true }
}

/// This thread's reader kind, as a bit.
fn current() -> u8 {
    KIND.with(|kind| kind.get())
}

/// The 4 KiB pages of title memory our code read, each with the kinds that
/// read it (bits of [`Kind`]).
static READ: RwLock<BTreeMap<u64, u8>> = RwLock::new(BTreeMap::new());
/// The title ranges the census watches (`start -> end`): fresh reservations
/// made while it was on.
static COVER: RwLock<BTreeMap<u64, u64>> = RwLock::new(BTreeMap::new());

/// Reads recorded (one per read entry point call), by the frame line.
static READS: AtomicU64 = AtomicU64::new(0);
/// Bytes those reads asked for.
static BYTES: AtomicU64 = AtomicU64::new(0);
/// Pages marked read for the first time (a page is marked once).
static PAGES_READ: AtomicU64 = AtomicU64::new(0);
/// Portions asked of the census: `[0]` read, `[1]` clean, `[2]` blind.
static ASKED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Per kind (`VICTORY_READER_CLASS`): reads, bytes, and pages the kind first
/// marked.
static KIND_READS: [AtomicU64; Kind::COUNT] = [const { AtomicU64::new(0) }; Kind::COUNT];
static KIND_BYTES: [AtomicU64; Kind::COUNT] = [const { AtomicU64::new(0) }; Kind::COUNT];
static KIND_PAGES: [AtomicU64; Kind::COUNT] = [const { AtomicU64::new(0) }; Kind::COUNT];

/// Our code read the `len` bytes at `at` (a read entry point:
/// [`crate::host::read_into`], [`crate::host::copy_mapped`] of a title source,
/// the in-place texture refresh). Only the part that lies in a watched title
/// range is a title read and is marked; a read of our own memory (a
/// descriptor heap of ours, a staging buffer) marks nothing. Off, nothing
/// happens.
pub(crate) fn record(at: usize, len: usize) {
    if len == 0 || !on() {
        return;
    }
    let kind = current();
    let (a, b) = (at as u64, (at as u64).saturating_add(len as u64));
    let cover = COVER.read().unwrap_or_else(|e| e.into_inner());
    let (mut hit, mut bytes, mut from) = (false, 0u64, a);
    let mut pages = 0u64;
    while from < b {
        // The watched range that holds `from`, else the next one after it:
        // what lies in a gap between watched ranges is not watched.
        let held = cover.range(..=from).next_back().filter(|&(_, &end)| end > from).map(|(&start, &end)| (start, end));
        let (start, end) = match held {
            Some(range) => range,
            None => match cover.range(from..).next() {
                Some((&start, &end)) => (start, end),
                None => break,
            },
        };
        if start >= b {
            break;
        }
        let (low, high) = (start.max(from), end.min(b));
        if low < high {
            hit = true;
            bytes += high - low;
            pages += mark(low, high, kind);
        }
        from = high;
    }
    drop(cover);
    if hit {
        READS.fetch_add(1, Relaxed);
        BYTES.fetch_add(bytes, Relaxed);
        if class_on() {
            let k = kind_index(kind);
            KIND_READS[k].fetch_add(1, Relaxed);
            KIND_BYTES[k].fetch_add(bytes, Relaxed);
            KIND_PAGES[k].fetch_add(pages, Relaxed);
        }
    }
}

/// The index of a kind's bit in the per-kind counters (its one set bit).
fn kind_index(bit: u8) -> usize {
    bit.trailing_zeros() as usize
}

/// Marks the 4 KiB pages of `[a, b)` read by `kind`; returns how many pages
/// this kind marked for the first time. The common repeated read (a
/// descriptor page, a texture looked at again) takes the read lock only: a
/// page already marked with this kind costs no write lock and no allocation.
fn mark(a: u64, b: u64, kind: u8) -> u64 {
    let (first, last) = (a / PAGE, (b - 1) / PAGE);
    {
        let read = READ.read().unwrap_or_else(|e| e.into_inner());
        let mut seen = first;
        let mut done = true;
        for (&page, &mask) in read.range(first..=last) {
            if page != seen || mask & kind == 0 {
                done = false;
                break;
            }
            seen += 1;
        }
        if done && seen > last {
            return 0;
        }
    }
    let mut read = READ.write().unwrap_or_else(|e| e.into_inner());
    let mut pages = 0;
    for page in first..=last {
        match read.get_mut(&page) {
            Some(mask) => {
                if *mask & kind == 0 {
                    *mask |= kind;
                    pages += 1;
                }
            }
            None => {
                read.insert(page, kind);
                PAGES_READ.fetch_add(1, Relaxed);
                pages += 1;
            }
        }
    }
    pages
}

/// The census watches the title range `[a, b)` from now on (a fresh
/// reservation). Off, nothing happens.
pub(crate) fn cover(a: u64, b: u64) {
    if a >= b || !on() {
        return;
    }
    let mut cover = COVER.write().unwrap_or_else(|e| e.into_inner());
    cut(&mut cover, a, b);
    cover.insert(a, b);
}

/// The title range `[a, b)` is no longer watched (a reservation released).
/// Off, nothing happens.
pub(crate) fn uncover(a: u64, b: u64) {
    if a >= b || !on() {
        return;
    }
    cut(&mut COVER.write().unwrap_or_else(|e| e.into_inner()), a, b);
}

/// Takes `[a, b)` out of `all`, keeping the parts of ranges outside it.
fn cut(all: &mut BTreeMap<u64, u64>, a: u64, b: u64) {
    let hit: Vec<(u64, u64)> = all.range(..b).rev().take_while(|(_, e)| **e > a).map(|(&s, &e)| (s, e)).collect();
    for (s, e) in hit {
        all.remove(&s);
        if s < a {
            all.insert(s, a);
        }
        if e > b {
            all.insert(b, e);
        }
    }
}

/// What the live census says of `[a, b)`: `None` when it is off (the learned
/// file alone answers), else the census's answer. A read wins over coverage.
pub(crate) fn asked(a: u64, b: u64) -> Option<Census> {
    if !on() {
        return None;
    }
    Some(census_read(a, b))
}

/// [`asked`] with producer reads left out: only a consumer read makes a
/// portion `Read` (R1, `VICTORY_CENSUS_PRODUCER_EXEMPT`). `None` when the
/// census is off.
pub(crate) fn asked_consumers(a: u64, b: u64) -> Option<Census> {
    if !on() {
        return None;
    }
    Some(census_read_consumers(a, b))
}

/// [`asked`] without the switch look (the census's own answer for the test
/// and the frame line).
pub(crate) fn census_read(a: u64, b: u64) -> Census {
    census_answer(a, b, u8::MAX)
}

/// [`census_read`] with the producer kinds left out: a page only producers
/// read is not `Read` for the placement gate.
pub(crate) fn census_read_consumers(a: u64, b: u64) -> Census {
    census_answer(a, b, CONSUMER)
}

fn census_answer(a: u64, b: u64, mask: u8) -> Census {
    if a >= b {
        return Census::Blind;
    }
    let (first, last) = (a / PAGE, (b - 1) / PAGE);
    {
        let read = READ.read().unwrap_or_else(|e| e.into_inner());
        if read.range(first..=last).any(|(_, &m)| m & mask != 0) {
            ASKED[0].fetch_add(1, Relaxed);
            return Census::Read;
        }
    }
    {
        let cover = COVER.read().unwrap_or_else(|e| e.into_inner());
        let mut at = a;
        while at < b {
            match cover.range(..=at).next_back() {
                Some((_, end)) if *end > at => at = (*end).min(b),
                _ => {
                    ASKED[2].fetch_add(1, Relaxed);
                    return Census::Blind;
                }
            }
        }
    }
    ASKED[1].fetch_add(1, Relaxed);
    Census::Clear
}

/// The kinds that read any page of `[a, b)` (a bit of [`Kind`] each).
pub(crate) fn kinds_read(a: u64, b: u64) -> u8 {
    if a >= b {
        return 0;
    }
    let (first, last) = (a / PAGE, (b - 1) / PAGE);
    let read = READ.read().unwrap_or_else(|e| e.into_inner());
    read.range(first..=last).fold(0, |mask, (_, &m)| mask | m)
}

/// The names of the kinds in `mask`, for a line.
pub(crate) fn kinds_text(mask: u8) -> String {
    let names: Vec<&str> = (0..Kind::COUNT).filter(|&k| mask & (1 << k) != 0).map(|k| Kind::NAMES[k]).collect();
    if names.is_empty() {
        "no live read counted (a learned read site, or none)".into()
    } else {
        names.join(", ")
    }
}

/// The census's frame line, if the switch is on or something was counted.
pub(crate) fn line(frames: f64) -> Option<String> {
    let reads = READS.swap(0, Relaxed);
    let bytes = BYTES.swap(0, Relaxed);
    let pages = PAGES_READ.swap(0, Relaxed);
    let [read, clear, blind] = ASKED.each_ref().map(|n| n.swap(0, Relaxed));
    let class = class_on();
    let kinds: Vec<(u64, u64, u64)> = if class {
        (0..Kind::COUNT).map(|k| (KIND_READS[k].swap(0, Relaxed), KIND_BYTES[k].swap(0, Relaxed), KIND_PAGES[k].swap(0, Relaxed))).collect()
    } else {
        Vec::new()
    };
    if !on() && !class && reads + bytes + read + clear + blind == 0 {
        return None;
    }
    let (watched, ranges) = {
        let cover = COVER.read().unwrap_or_else(|e| e.into_inner());
        let watched = cover.iter().map(|(&start, &end)| end.saturating_sub(start)).sum::<u64>();
        (watched, cover.len())
    };
    let marked = READ.read().unwrap_or_else(|e| e.into_inner()).len();
    let frames = frames.max(1.0);
    let by_kind: String = if class {
        let mut said = String::new();
        for (k, (reads, bytes, pages)) in kinds.iter().enumerate() {
            said.push_str(&format!(
                "; {}: {:.0} reads a frame, {:.2} MB, {:.1} pages",
                Kind::NAMES[k],
                *reads as f64 / frames,
                *bytes as f64 / frames / 1e6,
                *pages as f64 / frames,
            ));
        }
        said
    } else {
        String::new()
    };
    Some(format!(
        "read census per frame (VICTORY_READ_CENSUS={}): {:.0} reads of title memory by our code a frame, {:.2} MB, {:.1} pages \
         marked read a frame ({marked} pages in the run); portions asked of it: {read} read, {clear} clean, {blind} blind; \
         {:.1} MB watched in {ranges} ranges{by_kind}",
        if on() { "1" } else { "0" },
        reads as f64 / frames,
        bytes as f64 / frames / 1e6,
        pages as f64 / frames,
        watched as f64 / 1e6,
    ))
}

/// Whether the bit is a producer kind's.
#[cfg(test)]
fn is_producer(bit: u8) -> bool {
    bit & PRODUCERS != 0 && bit & CONSUMER == 0
}

#[cfg(test)]
thread_local! {
    /// Tests: [`on`] for this thread, whatever the variable says.
    static TEST_ON: Cell<Option<bool>> = const { Cell::new(None) };
    /// Tests: the three switches of this module for this thread (`class`,
    /// `producer exempt`, `piece gate`).
    static TEST_SWITCHES: Cell<Option<(bool, bool, bool)>> = const { Cell::new(None) };
}

#[cfg(test)]
fn test_switch(index: usize) -> Option<bool> {
    TEST_SWITCHES.with(|cell| cell.get()).map(|switches| [switches.0, switches.1, switches.2][index])
}

#[cfg(test)]
pub(crate) fn test_on(on: bool) {
    TEST_ON.with(|cell| cell.set(Some(on)));
}

/// Tests: the switches of this module, for this thread.
#[cfg(test)]
pub(crate) fn test_switches(class: bool, producer_exempt: bool, piece_gate: bool) {
    TEST_SWITCHES.with(|cell| cell.set(Some((class, producer_exempt, piece_gate))));
}

/// Tests: back to the environment's switches and the census off, and the
/// tables empty.
#[cfg(test)]
pub(crate) fn test_off() {
    TEST_SWITCHES.with(|cell| cell.set(None));
    test_on(false);
    forget();
}

#[cfg(test)]
pub(crate) fn forget() {
    READ.write().unwrap_or_else(|e| e.into_inner()).clear();
    COVER.write().unwrap_or_else(|e| e.into_inner()).clear();
    for n in [&READS, &BYTES, &PAGES_READ] {
        n.store(0, Relaxed);
    }
    for n in ASKED.each_ref() {
        n.store(0, Relaxed);
    }
    for n in [&KIND_READS, &KIND_BYTES, &KIND_PAGES] {
        for c in n.iter() {
            c.store(0, Relaxed);
        }
    }
}

#[cfg(test)]
pub(crate) fn counters() -> (u64, u64, u64, [u64; 3]) {
    (READS.load(Relaxed), BYTES.load(Relaxed), PAGES_READ.load(Relaxed), ASKED.each_ref().map(|n| n.load(Relaxed)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memclass;

    fn base() -> u64 {
        0x7f40_0000_0000
    }

    /// Between tests: the switches, the census and the tables as they were.
    struct Clean;

    impl Drop for Clean {
        fn drop(&mut self) {
            test_off();
        }
    }

    /// MUST FAIL on a build that does not record our readers: a portion a
    /// read entry point touched is `Read`, a page of it in the middle marks
    /// the whole 4 KiB page, and a read outside the asked portion does not
    /// spoil the part asked about.
    #[test]
    fn a_read_marks_its_pages_and_wins_over_coverage() {
        let _clean = Clean;
        test_on(true);
        forget();
        let b = base();
        cover(b, b + 0x3000);
        assert_eq!(census_read(b, b + 0x1000), Census::Clear);
        record((b + 0x1800) as usize, 0x1000); // pages 1 and 2
        assert_eq!(census_read(b, b + 0x1000), Census::Clear, "a read in another page does not mark this one");
        assert_eq!(census_read(b + 0x1000, b + 0x3000), Census::Read);
        assert_eq!(
            census_read(b + 0x1800, b + 0x1c00),
            Census::Read,
            "MUST FAIL if a read inside a page does not mark it"
        );
        assert_eq!(census_read(b + 0x2000, b + 0x3000), Census::Read, "the read crossed into the next page");
        let (reads, bytes, pages, _) = counters();
        assert_eq!((reads, bytes, pages), (1, 0x1000, 2), "one read, its bytes, two new pages");
    }

    /// MUST FAIL on a build that calls coverage proof: a portion the census
    /// did not watch is blind, also half outside a watched range; a released
    /// range is no longer watched.
    #[test]
    fn coverage_is_needed_for_clear() {
        let _clean = Clean;
        test_on(true);
        forget();
        let b = base() + 0x1_0000;
        cover(b, b + 0x2000);
        assert_eq!(census_read(b, b + 0x2000), Census::Clear);
        assert_eq!(census_read(b - 1, b + 0x1000), Census::Blind, "not all of it is watched");
        assert_eq!(census_read(b, b + 0x2001), Census::Blind, "past the watched range");
        assert_eq!(census_read(b, b), Census::Blind, "an empty range is not clear");
        uncover(b, b + 0x1000);
        assert_eq!(census_read(b, b + 0x1000), Census::Blind, "a released range is not watched");
        assert_eq!(census_read(b + 0x1000, b + 0x2000), Census::Clear, "the rest stays watched");
        cover(b, b + 0x2000);
        assert_eq!(census_read(b, b + 0x1000), Census::Clear);
    }

    /// MUST FAIL on a build that marks every read, ours included: a read
    /// outside the watched title ranges is not a title read, and only the
    /// watched part of a read counts.
    #[test]
    fn a_read_outside_the_watched_ranges_is_not_a_title_read() {
        let _clean = Clean;
        test_on(true);
        forget();
        let b = base() + 0x4_0000;
        cover(b, b + 0x2000);
        record((b + 0x2_0000) as usize, 0x1000); // our own memory, not watched
        assert_eq!(counters(), (0, 0, 0, [0, 0, 0]), "our own memory is not title memory");
        record((b + 0x800) as usize, 0x800); // title, watched
        let (reads, bytes, pages, _) = counters();
        assert_eq!((reads, bytes, pages), (1, 0x800, 1));
    }

    /// MUST FAIL on a build that records with the switch off: nothing is
    /// marked, no counter moves, and the census answers nothing.
    #[test]
    fn off_records_nothing() {
        let _clean = Clean;
        test_on(false);
        forget();
        let b = base() + 0x2_0000;
        cover(b, b + 0x2000);
        record((b + 0x800) as usize, 0x1000);
        assert_eq!(counters(), (0, 0, 0, [0, 0, 0]));
        assert_eq!(asked(b, b + 0x1000), None, "off, the learned file alone answers");
        assert!(census_read(b, b + 0x1000) == Census::Blind, "off, the watched range was not covered either");
    }

    /// MUST FAIL on a build whose placement reads the learned file alone: a
    /// live read overrides a learned clean (a read block wins), and a learned
    /// clean the live census does not watch is still blind (fail closed).
    #[test]
    fn a_live_read_overrides_the_learned_clean() {
        let _clean = Clean;
        test_on(true);
        forget();
        let b = base() + 0x3_0000;
        cover(b, b + 0x2000);
        memclass::note_census_clean(b, b + 0x2000);
        assert_eq!(memclass::read_census(b, b + 0x1000), Census::Clear, "watched, unread, learned clean");
        record((b + 0x800) as usize, 0x800);
        assert_eq!(
            memclass::read_census(b, b + 0x1000),
            Census::Read,
            "MUST FAIL if a learned clean overrides a live read"
        );
        // A learned clean it does not watch: blind, whatever the file says.
        // (Another site, so the read above does not answer for it.)
        let c = b + 0x4_0000;
        memclass::note_census_clean(c, c + 0x2000);
        assert_eq!(
            memclass::read_census(c, c + 0x1000),
            Census::Blind,
            "MUST FAIL if a learned clean stands in for live coverage"
        );
        memclass::forget_read_census();
    }

    /// R0/R1: MUST FAIL on a build that counts every read alike: a producer
    /// read marks its pages `Read` for the census, and not `Read` for the
    /// consumer-only answer the production exemption asks; a consumer read
    /// marks both. The per-kind count keeps them apart.
    #[test]
    fn a_producer_read_is_not_a_consumer_read() {
        let _clean = Clean;
        test_on(true);
        test_switches(true, true, false);
        forget();
        let b = base() + 0x5_0000;
        cover(b, b + 0x3000);
        {
            let _kind = with_kind(Kind::Refresh);
            record((b + 0x800) as usize, 0x800);
        }
        assert_eq!(census_read(b, b + 0x1000), Census::Read, "the census itself sees the read");
        assert_eq!(
            census_read_consumers(b, b + 0x1000),
            Census::Clear,
            "MUST FAIL if a producer read blocks the exempt answer"
        );
        assert_eq!(asked_consumers(b, b + 0x1000), Some(Census::Clear));
        assert_eq!(kinds_read(b, b + 0x1000), Kind::Refresh.bit(), "the kind is kept");
        // A consumer read is seen by both.
        record((b + 0x1000) as usize, 0x800);
        assert_eq!(
            census_read_consumers(b + 0x1000, b + 0x2000),
            Census::Read,
            "MUST FAIL if a consumer read is exempted with the producers"
        );
        assert!(is_producer(Kind::Refresh.bit()) && !is_producer(Kind::Other.bit()));
        // The per-kind line says both, each with its own bytes.
        let line = line(1.0).expect("the census is on");
        assert!(line.contains("refresh: 1 reads a frame, 0.00 MB"), "{line}");
        assert!(line.contains("consumer: 1 reads a frame, 0.00 MB"), "{line}");
        // Off the exemption, the consumer-only answer is the census's own.
        test_switches(true, false, false);
        assert_eq!(census_read_consumers(b, b + 0x1000), Census::Clear, "the consumer-only answer is not a switch");
    }

    /// R0: MUST FAIL on a build that counts nothing per kind: the counters
    /// are the kind's own, and the line says each of the six.
    #[test]
    fn the_frame_line_counts_each_kind() {
        let _clean = Clean;
        test_on(true);
        test_switches(true, false, false);
        forget();
        let b = base() + 0x6_0000;
        cover(b, b + 0x6000);
        {
            let _kind = with_kind(Kind::Land);
            record((b + 0x1000) as usize, 0x1000);
        }
        {
            let _kind = with_kind(Kind::CopyRun);
            record((b + 0x3000) as usize, 0x2000);
        }
        let said = line(1.0).expect("the census is on");
        for name in Kind::NAMES {
            assert!(said.contains(&format!("; {name}: ")), "the line says every kind: {said}");
        }
        assert!(said.contains("land: 1 reads a frame, 0.00 MB"), "{said}");
        assert!(said.contains("copy-run: 1 reads a frame, 0.01 MB"), "{said}");
        assert!(said.contains("refresh: 0 reads a frame, 0.00 MB"), "{said}");
        // Without the class switch the line is the old one, byte for byte.
        test_switches(false, false, false);
        let plain = line(1.0).expect("the census is on");
        assert!(!plain.contains("; refresh:"), "MUST FAIL if the kinds are always printed: {plain}");
        assert!(plain.starts_with("read census per frame (VICTORY_READ_CENSUS=1): "), "{plain}");
    }

    /// The consumer-only answer keeps the census's coverage rule: unwatched
    /// is blind, not clear.
    #[test]
    fn the_exempt_answer_still_needs_coverage() {
        let _clean = Clean;
        test_on(true);
        test_switches(true, true, false);
        forget();
        let b = base() + 0x7_0000;
        cover(b, b + 0x1000);
        assert_eq!(census_read_consumers(b, b + 0x1000), Census::Clear);
        assert_eq!(
            census_read_consumers(b, b + 0x2000),
            Census::Blind,
            "MUST FAIL if the exemption also exempts coverage"
        );
    }
}