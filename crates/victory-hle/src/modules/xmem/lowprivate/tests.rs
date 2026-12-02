//! `VICTORY_LOW_PRIVATE_WATCH`: the write watch sees every CPU write in a
//! private run; the pages keep their bytes through mapping, unmapping and
//! DirectStorage; every way of showing a private page at a second address
//! falls back to views first. Run alone (`--exact`, one thread) for the
//! title-thread test: it relies on the fault handler and the change counter.

use super::super::{
    PAGES_64K, XMemAllocatePhysicalPages, XMemFreePhysicalPages, XMemMapPhysicalPages, XMemMapPhysicalPagesScatter,
    XMemVirtualAlloc, map_alias, page_window, shown_at, title_virtual_free, write_physical,
};
use super::*;
use windows_sys::Win32::System::Memory::{MEM_MAPPED, MEM_PRIVATE, VirtualQuery};

/// This thread's switch, put back when dropped.
struct Switch;

impl Switch {
    fn set(on: bool) -> Switch {
        HERE.set(Some(on));
        Switch
    }
}

impl Drop for Switch {
    fn drop(&mut self) {
        HERE.set(None);
    }
}

/// A 32-bit graphics reservation of 64 KiB pages, as the title makes its
/// 185 MB one (host kind 0x42000, flags 0x7).
fn reserve_low(mb: usize) -> usize {
    let at = XMemVirtualAlloc(std::ptr::null_mut(), mb * MIB, MEM_RESERVE | PAGES_64K, GRAPHICS | ADDRESS_32BIT, PAGE_READWRITE) as usize;
    assert!(at != 0 && at < 1 << 32, "a 32-bit reservation");
    at
}

/// A reservation of 64 KiB pages elsewhere.
fn reserve_high(pages: usize) -> usize {
    let at = XMemVirtualAlloc(std::ptr::null_mut(), pages * PAGE, MEM_RESERVE | PAGES_64K, 0, PAGE_READWRITE) as usize;
    assert!(at != 0);
    at
}

fn allocate(n: usize) -> Vec<usize> {
    let (mut pages, mut given) = (vec![0; n], n);
    assert_eq!(XMemAllocatePhysicalPages(0, &mut given, pages.as_mut_ptr()), 1);
    pages
}

fn map(at: usize, pages: &[usize]) {
    assert_eq!(XMemMapPhysicalPages(at as *mut c_void, pages.len(), pages.as_ptr()) as usize, at);
}

fn unmap(at: usize, n: usize) {
    assert_eq!(XMemMapPhysicalPages(at as *mut c_void, n, std::ptr::null()) as usize, at);
}

/// The host's kind of memory at `at` (`MEM_PRIVATE`, `MEM_MAPPED`) and its
/// state.
fn kind(at: usize) -> (u32, u32) {
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    assert_ne!(unsafe { VirtualQuery(at as *const c_void, &mut info, size_of_val(&info)) }, 0);
    (info.Type, info.State)
}

/// The 4 KiB pages of `[at, at + len)` the kernel says were written since
/// it was last asked (and, from then on, none).
fn written(at: usize, len: usize) -> Vec<usize> {
    use windows_sys::Win32::System::Memory::GetWriteWatch;
    let mut found = vec![std::ptr::null_mut::<c_void>(); len / 4096];
    let (mut count, mut granularity) = (found.len(), 0u32);
    // SAFETY: room for `count` addresses.
    let failed = unsafe { GetWriteWatch(1, at as *const c_void, len, found.as_mut_ptr(), &mut count, &mut granularity) } != 0;
    assert!(!failed, "a private run is write-watched");
    found[..count].iter().map(|&a| a as usize).collect()
}

fn read(at: usize) -> u8 {
    // SAFETY: the tests read mapped title memory.
    unsafe { (at as *const u8).read_volatile() }
}

fn write(at: usize, v: u8) {
    // SAFETY: the tests write mapped title memory.
    unsafe { (at as *mut u8).write_volatile(v) }
}

/// Off (unset or 0): the reservation is not noted, its pages are views as
/// before.
#[test]
fn off_keeps_the_old_views() {
    let _off = Switch::set(false);
    let base = reserve_low(16);
    assert!(!inside(base, PAGE));
    let pages = allocate(2);
    map(base, &pages);
    assert_eq!(kind(base).0, MEM_MAPPED);
    unmap(base, 2);
    assert_eq!(XMemFreePhysicalPages(2, pages.as_ptr()), 1);
}

/// Randomized: in two private runs, every 4 KiB page the CPU writes is
/// reported by the kernel, and nothing else, round after round.
#[test]
fn every_cpu_write_in_a_private_run_is_reported() {
    let _on = Switch::set(true);
    let base = reserve_low(16);
    assert!(inside(base, 16 * MIB));
    let (a, b) = (allocate(40), allocate(24));
    map(base, &a);
    let second = base + 48 * PAGE;
    map(second, &b);
    for at in [base, second, base + 39 * PAGE, second + 23 * PAGE] {
        assert_eq!(kind(at), (MEM_PRIVATE, MEM_COMMIT), "{at:#x}");
    }
    let runs = [(base, 40 * PAGE), (second, 24 * PAGE)];
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for &(at, len) in &runs {
        written(at, len);
    }
    for round in 0..300 {
        let mut want: Vec<Vec<usize>> = vec![Vec::new(); 2];
        for _ in 0..(next() % 24) {
            let r = (next() % 2) as usize;
            let (at, len) = runs[r];
            let byte = at + (next() as usize % len);
            let v = next() as u8;
            write(byte, v);
            assert_eq!(read(byte), v);
            want[r].push(byte & !4095);
        }
        for (r, &(at, len)) in runs.iter().enumerate() {
            let mut want = std::mem::take(&mut want[r]);
            want.sort_unstable();
            want.dedup();
            assert_eq!(written(at, len), want, "round {round}, run {r}");
        }
    }
    unmap(base, 40);
    unmap(second, 24);
    assert_eq!(XMemFreePhysicalPages(40, a.as_ptr()), 1);
    assert_eq!(XMemFreePhysicalPages(24, b.as_ptr()), 1);
}

/// The bytes are the pages': what DirectStorage put in before the mapping
/// is there, its writes after land at the address, and an unmapping and a
/// mapping elsewhere keep them, as the console's pages do.
#[test]
fn bytes_go_in_and_out_with_the_pages() {
    let _on = Switch::set(true);
    let base = reserve_low(16);
    let pages = allocate(4);
    let before: Vec<u8> = (0..2 * PAGE).map(|i| (i % 253) as u8 + 1).collect();
    assert!(write_physical(&pages, PAGE, &before));
    map(base, &pages);
    assert_eq!(kind(base).0, MEM_PRIVATE);
    assert_eq!(read(base), 0, "a page never written is zero");
    for i in [0, 1, PAGE - 1, PAGE, 2 * PAGE - 1] {
        assert_eq!(read(base + PAGE + i), before[i]);
    }
    written(base, 4 * PAGE);
    // The title's own byte, then DirectStorage's at the address.
    write(base + 3 * PAGE + 5, 0x77);
    assert!(page_window(&pages, 0, PAGE).is_none(), "private pages are written through write_physical");
    assert!(write_physical(&pages, 3 * PAGE + 100, &[1, 2, 3]));
    assert_eq!((read(base + 3 * PAGE + 100), read(base + 3 * PAGE + 102)), (1, 3));
    assert_eq!(written(base, 4 * PAGE), vec![base + 3 * PAGE], "DirectStorage's write is seen too");
    assert_eq!(shown_at(&pages, 3 * PAGE, 8), vec![(base + 3 * PAGE, 8)]);
    // The same mapping again changes nothing.
    map(base, &pages);
    assert_eq!((kind(base).0, read(base + 3 * PAGE + 5)), (MEM_PRIVATE, 0x77));
    // Unmapped, then mapped elsewhere in the reservation.
    unmap(base, 4);
    assert_eq!(kind(base).1, MEM_RESERVE);
    let other = base + 32 * PAGE;
    map(other, &pages);
    assert_eq!(kind(other).0, MEM_PRIVATE);
    assert_eq!(read(other + 3 * PAGE + 5), 0x77);
    assert_eq!(read(other + 3 * PAGE + 101), 2);
    assert_eq!(read(other + PAGE + 7), before[7]);
    // Freeing what shows them is refused, as on a view.
    assert_eq!(title_virtual_free(other as *mut c_void, 0, MEM_RELEASE), 0);
    assert_eq!(kind(other).0, MEM_PRIVATE);
    unmap(other, 4);
    assert_eq!(XMemFreePhysicalPages(4, pages.as_ptr()), 1);
}

/// A page of a private run mapped at another address: the run goes back to
/// views first, and the two addresses are one memory.
#[test]
fn an_alias_of_a_private_page_falls_back_to_views() {
    let _on = Switch::set(true);
    let base = reserve_low(16);
    let pages = allocate(3);
    map(base, &pages);
    assert_eq!(kind(base).0, MEM_PRIVATE);
    write(base + PAGE + 9, 0x42);
    let back = stats()[BACK];
    let high = reserve_high(2);
    map(high, &pages[1..2]);
    assert!(stats()[BACK] > back);
    assert_eq!(kind(base).0, MEM_MAPPED, "the run is views again");
    assert_eq!(read(high + 9), 0x42);
    write(high + 10, 0x43);
    assert_eq!(read(base + PAGE + 10), 0x43);
    write(base + PAGE + 11, 0x44);
    assert_eq!(read(high + 11), 0x44);
    // The other pages of the run kept their place.
    write(base + 2 * PAGE, 0x45);
    assert_eq!(read(base + 2 * PAGE), 0x45);
    unmap(high, 1);
    unmap(base, 3);
    assert_eq!(XMemFreePhysicalPages(3, pages.as_ptr()), 1);
}

/// Pages shown elsewhere already (or twice in one call): mapped into the
/// reservation as views, one memory at both addresses.
#[test]
fn pages_shown_elsewhere_stay_views() {
    let _on = Switch::set(true);
    let base = reserve_low(16);
    let pages = allocate(2);
    let high = reserve_high(2);
    map(high, &pages);
    map(base, &pages);
    assert_eq!(kind(base).0, MEM_MAPPED);
    write(high + PAGE + 3, 9);
    assert_eq!(read(base + PAGE + 3), 9);
    let twice = [pages[0], pages[0]];
    let other = base + 8 * PAGE;
    unmap(high, 2);
    map(other, &twice);
    assert_eq!(kind(other).0, MEM_MAPPED);
    unmap(other, 2);
    unmap(base, 2);
    assert_eq!(XMemFreePhysicalPages(2, pages.as_ptr()), 1);
}

/// A page-mapping copy (`CopyPageMappings`) from a private run, and a
/// scatter over one: back to views first, the bytes where they were.
#[test]
fn page_mapping_copies_and_scatters_fall_back_too() {
    let _on = Switch::set(true);
    let base = reserve_low(16);
    let pages = allocate(3);
    map(base, &pages);
    write(base + 2 * PAGE + 1, 0x51);
    let high = reserve_high(1);
    assert!(map_alias(high as u64, (base + 2 * PAGE) as u64, PAGE as u64));
    assert_eq!(kind(base).0, MEM_MAPPED);
    assert_eq!(read(high + 1), 0x51);
    assert!(map_alias(high as u64, 0, PAGE as u64));
    // Private again after an unmapping, then a scatter over its middle.
    unmap(base, 3);
    map(base, &pages);
    assert_eq!(kind(base).0, MEM_PRIVATE);
    assert_eq!(read(base + 2 * PAGE + 1), 0x51);
    let fresh = allocate(1);
    let addresses = [(base + PAGE) as *mut c_void];
    assert_eq!(XMemMapPhysicalPagesScatter(addresses.as_ptr(), 1, fresh.as_ptr()), 1);
    assert_eq!(kind(base).0, MEM_MAPPED);
    assert_eq!(read(base + 2 * PAGE + 1), 0x51);
    unmap(base, 3);
    assert_eq!(XMemFreePhysicalPages(3, pages.as_ptr()), 1);
    assert_eq!(XMemFreePhysicalPages(1, fresh.as_ptr()), 1);
}

/// A title thread that reads and writes one page of a private run while
/// other pages of it are unmapped and mapped again (the run goes back to
/// views on the first) never faults and loses no write.
#[test]
fn a_title_thread_goes_on_using_the_rest_of_a_private_run() {
    let _on = Switch::set(true);
    let base = reserve_low(16);
    let pages = allocate(4);
    for round in 0..30 {
        let at = base + round * 4 * PAGE;
        map(at, &pages);
        assert_eq!(kind(at).0, MEM_PRIVATE);
        let stop = AtomicBool::new(false);
        // SAFETY: mapped read-write.
        unsafe { (at as *mut u64).write_volatile(0) };
        std::thread::scope(|s| {
            let title = s.spawn(|| {
                let mut n = 0u64;
                // SAFETY (the block): the first page is the title's all the
                // time; a fault would end the process.
                unsafe {
                    while !stop.load(Ordering::Relaxed) {
                        assert_eq!((at as *const u64).read_volatile(), n, "a lost write");
                        n += 1;
                        (at as *mut u64).write_volatile(n);
                    }
                }
                n
            });
            // SAFETY: as above.
            while !title.is_finished() && unsafe { (at as *const u64).read_volatile() } < 100 {}
            for page in [3, 2, 1] {
                unmap(at + page * PAGE, 1);
                map(at + page * PAGE, &pages[page..page + 1]);
            }
            stop.store(true, Ordering::Relaxed);
            assert!(title.join().expect("the title's thread never faulted") > 0);
        });
        unmap(at, 4);
    }
    assert_eq!(XMemFreePhysicalPages(4, pages.as_ptr()), 1);
}
