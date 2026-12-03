//! The upload ring's book hooks (`VICTORY_RING_BOOK`; off by default):
//! what the allocator's slow paths, the chunk pool and the per-pass writer
//! say they wrote, handed to `victory-gpu`'s `ringbook`.
//!
//! - The allocator's slow paths (`+0x4d9f450`, `+0x4e32460`): the state is
//!   `rcx` at the entry; after the return its bump pointer (`+0x90`) and
//!   bytes left (`+0x98`) are read and given to the book.
//! - The chunk pool's take (`+0x5c280`): the chunk node it returns has its
//!   base at `+0x10`; its usable length is the pool's chunk size
//!   (`+0x75df1cc`) less the 0x18-byte tail record.
//! - The pool's two give-backs (`+0x1f75eb0`, `+0x24749d0`): the chunk
//!   nodes `r8` chains through `+0x38`; each in the ring is marked reusable.
//! - The per-pass writer (`+0x325b4f0`): on entry and after, the three
//!   thread-local arrays' pointers and counters (`+0x8f0`/`+0x910`,
//!   `+0x8f8`/`+0x918`, `+0x900`/`+0x91c`) say what moved.
//!
//! The title's TLS is entry `tls::title_index` of `gs:[0x58]` (our loader
//! redirects the title's loads); the title's bytes themselves are not kept
//! here: `callhook::hook_entry_scan` reads each prologue at install and
//! refuses one it cannot copy whole and unchanged. Chunks outside the ring
//! (the pool is shared) are ignored.

use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};

use victory_loader::callhook::{self, Regs};
use victory_gpu::ringbook;

// The sites, as offsets in the title's image.
const SLOW_PATHS: [usize; 2] = [0x4d9f450, 0x4e32460];
const TAKE: usize = 0x5c280;
const GIVE_BACKS: [usize; 2] = [0x1f75eb0, 0x24749d0];
const WRITER: usize = 0x325b4f0;
// The ring's globals (start, length) and the pool's chunk size.
const RING_START: usize = 0x75df138;
const RING_LEN: usize = 0x75df1d0;
const CHUNK_SIZE: usize = 0x75df1cc;
/// The tail record the pool leaves at the end of each chunk.
const CHUNK_TAIL: u64 = 0x18;
// A chunk node's base, and the next node of a give-back's chain.
const NODE_BASE: usize = 0x10;
const NODE_NEXT: usize = 0x38;
/// The bump allocator's top and bytes left, in its state.
const STATE_TOP: usize = 0x90;
const STATE_LEFT: usize = 0x98;
// The writer's thread-local arrays: pointer, counter, element size.
const RECORDS_PTR: usize = 0x8f0;
const RECORDS_COUNT: usize = 0x910;
const RECORDS_SIZE: u64 = 24;
const WORDS_PTR: usize = 0x8f8;
const WORDS_INDEX: usize = 0x918;
const WORDS_SIZE: u64 = 4;
const TRANSFORMS_PTR: usize = 0x900;
const TRANSFORMS_COUNT: usize = 0x91c;
const TRANSFORMS_SIZE: u64 = 48;
/// The most a told array range may be, as a guard on a bad read.
const ARRAY_MAX: u64 = 1 << 24;

victory_core::launch_var!(
    "VICTORY_RING_BOOK",
    "",
    "The upload ring's book: check compares its spans with the write watch, live takes them for a refresh inside a booked chunk (unset: off)"
);

static BASE: AtomicUsize = AtomicUsize::new(0);
static SLOW_AFTER: AtomicUsize = AtomicUsize::new(0);
static TAKE_AFTER: AtomicUsize = AtomicUsize::new(0);
static WRITER_AFTER: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// The slow path's saved return address and state (`rcx`), per call.
    static SLOW: RefCell<(Vec<u64>, Vec<u64>)> = const { RefCell::new((Vec::new(), Vec::new())) };
    /// The take's saved return address, per call.
    static TAKE_RET: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    /// The writer's saved return address and the arrays' counters at entry.
    static WRITER_CALLS: RefCell<Vec<(u64, WriterEntry)>> = const { RefCell::new(Vec::new()) };
}

/// The writer's three arrays at one moment: pointer and count each.
#[derive(Clone, Copy, Default)]
struct WriterEntry {
    records: (u64, u64),
    words: (u64, u64),
    transforms: (u64, u64),
}

fn asked() -> Option<ringbook::Mode> {
    match std::env::var("VICTORY_RING_BOOK").ok().as_deref() {
        None | Some("") | Some("0") => None,
        Some("1") | Some("check") => Some(ringbook::Mode::Check),
        Some("live") => Some(ringbook::Mode::Live),
        Some(other) => {
            tracing::warn!(value = other, "VICTORY_RING_BOOK is not check or live: the ring book stays off");
            None
        }
    }
}

fn image() -> usize {
    BASE.load(Ordering::Acquire)
}

/// The title's thread block, through `gs:[0x58]` and the image's TLS index
/// (0: not known yet).
fn title_tls() -> usize {
    let index = victory_loader::tls::title_index();
    if index == usize::MAX {
        return 0;
    }
    let array: usize;
    // SAFETY: the thread's TLS array pointer, as title code reads it.
    unsafe { std::arch::asm!("mov {}, gs:[0x58]", out(reg) array) };
    if array == 0 {
        return 0;
    }
    // SAFETY: the array holds an entry per index.
    unsafe { ((array + index * 8) as *const usize).read_unaligned() }
}

fn read_u64(at: usize) -> u64 {
    // SAFETY: a field the title's own code reads; the callers only pass
    // pointers it handed out.
    unsafe { (at as *const u64).read_unaligned() }
}

fn read_u32(at: usize) -> u32 {
    // SAFETY: as `read_u64`.
    unsafe { (at as *const u32).read_unaligned() }
}

/// Reads fields used by the direct-token resolver in the known title build.
#[cfg(feature = "diagnostics")]
fn trace_taken_token(node: usize, chunk: u64) {
    if !ringbook::order_trace() {
        return;
    }
    let base = image();
    let pe = read_u32(base + 0x3c) as usize;
    if pe > 0x1000 || read_u32(base + pe) != 0x4550 || read_u32(base + pe + 8) != 0x6af7_83d4 {
        return;
    }
    let token = read_u64(node + 0x18);
    let selector = token >> 56;
    let required = token & ((1u64 << 56) - 1);
    // Direct resolver table at RVA 0x68929d0. Leave aggregate and
    // sentinel tokens encoded so they are not assigned a direct fence.
    let owner = if selector < 5 { read_u64(base + 0x68929d0 + 8 * selector as usize) as usize } else { 0 };
    let (fence, cached) = if owner != 0 { (read_u64(owner + 0x10), read_u64(owner + 0x18)) } else { (0, 0) };
    tracing::info!(target: "victory_gpu::ringbook", qpc = ringbook::order_ticks(), frame = ringbook::order_frame(),
        chunk, token, selector, required, fence, cached, "ring order: take condition");
}

/// The ring's `[start, start + length)`, from the title's globals (the
/// title sets them once at start).
fn ring_span() -> Option<(usize, usize)> {
    let base = image();
    if base == 0 {
        return None;
    }
    // SAFETY: the image's .data.
    let start = unsafe { ((base + RING_START) as *const u64).read_unaligned() } as usize;
    // SAFETY: as above; the length is a 32-bit value.
    let len = unsafe { ((base + RING_LEN) as *const u32).read_unaligned() } as usize;
    if start == 0 || len < 0x10000 {
        return None;
    }
    Some((start, start.saturating_add(len)))
}

/// The usable bytes of the chunk at `base`, if it is in the ring: the
/// pool's chunk size less its tail record.
fn chunk_len(base: u64) -> Option<u64> {
    let (start, end) = ring_span()?;
    let base = base as usize;
    if base < start || base >= end {
        return None;
    }
    // SAFETY: the image's .data.
    let size = unsafe { ((image() + CHUNK_SIZE) as *const u32).read_unaligned() } as u64;
    if size <= CHUNK_TAIL {
        return None;
    }
    let usable = size - CHUNK_TAIL;
    if base as u64 + usable > end as u64 {
        return None;
    }
    Some(usable)
}

// The hooks, unsafe extern "C" routines of the thunks.

unsafe extern "C" fn slow_before(regs: *mut Regs) {
    // SAFETY: the thunk's saved registers.
    let regs = unsafe { &mut *regs };
    let (ret, state) = (regs.ret, regs.rcx);
    SLOW.with(|s| {
        let mut s = s.borrow_mut();
        s.0.push(ret);
        s.1.push(state);
    });
    regs.ret = SLOW_AFTER.load(Ordering::Relaxed) as u64;
}

unsafe extern "C" fn slow_after(_rax: u64, slot: *mut u64) {
    let (ret, state) = SLOW.with(|s| {
        let mut s = s.borrow_mut();
        (s.0.pop(), s.1.pop())
    });
    if let Some(state) = state {
        if state != 0 {
            let top = read_u64(state as usize + STATE_TOP);
            let left = read_u32(state as usize + STATE_LEFT);
            ringbook::allocator_state(state, top, left);
        }
    }
    if let Some(ret) = ret {
        // SAFETY: the stub's slot.
        unsafe { *slot = ret };
    }
}

unsafe extern "C" fn take_before(regs: *mut Regs) {
    // SAFETY: the thunk's saved registers.
    let regs = unsafe { &mut *regs };
    let ret = regs.ret;
    TAKE_RET.with(|s| s.borrow_mut().push(ret));
    regs.ret = TAKE_AFTER.load(Ordering::Relaxed) as u64;
}

unsafe extern "C" fn take_after(rax: u64, slot: *mut u64) {
    if rax != 0 {
        let base = read_u64(rax as usize + NODE_BASE);
        if let Some(len) = chunk_len(base) {
            #[cfg(feature = "diagnostics")]
            trace_taken_token(rax as usize, base);
            ringbook::chunk_taken(base, len);
        }
    }
    if let Some(ret) = TAKE_RET.with(|s| s.borrow_mut().pop()) {
        // SAFETY: the stub's slot.
        unsafe { *slot = ret };
    }
}

unsafe extern "C" fn give_before(regs: *mut Regs) {
    // SAFETY: the thunk's saved registers.
    let regs = unsafe { &*regs };
    // `r8` chains the chunk nodes through +0x38; the other list is not
    // chunks. Bounded, in case a call hands something else.
    let mut node = regs.r8;
    for _ in 0..64 {
        if node == 0 {
            break;
        }
        let base = read_u64(node as usize + NODE_BASE);
        if chunk_len(base).is_some() {
            #[cfg(feature = "diagnostics")]
            if ringbook::order_trace() {
                tracing::info!(
                    target: "victory_gpu::ringbook",
                    qpc = ringbook::order_ticks(),
                    frame = ringbook::order_frame(),
                    chunk = base,
                    token_arg = regs.r9,
                    caller_rva = regs.ret.saturating_sub(image() as u64),
                    "ring order: give-back argument"
                );
            }
            ringbook::chunk_given_back(base);
        }
        node = read_u64(node as usize + NODE_NEXT);
    }
}

fn read_writer(tls: usize) -> WriterEntry {
    WriterEntry {
        records: (read_u64(tls + RECORDS_PTR), u64::from(read_u32(tls + RECORDS_COUNT))),
        words: (read_u64(tls + WORDS_PTR), u64::from(read_u32(tls + WORDS_INDEX))),
        transforms: (read_u64(tls + TRANSFORMS_PTR), u64::from(read_u32(tls + TRANSFORMS_COUNT))),
    }
}

/// The part of an array that moved since `old`: `(from, to)` in bytes.
fn growth(old: (u64, u64), new: (u64, u64), size: u64) -> Option<(u64, u64)> {
    let (old_ptr, old_count) = old;
    let (new_ptr, new_count) = new;
    if new_ptr == 0 {
        return None;
    }
    let (from, to) = if new_ptr == old_ptr && new_count >= old_count {
        (old_count.saturating_mul(size), new_count.saturating_mul(size))
    } else if new_ptr == old_ptr {
        // The array restarted: what it held was written again.
        (0, old_count.saturating_mul(size))
    } else {
        (0, new_count.saturating_mul(size))
    };
    if to <= from || to - from > ARRAY_MAX {
        return None;
    }
    Some((new_ptr + from, new_ptr + to))
}

unsafe extern "C" fn writer_before(regs: *mut Regs) {
    // SAFETY: the thunk's saved registers.
    let regs = unsafe { &mut *regs };
    let tls = title_tls();
    let entry = if tls == 0 { WriterEntry::default() } else { read_writer(tls) };
    let ret = regs.ret;
    WRITER_CALLS.with(|s| s.borrow_mut().push((ret, entry)));
    regs.ret = WRITER_AFTER.load(Ordering::Relaxed) as u64;
}

unsafe extern "C" fn writer_after(_rax: u64, slot: *mut u64) {
    let (ret, entry) = WRITER_CALLS.with(|s| s.borrow_mut().pop().unwrap_or((0, WriterEntry::default())));
    let tls = title_tls();
    if tls != 0 {
        let now = read_writer(tls);
        let mut ranges = [(ringbook::RECORDS, 0u64, 0u64); 3];
        let mut n = 0;
        for (tag, old, new, size) in [
            (ringbook::RECORDS, entry.records, now.records, RECORDS_SIZE),
            (ringbook::WORDS, entry.words, now.words, WORDS_SIZE),
            (ringbook::TRANSFORMS, entry.transforms, now.transforms, TRANSFORMS_SIZE),
        ] {
            if let Some((from, to)) = growth(old, new, size) {
                ranges[n] = (tag, from, to);
                n += 1;
            }
        }
        if n > 0 {
            ringbook::writer_left(&ranges[..n]);
        }
    }
    if ret != 0 {
        // SAFETY: the stub's slot.
        unsafe { *slot = ret };
    }
}

/// Installs the book's hooks if `VICTORY_RING_BOOK` asks for them.
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(base: usize) {
    let Some(mode) = asked() else {
        return;
    };
    BASE.store(base, Ordering::Release);
    ringbook::set_mode(mode);
    let mut installed = 0usize;
    // The allocator's slow paths.
    match callhook::after_stub(slow_after) {
        Ok(stub) => {
            SLOW_AFTER.store(stub, Ordering::Relaxed);
            for site in SLOW_PATHS {
                // SAFETY: the caller's promise; the scanner validates the
                // prologue it finds.
                match unsafe { callhook::hook_entry_scan(base + site, slow_before) } {
                    Ok(len) => {
                        installed += 1;
                        tracing::info!(site = format_args!("{site:#x}"), len, "ring book: allocator slow path hooked");
                    }
                    Err(e) => tracing::warn!(site = format_args!("{site:#x}"), error = %e, "ring book: allocator slow path skipped"),
                }
            }
        }
        Err(e) => tracing::warn!(error = %e, "ring book: no after-stub for the allocator slow path"),
    }
    // The chunk pool's take.
    match callhook::after_stub(take_after) {
        Ok(stub) => {
            TAKE_AFTER.store(stub, Ordering::Relaxed);
            // SAFETY: as above.
            match unsafe { callhook::hook_entry_scan(base + TAKE, take_before) } {
                Ok(len) => {
                    installed += 1;
                    tracing::info!(site = format_args!("{TAKE:#x}"), len, "ring book: chunk take hooked");
                }
                Err(e) => tracing::warn!(site = format_args!("{TAKE:#x}"), error = %e, "ring book: chunk take skipped"),
            }
        }
        Err(e) => tracing::warn!(error = %e, "ring book: no after-stub for the chunk take"),
    }
    // The pool's give-backs.
    for site in GIVE_BACKS {
        // SAFETY: as above.
        match unsafe { callhook::hook_entry_scan(base + site, give_before) } {
            Ok(len) => {
                installed += 1;
                tracing::info!(site = format_args!("{site:#x}"), len, "ring book: chunk give-back hooked");
            }
            Err(e) => tracing::warn!(site = format_args!("{site:#x}"), error = %e, "ring book: chunk give-back skipped"),
        }
    }
    // The per-pass writer.
    match callhook::after_stub(writer_after) {
        Ok(stub) => {
            WRITER_AFTER.store(stub, Ordering::Relaxed);
            // SAFETY: as above.
            match unsafe { callhook::hook_entry_scan(base + WRITER, writer_before) } {
                Ok(len) => {
                    installed += 1;
                    tracing::info!(site = format_args!("{WRITER:#x}"), len, "ring book: writer hooked");
                }
                Err(e) => tracing::warn!(site = format_args!("{WRITER:#x}"), error = %e, "ring book: writer skipped"),
            }
        }
        Err(e) => tracing::warn!(error = %e, "ring book: no after-stub for the writer"),
    }
    tracing::info!(
        ?mode,
        installed,
        "ring book installed (VICTORY_RING_BOOK): check compares with the watch, live takes booked spans"
    );
}
