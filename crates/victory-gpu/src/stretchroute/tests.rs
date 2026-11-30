//! MAX-STRETCHROUTE-1's counters without a card or a title: each route's
//! entry is met by a later landing over it and only by such a landing;
//! served and own apart; the ring's bound; A' by class; the switch off
//! writes nothing; and the cost of a frame's worth.

use super::*;

/// Title addresses that nothing reads (a kept read of one fails, safely).
const AT: usize = 0x5_0000_0000;
const PIECE: usize = 0x1000;

fn get(counter: &AtomicU64) -> u64 {
    counter.load(Relaxed)
}

fn pair(counter: &[AtomicU64; 2]) -> (u64, u64) {
    (get(&counter[0]), get(&counter[1]))
}

/// Entries in the ring.
fn given() -> usize {
    lock().as_ref().map_or(0, |ring| ring.entries.iter().filter(|e| e.level.is_some()).count())
}

/// A piece of `PIECE` bytes of copy `copy` at `title` lands for a landing
/// whose oldest flight that declared it is `number`: the card changed the
/// 16 bytes at 0x180.
fn land(copy: u64, number: u64, title: usize) -> Vec<u8> {
    let held = vec![0u8; PIECE];
    let mut now = held.clone();
    now[0x180..0x190].fill(7);
    let _landing = Landing::begin(|| [(copy, number)]);
    // SAFETY: both hold `PIECE` bytes.
    unsafe { landing_piece(copy, title, now.as_ptr(), held.as_ptr(), &[(0, PIECE)]) };
    now
}

/// Submission `stamp`, with the line declaring `[title, title + PIECE)`.
fn submission(stamp: u64, title: usize) -> Submission {
    Submission::begin(|| (stamp, vec![(title, title + PIECE)]))
}

#[test]
fn each_routes_entry_is_met_by_a_later_landing_over_it() {
    let _on = test_on();
    for (i, kind) in [REFRESH, RESEND, PLACED, FILL, COPY, CPU_FILL].into_iter().enumerate() {
        test_reset();
        let title = AT + i * 0x10_0000;
        {
            let _s = submission(10, title);
            gave(kind, 11, title + 0x100, title + 0x200, if kind == FILL { 99 } else { 0 }, Src::Card);
        }
        assert_eq!(given(), 1, "{}", NAMES[usize::from(kind)]);
        land(22, 9, title);
        assert_eq!(test_route(kind), (1, 16), "{}", NAMES[usize::from(kind)]);
        assert_eq!(pair(&L_ALL), (1, 16), "{}", NAMES[usize::from(kind)]);
        assert_eq!(pair(&L_SERVED), (0, 0));
        let pairs = lock().as_ref().map(|r| r.pairs.clone()).unwrap_or_default();
        assert_eq!(pairs.get(&(11, 22, kind)), Some(&(1, 16)), "{}", NAMES[usize::from(kind)]);
    }
    // The merge: the dwords put in, of the page.
    test_reset();
    let title = AT + 0x80_0000;
    let held = vec![0u8; PIECE];
    let mut bytes = held.clone();
    bytes[0x180..0x190].fill(7);
    {
        let _s = submission(10, title);
        let merge = MergeCtx::new(11, title, title + PIECE).expect("on");
        merge.page(title, &[(0x180, 0x10)], &held, &bytes);
    }
    land(22, 9, title);
    assert_eq!(test_route(MERGE), (1, 16));
    // Dwords the merge did not put in are not met by its entry.
    test_reset();
    {
        let _s = submission(10, title);
        let merge = MergeCtx::new(11, title, title + PIECE).expect("on");
        merge.page(title, &[(0x100, 0x10), (0x200, 4)], &held, &bytes);
    }
    land(22, 9, title);
    assert_eq!(test_route(MERGE), (0, 0));
    assert_eq!(pair(&L_ALL), (0, 0));
}

#[test]
fn only_landings_of_flights_sent_before_the_give_meet_it() {
    let _on = test_on();
    for (number, met) in [(9, true), (10, false), (11, false), (3, true)] {
        test_reset();
        {
            let _s = submission(10, AT);
            gave(REFRESH, 11, AT, AT + PIECE, 0, Src::Card);
        }
        land(22, number, AT);
        assert_eq!(pair(&L_ALL), if met { (1, 16) } else { (0, 0) }, "flight {number}");
    }
    // Outside what the line declares, nothing is noted; nor outside a
    // submission.
    test_reset();
    {
        let _s = submission(10, AT);
        gave(REFRESH, 11, AT + PIECE, AT + 2 * PIECE, 0, Src::Card);
    }
    gave(REFRESH, 11, AT, AT + PIECE, 0, Src::Card);
    assert_eq!(given(), 0);
    // A landing that does not cover the bytes, or changes none of them.
    {
        let _s = submission(10, AT);
        gave(REFRESH, 11, AT + 0x400, AT + 0x800, 0, Src::Card);
    }
    land(22, 9, AT);
    assert_eq!(pair(&L_ALL), (0, 0));
    // A landing of a copy the landing did not declare (no number): not met.
    let held = vec![0u8; PIECE];
    let mut now = held.clone();
    now[0x500..0x504].fill(1);
    // SAFETY: both hold `PIECE` bytes.
    unsafe { landing_piece(22, AT, now.as_ptr(), held.as_ptr(), &[(0, PIECE)]) };
    assert_eq!(pair(&L_ALL), (0, 0));
}

#[test]
fn served_and_own_are_counted_apart() {
    let _on = test_on();
    // A refresh served by the landing writer's bytes on the card.
    {
        let _s = submission(10, AT);
        gave(REFRESH, 11, AT, AT + PIECE, 0, Src::Card);
        served(11, 22, AT + 0x100, AT + 0x200);
    }
    land(22, 9, AT);
    assert_eq!(pair(&L_ALL), (0, 0));
    assert_eq!(pair(&L_SERVED), (1, 16));
    // Served by another writer than the one that lands: not served.
    test_reset();
    {
        let _s = submission(10, AT);
        gave(REFRESH, 11, AT, AT + PIECE, 0, Src::Card);
        served(11, 33, AT + 0x100, AT + 0x200);
    }
    land(22, 9, AT);
    assert_eq!(pair(&L_ALL), (1, 16));
    // A resend over the same bytes is never served: it sent title bytes.
    test_reset();
    {
        let _s = submission(10, AT);
        gave(RESEND, 11, AT, AT + PIECE, 0, Src::Card);
        served(11, 22, AT, AT + PIECE);
    }
    land(22, 9, AT);
    assert_eq!(test_route(RESEND), (1, 16));
    // A fill on the card read out of the copy that lands: served.
    test_reset();
    {
        let _s = submission(10, AT);
        gave(FILL, 0, AT, AT + PIECE, 22, Src::Card);
    }
    land(22, 9, AT);
    assert_eq!(pair(&L_ALL), (0, 0));
    assert_eq!(pair(&L_SERVED), (1, 16));
    // Given to the landing copy itself.
    test_reset();
    {
        let _s = submission(10, AT);
        gave(REFRESH, 22, AT, AT + PIECE, 0, Src::Card);
    }
    land(22, 9, AT);
    assert_eq!(pair(&L_ALL), (1, 16));
    assert_eq!(pair(&L_OWN), (1, 16));
}

#[test]
fn kept_bytes_are_compared_with_what_lands() {
    let _on = test_on();
    let mut gave_bytes = vec![0u8; PIECE];
    // Half of the 16 bytes the card changes were given as it leaves them.
    gave_bytes[0x180..0x188].fill(7);
    {
        let _s = submission(10, AT);
        lock().get_or_insert_with(Ring::new).gives = GIVE_SAMPLE - 1;
        gave(REFRESH, 11, AT, AT + PIECE, 0, Src::Bytes(&gave_bytes));
    }
    land(22, 9, AT);
    assert_eq!(pair(&L_KEPT), (16, 8));
}

#[test]
fn the_ring_holds_at_most_its_entries_and_counts_those_let_go_live() {
    let _on = test_on();
    // A number no landing has reached: every entry could still be met.
    let stamp = u64::MAX / 2;
    let _s = Submission::begin(|| (stamp, vec![(AT, AT + (RING + 100) * 0x100)]));
    for i in 0..RING + 100 {
        // Apart, and each its own reader: nothing is joined.
        gave(REFRESH, i as u64 + 1, AT + i * 0x100, AT + i * 0x100 + 0x80, 0, Src::Card);
    }
    assert_eq!(given(), RING);
    assert_eq!(get(&R[R_LOST]), 100);
    assert_eq!(get(&R[R_GIVEN]), (RING + 100) as u64);
    // The same again, and a range inside one given: joined, not given anew.
    gave(REFRESH, RING as u64 + 100, AT + (RING + 99) * 0x100, AT + (RING + 99) * 0x100 + 0x80, 0, Src::Card);
    gave(REFRESH, 5000, AT + 0x10, AT + 0x20, 0, Src::Card);
    gave(REFRESH, 5000, AT + 0x18, AT + 0x30, 0, Src::Card);
    assert_eq!(given(), RING);
}

#[test]
fn merges_over_another_copys_writes_are_split_by_the_writer() {
    let _on = test_on();
    let title = AT;
    *TEST_WRITERS.lock().unwrap() = Some(vec![
        (7, u64::MAX - 1, vec![(title + 0x100, title + 0x140)]),
        (8, BEING_LANDED, vec![(title + 0x200, title + 0x210)]),
        (9, 0, vec![(title + 0x300, title + 0x304)]),
        // Its own: never counted.
        (11, u64::MAX - 1, vec![(title, title + PIECE)]),
    ]);
    let old = vec![0u8; PIECE];
    let new = vec![1u8; PIECE];
    let merge = MergeCtx::new(11, title, title + PIECE).expect("on");
    merge.page(title, &[(0x100, 0x20), (0x1f0, 0x20), (0x300, 4), (0x800, 0x10)], &old, &new);
    assert_eq!(get(&A[A_RUNS]), 4);
    assert_eq!(test_merged_over(), (3, 0x20 + 0x10 + 4));
    assert_eq!((get(&A[A_AIR]), get(&A[A_AIR + 1])), (1, 0x20));
    assert_eq!((get(&A[A_LANDING]), get(&A[A_LANDING + 1])), (1, 0x10));
    assert_eq!((get(&A[A_LANDED]), get(&A[A_LANDED + 1])), (1, 4));
    // The first run over another copy's writes is compared.
    assert_eq!((get(&A[A_COMPARED]), get(&A[A_CHANGED])), (0x20, 0x20));
    let pairs = A_PAIRS.lock().unwrap().clone().unwrap_or_default();
    assert_eq!(pairs.get(&(11, 7)), Some(&(1, 0x20)));
    assert_eq!(pairs.get(&(11, 8)), Some(&(1, 0x10)));
    assert!(!pairs.contains_key(&(11, 11)));
}

/// Off (the default): nothing is asked of the line, nothing kept or counted,
/// whatever the hooks are given.
#[test]
fn switched_off_nothing_is_written() {
    let _guard = test_off();
    assert_eq!(crate::perf::STRETCH_ROUTE.choices[0], "0");
    if std::env::var_os("VICTORY_STRETCH_ROUTE").is_some() {
        return; // the run asked for them
    }
    assert!(!on());
    let mut looked = false;
    let s = Submission::begin(|| {
        looked = true;
        (10, vec![(AT, AT + PIECE)])
    });
    assert!(!looked, "the line is not looked at");
    assert!(snapshot().is_none());
    gave(REFRESH, 11, AT, AT + PIECE, 0, Src::Title);
    served(11, 22, AT, AT + PIECE);
    assert!(MergeCtx::new(11, AT, AT + PIECE).is_none());
    let _landing = Landing::begin(|| {
        looked = true;
        [(22u64, 9u64)]
    });
    assert!(!looked);
    let held = vec![0u8; PIECE];
    let now = vec![1u8; PIECE];
    landing_put(22, AT, &held, &now);
    drop(s);
    assert!(lock().is_none(), "no ring made");
    assert_eq!(given(), 0);
    assert!(R.iter().chain(&L_ALL).chain(&A).all(|c| get(c) == 0));
    assert!(BLOOMS.iter().flatten().all(|b| b.load(Relaxed) == 0));
}

/// A frame's worth, timed: 20,000 refresh steps (2,000 of them new ranges
/// under the line's writes), 220 merged pages of 140 runs, 120 fills on the
/// card, 30 marks sent again, 30 copies served; then 600 landed pieces of
/// 64 KiB, one in twenty meeting entries. MAX-STRETCHROUTE-1 asks for less
/// than 1 ms a frame (in a release build; a debug one only prints).
#[test]
fn a_frames_worth_costs_under_a_millisecond() {
    let _on = test_on();
    const BLOCK: usize = 64 << 10;
    let written: Vec<(usize, usize)> = (0..400).map(|i| (AT + i * BLOCK, AT + i * BLOCK + 0x1000)).collect();
    let pieces: Vec<usize> = (0..600).map(|i| AT + (i % 400) * BLOCK).collect();
    let held = vec![0u8; BLOCK];
    let mut changed = held.clone();
    for d in (0..BLOCK).step_by(1024) {
        changed[d..d + 4].fill(3);
    }
    *TEST_WRITERS.lock().unwrap() =
        Some((0..5).map(|w| (100 + w, u64::MAX - 1, vec![(AT + w as usize * 8 * BLOCK, AT + w as usize * 8 * BLOCK + 0x400)])).collect());
    let title = vec![1u8; PIECE];
    let old = vec![0u8; PIECE];
    let runs: Vec<(usize, usize)> = (0..140).map(|r| (r * 28, 12)).collect();
    let mut best = std::time::Duration::MAX;
    let mut parts = (std::time::Duration::ZERO, std::time::Duration::ZERO, std::time::Duration::ZERO);
    for frame in 0..5u64 {
        let started = std::time::Instant::now();
        let s = Submission::begin(|| (1000 + frame, written.clone()));
        let snap = snapshot().expect("on");
        for step in 0..20_000usize {
            let i = step % 2000;
            let at = AT + (i % 400) * BLOCK + (i / 400) * 0x200;
            gave_in(&snap, REFRESH, i as u64 % 300, at, at + 0x100, 0, Src::Card);
        }
        let refreshed = started.elapsed();
        let merge = MergeCtx::new(1, AT, AT + 400 * BLOCK).expect("on");
        for page in 0..220 {
            merge.page(AT + page * BLOCK, &runs, &old, &title);
        }
        for f in 0..120usize {
            gave(FILL, 0, AT + f * BLOCK + 0x40, AT + f * BLOCK + 0x80, 7, Src::Card);
        }
        for r in 0..30usize {
            gave(RESEND, 2, AT + r * BLOCK + 0x800, AT + r * BLOCK + 0x900, 0, Src::Card);
            served(3, 4, AT + r * BLOCK + 0x900, AT + r * BLOCK + 0xa00);
        }
        drop(s);
        let prepared = started.elapsed();
        let _landing = Landing::begin(|| (0..300u64).map(|c| (c, 999 + frame)).collect::<Vec<_>>());
        for (p, &at) in pieces.iter().enumerate() {
            let now = if p % 20 == 0 { &changed } else { &held };
            // SAFETY: both hold `BLOCK` bytes.
            unsafe { landing_piece(p as u64 % 300, at, now.as_ptr(), held.as_ptr(), &[(0, BLOCK)]) };
        }
        if started.elapsed() < best {
            best = started.elapsed();
            parts = (refreshed, prepared - refreshed, best - prepared);
        }
    }
    let met = get(&R[R_MET]);
    eprintln!(
        "stretch route counters, a frame's worth: {:.3} ms (best of 5: refresh steps {:.3}, merges, fills, resends {:.3}, landings {:.3}); \
         {} given, {} joined, {} pieces looked at, {} met",
        best.as_secs_f64() * 1e3,
        parts.0.as_secs_f64() * 1e3,
        parts.1.as_secs_f64() * 1e3,
        parts.2.as_secs_f64() * 1e3,
        get(&R[R_GIVEN]),
        get(&R[R_JOINED]),
        get(&R[R_PIECES]),
        met
    );
    assert!(met > 0, "the pieces met entries");
    if !cfg!(debug_assertions) {
        assert!(best < std::time::Duration::from_millis(1), "{best:?} a frame");
    }
}

/// Through a copy: marks sent again whole by a refresh (`RESEND`), a refresh
/// step (`REFRESH`), and the landing of the copy over them
/// (`Shadow::land_card`, `crate::land::piece`).
#[test]
fn a_copys_resend_and_refresh_are_met_by_its_landing() {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
    const LEN: usize = 64 << 10;
    let _on = test_on();
    // SAFETY: fresh allocations of our own.
    let (title, data) = unsafe {
        (
            VirtualAlloc(std::ptr::null(), LEN, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) as usize,
            VirtualAlloc(std::ptr::null(), LEN, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) as usize,
        )
    };
    assert!(title != 0 && data != 0);
    let copy = crate::shadow::Shadow::unbacked(title as u64, data as *mut u8, LEN as u64, true);
    {
        let _s = Submission::begin(|| (10, vec![(title, title + LEN)]));
        // The card copied a writer's bytes in for an earlier submission; this
        // one's refresh sends title bytes over them again.
        copy.card_ahead(title + 0x100, 0x100, 0, 5);
        copy.update(title, LEN);
        let snap = snapshot().expect("on");
        copy.stretch_refresh(&snap, title + 0x2000, 0x100);
    }
    assert_eq!(given(), 2, "the resend and the refresh step");
    // Sent up (the landing leaves out what has not gone up yet).
    copy.take_dirty();
    // What the card wrote: over both.
    let mut now = vec![0u8; LEN];
    // SAFETY: the copy's CPU side, `LEN` bytes.
    now.copy_from_slice(unsafe { std::slice::from_raw_parts(data as *const u8, LEN) });
    now[0x180..0x184].fill(9);
    now[0x2010..0x2018].fill(9);
    let _landing = Landing::begin(|| [(copy.id(), 9)]);
    let mut notes = crate::land::Notes::default();
    // SAFETY: the fetched bytes are `now`'s.
    unsafe { copy.land_card(&[(0, LEN, now.as_ptr() as usize)], 0, &mut notes) };
    notes.flush();
    assert_eq!(test_route(RESEND), (1, 4));
    assert_eq!(test_route(REFRESH), (1, 8));
    assert_eq!(pair(&L_OWN), (2, 12), "given to the copy that lands");
}
