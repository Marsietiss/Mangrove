use super::*;

const MB: u64 = 1 << 20;

/// All done: no piece waits.
const DONE: u64 = u64::MAX;

fn offsets(free: &Free) -> &[(u64, u64)] {
    &free.0
}

#[test]
fn free_spans_join_what_touches_them_on_either_side() {
    let mut free = Free::all();
    let mut cut = |size| {
        let (i, _) = free.best(size).expect("room");
        free.cut(i, size)
    };
    let (a, b, c, d) = (cut(LINE), cut(2 * LINE), cut(LINE), cut(LINE));
    assert_eq!((a, b, c, d), (0, LINE, 3 * LINE, 4 * LINE));
    let tail = (5 * LINE, HEAP - 5 * LINE);
    // Alone between two taken pieces.
    free.give(b, 2 * LINE);
    assert_eq!(offsets(&free), [(LINE, 2 * LINE), tail]);
    // Joins the span after it.
    free.give(a, LINE);
    assert_eq!(offsets(&free), [(0, 3 * LINE), tail]);
    // Joins the tail after it.
    free.give(d, LINE);
    assert_eq!(offsets(&free), [(0, 3 * LINE), (4 * LINE, HEAP - 4 * LINE)]);
    // Joins both sides: one span again.
    free.give(c, LINE);
    assert_eq!(free, Free::all());
    assert_eq!(free.bytes(), HEAP);
}

#[test]
fn the_smallest_span_that_fits_is_taken_and_the_lowest_of_those() {
    let free = Free(vec![(0, 4 * LINE), (8 * LINE, 2 * LINE), (16 * LINE, 2 * LINE), (32 * LINE, 8 * LINE)]);
    assert_eq!(free.best(LINE), Some((1, 2 * LINE)));
    assert_eq!(free.best(3 * LINE), Some((0, 4 * LINE)));
    assert_eq!(free.best(5 * LINE), Some((3, 8 * LINE)));
    assert_eq!(free.best(9 * LINE), None);
}

#[test]
fn a_piece_is_used_again_only_after_its_ticket_and_says_it_is_stale() {
    let mut heaps: Heaps<u32> = Heaps::new();
    assert!(heaps.take(LINE, DONE).is_none(), "no heap yet");
    heaps.add(1, 0);
    // The whole heap, in two pieces: fresh bytes.
    let a = heaps.take(LINE, 0).unwrap();
    let b = heaps.take(HEAP - LINE, 0).unwrap();
    assert_eq!((a.offset, a.stale, b.offset, b.stale), (0, false, LINE, false));
    assert!(heaps.take(LINE, 0).is_none(), "full");
    // The first buffer goes while submission 10 is the newest.
    heaps.gone(a.block, a.offset, LINE, 10, 100);
    assert!(heaps.take(LINE, 0).is_none(), "the card is not done: not handed out");
    assert!(heaps.take(LINE, 9).is_none(), "one short");
    assert_eq!(heaps.totals(), Totals { heaps: 1, capacity: HEAP, buffers: 1, live: HEAP - LINE, free: 0, waiting: LINE, reused: 0, released: 0 });
    let again = heaps.take(LINE, 10).unwrap();
    assert_eq!((again.offset, again.stale, again.heap), (0, true, 1));
    assert_eq!(heaps.totals().reused, 1);
    // A piece over used and new bytes is stale too.
    let mut heaps: Heaps<u32> = Heaps::new();
    heaps.add(1, 0);
    let a = heaps.take(LINE, DONE).unwrap();
    heaps.gone(a.block, a.offset, LINE, 1, 0);
    let wide = heaps.take(4 * LINE, 1).unwrap();
    assert_eq!((wide.offset, wide.stale), (0, true));
    let beyond = heaps.take(LINE, DONE).unwrap();
    assert_eq!((beyond.offset, beyond.stale), (4 * LINE, false), "above all that was ever handed out: zeros");
}

#[test]
fn pieces_that_overtook_wait_behind_the_one_before() {
    let mut heaps: Heaps<u32> = Heaps::new();
    heaps.add(1, 0);
    let a = heaps.take(LINE, DONE).unwrap();
    let b = heaps.take(LINE, DONE).unwrap();
    heaps.gone(a.block, a.offset, LINE, 20, 0);
    heaps.gone(b.block, b.offset, LINE, 19, 0);
    heaps.settle(19);
    assert_eq!(heaps.totals().waiting, 2 * LINE, "later, never sooner");
    heaps.settle(20);
    assert_eq!(heaps.totals().waiting, 0);
    assert_eq!(heaps.blocks[0].as_ref().unwrap().free, Free::all());
}

#[test]
fn a_piece_nothing_was_made_on_is_free_at_once() {
    let mut heaps: Heaps<u32> = Heaps::new();
    heaps.add(1, 0);
    let a = heaps.take(3 * LINE, DONE).unwrap();
    heaps.unused(&a, 3 * LINE, 700);
    assert_eq!(heaps.blocks[0].as_ref().unwrap().free, Free::all());
    assert_eq!(heaps.totals().buffers, 0);
    // It rests from now, not from when it was made.
    heaps.newest = None;
    assert!(heaps.trim(700 + REST_MS - 1, DONE).is_empty());
    assert_eq!(heaps.trim(700 + REST_MS, DONE), [1]);
}

#[test]
fn short_of_memory_every_idle_heap_goes_the_spare_too() {
    let mut heaps: Heaps<u32> = Heaps::new();
    heaps.add(1, 0);
    let a = heaps.take(HEAP, DONE).unwrap();
    heaps.add(2, 0);
    let _b = heaps.take(HEAP, DONE).unwrap();
    heaps.add(3, 0);
    heaps.gone(a.block, a.offset, HEAP, 5, 0);
    // Heap 1 still waits for the card, 2 is alive, 3 (the spare) is idle.
    assert_eq!(heaps.trim_idle(4), [3]);
    assert_eq!(heaps.newest, None);
    assert_eq!(heaps.trim_idle(5), [1]);
    assert_eq!((heaps.totals().heaps, heaps.totals().released), (1, 2));
}

#[test]
fn empty_heaps_go_but_the_newest_and_never_with_a_piece_waiting() {
    let mut heaps: Heaps<u32> = Heaps::new();
    heaps.add(1, 0);
    let a = heaps.take(HEAP, DONE).unwrap();
    heaps.add(2, 0);
    let b = heaps.take(HEAP, DONE).unwrap();
    heaps.add(3, 0);
    let c = heaps.take(LINE, DONE).unwrap();
    assert!(heaps.trim(1_000_000, DONE).is_empty(), "all alive");
    heaps.gone(a.block, a.offset, HEAP, 5, 1000);
    // Waiting for the card: the memory may still be read.
    assert!(heaps.trim(1000 + REST_MS, 4).is_empty());
    assert!(heaps.trim(1000 + REST_MS - 1, 5).is_empty(), "not rested");
    assert_eq!(heaps.trim(1000 + REST_MS, 5), [1]);
    assert_eq!(heaps.totals().released, 1);
    // The newest stays however empty.
    heaps.gone(c.block, c.offset, LINE, 6, 2000);
    assert!(heaps.trim(1_000_000, 6).is_empty());
    // An older one empties: it goes; the slot is used by the next heap.
    heaps.gone(b.block, b.offset, HEAP, 7, 3000);
    assert_eq!(heaps.trim(1_000_000, 7), [2]);
    heaps.add(4, 0);
    assert_eq!(heaps.newest, Some(0));
    // Now 3 is not the newest and is empty: it goes too, 4 stays.
    assert_eq!(heaps.trim(1_000_000, 7), [3]);
    assert_eq!(heaps.totals(), Totals { heaps: 1, capacity: HEAP, buffers: 0, live: 0, free: HEAP, waiting: 0, reused: 0, released: 3 });
}

#[test]
fn a_heap_with_a_buffer_is_filled_before_an_empty_one() {
    let mut heaps: Heaps<u32> = Heaps::new();
    heaps.add(1, 0);
    let a = heaps.take(HEAP - 4 * LINE, DONE).unwrap();
    heaps.add(2, 0);
    // Heap 2 is empty: heap 1's room is used first, though it is the smaller
    // span either way.
    let b = heaps.take(2 * LINE, DONE).unwrap();
    assert_eq!(b.heap, 1);
    // No room in 1: the empty one.
    let c = heaps.take(8 * LINE, DONE).unwrap();
    assert_eq!(c.heap, 2);
    // The empty heap has the exact fit, a heap in use a bigger span: still the
    // one in use.
    let mut heaps: Heaps<u32> = Heaps::new();
    heaps.add(1, 0);
    heaps.take(LINE, DONE).unwrap();
    heaps.add(2, 0);
    heaps.blocks[1].as_mut().unwrap().free = Free(vec![(0, LINE)]);
    assert_eq!(heaps.take(LINE, DONE).unwrap().heap, 1);
    let _ = a;
}

/// Free, live and waiting bytes make each heap; no two live pieces share a
/// byte.
fn whole(heaps: &Heaps<u32>, live: &[(Piece<u32>, u64)]) {
    for (i, block) in heaps.blocks.iter().enumerate() {
        let Some(block) = block else { continue };
        assert_eq!(block.free.bytes() + block.alive_bytes + block.waiting_bytes, HEAP, "heap {i}");
        let mut spans: Vec<(u64, u64)> = block.free.0.clone();
        spans.extend(live.iter().filter(|(p, _)| p.block == i).map(|(p, size)| (p.offset, *size)));
        spans.extend(heaps.waiting.iter().filter(|w| w.block == i).map(|w| (w.offset, w.size)));
        spans.sort_unstable();
        let mut end = 0;
        for (offset, size) in spans {
            assert_eq!(offset % LINE, 0);
            assert!(offset >= end, "heap {i}: {offset:#x} overlaps what ends at {end:#x}");
            end = offset + size;
        }
        assert_eq!(end, HEAP);
        assert!(block.free.0.windows(2).all(|w| w[0].0 + w[0].1 < w[1].0), "free spans that touch are one");
    }
}

/// 10,000 rounds of buffers coming and going around a steady total, the card
/// some submissions behind: the heaps stay at what the live bytes ask (no
/// creep), and go back to the one spare when everything goes.
#[test]
fn churn_of_ten_thousand_rounds_does_not_creep() {
    let mut heaps: Heaps<u32> = Heaps::new();
    let mut live: Vec<(Piece<u32>, u64)> = Vec::new();
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut random = move |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    // Sizes as title buffers come: mostly one line, some big.
    let mut size = |random: &mut dyn FnMut(u64) -> u64| match random(100) {
        0..70 => LINE,
        70..90 => (2 + random(6)) * LINE,
        90..98 => (8 + random(24)) * LINE,
        _ => (32 + random(33)) * LINE,
    };
    let (mut made, mut now, mut live_bytes) = (0u32, 0u64, 0u64);
    const LAG: u64 = 16;
    const TARGET: u64 = 320 * MB;
    let mut most = 0;
    let mut most_late = 0;
    for round in 0..10_000u64 {
        now += 16;
        let landed = round.saturating_sub(LAG);
        // Up to the target, then in and out around it.
        for _ in 0..8 {
            let go = live_bytes > TARGET || (round > 600 && !live.is_empty() && random(2) == 0);
            if go {
                let at = random(live.len() as u64) as usize;
                let (piece, bytes) = live.swap_remove(at);
                heaps.gone(piece.block, piece.offset, bytes, round, now);
                live_bytes -= bytes;
            } else {
                let bytes = size(&mut random);
                let piece = match heaps.take(bytes, landed) {
                    Some(piece) => piece,
                    None => {
                        made += 1;
                        heaps.add(made, now);
                        heaps.take(bytes, landed).expect("a new heap has room")
                    }
                };
                live_bytes += bytes;
                live.push((piece, bytes));
            }
        }
        drop(heaps.trim(now, landed));
        let held = heaps.totals().heaps;
        most = most.max(held);
        if round >= 5_000 {
            most_late = most_late.max(held);
        }
        if round % 997 == 0 {
            whole(&heaps, &live);
        }
    }
    whole(&heaps, &live);
    let t = heaps.totals();
    let floor = (live_bytes + t.waiting).div_ceil(HEAP);
    println!(
        "churn: {made} heaps ever made, most {most} at once (second half {most_late}), end {} for {} MB live ({floor} at the least), {} pieces used again, {} let go",
        t.heaps,
        live_bytes / MB,
        t.reused,
        t.released
    );
    assert!(t.reused > 10_000, "pieces are used again: {}", t.reused);
    // No creep: the second half never held more than the first did at most,
    // and what is held stays near the least that could hold the buffers.
    assert!(most_late <= most, "{most_late} > {most}");
    assert!(t.heaps <= floor + floor / 4 + 2, "{} heaps for {floor} at the least", t.heaps);
    assert!(u64::from(made) < t.heaps + t.released + 1);
    assert!(made < 60, "{made} heaps made in all");
    // Everything goes: only the spare is left.
    for (piece, bytes) in live.drain(..) {
        heaps.gone(piece.block, piece.offset, bytes, 20_000, now);
    }
    drop(heaps.trim(now + REST_MS, 20_000));
    let t = heaps.totals();
    assert_eq!((t.heaps, t.buffers, t.live, t.waiting, t.free), (1, 0, 0, 0, HEAP));
}

fn buffer_desc(width: u64) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: width,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    }
}

static LANDED: AtomicU64 = AtomicU64::new(0);
static TICKET: AtomicU64 = AtomicU64::new(0);

fn landed() -> u64 {
    LANDED.load(Ordering::SeqCst)
}

fn ticket() -> u64 {
    TICKET.load(Ordering::SeqCst)
}

fn map(buffer: &ID3D12Resource) -> *mut u8 {
    let mut data = std::ptr::null_mut();
    // SAFETY: a CPU-visible buffer, mapped while it lives.
    unsafe { buffer.Map(0, None, Some(&mut data)).expect("mapped") };
    data.cast()
}

/// Real placed buffers of the real device: the last release of a buffer (not
/// an earlier one) puts its piece in line, the piece is handed out again only
/// once the ticket has landed, it then lies where the old one did, 64 KiB
/// apart from its neighbours, and still holds the old bytes (so the callers
/// must make stale pieces good).
#[test]
fn a_buffers_last_release_frees_its_piece_once_the_card_is_done() {
    static HEAPS: Mutex<Heaps<ID3D12Heap>> = Mutex::new(Heaps::new());
    let Some(host) = crate::host::host() else { return };
    let desc = buffer_desc(100_000);
    let make = || {
        // SAFETY: a buffer's description.
        unsafe { place(&host.device, &HEAPS, Kind::Title, &desc, landed, ticket) }.expect("placed")
    };
    let totals = || HEAPS.lock().unwrap_or_else(|e| e.into_inner()).totals();
    // SAFETY: live buffers.
    let address = |b: &ID3D12Resource| unsafe { b.GetGPUVirtualAddress() };
    let (a, b) = (make(), make());
    assert!(!a.stale && !b.stale, "new heap, zeros");
    assert_eq!(address(&b.resource) - address(&a.resource), 2 * LINE);
    assert_eq!(address(&a.resource) % LINE, 0);
    let p = map(&a.resource);
    // SAFETY: 100,000 mapped bytes, zeros as a new heap's.
    unsafe {
        assert!(std::slice::from_raw_parts(p, 100_000).iter().all(|&x| x == 0));
        std::ptr::write_bytes(p, 0xa5, 100_000);
    }
    let at = address(&a.resource);
    // Another holder: still alive after the first release.
    let holder = a.resource.clone();
    TICKET.store(7, Ordering::SeqCst);
    drop(a);
    assert_eq!((totals().buffers, totals().waiting), (2, 0));
    drop(holder);
    assert_eq!((totals().buffers, totals().waiting), (1, 2 * LINE));
    // The card has not got there: a new buffer gets other bytes.
    LANDED.store(6, Ordering::SeqCst);
    let c = make();
    assert_ne!(address(&c.resource), at);
    assert!(!c.stale);
    // It has: the same piece again, stale, with what was written in it.
    LANDED.store(7, Ordering::SeqCst);
    let d = make();
    assert_eq!(address(&d.resource), at);
    assert!(d.stale);
    let q = map(&d.resource);
    // SAFETY: as above.
    unsafe { assert!(std::slice::from_raw_parts(q, 100_000).iter().all(|&x| x == 0xa5), "the old bytes are there") };
    assert_eq!(totals().reused, 1);
    // All go: the pieces join into the whole heap again.
    TICKET.store(8, Ordering::SeqCst);
    drop((b, c, d));
    let mut heaps = HEAPS.lock().unwrap_or_else(|e| e.into_inner());
    heaps.settle(8);
    assert_eq!(heaps.blocks[0].as_ref().unwrap().free, Free::all());
    assert_eq!((heaps.totals().heaps, heaps.totals().buffers), (1, 0));
    drop(heaps);
    // SAFETY: a plain query.
    assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
}

/// Real heaps of both kinds come and go with their buffers: many rounds of a
/// real device's placed buffers leave one spare heap and a living device.
#[test]
fn real_heaps_are_let_go_when_their_buffers_do() {
    static HEAPS: Mutex<Heaps<ID3D12Heap>> = Mutex::new(Heaps::new());
    let Some(host) = crate::host::host() else { return };
    let desc = buffer_desc(3 * MB);
    for kind in [Kind::Card, Kind::Title] {
        let buffers: Vec<Placed> = (0..24)
            // SAFETY: a buffer's description.
            .map(|_| unsafe { place(&host.device, &HEAPS, kind, &desc, || u64::MAX, || 0) }.expect("placed"))
            .collect();
        let held = HEAPS.lock().unwrap_or_else(|e| e.into_inner()).totals();
        // Ten 3 MB pieces to a 32 MB heap.
        assert_eq!((held.heaps, held.buffers), (3, 24), "{kind:?}");
        drop(buffers);
        let mut heaps = HEAPS.lock().unwrap_or_else(|e| e.into_inner());
        let gone = heaps.trim(crate::host::now_ms() + REST_MS, u64::MAX);
        assert_eq!((gone.len(), heaps.totals().heaps, heaps.totals().buffers), (2, 1, 0), "{kind:?}");
        // The spare goes too before the other kind: these heaps are not mixed.
        heaps.newest = None;
        let spare = heaps.trim(crate::host::now_ms() + REST_MS, u64::MAX);
        assert_eq!((spare.len(), heaps.totals().heaps), (1, 0));
        drop(heaps);
        drop((gone, spare));
    }
    // SAFETY: a plain query.
    assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
}
