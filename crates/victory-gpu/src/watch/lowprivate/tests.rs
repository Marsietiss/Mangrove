//! Askings over the runtime's 32-bit private runs: made allocation by
//! allocation once the reservation is noted (refused as before when it is
//! not); every page written is named, a landing's and the title's alike.

use super::super::{kernel_written, landing};
use super::*;
use windows_sys::Win32::System::Memory as mem;
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// 8 pages of 64 KiB laid out as the runtime leaves the reservation:
/// runs (private, write-watched, committed) `[0, 2)` and `[3, 6)`,
/// placeholders `[2, 3)` and `[6, 8)`. The runs are told as the runtime
/// tells them; the reservation is not (the tests do that).
struct Layout {
    base: usize,
}

const PRIVATE: [(usize, usize, bool); 2] = [(0, 2, true), (3, 6, true)];
const HOLES: [(usize, usize); 2] = [(2, 3), (6, 8)];

impl Layout {
    fn new() -> Layout {
        // SAFETY (the block): memory of the test's own.
        unsafe {
            let base = mem::VirtualAlloc2(
                GetCurrentProcess(),
                std::ptr::null(),
                8 * PAGE,
                mem::MEM_RESERVE | mem::MEM_RESERVE_PLACEHOLDER,
                mem::PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            ) as usize;
            assert_ne!(base, 0);
            for (a, b) in [(0, 2), (2, 3), (3, 6)] {
                assert_ne!(mem::VirtualFree((base + a * PAGE) as *mut _, (b - a) * PAGE, mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER), 0);
            }
            for (a, b, commit) in PRIVATE {
                let kind = mem::MEM_RESERVE | mem::MEM_REPLACE_PLACEHOLDER | 0x20_0000 | if commit { mem::MEM_COMMIT } else { 0 };
                let at = mem::VirtualAlloc2(
                    GetCurrentProcess(),
                    (base + a * PAGE) as *const _,
                    (b - a) * PAGE,
                    kind,
                    if commit { mem::PAGE_READWRITE } else { mem::PAGE_NOACCESS },
                    std::ptr::null_mut(),
                    0,
                ) as usize;
                assert_eq!(at, base + a * PAGE, "private write-watched memory in a placeholder");
                title_memory_low_private_run(at, (b - a) * PAGE, true);
            }
            Layout { base }
        }
    }

    fn pages(&self) -> (usize, usize) {
        (self.base / PAGE, self.base / PAGE + 8)
    }
}

impl Drop for Layout {
    fn drop(&mut self) {
        // SAFETY: our own allocations and placeholders.
        unsafe {
            for (a, b, _) in PRIVATE {
                title_memory_low_private_run(self.base + a * PAGE, (b - a) * PAGE, false);
                mem::VirtualFree((self.base + a * PAGE) as *mut _, 0, mem::MEM_RELEASE);
            }
            for (a, _) in HOLES {
                mem::VirtualFree((self.base + a * PAGE) as *mut _, 0, mem::MEM_RELEASE);
            }
        }
    }
}

/// The 4 KiB pages an answer names, by address, in order.
fn named(pages: &[(usize, u16)]) -> Vec<usize> {
    let mut out: Vec<usize> = pages
        .iter()
        .flat_map(|&(page, parts)| (0..PARTS).filter(move |p| parts >> p & 1 != 0).map(move |p| page * PAGE + p * KERNEL_PAGE))
        .collect();
    out.sort_unstable();
    out
}

fn write(at: usize, v: u8) {
    // SAFETY: committed read-write memory of the test's own.
    unsafe { (at as *mut u8).write_volatile(v) }
}

/// The going-back note (REFUTE A P1-1, S2-REVIEW-1 P1-1) is read ONLY by
/// `going_back_covering` (and `prepare_rw` through it): a run mid-back is
/// not a candidate (`runs_in`), does not cover a span (`run_covers`) and is
/// not walked by an asking (`by_allocation` treats it as a hole). The note
/// ends with the run's own `RUNS` re-note or the free.
#[test]
fn a_run_going_back_is_not_a_candidate_and_not_walked() {
    let layout = Layout::new();
    title_memory_low_private(layout.base, 8 * PAGE);
    let at = layout.base + 3 * PAGE;
    let len = 3 * PAGE;
    title_memory_low_private_run(at, len, false);
    title_memory_low_private_going_back(at, len, true);
    assert!(going_back_covering(at as u64), "the note covers its first page");
    assert!(going_back_covering((at + len - PAGE) as u64), "and its last");
    assert!(!going_back_covering((at + len) as u64), "not the page past it");
    assert!(runs_in(at as u64, len as u64).is_empty(), "MUST FAIL if the candidate pick consults the going-back note");
    assert!(!run_covers(at as u64, len as u64), "MUST FAIL if the span guard consults the going-back note");
    // An asking over the range treats the gone run as a hole (no answer from
    // it, nothing refused by this note).
    let asked = by_allocation(at, at + len, |_a, _b| Some(Vec::new()));
    assert_eq!(asked, Some(Vec::new()), "the run is not walked; the hole holds no view");
    title_memory_low_private_going_back(at, len, false);
    assert!(!going_back_covering(at as u64), "cleared");
    title_memory_low_private_run(at, len, true);
    title_memory_low_private_gone(layout.base);
}

/// Not noted: refused across allocations, as before. Noted: asked run by
/// run, and every written page named, no other (randomized); a view the
/// runtime told of in a hole refuses the whole again.
#[test]
fn an_asking_across_the_private_runs_is_made_by_allocation() {
    let layout = Layout::new();
    let (first, last) = layout.pages();
    assert!(kernel_written(first, last).is_none(), "not noted: refused, as before");
    title_memory_low_private(layout.base, 8 * PAGE);
    assert!(kernel_written(first, last).is_some());
    let mut seed = 0x1234_5678_9abc_def1u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let committed: Vec<usize> = PRIVATE.iter().filter(|p| p.2).flat_map(|&(a, b, _)| a..b).collect();
    for round in 0..200 {
        let mut want = Vec::new();
        for _ in 0..(next() % 20) {
            let page = committed[next() as usize % committed.len()];
            let at = layout.base + page * PAGE + next() as usize % PAGE;
            write(at, next() as u8);
            want.push(at & !(KERNEL_PAGE - 1));
        }
        want.sort_unstable();
        want.dedup();
        let got = kernel_written(first, last).expect("asked by allocation");
        assert_eq!(named(&got), want, "round {round}");
    }
    // A view in the hole: the whole is refused, as for any view.
    // SAFETY: a section of the test's own, over the placeholder.
    unsafe {
        let section = mem::CreateFileMappingW(
            windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE,
            std::ptr::null(),
            mem::PAGE_READWRITE,
            0,
            PAGE as u32,
            std::ptr::null(),
        );
        assert!(!section.is_null());
        let hole = layout.base + 2 * PAGE;
        let view = mem::MapViewOfFile3(section, GetCurrentProcess(), hole as *const _, 0, PAGE, mem::MEM_REPLACE_PLACEHOLDER, mem::PAGE_READWRITE, std::ptr::null_mut(), 0);
        assert_eq!(view.Value as usize, hole);
        crate::inplace::title_memory_view(hole, PAGE, section as usize, 0);
        assert!(kernel_written(first, last).is_none(), "a view there: refused");
        crate::inplace::views_gone(hole, PAGE);
        mem::UnmapViewOfFile2(GetCurrentProcess(), view, mem::MEM_PRESERVE_PLACEHOLDER);
        windows_sys::Win32::Foundation::CloseHandle(section);
    }
    assert!(kernel_written(first, last).is_some());
    title_memory_low_private_gone(layout.base);
    assert!(kernel_written(first, last).is_none(), "gone: as before");
}

/// P1-A must-fail: a range straddling the reservation boundary reaches memory
/// OUTSIDE the noted reservation (not a run, no view — private non-view
/// allocations). That part must be ASKED, not skipped as an empty hole, else a
/// partial answer is taken as the whole written set and title writes outside
/// are never sent (stale card bytes). With the hole-skip bug the outside part
/// is never asked and this fails. No real memory is touched (a mock ask).
#[test]
fn a_part_outside_the_reservation_is_asked_not_skipped() {
    let base = 0x1000_0000usize; // arbitrary page-aligned address
    title_memory_low_private(base, 4 * PAGE); // reservation [base, base+4PAGE)
    title_memory_low_private_run(base, 2 * PAGE, true); // run [base, base+2PAGE)
    let mut asked: Vec<(usize, usize)> = Vec::new();
    let got = by_allocation(base, base + 6 * PAGE, |at, to| {
        asked.push((at, to));
        Some(Vec::new())
    });
    title_memory_low_private_run(base, 2 * PAGE, false);
    title_memory_low_private_gone(base);
    assert!(got.is_some(), "the mock ask tells every part");
    // The hole is split by RUNS, not by the reservation boundary, so the part
    // reaching outside is [base+2PAGE, base+6PAGE). It must be ASKED (covers an
    // address outside the reservation), not skipped as an empty hole.
    assert!(
        asked.iter().any(|&(at, to)| at <= base + 5 * PAGE && base + 5 * PAGE < to),
        "the part reaching outside the reservation must be asked, not skipped as a hole; asked {asked:?}"
    );
}

/// A landing of ours and a title write in the same 4 KiB page, and a title
/// write elsewhere: the asking names both pages (no title write is lost),
/// and the counter tells the landed page from the title's.
#[test]
fn a_landing_is_counted_as_ours_and_no_title_write_beside_it_is_lost() {
    let layout = Layout::new();
    let (first, last) = layout.pages();
    title_memory_low_private(layout.base, 8 * PAGE);
    kernel_written(first, last).expect("asked");
    let [ours, title] = NAMED.each_ref().map(|n| n.load(Relaxed));
    let landed = layout.base + 3 * PAGE + 5 * KERNEL_PAGE;
    landing(landed, 64);
    for i in 0..64 {
        write(landed + i, 0x5a);
    }
    // The title, in the same page meanwhile, and in another.
    write(landed + 1000, 0x11);
    let other = layout.base + PAGE + 2 * KERNEL_PAGE;
    write(other, 0x22);
    let got = kernel_written(first, last).expect("asked");
    assert_eq!(named(&got), vec![other, landed], "both pages named: the title's write beside the landing is not lost");
    let [ours_now, title_now] = NAMED.each_ref().map(|n| n.load(Relaxed));
    assert!(ours_now > ours, "the landed page counts as ours");
    assert!(title_now > title, "the other as the title's");
    // Nothing since: nothing named.
    assert!(kernel_written(first, last).expect("asked").is_empty());
    title_memory_low_private_gone(layout.base);
}

/// The joining of a submission's ranges: inside a noted reservation only
/// across gaps of [`GAP`] at most; elsewhere (or not noted) as before.
#[test]
fn inside_the_runs_askings_join_only_small_gaps() {
    use super::super::{AHEAD_GAP, ahead_gap};
    let layout = Layout::new();
    let base = layout.base / PAGE;
    assert_eq!(ahead_gap(AHEAD_GAP, base + 1, base + 5), AHEAD_GAP, "not noted: as before");
    title_memory_low_private(layout.base, 8 * PAGE);
    assert!(GAP < AHEAD_GAP);
    assert_eq!(ahead_gap(AHEAD_GAP, base + 1, base + 5), GAP);
    assert_eq!(ahead_gap(0, base + 1, base + 5), 0, "VICTORY_ASK_TIGHT stays tight");
    assert_eq!(ahead_gap(AHEAD_GAP, base + 100, base + 140), AHEAD_GAP, "beyond the reservation: as before");
    title_memory_low_private_gone(layout.base);
    assert_eq!(ahead_gap(AHEAD_GAP, base + 1, base + 5), AHEAD_GAP);
}

/// What an asking with reset costs by the bytes it walks, on this PC, with
/// and without busy threads beside (`--ignored --nocapture`).
#[test]
#[ignore = "a benchmark"]
fn bench_asking_by_range() {
    use std::sync::atomic::AtomicBool;
    const MB: usize = 1 << 20;
    // SAFETY (the block): memory of the test's own.
    unsafe {
        let size = 100 * MB;
        let base = mem::VirtualAlloc(std::ptr::null(), size, mem::MEM_RESERVE | mem::MEM_COMMIT | 0x20_0000, mem::PAGE_READWRITE) as usize;
        assert_ne!(base, 0);
        std::ptr::write_bytes(base as *mut u8, 1, size);
        let stop = AtomicBool::new(false);
        for busy in [0usize, 12] {
            std::thread::scope(|s| {
                for i in 0..busy {
                    let stop = &stop;
                    s.spawn(move || {
                        let mut other = vec![0u8; 4 * MB];
                        let mut x = 0x9e37_79b9u64 + i as u64;
                        while !stop.load(Relaxed) {
                            other.fill(i as u8);
                            x ^= x << 13;
                            x ^= x >> 7;
                            x ^= x << 17;
                            write(base + (x as usize % size) / 4096 * 4096, 3);
                        }
                    });
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
                for mb in [1usize, 4, 27, 47, 100] {
                    let mut times: Vec<u128> = (0..40)
                        .map(|_| {
                            for k in 0..(2 * mb + 8) {
                                write(base + (k * 7919 % (mb * MB / 4096)) * 4096, 2);
                            }
                            let began = std::time::Instant::now();
                            kernel_written_bytes(base, base + mb * MB);
                            began.elapsed().as_nanos()
                        })
                        .collect();
                    times.sort_unstable();
                    eprintln!("asking with reset, {busy} busy threads, {mb} MB: median {:.1} us, p90 {:.1} us", times[20] as f64 / 1e3, times[36] as f64 / 1e3);
                }
                stop.store(true, Relaxed);
            });
            stop.store(false, Relaxed);
        }
        mem::VirtualFree(base as *mut _, 0, mem::MEM_RELEASE);
    }
}

fn kernel_written_bytes(start: usize, end: usize) -> Option<Vec<(usize, u16)>> {
    super::super::kernel_written_in(start, end)
}

/// a contributor's ask_once_by_res (foxhound #413): with VICTORY_ASK_FLUSH on and a
/// private reservation noted, a flush's far-apart ranges in ONE reservation are
/// coalesced into ONE walk (the journal covers the union, so the flush's copies
/// answer from it instead of re-walking per copy), and a write between two
/// flushes is STILL found. MUST FAIL (a) if the coalescing is dropped: the two
/// lone ranges are left to the per-copy writes, ask_more asks nothing (0 walks,
/// returns false); (b) if the cache skipped the re-ask: the between-flush write
/// is lost. Positive control: the existing
/// `ask_flush_asks_a_flush_once_and_a_later_write_is_still_found` (no reservation).
#[test]
fn ask_by_res_coalesces_one_reservation_and_a_later_write_is_still_found() {
    use super::super::{ASK_FLUSH_IN_TEST, ask_more, ask_once, ask_once_end, covers, is_kept, journal, noted_at, writes};
    use std::sync::atomic::Ordering::Relaxed;
    let n = 40 * PAGE;
    // SAFETY: a fresh private write-watched allocation of ours.
    let p = unsafe { mem::VirtualAlloc(std::ptr::null(), n, mem::MEM_RESERVE | mem::MEM_COMMIT | 0x20_0000, mem::PAGE_READWRITE) } as usize;
    assert_ne!(p, 0);
    title_memory_low_private(p, n);
    title_memory_low_private_run(p, n, true);
    ASK_FLUSH_IN_TEST.set(2);
    // The submission's asking stands (asked about the reservation's last page).
    ask_once(&[(p + 39 * PAGE, p + 40 * PAGE)]);
    assert!(is_kept(), "the submission's asking stands");
    let (a, b) = (p, p + PAGE);
    let (c, d) = (p + 30 * PAGE, p + 31 * PAGE);
    let walks0 = BY[0].load(Relaxed);
    assert!(
        ask_more(&[(a, b), (c, d)]),
        "the flush's far-apart ranges are asked (MUST FAIL without coalescing: two lone spans are left to the per-copy writes)"
    );
    assert_eq!(
        BY[0].load(Relaxed) - walks0,
        1,
        "MUST FAIL without coalescing: ONE walk of the reservation, not one per span"
    );
    assert!(
        covers(&journal().ahead, a / PAGE, (p + 31 * PAGE).div_ceil(PAGE)),
        "the journal covers the union (the dirty caching: the flush's copies answer from it)"
    );
    let first = journal().ahead_asked;
    // A title write between the two flushes (page 30).
    // SAFETY: a committed page of ours.
    unsafe { (c as *mut u8).write_volatile(7) };
    assert!(ask_more(&[(c, d), (p + 32 * PAGE, p + 33 * PAGE)]), "the second flush asks again");
    let noted = noted_at(c / PAGE).expect("the write the second asking found");
    assert!(noted > first, "MUST FAIL if the cache skipped the re-ask: noted {noted} is newer than the first asking {first}");
    let (now, written) = writes(c, d, false).expect("watched");
    assert!(now > first);
    assert!(
        written.iter().any(|&(pg, w)| pg == c / PAGE && w > first),
        "a copy after the asking sees the between-flush write: {written:?}"
    );
    ask_once_end();
    ASK_FLUSH_IN_TEST.set(0);
    title_memory_low_private_run(p, n, false);
    title_memory_low_private_gone(p);
    // SAFETY: our allocation.
    unsafe { mem::VirtualFree(p as *mut _, 0, mem::MEM_RELEASE) };
}

/// `coalesce_by_res` merges the ranges touching one reservation into their
/// union and leaves the rest: the pure half of ask_once_by_res, with a case
/// that must fail if the merge is dropped.
#[test]
fn coalesce_by_res_merges_one_reservations_ranges() {
    let base = 0x3000_0000usize;
    title_memory_low_private(base, 40 * PAGE);
    let b = base / PAGE;
    // Two far-apart ranges in the reservation, one outside it.
    let pieces = vec![(b, b + 1), (b + 30, b + 31), (b + 100, b + 101)];
    let got = coalesce_by_res(pieces);
    assert!(got.contains(&(b, b + 31)), "the reservation's ranges merge to their union: {got:?}");
    assert!(got.contains(&(b + 100, b + 101)), "a range outside the reservation is left: {got:?}");
    assert_eq!(got.len(), 2, "one merged reservation span + the outside range: {got:?}");
    title_memory_low_private_gone(base);
    // Not noted: unchanged (byte-identical old path).
    let pieces = vec![(b, b + 1), (b + 30, b + 31)];
    assert_eq!(coalesce_by_res(pieces.clone()), pieces, "no reservation noted: unchanged");
}

/// S3, must-fail (b): a lone range inside a noted reservation is asked by
/// the flush, once, with the whole reservation. It FAILS under the code
/// before S3, where `ask_more` returns false for fewer than two ranges and
/// leaves the lone asking to the per-copy writes (0 walks, false).
#[test]
fn a_lone_range_in_a_reservation_is_asked_once_by_the_flush() {
    use super::super::{ASK_FLUSH_IN_TEST, ask_more, ask_once, ask_once_end, covers, is_kept, journal};
    use std::sync::atomic::Ordering::Relaxed;
    let n = 40 * PAGE;
    // SAFETY: a fresh private write-watched allocation of ours.
    let p = unsafe { mem::VirtualAlloc(std::ptr::null(), n, mem::MEM_RESERVE | mem::MEM_COMMIT | 0x20_0000, mem::PAGE_READWRITE) } as usize;
    assert_ne!(p, 0);
    title_memory_low_private(p, n);
    title_memory_low_private_run(p, n, true);
    ASK_FLUSH_IN_TEST.set(2);
    ask_once(&[(p + 39 * PAGE, p + 40 * PAGE)]);
    assert!(is_kept(), "the submission's asking stands");
    let walks = BY[0].load(Relaxed);
    assert!(
        ask_more(&[(p + 4 * PAGE, p + 5 * PAGE)]),
        "MUST FAIL while the lone early return stays under by_res: the lone range is asked by the flush"
    );
    assert_eq!(BY[0].load(Relaxed) - walks, 1, "one walk of the whole reservation");
    assert!(
        covers(&journal().ahead, p / PAGE, p / PAGE + 40),
        "MUST FAIL if the piece alone is walked: the journal covers the whole reservation, so its copies answer from it"
    );
    ask_once_end();
    ASK_FLUSH_IN_TEST.set(0);
    title_memory_low_private_run(p, n, false);
    title_memory_low_private_gone(p);
    // SAFETY: our allocation.
    unsafe { mem::VirtualFree(p as *mut _, 0, mem::MEM_RELEASE) };
}

/// S3, must-fails (a) and (c): every per-copy asking inside a noted
/// reservation answers from this flush's one whole-reservation walk, and a
/// write between two flushes is found again by the next flush's walk (the
/// flush's mark never answers for the flush after it). It FAILS under the
/// code before S3 (each asking walks its own range) and under a cache that
/// spans flushes (the between-flush write is lost).
#[test]
fn per_copy_askings_in_a_reservation_answer_from_the_flushs_one_walk() {
    use super::super::{ASK_FLUSH_IN_TEST, ask_ahead_done, ask_more, ask_once, ask_once_end, is_kept, writes_with};
    use std::sync::atomic::Ordering::Relaxed;
    let n = 48 * PAGE;
    // SAFETY: a fresh private write-watched allocation of ours.
    let p = unsafe { mem::VirtualAlloc(std::ptr::null(), n, mem::MEM_RESERVE | mem::MEM_COMMIT | 0x20_0000, mem::PAGE_READWRITE) } as usize;
    assert_ne!(p, 0);
    // The reservation is the first 40 pages; the pages past it are plain
    // write-watched memory the flush's own ranges can lie in.
    title_memory_low_private(p, 40 * PAGE);
    title_memory_low_private_run(p, 40 * PAGE, true);
    // The submission's asking (made before the switch is on) holds its last
    // page only: the ranges below are not covered by it.
    ask_once(&[(p + 39 * PAGE, p + 40 * PAGE)]);
    assert!(is_kept(), "the submission's asking stands");
    ASK_FLUSH_IN_TEST.set(2);
    // A flush begins without asking this reservation: its one range lies
    // outside it, so the copies ask by reservation.
    assert!(
        !ask_more(&[(p + 41 * PAGE, p + 42 * PAGE)]),
        "a lone range outside the reservation is left to writes, as before"
    );
    let walks = BY[0].load(Relaxed);
    let asks = RES[1].load(Relaxed);
    let covered = RES[2].load(Relaxed);
    // SAFETY: a committed page of ours, before the asking.
    unsafe { ((p + 2 * PAGE) as *mut u8).write_volatile(1) };
    let (_, first) = writes_with(p + 2 * PAGE, p + 3 * PAGE, false, true).expect("watched");
    assert!(
        first.iter().any(|&(page, _)| page == (p + 2 * PAGE) / PAGE),
        "the write is found by the whole-reservation walk: {first:?}"
    );
    assert_eq!(
        BY[0].load(Relaxed) - walks,
        1,
        "MUST FAIL if writes_with walks per copy: one walk of the whole reservation"
    );
    let (_, second) = writes_with(p + 7 * PAGE, p + 8 * PAGE, false, true).expect("watched");
    assert_eq!(
        BY[0].load(Relaxed) - walks,
        1,
        "MUST FAIL if writes_with walks per copy: the next asking answers from the journal"
    );
    assert_eq!(RES[1].load(Relaxed) - asks, 2, "two per-copy askings, both inside the reservation");
    assert!(RES[2].load(Relaxed) - covered >= 1, "the second answered from the journal");
    assert!(
        !second.iter().any(|&(page, _)| page == (p + 7 * PAGE) / PAGE),
        "nothing was written there yet: {second:?}"
    );
    // A title write between the two flushes.
    // SAFETY: a committed page of ours.
    unsafe { ((p + 7 * PAGE) as *mut u8).write_volatile(2) };
    // The next flush begins (again with a range outside the reservation):
    // the walk of the flush before it answers no longer.
    assert!(!ask_more(&[(p + 41 * PAGE, p + 42 * PAGE)]), "a lone range outside: nothing asked");
    let walked = BY[0].load(Relaxed);
    let (now, again) = writes_with(p + 7 * PAGE, p + 8 * PAGE, false, true).expect("watched");
    assert_eq!(
        BY[0].load(Relaxed) - walked,
        1,
        "MUST FAIL if the flush's mark spans flushes: the next flush asks again"
    );
    assert!(
        again.iter().any(|&(page, note)| page == (p + 7 * PAGE) / PAGE && note > 0),
        "MUST FAIL if the cache spans flushes: the write between the two flushes is found: {again:?}"
    );
    assert!(now > 0);
    // The flush ends: nothing of it answers later askings.
    ask_ahead_done();
    ask_once_end();
    ASK_FLUSH_IN_TEST.set(0);
    title_memory_low_private_run(p, 40 * PAGE, false);
    title_memory_low_private_gone(p);
    // SAFETY: our allocation.
    unsafe { mem::VirtualFree(p as *mut _, 0, mem::MEM_RELEASE) };
}

/// S3, must-fail (d): with the switch off the old per-copy path is kept:
/// a lone range is left to `writes`, and each per-copy asking walks its own
/// range (no reservation walk, no mark). It FAILS if the new path leaks into
/// the switch-off build.
#[test]
fn the_switch_off_keeps_the_old_per_copy_path() {
    use super::super::{ASK_FLUSH_IN_TEST, ask_more, ask_once, ask_once_end, writes_with};
    use std::sync::atomic::Ordering::Relaxed;
    let n = 40 * PAGE;
    // SAFETY: a fresh private write-watched allocation of ours.
    let p = unsafe { mem::VirtualAlloc(std::ptr::null(), n, mem::MEM_RESERVE | mem::MEM_COMMIT | 0x20_0000, mem::PAGE_READWRITE) } as usize;
    assert_ne!(p, 0);
    title_memory_low_private(p, n);
    title_memory_low_private_run(p, n, true);
    ASK_FLUSH_IN_TEST.set(1);
    ask_once(&[(p + 39 * PAGE, p + 40 * PAGE)]);
    let walks = BY[0].load(Relaxed);
    let asks = RES[1].load(Relaxed);
    assert!(!ask_more(&[(p + 4 * PAGE, p + 5 * PAGE)]), "OFF: a lone range is left to writes, as before");
    assert_eq!(BY[0].load(Relaxed) - walks, 0, "OFF: nothing is asked");
    writes_with(p + 2 * PAGE, p + 3 * PAGE, false, true).expect("watched");
    assert_eq!(BY[0].load(Relaxed) - walks, 1, "OFF: the asking walks its own range, as before");
    writes_with(p + 7 * PAGE, p + 8 * PAGE, false, true).expect("watched");
    assert_eq!(BY[0].load(Relaxed) - walks, 2, "OFF: per copy, as before");
    assert_eq!(RES[1].load(Relaxed) - asks, 0, "OFF: no per-copy asking is counted by reservation");
    ask_once_end();
    ASK_FLUSH_IN_TEST.set(0);
    title_memory_low_private_run(p, n, false);
    title_memory_low_private_gone(p);
    // SAFETY: our allocation.
    unsafe { mem::VirtualFree(p as *mut _, 0, mem::MEM_RELEASE) };
}

/// S3, must-fail (e): a range outside the noted reservations, or one
/// reaching past a reservation, is unchanged: the lone early return keeps it
/// with `writes`, and its per-copy asking walks its own range (no
/// reservation walk). It FAILS if the helper widens the asking to a
/// reservation it only overlaps.
#[test]
fn ranges_outside_reservations_keep_the_old_path() {
    use super::super::{ASK_FLUSH_IN_TEST, ask_more, ask_once, ask_once_end, is_kept, noted_at, writes_with};
    use std::sync::atomic::Ordering::Relaxed;
    let n = 8 * PAGE;
    // SAFETY: a fresh private write-watched allocation of ours.
    let p = unsafe { mem::VirtualAlloc(std::ptr::null(), n, mem::MEM_RESERVE | mem::MEM_COMMIT | 0x20_0000, mem::PAGE_READWRITE) } as usize;
    assert_ne!(p, 0);
    // The reservation is the first four pages only.
    title_memory_low_private(p, 4 * PAGE);
    title_memory_low_private_run(p, 4 * PAGE, true);
    ask_once(&[(p + 6 * PAGE, p + 7 * PAGE)]);
    assert!(is_kept(), "the submission's asking stands");
    ASK_FLUSH_IN_TEST.set(2);
    // A write in the reservation: a walk of it would note this page, and the
    // old path for an outside range never asks the reservation.
    // SAFETY: a committed page of ours.
    unsafe { (p as *mut u8).write_volatile(3) };
    let before = noted_at(p / PAGE);
    let asks = RES[1].load(Relaxed);
    assert!(!ask_more(&[(p + 5 * PAGE, p + 6 * PAGE)]), "a lone range outside every reservation: left to writes");
    assert!(
        !ask_more(&[(p + 3 * PAGE, p + 5 * PAGE)]),
        "a lone range reaching past a reservation is not a reservation asking"
    );
    assert_eq!(RES[1].load(Relaxed) - asks, 0, "neither is asked by the flush");
    writes_with(p + 5 * PAGE, p + 6 * PAGE, false, true).expect("watched");
    assert_eq!(RES[1].load(Relaxed) - asks, 0, "no reservation asking for an outside range");
    assert_eq!(
        noted_at(p / PAGE),
        before,
        "MUST FAIL if the helper widens an outside range to a reservation: the reservation is not walked"
    );
    ask_once_end();
    ASK_FLUSH_IN_TEST.set(0);
    title_memory_low_private_run(p, 4 * PAGE, false);
    title_memory_low_private_gone(p);
    // SAFETY: our allocation.
    unsafe { mem::VirtualFree(p as *mut _, 0, mem::MEM_RELEASE) };
}

/// S3, must-fail (f): when the kernel refuses the whole reservation (a view
/// in one of its holes), the per-copy asking fails closed: `None` for
/// unguarded memory, as `kernel_written`'s `None` does. It MUST FAIL if the
/// helper answers from the journal despite the refusal. Positive controls:
/// the same range with the switch off asks its own run and answers, and,
/// once the view is gone, the whole-reservation walk answers again.
#[test]
fn a_refused_reservation_walk_fails_closed() {
    use super::super::{ASK_FLUSH_IN_TEST, ask_more, ask_once, ask_once_end, is_kept, writes_with};
    let layout = Layout::new();
    let base = layout.base;
    // The reservation is the first four pages: the view's hole [2, 3) is in
    // it, the second hole [6, 8) is outside, for the flush's own range.
    title_memory_low_private(base, 4 * PAGE);
    assert!(reservation_covering(base + 3 * PAGE, base + 4 * PAGE).is_some());
    // The submission's asking holds a page of the first run, not the range
    // below.
    ask_once(&[(base, base + PAGE)]);
    assert!(is_kept(), "the submission's asking stands");
    ASK_FLUSH_IN_TEST.set(2);
    // A flush begins (a range outside the reservation), so copies may share
    // its reservation walks.
    assert!(!ask_more(&[(base + 6 * PAGE, base + 7 * PAGE)]), "a lone range outside: nothing asked");
    // A view in the reservation's first hole (a placeholder the runtime
    // filled): the kernel refuses an asking across the whole reservation.
    // SAFETY: a section of the test's own, over the placeholder.
    let (section, view) = unsafe {
        let section = mem::CreateFileMappingW(
            windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE,
            std::ptr::null(),
            mem::PAGE_READWRITE,
            0,
            PAGE as u32,
            std::ptr::null(),
        );
        assert!(!section.is_null());
        let hole = base + 2 * PAGE;
        let view = mem::MapViewOfFile3(section, GetCurrentProcess(), hole as *const _, 0, PAGE, mem::MEM_REPLACE_PLACEHOLDER, mem::PAGE_READWRITE, std::ptr::null_mut(), 0);
        assert_eq!(view.Value as usize, hole);
        crate::inplace::title_memory_view(hole, PAGE, section as usize, 0);
        (section, view)
    };
    // The switch off: the range's own run is asked, as before, and answers.
    ASK_FLUSH_IN_TEST.set(1);
    assert!(
        writes_with(base + 3 * PAGE, base + 4 * PAGE, false, true).is_some(),
        "OFF: the range's own run is asked, as before"
    );
    // The switch on: the whole reservation is walked and refused, so the
    // asking fails closed instead of answering from the journal.
    ASK_FLUSH_IN_TEST.set(2);
    assert!(
        writes_with(base + 3 * PAGE, base + 4 * PAGE, false, true).is_none(),
        "MUST FAIL if a refused whole-reservation walk answers from the journal: the asking fails closed"
    );
    // Positive control: the view gone, the same walk answers.
    crate::inplace::views_gone(base + 2 * PAGE, PAGE);
    // SAFETY: our view and section, freed after it is unmapped.
    unsafe {
        mem::UnmapViewOfFile2(GetCurrentProcess(), view, mem::MEM_PRESERVE_PLACEHOLDER);
        windows_sys::Win32::Foundation::CloseHandle(section);
    }
    assert!(
        writes_with(base + 3 * PAGE, base + 4 * PAGE, false, true).is_some(),
        "the view gone: the whole-reservation walk answers"
    );
    ask_once_end();
    ASK_FLUSH_IN_TEST.set(0);
    title_memory_low_private_gone(base);
}
