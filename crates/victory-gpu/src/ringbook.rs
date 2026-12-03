//! The ring book (`VICTORY_RING_BOOK`; off by default): what the upload
//! ring's allocator and its writers say they wrote, by byte, kept as spans
//! of the ring's chunks so a refresh can ask the book instead of walking
//! the write watch for them.
//!
//! Off: nothing is installed and nothing here runs. `check`: the hooks
//! report, and each refresh compares the book's pages with the write
//! watch's (counted, nothing changes). `live`: for a refresh that lies
//! wholly inside one booked chunk with no miss recorded, the book's ranges
//! are the written set, and the watch is not asked for it; the guards stay
//! armed, and a guard fault the book did not name marks that chunk as
//! missed, so the watch is asked for it again (the safety net). Nothing
//! owned by the book is unguarded.
//!
//! A span is told by one of:
//! - the allocator's slow path (title code, via `victory-hle`'s
//!   `ringhook`): the state's bump pointer (`+0x90`) and bytes left
//!   (`+0x98`); allocations go down, so the part written is `[top, end)`
//!   of the chunk the state is in, and each time the top moves the part it
//!   moved over is a new span;
//! - the chunk pool's take: a chunk's base (`node + 0x10`) and usable
//!   length (the pool's chunk size less the tail record);
//! - the per-pass writer: the three thread-local arrays it fills, told by
//!   the counters it advances (`+0x910`, `+0x918`, `+0x91c`).
//!
//! Each span records the submission that read it, so a give-back (and a
//! reuse) before that submission's fence is counted: the GPU may still be
//! reading the chunk, and the book never treats the reused chunk as seen.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

const PAGE: usize = 4096;
/// Chunks kept: the ring's 27 MiB is 216 of 128 KiB, and the pools beside
/// it add a few; past this the oldest given-back one makes room.
const MAX_CHUNKS: usize = 1024;
/// Allocator states polled at a tell (one or two per context).
const MAX_STATES: usize = 32;
/// Spans of a chunk's moving top kept (a chunk lasts a few submissions).
const MAX_TOP_SPANS: usize = 32;
/// The writer's three arrays, as tags.
const ARRAY_COUNT: usize = 3;
/// Tags of the arrays in [`Chunk::arrays`].
pub const RECORDS: u8 = 0;
pub const WORDS: u8 = 1;
pub const TRANSFORMS: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Off,
    Check,
    Live,
}

static MODE: AtomicU8 = AtomicU8::new(0);

/// Sets the mode; [`Mode::Off`] makes every other call here a no-op.
pub fn set_mode(mode: Mode) {
    MODE.store(match mode {
        Mode::Off => 0,
        Mode::Check => 1,
        Mode::Live => 2,
    }, Ordering::Release);
}

victory_core::launch_var!(
    "VICTORY_RING_ORDER_TRACE",
    "0",
    "Log sampled ring generations, upload retirement and guest fence publication (diagnostics, with VICTORY_RING_BOOK=check)"
);

pub fn order_trace() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    cfg!(feature = "diagnostics")
        && *ON.get_or_init(|| std::env::var("VICTORY_RING_ORDER_TRACE").as_deref() == Ok("1"))
}

#[cfg(feature = "diagnostics")]
pub fn order_ticks() -> u64 {
    crate::timeline::ticks()
}

#[cfg(feature = "diagnostics")]
pub fn order_frame() -> u64 {
    crate::frame::current()
}

#[cfg(feature = "diagnostics")]
pub(crate) struct OrderRead {
    id: u64,
    chunk: usize,
    generation: u64,
    from: usize,
    to: usize,
}

#[cfg(feature = "diagnostics")]
impl OrderRead {
    pub(crate) fn log(&self, event: &'static str) {
        tracing::info!(
            target: "victory_gpu::ringbook",
            event,
            qpc = order_ticks(),
            frame = order_frame(),
            read_id = self.id,
            chunk = self.chunk,
            generation = self.generation,
            from = self.from,
            to = self.to,
            "ring order: submission upload"
        );
    }
}

/// A bounded sample of ranges read by the submission's upload commands.
/// This records an upload-copy observation, not an L0 live-read observation.
#[cfg(feature = "diagnostics")]
pub(crate) fn order_reads(
    dirty: &[(std::sync::Arc<crate::shadow::Shadow>, crate::shadow::DirtyRanges)],
) -> Vec<OrderRead> {
    if !order_trace() || !on() {
        return Vec::new();
    }
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let mut reads = Vec::new();
    with_book(|book| {
        'copies: for (shadow, ranges) in dirty {
            let start = shadow.span().0 as usize;
            for &(a, b) in ranges.iter() {
                let from = start.saturating_add(a);
                let to = start.saturating_add(b);
                let first = book.chunks.partition_point(|c| c.end <= from);
                for chunk in book.chunks[first..].iter().take_while(|c| c.base < to) {
                    if chunk.given_back {
                        continue;
                    }
                    reads.push(OrderRead {
                        id: NEXT.fetch_add(1, Ordering::Relaxed),
                        chunk: chunk.base,
                        generation: chunk.epoch,
                        from: from.max(chunk.base),
                        to: to.min(chunk.end),
                    });
                    if reads.len() >= 16 {
                        break 'copies;
                    }
                }
            }
        }
    });
    for read in &reads {
        read.log("upload_prepare");
    }
    reads
}

pub fn mode() -> Mode {
    match MODE.load(Ordering::Acquire) {
        1 => Mode::Check,
        2 => Mode::Live,
        _ => Mode::Off,
    }
}

/// The switch is on (`check` or `live`).
pub fn on() -> bool {
    MODE.load(Ordering::Relaxed) != 0
}

pub fn live() -> bool {
    MODE.load(Ordering::Relaxed) == 2
}

pub fn checking() -> bool {
    MODE.load(Ordering::Relaxed) == 1
}

/// What the book has seen, since [`reset`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Counters {
    /// Chunks booked (a take of a chunk in the ring).
    pub booked_spans: u64,
    /// Bytes named by a span (the allocator's moves and the writer's arrays).
    pub bytes_told: u64,
    /// Guard faults in booked memory no span named.
    pub tell_miss: u64,
    /// Refreshes that took the book's pages and did not ask the watch.
    pub asks_avoided: u64,
    /// Refreshes over booked memory that asked the watch (a miss, a
    /// degraded chunk, or no span at all).
    pub fallbacks: u64,
    /// Chunks given back to the pool.
    pub give_backs: u64,
    /// Chunks taken again while the book still held them.
    pub reuses: u64,
    /// Give-backs or reuses before the reading submission's fence.
    pub epoch_violations: u64,
    /// Allocator states polled.
    pub state_polls: u64,
    /// Writer calls taken over.
    pub writer_calls: u64,
    /// Ranges compared in `check`.
    pub check_pairs: u64,
    /// Pages the watch found written that the book did not name.
    pub ask_misses: u64,
    /// Pages the book named that the watch did not find written.
    pub over_told: u64,
    /// Guard faults a span did name.
    pub guard_hits: u64,
}

struct Chunk {
    base: usize,
    end: usize,
    /// The bump pointer as last seen (0: not seen yet).
    alloc_top: usize,
    /// The parts `[top, old top)` it moved over, each with the asking it
    /// was noted at.
    top_spans: Vec<(usize, usize, u64)>,
    /// Per array tag: its range in this chunk and the asking it grew at.
    arrays: Vec<(u8, usize, usize, u64)>,
    /// Guard faults here no span named.
    misses: u64,
    /// The submission that last read a span of it.
    reader: u64,
    given_back: bool,
    /// A span list overflowed: the book is not trusted for it.
    degraded: bool,
    epoch: u64,
}

impl Chunk {
    fn new(base: usize, end: usize, epoch: u64) -> Chunk {
        Chunk {
            base,
            end,
            alloc_top: 0,
            top_spans: Vec::new(),
            arrays: Vec::new(),
            misses: 0,
            reader: 0,
            given_back: false,
            degraded: false,
            epoch,
        }
    }

    fn holds(&self, from: usize, to: usize) -> bool {
        self.base <= from && to <= self.end
    }

    fn contains(&self, at: usize) -> bool {
        at >= self.base && at < self.end
    }

    fn names(&self, at: usize) -> bool {
        self.top_spans.iter().any(|&(from, to, _)| at >= from && at < to)
            || self.arrays.iter().any(|&(_, from, to, _)| at >= from && at < to)
    }

    /// The pages of `[from, to)` a span names, each with the asking its
    /// write was noted at (the highest, where two name one).
    fn pages(&self, from: usize, to: usize) -> Vec<(usize, u64)> {
        let mut pages: Vec<(usize, u64)> = Vec::new();
        let mut add = |a: usize, e: usize, seq: u64| {
            let (a, e) = (a.max(from), e.min(to));
            if a >= e {
                return;
            }
            for page in a / PAGE..=(e - 1) / PAGE {
                pages.push((page, seq));
            }
        };
        for &(a, e, seq) in &self.top_spans {
            add(a, e, seq);
        }
        for &(_, a, e, seq) in &self.arrays {
            add(a, e, seq);
        }
        // By page, the newest asking first, so the page keeps that one.
        pages.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        pages.dedup_by_key(|&mut (page, _)| page);
        pages
    }
}

#[derive(Default)]
struct Book {
    chunks: Vec<Chunk>,
    states: Vec<usize>,
    epoch: u64,
    counters: Counters,
}

static BOOK: Mutex<Option<Book>> = Mutex::new(None);
static TELLS: AtomicU64 = AtomicU64::new(0);

fn with_book<T>(f: impl FnOnce(&mut Book) -> T) -> T {
    let mut guard = BOOK.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(Book::default))
}

/// [`crate::watch`]'s asking number, the stamp a write is noted at, so a
/// page copied at one asking and written at a later one is copied again.
fn asking() -> u64 {
    crate::watch::asking_now()
}

/// The submission whose preparation is asking (the one being built).
fn reader_now() -> u64 {
    #[cfg(test)]
    if let Some(reader) = test_reader() {
        return reader;
    }
    crate::host::submissions().0
}

/// The newest submission all before which have finished.
fn finished_now() -> u64 {
    #[cfg(test)]
    if let Some(finished) = test_finished() {
        return finished;
    }
    crate::host::submissions().1
}

#[cfg(test)]
static TEST_READER: AtomicU64 = AtomicU64::new(u64::MAX);
#[cfg(test)]
static TEST_FINISHED: AtomicU64 = AtomicU64::new(u64::MAX);

#[cfg(test)]
fn test_reader() -> Option<u64> {
    match TEST_READER.load(Ordering::Relaxed) {
        u64::MAX => None,
        n => Some(n),
    }
}

#[cfg(test)]
fn test_finished() -> Option<u64> {
    match TEST_FINISHED.load(Ordering::Relaxed) {
        u64::MAX => None,
        n => Some(n),
    }
}

/// Test control: the reading submission the book records, and the finished
/// watermark a give-back is judged against.
#[cfg(test)]
pub fn set_submissions_for_test(reader: Option<u64>, finished: Option<u64>) {
    TEST_READER.store(reader.unwrap_or(u64::MAX), Ordering::Relaxed);
    TEST_FINISHED.store(finished.unwrap_or(u64::MAX), Ordering::Relaxed);
}

/// The counters so far.
pub fn counters() -> Counters {
    with_book(|book| book.counters)
}

/// Empties the book and the counters (tests; a run never asks).
pub fn reset() {
    set_mode(Mode::Off);
    *BOOK.lock().unwrap_or_else(|e| e.into_inner()) = None;
    TELLS.store(0, Ordering::Relaxed);
    #[cfg(test)]
    set_submissions_for_test(None, None);
}

fn find_by_base(book: &Book, base: usize) -> Option<usize> {
    book.chunks.binary_search_by_key(&base, |chunk| chunk.base).ok()
}

/// The chunk that holds `at`, if any (the chunks are kept in base order).
fn find_at(book: &Book, at: usize) -> Option<usize> {
    let index = book.chunks.partition_point(|chunk| chunk.end <= at);
    book.chunks.get(index).filter(|chunk| chunk.contains(at)).map(|_| index)
}

/// The one chunk that holds the whole of `[from, to)`, if any.
fn find_holding(book: &Book, from: usize, to: usize) -> Option<usize> {
    let index = book.chunks.partition_point(|chunk| chunk.end <= from);
    book.chunks.get(index).filter(|chunk| chunk.holds(from, to)).map(|_| index)
}

/// Books a chunk taken from the pool: `[base, base + len)`, `len` its usable
/// bytes (the pool's chunk less its tail record). A take of a chunk the book
/// still holds is a reuse; if its reader has not finished, that is counted.
pub fn chunk_taken(base: u64, len: u64) {
    if !on() {
        return;
    }
    let (base, len) = (base as usize, len as usize);
    if base == 0 || len == 0 {
        return;
    }
    with_book(|book| {
        let epoch = book.epoch + 1;
        book.epoch = epoch;
        if let Some(at) = find_by_base(book, base) {
            let reader = book.chunks[at].reader;
            let was_live = !book.chunks[at].given_back;
            book.counters.reuses += 1;
            // A chunk given back already counted its reader there; a take
            // without one is the reuse that would be the violation.
            if was_live && reader != 0 && reader > finished_now() {
                book.counters.epoch_violations += 1;
            }
            book.chunks[at] = Chunk::new(base, base + len, epoch);
        } else {
            if book.chunks.len() >= MAX_CHUNKS {
                // Make room: the first given-back chunk, else the oldest.
                let at = book
                    .chunks
                    .iter()
                    .position(|chunk| chunk.given_back)
                    .unwrap_or(0);
                book.chunks.remove(at);
            }
            let at = book.chunks.partition_point(|chunk| chunk.base < base);
            book.chunks.insert(at, Chunk::new(base, base + len, epoch));
        }
        book.counters.booked_spans += 1;
        #[cfg(feature = "diagnostics")]
        if order_trace() {
            tracing::info!(qpc = order_ticks(), frame = order_frame(), chunk = base, generation = epoch, len, "ring order: take");
        }
    });
}

/// Whether `[from, to)` overlaps a chunk the book holds: the upload ring's
/// memory, which our list translation reads (its descriptor tables). A
/// placement in CPU-mapped card memory (`crate::home`) asks this; with the
/// book off there is no profile and `false` says nothing.
pub fn booked_overlaps(from: usize, to: usize) -> bool {
    if !on() || from >= to {
        return false;
    }
    with_book(|book| book.chunks.iter().any(|chunk| chunk.base < to && from < chunk.end))
}

/// Marks a chunk reusable. If the submission that read it has not finished,
/// the GPU may still be reading it: counted, and the book never treats the
/// reuse as seen (a take resets the chunk).
pub fn chunk_given_back(base: u64) {
    if !on() {
        return;
    }
    let base = base as usize;
    with_book(|book| {
        let Some(at) = find_by_base(book, base) else {
            return;
        };
        let reader = book.chunks[at].reader;
        if reader != 0 && reader > finished_now() {
            book.counters.epoch_violations += 1;
        }
        book.chunks[at].given_back = true;
        book.counters.give_backs += 1;
        #[cfg(feature = "diagnostics")]
        if order_trace() {
            tracing::info!(qpc = order_ticks(), frame = order_frame(), chunk = base, generation = book.chunks[at].epoch, "ring order: give back");
        }
    });
}

/// The allocator's slow path, after it returned: its state (`rcx` at the
/// entry, the bump allocator's `[state+0x90]` top and `[state+0x98]` bytes
/// left read by the hook). The state is remembered and polled at each tell.
pub fn allocator_state(state: u64, top: u64, left: u32) {
    if !on() {
        return;
    }
    let (state, top, left) = (state as usize, top as usize, left as usize);
    if state == 0 || top == 0 {
        return;
    }
    let base = top.saturating_sub(left);
    with_book(|book| {
        if !book.states.contains(&state) {
            if book.states.len() >= MAX_STATES {
                return;
            }
            book.states.push(state);
        }
        if let Some(at) = find_by_base(book, base) {
            observe_top(book, at, top);
        }
    });
}

/// Records that `top` is the state's bump pointer now: the part it moved
/// over since the last look is written.
fn observe_top(book: &mut Book, at: usize, top: usize) {
    let seq = asking();
    let chunk = &mut book.chunks[at];
    if chunk.alloc_top == 0 {
        if top < chunk.end {
            if chunk.top_spans.len() >= MAX_TOP_SPANS {
                chunk.degraded = true;
            } else {
                chunk.top_spans.push((top, chunk.end, seq));
                book.counters.bytes_told += (chunk.end - top) as u64;
            }
        }
        chunk.alloc_top = top;
    } else if top < chunk.alloc_top {
        if chunk.top_spans.len() >= MAX_TOP_SPANS {
            chunk.degraded = true;
        } else {
            chunk.top_spans.push((top, chunk.alloc_top, seq));
            book.counters.bytes_told += (chunk.alloc_top - top) as u64;
        }
        chunk.alloc_top = top;
    }
}

/// The per-pass writer's three arrays, what moved: `(tag, from, to)` per
/// array, in its address space. A range is split at chunk boundaries; a
/// piece already held for that array is widened (the array is appended to).
pub fn writer_left(ranges: &[(u8, u64, u64)]) {
    if !on() {
        return;
    }
    let seq = asking();
    with_book(|book| {
        book.counters.writer_calls += 1;
        for &(tag, from, to) in ranges {
            let (mut at, to) = (from as usize, to as usize);
            if at >= to {
                continue;
            }
            while at < to {
                let Some(index) = find_at(book, at) else {
                    break;
                };
                let piece_end = to.min(book.chunks[index].end);
                if piece_end <= at {
                    break;
                }
                add_array(book, index, tag, at, piece_end, seq);
                at = piece_end;
            }
        }
    });
}

fn add_array(book: &mut Book, at: usize, tag: u8, from: usize, to: usize, seq: u64) {
    let chunk = &mut book.chunks[at];
    let old = chunk
        .arrays
        .iter()
        .find(|entry| entry.0 == tag)
        .map(|entry| entry.2 - entry.1);
    if let Some(entry) = chunk.arrays.iter_mut().find(|entry| entry.0 == tag) {
        entry.1 = entry.1.min(from);
        entry.2 = entry.2.max(to);
        entry.3 = entry.3.max(seq);
    } else if chunk.arrays.len() < ARRAY_COUNT {
        chunk.arrays.push((tag, from, to, seq));
    } else {
        chunk.degraded = true;
        return;
    }
    let new = chunk
        .arrays
        .iter()
        .find(|entry| entry.0 == tag)
        .map_or(0, |entry| entry.2 - entry.1);
    book.counters.bytes_told += (new - old.unwrap_or(0)) as u64;
}

#[cfg(test)]
fn label(tag: u8) -> &'static str {
    match tag {
        RECORDS => "records",
        WORDS => "words",
        TRANSFORMS => "transforms",
        _ => "?",
    }
}

/// Polls the remembered allocator states, once per submission being built:
/// what each state's top moved over since the last tell is written. The
/// book's lock is not held while the title's memory is read.
pub fn tell() {
    if !on() {
        return;
    }
    let submission = reader_now();
    if !cfg!(test) && submission != 0 {
        // One tell per submission: its preparation asks once.
        static LAST: AtomicU64 = AtomicU64::new(u64::MAX);
        if LAST.load(Ordering::Relaxed) == submission {
            return;
        }
        LAST.store(submission, Ordering::Relaxed);
    }
    let states = with_book(|book| book.states.clone());
    for state in states {
        // SAFETY: a state the allocator's slow path took; its top and bytes
        // left live at +0x90 and +0x98 for the context's life.
        let top = unsafe { ((state + 0x90) as *const u64).read_unaligned() } as usize;
        // SAFETY: as above.
        let left = unsafe { ((state + 0x98) as *const u32).read_unaligned() } as usize;
        if top == 0 {
            continue;
        }
        let base = top.saturating_sub(left);
        with_book(|book| {
            book.counters.state_polls += 1;
            if let Some(at) = find_by_base(book, base) {
                observe_top(book, at, top);
            }
        });
    }
    let tells = TELLS.fetch_add(1, Ordering::Relaxed) + 1;
    if tells % 512 == 0 {
        let counters = counters();
        tracing::info!(
            booked = counters.booked_spans,
            told_bytes = counters.bytes_told,
            tell_miss = counters.tell_miss,
            asks_avoided = counters.asks_avoided,
            fallbacks = counters.fallbacks,
            give_backs = counters.give_backs,
            reuses = counters.reuses,
            epoch_violations = counters.epoch_violations,
            state_polls = counters.state_polls,
            writer_calls = counters.writer_calls,
            "the ring book (VICTORY_RING_BOOK): spans told, misses, asks avoided, epochs"
        );
    }
}

/// A guard fault at `at`: the book's safety net. If a booked chunk holds
/// the address and no span names it, that chunk is marked missed and the
/// live path stops taking it (the watch is asked for it again).
pub fn note_guard_write(at: u64) {
    if !on() {
        return;
    }
    let at = at as usize;
    with_book(|book| {
        let Some(index) = find_at(book, at) else {
            return;
        };
        if book.chunks[index].names(at) {
            book.counters.guard_hits += 1;
            // A fault inside a named span is a late write the span did not
            // carry; mark the chunk missed so live falls back (REVIEW-1 P0-2).
            book.chunks[index].misses += 1;
        } else {
            book.chunks[index].misses += 1;
            book.counters.tell_miss += 1;
        }
    });
}

/// `live`: the written set of `[from, to)` from the book, if the whole
/// range lies in one booked chunk with no miss and at least one span; the
/// asking to copy them at. `None`: ask the watch (the safety net).
pub fn live_pages(from: usize, to: usize) -> Option<(u64, Vec<(usize, u64)>)> {
    if mode() != Mode::Live || from >= to {
        return None;
    }
    // Only while the range is guarded: a write the book did not name faults
    // and marks the chunk missed. (Open pages are the watch's to re-arm.)
    let guarded = cfg!(test) || crate::watch::guarded_all(from, to);
    // Full-page coverage only: a partial 4 KiB page shared with another buffer
    // can take a late write the span does not name (REVIEW-1 P0-2).
    if from % 4096 != 0 || to % 4096 != 0 {
        return None;
    }
    with_book(|book| {
        let index = find_holding(book, from, to)?;
        let chunk = &book.chunks[index];
        if !guarded {
            book.counters.fallbacks += 1;
            return None;
        }
        if chunk.given_back || chunk.degraded || chunk.misses > 0 {
            book.counters.fallbacks += 1;
            return None;
        }
        let pages = chunk.pages(from, to);
        if pages.is_empty() {
            // Nothing named here: the watch's word is not ours to give.
            book.counters.fallbacks += 1;
            return None;
        }
        let reader = reader_now();
        book.counters.asks_avoided += 1;
        book.chunks[index].reader = reader;
        Some((asking(), pages))
    })
}

/// `check`: compares the book's pages with the write watch's for a refresh
/// that lies in one booked chunk. Nothing changes.
pub fn check_range(from: usize, to: usize, watch: &[(usize, u64)]) {
    if !checking() {
        return;
    }
    with_book(|book| {
        let Some(index) = find_holding(book, from, to) else {
            return;
        };
        let named = book.chunks[index].pages(from, to);
        book.counters.check_pairs += 1;
        for &(page, _) in watch {
            if page * PAGE < to && (page + 1) * PAGE > from && !named.iter().any(|&(p, _)| p == page) {
                book.counters.ask_misses += 1;
            }
        }
        for &(page, _) in &named {
            if !watch.iter().any(|&(p, _)| p == page) {
                book.counters.over_told += 1;
            }
        }
    });
}

/// A name for the counters' line (tests and logs).
pub fn summary() -> String {
    let c = counters();
    format!(
        "booked {} told {}B miss {} avoided {} fallback {} back {} reuse {} epoch {} polls {} writer {} check {} ask-miss {} over {}",
        c.booked_spans,
        c.bytes_told,
        c.tell_miss,
        c.asks_avoided,
        c.fallbacks,
        c.give_backs,
        c.reuses,
        c.epoch_violations,
        c.state_polls,
        c.writer_calls,
        c.check_pairs,
        c.ask_misses,
        c.over_told,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn fresh(mode: Mode) -> std::sync::MutexGuard<'static, ()> {
        let guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        set_mode(mode);
        guard
    }

    #[test]
    fn off_changes_nothing() {
        let _g = fresh(Mode::Off);
        chunk_taken(0x100000, 0x20000);
        allocator_state(0x200000, 0x101000, 0x1000);
        writer_left(&[(RECORDS, 0x100100, 0x100200)]);
        note_guard_write(0x100500);
        tell();
        assert_eq!(live_pages(0x100000, 0x101000), None);
        let c = counters();
        assert_eq!(c.booked_spans + c.bytes_told + c.tell_miss + c.asks_avoided, 0);
    }

    #[test]
    fn booked_overlaps_names_the_rings_chunks() {
        let _g = fresh(Mode::Live);
        let base: usize = 0x100000;
        chunk_taken(base as u64, 0x20000);
        assert!(booked_overlaps(base, base + 0x1000), "a chunk the book holds");
        assert!(booked_overlaps(base - 0x1000, base + 1), "overlapping its first byte");
        assert!(!booked_overlaps(base + 0x20000, base + 0x21000), "past its end");
        assert!(!booked_overlaps(base + 0x100, base + 0x100), "an empty range");
        set_mode(Mode::Off);
        assert!(!booked_overlaps(base, base + 0x1000), "with the book off there is no profile to name the ring");
    }

    #[test]
    fn a_told_span_is_the_written_set() {
        let _g = fresh(Mode::Live);
        let base: usize = 0x100000;
        chunk_taken(base as u64, 0x20000);
        set_submissions_for_test(Some(7), Some(7));
        allocator_state(0x200000, (base + 0x10000) as u64, 0x10000);
        writer_left(&[(RECORDS, (base + 0x100) as u64, (base + 0x200) as u64)]);
        let (now, pages) = live_pages(base, base + 0x20000).expect("the book names it");
        assert!(now > 0);
        assert!(pages.iter().any(|&(p, _)| p == (base + 0x10000) / PAGE));
        assert!(pages.iter().any(|&(p, _)| p == (base + 0x100) / PAGE));
        assert_eq!(counters().asks_avoided, 1);
    }

    #[test]
    fn a_miss_falls_back_to_the_watch() {
        let _g = fresh(Mode::Live);
        let base: usize = 0x100000;
        chunk_taken(base as u64, 0x20000);
        set_submissions_for_test(Some(7), Some(7));
        allocator_state(0x200000, (base + 0x10000) as u64, 0x10000);
        // A guard fault the book did not name.
        note_guard_write((base + 0x500) as u64);
        assert_eq!(counters().tell_miss, 1);
        assert_eq!(live_pages(base, base + 0x20000), None);
        assert_eq!(counters().fallbacks, 1);
    }

    #[test]
    fn a_give_back_before_the_readers_fence_is_counted() {
        let _g = fresh(Mode::Live);
        let base: usize = 0x100000;
        chunk_taken(base as u64, 0x20000);
        set_submissions_for_test(Some(9), Some(9));
        allocator_state(0x200000, (base + 0x10000) as u64, 0x10000);
        assert!(live_pages(base, base + 0x20000).is_some());
        // The reader is 9 and only 8 has finished.
        set_submissions_for_test(Some(9), Some(8));
        chunk_given_back(base as u64);
        assert_eq!(counters().give_backs, 1);
        assert_eq!(counters().epoch_violations, 1);
    }

    #[test]
    fn a_reuse_before_the_reading_submission_finished_is_counted() {
        let _g = fresh(Mode::Live);
        let base: usize = 0x100000;
        chunk_taken(base as u64, 0x20000);
        set_submissions_for_test(Some(9), Some(9));
        allocator_state(0x200000, (base + 0x10000) as u64, 0x10000);
        assert!(live_pages(base, base + 0x20000).is_some());
        set_submissions_for_test(Some(9), Some(7));
        chunk_taken(base as u64, 0x20000);
        assert_eq!(counters().reuses, 1);
        assert_eq!(counters().epoch_violations, 1);
        // The reuse reset the chunk: its old spans are not read as seen.
        assert_eq!(live_pages(base, base + 0x20000), None);
    }

    #[test]
    fn the_tell_records_where_the_top_moved() {
        let _g = fresh(Mode::Live);
        let base: usize = 0x100000;
        chunk_taken(base as u64, 0x20000);
        set_submissions_for_test(Some(1), Some(1));
        // A state of the test's: top at +0x90, bytes left at +0x98.
        #[repr(C)]
        struct State {
            pad: [u8; 0x90],
            top: u64,
            left: u32,
            tail: u32,
        }
        let mut state = State { pad: [0; 0x90], top: (base + 0x18000) as u64, left: 0x18000, tail: 0 };
        let state_at = &mut state as *mut State as u64;
        allocator_state(state_at, state.top, state.left);
        // Nothing yet: the first look names [top, end).
        let (_, pages) = live_pages(base, base + 0x20000).expect("the first span");
        assert!(pages.iter().any(|&(p, _)| p == (base + 0x18000) / PAGE));
        // The top moves down: only the part it moved over is new.
        state.top = (base + 0x10000) as u64;
        state.left = 0x10000;
        tell();
        set_submissions_for_test(Some(2), Some(2));
        let (_, pages) = live_pages(base, base + 0x20000).expect("the moved part");
        assert!(pages.iter().any(|&(p, _)| p == (base + 0x10000) / PAGE));
        assert!(pages.iter().any(|&(p, _)| p == (base + 0x18000) / PAGE));
    }

    #[test]
    fn a_chunk_given_back_is_not_read_live() {
        let _g = fresh(Mode::Live);
        let base: usize = 0x100000;
        chunk_taken(base as u64, 0x20000);
        set_submissions_for_test(Some(1), Some(1));
        allocator_state(0x200000, (base + 0x10000) as u64, 0x10000);
        chunk_given_back(base as u64);
        assert_eq!(live_pages(base, base + 0x20000), None);
    }

    #[test]
    fn check_compares_the_book_with_the_watch() {
        let _g = fresh(Mode::Check);
        let base: usize = 0x100000;
        chunk_taken(base as u64, 0x20000);
        set_submissions_for_test(Some(1), Some(1));
        allocator_state(0x200000, (base + 0x10000) as u64, 0x10000);
        // The watch found the page at +0x10000 and one the book missed (+0x500
// lies below the top the book's first span starts at).
        let watch = [(base + 0x10000) / PAGE, (base + 0x500) / PAGE]
            .map(|page| (page, 1));
        check_range(base, base + 0x20000, &watch);
        let c = counters();
        assert_eq!(c.check_pairs, 1);
        assert_eq!(c.ask_misses, 1);
        // Nothing was avoided in check mode.
        assert_eq!(live_pages(base, base + 0x20000), None);
    }

    #[test]
    fn an_inside_span_fault_marks_the_chunk_missed() {
        let _g = fresh(Mode::Live);
        let base: usize = 0x100000;
        chunk_taken(base as u64, 0x20000);
        set_submissions_for_test(Some(1), Some(1));
        writer_left(&[(RECORDS, (base + 0x1000) as u64, (base + 0x2000) as u64)]);
        // A guard fault inside a named span is a late write: mark missed (P0-2).
        note_guard_write((base + 0x1500) as u64);
        assert_eq!(live_pages(base, base + 0x20000), None);
    }

    #[test]
    fn a_partial_page_range_is_refused() {
        let _g = fresh(Mode::Live);
        let base: usize = 0x100000;
        chunk_taken(base as u64, 0x20000);
        set_submissions_for_test(Some(1), Some(1));
        writer_left(&[(RECORDS, (base + 0x1000) as u64, (base + 0x2000) as u64)]);
        assert_eq!(live_pages(base + 0x100, base + 0x2000), None);
        assert!(live_pages(base, base + 0x2000).is_some());
    }

    #[test]
    fn the_three_arrays_are_three_tags() {
        let _g = fresh(Mode::Live);
        let base: usize = 0x100000;
        chunk_taken(base as u64, 0x20000);
        set_submissions_for_test(Some(1), Some(1));
        writer_left(&[
            (RECORDS, (base + 0x100) as u64, (base + 0x200) as u64),
            (WORDS, (base + 0x1000) as u64, (base + 0x1040) as u64),
            (TRANSFORMS, (base + 0x2000) as u64, (base + 0x2060) as u64),
        ]);
        // The same arrays grow again: still one span each.
        writer_left(&[
            (RECORDS, (base + 0x200) as u64, (base + 0x300) as u64),
            (WORDS, (base + 0x1040) as u64, (base + 0x1080) as u64),
            (TRANSFORMS, (base + 0x2060) as u64, (base + 0x20c0) as u64),
        ]);
        assert_eq!(label(RECORDS), "records");
        let (_, pages) = live_pages(base, base + 0x20000).expect("the arrays");
        for at in [0x100, 0x2f0, 0x1000, 0x1070, 0x2000, 0x20b0] {
            assert!(pages.iter().any(|&(p, _)| p == (base + at) / PAGE), "{at:x}");
        }
    }
}
