//! Which title memory the title wrote since a host copy took it (decision
//! 0007, "Copies of title memory"). The runtime reserves title GPU memory
//! with write watching (`victory-hle` xmem), so the kernel keeps a dirty bit
//! per 4 KiB page; asking for a range's written pages also clears them. Host
//! copies of the same memory can overlap (nested buffers, textures in
//! buffers), so what one asks is kept here for the others: a journal of
//! each page's last write, numbered by the asking.
//!
//! Physical-page views (xmem's sections) cannot be write-watched. There a
//! copy leaves each 64 KiB block it took read-only, and our vectored handler
//! takes the first write to it: it notes the block as written and gives the
//! write access back. The runtime tells us when it maps or unmaps views
//! ([`title_memory_remapped`]), which resets their protection. Blocks found
//! wholly uncommitted are skipped while they remain so; one query can
//! confirm a whole region, including ordinary reservations between views.
//!
//! The title shows one physical page at several addresses, and writes it
//! through one while the card reads it at another. So a block is clean, and
//! known by its bit, only while every view of its page is read-only
//! ([`cover`]): a write through any of them faults, opens them all and takes
//! clean and bit from all of them ([`open`]). A view mapped anew of a page
//! that is guarded elsewhere has the others looked at again
//! ([`views_mapped`]). What we write ourselves is told at one address and
//! counts at all ([`writing`], [`landed_beside`], [`wrote`]). Not so for a
//! page shown in more than [`MANY_VIEWS`] places (what the title shows where
//! it has nothing). `VICTORY_VIEW_GUARD=0`: each address for itself, as
//! before.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Bound, RangeBounds};
use std::sync::{Condvar, Mutex, RwLock};

/// The unit tracked and copied: 64 KiB, the console's page (the kernel's
/// 4 KiB pages fold into it). Finer units made the checks of the world's
/// big buffers cost more than the copies they saved.
pub(crate) const PAGE: usize = 64 << 10;
/// The kernel's page, the unit of its answers.
const KERNEL_PAGE: usize = 4096;

/// The parts of a page.
const PARTS: usize = PAGE / KERNEL_PAGE;
/// All of them.
const WHOLE: u16 = u16::MAX;

/// Whether the parts of a page that the kernel names are kept, and a refresh
/// copies those (`VICTORY_PAGE_PARTS=0`: the 64 KiB page, as before).
///
/// The kernel says which 4 KiB pages were written, and a copy took the 64 KiB
/// around each: 29 MB a frame written so were most of 114 MB copied, and as
/// much sent up and hashed again on the card (session play-1125-0203, run
/// cpu-2). What is checked is as before, a page.
fn parts_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PAGE_PARTS").is_none_or(|v| v != "0"))
}

impl Journal {
    /// Page `page` was found written by asking `now`: the parts in `parts`
    /// (a bit each). The asking that found it written before (0: none).
    fn note(&mut self, page: usize, parts: u16, now: u64) -> u64 {
        let before = self.written.insert(page, now).unwrap_or(0);
        if parts == WHOLE || !parts_on() {
            self.parts.remove(&page);
            return before;
        }
        let all = self.parts.entry(page).or_insert([before; PARTS]);
        for (k, at) in all.iter_mut().enumerate() {
            if parts >> k & 1 != 0 {
                *at = now;
            }
        }
        before
    }

    /// [`Journal::note`], or into [`EPOCHS`] where the notes are kept there
    /// (the journal is held for writing, and the caller counted in on the
    /// page's leaf: [`epochs_noting`]).
    fn note_any(&mut self, page: usize, parts: u16, now: u64) -> u64 {
        if on_locked(self) {
            return EPOCHS.note(page, epochs_parts(parts), now);
        }
        self.note(page, parts, now)
    }

    /// The parts of `page` written by an asking after `taken`.
    fn parts_since(&self, page: usize, taken: u64) -> u16 {
        match self.parts.get(&page) {
            Some(all) => all.iter().enumerate().filter(|(_, at)| **at > taken).fold(0, |m, (k, _)| m | 1 << k),
            None => WHOLE,
        }
    }
}

/// Of the pages of a copy that were written after it took them (page number,
/// the asking it took the page at): the parts to take again, a bit for each
/// 4 KiB, in the same order.
pub(crate) fn parts_written(pages: &[(usize, u64)]) -> Vec<u16> {
    if epochs_on() {
        return pages.iter().map(|&(page, taken)| EPOCHS.parts_since(page, taken)).collect();
    }
    let j = journal();
    if on_locked(&j) {
        drop(j);
        return pages.iter().map(|&(page, taken)| EPOCHS.parts_since(page, taken)).collect();
    }
    pages.iter().map(|&(page, taken)| j.parts_since(page, taken)).collect()
}

/// Numbers the askings; 0 is "never". Counted up with the journal held
/// (shared will do: what notes an answer holds it alone), or, with
/// `written_epochs`, by a writer counted in on the leaves it notes into
/// ([`EPOCHS`]).
static ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn next_asking() -> u64 {
    // Sequentially consistent (the same instruction as before on x86): with
    // `written_epochs` what a writer did before its number is seen by a
    // reader that took a higher one.
    ASKED.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
}

/// A number of the same series as an asking's, for a write stamped outside
/// one (`crate::ringbook`): a page copied at an earlier number is copied
/// again after it.
pub(crate) fn asking_now() -> u64 {
    next_asking()
}

/// The journal's page notes with the live switch `written_epochs`
/// (`crate::epochs`, after trustno1-coder/VIctory-NVIDIA #3756): read and
/// noted without the journal's lock. Its `ahead`, `ahead_asked` and `kept`
/// stay under the lock.
static EPOCHS: crate::epochs::Table = crate::epochs::Table::new();

/// Even: the notes are in the journal's map (as before); odd: in [`EPOCHS`].
/// Changed only with the journal held for writing ([`epochs_follow`]), so
/// stable for whoever holds the journal.
static EPOCHS_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Whether the launch value of `written_epochs` was taken up.
static EPOCHS_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The launch value of `written_epochs` is taken up at the first use of the
/// journal (by whoever finds it free: no wait, so callable with nothing of
/// the journal held by this thread or not).
fn epochs_start() {
    use std::sync::atomic::Ordering::{Acquire, Release};
    if EPOCHS_STARTED.load(Acquire) {
        return;
    }
    if let Ok(mut j) = JOURNAL.try_write()
        && !EPOCHS_STARTED.load(Acquire)
    {
        epochs_follow(&mut j);
        EPOCHS_STARTED.store(true, Release);
    }
}

/// Whether the notes are in [`EPOCHS`] now (for a reader or writer that
/// holds nothing of the journal: it may change just after).
fn epochs_on() -> bool {
    epochs_start();
    EPOCHS_GEN.load(std::sync::atomic::Ordering::SeqCst) & 1 == 1
}

/// [`epochs_on`] for one that holds the journal (shared or alone): stable.
fn on_locked(_held: &Journal) -> bool {
    EPOCHS_GEN.load(std::sync::atomic::Ordering::Relaxed) & 1 == 1
}

/// What a note's parts are kept as: all of them unless the parts are
/// ([`parts_on`]), as [`Journal::note`] does.
fn epochs_parts(parts: u16) -> u16 {
    if parts_on() { parts } else { WHOLE }
}

/// For one that holds the journal alone and is about to take a number and
/// note `pages`: with the notes in [`EPOCHS`], counts it in on their leaves.
fn epochs_noting(held: &Journal, pages: impl Iterator<Item = usize>) -> Option<crate::epochs::Noting<'static>> {
    on_locked(held).then(|| EPOCHS.noting(pages))
}

/// For one that holds nothing of the journal and is about to take a number
/// and note `pages`: with the notes in [`EPOCHS`], counts it in on their
/// leaves and makes sure they stay there; `None`: the journal's lock is
/// needed.
fn epochs_noting_free(pages: impl Iterator<Item = usize>) -> Option<crate::epochs::Noting<'static>> {
    use std::sync::atomic::Ordering::SeqCst;
    if !epochs_on() {
        return None;
    }
    let at = EPOCHS_GEN.load(SeqCst);
    if at & 1 == 0 {
        return None;
    }
    let noting = EPOCHS.noting(pages);
    // A change of mode says so before it waits for writers counted in: seen
    // here, or this one is waited for.
    (EPOCHS_GEN.load(SeqCst) == at).then_some(noting)
}

/// Since the last frame line, with `written_epochs`: answers and notes made
/// without the journal's lock, leaves waited for (notes under way), the
/// nanoseconds of it, quick answers given up on for a note under way,
/// changes of where the notes are kept.
#[cfg(feature = "diagnostics")]
static EPOCH_STATS: [std::sync::atomic::AtomicU64; 6] = [const { std::sync::atomic::AtomicU64::new(0) }; 6];

#[cfg_attr(not(feature = "diagnostics"), allow(unused_variables))]
fn epoch_stat(what: usize, n: u64) {
    #[cfg(feature = "diagnostics")]
    if n != 0 {
        EPOCH_STATS[what].fetch_add(n, std::sync::atomic::Ordering::Relaxed);
    }
}

fn epoch_waits(waits: crate::epochs::Waits) {
    epoch_stat(2, waits.waited);
    epoch_stat(3, waits.ns);
    epoch_stat(4, waits.gave_up);
    for (i, n) in [waits.waited, waits.ns, waits.gave_up].into_iter().enumerate() {
        if n != 0 {
            EPOCH_WAITS[i].fetch_add(n, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// Since the last frame line, with `written_epochs`, in every build (the
/// host's frame lines, [`epochs_line`]): leaves waited for (notes under
/// way), the nanoseconds of it, quick answers given up on for a note under
/// way, changes of where the notes are kept. Counted only where a read
/// waited or gave up, and at a change: nothing on the way of an answer or a
/// note that met none (those are [`EPOCH_STATS`]', with diagnostics).
static EPOCH_WAITS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// For the host's frame lines, in every build: what readers waited for
/// notes under way with `written_epochs` ([`EPOCH_WAITS`], taken). `None`
/// with the notes in the map and nothing counted (the switch at 0).
pub(crate) fn epochs_line(frames: f64) -> Option<String> {
    use std::sync::atomic::Ordering::Relaxed;
    let on = EPOCHS_GEN.load(Relaxed) & 1 == 1;
    let now: [u64; 4] = std::array::from_fn(|i| EPOCH_WAITS[i].swap(0, Relaxed));
    (on || now.iter().any(|&n| n != 0)).then(|| epochs_part(on, now, frames))
}

fn epochs_part(on: bool, [waited, ns, gave_up, changes]: [u64; 4], frames: f64) -> String {
    let per = |n: u64| n as f64 / frames.max(1.0);
    format!(
        "written_epochs {}, per frame, all threads: {:.1} waits for notes under way {:.3} ms, {:.1} quick answers given up; {changes} changes of where the notes are kept",
        u8::from(on),
        per(waited),
        per(ns) / 1e6,
        per(gave_up),
    )
}

/// The pages of `[first, last)` noted written and their last notes, from
/// [`EPOCHS`], with every note under a number taken before this was called.
fn epochs_list(first: usize, last: usize) -> Vec<(usize, u64)> {
    let mut waits = crate::epochs::Waits::default();
    let list = EPOCHS.list(first, last, &mut waits);
    epoch_waits(waits);
    list
}

/// [`taken_holds`] from [`EPOCHS`]: `false` (ask) where a note is under way.
fn epochs_holds(first: usize, last: usize, taken: &[u64], ranged: u64) -> bool {
    if !(ranged != 0 || taken.iter().all(|&at| at != 0)) {
        return false;
    }
    let mut waits = crate::epochs::Waits::default();
    let held = EPOCHS.scan(first, last, crate::epochs::Under::GiveUp, &mut waits, |page, write| write <= taken[page - first].max(ranged));
    epoch_waits(waits);
    held == Some(true)
}

/// With the journal held for writing: the notes go where the live switch
/// `written_epochs` says, and move there if they were in the other place.
/// (A writer in the table counted in before the change says so is waited
/// for; one after sees it. A reader that took a number before it reads
/// what it would have; one after takes the lock.)
fn epochs_follow(j: &mut Journal) {
    use std::sync::atomic::Ordering::{Relaxed, SeqCst};
    let on = EPOCHS_GEN.load(Relaxed) & 1 == 1;
    if crate::perf::written_epochs() == on {
        return;
    }
    let began = std::time::Instant::now();
    let mut pages = 0usize;
    if on {
        // To the map: said first, then the writers under way are waited for.
        EPOCHS_GEN.fetch_add(1, SeqCst);
        EPOCHS.settle_all();
        j.written.clear();
        j.parts.clear();
        EPOCHS.for_each_noted(|page, last, whole, parts| {
            pages += 1;
            j.written.insert(page, last);
            // A part's number is the larger of its own and the page's
            // whole-page number; all of them the last note: held whole.
            if let Some(parts) = parts.map(|parts| parts.map(|at| at.max(whole)))
                && parts.iter().any(|&at| at != last)
            {
                j.parts.insert(page, parts);
            }
        });
    } else {
        // To the table (nobody notes there now: the journal is held, and
        // the writers of the last time in it were waited for then).
        for (&page, &last) in &j.written {
            pages += 1;
            EPOCHS.put(page, last, j.parts.get(&page));
        }
        EPOCHS_GEN.fetch_add(1, SeqCst);
    }
    epoch_stat(5, 1);
    EPOCH_WAITS[3].fetch_add(1, Relaxed);
    tracing::info!(
        target: "victory_gpu::watch",
        "written_epochs {}: the write journal's notes of {pages} pages are now in {} ({} ms)",
        u8::from(!on),
        if on { "the map behind its lock" } else { "the table, read and noted without the lock" },
        began.elapsed().as_millis()
    );
}

/// A fresh asking's number and what the journal holds of `[first, last)`
/// (every note under a lower number), with nothing asked: [`writes`] for
/// memory whose writes are all noted.
fn journal_now(first: usize, last: usize) -> (u64, Vec<(usize, u64)>) {
    use std::sync::atomic::Ordering::SeqCst;
    let at = EPOCHS_GEN.load(SeqCst);
    if at & 1 == 1 {
        let now = next_asking();
        // Still in the table: a note in the map alone came after a change
        // that this would see, and has a higher number.
        if EPOCHS_GEN.load(SeqCst) == at {
            epoch_stat(0, 1);
            return (now, epochs_list(first, last));
        }
    }
    let j = journal();
    let now = next_asking();
    if on_locked(&j) {
        drop(j);
        return (now, epochs_list(first, last));
    }
    (now, j.written.range(first..last).map(|(&p, &w)| (p, w)).collect())
}

/// [`writes`] from a submission's asking that stands, if it holds `[first,
/// last)` (and the caller takes that: `standing`): its number and the pages.
fn answer_ahead(standing: bool, first: usize, last: usize) -> Option<(u64, Vec<(usize, u64)>)> {
    let j = journal();
    if !(standing && covers(&j.ahead, first, last)) {
        return None;
    }
    if on_locked(&j) {
        let at = j.ahead_asked;
        drop(j);
        epoch_stat(0, 1);
        return Some((at, epochs_list(first, last)));
    }
    Some((j.ahead_asked, j.written.range(first..last).map(|(&p, &w)| (p, w)).collect()))
}

/// Notes `pages` (page, parts) found written by a fresh asking, and gives its
/// number and what the journal then holds of `[first, last)`.
fn note_found(pages: &[(usize, u16)], first: usize, last: usize) -> (u64, Vec<(usize, u64)>) {
    if let Some(noting) = epochs_noting_free(pages.iter().map(|p| p.0)) {
        let now = next_asking();
        for &(page, parts) in pages {
            EPOCHS.note(page, epochs_parts(parts), now);
        }
        drop(noting);
        epoch_stat(1, 1);
        return (now, epochs_list(first, last));
    }
    let mut j = journal_mut();
    if on_locked(&j) {
        let noting = EPOCHS.noting(pages.iter().map(|p| p.0));
        let now = next_asking();
        for &(page, parts) in pages {
            EPOCHS.note(page, epochs_parts(parts), now);
        }
        drop(noting);
        drop(j);
        return (now, epochs_list(first, last));
    }
    let now = next_asking();
    for &(page, parts) in pages {
        j.note(page, parts, now);
    }
    (now, j.written.range(first..last).map(|(&p, &w)| (p, w)).collect())
}

/// The last note of `page` where the journal keeps it now (tests).
#[cfg(test)]
fn noted_at(page: usize) -> Option<u64> {
    let j = journal();
    if on_locked(&j) {
        return Some(EPOCHS.last(page)).filter(|&at| at != 0);
    }
    j.written.get(&page).copied()
}

/// Page ranges `(first, last)` of memory of ours that only its owner writes,
/// and whose owner tells every write ([`owner_wrote`]): the kernel is not
/// asked about them, the journal alone answers.
///
/// The arenas of title memory by address (`crate::memory`) are such memory:
/// 64 MiB each, 18-21 of them with the title's ray tracing on, and every
/// list that reaches them refreshes all of them whole. Asked of the kernel
/// that was 5-9 GB of page tables walked a frame, 6.5-11 ms of the
/// submitting thread (i7-13700K, the office and the boat of the opening;
/// the time follows the megabytes, not the number of askings), to find the
/// few pages `crate::memory` itself had just written.
static OWNED: RwLock<Vec<(usize, usize)>> = RwLock::new(Vec::new());

/// Whether memory of ours is taken out of the kernel's askings when its
/// owner tells its writes (`VICTORY_MEMORY_OWNED=0`: asked of the kernel, as
/// before).
fn owned_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MEMORY_OWNED").is_none_or(|v| v != "0"))
}

/// `[start, start + len)` (whole pages) is written by its owner alone from
/// here on, and every write of it is told with [`owner_wrote`], after the
/// bytes are in. Whether it was taken: if not, the kernel goes on answering.
pub(crate) fn own(start: usize, len: usize) -> bool {
    if !owned_on() || len == 0 || !start.is_multiple_of(PAGE) || !len.is_multiple_of(PAGE) {
        return false;
    }
    let mut owned = OWNED.write().unwrap_or_else(|e| e.into_inner());
    owned.push((start / PAGE, (start + len) / PAGE));
    true
}

/// [`own`] undone: the memory is given back.
pub(crate) fn disown(start: usize) {
    let mut owned = OWNED.write().unwrap_or_else(|e| e.into_inner());
    owned.retain(|r| r.0 != start / PAGE);
}

/// Whether the pages `[first, last)` lie in one range that is [`own`]ed.
fn owned(first: usize, last: usize) -> bool {
    let owned = OWNED.read().unwrap_or_else(|e| e.into_inner());
    owned.iter().any(|&(a, b)| a <= first && last <= b)
}

/// The owner of memory wrote `[at, at + len)` of it: noted as a write found
/// by an asking of its own, so the refreshes that follow copy it. For memory
/// that is not [`own`]ed this is [`wrote`].
///
/// Called after the bytes are in. A copy that began before them took its
/// asking's number before this one was counted, so it finds the pages
/// written since and takes them again; one that began after has the bytes.
pub(crate) fn owner_wrote(at: usize, len: usize) {
    if len == 0 {
        return;
    }
    let (first, last) = (at / PAGE, (at + len).div_ceil(PAGE));
    if !owned(first, last) {
        return wrote(at, len);
    }
    epochs_start();
    let mut j = journal_mut();
    let _noting = epochs_noting(&j, first..last);
    let now = next_asking();
    // As in `wrote`: what is copied from now on is copied after this write.
    if j.kept {
        j.ahead_asked = now;
    }
    for page in first..last {
        let (from, to) = (at.max(page * PAGE) - page * PAGE, (at + len).min((page + 1) * PAGE) - page * PAGE);
        let (a, b) = (from / KERNEL_PAGE, to.div_ceil(KERNEL_PAGE));
        let parts = if b - a >= PARTS { WHOLE } else { (((1u32 << (b - a)) - 1) << a) as u16 };
        j.note_any(page, parts, now);
    }
}

/// A title-memory range whose changed pages another subsystem needs to read.
pub(crate) struct Tracked {
    start: usize,
    end: usize,
    seen: Mutex<BTreeMap<usize, u64>>,
}

/// Tracks a runtime GPU-memory range, including physical-page views when
/// `views` is true. Other process memory is not tracked.
pub(crate) fn track(start: usize, len: usize, views: bool) -> Option<Tracked> {
    let end = start.checked_add(len)?;
    if len == 0 || writes(start, end, views).is_none() {
        return None;
    }
    Some(Tracked {
        start,
        end,
        seen: Mutex::default(),
    })
}

struct Journal {
    /// Page number → the asking that last found it written.
    written: BTreeMap<usize, u64>,
    /// The same for each of a page's sixteen parts ([`KERNEL_PAGE`]), where
    /// the parts are known ([`parts_on`]); a page that is not here was
    /// written whole, as far as anyone knows.
    parts: std::collections::HashMap<usize, [u64; PARTS], std::hash::BuildHasherDefault<PageHash>>,
    /// Page ranges asked ahead for a submission's refreshes ([`ask_ahead`])
    /// and the asking that did: `writes` answers for a range inside one
    /// from the journal, without another kernel call.
    ahead: Vec<(usize, usize)>,
    ahead_asked: u64,
    /// The ahead asking stands for a whole submission ([`ask_once`]): no
    /// other ahead asking is made, and `ahead` stays, until
    /// [`ask_once_end`].
    kept: bool,
    /// The noted reservations walked whole in the flush in force
    /// (`VICTORY_ASK_FLUSH=1` and a reservation noted, [`ask_by_res`]): page
    /// span, the flush it was walked in, and the asking that walked it. Only
    /// this flush's entries answer; [`begin_flush`] clears the last flush's,
    /// so a write between two flushes is found by the next one's walk.
    res: Vec<(usize, usize, u64, u64)>,
    /// The flush in force, counted up by every [`ask_more`] / [`ask_ahead`]
    /// under [`ask_by_res`].
    flush: u64,
    /// Whether a flush's asking is in force: the per-copy path shares its
    /// reservation walks ([`ask_reservation_once`]) only then, never after
    /// the flush has ended.
    asking: bool,
}

/// Read by many threads at once (a submission's refreshes run on several),
/// written only to note an answer: the kernel is asked, and view memory
/// guarded, with the range held in [`ASKING`] and not under this lock. Under
/// one lock for all of it those threads ran one at a time: 22 of 96 looks at
/// the submitting thread, and one in six of those at the six threads beside
/// it, found it waiting for that lock (run pooloff1).
static JOURNAL: RwLock<Journal> = RwLock::new(Journal {
    written: BTreeMap::new(),
    parts: std::collections::HashMap::with_hasher(std::hash::BuildHasherDefault::new()),
    ahead: Vec::new(),
    ahead_asked: 0,
    kept: false,
    res: Vec::new(),
    flush: 0,
    asking: false,
});

fn journal() -> std::sync::RwLockReadGuard<'static, Journal> {
    if let Ok(j) = JOURNAL.try_read() {
        return j;
    }
    waited(1, || JOURNAL.read().unwrap_or_else(|e| e.into_inner()))
}

fn journal_mut() -> std::sync::RwLockWriteGuard<'static, Journal> {
    if let Ok(j) = JOURNAL.try_write() {
        return j;
    }
    waited(2, || JOURNAL.write().unwrap_or_else(|e| e.into_inner()))
}

/// Since the last line: waits and nanoseconds of waiting, of all threads, for
/// the ranges held ([`ASKING`]), the journal to read it, the journal to note
/// in it, and the guards (faults of the title's among them).
#[cfg(feature = "diagnostics")]
static WAITS: [[std::sync::atomic::AtomicU64; 2]; 4] = [const { [const { std::sync::atomic::AtomicU64::new(0) }; 2] }; 4];

#[cfg(feature = "diagnostics")]
fn waited<T>(what: usize, f: impl FnOnce() -> T) -> T {
    use std::sync::atomic::Ordering::Relaxed;
    let began = std::time::Instant::now();
    let got = f();
    WAITS[what][0].fetch_add(1, Relaxed);
    WAITS[what][1].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    got
}

#[cfg(not(feature = "diagnostics"))]
fn waited<T>(_: usize, f: impl FnOnce() -> T) -> T {
    f()
}

/// [`WAITS`], taken, for the log: per frame.
#[cfg(feature = "diagnostics")]
pub(crate) fn lock_waits(frames: f64) -> String {
    let of = |what: usize| {
        let [n, ns] = [0, 1].map(|i| WAITS[what][i].swap(0, std::sync::atomic::Ordering::Relaxed));
        format!("{:.0} {:.2} ms", n as f64 / frames, ns as f64 / 1e6 / frames)
    };
    let [answers, notes, waited, ns, gave_up, changes] = std::array::from_fn(|i| EPOCH_STATS[i].swap(0, std::sync::atomic::Ordering::Relaxed));
    let per = |n: u64| n as f64 / frames;
    format!(
        "ranges held {}, journal read {}, journal noted in {}, guards {}; written_epochs {}: {:.0} answers and {:.0} notes without the journal's lock, {:.0} waits for notes under way {:.2} ms, {:.0} quick answers given up, {changes} changes",
        of(0),
        of(1),
        of(2),
        of(3),
        u8::from(EPOCHS_GEN.load(std::sync::atomic::Ordering::Relaxed) & 1 == 1),
        per(answers),
        per(notes),
        per(waited),
        per(ns) / 1e6,
        per(gave_up),
    )
}

/// The page ranges some thread is asking about: asking forgets what it
/// answers, so until the answer is in the journal no other thread may ask
/// about any of the same pages (it would be told they were not written).
/// Taken before the journal's lock, never under it.
static ASKING: (Mutex<Vec<(usize, usize)>>, Condvar) = (Mutex::new(Vec::new()), Condvar::new());

/// Pages `[first, last)` held in [`ASKING`] until dropped.
struct Asking(usize, usize);

impl Asking {
    fn hold(first: usize, last: usize) -> Asking {
        let mut held = ASKING.0.lock().unwrap_or_else(|e| e.into_inner());
        if held.iter().any(|&(a, b)| a < last && first < b) {
            held = waited(0, || {
                let mut held = held;
                while held.iter().any(|&(a, b)| a < last && first < b) {
                    held = ASKING.1.wait(held).unwrap_or_else(|e| e.into_inner());
                }
                held
            });
        }
        held.push((first, last));
        Asking(first, last)
    }

    /// Only `spans` (trustno1 #207's fine-grained hold, `VICTORY_ASK_FINE=1`);
    /// everything, as before, with the switch off. All spans are taken at
    /// once, so two holders cannot wait on each other.
    fn hold_spans(spans: &[(usize, usize)]) -> AskingMany {
        let spans = if ask_fine() { disjoint(spans.to_vec()) } else { vec![(0, usize::MAX)] };
        let clash = |held: &Vec<(usize, usize)>| {
            spans.iter().any(|&(f, l)| held.iter().any(|&(a, b)| a < l && f < b))
        };
        let mut held = ASKING.0.lock().unwrap_or_else(|e| e.into_inner());
        if clash(&held) {
            held = waited(0, || {
                let mut held = held;
                while clash(&held) {
                    held = ASKING.1.wait(held).unwrap_or_else(|e| e.into_inner());
                }
                held
            });
        }
        held.extend(spans.iter().copied());
        AskingMany(spans)
    }
}

victory_core::launch_var!("VICTORY_ASK_FINE", "0", "ask_ahead and ask_rest hold only the pages they ask about (1; or VICTORY_CPU_CARD=1)");

/// Whether [`ask_ahead`] and `ask_rest` hold only the pages they ask about
/// ([`Asking::hold_spans`]) instead of everything (`VICTORY_ASK_FINE=1`).
fn ask_fine() -> bool {
    crate::opted!("VICTORY_ASK_FINE")
}

/// Spans held in [`ASKING`] until dropped (`(0, MAX)` for everything).
struct AskingMany(Vec<(usize, usize)>);

impl Drop for AskingMany {
    fn drop(&mut self) {
        let mut held = ASKING.0.lock().unwrap_or_else(|e| e.into_inner());
        for r in &self.0 {
            if let Some(i) = held.iter().position(|h| h == r) {
                held.swap_remove(i);
            }
        }
        drop(held);
        ASKING.1.notify_all();
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        let mut held = ASKING.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = held.iter().position(|&r| r == (self.0, self.1)) {
            held.swap_remove(i);
        }
        drop(held);
        ASKING.1.notify_all();
    }
}

thread_local! {
    /// Room for the kernel's answer.
    static FOUND: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The pages of `[first, last)` the kernel says were written since it was
/// last asked, in order, each once, with their written parts; `None` if the range is not write-watched
/// memory of one reservation. The caller holds the range ([`Asking`]).
fn kernel_written(first: usize, last: usize) -> Option<Vec<(usize, u16)>> {
    // `VICTORY_LOW_PRIVATE_WATCH`: the runtime's 32-bit reservation is one
    // write-watched allocation per mapping call, with placeholders between;
    // an asking across them is made allocation by allocation.
    if lowprivate::touches(first * PAGE, last * PAGE) {
        let pages = lowprivate::by_allocation(first * PAGE, last * PAGE, kernel_written_in);
        if let Some(pages) = &pages {
            lowprivate::count(pages);
        }
        return pages;
    }
    kernel_written_in(first * PAGE, last * PAGE)
}

/// [`kernel_written`] of the bytes `[start, end)` (whole kernel pages), in
/// one asking.
fn kernel_written_in(start: usize, end: usize) -> Option<Vec<(usize, u16)>> {
    use windows_sys::Win32::System::Memory::GetWriteWatch;
    const WRITE_WATCH_FLAG_RESET: u32 = 1;
    FOUND.with(|found| {
        let mut found = found.borrow_mut();
        let mut count = (end - start) / KERNEL_PAGE;
        if found.len() < count {
            found.resize(count, 0);
        }
        let mut granularity = 0;
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        // `prep_split`: the kernel's call, timed.
        let asking = crate::prepsplit::any(crate::prepsplit::any::KERNEL_ASKS);
        // SAFETY: the answer buffer holds `count` entries.
        let failed = unsafe {
            GetWriteWatch(
                WRITE_WATCH_FLAG_RESET,
                start as *const _,
                end - start,
                found.as_mut_ptr().cast(),
                &mut count,
                &mut granularity,
            )
        } != 0;
        drop(asking);
        #[cfg(feature = "diagnostics")]
        {
            let elapsed = started.elapsed().as_nanos() as u64;
            tally(11, elapsed);
            if failed {
                tally(10, 1);
                tally(13, elapsed);
            }
        }
        if failed {
            return None;
        }
        #[cfg(feature = "diagnostics")]
        {
            tally(12, count as u64);
            use crate::copystat::{C, add};
            add(C::Watches, 1);
            add(C::WatchUs, started.elapsed().as_micros() as u64);
            slow(started.elapsed().as_micros() as u64);
            tally(0, 1);
            tally(1, ((end - start) >> 10) as u64);
        }
        let mut pages: Vec<(usize, u16)> = Vec::new();
        for &at in &found[..count] {
            let (page, part) = (at / PAGE, 1u16 << (at % PAGE / KERNEL_PAGE));
            match pages.last_mut() {
                Some((last, parts)) if *last == page => *parts |= part,
                _ => pages.push((page, part)),
            }
        }
        crate::wtaudit::watch_written(&pages);
        Some(pages)
    })
}

/// `VICTORY_LOW_PRIVATE_WATCH`: the runtime's write-watched 32-bit runs.
mod lowprivate;
pub use lowprivate::{
    title_memory_low_private, title_memory_low_private_gone, title_memory_low_private_going_back, title_memory_low_private_let_go,
    title_memory_low_private_run,
};
pub(crate) use lowprivate::line as low_private_line;
pub(crate) use lowprivate::{run_covers, runs_in};

/// `VICTORY_LOW_L0_DMA`: right before a heap is opened on title memory
/// `[start, start + len)` ([`crate::inplace::place_part`]), restore
/// `PAGE_READWRITE` on any committed private page inside it that a stale
/// write-guard left `PAGE_READONLY`. A read-only page splits the region one
/// `VirtualQuery` reports, so [`crate::inplace::private_whole`] (the whole
/// range private, committed, read-write) refuses and no heap opens (a contributor,
/// foxhound #413: their cold-write-watch read-only pass marks pages inside the
/// range before the open).
///
/// Only committed PRIVATE memory is touched. View memory (`MEM_MAPPED`) and
/// the guards' read-only views are left alone: the asking refuses them anyway,
/// and changing their protection would break write tracking. The private runs
/// of `VICTORY_LOW_PRIVATE_WATCH` carry no guards, and nothing promotes them to
/// read-only while they stand (the guards act on views only, [`guard`]; a run
/// going back to views is let go first, [`crate::shadow::l0_dma_let_go`]), so
/// in this tree there is no future read-only promotion to block and the runs
/// are already read-write: this restores a stale state if one ever appears and
/// is otherwise a no-op.
///
/// A page inside a noted private run is NEVER restored (`run_covering`), and
/// neither is a page of a run that is going back to views
/// (`going_back_covering`): `xmem::lowprivate::back` promotes such a run
/// read-only so that a concurrent title store faults and waits for the remap
/// instead of landing in memory about to be freed, and it drops the run's
/// `RUNS` note before the pages are protected and freed. The going-back note
/// covers exactly that window, so the read-only guard survives it.
/// Restoring read-write there would remove the guard and the store would be
/// lost. A run mid-back therefore stays read-only and `private_whole` refuses
/// the open (fail-closed). A contributor's stale read-only case is non-substrate
/// private memory, neither inside a run nor going back, and is still
/// restored. `VirtualProtect` to read-write keeps the write watch (only
/// `GetWriteWatch`/`ResetWriteWatch` reset its bits). No-op with the switch
/// off (byte-identical old path).
pub(crate) fn prepare_for_l0_dma(start: u64, len: u64) {
    if !crate::shadow::low_l0_dma() || len == 0 {
        return;
    }
    prepare_rw(start, len);
}

/// [`prepare_for_l0_dma`]'s walk, without the switch (for its test): restore
/// read-write on the committed private read-only regions inside
/// `[start, start + len)`, each region its own call (never across allocations).
fn prepare_rw(start: u64, len: u64) {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_READONLY, PAGE_READWRITE, VirtualProtect, VirtualQuery,
    };
    let end = start.saturating_add(len);
    let mut at = start;
    while at < end {
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        let n = unsafe { VirtualQuery(at as *const _, &mut info, std::mem::size_of_val(&info)) };
        if n == 0 {
            break;
        }
        let base = info.BaseAddress as usize as u64;
        let next = base.saturating_add(info.RegionSize as u64).max(at + 4096);
        if info.State == MEM_COMMIT
            && info.Type == MEM_PRIVATE
            && info.Protect == PAGE_READONLY
            && !lowprivate::run_covering(at)
            && !lowprivate::going_back_covering(at)
        {
            let from = at.max(base);
            let to = next.min(end);
            if to > from {
                let mut old = 0;
                // SAFETY: committed private read-only pages of one region,
                // asked about just above; restored to read-write, write watch
                // kept. A refusal is ignored (the open then refuses, counted).
                unsafe { VirtualProtect(from as *const _, (to - from) as usize, PAGE_READWRITE, &mut old) };
            }
        }
        at = next;
    }
}

/// Ranges of one submission closer than this are asked about together:
/// walking the pages between them costs less than another kernel call (a
/// call that resets written pages costs 30-70 microseconds whatever the
/// range).
const AHEAD_GAP: usize = (8 << 20) / PAGE;
/// The most one asking covers (its answer needs 8 bytes per 4 KiB page).
const AHEAD_MAX: usize = (1 << 30) / PAGE;

/// Whether a submission's ranges are asked about each by itself, or with
/// those that touch it, instead of with every range less than 8 MiB away
/// (`VICTORY_ASK_TIGHT=1`, or `VICTORY_CPU_CARD=1`; off by default).
///
/// An asking costs by the memory it walks, not by the calls: over 1,065
/// one-second lines of runs P3-AB1, UC2 and TB1, 2.5 microseconds per MB
/// asked (R2 0.96), next to nothing per call or per page found written. A
/// submission asked 1.5 GB a frame, gaps between copies among it; and
/// asked across two reservations, an asking is refused and made again by
/// halves (360 refused a frame beside 265 made).
fn ask_tight() -> bool {
    crate::opted!("VICTORY_ASK_TIGHT")
}

/// Since the last frame line: KiB the askings of submissions were asked
/// for (before they were joined), beside those walked (`asks()[1]`).
#[cfg(feature = "diagnostics")]
static WANTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// [`WANTED`], taken.
#[cfg(feature = "diagnostics")]
pub(crate) fn wanted_kib() -> u64 {
    WANTED.swap(0, std::sync::atomic::Ordering::Relaxed)
}

/// Page ranges in order, those that overlap as one (those that only touch
/// stay apart: a range across two of them is no more held than before).
fn disjoint(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    ranges.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (a, b) in ranges {
        match out.last_mut() {
            Some(last) if a < last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// Whether one of `ahead` (in order, apart: [`disjoint`]) holds pages
/// `[first, last)`.
fn covers(ahead: &[(usize, usize)], first: usize, last: usize) -> bool {
    let at = ahead.partition_point(|r| r.0 <= first);
    at > 0 && ahead[at - 1].1 >= last
}

/// Asks the kernel about many ranges `(start, end)` at once, before the
/// [`writes`] of each: ranges close together are one asking, and `writes`
/// then answers from the journal until [`ask_ahead_done`]. The world's
/// submissions refresh thousands of host copies (6,664 askings a frame,
/// 456 ms, in run 14). Ranges that are not write-watched, or lie alone, are
/// left to `writes`.
pub(crate) fn ask_ahead(ranges: &[(usize, usize)]) {
    // The submission's one asking stands ([`ask_once`]): nothing is asked
    // here. Looked at first (`VICTORY_AHEAD_KEPT_FIRST=0`: after the
    // ranges are filtered and sorted, as before, for the same answer): a
    // flush of the heap's views hands thousands of ranges in, each looked
    // at by its bits and then sorted, and the one asking stands at nearly
    // every flush. (What comes before the look below reads bits and sorts
    // a list of its own, and changes nothing anyone sees.)
    if kept_first() && ranges.len() >= 2 && journal().kept {
        return;
    }
    let by_res = ask_by_res();
    let mut pieces: Vec<(usize, usize)> = ranges
        .iter()
        // Not view memory known by its bits: the kernel would refuse the
        // asking (and, asked together with others, theirs).
        .filter(|r| r.0 < r.1 && !published(r.0, r.1))
        .map(|&(start, end)| (start / PAGE, end.div_ceil(PAGE)))
        // Nor memory whose owner tells its writes.
        .filter(|&(first, last)| !owned(first, last))
        .collect();
    if pieces.len() < 2
        && !(by_res && pieces.len() == 1 && lowprivate::reservation_covering(pieces[0].0 * PAGE, pieces[0].1 * PAGE).is_some())
    {
        // A lone range is left to `writes`, as before, unless it lies in a
        // noted reservation and this ask is by reservation (S3): then it is
        // asked here, once, with the whole reservation.
        return;
    }
    pieces.sort_unstable();
    // The submission's one asking stands ([`ask_once`]): what it does not
    // hold is left to `writes`.
    if journal().kept {
        return;
    }
    // A flush's asking begins: the reservation walks of the flush before it
    // answer no longer (off unless VICTORY_ASK_FLUSH=1 and a reservation is
    // noted).
    if by_res {
        begin_ahead_flush();
    }
    // a contributor's ask_once_by_res: one walk per reservation, the journal covers the
    // union (off unless VICTORY_ASK_FLUSH=1 and a reservation is noted).
    let pieces = if by_res { lowprivate::coalesce_by_res(pieces) } else { pieces };
    let gap = if ask_tight() { 0 } else { AHEAD_GAP };
    #[cfg(feature = "diagnostics")]
    WANTED.fetch_add(
        disjoint(pieces.clone()).iter().map(|&(a, b)| ((b - a) * (PAGE >> 10)) as u64).sum(),
        std::sync::atomic::Ordering::Relaxed,
    );
    let mut spans = Vec::new();
    let mut i = 0;
    while i < pieces.len() {
        let first = pieces[i].0;
        let mut last = pieces[i].1;
        let mut k = i + 1;
        while k < pieces.len()
            // (`VICTORY_LOW_PRIVATE_WATCH`: inside the 32-bit runs, what is
            // walked is what is read: joined across small gaps only.)
            && pieces[k].0 <= last + ahead_gap(gap, last, pieces[k].0)
            && last.max(pieces[k].1) - first <= AHEAD_MAX
        {
            last = last.max(pieces[k].1);
            k += 1;
        }
        spans.push((i, k, first, last));
        i = k;
    }
    let _all = Asking::hold_spans(&spans.iter().map(|g| (g.2, g.3)).collect::<Vec<_>>());
    let (mut asked, mut written, mut walked) = (Vec::new(), Vec::new(), Vec::new());
    for (i, k, first, last) in spans {
        if k - i >= 2 {
            ask_run(&pieces[i..k], &mut asked, &mut written);
        } else if by_res && let Some((r0, r1)) = lowprivate::reservation_covering(first * PAGE, last * PAGE) {
            // A lone asking inside a noted reservation: one walk of the WHOLE
            // reservation this flush (S3), so every copy in it answers from
            // the journal instead of one walk per copy.
            if !known_view(r0, r1)
                && let Some(pages) = reservation_walk_pages(r0, r1)
            {
                written.extend(pages);
                asked.push((r0, r1));
                walked.push((r0, r1));
            }
        } else if by_res && lowprivate::touches(first * PAGE, last * PAGE) {
            // (A lone piece reaching past a reservation: the piece itself,
            // as before.)
            if !known_view(first, last)
                && let Some(pages) = kernel_written(first, last)
            {
                written.extend(pages);
                asked.push((first, last));
            }
        }
    }
    note_hot(&written);
    epochs_start();
    let mut j = journal_mut();
    let _noting = epochs_noting(&j, written.iter().map(|w| w.0));
    j.ahead_asked = next_asking();
    j.ahead = disjoint(asked);
    let now = j.ahead_asked;
    for (page, parts) in written {
        j.note_any(page, parts, now);
    }
    if by_res {
        // This flush's walks: its copies answer from them.
        let flush = j.flush;
        for (r0, r1) in walked {
            j.res.retain(|&(a, b, _, _)| !(a == r0 && b == r1));
            j.res.push((r0, r1, flush, now));
        }
    }
}

/// Whether a submission's standing asking is in force now ([`ask_once`]):
/// `writes` answers every range it holds from the journal, without a kernel
/// call.
pub(crate) fn is_kept() -> bool {
    journal().kept
}

victory_core::launch_var!("VICTORY_ASK_FLUSH", "0", "A flush's copies ask the kernel once, together, while the submission's asking stands (1)");

/// Whether a flush of copies asks the kernel once for the ranges the
/// submission's standing asking does not hold (`VICTORY_ASK_FLUSH=1`,
/// opt-in, from foxhound #413 patch 10 / XSEmu PR #162).
///
/// Without it a flush's copies that the standing asking does not cover ask
/// one by one on the threads that refresh them (run CC1: 492-504 askings a
/// frame, 73-76 of them made by `ask_ahead`, the rest per copy). With it,
/// [`ask_more`] asks them together on the submitting thread, before the
/// threads start, and the copies answer from the journal.
pub(crate) fn ask_flush() -> bool {
    #[cfg(test)]
    match ASK_FLUSH_IN_TEST.get() {
        1 => return false,
        2 => return true,
        _ => {}
    }
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_ASK_FLUSH") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_ASK_FLUSH").is_some_and(|v| v == "1"))
}

#[cfg(test)]
thread_local! {
    /// [`ask_flush`] for what this thread asks: as the environment says (0),
    /// off (1), on (2).
    static ASK_FLUSH_IN_TEST: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// a contributor's `ask_once_by_res` gate (foxhound #413): coalesce an asking's ranges
/// per noted reservation ([`lowprivate::coalesce_by_res`]) when
/// `VICTORY_ASK_FLUSH=1` and a private reservation is noted. One walk of the
/// reservation's runs per asking, and the journal covers the union so the
/// flush's copies answer from it instead of re-walking per copy. Off (the
/// default, or no reservation noted): the old span-by-span asking, byte for
/// byte.
fn ask_by_res() -> bool {
    ask_flush() && lowprivate::any()
}

/// A flush's asking begins ([`ask_more`], under [`ask_by_res`]): the
/// whole-reservation walks of the flush before it are no longer an answer
/// now, so a title write between the two flushes is found by this flush's
/// walk, and the copies of this flush may share it.
fn begin_flush() {
    let mut j = journal_mut();
    j.flush = j.flush.wrapping_add(1);
    j.res.clear();
    j.asking = true;
}

/// [`ask_ahead`]'s asking begins under [`ask_by_res`]: the walks of the
/// flush before it answer no longer. It does not open the per-copy sharing:
/// `ask_ahead` may stand for a whole submission ([`ask_once`]), and a walk
/// made for it must not answer a later flush's copies.
fn begin_ahead_flush() {
    let mut j = journal_mut();
    j.flush = j.flush.wrapping_add(1);
    j.res.clear();
}

/// [`writes`] from this flush's walk of the noted reservation that holds
/// `[first, last)`: the asking's number and the pages, if the walk was made
/// in the flush in force. `None` if there was no such walk.
fn reservation_covered(first: usize, last: usize) -> Option<(u64, Vec<(usize, u64)>)> {
    let j = journal();
    if !j.asking {
        return None;
    }
    let flush = j.flush;
    let at = j.res.iter().find(|&&(a, b, f, _)| a <= first && last <= b && f == flush)?.3;
    if on_locked(&j) {
        drop(j);
        return Some((at, epochs_list(first, last)));
    }
    Some((at, j.written.range(first..last).map(|(&p, &w)| (p, w)).collect()))
}

/// One walk of the whole noted reservation `[r0, r1)` (pages) that holds
/// `[first, last)`: its written pages noted under a new asking, the
/// journal's answer for the range, and this flush's mark for the reservation
/// set, so the flush's other askings answer from it. `None` if the kernel
/// refuses the whole (a view in a hole, a run gone): the caller falls to the
/// guards, as for [`kernel_written`]'s `None`. The caller holds `[r0, r1)`
/// in [`ASKING`].
fn walk_reservation(r0: usize, r1: usize, first: usize, last: usize) -> Option<(u64, Vec<(usize, u64)>)> {
    lowprivate::note_reservation_walk();
    let pages = kernel_written(r0, r1)?;
    let answer = if pages.is_empty() { journal_now(first, last) } else { note_found(&pages, first, last) };
    let mut j = journal_mut();
    if j.asking {
        let flush = j.flush;
        let asked = answer.0;
        j.res.retain(|&(a, b, _, _)| !(a == r0 && b == r1));
        j.res.push((r0, r1, flush, asked));
    }
    Some(answer)
}

/// One asking for `[first, last)` by reservation (S3, [`ask_by_res`] only).
/// `None`: the range is not wholly in a noted reservation (the old per-copy
/// path). `Some(None)`: it is, and the kernel refused the whole reservation
/// (the guards decide, as for [`kernel_written`]'s `None`). `Some(Some)`:
/// this flush's walk of the whole reservation, made now or already, and the
/// journal's answer for the range, with no kernel call when it was already
/// made.
fn ask_reservation_once(first: usize, last: usize) -> Option<Option<(u64, Vec<(usize, u64)>)>> {
    let (r0, r1) = lowprivate::reservation_covering(first * PAGE, last * PAGE)?;
    lowprivate::note_copy_asking();
    if let Some(known) = reservation_covered(first, last) {
        lowprivate::note_copy_covered();
        return Some(Some(known));
    }
    // The whole reservation, held: no other asking of any of it comes
    // between the kernel's answer and the journal's note.
    let _res = Asking::hold(r0, r1);
    if let Some(known) = answer_ahead(true, first, last) {
        lowprivate::note_copy_covered();
        return Some(Some(known));
    }
    if let Some(known) = reservation_covered(first, last) {
        lowprivate::note_copy_covered();
        return Some(Some(known));
    }
    Some(walk_reservation(r0, r1, first, last))
}

/// One walk of the whole noted reservation `[r0, r1)` (pages), counted:
/// `None` if the kernel refuses it. The caller holds it in [`ASKING`] (or
/// everything, as [`ask_more`] does).
fn reservation_walk_pages(r0: usize, r1: usize) -> Option<Vec<(usize, u16)>> {
    lowprivate::note_reservation_walk();
    kernel_written(r0, r1)
}

/// One asking for a flush's `ranges` while a submission's asking stands
/// ([`is_kept`], `VICTORY_ASK_FLUSH=1`): asked together, as [`ask_ahead`]
/// asks them, and `ahead` keeps what it held and takes them too, so the
/// flush's threads answer from the journal instead of asking per copy.
/// `false`: nothing was asked (not kept, or nothing to ask).
///
/// What it asks: the ranges not view memory known by its bits ([`published`])
/// nor memory whose owner tells its writes ([`owned`]), as [`ask_ahead`]
/// filters them, grouped up to [`AHEAD_GAP`] apart and [`AHEAD_MAX`] at a
/// time. Every page the kernel names written is noted under a new asking
/// ([`Journal::note_any`]) before anything reads: no write the title made
/// before this flush is lost (CP-A25, WT-A19), and the kernel's bits are
/// only reset by an asking whose answer the journal keeps (WT-A7). `ahead`
/// is extended, never replaced: the standing asking's coverage stays.
pub(crate) fn ask_more(ranges: &[(usize, usize)]) -> bool {
    let by_res = ask_by_res();
    if !journal().kept {
        return false;
    }
    // A flush's asking begins: the reservation walks of the flush before it
    // answer no longer (off unless VICTORY_ASK_FLUSH=1 and a reservation is
    // noted).
    if by_res {
        begin_flush();
    }
    if ranges.len() < 2 && !by_res {
        return false;
    }
    let mut pieces: Vec<(usize, usize)> = ranges
        .iter()
        .filter(|r| r.0 < r.1 && !published(r.0, r.1))
        .map(|&(start, end)| (start / PAGE, end.div_ceil(PAGE)))
        .filter(|&(first, last)| !owned(first, last))
        .collect();
    if pieces.len() < 2
        && !(by_res && pieces.len() == 1 && lowprivate::reservation_covering(pieces[0].0 * PAGE, pieces[0].1 * PAGE).is_some())
    {
        // A lone range is left to `writes`, as before, unless it lies in a
        // noted reservation and this flush asks by reservation (S3): then it
        // is asked here, once, with the whole reservation.
        return false;
    }
    pieces.sort_unstable();
    // a contributor's ask_once_by_res: one walk per reservation, the journal covers the
    // union so the flush's copies answer from it (off unless VICTORY_ASK_FLUSH=1
    // and a reservation is noted). Re-asked each flush: a write between two
    // flushes is still found (the must-fail below).
    let pieces = if by_res { lowprivate::coalesce_by_res(pieces) } else { pieces };
    let gap = if ask_tight() { 0 } else { AHEAD_GAP };
    let mut spans = Vec::new();
    let mut i = 0;
    while i < pieces.len() {
        let first = pieces[i].0;
        let mut last = pieces[i].1;
        let mut k = i + 1;
        while k < pieces.len()
            // (`VICTORY_LOW_PRIVATE_WATCH`: inside the 32-bit runs, what is
            // walked is what is read: joined across small gaps only.)
            && pieces[k].0 <= last + ahead_gap(gap, last, pieces[k].0)
            && last.max(pieces[k].1) - first <= AHEAD_MAX
        {
            last = last.max(pieces[k].1);
            k += 1;
        }
        spans.push((i, k, first, last));
        i = k;
    }
    let _all = Asking::hold_spans(&spans.iter().map(|g| (g.2, g.3)).collect::<Vec<_>>());
    let (mut asked, mut written, mut walked) = (Vec::new(), Vec::new(), Vec::new());
    for (i, k, first, last) in spans {
        if k - i >= 2 {
            ask_run(&pieces[i..k], &mut asked, &mut written);
        } else if by_res && let Some((r0, r1)) = lowprivate::reservation_covering(first * PAGE, last * PAGE) {
            // A lone asking inside a noted reservation: one walk of the WHOLE
            // reservation this flush, so every copy in it answers from the
            // journal instead of one walk per copy (S3).
            if !known_view(r0, r1)
                && let Some(pages) = reservation_walk_pages(r0, r1)
            {
                written.extend(pages);
                asked.push((r0, r1));
                walked.push((r0, r1));
            }
        } else if by_res && lowprivate::touches(first * PAGE, last * PAGE) {
            // (A lone piece reaching past a reservation: the piece itself,
            // as before.)
            if !known_view(first, last)
                && let Some(pages) = kernel_written(first, last)
            {
                written.extend(pages);
                asked.push((first, last));
            }
        }
    }
    if asked.is_empty() {
        // Nothing asked (a piece alone, or the kernel refused it): what is
        // left is asked by the copies, as before. Nothing is numbered, so no
        // copy takes an asking that covered none of its bytes.
        return false;
    }
    note_hot(&written);
    epochs_start();
    let mut j = journal_mut();
    let _noting = epochs_noting(&j, written.iter().map(|w| w.0));
    let now = next_asking();
    j.ahead_asked = now;
    let mut all = std::mem::take(&mut j.ahead);
    all.extend(asked);
    j.ahead = disjoint(all);
    for (page, parts) in written {
        j.note_any(page, parts, now);
    }
    if by_res {
        // This flush's walks: its copies answer from them (`answer_ahead`
        // covers the span, and the mark names the asking).
        let flush = j.flush;
        for (r0, r1) in walked {
            j.res.retain(|&(a, b, _, _)| !(a == r0 && b == r1));
            j.res.push((r0, r1, flush, now));
        }
    }
    true
}

/// The gap [`ask_ahead`] (and [`ask_more`]) joins ranges across between page
/// `last` and page `next`: `gap`, but inside the 32-bit runs of
/// `VICTORY_LOW_PRIVATE_WATCH` at most [`lowprivate::GAP`] (there an asking
/// walks what it is asked).
fn ahead_gap(gap: usize, last: usize, next: usize) -> usize {
    if gap > lowprivate::GAP && lowprivate::touches(last * PAGE, next.max(last + 1) * PAGE) { lowprivate::GAP } else { gap }
}

/// Whether [`ask_ahead`] looks for a standing asking before anything else
/// (`VICTORY_AHEAD_KEPT_FIRST=0`: last, as before).
fn kept_first() -> bool {
    #[cfg(test)]
    match KEPT_FIRST_IN_TEST.get() {
        1 => return false,
        2 => return true,
        _ => {}
    }
    crate::toggled!("VICTORY_AHEAD_KEPT_FIRST")
}

#[cfg(test)]
thread_local! {
    /// [`kept_first`] for what this thread asks: as the environment says
    /// (0), off (1), on (2).
    static KEPT_FIRST_IN_TEST: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// Since the last frame line: the kernel askings that took a millisecond
/// or more, their microseconds, and the longest asking's. An asking walks
/// page tables, some ten microseconds for most ranges; in run 75 the 2,644
/// askings of a frame took 219 ms in the lines where the pass over the
/// heap's views ran long, 25-50 ms in the others. These numbers say
/// whether a few askings wait for something or all of them are slow.
#[cfg(feature = "diagnostics")]
static SLOW: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

#[cfg(feature = "diagnostics")]
fn slow(us: u64) {
    use std::sync::atomic::Ordering::Relaxed;
    if us >= 1000 {
        SLOW[0].fetch_add(1, Relaxed);
        SLOW[1].fetch_add(us, Relaxed);
    }
    SLOW[2].fetch_max(us, Relaxed);
}

/// [`SLOW`], taken.
#[cfg(feature = "diagnostics")]
pub(crate) fn slow_asks() -> [u64; 3] {
    [0, 1, 2].map(|i| SLOW[i].swap(0, std::sync::atomic::Ordering::Relaxed))
}

victory_core::launch_var!("VICTORY_ASK_EARLY", "0", "A thread asks between a submission's askings about memory found written, every <ms> (unset: off)");

/// Whether a thread asks, between a submission's askings, about the memory
/// they found written (`VICTORY_ASK_EARLY=<ms>` between its rounds; off
/// unless given: in run cpu-2 the submissions' own askings were none the
/// cheaper for its 650 a frame, 12 to 18 ms where 9 were).
///
/// An asking's cost is the pages it finds written and resets, some 1.4
/// microseconds each, and the title writes 7,000 a frame: the first
/// submission that refreshes its 174 MB heap stood 8 to 10 ms in one call
/// (session play-1125-0203). Asked a little at a time while the title
/// records, the same pages are in the journal when the submission comes, and
/// its own asking finds those written since.
///
/// Nothing is seen later than before: a page goes into the journal as found
/// written by an asking of its own number, as from any thread that asks, and
/// the submission still asks for itself. A page the title writes again after
/// such a round faults once more.
fn early() -> Option<std::time::Duration> {
    static EVERY: std::sync::OnceLock<Option<std::time::Duration>> = std::sync::OnceLock::new();
    *EVERY.get_or_init(|| {
        let ms = match std::env::var("VICTORY_ASK_EARLY") {
            Ok(v) => v.trim().parse::<f64>().unwrap_or(2.0),
            Err(_) => 0.0,
        };
        std::time::Duration::try_from_secs_f64(ms / 1000.0).ok().filter(|d| !d.is_zero())
    })
}

/// The pieces of memory (by [`EARLY_PIECE`] pages) that submissions' askings
/// found written lately: how many pages each, halved every round of 64.
static HOT: Mutex<BTreeMap<usize, u32>> = Mutex::new(BTreeMap::new());
/// The pieces asked in a round, at most.
const EARLY_MOST: usize = 24;
/// The pages of a piece: 2 MiB.
const EARLY_PIECE: usize = (2 << 20) / PAGE;
/// Told when a submission asked.
static HOT_MOVED: Condvar = Condvar::new();

/// Since the last frame line: pieces asked early, the microseconds of it.
static EARLY: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// [`EARLY`], taken.
#[cfg(feature = "diagnostics")]
pub(crate) fn early_asks() -> [u64; 2] {
    [0, 1].map(|i| EARLY[i].swap(0, std::sync::atomic::Ordering::Relaxed))
}

/// A submission's asking found `written` (pages).
fn note_hot(written: &[(usize, u16)]) {
    let Some(every) = early() else {
        return;
    };
    let mut hot = HOT.lock().unwrap_or_else(|e| e.into_inner());
    for (page, _) in written {
        let n = hot.entry(page / EARLY_PIECE).or_default();
        *n = (*n + 1).min(1 << 10);
    }
    HOT_MOVED.notify_one();
    drop(hot);
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new().name("victory-ask-early".into()).spawn(move || ask_early(every));
    });
}

fn ask_early(every: std::time::Duration) {
    use std::sync::atomic::Ordering::Relaxed;
    // So many rounds without a submission's asking: wait for one.
    const IDLE: u32 = 100;
    let mut round = 0u32;
    let mut idle = 0;
    let mut last = 0u64;
    loop {
        std::thread::sleep(every);
        let pieces: Vec<usize> = {
            let mut hot = HOT.lock().unwrap_or_else(|e| e.into_inner());
            let now = ASKED.load(Relaxed);
            idle = if now == last { idle + 1 } else { 0 };
            while idle > IDLE {
                hot = HOT_MOVED.wait(hot).unwrap_or_else(|e| e.into_inner());
                idle = 0;
            }
            round += 1;
            if round % 64 == 0 {
                hot.retain(|_, n| {
                    *n /= 2;
                    *n > 0
                });
            }
            // The most written: a piece with a few pages is as dear to ask as
            // one with many.
            let mut most: Vec<(u32, usize)> = hot.iter().filter(|h| *h.1 >= 16).map(|(&p, &n)| (n, p)).collect();
            most.sort_unstable_by(|a, b| b.cmp(a));
            most.into_iter().take(EARLY_MOST).map(|(_, p)| p).collect()
        };
        let began = std::time::Instant::now();
        let mut asked = 0;
        for piece in pieces {
            // (A submission's asking stands: what it holds is answered from
            // the journal, and costs nothing here.)
            if published(piece * EARLY_PIECE * PAGE, (piece + 1) * EARLY_PIECE * PAGE) {
                continue;
            }
            asked += 1;
            let _ = writes(piece * EARLY_PIECE * PAGE, (piece + 1) * EARLY_PIECE * PAGE, false);
        }
        EARLY[0].fetch_add(asked, Relaxed);
        EARLY[1].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        last = ASKED.load(Relaxed);
    }
}

/// The submission's refreshes are done: `writes` asks the kernel again.
pub(crate) fn ask_ahead_done() {
    let mut j = journal_mut();
    if !j.kept {
        j.ahead.clear();
    }
    if ask_by_res() {
        // The flush is over: its reservation walks answer no later asking
        // (a write between two flushes is found by the next flush's walk).
        j.flush = j.flush.wrapping_add(1);
        j.res.clear();
        j.asking = false;
    }
    // (`written_epochs` changes between submissions.)
    epochs_follow(&mut j);
}

/// Whether a submission asks the kernel once, before its first refresh,
/// about every range its lists refresh (`VICTORY_ASK_ONCE=1`; off by
/// default).
///
/// A submission's refreshes are done in groups, between the title's own
/// buffer copies (each copy flushes the refreshes recorded before it), and
/// every group asked the kernel again: 2,644 askings a frame, 70 a
/// submission. With the switch the journal answers all of them from one
/// asking made when the submission starts.
///
/// What changes: memory the title's other threads write while the
/// submission is being prepared is seen by the next submission's asking,
/// not by this one's later groups. What this submission's lists read was
/// written before they were submitted, so before the asking. Our own
/// writes into title memory while preparing are told to the journal
/// ([`wrote`]) or end the asking ([`ask_once_end`]).
pub(crate) fn once() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // On by default since run 81 (with card buffers: 375-450 ms a frame
    // against 573-647, the picture unchanged over four minutes);
    // `VICTORY_ASK_ONCE=0` asks per range, as before.
    *ON.get_or_init(|| std::env::var_os("VICTORY_ASK_ONCE").is_none_or(|v| v != "0"))
}

/// With [`once`]: asks about `ranges` (everything a submission's lists
/// refresh) as [`ask_ahead`] does, and lets that asking stand until
/// [`ask_once_end`].
pub(crate) fn ask_once(ranges: &[(usize, usize)]) {
    if !once() {
        return;
    }
    ask_once_end();
    if crate::replan::counting() {
        crate::replan::GLOBAL.asked();
    }
    ask_ahead(ranges);
    ask_rest(ranges);
}

/// [`ask_once`] after its [`ask_ahead`]: what that left to `writes`, and the
/// asking stands.
fn ask_rest(ranges: &[(usize, usize)]) {
    let _all = Asking::hold_spans(
        &ranges
            .iter()
            .filter(|r| r.0 < r.1)
            .map(|&(a, b)| (a / PAGE, b.div_ceil(PAGE)))
            .collect::<Vec<_>>(),
    );
    let mut ahead = {
        let mut j = journal_mut();
        std::mem::take(&mut j.ahead)
    };
    // `ask_ahead` leaves a range that lies alone to `writes`, which asks
    // once per flush: with one asking for the submission that was every
    // such range asked again at each of its 70 flushes (run 76: 2,300
    // askings a frame with the switch on, as without it). They are asked
    // here, once; what is not write-watched stays with `writes`.
    let mut written = Vec::new();
    for &(start, end) in ranges {
        if start >= end || published(start, end) {
            continue;
        }
        let (first, last) = (start / PAGE, end.div_ceil(PAGE));
        if !covers(&ahead, first, last) {
            #[cfg(feature = "diagnostics")]
            WANTED.fetch_add(((last - first) * (PAGE >> 10)) as u64, std::sync::atomic::Ordering::Relaxed);
            if !known_view(first, last)
                && !owned(first, last)
                && let Some(pages) = kernel_written(first, last)
            {
                written.extend(pages);
                ahead = disjoint(ahead.into_iter().chain([(first, last)]).collect());
            }
        }
    }
    note_hot(&written);
    epochs_start();
    let mut j = journal_mut();
    let _noting = epochs_noting(&j, written.iter().map(|w| w.0));
    // A number of its own, and the one this asking stands under: between
    // the two parts another thread may have asked about a range of the
    // second, copied it, and the title written it since. Under the first
    // part's number that write was older than the copy, and never copied.
    let now = next_asking();
    j.ahead_asked = now;
    for (page, parts) in written {
        j.note_any(page, parts, now);
    }
    j.kept = !ahead.is_empty();
    j.ahead = ahead;
}

/// Whether a submission's one asking ([`ask_once`]) is made by a thread of
/// its own while the submitting thread plans the steps done on the card and
/// waits for flights (`VICTORY_ASK_BESIDE=1`, or `VICTORY_CPU_CARD=1`; off by
/// default).
///
/// Why: the asking took 3.8-4.0 ms a frame of the submitting thread in the
/// heavy scenes (265 kernel askings over 1.5 GB, run P3-AB1), and planning
/// the steps on the card 4.0-4.9 ms right in front of it; neither needs the
/// other. The ranges asked are those of the submission's lists; those of
/// the list of steps done on the card, made meanwhile, are asked after it
/// ([`ask_also`]). Where the submitting thread settles flights or waits for
/// them in between, the asking is made again as before (title memory may
/// have been written by their landing).
///
/// Not under `VICTORY_CPU_CARD` (since 2026-11-26 20:00): runs CC1/CC2, which
/// had it in the umbrella, showed corrupted face and clothing textures, and
/// while the cause found is the heaps' rounds of `VICTORY_HEAP_TICKET`
/// (fixed), an asking that stands longer also answers other threads'
/// questions from older news for longer. Its net gain was about 0.5 ms (the
/// planning beside it slowed by 0.75). Its own variable only.
pub(crate) fn ask_beside() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_ASK_BESIDE") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_ASK_BESIDE").is_ok_and(|v| v.trim() == "1"))
}

/// [`ask_rest`] for `ranges` while a submission's asking stands: the
/// ranges it does not hold yet are asked, and it stands for all of them.
/// With none standing, [`ask_once`].
pub(crate) fn ask_also(ranges: &[(usize, usize)]) {
    if !once() || ranges.is_empty() {
        return;
    }
    if !journal().kept {
        ask_once(ranges);
        return;
    }
    ask_rest(ranges);
}

/// Complete an early asking (trustno1 #127) only when it lacks coverage.
pub(crate) fn ask_uncovered(ranges: &[(usize, usize)]) {
    let held = {
        let journal = journal();
        journal.kept.then(|| journal.ahead.clone())
    };
    let Some(held) = held else {
        ask_once(ranges);
        return;
    };
    if ranges.iter().any(|&(start, end)| {
        start < end && !published(start, end) && !covers(&held, start / PAGE, end.div_ceil(PAGE))
    }) {
        ask_rest(ranges);
    }
}

/// A submission's [`ask_once`] under way on the thread of [`ask_beside`].
pub(crate) struct AskBeside(u64);

/// The asking thread's work: the ranges of the asking asked for and its
/// number; asked for, done (done counts those that panicked too).
struct BesideWork {
    ranges: Vec<(usize, usize)>,
    asked: u64,
    done: u64,
    failed: u64,
}

static ASKING_BESIDE: (Mutex<BesideWork>, Condvar) = (
    Mutex::new(BesideWork {
        ranges: Vec::new(),
        asked: 0,
        done: 0,
        failed: 0,
    }),
    Condvar::new(),
);

impl AskBeside {
    /// Hands `ranges` to the asking thread; `None` if it cannot be made
    /// (the caller asks itself).
    pub(crate) fn start(ranges: Vec<(usize, usize)>) -> Option<AskBeside> {
        static STARTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let made = *STARTED.get_or_init(|| {
            std::thread::Builder::new()
                .name("victory-ask-beside".into())
                .spawn(|| {
                    crate::cores::keep_on_fast_cores("victory-ask-beside");
                    loop {
                        let ranges = {
                            let mut w = ASKING_BESIDE.0.lock().unwrap_or_else(|e| e.into_inner());
                            while w.asked == w.done {
                                w = ASKING_BESIDE.1.wait(w).unwrap_or_else(|e| e.into_inner());
                            }
                            std::mem::take(&mut w.ranges)
                        };
                        let _asking = crate::timeline::span("submit: asking the write watch, beside");
                        let ok = std::panic::catch_unwind(|| ask_once(&ranges)).is_ok();
                        let mut w = ASKING_BESIDE.0.lock().unwrap_or_else(|e| e.into_inner());
                        w.done += 1;
                        if !ok {
                            w.failed = w.done;
                        }
                        drop(w);
                        ASKING_BESIDE.1.notify_all();
                    }
                })
                .is_ok()
        });
        if !made {
            return None;
        }
        let mut w = ASKING_BESIDE.0.lock().unwrap_or_else(|e| e.into_inner());
        // One at a time (submissions are, under their lock; a `AskBeside`
        // waits for its asking when dropped).
        while w.asked != w.done {
            w = ASKING_BESIDE.1.wait(w).unwrap_or_else(|e| e.into_inner());
        }
        w.ranges = ranges;
        w.asked += 1;
        let mine = w.asked;
        drop(w);
        ASKING_BESIDE.1.notify_all();
        Some(AskBeside(mine))
    }

    /// Waits for the asking; whether it was made (`false`: it panicked, and
    /// the caller asks again).
    pub(crate) fn end(self) -> bool {
        self.wait()
    }

    fn wait(&self) -> bool {
        let mut w = ASKING_BESIDE.0.lock().unwrap_or_else(|e| e.into_inner());
        while w.done < self.0 {
            w = ASKING_BESIDE.1.wait(w).unwrap_or_else(|e| e.into_inner());
        }
        w.failed != self.0
    }
}

impl Drop for AskBeside {
    fn drop(&mut self) {
        self.wait();
    }
}

/// The submission's one asking stands no longer: its refreshes are done,
/// or title memory was written in a way the journal was not told.
pub(crate) fn ask_once_end() {
    let mut j = journal_mut();
    if j.kept {
        j.kept = false;
        j.ahead.clear();
    }
    if ask_by_res() {
        // The submission is over: no reservation walk of its answers the
        // next one.
        j.flush = j.flush.wrapping_add(1);
        j.res.clear();
        j.asking = false;
    }
    // (`written_epochs` changes between submissions.)
    epochs_follow(&mut j);
}

/// We wrote title memory `[at, at + len)` while a submission's one asking
/// stands (the title's buffer copies, done at submission): its pages count
/// as written after that asking, so the refreshes that follow copy them.
pub(crate) fn wrote(at: usize, len: usize) {
    epochs_start();
    let mut j = journal_mut();
    if !j.kept || len == 0 {
        return;
    }
    if on_locked(&j) {
        return wrote_epochs(j, at, len);
    }
    let now = next_asking();
    // What is copied from now on counts as copied after these writes (fork
    // PR 410): answers older than the writes in them made every refresh
    // until the next asking copy the pages again.
    j.ahead_asked = now;
    // Live switch `wrote_parts` (after trustno1-coder/VIctory-NVIDIA#3500,
    // SackDipo): the 4 KiB parts the write met, else the whole page.
    let by_parts = crate::perf::wrote_parts();
    let parts = |page: usize| if by_parts { parts_met(page, at, len) } else { WHOLE };
    for page in at / PAGE..at.saturating_add(len).div_ceil(PAGE) {
        j.note(page, parts(page), now);
    }
    for (page, others) in elsewhere(at, len) {
        // The same bytes of the page, wherever else it is shown (views
        // are whole 64 KiB pages at both addresses).
        let parts = parts(page / PAGE);
        for other in others {
            j.note(other / PAGE, parts, now);
        }
    }
}

/// [`wrote`] with the notes in [`EPOCHS`] (the journal held, a submission's
/// asking standing).
fn wrote_epochs(mut j: std::sync::RwLockWriteGuard<'static, Journal>, at: usize, len: usize) {
    let others = elsewhere(at, len);
    let pages = at / PAGE..at.saturating_add(len).div_ceil(PAGE);
    let noting = EPOCHS.noting(pages.clone().chain(others.iter().flat_map(|(_, o)| o.iter().map(|&o| o / PAGE))));
    let now = next_asking();
    j.ahead_asked = now;
    let by_parts = crate::perf::wrote_parts();
    let parts = |page: usize| if by_parts { parts_met(page, at, len) } else { WHOLE };
    for page in pages {
        EPOCHS.note(page, epochs_parts(parts(page)), now);
    }
    for (page, others) in others {
        let parts = parts(page / PAGE);
        for other in others {
            EPOCHS.note(other / PAGE, epochs_parts(parts), now);
        }
    }
    drop(noting);
    drop(j);
}

/// The 4 KiB parts of page `page` (a number of [`PAGE`]s) that
/// `[at, at + len)` meets, a bit each ([`WHOLE`] if all); none if it does
/// not meet the page. Every byte written lies in a part that is named, so a
/// refresh that takes the named parts again (`parts_written`) loses none.
///
/// The title's buffer copies done at submission are many small writes
/// (about 14,000 a frame of about 480 bytes in #3500's count). Marked
/// whole, each made the next refresh of every copy holding its page take
/// all 16 parts again, where one changed. The parts are what the kernel's
/// answers keep already (`VICTORY_PAGE_PARTS`).
fn parts_met(page: usize, at: usize, len: usize) -> u16 {
    let start = page.saturating_mul(PAGE);
    let (from, to) = (at.max(start), at.saturating_add(len).min(start.saturating_add(PAGE)));
    if from >= to {
        return 0;
    }
    let (first, last) = ((from - start) / KERNEL_PAGE, (to - 1 - start) / KERNEL_PAGE);
    let bits = (1u32 << (last + 1)) - (1u32 << first);
    if bits as u16 == WHOLE { WHOLE } else { bits as u16 }
}

/// The 64 KiB blocks at other addresses that show pages of `[at, at +
/// len)` ([`elsewhere`]), each once.
fn other_blocks(at: usize, len: usize) -> Vec<usize> {
    let mut others: Vec<usize> = elsewhere(at, len).into_iter().flat_map(|(_, others)| others).collect();
    others.sort_unstable();
    others.dedup();
    others
}

/// `[at, at + len)` is written in a way the guards do not see (our own
/// write, a file read the kernel does): the placed textures there change
/// with no descriptor written, and so do those at every other address that
/// shows the same pages (cool_fox #136).
fn written_unseen(at: usize, len: usize) {
    crate::descriptor::host::remapped(at, len);
    for other in other_blocks(at, len) {
        crate::descriptor::host::remapped(other, BLOCK);
    }
}

/// The blocks of `[at, at + len)` whose pages the title shows at other
/// addresses too, and there.
fn elsewhere(at: usize, len: usize) -> Vec<(usize, Vec<usize>)> {
    if !view_guard() || len == 0 {
        return Vec::new();
    }
    crate::inplace::shown_elsewhere(at / BLOCK * BLOCK, at.saturating_add(len))
}

/// One kernel asking for `pieces` (page ranges in order); by halves if it
/// fails, as a run across two reservations or into memory that is not
/// write-watched does. A piece alone is left to [`writes`]. Adds what was
/// asked to `asked` and the pages found written to `written`.
fn ask_run(pieces: &[(usize, usize)], asked: &mut Vec<(usize, usize)>, written: &mut Vec<(usize, u16)>) {
    if pieces.len() < 2 {
        return;
    }
    let first = pieces[0].0;
    let last = pieces.iter().map(|p| p.1).max().unwrap_or(first);
    if !known_view(first, last)
        && let Some(pages) = kernel_written(first, last)
    {
        written.extend(pages);
        asked.push((first, last));
        return;
    }
    let (a, b) = pieces.split_at(pieces.len() / 2);
    ask_run(a, asked, written);
    ask_run(b, asked, written);
}

/// What [`writes`] would say of `[start, end)` from the journal alone, if
/// the range lies in one asked ahead ([`ask_ahead`], [`ask_once`]): the
/// pages written since tracking began and the asking that last found each
/// written, with the number of the asking that stands (as [`writes`] gives
/// it). `None` if the kernel would have to be asked.
pub(crate) fn asked(start: usize, end: usize) -> Option<(u64, Vec<(usize, u64)>)> {
    let (first, last) = (start / PAGE, end.div_ceil(PAGE));
    epochs_start();
    let j = journal();
    if on_locked(&j) {
        if covers(&j.ahead, first, last) {
            let at = j.ahead_asked;
            drop(j);
            epoch_stat(0, 1);
            return Some((at, epochs_list(first, last)));
        }
        drop(j);
        return owned(first, last).then(|| journal_now(first, last));
    }
    let of = |j: &Journal| j.written.range(first..last).map(|(&p, &w)| (p, w)).collect();
    if covers(&j.ahead, first, last) {
        return Some((j.ahead_asked, of(&j)));
    }
    // Its owner tells its writes: an asking of its own, with nothing asked.
    owned(first, last).then(|| (next_asking(), of(&j)))
}

/// The pages of `[start, end)` (whole pages) as last written, for pages
/// written since tracking began: `(page number, asking)` in page order, and
/// this asking's number, which is higher than any in the list but those the
/// kernel just reported. `None` if the memory is not write-watched (nor,
/// with `guarded`, view memory, which is then guarded).
pub(crate) fn writes(start: usize, end: usize, guarded: bool) -> Option<(u64, Vec<(usize, u64)>)> {
    writes_with(start, end, guarded, true)
}

/// [`writes`]; with `standing` false not from a submission's asking that
/// stands, which may be older than what the caller has to see (the kernel
/// is asked, or the guards' bits looked at, as for a range none holds).
fn writes_with(start: usize, end: usize, guarded: bool, standing: bool) -> Option<(u64, Vec<(usize, u64)>)> {
    let (first, last) = (start / PAGE, end.div_ceil(PAGE));
    epochs_start();
    // Asked ahead with the submission's other ranges: the journal has it.
    if let Some(known) = answer_ahead(standing, first, last) {
        return Some(known);
    }
    // Memory of ours whose owner tells its writes: the journal has them.
    if owned(first, last) {
        return Some(journal_now(first, last));
    }
    // Read-only since an asking noted it: the bits first, then the journal.
    if guarded && published(start, end) {
        #[cfg(feature = "diagnostics")]
        {
            tally(2, 1);
            crate::faultbook::note(crate::faultbook::What::Known, first, last, 0);
        }
        return Some(journal_now(first, last));
    }
    let mut guards_asked = false;
    // (View memory read-only by our hand: the kernel would refuse.)
    let refused = guarded && light() && PROTECTED.any(first, last);
    // (Known view memory, `VICTORY_SKIP_VIEW_ASK`: the kernel would refuse.)
    let skipped = !refused && known_view(first, last);
    // S3 (`VICTORY_ASK_FLUSH=1` and a reservation noted): a per-copy asking
    // inside one noted reservation answers from this flush's one walk of the
    // whole reservation, not from a walk of its own. Ranges outside noted
    // reservations, and every path with the switch off, take the old way.
    let mut reservation_refused = false;
    if !refused && !skipped && standing && ask_by_res() && journal().asking {
        match ask_reservation_once(first, last) {
            Some(Some(known)) => return Some(known),
            // The kernel refused the whole (a view in a hole, a run gone):
            // the guards decide below, as for `kernel_written`'s `None`.
            Some(None) => reservation_refused = true,
            // Not wholly in a noted reservation: the old per-copy path.
            None => {}
        }
    }
    // Asked, and the answer noted, with the range held: nothing else asks
    // about any of it in between.
    let _range = Asking::hold(first, last);
    if let Some(known) = answer_ahead(standing, first, last) {
        return Some(known);
    }
    let pages = match if refused || skipped || reservation_refused { None } else { kernel_written(first, last) } {
        Some(pages) => pages,
        None => {
            guards_asked = true;
            if !guarded {
                return None;
            }
            #[cfg(feature = "diagnostics")]
            let guarding = std::time::Instant::now();
            let written = guard(first * PAGE, last * PAGE).map(|pages| pages.into_iter().map(|p| (p, WHOLE)).collect::<Vec<_>>());
            #[cfg(feature = "diagnostics")]
            {
                use crate::copystat::{C, add};
                let us = guarding.elapsed().as_micros() as u64;
                add(C::GuardUs, us);
                if written.is_some() {
                    add(C::Watches, 1);
                    add(C::WatchUs, us);
                    slow(us);
                }
            }
            match written {
                Some(written) => written,
                // Not a view (any more), though noted one: the runtime's word
                // of the change did not come. Forgotten, and asked as before.
                None if skipped => {
                    views_forget(first, last);
                    guards_asked = false;
                    kernel_written(first, last)?
                }
                None => return None,
            }
        }
    };
    if pages.is_empty() {
        // Nothing to note: the others may go on reading.
        return Some(journal_now(first, last));
    }
    let answer = note_found(&pages, first, last);
    // Noted: what the guards made clean of it is known by its bits from
    // now on. (The range is still held: no other asking of any of it came
    // between.)
    if guards_asked && light() {
        publish(&pages.iter().map(|p| p.0).collect::<Vec<_>>());
    }
    Some(answer)
}

/// Whether nothing of `[start, end)` was written that a copy with the notes
/// `copied` (the asking after which each page from page `base` on was taken)
/// and `ranged` (the asking after which a range that holds this one was
/// taken whole, or 0) does not hold, as [`writes`] would answer with nothing
/// asked: the submission's asking covers the range, or its blocks are known
/// by their bits. `false` if something would have to be asked.
pub(crate) fn nothing_new(start: usize, end: usize, base: usize, copied: &[u64], ranged: u64) -> bool {
    let (first, last) = (start / PAGE, end.div_ceil(PAGE));
    // The bits first, then the journal, as in `writes`.
    let known = published(start, end);
    #[cfg(feature = "diagnostics")]
    if known {
        crate::faultbook::note(crate::faultbook::What::Known, first, last, 1);
    }
    let known = known || owned(first, last);
    // Known without the journal's `ahead`: nothing of the journal is held.
    if known && epochs_on() {
        let Some(taken) = first.checked_sub(base).and_then(|from| copied.get(from..last - base)) else {
            return false;
        };
        return epochs_holds(first, last, taken, ranged);
    }
    let j = journal();
    if !known && !covers(&j.ahead, first, last) {
        return false;
    }
    let Some(taken) = first.checked_sub(base).and_then(|from| copied.get(from..last - base)) else {
        return false;
    };
    if on_locked(&j) {
        drop(j);
        return epochs_holds(first, last, taken, ranged);
    }
    taken_holds(first, taken, ranged, j.written.range(first..last).map(|(&page, &write)| (page, write)))
}

/// [`nothing_new`] once the journal may be read: whether a copy whose pages
/// from page `first` on were taken after the askings `taken`, and of which a
/// range that holds them all was taken whole after `ranged` (or 0), holds
/// every page's last write in `written` (page, asking; pages from `first`).
pub(crate) fn taken_holds(first: usize, taken: &[u64], ranged: u64, mut written: impl Iterator<Item = (usize, u64)>) -> bool {
    (ranged != 0 || taken.iter().all(|&at| at != 0)) && written.all(|(page, write)| write <= taken[page - first].max(ranged))
}

/// Whether many `nothing_new` checks run under one shared read of the
/// journal (`VICTORY_JOURNAL_BATCH=0`: one read each, as before).
pub(crate) fn journal_batch() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_JOURNAL_BATCH").is_none_or(|v| v != "0"))
}

/// One shared read of the journal, for a batch of [`nothing_new`] checks.
pub(crate) struct JournalRead(std::sync::RwLockReadGuard<'static, Journal>);

pub(crate) fn journal_read() -> JournalRead {
    epochs_start();
    JournalRead(journal())
}

impl JournalRead {
    /// [`nothing_new`] when every page of `[start, end)` was taken at
    /// `min_taken` or later (the least of the pages' notes, the `ranged` one
    /// counted). What is true of it is true of the exact check, so `false`
    /// means "ask the exact one", not "something is new".
    pub(crate) fn nothing_new_min(&self, start: usize, end: usize, min_taken: u64) -> bool {
        if min_taken == 0 {
            return false;
        }
        let (first, last) = (start / PAGE, end.div_ceil(PAGE));
        let known = published(start, end);
        #[cfg(feature = "diagnostics")]
        if known {
            crate::faultbook::note(crate::faultbook::What::Known, first, last, 1);
        }
        let known = known || owned(first, last);
        let j = &*self.0;
        if !known && !covers(&j.ahead, first, last) {
            return false;
        }
        if on_locked(j) {
            // (No wait under the lock: a note under way means "ask".)
            let mut waits = crate::epochs::Waits::default();
            let held = EPOCHS.scan(first, last, crate::epochs::Under::GiveUp, &mut waits, |_, write| write <= min_taken);
            epoch_waits(waits);
            return held == Some(true);
        }
        j.written.range(first..last).all(|(_, &write)| write <= min_taken)
    }
}

impl Tracked {
    /// Takes changed pages of `[from, to)`, cut to the tracked range. A
    /// partial page stays changed so a later take can read its other bytes.
    pub(crate) fn take(&self, from: usize, to: usize) -> Vec<(usize, usize)> {
        self.take_with(from, to, true)
    }

    /// [`Tracked::take`] of what was written up to now: never answered from
    /// a submission's asking that stands (`crate::descriptor::heap_ticket`:
    /// a round of the heaps' records stands for every submission put in the
    /// line before it began, and an asking that stands may be older).
    pub(crate) fn take_now(&self, from: usize, to: usize) -> Vec<(usize, usize)> {
        self.take_with(from, to, false)
    }

    fn take_with(&self, from: usize, to: usize, standing: bool) -> Vec<(usize, usize)> {
        let (from, to) = (from.max(self.start), to.min(self.end));
        if from >= to {
            return Vec::new();
        }
        let Some((_, pages)) = writes_with(from, to, true, standing) else {
            return Vec::new();
        };
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let mut new: Vec<(usize, u64)> = Vec::new();
        for (page, write) in pages {
            let last = seen.get(&page).copied();
            if last.is_some_and(|last| last >= write) || (page * PAGE).max(from) >= ((page + 1) * PAGE).min(to) {
                continue;
            }
            // Keep partial pages dirty: the caller has not taken the rest.
            if (page * PAGE).max(self.start) >= from
                && ((page + 1) * PAGE).min(self.end) <= to
            {
                seen.insert(page, write);
            }
            new.push((page, last.unwrap_or(0)));
        }
        // Of a page taken before, the parts written since, where they are
        // known (`VICTORY_TAKE_PARTS=0`: the page).
        let parts = if crate::toggled!("VICTORY_TAKE_PARTS") { parts_written(&new) } else { vec![WHOLE; new.len()] };
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        for (&(page, last), &parts) in new.iter().zip(&parts) {
            let mut parts = if last == 0 { WHOLE } else { parts };
            while parts != 0 {
                let first = parts.trailing_zeros() as usize;
                let past = first + (!(parts >> first)).trailing_zeros() as usize;
                parts &= if past >= PARTS { 0 } else { u16::MAX << past };
                let (start, end) = ((page * PAGE + first * KERNEL_PAGE).max(from), (page * PAGE + past.min(PARTS) * KERNEL_PAGE).min(to));
                if start >= end {
                    continue;
                }
                match ranges.last_mut() {
                    Some((_, last)) if *last == start => *last = end,
                    _ => ranges.push((start, end)),
                }
            }
        }
        ranges
    }
}

/// Guarded blocks of view memory.
const BLOCK: usize = PAGE;

/// Whether the refreshes of host copies go the light way
/// (`VICTORY_LIGHT_REFRESH=0`: as before): view memory nothing wrote since
/// it was last asked about is known by its bits ([`PUBLISHED`]), a copy
/// nothing of whose range changed is told so before any thread is woken
/// for it (`crate::host`, `Shadow::nothing_new`), and the ends of a range,
/// pages the range holds in part, are not copied again at every refresh
/// (`Shadow::copy_stale`).
///
/// A frame asked about view memory some 1,500 times, for nearly all of it
/// to hear that nothing was written, on up to seven threads at once, each
/// asking under the guards' one lock and behind [`ASKING`]'s: 94 ms a frame
/// of all threads' time (run record-1), most of it waiting.
pub(crate) fn light() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LIGHT_REFRESH").is_none_or(|v| v != "0"))
}

/// A bit per block of the address space, in pieces made when first needed
/// and never let go.
struct Bits([std::sync::atomic::AtomicPtr<BitsPiece>; Bits::PIECES]);

/// The bits of 4 GiB.
type BitsPiece = [std::sync::atomic::AtomicU64; Bits::WORDS];

impl Bits {
    const WORDS: usize = 1 << 10;
    /// 128 TiB, what a process has.
    const PIECES: usize = 1 << 15;

    const fn new() -> Bits {
        Bits([const { std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()) }; Bits::PIECES])
    }

    fn piece(&self, word: usize) -> Option<&BitsPiece> {
        let piece = self.0.get(word / Bits::WORDS)?.load(std::sync::atomic::Ordering::Acquire);
        // SAFETY: null, or a piece made by `set`, which is never freed.
        unsafe { piece.as_ref() }
    }

    fn set(&self, block: usize) {
        self.claim(block);
    }

    /// [`Bits::set`]; whether it was not set before (of threads setting it
    /// at once, one alone gets `true`: one `fetch_or` decides).
    fn claim(&self, block: usize) -> bool {
        use std::sync::atomic::Ordering::{AcqRel, Acquire, SeqCst};
        let word = block / 64;
        let Some(place) = self.0.get(word / Bits::WORDS) else {
            return false;
        };
        if place.load(Acquire).is_null() {
            let piece: Box<BitsPiece> = Box::new([const { std::sync::atomic::AtomicU64::new(0) }; Bits::WORDS]);
            let piece = Box::into_raw(piece);
            if place.compare_exchange(std::ptr::null_mut(), piece, AcqRel, Acquire).is_err() {
                // SAFETY: made just now, and another thread's is there.
                drop(unsafe { Box::from_raw(piece) });
            }
        }
        let bit = 1u64 << (block % 64);
        self.piece(word).is_some_and(|piece| piece[word % Bits::WORDS].fetch_or(bit, SeqCst) & bit == 0)
    }

    /// Sixty-four of them.
    fn word(&self, word: usize) -> u64 {
        self.piece(word).map_or(0, |piece| piece[word % Bits::WORDS].load(std::sync::atomic::Ordering::SeqCst))
    }

    /// Whether it was set, and is no more.
    fn take(&self, block: usize) -> bool {
        self.any(block, block + 1) && {
            let (word, bit) = (block / 64, 1 << (block % 64));
            self.piece(word)
                .is_some_and(|piece| piece[word % Bits::WORDS].fetch_and(!bit, std::sync::atomic::Ordering::SeqCst) & bit != 0)
        }
    }

    fn clear(&self, block: usize) {
        let word = block / 64;
        if let Some(piece) = self.piece(word) {
            // Ahead of the protection's change, and seen by whoever the
            // writer tells of its write.
            piece[word % Bits::WORDS].fetch_and(!(1 << (block % 64)), std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Whether a bit of `[first, last)` is set.
    fn any(&self, first: usize, last: usize) -> bool {
        let mut block = first;
        while block < last {
            let word = block / 64;
            let until = ((word + 1) * 64).min(last);
            let mask = (u64::MAX >> (64 - (until - block))) << (block % 64);
            match self.piece(word) {
                Some(piece) => {
                    if piece[word % Bits::WORDS].load(std::sync::atomic::Ordering::SeqCst) & mask != 0 {
                        return true;
                    }
                    block = until;
                }
                // None of the piece's.
                None => block = (word / Bits::WORDS + 1) * Bits::WORDS * 64,
            }
        }
        false
    }

    /// Whether the bits of all of `[first, last)` are set (not so of none).
    fn all(&self, first: usize, last: usize) -> bool {
        let mut block = first;
        while block < last {
            let word = block / 64;
            let until = ((word + 1) * 64).min(last);
            let mask = (u64::MAX >> (64 - (until - block))) << (block % 64);
            let Some(piece) = self.piece(word) else {
                return false;
            };
            if piece[word % Bits::WORDS].load(std::sync::atomic::Ordering::Acquire) & mask != mask {
                return false;
            }
            block = until;
        }
        first < last
    }
}

/// The blocks that are read-only by our hand, not written since, and of
/// which the journal holds every write from before that: for those, what
/// [`writes`] answers is in the journal, and neither the kernel, nor the
/// guards' lock, nor [`ASKING`] need be asked.
///
/// Why that is so: a block's bit is set under the guards' lock while the
/// block is clean, by the asking that made it clean, after that asking noted
/// in the journal what it found ([`publish`]). It is cleared under the same
/// lock, before the block becomes writable again ([`open`]) or is forgotten
/// ([`title_memory_remapped`]). So while the bit is set nothing can have
/// written the block through this address, and who sees the bit and looks
/// at the journal after that finds every earlier write in it. A write that
/// comes while the bit is looked at is no different from one that comes just
/// after an asking: the next asking finds the block open.
///
/// So too for the blocks of placeholders that were copied as zeros
/// (`Guards::held`): nothing can be there before the runtime maps it, and
/// it tells of that ([`title_memory_remapped`]) before the title is.
static PUBLISHED: Bits = Bits::new();

/// The blocks read-only by our hand, or about to be: set under the guards'
/// lock ahead of the protection, cleared under it when the block is open
/// again. Who finds none set has no guard to open and need not wait for the
/// lock ([`writing`]): some 700 pieces a frame are landed in memory that is
/// no view.
static PROTECTED: Bits = Bits::new();

/// The blocks an asking has noted read-only and clean and not yet made so
/// (`Guards::arming`, one bit each): set under the guards' lock with
/// `PROTECTED`, cleared under it when the arming is settled. The fast path of
/// `title_memory_written` looks here without the lock (`VICTORY_LOCK_TRIM`):
/// a block being armed is neither `protected` nor made so yet, and a write
/// under it must still open it.
static ARMING: Bits = Bits::new();

#[cfg(test)]
thread_local! {
    /// Tests: [`lock_trim`] for this thread, whatever the switch says.
    static LOCK_TRIM_HERE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// `VICTORY_LOCK_TRIM=1` (default 0): `title_memory_written` skips the
/// guards' lock when neither `PROTECTED` nor `ARMING` marks a block of its
/// range (nothing to count or open), and `bury` skips a retirement shard
/// whose oldest entry has not finished yet. Off: exactly the paths above.
pub(crate) fn lock_trim() -> bool {
    #[cfg(test)]
    if let Some(on) = LOCK_TRIM_HERE.get() {
        return on;
    }
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_LOCK_TRIM") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_LOCK_TRIM").is_ok_and(|v| v.trim() == "1"))
}

/// The blocks the title's bytes were put in beside their guards
/// ([`put_beside`]) and that no asking has told as written since. Such a
/// block is as it was else: read-only, clean, and an asking that finds its
/// bit here takes the bit and tells it as written.
///
/// The bit is set when the bytes are in, at every view of the page, and
/// [`PUBLISHED`]'s is cleared after that. So an asking either finds the bit
/// or came before the title's thread went on from its write; and who takes
/// the bit reads the bytes after.
static BESIDE: Bits = Bits::new();

/// The blocks the kernel said are view memory (`MEM_MAPPED`, [`is_view`]),
/// noted with `VICTORY_SKIP_VIEW_ASK` on (TaynanGT/Vice-Tay#294) and
/// forgotten when the runtime changes what is there. A block is
/// allocation-sized, so a range with one of them is not one write-watched
/// reservation and the kernel refuses to be asked about it: it is not
/// asked ([`known_view`]).
static VIEWS: Bits = Bits::new();

/// Since the last frame line: write-watch askings not made for known views.
#[cfg(feature = "diagnostics")]
static VIEW_SKIPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// [`VIEW_SKIPS`], taken.
#[cfg(feature = "diagnostics")]
pub(crate) fn view_skips() -> u64 {
    VIEW_SKIPS.swap(0, std::sync::atomic::Ordering::Relaxed)
}

/// With `VICTORY_SKIP_VIEW_ASK`: whether a block of `[first, last)` is
/// known view memory ([`VIEWS`]), which the kernel would refuse to be asked
/// about. Counted as a skip.
fn known_view(first: usize, last: usize) -> bool {
    let known = crate::perf::skip_view_ask() && VIEWS.any(first, last);
    #[cfg(feature = "diagnostics")]
    if known {
        VIEW_SKIPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    known
}

/// What was noted of `[first, last)` in [`VIEWS`] is forgotten (whatever
/// the switch: a note of the switch's earlier time is not kept).
fn views_forget(first: usize, last: usize) {
    if VIEWS.any(first, last) {
        (first..last).for_each(|block| VIEWS.clear(block));
    }
}

/// How much was put into a block beside its guard since it was last told as
/// written (`crate::titlewrite::MOST`), by a few bits of its number.
static PUT: [std::sync::atomic::AtomicU32; 1 << 13] = [const { std::sync::atomic::AtomicU32::new(0) }; 1 << 13];

fn put_count(block: usize) -> &'static std::sync::atomic::AtomicU32 {
    &PUT[block % PUT.len()]
}

/// The puts of [`put_beside`] under way (raised before the bytes go in,
/// lowered after the block's bits are set), by a few bits of the number of
/// each view's block (lowered after the bits are set and the texture pass is
/// told); a clash only makes another block count as written, the safe side. [`INFLIGHT_ANY`]: all of them, so that the askings look at none
/// while no put is under way.
///
/// Why: the bytes are visible to other threads the moment they are in, and
/// the bit comes a few instructions later (a whole time slice if the thread
/// is descheduled in between). A thread that reads the bytes and submits
/// would find "nothing new" and the submission would read the old ones
/// (CP-A25: the store came before its submit). Setting the bit before the
/// bytes does not do: an asking could take it before they land. So an asking
/// that finds a put in flight answers "written" for the block and leaves the
/// bit, which comes, for the next asking.
static INFLIGHT: [std::sync::atomic::AtomicU32; 1 << 13] = [const { std::sync::atomic::AtomicU32::new(0) }; 1 << 13];
#[repr(align(64))]
struct Padded(std::sync::atomic::AtomicU32);
static INFLIGHT_ANY_PADDED: Padded = Padded(std::sync::atomic::AtomicU32::new(0));
/// (A line of its own.)
#[allow(non_upper_case_globals)]
static INFLIGHT_ANY: &std::sync::atomic::AtomicU32 = &INFLIGHT_ANY_PADDED.0;

/// Whether the askings look at the puts in flight at all: set once at launch
/// when `VICTORY_COPY_BESIDE` or `VICTORY_STORE_BESIDE` is on
/// ([`crate::titlewrite::on_at_launch`]), never written after, so with both
/// off the four sites that look ([`published`], [`publish`], [`guard`] twice)
/// load this cold flag and nothing else. (In the tests it starts on.)
static BESIDE_COLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(cfg!(test));

#[inline]
pub(crate) fn beside_cold() -> bool {
    BESIDE_COLD.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(test)]
thread_local! {
    /// A step of a put's tail (or what an asking does), run once by the test
    /// that set it, on this thread: at the point between the two loads of an
    /// asking ([`between_loads`]) or between a put's bits and its tell
    /// ([`before_tell`]).
    static BETWEEN: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    static BEFORE_TELL: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

/// Test hook: the spot between the load of the puts in flight and the load of
/// the BESIDE bits (in either order), where a put's tail may run.
#[inline(always)]
fn between_loads() {
    #[cfg(test)]
    if let Some(step) = BETWEEN.with(|h| h.borrow_mut().take()) {
        step();
    }
}

/// Test hook: after a put's bits are set, before the texture pass is told.
#[inline(always)]
fn before_tell() {
    #[cfg(test)]
    if let Some(step) = BEFORE_TELL.with(|h| h.borrow_mut().take()) {
        step();
    }
}

/// Puts under way at these views, until dropped.
struct InFlight([usize; 8]);

impl InFlight {
    fn raise(shown: &[usize; 8]) -> InFlight {
        use std::sync::atomic::Ordering::SeqCst;
        // (Each block's number and one, so that 0 is none.)
        let mut marked = [0; 8];
        for (mark, &view) in marked.iter_mut().zip(shown) {
            if view != 0 {
                *mark = view / BLOCK + 1;
                INFLIGHT[(*mark - 1) % INFLIGHT.len()].fetch_add(1, SeqCst);
                INFLIGHT_ANY.fetch_add(1, SeqCst);
            }
        }
        InFlight(marked)
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering::SeqCst;
        for &marked in self.0.iter().filter(|&&b| b != 0) {
            INFLIGHT[(marked - 1) % INFLIGHT.len()].fetch_sub(1, SeqCst);
            INFLIGHT_ANY.fetch_sub(1, SeqCst);
        }
    }
}

/// Whether a put is under way at a block of `[first, last)` (of a very long
/// range: any).
///
/// Read BEFORE the BESIDE and PUBLISHED bits, never after (P1-D). The put
/// does: raise (RMW), bytes, BESIDE claim (RMW), PUBLISHED clear (RMW),
/// lower (RMW, the release). An asking that saw the bytes, so that the raise
/// is behind it, loads the count: still up, and it answers written; or down,
/// and the lower it read is after the claim and the clear in the put's own
/// order, so the loads of the bits that come after are bound to see them
/// (acquire reading a release RMW; here all are SeqCst). Read the other way
/// round, a put that does its whole tail between the two loads leaves a bit
/// the asking did not look at and a count it finds down. On x86 loads are
/// not reordered with loads and every RMW is a full fence, so the program
/// order of the loads and of the put's RMWs is what the other thread sees;
/// on a weaker memory (ARM) it is the acquire on the count's load and the
/// release of the lower that carry it, and the asking's own edge from the
/// bytes it saw to its loads (the title's call into the submission).
fn in_flight(first: usize, last: usize) -> bool {
    use std::sync::atomic::Ordering::SeqCst;
    beside_cold() && INFLIGHT_ANY.load(SeqCst) != 0 && (last.saturating_sub(first) > 4096 || (first..last).any(|b| INFLIGHT[b % INFLIGHT.len()].load(SeqCst) != 0))
}

/// [`in_flight`] of the sixty-four blocks of a word of [`Bits`].
fn in_flight_word(word: usize) -> u64 {
    use std::sync::atomic::Ordering::SeqCst;
    if !beside_cold() || INFLIGHT_ANY.load(SeqCst) == 0 {
        return 0;
    }
    (0..64).filter(|bit| INFLIGHT[(word * 64 + bit) % INFLIGHT.len()].load(SeqCst) != 0).fold(0, |all, bit| all | 1 << bit)
}

/// Whether this thread runs below normal priority: an idle title thread
/// that is descheduled while it holds the mapping permits (a remap queues
/// behind it, and the readers behind that) is the freeze of STREAM-HITCH-1.
fn below_normal() -> bool {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadPriority};
    // SAFETY: a plain query of this thread.
    unsafe { GetThreadPriority(GetCurrentThread()) < 0 }
}

/// Whether [`put_beside`] put it there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Beside {
    Done,
    /// The block has had its share.
    Full,
    /// Not guarded, or there is no other way to its page, or the runtime is
    /// changing a mapping.
    Cannot,
}

/// Whether a block of `[at, at + len)` is (or is about to be) read-only by
/// our hand. `len` is not 0.
#[inline]
pub(crate) fn guards_any(at: usize, len: usize) -> bool {
    PROTECTED.any(at / BLOCK, (at.saturating_add(len) - 1) / BLOCK + 1)
}

/// The title's bytes for a guarded block, put in by `put` at our own view of
/// the same page: it is given what to add to an address of the block (as by
/// `wrapping_add`). `weight`: how much of the block's share it is.
pub(crate) fn put_beside(block: usize, weight: u32, put: impl FnOnce(usize)) -> Beside {
    use std::sync::atomic::Ordering::Relaxed;
    use crate::titlewrite::{R, refused};
    if !light() || !view_guard() || !PROTECTED.any(block, block + 1) {
        refused(R::NotGuarded);
        return Beside::Cannot;
    }
    let count = put_count(block);
    if count.load(Relaxed) + weight > crate::titlewrite::MOST {
        refused(R::Full);
        return Beside::Full;
    }
    // Opens as before (holding no permit): a thread below normal priority
    // may be descheduled for long inside the put.
    if below_normal() {
        refused(R::Low);
        return Beside::Cannot;
    }
    // No mapping changes until all is told: a view of the page that came
    // after the look at them would not be.
    let Some(_reading) = title_memory_reading_now() else {
        refused(R::Busy);
        return Beside::Cannot;
    };
    let Some((page, shown)) = crate::inplace::beside_page(block * BLOCK) else {
        refused(R::NoPage);
        return Beside::Cannot;
    };
    let held = std::time::Instant::now();
    // Counted from before the bytes are in until the bits are set and the
    // pass is told: an asking that comes between finds the block written
    // ([`INFLIGHT`]).
    let flight = InFlight::raise(&shown);
    put(page.wrapping_sub(block * BLOCK));
    count.fetch_add(weight, Relaxed);
    // (Whether any view's bit was not set yet: the pass is told then, and
    // again after an asking took the bit.)
    let mut fresh = false;
    for view in shown.iter().filter(|&&view| view != 0) {
        fresh |= BESIDE.claim(view / BLOCK);
    }
    for view in shown.iter().filter(|&&view| view != 0) {
        PUBLISHED.clear(view / BLOCK);
    }
    // As a write that opens a guard: the bytes are visible and the block's
    // bit is set, no mapping permit is held, no lock of the guards' is.
    drop(_reading);
    crate::titlewrite::longest_hold(held.elapsed());
    before_tell();
    if fresh {
        told_beside(block);
    }
    // Lowered last, after the tell: a second put of the block that comes
    // while this one is descheduled before its tell sets no new bit and tells
    // nobody, and an asking may have taken the bit meanwhile; until the tell
    // is made the block reads written to every asking (the tell takes no
    // permit, so the count holds nothing up). Release for whoever reads it.
    drop(flight);
    Beside::Done
}

/// Bytes were put in beside the guard of `block` and its bit is new: the
/// texture pass is told as [`opened_for_writing`] tells it
/// (`VICTORY_GUARD_TELLS_TEXTURES=1`), else it would read the old texels
/// until a fingerprint look found the change (CP-A25, WT-A9). Counted
/// (`crate::titlewrite::TELL`): bits new, told, slots made due by those, the
/// nanoseconds spent here (with the tell off: the look at it).
fn told_beside(block: usize) {
    use crate::titlewrite::TELL;
    use std::sync::atomic::Ordering::Relaxed;
    let began = std::time::Instant::now();
    TELL[0].fetch_add(1, Relaxed);
    if tells_textures() {
        let due = &crate::descriptor::host::GUARD_TELLS[2];
        let before = due.load(Relaxed);
        tell_textures(block);
        TELL[1].fetch_add(1, Relaxed);
        TELL[2].fetch_add(due.load(Relaxed).saturating_sub(before), Relaxed);
    }
    TELL[3].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
}

/// The title is about to write block by block around `at`: as by a fault.
///
/// With [`open_unlocked_on`] (`VICTORY_OPEN_UNLOCKED`): a block guarded
/// alone is opened with no take of the guards' lock ([`open_unlocked`]); one
/// that is not (another view shows its pages, an asking is arming it, its
/// last opening outside the lock is not settled) falls back to the lock, as
/// before. Counted for the frame line ([`OPENS`]).
pub(crate) fn opened_for_writing(at: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    if open_unlocked_on() {
        let block = at / BLOCK;
        match open_unlocked(block) {
            Unlocked::Opened => {
                OPENS[0].fetch_add(1, Relaxed);
                if tells_textures() {
                    tell_textures(block);
                }
                return;
            }
            Unlocked::Open => {
                OPENS[1].fetch_add(1, Relaxed);
                return;
            }
            Unlocked::Another => {
                // Writable once that is done (or guarded anew since: then
                // the write faults, as any).
                OPENS[1].fetch_add(1, Relaxed);
                wait_opening(block, block + 1);
                return;
            }
            Unlocked::Declined => {
                OPENS[3].fetch_add(1, Relaxed);
            }
        }
    }
    OPENS[2].fetch_add(1, Relaxed);
    let mut g = guards();
    if open(&mut g, at, at + 1) != 0 {
        g.opened(at / BLOCK);
        drop(g);
        if tells_textures() {
            tell_textures(at / BLOCK);
        }
    }
}

/// Whether a write of the title's that opens a guard tells the texture pass
/// (`VICTORY_GUARD_TELLS_TEXTURES=1`; off unless asked for), and the pass
/// guards the memory of the textures picked by index it uploads or finds as
/// they were ([`arm_for_textures`]).
///
/// Why: such a texture is uploaded without asking the guards
/// (`crate::texture` `once`), and then only looks at its fingerprint, at 4,
/// 12, 40, 120 and 400 frames, find that the title wrote it (its own copy,
/// with no descriptor written and nothing mapped): 26,000 times in a play of
/// 7.7 minutes (run 030601-mem5n), found a median 18 frames and up to 14,690
/// frames after the upload, the old texture on screen until then. A write of
/// the title's to guarded view memory faults once and opens the block; that
/// fault now also tells the pass, at every address the page is shown at
/// (`crate::descriptor::host::guard_told`), as [`writing`] and
/// [`kernel_writing`] tell of ours and the kernel's. The slots there are
/// looked at two frames on, from the bytes title memory holds then
/// (`crate::texture::unchanged` digests them whole), with the guard made
/// again before that read. Nothing but when they are read changes.
pub(crate) fn tells_textures() -> bool {
    #[cfg(test)]
    {
        TELLS_IN_TEST.get()
    }
    #[cfg(not(test))]
    {
        tells_textures_asked()
    }
}

/// [`tells_textures`] outside the tests: 0 off, 1 on, 2 not read yet (the
/// variable is read at the first call; the mod menu may set it since,
/// [`set_tells_textures`]). One load in the fault handler, as the
/// `OnceLock` before it.
static TELLS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);

/// `VICTORY_GUARD_TELLS_TEXTURES`'s value as [`tells_textures`] takes it:
/// on only for `1`.
pub(crate) fn parse_tells_textures(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| v == "1")
}

/// [`TELLS`] as a switch: the variable's value until the menu sets it.
pub(crate) fn tells_textures_asked() -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    match TELLS.load(Relaxed) {
        0 => false,
        1 => true,
        _ => {
            let read = u8::from(parse_tells_textures(std::env::var_os("VICTORY_GUARD_TELLS_TEXTURES").as_deref()));
            // A value the menu set meanwhile is kept.
            match TELLS.compare_exchange(2, read, Relaxed, Relaxed) {
                Ok(_) => read == 1,
                Err(now) => now == 1,
            }
        }
    }
}

/// Turns [`tells_textures`] on or off while the title runs (the mod menu).
/// Safe at any moment: the fault handler, the texture pass's arming (`draw`)
/// and the 5-second line each read it on their own, and nothing kept depends
/// on it having been the same before. Turned on, only textures uploaded or
/// looked at from then on are guarded for the pass (those before are found
/// by their fingerprint looks, as with it off); turned off, the guards the
/// pass made stay as ordinary guards (a write opens one, untold), and the
/// ranges told already are still taken by the next pass.
pub(crate) fn set_tells_textures(on: bool) {
    TELLS.store(u8::from(on), std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
thread_local! {
    /// [`tells_textures`], for the faults of this thread (the handler runs
    /// on the thread that faulted): off but in the tests that ask for it.
    static TELLS_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Since the start ([`tells_textures`]): title writes that opened a guard and
/// were told to the texture pass; the addresses told for them (every view of
/// the page); texture spans guarded by the pass; spans found guarded already.
pub(crate) static TEXTURE_TELLS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// The blocks told to the texture pass, by their address: for the tests.
#[cfg(test)]
static TOLD: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// Every address at which the title shows the page of the block at `at`: the
/// block's own when it is no view (or one of very many: what the title shows
/// where it has nothing, told at one view as the guards keep it).
fn told_views(at: usize, views: Vec<usize>) -> Vec<usize> {
    if views.is_empty() || views.len() > MANY_VIEWS {
        return vec![at];
    }
    views
}

/// The title wrote block `block`, whose guard opened: the placed textures in
/// its page, at every address the title shows the page at, are looked at by
/// the texture pass soon (`crate::descriptor::host::guard_told`). Not under
/// the guards' lock; it takes the views' (read) and the told ranges' lock, as
/// [`open`] and [`writing`] take theirs.
fn tell_textures(block: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    use crate::titlewrite::longest_tell_wait;
    let at = block * BLOCK;
    // Timed: the views' lock (read) and the told ranges' lock are the two
    // waits a store's handler did not have before (WT-A1); the longest of
    // each is on the host line.
    let began = std::time::Instant::now();
    let shown = crate::inplace::pages_of(at);
    longest_tell_wait(0, began.elapsed());
    let views = told_views(at, shown);
    TEXTURE_TELLS[0].fetch_add(1, Relaxed);
    TEXTURE_TELLS[1].fetch_add(views.len() as u64, Relaxed);
    for &view in &views {
        let asked = std::time::Instant::now();
        crate::descriptor::host::guard_told(view, BLOCK);
        longest_tell_wait(1, asked.elapsed());
    }
    longest_tell_wait(2, began.elapsed());
    #[cfg(test)]
    TOLD.lock().unwrap_or_else(|e| e.into_inner()).extend(views);
}

/// Guards the view memory `[start, end)` of a texture the pass picked by
/// index, unless it is so already, before the pass reads it
/// ([`tells_textures`]): the title's next write to any of its blocks faults
/// and tells the pass. An asking as any refresh's ([`writes`], with no
/// standing asking taken for it), whose answer is noted for every other copy
/// as usual. Memory the kernel watches for writes (no view) is left alone:
/// nothing of it faults. Whether it asked.
pub(crate) fn arm_for_textures(start: usize, end: usize) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    if start >= end || !view_guard() || crate::inplace::pages_of(start / BLOCK * BLOCK).is_empty() {
        return false;
    }
    if published(start, end) {
        TEXTURE_TELLS[3].fetch_add(1, Relaxed);
        return false;
    }
    TEXTURE_TELLS[2].fetch_add(1, Relaxed);
    writes_with(start, end, true, false).is_some()
}

/// An asking made blocks of `pages` clean and noted them in the journal.
fn publish(pages: &[usize]) {
    let g = guards();
    for &page in pages {
        if (g.clean.contains(page) || g.held.contains(page)) && !g.arming.contains(page) {
            PUBLISHED.set(page);
            // (Put there since: whoever did clears the bit after this is
            // set, or its own bit is found here.)
            if BESIDE.any(page, page + 1) || in_flight(page, page + 1) {
                PUBLISHED.clear(page);
            }
        }
    }
}

/// Whether placeholders are known for what they are (`VICTORY_KNOWN_HOLES=0`:
/// every hole is looked at at every asking, as before).
///
/// Most ranges asked about have holes, reservations the title maps its pages
/// into as it streams (231,000 regions, 1,125 of a frame's 1,530 asked view
/// ranges, run next1-1). Such a range was never known whole: each asking put
/// a question to Windows for each of its holes, under the guards' lock, and
/// 111 ms a frame of all threads' time went into waiting for that lock.
fn known_holes() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_KNOWN_HOLES").is_none_or(|v| v != "0") && light())
}

/// Whether `block` lies in a placeholder: a reservation in which pages come
/// to be only by mapping a view (or an allocation) in its place, which an
/// ordinary commit cannot do.
fn placeholder(block: usize) -> bool {
    /// `MEMORY_REGION_INFORMATION` (ntddk).
    #[repr(C)]
    #[derive(Default)]
    struct Region {
        allocation_base: usize,
        allocation_protect: u32,
        region_type: u32,
        region_size: usize,
        commit_size: usize,
        partition_id: usize,
        node_preference: usize,
    }
    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NtQueryVirtualMemory(
            process: *mut std::ffi::c_void,
            at: *const std::ffi::c_void,
            class: u32,
            out: *mut std::ffi::c_void,
            len: usize,
            returned: *mut usize,
        ) -> i32;
    }
    // (Class 3 answers with the kind of memory in that word, not the flags.)
    const MEMORY_REGION_INFORMATION_EX: u32 = 7;
    const PLACEHOLDER_RESERVATION: u32 = 1 << 8;
    let mut region = Region::default();
    // SAFETY: the answer's room and its size.
    let status = unsafe {
        NtQueryVirtualMemory(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            (block * BLOCK) as *const _,
            MEMORY_REGION_INFORMATION_EX,
            (&raw mut region).cast(),
            size_of::<Region>(),
            std::ptr::null_mut(),
        )
    };
    status >= 0 && region.region_type & PLACEHOLDER_RESERVATION != 0
}

/// The runtime gave the title memory at `[at, at + len)`, allocated or
/// committed: what was known of holes there is asked again.
pub fn title_memory_allocated(at: usize, len: usize) {
    if len != 0 {
        views_forget(at / BLOCK, at.saturating_add(len).div_ceil(BLOCK));
        // Reserved anew: no tile list of before is kept there.
        crate::tile_lists::let_go(at, at.saturating_add(len));
    }
    if len == 0 || !known_holes() {
        return;
    }
    let mut g = guards();
    let blocks: Vec<usize> = g.held.range(at / BLOCK..at.saturating_add(len).div_ceil(BLOCK)).collect();
    for block in blocks {
        g.held.remove(block);
        PUBLISHED.clear(block);
    }
}

/// Once a frame: a hundredth of the known holes are looked at, in case one
/// was filled with nobody telling ([`title_memory_allocated`],
/// [`title_memory_remapped`]), which no title we know does.
pub(crate) fn look_at_holes() {
    const PARTS: usize = 100;
    if !known_holes() {
        return;
    }
    static FROM: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let blocks: Vec<usize> = {
        let g = guards();
        let from = FROM.load(std::sync::atomic::Ordering::Relaxed);
        let part: Vec<usize> = g.held.range(from..).take(g.held.len() / PARTS + 1).collect();
        FROM.store(part.last().map_or(0, |b| b + 1), std::sync::atomic::Ordering::Relaxed);
        part
    };
    let mut until = 0;
    for block in blocks {
        if block >= until {
            until = uncommitted_end(block);
        }
        if block >= until {
            // (Or unmapped memory was mapped since the part was taken: told
            // already, and forgotten.)
            let mut g = guards();
            if g.held.remove(block) {
                PUBLISHED.clear(block);
                static SAID: std::sync::Once = std::sync::Once::new();
                SAID.call_once(|| {
                    tracing::warn!(
                        address = format_args!("{:#x}", block * BLOCK),
                        "a placeholder of the title's was filled with nobody telling (VICTORY_KNOWN_HOLES=0 asks every time)"
                    );
                });
            }
        }
    }
}

/// Whether a block of `[start, end)` is view memory read-only by our hand:
/// the kernel keeps no written pages of it and would refuse an asking.
pub(crate) fn guarded(start: usize, end: usize) -> bool {
    PROTECTED.any(start / BLOCK, end.div_ceil(BLOCK))
}

/// Whether every block of `[start, end)` is read-only by our hand now (the
/// ring book's live path asks only such a range; a write then faults).
pub(crate) fn guarded_all(start: usize, end: usize) -> bool {
    // ARMING blocks may still be writable (the guard is not standing yet); a
    // write landing there would fault into nobody's copy. Exclude them
    // (RINGBOOK-REVIEW-1 P0-1).
    PROTECTED.all(start / BLOCK, end.div_ceil(BLOCK)) && !ARMING.any(start / BLOCK, end.div_ceil(BLOCK))
}


/// Whether nothing of `[start, end)` can have been written since an asking
/// noted it in the journal ([`PUBLISHED`]).
fn published(start: usize, end: usize) -> bool {
    let (first, last) = (start / BLOCK, end.div_ceil(BLOCK));
    // (In this order: who puts something in beside a guard raises its count,
    // puts the bytes in, sets the BESIDE bit, clears the other bit, and only
    // then lowers the count. An asking that has seen the bytes finds the
    // count up, or down after the bit and the clear, which the loads after
    // it see; read last, a put finishing between the loads is lost. The
    // asking that is publishing the block may just be setting the PUBLISHED
    // bit; `publish` does so before it looks.)
    if !light() {
        return false;
    }
    let flying = in_flight(first, last);
    between_loads();
    !flying && PUBLISHED.all(first, last) && !BESIDE.any(first, last)
}

/// Since the last frame line: what asking about title memory was. Kernel
/// askings and the KiB they walked; view ranges answered by their bits, by
/// the guards whole clean, and block by block; blocks made read-only; blocks
/// opened by ourselves; nanoseconds waiting for the guards' lock and
/// nanoseconds of changing protections (all threads); questions to Windows
/// about holes; kernel askings refused; nanoseconds in kernel askings; the
/// 4 KiB pages they found written; nanoseconds spent in refused kernel askings.
#[cfg(feature = "diagnostics")]
static ASKS: [std::sync::atomic::AtomicU64; 14] = [const { std::sync::atomic::AtomicU64::new(0) }; 14];

#[cfg(feature = "diagnostics")]
fn tally(what: usize, n: u64) {
    ASKS[what].fetch_add(n, std::sync::atomic::Ordering::Relaxed);
}

/// [`ASKS`], taken.
#[cfg(feature = "diagnostics")]
pub(crate) fn asks() -> [u64; 14] {
    std::array::from_fn(|i| ASKS[i].swap(0, std::sync::atomic::Ordering::Relaxed))
}

/// The guards' lock, the wait for it counted.
#[track_caller]
fn guards_timed() -> Held {
    #[cfg(test)]
    TAKES.with(|n| n.set(n.get() + 1));
    #[cfg(feature = "diagnostics")]
    let started = std::time::Instant::now();
    let g = guards();
    #[cfg(feature = "diagnostics")]
    tally(7, started.elapsed().as_nanos() as u64);
    g
}

/// A set of blocks, a bit each: a fault, or a look at a range of thousands of
/// blocks, is a few words of it and no walk through a tree of every guarded
/// block there is.
struct Blocks(BTreeMap<usize, Box<[u64; Blocks::WORDS]>>);

impl Blocks {
    /// The words of 4 GiB.
    const WORDS: usize = 1 << 10;
    const IN_PIECE: usize = Blocks::WORDS * 64;

    const fn new() -> Blocks {
        Blocks(BTreeMap::new())
    }

    fn word(&self, word: usize) -> u64 {
        self.0.get(&(word / Blocks::WORDS)).map_or(0, |piece| piece[word % Blocks::WORDS])
    }

    fn contains(&self, block: usize) -> bool {
        self.word(block / 64) >> (block % 64) & 1 != 0
    }

    /// Whether it was not there.
    fn insert(&mut self, block: usize) -> bool {
        let piece = self.0.entry(block / Blocks::IN_PIECE).or_insert_with(|| Box::new([0; Blocks::WORDS]));
        let word = &mut piece[block % Blocks::IN_PIECE / 64];
        let was = *word;
        *word |= 1 << (block % 64);
        was != *word
    }

    /// Whether it was there.
    fn remove(&mut self, block: usize) -> bool {
        let Some(piece) = self.0.get_mut(&(block / Blocks::IN_PIECE)) else {
            return false;
        };
        let word = &mut piece[block % Blocks::IN_PIECE / 64];
        let was = *word;
        *word &= !(1 << (block % 64));
        was != *word
    }

    fn insert_all(&mut self, blocks: std::ops::Range<usize>) {
        for block in blocks {
            self.insert(block);
        }
    }

    /// Those of `range`, in order.
    fn range(&self, range: impl RangeBounds<usize>) -> impl Iterator<Item = usize> + '_ {
        let first = match range.start_bound() {
            Bound::Included(&first) => first,
            Bound::Excluded(&before) => before.saturating_add(1),
            Bound::Unbounded => 0,
        };
        // (Exclusive. No block's number is near the top.)
        let last = match range.end_bound() {
            Bound::Included(&last) => last.saturating_add(1),
            Bound::Excluded(&last) => last,
            Bound::Unbounded => usize::MAX,
        }
        .max(first);
        self.0.range(first / Blocks::IN_PIECE..=last / Blocks::IN_PIECE).flat_map(move |(&piece, words)| {
            let base = piece * Blocks::IN_PIECE;
            let from = first.max(base) - base;
            let to = last.min(base + Blocks::IN_PIECE).saturating_sub(base);
            let words = if from < to { &words[from / 64..to.div_ceil(64)] } else { &[][..] };
            words.iter().enumerate().flat_map(move |(k, &bits)| {
                let at = (from / 64 + k) * 64;
                BitsOf(bits & in_word(at, from, to)).map(move |bit| base + at + bit)
            })
        })
    }

    /// Whether all of `[first, last)` are in it (so of none): what
    /// `range(first..last).count() == last - first` says, a word at a time.
    fn all(&self, first: usize, last: usize) -> bool {
        let mut word = first / 64;
        while word * 64 < last {
            let mask = in_word(word * 64, first, last);
            if self.word(word) & mask != mask {
                return false;
            }
            word += 1;
        }
        true
    }

    fn len(&self) -> usize {
        self.0.values().flat_map(|piece| piece.iter()).map(|word| word.count_ones() as usize).sum()
    }
}

/// Of the 64 blocks from `at` on, those in `[from, to)`, a bit each.
fn in_word(at: usize, from: usize, to: usize) -> u64 {
    let low = from.saturating_sub(at).min(64);
    let high = to.saturating_sub(at).min(64);
    if low >= high { 0 } else { (u64::MAX >> (64 - (high - low))) << low }
}

/// The bits of a word that are set, by number.
struct BitsOf(u64);

impl Iterator for BitsOf {
    type Item = usize;
    fn next(&mut self) -> Option<usize> {
        let bit = (self.0 != 0).then(|| self.0.trailing_zeros() as usize)?;
        self.0 &= self.0 - 1;
        Some(bit)
    }
}

/// Whether a write fault opens the view that was written and leaves the
/// page's other views read-only, not clean any more
/// (`VICTORY_OPEN_ONE_VIEW=0`: opens them all, as before).
///
/// The others were opened (a change of protection each, under the guards'
/// lock, with other faults waiting) and made read-only again when the page
/// was next taken, though the title writes through one of them: 586 faults a
/// frame opened 880 blocks (run faults-1). A write through one left as it was
/// faults, and opens it.
fn open_one_view() -> bool {
    crate::toggled!("VICTORY_OPEN_ONE_VIEW")
}

/// How long a block the title has just opened by a write is left open by
/// those that take it (`VICTORY_GUARD_REST=<microseconds>`, 3,000 unless
/// given; `0`: not at all, as before).
///
/// 220 of a frame's 586 faults came within 3 ms after a refresh had taken the
/// block and made it read-only, while the title was still writing it, and
/// what a refresh takes is asked about again by the next within a millisecond
/// (run faults-1): made read-only, written, opened, up to a dozen times a
/// frame. A block that rests counts as written at each asking, so nothing is
/// missed; it is read-only at the first asking after its rest, which the
/// title's later writes are seen by.
fn rest() -> std::time::Duration {
    #[cfg(test)]
    {
        REST_IN_TEST.get()
    }
    #[cfg(not(test))]
    {
        static US: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        if !crate::toggled!("VICTORY_GUARD_REST") {
            return std::time::Duration::ZERO;
        }
        let us = *US.get_or_init(|| {
            std::env::var("VICTORY_GUARD_REST").ok().and_then(|v| v.trim().parse().ok()).filter(|us| *us > 1).unwrap_or(3000)
        });
        std::time::Duration::from_micros(us)
    }
}

#[cfg(test)]
thread_local! {
    /// [`rest`], for what this thread asks.
    static REST_IN_TEST: std::cell::Cell<std::time::Duration> = const { std::cell::Cell::new(std::time::Duration::ZERO) };
}

struct Guards {
    /// Blocks we made read-only.
    protected: Blocks,
    /// Of those, the ones not written since a copy took them.
    clean: Blocks,
    /// Blocks already copied as zeros. While they remain wholly uncommitted,
    /// the copy can skip hundreds of MB of failing kernel reads per world frame.
    absent: Blocks,
    /// Of those, the ones in placeholders ([`known_holes`]).
    held: Blocks,
    /// Blocks that were absent and turned out to be other memory than views
    /// when something was there again: never guarded, copied every time.
    foreign: BTreeSet<usize>,
    /// Blocks (first, past the last) the kernel writes now
    /// ([`kernel_writing`]), and blocks the runtime has unmapped in a change
    /// not yet done ([`title_memory_unmapping`]). Not in the sets above, and
    /// left as they are by [`guard`], which reports them written.
    kernel: Vec<(usize, usize)>,
    changing: Vec<(usize, usize)>,
    /// Blocks whose page is shown at other addresses too and that were made
    /// read-only together with those (which are in it as well): what opens
    /// one opens them all. (A write's range can be huge, `fread`'s, so only
    /// these are looked up.)
    aliased: Blocks,
    /// Blocks opened by a write fault, and when ([`rest`]).
    opened: std::collections::HashMap<usize, std::time::Instant, std::hash::BuildHasherDefault<PageHash>>,
    /// With [`absent_once`]: for blocks of `absent`, when ([`guard_ms`])
    /// Windows last said they are uncommitted.
    verified: std::collections::HashMap<usize, u64, std::hash::BuildHasherDefault<PageHash>>,
    /// Blocks noted read-only and clean whose protection an asking is
    /// changing outside the lock ([`Arming`], [`guard_outside`]).
    arming: Blocks,
    /// Of those, the ones an opening met meanwhile: made writable again
    /// when the asking is done.
    disturbed: Blocks,
}

impl Guards {
    fn left_alone(&self, block: usize) -> bool {
        self.kernel.iter().chain(&self.changing).any(|&(first, last)| (first..last).contains(&block))
    }

    /// Whether an asking that found `block` written (and not guarded) makes
    /// it read-only again: ours to guard, not left alone, not resting, and
    /// not being opened outside the lock or unsettled since ([`busy`]), and
    /// not being armed by another asking as another view of its own blocks
    /// (opened since: that asking makes it writable again when done).
    fn rearmable(&self, block: usize, rest: std::time::Duration) -> bool {
        !self.foreign.contains(&block)
            && !self.left_alone(block)
            && !self.rests(block, rest)
            && !busy(block)
            && !armed_with_aliases(self, block)
    }

    /// Whether `block` is left open for now: the title has just written it.
    fn rests(&self, block: usize, rest: std::time::Duration) -> bool {
        !rest.is_zero() && self.opened.get(&block).is_some_and(|at| at.elapsed() < rest)
    }

    /// A write fault opened `block`.
    fn opened(&mut self, block: usize) {
        const MANY: usize = 1 << 13;
        if self.opened.len() >= MANY {
            self.opened.retain(|_, at| at.elapsed().as_millis() < 50);
            if self.opened.len() >= MANY {
                self.opened.clear();
            }
        }
        put_count(block).store(0, std::sync::atomic::Ordering::Relaxed);
        self.opened.insert(block, std::time::Instant::now());
    }

    /// `block` is no longer noted absent: its note ([`absent_once`]) goes
    /// with it. Whether it was.
    fn unabsent(&mut self, block: usize) -> bool {
        self.verified.remove(&block);
        self.absent.remove(block)
    }

    /// Whether Windows said `block` is uncommitted less than `keep` ms
    /// before `now` ([`absent_once`]).
    fn noted_absent(&self, block: usize, now: u64, keep: u64) -> bool {
        keep != 0 && self.verified.get(&block).is_some_and(|&at| now < at.saturating_add(keep))
    }

    /// Windows said at `now` that `block` is uncommitted ([`absent_once`]).
    fn note_absent(&mut self, block: usize, now: u64, keep: u64) {
        const MANY: usize = 1 << 16;
        if self.verified.len() >= MANY {
            self.verified.retain(|_, at| now < at.saturating_add(keep));
            if self.verified.len() >= MANY {
                self.verified.clear();
            }
        }
        self.verified.insert(block, now);
    }
}

static GUARDS: Mutex<Guards> = Mutex::new(Guards {
    protected: Blocks::new(),
    clean: Blocks::new(),
    absent: Blocks::new(),
    held: Blocks::new(),
    foreign: BTreeSet::new(),
    kernel: Vec::new(),
    changing: Vec::new(),
    aliased: Blocks::new(),
    opened: std::collections::HashMap::with_hasher(std::hash::BuildHasherDefault::new()),
    verified: std::collections::HashMap::with_hasher(std::hash::BuildHasherDefault::new()),
    arming: Blocks::new(),
    disturbed: Blocks::new(),
});

// --- `VICTORY_GUARD_SHARDED`: striped protection changes outside GUARDS ---
//
// Why. An asking makes view memory read-only again (`guard`); the protection
// change (VirtualProtect), the look at what the pages are (VirtualQuery) and
// the look for the other views of them are the expensive parts. Holding the
// one `GUARDS` lock across them makes every other thread wait for it.
// `VICTORY_GUARD_OUTSIDE` already leaves a lone run's change out, and
// `VICTORY_ALIAS_PROTECT_UNLOCKED` a run with other views; what this adds is
// the lock those changes take: 64 address-striped 4 MiB locks, so two
// askings on different stripes change protections at once, while one on the
// same stripe waits. A title-memory change (a mapping or a free) takes all
// the stripes before `GUARDS`, so no protection change lands on memory that
// is changed or gone after it.
//
// Lock order: `VP_STRIPE` (ascending index) -> `GUARDS`. Nothing takes a
// stripe with `GUARDS` held, so the order recorded for the guards' lock is
// kept. Ported from the MIT-0 freeze/VAD stack (patch 01, base e1251c31);
// re-derived on this tree, where the outside-lock path and its notes already
// exist (`Arming`, `OPENING`), not blind-applied.
const VP_STRIPES: usize = 64;
static VP_STRIPE: [Mutex<()>; VP_STRIPES] = [const { Mutex::new(()) }; VP_STRIPES];

#[cfg(test)]
thread_local! {
    /// Tests: [`guard_sharded`] for this thread, whatever the switch says.
    static GUARD_SHARDED_HERE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// `VICTORY_GUARD_SHARDED=1` (default 0): protection changes made outside the
/// guards' lock take the 4 MiB stripe of what they change (`VP_STRIPE`), and
/// runs with other views are armed outside the lock too. Off: exactly the
/// paths above, as before (`VICTORY_GUARD_OUTSIDE` still decides lone runs).
fn guard_sharded() -> bool {
    #[cfg(test)]
    if let Some(on) = GUARD_SHARDED_HERE.get() {
        return on;
    }
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_GUARD_SHARDED") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_GUARD_SHARDED").is_ok_and(|v| v.trim() == "1"))
}

/// The stripes of the blocks `[first, last)`, held until dropped (none when
/// `VICTORY_GUARD_SHARDED` is off: one read).
struct VpStripes(Vec<std::sync::MutexGuard<'static, ()>>);

/// The 4 MiB stripe (64 blocks) of block `block` (tests).
#[cfg(test)]
const fn vp_stripe_of(block: usize) -> usize {
    (block >> 6) & (VP_STRIPES - 1)
}

/// [`VpStripes`] of the blocks `[first, last)`, in ascending stripe order
/// (all of them for a range reaching past the last stripe).
fn lock_vp_range(first: usize, last: usize) -> VpStripes {
    if !guard_sharded() || first >= last {
        return VpStripes(Vec::new());
    }
    let first_s = first >> 6;
    let last_s = (last - 1) >> 6;
    let mut mask = 0u64;
    if last_s.saturating_sub(first_s) + 1 >= VP_STRIPES {
        mask = u64::MAX;
    } else {
        for s in first_s..=last_s {
            mask |= 1u64 << (s & (VP_STRIPES - 1));
        }
    }
    let mut held = Vec::with_capacity(mask.count_ones() as usize);
    for index in 0..VP_STRIPES {
        if (mask >> index) & 1 != 0 {
            held.push(VP_STRIPE[index].lock().unwrap_or_else(|e| e.into_inner()));
        }
    }
    VpStripes(held)
}

/// [`VpStripes`] of every stripe: taken before `GUARDS` by whoever changes
/// what is mapped at an address (or frees it), so no protection change made
/// outside the lock lands on memory that is changed after it.
fn lock_vp_all() -> VpStripes {
    if !guard_sharded() {
        return VpStripes(Vec::new());
    }
    let mut held = Vec::with_capacity(VP_STRIPES);
    for stripe in &VP_STRIPE {
        held.push(stripe.lock().unwrap_or_else(|e| e.into_inner()));
    }
    VpStripes(held)
}

#[track_caller]
fn guards() -> Held {
    let site = std::panic::Location::caller();
    // `map_decouple=2` ([`UrgentGuards`]); with it off no thread is urgent
    // and none waits as such: one thread-local and one relaxed load.
    if URGENT.get() {
        return guards_urgent(site);
    }
    if URGENT_WAITERS.load(std::sync::atomic::Ordering::Relaxed) != 0 {
        let_the_urgent_go_first();
    }
    if !lock_profile() {
        if let Ok(g) = GUARDS.try_lock() {
            return Held::new(g, None).noted(site);
        }
        let began = std::time::Instant::now();
        let waiting = crate::holders::waiting(crate::holders::Lock::Guards, true, site);
        let g = waited(3, || take_spinning(&GUARDS, lock_spin()));
        drop(waiting);
        split_note(SPLIT_WAITS, began);
        submitwait::note(began);
        return Held::new(g, None).noted(site);
    }
    let asked = std::time::Instant::now();
    let (g, contended) = match GUARDS.try_lock() {
        Ok(g) => (g, false),
        Err(_) => {
            let waiting = crate::holders::waiting(crate::holders::Lock::Guards, true, site);
            let g = waited(3, || take_spinning(&GUARDS, lock_spin()));
            drop(waiting);
            split_note(SPLIT_WAITS, asked);
            submitwait::note(asked);
            (g, true)
        }
    };
    let took = std::time::Instant::now();
    Held::new(g, Some((site, took, (took - asked).as_nanos() as u64, contended))).noted(site)
}

/// `m`, taken; if another thread holds it, tried again for up to `spin`
/// before this thread sleeps until it is let go. (A poisoned lock is taken
/// as it is, as everywhere here.)
///
/// What it is for ([`lock_spin`]): run 082858 (`VICTORY_GUARD_LOCK_PROFILE`)
/// held the guards' lock 6 ms a frame in all, some 1,100 takes of 5-20 us
/// each, and its takers waited 44-53 ms a frame for it: a thread that
/// finds it held goes to sleep in the kernel, and is woken tens of
/// microseconds after it is let go, while the lock stands free or is taken
/// by the next sleeper woken the same way (the faulting title threads of
/// one block, the threads of one submission's refreshes).
///
/// Same output: the lock still lets one thread at a time hold it, and it
/// never ruled out any order in which waiting threads get it; what changes
/// is only how soon a waiting thread sees it free.
fn take_spinning<T>(m: &Mutex<T>, spin: std::time::Duration) -> std::sync::MutexGuard<'_, T> {
    use std::sync::TryLockError;
    match m.try_lock() {
        Ok(g) => return g,
        Err(TryLockError::Poisoned(e)) => return e.into_inner(),
        Err(TryLockError::WouldBlock) => {}
    }
    if !spin.is_zero() {
        let began = std::time::Instant::now();
        // Longer pauses between tries as it goes on: fewer stores to the
        // lock's line while its holder works.
        let mut pause = 4u32;
        loop {
            for _ in 0..pause {
                std::hint::spin_loop();
            }
            match m.try_lock() {
                Ok(g) => return g,
                Err(TryLockError::Poisoned(e)) => return e.into_inner(),
                Err(TryLockError::WouldBlock) => {}
            }
            if began.elapsed() >= spin {
                break;
            }
            pause = (pause * 2).min(256);
        }
    }
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// Freeze fix `map_decouple` (`crate::perf::MAP_DECOUPLE`, live, default 0:
// all as before). 1: a free of a whole allocation finds the allocation's
// end before it takes the guards' lock ([`title_memory_freed`]), and the
// runtime's batches of page-mapping copies take the views' lock one range
// at a time (`victory_hle` `map_aliases`). 2: that, and the takes of the
// guards' lock made by mapping calls (which hold the views' lock the
// title's next mapping call waits for) and by kernel writes into title
// memory ([`writing`], [`kernel_writing`]) go before the others
// ([`UrgentGuards`]). 3: that, and a write fault on one guarded block no
// other view shows (and no asking arms) changes the block's protection
// after it lets go of the guards' lock, as with [`guard_lock_split`]; a
// wait for such an opening sleeps after 20 ms ([`wait_opening`]); and what
// still changes protections under the lock is counted. What the notices of
// a mapping call do under the guards' lock, and that they are done before
// the call returns, is the same at every level.

thread_local! {
    /// Tests: this thread's `map_decouple`, in place of the live switch.
    static DECOUPLE_HERE: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
    /// This thread's takes of the guards' lock go first ([`UrgentGuards`]).
    static URGENT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
thread_local! {
    /// Tests: how many takes of the guards' lock this thread holds.
    static IN_GUARDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// Tests: how many takes of the guards' lock this thread made.
    static TAKEN_HERE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Tests: per walk of [`allocation_end`] on this thread, the takes of
    /// the guards' lock it held then.
    static WALKS: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The `map_decouple` level in effect for this thread: 0 to 3.
pub fn map_decouple() -> u8 {
    if let Some(level) = DECOUPLE_HERE.get() {
        return level;
    }
    crate::perf::MAP_DECOUPLE.now() as u8
}

/// Tests (of this crate and of the runtime's): this thread's
/// [`map_decouple`] level, or `None` for the live switch's.
#[doc(hidden)]
pub fn map_decouple_here(level: Option<u8>) {
    DECOUPLE_HERE.set(level);
}

/// Threads waiting for the guards' lock as urgent ([`guards_urgent`]).
static URGENT_WAITERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// With `map_decouple=2`, until dropped: this thread's takes of the guards'
/// lock go before those of threads that are not urgent. A mapping call holds
/// the views' lock while its notices take the guards' lock, and the title's
/// next mapping call waits for the views' lock; a kernel write into title
/// memory holds up the title's file or streaming request. Below 2: nothing.
pub struct UrgentGuards(Option<bool>);

/// [`UrgentGuards`] for this thread, from now.
pub fn urgent_guards() -> UrgentGuards {
    if map_decouple() >= 2 { UrgentGuards(Some(URGENT.replace(true))) } else { UrgentGuards(None) }
}

impl Drop for UrgentGuards {
    fn drop(&mut self) {
        if let Some(was) = self.0 {
            URGENT.set(was);
        }
    }
}

/// [`guards`] for an urgent thread: if the lock is held, it is tried again
/// and again rather than slept for, while threads that are not urgent hold
/// back ([`let_the_urgent_go_first`]): a sleeping waiter of the lock can be
/// passed over by spinning takers again and again.
fn guards_urgent(site: &'static std::panic::Location<'static>) -> Held {
    let asked = std::time::Instant::now();
    let (g, contended) = match GUARDS.try_lock() {
        Ok(g) => (g, false),
        Err(_) => {
            let waiting = crate::holders::waiting(crate::holders::Lock::Guards, true, site);
            URGENT_WAITERS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let g = waited(3, || take_urgent(&GUARDS));
            URGENT_WAITERS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            drop(waiting);
            split_note(SPLIT_WAITS, asked);
            (g, true)
        }
    };
    let took = std::time::Instant::now();
    if contended {
        let ns = (took - asked).as_nanos() as u64;
        DECOUPLED[8].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        DECOUPLED[9].fetch_add(ns, std::sync::atomic::Ordering::Relaxed);
        DECOUPLED[10].fetch_max(ns, std::sync::atomic::Ordering::Relaxed);
    }
    let since = lock_profile().then(|| (site, took, (took - asked).as_nanos() as u64, contended));
    Held::new(g, since).noted(site)
}

/// `m`, tried until taken: spinning for 200 us, then giving the processor
/// up between tries, after 20 ms sleeping a moment between them.
fn take_urgent<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    use std::sync::TryLockError;
    let began = std::time::Instant::now();
    let mut pause = 4u32;
    loop {
        match m.try_lock() {
            Ok(g) => return g,
            Err(TryLockError::Poisoned(e)) => return e.into_inner(),
            Err(TryLockError::WouldBlock) => {}
        }
        let waited = began.elapsed();
        if waited < std::time::Duration::from_micros(200) {
            for _ in 0..pause {
                std::hint::spin_loop();
            }
            pause = (pause * 2).min(256);
        } else if waited < std::time::Duration::from_millis(20) {
            std::thread::yield_now();
        } else {
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
    }
}

/// A thread that is not urgent, while an urgent one waits for the guards'
/// lock: holds back for up to 1 ms first.
fn let_the_urgent_go_first() {
    let began = std::time::Instant::now();
    while URGENT_WAITERS.load(std::sync::atomic::Ordering::Relaxed) != 0
        && began.elapsed() < std::time::Duration::from_millis(1)
    {
        std::thread::yield_now();
    }
}

/// With `map_decouple` on, since the last line: 0 mapping calls, 1 their
/// wait for the views' lock (ns), 2 the longest such wait, 3 the longest
/// hold of it, 4 batches of page-mapping copies taken a range at a time, 5
/// their ranges, 6 frees of a whole allocation walked before the guards'
/// lock, 7 the longest walk (ns), 8 urgent takes of the guards' lock that
/// found it held, 9 their wait (ns), 10 the longest. Level 3: 11 write
/// faults that opened their block outside the guards' lock, 12 write faults
/// that still opened under it, 13 of them at an aliased block, 14 at a block
/// being armed, 15 the longest such opening (ns, under the lock), 16 waits
/// for an opening outside the lock, 17 the longest (ns), 18 waits that
/// slept, 19 protection changes over 50 ms, 20 the longest (ns).
static DECOUPLED: [std::sync::atomic::AtomicU64; 21] = [const { std::sync::atomic::AtomicU64::new(0) }; 21];

/// Of the longest protection change over 50 ms since the last line
/// ([`protection_changed`]): its thread, its priority and whether it was
/// made under the guards' lock, packed (one store, so a race leaves another
/// slow change's, never a mix).
static SLOW_CHANGE_WHO: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// With `map_decouple=3`: now, to time a protection change by.
fn protection_timed() -> Option<std::time::Instant> {
    (map_decouple() >= 3).then(std::time::Instant::now)
}

/// A protection change timed from `began` ([`protection_timed`]) is done;
/// one over 50 ms is counted, with who made it and whether `under` the
/// guards' lock.
fn protection_changed(began: Option<std::time::Instant>, under: bool) {
    use std::sync::atomic::Ordering::Relaxed;
    let Some(began) = began else {
        return;
    };
    let ns = began.elapsed().as_nanos() as u64;
    if ns < 50_000_000 {
        return;
    }
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, GetThreadPriority};
    // SAFETY: plain queries of this thread.
    let (tid, priority) = unsafe { (GetCurrentThreadId(), GetThreadPriority(GetCurrentThread())) };
    DECOUPLED[19].fetch_add(1, Relaxed);
    if DECOUPLED[20].fetch_max(ns, Relaxed) < ns {
        SLOW_CHANGE_WHO.store(u64::from(tid) | (u64::from((priority.clamp(-64, 63) + 64) as u8) << 32) | (u64::from(under) << 40), Relaxed);
    }
}

/// With `map_decouple=3`: a write fault opened its block under the guards'
/// lock (aliased, being armed, or neither: no longer guarded alone), the
/// opening timed from `began`.
fn decouple_opened_under(aliased: bool, arming: bool, began: std::time::Instant) {
    use std::sync::atomic::Ordering::Relaxed;
    DECOUPLED[12].fetch_add(1, Relaxed);
    DECOUPLED[13].fetch_add(u64::from(aliased), Relaxed);
    DECOUPLED[14].fetch_add(u64::from(arming), Relaxed);
    DECOUPLED[15].fetch_max(began.elapsed().as_nanos() as u64, Relaxed);
}

/// The runtime: a mapping call with `map_decouple` on waited `waited` ns
/// for the views' lock and held it `held` ns.
pub fn map_decouple_noted(waited: u64, held: u64) {
    use std::sync::atomic::Ordering::Relaxed;
    DECOUPLED[0].fetch_add(1, Relaxed);
    DECOUPLED[1].fetch_add(waited, Relaxed);
    DECOUPLED[2].fetch_max(waited, Relaxed);
    DECOUPLED[3].fetch_max(held, Relaxed);
}

/// The runtime: a batch of page-mapping copies took the views' lock once
/// for each of its `ranges`.
pub fn map_decouple_batch(ranges: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    DECOUPLED[4].fetch_add(1, Relaxed);
    DECOUPLED[5].fetch_add(ranges as u64, Relaxed);
}

/// When the last [`map_decouple_say`] line was said (ms from the first ask).
static DECOUPLE_SAID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// With `map_decouple` on, at most once a second and only if anything was
/// counted: the line of what it did since the last one (target
/// `victory_hle::modules::dstorage`, on in every launcher's log).
pub fn map_decouple_say() {
    use std::sync::atomic::Ordering::Relaxed;
    let level = map_decouple();
    if level == 0 {
        return;
    }
    static FROM: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let now = FROM.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64;
    let last = DECOUPLE_SAID.load(Relaxed);
    if now < last + 1000 || DECOUPLE_SAID.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let n: [u64; 21] = std::array::from_fn(|i| DECOUPLED[i].swap(0, Relaxed));
    if n.iter().all(|&n| n == 0) {
        return;
    }
    let ms = |ns: u64| ns as f64 / 1e6;
    // (Below 3 the line is what it was.)
    let three = if level >= 3 { level_three_said(&n, SLOW_CHANGE_WHO.load(Relaxed)) } else { String::new() };
    tracing::info!(
        target: "victory_hle::modules::dstorage",
        "map decouple={level} per {:.1} s: {} mapping calls, the views' lock waited {:.2} ms (the longest {:.2} ms), held at most {:.2} ms; {} page-mapping copy batches as {} ranges one at a time; {} whole frees walked before the guards' lock (the longest walk {:.2} ms); {} urgent guards' takes found it held, waited {:.2} ms (the longest {:.2} ms){three}",
        (now - last) as f64 / 1000.0,
        n[0],
        ms(n[1]),
        ms(n[2]),
        ms(n[3]),
        n[4],
        n[5],
        n[6],
        ms(n[7]),
        n[8],
        ms(n[9]),
        ms(n[10]),
    );
}

/// The part of the [`map_decouple_say`] line level 3 adds, from its counts
/// and [`SLOW_CHANGE_WHO`].
fn level_three_said(n: &[u64; 21], who: u64) -> String {
    let ms = |ns: u64| ns as f64 / 1e6;
    let mut s = format!(
        "; level 3: {} write faults opened their block outside the guards' lock, {} still under it ({} aliased, {} being armed; the longest {:.2} ms); {} waits for an opening outside the lock (the longest {:.2} ms, {} slept); {} protection changes over 50 ms",
        n[11],
        n[12],
        n[13],
        n[14],
        ms(n[15]),
        n[16],
        ms(n[17]),
        n[18],
        n[19]
    );
    if n[19] != 0 {
        s += &format!(
            " (the longest {:.2} ms by thread {} at priority {}, {})",
            ms(n[20]),
            who as u32,
            i32::from((who >> 32) as u8) - 64,
            if (who >> 40) & 1 != 0 { "under the guards' lock" } else { "outside it" }
        );
    }
    s
}

/// How long a thread that finds the guards' lock held tries again before
/// it sleeps ([`take_spinning`]): `VICTORY_GUARD_SPIN` on by default, 20 us
/// (`VICTORY_GUARD_SPIN_US`; `VICTORY_GUARD_SPIN=0` sleeps at once, as
/// before; `=alt`: twenty seconds on, twenty off, in turn, from the first
/// contended take, for an A/B in one session: the frame line of
/// [`lock_profile`] says which).
fn lock_spin() -> std::time::Duration {
    static US: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let us = *US.get_or_init(|| parse_spin_us(std::env::var("VICTORY_GUARD_SPIN_US").ok().as_deref()));
    if spin_on() { std::time::Duration::from_micros(us) } else { std::time::Duration::ZERO }
}

/// `VICTORY_GUARD_SPIN_US` as [`lock_spin`] takes it: a number of
/// microseconds, at most 1000; unset or not a number, 20.
fn parse_spin_us(value: Option<&str>) -> u64 {
    value.and_then(|v| v.trim().parse().ok()).unwrap_or(20).min(1000)
}

/// `VICTORY_GUARD_SPIN` as [`spin_on`] takes it: 0 off, 1 on (the default:
/// unset or anything else), 2 in turn (`alt`).
fn parse_spin(value: Option<&str>) -> u8 {
    match value.map(str::trim) {
        Some("0") => 0,
        Some("alt") => 2,
        _ => 1,
    }
}

victory_core::launch_var!("VICTORY_GUARD_SPIN", "1", "The guards' lock spins before it sleeps (0 off; alt in turn)");

/// Whether [`lock_spin`] spins now.
fn spin_on() -> bool {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    match *MODE.get_or_init(|| parse_spin(std::env::var("VICTORY_GUARD_SPIN").ok().as_deref())) {
        0 => false,
        1 => true,
        _ => {
            static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
            let on = (EPOCH.get_or_init(std::time::Instant::now).elapsed().as_secs() / 20) % 2 == 0;
            // (Not said in the log here: a faulting title thread asks this.
            // The frame line of [`lock_profile`] says which it was.)
            on
        }
    }
}

victory_core::launch_var!("VICTORY_GUARD_LOCK_PROFILE", "0", "The guards' lock timed by where it is taken and what runs under it (1)");

/// Whether the guards' lock is timed by where it is taken and by what runs
/// under it (`VICTORY_GUARD_LOCK_PROFILE=1`; off by default: one relaxed load
/// a take, nothing timed or noted). Diagnostics, same output: what the lock
/// guards and the order of its takes are as without it. For the frame line
/// "the guards' lock per frame" ([`lock_profile_line`]): per place it is
/// taken (file:line, through [`guards`] and [`guards_timed`]) the takes, the
/// time held (from the take to the let-go, less waits on [`ARMED`]) and
/// waited for it; and the time of what runs under it (inclusive: a
/// [`guard_run`] holds its [`protect`], which holds [`protect_here`] and
/// [`cover`], which holds [`protect_alias`]).
pub(crate) fn lock_profile() -> bool {
    match LOCK_PROFILE.load(std::sync::atomic::Ordering::Relaxed) {
        0 => {
            let on = parse_lock_profile(std::env::var("VICTORY_GUARD_LOCK_PROFILE").ok().as_deref());
            let _ = LOCK_PROFILE.compare_exchange(0, 1 + u8::from(on), std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed);
            LOCK_PROFILE.load(std::sync::atomic::Ordering::Relaxed) == 2
        }
        v => v == 2,
    }
}

/// [`lock_profile`]: 0 not read yet, 1 off, 2 on.
static LOCK_PROFILE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// `VICTORY_GUARD_LOCK_PROFILE`'s value as [`lock_profile`] takes it: on only for `1`.
fn parse_lock_profile(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// The guards' lock as [`guards`] gives it: with [`lock_profile`], where it
/// was taken, when, and how long that waited; its time held is noted when
/// it is let go.
struct Held {
    g: std::mem::ManuallyDrop<std::sync::MutexGuard<'static, Guards>>,
    since: Option<Since>,
    /// With `VICTORY_FREEZE_HOLDER=1`: this thread as the holder, and where
    /// it took the lock ([`crate::holders`]).
    holder: (crate::holders::Token, Option<&'static std::panic::Location<'static>>),
    /// With `title_raise` on: a title thread below normal runs at above
    /// normal while it holds the lock (put back after it is let go: the
    /// field is dropped after [`Held`]'s own drop lets go of the lock).
    raised: Option<crate::title_raise::TitleRaise>,
}

/// With [`lock_profile`], of a take of the guards' lock: where it was taken,
/// when, how long it waited for it, and whether it found it held.
type Since = (&'static std::panic::Location<'static>, std::time::Instant, u64, bool);

impl Held {
    fn new(mut g: std::sync::MutexGuard<'static, Guards>, since: Option<Since>) -> Self {
        #[cfg(test)]
        IN_GUARDS.set(IN_GUARDS.get() + 1);
        #[cfg(test)]
        TAKEN_HERE.set(TAKEN_HERE.get() + 1);
        // Openings outside the lock settled before anything is looked at
        // (`open_unlocked`; none: one load).
        if SETTLE_N.load(std::sync::atomic::Ordering::SeqCst) != 0 {
            settle_unlocked(&mut g);
        }
        // And the notes of armings left to the lock's next holder
        // (`port_guard` `free`; none: one load).
        if ARM_DONE_N.load(std::sync::atomic::Ordering::SeqCst) != 0 {
            settle_armings_left(&mut g);
        }
        Self { g: std::mem::ManuallyDrop::new(g), since, holder: (crate::holders::Token::none(), None), raised: Some(crate::title_raise::title_raise()) }
    }

    /// Noted as this thread's, taken at `site` (`VICTORY_FREEZE_HOLDER=1`; off: nothing).
    fn noted(mut self, site: &'static std::panic::Location<'static>) -> Self {
        if crate::holders::on() {
            self.holder = (crate::holders::holding(crate::holders::Lock::Guards, true, site), Some(site));
        }
        self
    }

    /// Waits on `cv` with the lock let go meanwhile, as `Condvar::wait`: the
    /// time held is noted up to the wait and counted again after it.
    fn wait(mut self, cv: &Condvar) -> Self {
        let since = self.since.take();
        if let Some((site, took, waited, contended)) = since {
            note_held(site, took.elapsed().as_nanos() as u64, waited, contended);
        }
        // SAFETY: taken once; `self` is forgotten below, so it is not
        // dropped again.
        let g = unsafe { std::mem::ManuallyDrop::take(&mut self.g) };
        // Not held while waiting: the holder noted goes now, and comes again
        // with the lock (forgetting `self` would keep its slot).
        let (holder, noted_at) = std::mem::replace(&mut self.holder, (crate::holders::Token::none(), None));
        drop(holder);
        // (Not forgotten with `self`: its count of raises would stay.)
        let raised = self.raised.take();
        std::mem::forget(self);
        #[cfg(test)]
        IN_GUARDS.set(IN_GUARDS.get() - 1);
        // (Once `port_guard` `free` was on: timed, a holder that settles
        // what an arming left may tell before this waits.)
        let timed = FREE_EVER.load(std::sync::atomic::Ordering::Relaxed);
        #[cfg(test)]
        let timed = timed && !FREE_FIRST_HERE.get();
        let g = if timed {
            let (g, timeout) = cv.wait_timeout(g, std::time::Duration::from_micros(500)).unwrap_or_else(|e| e.into_inner());
            if timeout.timed_out() {
                port_count(PS_TIMED_OUT, 1);
            }
            g
        } else {
            // (Read as off with the lock held, which only the wait lets go:
            // the first arming with `free` takes the lock, so it tells
            // after this waits ([`free_before`]).)
            #[cfg(test)]
            BEFORE_UNTIMED_WAIT_HERE.with(|hook| {
                if let Some(hook) = &*hook.borrow() {
                    hook();
                }
            });
            cv.wait(g).unwrap_or_else(|e| e.into_inner())
        };
        let again = Held::new(g, since.map(|(site, ..)| (site, std::time::Instant::now(), 0, false)));
        // (The raise taken again with it: this one ends without a change.)
        drop(raised);
        match noted_at {
            Some(site) => again.noted(site),
            None => again,
        }
    }
}

impl std::ops::Deref for Held {
    type Target = Guards;
    fn deref(&self) -> &Guards {
        &self.g
    }
}

impl std::ops::DerefMut for Held {
    fn deref_mut(&mut self) -> &mut Guards {
        &mut self.g
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let held = self.since.map(|(_, took, ..)| took.elapsed().as_nanos() as u64);
        // SAFETY: dropped once, here (`wait` forgets what it takes).
        unsafe { std::mem::ManuallyDrop::drop(&mut self.g) };
        #[cfg(test)]
        IN_GUARDS.set(IN_GUARDS.get() - 1);
        if let (Some((site, _, waited, contended)), Some(held)) = (self.since, held) {
            // Noted with the lock let go (`HELD_AT` is a leaf: nothing is
            // taken under it).
            note_held(site, held, waited, contended);
        }
    }
}

/// With [`lock_profile`], per place the guards' lock is taken: the place,
/// takes, nanoseconds held, the longest hold, nanoseconds waited for it,
/// takes that found it held, the longest wait.
#[allow(clippy::type_complexity)]
static HELD_AT: Mutex<Vec<(&'static std::panic::Location<'static>, u64, u64, u64, u64, u64, u64)>> = Mutex::new(Vec::new());

fn note_held(site: &'static std::panic::Location<'static>, held: u64, waited: u64, contended: bool) {
    let mut at = HELD_AT.lock().unwrap_or_else(|e| e.into_inner());
    match at.iter_mut().find(|e| std::ptr::eq(e.0, site) || (e.0.line() == site.line() && e.0.file() == site.file())) {
        Some(e) => {
            e.1 += 1;
            e.2 += held;
            e.3 = e.3.max(held);
            e.4 += waited;
            e.5 += u64::from(contended);
            e.6 = e.6.max(waited);
        }
        None => at.push((site, 1, held, held, waited, u64::from(contended), waited)),
    }
}

/// What [`lock_profile`] times under the guards' lock, by name.
const UNDER_LOCK: [&str; 6] = ["guard_run", "protect", "protect_here", "cover", "protect_alias", "open"];
const RUN: usize = 0;
const PROTECT: usize = 1;
const HERE: usize = 2;
const COVER: usize = 3;
const ALIAS: usize = 4;
const OPEN: usize = 5;

/// With [`lock_profile`]: per [`UNDER_LOCK`], calls, nanoseconds, the longest.
static UNDER: [[std::sync::atomic::AtomicU64; 3]; 6] =
    [const { [const { std::sync::atomic::AtomicU64::new(0) }; 3] }; 6];

/// A call of what [`UNDER_LOCK`] names, timed with [`lock_profile`] until it
/// is dropped.
struct Under(usize, Option<std::time::Instant>);

fn under(what: usize) -> Under {
    Under(what, lock_profile().then(std::time::Instant::now))
}

impl Drop for Under {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering::Relaxed;
        if let Some(began) = self.1 {
            let ns = began.elapsed().as_nanos() as u64;
            UNDER[self.0][0].fetch_add(1, Relaxed);
            UNDER[self.0][1].fetch_add(ns, Relaxed);
            UNDER[self.0][2].fetch_max(ns, Relaxed);
        }
    }
}

/// With [`lock_profile`], the frame line of what it timed since the last one
/// (taken): the places that held the lock longest, and what ran under it.
/// `None` when off.
pub(crate) fn lock_profile_line(frames: f64) -> Option<String> {
    use std::sync::atomic::Ordering::Relaxed;
    if !lock_profile() {
        return None;
    }
    let mut at = std::mem::take(&mut *HELD_AT.lock().unwrap_or_else(|e| e.into_inner()));
    at.sort_unstable_by_key(|e| std::cmp::Reverse(e.2));
    let ms = |ns: u64| ns as f64 / 1e6;
    let (held, waited): (u64, u64) = at.iter().fold((0, 0), |(h, w), e| (h + e.2, w + e.4));
    let places: Vec<String> = at
        .iter()
        .take(10)
        .map(|e| {
            let file = e.0.file().rsplit(['/', '\\']).next().unwrap_or(e.0.file());
            format!(
                "{file}:{} {:.0}x held {:.2} ms (longest {:.2}) waited {:.2} ms ({:.0}x found it held, the longest {:.2})",
                e.0.line(),
                e.1 as f64 / frames,
                ms(e.2) / frames,
                ms(e.3),
                ms(e.4) / frames,
                e.5 as f64 / frames,
                ms(e.6)
            )
        })
        .collect();
    let inside: Vec<String> = UNDER_LOCK
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let [n, ns, most] = [0, 1, 2].map(|k| UNDER[i][k].swap(0, Relaxed));
            format!("{name} {:.0}x {:.2} ms (longest {:.2})", n as f64 / frames, ms(ns) / frames, ms(most))
        })
        .collect();
    Some(format!(
        "the guards' lock per frame (VICTORY_GUARD_LOCK_PROFILE=1, VICTORY_GUARD_SPIN {}): held {:.2} ms, waited for {:.2} ms in \
         all; by where it is taken: {}; under it (inclusive): {}",
        if lock_spin().is_zero() { "off" } else { "on" },
        ms(held) / frames,
        ms(waited) / frames,
        if places.is_empty() { "nothing".to_string() } else { places.join(", ") },
        inside.join(", ")
    ))
}

/// The 4 KiB pages of title memory that what shaders wrote was put into,
/// and the frame it last was: in pieces made when first needed and never let
/// go. Some 20,000 pages a frame are noted by the relay and the landing
/// threads: in a map behind one lock that was 309 waits for it and 280 looks
/// at its table in the 40 s of a profile, as many as all else of the landings'
/// notes (run faults-5).
struct Landed([std::sync::atomic::AtomicPtr<LandedPiece>; Landed::PIECES]);

/// Of 256 MiB: the frame (its low 31 bits and one), 0 for never.
type LandedPiece = [std::sync::atomic::AtomicU32; Landed::PAGES];

impl Landed {
    const PAGES: usize = 1 << 16;
    /// 128 TiB, what a process has.
    const PIECES: usize = 1 << 19;

    fn stamp(frame: u64) -> u32 {
        (frame as u32 & 0x7fff_ffff) + 1
    }

    fn note(&self, page: usize, frame: u64) {
        use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed};
        let Some(place) = self.0.get(page / Landed::PAGES) else {
            return;
        };
        let mut piece = place.load(Acquire);
        if piece.is_null() {
            let made: Box<LandedPiece> = Box::new([const { std::sync::atomic::AtomicU32::new(0) }; Landed::PAGES]);
            let made = Box::into_raw(made);
            piece = match place.compare_exchange(std::ptr::null_mut(), made, AcqRel, Acquire) {
                Ok(_) => made,
                Err(there) => {
                    // SAFETY: made just now, and another thread's is there.
                    drop(unsafe { Box::from_raw(made) });
                    there
                }
            };
        }
        // SAFETY: a piece, which is never freed.
        let at = unsafe { &(&*piece)[page % Landed::PAGES] };
        let stamp = Landed::stamp(frame);
        // (Most are noted several times a frame: no write then.)
        if at.load(Relaxed) != stamp {
            at.store(stamp, Relaxed);
        }
    }

    /// Whether `page` was noted in a frame from `since` on, up to `now`.
    fn since(&self, page: usize, since: u64, now: u64) -> bool {
        let Some(place) = self.0.get(page / Landed::PAGES) else {
            return false;
        };
        // SAFETY: null, or a piece, which is never freed.
        let Some(piece) = (unsafe { place.load(std::sync::atomic::Ordering::Acquire).as_ref() }) else {
            return false;
        };
        let stamp = piece[page % Landed::PAGES].load(std::sync::atomic::Ordering::Relaxed);
        stamp != 0 && u64::from(Landed::stamp(now).wrapping_sub(stamp) & 0x7fff_ffff) <= now.saturating_sub(since)
    }
}

static LANDED: Landed = Landed([const { std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()) }; Landed::PIECES]);

/// A page's number, spread.
#[derive(Default)]
struct PageHash(u64);

impl std::hash::Hasher for PageHash {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0 ^ n).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(26).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
}

/// What shaders wrote is about to go into title memory at `[at, at + len)`.
pub(crate) fn landing(at: usize, len: usize) {
    // `VICTORY_REPLAN_COUNT`: told to the count, which the journal is not.
    if crate::replan::counting() {
        crate::replan::GLOBAL.landed(at, len);
    }
    {
        let frame = crate::frame::current();
        let (first, last) = (at / KERNEL_PAGE, (at + len.max(1) - 1) / KERNEL_PAGE);
        (first..=last).for_each(|page| LANDED.note(page, frame));
        for (block, others) in elsewhere(at, len) {
            let block = block / KERNEL_PAGE;
            let here = first.max(block)..=last.min(block + BLOCK / KERNEL_PAGE - 1);
            for other in others {
                here.clone().for_each(|page| LANDED.note(page - block + other / KERNEL_PAGE, frame));
            }
        }
    }
    writing(at, len);
}


/// What shaders wrote went into title memory through another view of the
/// same pages (`crate::inplace::beside`): `pages` (of 4 KiB, by number)
/// hold some of it, all of them in `spans` (address, bytes).
///
/// Nothing faulted and no guard was opened. A guarded block stays read-only,
/// clean, and known by its bit ([`PUBLISHED`]), all of which say that the
/// title wrote nothing there: our write is an entry of the journal, which
/// every answer about the block comes from, the quick ones and the guards'
/// alike (a block whose guard is off they report anyway). So neither the
/// guards' lock nor a protection is touched here, or by the next refresh.
/// Noted after the bytes are in, never before: a copy that read the block
/// before they were did so with the number of an asking made before that,
/// which is under the one given here, and takes it again; noted before, a
/// copy could read the older bytes with a number above the note's.
///
/// Returns the note's number, and for each 64 KiB block noted the number of
/// the block's last write before (0: none is known).
pub(crate) fn landed_beside(pages: &[usize], spans: &[(usize, usize)]) -> (u64, Vec<(usize, u64)>) {
    // The same pages at other addresses: copies of the memory there have not
    // what was put in either.
    let elsewhere: Vec<(usize, Vec<usize>)> = spans.iter().flat_map(|&(at, len)| elsewhere(at, len)).collect();
    {
        let frame = crate::frame::current();
        for &page in pages {
            LANDED.note(page, frame);
        }
        for (block, others) in &elsewhere {
            let first = block / KERNEL_PAGE;
            for &page in pages.iter().filter(|&&page| (first..first + BLOCK / KERNEL_PAGE).contains(&page)) {
                others.iter().for_each(|other| LANDED.note(page - first + other / KERNEL_PAGE, frame));
            }
        }
    }
    let mut blocks: Vec<(usize, u16)> = Vec::with_capacity(spans.len());
    for &page in pages {
        let (block, part) = (page / PARTS, 1u16 << (page % PARTS));
        match blocks.last_mut() {
            Some((last, parts)) if *last == block => *parts |= part,
            _ => blocks.push((block, part)),
        }
    }
    let others: Vec<usize> = elsewhere.iter().flat_map(|(_, others)| others.iter().map(|&other| other / PAGE)).collect();
    let (noted, before) = note_landed(&blocks, &others);
    for &(at, len) in spans {
        // A placed texture there changes with no descriptor written.
        crate::descriptor::host::remapped(at, len);
    }
    for other in elsewhere.into_iter().flat_map(|(_, others)| others) {
        crate::descriptor::host::remapped(other, BLOCK);
    }
    (noted, before)
}

/// [`landed_beside`]'s notes: the blocks `blocks` (64 KiB page, parts) and
/// the pages `others` that show them elsewhere (whole). The note's number,
/// and for each block the number of its last note before.
fn note_landed(blocks: &[(usize, u16)], others: &[usize]) -> (u64, Vec<(usize, u64)>) {
    epochs_start();
    let mut before = Vec::with_capacity(blocks.len());
    let pages = || blocks.iter().map(|b| b.0).chain(others.iter().copied());
    if let Some(noting) = epochs_noting_free(pages()) {
        let now = landed_epochs(&noting, blocks, others, &mut before);
        drop(noting);
        epoch_stat(1, 1);
        return (now, before);
    }
    let mut j = journal_mut();
    if let Some(noting) = epochs_noting(&j, pages()) {
        let now = landed_epochs(&noting, blocks, others, &mut before);
        drop(noting);
        return (now, before);
    }
    let now = next_asking();
    for &(block, parts) in blocks {
        before.push((block, j.note(block, parts, now)));
    }
    for &other in others {
        j.note(other, WHOLE, now);
    }
    (now, before)
}

/// [`landed_beside`]'s notes in [`EPOCHS`], counted in (`noting`): its
/// number. A block's last note before is known only where no other note
/// is under way into its leaf once this number is taken (one under a lower
/// number may not be in yet): else it is given as `u64::MAX`, which no copy
/// holds, and the copy takes the block again.
fn landed_epochs(
    noting: &crate::epochs::Noting<'_>,
    blocks: &[(usize, u16)],
    others: &[usize],
    before: &mut Vec<(usize, u64)>,
) -> u64 {
    let now = next_asking();
    // Looked at before the notes: what was noted under a lower number is
    // in by then where none is under way.
    let unknown: Vec<bool> = blocks.iter().map(|&(block, _)| noting.others_under_way(block)).collect();
    for (&(block, parts), unknown) in blocks.iter().zip(unknown) {
        let was = EPOCHS.note(block, epochs_parts(parts), now);
        before.push((block, if unknown { u64::MAX } else { was }));
    }
    for &other in others {
        EPOCHS.note(other, WHOLE, now);
    }
    now
}

/// Whether every write of the title's to 64 KiB block `block` so far is in
/// the journal ([`PUBLISHED`]).
pub(crate) fn block_published(block: usize) -> bool {
    published(block * BLOCK, (block + 1) * BLOCK)
}

/// Whether shaders' writes went into a page of `[at, at + len)` in the last
/// `frames` frames.
pub(crate) fn landed_lately(at: usize, len: usize, frames: u64) -> bool {
    let now = crate::frame::current();
    (at / 4096..=(at + len.max(1) - 1) / 4096).any(|page| LANDED.since(page, now.saturating_sub(frames), now))
}

/// Whether every block of `[at, at + len)` is view memory written since a
/// host copy last took it: guarded then, and the guard is off. (Written by
/// the title, or by us putting a flight's shader writes into it, if not
/// beside the guard, [`landed_beside`].) Not for
/// blocks no copy ever took, which were never guarded: the caller's range
/// lies in a copy a flight was given, which took all of it. (Nor for blocks
/// read-only by way of another view of their page: whether they were written
/// since is not known.)
pub(crate) fn written_since_taken(at: usize, len: usize) -> bool {
    if len == 0 {
        return false;
    }
    let g = guards();
    (at / BLOCK..=(at + len - 1) / BLOCK)
        .all(|b| !g.clean.contains(b) && !g.absent.contains(b) && !g.protected.contains(b))
}

victory_core::launch_var!("VICTORY_ABSENT_ONCE", "0", "0 off, 1 on, alt in turn: see absent_once");

/// `VICTORY_ABSENT_ONCE`: 0 off, 1 on, 2 in turn ([`absent_once`]).
fn absent_mode() -> u8 {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("VICTORY_ABSENT_ONCE").as_deref().map(str::trim) {
        Ok("1") => 1,
        Ok("alt") => 2,
        _ => 0,
    })
}

/// Whether a block of view memory that Windows said is uncommitted is not
/// asked about again for [`absent_keep_ms`] (`VICTORY_ABSENT_ONCE=1`; off
/// by default: every asking asks, as before).
///
/// After fxceless/victory-fork commit 44bff61b (GPL-3.0-or-later, as this),
/// put into this tree's [`guard`], which asks Windows with the guards' lock
/// released already.
///
/// A block noted absent is never "clean", so a range that holds one is
/// walked at every asking, and each region of such blocks is a question to
/// Windows (`uncommitted_end`; "questions about holes" in the asking line).
/// What the runtime maps there it tells ([`title_memory_remapped`]), and
/// that forgets the block and its note at once, with or without the
/// switch. What changes: memory that appears at such an address without
/// the runtime's word (a commit that is not a page mapping) is seen up to
/// [`absent_keep_ms`] later than before; until then its copy holds zeros,
/// as it did while nothing was there.
///
/// `VICTORY_ABSENT_ONCE=alt`: twenty seconds with, twenty without, in
/// turn, each change said in the log with the counts of the phase before.
fn absent_once() -> bool {
    match absent_mode() {
        0 => false,
        1 => true,
        _ => {
            static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
            let on = (EPOCH.get_or_init(std::time::Instant::now).elapsed().as_secs() / 20) % 2 == 1;
            static LAST: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);
            if LAST.swap(u8::from(on), std::sync::atomic::Ordering::Relaxed) != u8::from(on) {
                let [asked, kept] = absent_looks();
                tracing::info!(
                    "blocks of view memory found uncommitted are asked of Windows again only after {} ms from now (VICTORY_ABSENT_ONCE=alt): {}; since the change before: {asked} questions to Windows about such blocks, {kept} blocks answered from their note",
                    absent_keep_ms(),
                    if on { "ON" } else { "off, at every asking as usual" }
                );
            }
            on
        }
    }
}

/// How long a block found uncommitted is not asked about again
/// ([`absent_once`]): `VICTORY_ABSENT_MS`, 100 by default (about three
/// frames), 1 to 1000.
fn absent_keep_ms() -> u64 {
    static MS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MS.get_or_init(|| std::env::var("VICTORY_ABSENT_MS").ok().and_then(|v| v.trim().parse::<u64>().ok()).map_or(100, |n| n.clamp(1, 1000)))
}

/// Since they were last taken ([`absent_looks`]): questions to Windows
/// about blocks noted absent, and such blocks answered from their note
/// ([`absent_once`]). Counted with the switch off too.
static ABSENT_LOOKS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// [`ABSENT_LOOKS`], taken.
fn absent_looks() -> [u64; 2] {
    [0, 1].map(|i| ABSENT_LOOKS[i].swap(0, std::sync::atomic::Ordering::Relaxed))
}

/// With `VICTORY_ABSENT_ONCE=1`: the counts said every 65,536 askings of
/// the guards (in turn they are said at each change).
fn absent_said() {
    if absent_mode() != 1 {
        return;
    }
    static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if (CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1).is_multiple_of(65_536) {
        let [asked, kept] = absent_looks();
        tracing::info!(
            "blocks of view memory found uncommitted are asked of Windows again only after {} ms (VICTORY_ABSENT_ONCE=1): in the last 65536 askings of the guards {asked} questions to Windows about such blocks, {kept} blocks answered from their note",
            absent_keep_ms()
        );
    }
}

/// Milliseconds since the first noted asking: the clock of
/// [`absent_once`]'s notes.
fn guard_ms() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

/// Whether an asking of view memory ([`guard`]) keeps the guards' lock from
/// one look to the next where nothing comes between them that the lock let
/// go of was for (`VICTORY_GUARD_ONE_TAKE=0`: takes it for each, as before).
///
/// It was taken three times an asking: to see whether the first block is
/// known, to look at the range's holes, and to walk its blocks; let go in
/// between to ask Windows about a range that is not known and about holes
/// that may have been filled. Most askings have neither to ask (some two
/// questions about holes a frame): then it is one take. And whether the
/// range is clean is looked at a word of blocks at a time, not a block.
///
/// Why the answers are those of before: the code between two takes that
/// are made one here touches nothing the lock keeps and asks nothing of
/// Windows ([`install`] once it is done, the clock and switches read; the
/// log line of [`absent_said`] waits for the lock's end). So an asking now
/// is an asking of before in which no other thread took the lock between
/// those takes, which the lock never ruled out. No lock is taken under the
/// guards' that was not taken under them before.
fn one_take() -> bool {
    #[cfg(test)]
    match ONE_TAKE_IN_TEST.get() {
        1 => return false,
        2 => return true,
        _ => {}
    }
    crate::toggled!("VICTORY_GUARD_ONE_TAKE")
}

#[cfg(test)]
thread_local! {
    /// [`one_take`] for what this thread asks: as the environment says (0),
    /// off (1), on (2).
    static ONE_TAKE_IN_TEST: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    /// Takes of the guards' lock by this thread ([`guards_timed`]: those of
    /// [`guard`], and of what opens and changes blocks for the runtime).
    static TAKES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// For view memory: the pages of `[start, end)`'s blocks written since
/// they were last guarded (all of a block's pages), guarding them again
/// before the caller copies them. `None` if the memory is not a view.
fn guard(start: usize, end: usize) -> Option<Vec<usize>> {
    // `prep_split`: the guards asked and armed again, timed by call.
    let _guarding = crate::prepsplit::any(crate::prepsplit::any::GUARDS);
    // A range whose first block the guards hold already (read-only by our
    // hand, or noted absent) is a view: no question to Windows. The
    // question walks the page tables to the end of the pages that share the
    // first one's state, and a guarded view is one long run of read-only
    // pages: 0.6 ms for the title's 174 MB heap, 16 times a frame, and most
    // of the 68 ms a frame of "guards" (run 58).
    // `VICTORY_GUARD_ASK=1` asks every time, as before.
    static ASK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let (first, last) = (start / BLOCK, end.div_ceil(BLOCK));
    // With [`one_take`]: the guards as a take of them found the first
    // block, kept for the looks below when nothing is asked of Windows in
    // between (and the handler is in: [`install`] asks for nothing then).
    let one = one_take();
    // `port_guard` `skip`: another asking's armed blocks
    // told as written and left, not waited for.
    let skip = port_parts().0;
    let mut held: Option<Held> = None;
    let known = !*ASK.get_or_init(|| std::env::var_os("VICTORY_GUARD_ASK").is_some_and(|v| v == "1"))
        && (PROTECTED.any(first, first + 1) || {
            let g = guards_timed();
            let known = g.protected.contains(first) || g.absent.contains(first);
            if known && one && installed() {
                held = Some(g);
            }
            known
        });
    if !known && !is_view(start, end) {
        return None;
    }
    install();
    // With `VICTORY_ABSENT_ONCE`: how long a block Windows said is
    // uncommitted is not asked about again, and the clock of those notes.
    let keep = if absent_once() { absent_keep_ms() } else { 0 };
    let now = if keep != 0 { guard_ms() } else { 0 };
    // (It may write the log: not with the lock held, so after it then.)
    let said_later = held.is_some();
    if !said_later {
        absent_said();
    }
    // With [`one_take`]: the guards of the look at the holes, kept for the
    // walk below when there is no hole to ask Windows about.
    let mut kept_guards: Option<Held> = None;
    // The holes that an ordinary commit may have filled, with no word of the
    // runtime's. Windows is asked with the lock not held (the range is, no
    // other thread asks about it: `ASKING`); what the runtime tells meanwhile
    // takes the block out of the set, and it is looked at as any other.
    let unsure: Vec<usize> = {
        let g = asked_settled(held.take().unwrap_or_else(|| guards_timed()), first, last, skip, false);
        if (if one { g.clean.all(first, last) } else { g.clean.range(first..last).count() == last - first })
            && {
                // (The puts in flight first, then the bits: see `published`.)
                let flying = in_flight(first, last);
                between_loads();
                !flying && !BESIDE.any(first, last)
            }
            && !(skip && g.arming.range(first..last).next().is_some())
        {
            // Nothing written, mapped or new since the range was last taken.
            #[cfg(feature = "diagnostics")]
            tally(3, 1);
            drop(g);
            if said_later {
                absent_said();
            }
            return Some(Vec::new());
        }
        let mut kept = 0u64;
        let unsure: Vec<usize> = g
            .absent
            .range(first..last)
            .filter(|block| !g.held.contains(*block))
            .filter(|&block| {
                // Found uncommitted a moment ago: Windows is not asked again
                // yet. What the runtime maps there it tells, and that takes
                // the block out of `absent` and its note away.
                let noted = g.noted_absent(block, now, keep);
                kept += u64::from(noted);
                !noted
            })
            .collect();
        if kept != 0 {
            ABSENT_LOOKS[1].fetch_add(kept, std::sync::atomic::Ordering::Relaxed);
        }
        if one && unsure.is_empty() {
            kept_guards = Some(g);
        }
        unsure
    };
    let mut came: Vec<(usize, bool)> = Vec::new();
    // With notes kept: the blocks Windows says are still uncommitted.
    let mut still: Vec<usize> = Vec::new();
    let mut uncommitted_until = first;
    for block in unsure {
        // One question for the blocks of a region.
        if block >= uncommitted_until {
            uncommitted_until = uncommitted_end(block);
            ABSENT_LOOKS[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            tally(9, 1);
        }
        if block >= uncommitted_until {
            // The hole may have been given up, and its address be the
            // title's heap's, or code's, now: not ours to guard.
            came.push((block, is_view(block * BLOCK, (block + 1) * BLOCK)));
        } else if keep != 0 {
            still.push(block);
        }
    }
    let rest = rest();
    let mut g = asked_settled(kept_guards.unwrap_or_else(|| guards_timed()), first, last, skip, true);
    // With [`guard_outside`]: the blocks to make read-only once the lock is
    // let go, before the caller reads them.
    let sharded = guard_sharded();
    let later = guard_outside() || sharded;
    // With `alias_protect_unlocked` or `VICTORY_GUARD_SHARDED` too: runs with
    // other views are armed outside the lock as well, with those views
    // ([`cover_armed`]).
    let mut arming = Arming::new(later && (sharded || alias_sides().1));
    #[cfg(feature = "diagnostics")]
    tally(4, 1);
    for &(block, view) in &came {
        if g.unabsent(block) && !view {
            g.foreign.insert(block);
        }
    }
    for block in still {
        // (Unless the runtime told of a mapping there meanwhile.)
        if g.absent.contains(block) {
            g.note_absent(block, now, keep);
        }
    }
    // The range's blocks that are neither clean nor known to be holes. A
    // frame asks about some 10 GB of view memory, 150,000 blocks, nearly all
    // clean.
    let mut written = Vec::new();
    // (One look at the cold flag for the range, not one per word.)
    let flying = beside_cold();
    for word in first / 64..last.div_ceil(64) {
        // (The puts in flight first, then the bits: see `published`.)
        let in_air = if flying { in_flight_word(word) } else { 0 };
        between_loads();
        let mut known = g.clean.word(word) & !(BESIDE.word(word) | in_air) | g.absent.word(word);
        if skip {
            // (Being armed by another: told as written, `skip`.)
            known &= !g.arming.word(word);
        }
        written.extend(BitsOf(!known & in_word(word * 64, first, last)).map(|bit| word * 64 + bit));
    }
    let mut run: Option<(usize, usize)> = None;
    for &block in &written {
        if let Some((from, to)) = run
            && to != block
        {
            guard_run(&mut g, from, to, later, &mut arming);
            run = None;
            // Faults of the title's wait for the lock: each block is done on
            // its own, and looked at anew below.
            drop(g);
            g = guards_timed();
        }
        // Told as written by this, and read by the caller after.
        if BESIDE.take(block) {
            put_count(block).store(0, std::sync::atomic::Ordering::Relaxed);
        }
        // `skip`: being armed by another asking: told as written and left as
        // it is, neither covered nor noted (G1 above `port_parts`).
        if skip && g.arming.contains(block) && !arming.owns(block) {
            if let Some((from, to)) = run.take() {
                guard_run(&mut g, from, to, later, &mut arming);
            }
            port_count(PS_LEFT, 1);
            continue;
        }
        if g.protected.contains(block) {
            // Read-only by way of another view of its page, or not clean
            // because one could not be made so. (Or clean, and bytes were put
            // in beside the guard: it stays.)
            if let Some((from, to)) = run.take() {
                guard_run(&mut g, from, to, later, &mut arming);
            }
            if g.clean.contains(block) {
                continue;
            }
            let covered = if arming.aliases { cover_armed(&mut g, block, block + 1, &mut arming) } else { cover(&mut g, block, block + 1) };
            if covered {
                g.clean.insert(block);
            }
        } else if g.rearmable(block, rest) {
            run = Some((run.map_or(block, |r| r.0), block + 1));
        } else if let Some((from, to)) = run.take() {
            guard_run(&mut g, from, to, later, &mut arming);
        }
    }
    if let Some((from, to)) = run {
        guard_run(&mut g, from, to, later, &mut arming);
    }
    drop(g);
    if said_later {
        absent_said();
    }
    arming.finish();
    #[cfg(feature = "diagnostics")]
    crate::faultbook::note(crate::faultbook::What::Asked, first, last, written.len() as u64);
    Some(written)
}

/// Whether `[start, end)` is view memory. The title's views lie in
/// placeholders, mapped and unmapped block by block as it streams, so a
/// range can begin in a block that is not mapped right now: the first
/// pages of the range that are there decide. A range with nothing there
/// counts as a view (its blocks are noted absent, and looked at again when
/// the runtime maps them).
///
/// Looking at the first address only took such a range for "not a view":
/// its copy was marked not watched for good and copied whole at every
/// refresh, around its unmapped pages (run 54: 300 such ranges, 570 MB
/// copied a frame for them, 255 copies a frame reading around holes).
/// `VICTORY_GUARD_HOLES=0` looks at the first address only, as before.
fn is_view(start: usize, end: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_MAPPED, MEMORY_BASIC_INFORMATION, VirtualQuery,
    };
    static HOLES: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let holes = *HOLES.get_or_init(|| std::env::var_os("VICTORY_GUARD_HOLES").is_none_or(|v| v != "0"));
    let mut at = start;
    loop {
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        let n = unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
        if n == 0 {
            return false;
        }
        if info.Type == MEM_MAPPED {
            if crate::perf::skip_view_ask() {
                let base = info.BaseAddress as usize;
                (base / BLOCK..base.saturating_add(info.RegionSize).div_ceil(BLOCK)).for_each(|block| VIEWS.set(block));
            }
            return true;
        }
        // Committed memory that is no view (the title's heaps, ours), or
        // the answer as it was before.
        if info.State == MEM_COMMIT || !holes {
            return false;
        }
        // A hole (a placeholder, or free): on to what follows it.
        let next = (info.BaseAddress as usize).saturating_add(info.RegionSize);
        if next <= at || next >= end {
            return true;
        }
        at = next;
    }
}

/// Makes blocks `[from, to)` read-only and notes them guarded and clean;
/// block by block if they span views, leaving out any that fail, and
/// noting those not committed (unmapped) absent. The same physical pages
/// at every other view of them are made read-only too: a write through
/// one of those is this memory written, and only a fault can say so.
/// `VICTORY_VIEW_GUARD=0` leaves the other views as they are, as before.
fn protect(g: &mut Guards, from: usize, to: usize) {
    let _timed = under(PROTECT);
    #[cfg(feature = "diagnostics")]
    crate::faultbook::note(crate::faultbook::What::Taken, from, to, 0);
    protect_here(g, from, to);
    cover(g, from, to);
    // Read-only now, and what has no other view is guarded alone
    // (`open_unlocked`).
    note_sole(g, from, to);
}

/// [`protect`] of a run [`guard`] found written; with `later`
/// ([`guard_outside`]) and no other view of its pages known, the run is
/// noted read-only and clean now and made so by [`Arming::finish`] once the
/// guards' lock is let go. (Runs with other views are guarded together,
/// under the lock, as before.)
fn guard_run(g: &mut Guards, from: usize, to: usize, later: bool, arming: &mut Arming) {
    let _timed = under(RUN);
    if !later || !elsewhere(from * BLOCK, (to - from) * BLOCK).is_empty() {
        if !later || !arming.aliases {
            if later {
                ALIAS_STATS[ALIAS_RUNS_UNDER].fetch_add((to - from) as u64, std::sync::atomic::Ordering::Relaxed);
            }
            protect(g, from, to);
            return;
        }
        // `alias_protect_unlocked`: the run and its other views, armed.
        arming.with_aliases();
        ALIAS_STATS[ALIAS_RUNS_OUT].fetch_add((to - from) as u64, std::sync::atomic::Ordering::Relaxed);
        arm_run(g, from, to, arming);
        cover_armed(g, from, to, arming);
        return;
    }
    arm_run(g, from, to, arming);
}

/// [`guard_run`]'s notes of a run armed outside the lock.
fn arm_run(g: &mut Guards, from: usize, to: usize, arming: &mut Arming) {
    #[cfg(feature = "diagnostics")]
    crate::faultbook::note(crate::faultbook::What::Taken, from, to, 0);
    // Ahead of the protection (`PROTECTED`), as `protect_here` notes them.
    (from..to).for_each(|block| PROTECTED.set(block));
    (from..to).for_each(|block| ARMING.set(block));
    g.protected.insert_all(from..to);
    g.clean.insert_all(from..to);
    g.arming.insert_all(from..to);
    arming.runs.push((from, to));
}

/// Told, under the guards' lock, when an asking's blocks are made read-only
/// ([`Arming::finish`]).
static ARMED: Condvar = Condvar::new();

/// `g`, once no block of `[first, last)` is being made read-only by another
/// asking outside the lock ([`Arming`]): such a block is noted clean, and may
/// be writable still. Taken for unwritten now, a write that lands before its
/// guard stands would be in nobody's copy.
fn settled(mut g: Held, first: usize, last: usize) -> Held {
    while g.arming.range(first..last).next().is_some() {
        g = g.wait(&ARMED);
    }
    g
}

/// Runs of blocks `[from, to)` an asking noted read-only and clean, and in
/// `Guards::arming`, whose protection it has yet to change
/// ([`guard_outside`]). After fxceless/victory-fork pull request #1315
/// (`VICTORY_GUARD_OUTSIDE`, by KainanP, GPL-3.0-or-later), carried by hand
/// to this tree's guards.
///
/// Why the answers stay what they were. Until `finish` has made a block
/// read-only, a write to it lands with no fault: the asking's own copy,
/// which reads after `finish` (before [`guard`] returns), holds it. No other
/// asking reads the block meanwhile (they wait, [`settled`]; and the range
/// is held, `ASKING`), and no bit of the light refresh is set for it before
/// ([`publish`]). Whatever opens the block meanwhile ([`open`], [`unguard`],
/// [`title_memory_unmapping`]) notes it in `Guards::disturbed` and leaves it
/// writable; `finish` makes it writable again after its own change, and a
/// write that faults on it in between finds it in `arming` and opens it
/// ([`open`]) like any guarded block. Writes by the kernel do not fault:
/// [`writing`] and [`kernel_writing`] wait until the arming is done.
///
/// With `alias_protect_unlocked` runs with other views
/// are armed too, with the other views they make read-only (`views`, not
/// clean): see the argument above [`ALIAS_STATS`].
#[derive(Default)]
struct Arming {
    /// Runs noted read-only and clean.
    runs: Vec<(usize, usize)>,
    /// Other views of their pages noted read-only (not clean).
    views: Vec<usize>,
    /// (armed block, block whose cleanness rests on its being read-only).
    rests_on: Vec<(usize, usize)>,
    /// Runs with other views are armed too (`alias_protect_unlocked` ([`alias_sides`])).
    aliases: bool,
    /// Counted in [`ALIAS_ARMINGS`] until done.
    counted: bool,
}

impl Arming {
    fn new(aliases: bool) -> Arming {
        let mut arming = Arming::default();
        arming.aliases = aliases;
        arming
    }

    /// Under the guards' lock: this asking arms a run with other views.
    fn with_aliases(&mut self) {
        if !self.counted {
            self.counted = true;
            ALIAS_ARMINGS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Whether `block` is armed by this asking.
    fn owns(&self, block: usize) -> bool {
        self.views.contains(&block) || self.runs.iter().any(|&(from, to)| (from..to).contains(&block))
    }

    /// Makes the blocks read-only and takes them out of `arming`. Called
    /// with no lock of the guards held.
    fn finish(mut self) {
        Self::arm(&mut self);
    }

    /// (What is taken of `this` is done; a second call does nothing.)
    fn arm(this: &mut Arming) {
        use windows_sys::Win32::System::Memory::{PAGE_READONLY, VirtualProtect};
        let (runs, views, rests_on, counted) = (
            std::mem::take(&mut this.runs),
            std::mem::take(&mut this.views),
            std::mem::take(&mut this.rests_on),
            std::mem::take(&mut this.counted),
        );
        if runs.is_empty() && views.is_empty() {
            if counted {
                ALIAS_ARMINGS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }
            return;
        }
        let set = |from: usize, to: usize| {
            // `VICTORY_GUARD_SHARDED`: this change (outside the guards' lock)
            // holds its 4 MiB stripe, so another asking on the same stripe
            // waits and one on another goes at once (one read when off).
            let _vp = lock_vp_range(from, to);
            let mut old = 0;
            let timed = protection_timed();
            #[cfg(feature = "diagnostics")]
            let started = std::time::Instant::now();
            // SAFETY: title view memory; only its protection changes.
            let mut done = unsafe {
                VirtualProtect((from * BLOCK) as *const _, (to - from) * BLOCK, PAGE_READONLY, &mut old) != 0
            };
            if done && !crate::lazy::guardable(from * BLOCK, old) {
                // Not for us to guard (as `protect_here`): as it was.
                // SAFETY: as above.
                unsafe { VirtualProtect((from * BLOCK) as *const _, (to - from) * BLOCK, old, &mut old) };
                done = false;
            }
            if done {
                crate::lazy::keep_ahead(from * BLOCK, (to - from) * BLOCK);
            }
            #[cfg(feature = "diagnostics")]
            {
                tally(5, (to - from) as u64);
                tally(8, started.elapsed().as_nanos() as u64);
            }
            protection_changed(timed, false);
            crate::wtaudit::protected(from, to - from, true);
            done
        };
        let mut failed = Vec::new();
        for &(from, to) in &runs {
            if set(from, to) {
                continue;
            }
            // Across views, or a block not there: one at a time.
            for block in from..to {
                if !set(block, block + 1) {
                    failed.push(block);
                }
            }
        }
        // The other views, one block each (as `protect_alias`).
        let mut views_failed = Vec::new();
        let changing = (!views.is_empty()).then(std::time::Instant::now);
        for &block in &views {
            #[cfg(test)]
            if block == FAIL_VIEW_TEST.load(std::sync::atomic::Ordering::SeqCst) {
                views_failed.push(block);
                continue;
            }
            if set(block, block + 1) {
                #[cfg(feature = "diagnostics")]
                crate::faultbook::note(crate::faultbook::What::Alias, block, 0, 0);
            } else {
                views_failed.push(block);
            }
        }
        if let Some(changing) = changing {
            ALIAS_STATS[ALIAS_VIEWS_OUT].fetch_add(views.len() as u64, std::sync::atomic::Ordering::Relaxed);
            ALIAS_STATS[ALIAS_VIEWS_NS].fetch_add(changing.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
        }
        let done = ArmDone { runs, views, rests_on, failed, views_failed, counted };
        // `port_guard` `free`: the notes now if the lock is
        // free, else by its next holder ([`Held::new`]); not waited for.
        // (But for the first arming with it, which takes the lock as before:
        // [`free_before`].)
        if port_parts().1 && free_before() {
            if let Some(mut held) = guards_if_free() {
                settle_arming(&mut held, done);
                drop(held);
                port_count(PS_NOW, 1);
            } else {
                {
                    let mut left = ARM_DONE.lock().unwrap_or_else(|e| e.into_inner());
                    left.push(done);
                    ARM_DONE_N.store(left.len(), std::sync::atomic::Ordering::SeqCst);
                }
                port_count(PS_QUEUED, 1);
            }
            // (Who waits for it takes the lock again, and settles it first.)
            ARMED.notify_all();
            return;
        }
        let began = std::time::Instant::now();
        let mut held = guards();
        port_count(PS_TAKEN, 1);
        port_count(PS_TAKEN_NS, began.elapsed().as_nanos() as u64);
        settle_arming(&mut held, done);
        drop(held);
        ARMED.notify_all();
    }
}

/// What an arming did with the lock let go ([`Arming::arm`]), for its notes
/// to be settled under the lock ([`settle_arming`]).
struct ArmDone {
    runs: Vec<(usize, usize)>,
    views: Vec<usize>,
    rests_on: Vec<(usize, usize)>,
    /// Blocks of `runs` whose change failed.
    failed: Vec<usize>,
    /// Blocks of `views` whose change failed.
    views_failed: Vec<usize>,
    counted: bool,
}

/// Under the guards' lock: the notes of an arming that is done ([`ArmDone`]),
/// by the arming asking itself or (`port_guard` `free`) by the lock's next
/// holder ([`Held::new`]); the caller tells [`ARMED`] after.
fn settle_arming(g: &mut Guards, done: ArmDone) {
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    let ArmDone { runs, views, rests_on, failed, views_failed, counted } = done;
    {
        // What rested on a change that failed is clean no longer (before the
        // asking returns: nothing of it is published yet).
        if !rests_on.is_empty() && !(failed.is_empty() && views_failed.is_empty()) {
            for &(on, block) in &rests_on {
                if failed.contains(&on) || views_failed.contains(&on) {
                    g.clean.remove(block);
                    PUBLISHED.clear(block);
                }
            }
        }
        for &block in &views_failed {
            if g.disturbed.contains(block) {
                // Opened meanwhile: not guarded any more already (and what
                // rested on it was told as written by that).
                continue;
            }
            // Not read-only: as `protect_alias` leaves it.
            g.protected.remove(block);
            g.clean.remove(block);
            PUBLISHED.clear(block);
            SOLE.clear(block);
            PROTECTED.clear(block);
        }
        for &block in &views {
            g.arming.remove(block);
            ARMING.clear(block);
            if g.disturbed.remove(block) {
                let mut old = 0;
                // SAFETY: a block of ours opened while it was being made
                // read-only: writable, as the opening left it.
                unsafe {
                    if VirtualProtect((block * BLOCK) as *const _, BLOCK, PAGE_READWRITE, &mut old) != 0
                        && !crate::lazy::guardable(block * BLOCK, old)
                    {
                        VirtualProtect((block * BLOCK) as *const _, BLOCK, old, &mut old);
                    }
                    crate::lazy::keep_ahead(block * BLOCK, BLOCK);
                }
            }
        }
        let mut uncommitted_until = 0;
        for &block in &failed {
            if g.disturbed.contains(block) {
                // Opened meanwhile: not guarded any more already.
                continue;
            }
            // Not read-only: written at every asking, as `protect_here`
            // leaves it; one that is not there is noted absent.
            g.protected.remove(block);
            g.clean.remove(block);
            PUBLISHED.clear(block);
            SOLE.clear(block);
            PROTECTED.clear(block);
            if block >= uncommitted_until {
                uncommitted_until = uncommitted_end(block);
            }
            if block < uncommitted_until {
                g.absent.insert(block);
                if known_holes() && placeholder(block) {
                    g.held.insert(block);
                }
            }
        }
        for &(from, to) in &runs {
            for block in from..to {
                g.arming.remove(block);
                ARMING.clear(block);
                if g.disturbed.remove(block) {
                    let mut old = 0;
                    // SAFETY: a block of ours opened while it was being made
                    // read-only: writable, as the opening left it.
                    unsafe {
                        if VirtualProtect((block * BLOCK) as *const _, BLOCK, PAGE_READWRITE, &mut old) != 0
                            && !crate::lazy::guardable(block * BLOCK, old)
                        {
                            VirtualProtect((block * BLOCK) as *const _, BLOCK, old, &mut old);
                        }
                        crate::lazy::keep_ahead(block * BLOCK, BLOCK);
                    }
                    crate::wtaudit::protected(block, 1, false);
                }
            }
            // Read-only now, those still guarded (`open_unlocked`).
            note_sole(g, from, to);
        }
        if counted {
            ALIAS_ARMINGS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

impl Drop for Arming {
    /// Not finished (a panic on the way): made read-only all the same, or
    /// every later asking of the blocks would wait for good.
    fn drop(&mut self) {
        Self::arm(self);
    }
}

/// Tests: [`guard_outside`] as the environment says (0), off (1), on (2).
#[cfg(test)]
static GUARD_OUTSIDE_TEST: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

#[cfg(test)]
thread_local! {
    /// Tests: [`guard_outside`] for this thread, whatever the others say.
    static GUARD_OUTSIDE_HERE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Tests: the other view whose arming fails as if Windows refused it (0: none).
#[cfg(test)]
static FAIL_VIEW_TEST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

victory_core::launch_var!("VICTORY_GUARD_OUTSIDE", "0", "An asking of view memory protects the blocks it found written outside the guards' lock (1; alt in turn)");

/// Whether an asking of view memory makes the blocks it found written
/// read-only again outside the guards' lock (`VICTORY_GUARD_OUTSIDE=1`; off
/// by default: under it, as before; `alt`: twenty seconds with, twenty
/// without, in turn, each change said in the log; in diagnostics builds
/// `VICTORY_AB` may name it).
///
/// Why (fxceless/victory-fork issue #1083, pull request #1315): the
/// protection changes are most of the time an asking holds the guards'
/// lock, the title's threads wait for that lock at every write fault, and
/// the refreshes spread over the helper threads (`VICTORY_WIDE_REFRESH`)
/// take turns at it, though Windows makes protection changes side by side
/// (there: a wide flush of ~89 MB 11 -> 5.6 ms, all threads' lock waits
/// 61-66 -> 3 ms, in a benchmark). Here runs CG1/T0 show the submitting
/// thread's refreshes at 11.8 ms a frame (97 MB), 5.7 ms a frame of all
/// threads waiting for the guards and 3.5 ms changing protections.
fn guard_outside() -> bool {
    #[cfg(test)]
    if let Some(on) = GUARD_OUTSIDE_HERE.get() {
        return on;
    }
    #[cfg(test)]
    match GUARD_OUTSIDE_TEST.load(std::sync::atomic::Ordering::Relaxed) {
        1 => return false,
        2 => return true,
        _ => {}
    }
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_GUARD_OUTSIDE") {
        return on;
    }
    /// 0 off, 1 on, 2 in turn.
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    match *MODE.get_or_init(|| match std::env::var("VICTORY_GUARD_OUTSIDE").as_deref().map(str::trim) {
        Ok("1") => 1,
        Ok("alt") => 2,
        _ => 0,
    }) {
        0 => false,
        1 => true,
        _ => {
            static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
            let on = (EPOCH.get_or_init(std::time::Instant::now).elapsed().as_secs() / 20) % 2 == 1;
            static LAST: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);
            if LAST.swap(u8::from(on), std::sync::atomic::Ordering::Relaxed) != u8::from(on) {
                tracing::info!(
                    "blocks are made read-only again outside the guards' lock from now (VICTORY_GUARD_OUTSIDE=alt): {}",
                    if on { "ON" } else { "off, under the lock as usual" }
                );
            }
            on
        }
    }
}

/// Views of one page past which its views are not guarded together.
pub(crate) const MANY_VIEWS: usize = 64;

/// Whether all the views of a guarded page are guarded together
/// (`VICTORY_VIEW_GUARD`).
fn view_guard() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_VIEW_GUARD").is_none_or(|v| v != "0"))
}

/// Diagnostics: blocks guarded together with their other views, blocks
/// opened because another view of theirs was written, and blocks opened
/// because a view of theirs was mapped; since the start.
#[cfg(feature = "diagnostics")]
pub(crate) static ALIASES: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// Of the blocks `[from, to)`, which are read-only by our hand where they
/// can be: every other view of their pages is made read-only too. Where one
/// cannot be (the kernel writes through it now, or the runtime is changing
/// it), a write through it would not be seen: that block is not clean, and
/// told as written at every asking, until it can. Whether all are covered.
fn cover(g: &mut Guards, from: usize, to: usize) -> bool {
    let _timed = under(COVER);
    let mut all = true;
    for (page, others) in elsewhere(from * BLOCK, (to - from) * BLOCK) {
        let block = page / BLOCK;
        if !g.protected.contains(block) {
            continue; // not there, or not ours to guard
        }
        #[cfg(feature = "diagnostics")]
        ALIASES[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Not guarded alone from here on; one being opened outside the lock
        // is writable at this view soon, so not covered.
        let opened_outside = unsole(block);
        g.aliased.insert(block);
        let mut covered = !opened_outside;
        for other in others {
            covered &= protect_alias(g, other / BLOCK);
        }
        if !covered {
            all = false;
            g.clean.remove(block);
        }
    }
    all
}

/// Makes `block` read-only: another view of a page a copy is about to take
/// through its own, so that a write through this one faults too. It is not
/// noted clean: the copies of title memory at this view have not taken the
/// page ([`guard`] tells such a block as written, then notes it clean).
/// One that is clean stays so: had the page been written since its copies
/// took it, [`open`] would have opened it. Whether it is read-only now.
fn protect_alias(g: &mut Guards, block: usize) -> bool {
    let _timed = under(ALIAS);
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, PAGE_READWRITE, VirtualProtect};
    g.aliased.insert(block);
    if g.protected.contains(block) {
        // (Unless it is being opened outside the lock, `open_unlocked`: its
        // notes may not be settled yet. Nor while an asking makes it
        // read-only outside the lock with other views, `alias_protect_unlocked`:
        // should that fail, this would not be told.)
        return !unsole(block) && !armed_with_aliases(g, block);
    }
    // (Nor one an asking is making read-only outside the lock with other
    // views under way, opened meanwhile: that asking makes it writable
    // again when it is done, `Arming`.)
    if g.left_alone(block) || g.rests(block, rest()) || busy(block) || armed_with_aliases(g, block) {
        return false;
    }
    // Ahead of the protection.
    PROTECTED.set(block);
    let mut old = 0;
    let timed = protection_timed();
    #[cfg(feature = "diagnostics")]
    let started = std::time::Instant::now();
    // SAFETY: title view memory; only its protection changes.
    let done = unsafe { VirtualProtect((block * BLOCK) as *const _, BLOCK, PAGE_READONLY, &mut old) } != 0;
    #[cfg(feature = "diagnostics")]
    {
        tally(5, 1);
        tally(8, started.elapsed().as_nanos() as u64);
    }
    protection_changed(timed, true);
    crate::wtaudit::protected(block, 1, true);
    if done && crate::lazy::guardable(block * BLOCK, old) {
        // An opening for writing outside the lock ([`open_unlocked`]) that
        // began after `PROTECTED` was set and before this change completed:
        // the block is writable by its hand, or will be. Left out of the
        // notes, or its settle would take the block out of them and leave it
        // read-only with `PROTECTED` clear (foxhound #457).
        if matches!(old, PAGE_READWRITE | PAGE_READONLY) && reopen_if_opening(block) {
            return false;
        }
        crate::lazy::keep_ahead(block * BLOCK, BLOCK);
        g.protected.insert(block);
        #[cfg(feature = "diagnostics")]
        crate::faultbook::note(crate::faultbook::What::Alias, block, 0, 0);
        return true;
    }
    if done {
        // Not for us to guard: as it was.
        // SAFETY: as above.
        unsafe { VirtualProtect((block * BLOCK) as *const _, BLOCK, old, &mut old) };
    }
    PROTECTED.clear(block);
    false
}

/// If an opening of `block` for writing ([`open_unlocked`]) began after
/// `PROTECTED` was set and before the protection change just made completed,
/// restores write access and clears `PROTECTED`: its settle
/// ([`settle_unlocked`]) would otherwise take the block out of the guards'
/// notes and leave it read-only, a write there faulting to no guard
/// (foxhound #457). Whether it did.
fn reopen_if_opening(block: usize) -> bool {
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    if !OPENING.any(block, block + 1) {
        return false;
    }
    let mut old = 0;
    // SAFETY: a block this call just made `PAGE_READONLY`.
    unsafe { VirtualProtect((block * BLOCK) as *const _, BLOCK, PAGE_READWRITE, &mut old) };
    PROTECTED.clear(block);
    true
}

/// [`protect`] for one range, without the other views of its pages.
fn protect_here(g: &mut Guards, from: usize, to: usize) {
    let _timed = under(HERE);
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, PAGE_READWRITE, VirtualProtect};
    let set = |from: usize, to: usize| {
        let mut old = 0;
        let timed = protection_timed();
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        // SAFETY: title view memory; only its protection changes.
        let mut done = unsafe {
            VirtualProtect(
                (from * BLOCK) as *const _,
                (to - from) * BLOCK,
                PAGE_READONLY,
                &mut old,
            ) != 0
        };
        if done && !crate::lazy::guardable(from * BLOCK, old) {
            // What is there is not for us to guard (code, or memory the
            // title protects itself): as it was.
            // SAFETY: as above.
            unsafe { VirtualProtect((from * BLOCK) as *const _, (to - from) * BLOCK, old, &mut old) };
            done = false;
        }
        if done {
            crate::lazy::keep_ahead(from * BLOCK, (to - from) * BLOCK);
        }
        #[cfg(feature = "diagnostics")]
        {
            tally(5, (to - from) as u64);
            tally(8, started.elapsed().as_nanos() as u64);
        }
        protection_changed(timed, true);
        crate::wtaudit::protected(from, to - from, true);
        done
    };
    let note = |g: &mut Guards, from: usize, to: usize| {
        g.protected.insert_all(from..to);
        g.clean.insert_all(from..to);
    };
    // Ahead of the protection (`PROTECTED`).
    (from..to).for_each(|block| PROTECTED.set(block));
    if set(from, to) {
        note(g, from, to);
        // Blocks an opening for writing outside the lock took while this
        // change was under way are writable again and out of the notes: its
        // settle would leave them read-only with `PROTECTED` clear
        // (foxhound #457).
        if OPENING.any(from, to) {
            for block in from..to {
                if reopen_if_opening(block) {
                    g.protected.remove(block);
                    g.clean.remove(block);
                    PUBLISHED.clear(block);
                }
            }
        }
        return;
    }
    let mut uncommitted_until = from;
    for block in from..to {
        // (Not one question a block of a region that is not there.)
        if block >= uncommitted_until && set(block, block + 1) {
            if !reopen_if_opening(block) {
                note(g, block, block + 1);
            }
            continue;
        }
        PROTECTED.clear(block);
        if block >= uncommitted_until {
            uncommitted_until = uncommitted_end(block);
            #[cfg(feature = "diagnostics")]
            tally(9, 1);
        }
        if block < uncommitted_until {
            g.absent.insert(block);
            if known_holes() && placeholder(block) {
                g.held.insert(block);
            }
        }
    }
}

/// The end (exclusive) of the whole uncommitted blocks starting at `block`.
fn uncommitted_end(block: usize) -> usize {
    use windows_sys::Win32::System::Memory::{
        MEM_FREE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, VirtualQuery,
    };
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { VirtualQuery((block * BLOCK) as *const _, &mut info, size_of_val(&info)) };
    if n != 0 && matches!(info.State, MEM_RESERVE | MEM_FREE) {
        (info.BaseAddress as usize).saturating_add(info.RegionSize) / BLOCK
    } else {
        block
    }
}

/// Gives write access back to the guarded blocks of `[start, end)` and
/// notes them written; how many there were. The same physical pages at
/// every other view of them are written by that too (the write that faulted,
/// or is ours, `crate::host::copy_mapped`, goes through one view): they are
/// clean no longer, whether they are opened as well ([`open_one_view`]) or
/// not.
fn open(g: &mut Guards, start: usize, end: usize) -> usize {
    let _timed = under(OPEN);
    let (first, last) = (start / BLOCK, end.div_ceil(BLOCK));
    if first >= last {
        return 0;
    }
    // One block no other view shows, that no asking is making read-only
    // outside the lock: what the rest does for it, without gathering lists
    // (the fault handler's case; fxceless #1400 via Vice-Tay #101).
    if first + 1 == last && !g.aliased.contains(first) && !g.arming.contains(first) {
        if g.protected.contains(first) {
            unguard(g, &[first]);
            return 1;
        }
        return 0;
    }
    let mut blocks: Vec<usize> = g.protected.range(first..last).collect();
    // Being made read-only by an asking outside the lock ([`Arming`]) and
    // no longer noted guarded (opened before, and perhaps read-only again):
    // opened as any guarded block.
    if g.arming.range(first..last).next().is_some() {
        let arming: Vec<usize> = g.arming.range(first..last).filter(|&b| !g.protected.contains(b)).collect();
        blocks.extend(arming);
        blocks.sort_unstable();
    }
    let here = blocks.len();
    let aliased: Vec<usize> = g.aliased.range(first..last).collect();
    if !aliased.is_empty() {
        let one = open_one_view();
        for block in aliased {
            g.aliased.remove(block);
            for other in crate::inplace::pages_of(block * BLOCK) {
                let other = other / BLOCK;
                if one {
                    // Before the first can be written.
                    g.clean.remove(other);
                    PUBLISHED.clear(other);
                    continue;
                }
                g.aliased.remove(other);
                if !(first..last).contains(&other) && g.protected.contains(other) {
                    blocks.push(other);
                }
            }
        }
        #[cfg(feature = "diagnostics")]
        ALIASES[1].fetch_add((blocks.len() - here) as u64, std::sync::atomic::Ordering::Relaxed);
    }
    unguard(g, &blocks);
    here
}

/// The blocks a write fault noted open under the guards' lock and whose
/// protection it changes after letting go ([`open_alone_finish`],
/// [`guard_lock_split`]), and how many there are (none: no look at the
/// bits). Set under the lock, cleared with no lock held once the block is
/// writable.
///
/// Why the answers stay what they were. Every note (`protected`, `clean`,
/// [`PUBLISHED`]) changes under the lock before the page turns writable, as
/// [`unguard`] does it; [`PROTECTED`] stays set until it is, as there. While
/// the bit is set nobody makes the block read-only again: [`guard`] tells it
/// as written and leaves it (as a block the kernel writes), and
/// [`protect_alias`] does not cover with it. So no re-arm can come between
/// our note and our protection change and be undone by it (a block noted
/// clean and left writable: a lost write). Who needs the block writable
/// waits for the bit: another fault on it ([`install`]), the kernel's writes
/// ([`writing`], [`kernel_writing`]), and a change of what is mapped there
/// ([`title_memory_changed`]), so our change never lands on other memory.
/// Aliased blocks and blocks being armed outside the lock keep the locked
/// path (Biskwit 7dfa5eb9 lost a write opening aliased pages without it).
static OPENING: Bits = Bits::new();
static OPENING_N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Of the guards' lock since the last line, all threads: takes that waited
/// and nanoseconds waited ([`guards`]); openings outside the lock (their
/// protection changes); waits for such an opening and their nanoseconds.
static SPLIT_STATS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];
const SPLIT_WAITS: usize = 0;
const SPLIT_OPENS: usize = 2;
const SPLIT_OPENING_WAITS: usize = 3;

fn split_note(what: usize, began: std::time::Instant) {
    use std::sync::atomic::Ordering::Relaxed;
    SPLIT_STATS[what].fetch_add(1, Relaxed);
    SPLIT_STATS[what + 1].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
}

/// Tests: [`guard_lock_split`] on while a test asks for it (not 0).
#[cfg(test)]
static GUARD_LOCK_SPLIT_TEST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
thread_local! {
    /// Tests: [`guard_lock_split`] off on this thread whatever other tests
    /// ask (to show the old path's behaviour beside theirs).
    static SPLIT_OFF_HERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Tests: the block whose opening (under the lock or outside it) takes
/// that many ms longer, as a starved thread's protection change would (0:
/// none).
#[cfg(test)]
static SLOW_OPEN_TEST: [std::sync::atomic::AtomicUsize; 2] = [const { std::sync::atomic::AtomicUsize::new(0) }; 2];

/// Tests: held by the test that sets [`SLOW_OPEN_TEST`].
#[cfg(test)]
static SLOW_OPEN_ONE: Mutex<()> = Mutex::new(());

#[cfg(test)]
fn slow_open_in_test(block: usize) {
    use std::sync::atomic::Ordering::SeqCst;
    if block != 0 && SLOW_OPEN_TEST[0].load(SeqCst) == block {
        std::thread::sleep(std::time::Duration::from_millis(SLOW_OPEN_TEST[1].load(SeqCst) as u64));
    }
}

/// Whether a write fault on one guarded block no other view shows changes
/// its protection outside the guards' lock (`crate::perf::guard_lock_split`,
/// off by default: under it, as before).
fn guard_lock_split() -> bool {
    #[cfg(test)]
    {
        !SPLIT_OFF_HERE.get() && GUARD_LOCK_SPLIT_TEST.load(std::sync::atomic::Ordering::SeqCst) != 0
    }
    #[cfg(not(test))]
    {
        crate::perf::guard_lock_split()
    }
}

fn opening(block: usize) -> bool {
    opening_any(block, block + 1)
}

fn opening_any(first: usize, last: usize) -> bool {
    OPENING_N.load(std::sync::atomic::Ordering::SeqCst) != 0 && OPENING.any(first, last)
}

/// Waits, with no lock of the guards held, until no block of
/// `[first, last)` is being opened outside the lock; whether one was.
#[track_caller]
fn wait_opening(first: usize, last: usize) -> bool {
    if !opening_any(first, last) {
        return false;
    }
    let began = std::time::Instant::now();
    if map_decouple() >= 3 {
        wait_opening_sleeping(first, last, began, std::panic::Location::caller());
        split_note(SPLIT_OPENING_WAITS, began);
        return true;
    }
    let mut spins = 0u32;
    while opening_any(first, last) {
        spins += 1;
        if spins < 64 {
            std::hint::spin_loop();
        } else {
            std::thread::yield_now();
        }
    }
    split_note(SPLIT_OPENING_WAITS, began);
    submitwait::note_opening(began);
    true
}

/// [`wait_opening`] with `map_decouple=3`: spinning, then giving the
/// processor up, and after 20 ms sleeping 0.2 ms between looks (the opener
/// may be a thread at idle priority that waits for a processor: waiters
/// that spin take it from it). Noted for the freeze holder as a wait for
/// "an opening" at `site`, whose holder is the opener; counted.
fn wait_opening_sleeping(first: usize, last: usize, began: std::time::Instant, site: &'static std::panic::Location<'static>) {
    use std::sync::atomic::Ordering::Relaxed;
    let waiting = crate::holders::waiting(crate::holders::Lock::Opening, true, site);
    let (mut spins, mut slept) = (0u32, false);
    while opening_any(first, last) {
        spins += 1;
        if spins < 64 {
            std::hint::spin_loop();
        } else if began.elapsed() < std::time::Duration::from_millis(20) {
            std::thread::yield_now();
        } else {
            slept = true;
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
    }
    drop(waiting);
    DECOUPLED[16].fetch_add(1, Relaxed);
    DECOUPLED[17].fetch_max(began.elapsed().as_nanos() as u64, Relaxed);
    DECOUPLED[18].fetch_add(u64::from(slept), Relaxed);
}

/// Whether a fault's opening of `block` may change the protection outside
/// the lock: [`open`]'s one-block case (guarded, no other view, not being
/// armed outside the lock).
fn open_alone_here(g: &Guards, block: usize) -> bool {
    g.protected.contains(block) && !g.aliased.contains(block) && !g.arming.contains(block)
}

/// [`unguard`]'s notes for `block`, under the lock, and the block noted in
/// [`OPENING`] before the lock is let go. Whether it was: not if an opening
/// outside the lock ([`open_unlocked`]) claimed the bit meanwhile (it finds
/// [`SOLE`] cleared here and lets it go; the caller opens under the lock).
fn open_alone_note(g: &mut Guards, block: usize) -> bool {
    let _timed = under(OPEN);
    OPENING_N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    SOLE.clear(block);
    if !OPENING.claim(block) {
        OPENING_N.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        return false;
    }
    g.protected.remove(block);
    g.clean.remove(block);
    PUBLISHED.clear(block);
    true
}

victory_core::launch_var!("VICTORY_SMALL_MAP_OPEN", "0", "A block mapped smaller than itself opens the pages that exist, a run at a time (1)");

/// Whether a block whose mapping is smaller than the block opens the pages
/// that exist, one run at a time (`VICTORY_SMALL_MAP_OPEN=1`; unset: as
/// before, a failed protection change over the whole block is not looked at
/// again, the write faults again and again).
fn small_map_open() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_SMALL_MAP_OPEN").is_ok_and(|v| v == "1"))
}

/// `VirtualProtect` over all of `block` failed: part of it is not committed
/// (the title's mapping there is smaller than a block). Gives write access
/// to the committed read-only runs inside the block, the block's own and no
/// further; whether any opened.
fn open_small_map(block: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_READONLY, PAGE_READWRITE, VirtualProtect, VirtualQuery,
    };
    let (start, end) = (block * BLOCK, block * BLOCK + BLOCK);
    let mut page = start;
    let mut any = false;
    while page < end {
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        let asked = unsafe { VirtualQuery(page as *const _, &mut info, size_of_val(&info)) };
        let next = if asked == 0 {
            page + 4096
        } else {
            (info.BaseAddress as usize).saturating_add(info.RegionSize).max(page + 4096)
        };
        if asked != 0 && info.State == MEM_COMMIT && info.Protect == PAGE_READONLY {
            let run = next.min(end) - page;
            let mut old = 0;
            // SAFETY: committed read-only pages inside our block, asked about
            // just above.
            if unsafe { VirtualProtect(page as *const _, run, PAGE_READWRITE, &mut old) } != 0 {
                any = true;
            }
        }
        page = next;
    }
    any
}

/// Log only: write faults at one block base in a row ([`note_refault`]).
static REFAULT_BASE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(usize::MAX);
static REFAULT_N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Counts the write faults one after another at the same block base, and
/// says so at 8, 16, 32 ... of them: a block whose protection change did not
/// take (a mapping smaller than the block, `VICTORY_SMALL_MAP_OPEN`) writes
/// and faults again at once. Returns the count. Counts only, changes nothing.
fn note_refault(block: usize) -> u64 {
    use std::sync::atomic::Ordering::Relaxed;
    if REFAULT_BASE.swap(block * BLOCK, Relaxed) != block * BLOCK {
        REFAULT_N.store(1, Relaxed);
        return 1;
    }
    let n = REFAULT_N.fetch_add(1, Relaxed) + 1;
    if n >= 8 && n.is_power_of_two() {
        tracing::warn!(base = format_args!("{:#x}", block * BLOCK), "a write fault at the same block base refaulted {n} times");
    }
    n
}

/// [`unguard`]'s protection change for `block`, with no lock held, after
/// [`open_alone_note`]. Whether the block is writable now.
fn open_alone_finish(block: usize) -> bool {
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    let mut old = 0;
    let timed = protection_timed();
    #[cfg(test)]
    slow_open_in_test(block);
    let mut opened = false;
    // SAFETY: a block we made read-only; nobody guards it again or maps
    // other memory there before `OPENING` is cleared.
    unsafe {
        if VirtualProtect((block * BLOCK) as *const _, BLOCK, PAGE_READWRITE, &mut old) != 0 {
            if !crate::lazy::guardable(block * BLOCK, old) {
                VirtualProtect((block * BLOCK) as *const _, BLOCK, old, &mut old);
            } else {
                opened = true;
            }
        } else if small_map_open() {
            opened = open_small_map(block);
        }
        crate::lazy::keep_ahead(block * BLOCK, BLOCK);
    }
    protection_changed(timed, false);
    crate::wtaudit::protected(block, 1, false);
    PROTECTED.clear(block);
    OPENING.clear(block);
    OPENING_N.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    SPLIT_STATS[SPLIT_OPENS].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    opened
}

// --- Opening for writing with no take of the guards' lock ----------------
//
// `open_unlocked` (`VICTORY_OPEN_UNLOCKED`, live, default
// 0: as before). After trustno1-coder/VIctory-NVIDIA #3604 (mstrmoos): the
// title's copies that open a guarded block before writing it
// ([`opened_for_writing`]) waited 346 ms for the guards' lock over three
// frames, for protection changes of 0.2 ms.
//
// The console's contract: a store of the title's to memory the GPU reads never traps and never
// waits for another thread; the GPU is owed it from the next point the
// title orders it by (a submission, or a GPU wait on a value it wrote). So
// an opening outside the lock must keep two things: the write is never
// lost (every asking that begins after the write lands tells the block as
// written, through this view and every other view of its pages), and no
// asking takes the block for clean and leaves it writable.
//
// How (the argument, step by step):
// 1. Only a block in [`SOLE`] is opened so: guarded by our hand, read-only,
//    its notes settled, no other view of its pages known, not being armed.
//    The bit is set under the lock and taken by one thread alone: an
//    opener's take, or a clear under the lock by whatever changes one of
//    those facts ([`unsole`]).
// 2. The opener claims the block's [`OPENING`] bit (one owner, the faults'
//    openings under the lock claim it too) before it takes [`SOLE`]. Under
//    the lock, [`unsole`] clears [`SOLE`] before it looks at [`OPENING`] and
//    [`UNSETTLED`] ([`busy`]). All four are sequentially consistent: either
//    the lock's clear came first and the opener's take fails (it lets go of
//    its claim and goes the locked way), or the opener's claim came first
//    and the lock sees the block busy.
// 3. Before the protection changes, the block is told as written where no
//    lock is needed: [`UNSETTLED`] is set and queued ([`SETTLE`]), [`BESIDE`]
//    is set and [`PUBLISHED`] cleared after it (as [`put_beside`] tells a
//    write: an asking that is publishing the block finds the one or the
//    other). Then the protection changes ([`open_alone_finish`]), and
//    [`PROTECTED`] and [`OPENING`] are cleared.
// 4. The next take of the lock, whoever's, settles the notes first
//    ([`settle_unlocked`] in `Held::new`): `protected` and `clean` go, the
//    block rests as after a fault. Only a holder that took the lock before
//    the opener's step 3 sees the old notes: whatever it reads of the block
//    meanwhile is a read that came before the write; whatever it tells clean
//    is settled by the next take before anyone asks again; whatever it
//    publishes after the step is cleared by the [`BESIDE`] rule. What it
//    may not do is take the block for read-only for another view's sake:
//    [`cover`] and [`protect_alias`] ask [`unsole`] first.
// 5. A busy block is not guarded again ([`guard`], [`protect_alias`]): no
//    arming comes between the opener's notes and its protection change, and
//    the settling never lands on a block guarded anew (whose notes it would
//    take away while it is read-only).
// 6. A change of what is mapped there, or a free, waits for openings of its
//    range after it has cleared their [`SOLE`] bits ([`title_memory_changed`],
//    [`title_memory_freed`]); kernel writes open under the lock and wait
//    after, as before. So no protection change lands on other memory.
// Aliased blocks, blocks being armed, and a full queue keep the locked path.

/// The blocks [`open_unlocked`] may open: see the argument above. Set under
/// the guards' lock with the switch on ([`note_sole`]); taken by an opener;
/// cleared under the lock wherever a block stops being guarded alone.
static SOLE: Bits = Bits::new();

/// Whether a bit of [`SOLE`] was ever set (until then the clears over the
/// ranges of a change of mapping are skipped).
static SOLE_EVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The blocks opened outside the lock whose notes no take of the lock has
/// settled yet ([`settle_unlocked`]). Set before the protection change,
/// cleared when settled, only then.
static UNSETTLED: Bits = Bits::new();

/// The openings outside the lock to settle: the block + 1; 0 a free slot;
/// [`RESERVED`] one an opener is filling.
static SETTLE: [std::sync::atomic::AtomicUsize; 256] = [const { std::sync::atomic::AtomicUsize::new(0) }; 256];
const RESERVED: usize = usize::MAX;
/// Slots of [`SETTLE`] filled (or about to be): none, no look at them.
static SETTLE_N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Where the next opener begins to look for a free slot.
static SETTLE_NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Of [`opened_for_writing`] since the last frame line: blocks opened with
/// no take of the lock; blocks found open or being opened (no take either);
/// takes of the lock (the old path, the switch off or declined); of those,
/// declined by [`open_unlocked`] (aliased, being armed, not settled, the
/// queue full).
static OPENS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

#[cfg(test)]
static OPEN_UNLOCKED_TEST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
thread_local! {
    /// Tests: [`open_unlocked_on`] for this thread, whatever the others say.
    static OPEN_UNLOCKED_HERE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// Tests: the views' race (`writes_to_views_are_not_lost`) runs with
    /// the switch on, and its writers open blocks for writing at times.
    static OPEN_FIRST_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `open_unlocked` (`crate::perf::OPEN_UNLOCKED`): read at each opening for
/// writing and wherever a block is noted guarded alone.
fn open_unlocked_on() -> bool {
    #[cfg(test)]
    {
        if let Some(on) = OPEN_UNLOCKED_HERE.get() {
            return on;
        }
        if OPEN_UNLOCKED_TEST.load(std::sync::atomic::Ordering::SeqCst) != 0 {
            return true;
        }
    }
    crate::perf::OPEN_UNLOCKED.on()
}

/// Whether `block` is being opened outside the lock, or was and is not
/// settled: not to be guarded again yet.
fn busy(block: usize) -> bool {
    opening(block) || UNSETTLED.any(block, block + 1)
}

/// Under the guards' lock: `block` is no longer to be opened outside it;
/// whether such an opening has it already ([`busy`]). (In this order: see
/// the argument above, step 2.)
fn unsole(block: usize) -> bool {
    SOLE.clear(block);
    busy(block)
}

/// Under the guards' lock, with the switch on: the blocks of `[from, to)`
/// that are guarded alone (read-only by our hand, no other view of their
/// pages known, not being armed, not busy) may be opened outside it.
fn note_sole(g: &Guards, from: usize, to: usize) {
    if !open_unlocked_on() {
        return;
    }
    for block in g.protected.range(from..to) {
        if !g.aliased.contains(block) && !g.arming.contains(block) && !busy(block) {
            SOLE.set(block);
            SOLE_EVER.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// Under the guards' lock, before what is mapped at `[first, last)`
/// changes: none of its blocks is opened outside the lock from now on (the
/// caller still waits for those under way, [`opening_any`]).
fn shut_unlocked(g: &Guards, first: usize, last: usize) {
    if SOLE_EVER.load(std::sync::atomic::Ordering::Relaxed) {
        for block in g.protected.range(first..last) {
            SOLE.clear(block);
        }
    }
}

/// A free slot of [`SETTLE`], reserved.
fn settle_reserve() -> Option<&'static std::sync::atomic::AtomicUsize> {
    use std::sync::atomic::Ordering::{Relaxed, SeqCst};
    let from = SETTLE_NEXT.fetch_add(1, Relaxed);
    (0..SETTLE.len()).map(|i| &SETTLE[(from + i) % SETTLE.len()]).find(|slot| {
        slot.load(Relaxed) == 0 && slot.compare_exchange(0, RESERVED, SeqCst, Relaxed).is_ok()
    })
}

/// Under the guards' lock, at every take ([`Held::new`]): the notes of the
/// blocks opened outside it, as [`open_alone_note`] makes them.
fn settle_unlocked(g: &mut Guards) {
    use std::sync::atomic::Ordering::SeqCst;
    for slot in &SETTLE {
        let v = slot.load(SeqCst);
        if v == 0 || v == RESERVED || slot.compare_exchange(v, 0, SeqCst, SeqCst).is_err() {
            continue;
        }
        SETTLE_N.fetch_sub(1, SeqCst);
        let block = v - 1;
        if UNSETTLED.take(block) {
            g.protected.remove(block);
            g.clean.remove(block);
            PUBLISHED.clear(block);
            g.opened(block);
        }
    }
}

/// What [`open_unlocked`] did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Unlocked {
    /// Opened, with no take of the lock.
    Opened,
    /// Not guarded: nothing to open.
    Open,
    /// Another thread is opening it.
    Another,
    /// Not guarded alone (or the queue is full): for the locked path.
    Declined,
}

/// Opens `block` for a write of the title's with no take of the guards'
/// lock, if it is guarded alone ([`SOLE`]); the steps of the argument above.
#[track_caller]
fn open_unlocked(block: usize) -> Unlocked {
    use std::sync::atomic::Ordering::SeqCst;
    if !PROTECTED.any(block, block + 1) {
        return Unlocked::Open;
    }
    if !SOLE.any(block, block + 1) {
        return Unlocked::Declined;
    }
    let Some(slot) = settle_reserve() else {
        return Unlocked::Declined;
    };
    OPENING_N.fetch_add(1, SeqCst);
    if !OPENING.claim(block) {
        OPENING_N.fetch_sub(1, SeqCst);
        slot.store(0, SeqCst);
        return Unlocked::Another;
    }
    if !SOLE.take(block) {
        // Not alone any more (or another opener's): the claim let go.
        OPENING.clear(block);
        OPENING_N.fetch_sub(1, SeqCst);
        slot.store(0, SeqCst);
        return Unlocked::Declined;
    }
    UNSETTLED.set(block);
    SETTLE_N.fetch_add(1, SeqCst);
    slot.store(block + 1, SeqCst);
    BESIDE.set(block);
    PUBLISHED.clear(block);
    // For the freeze holder, as a fault's opening at `map_decouple=3`.
    let opener = if map_decouple() >= 3 {
        crate::holders::holding(crate::holders::Lock::Opening, true, std::panic::Location::caller())
    } else {
        crate::holders::Token::none()
    };
    let opened = open_alone_finish(block);
    drop(opener);
    if !opened {
        // The protection change did not take: not opened, and not settled as
        // if it had (a settle would take the block out of the guards' notes
        // and leave it read-only, `PROTECTED` clear; foxhound #457). The
        // block stays noted; the locked path retries the change.
        if slot.compare_exchange(block + 1, 0, SeqCst, SeqCst).is_ok() {
            SETTLE_N.fetch_sub(1, SeqCst);
            UNSETTLED.take(block);
        }
        return Unlocked::Declined;
    }
    Unlocked::Opened
}

/// For the frame line: the guards' lock per frame, all threads.
pub(crate) fn guard_lock_line(frames: f64) -> String {
    let [waits, wait_ns, opens, opening_waits, opening_ns] =
        [0, 1, 2, 3, 4].map(|i| SPLIT_STATS[i].swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames.max(1.0));
    let opens_now = [0, 1, 2, 3].map(|i| OPENS[i].swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames.max(1.0));
    let aliased_now = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| ALIAS_STATS[i].swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames.max(1.0));
    let port_now: [f64; 10] = std::array::from_fn(|i| PORT_STATS[i].swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames.max(1.0));
    format!(
        "guards' lock per frame, all threads: {waits:.0} takes waited {:.2} ms; guard_lock_split={}: {opens:.0} protection changes outside the lock, {opening_waits:.1} waits for such an opening {:.3} ms; {}; {}; {}",
        wait_ns / 1e6,
        u8::from(guard_lock_split()),
        opening_ns / 1e6,
        open_unlocked_part(open_unlocked_on(), opens_now),
        alias_protect_part(alias_protect_text(), aliased_now),
        port_guard_part(port_text(), port_now),
    )
}

// --- Aliased blocks: protection changes outside the guards' lock -----------
//
// `alias_protect_unlocked` (`VICTORY_ALIAS_PROTECT_UNLOCKED`,
// live, default 0: as before). After trustno1-coder/VIctory-NVIDIA #3760
// (ScymicX): the protection changes of blocks whose page other views show
// too (primary and other views) were all made under the guards' lock. Batch 8
// (heavy spot): 482 takes of the lock waited 27.2 ms a frame, and 5,040 of
// the 5,081 faults a frame that still opened under the lock were of such
// blocks (the split, `open_alone`, leaves them under it).
//
// The console's contract (mapping physical pages): one physical page may show at several addresses, with the same caching; a
// store through one is there, at once, through every other; mapping over
// mapped pages replaces them. So what an asking tells must be true of every
// view at once, and a protection change must never land on what the runtime
// maps at the address after it unmapped or freed the view.
//
// What is kept, step by step:
// 1. A fault (with the split on) on an aliased block notes, under the lock,
//    what [`open`] notes for it: the block and, if [`open_one_view`] is off,
//    every other guarded view of its page are no longer guarded nor clean,
//    nor known by their bits; with it on, the other views stay read-only and
//    are no longer clean. All before any view is writable. Each block whose
//    protection changes has its [`OPENING`] bit claimed under the lock (all
//    or none: one already claimed, or a view being armed, and the locked
//    path runs), and the changes are made after letting go
//    ([`open_aliased_note`], [`open_alone_finish`]). While the bit is set
//    nobody guards the block again ([`busy`]), [`protect_alias`] does not
//    take it for read-only, a fault on it waits, and so do the kernel's
//    writes and a change of mapping or a free of its range
//    ([`title_memory_changed`], [`title_memory_freed`]): no protection lands
//    on other memory.
// 2. An asking (with [`guard_outside`]) arms a run with other views as it
//    arms one without ([`Arming`]): the run is noted read-only and clean and
//    in `arming` under the lock; so is each other view it makes read-only
//    ([`alias_note`]), which is not clean. Who takes a block for read-only
//    for the sake of another (its cover) and finds it armed by another
//    asking does not count it ([`protect_alias`]); the asking's own armed
//    blocks are counted, and noted as what that block's cleanness rests on
//    (`Arming::rests_on`). Every change is made after letting go. Then,
//    under the lock: a change that failed takes the block out (not guarded,
//    not clean) and every block that rested on it is clean no longer, before
//    the asking returns and before anything is published of it; a block
//    opened meanwhile is made writable again.
// 3. Until then a write through any view lands with no fault and is in the
//    asking's own copy, which reads after the changes (the views are the
//    same bytes); other askings of the blocks wait ([`settled`]); the kernel's
//    writes wait; a change of mapping or a free of a range with an armed
//    block waits for the arming while one with other views is under way
//    (`ALIAS_ARMINGS`), so no protection lands on other memory there either.

/// Of `alias_protect_unlocked` ([`alias_sides`]) since the last line: aliased blocks a write
/// fault opened outside the lock; aliased blocks a fault opened under it
/// (the switch off, the split off, or fallen back: a view being armed or
/// being opened by another); blocks of runs with other views an asking
/// armed outside the lock; other views it made read-only outside the lock;
/// blocks of runs with other views made read-only under the lock.
/// And nanoseconds: of those faults' notes under the lock (the views looked
/// up, `open_aliased_note`), of their protection changes outside it, of the
/// other views' changes of the askings.
static ALIAS_STATS: [std::sync::atomic::AtomicU64; 8] = [const { std::sync::atomic::AtomicU64::new(0) }; 8];
const ALIAS_FAULTS_OUT: usize = 0;
const ALIAS_FAULTS_UNDER: usize = 1;
const ALIAS_RUNS_OUT: usize = 2;
const ALIAS_VIEWS_OUT: usize = 3;
const ALIAS_RUNS_UNDER: usize = 4;
const ALIAS_NOTES_NS: usize = 5;
const ALIAS_CHANGES_NS: usize = 6;
const ALIAS_VIEWS_NS: usize = 7;

/// Askings with an arming of a run with other views under way ([`Arming`]):
/// while there are any, a change of mapping and a free wait for the armings
/// of their range, and [`protect_alias`] does not count an armed block.
/// Always 0 with the switch off.
static ALIAS_ARMINGS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
thread_local! {
    /// Tests: `alias_protect_unlocked` ([`alias_sides`]) for this thread, whatever the switch says.
    static ALIAS_HERE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// `alias_protect_unlocked` (`crate::perf::ALIAS_PROTECT_UNLOCKED`), read once
/// a fault and once an asking: whether a fault's side (opening) and an
/// asking's side (arming) change the protection of aliased blocks outside
/// the lock (`1`: both; `fault`, `guard`: that side alone).
fn alias_sides() -> (bool, bool) {
    #[cfg(test)]
    if let Some(on) = ALIAS_HERE.get() {
        return (on, on);
    }
    match crate::perf::ALIAS_PROTECT_UNLOCKED.now_text() {
        "1" => (true, true),
        "fault" => (true, false),
        "guard" => (false, true),
        _ => (false, false),
    }
}

/// For the frame line: the switch's choice now.
fn alias_protect_text() -> &'static str {
    #[cfg(test)]
    if let Some(on) = ALIAS_HERE.get() {
        return if on { "1" } else { "0" };
    }
    crate::perf::ALIAS_PROTECT_UNLOCKED.now_text()
}

/// [`guard_lock_line`]'s part of [`ALIAS_STATS`], per frame.
fn alias_protect_part(
    on: &str,
    [faults_out, faults_under, runs_out, views_out, runs_under, notes_ns, changes_ns, views_ns]: [f64; 8],
) -> String {
    format!(
        "alias_protect_unlocked={on}: aliased faults {faults_out:.1} protected unlocked (notes {:.3} ms under the lock, changes {:.3} ms outside), {faults_under:.1} under the lock (fell back or off); aliased guards {runs_out:.1} blocks armed outside the lock ({views_out:.1} other views, {:.3} ms), {runs_under:.1} under it",
        notes_ns / 1e6,
        changes_ns / 1e6,
        views_ns / 1e6,
    )
}

/// Whether `block` is being made read-only by an asking outside the lock
/// with other views under way: not to be counted on as read-only by another.
fn armed_with_aliases(g: &Guards, block: usize) -> bool {
    ALIAS_ARMINGS.load(std::sync::atomic::Ordering::SeqCst) != 0 && g.arming.contains(block)
}

/// Under the guards' lock, with the switch on: a fault on aliased `block`
/// noted as [`open`] notes it (all views before any is writable), each block
/// whose protection is to change claimed in [`OPENING`]; those blocks, to be
/// opened by [`open_alone_finish`] with the lock let go. `None` (nothing
/// changed) where the locked path must run: not guarded, being armed, a view
/// being armed or opened by another.
fn open_aliased_note(g: &mut Guards, block: usize) -> Option<Vec<usize>> {
    use std::sync::atomic::Ordering::SeqCst;
    let _timed = under(OPEN);
    if !g.protected.contains(block) || !g.aliased.contains(block) || g.arming.contains(block) {
        return None;
    }
    let one = open_one_view();
    let others: Vec<usize> = crate::inplace::pages_of(block * BLOCK).into_iter().map(|other| other / BLOCK).collect();
    let mut opened = vec![block];
    if !one {
        opened.extend(others.iter().copied().filter(|&other| other != block && g.protected.contains(other)));
        opened.sort_unstable();
        opened.dedup();
    }
    if opened.iter().any(|&b| g.arming.contains(b)) {
        return None;
    }
    // Claimed all, or none (as `open_alone_note`, each).
    OPENING_N.fetch_add(opened.len(), SeqCst);
    for (i, &b) in opened.iter().enumerate() {
        SOLE.clear(b);
        if !OPENING.claim(b) {
            for &mine in &opened[..i] {
                OPENING.clear(mine);
            }
            OPENING_N.fetch_sub(opened.len(), SeqCst);
            return None;
        }
    }
    // [`open`]'s notes of the other views.
    g.aliased.remove(block);
    for &other in &others {
        if one {
            g.clean.remove(other);
            PUBLISHED.clear(other);
            continue;
        }
        g.aliased.remove(other);
    }
    #[cfg(feature = "diagnostics")]
    ALIASES[1].fetch_add((opened.len() - 1) as u64, std::sync::atomic::Ordering::Relaxed);
    // [`unguard`]'s, of every block opened (none is being armed).
    for &b in &opened {
        g.protected.remove(b);
        g.clean.remove(b);
        PUBLISHED.clear(b);
    }
    Some(opened)
}

/// Under the guards' lock, in an asking with the switch on: [`cover`] of
/// `[from, to)` whose protection changes of other views wait for
/// `arming` ([`alias_note`]). Whether all are covered.
fn cover_armed(g: &mut Guards, from: usize, to: usize, arming: &mut Arming) -> bool {
    let _timed = under(COVER);
    // (Counted before any view is armed: a mapping change or a free of a
    // view's range waits for it, and nobody else counts on it.)
    arming.with_aliases();
    let mut all = true;
    for (page, others) in elsewhere(from * BLOCK, (to - from) * BLOCK) {
        let block = page / BLOCK;
        if !g.protected.contains(block) {
            continue; // not there, or not ours to guard
        }
        #[cfg(feature = "diagnostics")]
        ALIASES[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let opened_outside = unsole(block);
        g.aliased.insert(block);
        let mut covered = !opened_outside;
        for other in others {
            covered &= alias_note(g, other / BLOCK, block, arming);
        }
        if !covered {
            all = false;
            g.clean.remove(block);
        }
    }
    all
}

/// [`protect_alias`] with the protection change left to `arming`: `block`
/// (another view of `rests`'s page) is noted read-only and armed, not clean;
/// `rests` rests on it. Whether it counts as read-only.
fn alias_note(g: &mut Guards, block: usize, rests: usize, arming: &mut Arming) -> bool {
    let _timed = under(ALIAS);
    g.aliased.insert(block);
    if g.arming.contains(block) {
        // Being made read-only outside the lock. By this asking and still
        // guarded: counted, and undone with it if its change fails. By
        // another (its failure would not be told here), or opened meanwhile
        // (that asking makes it writable again when it is done): not.
        if g.protected.contains(block) && arming.owns(block) && !unsole(block) {
            arming.rests_on.push((block, rests));
            return true;
        }
        return false;
    }
    if g.protected.contains(block) {
        // (Unless it is being opened outside the lock: as `protect_alias`.)
        return !unsole(block);
    }
    if g.left_alone(block) || g.rests(block, rest()) || busy(block) {
        return false;
    }
    // Ahead of the protection, as `protect_alias`.
    PROTECTED.set(block);
    ARMING.set(block);
    g.protected.insert(block);
    g.arming.insert(block);
    arming.views.push(block);
    arming.rests_on.push((block, rests));
    true
}

// --- What of renderer port 6 this tree lacked: `port_guard` --------------
//
// `port_guard` (`VICTORY_PORT_GUARD`, live, default 0: as
// before). After dyshay ca21195b (`VICTORY_PORT_GUARD`, trustno1-coder/
// VIctory-NVIDIA #2415), by hand. That port makes a refresh's protection
// changes with the guards' lock let go, each block it changes claimed by a
// bit. Here [`guard_outside`] and `alias_protect_unlocked` ([`Arming`]) do
// that already, runs and other views alike. What it has that this tree had
// not, two parts:
// - `skip`: an asking that meets a block another asking is arming tells it
//   as written and leaves it as it is (no cover, no note, no change), where
//   this tree's askings waited for that arming ([`settled`]). Askings of
//   overlapping ranges go one after another anyway ([`Asking`]), so what is
//   met is another view of an arming's pages: the aliased pool.
// - `free`: an arming that is done settles its notes (out of `arming`,
//   what failed, what was opened meanwhile) only if the guards' lock is
//   free; else they are left to the lock's next holder, who settles them
//   before it looks at anything ([`Held::new`]), where this tree's arming
//   waited for the lock.
//
// The console's contract: the GPU is owed every CPU store made before the
// submission that reads it, through any view of the page; the console has
// no fault and no wait in a store. Both parts are host bookkeeping (which
// thread waits, and who settles notes when), and must keep what
// `alias_protect_unlocked` kept:
// G1, no lost write: an asking that met another's armed block told it as
// written and the caller reads it after; a write after that read and before
// the arming's change is in the arming's own copy, which reads after the
// change, and every page an asking tells is noted in the journal with a
// later number than any noted before, so whichever of the two askings noted
// its pages first, the other's copy is the later one or is taken again. The
// met block is not noted clean, guarded or covered by the asking that met
// it: an armed view noted clean on the strength of a change not made yet
// would let a write through it be missed for good.
// G2, no window: the notes of an arming are settled under the lock before
// anything is published of them; a holder settles what was left before it
// looks ([`Held::new`]), and the asking's own publish takes the lock.
// G3, no protection change on other memory: with `free` (ever), a change of
// mapping or a free waits for every arming of its range, not only those
// with other views ([`armed_and_opened`]), so no arming's notes (nor a
// restore of a block opened meanwhile) are settled after the range went.

/// `port_guard` (`crate::perf::PORT_GUARD`), read once an asking (`skip`)
/// and once an arming (`free`): (skip, free).
fn port_parts() -> (bool, bool) {
    #[cfg(test)]
    if let Some(parts) = PORT_HERE.get() {
        return parts;
    }
    match crate::perf::PORT_GUARD.now_text() {
        "1" => (true, true),
        "skip" => (true, false),
        "free" => (false, true),
        _ => (false, false),
    }
}

/// For the frame line: the switch's choice now.
fn port_text() -> &'static str {
    #[cfg(test)]
    if let Some(parts) = PORT_HERE.get() {
        return match parts {
            (true, true) => "1",
            (true, false) => "skip",
            (false, true) => "free",
            (false, false) => "0",
        };
    }
    crate::perf::PORT_GUARD.now_text()
}

#[cfg(test)]
thread_local! {
    /// Tests: [`port_parts`] for this thread, whatever the switch says.
    static PORT_HERE: std::cell::Cell<Option<(bool, bool)>> = const { std::cell::Cell::new(None) };
}

/// Of `port_guard` since the last line: askings that went past another's
/// arming (`skip`), blocks of it they told as written and left; askings that
/// waited for another's arming, their nanoseconds (at 0 as well: the load
/// `skip` takes away); armings settled at once with the lock free (`free`),
/// left to the next holder, of those settled by a holder; armings settled
/// after a take of the lock that may wait (as before), the nanoseconds of
/// those takes; waits on [`ARMED`] that ran out (timed once `free` was on).
static PORT_STATS: [std::sync::atomic::AtomicU64; 10] = [const { std::sync::atomic::AtomicU64::new(0) }; 10];
const PS_PASSED: usize = 0;
const PS_LEFT: usize = 1;
const PS_WAITS: usize = 2;
const PS_WAIT_NS: usize = 3;
const PS_NOW: usize = 4;
const PS_QUEUED: usize = 5;
const PS_APPLIED: usize = 6;
const PS_TAKEN: usize = 7;
const PS_TAKEN_NS: usize = 8;
const PS_TIMED_OUT: usize = 9;

fn port_count(what: usize, n: u64) {
    PORT_STATS[what].fetch_add(n, std::sync::atomic::Ordering::Relaxed);
}

/// Armings done whose notes wait for the guards' lock's next holder
/// (`port_guard` `free`), and how many (none: one load a take).
static ARM_DONE: Mutex<Vec<ArmDone>> = Mutex::new(Vec::new());
static ARM_DONE_N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Whether `free` was ever in effect for an arming: from then on waits on
/// [`ARMED`] are timed (a holder that settles what was left tells them, but
/// one may begin to wait just after), and a change of mapping or a free
/// waits for every arming of its range ([`armed_and_opened`]).
static FREE_EVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// An arming with `free`: [`FREE_EVER`] on from here, and whether it was on
/// before. The first one (it was not) settles its notes as before, after a
/// take of the guards' lock that may wait: a waiter may have read
/// [`FREE_EVER`] off under the lock and not be waiting yet ([`Held::wait`],
/// untimed), and a telling before it waits would be lost on it until the
/// next arming. The lock is let go only by its wait, so whoever takes the
/// lock after tells it while it waits (a review's finding).
fn free_before() -> bool {
    let before = FREE_EVER.swap(true, std::sync::atomic::Ordering::SeqCst);
    #[cfg(test)]
    let before = before && !FREE_FIRST_HERE.get();
    before
}

#[cfg(test)]
thread_local! {
    /// Tests: this thread as before `free` was ever on, whatever
    /// [`FREE_EVER`] says (its waits on [`ARMED`] untimed, its arming the
    /// first with `free`).
    static FREE_FIRST_HERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Tests: called on this thread just before an untimed wait on
    /// [`ARMED`], the guards' lock still held.
    static BEFORE_UNTIMED_WAIT_HERE: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
}

/// The guards' lock if nobody holds it (nor waits for it as urgent:
/// [`UrgentGuards`] go first), as [`guards`] gives it; else `None`.
#[track_caller]
fn guards_if_free() -> Option<Held> {
    use std::sync::TryLockError;
    let site = std::panic::Location::caller();
    if URGENT_WAITERS.load(std::sync::atomic::Ordering::Relaxed) != 0 {
        return None;
    }
    let g = match GUARDS.try_lock() {
        Ok(g) => g,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => return None,
    };
    let since = lock_profile().then(|| (site, std::time::Instant::now(), 0, false));
    Some(Held::new(g, since).noted(site))
}

/// Under the guards' lock, at every take while there are any ([`Held::new`]):
/// the notes of the armings left to it ([`ARM_DONE`]), then [`ARMED`] told.
fn settle_armings_left(g: &mut Guards) {
    let left = {
        let mut left = ARM_DONE.lock().unwrap_or_else(|e| e.into_inner());
        ARM_DONE_N.store(0, std::sync::atomic::Ordering::SeqCst);
        std::mem::take(&mut *left)
    };
    if left.is_empty() {
        return;
    }
    port_count(PS_APPLIED, left.len() as u64);
    for done in left {
        settle_arming(g, done);
    }
    ARMED.notify_all();
}

/// [`guard`]'s look before it walks `[first, last)` (`walk`) or before its
/// first look: with `skip`, past another's arming there (counted once, not
/// waited for); else [`settled`], a wait counted.
fn asked_settled(g: Held, first: usize, last: usize, skip: bool, walk: bool) -> Held {
    if g.arming.range(first..last).next().is_none() {
        return g;
    }
    if skip {
        if walk {
            port_count(PS_PASSED, 1);
        }
        return g;
    }
    let began = std::time::Instant::now();
    let g = settled(g, first, last);
    port_count(PS_WAITS, 1);
    port_count(PS_WAIT_NS, began.elapsed().as_nanos() as u64);
    g
}

/// [`guard_lock_line`]'s part of [`PORT_STATS`], per frame.
fn port_guard_part(
    on: &str,
    [passed, left, waits, wait_ns, now, queued, applied, taken, taken_ns, timed_out]: [f64; 10],
) -> String {
    format!(
        "port_guard={on}: askings past another's arming {passed:.1} ({left:.1} blocks told as written and left), askings that waited for one {waits:.1} ({:.3} ms); armings settled at once {now:.1}, left to the next holder {queued:.1} ({applied:.1} settled by it, {timed_out:.1} timed waits ran out), settled after a take that may wait {taken:.1} (waited {:.3} ms)",
        wait_ns / 1e6,
        taken_ns / 1e6,
    )
}

/// [`guard_lock_line`]'s part of [`OPENS`], per frame.
fn open_unlocked_part(on: bool, [unlocked, found, locked, declined]: [f64; 4]) -> String {
    format!(
        "open_unlocked={}: opens for writing {:.1} taken unlocked ({unlocked:.1} opened, {found:.1} found open or opening), {locked:.1} under the lock ({declined:.1} fell back: aliased, being armed or not settled)",
        u8::from(on),
        unlocked + found
    )
}

/// Gives write access back to `blocks`, guarded ones.
fn unguard(g: &mut Guards, blocks: &[usize]) {
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, PAGE_READWRITE, VirtualProtect};
    #[cfg(feature = "diagnostics")]
    let started = std::time::Instant::now();
    // All of them before the first can be written: a write through one is a
    // write of the others' bytes.
    for &block in blocks {
        g.protected.remove(block);
        g.clean.remove(block);
        PUBLISHED.clear(block);
        // (Opened here: an opening outside the lock under way changes the
        // protection to the same, and is settled to the same notes.)
        SOLE.clear(block);
        // (Being made read-only outside the lock: writable again when that
        // is done, [`Arming`].)
        if g.arming.contains(block) {
            g.disturbed.insert(block);
        }
    }
    let timed = map_decouple() >= 3;
    for &block in blocks {
        let mut old = 0;
        let began = timed.then(std::time::Instant::now);
        #[cfg(test)]
        slow_open_in_test(block);
        // SAFETY: a block we made read-only.
        unsafe {
            if VirtualProtect((block * BLOCK) as *const _, BLOCK, PAGE_READWRITE, &mut old) != 0 {
                if !crate::lazy::guardable(block * BLOCK, old) {
                    // Not what we left there: the address is other memory's
                    // (code's, say), which keeps its protection.
                    VirtualProtect((block * BLOCK) as *const _, BLOCK, old, &mut old);
                }
            } else if small_map_open() {
                open_small_map(block);
            }
            crate::lazy::keep_ahead(block * BLOCK, BLOCK);
        }
        protection_changed(began, true);
        crate::wtaudit::protected(block, 1, false);
        PROTECTED.clear(block);
    }
    #[cfg(feature = "diagnostics")]
    if !blocks.is_empty() {
        tally(8, started.elapsed().as_nanos() as u64);
    }
}

/// Before our own write into title memory `[at, at + len)` through the
/// kernel (which does not fault into our handler): opens its guarded blocks.
/// The runtime calls it (as `kernel_will_write`) before the title's kernel
/// reads into its own memory.
pub fn writing(at: usize, len: usize) {
    let _urgent = urgent_guards();
    // The length is the title's (`fread`'s size times count, saturated).
    let last = at.saturating_add(len).div_ceil(BLOCK);
    if !light() || PROTECTED.any(at / BLOCK, last) {
        // Stripes first (`VICTORY_GUARD_SHARDED`): a protection change made
        // outside the lock is done before what is mapped there is looked at.
        let mut g = {
            let _vp = lock_vp_all();
            guards_timed()
        };
        let opened = open(&mut g, at, at.saturating_add(len));
        #[cfg(feature = "diagnostics")]
        {
            tally(6, opened as u64);
            crate::faultbook::note(crate::faultbook::What::Ours, at / BLOCK, last, opened as u64);
        }
        let _ = opened;
        // The kernel's write must not meet a block an asking is still making
        // read-only outside the lock ([`Arming`]): it would fail, not fault.
        drop(settled(g, at / BLOCK, last));
        // Nor one a fault is opening outside the lock ([`open_alone_note`]).
        wait_opening(at / BLOCK, last);
    }
    // A placed texture there (or at another view of its pages) changes with no descriptor written.
    written_unseen(at, len);
}

/// The runtime's [`writing`]: the kernel is about to write title memory
/// `[at, at + len)`. Pages a lazy copy holds ahead of it are landed first
/// (`crate::lazy`): the kernel's write would fail there, and a part of a
/// page written would be put under the copy's bytes later.
pub fn kernel_will_write(at: usize, len: usize) {
    crate::lazy::land_range(at, len, crate::lazy::Who::KernelWrite);
    writing(at, len);
}

/// The kernel writes title memory `[at, at + len)` until what this returns
/// is dropped ([`kernel_writing`]).
pub struct KernelWrite(usize, usize);

/// The runtime is about to have the kernel write title memory
/// `[at, at + len)` (a file read): its guarded blocks are opened, as by
/// [`writing`], and no refresh guards them again before what this returns is
/// dropped, at the end of that call. One that did would make the kernel's
/// write fail (the kernel does not fault into our handler): a read cut
/// short, which the title takes for what the file holds.
pub fn kernel_writing(at: usize, len: usize) -> KernelWrite {
    let _urgent = urgent_guards();
    crate::lazy::land_range(at, len, crate::lazy::Who::KernelFile);
    let (first, last) = (at / BLOCK, at.saturating_add(len).div_ceil(BLOCK));
    {
        let mut g = {
            let _vp = lock_vp_all();
            guards_timed()
        };
        open(&mut g, at, at.saturating_add(len));
        if len != 0 {
            // Nothing known of them stands while they are left alone.
            let absent: Vec<usize> = g.absent.range(first..last).collect();
            for block in absent {
                g.unabsent(block);
                if g.held.remove(block) {
                    PUBLISHED.clear(block);
                }
            }
            g.kernel.push((first, last));
        }
        // Not before no asking is making a block of it read-only outside
        // the lock ([`Arming`]): the kernel's write would fail on it. (Left
        // alone from here on: no asking takes it up again.)
        drop(settled(g, first, last));
        // Nor one a fault is opening outside the lock ([`open_alone_note`]).
        wait_opening(first, last);
    }
    written_unseen(at, len);
    KernelWrite(first, if len == 0 { first } else { last })
}

impl Drop for KernelWrite {
    fn drop(&mut self) {
        if self.0 == self.1 {
            return;
        }
        let _urgent = urgent_guards();
        let mut g = guards();
        if let Some(i) = g.kernel.iter().position(|&r| r == (self.0, self.1)) {
            g.kernel.swap_remove(i);
        }
    }
}

/// What `VICTORY_PAGE_WRITES` asks to be done with a write the guards do
/// not see once its bytes are there ([`title_memory_written`]), as bits:
/// 1, the guarded blocks under it are opened and count as written (host
/// copies of buffers and textures read through tables take them again);
/// 2, the placed textures picked by index that lie under it are due again;
/// 4, both also for reads to plain addresses when they have finished.
/// Unset or `guards`: bit 1 alone. `0`: nothing, counted only (the default
/// until run 199). `1`: bits 1 and 2. `slots`: bit 2 alone. `all`:
/// everything.
/// (Bit 1 by default: in every run 10,000 to 50,000 guarded blocks of host
/// copies lay under such writes and kept the bytes from before; runs 197
/// and 198 opened them, 9,766 and 10,796 blocks, with nothing worse for
/// it. Bit 2 makes texture slots due and is the one that flooded the
/// queue in an earlier form: still asked for by name.)
pub(crate) fn page_writes() -> u8 {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("VICTORY_PAGE_WRITES").as_deref().map(str::trim) {
        Ok("0") => 0,
        Ok("1") => 3,
        Ok("slots") => 2,
        Ok("all") => 7,
        _ => 1,
    })
}

/// Since the start: writes into physical pages through the runtime's own
/// views that landed at addresses the title has mapped (one for each run
/// of addresses); their bytes; guarded blocks that lay under them (host
/// copies that would otherwise keep the bytes from before); reads to
/// plain addresses that finished.
pub(crate) static WRITTEN: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// The bytes of a write the guards do not see are there: title memory
/// `[at, at + len)`. `pages`: DirectStorage wrote them into physical pages
/// through a view of the runtime's own, and this is an address where the
/// title has those pages mapped (no title address faulted, nothing was
/// mapped or unmapped; the shortcut this file's header names). Otherwise a
/// read to a plain address has finished, of which [`writing`] was told
/// before it began.
///
/// Upstream's c75fdba does the same for its trackers (its `Writing` marks
/// the pages once more when dropped; page destinations are reported at
/// each address showing them). Here it is counted always and acted on as
/// [`page_writes`] says. Called without the runtime's page-table lock;
/// takes the guards' lock, then, alone, the lock of the ranges kept for
/// the texture pass.
pub fn title_memory_written(at: usize, len: usize, pages: bool) {
    use std::sync::atomic::Ordering::Relaxed;
    if len == 0 {
        return;
    }
    let mode = page_writes();
    let end = at.saturating_add(len);
    if pages {
        WRITTEN[0].fetch_add(1, Relaxed);
        WRITTEN[1].fetch_add(len as u64, Relaxed);
    } else {
        WRITTEN[3].fetch_add(1, Relaxed);
        if mode & 4 == 0 {
            return;
        }
    }
    let (first, last) = (at / BLOCK, end.div_ceil(BLOCK));
    // `VICTORY_LOCK_TRIM`: with neither `PROTECTED` nor `ARMING` set in the
    // range there is no guarded block to count and none to open, so the look
    // under the lock would find nothing. (A block an asking is arming is in
    // `ARMING` before its protection changes, so it is never skipped.)
    if !lock_trim() || PROTECTED.any(first, last) || ARMING.any(first, last) {
        let mut g = {
            let _vp = lock_vp_all();
            guards()
        };
        let guarded = g.protected.range(first..last).count() as u64;
        if pages {
            WRITTEN[2].fetch_add(guarded, Relaxed);
        }
        if mode & 1 != 0 && guarded != 0 {
            open(&mut g, at, end);
        }
    }
    // A placed texture there changed with no descriptor written.
    crate::descriptor::host::page_written(at, len);
}

/// The runtime mapped a view of the physical bytes `[offset, offset + len)`
/// of `section` (`crate::inplace::title_memory_view`): the view is
/// writable, so the same bytes guarded at another view must be checked
/// again - and are, the pages noted written, which also has the next check
/// guard the new view ([`cover`]).
pub(crate) fn views_mapped(section: usize, offset: u64, len: usize) {
    if !view_guard() {
        return;
    }
    let ranges = crate::inplace::views_of_section(section, offset, len);
    // (A block is noted in `PROTECTED` ahead of the look at its page's views
    // that did not find this one yet.)
    if !ranges.iter().any(|&(at, n)| PROTECTED.any(at / BLOCK, (at + n).div_ceil(BLOCK))) {
        return;
    }
    // All of them, once one is guarded: another may have been made clean
    // since that look, relying on those that are opened here. And all
    // together: none may be writable while another is clean (who asks about
    // that one by its bits takes no lock).
    let mut g = {
        let _vp = lock_vp_all();
        guards()
    };
    let blocks: Vec<usize> =
        ranges.iter().flat_map(|&(at, n)| g.protected.range(at / BLOCK..(at + n).div_ceil(BLOCK)).collect::<Vec<_>>()).collect();
    #[cfg(feature = "diagnostics")]
    ALIASES[2].fetch_add(blocks.len() as u64, std::sync::atomic::Ordering::Relaxed);
    unguard(&mut g, &blocks);
}

/// The runtime is about to unmap a view of which it maps a part again at
/// once ([`title_memory_unmapping`] of all of it comes next): the title's
/// threads may write through that part before we are told of it
/// ([`views_mapped`]). What is guarded of its pages at other views is opened,
/// and not guarded again before the change is done ([`Remapping`]).
pub fn title_memory_splitting(at: usize, len: usize) {
    let others: Vec<usize> = elsewhere(at, len).into_iter().flat_map(|(_, others)| others).collect();
    if others.is_empty() {
        return;
    }
    let mut g = {
        let _vp = lock_vp_all();
        guards()
    };
    // (The view itself too: the part that stays is read-only until then. And
    // all of them told as written before the first is writable.)
    for &other in &others {
        g.clean.remove(other / BLOCK);
        PUBLISHED.clear(other / BLOCK);
    }
    open(&mut g, at, at.saturating_add(len));
    for other in others {
        open(&mut g, other, other + BLOCK);
        if CHANGING.get().0 {
            CHANGING.set((true, true));
            g.changing.push((other / BLOCK, other / BLOCK + 1));
        }
    }
}

/// Held shared by a read of title memory in place, and alone by the runtime
/// while it changes what title memory shows.
///
/// The runtime does not change a mapping in one step. To unmap one page of
/// a view it unmaps the whole view and maps what stays again
/// (`xmem.rs` `unmap`), and a view it maps is a reservation until the next
/// call commits it (`map`, then `commit`). For that moment pages the title
/// never gave up are "reserved, never committed", and a thread reading
/// them in place takes an access violation: run 71 in `Layout::detile`,
/// run 74 in the hash before it, both under `Staging::refresh_now`, which
/// had asked whether the texture was all mapped and been told yes. Asking
/// cannot help; not changing the mapping while such a read is under way
/// does.
static MAPPING: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// What the runtime holds while it changes what title memory shows
/// ([`title_memory_remapping`]).
#[allow(dead_code)]
pub struct Remapping {
    legacy: Option<std::sync::RwLockWriteGuard<'static, ()>>,
    stripes: Vec<mapping::Permit>,
    /// `VICTORY_FREEZE_HOLDER=1`: this thread noted as the holder.
    holder: crate::holders::Token,
}
mod mapping;

/// `VICTORY_GUARD_SUBMIT_WAIT`: the guards' lock waits split by who waited.
pub(crate) mod submitwait;
pub use mapping::{MappingRanges, mapping_stripes};
pub(crate) use mapping::take_waits as take_mapping_waits;

impl Drop for Remapping {
    fn drop(&mut self) {
        // The change is done: what is there now may be guarded.
        if CHANGING.replace((false, false)).1 {
            guards().changing.clear();
        }
        CHANGES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// How often the runtime began or ended a change of what title memory
/// shows: odd while one is under way.
static CHANGES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

thread_local! {
    /// This thread holds [`Remapping`]; and put blocks in
    /// [`Guards::changing`].
    static CHANGING: std::cell::Cell<(bool, bool)> = const { std::cell::Cell::new((false, false)) };
}

/// For [`again_after_change`]: to be asked before what may fail.
pub(crate) fn changes() -> u64 {
    CHANGES.load(std::sync::atomic::Ordering::SeqCst)
}

/// `f` failed to read or write title memory, at some time since [`changes`]
/// said `since`. If the runtime changed a mapping in that time, the pages
/// may have been away for that moment only ([`MAPPING`]): again, when the
/// change is done. Whether `f` did it.
pub(crate) fn again_after_change(since: u64, mut f: impl FnMut() -> bool) -> bool {
    let mut since = since;
    for _ in 0..4 {
        let now = change_done();
        if now == since {
            return false;
        }
        since = now;
        if f() {
            return true;
        }
    }
    false
}

/// Returns when the change of a mapping that is under way, if one is, is
/// over (or has been going on for 2 ms): pages it took away for its moment
/// are back. Another may have begun.
pub(crate) fn change_over() {
    let now = changes();
    if now.is_multiple_of(2) {
        return;
    }
    let started = std::time::Instant::now();
    while changes() == now && started.elapsed().as_millis() < 2 {
        for _ in 0..50 {
            std::hint::spin_loop();
        }
    }
}

/// [`changes`], when no change is under way (or one has been for a second).
fn change_done() -> u64 {
    let mut tries = 0;
    let mut started = None;
    loop {
        let now = changes();
        if now.is_multiple_of(2) {
            return now;
        }
        tries += 1;
        if tries < 100 {
            std::hint::spin_loop();
            continue;
        }
        if started.get_or_insert_with(std::time::Instant::now).elapsed().as_secs() >= 1 {
            return now;
        }
        // SAFETY: gives the processor to another thread.
        unsafe { windows_sys::Win32::System::Threading::Sleep(u32::from(tries > 200)) };
    }
}

/// Faults of title threads that met a change of mapping and went on after
/// it ([`came_back`]).
static MET: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A title thread's access to `at` (`write`: a write) faulted. Whether it
/// can be made now: if a change of mapping is under way, after it.
///
/// The console changes one page's mapping and no other's. Here the rest of
/// a view is unmapped and mapped again ([`MAPPING`]), and a title thread that
/// uses a page of it just then, which the title never gave up, faulted
/// ("reserved, never committed", or read-only for the moment between our
/// forgetting a guarded block and its unmapping). It waits here instead.
/// Memory that is not there with no change under way is not waited for.
fn came_back(at: usize, write: bool) -> bool {
    let there = || {
        if !write {
            return readable_view(at);
        }
        // (A refresh may have guarded the page that came back.)
        // GUARD_SHARDED: take every stripe before GUARDS, held across the open.
        let _vp = lock_vp_all();
        open(&mut guards(), at, at + 1) != 0 || writable(at)
    };
    let before = changes();
    if there() || again_after_change(before, there) {
        MET.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return true;
    }
    false
}

/// Whether `at` is in a committed page of a view that can be read.
fn readable_view(at: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_MAPPED, MEMORY_BASIC_INFORMATION, PAGE_READONLY, PAGE_READWRITE, VirtualQuery,
    };
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
    n != 0
        && info.State == MEM_COMMIT
        && info.Type == MEM_MAPPED
        && matches!(info.Protect, PAGE_READONLY | PAGE_READWRITE)
}

/// Title memory that could not be written with what was to go there (what a
/// shader wrote, a title's copy): counted, and said at the 1st, 2nd, 4th, 8th
/// and so on. A page the title unmapped loses nothing by it; a page that is
/// there does.
pub(crate) fn lost(what: &'static str, at: usize, len: usize) {
    static LOST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = LOST.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        let there = writable(at);
        tracing::warn!(n, what, at = format_args!("{at:#x}"), len, there, "title memory not written");
    }
}


thread_local! {
    /// Tests: this thread's `map_first`, in place of the live switch.
    static MAP_FIRST_HERE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Stream fix 1 (`crate::perf::MAP_FIRST`, live, default off: all as
/// before): the title's mapping calls do not queue behind texture
/// refreshes. A change of mapping counts itself as waiting while it waits
/// for the mapping lock ([`remap_waiting`]); a refresh group lets go of its
/// take between textures while one waits, and a refresh whose bytes changed
/// copies them out and lets go before it detiles (`crate::texture`). The
/// runtime's mapping calls leave pages that already show the page asked for
/// in place, and a batch of page changes unmaps what it cuts out of one
/// larger view with one unmap (`victory_hle` `xmem`).
///
/// The console contract (its page-mapping call): a map call
/// over mapped pages replaces them, and a page may be shown at several
/// addresses; it is a page-table edit, and nothing of the title's waits for
/// it. Readers of ours are not in the console's contract at all.
pub fn map_first() -> bool {
    if let Some(on) = MAP_FIRST_HERE.get() {
        return on;
    }
    crate::perf::MAP_FIRST.now_text() == "1"
}

/// Tests (of this crate and of the runtime's): this thread's [`map_first`],
/// or `None` for the live switch's.
#[doc(hidden)]
pub fn map_first_here(on: Option<bool>) {
    MAP_FIRST_HERE.set(on);
}

/// Changes of mapping waiting for the mapping lock now, counted with
/// [`map_first`] on ([`ChangeWaiting`]).
static REMAP_WAITING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Whether a change of mapping waits for the mapping lock now (counted only
/// with [`map_first`] on at the changing thread).
pub(crate) fn remap_waiting() -> bool {
    REMAP_WAITING.load(std::sync::atomic::Ordering::Relaxed) != 0
}

/// A change of mapping waiting for the mapping lock, while it lives, with
/// [`map_first`] on; told to the stream trace's counters when dropped.
struct ChangeWaiting(Option<std::time::Instant>);

impl ChangeWaiting {
    fn begin() -> ChangeWaiting {
        if !map_first() {
            return ChangeWaiting(None);
        }
        REMAP_WAITING.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        ChangeWaiting(Some(std::time::Instant::now()))
    }
}

impl Drop for ChangeWaiting {
    fn drop(&mut self) {
        use crate::stream_trace::fix;
        if let Some(asked) = self.0 {
            REMAP_WAITING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            let us = asked.elapsed().as_micros() as u64;
            if us >= 50 {
                fix::add(fix::CHANGE_WAITS, 1);
                fix::most(fix::CHANGE_WAIT_MOST_US, us);
            }
        }
    }
}

/// The runtime is about to map, unmap or move physical pages of title
/// memory: until what it returns is dropped, no read of title memory in
/// place is under way and none begins ([`title_memory_reading`]). Taken
/// around the whole change, the unmapping and the mapping again.
#[track_caller]
pub fn title_memory_remapping() -> Remapping {
    let site = std::panic::Location::caller();
    prepare_remapping();
    let waiting = crate::holders::waiting(crate::holders::Lock::Mapping, true, site);
    let change = ChangeWaiting::begin();
    let (legacy, stripes) = if mapping_stripes() == 1 {
        let started = std::time::Instant::now();
        let guard = MAPPING.write().unwrap_or_else(|e| e.into_inner());
        mapping::waited(started);
        (Some(guard), Vec::new())
    } else {
        (None, mapping::take(MappingRanges::all(), true, false).unwrap())
    };
    drop(change);
    drop(waiting);
    begin_remapping(legacy, stripes, crate::holders::holding(crate::holders::Lock::Mapping, true, site))
}

/// [`title_memory_remapping`] for a change that touches only `needed`'s
/// address ranges: with `VICTORY_MAPPING_STRIPES` above one, only the stripes
/// they cover are taken, so reads elsewhere go on. One stripe: the global lock
/// (`needed` is not called). The caller holds the view table, so the ranges
/// cannot change while the stripes are taken.
#[track_caller]
pub fn title_memory_remapping_in(needed: impl FnOnce() -> MappingRanges) -> Remapping {
    if mapping_stripes() == 1 {
        return title_memory_remapping();
    }
    let site = std::panic::Location::caller();
    prepare_remapping();
    let started = std::time::Instant::now();
    let ranges = needed().nonempty();
    let waiting = crate::holders::waiting(crate::holders::Lock::Mapping, true, site);
    let change = ChangeWaiting::begin();
    let pins = mapping::take(ranges, true, false).unwrap();
    drop(change);
    drop(waiting);
    mapping::waited(started);
    begin_remapping(None, pins, crate::holders::holding(crate::holders::Lock::Mapping, true, site))
}

fn prepare_remapping() {
    // For the title's own threads ([`came_back`]).
    install();
    let met = MET.load(std::sync::atomic::Ordering::Relaxed);
    if met != 0 {
        static SAID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if met >= 2 * SAID.load(std::sync::atomic::Ordering::Relaxed) {
            SAID.store(met, std::sync::atomic::Ordering::Relaxed);
            tracing::info!(met, "accesses of title threads that waited for a change of mapping");
        }
    }
}

fn begin_remapping(
    legacy: Option<std::sync::RwLockWriteGuard<'static, ()>>,
    stripes: Vec<mapping::Permit>,
    holder: crate::holders::Token,
) -> Remapping {
    CHANGES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    CHANGING.set((true, false));
    Remapping { legacy, stripes, holder }
}

/// What a read of title memory in place holds ([`title_memory_reading`]).
pub struct Reading {
    #[allow(dead_code)]
    legacy: Option<std::sync::RwLockReadGuard<'static, ()>>,
    #[allow(dead_code)]
    stripes: Vec<mapping::Permit>,
    ranges: MappingRanges,
    /// `VICTORY_FREEZE_HOLDER=1`: this thread noted as a reader.
    #[allow(dead_code)]
    holder: crate::holders::Token,
}

impl Reading {
    pub(crate) fn covers(&self, at: usize, len: usize) -> bool {
        self.legacy.is_some() || self.ranges.contains(MappingRanges::of(at, len))
    }
}

/// For reading title memory in place: until what it returns is dropped,
/// the runtime changes no mapping, so memory found mapped stays mapped.
/// Not to be taken twice by one thread, nor held across anything that
/// maps title memory.
#[track_caller]
pub fn title_memory_reading() -> Reading {
    read_mapping(MappingRanges::all(), false).unwrap()
}

#[track_caller]
pub(crate) fn reading_range(at: usize, len: usize) -> Reading {
    read_mapping(MappingRanges::of(at, len), false).unwrap()
}

#[track_caller]
pub(crate) fn reading_range_now(at: usize, len: usize) -> Option<Reading> {
    read_mapping(MappingRanges::of(at, len), true)
}

#[track_caller]
pub fn title_memory_reading_now() -> Option<Reading> {
    read_mapping(MappingRanges::all(), true)
}

#[track_caller]
fn read_mapping(ranges: MappingRanges, now: bool) -> Option<Reading> {
    use crate::holders::{Lock, Token, holding, waiting};
    let site = std::panic::Location::caller();
    if mapping_stripes() != 1 {
        let started = std::time::Instant::now();
        let waiter = if now { Token::none() } else { waiting(Lock::Mapping, false, site) };
        let stripes = mapping::take(ranges, false, now)?;
        drop(waiter);
        mapping::waited(started);
        return Some(Reading { stripes, legacy: None, ranges, holder: holding(Lock::Mapping, false, site) });
    }
    let guard = if now {
        match MAPPING.try_read() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        }
    } else {
        let started = std::time::Instant::now();
        let waiter = waiting(Lock::Mapping, false, site);
        let guard = MAPPING.read().unwrap_or_else(|e| e.into_inner());
        drop(waiter);
        mapping::waited(started);
        guard
    };
    Some(Reading { legacy: Some(guard), stripes: Vec::new(), ranges, holder: holding(Lock::Mapping, false, site) })
}

/// Bumped whenever title memory is unmapped, freed or remapped (RAZDA4A-XEN 98beb49's
/// REMAP_EPOCH): a readable-span look-up that began before cannot be kept.
static REMAP_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub(crate) fn remap_epoch() -> u64 {
    REMAP_EPOCH.load(std::sync::atomic::Ordering::Acquire)
}

/// The epoch moves on and the cross-submission readable-span cache lets go of the range.
fn remap_invalidate(at: usize, len: usize) {
    REMAP_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Release);
    #[cfg(windows)]
    crate::host::card_steps::invalidate_mapped_range(at, len);
    #[cfg(not(windows))]
    let _ = (at, len);
}

/// The runtime mapped title memory `[at, at + len)`: what it shows is new,
/// so it is no longer guarded (nor known unmapped), and read-write.
///
/// The view is there before we are told of it, and a copy's refresh on
/// another thread may have guarded its blocks in between (it finds blocks
/// it knew absent committed, and holds [`GUARDS`], which we wait for).
/// Forgetting such a block and leaving it read-only would make the title's
/// next write to it an access violation nobody takes (`on_write` finds it
/// neither guarded nor writable) and a kernel read into it fail, so the
/// write access is given back.
pub fn title_memory_remapped(at: usize, len: usize) {
    remap_invalidate(at, len);
    views_forget(at / BLOCK, at.saturating_add(len).div_ceil(BLOCK));
    crate::texback::remapped(at, len);
    // The memory is mapped again: recorded unmapped ranges under it said the
    // opposite of what is true now.
    crate::resource::remapped(at as u64, len as u64);
    open(&mut title_memory_changed(at, len), at, at.saturating_add(len));
}

/// The runtime is about to unmap title memory `[at, at + len)`: it is
/// nothing of ours any more. Its protection goes with it. Until the change
/// is done ([`Remapping`]) no refresh guards what is there: one that did
/// before the unmapping would leave the address guarded, clean and known by
/// its bits ([`PUBLISHED`]) with no view behind it.
pub fn title_memory_unmapping(at: usize, len: usize) {
    if len != 0 && crate::wcnoback::any() {
        crate::wcnoback::memory_gone(at, at.saturating_add(len));
    }
    remap_invalidate(at, len);
    views_forget(at / BLOCK, at.saturating_add(len).div_ceil(BLOCK));
    crate::texback::remapped(at, len);
    if len != 0 {
        crate::lazy::freed(at, len);
    }
    // Placed host copies over this range have lost their source. Recorded in
    // O(1) here; the sweep walks them -- a walk on this thread cost 975 ms of
    // every second of a load.
    crate::resource::unmapped(at as u64, len as u64);
    let mut g = title_memory_changed(at, len);
    if CHANGING.get().0 && len != 0 {
        CHANGING.set((true, true));
        let (first, last) = (at / BLOCK, at.saturating_add(len).div_ceil(BLOCK));
        match g.changing.last_mut() {
            Some(before) if before.1 == first => before.1 = last,
            _ => g.changing.push((first, last)),
        }
    }
    let blocks: Vec<usize> = g.protected.range(at / BLOCK..at.saturating_add(len).div_ceil(BLOCK)).collect();
    for block in blocks {
        g.protected.remove(block);
        g.clean.remove(block);
        PUBLISHED.clear(block);
        SOLE.clear(block);
        PROTECTED.clear(block);
    }
    // Being made read-only outside the lock ([`Arming`]): writable again
    // when that is done, whatever is mapped there then.
    let arming: Vec<usize> = g.arming.range(at / BLOCK..at.saturating_add(len).div_ceil(BLOCK)).collect();
    for block in arming {
        g.disturbed.insert(block);
    }
}

/// The title is about to free or decommit memory of its own,
/// `[at, at + len)`, or with no length the whole allocation at `at`: what
/// was noted of its blocks (guarded, clean, absent) would be taken for true
/// of the next memory at the address.
pub fn title_memory_freed(at: usize, len: usize) {
    if crate::wcnoback::any() {
        let end = if len != 0 { at.saturating_add(len) } else { allocation_end(at, at).max(at.saturating_add(1)) };
        crate::wcnoback::memory_gone(at, end);
    }
    if map_decouple() != 0 {
        title_memory_freed_walked_first(at, len);
        map_decouple_say();
        return;
    }
    remap_invalidate(at, len);
    // Tile lists kept there go with the memory (with no length: the whole
    // allocation, asked of the system only while any is kept; at least the
    // byte at `at` should the system not know it as one).
    if crate::tile_lists::held() {
        let end = if len != 0 { at.saturating_add(len) } else { allocation_end(at, at).max(at.saturating_add(1)) };
        crate::tile_lists::let_go(at, end);
    }
    if len != 0 {
        views_forget(at / BLOCK, at.saturating_add(len).div_ceil(BLOCK));
    } else if VIEWS.any(at / BLOCK, at / BLOCK + 1) {
        views_forget(at / BLOCK, allocation_end(at, at).div_ceil(BLOCK).max(at / BLOCK + 1));
    }
    // No page of it stays inaccessible for the next memory there.
    crate::lazy::freed(at, len);
    let first = at / BLOCK;
    let mut g = {
        let _vp = lock_vp_all();
        guards()
    };
    // Not while a fault opens a block of it outside the lock
    // ([`open_alone_note`]): the caller frees the memory next, and the
    // protection change would land on what is there then. The block is no
    // longer in `protected`, so the looks below do not find it. (None under
    // way, as always with the split off: one load.)
    while OPENING_N.load(std::sync::atomic::Ordering::SeqCst) != 0 {
        let end = if len != 0 { at.saturating_add(len) } else { allocation_end(at, at) };
        let end = end.div_ceil(BLOCK).max(first + 1);
        if !opening_any(first, end) {
            break;
        }
        drop(g);
        wait_opening(first, end);
        g = guards();
    }
    // (And for armings with other views: `alias_protect_unlocked`; with
    // `VICTORY_GUARD_SHARDED` every arming, its change outside the lock
    // under a stripe, may still land: wait for it before the memory goes.)
    if guard_sharded() || ALIAS_ARMINGS.load(std::sync::atomic::Ordering::SeqCst) != 0 {
        let end = if len != 0 { at.saturating_add(len) } else { allocation_end(at, at) };
        g = armed_and_opened(g, first, end.div_ceil(BLOCK).max(first + 1), false);
    }
    let noted = [g.protected.range(first..).next(), g.absent.range(first..).next(), g.foreign.range(first..).next().copied()];
    let Some(noted) = noted.into_iter().flatten().min() else {
        return;
    };
    let end = if len != 0 {
        at.saturating_add(len).div_ceil(BLOCK)
    } else {
        allocation_end(at, noted * BLOCK).div_ceil(BLOCK)
    };
    if noted >= end {
        return;
    }
    let absent: Vec<usize> = g.absent.range(first..end).collect();
    for block in absent {
        g.unabsent(block);
        if g.held.remove(block) {
            PUBLISHED.clear(block);
        }
    }
    let foreign: Vec<usize> = g.foreign.range(first..end).copied().collect();
    for block in foreign {
        g.foreign.remove(&block);
    }
    // (Memory that is still a view is not freed by that call, which fails:
    // it must not stay read-only.)
    open(&mut g, at, end * BLOCK);
    freed_after_unlocked(g, first, end);
}

/// `g`, once no block of `[first, last)` is being made read-only by an
/// asking outside the lock while one with other views is under way
/// ([`ALIAS_ARMINGS`]; none: one load, `g` as it is), nor opened outside it
/// (looked at again after each wait: one may have begun meanwhile; `shut`:
/// the range's blocks are no longer opened so, [`shut_unlocked`]). The
/// caller frees or unmaps the memory next: no protection change may land on
/// what is there after it.
fn armed_and_opened(mut g: Held, first: usize, last: usize, shut: bool) -> Held {
    use std::sync::atomic::Ordering::SeqCst;
    // (Once it has waited, openings are looked at again whatever the count
    // says by then: one may have begun while the lock was let go.)
    let mut waited = false;
    loop {
        // (Once `port_guard` `free` was on, every arming: its notes may be
        // settled by whoever takes the lock next, after the range went.)
        if (guard_sharded() || ALIAS_ARMINGS.load(SeqCst) != 0 || FREE_EVER.load(SeqCst)) && g.arming.range(first..last).next().is_some() {
            g = g.wait(&ARMED);
        } else if (waited || ALIAS_ARMINGS.load(SeqCst) != 0) && opening_any(first, last) {
            drop(g);
            wait_opening(first, last);
            g = guards();
        } else {
            break;
        }
        waited = true;
        if shut {
            shut_unlocked(&g, first, last);
        }
    }
    g
}

/// After a free's [`open`] (which took the range's blocks out of [`SOLE`]):
/// an opening outside the lock ([`open_unlocked`]) that took one before is
/// waited for, with the lock let go, before the caller frees the memory.
fn freed_after_unlocked(g: Held, first: usize, end: usize) {
    if opening_any(first, end) {
        drop(g);
        wait_opening(first, end);
    }
}

/// [`title_memory_freed`] with `map_decouple` on: the same, but with no
/// length the end of the allocation is asked of the system once, before
/// the guards' lock is taken, not under it. That walk goes region by region
/// to the allocation's end (tens of thousands of regions for guarded or
/// view memory) and held the lock every other thread waits for. Only the
/// freeing thread changes that allocation, so its end stays where it is.
fn title_memory_freed_walked_first(at: usize, len: usize) {
    remap_invalidate(at, len);
    let whole = if len != 0 {
        at
    } else {
        let began = std::time::Instant::now();
        let end = allocation_end(at, at);
        let ns = began.elapsed().as_nanos() as u64;
        DECOUPLED[6].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        DECOUPLED[7].fetch_max(ns, std::sync::atomic::Ordering::Relaxed);
        end
    };
    if crate::tile_lists::held() {
        let end = if len != 0 { at.saturating_add(len) } else { whole.max(at.saturating_add(1)) };
        crate::tile_lists::let_go(at, end);
    }
    if len != 0 {
        views_forget(at / BLOCK, at.saturating_add(len).div_ceil(BLOCK));
    } else if VIEWS.any(at / BLOCK, at / BLOCK + 1) {
        views_forget(at / BLOCK, whole.div_ceil(BLOCK).max(at / BLOCK + 1));
    }
    crate::lazy::freed(at, len);
    let first = at / BLOCK;
    let mut g = {
        let _vp = lock_vp_all();
        guards()
    };
    while OPENING_N.load(std::sync::atomic::Ordering::SeqCst) != 0 {
        let end = if len != 0 { at.saturating_add(len) } else { whole };
        let end = end.div_ceil(BLOCK).max(first + 1);
        if !opening_any(first, end) {
            break;
        }
        drop(g);
        wait_opening(first, end);
        g = guards();
    }
    {
        let end = if len != 0 { at.saturating_add(len) } else { whole };
        g = armed_and_opened(g, first, end.div_ceil(BLOCK).max(first + 1), false);
    }
    let noted = [g.protected.range(first..).next(), g.absent.range(first..).next(), g.foreign.range(first..).next().copied()];
    let Some(noted) = noted.into_iter().flatten().min() else {
        return;
    };
    let end = if len != 0 { at.saturating_add(len).div_ceil(BLOCK) } else { end_within(at, whole, noted * BLOCK).div_ceil(BLOCK) };
    if noted >= end {
        return;
    }
    let absent: Vec<usize> = g.absent.range(first..end).collect();
    for block in absent {
        g.unabsent(block);
        if g.held.remove(block) {
            PUBLISHED.clear(block);
        }
    }
    let foreign: Vec<usize> = g.foreign.range(first..end).copied().collect();
    for block in foreign {
        g.foreign.remove(&block);
    }
    // (Memory that is still a view is not freed by that call, which fails:
    // it must not stay read-only.)
    open(&mut g, at, end * BLOCK);
    freed_after_unlocked(g, first, end);
}

/// [`allocation_end`]`(at, inside)` from the end `whole` of the allocation
/// at `at` (`allocation_end(at, at)`): `whole` if `inside` (or `at`, if
/// before it) lies in the allocation, else `at`.
fn end_within(at: usize, whole: usize, inside: usize) -> usize {
    if inside.max(at) < whole { whole } else { at }
}

/// The end of the allocation at `at`, if `inside` lies in it; else `at`.
fn allocation_end(at: usize, inside: usize) -> usize {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    let ask = |address: usize| {
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        let n = unsafe { VirtualQuery(address as *const _, &mut info, size_of_val(&info)) };
        (n != 0 && info.AllocationBase as usize == at)
            .then(|| (info.BaseAddress as usize).saturating_add(info.RegionSize))
    };
    #[cfg(test)]
    WALKS.with(|w| w.borrow_mut().push(IN_GUARDS.get()));
    let mut end = at;
    let mut next = ask(inside.max(at));
    while let Some(to) = next {
        end = to;
        next = ask(to);
    }
    end
}

/// Tells what keeps track of what title memory shows; the guards, with no
/// block of the range known unmapped.
#[track_caller]
fn title_memory_changed(at: usize, len: usize) -> Held {
    // A placed texture there arrives, goes or changes with no descriptor
    // written.
    crate::descriptor::host::remapped(at, len);
    // Unmapped or mapped anew: tile lists kept there go (the makers' next
    // bind takes them again if they are still there).
    crate::tile_lists::let_go(at, at.saturating_add(len));
    // The views the runtime told us of there are no longer what it shows.
    crate::inplace::views_gone(at, len);
    // And nothing stays in place over it.
    crate::inplace::title_memory_freeing(at, len);
    let range = at / BLOCK..at.saturating_add(len).div_ceil(BLOCK);
    // Not while a fault opens a block of it outside the lock
    // ([`open_alone_note`]): its protection change would land on what the
    // runtime puts there next. (None begins once the lock is held and none
    // is under way: they begin under it, at guarded blocks, which the
    // caller's change opens or forgets under this same take.)
    // (Openings outside the lock begin anywhere, `open_unlocked`: none of the
    // range's from here on, then those under way are waited for.)
    let mut g = {
        let _vp = lock_vp_all();
        guards()
    };
    shut_unlocked(&g, range.start, range.end);
    while opening_any(range.start, range.end) {
        drop(g);
        wait_opening(range.start, range.end);
        g = guards();
        shut_unlocked(&g, range.start, range.end);
    }
    // Nor while an asking makes a block of it read-only outside the lock
    // with other views under way (`alias_protect_unlocked`; none: one load).
    g = armed_and_opened(g, range.start, range.end, true);
    let absent: Vec<usize> = g.absent.range(range.clone()).collect();
    for block in absent {
        g.unabsent(block);
        if g.held.remove(block) {
            PUBLISHED.clear(block);
        }
    }
    let foreign: Vec<usize> = g.foreign.range(range.clone()).copied().collect();
    for block in foreign {
        g.foreign.remove(&block);
    }
    let aliased: Vec<usize> = g.aliased.range(range).collect();
    for block in aliased {
        g.aliased.remove(block);
    }
    g
}

/// Registers the handler that takes writes to guarded blocks, once, ahead
/// of the crash reporter's.
/// The write-fault handler is in ([`install`]).
static INSTALLED: std::sync::Once = std::sync::Once::new();

/// Whether [`install`] is done: then it changes nothing, and asks for no
/// lock of Windows', and may be called with the guards' lock held.
fn installed() -> bool {
    INSTALLED.is_completed()
}

pub(crate) fn install() {
    use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, NTSTATUS};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH,
        EXCEPTION_POINTERS,
    };
    unsafe extern "system" fn on_write(info: *mut EXCEPTION_POINTERS) -> i32 {
        let _fault = crate::timeline::span("a fault looked at");
        // SAFETY: the system passes the exception being dispatched.
        let r = unsafe { &*(*info).ExceptionRecord };
        const READ: usize = 0;
        const WRITE: usize = 1;
        // A fault of our own copies (`crate::safecopy`): whatever it is, if
        // it is not a block we guard, the copy fails and goes on from there.
        let ours = crate::safecopy::failing_exit(r.ExceptionAddress as usize);
        // SAFETY: as above.
        let context = unsafe { (*info).ContextRecord };
        let fail = move |exit: usize| {
            // SAFETY: the context the system passes, to go on from.
            unsafe { (*context).Rip = exit as u64 };
            EXCEPTION_CONTINUE_EXECUTION
        };
        if r.ExceptionCode != EXCEPTION_ACCESS_VIOLATION as NTSTATUS
            || r.NumberParameters < 2
            || r.ExceptionInformation[0] != WRITE
        {
            return match ours {
                Some(exit) => fail(exit),
                None if r.ExceptionCode == EXCEPTION_ACCESS_VIOLATION as NTSTATUS
                    && r.NumberParameters >= 2
                    && r.ExceptionInformation[0] == READ
                    && came_back(r.ExceptionInformation[1], false) =>
                {
                    EXCEPTION_CONTINUE_EXECUTION
                }
                None => EXCEPTION_CONTINUE_SEARCH,
            };
        }
        let at = r.ExceptionInformation[1];
        // The ring book's safety net (`VICTORY_RING_BOOK`): a write to
        // booked memory its spans did not name marks that chunk missed, so
        // the live path asks the watch for it again (off: nothing).
        if crate::ringbook::on() {
            crate::ringbook::note_guard_write(at as u64);
        }
        let block = at / BLOCK;
        // `prep_split`: a write fault handled (our guards' opening), timed.
        let _handled = crate::prepsplit::any(crate::prepsplit::any::FAULTS);
        // `VICTORY_WRITE_TRACK_AUDIT` (read by `install` already).
        let audit = crate::wtaudit::on().then(std::time::Instant::now);
        if ours.is_none()
            && PROTECTED.any(block, block + 1)
            // SAFETY: the context the system passes, to go on from.
            && crate::titlewrite::store(unsafe { &mut *context }, at)
        {
            crate::wtaudit::beside(at);
            crate::throttle::probe::wrote(at);
            return EXCEPTION_CONTINUE_EXECUTION;
        }
        // With `map_decouple=3` (read once a fault), the block is opened
        // outside the guards' lock where `guard_lock_split` would: a
        // protection change that takes seconds (a thread of the title's at
        // idle priority, waiting for a processor) holds nobody else up.
        let level = map_decouple();
        // `alias_protect_unlocked` (read once a fault too): an aliased block
        // is opened outside the lock where the split would open a lone one.
        let aliases = alias_sides().0;
        // Another thread may have opened the block since this one faulted
        // (then nothing waits for the lock), and a copy may have guarded it
        // again since that (then it is ours again, not read-only for some
        // other reason).
        for _ in 0..3 {
            if !PROTECTED.any(block, block + 1) && writable(at) {
                #[cfg(feature = "diagnostics")]
                crate::faultbook::note(crate::faultbook::What::Open, block, 0, 0);
                crate::wtaudit::spurious(at);
                return EXCEPTION_CONTINUE_EXECUTION;
            }
            // Another thread is opening it outside the lock
            // ([`open_alone_note`]): once that is done the write is tried
            // again (and faults again if the block was guarded anew since).
            if wait_opening(block, block + 1) {
                crate::wtaudit::spurious(at);
                return EXCEPTION_CONTINUE_EXECUTION;
            }
            // `title_raise`: a title thread below normal runs this at above
            // normal from its take of the guards' lock until the block is
            // writable, the opening outside the lock (level 3) included.
            // (Not while it waits for another's opening above: a raised
            // waiter there would only spin.)
            let _raised = crate::title_raise::title_raise();
            #[cfg(feature = "diagnostics")]
            let began = std::time::Instant::now();
            // (Let go again before the next look: the runtime wants the
            // guards to end a change.)
            let mut g = {
                let _vp = lock_vp_all();
                guards()
            };
            #[cfg(feature = "diagnostics")]
            let waited = began.elapsed();
            // An opening for writing outside the lock ([`open_unlocked`])
            // has the block: once it is done the write is tried again. (Not
            // to be opened so from here on otherwise.)
            if unsole(block) {
                drop(g);
                wait_opening(block, block + 1);
                continue;
            }
            let split = guard_lock_split() || level >= 3;
            let alone = split && open_alone_here(&g, block) && open_alone_note(&mut g, block);
            // An aliased block: all its views noted, their protection changed
            // after letting go ([`open_aliased_note`]), or under the lock.
            let aliased = !alone && g.aliased.contains(block);
            let together = if aliased && aliases && split {
                let noting = std::time::Instant::now();
                let together = open_aliased_note(&mut g, block);
                ALIAS_STATS[ALIAS_NOTES_NS].fetch_add(noting.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
                together
            } else {
                None
            };
            // (Level 3: what still opens under the lock, counted.)
            let under = (level >= 3 && !alone && together.is_none())
                .then(|| (g.aliased.contains(block), g.arming.contains(block), std::time::Instant::now()));
            let mut opener = crate::holders::Token::none();
            let opened = if alone || together.is_some() {
                if level >= 3 {
                    // For the freeze holder: the holder of "an opening"
                    // until the block is writable.
                    opener = crate::holders::holding(crate::holders::Lock::Opening, true, std::panic::Location::caller());
                }
                1
            } else {
                open(&mut g, at, at + 1)
            };
            if let Some((aliased, arming, began)) = under
                && opened != 0
            {
                decouple_opened_under(aliased, arming, began);
            }
            if opened != 0 {
                if aliased && together.is_none() {
                    ALIAS_STATS[ALIAS_FAULTS_UNDER].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                g.opened(block);
                drop(g);
                if alone {
                    open_alone_finish(block);
                    drop(opener);
                    if level >= 3 {
                        DECOUPLED[11].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                } else if let Some(blocks) = together {
                    let changing = std::time::Instant::now();
                    for b in blocks {
                        open_alone_finish(b);
                    }
                    ALIAS_STATS[ALIAS_CHANGES_NS].fetch_add(changing.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
                    drop(opener);
                    ALIAS_STATS[ALIAS_FAULTS_OUT].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if level >= 3 {
                        DECOUPLED[11].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                }
                note_refault(block);
                if tells_textures() {
                    tell_textures(block);
                }
                #[cfg(feature = "diagnostics")]
                {
                    crate::copystat::add(crate::copystat::C::GuardFaults, 1);
                    let ns = waited.as_nanos().min(u128::from(u32::MAX)) as usize;
                    let held = (began.elapsed() - waited).as_nanos() as u64;
                    crate::faultbook::note(crate::faultbook::What::Fault, block, opened << 32 | ns, held);
                    crate::faultbook::note(crate::faultbook::What::Site, r.ExceptionAddress as usize, block, 0);
                }
                crate::wtaudit::fault(at, audit);
                crate::throttle::probe::wrote(at);
                return EXCEPTION_CONTINUE_EXECUTION;
            }
        }
        if writable(at) {
            return EXCEPTION_CONTINUE_EXECUTION;
        }
        match ours {
            Some(exit) => fail(exit),
            None if came_back(at, true) => EXCEPTION_CONTINUE_EXECUTION,
            None => EXCEPTION_CONTINUE_SEARCH,
        }
    }
    // SAFETY: the handler only touches our guard state and protections.
    INSTALLED.call_once(|| unsafe {
        #[cfg(not(test))]
        BESIDE_COLD.store(crate::titlewrite::on_at_launch(), std::sync::atomic::Ordering::Relaxed);
        // (Read the environment here, not first inside the handler.)
        crate::wtaudit::on();
        AddVectoredExceptionHandler(1, Some(on_write));
    });
}

/// Whether `at` is committed read-write memory now.
fn writable(at: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_READWRITE, VirtualQuery,
    };
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
    n != 0 && info.State == MEM_COMMIT && info.Protect == PAGE_READWRITE
}

#[cfg(test)]
mod parts_tests {
    use super::*;

    #[test]
    fn the_parts_of_a_page_written_since_it_was_taken() {
        let mut j = Journal {
            written: BTreeMap::new(),
            parts: std::collections::HashMap::with_hasher(std::hash::BuildHasherDefault::new()),
            ahead: Vec::new(),
            ahead_asked: 0,
            kept: false,
            res: Vec::new(),
            flush: 0,
            asking: false,
        };
        assert_eq!(j.parts_since(7, 0), WHOLE);
        assert_eq!(j.note(7, WHOLE, 3), 0);
        // Parts 0 and 5 at 4, part 5 again at 6: at 2 the whole page is due.
        assert_eq!(j.note(7, 0b10_0001, 4), 3);
        assert_eq!(j.note(7, 0b10_0000, 6), 4);
        assert_eq!(j.parts_since(7, 2), WHOLE);
        assert_eq!(j.parts_since(7, 3), 0b10_0001);
        assert_eq!(j.parts_since(7, 4), 0b10_0000);
        assert_eq!(j.parts_since(7, 5), 0b10_0000);
        assert_eq!(j.parts_since(7, 6), 0);
        // Written whole: all of it, whoever took it before.
        assert_eq!(j.note(7, WHOLE, 8), 6);
        assert_eq!(j.parts_since(7, 7), WHOLE);
        // A page never written before: what was not named was never written.
        assert_eq!(j.note(9, 0b100, 9), 0);
        assert_eq!(j.parts_since(9, 5), 0b100);
    }

    /// `wrote_parts` (#3500): the parts a write of ours meets.
    #[test]
    fn a_write_of_ours_meets_only_its_parts() {
        let page = 5;
        let start = page * PAGE;
        // 480 bytes inside part 3.
        assert_eq!(parts_met(page, start + 3 * KERNEL_PAGE + 16, 480), 0b1000);
        // Across the line between parts 3 and 4.
        assert_eq!(parts_met(page, start + 4 * KERNEL_PAGE - 8, 16), 0b1_1000);
        // Ending right at a part's end: that part only.
        assert_eq!(parts_met(page, start, KERNEL_PAGE), 0b1);
        // From the page before into part 0, and from part 15 into the next page.
        assert_eq!(parts_met(page, start - 100, 200), 0b1);
        assert_eq!(parts_met(page, start + PAGE - 1, 2), 1 << 15);
        // The whole page, and more.
        assert_eq!(parts_met(page, start, PAGE), WHOLE);
        assert_eq!(parts_met(page, start - 1, PAGE + 2), WHOLE);
        // Not on the page.
        assert_eq!(parts_met(page, start + PAGE, 64), 0);
        assert_eq!(parts_met(page, start - 64, 64), 0);
    }

    /// No lost writes: for any write, every byte's 4 KiB part is named on
    /// its page, and no part the write does not touch is.
    #[test]
    fn every_byte_a_write_of_ours_touched_is_in_a_named_part() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let base = 40 * PAGE;
        for _ in 0..4000 {
            let at = base + (next() as usize % (3 * PAGE));
            let len = 1 + next() as usize % (PAGE + 2 * KERNEL_PAGE);
            for page in at / PAGE..(at + len).div_ceil(PAGE) {
                let parts = parts_met(page, at, len);
                for k in 0..PARTS {
                    let (lo, hi) = (page * PAGE + k * KERNEL_PAGE, page * PAGE + (k + 1) * KERNEL_PAGE);
                    let touched = at < hi && lo < at + len;
                    assert_eq!(parts >> k & 1 != 0, touched, "at {at:#x} len {len} page {page} part {k}");
                }
            }
        }
    }

    /// A refresh that took the page before our write takes again the parts
    /// the write met and keeps what was named before it; one taken after
    /// takes nothing (the journal's side of "no lost writes").
    #[test]
    fn a_partial_note_keeps_earlier_parts_due() {
        let mut j = Journal {
            written: BTreeMap::new(),
            parts: std::collections::HashMap::with_hasher(std::hash::BuildHasherDefault::new()),
            ahead: Vec::new(),
            ahead_asked: 0,
            kept: false,
            res: Vec::new(),
            flush: 0,
            asking: false,
        };
        let page = 11;
        // The kernel named parts 1 and 2 at asking 3; our write met part 9 at 5.
        j.note(page, 0b110, 3);
        j.note(page, parts_met(page, page * PAGE + 9 * KERNEL_PAGE + 100, 480), 5);
        assert_eq!(j.parts_since(page, 2), 0b10_0000_0110);
        assert_eq!(j.parts_since(page, 4), 1 << 9);
        assert_eq!(j.parts_since(page, 5), 0);
        // Written whole before (no parts kept): a partial write after keeps
        // the earlier whole-page asking for every other part.
        j.note(page + 1, WHOLE, 7);
        j.note(page + 1, 1 << 4, 8);
        assert_eq!(j.parts_since(page + 1, 6), WHOLE);
        assert_eq!(j.parts_since(page + 1, 7), 1 << 4);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    };
    const MEM_WRITE_WATCH: u32 = 0x20_0000;

    /// `prepare_for_l0_dma` (a contributor, foxhound #413): a stale write-guard
    /// read-only page inside a private write-watched range splits the region
    /// one `VirtualQuery` reports, so `private_whole` refuses and no L0 heap
    /// opens. Restoring read-write makes it whole again. MUST FAIL without the
    /// restore: `private_whole` stays false after the read-only page appears.
    ///
    /// This is a NON-RUN page (the allocation is never noted as a
    /// `VICTORY_LOW_PRIVATE_WATCH` run): a contributor's stale read-only memory is not
    /// substrate memory. A page inside a noted run is left read-only
    /// ([`prepare_for_l0_dma_leaves_a_substrate_run_read_only`]).
    #[test]
    fn prepare_for_l0_dma_restores_a_stale_read_only_private_page() {
        use windows_sys::Win32::System::Memory::{PAGE_READONLY, VirtualProtect};
        // SAFETY: a fresh private write-watched allocation of ours.
        let p = unsafe { VirtualAlloc(std::ptr::null(), 4 * PAGE, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE) } as usize;
        assert_ne!(p, 0);
        for k in 0..4 {
            // SAFETY: a committed page of ours.
            unsafe { ((p + k * PAGE) as *mut u8).write_volatile(1) };
        }
        assert!(crate::inplace::private_whole(p, 4 * PAGE), "whole read-write to start");
        // A stale write-guard leaves the second page read-only.
        let mut old = 0;
        // SAFETY: a committed page of ours.
        assert_ne!(unsafe { VirtualProtect((p + PAGE) as *const _, PAGE, PAGE_READONLY, &mut old) }, 0);
        assert!(
            !crate::inplace::private_whole(p, 4 * PAGE),
            "a read-only page splits the region: private_whole refuses (the state prepare fixes)"
        );
        prepare_rw(p as u64, (4 * PAGE) as u64);
        assert!(
            crate::inplace::private_whole(p, 4 * PAGE),
            "MUST FAIL without prepare_rw: the range is read-write whole again"
        );
        // SAFETY: our allocation.
        unsafe { VirtualFree(p as *mut _, 0, MEM_RELEASE) };
    }

    /// T8, re-scoped to the PRODUCTION ordering (REFUTE A P1-1; S2-REVIEW-1
    /// P1-1): `xmem::lowprivate::back` drops the run's `RUNS` note before it
    /// promotes the pages read-only and copies them out, so the state at the
    /// critical instant is "going back, not in `RUNS`". A page forced
    /// read-only in that state is NOT restored by `prepare_rw`: that guard is
    /// what makes a concurrent title store fault and wait for the remap, and
    /// restoring read-write would let the store land in memory about to be
    /// freed (a lost title write). MUST FAIL if `prepare_rw` ignores the
    /// going-back note (the page comes back read-write). Positive control:
    /// once the run has been let go and the note cleared, the same walk
    /// restores it (a non-substrate page, as a contributor's).
    #[test]
    fn prepare_for_l0_dma_leaves_a_substrate_run_read_only() {
        use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, PAGE_READONLY, VirtualProtect, VirtualQuery};
        // SAFETY: a fresh private write-watched allocation of ours, freed at
        // the end (nothing unpins it).
        let p = unsafe { VirtualAlloc(std::ptr::null(), 4 * PAGE, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE) } as usize;
        assert_ne!(p, 0);
        // Production: the run stands, then goes back (note taken, note
        // dropped), then the pages are promoted read-only.
        lowprivate::title_memory_low_private_run(p, 2 * PAGE, true);
        assert!(lowprivate::run_covering(p as u64), "the run covers its first page");
        lowprivate::title_memory_low_private_going_back(p, 2 * PAGE, true);
        lowprivate::title_memory_low_private_run(p, 2 * PAGE, false);
        assert!(!lowprivate::run_covering(p as u64), "the RUNS note is gone, as in production");
        assert!(lowprivate::going_back_covering(p as u64), "the going-back note holds");
        assert!(!lowprivate::going_back_covering((p + 2 * PAGE) as u64), "not the page past it");
        let mut old = 0;
        // SAFETY: a committed page of ours (the second page of the run).
        assert_ne!(unsafe { VirtualProtect((p + PAGE) as *const _, PAGE, PAGE_READONLY, &mut old) }, 0);
        prepare_rw(p as u64, (4 * PAGE) as u64);
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: plain data filled in by the query.
        assert_ne!(unsafe { VirtualQuery((p + PAGE) as *const _, &mut info, std::mem::size_of_val(&info)) }, 0);
        assert_eq!(
            info.Protect, PAGE_READONLY,
            "MUST FAIL if prepare_rw ignores the going-back note: the run's read-only guard stays"
        );
        // Positive control: the same page once the run has gone and the note
        // is clear is restored.
        lowprivate::title_memory_low_private_going_back(p, 2 * PAGE, false);
        prepare_rw(p as u64, (4 * PAGE) as u64);
        // SAFETY: plain data filled in by the query.
        assert_ne!(unsafe { VirtualQuery((p + PAGE) as *const _, &mut info, std::mem::size_of_val(&info)) }, 0);
        assert_eq!(info.Protect, PAGE_READWRITE, "a page no longer going back is restored");
        // SAFETY: our allocation.
        unsafe { VirtualFree(p as *mut _, 0, MEM_RELEASE) };
    }

    /// T8's must-fail (REFUTE A P1-1, S2-REVIEW-1 P1-1): the going-back note
    /// ALONE, with no `RUNS` note at all, keeps the read-only guard through
    /// `prepare_rw`. It FAILS under the code before the note existed (the
    /// page came back read-write), which is what the production ordering
    /// (`back` drops `RUNS` before the protect) had. Then the note cleared:
    /// the same walk restores the page (positive control).
    #[test]
    fn prepare_for_l0_dma_leaves_a_going_back_run_read_only() {
        use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, PAGE_READONLY, VirtualProtect, VirtualQuery};
        // SAFETY: a fresh private write-watched allocation of ours, freed at
        // the end.
        let p = unsafe { VirtualAlloc(std::ptr::null(), 4 * PAGE, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE) } as usize;
        assert_ne!(p, 0);
        lowprivate::title_memory_low_private_going_back(p, 2 * PAGE, true);
        assert!(!lowprivate::run_covering(p as u64), "no RUNS note: the going-back note alone");
        assert!(lowprivate::going_back_covering(p as u64));
        let mut old = 0;
        // SAFETY: a committed page of ours.
        assert_ne!(unsafe { VirtualProtect((p + PAGE) as *const _, PAGE, PAGE_READONLY, &mut old) }, 0);
        prepare_rw(p as u64, (4 * PAGE) as u64);
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: plain data filled in by the query.
        assert_ne!(unsafe { VirtualQuery((p + PAGE) as *const _, &mut info, std::mem::size_of_val(&info)) }, 0);
        assert_eq!(
            info.Protect, PAGE_READONLY,
            "MUST FAIL under the code before the going-back note: prepare_rw restored a run that is going back"
        );
        lowprivate::title_memory_low_private_going_back(p, 2 * PAGE, false);
        prepare_rw(p as u64, (4 * PAGE) as u64);
        // SAFETY: plain data filled in by the query.
        assert_ne!(unsafe { VirtualQuery((p + PAGE) as *const _, &mut info, std::mem::size_of_val(&info)) }, 0);
        assert_eq!(info.Protect, PAGE_READWRITE, "the note cleared: the page is restored");
        // SAFETY: our allocation.
        unsafe { VirtualFree(p as *mut _, 0, MEM_RELEASE) };
    }

    /// Positive control for the guard safety of `prepare_for_l0_dma`: a
    /// read-only VIEW (`MEM_MAPPED`, the guards' state) is left read-only.
    /// Restoring it would break write tracking; the walk touches private
    /// memory only. MUST FAIL if the `MEM_PRIVATE` check is dropped.
    #[test]
    fn prepare_for_l0_dma_leaves_a_read_only_view_alone() {
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile, MEM_COMMIT, MEMORY_BASIC_INFORMATION,
            PAGE_READONLY, UnmapViewOfFile, VirtualProtect, VirtualQuery,
        };
        // SAFETY: a pagefile section of ours, mapped read-write then guarded.
        unsafe {
            let section = CreateFileMappingW(-1isize as _, std::ptr::null(), PAGE_READWRITE, 0, PAGE as u32, std::ptr::null());
            assert!(!section.is_null());
            let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, PAGE).Value as usize;
            assert_ne!(view, 0);
            let mut old = 0;
            assert_ne!(VirtualProtect(view as *const _, PAGE, PAGE_READONLY, &mut old), 0);
            prepare_rw(view as u64, PAGE as u64);
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            assert_ne!(VirtualQuery(view as *const _, &mut info, std::mem::size_of_val(&info)), 0);
            assert_eq!(info.State, MEM_COMMIT);
            assert_eq!(info.Protect, PAGE_READONLY, "MUST FAIL if the MEM_PRIVATE check is dropped: a guarded view stays read-only");
            UnmapViewOfFile(windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS { Value: view as *mut _ });
            windows_sys::Win32::Foundation::CloseHandle(section);
        }
    }

    #[test]
    fn a_block_with_a_smaller_mapping_opens_the_pages_that_exist() {
        use windows_sys::Win32::System::Memory::{PAGE_READONLY, VirtualProtect};
        // Two blocks reserved; only the first two 4 KiB pages of the first
        // are committed (read-only, as guarded): a protection change over the
        // whole block fails.
        // SAFETY: a fresh allocation, freed at the end.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 2 * BLOCK, MEM_RESERVE, PAGE_READWRITE) } as usize;
        assert_ne!(base, 0);
        assert_eq!(base % BLOCK, 0);
        // SAFETY: inside our reservation.
        unsafe {
            assert!(!VirtualAlloc(base as _, 8192, MEM_COMMIT, PAGE_READWRITE).is_null());
            let mut old = 0;
            assert_ne!(VirtualProtect(base as _, 8192, PAGE_READONLY, &mut old), 0);
            assert_eq!(VirtualProtect(base as _, BLOCK, PAGE_READWRITE, &mut old), 0, "the whole block fails");
        }
        assert!(!writable(base));
        assert!(open_small_map(base / BLOCK));
        assert!(writable(base) && writable(base + 4096));
        // Nothing left to open.
        assert!(!open_small_map(base / BLOCK));
        // The counter only counts (other tests' faults share it: no exact
        // numbers here).
        assert!((0..8).all(|_| note_refault(base / BLOCK) >= 1));
        // SAFETY: ours.
        unsafe { VirtualFree(base as _, 0, MEM_RELEASE) };
    }

    #[test]
    fn written_pages_are_reported_to_every_asker() {
        // SAFETY: a fresh write-watched allocation, freed at the end.
        let p = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                4 * PAGE,
                MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            )
        } as usize;
        assert_ne!(p, 0);
        let (start, end) = (p, p + 4 * PAGE);
        // The journal may hold pages of another test's memory that was here.
        let (none, before) = writes(start, end, false).expect("watched");
        assert!(before.iter().all(|&(_, w)| w < none), "{before:?}");
        // SAFETY: committed pages of ours.
        unsafe { ((p + PAGE + 8) as *mut u8).write(1) };
        let (now, after) = writes(start, end, false).expect("watched");
        let new = |w: Vec<(usize, u64)>| w.into_iter().filter(|w| w.1 > none).collect::<Vec<_>>();
        assert_eq!(new(after), [(p / PAGE + 1, now)]);
        // Another asker after the kernel's bit was cleared still sees it.
        let (later, again) = writes(p + PAGE, p + 2 * PAGE, false).expect("watched");
        assert!(later > now);
        assert_eq!(new(again), [(p / PAGE + 1, now)]);
        let mut plain = vec![0u8; PAGE];
        assert!(
            writes(
                plain.as_mut_ptr() as usize,
                plain.as_ptr() as usize + PAGE,
                true
            )
            .is_none()
        );
        // SAFETY: our allocation.
        unsafe { VirtualFree(p as *mut _, 0, MEM_RELEASE) };
    }

    /// `VICTORY_ASK_FLUSH`: one asking for a flush's ranges while the
    /// submission's asking stands, and not one per copy — and a write the
    /// title made between two flushes is asked about, and noted, by the next
    /// flush's asking (CP-A25, WT-A19). The must-fail control is the second
    /// assertion on `noted`: an `ask_more` that skipped the asking because
    /// the range was already `ahead` would leave the page unnoted, and the
    /// copy would take the old asking's number and lose the write.
    #[test]
    fn ask_flush_asks_a_flush_once_and_a_later_write_is_still_found() {
        // SAFETY: a fresh write-watched allocation, freed at the end.
        let p = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                8 * PAGE,
                MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            )
        } as usize;
        assert_ne!(p, 0);
        let (a, b) = (p + PAGE, p + 4 * PAGE);
        let (c, d) = (p + 5 * PAGE, p + 6 * PAGE);
        let (e, f) = (p + 7 * PAGE, p + 8 * PAGE);
        // The submission's one asking covers neither flush's ranges here
        // (it is asked about other memory), and it stands.
        crate::watch::ask_once(&[(p + 6 * PAGE, p + 7 * PAGE)]);
        assert!(is_kept(), "the submission's asking stands");
        // The first flush: its ranges are asked once, together.
        assert!(ask_more(&[(a, b), (c, d)]), "the flush's ranges are asked");
        let first = {
            let j = journal();
            assert!(covers(&j.ahead, a / PAGE, b.div_ceil(PAGE)), "the asking covers the first range");
            assert!(covers(&j.ahead, c / PAGE, d.div_ceil(PAGE)), "the asking covers the second");
            j.ahead_asked
        };
        // A title write between the two flushes (page c): the next flush's
        // asking must see it. Broken `ask_more` (skips because covered):
        // false here, and `noted` stays as it was.
        // SAFETY: a committed page of ours.
        unsafe { (c as *mut u8).write(7) };
        assert!(ask_more(&[(c, d), (e, f)]), "the second flush asks again");
        let noted = noted_at(c / PAGE).expect("the write the second asking found");
        assert!(noted > first, "noted {noted} is newer than the first asking {first}");
        // A copy that takes the journal's answer sees the write as newer
        // than the first asking (so it copies the page).
        let (now, written) = writes(c, d, false).expect("watched");
        assert!(now > first);
        assert!(
            written.iter().any(|&(page, w)| page == c / PAGE && w > first),
            "a copy after the asking must see the write: {written:?}"
        );
        crate::watch::ask_once_end();
        // SAFETY: our allocation.
        unsafe { VirtualFree(p as *mut _, 0, MEM_RELEASE) };
    }

    /// A kernel read into a guarded view block fails; opened first, it
    /// lands and the block counts as written.
    #[test]
    fn kernel_reads_into_guarded_blocks_after_opening() {
        use std::io::{Read, Seek, Write};
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile, UnmapViewOfFile,
        };
        // SAFETY: a pagefile section of two blocks, mapped read-write.
        let view = unsafe {
            let section = CreateFileMappingW(
                -1isize as _,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                (2 * BLOCK) as u32,
                std::ptr::null(),
            );
            assert!(!section.is_null());
            MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, 2 * BLOCK).Value as usize
        };
        assert_ne!(view, 0);
        assert!(guard(view, view + 2 * BLOCK).is_some()); // now read-only
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"from the disk").unwrap();
        // `ReadFile` inside: the kernel writes the view.
        let read = |file: &mut std::fs::File| {
            file.rewind().unwrap();
            // SAFETY: 13 bytes of our view, nothing else refers to them.
            let into = unsafe { std::slice::from_raw_parts_mut((view + 100) as *mut u8, 13) };
            file.read(into).is_ok_and(|n| n == 13)
        };
        assert!(
            !read(&mut file),
            "the kernel does not fault into our handler"
        );
        writing(view + 100, 13);
        assert!(read(&mut file));
        // SAFETY: the bytes just read.
        let landed = unsafe { std::slice::from_raw_parts((view + 100) as *const u8, 13) };
        assert_eq!(landed, b"from the disk");
        assert_eq!(
            guard(view, view + 2 * BLOCK),
            Some((view / PAGE..view / PAGE + 1).collect())
        );
        // Before the view goes, as the runtime does: the address may be
        // another test's the moment it is free.
        title_memory_unmapping(view, 2 * BLOCK);
        // SAFETY: our view.
        unsafe {
            UnmapViewOfFile(
                windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: view as *mut _,
                },
            )
        };
    }

    /// With the protection changed outside the lock (`guard_outside`) the
    /// answers are those of the change under it, and the blocks stand
    /// read-only when the asking returns: a write faults, opens its block
    /// and is told at the next asking; one written while a block is armed
    /// and opened ([`writing`]) ends writable.
    #[test]
    fn guarding_outside_the_lock_answers_the_same() {
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile, UnmapViewOfFile,
        };
        for mode in [1u8, 2] {
            GUARD_OUTSIDE_TEST.store(mode, std::sync::atomic::Ordering::Relaxed);
            // SAFETY: a pagefile section of three blocks, mapped read-write.
            let view = unsafe {
                let section = CreateFileMappingW(
                    -1isize as _,
                    std::ptr::null(),
                    PAGE_READWRITE,
                    0,
                    (3 * BLOCK) as u32,
                    std::ptr::null(),
                );
                assert!(!section.is_null());
                MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, 3 * BLOCK).Value as usize
            };
            assert_ne!(view, 0);
            let all: Vec<usize> = (view / PAGE..view / PAGE + 3).collect();
            assert_eq!(guard(view, view + 3 * BLOCK), Some(all.clone()), "mode {mode}");
            assert!(!writable(view) && !writable(view + 2 * BLOCK), "read-only on return, mode {mode}");
            assert!(guards().arming.range(view / BLOCK..view / BLOCK + 3).next().is_none());
            assert_eq!(guard(view, view + 3 * BLOCK), Some(Vec::new()), "nothing written since, mode {mode}");
            // A write faults and opens its block.
            // SAFETY: our view; the handler opens the block.
            unsafe { ((view + BLOCK + 8) as *mut u8).write(7) };
            assert!(writable(view + BLOCK));
            assert_eq!(guard(view, view + 3 * BLOCK), Some(vec![view / PAGE + 1]), "mode {mode}");
            assert!(!writable(view + BLOCK));
            // Opened while noted for arming: writable when the arming is done.
            {
                let mut g = guards();
                let mut arming = Arming::new(false);
                g.protected.remove(view / BLOCK + 2);
                g.clean.remove(view / BLOCK + 2);
                PROTECTED.clear(view / BLOCK + 2);
                guard_run(&mut g, view / BLOCK + 2, view / BLOCK + 3, true, &mut arming);
                drop(g);
                // (On a thread of its own: it waits for the arming.)
                let ours = std::thread::spawn(move || writing(view + 2 * BLOCK, 4));
                std::thread::sleep(std::time::Duration::from_millis(50));
                assert!(!ours.is_finished(), "our write waits for the arming, mode {mode}");
                arming.finish();
                ours.join().unwrap();
            }
            assert!(writable(view + 2 * BLOCK), "opened meanwhile, mode {mode}");
            assert!(guards().disturbed.range(view / BLOCK..view / BLOCK + 3).next().is_none());
            // A kernel write that begins while its block is armed waits for
            // the arming, and finds the block writable.
            {
                let b0 = view / BLOCK;
                let mut g = guards();
                let mut arming = Arming::new(false);
                g.protected.remove(b0);
                g.clean.remove(b0);
                PROTECTED.clear(b0);
                guard_run(&mut g, b0, b0 + 1, true, &mut arming);
                drop(g);
                let kernel = std::thread::spawn(move || {
                    let k = kernel_writing(view, 16);
                    let ok = writable(view);
                    drop(k);
                    ok
                });
                std::thread::sleep(std::time::Duration::from_millis(50));
                assert!(!kernel.is_finished(), "waits for the arming, mode {mode}");
                arming.finish();
                assert!(kernel.join().unwrap(), "writable for the kernel, mode {mode}");
            }
            assert_eq!(guard(view, view + 3 * BLOCK), Some(vec![view / PAGE, view / PAGE + 2]), "mode {mode}");
            title_memory_unmapping(view, 3 * BLOCK);
            // SAFETY: our view.
            unsafe {
                UnmapViewOfFile(windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS { Value: view as *mut _ });
            }
        }
        GUARD_OUTSIDE_TEST.store(0, std::sync::atomic::Ordering::Relaxed);
    }

    /// With the guards' lock kept from look to look ([`one_take`]) an asking
    /// answers as with a take for each, and leaves the same blocks guarded,
    /// clean, absent and read-only: of a view whole and written in part,
    /// of a reservation with nothing there (a hole Windows is asked about
    /// again), of a placeholder (no question), and of a page shown at two
    /// views. It takes the lock once where nothing is asked of Windows.
    #[test]
    fn one_take_of_the_guards_answers_the_same() {
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile, UnmapViewOfFile};
        const N: usize = 3;
        // What each step answered and left, by block from the range's start,
        // and the takes of the lock it made.
        fn state(at: usize) -> String {
            let g = guards();
            let b = at / BLOCK;
            let of = |set: &Blocks| set.range(b..b + N).map(|x| x - b).collect::<Vec<_>>();
            let protections: Vec<u32> = (0..N).map(|k| protection(at + k * BLOCK)).collect();
            format!(
                "protected {:?} clean {:?} absent {:?} held {:?} aliased {:?} protections {protections:?}",
                of(&g.protected),
                of(&g.clean),
                of(&g.absent),
                of(&g.held),
                of(&g.aliased)
            )
        }
        fn ask(at: usize, steps: &mut Vec<String>, takes: &mut Vec<u64>) {
            let before = TAKES.get();
            let answer = guard(at, at + N * BLOCK).map(|pages| pages.into_iter().map(|p| p - at / PAGE).collect::<Vec<_>>());
            takes.push(TAKES.get() - before);
            steps.push(format!("{answer:?} {}", state(at)));
        }
        let run = |mode: u8| -> (Vec<String>, Vec<u64>) {
            ONE_TAKE_IN_TEST.set(mode);
            let (mut steps, mut takes) = (Vec::new(), Vec::new());
            // A view, asked about whole, then written in its middle block.
            // SAFETY: a pagefile section of three blocks, mapped read-write.
            let view = unsafe {
                let section = CreateFileMappingW(-1isize as _, std::ptr::null(), PAGE_READWRITE, 0, (N * BLOCK) as u32, std::ptr::null());
                assert!(!section.is_null());
                MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, N * BLOCK).Value as usize
            };
            assert_ne!(view, 0);
            ask(view, &mut steps, &mut takes);
            ask(view, &mut steps, &mut takes);
            // SAFETY: our view; the handler opens the block.
            unsafe { ((view + BLOCK + 8) as *mut u8).write(7) };
            ask(view, &mut steps, &mut takes);
            ask(view, &mut steps, &mut takes);
            // A reservation with nothing in it: its blocks are noted absent,
            // and each asking asks Windows whether they still are.
            // SAFETY: a plain reservation, never committed.
            let hole = unsafe { VirtualAlloc(std::ptr::null(), N * BLOCK, MEM_RESERVE, PAGE_READWRITE) } as usize;
            assert_ne!(hole, 0);
            ask(hole, &mut steps, &mut takes);
            ask(hole, &mut steps, &mut takes);
            // A placeholder: nothing comes there but by the runtime's word.
            let held = placeholder(N);
            ask(held, &mut steps, &mut takes);
            ask(held, &mut steps, &mut takes);
            // A page at two views: the other is guarded with the one asked
            // about, and a write through it is told at the one.
            let (section, one, two) = two_views(N * BLOCK);
            ask(one, &mut steps, &mut takes);
            steps.push(format!("other view {}", state(two)));
            // SAFETY: our view; the handler opens the block and its other view.
            unsafe { ((two + 2 * BLOCK + 8) as *mut u8).write(7) };
            ask(one, &mut steps, &mut takes);
            steps.push(format!("other view {}", state(two)));
            ask(one, &mut steps, &mut takes);
            drop_views(section, &[one, two], N * BLOCK);
            title_memory_unmapping(view, N * BLOCK);
            // SAFETY: our view.
            unsafe { UnmapViewOfFile(windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS { Value: view as *mut _ }) };
            title_memory_freed(hole, N * BLOCK);
            // SAFETY: our reservation.
            unsafe { VirtualFree(hole as *mut _, 0, MEM_RELEASE) };
            ONE_TAKE_IN_TEST.set(0);
            (steps, takes)
        };
        let (before, takes_before) = run(1);
        let (now, takes_now) = run(2);
        assert_eq!(before, now);
        // The steps: whole view new, clean, written, clean; hole new, hole
        // again; placeholder new, again; two views new, written, clean.
        assert_eq!(&before[..4], ["Some([0, 1, 2]) protected [0, 1, 2] clean [0, 1, 2] absent [] held [] aliased [] protections [2, 2, 2]", "Some([]) protected [0, 1, 2] clean [0, 1, 2] absent [] held [] aliased [] protections [2, 2, 2]", "Some([1]) protected [0, 1, 2] clean [0, 1, 2] absent [] held [] aliased [] protections [2, 2, 2]", "Some([]) protected [0, 1, 2] clean [0, 1, 2] absent [] held [] aliased [] protections [2, 2, 2]"]);
        assert!(before[5].starts_with("Some([]) protected [] clean [] absent [0, 1, 2] held []"), "{}", before[5]);
        assert!(before[7].starts_with("Some([]) protected [] clean [] absent [0, 1, 2] held [0, 1, 2]"), "{}", before[7]);
        assert!(before[10].starts_with("Some([2])"), "{}", before[10]);
        // Whole and clean: one take either way. Written: the walk's take is
        // the look's. The hole: the first block's take is the look's, and
        // the walk takes it again after Windows is asked. The placeholder:
        // one take for all three.
        assert_eq!(takes_before[1], 1);
        assert_eq!(takes_now[1], 1);
        assert_eq!(takes_now[2] + 1, takes_before[2], "{takes_before:?} {takes_now:?}");
        assert_eq!((takes_before[5], takes_now[5]), (3, 2), "{takes_before:?} {takes_now:?}");
        assert_eq!((takes_before[7], takes_now[7]), (3, 1), "{takes_before:?} {takes_now:?}");
        assert!(takes_now.iter().zip(&takes_before).all(|(n, b)| n <= b), "{takes_before:?} {takes_now:?}");
    }

    /// [`Blocks::all`] says what a count of the range says.
    #[test]
    fn all_of_a_range_is_its_count() {
        let mut set = Blocks::new();
        set.insert_all(60..200);
        set.insert_all(Blocks::IN_PIECE - 3..Blocks::IN_PIECE + 70);
        set.remove(130);
        for (first, last) in [(60, 130), (60, 131), (61, 64), (63, 129), (131, 200), (131, 201), (5, 5), (0, 1), (Blocks::IN_PIECE - 3, Blocks::IN_PIECE + 70), (Blocks::IN_PIECE - 4, Blocks::IN_PIECE + 2), (Blocks::IN_PIECE, Blocks::IN_PIECE + 71)] {
            assert_eq!(set.all(first, last), set.range(first..last).count() == last - first, "{first}..{last}");
        }
    }

    /// A placeholder of `blocks` blocks, each its own.
    fn placeholder(blocks: usize) -> usize {
        use windows_sys::Win32::System::Memory::{
            MEM_PRESERVE_PLACEHOLDER, MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, VirtualAlloc2,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: a fresh placeholder, split.
        unsafe {
            let p = VirtualAlloc2(
                GetCurrentProcess(),
                std::ptr::null(),
                blocks * BLOCK,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
                PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            ) as usize;
            assert_ne!(p, 0);
            for block in 0..blocks - 1 {
                assert_ne!(
                    VirtualFree((p + block * BLOCK) as *mut _, BLOCK, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER),
                    0
                );
            }
            p
        }
    }

    /// Private memory of `protect` in place of the placeholder of one block.
    fn private_at(at: usize, protect: u32) {
        use windows_sys::Win32::System::Memory::{MEM_REPLACE_PLACEHOLDER, VirtualAlloc2};
        // SAFETY: our placeholder.
        let got = unsafe {
            VirtualAlloc2(
                windows_sys::Win32::System::Threading::GetCurrentProcess(),
                at as *const _,
                BLOCK,
                MEM_RESERVE | MEM_COMMIT | MEM_REPLACE_PLACEHOLDER,
                protect,
                std::ptr::null_mut(),
                0,
            )
        };
        assert_eq!(got as usize, at);
    }

    fn protection(at: usize) -> u32 {
        use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
        // SAFETY: plain data the query fills in.
        unsafe {
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            VirtualQuery(at as *const _, &mut info, size_of_val(&info));
            info.Protect
        }
    }

    /// `VICTORY_SKIP_VIEW_ASK` (TaynanGT/Vice-Tay#294): only blocks the
    /// kernel calls view memory are noted, the kernel refuses every asking
    /// with one of them (alone or joined with write-watched memory), a
    /// write-watched reservation is never noted, the runtime's unmapping
    /// forgets the note, and a stale note is found out and asked as before.
    #[test]
    fn known_views_skip_only_askings_the_kernel_refuses() {
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_WRITE, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, MapViewOfFile,
            UnmapViewOfFile, VirtualAlloc, VirtualFree,
        };
        const MEM_WRITE_WATCH: u32 = 0x20_0000;
        crate::perf::SKIP_VIEW_ASK.set("1").unwrap();
        // SAFETY: a pagefile section of two blocks, mapped read-write.
        let view = unsafe {
            let section =
                CreateFileMappingW(-1isize as _, std::ptr::null(), PAGE_READWRITE, 0, (2 * BLOCK) as u32, std::ptr::null());
            assert!(!section.is_null());
            MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, 2 * BLOCK)
        };
        let at = view.Value as usize;
        assert_ne!(at, 0);
        let (first, last) = (at / BLOCK, at / BLOCK + 2);
        assert!(kernel_written(first, last).is_none(), "the kernel refuses a view");
        assert!(is_view(at, at + 2 * BLOCK));
        assert!(VIEWS.all(first, last) && known_view(first, last));
        assert!(kernel_written(first + 1, last).is_none(), "and each noted block of it");
        // SAFETY: a write-watched reservation of our own, committed.
        let ww = unsafe { VirtualAlloc(std::ptr::null(), 2 * BLOCK, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE) }
            as usize;
        assert_ne!(ww, 0);
        let (wf, wl) = (ww / BLOCK, ww / BLOCK + 2);
        assert!(!is_view(ww, ww + 2 * BLOCK));
        assert!(!VIEWS.any(wf, wl) && !known_view(wf, wl), "write-watched memory is asked");
        assert!(kernel_written(wf, wl).is_some());
        // A joined asking across both lies in two reservations: refused.
        let (lo, hi) = (first.min(wf), last.max(wl));
        if hi - lo < AHEAD_MAX {
            assert!(kernel_written(lo, hi).is_none());
        }
        title_memory_unmapping(at, 2 * BLOCK);
        assert!(!VIEWS.any(first, last), "forgotten with the unmapping");
        // A stale note (no word of the change came): asked as before.
        VIEWS.set(wf);
        // SAFETY: committed memory of ours.
        unsafe { (ww as *mut u8).write_volatile(7) };
        let (_, found) = writes(ww, ww + BLOCK, true).expect("write-watched");
        assert!(found.iter().any(|&(page, _)| page == ww / PAGE), "the write is found");
        assert!(!VIEWS.any(wf, wl), "and the note forgotten");
        // SAFETY: ours.
        unsafe {
            UnmapViewOfFile(view);
            VirtualFree(ww as *mut _, 0, MEM_RELEASE);
        }
        crate::perf::SKIP_VIEW_ASK.set("0").unwrap();
    }

    /// A refresh between the opening of a kernel read's destination and the
    /// read itself leaves it open: the read lands, and is seen.
    #[test]
    fn a_refresh_leaves_open_what_the_kernel_is_writing() {
        use std::io::{Read, Seek, Write};
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile, UnmapViewOfFile};
        // SAFETY: a pagefile section of two blocks, mapped read-write.
        let view = unsafe {
            let section = CreateFileMappingW(
                -1isize as _,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                (2 * BLOCK) as u32,
                std::ptr::null(),
            );
            assert!(!section.is_null());
            MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, 2 * BLOCK)
        };
        let at = view.Value as usize;
        assert_ne!(at, 0);
        let pages = |block: usize| at / PAGE + block..at / PAGE + block + 1;
        assert!(writes(at, at + 2 * BLOCK, true).is_some());
        assert!(published(at, at + 2 * BLOCK) || !light());
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"from the disk").unwrap();
        file.rewind().unwrap();
        let writing = kernel_writing(at + 100, 13);
        // The refresh: the block being written is new to it every time, and
        // stays open; the other is as it was.
        for _ in 0..2 {
            assert_eq!(guard(at, at + 2 * BLOCK), Some(pages(0).collect()));
            let (now, found) = writes(at, at + BLOCK, true).expect("a view");
            assert!(found.contains(&(at / PAGE, now)));
            assert!(writable(at) && !writable(at + BLOCK));
            assert!(!published(at, at + BLOCK));
        }
        // SAFETY: 13 bytes of our view, nothing else refers to them.
        let into = unsafe { std::slice::from_raw_parts_mut((at + 100) as *mut u8, 13) };
        assert_eq!(file.read(into).expect("the kernel's write lands"), 13);
        assert_eq!(into, b"from the disk");
        drop(writing);
        // Seen by the next refresh, and guarded again.
        assert_eq!(guard(at, at + 2 * BLOCK), Some(pages(0).collect()));
        assert!(!writable(at));
        assert_eq!(guard(at, at + 2 * BLOCK), Some(Vec::new()));
        title_memory_unmapping(at, 2 * BLOCK);
        // SAFETY: our view.
        unsafe { UnmapViewOfFile(view) };
    }

    /// A hole the kernel is to write is no known hole meanwhile, nor is one
    /// the runtime has begun to change; after that it is again.
    #[test]
    fn what_is_left_alone_is_no_known_hole() {
        let p = placeholder(3);
        let known = |block: usize| published(p + block * BLOCK, p + (block + 1) * BLOCK);
        let ask = || writes(p, p + 3 * BLOCK, true).expect("as a view");
        ask();
        let holes = known_holes();
        assert!((0..3).all(known) == holes);
        let writing = kernel_writing(p + BLOCK + 5, 100);
        for _ in 0..2 {
            assert!(known(0) == holes && !known(1) && known(2) == holes);
            let (now, written) = ask();
            assert!(written.contains(&(p / PAGE + 1, now)));
            assert!(written.iter().all(|w| w.0 == p / PAGE + 1 || w.1 < now));
        }
        assert!(!guards().held.contains(p / BLOCK + 1));
        drop(writing);
        ask();
        assert!((0..3).all(known) == holes);
        {
            let _changing = title_memory_remapping();
            title_memory_unmapping(p, BLOCK);
            ask();
            assert!(!known(0) && !guards().held.contains(p / BLOCK));
        }
        ask();
        assert!((0..3).all(known) == holes);
        title_memory_freed(p, BLOCK);
        assert!(!known(0) && !guards().held.contains(p / BLOCK));
        title_memory_unmapping(p, 3 * BLOCK);
        // SAFETY: our placeholders.
        unsafe {
            for block in 0..3 {
                VirtualFree((p + block * BLOCK) as *mut _, 0, MEM_RELEASE);
            }
        }
    }

    /// A refresh during a change of mapping guards nothing the runtime has
    /// begun to unmap: no note of it stays behind.
    #[test]
    fn nothing_is_guarded_between_our_forgetting_it_and_its_unmapping() {
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile, UnmapViewOfFile};
        // SAFETY: a pagefile section of a block, mapped read-write.
        let view = unsafe {
            let section =
                CreateFileMappingW(-1isize as _, std::ptr::null(), PAGE_READWRITE, 0, BLOCK as u32, std::ptr::null());
            assert!(!section.is_null());
            MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, BLOCK)
        };
        let at = view.Value as usize;
        assert_ne!(at, 0);
        assert!(writes(at, at + BLOCK, true).is_some());
        let changing = title_memory_remapping();
        title_memory_unmapping(at, BLOCK);
        assert!(writes(at, at + BLOCK, true).is_some());
        {
            let g = guards();
            assert!(!g.protected.contains(at / BLOCK) && !g.clean.contains(at / BLOCK));
        }
        assert!(!published(at, at + BLOCK));
        // SAFETY: our view.
        unsafe { UnmapViewOfFile(view) };
        drop(changing);
        assert!(!guards().left_alone(at / BLOCK));
    }

    /// Memory at an address where blocks were guarded or absent is not
    /// taken for them: code stays code, private memory is not guarded.
    #[test]
    fn other_memory_at_a_guarded_address_keeps_its_protection() {
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, MEM_PRESERVE_PLACEHOLDER, MEM_REPLACE_PLACEHOLDER, MapViewOfFile3, PAGE_EXECUTE_READ,
            PAGE_EXECUTE_READWRITE, UnmapViewOfFile2,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let p = placeholder(3);
        // SAFETY: a section's block in place of the first placeholder.
        let view = unsafe {
            let section =
                CreateFileMappingW(-1isize as _, std::ptr::null(), PAGE_READWRITE, 0, BLOCK as u32, std::ptr::null());
            assert!(!section.is_null());
            MapViewOfFile3(
                section,
                GetCurrentProcess(),
                p as *const _,
                0,
                BLOCK,
                MEM_REPLACE_PLACEHOLDER,
                PAGE_READWRITE,
                std::ptr::null_mut(),
                0,
            )
        };
        assert_eq!(view.Value as usize, p);
        // One block guarded, two absent.
        assert_eq!(guard(p, p + 3 * BLOCK).map(|w| w.len()), Some(3));
        // Not told of what comes: the view goes, code is there; and private
        // memory in the holes.
        // SAFETY: our view.
        assert_ne!(unsafe { UnmapViewOfFile2(GetCurrentProcess(), view, MEM_PRESERVE_PLACEHOLDER) }, 0);
        private_at(p, PAGE_EXECUTE_READ);
        private_at(p + BLOCK, PAGE_READWRITE);
        private_at(p + 2 * BLOCK, PAGE_EXECUTE_READWRITE);
        // (The runtime's allocations it tells of, or the holes stay known.)
        title_memory_allocated(p + BLOCK, 2 * BLOCK);
        let as_made = || {
            assert_eq!(protection(p), PAGE_EXECUTE_READ);
            assert_eq!(protection(p + BLOCK), PAGE_READWRITE);
            assert_eq!(protection(p + 2 * BLOCK), PAGE_EXECUTE_READWRITE);
        };
        let holes = [p / PAGE + 1, p / PAGE + 2];
        for _ in 0..2 {
            let written = guard(p, p + 3 * BLOCK).expect("as a view");
            assert!(holes.iter().all(|page| written.contains(page)), "copied every time");
            as_made();
            let g = guards();
            assert!(holes.iter().all(|&block| !g.held.contains(block) && !g.absent.contains(block)));
        }
        writing(p, BLOCK);
        as_made();
        title_memory_unmapping(p, 3 * BLOCK);
        // SAFETY: our allocations.
        unsafe {
            for block in 0..3 {
                VirtualFree((p + block * BLOCK) as *mut _, 0, MEM_RELEASE);
            }
        }
    }

    /// Memory the title frees leaves no note of its blocks, whether it names
    /// its length or the allocation.
    #[test]
    fn freed_memory_leaves_no_notes() {
        let p = placeholder(3);
        let noted = |block: usize| {
            let g = guards();
            let block = p / BLOCK + block;
            g.protected.contains(block) || g.clean.contains(block) || g.absent.contains(block)
        };
        assert!(guard(p, p + 3 * BLOCK).is_some());
        assert!(noted(0) && noted(1) && noted(2));
        // The middle allocation.
        title_memory_freed(p + BLOCK, 0);
        assert!(noted(0) && !noted(1) && noted(2));
        title_memory_freed(p, BLOCK);
        assert!(!noted(0) && noted(2));
        // Nothing noted there: nothing to do, and nothing beside it.
        title_memory_freed(p + BLOCK, 0);
        assert!(noted(2));
        title_memory_freed(p + 2 * BLOCK, 0);
        assert!(!noted(2));
        // SAFETY: our placeholders.
        unsafe {
            for block in 0..3 {
                VirtualFree((p + block * BLOCK) as *mut _, 0, MEM_RELEASE);
            }
        }
    }

    /// `map_decouple` (every level): memory the title frees leaves no note
    /// of its blocks, as [`freed_memory_leaves_no_notes`] with the switch
    /// off.
    #[test]
    fn freed_memory_leaves_no_notes_at_every_decouple_level() {
        for level in [0u8, 1, 2] {
            map_decouple_here(Some(level));
            let p = placeholder(3);
            let noted = |block: usize| {
                let g = guards();
                let block = p / BLOCK + block;
                g.protected.contains(block) || g.clean.contains(block) || g.absent.contains(block)
            };
            assert!(guard(p, p + 3 * BLOCK).is_some());
            assert!(noted(0) && noted(1) && noted(2), "level {level}");
            title_memory_freed(p + BLOCK, 0);
            assert!(noted(0) && !noted(1) && noted(2), "level {level}");
            title_memory_freed(p, BLOCK);
            assert!(!noted(0) && noted(2), "level {level}");
            title_memory_freed(p + BLOCK, 0);
            assert!(noted(2), "level {level}");
            title_memory_freed(p + 2 * BLOCK, 0);
            assert!(!noted(2), "level {level}");
            // SAFETY: our placeholders.
            unsafe {
                for block in 0..3 {
                    VirtualFree((p + block * BLOCK) as *mut _, 0, MEM_RELEASE);
                }
            }
        }
        map_decouple_here(None);
    }

    /// The walk made before the lock tells what the walk under it told:
    /// [`end_within`] is [`allocation_end`] for every place, in an
    /// allocation of several regions, before it, after it, and with no
    /// allocation at `at`.
    #[test]
    fn the_walk_before_the_lock_ends_where_the_one_under_it_did() {
        // SAFETY: fresh memory of ours: four blocks reserved, the first and
        // the last two committed (three regions), and one block after.
        let q = unsafe { VirtualAlloc(std::ptr::null(), 5 * BLOCK, MEM_RESERVE, PAGE_READWRITE) } as usize;
        assert_ne!(q, 0);
        // SAFETY: ours; freed and reserved again as two allocations.
        unsafe {
            VirtualFree(q as *mut _, 0, MEM_RELEASE);
            assert_eq!(VirtualAlloc(q as *const _, 4 * BLOCK, MEM_RESERVE, PAGE_READWRITE) as usize, q);
            assert!(!VirtualAlloc(q as *const _, BLOCK, MEM_COMMIT, PAGE_READWRITE).is_null());
            assert!(!VirtualAlloc((q + 2 * BLOCK) as *const _, 2 * BLOCK, MEM_COMMIT, PAGE_READWRITE).is_null());
        }
        let whole = allocation_end(q, q);
        assert_eq!(whole, q + 4 * BLOCK);
        for inside in [0, 1, BLOCK, BLOCK + 8, 2 * BLOCK, 4 * BLOCK - 1, 4 * BLOCK, 5 * BLOCK, 9 * BLOCK] {
            assert_eq!(end_within(q, whole, q + inside), allocation_end(q, q + inside), "{inside:#x}");
        }
        assert_eq!(end_within(q, whole, q - BLOCK), allocation_end(q, q - BLOCK));
        // Not an allocation's base: the end is `at` either way.
        let not = q + BLOCK;
        let none = allocation_end(not, not);
        assert_eq!(none, not);
        for inside in [0, BLOCK, 2 * BLOCK] {
            assert_eq!(end_within(not, none, not + inside), allocation_end(not, not + inside), "{inside:#x}");
        }
        // SAFETY: our reservation.
        unsafe { VirtualFree(q as *mut _, 0, MEM_RELEASE) };
    }

    /// `map_decouple` on: a free with no length walks the allocation's
    /// regions before it takes the guards' lock, never under it. Off: the
    /// walk to the noted block's end is under the lock, as before.
    #[test]
    fn whole_free_walks_outside_the_guards() {
        for level in [0u8, 1, 2] {
            map_decouple_here(Some(level));
            let p = placeholder(3);
            assert!(guard(p, p + 3 * BLOCK).is_some());
            WALKS.with(|w| w.borrow_mut().clear());
            title_memory_freed(p + BLOCK, 0);
            let walks = WALKS.with(|w| w.take());
            if level == 0 {
                assert!(walks.iter().any(|&held| held > 0), "off: under the lock {walks:?}");
            } else {
                assert!(!walks.is_empty() && walks.iter().all(|&held| held == 0), "level {level}: {walks:?}");
            }
            assert_eq!(IN_GUARDS.get(), 0);
            title_memory_freed(p, 0);
            title_memory_freed(p + 2 * BLOCK, 0);
            // SAFETY: our placeholders.
            unsafe {
                for block in 0..3 {
                    VirtualFree((p + block * BLOCK) as *mut _, 0, MEM_RELEASE);
                }
            }
        }
        map_decouple_here(None);
    }

    /// [`urgent_guards`] marks this thread only at `map_decouple=2`, nests,
    /// and gives the mark back when dropped.
    #[test]
    fn urgent_guards_only_at_level_two() {
        for level in [0u8, 1] {
            map_decouple_here(Some(level));
            let _u = urgent_guards();
            assert!(!URGENT.get(), "level {level}");
        }
        map_decouple_here(Some(2));
        {
            let _u = urgent_guards();
            assert!(URGENT.get());
            {
                let _again = urgent_guards();
                assert!(URGENT.get());
            }
            assert!(URGENT.get());
            drop(guards());
        }
        assert!(!URGENT.get());
        map_decouple_here(None);
    }

    /// `map_decouple=2`: eight threads take and let go of the guards' lock
    /// as fast as they can; an urgent taker (a mapping call's notices, a
    /// kernel write) still gets it within a few milliseconds every time.
    #[test]
    fn an_urgent_taker_is_not_starved_by_spinners() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};
        let stop = Arc::new(AtomicBool::new(false));
        let hammers: Vec<_> = (0..8)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    let mut takes = 0u64;
                    while !stop.load(Ordering::Relaxed) {
                        let g = guards();
                        let held = Instant::now();
                        while held.elapsed() < Duration::from_micros(20) {
                            std::hint::spin_loop();
                        }
                        drop(g);
                        takes += 1;
                    }
                    takes
                })
            })
            .collect();
        std::thread::sleep(Duration::from_millis(20));
        map_decouple_here(Some(2));
        let urgent = urgent_guards();
        let mut waits: Vec<Duration> = (0..1000)
            .map(|_| {
                let asked = Instant::now();
                let g = guards();
                let waited = asked.elapsed();
                drop(g);
                let free = Instant::now();
                while free.elapsed() < Duration::from_micros(50) {
                    std::hint::spin_loop();
                }
                waited
            })
            .collect();
        drop(urgent);
        map_decouple_here(None);
        stop.store(true, Ordering::Relaxed);
        let takes: u64 = hammers.into_iter().map(|h| h.join().unwrap()).sum();
        assert!(takes > 1000, "the others took it too: {takes}");
        waits.sort();
        let (p99, longest) = (waits[989], waits[999]);
        assert_eq!(URGENT_WAITERS.load(Ordering::SeqCst), 0);
        // (Other tests of this process take the lock too, some for longer:
        // the longest is bounded loosely, the 99th of 100 tightly.)
        assert!(p99 < Duration::from_millis(5), "p99 {p99:?}, longest {longest:?}");
        assert!(longest < Duration::from_millis(100), "p99 {p99:?}, longest {longest:?}");
    }

    /// What a submission's standing asking holds is as old as that asking:
    /// a take of what was written up to now (the heaps' rounds with
    /// `VICTORY_HEAP_TICKET`) finds a write made after it.
    #[test]
    fn a_take_of_now_does_not_go_by_a_standing_asking() {
        // SAFETY: a fresh write-watched allocation, freed at the end.
        let p = unsafe {
            VirtualAlloc(std::ptr::null(), 2 * PAGE, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE)
        } as usize;
        assert_ne!(p, 0);
        let tracked = track(p, 2 * PAGE, false).expect("watched");
        tracked.take(p, p + 2 * PAGE);
        let mut seen = false;
        // (Another test may end a standing asking meanwhile: again.)
        for _ in 0..100 {
            ask_once(&[(p, p + 2 * PAGE)]);
            // SAFETY: committed pages of ours.
            unsafe { ((p + PAGE + 8) as *mut u8).write_volatile(1) };
            let standing = asked(p, p + 2 * PAGE).is_some();
            let old = tracked.take(p, p + 2 * PAGE);
            let now = tracked.take_now(p, p + 2 * PAGE);
            let still = asked(p, p + 2 * PAGE).is_some();
            ask_once_end();
            let has = |r: &[(usize, usize)]| r.iter().any(|&(a, b)| a <= p + PAGE + 8 && p + PAGE + 8 < b);
            // (Another test may end the standing asking in between: then
            // the first take asks the kernel itself, and this round says
            // nothing.)
            if standing && still {
                assert!(has(&now), "a take of now missed the write: {now:?}");
                // What the heaps' rounds took before (`take`): the standing
                // asking, older than the write, said nothing was written.
                assert!(!has(&old), "a take that goes by the asking that stands: {old:?}");
                seen = true;
                break;
            }
        }
        assert!(seen, "the asking never stood");
        // SAFETY: our allocation.
        unsafe { VirtualFree(p as *mut _, 0, MEM_RELEASE) };
    }

    /// VICTORY_DESC_MIRROR_CAP: a heap asked about only up to the slots that
    /// have host counterparts (`crate::descriptor::poll_end`) loses nothing:
    /// a write past that, made later, is found by the ask that reaches it once
    /// the mirror is longer, whether it was written before or after the short
    /// ask. The control: a whole-range ask clipped afterwards (what the
    /// cap replaces) has used the write up, so the test can fail.
    #[test]
    fn a_capped_poll_keeps_the_writes_past_the_cap_for_a_longer_one() {
        const STEP: u64 = 32;
        let alloc = || {
            // SAFETY: a fresh write-watched allocation, freed by the caller.
            let p = unsafe {
                VirtualAlloc(std::ptr::null(), 4 * PAGE, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE)
            } as usize;
            assert_ne!(p, 0);
            p
        };
        let write = |at: usize| unsafe { (at as *mut u8).write_volatile(1) };
        let has = |r: &[(usize, usize)], at: usize| r.iter().any(|&(a, b)| a <= at && at < b);
        let (p, q) = (alloc(), alloc());
        let tracked = track(p, 4 * PAGE, false).expect("watched");
        // Slots up to one and a half pages in (not a page edge: the page of the cap is cut).
        let mirrored = (PAGE as u64 + PAGE as u64 / 2) / STEP;
        let (start, end) = (p as u64, (p + 4 * PAGE) as u64);
        let cap = crate::descriptor::poll_end(true, start, end, STEP, mirrored as u32) as usize;
        assert_eq!(cap, p + PAGE + PAGE / 2);
        assert_eq!(crate::descriptor::poll_end(false, start, end, STEP, mirrored as u32), end, "off: the whole heap");
        assert_eq!(crate::descriptor::poll_end(true, start, end, STEP, u32::MAX), end, "never past the heap");
        tracked.take_now(p, p + 4 * PAGE);
        // Before the first capped poll: a write inside the cap, one in the cap's page past it, one far past.
        write(p + 8);
        write(p + PAGE + PAGE / 2 + 16);
        write(p + 3 * PAGE + 24);
        let capped = tracked.take_now(p, cap);
        assert!(has(&capped, p + 8), "inside the cap: found {capped:?}");
        assert!(!has(&capped, p + PAGE + PAGE / 2 + 16) && !has(&capped, p + 3 * PAGE + 24), "past the cap: not asked {capped:?}");
        // The title writes past the cap later, still (its own later write).
        write(p + 2 * PAGE + 40);
        let again = tracked.take_now(p, cap);
        assert!(!has(&again, p + 2 * PAGE + 40) && !has(&again, p + 3 * PAGE + 24), "{again:?}");
        // The mirror grows to the whole heap: everything written past the cap is found.
        let grown = tracked.take_now(p, p + 4 * PAGE);
        for at in [p + PAGE + PAGE / 2 + 16, p + 2 * PAGE + 40, p + 3 * PAGE + 24] {
            assert!(has(&grown, at), "a write past the cap was lost: {at:#x} not in {grown:?}");
        }
        assert!(!has(&grown, p + 8), "what was taken is not taken twice");
        // Alias: a second tracker of the same memory (a heap over the same range) sees all of it itself.
        let alias = track(p, 4 * PAGE, false).expect("watched");
        write(p + 3 * PAGE + 32);
        assert!(has(&alias.take_now(p, p + 4 * PAGE), p + 3 * PAGE + 32));
        assert!(has(&tracked.take_now(p, p + 4 * PAGE), p + 3 * PAGE + 32), "the first tracker saw it too");
        // The control: the whole range asked, then clipped to the cap, uses the write up.
        let clipped = track(q, 4 * PAGE, false).expect("watched");
        clipped.take_now(q, q + 4 * PAGE);
        write(q + 3 * PAGE + 24);
        let all = clipped.take_now(q, q + 4 * PAGE);
        assert!(has(&all, q + 3 * PAGE + 24));
        let later = clipped.take_now(q, q + 4 * PAGE);
        assert!(!has(&later, q + 3 * PAGE + 24), "control: a whole ask takes the write; clipping it afterwards loses it");
        // SAFETY: our allocations.
        unsafe {
            VirtualFree(p as *mut _, 0, MEM_RELEASE);
            VirtualFree(q as *mut _, 0, MEM_RELEASE);
        }
    }

    /// Under a standing asking [`ask_ahead`] asks nothing, whether it looks
    /// for the asking first or last: a range the asking does not hold is
    /// still left to `writes`, and its write is found there.
    #[test]
    fn nothing_is_asked_ahead_under_a_standing_asking() {
        for mode in [1u8, 2] {
            KEPT_FIRST_IN_TEST.set(mode);
            // SAFETY: a fresh write-watched allocation, freed at the end.
            let p = unsafe {
                VirtualAlloc(std::ptr::null(), 2 * PAGE, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE)
            } as usize;
            assert_ne!(p, 0);
            let mut seen = false;
            // (Another test may end a standing asking meanwhile: again.)
            for _ in 0..100 {
                ask_once(&[(p, p + PAGE)]);
                // SAFETY: committed pages of ours.
                unsafe { ((p + PAGE + 8) as *mut u8).write_volatile(1) };
                let standing = asked(p, p + PAGE).is_some();
                ask_ahead(&[(p, p + PAGE), (p + PAGE, p + 2 * PAGE)]);
                let left = asked(p + PAGE, p + 2 * PAGE).is_none();
                let still = asked(p, p + PAGE).is_some();
                let (now, found) = writes(p + PAGE, p + 2 * PAGE, false).expect("watched");
                ask_once_end();
                if standing && still {
                    assert!(left, "asked ahead under a standing asking, mode {mode}");
                    assert!(found.contains(&(p / PAGE + 1, now)), "the write is found by writes, mode {mode}: {found:?}");
                    seen = true;
                    break;
                }
            }
            assert!(seen, "the asking never stood, mode {mode}");
            // SAFETY: our allocation.
            unsafe { VirtualFree(p as *mut _, 0, MEM_RELEASE) };
        }
        KEPT_FIRST_IN_TEST.set(0);
    }

    /// The ranges a submission's asking stands for are found by halving:
    /// one that holds the range, never two that only touch.
    #[test]
    fn standing_ranges_are_found_in_order() {
        let ahead = disjoint(vec![(30, 40), (10, 20), (20, 25), (12, 18), (39, 50)]);
        assert_eq!(ahead, [(10, 20), (20, 25), (30, 50)]);
        assert!(covers(&ahead, 10, 20));
        assert!(covers(&ahead, 12, 13));
        assert!(covers(&ahead, 20, 25));
        assert!(!covers(&ahead, 15, 22), "across two that touch");
        assert!(covers(&ahead, 35, 50));
        assert!(!covers(&ahead, 25, 31));
        assert!(!covers(&ahead, 5, 11));
        assert!(!covers(&ahead, 49, 51));
        assert!(!covers(&[], 1, 2));
    }

    /// A submission's one asking made by the thread beside it
    /// (`VICTORY_ASK_BESIDE`) finds what was written and stands for its
    /// ranges, and for what is asked after it ([`ask_also`]) too.
    #[test]
    fn an_asking_made_beside_stands_with_what_is_asked_after_it() {
        asking_beside_stands(|_, second| ask_also(&[second]));
    }

    #[test]
    fn ask_first_completes_uncovered_ranges_and_leaves_full_coverage_standing() {
        asking_beside_stands(|first, second| {
            let before = asked(first.0, first.1).map(|(stamp, _)| stamp);
            ask_uncovered(&[first]);
            if let (Some(before), Some((after, _))) = (before, asked(first.0, first.1)) {
                assert_eq!(before, after);
            }
            ask_uncovered(&[first, second]);
        });
    }

    fn asking_beside_stands(complete: impl Fn((usize, usize), (usize, usize))) {
        // SAFETY: fresh write-watched allocations, freed at the end.
        let alloc = || unsafe {
            VirtualAlloc(std::ptr::null(), 2 * PAGE, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE)
        } as usize;
        let (p, q) = (alloc(), alloc());
        assert!(p != 0 && q != 0);
        let (first, second) = ((p, p + 2 * PAGE), (q, q + 2 * PAGE));
        // (Another test may end a standing asking meanwhile: again.)
        let mut stood = false;
        for _ in 0..100 {
            // SAFETY: committed pages of ours.
            unsafe {
                ((p + 8) as *mut u8).write_volatile(1);
                ((q + PAGE + 8) as *mut u8).write_volatile(1);
            }
            let before = ASKED.load(std::sync::atomic::Ordering::Relaxed);
            let asking = AskBeside::start(vec![first]).expect("the asking thread");
            assert!(asking.end());
            let p_known = asked(first.0, first.1).is_some();
            complete(first, second);
            let both = asked(first.0, first.1).zip(asked(second.0, second.1));
            ask_once_end();
            let noted = |page: usize| noted_at(page).is_some_and(|at| at > before);
            assert!(noted(p / PAGE), "the write beside was not found");
            if p_known && both.is_some() {
                assert!(noted(q / PAGE + 1), "the write asked after was not found");
                let ((p_at, _), (q_at, _)) = both.unwrap();
                assert_eq!(p_at, q_at, "both stand under one number");
                stood = true;
                break;
            }
        }
        assert!(stood, "the asking never stood");
        // SAFETY: our allocations.
        unsafe {
            VirtualFree(p as *mut _, 0, MEM_RELEASE);
            VirtualFree(q as *mut _, 0, MEM_RELEASE);
        }
    }

    /// A write between another thread's asking about a range and the second
    /// part of a submission's one asking is later than what that thread
    /// copied.
    #[test]
    fn the_rest_of_the_one_asking_has_a_number_of_its_own() {
        // SAFETY: a fresh write-watched allocation, freed at the end.
        let p = unsafe {
            VirtualAlloc(std::ptr::null(), 4 * PAGE, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE)
        } as usize;
        assert_ne!(p, 0);
        // One range: `ask_ahead` leaves it.
        let ranges = [(p, p + 4 * PAGE)];
        ask_ahead(&ranges);
        let (copied, _) = writes(p, p + 4 * PAGE, false).expect("watched");
        // SAFETY: committed pages of ours.
        unsafe { ((p + PAGE) as *mut u8).write_volatile(1) };
        ask_rest(&ranges);
        let last = noted_at(p / PAGE + 1);
        ask_once_end();
        assert!(last.is_some_and(|last| last > copied), "{last:?} is not after {copied}");
        // SAFETY: our allocation.
        unsafe { VirtualFree(p as *mut _, 0, MEM_RELEASE) };
    }

    /// The runtime maps a view and then tells us; a copy's refresh on another
    /// thread can guard it in between. Told, it is the title's to write: a
    /// block left read-only and forgotten would be an access violation in
    /// title code.
    #[test]
    fn a_block_guarded_before_we_were_told_of_its_view_can_be_written() {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile, UnmapViewOfFile,
        };
        // SAFETY: a pagefile section of two blocks, mapped read-write; the
        // view holds it.
        let view = unsafe {
            let section = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                (2 * BLOCK) as u32,
                std::ptr::null(),
            );
            assert!(!section.is_null());
            let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, 2 * BLOCK);
            CloseHandle(section);
            view
        };
        let at = view.Value as usize;
        assert_ne!(at, 0);
        // The refresh, then the runtime's word.
        assert!(guard(at, at + 2 * BLOCK).is_some());
        assert!(!writable(at) && !writable(at + BLOCK));
        title_memory_remapped(at, 2 * BLOCK);
        assert!(writable(at) && writable(at + BLOCK));
        // SAFETY: inside the view; a fault would end the process.
        unsafe { ((at + 8) as *mut u8).write_volatile(1) };
        // Looked at again as new, and guarded again.
        assert_eq!(
            guard(at, at + 2 * BLOCK),
            Some((at / PAGE..at / PAGE + 2).collect())
        );
        assert!(!writable(at));
        title_memory_unmapping(at, 2 * BLOCK);
        // SAFETY: our view.
        unsafe { UnmapViewOfFile(view) };
    }

    #[test]
    fn writes_in_partly_committed_view_blocks_are_reported() {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
            SEC_RESERVE, UnmapViewOfFile,
        };

        const SIZE: usize = 3 * BLOCK;
        struct View(MEMORY_MAPPED_VIEW_ADDRESS);
        impl Drop for View {
            fn drop(&mut self) {
                title_memory_unmapping(self.0.Value as usize, SIZE);
                // SAFETY: our view is still mapped.
                unsafe { UnmapViewOfFile(self.0) };
            }
        }
        // SAFETY: a new reserved pagefile section. The view holds its own
        // reference after we close the handle, including on assertion failure.
        let view = unsafe {
            let section = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE | SEC_RESERVE,
                0,
                SIZE as u32,
                std::ptr::null(),
            );
            assert!(!section.is_null());
            let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, SIZE);
            CloseHandle(section);
            assert!(!view.Value.is_null());
            View(view)
        };
        let start = view.0.Value as usize;
        let commit = |at: usize, len| {
            // SAFETY: these pages belong to our reserved view.
            let committed = unsafe { VirtualAlloc(at as _, len, MEM_COMMIT, PAGE_READWRITE) };
            assert_eq!(committed as usize, at);
        };
        let early = start + BLOCK + 3 * KERNEL_PAGE;
        let late = start + 2 * BLOCK + 3 * KERNEL_PAGE;
        commit(start, BLOCK);
        commit(early, KERNEL_PAGE);
        let refresh = || guard(start, start + SIZE).unwrap();
        assert_eq!(refresh(), [start / PAGE, early / PAGE, late / PAGE]);
        // The last block is still entirely reserved.
        assert!(!refresh().contains(&(late / PAGE)));

        commit(late, KERNEL_PAGE); // Ordinary commit, without a runtime mapping notification.
        for at in [early, late] {
            assert!(writable(at));
            // SAFETY: each address is inside its committed read-write page.
            unsafe { (at as *mut u8).write_volatile(1) };
        }
        assert_eq!(refresh(), [early / PAGE, late / PAGE]);
    }

    /// A range of view memory whose first block is not mapped is a view
    /// all the same: its blocks are reported once, then the ones written
    /// or mapped since.
    #[test]
    fn a_range_that_begins_in_an_unmapped_block_is_guarded() {
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, MEM_PRESERVE_PLACEHOLDER, MEM_REPLACE_PLACEHOLDER,
            MEM_RESERVE_PLACEHOLDER, MapViewOfFile3, PAGE_NOACCESS, UnmapViewOfFile2,
            VirtualAlloc2,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: a fresh placeholder of three blocks and a pagefile
        // section of three; the middle block is mapped first.
        let (p, section) = unsafe {
            let p = VirtualAlloc2(
                GetCurrentProcess(),
                std::ptr::null(),
                3 * BLOCK,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
                PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            ) as usize;
            assert_ne!(p, 0);
            let section = CreateFileMappingW(
                -1isize as _,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                (3 * BLOCK) as u32,
                std::ptr::null(),
            );
            assert!(!section.is_null());
            (p, section)
        };
        let map = |block: usize| {
            // SAFETY: splits the placeholder at the block and maps the
            // section's block there.
            let view = unsafe {
                VirtualFree(
                    (p + block * BLOCK) as *mut _,
                    BLOCK,
                    MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER,
                );
                MapViewOfFile3(
                    section,
                    GetCurrentProcess(),
                    (p + block * BLOCK) as *const _,
                    (block * BLOCK) as u64,
                    BLOCK,
                    MEM_REPLACE_PLACEHOLDER,
                    PAGE_READWRITE,
                    std::ptr::null_mut(),
                    0,
                )
            };
            assert_eq!(view.Value as usize, p + block * BLOCK);
            view
        };
        let pages = |block: usize| (p + block * BLOCK) / PAGE..(p + (block + 1) * BLOCK) / PAGE;
        let all: Vec<usize> = (0..3).flat_map(pages).collect();
        // Nothing mapped at all: a view with every block absent.
        assert!(is_view(p, p + 3 * BLOCK));
        let middle = map(1);
        title_memory_remapped(p + BLOCK, BLOCK);
        // The range begins in the placeholder, its middle block is a view.
        assert!(is_view(p, p + 3 * BLOCK));
        assert_eq!(guard(p, p + 3 * BLOCK), Some(all));
        assert_eq!(guard(p, p + 3 * BLOCK), Some(Vec::new()), "nothing written since");
        // SAFETY: inside the mapped middle block.
        unsafe { ((p + BLOCK + 8) as *mut u8).write_volatile(1) };
        assert_eq!(guard(p, p + 3 * BLOCK), Some(pages(1).collect()));
        let first = map(0);
        title_memory_remapped(p, BLOCK);
        assert_eq!(guard(p, p + 3 * BLOCK), Some(pages(0).collect()));
        assert_eq!(guard(p, p + 3 * BLOCK), Some(Vec::new()));
        // Memory of ours that is no view stays none.
        let mut local = [0u8; 16];
        let at = local.as_mut_ptr() as usize;
        assert!(!is_view(at, at + local.len()));
        title_memory_unmapping(p, 3 * BLOCK);
        // SAFETY: our views and placeholder.
        unsafe {
            UnmapViewOfFile2(GetCurrentProcess(), first, MEM_PRESERVE_PLACEHOLDER);
            UnmapViewOfFile2(GetCurrentProcess(), middle, MEM_PRESERVE_PLACEHOLDER);
            for block in 0..3 {
                VirtualFree((p + block * BLOCK) as *mut _, 0, MEM_RELEASE);
            }
            windows_sys::Win32::Foundation::CloseHandle(section);
        }
    }

    /// Blocks of a placeholder between views are reported once, then not
    /// again (they cannot be guarded) until the runtime maps them.
    #[test]
    fn unmapped_blocks_are_reported_once_until_mapped() {
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, MEM_PRESERVE_PLACEHOLDER, MEM_REPLACE_PLACEHOLDER,
            MEM_RESERVE_PLACEHOLDER, MapViewOfFile3, PAGE_NOACCESS, UnmapViewOfFile2,
            VirtualAlloc2,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: a fresh placeholder of three blocks and a pagefile
        // section of two; block 0 shows the section's first block, as the
        // runtime maps physical pages.
        let (p, section) = unsafe {
            let p = VirtualAlloc2(
                GetCurrentProcess(),
                std::ptr::null(),
                3 * BLOCK,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
                PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            ) as usize;
            assert_ne!(p, 0);
            let section = CreateFileMappingW(
                -1isize as _,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                (2 * BLOCK) as u32,
                std::ptr::null(),
            );
            assert!(!section.is_null());
            (p, section)
        };
        let map = |block: usize| {
            // SAFETY: splits the placeholder at the block and maps the
            // section's block there.
            let view = unsafe {
                VirtualFree(
                    (p + block * BLOCK) as *mut _,
                    BLOCK,
                    MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER,
                );
                MapViewOfFile3(
                    section,
                    GetCurrentProcess(),
                    (p + block * BLOCK) as *const _,
                    (block * BLOCK) as u64,
                    BLOCK,
                    MEM_REPLACE_PLACEHOLDER,
                    PAGE_READWRITE,
                    std::ptr::null_mut(),
                    0,
                )
            };
            assert_eq!(view.Value as usize, p + block * BLOCK);
            view
        };
        let first = map(0);
        let pages = |block: usize| (p + block * BLOCK) / PAGE..(p + (block + 1) * BLOCK) / PAGE;
        let all: Vec<usize> = (0..3).flat_map(pages).collect();
        assert_eq!(guard(p, p + 3 * BLOCK), Some(all));
        assert_eq!(
            guard(p, p + 3 * BLOCK),
            Some(Vec::new()),
            "nothing written since"
        );
        let second = map(1);
        title_memory_remapped(p + BLOCK, BLOCK);
        assert_eq!(guard(p, p + 3 * BLOCK), Some(pages(1).collect()));
        assert_eq!(guard(p, p + 3 * BLOCK), Some(Vec::new()));
        title_memory_unmapping(p, 3 * BLOCK);
        // SAFETY: our views and placeholder.
        unsafe {
            UnmapViewOfFile2(GetCurrentProcess(), first, MEM_PRESERVE_PLACEHOLDER);
            UnmapViewOfFile2(GetCurrentProcess(), second, MEM_PRESERVE_PLACEHOLDER);
            for block in 0..3 {
                VirtualFree((p + block * BLOCK) as *mut _, 0, MEM_RELEASE);
            }
            windows_sys::Win32::Foundation::CloseHandle(section);
        }
    }

    /// A pagefile section mapped twice: two views of the same physical
    /// pages, the second left for the test; the section handle, the two
    /// addresses.
    fn two_views(bytes: usize) -> (usize, usize, usize) {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile,
        };
        // SAFETY: a fresh pagefile section, mapped twice; the views keep
        // the section alive and the handle is closed by the caller.
        unsafe {
            let section = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                bytes as u32,
                std::ptr::null(),
            );
            assert!(!section.is_null());
            let one = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, bytes).Value as usize;
            let two = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, bytes).Value as usize;
            assert_ne!(one, 0);
            assert_ne!(two, 0);
            crate::inplace::title_memory_view(one, bytes, section as usize, 0);
            crate::inplace::title_memory_view(two, bytes, section as usize, 0);
            (section as usize, one, two)
        }
    }

    /// `VICTORY_GUARD_SHARDED` (must fail without it): a range spanning two
    /// 4 MiB stripes is guarded whole, each stripe by its own lock, and a
    /// write to each is seen by the asking of that stripe. A stripe that
    /// split a run (or was left out) would leave one block writable, and its
    /// write unseen.
    #[test]
    fn a_range_across_two_stripes_is_guarded_at_both() {
        const SIZE: usize = 65 * BLOCK;
        let (section, one, two) = two_views(SIZE);
        GUARD_SHARDED_HERE.with(|on| on.set(Some(true)));
        assert_ne!(vp_stripe_of(one / BLOCK), vp_stripe_of(one / BLOCK + 64), "two stripes");
        assert_eq!(guard(one, one + BLOCK), Some(vec![one / PAGE]));
        assert_eq!(guard(one + 64 * BLOCK, one + 65 * BLOCK), Some(vec![(one + 64 * BLOCK) / PAGE]));
        // Both views of both blocks are read-only (the same pages).
        assert!(!writable(one) && !writable(two));
        assert!(!writable(one + 64 * BLOCK) && !writable(two + 64 * BLOCK));
        // SAFETY: read-write once the handler opens them.
        unsafe {
            ((one + 8) as *mut u8).write(1);
            ((one + 64 * BLOCK + 8) as *mut u8).write(2);
        }
        // Each asking sees what was written in its own stripe.
        assert_eq!(guard(one, one + BLOCK), Some(vec![one / PAGE]));
        assert_eq!(guard(one + 64 * BLOCK, one + 65 * BLOCK), Some(vec![(one + 64 * BLOCK) / PAGE]));
        GUARD_SHARDED_HERE.with(|on| on.set(None));
        drop_views(section, &[one, two], SIZE);
    }

    /// `VICTORY_LOCK_TRIM` (must fail without the `ARMING` bit): a block an
    /// asking is arming, whose `PROTECTED` bit was cleared by a change that
    /// failed before its notes settled, is still opened by a write told
    /// there. A fast path that looked at `PROTECTED` alone would skip it and
    /// the write would be lost.
    #[test]
    fn the_lock_trim_fast_path_does_not_skip_a_block_being_armed() {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile};
        // SAFETY: a fresh pagefile section mapped once; closed by `drop_views`.
        let (section, view) = unsafe {
            let section = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, BLOCK as u32, std::ptr::null());
            assert!(!section.is_null());
            let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, BLOCK).Value as usize;
            assert_ne!(view, 0);
            crate::inplace::title_memory_view(view, BLOCK, section as usize, 0);
            (section as usize, view)
        };
        let block = view / BLOCK;
        assert!(guard(view, view + BLOCK).is_some());
        {
            let mut g = guards();
            // What is left the moment an arming's change fails, before its
            // notes are settled: `ARMING` set, `PROTECTED` clear, still
            // `protected`.
            g.clean.remove(block);
            PUBLISHED.clear(block);
            PROTECTED.clear(block);
            ARMING.set(block);
            g.arming.insert(block);
        }
        LOCK_TRIM_HERE.with(|on| on.set(Some(true)));
        title_memory_written(view, BLOCK, true);
        assert!(!PROTECTED.any(block, block + 1) && writable(view), "a block being armed is opened");
        {
            let mut g = guards();
            g.arming.remove(block);
            g.disturbed.remove(block);
            ARMING.clear(block);
        }
        LOCK_TRIM_HERE.with(|on| on.set(None));
        drop_views(section, &[view], BLOCK);
    }

    /// A guarded block no other view shows is opened by itself, and one that
    /// is not guarded is left alone (Vice-Tay #101: no list gathered).
    #[test]
    fn a_lone_guarded_block_opens_alone() {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile};
        const SIZE: usize = 2 * BLOCK;
        // SAFETY: a fresh pagefile section mapped once; closed by `drop_views`.
        let (section, view) = unsafe {
            let section = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, SIZE as u32, std::ptr::null());
            assert!(!section.is_null());
            let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, SIZE).Value as usize;
            assert_ne!(view, 0);
            crate::inplace::title_memory_view(view, SIZE, section as usize, 0);
            (section as usize, view)
        };
        assert!(guard(view, view + SIZE).is_some());
        assert!(!writable(view) && !writable(view + BLOCK));
        {
            let mut g = guards();
            assert!(!g.aliased.contains(view / BLOCK + 1));
            assert_eq!(open(&mut g, view + BLOCK + 8, view + BLOCK + 9), 1);
            assert_eq!(open(&mut g, view + BLOCK + 8, view + BLOCK + 9), 0, "open already");
        }
        assert!(writable(view + BLOCK) && !writable(view), "only that block");
        drop_views(section, &[view], SIZE);
    }

    /// With [`guard_lock_split`]: a fault on a lone guarded block opens it
    /// outside the lock; while that is under way the block is told as
    /// written and not guarded again, a kernel write waits for it, and once
    /// it is done the next asking guards it as before.
    #[test]
    fn a_block_opened_outside_the_lock_is_not_guarded_again_before_it_is_writable() {
        opened_outside_the_lock_not_guarded_again(None);
    }

    /// The same with `map_decouple=3` in place of [`guard_lock_split`].
    #[test]
    fn a_block_opened_outside_the_lock_is_not_guarded_again_before_it_is_writable_at_level_3() {
        opened_outside_the_lock_not_guarded_again(Some(3));
    }

    /// `level`: `None` for [`guard_lock_split`] on for the fault, else the
    /// `map_decouple` level of every thread of the test.
    fn opened_outside_the_lock_not_guarded_again(level: Option<u8>) {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile};
        const SIZE: usize = 2 * BLOCK;
        // SAFETY: a fresh pagefile section mapped once; closed by `drop_views`.
        let (section, view) = unsafe {
            let section = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, SIZE as u32, std::ptr::null());
            assert!(!section.is_null());
            let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, SIZE).Value as usize;
            assert_ne!(view, 0);
            crate::inplace::title_memory_view(view, SIZE, section as usize, 0);
            (section as usize, view)
        };
        let b = view / BLOCK + 1;
        map_decouple_here(level);
        assert!(guard(view, view + SIZE).is_some());
        assert_eq!(guard(view, view + SIZE), Some(Vec::new()));
        assert!(!writable(view + BLOCK));
        // The note under the lock, the protection not changed yet.
        {
            let mut g = guards();
            assert!(open_alone_here(&g, b));
            open_alone_note(&mut g, b);
            g.opened(b);
        }
        assert!(!writable(view + BLOCK) && PROTECTED.any(b, b + 1) && opening(b));
        // Asked meanwhile: written, and left as it is (not read-only again
        // by our hand, not clean).
        assert_eq!(guard(view, view + SIZE), Some(vec![view / PAGE + 1]));
        {
            let g = guards();
            assert!(!g.protected.contains(b) && !g.clean.contains(b));
        }
        assert_eq!(guard(view, view + SIZE), Some(vec![view / PAGE + 1]), "still written");
        // A kernel write waits until the block is writable.
        let kernel = std::thread::spawn(move || {
            map_decouple_here(level);
            writing(view + BLOCK, 16);
            writable(view + BLOCK)
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!kernel.is_finished(), "the kernel's write waits for the opening");
        open_alone_finish(b);
        assert!(kernel.join().unwrap(), "writable for the kernel");
        assert!(!opening(b) && !PROTECTED.any(b, b + 1));
        // Guarded again by the next asking, and a write faults and is seen.
        assert_eq!(guard(view, view + SIZE), Some(vec![view / PAGE + 1]));
        assert!(!writable(view + BLOCK));
        if level.is_none() {
            GUARD_LOCK_SPLIT_TEST.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        let opens = SPLIT_STATS[SPLIT_OPENS].load(std::sync::atomic::Ordering::Relaxed);
        // SAFETY: our view; the handler opens the block.
        unsafe { ((view + BLOCK + 8) as *mut u8).write(7) };
        assert!(writable(view + BLOCK) && !writable(view));
        assert!(SPLIT_STATS[SPLIT_OPENS].load(std::sync::atomic::Ordering::Relaxed) > opens, "opened outside the lock");
        assert_eq!(guard(view, view + SIZE), Some(vec![view / PAGE + 1]));
        if level.is_none() {
            GUARD_LOCK_SPLIT_TEST.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
        drop_views(section, &[view], SIZE);
        map_decouple_here(None);
    }

    /// The free hook waits for an opening outside the lock, with a length
    /// and without one: the caller frees the memory right after it.
    #[test]
    fn freeing_waits_for_a_block_being_opened_outside_the_lock() {
        freeing_waits_for_an_opening(None);
    }

    /// The same, the freeing thread at `map_decouple=3` (its free walks
    /// before the lock, and its wait sleeps after 20 ms).
    #[test]
    fn freeing_waits_for_a_block_being_opened_outside_the_lock_at_level_3() {
        freeing_waits_for_an_opening(Some(3));
    }

    fn freeing_waits_for_an_opening(level: Option<u8>) {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile};
        const SIZE: usize = 2 * BLOCK;
        for len in [SIZE, 0] {
            // SAFETY: a fresh pagefile section mapped once; closed by `drop_views`.
            let (section, view) = unsafe {
                let section =
                    CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, SIZE as u32, std::ptr::null());
                assert!(!section.is_null());
                let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, SIZE).Value as usize;
                assert_ne!(view, 0);
                crate::inplace::title_memory_view(view, SIZE, section as usize, 0);
                (section as usize, view)
            };
            let b = view / BLOCK + 1;
            assert!(guard(view, view + SIZE).is_some());
            assert_eq!(guard(view, view + SIZE), Some(Vec::new()));
            {
                let mut g = guards();
                assert!(open_alone_here(&g, b));
                open_alone_note(&mut g, b);
                g.opened(b);
            }
            let freeing = std::thread::spawn(move || {
                map_decouple_here(level);
                title_memory_freed(view, len)
            });
            std::thread::sleep(std::time::Duration::from_millis(50));
            let waited = !freeing.is_finished();
            // Before any assertion: other tests wait for openings too.
            open_alone_finish(b);
            freeing.join().unwrap();
            assert!(waited, "the free hook waits for the opening (len {len})");
            assert!(!opening(b) && writable(view + BLOCK));
            drop_views(section, &[view], SIZE);
        }
    }

    /// A fresh pagefile section of `size` bytes mapped once, told as title
    /// memory; closed by `drop_views`.
    fn one_view(size: usize) -> (usize, usize) {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile};
        // SAFETY: a fresh section, mapped once.
        unsafe {
            let section = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, size as u32, std::ptr::null());
            assert!(!section.is_null());
            let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, size).Value as usize;
            assert_ne!(view, 0);
            crate::inplace::title_memory_view(view, size, section as usize, 0);
            (section as usize, view)
        }
    }

    /// `open_unlocked`: a copy's opening of a block guarded alone takes no
    /// lock; the block is writable, told as written by the next asking
    /// (which settles its notes) and not by its bits meanwhile, and guarded
    /// again after that. With the switch off on the thread, the old path.
    #[test]
    fn an_opening_for_writing_outside_the_lock_is_told_and_settled() {
        use std::sync::atomic::Ordering::SeqCst;
        const SIZE: usize = 2 * BLOCK;
        OPEN_UNLOCKED_HERE.set(Some(true));
        let (section, view) = one_view(SIZE);
        let b = view / BLOCK + 1;
        assert!(guard(view, view + SIZE).is_some());
        assert_eq!(guard(view, view + SIZE), Some(Vec::new()));
        assert!(!writable(view + BLOCK) && SOLE.any(b, b + 1), "guarded alone");
        let (taken, opened) = (TAKEN_HERE.get(), OPENS[0].load(SeqCst));
        opened_for_writing(view + BLOCK + 8);
        assert_eq!(TAKEN_HERE.get(), taken, "no take of the guards' lock");
        assert!(OPENS[0].load(SeqCst) > opened);
        assert!(writable(view + BLOCK) && !writable(view), "that block only");
        // (Settled by the next take of the lock, which another test's thread
        // may make first: `UNSETTLED` is not looked at here.)
        assert!(!PROTECTED.any(b, b + 1) && !opening(b) && !SOLE.any(b, b + 1));
        assert!(!published(view + BLOCK, view + SIZE), "not known by its bits");
        // SAFETY: our view, writable.
        unsafe { ((view + BLOCK + 8) as *mut u8).write_volatile(9) };
        // Told by the next asking, which settles it first; guarded again.
        assert_eq!(guard(view, view + SIZE), Some(vec![view / PAGE + 1]));
        assert!(!UNSETTLED.any(b, b + 1));
        assert!(!writable(view + BLOCK) && SOLE.any(b, b + 1), "guarded alone again");
        assert_eq!(guard(view, view + SIZE), Some(Vec::new()));
        // The second time with the switch off: a take of the lock, as before.
        OPEN_UNLOCKED_HERE.set(Some(false));
        let taken = TAKEN_HERE.get();
        opened_for_writing(view + BLOCK + 8);
        assert!(TAKEN_HERE.get() > taken && writable(view + BLOCK));
        assert_eq!(guard(view, view + SIZE), Some(vec![view / PAGE + 1]));
        OPEN_UNLOCKED_HERE.set(None);
        drop_views(section, &[view], SIZE);
    }

    /// A block whose protection change to read-only completes while an
    /// opening for writing (`open_unlocked`, or a fault's under the split) is
    /// in flight is restored to read-write and left out of the guards' notes
    /// and `PROTECTED`: its settle would otherwise leave it read-only, a
    /// write there faulting to no guard (foxhound #457). MUST FAIL without
    /// `reopen_if_opening` (`g.protected` keeps the block, `one` read-only).
    #[test]
    fn protect_here_restores_block_when_opening_races() {
        let (section, one, two) = two_views(BLOCK);
        let b = one / BLOCK;
        assert!(OPENING.claim(b), "not being opened already");
        {
            let mut g = guards();
            protect_here(&mut g, b, b + 1);
            assert!(!g.protected.contains(b), "left out of the guards' notes");
            assert!(!g.clean.contains(b));
        }
        assert!(writable(one), "read-write again while an opening has the block");
        assert!(!PROTECTED.any(b, b + 1));
        OPENING.clear(b);
        drop_views(section, &[one, two], BLOCK);
    }

    /// `open_unlocked`: a block whose pages another view shows is never
    /// guarded alone; its copy's opening takes the lock (counted as fallen
    /// back), and the other view is told as written.
    #[test]
    fn an_aliased_block_opens_for_writing_under_the_lock() {
        use std::sync::atomic::Ordering::SeqCst;
        const SIZE: usize = 2 * BLOCK;
        OPEN_UNLOCKED_HERE.set(Some(true));
        let (section, one, two) = two_views(SIZE);
        let b = one / BLOCK + 1;
        for _ in 0..4 {
            let _ = (guard(one, one + SIZE), guard(two, two + SIZE));
        }
        assert_eq!(guard(two, two + SIZE), Some(Vec::new()));
        assert!(!writable(one + BLOCK) && !writable(two + BLOCK));
        assert!(!SOLE.any(b, b + 1) && !SOLE.any(two / BLOCK + 1, two / BLOCK + 2), "aliased: not alone");
        let (taken, declined) = (TAKEN_HERE.get(), OPENS[3].load(SeqCst));
        opened_for_writing(one + BLOCK + 8);
        assert!(TAKEN_HERE.get() > taken, "under the lock");
        assert!(OPENS[3].load(SeqCst) > declined, "counted as fallen back");
        assert!(writable(one + BLOCK));
        // SAFETY: our view, writable.
        unsafe { ((one + BLOCK + 8) as *mut u8).write_volatile(5) };
        assert!(guard(two, two + SIZE).unwrap().contains(&(two / PAGE + 1)), "the other view is told");
        OPEN_UNLOCKED_HERE.set(None);
        drop_views(section, &[one, two], SIZE);
    }

    /// `alias_protect_unlocked`: a write fault on a block whose page another
    /// view shows notes every view under the lock (before any is writable,
    /// none clean, none known by its bits) and changes the protection after
    /// letting go. Meanwhile both views are told as written, the block is not
    /// guarded again, and a kernel write and a free of the range wait. Then a
    /// real fault goes the same way (counted), and with the switch off it
    /// opens under the lock (counted as such).
    #[test]
    fn an_aliased_fault_notes_every_view_and_opens_outside_the_lock() {
        use std::sync::atomic::Ordering::SeqCst;
        const SIZE: usize = 2 * BLOCK;
        map_decouple_here(Some(3));
        ALIAS_HERE.set(Some(true));
        let (section, one, two) = two_views(SIZE);
        let (b, o) = (one / BLOCK + 1, two / BLOCK + 1);
        // (Asked as a refresh asks: what turns clean is known by its bits,
        // which a light refresh reads with no lock.)
        let settle = || {
            for _ in 0..4 {
                let _ = (writes(one, one + SIZE, true), writes(two, two + SIZE, true));
            }
            assert_eq!(guard(one, one + SIZE), Some(Vec::new()));
            assert_eq!(guard(two, two + SIZE), Some(Vec::new()));
            assert!(!writable(one + BLOCK) && !writable(two + BLOCK));
        };
        settle();
        assert!(published(two + BLOCK, two + SIZE), "the other view known by its bits before");
        let one_view = open_one_view();
        let opened = {
            let mut g = guards();
            assert!(g.aliased.contains(b));
            let opened = open_aliased_note(&mut g, b).expect("noted outside the lock");
            g.opened(b);
            opened
        };
        assert_eq!(opened, if one_view { vec![b] } else { vec![b.min(o), b.max(o)] });
        {
            let g = guards();
            assert!(!g.protected.contains(b) && !g.clean.contains(b) && !g.clean.contains(o), "every view noted first");
            assert_eq!(g.protected.contains(o), one_view, "the other view stays read-only only with open_one_view");
        }
        assert!(!writable(one + BLOCK) && opening(b) && PROTECTED.any(b, b + 1), "not writable yet");
        assert!(!published(one + BLOCK, one + SIZE) && !published(two + BLOCK, two + SIZE), "not known by its bits");
        // Asked meanwhile: written at both views, and not guarded again.
        assert!(guard(one, one + SIZE).unwrap().contains(&(one / PAGE + 1)));
        assert!(guard(two, two + SIZE).unwrap().contains(&(two / PAGE + 1)));
        assert!(!guards().protected.contains(b) && opening(b) && !writable(one + BLOCK));
        // A kernel write of the range and a free of it wait for the change.
        let kernel = std::thread::spawn(move || {
            writing(one + BLOCK, 16);
            writable(one + BLOCK)
        });
        let freeing = std::thread::spawn(move || {
            title_memory_freed(one + BLOCK, BLOCK);
            !opening(one / BLOCK + 1)
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        let waiting = (!kernel.is_finished(), !freeing.is_finished());
        for &block in &opened {
            open_alone_finish(block);
        }
        assert!(kernel.join().unwrap() && freeing.join().unwrap());
        assert_eq!(waiting, (true, true), "the kernel's write and the free wait for the opening");
        assert!(!opening(b) && !PROTECTED.any(b, b + 1) && writable(one + BLOCK));
        // A real fault, the same way.
        settle();
        let (out, under) = (ALIAS_STATS[ALIAS_FAULTS_OUT].load(SeqCst), ALIAS_STATS[ALIAS_FAULTS_UNDER].load(SeqCst));
        // SAFETY: our view; the handler opens the block.
        unsafe { ((one + BLOCK + 8) as *mut u8).write_volatile(7) };
        assert!(writable(one + BLOCK) && !opening(b));
        assert!(ALIAS_STATS[ALIAS_FAULTS_OUT].load(SeqCst) > out, "opened outside the lock");
        assert!(guard(two, two + SIZE).unwrap().contains(&(two / PAGE + 1)), "the other view is told");
        // SAFETY: the same bytes through the other view.
        assert_eq!(unsafe { ((two + BLOCK + 8) as *const u8).read_volatile() }, 7);
        // The switch off: under the lock, as before.
        ALIAS_HERE.set(Some(false));
        settle();
        // SAFETY: our view; the handler opens the block.
        unsafe { ((two + BLOCK + 16) as *mut u8).write_volatile(8) };
        assert!(writable(two + BLOCK));
        assert!(ALIAS_STATS[ALIAS_FAULTS_UNDER].load(SeqCst) > under, "under the lock with the switch off");
        assert!(guard(one, one + SIZE).unwrap().contains(&(one / PAGE + 1)), "the first view is told");
        ALIAS_HERE.set(None);
        map_decouple_here(None);
        drop_views(section, &[one, two], SIZE);
    }

    /// `alias_protect_unlocked`: an asking that arms a run with another view
    /// outside the lock, whose change of that view fails, leaves the run's
    /// block that rests on it not clean (told as written until it can be
    /// covered), and the view not guarded; once the view can be made
    /// read-only the block is clean, and a write through the view is told.
    #[test]
    fn an_armed_view_that_fails_leaves_what_rests_on_it_written() {
        use std::sync::atomic::Ordering::SeqCst;
        const SIZE: usize = 2 * BLOCK;
        ALIAS_HERE.set(Some(true));
        GUARD_OUTSIDE_HERE.set(Some(true));
        let (section, one, two) = two_views(SIZE);
        let (b, o) = (one / BLOCK + 1, two / BLOCK + 1);
        // (One test at a time makes a view fail: the setting is shared.)
        let _fail = SLOW_OPEN_ONE.lock().unwrap_or_else(|e| e.into_inner());
        FAIL_VIEW_TEST.store(o, SeqCst);
        let runs = ALIAS_STATS[ALIAS_RUNS_OUT].load(SeqCst);
        let first = guard(one, one + SIZE).unwrap();
        assert!(first.contains(&(one / PAGE + 1)));
        assert!(ALIAS_STATS[ALIAS_RUNS_OUT].load(SeqCst) > runs, "armed outside the lock");
        let notes = {
            let g = guards();
            (g.protected.contains(b), g.clean.contains(b), g.protected.contains(o), g.arming.contains(o), g.arming.contains(b))
        };
        assert_eq!(notes, (true, false, false, false, false), "read-only, not clean; the view not guarded; nothing armed left");
        assert!(!writable(one + BLOCK) && writable(two + BLOCK) && !PROTECTED.any(o, o + 1));
        assert!(guard(one, one + SIZE).unwrap().contains(&(one / PAGE + 1)), "still told as written");
        // SAFETY: the other view, writable: no fault, and told.
        unsafe { ((two + BLOCK + 8) as *mut u8).write_volatile(3) };
        assert!(guard(one, one + SIZE).unwrap().contains(&(one / PAGE + 1)), "a write through the view is told");
        FAIL_VIEW_TEST.store(0, SeqCst);
        for _ in 0..4 {
            let _ = guard(one, one + SIZE);
        }
        assert_eq!(guard(one, one + SIZE), Some(Vec::new()), "covered now");
        assert!(!writable(two + BLOCK), "the view read-only");
        // SAFETY: the other view; the handler opens it.
        unsafe { ((two + BLOCK + 8) as *mut u8).write_volatile(4) };
        assert!(guard(one, one + SIZE).unwrap().contains(&(one / PAGE + 1)), "a write through the view is told");
        GUARD_OUTSIDE_HERE.set(None);
        ALIAS_HERE.set(None);
        drop_views(section, &[one, two], SIZE);
    }

    /// `alias_protect_unlocked`: while an asking arms a block and another view
    /// of its page outside the lock, another asking's cover does not count the
    /// armed view, and a change of mapping of the view's range and a free of
    /// the block's range wait until the arming is done: no protection change
    /// lands on what is mapped there next.
    #[test]
    fn a_change_of_mapping_and_a_free_wait_for_an_arming_with_other_views() {
        const SIZE: usize = 2 * BLOCK;
        ALIAS_HERE.set(Some(true));
        let (section, one, two) = two_views(SIZE);
        let (p, x) = (one / BLOCK, two / BLOCK);
        let mut arming = Arming::new(true);
        {
            let mut g = guards();
            guard_run(&mut g, p, p + 1, true, &mut arming);
            assert!(ALIAS_ARMINGS.load(std::sync::atomic::Ordering::SeqCst) > 0);
            assert!(g.arming.contains(p) && g.arming.contains(x) && g.protected.contains(x));
            assert!(!protect_alias(&mut g, x), "armed by another asking: not counted as read-only");
        }
        let unmapping = std::thread::spawn(move || {
            let _changing = title_memory_remapping();
            title_memory_unmapping(two, BLOCK);
            let g = guards();
            g.arming.range(x..x + 1).next().is_none()
        });
        let freeing = std::thread::spawn(move || {
            title_memory_freed(one, BLOCK);
            let g = guards();
            g.arming.range(p..p + 1).next().is_none()
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        let waiting = (!unmapping.is_finished(), !freeing.is_finished());
        arming.finish();
        let (unmapped, freed) = (unmapping.join().unwrap(), freeing.join().unwrap());
        assert_eq!(waiting, (true, true), "both wait for the arming");
        assert!(unmapped && freed, "nothing armed there when they went on");
        // The free opened the block; the unmapping took the view's notes
        // (and left it read-only until it goes).
        assert!(writable(one));
        ALIAS_HERE.set(None);
        drop_views(section, &[one, two], SIZE);
    }

    /// `port_guard` `skip`: while an asking arms a block
    /// and another view of its page outside the lock, another asking of
    /// either view does not wait for it: both blocks are told as written and
    /// left as they are (nothing published, the armed view not covered nor
    /// noted clean, and a third view of the page, which that arming does not
    /// hold, not made read-only for the armed view's sake). Once the arming
    /// is done the view is told as written again, then covered. Without
    /// `skip` the asking waits for the arming (the old path) and the run's
    /// block is clean by then.
    #[test]
    fn an_asking_passes_another_askings_arming_and_tells_it_written() {
        use std::sync::atomic::Ordering::SeqCst;
        use windows_sys::Win32::System::Memory::{FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, UnmapViewOfFile};
        const SIZE: usize = 2 * BLOCK;
        let told_at = |told: &(u64, Vec<(usize, u64)>), page: usize| told.1.iter().find(|w| w.0 == page).map_or(0, |w| w.1);
        for skip in [true, false] {
            ALIAS_HERE.set(Some(true));
            GUARD_OUTSIDE_HERE.set(Some(true));
            PORT_HERE.set(Some((skip, false)));
            let (section, one, two) = two_views(SIZE);
            let (p, x) = (one / BLOCK, two / BLOCK);
            // A third view of the first block (a fresh view is writable).
            // SAFETY: a view of the section's first block, unmapped below.
            let third = unsafe { MapViewOfFile(section as _, FILE_MAP_WRITE, 0, 0, BLOCK).Value as usize };
            assert_ne!(third, 0);
            title_memory_remapped(third, BLOCK);
            crate::inplace::title_memory_view(third, BLOCK, section, 0);
            // Another asking's arming of the run `p` and of its view `x`
            // only, as `guard_run` notes them (`arm_run`, `alias_note`).
            let mut arming = Arming::new(true);
            {
                let mut g = guards();
                arming.with_aliases();
                arm_run(&mut g, p, p + 1, &mut arming);
                assert!(alias_note(&mut g, x, p, &mut arming));
                assert!(g.arming.contains(p) && g.arming.contains(x), "skip {skip}: armed with its view");
                assert!(g.clean.contains(p) && !g.clean.contains(x) && !g.arming.contains(third / BLOCK));
            }
            let [left, waits] = [PS_LEFT, PS_WAITS].map(|i| PORT_STATS[i].load(SeqCst));
            let asking = std::thread::spawn(move || {
                PORT_HERE.set(Some((skip, false)));
                ALIAS_HERE.set(Some(true));
                GUARD_OUTSIDE_HERE.set(Some(true));
                let told = [one, two].map(|v| writes(v, v + BLOCK, true).expect("a view"));
                PORT_HERE.set(None);
                ALIAS_HERE.set(None);
                GUARD_OUTSIDE_HERE.set(None);
                told
            });
            let began = std::time::Instant::now();
            let patience = std::time::Duration::from_millis(if skip { 2000 } else { 200 });
            while !asking.is_finished() && began.elapsed() < patience {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let went_on = asking.is_finished();
            if went_on {
                let g = guards();
                let notes = (g.arming.contains(p), g.arming.contains(x), g.clean.contains(p), g.clean.contains(x), g.protected.contains(x));
                assert_eq!(notes, (true, true, true, false, true), "skip {skip}: the arming's notes as they were");
                assert!(!PUBLISHED.any(p, p + 1) && !PUBLISHED.any(x, x + 1), "skip {skip}: nothing published of it");
                assert!(writable(third), "skip {skip}: the third view left as it is");
            }
            arming.finish();
            let told = asking.join().unwrap();
            assert_eq!(went_on, skip, "skip {skip}: waited for the arming only without skip");
            if skip {
                assert_eq!(told_at(&told[0], p), told[0].0, "the run's block told as written");
                assert_eq!(told_at(&told[1], x), told[1].0, "the armed view told as written");
                assert!(PORT_STATS[PS_LEFT].load(SeqCst) >= left + 2, "both left as they are");
                // The view is not clean yet: told again, then covered.
                let again = writes(two, two + BLOCK, true).expect("a view");
                assert!(told_at(&again, x) > told[1].0, "the view told again once armed");
            } else {
                assert!(told_at(&told[0], p) < told[0].0, "clean once the arming was waited for");
                assert!(PORT_STATS[PS_WAITS].load(SeqCst) > waits, "the wait counted");
            }
            assert!(!writable(one) && !writable(two), "skip {skip}: read-only");
            {
                let g = guards();
                assert!(!g.arming.contains(p) && !g.arming.contains(x), "skip {skip}: nothing armed left");
            }
            {
                let _changing = title_memory_remapping();
                title_memory_unmapping(third, BLOCK);
                // SAFETY: the third view mapped above.
                unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: third as *mut _ }) };
            }
            PORT_HERE.set(None);
            ALIAS_HERE.set(None);
            GUARD_OUTSIDE_HERE.set(None);
            drop_views(section, &[one, two], SIZE);
        }
    }

    /// `port_guard` `free`: an arming that is done with the guards' lock free
    /// settles its notes at once; one done while another thread holds the
    /// lock does not wait for it: its run is read-only when it returns, and
    /// its notes are settled by the lock's next holder before that looks at
    /// anything (here a view whose change failed: not guarded, the block that
    /// rested on it not clean, nothing armed left). The holder of before
    /// still saw the notes of the arming as they were.
    #[test]
    fn an_arming_done_while_the_lock_is_held_is_settled_by_its_next_holder() {
        use std::sync::atomic::Ordering::SeqCst;
        const SIZE: usize = 2 * BLOCK;
        ALIAS_HERE.set(Some(true));
        GUARD_OUTSIDE_HERE.set(Some(true));
        PORT_HERE.set(Some((false, true)));
        // (Not the first arming with `free`, which takes the lock as before:
        // the test of it is below.)
        FREE_EVER.store(true, SeqCst);
        // (One test at a time makes a view fail: the setting is shared.)
        let _fail = SLOW_OPEN_ONE.lock().unwrap_or_else(|e| e.into_inner());
        {
            let (section, one, two) = two_views(SIZE);
            let (p, x) = (one / BLOCK, two / BLOCK);
            let now = PORT_STATS[PS_NOW].load(SeqCst);
            let mut arming = Arming::new(true);
            {
                let mut g = guards();
                guard_run(&mut g, p, p + 1, true, &mut arming);
            }
            arming.finish();
            assert!(PORT_STATS[PS_NOW].load(SeqCst) > now, "settled at once");
            assert!(!writable(one) && !writable(two));
            {
                let g = guards();
                assert!(!g.arming.contains(p) && !g.arming.contains(x) && g.clean.contains(p) && g.protected.contains(x));
            }
            drop_views(section, &[one, two], SIZE);
        }
        let (section, one, two) = two_views(SIZE);
        let (p, x) = (one / BLOCK, two / BLOCK);
        FAIL_VIEW_TEST.store(x, SeqCst);
        let mut arming = Arming::new(true);
        {
            let mut g = guards();
            guard_run(&mut g, p, p + 1, true, &mut arming);
        }
        let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let g = guards();
            held_tx.send(()).unwrap();
            // (Let go after 2 s at most: a failing test does not hang.)
            let _ = go_rx.recv_timeout(std::time::Duration::from_secs(2));
            (g.arming.contains(p), g.arming.contains(x))
        });
        held_rx.recv().unwrap();
        let [queued, applied] = [PS_QUEUED, PS_APPLIED].map(|i| PORT_STATS[i].load(SeqCst));
        let began = std::time::Instant::now();
        arming.finish();
        let took = began.elapsed();
        let left = ARM_DONE_N.load(SeqCst);
        let protections = (writable(one), writable(two));
        go_tx.send(()).unwrap();
        let seen = holder.join().unwrap();
        FAIL_VIEW_TEST.store(0, SeqCst);
        assert!(took < std::time::Duration::from_secs(1), "the arming did not wait for the lock: {took:?}");
        assert!(PORT_STATS[PS_QUEUED].load(SeqCst) > queued && left > 0, "left to the next holder");
        assert_eq!(protections, (false, true), "the run read-only, the view's change failed");
        assert_eq!(seen, (true, true), "the holder of before saw the arming's notes as they were");
        {
            let g = guards();
            assert!(!g.arming.contains(p) && !g.arming.contains(x), "settled before the next holder looks");
            assert!(!g.protected.contains(x) && !g.clean.contains(x), "the failed view not guarded");
            assert!(g.protected.contains(p) && !g.clean.contains(p), "what rested on it not clean");
        }
        assert!(PORT_STATS[PS_APPLIED].load(SeqCst) > applied);
        assert_eq!(ARM_DONE_N.load(SeqCst), 0);
        assert!(!PROTECTED.any(x, x + 1) && !PUBLISHED.any(p, p + 1));
        // Told as written until the view can be covered.
        assert!(guard(one, one + SIZE).unwrap().contains(&(one / PAGE)));
        PORT_HERE.set(None);
        ALIAS_HERE.set(None);
        GUARD_OUTSIDE_HERE.set(None);
        drop_views(section, &[one, two], SIZE);
    }

    /// `port_guard` `free`: our write that waits for an arming of its block
    /// ([`settled`]) goes on when the arming's notes are left to the lock's
    /// next holder (it takes the lock again, which settles them first) and
    /// finds its block writable; once `free` was on, a change of mapping
    /// waits for an arming of its range with no other view too (G3: its
    /// notes, and a restore of a block opened meanwhile, never come after
    /// the range went).
    #[test]
    fn waiters_for_an_arming_go_on_when_its_notes_are_left_to_the_next_holder() {
        const SIZE: usize = 2 * BLOCK;
        GUARD_OUTSIDE_HERE.set(Some(true));
        ALIAS_HERE.set(Some(false));
        PORT_HERE.set(Some((false, true)));
        // (Not the first arming with `free`, which takes the lock as before:
        // the test of it is below.)
        FREE_EVER.store(true, std::sync::atomic::Ordering::SeqCst);
        let (section, view) = one_view(SIZE);
        let b = view / BLOCK;
        let arm = |b: usize| {
            let mut arming = Arming::new(false);
            let mut g = guards();
            g.protected.remove(b);
            g.clean.remove(b);
            PROTECTED.clear(b);
            guard_run(&mut g, b, b + 1, true, &mut arming);
            assert!(g.arming.contains(b));
            arming
        };
        let arming = arm(b);
        let ours = std::thread::spawn(move || {
            writing(view, 8);
            writable(view)
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        let waited = !ours.is_finished();
        let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let g = guards();
            held_tx.send(()).unwrap();
            let _ = go_rx.recv_timeout(std::time::Duration::from_secs(2));
            drop(g);
        });
        held_rx.recv().unwrap();
        arming.finish();
        let left = ARM_DONE_N.load(std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let still = !ours.is_finished();
        go_tx.send(()).unwrap();
        holder.join().unwrap();
        assert!(ours.join().unwrap(), "writable for our write");
        assert!(waited && still, "ours waited for the arming, then for the lock");
        assert!(left > 0, "the arming's notes were left to the next holder");
        assert!(guards().arming.range(b..b + 1).next().is_none());
        // A change of mapping and a lone arming of its range.
        let arming = arm(b + 1);
        let unmapping = std::thread::spawn(move || {
            let _changing = title_memory_remapping();
            title_memory_unmapping(view + BLOCK, BLOCK);
            let g = guards();
            g.arming.range(b + 1..b + 2).next().is_none() && g.disturbed.range(b + 1..b + 2).next().is_none()
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        let waiting = !unmapping.is_finished();
        arming.finish();
        assert!(unmapping.join().unwrap(), "nothing armed there when it went on");
        assert!(waiting, "the change of mapping waited for the lone arming");
        PORT_HERE.set(None);
        ALIAS_HERE.set(None);
        GUARD_OUTSIDE_HERE.set(None);
        drop_views(section, &[view], SIZE);
    }

    /// `port_guard` `free`, the first time it is on (a review's
    /// P1): our write that waits for an arming read `free` as never on yet
    /// and holds the guards' lock, about to wait untimed, when that arming
    /// is done as the first with `free`. The arming takes the lock as before
    /// (which our write lets go only by waiting), so its telling finds our
    /// write waiting: it goes on. (Left to the next holder instead, the
    /// telling came before the wait, and our write slept until some other
    /// arming.) The next arming with `free` does not wait for the lock.
    #[test]
    fn the_first_arming_with_free_tells_a_waiter_that_was_about_to_wait_untimed() {
        use std::sync::atomic::Ordering::SeqCst;
        const SIZE: usize = BLOCK;
        GUARD_OUTSIDE_HERE.set(Some(true));
        ALIAS_HERE.set(Some(false));
        PORT_HERE.set(Some((false, true)));
        // (As the first with `free`, whatever ran in this process before.)
        FREE_FIRST_HERE.set(true);
        let (section, view) = one_view(SIZE);
        let b = view / BLOCK;
        let arm = |b: usize| {
            let mut arming = Arming::new(false);
            let mut g = guards();
            g.protected.remove(b);
            g.clean.remove(b);
            PROTECTED.clear(b);
            guard_run(&mut g, b, b + 1, true, &mut arming);
            assert!(g.arming.contains(b));
            arming
        };
        let arming = arm(b);
        let (about_tx, about_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<bool>();
        let ours = std::thread::spawn(move || {
            FREE_FIRST_HERE.set(true);
            // Kept with the lock between its read of `free` and its wait,
            // long enough for the arming to be done meanwhile.
            BEFORE_UNTIMED_WAIT_HERE.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move || {
                    let _ = about_tx.send(());
                    std::thread::sleep(std::time::Duration::from_millis(300));
                }));
            });
            writing(view, 8);
            let _ = done_tx.send(writable(view));
        });
        about_rx.recv_timeout(std::time::Duration::from_secs(5)).expect("our write waits for the arming");
        let [queued, taken] = [PS_QUEUED, PS_TAKEN].map(|i| PORT_STATS[i].load(SeqCst));
        let began = std::time::Instant::now();
        arming.finish();
        let took = began.elapsed();
        let woken = done_rx.recv_timeout(std::time::Duration::from_secs(2));
        // (A failing test does not hang: told once more.)
        ARMED.notify_all();
        ours.join().unwrap();
        assert_eq!(woken, Ok(true), "our write was told, and found its block writable");
        assert!(took >= std::time::Duration::from_millis(100), "the first arming with `free` waited for the lock: {took:?}");
        assert!(PORT_STATS[PS_TAKEN].load(SeqCst) > taken, "settled after a take that may wait");
        assert!(guards().arming.range(b..b + 1).next().is_none());
        // The next arming with `free` is not the first: with the lock held
        // by another it does not wait, its notes are left to the next
        // holder.
        FREE_FIRST_HERE.set(false);
        assert!(FREE_EVER.load(SeqCst), "`free` was on");
        let arming = arm(b);
        let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let g = guards();
            held_tx.send(()).unwrap();
            let _ = go_rx.recv_timeout(std::time::Duration::from_secs(2));
            drop(g);
        });
        held_rx.recv().unwrap();
        let began = std::time::Instant::now();
        arming.finish();
        let took = began.elapsed();
        go_tx.send(()).unwrap();
        holder.join().unwrap();
        assert!(took < std::time::Duration::from_secs(1), "the next one did not wait for the lock: {took:?}");
        assert!(PORT_STATS[PS_QUEUED].load(SeqCst) > queued, "left to the next holder");
        assert!(guards().arming.range(b..b + 1).next().is_none(), "settled before the next holder looks");
        PORT_HERE.set(None);
        ALIAS_HERE.set(None);
        GUARD_OUTSIDE_HERE.set(None);
        drop_views(section, &[view], SIZE);
    }

    /// `port_guard`, randomized: the race of the aliased blocks
    /// ([`aliased_race`]) with the switch's parts mixed over the threads
    /// (both, `skip`, `free`, neither), as a live switch leaves them.
    #[test]
    fn port_guard_races_writers_refreshers_and_mappings() {
        use std::sync::atomic::Ordering::SeqCst;
        let before = [PS_NOW, PS_QUEUED, PS_LEFT, PS_PASSED].map(|i| PORT_STATS[i].load(SeqCst));
        aliased_race_ported(None, true);
        let after = [PS_NOW, PS_QUEUED, PS_LEFT, PS_PASSED].map(|i| PORT_STATS[i].load(SeqCst));
        assert!(after[0] + after[1] > before[0] + before[1], "no arming settled the `free` way");
        eprintln!(
            "port_guard race: settled at once {}, left {}, blocks passed {}, askings passed {}",
            after[0] - before[0],
            after[1] - before[1],
            after[2] - before[2],
            after[3] - before[3]
        );
    }

    /// The frame line says what `port_guard` did (its part alone).
    #[test]
    fn the_guard_lock_line_counts_port_guard() {
        assert_eq!(
            port_guard_part("1", [12.0, 30.0, 0.0, 0.0, 200.0, 25.0, 25.0, 0.0, 0.0, 1.0]),
            "port_guard=1: askings past another's arming 12.0 (30.0 blocks told as written and left), askings that waited for one 0.0 (0.000 ms); armings settled at once 200.0, left to the next holder 25.0 (25.0 settled by it, 1.0 timed waits ran out), settled after a take that may wait 0.0 (waited 0.000 ms)"
        );
        assert!(port_guard_part("0", [0.0, 0.0, 3.0, 1_500_000.0, 0.0, 0.0, 0.0, 225.0, 2_250_000.0, 0.0]).contains(
            "askings that waited for one 3.0 (1.500 ms); armings settled at once 0.0, left to the next holder 0.0 (0.0 settled by it, 0.0 timed waits ran out), settled after a take that may wait 225.0 (waited 2.250 ms)"
        ));
    }

    /// The frame line says how aliased blocks went (its part alone).
    #[test]
    fn the_guard_lock_line_counts_aliased_protection_changes() {
        assert_eq!(
            alias_protect_part("1", [228.0, 4.0, 230.0, 12.0, 5.0, 300_000.0, 1_500_000.0, 60_000.0]),
            "alias_protect_unlocked=1: aliased faults 228.0 protected unlocked (notes 0.300 ms under the lock, changes 1.500 ms outside), 4.0 under the lock (fell back or off); aliased guards 230.0 blocks armed outside the lock (12.0 other views, 0.060 ms), 5.0 under it"
        );
        // The sides alone, as the switch names them.
        assert!(alias_protect_part("fault", [0.0; 8]).starts_with("alias_protect_unlocked=fault: "));
    }

    /// `alias_protect_unlocked`, randomized: one page range shown at two
    /// views, writer threads write through either (faulting, or opened for
    /// the kernel first) and ask at either, each turning the switch on and
    /// off for itself; a refresher keeps a copy of each view from what its
    /// askings tell; askers guard both again; a mapper maps a third view of
    /// one block at a time, writes it, asks, and unmaps it. Every write is
    /// told by the writer's next asking at either view, the unmapping finds
    /// nothing being opened or armed in its range, and the copies end equal
    /// to the views (and the views to each other).
    #[test]
    fn aliased_protection_outside_the_lock_races_writers_refreshers_and_mappings() {
        aliased_race(None);
    }

    /// The same with the switch off on every thread (the old path).
    #[test]
    fn aliased_protection_under_the_lock_races_writers_refreshers_and_mappings() {
        aliased_race(Some(false));
    }

    /// `fixed`: the switch as given on every thread; `None`: flipped as
    /// above.
    fn aliased_race(fixed: Option<bool>) {
        aliased_race_ported(fixed, false);
    }

    /// [`aliased_race`]; `ported`: each thread with `port_guard`'s parts of
    /// its own (both, `skip`, `free`, neither, in turn by thread).
    fn aliased_race_ported(fixed: Option<bool>, ported: bool) {
        use std::sync::atomic::Ordering::{Relaxed, SeqCst};
        /// Counts a thread done however it ends (a panic would leave the
        /// others waiting for good).
        struct Done<'a>(&'a std::sync::atomic::AtomicUsize);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.fetch_add(1, Relaxed);
            }
        }
        use windows_sys::Win32::System::Memory::{FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, UnmapViewOfFile};
        const BLOCKS: usize = 8;
        const SIZE: usize = BLOCKS * BLOCK;
        const WRITERS: usize = 6;
        const MAPS: usize = 200;
        let here = move |on: bool| {
            map_decouple_here(Some(3));
            ALIAS_HERE.set(Some(fixed.unwrap_or(on)));
            GUARD_OUTSIDE_HERE.set(Some(true));
        };
        let pick = move |on: bool| ALIAS_HERE.set(Some(fixed.unwrap_or(on)));
        let gone = || {
            map_decouple_here(None);
            ALIAS_HERE.set(None);
            GUARD_OUTSIDE_HERE.set(None);
            PORT_HERE.set(None);
        };
        let port = move |k: usize| {
            if ported {
                PORT_HERE.set(Some([(true, true), (true, false), (false, true), (false, false)][k % 4]));
            }
        };
        here(true);
        port(0);
        let (section, one, two) = two_views(SIZE);
        let views = [one, two];
        let before = [ALIAS_FAULTS_OUT, ALIAS_RUNS_OUT].map(|i| ALIAS_STATS[i].load(SeqCst));
        for v in views {
            assert!(guard(v, v + SIZE).is_some());
        }
        let stop = std::sync::atomic::AtomicUsize::new(0);
        let copies = std::sync::Mutex::new([vec![0u8; SIZE], vec![0u8; SIZE]]);
        // What a refresh's askings told: the copy is taken of those blocks,
        // after the asking (as a refresh reads them).
        let refresh = |view: usize, copy: &mut Vec<u8>, last: &mut [u64; BLOCKS]| {
            let (now, written) = writes(view, view + SIZE, true).expect("a view");
            for (page, number) in written {
                let i = page.wrapping_sub(view / PAGE);
                if i < BLOCKS && number > last[i] {
                    // SAFETY: our view, readable.
                    let bytes = unsafe { std::slice::from_raw_parts((view + i * BLOCK) as *const u8, BLOCK) };
                    copy[i * BLOCK..(i + 1) * BLOCK].copy_from_slice(bytes);
                }
            }
            *last = [now; BLOCKS];
        };
        let mut last_copied = [[0u64; BLOCKS]; 2];
        let unmapped_clean = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            let (stop, copies, unmapped_clean) = (&stop, &copies, &unmapped_clean);
            let refresher = {
                let refresh = &refresh;
                s.spawn(move || {
                    here(true);
                    port(0);
                    let mut last = [[0u64; BLOCKS]; 2];
                    let mut copies = copies.lock().unwrap();
                    let mut flip = false;
                    while stop.load(Relaxed) < WRITERS + 1 {
                        flip = !flip;
                        pick(flip || stop.load(Relaxed) % 2 == 0);
                        for (k, &v) in views.iter().enumerate() {
                            refresh(v, &mut copies[k], &mut last[k]);
                        }
                    }
                    gone();
                    last
                })
            };
            for t in 0..WRITERS {
                s.spawn(move || {
                    let _done = Done(stop);
                    here(true);
                    port(t + 1);
                    let mut seed = t as u64 * 104729 + 11;
                    let mut next = |n: u64| {
                        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                        (seed >> 33) % n
                    };
                    let mut last = [[0u64; BLOCKS]; 2];
                    for round in 1..=2500u64 {
                        let block = next(BLOCKS as u64) as usize;
                        let (through, asked) = (next(2) as usize, next(2) as usize);
                        let word = views[through] + block * BLOCK + t * 8;
                        pick(next(4) != 0);
                        if next(8) == 0 {
                            writing(word, 8);
                        }
                        // SAFETY: our view; a write faults into the handler
                        // when the block is guarded (again) by now.
                        unsafe { (word as *mut u64).write_volatile(round) };
                        let at = views[asked] + block * BLOCK;
                        let (now, written) = writes(at, at + BLOCK, true).expect("a view");
                        let number = written.first().map_or(0, |w| w.1);
                        assert!(
                            number > last[asked][block],
                            "block {block}, through view {through}, asked at {asked}: {number} is not after {}",
                            last[asked][block]
                        );
                        last[asked][block] = now;
                    }
                    gone();
                });
            }
            // A third view of one block at a time, mapped and unmapped.
            s.spawn(move || {
                let _done = Done(stop);
                here(true);
                port(2);
                let mut last = [[0u64; BLOCKS]; 2];
                for round in 0..MAPS {
                    let block = round * 3 % BLOCKS;
                    // SAFETY (all): a view of one block of the section, this
                    // thread's alone.
                    let third = unsafe { MapViewOfFile(section as _, FILE_MAP_WRITE, 0, (block * BLOCK) as u32, BLOCK).Value as usize };
                    assert_ne!(third, 0);
                    title_memory_remapped(third, BLOCK);
                    crate::inplace::title_memory_view(third, BLOCK, section, (block * BLOCK) as u64);
                    if round % 2 == 0 {
                        let _ = writes(third, third + BLOCK, true);
                    }
                    unsafe { ((third + WRITERS * 8) as *mut u64).write_volatile(round as u64) };
                    let k = round % 2;
                    let at = views[k] + block * BLOCK;
                    let (now, written) = writes(at, at + BLOCK, true).expect("a view");
                    let number = written.first().map_or(0, |w| w.1);
                    assert!(number > last[k][block], "block {block}, through a third view: {number} is not after {}", last[k][block]);
                    last[k][block] = now;
                    {
                        let _changing = title_memory_remapping();
                        title_memory_unmapping(third, BLOCK);
                        let b = third / BLOCK;
                        let clean = !opening(b) && guards().arming.range(b..b + 1).next().is_none();
                        unmapped_clean.fetch_add(usize::from(clean), Relaxed);
                        unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: third as *mut _ }) };
                    }
                }
                gone();
            });
            for a in 0..2usize {
                s.spawn(move || {
                    here(a == 0);
                    port(a);
                    let mut flip = a == 0;
                    while stop.load(Relaxed) < WRITERS + 1 {
                        pick(flip);
                        flip = !flip;
                        let _ = writes(views[0], views[0] + SIZE, true);
                        let _ = writes(views[1], views[1] + SIZE, true);
                    }
                    gone();
                });
            }
            last_copied = refresher.join().unwrap();
        });
        assert_eq!(unmapped_clean.into_inner(), MAPS, "an unmapping found a block of its range being opened or armed");
        // All writes done: one more refresh each, then the copies are the views.
        {
            let mut copies = copies.lock().unwrap();
            for (k, &v) in views.iter().enumerate() {
                refresh(v, &mut copies[k], &mut last_copied[k]);
            }
            // SAFETY: our views, readable.
            let (a, b) = unsafe { (std::slice::from_raw_parts(one as *const u8, SIZE), std::slice::from_raw_parts(two as *const u8, SIZE)) };
            assert!(a == b, "the views show the same bytes");
            for (k, now) in [a, b].into_iter().enumerate() {
                let differ = (0..BLOCKS).filter(|&i| copies[k][i * BLOCK..(i + 1) * BLOCK] != now[i * BLOCK..(i + 1) * BLOCK]).count();
                assert_eq!(differ, 0, "view {k}: blocks whose last write no refresh was told of");
            }
        }
        if fixed.is_none() {
            assert!(ALIAS_STATS[ALIAS_FAULTS_OUT].load(SeqCst) > before[0], "no aliased fault opened outside the lock");
            assert!(ALIAS_STATS[ALIAS_RUNS_OUT].load(SeqCst) > before[1], "no aliased run armed outside the lock");
        }
        for v in views {
            assert!(!opening_any(v / BLOCK, v / BLOCK + BLOCKS));
            assert!(guards().arming.range(v / BLOCK..v / BLOCK + BLOCKS).next().is_none());
        }
        gone();
        drop_views(section, &[one, two], SIZE);
    }

    /// `open_unlocked`: while a copy's opening outside the lock is under
    /// way (its protection change slowed to 300 ms), the guards' lock is
    /// free, an asking tells the block as written and does not guard it
    /// again, and a kernel write and a free of the range wait until it is
    /// writable.
    #[test]
    fn a_block_being_opened_for_writing_outside_the_lock_holds_nobody() {
        use std::sync::atomic::Ordering::SeqCst;
        const SIZE: usize = 2 * BLOCK;
        OPEN_UNLOCKED_HERE.set(Some(true));
        let (section, view) = one_view(SIZE);
        let b = view / BLOCK + 1;
        assert!(guard(view, view + SIZE).is_some());
        assert_eq!(guard(view, view + SIZE), Some(Vec::new()));
        assert!(SOLE.any(b, b + 1));
        // (One test at a time slows an opening: the setting is shared.)
        let _slow = SLOW_OPEN_ONE.lock().unwrap_or_else(|e| e.into_inner());
        SLOW_OPEN_TEST[1].store(300, SeqCst);
        SLOW_OPEN_TEST[0].store(b, SeqCst);
        let opener = std::thread::spawn(move || {
            OPEN_UNLOCKED_HERE.set(Some(true));
            let taken = TAKEN_HERE.get();
            opened_for_writing(view + BLOCK + 8);
            (TAKEN_HERE.get() - taken, writable(view + BLOCK))
        });
        // Until it is in its protection change (told as written by then).
        while !(opening(b) && BESIDE.any(b, b + 1)) && !opener.is_finished() {
            std::thread::yield_now();
        }
        let during = opening(b);
        let began = std::time::Instant::now();
        drop(guards());
        let free_lock = began.elapsed() < std::time::Duration::from_millis(100);
        let asked = guard(view, view + SIZE);
        let left = (opening(b), !writable(view + BLOCK));
        let notes = {
            let g = guards();
            (g.protected.contains(b), g.clean.contains(b))
        };
        let kernel = std::thread::spawn(move || {
            writing(view + BLOCK, 16);
            writable(view + BLOCK)
        });
        let freeing = std::thread::spawn(move || {
            title_memory_freed(view + BLOCK, BLOCK);
            writable(view + BLOCK)
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        let waiting = (!kernel.is_finished(), !freeing.is_finished(), opening(b));
        // Before any assertion: other tests wait for openings too.
        let opened = opener.join().unwrap();
        SLOW_OPEN_TEST[0].store(0, SeqCst);
        let (kernel, freeing) = (kernel.join().unwrap(), freeing.join().unwrap());
        assert!(during, "under way");
        assert_eq!(opened, (0, true), "no take of the lock, writable");
        assert!(free_lock, "the guards' lock is free meanwhile");
        assert_eq!(asked, Some(vec![view / PAGE + 1]), "told as written meanwhile");
        assert_eq!(left, (true, true), "not guarded again, still opening");
        assert_eq!(notes, (false, false), "settled at the take");
        assert_eq!(waiting, (true, true, true), "the kernel's write and the free wait");
        assert!(kernel && freeing && !opening(b));
        OPEN_UNLOCKED_HERE.set(None);
        drop_views(section, &[view], SIZE);
    }

    /// `open_unlocked`: an opening that runs whole while another thread
    /// holds the guards' lock (taken before it, so not settled at that take)
    /// leaves the block writable, its notes old, and busy: that holder does
    /// not guard it again, nor take it for read-only for another view; the
    /// next take settles it, and it may be guarded again.
    #[test]
    fn an_opening_done_but_not_settled_is_not_guarded_again() {
        const SIZE: usize = 2 * BLOCK;
        OPEN_UNLOCKED_HERE.set(Some(true));
        let (section, view) = one_view(SIZE);
        let b = view / BLOCK + 1;
        assert!(guard(view, view + SIZE).is_some());
        assert_eq!(guard(view, view + SIZE), Some(Vec::new()));
        let mut g = guards();
        let opened = std::thread::spawn(move || {
            OPEN_UNLOCKED_HERE.set(Some(true));
            opened_for_writing(view + BLOCK + 8);
            writable(view + BLOCK)
        })
        .join()
        .unwrap();
        let stale = (g.protected.contains(b), opening(b), busy(b));
        let rearm = g.rearmable(b, std::time::Duration::ZERO);
        let alias = protect_alias(&mut g, b);
        g.aliased.remove(b);
        drop(g);
        let settled = {
            let g = guards();
            (g.protected.contains(b), g.clean.contains(b), busy(b), g.rearmable(b, std::time::Duration::ZERO))
        };
        assert!(opened, "opened with the lock held by another thread");
        assert_eq!(stale, (true, false, true), "old notes, done, busy");
        assert!(!rearm, "not guarded again by that holder");
        assert!(!alias && writable(view + BLOCK), "not taken for read-only for another view");
        assert_eq!(settled, (false, false, false, true), "settled by the next take");
        assert_eq!(guard(view, view + SIZE), Some(vec![view / PAGE + 1]));
        assert!(!writable(view + BLOCK), "guarded again");
        OPEN_UNLOCKED_HERE.set(None);
        drop_views(section, &[view], SIZE);
    }

    /// `open_unlocked`, randomized: writer threads open blocks of one view
    /// for writing and write them (or let the write fault, or open them for
    /// the kernel first), each thread turning the switch on and off for
    /// itself as it goes, while askers guard the blocks again and a refresher
    /// keeps a copy of the view from what its askings tell: every write is
    /// told by the writer's next asking, and the copy ends equal to the
    /// view (no refresh missed a write).
    #[test]
    fn openings_for_writing_outside_the_lock_race_askings_without_a_lost_write() {
        use std::sync::atomic::Ordering::{Relaxed, SeqCst};
        const BLOCKS: usize = 8;
        const SIZE: usize = BLOCKS * BLOCK;
        const WRITERS: usize = 6;
        let (section, view) = one_view(SIZE);
        let opened = OPENS[0].load(SeqCst);
        OPEN_UNLOCKED_HERE.set(Some(true));
        assert!(guard(view, view + SIZE).is_some());
        let stop = std::sync::atomic::AtomicUsize::new(0);
        let copy = std::sync::Mutex::new(vec![0u8; SIZE]);
        // What the refresher's askings told: the copy is taken of those
        // blocks, after the asking (as a refresh reads them).
        let refresh = |copy: &mut Vec<u8>, last: &mut [u64; BLOCKS]| {
            let (now, written) = writes(view, view + SIZE, true).expect("a view");
            for (page, number) in written {
                let i = page - view / PAGE;
                if i < BLOCKS && number > last[i] {
                    // SAFETY: our view, readable.
                    let bytes = unsafe { std::slice::from_raw_parts((view + i * BLOCK) as *const u8, BLOCK) };
                    copy[i * BLOCK..(i + 1) * BLOCK].copy_from_slice(bytes);
                }
            }
            *last = [now; BLOCKS];
        };
        let mut last_copied = [0u64; BLOCKS];
        std::thread::scope(|s| {
            let (stop, copy) = (&stop, &copy);
            let refresher = {
                let refresh = &refresh;
                s.spawn(move || {
                    OPEN_UNLOCKED_HERE.set(Some(true));
                    let mut last = [0u64; BLOCKS];
                    let mut copy = copy.lock().unwrap();
                    while stop.load(Relaxed) < WRITERS {
                        refresh(&mut copy, &mut last);
                    }
                    OPEN_UNLOCKED_HERE.set(None);
                    last
                })
            };
            for t in 0..WRITERS {
                s.spawn(move || {
                    let mut seed = t as u64 * 104729 + 7;
                    let mut next = |n: u64| {
                        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                        (seed >> 33) % n
                    };
                    let mut last = [0u64; BLOCKS];
                    for round in 1..=3000u64 {
                        let block = next(BLOCKS as u64) as usize;
                        let word = view + block * BLOCK + t * 8;
                        OPEN_UNLOCKED_HERE.set(Some(next(4) != 0));
                        match next(8) {
                            0 => writing(word, 8),
                            1 => {}
                            _ => opened_for_writing(word),
                        }
                        // SAFETY: our view; a write faults into the handler
                        // when the block is guarded (again) by now.
                        unsafe { (word as *mut u64).write_volatile(round) };
                        let (now, written) = writes(view + block * BLOCK, view + (block + 1) * BLOCK, true).expect("a view");
                        let number = written.first().map_or(0, |w| w.1);
                        assert!(number > last[block], "block {block}: {number} is not after {}", last[block]);
                        last[block] = now;
                    }
                    OPEN_UNLOCKED_HERE.set(None);
                    stop.fetch_add(1, Relaxed);
                });
            }
            for a in 0..2 {
                s.spawn(move || {
                    let mut flip = a == 0;
                    while stop.load(Relaxed) < WRITERS {
                        OPEN_UNLOCKED_HERE.set(Some(flip));
                        flip = !flip;
                        let _ = writes(view, view + SIZE, true);
                    }
                    OPEN_UNLOCKED_HERE.set(None);
                });
            }
            last_copied = refresher.join().unwrap();
        });
        // All writes done: one more refresh, then the copy is the view.
        {
            let mut copy = copy.lock().unwrap();
            refresh(&mut copy, &mut last_copied);
            // SAFETY: our view, readable.
            let now = unsafe { std::slice::from_raw_parts(view as *const u8, SIZE) };
            let differ = (0..BLOCKS).filter(|&i| copy[i * BLOCK..(i + 1) * BLOCK] != now[i * BLOCK..(i + 1) * BLOCK]).count();
            assert_eq!(differ, 0, "blocks whose last write no refresh was told of");
        }
        assert!(OPENS[0].load(SeqCst) > opened, "none opened outside the lock");
        assert!(!opening_any(view / BLOCK, view / BLOCK + BLOCKS));
        drop(guards());
        assert!(!UNSETTLED.any(view / BLOCK, view / BLOCK + BLOCKS), "all settled by a take");
        OPEN_UNLOCKED_HERE.set(None);
        drop_views(section, &[view], SIZE);
    }

    /// The frame line says how the openings for writing went (its part
    /// alone: the line itself takes the counters other tests look at).
    #[test]
    fn the_guard_lock_line_counts_openings_for_writing() {
        assert_eq!(
            open_unlocked_part(true, [500.0, 10.0, 90.0, 40.0]),
            "open_unlocked=1: opens for writing 510.0 taken unlocked (500.0 opened, 10.0 found open or opening), 90.0 under the lock (40.0 fell back: aliased, being armed or not settled)"
        );
    }

    /// With [`guard_lock_split`]: writer threads fault on the blocks of one
    /// view as fast as they can while askers take them again, each writer
    /// stamping its own word: an asking after a write always tells its block.
    #[test]
    fn faults_opening_alone_race_askings_without_a_lost_write() {
        faults_opening_alone_race_askings(None);
    }

    /// The same with every thread at `map_decouple=3` in place of
    /// [`guard_lock_split`].
    #[test]
    fn faults_opening_alone_race_askings_without_a_lost_write_at_level_3() {
        faults_opening_alone_race_askings(Some(3));
    }

    fn faults_opening_alone_race_askings(level: Option<u8>) {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile};
        const BLOCKS: usize = 8;
        const SIZE: usize = BLOCKS * BLOCK;
        const WRITERS: usize = 6;
        if level.is_none() {
            GUARD_LOCK_SPLIT_TEST.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        map_decouple_here(level);
        // SAFETY: a fresh pagefile section mapped once; closed by `drop_views`.
        let (section, view) = unsafe {
            let section = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, SIZE as u32, std::ptr::null());
            assert!(!section.is_null());
            let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, SIZE).Value as usize;
            assert_ne!(view, 0);
            crate::inplace::title_memory_view(view, SIZE, section as usize, 0);
            (section as usize, view)
        };
        assert!(guard(view, view + SIZE).is_some());
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            for t in 0..WRITERS {
                let stop = &stop;
                s.spawn(move || {
                    map_decouple_here(level);
                    let mut seed = t as u64 * 104729 + 3;
                    let mut last = [0u64; BLOCKS];
                    for round in 0..3000u64 {
                        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                        let block = (seed >> 33) as usize % BLOCKS;
                        // SAFETY: our view; a write faults into the handler
                        // when the block is guarded.
                        unsafe { ((view + block * BLOCK + t * 8) as *mut u64).write_volatile(round) };
                        // Asked by the writer itself: the write must be told.
                        let (now, written) = writes(view + block * BLOCK, view + (block + 1) * BLOCK, true).expect("a view");
                        let number = written.first().map_or(0, |w| w.1);
                        assert!(number > last[block], "block {block}: {number} is not after {}", last[block]);
                        last[block] = now;
                    }
                    stop.store(true, std::sync::atomic::Ordering::Relaxed);
                });
            }
            // Askers of the whole view, guarding again what is written.
            for _ in 0..2 {
                let stop = &stop;
                s.spawn(move || {
                    map_decouple_here(level);
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        let _ = writes(view, view + SIZE, true);
                    }
                });
            }
        });
        if level.is_none() {
            GUARD_LOCK_SPLIT_TEST.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
        assert!(!opening_any(view / BLOCK, view / BLOCK + BLOCKS));
        drop_views(section, &[view], SIZE);
        map_decouple_here(None);
    }

    /// `map_decouple=3`: a write fault whose protection change takes half a
    /// second (as one of a starved thread does) holds up nobody who does not
    /// need its block: the guards' lock is taken at once, and an asking of
    /// other blocks ends. A change of what is mapped at the block and a
    /// second writer wait until it is writable, and no byte is lost. At 0
    /// (the old path, the split off on its thread) the guards' lock waits
    /// that half second out.
    #[test]
    fn a_slow_protection_change_does_not_hold_the_guards() {
        use std::sync::atomic::Ordering::SeqCst;
        use std::time::{Duration, Instant};
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile};
        const SIZE: usize = 3 * BLOCK;
        for level in [3u8, 0] {
            // SAFETY: a fresh pagefile section mapped once; closed by `drop_views`.
            let (section, view) = unsafe {
                let section =
                    CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, SIZE as u32, std::ptr::null());
                assert!(!section.is_null());
                let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, SIZE).Value as usize;
                assert_ne!(view, 0);
                crate::inplace::title_memory_view(view, SIZE, section as usize, 0);
                (section as usize, view)
            };
            let b = view / BLOCK + 1;
            assert!(guard(view, view + SIZE).is_some());
            assert_eq!(guard(view, view + SIZE), Some(Vec::new()));
            assert!(!writable(view + BLOCK));
            // (One test at a time slows an opening: the setting is shared.)
            let _slow = SLOW_OPEN_ONE.lock().unwrap_or_else(|e| e.into_inner());
            SLOW_OPEN_TEST[1].store(500, SeqCst);
            SLOW_OPEN_TEST[0].store(b, SeqCst);
            let began = Instant::now();
            let writer = std::thread::spawn(move || {
                map_decouple_here(Some(level));
                SPLIT_OFF_HERE.set(true);
                // SAFETY: our view; the handler opens the block.
                unsafe { ((view + BLOCK + 8) as *mut u64).write_volatile(0x1111) };
            });
            if level == 0 {
                std::thread::sleep(Duration::from_millis(100));
                let asked = Instant::now();
                drop(guards());
                let waited = asked.elapsed();
                writer.join().unwrap();
                SLOW_OPEN_TEST[0].store(0, SeqCst);
                assert!(waited > Duration::from_millis(200), "at 0 the guards' lock waits for the change: {waited:?}");
                // SAFETY: our view, writable now.
                assert_eq!(unsafe { ((view + BLOCK + 8) as *const u64).read_volatile() }, 0x1111);
                drop_views(section, &[view], SIZE);
                continue;
            }
            while !opening(b) {
                assert!(began.elapsed() < Duration::from_secs(5), "the fault never began its opening");
                std::thread::yield_now();
            }
            // The guards' lock is free, and an asking of the other blocks
            // ends, while the change is under way.
            let asked = Instant::now();
            drop(guards());
            let took = asked.elapsed();
            let asked = Instant::now();
            assert!(writes(view, view + BLOCK, true).is_some());
            assert!(writes(view + 2 * BLOCK, view + 3 * BLOCK, true).is_some());
            let asking = asked.elapsed();
            let during = opening(b);
            // A second writer of the block, and a change of what is mapped
            // there, wait for it.
            let second = std::thread::spawn(move || {
                map_decouple_here(Some(3));
                // SAFETY: as above.
                unsafe { ((view + BLOCK + 16) as *mut u64).write_volatile(0x2222) };
            });
            let changing = std::thread::spawn(move || {
                map_decouple_here(Some(3));
                let g = title_memory_changed(view + BLOCK, BLOCK);
                let after = (writable(view + BLOCK), opening(b));
                drop(g);
                after
            });
            std::thread::sleep(Duration::from_millis(50));
            let waiting = (!second.is_finished(), !changing.is_finished(), opening(b));
            // Before any assertion: other tests wait for openings too.
            writer.join().unwrap();
            second.join().unwrap();
            let (writable_then, opening_then) = changing.join().unwrap();
            SLOW_OPEN_TEST[0].store(0, SeqCst);
            assert!(began.elapsed() >= Duration::from_millis(450), "the change was slowed");
            assert!(took < Duration::from_millis(50), "the guards' lock waited {took:?} for a change outside it");
            assert!(asking < Duration::from_millis(100) && during, "an asking of other blocks took {asking:?}");
            assert_eq!(waiting, (true, true, true), "the second writer and the change of mapping wait for the opening");
            assert!(writable_then && !opening_then, "the change of mapping waited until the block was writable");
            // SAFETY: our view, writable now.
            unsafe {
                assert_eq!(((view + BLOCK + 8) as *const u64).read_volatile(), 0x1111, "the first write");
                assert_eq!(((view + BLOCK + 16) as *const u64).read_volatile(), 0x2222, "the second write");
            }
            drop_views(section, &[view], SIZE);
        }
    }

    /// This thread's priority now.
    fn priority_here() -> i32 {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadPriority};
        // SAFETY: a plain query of this thread.
        unsafe { GetThreadPriority(GetCurrentThread()) }
    }

    /// This thread as a title thread the shim gave `p`, and `title_raise`
    /// on for it.
    fn title_thread_at(p: i32) {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, SetThreadPriority};
        // SAFETY: plain calls on this thread.
        let tid = unsafe { GetCurrentThreadId() };
        crate::title_raise::title_priority_forget(tid);
        crate::title_raise::title_raise_here(Some(true));
        // SAFETY: as above.
        assert_eq!(crate::title_raise::title_priority_set(tid, p, |p| unsafe { SetThreadPriority(GetCurrentThread(), p) }), 1);
        assert_eq!(priority_here(), p);
    }

    /// `title_raise`: a title thread below normal holds the guards' lock at
    /// above normal, and is back where the shim left it once it lets go
    /// (an outer raise kept: back only at the outermost end).
    #[test]
    fn a_title_thread_below_normal_holds_the_guards_raised() {
        std::thread::spawn(|| {
            title_thread_at(-15);
            {
                let g = guards();
                assert_eq!(priority_here(), crate::title_raise::RAISED_TO);
                drop(g);
            }
            assert_eq!(priority_here(), -15);
            {
                let _outer = crate::title_raise::title_raise();
                drop(guards());
                assert_eq!(priority_here(), crate::title_raise::RAISED_TO, "the outer raise stands");
                drop(guards_timed());
            }
            assert_eq!(priority_here(), -15);
            // Off: as before.
            crate::title_raise::title_raise_here(Some(false));
            drop(guards());
            let g = guards();
            assert_eq!(priority_here(), -15);
            drop(g);
            crate::title_raise::title_raise_here(None);
        })
        .join()
        .unwrap();
    }

    /// `title_raise` with `map_decouple=3`: a title thread at idle that
    /// faults on a guarded block runs at above normal while it opens the
    /// block outside the guards' lock, and is at idle again after.
    #[test]
    fn a_title_thread_at_idle_opens_its_block_raised_and_comes_back() {
        use std::os::windows::io::AsRawHandle;
        use std::sync::atomic::Ordering::SeqCst;
        use std::time::{Duration, Instant};
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile};
        use windows_sys::Win32::System::Threading::GetThreadPriority;
        const SIZE: usize = 2 * BLOCK;
        // SAFETY: a fresh pagefile section mapped once; closed by `drop_views`.
        let (section, view) = unsafe {
            let section = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, SIZE as u32, std::ptr::null());
            assert!(!section.is_null());
            let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, SIZE).Value as usize;
            assert_ne!(view, 0);
            crate::inplace::title_memory_view(view, SIZE, section as usize, 0);
            (section as usize, view)
        };
        let b = view / BLOCK + 1;
        assert!(guard(view, view + SIZE).is_some());
        assert_eq!(guard(view, view + SIZE), Some(Vec::new()));
        assert!(!writable(view + BLOCK));
        // (One test at a time slows an opening: the setting is shared.)
        let _slow = SLOW_OPEN_ONE.lock().unwrap_or_else(|e| e.into_inner());
        SLOW_OPEN_TEST[1].store(300, SeqCst);
        SLOW_OPEN_TEST[0].store(b, SeqCst);
        let began = Instant::now();
        let writer = std::thread::spawn(move || {
            title_thread_at(-15);
            map_decouple_here(Some(3));
            // SAFETY: our view; the handler opens the block.
            unsafe { ((view + BLOCK + 8) as *mut u64).write_volatile(0x3333) };
            let after = priority_here();
            crate::title_raise::title_raise_here(None);
            after
        });
        while !opening(b) && !writer.is_finished() {
            assert!(began.elapsed() < Duration::from_secs(5), "the fault never began its opening");
            std::thread::yield_now();
        }
        // SAFETY: the writer's handle, alive until joined.
        let during = unsafe { GetThreadPriority(writer.as_raw_handle() as _) };
        let was_opening = opening(b);
        let after = writer.join().unwrap();
        SLOW_OPEN_TEST[0].store(0, SeqCst);
        assert!(was_opening, "read while the block was being opened");
        assert_eq!(during, crate::title_raise::RAISED_TO, "raised while it opened the block");
        assert_eq!(after, -15, "back at idle after the fault");
        // SAFETY: our view, writable now.
        assert_eq!(unsafe { ((view + BLOCK + 8) as *const u64).read_volatile() }, 0x3333);
        drop_views(section, &[view], SIZE);
    }

    /// `title_raise`: title threads at idle that fault again and again on
    /// blocks guarded again and again (level 3 and level 0) each end at
    /// idle, none still counted as raised, and every write is there.
    #[test]
    fn raised_faulting_threads_all_come_back_to_idle() {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        use std::sync::Arc;
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile};
        const BLOCKS: usize = 4;
        const SIZE: usize = BLOCKS * BLOCK;
        for level in [3u8, 0] {
            // SAFETY: a fresh pagefile section mapped once; closed by `drop_views`.
            let (section, view) = unsafe {
                let section =
                    CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, SIZE as u32, std::ptr::null());
                assert!(!section.is_null());
                let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, SIZE).Value as usize;
                assert_ne!(view, 0);
                crate::inplace::title_memory_view(view, SIZE, section as usize, 0);
                (section as usize, view)
            };
            let stop = Arc::new(AtomicBool::new(false));
            let writers: Vec<_> = (0..6usize)
                .map(|w| {
                    let stop = stop.clone();
                    std::thread::spawn(move || {
                        title_thread_at(-15);
                        map_decouple_here(Some(level));
                        let mut n = 0u64;
                        while !stop.load(SeqCst) || n < 64 {
                            n += 1;
                            let at = view + (n as usize % BLOCKS) * BLOCK + w * 8;
                            // SAFETY: our view; the handler opens a guarded block.
                            unsafe { (at as *mut u64).write_volatile(n) };
                        }
                        let after = (priority_here(), crate::title_raise::depth_here());
                        crate::title_raise::title_raise_here(None);
                        (n, after)
                    })
                })
                .collect();
            for _ in 0..200 {
                let _ = guard(view, view + SIZE);
                std::thread::yield_now();
            }
            stop.store(true, SeqCst);
            for (w, writer) in writers.into_iter().enumerate() {
                let (n, after) = writer.join().unwrap();
                assert_eq!(after, (-15, 0), "writer {w} at level {level}: back at idle, no raise left");
                let last = view + (n as usize % BLOCKS) * BLOCK + w * 8;
                // SAFETY: our view.
                assert_eq!(unsafe { (last as *const u64).read_volatile() }, n, "writer {w}'s last write at level {level}");
            }
            drop_views(section, &[view], SIZE);
        }
    }

    /// `map_decouple=3`: a wait for an opening that lasts sleeps after
    /// 20 ms (its thread's processor time stays well under the wait), and
    /// the freeze holder's tables name it, with the opener as its holder.
    #[test]
    fn wait_for_an_opening_sleeps_after_20_ms() {
        use std::sync::atomic::Ordering::SeqCst;
        use std::time::{Duration, Instant};
        use windows_sys::Win32::Foundation::{FILETIME, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile};
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, GetThreadTimes};
        const SIZE: usize = 2 * BLOCK;
        fn cpu() -> Duration {
            let z = || FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let (mut a, mut b, mut k, mut u) = (z(), z(), z(), z());
            // SAFETY: this thread's times into locals.
            assert!(unsafe { GetThreadTimes(GetCurrentThread(), &mut a, &mut b, &mut k, &mut u) } != 0);
            let t = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime)) * 100;
            Duration::from_nanos(t(k) + t(u))
        }
        crate::holders::on_for_tests();
        // SAFETY: a fresh pagefile section mapped once; closed by `drop_views`.
        let (section, view) = unsafe {
            let section = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, SIZE as u32, std::ptr::null());
            assert!(!section.is_null());
            let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, SIZE).Value as usize;
            assert_ne!(view, 0);
            crate::inplace::title_memory_view(view, SIZE, section as usize, 0);
            (section as usize, view)
        };
        let b = view / BLOCK + 1;
        assert!(guard(view, view + SIZE).is_some());
        assert_eq!(guard(view, view + SIZE), Some(Vec::new()));
        // (One test at a time slows an opening: the setting is shared.)
        let _slow = SLOW_OPEN_ONE.lock().unwrap_or_else(|e| e.into_inner());
        SLOW_OPEN_TEST[1].store(300, SeqCst);
        SLOW_OPEN_TEST[0].store(b, SeqCst);
        let began = Instant::now();
        let (tx, rx) = std::sync::mpsc::channel();
        let opener = std::thread::spawn(move || {
            map_decouple_here(Some(3));
            // SAFETY: a plain query.
            tx.send(unsafe { GetCurrentThreadId() }).unwrap();
            // SAFETY: our view; the handler opens the block.
            unsafe { ((view + BLOCK + 8) as *mut u8).write(7) };
        });
        let otid = rx.recv().unwrap();
        while !opening(b) {
            assert!(began.elapsed() < Duration::from_secs(5), "the fault never began its opening");
            std::thread::yield_now();
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            map_decouple_here(Some(3));
            // SAFETY: a plain query.
            tx.send(unsafe { GetCurrentThreadId() }).unwrap();
            let (cpu_from, from) = (cpu(), Instant::now());
            let waited = wait_opening(b, b + 1);
            (waited, cpu() - cpu_from, from.elapsed())
        });
        let wtid = rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(120));
        let said: Vec<_> = crate::holders::long_waits(Instant::now(), Duration::from_millis(50))
            .into_iter()
            .filter(|(l, w, _)| *l == crate::holders::Lock::Opening && w.tid == wtid)
            .collect();
        let (waited, cpu, wall) = waiter.join().unwrap();
        opener.join().unwrap();
        SLOW_OPEN_TEST[0].store(0, SeqCst);
        assert!(waited && wall >= Duration::from_millis(100), "{waited} {wall:?}");
        assert!(cpu < wall / 2, "the wait spun: {cpu:?} of processor time in {wall:?}");
        assert_eq!(said.len(), 1, "the wait is noted for the freeze holder");
        let (lock, w, holders) = &said[0];
        let opener_noted = holders.iter().find(|h| h.tid == otid).copied().expect("the opener holds the opening");
        let line = crate::holders::wait_line(*lock, w, "waiter", &[(opener_noted, "opener".into(), None)], Instant::now());
        assert!(line.contains("an opening outside the guards' lock waited for ") && line.contains(&format!("held by thread {otid} \"opener\" at ")), "{line}");
        assert!(!opening(b) && writable(view + BLOCK));
        drop_views(section, &[view], SIZE);
    }

    /// The level-3 part of the `map decouple=` line, from its counts.
    #[test]
    fn the_level_three_line_says_what_still_waits() {
        let mut n = [0u64; 21];
        n[11] = 240;
        n[12] = 5;
        n[13] = 4;
        n[14] = 1;
        n[15] = 1_500_000;
        n[16] = 3;
        n[17] = 25_000_000;
        n[18] = 1;
        let line = level_three_said(&n, 0);
        assert_eq!(
            line,
            "; level 3: 240 write faults opened their block outside the guards' lock, 5 still under it (4 aliased, 1 being armed; the longest 1.50 ms); 3 waits for an opening outside the lock (the longest 25.00 ms, 1 slept); 0 protection changes over 50 ms"
        );
        n[19] = 2;
        n[20] = 4_240_000_000;
        let who = 36700u64 | (u64::from((-15i32 + 64) as u8) << 32);
        assert!(level_three_said(&n, who).ends_with("; 2 protection changes over 50 ms (the longest 4240.00 ms by thread 36700 at priority -15, outside it)"));
        assert!(level_three_said(&n, who | 1 << 40).ends_with(", under the guards' lock)"));
    }

    /// The section of [`two_views`] is closed and its views unmapped; the
    /// guard is told they are gone first.
    fn drop_views(section: usize, views: &[usize], bytes: usize) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Memory::{MEMORY_MAPPED_VIEW_ADDRESS, UnmapViewOfFile};
        for &view in views {
            title_memory_remapped(view, bytes);
            // SAFETY: a view of the section mapped by `two_views`.
            unsafe {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: view as *mut _,
                })
            };
        }
        // SAFETY: the section's last reference.
        unsafe { CloseHandle(section as *mut std::ffi::c_void) };
    }

    /// A write the guards do not see (our own, a file read) at one view of
    /// some pages names the other views of them too, so that the textures
    /// placed there are looked at again.
    #[test]
    fn a_write_unseen_at_one_view_names_the_other_views() {
        const SIZE: usize = 2 * BLOCK;
        let (section, one, two) = two_views(SIZE);
        assert_eq!(other_blocks(one, SIZE), vec![two, two + BLOCK]);
        assert_eq!(other_blocks(two + BLOCK, 16), vec![one + BLOCK]);
        drop_views(section, &[one, two], SIZE);
    }

    /// The title wrote the pages of a guarded texture through another view
    /// of them: the fault at that view is the guard's to see, and the
    /// guarded view's next check reports the pages written.
    #[test]
    fn a_write_through_another_view_is_reported_at_the_guarded_one() {
        const SIZE: usize = 2 * BLOCK;
        let (section, guarded, other) = two_views(SIZE);
        let pages = |block: usize| (guarded + block * BLOCK) / PAGE;
        // The first check takes it in (and every view of its pages).
        assert_eq!(guard(guarded, guarded + SIZE), Some(vec![pages(0), pages(1)]));
        assert_eq!(guard(guarded, guarded + SIZE), Some(Vec::new()), "nothing written yet");
        // Writing through the other view faults into the handler, which
        // opens that view and the guarded one: the next check sees it.
        // SAFETY: the second view, read-write once the handler has opened it.
        unsafe { ((other + BLOCK + 8) as *mut u8).write(1) };
        assert_eq!(guard(guarded, guarded + SIZE), Some(vec![pages(1)]));
        assert_eq!(guard(guarded, guarded + SIZE), Some(Vec::new()));
        drop_views(section, &[guarded, other], SIZE);
    }

    /// `range_memo`: a range of a copy at one view that the copy's memo
    /// alone knows as taken whole (`range_memo`) is taken again once the
    /// title writes its pages through the other view, both ways round.
    #[test]
    fn a_memoized_range_is_taken_again_after_a_write_through_another_view() {
        use crate::shadow::{CopiedState, memo_slot};
        const SIZE: usize = 4 * BLOCK;
        let (section, one, two) = two_views(SIZE);
        let read = |at: usize, len: usize| -> Vec<u8> {
            // SAFETY: inside a view, readable whatever the guards made it.
            unsafe { std::slice::from_raw_parts(at as *const u8, len) }.to_vec()
        };
        struct HostCopy {
            at: usize,
            state: CopiedState,
            bytes: Vec<u8>,
        }
        let mut copies = [one, two].map(|at| HostCopy { at, state: CopiedState::new(SIZE / PAGE), bytes: vec![0xEE; SIZE] });
        // `Shadow::copy_stale` with the memo: the bytes it took.
        let refresh = |c: &mut HostCopy, from: usize, to: usize| -> usize {
            let (now, written) = writes(from, to, true).expect("view memory is guarded");
            let (runs, _, _) = c.state.stale_runs((c.at, c.at + SIZE), from, to, now, &written, true, true);
            let mut taken = 0;
            for (a, b, _) in runs {
                c.bytes[a - c.at..b - c.at].copy_from_slice(&read(a, b - a));
                taken += b - a;
            }
            c.state.took_whole(from, to, now, true, SIZE);
            taken
        };
        // Copy `i` is memoized; the title writes through `writer`.
        for (i, writer) in [(0usize, two), (1, one)] {
            let at = copies[i].at;
            // In part of two pages (never noted page by page), then pushed
            // out of both slots by a longer range and a last one, each in a
            // memo slot of its own.
            let r = (at + BLOCK + 100, at + 2 * BLOCK + 50);
            let slot = memo_slot(r.0, r.1);
            let longest = (0..).map(|k| (at + 2 * BLOCK + 100 + k, at + 4 * BLOCK - 10)).find(|&(a, b)| memo_slot(a, b) != slot).unwrap();
            let last = (0..).map(|k| (at + 10 + k, at + 20 + k)).find(|&(a, b)| memo_slot(a, b) != slot).unwrap();
            for (from, to) in [r, longest, last] {
                refresh(&mut copies[i], from, to);
            }
            assert_eq!(copies[i].state.ranged(r.0, r.1), 0, "out of both slots");
            assert_eq!(refresh(&mut copies[i], r.0, r.1), 0, "the memo alone knows it");
            assert_eq!(&copies[i].bytes[r.0 - at..r.1 - at], &read(r.0, r.1 - r.0)[..]);
            // One byte of it written through the other view.
            let off = BLOCK + 200 + i;
            let value = 0x5A + i as u8;
            // SAFETY: the other view, read-write once the handler opened it.
            unsafe { ((writer + off) as *mut u8).write(value) };
            assert!(refresh(&mut copies[i], r.0, r.1) > 0, "taken again");
            assert_eq!(copies[i].bytes[off], value);
            assert_eq!(&copies[i].bytes[r.0 - at..r.1 - at], &read(r.0, r.1 - r.0)[..]);
            // And known again by the memo, with nothing written since.
            refresh(&mut copies[i], longest.0, longest.1);
            refresh(&mut copies[i], last.0, last.1);
            assert_eq!(refresh(&mut copies[i], r.0, r.1), 0);
        }
        drop_views(section, &[one, two], SIZE);
    }

    /// The told blocks of `[at, at + len)` (for the tests that write there),
    /// forgotten first by `forget`: other tests may have had these addresses.
    fn told_in(views: &[(usize, usize)], forget: bool) -> Vec<usize> {
        let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
        let inside = |a: &usize| views.iter().any(|&(at, len)| (at..at + len).contains(a));
        if forget {
            told.retain(|a| !inside(a));
            return Vec::new();
        }
        let mut found: Vec<usize> = told.iter().copied().filter(inside).collect();
        found.sort_unstable();
        found
    }

    /// The title writes a guarded block through another view of its page:
    /// the fault that opens it tells the texture pass of the block at both
    /// views (each has slots of its own), and of no other block. A second
    /// write to the open block faults no more and tells nothing.
    #[test]
    fn a_title_write_that_opens_a_guard_tells_the_texture_pass_at_every_view() {
        const SIZE: usize = 2 * BLOCK;
        let (section, guarded, other) = two_views(SIZE);
        let both = [(guarded, SIZE), (other, SIZE)];
        TELLS_IN_TEST.set(true);
        assert!(guard(guarded, guarded + SIZE).is_some());
        told_in(&both, true);
        // SAFETY: the second view, read-write once the handler has opened it.
        unsafe { ((other + BLOCK + 8) as *mut u8).write(1) };
        let mut want = vec![guarded + BLOCK, other + BLOCK];
        want.sort_unstable();
        assert_eq!(told_in(&both, false), want);
        // SAFETY: as above.
        unsafe { ((other + BLOCK + 16) as *mut u8).write(2) };
        assert_eq!(told_in(&both, false), want, "told once");
        TELLS_IN_TEST.set(false);
        drop_views(section, &[guarded, other], SIZE);
    }

    /// The texture pass guards a texture's view memory before it reads it:
    /// the title's next write there is told, at every view. Memory with the
    /// kernel's write watch (no view) is not guarded: nothing of it faults.
    #[test]
    fn view_memory_the_texture_pass_guards_tells_of_the_next_write() {
        let (section, one, two) = two_views(BLOCK);
        let both = [(one, BLOCK), (two, BLOCK)];
        TELLS_IN_TEST.set(true);
        assert!(arm_for_textures(one, one + BLOCK), "asked");
        assert!(!writable(one) && !writable(two), "every view read-only");
        told_in(&both, true);
        // SAFETY: the first view, read-write once the handler has opened it.
        unsafe { ((one + 64) as *mut u8).write(3) };
        let mut want = vec![one, two];
        want.sort_unstable();
        assert_eq!(told_in(&both, false), want);
        // Guarded again for the pass, and written again: told again.
        told_in(&both, true);
        arm_for_textures(one, one + BLOCK);
        assert!(!writable(one));
        // SAFETY: as above.
        unsafe { ((one + 64) as *mut u8).write(4) };
        assert_eq!(told_in(&both, false), want);
        TELLS_IN_TEST.set(false);
        drop_views(section, &[one, two], BLOCK);
        // SAFETY: a fresh write-watched allocation, freed at the end.
        let p = unsafe {
            VirtualAlloc(std::ptr::null(), 2 * PAGE, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE)
        } as usize;
        assert_ne!(p, 0);
        assert!(!arm_for_textures(p, p + 2 * PAGE), "no view: not guarded");
        assert!(writable(p));
        // SAFETY: the allocation above.
        unsafe { VirtualFree(p as *mut _, 0, MEM_RELEASE) };
    }

    /// Of a page shown at one address, that one is told; of one shown at
    /// very many (what the title shows where it has nothing), the written
    /// one alone.
    #[test]
    fn the_views_told_of_a_write() {
        assert_eq!(told_views(0x5_0000, Vec::new()), vec![0x5_0000]);
        assert_eq!(told_views(0x5_0000, vec![0x5_0000, 0x9_0000]), vec![0x5_0000, 0x9_0000]);
        let many: Vec<usize> = (0..=MANY_VIEWS).map(|i| i * BLOCK).collect();
        assert_eq!(told_views(0x5_0000, many), vec![0x5_0000]);
    }

    /// A view of guarded pages is mapped anew: it is writable, so the
    /// guarded view checks its pages again (and guards the new view).
    #[test]
    fn a_view_mapped_beside_a_guarded_one_makes_it_check_again() {
        const SIZE: usize = 2 * BLOCK;
        let (section, guarded, other) = two_views(SIZE);
        let pages = |block: usize| (guarded + block * BLOCK) / PAGE;
        assert_eq!(guard(guarded, guarded + SIZE), Some(vec![pages(0), pages(1)]));
        assert_eq!(guard(guarded, guarded + SIZE), Some(Vec::new()), "nothing written yet");
        title_memory_remapped(other, SIZE);
        crate::inplace::title_memory_view(other, SIZE, section, 0);
        assert_eq!(guard(guarded, guarded + SIZE), Some(vec![pages(0), pages(1)]));
        assert_eq!(guard(guarded, guarded + SIZE), Some(Vec::new()));
        drop_views(section, &[guarded, other], SIZE);
    }

    /// A write of the runtime's own, told at one view of the pages
    /// (`writing`): the other views' next checks report the pages written.
    #[test]
    fn a_write_told_at_one_view_is_reported_at_the_others() {
        const SIZE: usize = 2 * BLOCK;
        let (section, guarded, other) = two_views(SIZE);
        let pages = |block: usize| (guarded + block * BLOCK) / PAGE;
        assert_eq!(guard(guarded, guarded + SIZE), Some(vec![pages(0), pages(1)]));
        assert_eq!(guard(guarded, guarded + SIZE), Some(Vec::new()), "nothing written yet");
        writing(other + BLOCK, BLOCK);
        assert_eq!(guard(guarded, guarded + SIZE), Some(vec![pages(1)]));
        assert_eq!(guard(guarded, guarded + SIZE), Some(Vec::new()));
        // Half a page and the next: both blocks, not just the first's.
        writing(other + BLOCK / 2, BLOCK);
        assert_eq!(guard(guarded, guarded + SIZE), Some(vec![pages(0), pages(1)]));
        drop_views(section, &[guarded, other], SIZE);
    }

    /// Both views of the pages are checked, each for a copy of its own
    /// (the title shows one physical page at several addresses, and each
    /// address has its host copy): a write through either is reported at
    /// both, whichever is checked first. Guarding the pages for the first
    /// view's check must not note the second view clean, or its copy would
    /// keep the bytes from before the write.
    #[test]
    fn a_write_is_reported_at_every_checked_view() {
        const SIZE: usize = 2 * BLOCK;
        let (section, one, two) = two_views(SIZE);
        let pages = |view: usize, block: usize| (view + block * BLOCK) / PAGE;
        assert_eq!(guard(one, one + SIZE), Some(vec![pages(one, 0), pages(one, 1)]));
        assert_eq!(guard(two, two + SIZE), Some(vec![pages(two, 0), pages(two, 1)]), "the second view's first check");
        assert_eq!(guard(one, one + SIZE), Some(Vec::new()), "nothing written yet");
        assert_eq!(guard(two, two + SIZE), Some(Vec::new()), "nothing written yet");
        // SAFETY: the second view, read-write once the handler has opened it.
        unsafe { ((two + BLOCK + 8) as *mut u8).write(1) };
        assert_eq!(guard(one, one + SIZE), Some(vec![pages(one, 1)]));
        assert_eq!(guard(two, two + SIZE), Some(vec![pages(two, 1)]), "written through this view, checked second");
        // SAFETY: the first view, as above.
        unsafe { ((one + 8) as *mut u8).write(1) };
        assert_eq!(guard(two, two + SIZE), Some(vec![pages(two, 0)]));
        assert_eq!(guard(one, one + SIZE), Some(vec![pages(one, 0)]), "written through this view, checked second");
        assert_eq!(guard(one, one + SIZE), Some(Vec::new()));
        assert_eq!(guard(two, two + SIZE), Some(Vec::new()));
        drop_views(section, &[one, two], SIZE);
    }

    /// A write opens the view it goes through and no other: the others stay
    /// read-only, are told as written, and take writes of their own.
    #[test]
    fn a_write_opens_the_view_it_goes_through() {
        let (section, one, two) = two_views(BLOCK);
        let page = |view: usize| view / PAGE;
        for view in [one, two] {
            assert_eq!(guard(view, view + BLOCK), Some(vec![page(view)]));
        }
        // SAFETY (all): a view, opened by the handler.
        unsafe { ((two + 8) as *mut u8).write(1) };
        assert!(writable(two) && !writable(one));
        unsafe { ((one + 8) as *mut u8).write(1) };
        assert!(writable(two) && writable(one));
        assert_eq!(guard(one, one + BLOCK), Some(vec![page(one)]));
        assert_eq!(guard(two, two + BLOCK), Some(vec![page(two)]));
        // Written at the view that was left as it was, after the other.
        unsafe { ((two + 8) as *mut u8).write(1) };
        assert_eq!(guard(one, one + BLOCK), Some(vec![page(one)]), "not clean, though never opened");
        assert!(!writable(two) && !writable(one));
        assert_eq!(guard(two, two + BLOCK), Some(vec![page(two)]));
        assert_eq!(guard(one, one + BLOCK), Some(Vec::new()));
        // Of a page that was told at one view, a kernel write to the other
        // finds it open.
        unsafe { ((two + 8) as *mut u8).write(1) };
        assert!(!writable(one));
        writing(one, 8);
        assert!(writable(one));
        drop_views(section, &[one, two], BLOCK);
    }

    /// A block the title has just written is not made read-only, and is told
    /// as written at each asking, at every view of it, until it has rested.
    #[test]
    fn a_block_just_written_rests() {
        let (section, one, two) = two_views(BLOCK);
        let page = one / PAGE;
        let rests = |rests: bool| REST_IN_TEST.set(std::time::Duration::from_secs(if rests { 3600 } else { 0 }));
        assert_eq!(guard(one, one + BLOCK), Some(vec![page]));
        assert_eq!(guard(one, one + BLOCK), Some(Vec::new()));
        rests(true);
        assert_eq!(guard(one, one + BLOCK), Some(Vec::new()), "nothing written: as it was");
        // SAFETY (all): a view, opened by the handler.
        unsafe { ((two + 8) as *mut u8).write(1) };
        for _ in 0..3 {
            assert_eq!(guard(one, one + BLOCK), Some(vec![page]));
            assert!(writable(two), "no fault for the next write");
            assert!(writes(two, two + BLOCK, true).is_some() && !published(two, two + BLOCK) && !published(one, one + BLOCK));
            unsafe { ((two + 8) as *mut u8).write(1) };
        }
        rests(false);
        assert_eq!(guard(one, one + BLOCK), Some(vec![page]));
        assert!(!writable(two) && !writable(one));
        assert_eq!(guard(one, one + BLOCK), Some(Vec::new()));
        drop_views(section, &[one, two], BLOCK);
    }

    /// What is put in beside a guard is told at every view, once, and the
    /// block stays read-only; until it has had its share.
    #[test]
    fn what_the_title_puts_in_beside_a_guard_is_told() {
        let (section, one, two) = two_views(BLOCK);
        crate::title_memory_section(section, BLOCK as u64, true);
        let page = |view: usize| view / PAGE;
        for view in [one, two] {
            assert_eq!(guard(view, view + BLOCK), Some(vec![page(view)]));
        }
        assert!(writes(one, one + BLOCK, true).is_some() && writes(two, two + BLOCK, true).is_some());
        put_count(one / BLOCK).store(0, std::sync::atomic::Ordering::Relaxed);
        let put = |byte: u8| loop {
            // SAFETY: a byte of the section's only page.
            let done = put_beside(one / BLOCK, 1, |delta| unsafe { ((one + 100).wrapping_add(delta) as *mut u8).write(byte) });
            // (Other tests hold changes of mapping.)
            if done != Beside::Cannot {
                return done;
            }
        };
        for round in 1..4 {
            assert_eq!(put(round), Beside::Done);
            // SAFETY: the view the title reads it by.
            assert_eq!(unsafe { ((two + 100) as *const u8).read_volatile() }, round);
            assert!(!writable(one) && !writable(two) && !published(one, one + BLOCK) && !published(two, two + BLOCK));
            for view in [two, one] {
                assert_eq!(guard(view, view + BLOCK), Some(vec![page(view)]));
                assert_eq!(guard(view, view + BLOCK), Some(Vec::new()));
            }
        }
        for _ in 0..crate::titlewrite::MOST {
            assert_eq!(put(9), Beside::Done);
        }
        assert_eq!(put(9), Beside::Full);
        // A refresh between gives it its share again.
        assert_eq!(guard(one, one + BLOCK), Some(vec![page(one)]));
        assert_eq!(put(9), Beside::Done);
        // Opened by a fault, it is told by that.
        assert_eq!(guard(one, one + BLOCK), Some(vec![page(one)]));
        // SAFETY: a view, opened by the handler.
        unsafe { ((one + 8) as *mut u8).write(1) };
        assert_eq!(put_beside(one / BLOCK, 1, |_| panic!("it is not guarded")), Beside::Cannot);
        assert_eq!(guard(one, one + BLOCK), Some(vec![page(one)]));
        assert_eq!(guard(one, one + BLOCK), Some(Vec::new()));
        drop_views(section, &[one, two], BLOCK);
        crate::title_memory_section_gone(section);
    }

    /// Stores that fault, and copies, as the title makes them: what is there
    /// after, the block's guard and what the next asking says.
    #[test]
    fn stores_and_copies_of_the_title_leave_the_guard() {
        use std::sync::atomic::{AtomicU32, Ordering};
        unsafe extern "system-unwind" fn real(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
            // SAFETY: by the caller.
            unsafe { std::ptr::copy(from, to, n) };
            to
        }
        const SIZE: usize = 2 * BLOCK;
        let (section, one, two) = two_views(SIZE);
        crate::title_memory_section(section, SIZE as u64, true);
        let pages = |view: usize| vec![view / PAGE, view / PAGE + 1];
        assert_eq!(guard(one, one + SIZE), Some(pages(one)));
        assert_eq!(guard(two, two + SIZE), Some(pages(two)));
        let copy = crate::titlewrite::import("memcpy", real as *const () as usize);
        crate::titlewrite::ON_IN_TEST.set(true);
        let copy = if copy == real as *const () as usize {
            crate::titlewrite::copy_for_test(real as *const () as usize)
        } else {
            copy
        };
        // SAFETY: of that signature.
        let copy: unsafe extern "system-unwind" fn(*mut u8, *const u8, usize) -> *mut u8 = unsafe { std::mem::transmute(copy) };
        // No change of mapping meanwhile but the other tests' moments of it:
        // a store that meets one opens the block, as before.
        let mut kept = 0;
        let quiet = || {
            while title_memory_reading_now().is_none() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        };
        for round in 1..200u32 {
            quiet();
            // SAFETY (all): words of the view.
            unsafe { ((one + 64) as *mut u32).write_volatile(round) };
            let was = unsafe { AtomicU32::from_ptr((two + 64) as *mut u32) }.fetch_sub(1, Ordering::SeqCst);
            assert_eq!((was, unsafe { ((one + 64) as *const u32).read_volatile() }), (round, round - 1));
            let bytes = vec![round as u8; 3000 + round as usize];
            // Over the end of the first block.
            assert_eq!(unsafe { copy((one + BLOCK - 1000) as *mut u8, bytes.as_ptr(), bytes.len()) } as usize, one + BLOCK - 1000);
            let there = unsafe { std::slice::from_raw_parts((two + BLOCK - 1000) as *const u8, bytes.len()) };
            assert!(there == bytes && unsafe { ((two + BLOCK + 2000 + round as usize) as *const u8).read_volatile() } != round as u8);
            kept += usize::from(!writable(one) && !writable(two));
            for view in [one, two] {
                assert_eq!(guard(view, view + SIZE), Some(pages(view)), "round {round}");
                assert_eq!(guard(view, view + SIZE), Some(Vec::new()), "round {round}");
            }
        }
        assert!(kept > 10, "the guard stayed {kept} times: {:?}", crate::titlewrite::DONE);
        // What is there already is written all the same, and told: a copy
        // whose card side is ahead needs the block (CP-A25, LD-A1). It
        // stays guarded; the next asking says written, at every view.
        // (Was: "nothing to tell", `guard` answering `Some(Vec::new())`.)
        let mut stayed = 0;
        for _ in 0..10 {
            quiet();
            // SAFETY (all): as above.
            unsafe { ((one + 64) as *mut u32).write_volatile(198) };
            let same = unsafe { std::slice::from_raw_parts((one + BLOCK - 900) as *const u8, 1500) }.to_vec();
            unsafe { copy((one + BLOCK - 900) as *mut u8, same.as_ptr(), same.len()) };
            stayed += usize::from(!writable(one) && !writable(two));
        }
        assert!(stayed > 5, "the guard stayed {stayed} times of 10");
        assert_eq!(guard(one, one + SIZE), Some(pages(one)), "told though it changed nothing");
        assert_eq!(guard(two, two + SIZE), Some(pages(two)), "at the other view too");
        assert_eq!(guard(one, one + SIZE), Some(Vec::new()));
        // Many stores to a block: it is opened.
        quiet();
        for k in 0..20 {
            unsafe { ((one + 128 + k * 4) as *mut u32).write_volatile(7) };
        }
        assert!(writable(one));
        crate::titlewrite::ON_IN_TEST.set(false);
        drop_views(section, &[one, two], SIZE);
        crate::title_memory_section_gone(section);
    }

    /// Waits for a moment with no change of mapping under way (other tests'
    /// moments of it make a store open its block, as before).
    fn quiet_mapping() {
        while title_memory_reading_now().is_none() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// Guards both views of `size` bytes, then runs `store` (the title's
    /// write at a view) until it was done beside the guard: the block at
    /// `at` stayed read-only at both views. A store that opened the block
    /// (a change of mapping meanwhile) is tried again with the guards made
    /// anew; `before` runs before each try.
    fn beside_try(one: usize, two: usize, size: usize, at: usize, before: impl Fn(), store: impl Fn()) {
        for _ in 0..100 {
            for view in [one, two] {
                assert!(guard(view, view + size).is_some());
                guard(view, view + size);
            }
            quiet_mapping();
            before();
            store();
            if !writable(one + at) && !writable(two + at) {
                return;
            }
        }
        panic!("no store was ever done beside the guard: the block was opened each time");
    }

    /// A store of the title's done beside a guard tells the texture pass as
    /// the fault that opens the block does (CP-A25: the pass reads the new
    /// texels): at every view of the page, once while the bit stands, and
    /// again after an asking took the bit. Of no other block.
    #[test]
    fn a_title_store_beside_a_guard_tells_the_texture_pass_at_every_view() {
        const SIZE: usize = 2 * BLOCK;
        let (section, one, two) = two_views(SIZE);
        crate::title_memory_section(section, SIZE as u64, true);
        let both = [(one, SIZE), (two, SIZE)];
        crate::titlewrite::ON_IN_TEST.set(true);
        TELLS_IN_TEST.set(true);
        let at = BLOCK + 8;
        // SAFETY (all): the view, read-only by our hand; the handler does it.
        let store = |v: u64| unsafe { ((one + at) as *mut u64).write_volatile(v) };
        let mut want = vec![one + BLOCK, two + BLOCK];
        want.sort_unstable();
        beside_try(one, two, SIZE, at, || drop(told_in(&both, true)), || store(0x1234));
        assert_eq!(told_in(&both, false), want, "told at both views, and of the block written only");
        store(0x1235);
        assert!(!writable(one + at), "still beside the guard");
        assert_eq!(told_in(&both, false), want, "the bit stands: told once");
        for view in [one, two] {
            assert!(guard(view, view + SIZE).is_some());
        }
        told_in(&both, true);
        quiet_mapping();
        store(0x1236);
        assert_eq!(told_in(&both, false), want, "an asking took the bit: told again");
        TELLS_IN_TEST.set(false);
        crate::titlewrite::ON_IN_TEST.set(false);
        drop_views(section, &[one, two], SIZE);
        crate::title_memory_section_gone(section);
    }

    /// Control: with the texture tell off (`VICTORY_GUARD_TELLS_TEXTURES=0`)
    /// a store beside the guard tells the pass of nothing, as the opening
    /// fault does not either.
    #[test]
    fn a_title_store_beside_a_guard_tells_nobody_with_the_texture_tell_off() {
        const SIZE: usize = 2 * BLOCK;
        let (section, one, two) = two_views(SIZE);
        crate::title_memory_section(section, SIZE as u64, true);
        let both = [(one, SIZE), (two, SIZE)];
        crate::titlewrite::ON_IN_TEST.set(true);
        TELLS_IN_TEST.set(false);
        let at = BLOCK + 8;
        // SAFETY: as above.
        let store = || unsafe { ((one + at) as *mut u64).write_volatile(0x1234) };
        beside_try(one, two, SIZE, at, || drop(told_in(&both, true)), store);
        assert!(told_in(&both, false).is_empty());
        crate::titlewrite::ON_IN_TEST.set(false);
        drop_views(section, &[one, two], SIZE);
        crate::title_memory_section_gone(section);
    }

    /// A title write that leaves a value as it is (a counter set to the 0 it
    /// holds, a `memset` of zeros) is told all the same: a copy whose card
    /// side was left ahead of title memory (a shader counted up there:
    /// `unified_back`, `WC_NO_BACK=2`, `fastcopy`) takes the block whole at
    /// the next asking and the card gets the 0 (CP-A25, LD-A1). The copy
    /// is modelled by what it does with the asking's answer: the blocks said
    /// written go from title memory to the card whole.
    #[test]
    fn a_counter_reset_beside_the_guard_reaches_a_copy_left_on_the_card() {
        unsafe extern "system-unwind" fn real_set(to: *mut u8, byte: i32, n: usize) -> *mut u8 {
            // SAFETY: by the caller.
            unsafe { std::ptr::write_bytes(to, byte as u8, n) };
            to
        }
        type Set = unsafe extern "system-unwind" fn(*mut u8, i32, usize) -> *mut u8;
        const SIZE: usize = 2 * BLOCK;
        let (section, one, two) = two_views(SIZE);
        crate::title_memory_section(section, SIZE as u64, true);
        crate::titlewrite::ON_IN_TEST.set(true);
        // SAFETY: of that signature.
        let set: Set = unsafe { std::mem::transmute(crate::titlewrite::import("memset", real_set as *const () as usize)) };
        assert_ne!(set as usize, real_set as *const () as usize, "ours is bound");
        let at = BLOCK + 64;
        // SAFETY (all): words of the views.
        let held = || unsafe { ((two + at) as *const u32).read_volatile() };
        let run = |form: &str, value: u32, write: &dyn Fn()| {
            // Title memory holds what it holds, the card 7 (a shader counted).
            let before = held();
            let was_card = 7u32;
            beside_try(one, two, SIZE, at, || (), write);
            let pages = guard(one, one + SIZE).unwrap();
            let card = if pages.contains(&((one + at) / PAGE)) { held() } else { was_card };
            assert_eq!(card, value, "{form}: title memory held {before}, now {value}; the card kept {was_card}");
            assert!(!pages.contains(&(one / PAGE)), "{form}: the block that was not written is not told");
        };
        run("store of the value held", 0, &|| unsafe { ((one + at) as *mut u32).write_volatile(0) });
        run("memset of the value held", 0, &|| unsafe {
            set((one + at) as *mut u8, 0, 4);
        });
        // Controls (the old code sends these too): a change, by both forms.
        run("store of a new value", 5, &|| unsafe { ((one + at) as *mut u32).write_volatile(5) });
        run("memset of a new value", 6 * 0x0101_0101, &|| unsafe {
            set((one + at) as *mut u8, 6, 4);
        });
        crate::titlewrite::ON_IN_TEST.set(false);
        drop_views(section, &[one, two], SIZE);
        crate::title_memory_section_gone(section);
    }

    /// Guards a one-block section's two views (taken twice, so clean).
    fn guarded_pair() -> (usize, usize, usize) {
        let (section, one, two) = two_views(BLOCK);
        crate::title_memory_section(section, BLOCK as u64, true);
        for view in [one, two] {
            assert!(guard(view, view + BLOCK).is_some());
            guard(view, view + BLOCK);
        }
        (section, one, two)
    }

    /// Another thread reads what a put has just written, and asks, before
    /// the put has set its bit: it is told the block is written (CP-A25: the
    /// store came before the submit), and the bit is still there for the
    /// asking after.
    #[test]
    fn a_store_seen_by_another_thread_is_told_to_its_asking() {
        use std::sync::atomic::Ordering::Relaxed;
        let _cold = cold_flag(true);
        let (section, one, two) = guarded_pair();
        let page = |view: usize| view / PAGE;
        let mut seen = None;
        for _ in 0..200 {
            put_count(one / BLOCK).store(0, Relaxed);
            let done = put_beside(one / BLOCK, 1, |delta| {
                // SAFETY: a byte of the section's only page.
                unsafe { ((one + 100).wrapping_add(delta) as *mut u8).write_volatile(9) };
                // The bytes are in, the bit is not: another thread reads
                // them (as the flag, count or pointer it waits for) and asks.
                seen = Some(std::thread::scope(|s| {
                    s.spawn(|| {
                        // SAFETY: the view the title reads it by.
                        let x = unsafe { ((two + 100) as *const u8).read_volatile() };
                        (x, guard(two, two + BLOCK))
                    })
                    .join()
                    .unwrap()
                }));
            });
            if done == Beside::Done {
                break;
            }
            // (Other tests hold changes of mapping.)
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let (x, asked) = seen.expect("a put was done");
        assert_eq!(x, 9, "it read the bytes");
        assert_eq!(asked, Some(vec![page(two)]), "and was told they are written");
        // The bit came meanwhile and was not taken by that asking: the next
        // asking, at both views, says written, once.
        assert_eq!(guard(one, one + BLOCK), Some(vec![page(one)]));
        assert_eq!(guard(two, two + BLOCK), Some(vec![page(two)]));
        assert_eq!(guard(one, one + BLOCK), Some(Vec::new()));
        // Control: with no put under way nothing is written.
        assert_eq!(guard(two, two + BLOCK), Some(Vec::new()));
        drop_views(section, &[one, two], BLOCK);
        crate::title_memory_section_gone(section);
    }

    /// Serialises the tests that read or set the cold flag
    /// ([`BESIDE_COLD`], on in the tests unless one turns it off).
    static COLD_TESTS: Mutex<()> = Mutex::new(());

    /// The cold flag as `on` for the test; back on when dropped.
    struct ColdFlag(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

    fn cold_flag(on: bool) -> ColdFlag {
        let only = COLD_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        BESIDE_COLD.store(on, std::sync::atomic::Ordering::Relaxed);
        ColdFlag(only)
    }

    impl Drop for ColdFlag {
        fn drop(&mut self) {
            BESIDE_COLD.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Puts a byte into the block of `view` beside its guard, and while the
    /// bytes are in and the bit is not set, runs `other` on another thread
    /// (joined before the put goes on): what it saw. A put refused by other
    /// tests' changes of mapping is tried again.
    fn during_put<T: Send>(view: usize, other: impl Fn() -> T + Sync) -> T {
        let mut seen = None;
        for _ in 0..2000 {
            put_count(view / BLOCK).store(0, std::sync::atomic::Ordering::Relaxed);
            let done = put_beside(view / BLOCK, 1, |delta| {
                // SAFETY: a byte of the section's page.
                unsafe { ((view + 100).wrapping_add(delta) as *mut u8).write_volatile(9) };
                seen = Some(std::thread::scope(|s| s.spawn(&other).join().unwrap()));
            });
            if done == Beside::Done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        seen.expect("a put was done")
    }

    /// An asking through `published` (the shortcut of `writes_with`, hot at
    /// every submission) that comes while a put is between its bytes and its
    /// bit is not told "nothing written" (CP-A25). Control: with no put in
    /// flight it is told so.
    #[test]
    fn published_does_not_say_nothing_written_while_a_put_is_in_flight() {
        let _cold = cold_flag(true);
        let (section, one, two) = guarded_pair();
        let block = one / BLOCK;
        PUBLISHED.set(block);
        assert!(published(one, one + BLOCK), "control: nothing in flight, nothing written");
        let inside = during_put(one, || published(one, one + BLOCK));
        assert!(!inside, "told nothing written with a put in flight");
        drop_views(section, &[one, two], BLOCK);
        crate::title_memory_section_gone(section);
    }

    /// An asking that publishes a block as clean while a put is in flight
    /// does not leave it published (the put's own clear may have come before).
    #[test]
    fn publish_leaves_a_block_unpublished_while_a_put_is_in_flight() {
        let _cold = cold_flag(true);
        let (section, one, two) = guarded_pair();
        let block = one / BLOCK;
        publish(&[block]);
        assert!(PUBLISHED.all(block, block + 1), "control: published with no put in flight");
        PUBLISHED.clear(block);
        let inside = during_put(one, || {
            publish(&[block]);
            PUBLISHED.all(block, block + 1)
        });
        assert!(!inside, "published with a put in flight");
        drop_views(section, &[one, two], BLOCK);
        crate::title_memory_section_gone(section);
    }

    /// A range of two blocks, the first of them written (the shortcut for a
    /// range with all clean does not apply), asked while a put is in flight
    /// at the second: the second is told written, by the per-word look.
    /// Control: with no put in flight it is not.
    #[test]
    fn a_word_of_blocks_names_the_one_with_a_put_in_flight() {
        const SIZE: usize = 2 * BLOCK;
        let _cold = cold_flag(true);
        let (section, one, two) = two_views(SIZE);
        crate::title_memory_section(section, SIZE as u64, true);
        let second = |view: usize| (view + BLOCK) / PAGE;
        let open_first = || {
            // SAFETY: the first block of the view, opened by the handler.
            unsafe { ((one + 8) as *mut u8).write_volatile(1) };
        };
        for view in [one, two] {
            assert!(guard(view, view + SIZE).is_some());
            guard(view, view + SIZE);
        }
        open_first();
        let told = guard(one, one + SIZE).unwrap();
        assert!(!told.contains(&second(one)), "control: with no put in flight the second block is clean");
        open_first();
        let told = during_put(one + BLOCK, || guard(one, one + SIZE)).unwrap();
        assert!(told.contains(&second(one)), "the block with a put in flight is told written: {told:?}");
        assert!(told.contains(&(one / PAGE)), "and the written first one");
        drop_views(section, &[one, two], SIZE);
        crate::title_memory_section_gone(section);
    }

    /// The tail of a put, by hand: the bits of its views set (the BESIDE
    /// claim), then PUBLISHED cleared, then the count lowered, in the order
    /// of [`put_beside`]. Run by the hook between an asking's two loads
    /// ([`between_loads`]): a put that finishes there.
    fn finish_put(flight: InFlight, views: [usize; 2]) -> Box<dyn FnOnce()> {
        Box::new(move || {
            for view in views {
                BESIDE.claim(view / BLOCK);
            }
            for view in views {
                PUBLISHED.clear(view / BLOCK);
            }
            drop(flight);
        })
    }

    fn put_in_flight(views: [usize; 2]) -> InFlight {
        InFlight::raise(&[views[0], views[1], 0, 0, 0, 0, 0, 0])
    }

    fn reset_bits(views: [usize; 2]) {
        for view in views {
            BESIDE.take(view / BLOCK);
            PUBLISHED.clear(view / BLOCK);
        }
    }

    /// P1-D, the shortcut of `published`: a put that finishes between the
    /// two loads of the asking (the bytes were seen, so its count was raised
    /// before) is not missed: told "written", never "nothing written"
    /// (CP-A25). Control: with no put in flight it is told "nothing written".
    #[test]
    fn published_sees_a_put_that_finishes_between_its_two_loads() {
        let _cold = cold_flag(true);
        let (section, one, two) = guarded_pair();
        reset_bits([one, two]);
        PUBLISHED.set(one / BLOCK);
        assert!(published(one, one + BLOCK), "control: nothing in flight, nothing written");
        let flight = put_in_flight([one, two]);
        BETWEEN.with(|h| *h.borrow_mut() = Some(finish_put(flight, [one, two])));
        let told_clean = published(one, one + BLOCK);
        assert!(BETWEEN.with(|h| h.borrow().is_none()), "the put's tail ran between the loads");
        assert!(!told_clean, "told nothing written for a put that finished between the loads");
        assert!(BESIDE.any(one / BLOCK, one / BLOCK + 1), "and its bit is there for the next asking");
        reset_bits([one, two]);
        drop_views(section, &[one, two], BLOCK);
        crate::title_memory_section_gone(section);
    }

    /// P1-D, the shortcut of `guard` (all clean, no bit, nothing in flight):
    /// the same interleave must name the block written.
    #[test]
    fn guard_shortcut_sees_a_put_that_finishes_between_its_two_loads() {
        let _cold = cold_flag(true);
        let (section, one, two) = guarded_pair();
        reset_bits([one, two]);
        assert_eq!(guard(one, one + BLOCK), Some(Vec::new()), "control: clean and nothing in flight");
        let flight = put_in_flight([one, two]);
        BETWEEN.with(|h| *h.borrow_mut() = Some(finish_put(flight, [one, two])));
        let told = guard(one, one + BLOCK).unwrap();
        assert!(BETWEEN.with(|h| h.borrow().is_none()), "the put's tail ran between the loads");
        assert!(told.contains(&(one / PAGE)), "the block of a put that finished between the loads is told written: {told:?}");
        reset_bits([one, two]);
        drop_views(section, &[one, two], BLOCK);
        crate::title_memory_section_gone(section);
    }

    /// P1-D, the per-word look of `guard` (the first block of the range
    /// written, so the shortcut does not apply): the second block's put
    /// finishes between the word's two loads and is named written.
    #[test]
    fn guard_per_word_sees_a_put_that_finishes_between_its_two_loads() {
        const SIZE: usize = 2 * BLOCK;
        let _cold = cold_flag(true);
        let (section, one, two) = two_views(SIZE);
        crate::title_memory_section(section, SIZE as u64, true);
        for view in [one, two] {
            assert!(guard(view, view + SIZE).is_some());
            guard(view, view + SIZE);
        }
        reset_bits([one + BLOCK, two + BLOCK]);
        // SAFETY: the first block of the view, opened by the handler.
        unsafe { ((one + 8) as *mut u8).write_volatile(1) };
        let flight = put_in_flight([one + BLOCK, two + BLOCK]);
        BETWEEN.with(|h| *h.borrow_mut() = Some(finish_put(flight, [one + BLOCK, two + BLOCK])));
        let told = guard(one, one + SIZE).unwrap();
        assert!(BETWEEN.with(|h| h.borrow().is_none()), "the put's tail ran between the loads");
        assert!(told.contains(&((one + BLOCK) / PAGE)), "the second block is told written: {told:?}");
        assert!(told.contains(&(one / PAGE)), "and the written first one");
        reset_bits([one + BLOCK, two + BLOCK]);
        drop_views(section, &[one, two], SIZE);
        crate::title_memory_section_gone(section);
    }

    /// P2-E: after a put has set its bits and before it has told the texture
    /// pass, an asking (by another thread, here by the hook) takes the bit
    /// and publishes the block; a second put of the block then tells
    /// nobody (the bit was not new to it). The block must still read
    /// "written" to the next asking until the first put's tell is made, so
    /// that the submission is not told "nothing written" ahead of the tell.
    /// Control: after the put returns, the count is down.
    #[test]
    fn a_block_stays_in_flight_until_its_tell_is_made() {
        let _cold = cold_flag(true);
        let (section, one, two) = guarded_pair();
        reset_bits([one, two]);
        let seen = std::rc::Rc::new(std::cell::Cell::new(None));
        let mut done = false;
        for _ in 0..2000 {
            put_count(one / BLOCK).store(0, std::sync::atomic::Ordering::Relaxed);
            let said = seen.clone();
            BEFORE_TELL.with(|h| {
                *h.borrow_mut() = Some(Box::new(move || {
                    for view in [one, two] {
                        BESIDE.take(view / BLOCK);
                        PUBLISHED.set(view / BLOCK);
                    }
                    said.set(Some(published(one, one + BLOCK)));
                }))
            });
            let result = put_beside(one / BLOCK, 1, |delta| {
                // SAFETY: a byte of the section's page.
                unsafe { ((one + 100).wrapping_add(delta) as *mut u8).write_volatile(9) };
            });
            if result == Beside::Done {
                done = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(done, "a put was done");
        assert_eq!(seen.get(), Some(false), "an asking before the tell is told nothing written");
        assert!(!in_flight(one / BLOCK, one / BLOCK + 1), "control: the count is down once the put returned");
        BEFORE_TELL.with(|h| h.borrow_mut().take());
        reset_bits([one, two]);
        drop_views(section, &[one, two], BLOCK);
        crate::title_memory_section_gone(section);
    }

    /// With the cold flag off (neither switch on at launch) the four looks
    /// at the puts in flight are not made: a put in flight is not seen by
    /// any of them, as before the fix. (Control: the three tests above, with
    /// the flag on, see it.)
    #[test]
    fn with_neither_switch_on_the_askings_do_not_look_at_the_puts_in_flight() {
        const SIZE: usize = 2 * BLOCK;
        let _cold = cold_flag(false);
        let (section, one, two) = two_views(SIZE);
        crate::title_memory_section(section, SIZE as u64, true);
        for view in [one, two] {
            assert!(guard(view, view + SIZE).is_some());
            guard(view, view + SIZE);
        }
        let b0 = one / BLOCK;
        // A put in flight at both blocks, by hand: the counters stand.
        let flight = [InFlight::raise(&[one, 0, 0, 0, 0, 0, 0, 0]), InFlight::raise(&[one + BLOCK, 0, 0, 0, 0, 0, 0, 0])];
        assert!(INFLIGHT_ANY.load(std::sync::atomic::Ordering::SeqCst) >= 2);
        // published()
        PUBLISHED.set(b0);
        assert!(published(one, one + BLOCK), "published(): not looked at");
        // publish()
        PUBLISHED.clear(b0);
        publish(&[b0]);
        assert!(PUBLISHED.all(b0, b0 + 1), "publish(): not looked at");
        // guard(): the shortcut, then the per-word look with the first block written.
        assert_eq!(guard(one, one + SIZE), Some(Vec::new()), "guard() shortcut: not looked at");
        // SAFETY: the first block of the view, opened by the handler.
        unsafe { ((one + 8) as *mut u8).write_volatile(1) };
        let told = guard(one, one + SIZE).unwrap();
        assert!(!told.contains(&((one + BLOCK) / PAGE)), "guard() per word: not looked at: {told:?}");
        drop(flight);
        drop_views(section, &[one, two], SIZE);
        crate::title_memory_section_gone(section);
    }

    /// A tell in the store path waits for the views' lock (read) and the told
    /// ranges' lock: the longest wait of each is kept, for the host line
    /// (WT-A1: the store's handler had no such wait before). A holder of the
    /// views' lock for 40 ms is waited for, and seen.
    #[test]
    fn the_tell_of_a_store_times_its_wait_for_the_views_lock() {
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let (section, one, two) = guarded_pair();
        TELLS_IN_TEST.set(true);
        let mut done = false;
        for _ in 0..2000 {
            put_count(one / BLOCK).store(0, std::sync::atomic::Ordering::Relaxed);
            let held = std::cell::Cell::new(None);
            let result = put_beside(one / BLOCK, 1, |delta| {
                // SAFETY: a byte of the section's page.
                unsafe { ((one + 100).wrapping_add(delta) as *mut u8).write_volatile(9) };
                // Another thread takes the views' lock for writing, and
                // says so before the tell comes to it.
                let (said, heard) = channel();
                held.set(Some(std::thread::spawn(move || {
                    let lock = crate::inplace::views_held_for_test();
                    said.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(40));
                    drop(lock);
                })));
                heard.recv().unwrap();
            });
            if let Some(holder) = held.take() {
                holder.join().unwrap();
            }
            if result == Beside::Done {
                done = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(done, "a put was done");
        let waited = Duration::from_nanos(crate::titlewrite::tell_wait_max(0));
        let all = Duration::from_nanos(crate::titlewrite::tell_wait_max(2));
        assert!(waited >= Duration::from_millis(20), "the views' lock was held 40 ms, the longest wait kept is {waited:?}");
        assert!(all >= waited, "the whole tell took at least that: {all:?}");
        assert!(crate::titlewrite::line().expect("a line").contains("the longest waits in a tell"));
        TELLS_IN_TEST.set(false);
        drop_views(section, &[one, two], BLOCK);
        crate::title_memory_section_gone(section);
    }

    /// The real copy-up of a card copy whose card side is ahead of title
    /// memory (a shader counted up to 7 there; title memory and the copy's
    /// CPU side hold 0), after the title stored the 0 it holds beside the
    /// guard (told, CP-A25, LD-A1): which modes send the block whole, so
    /// that the card gets the 0.
    ///
    /// - A copy as before (no switch, and `WC_NO_BACK=2`, upstream's rule,
    ///   which keeps no stores: `wc_no_back_2_skips_what_upstream_skips`),
    ///   and a copy `unified_back` left (with `unified_keep_stores` 0, the
    ///   default): the block goes up whole, the card has the 0.
    /// - A copy that keeps stores (`WC_NO_BACK=1`, `unified_keep_stores` 1,
    ///   `VICTORY_SEND_CHANGED`): it compares title memory with its CPU side
    ///   by the dword and sends what differs (`Shadow::take_now`), and the 0
    ///   equals the 0 there: nothing goes up and the card keeps 7. This mode
    ///   cannot pass: the copy cannot know that the title wrote the same
    ///   value (the doc of `send_changed` says so); telling it takes a flag
    ///   per block that the copy reads, which this fix does not add.
    #[test]
    fn a_same_value_store_reaches_a_card_that_is_ahead_through_the_copy() {
        use crate::shadow::Shadow;
        const SIZE: usize = 2 * BLOCK;
        let (section, one, two) = two_views(SIZE);
        crate::title_memory_section(section, SIZE as u64, true);
        crate::titlewrite::ON_IN_TEST.set(true);
        let at = BLOCK + 64;
        // (name, left on the card by unified_back, keeps stores, sends whole)
        for (name, left, keeps, whole) in [
            ("a copy as before / WC_NO_BACK=2", false, false, true),
            ("unified_back left, unified_keep_stores 0", true, false, true),
            ("keeps stores (WC_NO_BACK=1, unified_keep_stores 1, send_changed)", false, true, false),
        ] {
            // The card's side, as sends and the shader leave it.
            let mut card = vec![0u8; SIZE];
            let data = Box::leak(vec![0u8; SIZE].into_boxed_slice()).as_mut_ptr();
            let copy = Shadow::unbacked_guarded(one as u64, data, SIZE as u64);
            let send = |card: &mut Vec<u8>, dirty: &[(usize, usize)]| {
                for &(a, b) in dirty {
                    card[a..b].copy_from_slice(&copy.cpu_side(one + a, b - a));
                }
            };
            // Title memory is zeros; the copy takes it, the card gets it.
            for view in [one, two] {
                assert!(guard(view, view + SIZE).is_some());
                guard(view, view + SIZE);
            }
            copy.update(one, SIZE);
            let first = copy.take_dirty();
            send(&mut card, &first);
            if left {
                copy.left_on_the_card();
            }
            if keeps {
                copy.keep_stores();
            }
            // A shader counts up on the card, left there.
            card[at] = 7;
            assert_eq!(copy.update(one, SIZE), 0, "{name}: nothing new, nothing taken");
            assert!(copy.take_dirty().is_empty(), "{name}: nothing is sent while nothing is written");
            assert_eq!(card[at], 7);
            // The title stores the 0 title memory holds, beside the guard.
            let keep_before = crate::perf::UNIFIED_KEEP_STORES.on();
            // SAFETY: the view, read-only by our hand; the handler does it.
            let store = || unsafe { ((one + at) as *mut u32).write_volatile(0) };
            beside_try(one, two, SIZE, at, || (), store);
            copy.update(one, SIZE);
            let dirty = copy.take_dirty();
            send(&mut card, &dirty);
            // (Another test may have turned unified_keep_stores on meanwhile.)
            if left && (keep_before || crate::perf::UNIFIED_KEEP_STORES.on()) {
                continue;
            }
            if whole {
                assert!(
                    dirty.iter().any(|&(a, b)| a <= at && at < b),
                    "{name}: the block with the same-value store goes up (sent {dirty:?})"
                );
                assert_eq!(card[at], 0, "{name}: the card got the 0 title memory holds");
                assert!(dirty.iter().all(|&(a, _)| a >= BLOCK), "{name}: the block not written is not sent: {dirty:?}");
            } else {
                assert!(dirty.is_empty(), "{name}: compared dword by dword, the same 0 is not sent: {dirty:?}");
                assert_eq!(card[at], 7, "{name}: the card keeps what the shader left (the known limit)");
            }
        }
        crate::titlewrite::ON_IN_TEST.set(false);
        drop_views(section, &[one, two], SIZE);
        crate::title_memory_section_gone(section);
    }

    /// A refused same-value store is counted once: the put of weight 1 was
    /// refused (the block's share is used up) and the store opens the block
    /// as any; the second put of weight 8 that followed counted the same
    /// refusal again.
    #[test]
    fn a_refused_same_value_store_is_counted_once() {
        use crate::titlewrite::{R, refused_count};
        const SIZE: usize = 2 * BLOCK;
        let (section, one, two) = two_views(SIZE);
        crate::title_memory_section(section, SIZE as u64, true);
        crate::titlewrite::ON_IN_TEST.set(true);
        let at = BLOCK + 64;
        let mut seen = None;
        for _ in 0..100 {
            for view in [one, two] {
                assert!(guard(view, view + SIZE).is_some());
                guard(view, view + SIZE);
            }
            quiet_mapping();
            put_count((one + at) / BLOCK).store(crate::titlewrite::MOST, std::sync::atomic::Ordering::Relaxed);
            let before = refused_count(R::Full);
            // SAFETY: the view, read-only by our hand; the handler does it. The
            // section holds zeros: the same value.
            unsafe { ((one + at) as *mut u32).write_volatile(0) };
            let counted = refused_count(R::Full) - before;
            if counted > 0 {
                seen = Some(counted);
                break;
            }
        }
        crate::titlewrite::ON_IN_TEST.set(false);
        assert_eq!(seen, Some(1), "one refusal, counted once");
        assert!(writable(one + at), "the refused store opened its block, as any");
        drop_views(section, &[one, two], SIZE);
        crate::title_memory_section_gone(section);
    }

    /// The same-value gap of [`a_same_value_store_reaches_a_card_that_is_ahead_through_the_copy`]
    /// closed for the real thing: a copy that upstream's rule keeps on the
    /// card (`WC_NO_BACK=2`, found by `Shadow::wc_upstream_keeps` itself in
    /// write-combined title memory, the flag `wcnb_up` it sets), asked through
    /// `watch::nothing_new` (the journal route's check, as `Shadow::nothing_new` asks it)
    /// and refreshed through `update`/`take_dirty`. A shader counted up to 7 on
    /// the card; the title stores the 0 title memory holds, beside the guard:
    /// `nothing_new` says "something new", the block goes up whole, the card
    /// has the 0. Control: before the store `nothing_new` says "nothing new"
    /// and nothing is sent.
    #[test]
    fn a_same_value_store_reaches_a_card_that_is_ahead_under_the_real_wc_no_back_flag() {
        use crate::shadow::Shadow;
        use std::sync::atomic::Ordering::Relaxed;
        const SIZE: usize = 16 * BLOCK;
        let (section, one, two) = two_views(SIZE);
        crate::title_memory_section(section, SIZE as u64, true);
        crate::titlewrite::ON_IN_TEST.set(true);
        crate::wcnoback::title_memory_write_combined(one, SIZE);
        crate::wcnoback::TEST_UPSTREAM.store(true, Relaxed);
        crate::wcnoback::TEST_RT.store(false, Relaxed);
        crate::perf::WC_NO_BACK.set("2").unwrap();
        let at = BLOCK + 64;
        let mut card = vec![0u8; SIZE];
        let data = Box::leak(vec![0u8; SIZE].into_boxed_slice()).as_mut_ptr();
        let copy = Shadow::unbacked_guarded(one as u64, data, SIZE as u64);
        assert!(copy.wc_upstream_keeps(), "the real flag: kept on the card (the 0.4.5 config)");
        assert!(!copy.stores_kept(), "and no keep_stores: whole blocks go up");
        let send = |card: &mut Vec<u8>, dirty: &[(usize, usize)]| {
            for &(a, b) in dirty {
                card[a..b].copy_from_slice(&copy.cpu_side(one + a, b - a));
            }
        };
        for view in [one, two] {
            assert!(guard(view, view + SIZE).is_some());
            guard(view, view + SIZE);
        }
        copy.update(one, SIZE);
        let first = copy.take_dirty();
        send(&mut card, &first);
        // The title writes 5 there (a first store, beside the guard); the
        // asking that finds it publishes the block.
        // SAFETY (both): the view, read-only by our hand; the handler does it.
        beside_try(one, two, SIZE, at, || (), || unsafe { ((one + at) as *mut u32).write_volatile(5) });
        copy.update(one, SIZE);
        let second = copy.take_dirty();
        send(&mut card, &second);
        assert_eq!(card[at], 5);
        // A shader counts up on the card, left there.
        card[at] = 7;
        assert_eq!(copy.update(one, SIZE), 0);
        // (What `Shadow::nothing_new` asks the journal, the copy taken whole
        // after every asking so far.)
        // (The block the title wrote: only the blocks an asking found written
        // are published.)
        let taken = vec![u64::MAX; SIZE / PAGE];
        let nothing_new = || nothing_new(one + BLOCK, one + 2 * BLOCK, one / PAGE, &taken, u64::MAX);
        assert!(nothing_new(), "control: nothing written, nothing new");
        assert!(copy.take_dirty().is_empty(), "control: nothing is sent");
        // The title stores the 5 it holds again: the same value.
        beside_try(one, two, SIZE, at, || (), || unsafe { ((one + at) as *mut u32).write_volatile(5) });
        assert!(!nothing_new(), "the same-value store beside the guard is something new");
        copy.update(one, SIZE);
        let dirty = copy.take_dirty();
        send(&mut card, &dirty);
        crate::titlewrite::ON_IN_TEST.set(false);
        crate::wcnoback::TEST_UPSTREAM.store(false, Relaxed);
        crate::perf::WC_NO_BACK.set("0").unwrap();
        crate::wcnoback::title_memory_write_combined_released(one, SIZE);
        assert!(dirty.iter().any(|&(a, b)| a <= at && at < b), "the block goes up whole: {dirty:?}");
        assert_eq!(card[at], 5, "the card got the 5 title memory holds");
        assert!(nothing_new(), "taken: nothing new again");
        drop_views(section, &[one, two], SIZE);
        crate::title_memory_section_gone(section);
    }

    /// A thread below normal priority takes no mapping permit: a remap
    /// asked while it is inside a put is granted at once (it opens its
    /// block, as before). Control: a thread at normal priority is let in.
    #[test]
    fn a_thread_below_normal_priority_holds_no_mapping_permit() {
        use std::sync::mpsc::channel;
        use std::time::{Duration, Instant};
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_IDLE};
        let (section, one, two) = guarded_pair();
        // Control, this thread.
        let mut entered = false;
        for _ in 0..200 {
            if put_beside(one / BLOCK, 1, |_| entered = true) == Beside::Done {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(entered, "a thread at normal priority is let in");
        let (entered_tx, entered_rx) = channel();
        let (release_tx, release_rx) = channel::<()>();
        let low = std::thread::spawn(move || {
            // SAFETY: a plain call on this thread.
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_IDLE) };
            put_beside(one / BLOCK, 1, |_| {
                entered_tx.send(()).ok();
                // Descheduled for long, holding what it holds.
                release_rx.recv_timeout(Duration::from_secs(3)).ok();
            })
        });
        let inside = entered_rx.recv_timeout(Duration::from_millis(300)).is_ok();
        let began = Instant::now();
        let (granted_tx, granted_rx) = channel();
        let remap = std::thread::spawn(move || {
            let remapping = title_memory_remapping();
            granted_tx.send(()).ok();
            drop(remapping);
        });
        let granted = granted_rx.recv_timeout(Duration::from_millis(50)).is_ok();
        let waited = began.elapsed();
        release_tx.send(()).ok();
        remap.join().unwrap();
        let result = low.join().unwrap();
        assert!(!inside && granted, "the remap waited {waited:?} for a thread at idle priority inside its put");
        assert_eq!(result, Beside::Cannot);
        drop_views(section, &[one, two], BLOCK);
        crate::title_memory_section_gone(section);
    }

    /// A copy puts at most 4 KiB beside the guards under one hold of the
    /// mapping permits. Control: all of it is there, and in pieces.
    #[test]
    fn a_copy_beside_the_guards_goes_in_pieces_of_four_kib() {
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
        static LONGEST: AtomicUsize = AtomicUsize::new(0);
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "system-unwind" fn real(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
            LONGEST.fetch_max(n, Relaxed);
            CALLS.fetch_add(1, Relaxed);
            // SAFETY: by the caller.
            unsafe { std::ptr::copy(from, to, n) };
            to
        }
        const SIZE: usize = 2 * BLOCK;
        let (section, one, two) = two_views(SIZE);
        crate::title_memory_section(section, SIZE as u64, true);
        for view in [one, two] {
            assert!(guard(view, view + SIZE).is_some());
            guard(view, view + SIZE);
        }
        crate::titlewrite::ON_IN_TEST.set(true);
        let copy = crate::titlewrite::copy_for_test(real as *const () as usize);
        // SAFETY: of that signature.
        let copy: unsafe extern "system-unwind" fn(*mut u8, *const u8, usize) -> *mut u8 = unsafe { std::mem::transmute(copy) };
        let bytes: Vec<u8> = (0..40_000u32).map(|k| (k % 251) as u8 | 1).collect();
        quiet_mapping();
        LONGEST.store(0, Relaxed);
        CALLS.store(0, Relaxed);
        // SAFETY: inside the first block of the view.
        unsafe { copy((one + 100) as *mut u8, bytes.as_ptr(), bytes.len()) };
        let there = unsafe { std::slice::from_raw_parts((two + 100) as *const u8, bytes.len()) };
        assert!(there == bytes, "all of it is there");
        let (longest, calls) = (LONGEST.load(Relaxed), CALLS.load(Relaxed));
        assert!(calls >= 10, "{calls} calls");
        assert!(longest <= 4096, "one hold of the permits put {longest} bytes");
        crate::titlewrite::ON_IN_TEST.set(false);
        drop_views(section, &[one, two], SIZE);
        crate::title_memory_section_gone(section);
    }

    /// The title's store at one place of its code (`st` is that place):
    /// four go in beside the guard, the fifth is too many and opens the
    /// block (the place is learned), and after the guards are taken anew
    /// whether the next store there is let in. Returns whether it opened the
    /// block.
    fn a_place_fills_a_block(st: unsafe fn(usize, u64)) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        const SIZE: usize = 2 * BLOCK;
        let (section, one, two) = two_views(SIZE);
        crate::title_memory_section(section, SIZE as u64, true);
        for view in [one, two] {
            assert!(guard(view, view + SIZE).is_some());
            guard(view, view + SIZE);
        }
        crate::titlewrite::ON_IN_TEST.set(true);
        put_count(one / BLOCK).store(0, Relaxed);
        quiet_mapping();
        for k in 0..4 {
            // SAFETY: the view; the handler does it.
            unsafe { st(one + 8 * (k + 1), 1000 + k as u64) };
        }
        assert!(!writable(one), "the first four are put in beside the guard");
        // The fifth is too many: the block is opened, and the place learned.
        // SAFETY: as above.
        unsafe { st(one + 8 * 5, 1005) };
        assert!(writable(one), "opened for too many");
        for view in [one, two] {
            guard(view, view + SIZE);
            guard(view, view + SIZE);
        }
        quiet_mapping();
        put_count(one / BLOCK).store(0, Relaxed);
        // SAFETY: as above.
        unsafe { st(one + 8 * 6, 1006) };
        let opened = writable(one);
        crate::titlewrite::ON_IN_TEST.set(false);
        drop_views(section, &[one, two], SIZE);
        crate::title_memory_section_gone(section);
        opened
    }

    /// A place in the code whose store filled a block (a fifth came) is
    /// learned at once: its next store is refused and opens its block (the
    /// old rule let it in four more blocks' worth first).
    #[test]
    fn a_site_that_filled_a_block_is_refused_at_its_next_store() {
        #[inline(never)]
        unsafe fn st(at: usize, value: u64) {
            // SAFETY: by the caller.
            unsafe { (at as *mut u64).write_volatile(value) };
        }
        assert!(a_place_fills_a_block(st), "the place is refused at its next store");
    }

    /// The refusals are counted: a mapping change under way, a block not
    /// guarded, a block that has had its share.
    #[test]
    fn what_is_not_done_beside_the_guards_is_counted() {
        use crate::titlewrite::{R, refused_count};
        use std::sync::atomic::Ordering::Relaxed;
        let (section, one, two) = guarded_pair();
        let counts = || [R::Busy, R::NotGuarded, R::Full].map(refused_count);
        let before = counts();
        {
            let _remapping = title_memory_remapping();
            assert_eq!(put_beside(one / BLOCK, 1, |_| panic!("a mapping change is under way")), Beside::Cannot);
        }
        put_count(one / BLOCK).store(crate::titlewrite::MOST, Relaxed);
        assert_eq!(put_beside(one / BLOCK, 1, |_| panic!("it has had its share")), Beside::Full);
        put_count(one / BLOCK).store(0, Relaxed);
        assert_eq!(put_beside(1, 1, |_| panic!("not guarded")), Beside::Cannot);
        let after = counts();
        assert_eq!([after[0] - before[0], after[1] - before[1], after[2] - before[2]], [1, 1, 1]);
        // A thread below normal priority.
        // (Counted by the thread that met it: the counts of the process are
        // the other tests' too.)
        std::thread::spawn(move || {
            use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST};
            let low = refused_count(R::Low);
            // SAFETY: a plain call on this thread.
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) };
            assert_eq!(put_beside(one / BLOCK, 1, |_| panic!("below normal")), Beside::Cannot);
            assert_eq!(refused_count(R::Low), low + 1);
        })
        .join()
        .unwrap();
        drop_views(section, &[one, two], BLOCK);
        crate::title_memory_section_gone(section);
        // A place of the code that filled a block.
        #[inline(never)]
        unsafe fn st2(at: usize, value: u64) {
            // SAFETY: by the caller.
            unsafe { (at as *mut u64).write_volatile(value) };
        }
        let dense = refused_count(R::Dense);
        assert!(a_place_fills_a_block(st2));
        assert!(refused_count(R::Dense) > dense, "the dense place's refusal is counted");
    }

    /// Of a page taken before, what is taken again is the kernel's pages
    /// written since; where they are not known, all of it.
    #[test]
    fn memory_its_owner_tells_of_is_answered_without_the_kernel() {
        // No memory is there: nothing may ask the kernel or read it.
        let start = 0x7e00_0000_0000usize;
        let len = 4 * PAGE;
        assert!(own(start, len));
        let (first, pages) = writes(start, start + len, false).expect("answered from the journal");
        assert!(pages.is_empty());
        assert!(asked(start + PAGE, start + 2 * PAGE).is_some());
        // A copy that took its pages at `first` holds all of it.
        assert!(nothing_new(start, start + len, start / PAGE, &[first; 4], 0));

        // Bytes 0x1100..0x2100 of the second page: its parts 1 and 2.
        owner_wrote(start + PAGE + 0x1100, 0x1000);
        let (second, pages) = writes(start, start + len, false).expect("answered from the journal");
        assert_eq!(pages.len(), 1);
        let (page, write) = pages[0];
        assert_eq!(page, start / PAGE + 1);
        assert!(first < write && write < second);
        assert_eq!(parts_written(&[(page, first)]), [0b110]);
        assert!(!nothing_new(start, start + len, start / PAGE, &[first; 4], 0));
        assert!(nothing_new(start, start + len, start / PAGE, &[second; 4], 0));

        // A write across two pages is told of both; a range that is only
        // partly owned is not owned.
        owner_wrote(start + 3 * PAGE - 4, 8);
        let (_, pages) = writes(start, start + len, false).expect("answered from the journal");
        assert_eq!(pages.iter().map(|p| p.0 - start / PAGE).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(!owned(start / PAGE + 3, start / PAGE + 5));

        disown(start);
        assert!(!owned(start / PAGE, start / PAGE + 1));
    }

    #[test]
    fn what_is_taken_again_is_what_was_written() {
        // SAFETY: a fresh write-watched allocation, freed at the end.
        let p = unsafe {
            VirtualAlloc(std::ptr::null(), 4 * PAGE, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE)
        } as usize;
        assert_ne!(p, 0);
        let write = |at: usize| {
            // SAFETY: committed pages of ours.
            unsafe { ((p + at) as *mut u8).write_volatile(1) }
        };
        let tracked = track(p, 4 * PAGE, false).expect("watched");
        // (Other tests' memory was here.)
        (0..4).for_each(|page| write(page * PAGE + 5));
        assert_eq!(tracked.take(p, p + 4 * PAGE), [(p, p + 4 * PAGE)], "never taken");
        assert!(tracked.take(p, p + 4 * PAGE).is_empty());
        write(PAGE + 5000);
        write(PAGE + 8192);
        write(PAGE + 65535);
        write(2 * PAGE);
        assert_eq!(
            tracked.take(p, p + 4 * PAGE),
            [(p + PAGE + 4096, p + PAGE + 3 * 4096), (p + 2 * PAGE - 4096, p + 2 * PAGE + 4096)]
        );
        write(2 * PAGE + 70);
        // Two askings' writes are in what is taken after both.
        assert!(writes(p, p + 4 * PAGE, false).is_some());
        write(2 * PAGE + 9000);
        assert_eq!(tracked.take(p, p + 4 * PAGE), [(p + 2 * PAGE, p + 2 * PAGE + 4096), (p + 2 * PAGE + 8192, p + 2 * PAGE + 12288)]);
        // SAFETY: our allocation.
        unsafe { VirtualFree(p as *mut _, 0, MEM_RELEASE) };
    }

    /// The frames pages were last landed in.
    #[test]
    fn landed_pages_are_known_by_their_frame() {
        static LANDED: Landed = Landed([const { std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()) }; Landed::PIECES]);
        let landed = &LANDED;
        for page in [0, 5, Landed::PAGES - 1, Landed::PAGES, 7 * Landed::PAGES + 3] {
            assert!(!landed.since(page, 0, 100));
            landed.note(page, 100);
            assert!(landed.since(page, 100, 100) && landed.since(page, 0, 100) && landed.since(page, 90, 110));
            assert!(!landed.since(page, 101, 110));
            landed.note(page, 0x1_0000_0005);
            assert!(landed.since(page, 0x1_0000_0000, 0x1_0000_0007) && !landed.since(page, 0x1_0000_0006, 0x1_0000_0007));
            assert!(!landed.since(page + 1, 0, 0x1_0000_0007));
        }
        landed.note(usize::MAX / 4096, 1);
        assert!(!landed.since(usize::MAX / 4096, 0, 1));
    }

    /// The set of blocks against another of the same.
    #[test]
    fn blocks_are_a_set() {
        let (mut set, mut other) = (Blocks::new(), BTreeSet::new());
        let mut seed = 1u64;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        for round in 0..40_000 {
            // About the ends of pieces and words.
            let block = [0, 63, Blocks::IN_PIECE, 3 * Blocks::IN_PIECE - 70][next(4)] + next(140);
            if next(3) == 0 {
                assert_eq!(set.remove(block), other.remove(&block));
            } else {
                assert_eq!(set.insert(block), other.insert(block));
            }
            assert_eq!(set.contains(block), other.contains(&block));
            if round % 64 == 0 {
                let a = [0, 63, Blocks::IN_PIECE, 3 * Blocks::IN_PIECE - 70][next(4)] + next(140);
                let b = a + [next(10), next(300), 2 * Blocks::IN_PIECE + next(100)][next(3)];
                assert!(set.range(a..b).eq(other.range(a..b).copied()), "{a}..{b}");
                assert!(set.range(a..).eq(other.range(a..).copied()) && set.range(..).eq(other.iter().copied()));
                assert!(set.range(a..=b).eq(other.range(a..=b).copied()));
                assert_eq!(set.len(), other.len());
            }
        }
        assert_eq!(set.range(5..usize::MAX).next(), other.range(5..).next().copied());
    }

    /// What is known of a block by its bit is so at every view of its page:
    /// the write through one takes the bits of all.
    #[test]
    fn bits_go_at_every_view() {
        const SIZE: usize = 2 * BLOCK;
        let (section, one, two) = two_views(SIZE);
        let ask = |at: usize| writes(at, at + SIZE, true).expect("a view");
        for at in [one, two, one, two] {
            ask(at);
        }
        assert!(published(one, one + SIZE) && published(two, two + SIZE));
        let (before, _) = ask(two);
        // SAFETY: the first view, opened by the handler.
        unsafe { ((one + BLOCK + 8) as *mut u8).write(1) };
        assert!(published(one, one + BLOCK) && published(two, two + BLOCK), "the other block is as it was");
        assert!(!published(one + BLOCK, one + SIZE) && !published(two + BLOCK, two + SIZE));
        let told = |at: usize| ask(at).1.iter().find(|w| w.0 == (at + BLOCK) / PAGE).map_or(0, |w| w.1);
        assert!(told(two) > before && told(one) > before);
        drop_views(section, &[one, two], SIZE);
    }

    /// While the kernel writes through one view, the same page at another
    /// is told as written at every asking, and the first is not guarded.
    #[test]
    fn what_the_kernel_writes_through_is_not_guarded_for_another_view() {
        let (section, one, two) = two_views(BLOCK);
        let page = one / PAGE;
        assert_eq!(guard(one, one + BLOCK), Some(vec![page]));
        assert_eq!(guard(one, one + BLOCK), Some(Vec::new()));
        let writing = kernel_writing(two, 100);
        for _ in 0..3 {
            assert_eq!(guard(one, one + BLOCK), Some(vec![page]), "the kernel may be writing it");
            assert!(writable(two));
        }
        assert!(!written_since_taken(one, 8), "by whom is not known");
        drop(writing);
        assert_eq!(guard(one, one + BLOCK), Some(vec![page]));
        assert!(!writable(two));
        assert_eq!(guard(one, one + BLOCK), Some(Vec::new()));
        // SAFETY: opened by the handler.
        unsafe { ((two + 8) as *mut u8).write(1) };
        assert_eq!(guard(one, one + BLOCK), Some(vec![page]));
        drop_views(section, &[one, two], BLOCK);
    }

    /// What shaders wrote, put in past the guards and told at one view, is
    /// told at the others, whose copies have not got it; and so is what we
    /// wrote while a submission's one asking stands.
    #[test]
    fn what_is_put_in_beside_the_guards_is_told_at_every_view() {
        let (section, one, two) = two_views(BLOCK);
        writes(two, two + BLOCK, true).expect("a view");
        let (before, _) = writes(two, two + BLOCK, true).expect("a view");
        assert!(published(two, two + BLOCK));
        landed_beside(&[one / 4096 + 3], &[(one + 3 * 4096, 16)]);
        let (_, told) = writes(two, two + BLOCK, true).expect("a view");
        assert!(told.iter().any(|w| w.0 == two / PAGE && w.1 > before), "{told:?} after {before}");
        assert!(landed_lately(two + 3 * 4096, 16, 1) && !landed_lately(two + 4 * 4096, 16, 1));
        drop_views(section, &[one, two], BLOCK);
    }

    /// A view is cut in two by the runtime: until that is done, its pages
    /// count as written wherever else they are shown.
    #[test]
    fn a_view_being_split_leaves_its_pages_unguarded_elsewhere() {
        const SIZE: usize = 3 * BLOCK;
        let (section, one, two) = two_views(SIZE);
        let pages: Vec<usize> = (0..3).map(|k| one / PAGE + k).collect();
        assert_eq!(guard(one, one + SIZE), Some(pages.clone()));
        assert_eq!(guard(one, one + SIZE), Some(Vec::new()));
        let changing = title_memory_remapping();
        title_memory_splitting(two, SIZE);
        title_memory_unmapping(two, SIZE);
        for _ in 0..2 {
            assert_eq!(guard(one, one + SIZE), Some(pages.clone()), "written through the part that stays");
        }
        // The first and last page stay mapped.
        for k in [0, 2] {
            title_memory_remapped(two + k * BLOCK, BLOCK);
            crate::inplace::title_memory_view(two + k * BLOCK, BLOCK, section, (k * BLOCK) as u64);
        }
        drop(changing);
        assert_eq!(guard(one, one + SIZE), Some(pages));
        assert_eq!(guard(one, one + SIZE), Some(Vec::new()));
        assert!(!writable(two) && writable(two + BLOCK) && !writable(two + 2 * BLOCK));
        drop_views(section, &[one, two], SIZE);
    }

    /// A page shown in more than `MANY_VIEWS` views is guarded at each by
    /// itself: the others stay writable, and nothing looks through them all.
    #[test]
    fn a_page_of_many_views_is_guarded_one_view_at_a_time() {
        let (section, one, two) = two_views(BLOCK);
        let filler = one + (1 << 45);
        for n in 0..MANY_VIEWS {
            crate::inplace::title_memory_view(filler + n * BLOCK, BLOCK, section, 0);
        }
        assert_eq!(guard(one, one + BLOCK), Some(vec![one / PAGE]));
        assert!(writable(two), "another view of it is left alone");
        // SAFETY: the guarded view, opened by the handler.
        unsafe { ((one + 8) as *mut u8).write(1) };
        assert_eq!(guard(one, one + BLOCK), Some(vec![one / PAGE]));
        title_memory_remapped(filler, MANY_VIEWS * BLOCK);
        drop_views(section, &[one, two], BLOCK);
    }

    /// A write or mapping that runs past the end of the address space (a
    /// title's `fread` with a huge count) covers up to the end; the sum used
    /// to overflow. Up there no test has guarded blocks.
    #[test]
    fn ranges_past_the_address_space_end_do_not_overflow() {
        let top = usize::MAX - 16;
        writing(top, PAGE);
        title_memory_remapped(top, usize::MAX);
    }
}

#[cfg(test)]
mod mapping_tests {
    use super::{title_memory_reading, title_memory_remapping};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    /// A change of mapping waits for a read in place that is under way, and
    /// a read in place waits for a change of mapping.
    #[test]
    fn reads_in_place_and_remappings_wait_for_each_other() {
        // A reader holds; the change does not begin until it lets go.
        let changed = Arc::new(AtomicBool::new(false));
        let reading = title_memory_reading();
        let (began, wait) = mpsc::channel();
        let change = {
            let changed = changed.clone();
            std::thread::spawn(move || {
                began.send(()).unwrap();
                let _changing = title_memory_remapping();
                changed.store(true, Ordering::SeqCst);
            })
        };
        wait.recv().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(!changed.load(Ordering::SeqCst), "the mapping changed under a read in place");
        drop(reading);
        change.join().unwrap();
        assert!(changed.load(Ordering::SeqCst));
        // A change holds; the read does not begin until it is done.
        let read = Arc::new(AtomicBool::new(false));
        let changing = title_memory_remapping();
        let (began, wait) = mpsc::channel();
        let reader = {
            let read = read.clone();
            std::thread::spawn(move || {
                began.send(()).unwrap();
                let _reading = title_memory_reading();
                read.store(true, Ordering::SeqCst);
            })
        };
        wait.recv().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(!read.load(Ordering::SeqCst), "a read in place began during a change of mapping");
        drop(changing);
        reader.join().unwrap();
        assert!(read.load(Ordering::SeqCst));
    }

    /// Stream fix 1: with `map_first` a change that waits for a read in
    /// place is seen waiting (a refresh group then lets go between textures,
    /// `crate::texture::refresh_group`), and is not once it has its turn.
    /// Off, nothing is counted.
    #[test]
    fn a_change_waiting_for_a_reader_is_seen_with_map_first() {
        for on in [false, true] {
            let reading = title_memory_reading();
            let (began, wait) = mpsc::channel();
            let change = std::thread::spawn(move || {
                super::map_first_here(Some(on));
                began.send(()).unwrap();
                let _changing = title_memory_remapping();
            });
            wait.recv().unwrap();
            let asked = std::time::Instant::now();
            while on && !super::remap_waiting() {
                assert!(asked.elapsed() < Duration::from_secs(5), "the change is not seen waiting");
                std::thread::yield_now();
            }
            if !on {
                std::thread::sleep(Duration::from_millis(50));
                assert!(!super::remap_waiting(), "counted with map_first off");
            }
            // The reader lets go, as a group does when it sees the change.
            drop(reading);
            change.join().unwrap();
            assert!(!super::remap_waiting());
        }
    }
}

#[cfg(test)]
mod many_askers_tests {
    use super::{PAGE, writes};
    use windows_sys::Win32::System::Memory::*;

    /// Threads that write pages and ask about overlapping ranges at the same
    /// time: whoever wrote a page before asking is told of that write (by
    /// its own asking or by one that took the kernel's answer before it).
    #[test]
    fn no_write_is_lost_between_askers() {
        const MEM_WRITE_WATCH: u32 = 0x20_0000;
        const PAGES: usize = 48;
        const THREADS: usize = 8;
        // SAFETY: a reservation of our own, freed at the end.
        let at = unsafe {
            VirtualAlloc(std::ptr::null(), PAGES * PAGE, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE)
        } as usize;
        assert!(at != 0 && at.is_multiple_of(PAGE));
        std::thread::scope(|s| {
            for t in 0..THREADS {
                s.spawn(move || {
                    let mut last = [0u64; PAGES];
                    let mut seed = t as u64 * 7919 + 1;
                    let mut next = |n: usize| {
                        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                        (seed >> 33) as usize % n
                    };
                    for _ in 0..4000 {
                        let page = next(PAGES);
                        let from = page - next(page.min(12) + 1);
                        let to = page + 1 + next((PAGES - page).min(12));
                        // SAFETY: committed memory of ours; what the racing
                        // writers leave in it does not matter.
                        unsafe { ((at + page * PAGE + t * 8) as *mut u64).write_volatile(1) };
                        let (now, written) = writes(at + from * PAGE, at + to * PAGE, false).expect("write-watched");
                        let number = written.iter().find(|w| w.0 == at / PAGE + page).map_or(0, |w| w.1);
                        assert!(number > last[page], "page {page}: {number} is not after {}", last[page]);
                        for l in &mut last[from..to] {
                            *l = now;
                        }
                    }
                });
            }
        });
        // SAFETY: the reservation made above.
        unsafe { VirtualFree(at as *mut _, 0, MEM_RELEASE) };
    }

    /// The same of view memory, which is guarded: what its bits answer
    /// misses no write either, however often blocks are opened and guarded
    /// again between.
    #[test]
    fn no_write_to_views_is_lost_between_askers() {
        writes_to_views_are_not_lost::<1>(0);
    }

    /// The same with blocks that rest after a write ([`super::rest`]).
    #[test]
    fn no_write_to_resting_views_is_lost_between_askers() {
        writes_to_views_are_not_lost::<1>(50);
        writes_to_views_are_not_lost::<3>(50);
    }

    /// The same of pages shown at three addresses, each of which has copies
    /// of its own: a write through any of them, or put past the guards, is
    /// told at all. A fourth view comes and goes meanwhile, and is written
    /// too. (The first assertion fails within a few rounds if a guard holds
    /// for one address only, `VICTORY_VIEW_GUARD=0`.)
    #[test]
    fn no_write_through_another_view_is_lost_between_askers() {
        writes_to_views_are_not_lost::<3>(0);
    }

    /// With [`super::guard_lock_split`]: eight threads write the blocks of a view
    /// and ask about them, as many at once as can be (faults opening alone
    /// race askings that guard again and kernel writes): every write is
    /// told by the next asking of every thread.
    #[test]
    fn no_write_is_lost_between_askers_when_faults_open_alone() {
        super::GUARD_LOCK_SPLIT_TEST.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let opens = super::SPLIT_STATS[super::SPLIT_OPENS].load(std::sync::atomic::Ordering::Relaxed);
        writes_to_views_are_not_lost::<1>(0);
        writes_to_views_are_not_lost::<1>(50);
        writes_to_views_are_not_lost::<3>(0);
        assert!(super::SPLIT_STATS[super::SPLIT_OPENS].load(std::sync::atomic::Ordering::Relaxed) > opens, "no fault opened alone");
        super::GUARD_LOCK_SPLIT_TEST.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// The same with every thread at `map_decouple=3` in place of
    /// [`super::guard_lock_split`].
    #[test]
    fn no_write_is_lost_between_askers_when_faults_open_alone_at_level_3() {
        super::map_decouple_here(Some(3));
        let opens = super::SPLIT_STATS[super::SPLIT_OPENS].load(std::sync::atomic::Ordering::Relaxed);
        writes_to_views_are_not_lost::<1>(0);
        writes_to_views_are_not_lost::<1>(50);
        writes_to_views_are_not_lost::<3>(0);
        assert!(super::SPLIT_STATS[super::SPLIT_OPENS].load(std::sync::atomic::Ordering::Relaxed) > opens, "no fault opened alone");
        super::map_decouple_here(None);
    }

    /// `open_unlocked`: the same, every thread with the switch on and the
    /// writers opening blocks for writing at times, as the title's copies do
    /// (with three views every block is aliased: the locked path; with one,
    /// most go outside the lock).
    #[test]
    fn no_write_is_lost_between_askers_when_copies_open_unlocked() {
        use std::sync::atomic::Ordering::SeqCst;
        super::OPEN_FIRST_IN_TEST.set(true);
        let opened = super::OPENS[0].load(SeqCst);
        writes_to_views_are_not_lost::<1>(0);
        writes_to_views_are_not_lost::<1>(50);
        assert!(super::OPENS[0].load(SeqCst) > opened, "none opened outside the lock");
        let declined = super::OPENS[3].load(SeqCst);
        writes_to_views_are_not_lost::<3>(0);
        assert!(super::OPENS[3].load(SeqCst) > declined, "no aliased block fell back to the lock");
        super::OPEN_FIRST_IN_TEST.set(false);
    }

    /// `alias_protect_unlocked`: the same, every thread at `map_decouple=3`,
    /// with the protection changed outside the lock (`guard_outside`) and
    /// the switch on: pages shown at three addresses (a fourth comes and
    /// goes) are opened and armed with all their views outside the lock.
    #[test]
    fn no_write_is_lost_between_askers_when_aliased_blocks_protect_unlocked() {
        use std::sync::atomic::Ordering::Relaxed;
        super::map_decouple_here(Some(3));
        super::ALIAS_HERE.set(Some(true));
        super::GUARD_OUTSIDE_HERE.set(Some(true));
        let [faults, runs] = [super::ALIAS_FAULTS_OUT, super::ALIAS_RUNS_OUT].map(|i| super::ALIAS_STATS[i].load(Relaxed));
        writes_to_views_are_not_lost::<3>(0);
        writes_to_views_are_not_lost::<3>(50);
        writes_to_views_are_not_lost::<1>(0);
        // (Other tests take the counters for their lines: more, not equal.)
        assert!(super::ALIAS_STATS[super::ALIAS_FAULTS_OUT].load(Relaxed) > faults, "no aliased fault opened outside the lock");
        assert!(super::ALIAS_STATS[super::ALIAS_RUNS_OUT].load(Relaxed) > runs, "no aliased run armed outside the lock");
        super::GUARD_OUTSIDE_HERE.set(None);
        super::ALIAS_HERE.set(None);
        super::map_decouple_here(None);
    }

    /// `port_guard`: the same with both its parts on every thread, at
    /// `map_decouple=3`, with `guard_outside` and `alias_protect_unlocked`
    /// on: askings pass others' armings, and armings settle their notes the
    /// `free` way.
    #[test]
    fn no_write_is_lost_between_askers_when_askings_pass_armings() {
        use std::sync::atomic::Ordering::Relaxed;
        super::map_decouple_here(Some(3));
        super::ALIAS_HERE.set(Some(true));
        super::GUARD_OUTSIDE_HERE.set(Some(true));
        super::PORT_HERE.set(Some((true, true)));
        let count = || [super::PS_NOW, super::PS_QUEUED, super::PS_LEFT].map(|i| super::PORT_STATS[i].load(Relaxed));
        let before = count();
        writes_to_views_are_not_lost::<3>(0);
        writes_to_views_are_not_lost::<3>(50);
        writes_to_views_are_not_lost::<1>(0);
        let after = count();
        assert!(after[0] + after[1] > before[0] + before[1], "no arming settled the free way");
        eprintln!(
            "views race with port_guard: settled at once {}, left {}, blocks passed {}",
            after[0] - before[0],
            after[1] - before[1],
            after[2] - before[2]
        );
        super::PORT_HERE.set(None);
        super::GUARD_OUTSIDE_HERE.set(None);
        super::ALIAS_HERE.set(None);
        super::map_decouple_here(None);
    }

    /// (Every thread at the caller's `map_decouple` level.)
    fn writes_to_views_are_not_lost<const VIEWS: usize>(rest: u64) {
        let level = super::DECOUPLE_HERE.get();
        let open_first = super::OPEN_FIRST_IN_TEST.get();
        // (`alias_protect_unlocked` and `guard_outside` as the caller's.)
        let (aliases, outside) = (super::ALIAS_HERE.get(), super::GUARD_OUTSIDE_HERE.get());
        // (`port_guard`'s parts as the caller's.)
        let port = super::PORT_HERE.get();
        let rest = std::time::Duration::from_micros(rest);
        const PAGES: usize = 12;
        const THREADS: usize = 8;
        // SAFETY: views of a section of our own.
        let (section, all): (usize, [usize; VIEWS]) = unsafe {
            let section = CreateFileMappingW(
                -1isize as _,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                (PAGES * PAGE) as u32,
                std::ptr::null(),
            );
            crate::title_memory_section(section as usize, (PAGES * PAGE) as u64, true);
            let all = std::array::from_fn(|_| {
                let at = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, PAGES * PAGE).Value as usize;
                assert!(at != 0 && at.is_multiple_of(PAGE));
                super::title_memory_remapped(at, PAGES * PAGE);
                crate::title_memory_view(at, PAGES * PAGE, section as usize, 0);
                at
            });
            (section as usize, all)
        };
        let by_bits = std::sync::atomic::AtomicUsize::new(0);
        let past = std::sync::atomic::AtomicUsize::new(0);
        let title_beside = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            // (With `open_unlocked`, one view too: blocks guarded alone
            // become aliased and are opened as such while it comes and goes.)
            if VIEWS > 1 || open_first {
                s.spawn(move || {
                    super::map_decouple_here(level);
                    super::REST_IN_TEST.set(rest);
                    super::OPEN_UNLOCKED_HERE.set(open_first.then_some(true));
                    super::ALIAS_HERE.set(aliases);
                    super::GUARD_OUTSIDE_HERE.set(outside);
                    super::PORT_HERE.set(port);
                    let mut last = [0u64; VIEWS];
                    for round in 0..300usize {
                        let (page, asked) = (round * 5 % PAGES, round % VIEWS);
                        // SAFETY (all): a view of one page of the section,
                        // this thread's alone.
                        let one = unsafe {
                            MapViewOfFile(section as _, FILE_MAP_WRITE, 0, (page * PAGE) as u32, PAGE).Value as usize
                        };
                        assert_ne!(one, 0);
                        super::title_memory_remapped(one, PAGE);
                        crate::title_memory_view(one, PAGE, section, (page * PAGE) as u64);
                        unsafe { ((one + THREADS * 8) as *mut u64).write_volatile(round as u64) };
                        let (now, written) =
                            writes(all[asked] + page * PAGE, all[asked] + (page + 1) * PAGE, true).expect("a view");
                        let number = written.first().map_or(0, |w| w.1);
                        assert!(number > last[asked], "page {page}, through a new view: {number} is not after {}", last[asked]);
                        last[asked] = now.max(last[asked]);
                        {
                            let _changing = super::title_memory_remapping();
                            super::title_memory_unmapping(one, PAGE);
                            unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: one as *mut _ }) };
                        }
                        last = [last[asked]; VIEWS];
                    }
                });
            }
            for t in 0..THREADS {
                let (by_bits, past, title_beside) = (&by_bits, &past, &title_beside);
                s.spawn(move || {
                    super::map_decouple_here(level);
                    super::REST_IN_TEST.set(rest);
                    super::OPEN_UNLOCKED_HERE.set(open_first.then_some(true));
                    super::ALIAS_HERE.set(aliases);
                    super::GUARD_OUTSIDE_HERE.set(outside);
                    super::PORT_HERE.set(port);
                    let mut last = [[0u64; PAGES]; VIEWS];
                    let mut seed = t as u64 * 7919 + 1;
                    let mut next = |n: usize| {
                        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                        (seed >> 33) as usize % n
                    };
                    for _ in 0..500 {
                        let page = next(PAGES);
                        let from = page - next(page.min(3) + 1);
                        let to = page + 1 + next((PAGES - page).min(3));
                        // Written through one view, asked about at another.
                        let (through, asked) = (all[next(VIEWS)], next(VIEWS));
                        #[allow(unused_assignments)]
                        let mut how = 0;
                        let (at, last) = (all[asked], &mut last[asked]);
                        if next(4) != 0 {
                            // As in the test above, or after a word of ours,
                            // or past the guard.
                            let word = through + page * PAGE + t * 8;
                            // SAFETY (both): as above.
                            // (Waited for: other tests hold changes of mapping.)
                            // (Some as a copy of the title's, or a store of it, does.)
                            if next(3) == 0
                                && super::put_beside(word / PAGE, 1, |delta| unsafe {
                                    (word.wrapping_add(delta) as *mut u64).write_volatile(3);
                                }) == super::Beside::Done
                            {
                                title_beside.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                let (now, written) = writes(at + from * PAGE, at + to * PAGE, true).expect("a view");
                                let number = written.iter().find(|w| w.0 == at / PAGE + page).map_or(0, |w| w.1);
                                assert!(number > last[page], "page {page}, beside: {number} is not after {}", last[page]);
                                for l in &mut last[from..to] {
                                    *l = now;
                                }
                                continue;
                            }
                            let reading = (next(3) == 0).then(super::title_memory_reading);
                            how = usize::from(reading.is_some());
                            let beside = reading.as_ref().and_then(|_| crate::inplace::beside(word, 8));
                            if let Some(to) = beside {
                                unsafe { (to as *mut u64).write_volatile(2) };
                                super::landed_beside(&[word / 4096], &[(word, 8)]);
                                past.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                assert_eq!(unsafe { (word as *const u64).read_volatile() }, 2, "put elsewhere");
                            } else {
                                how += 2;
                                if next(4) == 0 {
                                    super::writing(word, 8);
                                    how += 4;
                                }
                                // (As a copy of the title's that opens the
                                // block first, `open_unlocked`.)
                                if open_first && next(2) == 0 {
                                    super::opened_for_writing(word);
                                    how += 8;
                                }
                                unsafe { (word as *mut u64).write_volatile(1) };
                            }
                        } else {
                            // Nothing written: what is asked counts as before.
                            by_bits.fetch_add(
                                usize::from(super::published(at + from * PAGE, at + to * PAGE)),
                                std::sync::atomic::Ordering::Relaxed,
                            );
                            let (now, _) = writes(at + from * PAGE, at + to * PAGE, true).expect("a view");
                            for l in &mut last[from..to] {
                                *l = now;
                            }
                            continue;
                        }
                        let (now, written) = writes(at + from * PAGE, at + to * PAGE, true).expect("a view");
                        let number = written.iter().find(|w| w.0 == at / PAGE + page).map_or(0, |w| w.1);
                        assert!(
                            number > last[page],
                            "{VIEWS} views, page {page}, through {:x} ({how}), asked at {:x}: {number} is not after {}",
                            through / PAGE + page,
                            at / PAGE + page,
                            last[page]
                        );
                        for l in &mut last[from..to] {
                            *l = now;
                        }
                    }
                });
            }
        });
        assert!(by_bits.into_inner() > 0, "the bits answered none");
        assert!(past.into_inner() > 0, "nothing was put past the guards");
        assert!(title_beside.into_inner() > 0, "nothing of the title's was put in beside the guards");
        // (The view stays: at its address other tests' memory would be told
        // of these writes.)
    }

    /// A range of a placeholder with views in it is known whole, its holes
    /// among it, until something is mapped into one, unmapped from it or
    /// allocated there. A hole that is no placeholder's is asked about.
    #[test]
    fn holes_are_known_until_the_runtime_tells() {
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        const BLOCKS: usize = 8;
        // SAFETY (all): a placeholder and a section of our own, which stay.
        let (at, section) = unsafe {
            let at = VirtualAlloc2(
                GetCurrentProcess(),
                std::ptr::null(),
                BLOCKS * PAGE,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
                PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            ) as usize;
            let section =
                CreateFileMappingW(-1isize as _, std::ptr::null(), PAGE_READWRITE, 0, (BLOCKS * PAGE) as u32, std::ptr::null());
            (at, section)
        };
        let map = |block: usize| unsafe {
            let to = at + block * PAGE;
            VirtualFree(to as *mut _, PAGE, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER);
            let view = MapViewOfFile3(
                section,
                GetCurrentProcess(),
                to as *const _,
                (block * PAGE) as u64,
                PAGE,
                MEM_REPLACE_PLACEHOLDER,
                PAGE_READWRITE,
                std::ptr::null_mut(),
                0,
            );
            assert_eq!(view.Value as usize, to);
            super::title_memory_remapped(to, PAGE);
        };
        map(1);
        map(5);
        assert!(super::placeholder(at / PAGE) && super::placeholder(at / PAGE + 7) && !super::placeholder(at / PAGE + 5));
        let end = at + BLOCKS * PAGE;
        let ask = |since: u64| -> (u64, Vec<usize>) {
            let (now, written) = writes(at, end, true).expect("a view");
            (now, written.into_iter().filter(|w| w.1 > since).map(|w| w.0 - at / PAGE).collect())
        };
        let (first, all) = ask(0);
        assert_eq!(all, (0..BLOCKS).collect::<Vec<_>>());
        assert!(super::published(at, end), "with its holes");
        // Written; mapped into; unmapped.
        unsafe { ((at + 5 * PAGE) as *mut u8).write_volatile(1) };
        assert!(!super::published(at, end));
        let (second, all) = ask(first);
        assert_eq!(all, [5]);
        map(2);
        assert!(!super::published(at, end));
        let (third, all) = ask(second);
        assert_eq!(all, [2]);
        unsafe { ((at + 2 * PAGE) as *mut u8).write_volatile(1) };
        let (fourth, all) = ask(third);
        assert_eq!(all, [2]);
        super::title_memory_unmapping(at + 5 * PAGE, PAGE);
        unsafe {
            let view = MEMORY_MAPPED_VIEW_ADDRESS { Value: (at + 5 * PAGE) as *mut _ };
            UnmapViewOfFile2(GetCurrentProcess(), view, MEM_PRESERVE_PLACEHOLDER);
        }
        let (fifth, all) = ask(fourth);
        assert_eq!(all, [5]);
        assert!(super::published(at, end));
        // Told of memory there, though there is none: asked about again.
        super::title_memory_allocated(at, PAGE);
        assert!(!super::published(at, end));
        let (_, all) = ask(fifth);
        assert_eq!(all, []);
        // A reservation of the ordinary kind is no placeholder.
        let plain = unsafe { VirtualAlloc(std::ptr::null(), PAGE, MEM_RESERVE, PAGE_NOACCESS) } as usize;
        assert!(!super::placeholder(plain / PAGE));
        super::look_at_holes();
        assert!(!super::published(at, end), "block 0 stays asked about");
        assert!(super::published(at + PAGE, end), "the others are as they were");
        super::title_memory_unmapping(at, BLOCKS * PAGE);
    }

    /// Pages mapped into a placeholder, written and unmapped again, each by a
    /// thread of its own as the runtime does it, while others ask about all
    /// of it: what was written, and that a page came or went, is told to
    /// whoever asks after it, and blocks are known by their bits meanwhile.
    #[test]
    fn no_mapping_is_lost_between_askers() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        const BLOCKS: usize = 12;
        // SAFETY (all): a placeholder and a section of our own, which stay.
        let (at, section) = unsafe {
            let at = VirtualAlloc2(
                GetCurrentProcess(),
                std::ptr::null(),
                BLOCKS * PAGE,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
                PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            ) as usize;
            for block in 0..BLOCKS - 1 {
                VirtualFree((at + block * PAGE) as *mut _, PAGE, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER);
            }
            let section =
                CreateFileMappingW(-1isize as _, std::ptr::null(), PAGE_READWRITE, 0, (BLOCKS * PAGE) as u32, std::ptr::null());
            (at, section as usize)
        };
        let end = at + BLOCKS * PAGE;
        let (stop, by_bits) = (AtomicBool::new(false), AtomicUsize::new(0));
        let number = |written: &[(usize, u64)], block: usize| written.iter().find(|w| w.0 == at / PAGE + block).map_or(0, |w| w.1);
        std::thread::scope(|s| {
            let mappers: Vec<_> = (0..4usize)
                .map(|t| {
                    let number = &number;
                    s.spawn(move || {
                        for round in 0..120 {
                            let block = t * 3 + round % 3;
                            let to = at + block * PAGE;
                            let (before, _) = writes(at, end, true).expect("a view");
                            unsafe {
                                let view = MapViewOfFile3(
                                    section as _,
                                    GetCurrentProcess(),
                                    to as *const _,
                                    (block * PAGE) as u64,
                                    PAGE,
                                    MEM_REPLACE_PLACEHOLDER,
                                    PAGE_READWRITE,
                                    std::ptr::null_mut(),
                                    0,
                                );
                                assert_eq!(view.Value as usize, to);
                                super::title_memory_remapped(to, PAGE);
                                (to as *mut u8).write_volatile(round as u8);
                            }
                            let (mapped, written) = writes(at, end, true).expect("a view");
                            assert!(number(&written, block) > before, "mapped and written: not told");
                            unsafe { ((to + 9) as *mut u8).write_volatile(round as u8) };
                            let (again, written) = writes(to, to + PAGE, true).expect("a view");
                            assert!(number(&written, block) > mapped, "written again: not told");
                            super::title_memory_unmapping(to, PAGE);
                            unsafe {
                                let view = MEMORY_MAPPED_VIEW_ADDRESS { Value: to as *mut _ };
                                assert_ne!(UnmapViewOfFile2(GetCurrentProcess(), view, MEM_PRESERVE_PLACEHOLDER), 0);
                            }
                            let _ = again;
                        }
                    })
                })
                .collect();
            for t in 0..3usize {
                let (stop, by_bits) = (&stop, &by_bits);
                s.spawn(move || {
                    let mut k = t;
                    while !stop.load(Ordering::Relaxed) {
                        k = (k * 5 + 3) % 64;
                        let (from, to) = (at + k % 6 * PAGE, end - k / 8 % 5 * PAGE);
                        by_bits.fetch_add(usize::from(super::published(from, to)), Ordering::Relaxed);
                        assert!(writes(from, to, true).is_some());
                    }
                });
            }
            let failed = mappers.into_iter().map(|m| m.join()).filter(Result::is_err).count();
            stop.store(true, Ordering::Relaxed);
            assert_eq!(failed, 0);
        });
        assert!(by_bits.into_inner() > 0, "the bits answered none");
        // All unmapped: known whole, and nothing but holes.
        writes(at, end, true).expect("a view");
        assert!(super::published(at, end));
        super::title_memory_unmapping(at, BLOCKS * PAGE);
    }

    /// A block's bit goes with everything that makes it the title's to write,
    /// or forgets it.
    #[test]
    fn bits_go_with_the_guard() {
        // SAFETY: a view of a section of our own, which stays.
        let at = unsafe {
            let section =
                CreateFileMappingW(-1isize as _, std::ptr::null(), PAGE_READWRITE, 0, (2 * PAGE) as u32, std::ptr::null());
            MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, 2 * PAGE).Value as usize
        };
        let end = at + 2 * PAGE;
        let takes: [&dyn Fn(); 4] = [
            &|| super::title_memory_remapped(at, PAGE),
            // SAFETY: the view.
            &|| unsafe { ((at + 8) as *mut u8).write_volatile(1) },
            &|| super::writing(at, 1),
            // (Told again, as of a view mapped there next: it is read-only.)
            &|| {
                super::title_memory_unmapping(at, PAGE);
                assert!(!super::published(at, end), "forgotten");
                super::title_memory_remapped(at, PAGE);
                let mut old = 0;
                // SAFETY: the view.
                unsafe { VirtualProtect(at as *const _, PAGE, PAGE_READWRITE, &mut old) };
            },
        ];
        for (i, take) in takes.iter().enumerate() {
            writes(at, end, true).expect("a view");
            assert!(super::published(at, end), "{i}");
            take();
            assert!(!super::published(at, end), "{i}");
            assert!(super::published(at + PAGE, end), "{i}: the other block");
        }
        super::title_memory_unmapping(at, 2 * PAGE);
    }

    /// A range's bits are all of its blocks', whatever lies beside them.
    #[test]
    fn bits_of_ranges() {
        static BITS: super::Bits = super::Bits::new();
        let blocks = [0usize, 1, 63, 64, 65, 127, 128, 200, 65535, 65536, 65537, 1 << 20, (1 << 31) - 1];
        for &b in &blocks {
            assert!(!BITS.all(b, b + 1));
            BITS.set(b);
            assert!(BITS.all(b, b + 1));
        }
        assert!(BITS.all(0, 2) && BITS.all(63, 66) && BITS.all(127, 129) && BITS.all(65535, 65538));
        assert!(!BITS.all(0, 3) && !BITS.all(62, 64) && !BITS.all(65534, 65536) && !BITS.all(5, 5));
        for b in 300..700 {
            BITS.set(b);
        }
        assert!(BITS.all(300, 700) && !BITS.all(299, 700) && !BITS.all(300, 701));
        BITS.clear(511);
        assert!(!BITS.all(300, 700) && BITS.all(300, 511) && BITS.all(512, 700));
        assert!(!BITS.all(1 << 40, (1 << 40) + 1), "outside the address space");
    }
}

#[cfg(test)]
mod lock_profile_tests {
    use super::*;

    /// The spin's switches: on by default with 20 us; `0` off; `alt` in
    /// turn; the microseconds bounded.
    #[test]
    fn the_guard_spin_is_on_by_default() {
        assert_eq!(parse_spin(None), 1);
        assert_eq!(parse_spin(Some("1")), 1);
        assert_eq!(parse_spin(Some(" 0 ")), 0);
        assert_eq!(parse_spin(Some("alt")), 2);
        assert_eq!(parse_spin_us(None), 20);
        assert_eq!(parse_spin_us(Some("50")), 50);
        assert_eq!(parse_spin_us(Some("x")), 20);
        assert_eq!(parse_spin_us(Some("99999")), 1000);
        if std::env::var_os("VICTORY_GUARD_SPIN").is_none() && std::env::var_os("VICTORY_GUARD_SPIN_US").is_none() {
            assert_eq!(lock_spin(), std::time::Duration::from_micros(20));
        }
    }

    /// One holder at a time, spinning or not: eight threads add to a count
    /// that is not atomic, under a lock taken with and without the spin, and
    /// no addition is lost; a holder that keeps the lock past the spin is
    /// waited for asleep, and the waiter then gets it.
    #[test]
    fn a_spinning_take_still_lets_one_thread_hold_the_lock() {
        for spin in [std::time::Duration::ZERO, std::time::Duration::from_micros(20), std::time::Duration::from_micros(200)] {
            let m = std::sync::Arc::new(Mutex::new((0u64, 0u32)));
            let threads: Vec<_> = (0..8)
                .map(|_| {
                    let m = m.clone();
                    std::thread::spawn(move || {
                        for _ in 0..2000 {
                            let mut g = take_spinning(&m, spin);
                            // Read, give the others a chance, write back.
                            let (n, inside) = *g;
                            assert_eq!(inside, 0, "two holders at once");
                            g.1 = 1;
                            std::hint::spin_loop();
                            *g = (n + 1, 0);
                        }
                    })
                })
                .collect();
            threads.into_iter().for_each(|t| t.join().expect("no panic"));
            assert_eq!(m.lock().unwrap().0, 8 * 2000, "spin {spin:?}");
        }
        // Held past the spin: the waiter sleeps and gets it once let go.
        let m = std::sync::Arc::new(Mutex::new(0u32));
        let g = m.lock().unwrap();
        let waiter = {
            let m = m.clone();
            std::thread::spawn(move || {
                let mut g = take_spinning(&m, std::time::Duration::from_micros(50));
                *g += 1;
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(20));
        drop(g);
        waiter.join().expect("no panic");
        assert_eq!(*m.lock().unwrap(), 1);
        // A poisoned lock is taken as it is.
        let p = std::sync::Arc::new(Mutex::new(5u32));
        let q = p.clone();
        let _ = std::thread::spawn(move || {
            let _g = q.lock().unwrap();
            panic!("poisons the lock");
        })
        .join();
        assert_eq!(*take_spinning(&p, std::time::Duration::from_micros(20)), 5);
    }

    /// `VICTORY_GUARD_LOCK_PROFILE`: off unless `1`; off, a take of the
    /// guards' lock notes nothing; on, it is noted where it was taken with the
    /// time held, what runs under it is counted, and the frame line names
    /// both and empties the notes.
    #[test]
    fn the_guard_lock_profile_is_off_by_default_and_counts() {
        use std::sync::atomic::Ordering::Relaxed;
        assert!(parse_lock_profile(Some("1")) && parse_lock_profile(Some(" 1 ")));
        assert!(!parse_lock_profile(None) && !parse_lock_profile(Some("0")) && !parse_lock_profile(Some("on")));
        if std::env::var_os("VICTORY_GUARD_LOCK_PROFILE").is_none() {
            assert!(!lock_profile(), "off by default");
            assert!(lock_profile_line(1.0).is_none());
        }
        let noted = |line: u32| {
            HELD_AT.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|e| e.0.file().ends_with("watch.rs") && e.0.line() == line).map(|e| (e.1, e.2))
        };
        // Off: nothing noted, nothing timed.
        LOCK_PROFILE.store(1, Relaxed);
        let off = line!() + 1;
        let g = guards();
        drop(g);
        drop(under(COVER));
        assert_eq!(noted(off), None);
        // On.
        LOCK_PROFILE.store(2, Relaxed);
        let on = line!() + 1;
        let g = guards();
        std::thread::sleep(std::time::Duration::from_millis(3));
        drop(g);
        let timed = line!() + 1;
        let g = guards_timed();
        drop(g);
        {
            let _cover = under(COVER);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let (takes, held) = noted(on).expect("noted where it was taken");
        assert!(takes >= 1 && held >= 3_000_000, "{takes} takes, {held} ns");
        assert!(noted(timed).is_some(), "through guards_timed: its caller's place");
        assert!(UNDER[COVER][0].load(Relaxed) >= 1 && UNDER[COVER][1].load(Relaxed) >= 1_000_000);
        let said = lock_profile_line(1.0).expect("on");
        assert!(said.contains(&format!("watch.rs:{on} ")) && said.contains("cover "), "{said}");
        assert_eq!(noted(on), None, "the line takes the notes");
        LOCK_PROFILE.store(0, Relaxed);
    }
}

#[cfg(test)]
mod journal_read_tests {
    use super::*;

    /// The batch's check agrees with the exact one where the notes are one
    /// number, and never says "nothing new" where the exact one does not.
    #[test]
    fn nothing_new_min_agrees_with_the_exact_check() {
        let start = 0x7d00_0000_0000usize;
        let len = 4 * PAGE;
        assert!(own(start, len));
        let (first, _) = writes(start, start + len, false).expect("answered from the journal");
        owner_wrote(start + PAGE, 8);
        let (second, _) = writes(start, start + len, false).expect("answered from the journal");
        for taken in [0, first, second, second + 5] {
            let exact = nothing_new(start, start + len, start / PAGE, &[taken; 4], 0);
            let min = journal_read().nothing_new_min(start, start + len, taken);
            assert_eq!(min, exact, "taken {taken}");
        }
        let mixed = [second, first, second, second];
        let exact = nothing_new(start, start + len, start / PAGE, &mixed, 0);
        assert!(!journal_read().nothing_new_min(start, start + len, first) || exact);
        assert!(!exact);
        disown(start);
    }
}

/// `written_epochs` (after trustno1-coder/VIctory-NVIDIA
/// #3756): the journal's notes without its lock lose none, answer as the
/// map did, and move with the switch. Run alone (`--exact`,
/// `--test-threads=1`): they change the switch for the process.
#[cfg(test)]
mod epochs_tests {
    use super::*;
    use crate::epochs::LEAF;
    use std::collections::BTreeMap;

    /// Sets `written_epochs` and moves the notes, as a submission's end does.
    fn set_epochs(on: bool) {
        crate::perf::WRITTEN_EPOCHS.set(if on { "1" } else { "0" }).expect("a choice");
        epochs_follow(&mut journal_mut());
    }

    /// The frame line in every build says what readers waited for notes
    /// under way, and nothing while the switch is off and nothing was
    /// counted; a wait and a change are counted for it.
    #[test]
    fn the_lean_frame_line_counts_waits_for_notes_under_way() {
        use std::sync::atomic::Ordering::Relaxed;
        assert_eq!(
            epochs_part(true, [30, 4_500_000, 20, 1], 10.0),
            "written_epochs 1, per frame, all threads: 3.0 waits for notes under way 0.450 ms, 2.0 quick answers given up; 1 changes of where the notes are kept"
        );
        assert!(epochs_part(false, [0, 0, 0, 2], 0.0).starts_with("written_epochs 0, per frame, all threads: 0.0 waits"));
        let before: [u64; 4] = std::array::from_fn(|i| EPOCH_WAITS[i].load(Relaxed));
        epoch_waits(crate::epochs::Waits { waited: 2, ns: 700, gave_up: 1 });
        epoch_waits(crate::epochs::Waits::default());
        let after: [u64; 4] = std::array::from_fn(|i| EPOCH_WAITS[i].load(Relaxed));
        assert!(after[0] >= before[0] + 2 && after[1] >= before[1] + 700 && after[2] >= before[2] + 1);
    }

    /// Puts `written_epochs` back as it was, when dropped.
    struct Back(bool);

    impl Back {
        fn new() -> Self {
            epochs_start();
            Self(crate::perf::written_epochs())
        }
    }

    impl Drop for Back {
        fn drop(&mut self) {
            set_epochs(self.0);
        }
    }

    fn rng(mut seed: u64) -> impl FnMut() -> u64 {
        move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        }
    }

    /// Pages far from any memory of the process's: only the journal knows
    /// them. Across the line between two leaves.
    const SPAN: usize = 24;
    fn base() -> usize {
        (1 << 30) + 5 * LEAF - SPAN / 2
    }

    /// Some distinct pages of the span, in order, each with parts.
    fn some_pages(next: &mut dyn FnMut() -> u64, most: u64) -> Vec<(usize, u16)> {
        let mut pages: Vec<(usize, u16)> = (0..1 + next() % most)
            .map(|_| {
                let parts = if next() % 3 == 0 { WHOLE } else { (next() as u16).max(1) };
                (base() + next() as usize % SPAN, parts)
            })
            .collect();
        pages.sort_unstable_by_key(|p| p.0);
        pages.dedup_by_key(|p| p.0);
        pages
    }

    /// An answer: its number, the range, what it said, and for pages it said
    /// were written after `taken` the parts said to be.
    struct Answer {
        n: u64,
        first: usize,
        last: usize,
        list: Vec<(usize, u64)>,
        taken: u64,
        parts: Vec<(usize, u16)>,
    }

    impl Answer {
        fn new(n: u64, first: usize, last: usize, list: Vec<(usize, u64)>, taken: u64) -> Self {
            let stale: Vec<(usize, u64)> = list.iter().filter(|w| w.1 > taken).map(|w| (w.0, taken)).collect();
            let bits = parts_written(&stale);
            Answer { n, first, last, list, taken, parts: stale.iter().map(|s| s.0).zip(bits).collect() }
        }
    }

    /// What one round saw.
    #[derive(Default)]
    struct Seen {
        notes: Vec<(usize, u16, u64)>,
        answers: Vec<Answer>,
        landings: Vec<(u64, Vec<(usize, u64)>)>,
        flips: usize,
    }

    /// Every note under a lower number than an answer's is in it (the
    /// page's number at least the note's), with its parts named where the
    /// note came after `taken`; every landing's "before" holds every note
    /// under a lower number on its block (or is unknown: `u64::MAX`).
    fn check(seen: &Seen) -> Result<(), String> {
        let mut by_page: BTreeMap<usize, Vec<(u64, u16)>> = BTreeMap::new();
        for &(page, parts, at) in &seen.notes {
            by_page.entry(page).or_default().push((at, parts));
        }
        for notes in by_page.values_mut() {
            notes.sort_unstable();
        }
        let below = |page: usize, n: u64| by_page.get(&page).map(|v| &v[..v.partition_point(|w| w.0 < n)]).unwrap_or(&[]);
        for a in &seen.answers {
            for page in a.first..a.last {
                let Some(&(last, _)) = below(page, a.n).last() else {
                    continue;
                };
                let said = a.list.iter().find(|w| w.0 == page).map_or(0, |w| w.1);
                if said < last {
                    return Err(format!("lost: page {page:#x} noted at {last}, answer {} said {said}", a.n));
                }
                if last > a.taken {
                    let bits = a.parts.iter().find(|p| p.0 == page).map(|p| p.1);
                    let due = below(page, a.n).iter().filter(|w| w.0 > a.taken).fold(0u16, |m, w| m | w.1);
                    if bits.is_none_or(|bits| bits & due != due) {
                        return Err(format!("parts lost: page {page:#x} due {due:#06x} after {}, answer {} said {bits:?}", a.taken, a.n));
                    }
                }
            }
        }
        for (at, before) in &seen.landings {
            for &(block, was) in before {
                let last = below(block, *at).last().map_or(0, |w| w.0);
                if was != u64::MAX && was < last {
                    return Err(format!("landing {at}: block {block:#x} said last noted {was}, was {last}"));
                }
            }
        }
        Ok(())
    }

    /// One round: three writers that note what an asking found (without the
    /// lock where the notes are in the table), one under the journal's lock
    /// (as the owner's and our own writes are), one landing, three readers;
    /// with `flip`, a thread moving the notes between map and table.
    fn round(seed: u64, flip: bool) -> Seen {
        const WRITES: usize = 40;
        const READS: usize = 60;
        let notes = Mutex::new(Vec::new());
        let answers = Mutex::new(Vec::new());
        let landings = Mutex::new(Vec::new());
        let flips = std::sync::atomic::AtomicUsize::new(0);
        let running = std::sync::atomic::AtomicUsize::new(8);
        std::thread::scope(|s| {
            for w in 0..3u64 {
                let (notes, answers, running) = (&notes, &answers, &running);
                s.spawn(move || {
                    let mut next = rng(seed ^ (w + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
                    for _ in 0..WRITES {
                        let pages = some_pages(&mut next, 3);
                        let (first, last) = (pages[0].0, pages[pages.len() - 1].0 + 1);
                        let (now, list) = note_found(&pages, first, last);
                        notes.lock().unwrap().extend(pages.iter().map(|&(p, parts)| (p, parts, now)));
                        // Its answer is an answer too.
                        let taken = now.saturating_sub(1 + next() % 200);
                        answers.lock().unwrap().push(Answer::new(now, first, last, list, taken));
                    }
                    running.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                });
            }
            {
                let (notes, running) = (&notes, &running);
                s.spawn(move || {
                    let mut next = rng(seed ^ 0x51);
                    for _ in 0..WRITES {
                        let pages = some_pages(&mut next, 3);
                        let mut j = journal_mut();
                        let noting = epochs_noting(&j, pages.iter().map(|p| p.0));
                        let now = next_asking();
                        for &(page, parts) in &pages {
                            j.note_any(page, parts, now);
                        }
                        drop(noting);
                        drop(j);
                        notes.lock().unwrap().extend(pages.iter().map(|&(p, parts)| (p, parts, now)));
                    }
                    running.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                });
            }
            {
                let (notes, landings, running) = (&notes, &landings, &running);
                s.spawn(move || {
                    let mut next = rng(seed ^ 0x77);
                    for _ in 0..WRITES {
                        let blocks = some_pages(&mut next, 2);
                        let others: Vec<usize> = if next() % 3 == 0 { vec![base() + next() as usize % SPAN] } else { Vec::new() };
                        let others: Vec<usize> = others.into_iter().filter(|o| blocks.iter().all(|b| b.0 != *o)).collect();
                        let (now, before) = note_landed(&blocks, &others);
                        let mut n = notes.lock().unwrap();
                        n.extend(blocks.iter().map(|&(p, parts)| (p, parts, now)));
                        n.extend(others.iter().map(|&p| (p, WHOLE, now)));
                        drop(n);
                        landings.lock().unwrap().push((now, before));
                    }
                    running.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                });
            }
            for r in 0..3u64 {
                let (answers, running) = (&answers, &running);
                s.spawn(move || {
                    let mut next = rng(seed ^ (r + 11).wrapping_mul(0xd1b5_4a32_d192_ed03));
                    for _ in 0..READS {
                        let a = base() + next() as usize % SPAN;
                        let b = a + 1 + next() as usize % (base() + SPAN - a);
                        let (n, list) = journal_now(a, b);
                        let taken = n.saturating_sub(1 + next() % 200);
                        answers.lock().unwrap().push(Answer::new(n, a, b, list, taken));
                    }
                    running.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                });
            }
            if flip {
                let (flips, running) = (&flips, &running);
                s.spawn(move || {
                    let mut next = rng(seed ^ 0xf1);
                    while running.load(std::sync::atomic::Ordering::Relaxed) != 0 {
                        std::thread::sleep(std::time::Duration::from_micros(next() % 300));
                        let was = EPOCHS_GEN.load(std::sync::atomic::Ordering::SeqCst);
                        set_epochs(next() % 2 == 0);
                        if EPOCHS_GEN.load(std::sync::atomic::Ordering::SeqCst) != was {
                            flips.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                });
            }
        });
        Seen {
            notes: notes.into_inner().unwrap(),
            answers: answers.into_inner().unwrap(),
            landings: landings.into_inner().unwrap(),
            flips: flips.into_inner(),
        }
    }

    /// No answer misses a note under a lower number, whoever noted it and
    /// wherever the notes were kept: 500 randomized rounds of concurrent
    /// writers and readers, in the table, in the map, and moving between
    /// them while they run. (Run alone: `--exact`.)
    #[test]
    fn no_note_is_lost_under_concurrent_writers_and_readers() {
        let _back = Back::new();
        let waited_before = crate::epochs::WAITED_IN_TESTS.load(std::sync::atomic::Ordering::Relaxed);
        let (mut answers, mut notes, mut flips) = (0, 0, 0);
        for round_no in 0..500u64 {
            // A fifth in the map alone (as before), two fifths in the table
            // alone, two fifths moving between them.
            let (on, flip) = match round_no % 5 {
                0 => (false, false),
                1 | 2 => (true, false),
                _ => (round_no % 2 == 0, true),
            };
            set_epochs(on);
            let seen = round(0x2545_f491_4f6c_dd1d ^ round_no.wrapping_mul(0x9e37_79b9), flip);
            if let Err(why) = check(&seen) {
                panic!("round {round_no} (table {on}, moving {flip}): {why}");
            }
            answers += seen.answers.len();
            notes += seen.notes.len();
            flips += seen.flips;
        }
        let waited = crate::epochs::WAITED_IN_TESTS.load(std::sync::atomic::Ordering::Relaxed) - waited_before;
        println!("500 rounds: {answers} answers, {notes} page notes, {flips} moves, {waited} waits for notes under way");
        assert!(waited > 0, "no reader ever met a note under way: the rounds did not test the race");
    }

    /// The launch value is taken up at the first use of the journal (the
    /// suite runs with `VICTORY_WRITTEN_EPOCHS=1` and without).
    #[test]
    fn the_launch_value_is_taken_up() {
        epochs_start();
        let j = journal();
        assert_eq!(on_locked(&j), crate::perf::written_epochs());
    }

    /// The interleaving that loses a note in the order upstream used (an
    /// answer reads, then takes its number; a writer takes its number, then
    /// notes), played step by step: there the answer's number is above the
    /// note's and the page is missing from it; here the answer waits for the
    /// note under way and has it.
    #[test]
    fn an_answer_after_a_writer_s_number_has_its_note() {
        let _back = Back::new();
        set_epochs(true);
        // (Pages none of the other tests note.)
        let (page, other) = (base() + SPAN + 3, base() + SPAN + 4);
        // Ours: the writer is counted in, has its number, and has not noted.
        let (number, took) = std::sync::mpsc::channel();
        let (go, went) = std::sync::mpsc::channel::<()>();
        let (n, list, m) = std::thread::scope(|s| {
            s.spawn(move || {
                let noting = epochs_noting_free([page].into_iter()).expect("in the table");
                let m = next_asking();
                number.send(m).unwrap();
                went.recv().unwrap();
                std::thread::sleep(std::time::Duration::from_millis(20));
                EPOCHS.note(page, WHOLE, m);
                drop(noting);
            });
            let m = took.recv().unwrap();
            let n = next_asking();
            go.send(()).unwrap();
            let list = epochs_list(page, page + 1);
            (n, list, m)
        });
        assert!(m < n);
        assert_eq!(list, [(page, m)], "the answer under {n} lacks the note under {m}");
        // Upstream's order, same steps: lost.
        let (number, took) = std::sync::mpsc::channel();
        let (go, went) = std::sync::mpsc::channel::<()>();
        let (n, list, m) = std::thread::scope(|s| {
            s.spawn(move || {
                let m = next_asking();
                number.send(m).unwrap();
                went.recv().unwrap();
                EPOCHS.note(other, WHOLE, m);
            });
            let m = took.recv().unwrap();
            let mut waits = crate::epochs::Waits::default();
            let list = EPOCHS.list(other, other + 1, &mut waits);
            let n = next_asking();
            go.send(()).unwrap();
            (n, list, m)
        });
        assert!(m < n && list.iter().all(|w| w.0 != other), "upstream's order kept the note here");
        // (A copy taken under that answer holds the page as of `n`, after
        // the write noted under `m`, which it never copied.)
        assert_eq!(EPOCHS.last(other), m);
    }

    /// A move of the notes to the map waits for a writer counted in on the
    /// table: its note is in the map after; a writer after the move goes to
    /// the map.
    #[test]
    fn a_move_to_the_map_waits_for_a_note_under_way() {
        let _back = Back::new();
        set_epochs(true);
        let page = base() + SPAN + 8;
        let noting = epochs_noting_free([page].into_iter()).expect("in the table");
        let m = next_asking();
        std::thread::scope(|s| {
            let mover = s.spawn(|| set_epochs(false));
            std::thread::sleep(std::time::Duration::from_millis(30));
            EPOCHS.note(page, WHOLE, m);
            drop(noting);
            mover.join().unwrap();
        });
        assert_eq!(noted_at(page), Some(m), "the note under way is not in the map");
        assert!(epochs_noting_free([page].into_iter()).is_none());
    }

    /// A quick answer (`nothing_new`) gives up where a note is under way
    /// (the exact refresh then asks), and says "nothing new" once it is in
    /// only if it is not newer.
    #[test]
    fn a_quick_answer_gives_up_on_a_note_under_way() {
        let _back = Back::new();
        set_epochs(true);
        let page = base() + SPAN + 6;
        let taken = next_asking();
        assert!(epochs_holds(page, page + 1, &[taken], 0));
        let noting = epochs_noting_free([page].into_iter()).expect("in the table");
        assert!(!epochs_holds(page, page + 1, &[taken], 0), "a note under way, and nothing new said");
        let now = next_asking();
        EPOCHS.note(page, WHOLE, now);
        drop(noting);
        assert!(!epochs_holds(page, page + 1, &[taken], 0));
        assert!(epochs_holds(page, page + 1, &[now], 0));
        assert!(epochs_holds(page, page + 1, &[0], now));
        assert!(!epochs_holds(page, page + 1, &[0], 0));
    }

    /// The map (as before) and the table, given the same notes in the same
    /// order, answer alike: pages and numbers of a range, a page's last note
    /// before, the parts written after any number.
    #[test]
    fn the_table_answers_as_the_map_did() {
        for seed in 1..=40u64 {
            let mut next = rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let mut j = Journal {
                written: BTreeMap::new(),
                parts: std::collections::HashMap::with_hasher(std::hash::BuildHasherDefault::new()),
                ahead: Vec::new(),
                ahead_asked: 0,
                kept: false,
                res: Vec::new(),
                flush: 0,
                asking: false,
            };
            let t = Box::new(crate::epochs::Table::new());
            let base = 3 * LEAF - 20;
            let mut now = 0;
            for _ in 0..600 {
                now += 1 + next() % 3;
                let page = base + next() as usize % 40;
                let parts = match next() % 4 {
                    0 => WHOLE,
                    1 => 0,
                    _ => next() as u16,
                };
                assert_eq!(t.note(page, epochs_parts(parts), now), j.note(page, parts, now), "seed {seed}: the last note before");
                if next() % 4 == 0 {
                    let a = base + next() as usize % 40;
                    let b = a + next() as usize % (base + 41 - a);
                    let mut w = crate::epochs::Waits::default();
                    let map: Vec<(usize, u64)> = j.written.range(a..b).map(|(&p, &w)| (p, w)).collect();
                    assert_eq!(t.list(a, b, &mut w), map, "seed {seed}");
                    let taken = now.saturating_sub(next() % 30);
                    for &(page, write) in &map {
                        if write > taken {
                            assert_eq!(t.parts_since(page, taken), j.parts_since(page, taken), "seed {seed} page {page} after {taken}");
                        }
                    }
                }
            }
        }
    }

    /// Notes made in the map are in the table when the switch goes on, and
    /// those made in the table are in the map when it goes off: the same
    /// answers before and after each move.
    #[test]
    fn the_notes_move_with_the_switch_and_answer_alike() {
        let _back = Back::new();
        set_epochs(false);
        let mut next = rng(0x1234_5678);
        let (first, last) = (base(), base() + SPAN);
        let answer = |taken: u64| {
            let (_, list) = journal_now(first, last);
            let stale: Vec<(usize, u64)> = list.iter().filter(|w| w.1 > taken).map(|w| (w.0, taken)).collect();
            let parts = parts_written(&stale);
            (list, parts)
        };
        let note_some = |next: &mut dyn FnMut() -> u64| -> u64 {
            let mut taken = 0;
            for i in 0..60 {
                let pages = some_pages(next, 4);
                let (now, _) = if i % 3 == 0 { note_landed(&pages, &[]) } else { note_found(&pages, pages[0].0, pages[pages.len() - 1].0 + 1) };
                if i == 30 {
                    taken = now;
                }
            }
            taken
        };
        let taken = note_some(&mut next);
        let in_map = answer(taken);
        set_epochs(true);
        assert_eq!(answer(taken), in_map, "map to table");
        let taken = note_some(&mut next);
        let in_table = answer(taken);
        set_epochs(false);
        assert_eq!(answer(taken), in_table, "table to map");
        set_epochs(true);
        assert_eq!(answer(taken), in_table, "map to table again");
        // And a landing's "before" is the last note either way.
        let blocks = [(base() + 2, 0b1u16)];
        let (noted, _) = note_found(&blocks, base() + 2, base() + 3);
        let (at_table, before_table) = note_landed(&blocks, &[]);
        assert_eq!(before_table, [(base() + 2, noted)]);
        set_epochs(false);
        let (_, before_map) = note_landed(&blocks, &[]);
        assert_eq!(before_map, [(base() + 2, at_table)]);
    }
}
