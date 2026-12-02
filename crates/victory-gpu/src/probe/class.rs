//! The reader probe by memory class (`VICTORY_READER_PROBE_CLASS=wc,gpu_ro`;
//! test only, off by default): does the title's CPU read memory that
//! `attr_skip` leaves out of the copy-back (write-combined and GPU-read-only
//! allocations, `crate::allocclass`)? Nothing is fetched or changed: pages
//! are made inaccessible for a second at a time, as by the length probe
//! (`super`), and the first read of each by title code is counted.
//!
//! Which pages: whole 4 KiB pages of noted allocations of the wanted kinds
//! (`VICTORY_READER_PROBE_MIN`, hex bytes, default 10000: shorter
//! allocations are left), and only those that are
//! - committed and plain read-write now (so a page the write guard made
//!   read-only, one a lazy copy holds ahead, or anything else of a foreign
//!   protection is never touched);
//! - in no 64 KiB block the write guard protects (`crate::watch::guards_any`);
//! - not of a physical view (`VICTORY_READER_PROBE_VIEWS=1` takes those too:
//!   the guard works there, so a block it takes after we armed a page is
//!   refused as foreign and is copied whole until we give the page back).
//!
//! The handler restores read-write on exactly the pages it armed (a table of
//! page numbers), never on any other: a fault on a page that is not armed
//! goes on to the next handler.
//!
//! Kernel calls do not fault: the runtime's own calls into title memory
//! (`crate::lazy::land_range` is called before them) give the pages back
//! first ([`open_range`]). A title call the runtime passes straight to the
//! host (`WriteFile`, `send`) from armed memory would fail for that second:
//! look for failed file or network calls if the title misbehaves.
//!
//! Reads by whom: the code address of the fault (the caller of our copy
//! routines for those) and the chain of callers decide [`Origin`]. Only
//! reads by title code (no module: the title's image or code made at run
//! time) or by a system library the title called (a `memcpy` in ntdll) count
//! as the title's CPU reading ([`reads_total`]); our own readers (our image:
//! the copies' compares, `host::read`) do not, with a note if the title is
//! deeper in the stack ([`Origin::Runtime`]: an HLE call on its behalf, or
//! our code on the title's thread).
//!
//! A page is "never written" until a write fault by the title (or on its
//! behalf) is seen on it; a read of such a page is the one that matters
//! (it would see what the GPU wrote, not what the CPU did). Reads of pages
//! the title wrote itself are counted apart: they may read their own bytes.
//! Faults are seen once per page and second, so a write after a read in the
//! same second is seen only the second after.
//!
//! Log (target `victory_gpu::probe`, so `VICTORY_LOG=victory_gpu::probe=info`
//! with the rest as it is): one line the first time each caller reads, and
//! a summary every 10 s.

use super::{DEPTH, SLOTS};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering::Relaxed};

const PAGE: usize = 4096;
/// The 64 KiB block of the write guard.
const BLOCK: usize = 64 << 10;
/// Table entries (a power of two), and the most pages ever entered.
const TABLE: usize = 1 << 20;
const MOST_PAGES: usize = 1 << 19;
const WRITTEN: u8 = 1;
const ARMED: u8 = 2;

static PAGES: [AtomicUsize; TABLE] = [const { AtomicUsize::new(0) }; TABLE];
static FLAGS: [AtomicU8; TABLE] = [const { AtomicU8::new(0) }; TABLE];
static ENTERED: AtomicUsize = AtomicUsize::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Who touched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Origin {
    /// Code in no module: the title's.
    Title = 0,
    /// A system library's, with the title's code deeper in the stack.
    ViaSystem = 1,
    /// Ours, with the title's code deeper in the stack.
    Runtime = 2,
    /// Ours.
    Ours = 3,
    /// A system library's alone (a thread of the system's).
    Other = 4,
}
const ORIGINS: [&str; 5] = ["title", "via-system", "runtime", "ours", "other"];

impl Origin {
    /// Whether this counts as the title's CPU.
    #[cfg(test)]
    fn title(self) -> bool {
        matches!(self, Origin::Title | Origin::ViaSystem)
    }
    /// Whether the memory is the title's own to write through this.
    fn on_title_behalf(self) -> bool {
        !matches!(self, Origin::Ours | Origin::Other)
    }
}

/// Where a code address lies: in no module, in our image, or another's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Where {
    None,
    Own,
    Other,
}

/// Who touched, by the chain of callers from the faulting code on (`chain`
/// is zero after its last frame; `of` says where an address lies).
pub(super) fn origin(chain: &[usize], of: impl Fn(usize) -> Where) -> Origin {
    let Some(&first) = chain.first() else { return Origin::Other };
    let title_deeper = chain.iter().skip(1).take_while(|&&f| f != 0).any(|&f| of(f) == Where::None);
    match of(first) {
        Where::None => Origin::Title,
        Where::Own if title_deeper => Origin::Runtime,
        Where::Own => Origin::Ours,
        Where::Other if title_deeper => Origin::ViaSystem,
        Where::Other => Origin::Other,
    }
}

/// The kinds named in `VICTORY_READER_PROBE_CLASS` (comma separated: `wc`,
/// `gpu_ro`, `cached`, `cpu_heap`) as a mask of `1 << Kind as u8`.
pub(super) fn parse_mask(text: &str) -> u8 {
    use crate::allocclass::Kind;
    text.split(',')
        .map(|name| match name.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "wc" | "write_combine" | "write_combined" => 1 << Kind::WriteCombine as u8,
            "gpu_ro" | "gpu_read_only" => 1 << Kind::GpuReadOnly as u8,
            "cached" => 1 << Kind::Cached as u8,
            "cpu_heap" => 1 << Kind::CpuHeap as u8,
            _ => 0,
        })
        .fold(0, |a, b| a | b)
}

pub(super) fn mask() -> u8 {
    static MASK: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MASK.get_or_init(|| std::env::var("VICTORY_READER_PROBE_CLASS").map_or(0, |v| parse_mask(&v)))
}

fn hex(var: &str, default: usize) -> usize {
    std::env::var(var)
        .ok()
        .and_then(|v| usize::from_str_radix(v.trim().trim_start_matches("0x"), 16).ok())
        .unwrap_or(default)
}

// --- the table of pages ---------------------------------------------------

fn slot_of(page: usize) -> usize {
    (page.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) & (TABLE - 1)
}

/// The entry of `page` (its number, so address >> 12), entering it if
/// `enter`; None if there is no room or it is not there.
fn find(page: usize, enter: bool) -> Option<usize> {
    let key = page + 1;
    let mut i = slot_of(page);
    for _ in 0..TABLE {
        match PAGES[i].load(Relaxed) {
            0 if enter => {
                if ENTERED.load(Relaxed) >= MOST_PAGES {
                    return None;
                }
                match PAGES[i].compare_exchange(0, key, Relaxed, Relaxed) {
                    Ok(_) => {
                        ENTERED.fetch_add(1, Relaxed);
                        return Some(i);
                    }
                    Err(held) if held == key => return Some(i),
                    Err(_) => {}
                }
            }
            0 => return None,
            held if held == key => return Some(i),
            _ => {}
        }
        i = (i + 1) & (TABLE - 1);
    }
    None
}

/// In the fault handler: whether the page of `address` was armed by us; if
/// so it is no longer, and its entry is returned.
pub(super) fn take(address: usize) -> Option<usize> {
    if !ACTIVE.load(Relaxed) {
        return None;
    }
    let i = find(address / PAGE, false)?;
    (FLAGS[i].fetch_and(!ARMED, Relaxed) & ARMED != 0).then_some(i)
}

fn protect(at: usize, len: usize, to: u32) -> bool {
    let mut old = 0;
    // SAFETY: title memory; every fault on it is taken by the handler.
    unsafe { windows_sys::Win32::System::Memory::VirtualProtect(at as *const _, len, to, &mut old) != 0 }
}

/// Before the runtime's own kernel call touches title memory `[at, at +
/// len)`: the pages we armed there are given back.
pub(crate) fn open_range(at: usize, len: usize) {
    if len == 0 || !ACTIVE.load(Relaxed) {
        return;
    }
    let end = at.saturating_add(len);
    for page in at / PAGE..end.div_ceil(PAGE) {
        if let Some(i) = find(page, false)
            && FLAGS[i].fetch_and(!ARMED, Relaxed) & ARMED != 0
        {
            protect(page * PAGE, PAGE, windows_sys::Win32::System::Memory::PAGE_READWRITE);
        }
    }
}

// --- the counts -------------------------------------------------------------

/// Reads of never-written pages, by [`Origin`]; reads of pages the title
/// wrote; writes on the title's behalf.
static NEVER: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
static AFTER: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
static WRITES: AtomicU64 = AtomicU64::new(0);
/// Per code-address slot: the first fault's origin (+1), the allocation's
/// kind (+1) and length, the reads of never-written pages and of written ones.
static S_ORIGIN: [AtomicU8; SLOTS] = [const { AtomicU8::new(0) }; SLOTS];
static S_KIND: [AtomicU8; SLOTS] = [const { AtomicU8::new(0) }; SLOTS];
static S_SIZE: [AtomicUsize; SLOTS] = [const { AtomicUsize::new(0) }; SLOTS];
static S_NEVER: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static S_AFTER: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static TOLD: [AtomicBool; SLOTS] = [const { AtomicBool::new(false) }; SLOTS];

/// Total reads by the title's CPU of never-written pages of the classes.
pub(crate) fn reads_total() -> u64 {
    NEVER[Origin::Title as usize].load(Relaxed) + NEVER[Origin::ViaSystem as usize].load(Relaxed)
}

/// Reads by the title's CPU of pages it wrote itself.
pub(crate) fn reads_after_write_total() -> u64 {
    AFTER[Origin::Title as usize].load(Relaxed) + AFTER[Origin::ViaSystem as usize].load(Relaxed)
}

#[cfg(feature = "diagnostics")]
static LAST_TOTAL: AtomicU64 = AtomicU64::new(0);
static PER_FRAME: AtomicU64 = AtomicU64::new(0);

/// A traffic line over `frames` frames: reads since the last line, a frame.
#[cfg(feature = "diagnostics")]
pub(crate) fn roll(frames: f64) {
    if !ACTIVE.load(Relaxed) {
        return;
    }
    let total = reads_total();
    let before = LAST_TOTAL.swap(total, Relaxed);
    PER_FRAME.store((total.saturating_sub(before) as f64 / frames.max(1.0)).to_bits(), Relaxed);
}

/// The last line's reads a frame (`attr_skip_cpu_reads`).
pub(crate) fn reads_per_frame() -> f64 {
    f64::from_bits(PER_FRAME.load(Relaxed))
}

/// In the fault handler, for a page armed ([`take`]n at entry `entry`): the
/// fault by `origin` into the slot of its caller chain, a write or a read,
/// at `address`.
pub(super) fn note(slot: usize, entry: usize, address: usize, write: bool, origin: Origin) {
    if write {
        if origin.on_title_behalf() {
            FLAGS[entry].fetch_or(WRITTEN, Relaxed);
            WRITES.fetch_add(1, Relaxed);
        }
        return;
    }
    let never = FLAGS[entry].load(Relaxed) & WRITTEN == 0;
    if S_ORIGIN[slot].load(Relaxed) == 0 {
        S_ORIGIN[slot].store(origin as u8 + 1, Relaxed);
        // (No lock waited for in a handler: the class stays unknown if busy.)
        if let Some((start, end, attrs)) = crate::allocclass::range_try(address) {
            S_KIND[slot].store(attrs.kind() as u8 + 1, Relaxed);
            S_SIZE[slot].store(end - start, Relaxed);
        }
    }
    let (total, per_slot) = if never { (&NEVER, &S_NEVER) } else { (&AFTER, &S_AFTER) };
    total[origin as usize].fetch_add(1, Relaxed);
    per_slot[slot].fetch_add(1, Relaxed);
}

// --- the modules --------------------------------------------------------------

const MODULES: usize = 1024;
/// Base and end of each loaded module; the first `MODULE_N`.
static MOD: [[AtomicUsize; 2]; MODULES] = [const { [const { AtomicUsize::new(0) }, const { AtomicUsize::new(0) }] }; MODULES];
static MODULE_N: AtomicUsize = AtomicUsize::new(0);
static OWN: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

fn refresh_modules() {
    use windows_sys::Win32::System::ProcessStatus::{K32EnumProcessModules, K32GetModuleInformation, MODULEINFO};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut handles = vec![std::ptr::null_mut(); MODULES];
    let mut needed = 0u32;
    // SAFETY: a buffer of that many handles.
    unsafe {
        let process = GetCurrentProcess();
        let bytes = (MODULES * size_of::<*mut core::ffi::c_void>()) as u32;
        if K32EnumProcessModules(process, handles.as_mut_ptr(), bytes, &mut needed) == 0 {
            return;
        }
        let n = (needed as usize / size_of::<*mut core::ffi::c_void>()).min(MODULES);
        let own = refresh_modules as *const () as usize;
        for (i, &h) in handles[..n].iter().enumerate() {
            let mut info: MODULEINFO = std::mem::zeroed();
            if K32GetModuleInformation(process, h, &mut info, size_of::<MODULEINFO>() as u32) == 0 {
                continue;
            }
            let (base, end) = (info.lpBaseOfDll as usize, info.lpBaseOfDll as usize + info.SizeOfImage as usize);
            MOD[i][0].store(base, Relaxed);
            MOD[i][1].store(end, Relaxed);
            if (base..end).contains(&own) {
                OWN[0].store(base, Relaxed);
                OWN[1].store(end, Relaxed);
            }
        }
        MODULE_N.store(n, Relaxed);
    }
}

/// Where `code` lies, by the table of the last second (a module loaded
/// since counts as none: the library the title just loaded is its own).
pub(super) fn where_is(code: usize) -> Where {
    if (OWN[0].load(Relaxed)..OWN[1].load(Relaxed)).contains(&code) {
        return Where::Own;
    }
    let n = MODULE_N.load(Relaxed);
    if MOD[..n].iter().any(|m| (m[0].load(Relaxed)..m[1].load(Relaxed)).contains(&code)) { Where::Other } else { Where::None }
}

// --- the arming -----------------------------------------------------------------

/// Starts the thread that arms the pages (once, when the probe is asked for
/// by class).
pub(super) fn start() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        super::install();
        refresh_modules();
        ACTIVE.store(true, Relaxed);
        let min = hex("VICTORY_READER_PROBE_MIN", 0x10000);
        let views = std::env::var_os("VICTORY_READER_PROBE_VIEWS").is_some_and(|v| v == "1");
        tracing::info!(
            mask = mask(),
            min = format_args!("{min:#x}"),
            views,
            "reader probe by class: watching (kinds as a mask of write-combine 1, gpu-read-only 2, cached 4, cpu-heap 8)"
        );
        std::thread::spawn(move || {
            let mut rounds = 0u64;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(1000));
                rounds += 1;
                refresh_modules();
                if rounds.is_multiple_of(10) {
                    forget_stale();
                }
                let armed = arm_all(min, views);
                announce();
                if rounds.is_multiple_of(10) {
                    summary(rounds, armed);
                }
            }
        });
    });
}

/// Pages that are armed in our table but no longer inaccessible (freed and
/// made again, or opened by someone) are not armed.
fn forget_stale() {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, PAGE_NOACCESS, VirtualQuery};
    for i in 0..TABLE {
        if FLAGS[i].load(Relaxed) & ARMED == 0 {
            continue;
        }
        let page = PAGES[i].load(Relaxed).wrapping_sub(1);
        // SAFETY: asks about an address; reads nothing of it.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let got = unsafe { VirtualQuery((page * PAGE) as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
        if got == 0 || info.Protect != PAGE_NOACCESS {
            FLAGS[i].fetch_and(!ARMED, Relaxed);
        }
    }
}

/// Arms every page of the wanted runs that is plain read-write now and not
/// guarded; the pages armed.
fn arm_all(min: usize, views: bool) -> usize {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_READWRITE, VirtualQuery};
    let mut armed = 0;
    for (start, end, _) in crate::allocclass::runs_of(mask(), views, min) {
        let mut at = start;
        while at < end {
            // SAFETY: asks about an address; reads nothing of it.
            let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            if unsafe { VirtualQuery(at as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
                break;
            }
            let region_end = (info.BaseAddress as usize + info.RegionSize).min(end);
            if info.State == MEM_COMMIT && info.Protect == PAGE_READWRITE {
                armed += arm_unguarded(at, region_end);
            }
            at = region_end.max(at + PAGE);
        }
    }
    armed
}

/// Arms `[at, end)` but for the 64 KiB blocks the write guard holds.
fn arm_unguarded(at: usize, end: usize) -> usize {
    let (mut armed, mut from) = (0, None);
    let mut block = at & !(BLOCK - 1);
    while block < end {
        let (a, b) = (block.max(at), (block + BLOCK).min(end));
        let ok = !crate::watch::guards_any(block, 1);
        match (ok, from) {
            (true, None) => from = Some(a),
            (false, Some(f)) => {
                armed += arm(f, a);
                from = None;
            }
            _ => {}
        }
        if b == end
            && let Some(f) = from
        {
            armed += arm(f, b);
        }
        block += BLOCK;
    }
    armed
}

/// Arms `[from, to)`, whole pages: entered first, so that a fault that comes
/// at once is known; the pages armed.
fn arm(from: usize, to: usize) -> usize {
    let mut entries = Vec::with_capacity((to - from) / PAGE);
    for page in from / PAGE..to / PAGE {
        match find(page, true) {
            Some(i) => entries.push(i),
            None => break,
        }
    }
    if entries.is_empty() {
        return 0;
    }
    for &i in &entries {
        FLAGS[i].fetch_or(ARMED, Relaxed);
    }
    if protect(from, entries.len() * PAGE, windows_sys::Win32::System::Memory::PAGE_NOACCESS) {
        entries.len()
    } else {
        for &i in &entries {
            FLAGS[i].fetch_and(!ARMED, Relaxed);
        }
        0
    }
}

/// `code` as the log shows it: relative to the title's image, else a module
/// and offset.
fn relative(code: usize) -> String {
    if let Some((base, size)) = crate::host::modmenu::memory::image()
        && (base..base + size).contains(&code)
    {
        return format!("title+{:#x}", code - base);
    }
    super::module_of(code)
}

/// One line for each caller seen reading for the first time.
fn announce() {
    for slot in 0..SLOTS {
        let origin = S_ORIGIN[slot].load(Relaxed);
        let reads = S_NEVER[slot].load(Relaxed) + S_AFTER[slot].load(Relaxed);
        if origin == 0 || reads == 0 || TOLD[slot].swap(true, Relaxed) {
            continue;
        }
        let kind = match S_KIND[slot].load(Relaxed) {
            0 => "unknown",
            k => crate::allocclass::KIND_NAMES[k as usize - 1],
        };
        let chain: Vec<String> =
            super::CHAIN[slot].iter().map(|f| f.load(Relaxed)).take_while(|&f| f != 0).take(DEPTH.min(4)).map(relative).collect();
        tracing::info!(
            "reader probe: first read by {} ({}), class {kind}, allocation {:#x} bytes, {} reads of never-written pages, {} of written pages; chain {}",
            chain.first().map_or("?", |s| s.as_str()),
            ORIGINS[origin as usize - 1],
            S_SIZE[slot].load(Relaxed),
            S_NEVER[slot].load(Relaxed),
            S_AFTER[slot].load(Relaxed),
            chain.join(";"),
        );
    }
}

fn summary(rounds: u64, armed: usize) {
    let by = |c: &[AtomicU64; 5]| c.iter().zip(ORIGINS).map(|(n, name)| format!("{name} {}", n.load(Relaxed))).collect::<Vec<_>>().join(", ");
    tracing::info!(
        "reader probe by class: {rounds} s, {armed} pages armed this second ({} entered), title reads of never-written pages {} (attr_skip_cpu_reads_total), of written pages {}, title writes seen {}; never-written reads by [{}]; written-page reads by [{}]",
        ENTERED.load(Relaxed),
        reads_total(),
        reads_after_write_total(),
        WRITES.load(Relaxed),
        by(&NEVER),
        by(&AFTER),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Origins follow the first frame's module and the title deeper in.
    #[test]
    fn origin_follows_the_module_of_the_frames() {
        let of = |a: usize| match a {
            0x1000..0x2000 => Where::Own,
            0x2000..0x3000 => Where::Other,
            _ => Where::None,
        };
        assert_eq!(origin(&[0x9000, 0x1100], of), Origin::Title);
        assert_eq!(origin(&[0x2100, 0x9000, 0], of), Origin::ViaSystem);
        assert_eq!(origin(&[0x2100, 0x2200, 0], of), Origin::Other);
        assert_eq!(origin(&[0x1100, 0x2200, 0x9000], of), Origin::Runtime);
        assert_eq!(origin(&[0x1100, 0x1200, 0, 0x9000], of), Origin::Ours);
        assert!(Origin::Title.title() && Origin::ViaSystem.title() && !Origin::Runtime.title() && !Origin::Ours.title());
        assert!(Origin::Runtime.on_title_behalf() && !Origin::Ours.on_title_behalf());
    }

    #[test]
    fn classes_are_named() {
        use crate::allocclass::Kind;
        assert_eq!(parse_mask("wc,gpu_ro"), 1 << Kind::WriteCombine as u8 | 1 << Kind::GpuReadOnly as u8);
        assert_eq!(parse_mask("GPU-read-only"), 1 << Kind::GpuReadOnly as u8);
        assert_eq!(parse_mask("nonsense"), 0);
    }

    /// The table finds what it entered, armed pages are taken once, and an
    /// unknown page is not found; reads count by whether the title wrote.
    #[test]
    fn the_table_arms_and_takes_once() {
        ACTIVE.store(true, Relaxed);
        let page = 0x7ff1_2345_usize;
        assert!(take(page * PAGE).is_none());
        let i = find(page, true).unwrap();
        assert_eq!(find(page, true), Some(i));
        assert!(take(page * PAGE).is_none());
        FLAGS[i].fetch_or(ARMED, Relaxed);
        assert_eq!(take(page * PAGE + 17), Some(i));
        assert!(take(page * PAGE).is_none());
        let before = reads_total();
        note(3, i, page * PAGE, false, Origin::Title);
        assert_eq!(reads_total(), before + 1);
        note(3, i, page * PAGE, true, Origin::Title);
        let after = reads_after_write_total();
        note(3, i, page * PAGE, false, Origin::Title);
        assert_eq!((reads_total(), reads_after_write_total()), (before + 1, after + 1));
        note(3, i, page * PAGE, false, Origin::Ours);
        assert_eq!(reads_total(), before + 1);
    }
}
