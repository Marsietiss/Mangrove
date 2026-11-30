//! `inplace_land`'s tests: the count pass on the software adapter (crafted
//! whole / half / lone dwords, the twin after the pass, a send and a placed
//! copy never counted, title memory and the CPU side never written), and the
//! pure parts (the ring, the classes, the budget).

use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use windows::core::Interface;
use windows_sys::Win32::System::Memory as mem;

use super::rig::{Rig, card, shared};
use super::*;
use crate::shadow::Shadow;

const P: usize = 64 << 10;
const D: usize = P / 4;

/// The count pass and its arena on the rig's device.
fn kit(rig: &Rig) -> Arc<Kit> {
    let device = rig.device.clone();
    let local = rig.device.clone();
    Arc::new(
        Kit::new(&rig.device, rig.frequency(), &move |size| Some(shared(&device, size)), &move |size| Some(card(&local, size)))
            .expect("the count pass compiles and is made on WARP"),
    )
}

/// Where a buffer the CPU maps is mapped.
fn mapped(buffer: &ID3D12Resource) -> *mut u8 {
    let mut data = std::ptr::null_mut();
    // SAFETY: a buffer of a CPU-visible heap; a mapping more is counted.
    unsafe { buffer.Map(0, None, Some(&mut data)).unwrap() };
    data.cast()
}

fn words(at: *const u8, count: usize) -> Vec<u32> {
    // SAFETY: the test's own mapping of at least that many dwords.
    unsafe { std::slice::from_raw_parts(at.cast::<u32>(), count).to_vec() }
}

fn put_words(at: *mut u8, words: &[u32]) {
    // SAFETY: the test's own mapping of at least that many dwords.
    unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), at.cast::<u32>(), words.len()) };
}

/// A plan of the given candidates and entries, as `plan` makes them.
fn plan_of(kit: &Arc<Kit>, records: &[[u32; 8]], entries: &[[u32; 2]]) -> LandPlan {
    let (id, count) = reserve(kit, records, entries);
    LandPlan {
        kit: kit.clone(),
        id,
        follow: Vec::new(),
        count,
        generation: crate::inplace::views_generation(),
        fenced: AtomicU64::new(u64::MAX),
        pages: Vec::new(),
        out: Vec::new(),
        out_slots: Vec::new(),
    }
}

/// The count of crafted changes, each class by itself and mixed: whole
/// dwords (all four bytes), half (the low or the high 16 bits), lone (one
/// byte, three, two in the middle); a piece flagged with no change; a piece
/// changed but not flagged (neither counted nor taken by the twin); a piece
/// flagged under two compare dwords (counted once). The twin takes the card
/// side's bytes of every listed piece, the card side is not written, and the
/// CPU's reading of the same compare lists the same pieces.
#[test]
fn warp_the_count_takes_whole_half_and_lone_dwords_and_the_twin_takes_the_card() {
    let Some(mut rig) = Rig::new() else {
        eprintln!("SKIPPED: no software adapter");
        return;
    };
    let kit = kit(&rig);
    const PIECES: usize = 6;
    let (card, card_at) = shared(&rig.device, (PIECES * P) as u64);
    let (twin, twin_at) = shared(&rig.device, (PIECES * P) as u64);
    let (differs, differs_at) = shared(&rig.device, 4096);
    let base: Vec<u32> = (0..PIECES * D).map(|i| (i as u32).wrapping_mul(2_654_435_761)).collect();
    let mut now = base.clone();
    let mut set = |piece: usize, dword: usize, xor: u32| now[piece * D + dword] ^= xor;
    for d in 0..100 {
        set(0, d * 7, 0x0101_0101);
    }
    for d in 0..10 {
        set(1, d, 0x8080_8080);
    }
    for d in 10..30 {
        set(1, d, 0x0000_0101);
    }
    for d in 30..60 {
        set(1, d, 0x0101_0000);
    }
    for d in 0..5 {
        set(2, d * 100, 0xFFFF_FFFF);
    }
    for d in 0..7 {
        set(2, 1000 + d, 0x0000_0100);
    }
    for d in 0..3 {
        set(2, 2000 + d, 0x0101_0100);
    }
    for d in 0..2 {
        set(2, 3000 + d, 0x0001_0100);
    }
    for d in 0..50 {
        set(4, d, 0x0101_0101);
    }
    for d in 0..40 {
        set(5, D - 1 - d, 0x1111_1111);
    }
    put_words(twin_at, &base);
    put_words(card_at, &now);
    // Pieces 0-5 under compare dwords 0-5, piece 5 under 6 too; 4 not flagged
    // (above the flag, a hash).
    let flags: Vec<u32> = vec![1 | 7 << 1, 1, 1, 1, 0x2468 << 1, 1, 1 | 5 << 1];
    put_words(differs_at, &flags);
    // SAFETY: live buffers.
    let (card_va, twin_va) = unsafe { (card.GetGPUVirtualAddress(), twin.GetGPUVirtualAddress()) };
    let records: Vec<[u32; 8]> = (0..PIECES)
        .map(|p| [card_va as u32, (card_va >> 32) as u32, twin_va as u32, (twin_va >> 32) as u32, (p * P) as u32, D as u32, (D / 64) as u32, 0])
        .collect();
    let entries = [[0, 0], [1, 1], [2, 2], [3, 3], [4, 4], [5, 5], [6, 5]];
    let plan = plan_of(&kit, &records, &entries);
    assert!(plan.count.is_some(), "room in the arena");
    // SAFETY: our list; live buffers.
    rig.run(|list| unsafe { plan.record_count(list, &differs) });
    let totals = totals_of(&plan).unwrap();
    assert_eq!(totals, [5, 100 + 10 + 5 + 40, 20 + 30, 7 + 3 + 2, 2, 2 * D as u32, 1], "listed, whole, half, lone, clean, their dwords, equal");
    assert_eq!(plan.listed_by_cpu(&flags), 5, "the CPU lists what the compaction listed");
    let after = words(twin_at, PIECES * D);
    for p in [0, 1, 2, 3, 5] {
        assert!(after[p * D..(p + 1) * D] == now[p * D..(p + 1) * D], "piece {p}: the twin took the card side");
    }
    assert!(after[4 * D..5 * D] == base[4 * D..5 * D], "piece 4 was not flagged: its twin is as it was");
    assert_eq!(words(card_at, PIECES * D), now, "the card side is not written");
    // Done: counted, the slot and the arena given back.
    plan.done(Some(&flags));
}

/// Through `plan`, with a copy as the host has them: the first counted
/// flight fills the twin whole and counts what its shaders wrote; a later
/// one's send (bytes the sync list put on the card side) and placed copy (a
/// copy of its own into the card side) are not counted, only its shader's
/// dwords; the placed piece is refilled before the next counted flight, and
/// a flight with the switch at 0 marks what it may change for a refill.
/// Title memory and the CPU side are byte for byte as before throughout.
#[test]
fn warp_a_send_and_a_placed_copy_are_never_counted_and_title_memory_stays() {
    let Some(mut rig) = Rig::new() else {
        eprintln!("SKIPPED: no software adapter");
        return;
    };
    let kit = kit(&rig);
    const N: usize = 4;
    // Title memory, which the record says a view of a section shows (the
    // section's number is one no section has).
    // SAFETY: memory of the test's own.
    let title = unsafe { mem::VirtualAlloc(std::ptr::null(), N * P, mem::MEM_RESERVE | mem::MEM_COMMIT, mem::PAGE_READWRITE) }.cast::<u8>();
    assert!(!title.is_null());
    let title_words: Vec<u32> = (0..N * D).map(|i| (i as u32) ^ 0x5a5a_0000).collect();
    put_words(title, &title_words);
    crate::inplace::title_memory_view(title as usize, N * P, 0x7a11_0001, 0);
    let mut cpu_side: Vec<u8> = (0..N * P).map(|i| (i * 13 + 7) as u8).collect();
    let cpu_before = cpu_side.clone();
    let (card, card_at) = shared(&rig.device, (N * P) as u64);
    let card_words: Vec<u32> = (0..N * D).map(|i| (i as u32).wrapping_mul(0x9E37_79B1)).collect();
    put_words(card_at, &card_words);
    let (hashes, _) = shared(&rig.device, (N * 16) as u64);
    let (differs, differs_at) = shared(&rig.device, 4096);
    let shadow = Shadow::carded_for_test(card, hashes, cpu_side.as_mut_ptr(), title as u64, (N * P) as u64);
    let span = shadow.card_span(title as usize, title as usize + N * P).unwrap();
    assert_eq!((span.first, span.pieces), (0, N as u32));
    let range = |at: u32| CardRange {
        shadow: shadow.clone(),
        declared: (title as usize, title as usize + N * P),
        span,
        at,
        compared: true,
        picked: false,
        lazy: false,
        capture: false,
    };
    let device = rig.device.clone();
    let make = move |size: u64| Some(shared(&device, size).0);
    let set = |piece: usize, dword: usize, xor: u32| {
        // SAFETY: inside the card side's mapping.
        unsafe {
            let at = card_at.cast::<u32>().add(piece * D + dword);
            at.write(at.read() ^ xor);
        }
    };
    let flag = |first: usize, flags: [u32; N]| put_words(unsafe { differs_at.cast::<u32>().add(first).cast() }, &flags);

    // Flight 1: the twin is made and filled whole, then the shaders write
    // ten whole dwords in piece 0 and five halves in piece 1.
    let first = plan(&kit, &[range(0)], &[], &Vec::new(), &make, None);
    assert!(first.follows(), "the new twin is filled whole");
    let twin = shadow.land_twin().unwrap().buffer().expect("a twin");
    let twin_at = mapped(&twin);
    // SAFETY: our list; the plan's buffers.
    rig.run(|list| unsafe { first.record_follow(list) });
    assert_eq!(words(twin_at, N * D), card_words, "filled whole from the card side");
    for d in 0..10 {
        set(0, d * 3, 0x0102_0304);
    }
    for d in 0..5 {
        set(1, 100 + d, 0xFFFF_0000);
    }
    flag(0, [1, 1, 0, 0]);
    // SAFETY: as above.
    rig.run(|list| unsafe { first.record_count(list, &differs) });
    assert_eq!(totals_of(&first).unwrap(), [2, 10, 5, 0, 1, D as u32, 0]);
    first.done(Some(&words(differs_at, 1024)));

    // Flight 2: the host sends bytes up to piece 2 (as the sync list does),
    // and the flight copies into piece 3 at its place (a placed copy) and
    // its shaders write three whole dwords in piece 2, two in piece 3.
    for d in 0x40..0x80 {
        set(2, d, 0x7777_7777);
    }
    let dirty = vec![(shadow.clone(), Arc::new(vec![(2 * P + 0x100, 2 * P + 0x200)]))];
    let placed: Written = vec![(shadow.clone(), title as usize + 3 * P + 0x40, title as usize + 3 * P + 0x80, why::PLACED)];
    let out_before = OUT[0][usize::from(why::PLACED)].load(Relaxed);
    let second = plan(&kit, &[range(4)], &dirty, &placed, &make, None);
    assert_eq!(OUT[0][usize::from(why::PLACED)].load(Relaxed) - out_before, 1, "the placed piece is out of scope");
    assert!(second.follows(), "the send is followed");
    // SAFETY: as above.
    rig.run(|list| unsafe { second.record_follow(list) });
    for d in 0x10..0x20 {
        set(3, d, 0x0505_0505);
    }
    for d in [7, 900, 9000] {
        set(2, d, 0xA5A5_A5A5);
    }
    for d in [5000, 6000] {
        set(3, d, 0x3C3C_3C3C);
    }
    flag(4, [0, 0, 1, 1]);
    // SAFETY: as above.
    rig.run(|list| unsafe { second.record_count(list, &differs) });
    assert_eq!(totals_of(&second).unwrap(), [1, 3, 0, 0, 1, D as u32, 0], "only the shader's dwords; the send and piece 3 are not counted");
    second.done(Some(&words(differs_at, 1024)));

    // Flight 3: piece 3 is refilled first, and the twin is the card side.
    let third = plan(&kit, &[range(8)], &[], &Vec::new(), &make, None);
    assert!(third.follows(), "the placed piece is refilled");
    // SAFETY: as above.
    rig.run(|list| unsafe { third.record_follow(list) });
    assert_eq!(words(twin_at, N * D), words(card_at, N * D), "the twin is the card side again");
    drop(third);

    // A flight with the switch at 0: what it may change is refilled next.
    mark_off(&[range(12)], &[], &Vec::new());
    let fourth = plan(&kit, &[range(16)], &[], &Vec::new(), &make, None);
    let runs: Vec<(u64, u64)> = fourth.follow.iter().flat_map(|f| f.runs.iter().copied()).collect();
    assert_eq!(runs, [(0, (N * P) as u64)], "every piece of the range, joined");
    drop(fourth);

    // Nothing of this wrote title memory or the CPU side.
    assert_eq!(words(title, N * D), title_words, "title memory as it was");
    assert!(cpu_side == cpu_before, "the CPU side as it was");
    // The frame line, while a twin is in use.
    let line = line(1.0).expect("a line while a twin lives");
    assert!(line.starts_with("land in place per frame (count only; inplace_land="), "{line}");
    assert!(line.contains("placed copy ") && line.contains("twins "), "{line}");
    crate::inplace::views_gone(title as usize, N * P);
    shadow.land_twin().unwrap().0.lock().unwrap().take();
    // SAFETY: the test's own allocation.
    unsafe { mem::VirtualFree(title.cast(), 0, mem::MEM_RELEASE) };
}

/// With parts: a copy over a view of a committed section. The count opens
/// the 2 MiB part that holds its pages on our view of the whole section, and
/// nothing is written through it (title memory as it was, through the
/// title's view and ours). When the runtime lets go of the section the part
/// is retired with our view behind it: the view stays mapped while the part
/// is waiting, and both are gone when the retired are dropped.
#[test]
fn warp_parts_are_opened_never_written_and_go_before_our_view() {
    let Some(mut rig) = Rig::new() else {
        eprintln!("SKIPPED: no software adapter");
        return;
    };
    if rig.device.cast::<ID3D12Device13>().is_err() {
        eprintln!("SKIPPED: no ID3D12Device13: parts cannot be opened");
        return;
    }
    let kit = kit(&rig);
    const N: usize = 4;
    const SECTION: usize = 4 << 20;
    let invalid = windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    // SAFETY: a section and a view of the test's own.
    let (handle, title) = unsafe {
        let handle = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_COMMIT, 0, SECTION as u32, std::ptr::null());
        assert!(!handle.is_null());
        let view = mem::MapViewOfFile(handle, mem::FILE_MAP_ALL_ACCESS, 0, 0, N * P);
        assert!(!view.Value.is_null());
        (handle as usize, view.Value.cast::<u8>())
    };
    let title_words: Vec<u32> = (0..N * D).map(|i| (i as u32).wrapping_mul(31) ^ 0xC0DE_0000).collect();
    put_words(title, &title_words);
    crate::inplace::title_memory_section(handle, SECTION as u64, true);
    crate::inplace::title_memory_view(title as usize, N * P, handle, 0);
    let mut cpu_side = vec![0x42u8; N * P];
    let (card, card_at) = shared(&rig.device, (N * P) as u64);
    put_words(card_at, &title_words);
    let (hashes, _) = shared(&rig.device, (N * 16) as u64);
    let (differs, differs_at) = shared(&rig.device, 4096);
    let shadow = Shadow::carded_for_test(card, hashes, cpu_side.as_mut_ptr(), title as u64, (N * P) as u64);
    let span = shadow.card_span(title as usize, title as usize + N * P).unwrap();
    let range = CardRange {
        shadow: shadow.clone(),
        declared: (title as usize, title as usize + N * P),
        span,
        at: 0,
        compared: true,
        picked: false,
        lazy: false,
        capture: false,
    };
    let device = rig.device.clone();
    let make = move |size: u64| Some(shared(&device, size).0);
    let open = PARTS_OPEN.each_ref().map(|n| n.load(Relaxed));
    let plan = plan(&kit, std::slice::from_ref(&range), &[], &Vec::new(), &make, Some(&rig.device));
    let opened = PARTS_OPEN.each_ref().map(|n| n.load(Relaxed));
    assert_eq!((opened[0] - open[0], opened[2] - open[2]), (1, 2 << 20), "one 2 MiB part holds the copy's pages");
    let (ours, _) = crate::inplace::whole_of(handle, title as usize).expect("our view of the section");
    // SAFETY: our list; the plan's buffers.
    rig.run(|list| unsafe { plan.record_follow(list) });
    // SAFETY: inside the card side's mapping.
    unsafe { card_at.cast::<u32>().add(D + 3).write(0xDEAD_BEEF) };
    put_words(differs_at, &[0, 1, 0, 0]);
    // SAFETY: as above.
    rig.run(|list| unsafe { plan.record_count(list, &differs) });
    assert_eq!(totals_of(&plan).unwrap()[..4], [1, 1, 0, 0]);
    plan.done(Some(&words(differs_at, 1024)));
    assert_eq!(words(title, N * D), title_words, "title memory as it was, through the title's view");
    assert_eq!(words(ours as *const u8, N * D), title_words, "and through ours");
    assert!(cpu_side.iter().all(|&b| b == 0x42), "the CPU side as it was");
    // The section goes: the part is retired, our view behind it. Whether our
    // view still shows the section is told by a mark the title's view puts
    // there (the freed addresses may be taken by another test at once).
    let mark: [u8; 16] = *b"inplace_land vw!";
    // SAFETY: the test's own view of its section.
    unsafe { std::ptr::copy_nonoverlapping(mark.as_ptr(), title, mark.len()) };
    let shows_mark = || {
        let mut seen = [0u8; 16];
        crate::host::read_into(ours as *const u8, &mut seen) && seen == mark
    };
    crate::inplace::views_gone(title as usize, N * P);
    crate::inplace::title_memory_section_gone(handle);
    assert!(shows_mark(), "our view stays while its part waits to be retired");
    assert_eq!(PARTS_OPEN[0].load(Relaxed), opened[0], "the part is retired, not dropped yet");
    crate::host::bury_lagged(u64::MAX, 0);
    // (Dropped on the host's thread for drops: a moment later.)
    let waited = std::time::Instant::now();
    while (PARTS_OPEN.each_ref().map(|n| n.load(Relaxed)) != open || shows_mark()) && waited.elapsed().as_secs() < 10 {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(PARTS_OPEN.each_ref().map(|n| n.load(Relaxed)), open, "the part is gone");
    assert!(!shows_mark(), "and our view after it (no error 87)");
    shadow.land_twin().unwrap().0.lock().unwrap().take();
    // SAFETY: the test's own view and section.
    unsafe {
        mem::UnmapViewOfFile(mem::MEMORY_MAPPED_VIEW_ADDRESS { Value: title.cast() });
        windows_sys::Win32::Foundation::CloseHandle(handle as _);
    }
}

#[test]
fn the_ring_gives_runs_first_in_first_out_and_wraps() {
    let mut ring = Ring::new(100);
    assert_eq!(ring.take(1, 40), Some(0));
    assert_eq!(ring.take(2, 40), Some(40));
    assert_eq!(ring.take(3, 30), None, "20 left at the end, none at the start");
    ring.give(2);
    assert_eq!(ring.take(3, 30), None, "2 waits for 1, the older");
    ring.give(1);
    assert!(ring.live.is_empty(), "both back");
    assert_eq!(ring.take(4, 70), Some(0));
    assert_eq!(ring.take(5, 20), Some(70));
    ring.give(4);
    assert_eq!(ring.take(6, 60), Some(0), "wrapped to the start");
    assert_eq!(ring.take(7, 20), None, "only 10 between the newest and the oldest");
    assert_eq!(ring.take(8, 10), Some(60));
    assert_eq!(ring.take(9, 0), None, "nothing to take");
    assert_eq!(ring.take(10, 101), None, "more than there is");
}

#[test]
fn the_classes_are_the_count_passes() {
    assert_eq!(classes(&[1, 2, 3, 4], &[1, 2, 3, 4]), [0, 0, 0]);
    assert_eq!(classes(&[1, 2, 3, 4], &[0, 0, 0, 0]), [1, 0, 0], "all four bytes: whole");
    assert_eq!(classes(&[9, 9, 3, 4], &[1, 2, 3, 4]), [0, 1, 0], "the low half");
    assert_eq!(classes(&[1, 2, 9, 9], &[1, 2, 3, 4]), [0, 1, 0], "the high half");
    assert_eq!(classes(&[1, 9, 9, 4], &[1, 2, 3, 4]), [0, 0, 1], "two bytes in the middle: lone");
    assert_eq!(classes(&[9, 9, 9, 4], &[1, 2, 3, 4]), [0, 0, 1], "three bytes: lone");
    assert_eq!(classes(&[1, 2, 3, 4, 5, 9], &[1, 2, 3, 4, 5, 6]), [0, 0, 1], "a dword cut by the end");
    let (now, held): (Vec<u8>, Vec<u8>) = ((0..4096u32).map(|i| (i * 7) as u8).collect(), (0..4096u32).map(|i| (i * 7 + u32::from(i % 8 == 0)) as u8).collect());
    // SAFETY: both hold 4096 bytes.
    assert_eq!(unsafe { classes_at(now.as_ptr(), held.as_ptr(), 4096) }, classes(&now, &held));
    // SAFETY: as above, cut.
    assert_eq!(unsafe { classes_at(now.as_ptr(), held.as_ptr(), 4093) }, classes(&now[..4093], &held[..4093]));
}

#[test]
fn the_budget_holds_twins_and_parts_and_halves_under_pressure() {
    assert_eq!(parse_budget_mb(None), 1024);
    assert_eq!(parse_budget_mb(Some(" 256 ")), 256);
    assert_eq!(parse_budget_mb(Some("lots")), 1024);
    // (The gauges stay still while the software adapter's tests are held.)
    let _turn = crate::indirect::tests::warp_turn();
    let used = TWINS[1].load(Relaxed) + PARTS_OPEN[2].load(Relaxed);
    assert!(room_of(100, used + 100, false, false));
    assert!(!room_of(101, used + 100, false, false));
    assert!(!room_of(100, 2 * used + 100, true, false), "half under pressure");
    assert!(room_of(50, 2 * (used + 50), true, false));
    assert!(!room_of(1, u64::MAX, false, true), "none while the commit is critical");
}

#[test]
fn a_piece_is_out_for_uncached_bytes_or_all_gpu_read_only() {
    use crate::memclass as m;
    assert!(!class_out(&[]), "unknown");
    assert!(!class_out(&[(0, 10, m::WC), (10, 20, m::NONCOHERENT)]));
    assert!(class_out(&[(0, 10, m::WC), (10, 20, m::UNCACHED)]), "any uncached byte");
    assert!(class_out(&[(0, 20, m::GPU_RO)]));
    assert!(!class_out(&[(0, 10, m::GPU_RO), (10, 20, m::COHERENT)]), "partly writable");
}

