//! MAX-STRETCHROUTE-1: two counters that name the route by which a frame's
//! preparing gives a copy bytes that an older flight, still in the air, will
//! change when it lands (live `stretch_route`, `VICTORY_STRETCH_ROUTE`;
//! default 0: nothing is looked at, kept or counted). Measure only: nothing
//! here changes a byte of a copy or of title memory, or the order of any work.
//!
//! **L, given before landing.** While a submission is prepared, what it gives
//! copies out of title memory is noted in a ring of at most [`RING`] entries
//! if it touches the title memory that flights in the line declared they
//! write (the reader's own declared writes included), with the submission's
//! number ([`Submission`]). The routes:
//! - [`REFRESH`]: a refresh step's range, less the copy's own declared
//!   ranges, which the refresh leaves alone (`Shadow::stretch_refresh`);
//! - [`MERGE`]: the title's bytes put in under shader writes, per page the
//!   dwords put in (`Shadow::merge_under_writes`);
//! - [`RESEND`]: marked ranges copied from title memory and sent whole again
//!   (`Shadow::resend_ahead`);
//! - [`PLACED`]: a title buffer copy done at its place that took its source
//!   out of title memory at submission (`crate::host::place`);
//! - [`FILL`]: a fill or copy done on the card out of a host copy
//!   (`crate::host::card_steps`); served when that copy is the one that lands;
//! - [`COPY`], [`CPU_FILL`]: the title's buffer copies and fills of upload
//!   memory done on the CPU at submission.
//!
//! A writer's bytes copied on the card into a refreshed copy
//! (`refresh_from_writers`) are noted too ([`served`]): a refresh or merge of
//! that copy, given after the writer's flight was sent, is served by them
//! when the writer is the copy that lands.
//!
//! At each landing piece ([`landing_piece`]: `crate::land::piece`, or the
//! merge's own put without `VICTORY_LAND`, [`landing_put`]), before anything
//! is put: the dwords the card changed (its bytes against the reference) are
//! met with the ring's entries given after the oldest flight of the landing
//! that declared the copy was sent ([`Landing`]). Counted per frame: landed
//! runs and bytes over such entries, by route; of them where the reader is
//! the landing copy itself; served apart; and one entry in [`GIVE_SAMPLE`]
//! keeps up to 4 KiB of what it gave (at most [`FRAME_BYTES`] a frame), which
//! is compared with what lands there.
//!
//! **A', the merge over another copy's declared writes** ([`MergeCtx`]).
//! Where the title's bytes go in under a copy's own declared writes, the runs
//! that meet what another copy's flight declares: the writer in the air,
//! being landed, or landed by the time of the page's merge. One such run in
//! [`MERGE_SAMPLE`] is compared, the copy's bytes before against the title's
//! going in (at most [`FRAME_BYTES`] a frame).
//!
//! Lines (target `victory_gpu::host`, info): one for L, one for A' ([`line`]).
//! Bytes are counted by whole dwords.

#[cfg(test)]
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::sync::{Arc, Mutex, MutexGuard};

/// A refresh step's range.
pub(crate) const REFRESH: u8 = 0;
/// The title's bytes put in under shader writes.
pub(crate) const MERGE: u8 = 1;
/// Marks sent again whole.
pub(crate) const RESEND: u8 = 2;
/// A title buffer copy at its place, its source taken out of title memory.
pub(crate) const PLACED: u8 = 3;
/// A fill or copy done on the card out of a host copy.
pub(crate) const FILL: u8 = 4;
/// A title buffer copy done on the CPU at submission.
pub(crate) const COPY: u8 = 5;
/// A fill of upload memory done on the CPU at submission.
pub(crate) const CPU_FILL: u8 = 6;
const ROUTES: usize = 7;
/// Not a route: a writer's bytes copied on the card into a refreshed copy.
const SERVED: u8 = 7;
const NAMES: [&str; ROUTES] = ["refresh", "merge", "resend", "placed", "fill", "copy", "cpu fill"];

/// The most entries the ring holds.
pub(crate) const RING: usize = 4096;
/// One entry in this many keeps what it gave.
pub(crate) const GIVE_SAMPLE: u64 = 16;
/// One run over another copy's writes in this many is compared.
pub(crate) const MERGE_SAMPLE: u64 = 8;
/// The most bytes kept or compared a frame, for each counter.
pub(crate) const FRAME_BYTES: u64 = 64 << 10;
/// The most bytes an entry keeps.
const KEPT_MOST: usize = 4096;
const PAGE: usize = 4096;
/// Words of a merge entry's mask: a bit per dword of a page.
const MASK_WORDS: usize = PAGE / 4 / 64;
/// An entry is indexed by the units of the first level it spans at most
/// this many of, else it is in the long list.
const UNITS: usize = 64;
/// The units of the two levels: 64 KiB, 4 MiB.
const SHIFTS: [u32; 2] = [16, 22];
const BLOOM_BITS: u32 = 14;
const BLOOM: usize = 1 << BLOOM_BITS;

#[cfg(test)]
thread_local! {
    /// Tests turn the counters on for their own thread only.
    static TEST_ON: Cell<bool> = const { Cell::new(false) };
}

/// Whether the counters are on (the live switch).
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if TEST_ON.with(Cell::get) {
        return true;
    }
    crate::perf::STRETCH_ROUTE.on()
}

/// What a submission being prepared stands against: its number, and the
/// title memory the flights in the line declared they write (in order and
/// joined) when it began.
pub(crate) struct Snap {
    stamp: u64,
    written: Vec<(usize, usize)>,
}

impl Snap {
    /// Whether `[from, to)` touches what the line declared.
    pub(crate) fn touches(&self, from: usize, to: usize) -> bool {
        let i = self.written.partition_point(|r| r.1 <= from);
        from < to && i < self.written.len() && self.written[i].0 < to
    }

    /// The submission's number.
    pub(crate) fn stamp(&self) -> u64 {
        self.stamp
    }
}

static SNAP: Mutex<Option<Arc<Snap>>> = Mutex::new(None);
/// Moves with every change of [`SNAP`]: a thread looks it up again then.
static SNAP_TURN: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static SEEN: RefCell<(u64, Option<Arc<Snap>>)> = const { RefCell::new((0, None)) };
}

/// The submission being prepared, if the counters are on and one is.
pub(crate) fn snapshot() -> Option<Arc<Snap>> {
    let turn = SNAP_TURN.load(Acquire);
    SEEN.with(|seen| {
        let mut seen = seen.borrow_mut();
        if seen.0 != turn {
            let now = SNAP.lock().unwrap_or_else(|e| e.into_inner()).clone();
            *seen = (turn, now);
        }
        seen.1.clone()
    })
}

fn set_snap(snap: Option<Arc<Snap>>) {
    let mut held = SNAP.lock().unwrap_or_else(|e| e.into_inner());
    *held = snap;
    SNAP_TURN.fetch_add(1, Release);
}

/// `ranges` sorted and joined.
fn joined(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    ranges.retain(|r| r.0 < r.1);
    ranges.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (a, e) in ranges {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(e),
            _ => out.push((a, e)),
        }
    }
    out
}

/// A submission's preparing, from its start to its end (a guard): what is
/// given meanwhile is noted against it. Off: `look` is not called.
pub(crate) struct Submission(bool);

impl Submission {
    /// `look`: the submission's number and what the line declares.
    pub(crate) fn begin(look: impl FnOnce() -> (u64, Vec<(usize, usize)>)) -> Submission {
        if !on() {
            return Submission(false);
        }
        let (stamp, written) = look();
        set_snap(Some(Arc::new(Snap { stamp, written: joined(written) })));
        Submission(true)
    }
}

impl Drop for Submission {
    fn drop(&mut self) {
        if self.0 {
            set_snap(None);
        }
    }
}

/// Where the bytes given can be read, for the entries that keep them.
pub(crate) enum Src<'a> {
    /// On the card: not kept.
    Card,
    /// Title memory, read now.
    Title,
    /// These bytes, from the range's start on.
    Bytes(&'a [u8]),
}

#[derive(Default)]
struct Entry {
    from: usize,
    to: usize,
    stamp: u64,
    kind: u8,
    reader: u64,
    /// A fill on the card: the copy read; served: the writer.
    by: u64,
    /// Where it is indexed (0 or 1: [`SHIFTS`]; 2: the long list); `None`:
    /// the slot is free.
    level: Option<u8>,
    /// A merge: the dwords given, of the page that holds `from`.
    mask: Option<Box<[u64; MASK_WORDS]>>,
    /// What it gave, from `from` on.
    kept: Option<Box<[u8]>>,
}

struct Ring {
    entries: Vec<Entry>,
    next: usize,
    index: [Fast<usize, Vec<u16>>; 2],
    long: Vec<u16>,
    /// Landings under way ([`Landing`]): copy, the lowest number of the
    /// landing's flights that declared it, the landing's token.
    landing: Vec<(u64, u64, u64)>,
    /// Of [Ring::landing], the lowest number per copy.
    lowest: Fast<u64, u64>,
    /// The frame the kept bytes are counted for, and how many.
    frame: u64,
    kept: u64,
    gives: u64,
    /// Since the last line: (reader, landing copy, route) -> runs, bytes.
    pairs: HashMap<(u64, u64, u8), (u64, u64)>,
}

static RING_STATE: Mutex<Option<Ring>> = Mutex::new(None);
/// Per level, entries indexed by units that hash to each counter: what a
/// landing looks at without the lock.
static BLOOMS: [[AtomicU32; BLOOM]; 2] = [const { [const { AtomicU32::new(0) }; BLOOM] }; 2];
static LONG: AtomicUsize = AtomicUsize::new(0);

fn lock() -> MutexGuard<'static, Option<Ring>> {
    RING_STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn bloom_at(unit: usize) -> usize {
    ((unit as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - BLOOM_BITS)) as usize
}

fn level_of(from: usize, to: usize) -> u8 {
    for (level, &shift) in SHIFTS.iter().enumerate() {
        if ((to - 1) >> shift) - (from >> shift) < UNITS {
            return level as u8;
        }
    }
    2
}

/// Since the last line (see [`line`]).
static L_ROUTE: [[AtomicU64; 2]; ROUTES] = [const { [const { AtomicU64::new(0) }; 2] }; ROUTES];
/// All routes (each run once), into the landing copy itself, served:
/// runs, bytes.
static L_ALL: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static L_OWN: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static L_SERVED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Kept bytes compared with what landed, and of them those that differ.
static L_KEPT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// The ring: entries given, joined to one before (or the same again), let
/// go while a flight they could meet was still unlanded; pieces looked at
/// under the lock, and those that met an entry.
static R: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
const R_GIVEN: usize = 0;
const R_JOINED: usize = 1;
const R_LOST: usize = 2;
const R_PIECES: usize = 3;
const R_MET: usize = 4;

/// A': pages, runs, bytes merged; over another copy's writes (runs,
/// bytes): all, in the air, being landed, landed by then; sampled bytes
/// compared, of them changed.
static A: [AtomicU64; 13] = [const { AtomicU64::new(0) }; 13];
const A_PAGES: usize = 0;
const A_RUNS: usize = 1;
const A_BYTES: usize = 2;
const A_OVER: usize = 3;
const A_AIR: usize = 5;
const A_LANDING: usize = 7;
const A_LANDED: usize = 9;
const A_COMPARED: usize = 11;
const A_CHANGED: usize = 12;
static A_PAIRS: Mutex<Option<HashMap<(u64, u64), (u64, u64)>>> = Mutex::new(None);
static A_SAMPLE: AtomicU64 = AtomicU64::new(0);
/// The frame A' compares bytes for, and how many it compared.
static A_FRAME: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn add(counter: &AtomicU64, n: u64) {
    if n != 0 {
        counter.fetch_add(n, Relaxed);
    }
}

/// The newest submission all before which have landed.
fn finished() -> u64 {
    crate::host::submissions().1
}

impl Ring {
    fn new() -> Ring {
        Ring {
            entries: (0..RING).map(|_| Entry::default()).collect(),
            next: 0,
            index: [Fast::default(), Fast::default()],
            long: Vec::new(),
            landing: Vec::new(),
            lowest: Fast::default(),
            frame: u64::MAX,
            kept: 0,
            gives: 0,
            pairs: HashMap::new(),
        }
    }

    fn add_index(&mut self, slot: usize) {
        let (from, to) = (self.entries[slot].from, self.entries[slot].to);
        let level = level_of(from, to);
        self.entries[slot].level = Some(level);
        if level == 2 {
            self.long.push(slot as u16);
            LONG.fetch_add(1, Release);
            return;
        }
        let shift = SHIFTS[level as usize];
        for unit in from >> shift..=(to - 1) >> shift {
            self.index[level as usize].entry(unit).or_default().push(slot as u16);
            BLOOMS[level as usize][bloom_at(unit)].fetch_add(1, Release);
        }
    }

    fn remove_index(&mut self, slot: usize) {
        let Some(level) = self.entries[slot].level.take() else {
            return;
        };
        if level == 2 {
            if let Some(i) = self.long.iter().position(|&s| usize::from(s) == slot) {
                self.long.swap_remove(i);
                LONG.fetch_sub(1, Release);
            }
            return;
        }
        let (from, to) = (self.entries[slot].from, self.entries[slot].to);
        let shift = SHIFTS[level as usize];
        let index = &mut self.index[level as usize];
        for unit in from >> shift..=(to - 1) >> shift {
            if let Some(slots) = index.get_mut(&unit) {
                if let Some(i) = slots.iter().position(|&s| usize::from(s) == slot) {
                    slots.swap_remove(i);
                }
                if slots.is_empty() {
                    index.remove(&unit);
                }
            }
            BLOOMS[level as usize][bloom_at(unit)].fetch_sub(1, Release);
        }
    }

    fn insert(&mut self, entry: Entry) {
        let slot = self.next;
        self.next = (slot + 1) % RING;
        if self.entries[slot].level.is_some() {
            // Still able to meet a landing: a flight sent before it is not
            // landed yet.
            if self.entries[slot].stamp > finished() + 1 {
                add(&R[R_LOST], 1);
            }
            self.remove_index(slot);
        }
        self.entries[slot] = entry;
        self.add_index(slot);
    }

    fn roll_frame(&mut self) {
        let frame = crate::frame::current();
        if frame != self.frame {
            self.frame = frame;
            self.kept = 0;
        }
    }

    /// Into `slots`: those indexed over `[lo, hi)` given after flight
    /// `number` was sent, each once.
    fn candidates(&self, lo: usize, hi: usize, number: u64, slots: &mut Vec<usize>) {
        slots.clear();
        slots.extend(self.long.iter().map(|&s| usize::from(s)));
        let mut units = 0;
        for (level, &shift) in SHIFTS.iter().enumerate() {
            for unit in lo >> shift..=(hi - 1) >> shift {
                units += 1;
                if let Some(found) = self.index[level].get(&unit) {
                    slots.extend(found.iter().map(|&s| usize::from(s)));
                }
            }
        }
        // (An entry is in one level, once in each of its units.)
        if units > SHIFTS.len() {
            slots.sort_unstable();
            slots.dedup();
        }
        slots.retain(|&s| {
            let e = &self.entries[s];
            e.level.is_some() && e.from < hi && lo < e.to && e.stamp > number
        });
    }

    fn landing_number(&self, copy: u64) -> Option<u64> {
        self.lowest.get(&copy).copied()
    }

    /// [Ring::lowest] made again from [Ring::landing].
    fn landing_moved(&mut self) {
        self.lowest.clear();
        for &(copy, number, _) in &self.landing {
            let at = self.lowest.entry(copy).or_insert(number);
            *at = (*at).min(number);
        }
    }

    /// Inserts what was given, joined to one of the last entries where it
    /// can be.
    fn give(&mut self, mut entry: Entry, src: Src<'_>) {
        add(&R[R_GIVEN], 1);
        if entry.mask.is_none() {
            for back in 1..=8 {
                let slot = (self.next + RING - back) % RING;
                let e = &self.entries[slot];
                if e.level.is_none()
                    || e.kind != entry.kind
                    || e.reader != entry.reader
                    || e.by != entry.by
                    || e.stamp != entry.stamp
                    || e.mask.is_some()
                {
                    continue;
                }
                if e.from <= entry.from && entry.to <= e.to {
                    add(&R[R_JOINED], 1);
                    return;
                }
                if e.from <= entry.from && entry.from <= e.to {
                    self.remove_index(slot);
                    self.entries[slot].to = entry.to;
                    self.add_index(slot);
                    add(&R[R_JOINED], 1);
                    return;
                }
            }
        }
        self.roll_frame();
        self.gives += 1;
        if self.gives.is_multiple_of(GIVE_SAMPLE) && self.kept < FRAME_BYTES {
            let n = (entry.to - entry.from).min(KEPT_MOST).min((FRAME_BYTES - self.kept) as usize);
            entry.kept = match src {
                Src::Card => None,
                Src::Title => {
                    let mut bytes = vec![0u8; n];
                    crate::host::read_into(entry.from as *const u8, &mut bytes).then(|| bytes.into_boxed_slice())
                }
                Src::Bytes(bytes) => Some(bytes[..n.min(bytes.len())].to_vec().into_boxed_slice()),
            };
            self.kept += entry.kept.as_ref().map_or(0, |k| k.len() as u64);
        }
        self.insert(entry);
    }
}

/// A hash for the few words of what was given (ours alone).
#[derive(Default)]
struct WordHash(u64);

impl std::hash::Hasher for WordHash {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
    fn write_u8(&mut self, n: u8) {
        self.write_u64(u64::from(n));
    }
}

type GivenSet = std::collections::HashSet<(u8, u64, u64, usize, usize), std::hash::BuildHasherDefault<WordHash>>;
type Fast<K, V> = HashMap<K, V, std::hash::BuildHasherDefault<WordHash>>;

/// The most a thread remembers of one submission before it starts again.
const SEEN_MOST: usize = 1 << 16;

thread_local! {
    /// What this thread gave in the submission (its number): dispatches
    /// refresh the same ranges thousands of times a frame.
    static LATELY: RefCell<(u64, GivenSet)> = RefCell::new((0, GivenSet::default()));
}

/// [`seen_lately`]'s kind for a refresh step as asked, before the copy's own
/// declared ranges are taken out.
pub(crate) const STEP: u8 = u8::MAX;

/// Whether the same was given on this thread in the same submission; if
/// not, it is noted.
pub(crate) fn seen_lately(kind: u8, reader: u64, by: u64, stamp: u64, from: usize, to: usize) -> bool {
    LATELY.with_borrow_mut(|(at, seen)| {
        if *at != stamp || seen.len() >= SEEN_MOST {
            *at = stamp;
            seen.clear();
        }
        if !seen.insert((kind, reader, by, from, to)) {
            add(&R[R_JOINED], 1);
            return true;
        }
        false
    })
}

/// `kind` gave copy `reader` (0: none of ours) title memory `[from, to)`;
/// `by`: a fill on the card, the copy it read. Noted if the counters are on,
/// a submission is being prepared, and the range touches what the line
/// declared.
pub(crate) fn gave(kind: u8, reader: u64, from: usize, to: usize, by: u64, src: Src<'_>) {
    if from >= to || !on() {
        return;
    }
    if let Some(snap) = snapshot() {
        gave_in(&snap, kind, reader, from, to, by, src);
    }
}

/// [`gave`] against `snap`, with the switch already asked.
pub(crate) fn gave_in(snap: &Snap, kind: u8, reader: u64, from: usize, to: usize, by: u64, src: Src<'_>) {
    if from >= to || !snap.touches(from, to) || seen_lately(kind, reader, by, snap.stamp, from, to) {
        return;
    }
    let mut state = lock();
    let ring = state.get_or_insert_with(Ring::new);
    ring.give(Entry { from, to, stamp: snap.stamp, kind, reader, by, ..Entry::default() }, src);
}

/// `writer`'s bytes `[from, to)` were copied on the card into copy `reader`
/// (`refresh_from_writers`): a refresh or merge of that copy given after
/// the writer's flight was sent is served by them when the writer lands.
pub(crate) fn served(reader: u64, writer: u64, from: usize, to: usize) {
    gave(SERVED, reader, from, to, writer, Src::Card);
}

/// A landing (a guard): the copies its flights declared, each with the
/// lowest number of those flights.
pub(crate) struct Landing(u64);

impl Landing {
    pub(crate) fn begin<I: IntoIterator<Item = (u64, u64)>>(copies: impl FnOnce() -> I) -> Landing {
        if !on() {
            return Landing(0);
        }
        static TOKENS: AtomicU64 = AtomicU64::new(1);
        let token = TOKENS.fetch_add(1, Relaxed);
        let mut lowest: HashMap<u64, u64> = HashMap::new();
        for (copy, number) in copies() {
            let at = lowest.entry(copy).or_insert(number);
            *at = (*at).min(number);
        }
        let mut state = lock();
        let ring = state.get_or_insert_with(Ring::new);
        ring.landing.extend(lowest.into_iter().map(|(copy, number)| (copy, number, token)));
        ring.landing_moved();
        Landing(token)
    }
}

impl Drop for Landing {
    fn drop(&mut self) {
        if self.0 != 0
            && let Some(ring) = lock().as_mut()
        {
            ring.landing.retain(|l| l.2 != self.0);
            ring.landing_moved();
        }
    }
}

/// Whether an entry may lie over `[lo, hi)`, without the lock.
fn maybe(lo: usize, hi: usize) -> bool {
    if LONG.load(Acquire) > 0 {
        return true;
    }
    for (level, &shift) in SHIFTS.iter().enumerate() {
        for unit in lo >> shift..=(hi - 1) >> shift {
            if BLOOMS[level][bloom_at(unit)].load(Acquire) != 0 {
                return true;
            }
        }
    }
    false
}

/// Per dword of a piece: landed, its routes, the landing copy's own, served.
const LANDED: u16 = 1 << 15;
const OWN: u16 = 1 << 14;
const SERVED_BIT: u16 = 1 << 13;
const ROUTE_BITS: u16 = (1 << ROUTES) - 1;

thread_local! {
    /// A landing piece's scratch: the entries met, the bytes they cover,
    /// the marks of its dwords.
    #[allow(clippy::type_complexity)]
    static MARKS: RefCell<(Vec<usize>, Vec<(usize, usize)>, Vec<u16>)> = const { RefCell::new((Vec::new(), Vec::new(), Vec::new())) };
}

/// A piece of copy `copy` is about to land: `parts` (offsets from title
/// address `title`, in order) of the card's bytes `now` against the
/// reference `held`; what differs goes into title memory.
///
/// # Safety
/// `now` and `held` can be read over each of `parts`.
pub(crate) unsafe fn landing_piece(copy: u64, title: usize, now: *const u8, held: *const u8, parts: &[(usize, usize)]) {
    let (Some(first), Some(last)) = (parts.first(), parts.last()) else {
        return;
    };
    let (lo, hi) = (title + first.0, title + last.1);
    if lo >= hi || !maybe(lo, hi) {
        return;
    }
    let mut state = lock();
    let Some(ring) = state.as_mut() else {
        return;
    };
    add(&R[R_PIECES], 1);
    let Some(number) = ring.landing_number(copy) else {
        return;
    };
    MARKS.with_borrow_mut(|(hits, spans, marks)| {
        ring.candidates(lo, hi, number, hits);
        let hits = &*hits;
        if !hits.iter().any(|&s| ring.entries[s].kind != SERVED) {
            return;
        }
        // Only the bytes the entries cover are looked at.
        spans.clear();
        spans.extend(hits.iter().map(|&s| {
            let e = &ring.entries[s];
            (e.from.max(lo), e.to.min(hi))
        }));
        spans.sort_unstable();
        let mut joined_end: usize = 0;
        for i in 0..spans.len() {
            match joined_end.checked_sub(1) {
                Some(j) if spans[i].0 <= spans[j].1 => spans[j].1 = spans[j].1.max(spans[i].1),
                _ => {
                    spans[joined_end] = spans[i];
                    joined_end += 1;
                }
            }
        }
        spans.truncate(joined_end);
        let spans = &*spans;
        let (Some(&(span_lo, _)), Some(&(_, span_hi))) = (spans.first(), spans.last()) else {
            return;
        };
        let base = span_lo & !3;
        let words = (span_hi - base).div_ceil(4);
        marks.clear();
        marks.resize(words, 0);
        let mut landed = false;
        // The dwords the card changed there.
        for &(a, b) in parts {
            for &(sa, sb) in spans {
                let (mut x, end) = ((title + a).max(sa), (title + b).min(sb));
                while x < end {
                    let at = x - title;
                    // Whole blocks of 8 dwords alike are passed over at once.
                    // SAFETY: inside the part, which the caller's pointers hold.
                    if x.is_multiple_of(4)
                        && x + 32 <= end
                        && unsafe { std::slice::from_raw_parts(now.add(at), 32) == std::slice::from_raw_parts(held.add(at), 32) }
                    {
                        x += 32;
                        continue;
                    }
                    let next = ((x & !3) + 4).min(end);
                    // SAFETY: as above.
                    let differ = unsafe {
                        if next - x == 4 {
                            now.add(at).cast::<u32>().read_unaligned() != held.add(at).cast::<u32>().read_unaligned()
                        } else {
                            (0..next - x).any(|i| now.add(at + i).read_volatile() != held.add(at + i).read_volatile())
                        }
                    };
                    if differ {
                        marks[(x - base) / 4] |= LANDED;
                        landed = true;
                    }
                    x = next;
                }
            }
        }
        // The card changed none of the bytes given: nothing to count.
        if !landed {
            return;
        }
        let mut compared = (0u64, 0u64);
        for &slot in hits {
            let e = &ring.entries[slot];
            if e.kind == SERVED {
                continue;
            }
            let (a, b) = (e.from.max(lo), e.to.min(hi));
            let served = match e.kind {
                REFRESH | MERGE => hits.iter().any(|&s| {
                    let w = &ring.entries[s];
                    w.kind == SERVED && w.reader == e.reader && w.by == copy && w.stamp <= e.stamp && w.from < b && a < w.to
                }),
                FILL => e.by == copy,
                _ => false,
            };
            let page = e.from & !(PAGE - 1);
            let given = |x: usize| match &e.mask {
                None => true,
                Some(mask) => x >= page && (x - page) / 4 < PAGE / 4 && mask[(x - page) / 4 / 64] >> ((x - page) / 4 % 64) & 1 != 0,
            };
            let (mut runs, mut bytes, mut inside) = (0u64, 0u64, false);
            for d in (a - base) / 4..=(b - 1 - base) / 4 {
                let x = base + 4 * d;
                if marks[d] & LANDED == 0 || !given(x.max(e.from)) {
                    inside = false;
                    continue;
                }
                if served {
                    marks[d] |= SERVED_BIT;
                } else {
                    marks[d] |= 1 << e.kind;
                    if e.reader == copy {
                        marks[d] |= OWN;
                    }
                    bytes += 4;
                    if !inside {
                        runs += 1;
                    }
                }
                inside = true;
            }
            if !served && bytes > 0 {
                let pair = ring.pairs.entry((e.reader, copy, e.kind)).or_default();
                pair.0 += runs;
                pair.1 += bytes;
            }
            // What it kept, against what lands.
            if let Some(kept) = &e.kept {
                let kept_end = e.from + kept.len();
                for &(pa, pb) in parts {
                    let (x0, x1) = ((title + pa).max(a), (title + pb).min(b).min(kept_end));
                    for x in x0..x1 {
                        let d = (x - base) / 4;
                        if marks[d] & LANDED == 0 || !given(x) {
                            continue;
                        }
                        // SAFETY: inside the part.
                        let landed = unsafe { now.add(x - title).read_volatile() };
                        compared.0 += 1;
                        compared.1 += u64::from(kept[x - e.from] != landed);
                    }
                }
            }
        }
        add(&L_KEPT[0], compared.0);
        add(&L_KEPT[1], compared.1);
        // Runs of landed dwords: each counted once for all routes, once for
        // each route that meets it.
        let (mut all, mut own, mut served) = ([0u64; 2], [0u64; 2], [0u64; 2]);
        let mut routes = [[0u64; 2]; ROUTES];
        let mut run: u16 = 0;
        for (d, &m) in marks.iter().enumerate() {
            if m & LANDED == 0 {
                if run != 0 {
                    count_run(run, &mut all, &mut own, &mut served, &mut routes);
                }
                run = 0;
                continue;
            }
            run |= m;
            if m & ROUTE_BITS != 0 {
                all[1] += 4;
                for (r, route) in routes.iter_mut().enumerate() {
                    if m & (1 << r) != 0 {
                        route[1] += 4;
                    }
                }
                if m & OWN != 0 {
                    own[1] += 4;
                }
            } else if m & SERVED_BIT != 0 {
                served[1] += 4;
            }
            // (The last dword: the run ends with the piece.)
            if d + 1 == marks.len() {
                count_run(run, &mut all, &mut own, &mut served, &mut routes);
            }
        }
        for (r, route) in routes.iter().enumerate() {
            add(&L_ROUTE[r][0], route[0]);
            add(&L_ROUTE[r][1], route[1]);
        }
        for (counter, value) in [(&L_ALL, all), (&L_OWN, own), (&L_SERVED, served)] {
            add(&counter[0], value[0]);
            add(&counter[1], value[1]);
        }
        if all[0] + served[0] > 0 {
            add(&R[R_MET], 1);
        }
    });
}

/// A run of landed dwords ended; `run` is their marks together.
fn count_run(run: u16, all: &mut [u64; 2], own: &mut [u64; 2], served: &mut [u64; 2], routes: &mut [[u64; 2]; ROUTES]) {
    if run & ROUTE_BITS != 0 {
        all[0] += 1;
        for (r, route) in routes.iter_mut().enumerate() {
            if run & (1 << r) != 0 {
                route[0] += 1;
            }
        }
        if run & OWN != 0 {
            own[0] += 1;
        }
    } else if run & SERVED_BIT != 0 {
        served[0] += 1;
    }
}

/// [`landing_piece`] of the merge's own put (without `VICTORY_LAND`): title
/// memory at `at` was `was`, and `now` goes in where it differs.
pub(crate) fn landing_put(copy: u64, at: usize, was: &[u8], now: &[u8]) {
    let n = was.len().min(now.len());
    if n == 0 || !on() {
        return;
    }
    // SAFETY: both slices hold `n` bytes.
    unsafe { landing_piece(copy, at, now.as_ptr(), was.as_ptr(), &[(0, n)]) };
}

/// A flight's declared writes through a copy, for A': the copy, the
/// flight's number ([`BEING_LANDED`]: taken out of the line to be landed),
/// the ranges (sorted and joined).
pub(crate) struct Writer {
    copy: u64,
    number: u64,
    ranges: Vec<(usize, usize)>,
}

/// [`Writer::number`] of a flight being landed.
pub(crate) const BEING_LANDED: u64 = u64::MAX;

impl Writer {
    pub(crate) fn new(copy: u64, number: u64, ranges: Vec<(usize, usize)>) -> Writer {
        Writer { copy, number, ranges: joined(ranges) }
    }

    fn touches(&self, from: usize, to: usize) -> bool {
        let i = self.ranges.partition_point(|r| r.1 <= from);
        i < self.ranges.len() && self.ranges[i].0 < to
    }
}

#[cfg(test)]
pub(crate) static TEST_WRITERS: Mutex<Option<Vec<(u64, u64, Vec<(usize, usize)>)>>> = Mutex::new(None);

fn writers_of(me: u64, from: usize, to: usize) -> Vec<Writer> {
    #[cfg(test)]
    if let Some(writers) = TEST_WRITERS.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return writers.iter().filter(|w| w.0 != me).map(|w| Writer::new(w.0, w.1, w.2.clone())).collect();
    }
    crate::host::stretch_writers(me, from, to)
}

/// A merge of the title's bytes under a copy's declared writes, while the
/// counters are on: the other copies' flights that declare writes in its
/// span, and the submission it is part of.
pub(crate) struct MergeCtx {
    me: u64,
    writers: Vec<Writer>,
    snap: Option<Arc<Snap>>,
}

impl MergeCtx {
    /// For copy `me`'s merge over `[from, to)`; `None` with the switch off.
    pub(crate) fn new(me: u64, from: usize, to: usize) -> Option<MergeCtx> {
        if !on() {
            return None;
        }
        Some(MergeCtx { me, writers: writers_of(me, from, to), snap: snapshot() })
    }

    /// A page's part `[lo, lo + title.len())` is about to take the title's
    /// bytes `title` in `runs` (offset, bytes); `old` is what the copy holds
    /// there now (the CPU's side of a copy in the card's memory).
    pub(crate) fn page(&self, lo: usize, runs: &[(usize, usize)], old: &[u8], title: &[u8]) {
        if runs.is_empty() {
            return;
        }
        let n = title.len().min(old.len());
        if let Some(snap) = &self.snap {
            self.give(snap, lo, n, runs, title);
        }
        add(&A[A_PAGES], 1);
        add(&A[A_RUNS], runs.len() as u64);
        add(&A[A_BYTES], runs.iter().map(|r| r.1 as u64).sum());
        let near: Vec<&Writer> = self.writers.iter().filter(|w| w.touches(lo, lo + n)).collect();
        if near.is_empty() {
            return;
        }
        let finished = finished();
        let mut pairs: Vec<(u64, u64)> = Vec::new();
        let mut over: Vec<(usize, usize)> = Vec::new();
        for &(r, m) in runs {
            let (x, y) = (lo + r, lo + (r + m).min(n));
            if x >= y {
                continue;
            }
            over.clear();
            let mut class = 0;
            for w in &near {
                let i = w.ranges.partition_point(|q| q.1 <= x);
                let mut hit = 0;
                for q in w.ranges[i..].iter().take_while(|q| q.0 < y) {
                    let (a, b) = (q.0.max(x), q.1.min(y));
                    over.push((a, b));
                    hit += b - a;
                }
                if hit > 0 {
                    class = class.max(if w.number == BEING_LANDED {
                        2
                    } else if w.number <= finished {
                        1
                    } else {
                        3
                    });
                    match pairs.iter_mut().find(|p| p.0 == w.copy) {
                        Some(p) => p.1 += hit as u64,
                        None => pairs.push((w.copy, hit as u64)),
                    }
                }
            }
            if class == 0 {
                continue;
            }
            let over = joined(std::mem::take(&mut over));
            let bytes: u64 = over.iter().map(|o| (o.1 - o.0) as u64).sum();
            let at = match class {
                3 => A_AIR,
                2 => A_LANDING,
                _ => A_LANDED,
            };
            for i in [A_OVER, at] {
                add(&A[i], 1);
                add(&A[i + 1], bytes);
            }
            if A_SAMPLE.fetch_add(1, Relaxed).is_multiple_of(MERGE_SAMPLE) && a_room(bytes) {
                let (mut compared, mut changed) = (0u64, 0u64);
                for &(a, b) in &over {
                    let (a, b) = (a - lo, b - lo);
                    compared += (b - a) as u64;
                    changed += old[a..b].iter().zip(&title[a..b]).filter(|(o, t)| o != t).count() as u64;
                }
                add(&A[A_COMPARED], compared);
                add(&A[A_CHANGED], changed);
            }
        }
        if !pairs.is_empty() {
            let mut all = A_PAIRS.lock().unwrap_or_else(|e| e.into_inner());
            let all = all.get_or_insert_with(HashMap::new);
            for (writer, bytes) in pairs {
                let at = all.entry((self.me, writer)).or_default();
                at.0 += 1;
                at.1 += bytes;
            }
        }
    }

    /// L's entry for the page: the dwords given.
    fn give(&self, snap: &Snap, lo: usize, n: usize, runs: &[(usize, usize)], title: &[u8]) {
        if !snap.touches(lo, lo + n) {
            return;
        }
        let page = lo & !(PAGE - 1);
        let mut mask = Box::new([0u64; MASK_WORDS]);
        let mut to = lo;
        for &(r, m) in runs {
            let (x, y) = (lo + r, lo + (r + m).min(n));
            if x >= y || y - page > PAGE {
                continue;
            }
            for d in (x - page) / 4..=(y - 1 - page) / 4 {
                mask[d / 64] |= 1 << (d % 64);
            }
            to = to.max(y);
        }
        if to == lo {
            return;
        }
        let entry = Entry { from: lo, to, stamp: snap.stamp, kind: MERGE, reader: self.me, mask: Some(mask), ..Entry::default() };
        let mut state = lock();
        state.get_or_insert_with(Ring::new).give(entry, Src::Bytes(&title[..to - lo]));
    }
}

/// Whether A' may compare `bytes` more this frame.
fn a_room(bytes: u64) -> bool {
    let frame = crate::frame::current();
    if A_FRAME[0].swap(frame, Relaxed) != frame {
        A_FRAME[1].store(0, Relaxed);
    }
    A_FRAME[1].fetch_add(bytes, Relaxed) + bytes <= FRAME_BYTES
}

fn top<K: Copy>(pairs: HashMap<K, (u64, u64)>) -> Vec<(K, (u64, u64))> {
    let mut pairs: Vec<(K, (u64, u64))> = pairs.into_iter().collect();
    pairs.sort_unstable_by(|a, b| b.1.1.cmp(&a.1.1).then(b.1.0.cmp(&a.1.0)));
    pairs.truncate(4);
    pairs
}

/// The frame lines (`frames` since the last): L and A', while the switch is
/// on or something was counted since.
pub(crate) fn line(frames: f64) {
    // (Tests: only the thread that turned the counters on takes them.)
    #[cfg(test)]
    if !TEST_ON.with(Cell::get) {
        return;
    }
    let take = |a: &AtomicU64| a.swap(0, Relaxed) as f64 / frames;
    let route: Vec<[f64; 2]> = L_ROUTE.iter().map(|r| [take(&r[0]), take(&r[1]) / 1024.0]).collect();
    let [all, own, served, kept] = [&L_ALL, &L_OWN, &L_SERVED, &L_KEPT].map(|c| [take(&c[0]), take(&c[1])]);
    let r: Vec<f64> = R.iter().map(take).collect();
    let a: Vec<f64> = A.iter().map(take).collect();
    let pairs = lock().as_mut().map(|ring| std::mem::take(&mut ring.pairs)).unwrap_or_default();
    let a_pairs = A_PAIRS.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
    if !on() && r[R_GIVEN] == 0.0 && a[A_PAGES] == 0.0 {
        return;
    }
    let by_route = NAMES
        .iter()
        .zip(&route)
        .map(|(name, r)| format!("{name} {:.1} ({:.1} KB)", r[0], r[1]))
        .collect::<Vec<_>>()
        .join(", ");
    let most = top(pairs)
        .into_iter()
        .map(|((reader, copy, kind), (runs, bytes))| {
            format!("#{reader} given by {} before #{copy} landed {:.1}x {:.1} KB", NAMES[usize::from(kind)], runs as f64 / frames, bytes as f64 / 1024.0 / frames)
        })
        .collect::<Vec<_>>()
        .join(", ");
    tracing::info!(
        target: "victory_gpu::host",
        "stretch route L, given before landing (VICTORY_STRETCH_ROUTE), per frame: {:.1} landed runs ({:.1} KB) over bytes copies were given after \
         the landing flight was sent, not served; by route: {by_route}; of them into the landing copy itself {:.1} ({:.1} KB); served on the \
         card {:.1} ({:.1} KB); kept bytes compared with what landed {:.0}, differing {:.0}; ring: {:.0} given, {:.0} joined, {:.2} let go \
         before their flights landed, {:.0} landing pieces looked at, {:.1} met; most: {}",
        all[0],
        all[1] / 1024.0,
        own[0],
        own[1] / 1024.0,
        served[0],
        served[1] / 1024.0,
        kept[0],
        kept[1],
        r[R_GIVEN],
        r[R_JOINED],
        r[R_LOST],
        r[R_PIECES],
        r[R_MET],
        if most.is_empty() { "none" } else { most.as_str() },
    );
    let a_most = top(a_pairs)
        .into_iter()
        .map(|((copy, writer), (runs, bytes))| {
            format!("#{copy} under #{writer} {:.1}x {:.1} KB", runs as f64 / frames, bytes as f64 / 1024.0 / frames)
        })
        .collect::<Vec<_>>()
        .join(", ");
    tracing::info!(
        target: "victory_gpu::host",
        "stretch route A', the title's bytes put in under shader writes (VICTORY_STRETCH_ROUTE), per frame: {:.1} pages, {:.0} runs ({:.1} KB); \
         over another copy's declared writes {:.1} runs ({:.1} KB): its flight in the air {:.1} ({:.1} KB), being landed {:.1} ({:.1} KB), \
         landed by then {:.1} ({:.1} KB); compared {:.0} bytes, {:.0} changed; most: {}",
        a[A_PAGES],
        a[A_RUNS],
        a[A_BYTES] / 1024.0,
        a[A_OVER],
        a[A_OVER + 1] / 1024.0,
        a[A_AIR],
        a[A_AIR + 1] / 1024.0,
        a[A_LANDING],
        a[A_LANDING + 1] / 1024.0,
        a[A_LANDED],
        a[A_LANDED + 1] / 1024.0,
        a[A_COMPARED],
        a[A_CHANGED],
        if a_most.is_empty() { "none" } else { a_most.as_str() },
    );
}

/// Tests: the counters on for the calling thread, every other test of them
/// kept out, and everything empty, until dropped.
#[cfg(test)]
pub(crate) struct TestOn(#[allow(dead_code)] MutexGuard<'static, ()>);

#[cfg(test)]
static TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(crate) fn test_on() -> TestOn {
    let guard = test_off();
    TEST_ON.with(|on| on.set(true));
    TestOn(guard)
}

/// Tests: every other test of the counters kept out, everything empty, the
/// counters off for the calling thread.
#[cfg(test)]
pub(crate) fn test_off() -> MutexGuard<'static, ()> {
    let guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    test_reset();
    guard
}

#[cfg(test)]
impl Drop for TestOn {
    fn drop(&mut self) {
        TEST_ON.with(|on| on.set(false));
        test_reset();
    }
}

/// Tests: the ring, its index, the counters and the thread's caches empty.
#[cfg(test)]
pub(crate) fn test_reset() {
    {
        let mut state = lock();
        if let Some(ring) = state.as_mut() {
            for slot in 0..RING {
                ring.remove_index(slot);
            }
        }
        *state = None;
    }
    set_snap(None);
    for counter in L_ROUTE.iter().flatten().chain(&L_ALL).chain(&L_OWN).chain(&L_SERVED).chain(&L_KEPT).chain(&R).chain(&A).chain(&A_FRAME) {
        counter.store(0, Relaxed);
    }
    A_SAMPLE.store(0, Relaxed);
    *A_PAIRS.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *TEST_WRITERS.lock().unwrap_or_else(|e| e.into_inner()) = Some(Vec::new());
    LATELY.with_borrow_mut(|(at, seen)| {
        *at = 0;
        seen.clear();
    });
}

/// Tests: landed runs and bytes over entries of `route` since the last reset.
#[cfg(test)]
pub(crate) fn test_route(route: u8) -> (u64, u64) {
    (L_ROUTE[usize::from(route)][0].load(Relaxed), L_ROUTE[usize::from(route)][1].load(Relaxed))
}

/// Tests: A' runs and bytes over another copy's writes.
#[cfg(test)]
pub(crate) fn test_merged_over() -> (u64, u64) {
    (A[A_OVER].load(Relaxed), A[A_OVER + 1].load(Relaxed))
}

#[cfg(test)]
mod tests;
