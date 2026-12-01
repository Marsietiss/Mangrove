//! List calls that only write down their arguments (`VICTORY_THIN=1`); what
//! they mean is worked out by threads of ours, beside the title's.
//!
//! Why: the title makes 45,000 to 60,000 list calls a frame. Each was
//! translated inside the call, 3.5 us of it, 160 to 190 ms of processor time a
//! frame on the title's five recording threads; its own code between the calls
//! is a tenth of that. Nothing else of the title's frame could go on
//! meanwhile: recording took 55 of 65 ms, and behind it the card stood idle
//! for half the frame (timeline waits-3). On the console such a call writes a
//! few words into the list's memory and the card reads them when the list
//! runs. So it is here now: a call appends its arguments (and copies of what
//! they point at) to a stream of words; threads of ours run the stream, call
//! by call and in order, through the list methods there were before, on a list
//! of ours ([`Recording::back`]) that the title never sees. They begin while
//! the title still records (every [`CHUNK`] words are handed over), several
//! lists at a time. A submission goes into the line of submissions
//! (`crate::queue::behind`) as it was made, by the recordings' names; the
//! thread that serves the line goes on with it when they are translated.
//!
//! What may be looked at later than before, and why that is all right: all
//! that the card of the console looks at when the list runs (descriptor heaps,
//! constants, upload memory, indirect arguments): it must stay as it is until
//! the list has run, and no fence behind the list is set before. What D3D12
//! reads at the call is copied at the call: the arrays and structures passed,
//! and the render target and depth views, whose slots may be written again
//! right after. Objects named (pipelines, resources) must live until the list
//! has run; a recording the title resets or releases without submitting it is
//! not run any further.

use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use crate::descriptor::RtvRecord;
use crate::draw::{IndexView, VertexView};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::D3D12_VIEWPORT;

/// Words after which a stream is handed to the translating threads.
const CHUNK: usize = 1024;

/// Whether list calls are only written down (`VICTORY_THIN=1`; needs the line
/// of submissions, which it turns on).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        wanted() && crate::host::host().is_some() && crate::queue::line_on() && {
            start();
            true
        }
    })
}

victory_core::launch_var!("VICTORY_THIN", "0", "List calls only write down their arguments; threads of ours work out what they mean (1)");

/// Whether it is asked for.
pub(crate) fn wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_THIN").is_some_and(|v| v == "1"))
}

/// What a title list keeps: the recording being written and the words of it
/// not handed over yet.
#[derive(Default)]
pub(super) struct Front {
    recording: Option<Arc<Recording>>,
    words: Vec<u64>,
    closed: bool,
    submitted: bool,
}

impl Drop for Front {
    fn drop(&mut self) {
        self.leave();
    }
}

impl Front {
    /// Lets go of the recording there is: one never submitted is not run any
    /// further.
    fn leave(&mut self) {
        if let Some(recording) = self.recording.take()
            && !self.submitted
        {
            recording.abandoned.store(true, Release);
        }
        self.words.clear();
    }

    /// Begins a recording, with `pipeline` bound.
    pub(super) fn begin(&mut self, kind: u32, pipeline: This) {
        self.leave();
        self.recording = Some(Arc::new(Recording::new(kind)));
        self.closed = false;
        self.submitted = false;
        self.put(RESET, &[pipeline as u64]);
    }

    #[inline]
    fn put(&mut self, op: u64, args: &[u64]) {
        if self.closed || self.recording.is_none() {
            return;
        }
        self.words.push(op | (args.len() as u64) << 16);
        self.words.extend_from_slice(args);
        if self.words.len() >= CHUNK {
            self.hand_over();
        }
    }

    /// [`Self::put`] of some words and then the bytes of some things.
    fn put_with(&mut self, op: u64, args: &[u64], blobs: &[&[u8]]) {
        if self.closed || self.recording.is_none() {
            return;
        }
        let at = self.words.len();
        self.words.push(0);
        self.words.extend_from_slice(args);
        for blob in blobs {
            let from = self.words.len();
            self.words.resize(from + blob.len().div_ceil(8), 0);
            // SAFETY: the words just made hold the bytes; plain data.
            unsafe {
                std::ptr::copy_nonoverlapping(blob.as_ptr(), self.words.as_mut_ptr().add(from).cast(), blob.len())
            };
        }
        let len = (self.words.len() - at - 1) as u64;
        self.words[at] = op | len << 16;
        if self.words.len() >= CHUNK {
            self.hand_over();
        }
    }

    fn hand_over(&mut self) {
        let Some(recording) = &self.recording else { return };
        if self.words.is_empty() {
            return;
        }
        let fresh = held(&WORDS).pop().unwrap_or_else(|| Vec::with_capacity(CHUNK + 256));
        let words = std::mem::replace(&mut self.words, fresh);
        CHUNKS.fetch_add(1, Relaxed);
        let schedule = {
            let mut inner = held(&recording.inner);
            inner.chunks.push_back(words);
            !std::mem::replace(&mut inner.scheduled, true)
        };
        if schedule {
            held(&READY).push_back(recording.clone());
            WORK.notify_one();
        }
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.put(CLOSE, &[]);
        self.closed = true;
        self.hand_over();
    }
}

/// Streams' memory to use again.
static WORDS: Mutex<Vec<Vec<u64>>> = Mutex::new(Vec::new());
/// Recordings with words to translate.
static READY: Mutex<VecDeque<Arc<Recording>>> = Mutex::new(VecDeque::new());
static WORK: Condvar = Condvar::new();
/// Lists of ours nobody uses, closed.
static BACKS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
/// Since the last line of the log: streams handed over; calls translated and
/// the microseconds that took (all threads), recordings translated, and
/// recordings let go of in the middle.
static CHUNKS: AtomicU64 = AtomicU64::new(0);
static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn held<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// One recording of a title list: what was written of it and not translated
/// yet, and the list of ours it goes to.
pub(crate) struct Recording {
    kind: u32,
    inner: Mutex<Inner>,
    /// Translated to its end.
    done: AtomicBool,
    moved: Condvar,
    abandoned: AtomicBool,
    sr_occurrences:std::sync::atomic::AtomicU32,
    sr_frozen:std::sync::OnceLock<Option<((windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList,u64),Option<(u64,u8)>)>>,
    /// The title's frame when it began the recording: one plus its presents
    /// (`crate::passframe`; the translating thread's list frame).
    frame: u64,
}

#[derive(Default)]
struct Inner {
    chunks: VecDeque<Vec<u64>>,
    /// Streams translated (commands may name places in them until the end).
    kept: Vec<Vec<u64>>,
    /// It is among [`READY`] or being translated.
    scheduled: bool,
    /// The list of ours (0: none yet).
    back: usize,
    /// That list was closed by the stream.
    closed: bool,
}

impl Recording {
    fn new(kind: u32) -> Self {
        Recording {
            kind,
            inner: Mutex::default(),
            done: AtomicBool::new(false),
            moved: Condvar::new(),
            sr_occurrences:0.into(),sr_frozen:Default::default(),
            abandoned: AtomicBool::new(false),
            frame: crate::passframe::issued_frame(),
        }
    }

    pub(crate) fn done(&self) -> bool {
        self.done.load(Acquire)
    }

    /// Waits until it is translated.
    pub(crate) fn wait(&self) {
        let mut inner = held(&self.inner);
        while !self.done() {
            inner = self.moved.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Waits until it is translated, or until `until`: whether it is.
    pub(crate) fn wait_until(&self, until: std::time::Instant) -> bool {
        let mut inner = held(&self.inner);
        while !self.done() {
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return false;
            }
            inner = self.moved.wait_timeout(inner, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        true
    }

    /// The list of ours it went to (null: it was never begun).
    pub(crate) fn back(&self) -> This {
        held(&self.inner).back as This
    }

    pub(crate) fn sr_on_queue(&self){self.sr_occurrences.fetch_add(1,std::sync::atomic::Ordering::AcqRel);}
    pub(crate) fn sr_uncut_once(&self)->Option<((windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList,u64),Option<(u64,u8)>)>{
       if !self.done()||self.abandoned.load(Acquire)||self.sr_occurrences.load(Acquire)!=1{return None}
       self.sr_frozen.get()?.clone()
    }
    /// Translates what there is.
    fn run(&self) {
        loop {
            let (chunk, back) = {
                let mut inner = held(&self.inner);
                let Some(chunk) = inner.chunks.pop_front() else {
                    inner.scheduled = false;
                    return;
                };
                if inner.back == 0 {
                    inner.back = back_list(self.kind) as usize;
                }
                (chunk, inner.back as This)
            };
            let began = std::time::Instant::now();
            let (calls, closed) =
                crate::passframe::with_list_frame(self.frame, || translate(back, &chunk, || self.abandoned.load(Acquire)));
            STATS[0].fetch_add(calls, Relaxed);
            STATS[1].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
            let mut inner = held(&self.inner);
            inner.kept.push(chunk);
            if closed {
                inner.closed = true;
                let kept = std::mem::take(&mut inner.kept);
                if crate::streamline::strict_router::director::staged::enabled(){
                   // Sole translator still owns this back; publish before done Release.
                   let _=self.sr_frozen.set(super::sr_frozen_uncut(back));
                }
                self.done.store(true, Release);
                self.moved.notify_all();
                drop(inner);
                give_back(kept);
                STATS[2].fetch_add(1, Relaxed);
                crate::queue::line_moved();
            }
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        give_back(inner.chunks.drain(..).chain(std::mem::take(&mut inner.kept)).collect());
        if inner.back != 0 {
            if !inner.closed {
                // Left in the middle.
                STATS[3].fetch_add(1, Relaxed);
                super::close(inner.back as This);
            }
            held(&BACKS).push(inner.back);
        }
    }
}

fn give_back(streams: Vec<Vec<u64>>) {
    let mut words = held(&WORDS);
    for mut s in streams {
        if words.len() < 1024 && s.capacity() <= 16 * CHUNK {
            s.clear();
            words.push(s);
        }
    }
}

/// A list of ours, closed.
fn back_list(kind: u32) -> This {
    if let Some(back) = held(&BACKS).pop() {
        // SAFETY: a list of ours nobody uses.
        unsafe { (*(back as *mut List)).kind = kind };
        return back as This;
    }
    let list: This = Box::into_raw(super::boxed(kind, std::ptr::null(), false)).cast_const().cast();
    super::close(list);
    list
}

victory_core::launch_var!("VICTORY_THIN_THREADS", "8", "Threads of the thin lists, 1 to 32");

fn start() {
    let threads = std::env::var("VICTORY_THIN_THREADS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(8usize).clamp(1, 32);
    for i in 0..threads {
        let worker = move || {
            crate::cores::keep_list_worker("victory-list");
            crate::queue::no_drain_here();
            crate::host::retire_in_batches();
            loop {
                let recording = {
                    let mut ready = held(&READY);
                    loop {
                        match ready.pop_front() {
                            Some(r) => break r,
                            None => ready = WORK.wait(ready).unwrap_or_else(|e| e.into_inner()),
                        }
                    }
                };
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| recording.run())).is_err() {
                    crate::host::fail(format_args!("a thread that translates lists panicked"));
                }
                // Its retired resources join the list before it may sleep.
                crate::host::flush_retired();
            }
        };
        if let Err(e) = std::thread::Builder::new().name(format!("victory-list-{i}")).spawn(worker) {
            tracing::warn!(error = %e, "a thread less to translate lists");
        }
    }
    tracing::info!(threads, "list calls are written down and translated by threads of ours (VICTORY_THIN=1)");
}

/// The recordings of submitted lists, in order (one that was not begun is left
/// out).
pub(crate) fn submitted(lists: &[This]) -> Arc<[Arc<Recording>]> {
    lists
        .iter()
        .filter(|l| !l.is_null())
        .filter_map(|&l| {
            // SAFETY: the title passes its lists, which nobody records into now.
            let front = unsafe { &mut (*l.cast_mut().cast::<List>()).thin };
            front.close();
            front.submitted = true;
            front.recording.clone()
        })
        .collect()
}

/// For the frame-rate line.
pub(crate) fn line(frames: f64) {
    if !wanted() || !on() {
        return;
    }
    let s: Vec<f64> = STATS.iter().map(|s| s.swap(0, Relaxed) as f64 / frames).collect();
    tracing::info!(
        "list calls translated by threads of ours per frame (VICTORY_THIN): {:.0} in {:.1} ms (all threads), {:.1} lists, {:.1} pieces; left in the middle {:.2}",
        s[0],
        s[1] / 1000.0,
        s[2],
        CHUNKS.swap(0, Relaxed) as f64 / frames,
        s[3]
    );
    if peep_on() {
        let p: Vec<f64> = PEEP.iter().map(|s| s.swap(0, Relaxed) as f64 / frames).collect();
        tracing::info!(
            "list calls left out by the peephole per frame (VICTORY_THIN_PEEPHOLE): {:.0} state calls equal to the one before, {:.0} written over by a later one, {:.0} empty barriers, {:.0} copies joined",
            p[0],
            p[1],
            p[2],
            p[3]
        );
    }
}

#[inline]
fn front<'a>(this: This) -> &'a mut Front {
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time.
    unsafe { &mut (*this.cast_mut().cast::<List>()).thin }
}

/// An argument as a word.
trait Word: Copy {
    fn word(self) -> u64;
    fn unword(w: u64) -> Self;
}
macro_rules! words {
    ($($t:ty),*) => { $(impl Word for $t {
        #[inline]
        fn word(self) -> u64 { self as u64 }
        #[inline]
        fn unword(w: u64) -> Self { w as $t }
    })* };
}
words!(u8, u32, i32, u64, This);
impl Word for f32 {
    #[inline]
    fn word(self) -> u64 {
        u64::from(self.to_bits())
    }
    #[inline]
    fn unword(w: u64) -> Self {
        f32::from_bits(w as u32)
    }
}

/// The methods whose arguments are all plain values: the one the title calls,
/// and the call made of it later.
macro_rules! plain {
    ($($op:ident $name:ident = $was:path, ($($a:ident: $t:ty),*);)*) => {
        #[allow(clippy::upper_case_acronyms, non_camel_case_types)]
        #[repr(u64)]
        enum Plain { $($op),* , END }
        $(extern "system" fn $name(this: This $(, $a: $t)*) {
            front(this).put(Plain::$op as u64, &[$(Word::word($a)),*]);
        })*
        /// Whether `op` was one of them; done on `list`.
        #[inline]
        fn run_plain(op: u64, list: This, w: &[u64]) -> bool {
            match op {
                $(n if n == Plain::$op as u64 => {
                    let mut words = w.iter();
                    $(let $a: $t = Word::unword(words.next().copied().unwrap_or(0));)*
                    let _ = words;
                    $was(list $(, $a)*);
                })*
                _ => return false,
            }
            true
        }
    };
}

plain! {
    TOPOLOGY topology = state::topology, (v: u32);
    STENCIL_REF stencil_ref = state::stencil_ref, (v: u32);
    DEPTH_BOUNDS depth_bounds = state::depth_bounds, (min: f32, max: f32);
    COMPUTE_TABLE compute_table = state::compute_table, (slot: u32, handle: u64);
    GRAPHICS_TABLE graphics_table = state::graphics_table, (slot: u32, handle: u64);
    COMPUTE_CONSTANT compute_constant = state::compute_constant, (slot: u32, value: u32, offset: u32);
    GRAPHICS_CONSTANT graphics_constant = state::graphics_constant, (slot: u32, value: u32, offset: u32);
    COMPUTE_VIEW compute_view = state::compute_view, (slot: u32, address: u64);
    GRAPHICS_VIEW graphics_view = state::graphics_view, (slot: u32, address: u64);
    SET_PIPELINE set_pipeline = super::set_pipeline, (pipeline: This);
    DRAW draw = state::draw, (vertices: u32, instances: u32, first: u32, first_instance: u32);
    DRAW_INDEXED draw_indexed = state::draw_indexed, (indices: u32, instances: u32, first: u32, base: i32, first_instance: u32);
    DISPATCH dispatch = state::dispatch, (x: u32, y: u32, z: u32);
    DISPATCH_X dispatch_x = super::dispatch_x, (x: u32, y: u32, z: u32, flags: u32);
    DISPATCH_MESH dispatch_mesh = state::dispatch_mesh, (x: u32, y: u32, z: u32);
    DISPATCH_MESH_X dispatch_mesh_x = state::dispatch_mesh_x, (x: u32, flags: u64, indirect: u64, payload: u64);
    COPY_BUFFER copy_buffer_region = super::copy_buffer_region, (dst: This, dst_offset: u64, src: This, src_offset: u64, len: u64);
    COPY_RESOURCE copy_resource = super::copy_resource, (dst: This, src: This);
    COPY_RESOURCE_X copy_resource_x = super::copy_resource_x, (dst: This, src: This, flags: u32);
    COPY_MEMORY copy_memory = super::copy_memory, (dst: u64, src: u64, len: u64, flags: u32);
    RESOLVE resolve = super::resolve, (dst: This, dst_sub: u32, src: This, src_sub: u32, format: u32);
    RESOLVE_QUERIES resolve_queries = super::resolve_queries, (heap: This, kind: u32, first: u32, count: u32, buffer: This, offset: u64);
    EXECUTE_INDIRECT execute_indirect = super::execute_indirect, (signature: This, max: u32, arguments: This, offset: u64, count: This, count_offset: u64);
    WRITE32 write32 = super::write32, (address: u64, value: u32, flush: u32, flags: u32);
    WRITE64 write64 = super::write64, (address: u64, value: u64, flush: u32, flags: u32);
    WAIT_VALUE wait_value = super::wait_value, (address: u64, comparison: u32, reference: u32, mask: u32, flags: u32);
    WAIT_VALUE64 wait_value64 = super::wait_value64, (address: u64, comparison: u32, reference: u64, flags: u32);
    SYNC sync = super::sync, (flags: u32, control: u32, address: u64, size: u64);
    SAMPLE_MASK sample_mask = super::sample_mask_x, (mask: u64);
}

const fn after(n: u64) -> u64 {
    Plain::END as u64 + n
}
const RESET: u64 = after(0);
const CLOSE: u64 = after(1);
const UPLOAD: u64 = after(2);
const BARRIER: u64 = after(3);
const BARRIER_GROUPS: u64 = after(4);
const VIEWPORTS: u64 = after(5);
const SCISSORS: u64 = after(6);
const BLEND_FACTOR: u64 = after(7);
const HEAPS: u64 = after(8);
const COMPUTE_CONSTANTS: u64 = after(9);
const GRAPHICS_CONSTANTS: u64 = after(10);
const INDEX_BUFFER: u64 = after(11);
const VERTEX_BUFFERS: u64 = after(12);
const TARGETS: u64 = after(13);
const CLEAR_RTV: u64 = after(14);
const CLEAR_DSV: u64 = after(15);
const COPY_TEXTURE: u64 = after(16);
/// Work of ours (`super::external`), boxed.
const EXTERNAL: u64 = after(17);
const CLEAR_UAV: u64 = after(18);
#[cfg(feature="diagnostics")]const COVERAGE_MARK:u64=after(19);
#[cfg(feature="diagnostics")]pub(super)fn mark(this:This,words:&[u64]){front(this).put(COVERAGE_MARK,words)}


/// Writes down work of ours at this place of a title list's stream
/// ([`super::external`]); gives it back if the list is not written down.
pub(super) fn put_external(this: This, work: super::External) -> Result<(), super::External> {
    if !wanted() || !on() {
        return Err(work);
    }
    let front = front(this);
    if front.closed || front.recording.is_none() {
        return Err(work);
    }
    front.put(EXTERNAL, &[Box::into_raw(Box::new(work)) as u64]);
    Ok(())
}

/// The bytes of `count` things at `items` (none if null).
fn bytes_of<'a, T>(items: *const T, count: usize) -> &'a [u8] {
    if items.is_null() || count == 0 {
        return &[];
    }
    // SAFETY: the title passes `count` items.
    unsafe { std::slice::from_raw_parts(items.cast(), count * size_of::<T>()) }
}

/// Where the things are in a stream (null for none).
fn at<T>(w: &[u64], from: usize, count: usize) -> *const T {
    if count == 0 || from >= w.len() { std::ptr::null() } else { w[from..].as_ptr().cast() }
}

/// [`at`] where an empty array is not null.
fn at_or<T>(w: &[u64], from: usize) -> *const T {
    // SAFETY: at most one past the end.
    unsafe { w.as_ptr().add(from.min(w.len())).cast() }
}

/// A view's record as it is now (zeros for no view), so that its slot may be
/// written again: the copy stands for the handle.
fn record(handle: u64) -> [u64; RECORD] {
    let mut words = [0u64; RECORD];
    if handle != 0 {
        // SAFETY: a descriptor slot the title passes (they are larger).
        unsafe {
            std::ptr::copy_nonoverlapping(handle as *const u8, words.as_mut_ptr().cast(), size_of::<RtvRecord>())
        };
    }
    words
}
const RECORD: usize = size_of::<RtvRecord>().div_ceil(8);

extern "system" fn list_close(this: This) -> HRESULT {
    front(this).close();
    S_OK
}
extern "system" fn list_reset(this: This, allocator: This, pipeline: This) -> HRESULT {
    if allocator.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the title passes one of our lists.
    let kind = unsafe { (*this.cast::<List>()).kind };
    front(this).begin(kind, pipeline);
    S_OK
}
extern "system" fn list_reset_x(this: This, allocator: This, pipeline: This, _flags: u32) -> HRESULT {
    list_reset(this, allocator, pipeline)
}
extern "system" fn allocate_upload(this: This, size: u32, alignment: u32) -> *mut u8 {
    let align = (alignment as usize).max(16);
    let Some(len) = (size as usize).checked_add(align) else {
        return std::ptr::null_mut();
    };
    if this.is_null() || !align.is_power_of_two() {
        return std::ptr::null_mut();
    }
    let front = front(this);
    if front.closed || front.recording.is_none() {
        return std::ptr::null_mut();
    }
    let Some(mut block) = Upload::new(len) else {
        return std::ptr::null_mut();
    };
    let start = block.start();
    // SAFETY: the offset is below `align`, so `size` bytes fit after it.
    let place = unsafe { start.add(start.align_offset(align)) };
    front.put(UPLOAD, &[Box::into_raw(Box::new(block)) as u64]);
    place
}
extern "system" fn barrier(this: This, count: u32, barriers: *const Barrier) -> u32 {
    if !barriers.is_null() {
        front(this).put_with(BARRIER, &[u64::from(count)], &[bytes_of(barriers, count as usize)]);
    }
    0
}
extern "system" fn barrier_groups(this: This, count: u32, _groups: *const u8) {
    front(this).put(BARRIER_GROUPS, &[u64::from(count)]);
}
extern "system" fn viewports(this: This, count: u32, items: *const D3D12_VIEWPORT) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(VIEWPORTS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
extern "system" fn scissors(this: This, count: u32, items: *const RECT) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(SCISSORS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
extern "system" fn blend_factor(this: This, factor: *const [f32; 4]) {
    let given = !factor.is_null();
    front(this).put_with(BLEND_FACTOR, &[u64::from(given)], &[bytes_of(factor, usize::from(given))]);
}
extern "system" fn heaps(this: This, count: u32, items: *const This) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(HEAPS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
fn constants(this: This, op: u64, slot: u32, count: u32, values: *const u32, offset: u32) {
    let count = if values.is_null() { 0 } else { count };
    front(this).put_with(
        op,
        &[u64::from(slot) | u64::from(offset) << 32, u64::from(count)],
        &[bytes_of(values, count as usize)],
    );
}
extern "system" fn compute_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
    constants(this, COMPUTE_CONSTANTS, slot, count, values, offset);
}
extern "system" fn graphics_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
    constants(this, GRAPHICS_CONSTANTS, slot, count, values, offset);
}
extern "system" fn index_buffer(this: This, view: *const IndexView) {
    let given = !view.is_null();
    front(this).put_with(INDEX_BUFFER, &[u64::from(given)], &[bytes_of(view, usize::from(given))]);
}
extern "system" fn vertex_buffers(this: This, start: u32, count: u32, views: *const VertexView) {
    let given = !views.is_null();
    front(this).put_with(
        VERTEX_BUFFERS,
        &[u64::from(start) | u64::from(count) << 32, u64::from(given)],
        &[bytes_of(views, count as usize)],
    );
}
extern "system" fn targets(this: This, count: u32, handles: *const u64, one_range: i32, depth: *const u64) {
    let count = if handles.is_null() { 0 } else { (count as usize).min(8) };
    // SAFETY: the title passes a handle or null.
    let depth = unsafe { depth.as_ref() }.copied().unwrap_or(0);
    let mut records = [0u64; RECORD * 9];
    let mut present = 0u64;
    for i in 0..count {
        // SAFETY: the title passes `count` handles, or the first of a range
        // of views of 128 bytes.
        let handle = unsafe { if one_range != 0 { *handles + 128 * i as u64 } else { *handles.add(i) } };
        present |= u64::from(handle != 0) << i;
        records[i * RECORD..(i + 1) * RECORD].copy_from_slice(&record(handle));
    }
    records[count * RECORD..(count + 1) * RECORD].copy_from_slice(&record(depth));
    let records = &records[..(count + 1) * RECORD];
    front(this).put_with(
        TARGETS,
        &[count as u64, present, u64::from(depth != 0)],
        &[bytes_of(records.as_ptr(), records.len())],
    );
}
extern "system" fn clear_rtv(this: This, handle: u64, color: *const [f32; 4], count: u32, rects: *const Rect) {
    if handle == 0 || color.is_null() {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let view = record(handle);
    front(this).put_with(
        CLEAR_RTV,
        &[u64::from(count)],
        &[bytes_of(view.as_ptr(), RECORD), bytes_of(color, 1), bytes_of(rects, count as usize)],
    );
}
extern "system" fn clear_dsv(
    this: This,
    handle: u64,
    flags: u32,
    depth: f32,
    stencil: u8,
    count: u32,
    rects: *const Rect,
) {
    if handle == 0 {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let view = record(handle);
    front(this).put_with(
        CLEAR_DSV,
        &[u64::from(count), u64::from(flags) | u64::from(stencil) << 32, Word::word(depth)],
        &[bytes_of(view.as_ptr(), RECORD), bytes_of(rects, count as usize)],
    );
}
/// A descriptor slot's tag, index and generation as they are now (zeros for
/// no handle), so that the slot may be written again: the copy stands for it.
fn view_words(handle: u64) -> [u64; 2] {
    let mut words = [0u64; 2];
    if handle != 0 {
        // SAFETY: a descriptor slot the title passes (twelve bytes are read).
        unsafe { std::ptr::copy_nonoverlapping(handle as *const u8, words.as_mut_ptr().cast(), 12) };
    }
    words
}
#[expect(clippy::too_many_arguments, reason = "Serializes the D3D clear-UAV call and its format selector without changing the wire layout")]
fn clear_uav_put(this: This, gpu: u64, cpu: u64, resource: This, values: *const [u32; 4], count: u32, rects: *const Rect, float: bool) {
    if values.is_null() {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let present = u64::from(gpu != 0) | u64::from(cpu != 0) << 1;
    let (gpu, cpu) = (view_words(gpu), view_words(cpu));
    front(this).put_with(
        CLEAR_UAV,
        &[u64::from(count) | u64::from(float) << 32, resource as u64, present],
        &[bytes_of(gpu.as_ptr(), 2), bytes_of(cpu.as_ptr(), 2), bytes_of(values, 1), bytes_of(rects, count as usize)],
    );
}
extern "system" fn clear_uav_uint(
    this: This,
    gpu: u64,
    cpu: u64,
    resource: This,
    values: *const [u32; 4],
    count: u32,
    rects: *const Rect,
) {
    clear_uav_put(this, gpu, cpu, resource, values, count, rects, false);
}
extern "system" fn clear_uav_float(
    this: This,
    gpu: u64,
    cpu: u64,
    resource: This,
    values: *const [u32; 4],
    count: u32,
    rects: *const Rect,
) {
    clear_uav_put(this, gpu, cpu, resource, values, count, rects, true);
}
extern "system" fn copy_texture_region(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
) {
    if dst.is_null() || src.is_null() {
        return;
    }
    let boxed = !source_box.is_null();
    front(this).put_with(
        COPY_TEXTURE,
        &[u64::from(x) | u64::from(y) << 32, u64::from(z) | u64::from(boxed) << 32],
        &[bytes_of(dst, 1), bytes_of(src, 1), bytes_of(source_box, usize::from(boxed))],
    );
}
#[allow(clippy::too_many_arguments)] // the method's own arguments
extern "system" fn copy_texture_region_x(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
    _flags: u32,
) {
    copy_texture_region(this, dst, x, y, z, src, source_box);
}

// ---- Stage 0: the peephole (`VICTORY_THIN_PEEPHOLE=1`) ----
//
// From trustno1-coder/VIctory-NVIDIA #4885 (lyufeng000; split out of #4855),
// written again for this tree behind a switch (off by default). Between two
// actions (a draw, a dispatch, a clear, a copy of another kind, a barrier,
// work of ours) the calls of a stream only fill the draw state, so a call
// that leaves the state as it is, or that a later call in the same window
// writes over whole, need not be made. Where this tree's `State` (draw.rs)
// differs from what #4855 assumed, the rules below differ too:
// - the render targets are left to `State::set_targets` (it has its own
//   same-targets test, and resets its sync marks each time);
// - a pipeline bind is never folded and ends the sample-mask override as
//   the console does (GX-A27);
// - a constants call is dropped only if a later one covers it and no
//   table or view of that slot lies between (that one resets the slot's
//   constants, and dropping it would let the older bytes show);
// - two buffer copies join only if the memory behind both is known, each
//   whole joined range is inside its buffer and the two ranges are apart,
//   and only with `VICTORY_THIN_PEEPHOLE_COPIES=1` (where a copy goes,
//   `place_copy` / `late_size_copy`, depends on its size).

victory_core::launch_var!("VICTORY_THIN_PEEPHOLE", "0", "The peephole between actions leaves out list calls that change nothing and empty barriers (1; off: every call made)");

/// Whether [`translate`] runs the peephole (`VICTORY_THIN_PEEPHOLE=1`; with
/// `VICTORY_AB` naming it, on and off while the title runs).
pub(crate) fn peep_on() -> bool {
    static ASKED: OnceLock<Result<bool, u32>> = OnceLock::new();
    let asked = ASKED.get_or_init(|| {
        #[cfg(feature = "diagnostics")]
        if let Some(bit) = crate::ab::bit("VICTORY_THIN_PEEPHOLE") {
            return Err(bit);
        }
        Ok(std::env::var_os("VICTORY_THIN_PEEPHOLE").is_some_and(|v| v == "1"))
    });
    match *asked {
        Ok(on) => on,
        #[cfg(feature = "diagnostics")]
        Err(bit) => crate::ab::on(bit),
        #[cfg(not(feature = "diagnostics"))]
        Err(_) => false,
    }
}

victory_core::launch_var!("VICTORY_THIN_PEEPHOLE_COPIES", "0", "With the peephole, contiguous buffer copies in one window join into one (1; off: copies not joined)");

/// Whether contiguous copies may join (`VICTORY_THIN_PEEPHOLE_COPIES=1`).
fn peep_copies() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_THIN_PEEPHOLE_COPIES").is_some_and(|v| v == "1"))
}

/// Calls left out, per kind: a state call equal to the one before, one a
/// later call wrote over, an empty barrier, a copy joined to the one before.
static PEEP: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Most a joined buffer copy may be (`host::place::MOST`).
const COPY_BUFFER_MOST: u64 = 8 << 20;
/// Most a joined memory copy may be.
const COPY_MEMORY_MOST: u64 = 64 << 10;
/// Held back calls (the window is flushed when it is full).
const WINDOW: usize = 64;

const OP_TOPOLOGY: u64 = Plain::TOPOLOGY as u64;
const OP_STENCIL_REF: u64 = Plain::STENCIL_REF as u64;
const OP_DEPTH_BOUNDS: u64 = Plain::DEPTH_BOUNDS as u64;
const OP_SAMPLE_MASK: u64 = Plain::SAMPLE_MASK as u64;
const OP_SET_PIPELINE: u64 = Plain::SET_PIPELINE as u64;
const OP_COMPUTE_TABLE: u64 = Plain::COMPUTE_TABLE as u64;
const OP_GRAPHICS_TABLE: u64 = Plain::GRAPHICS_TABLE as u64;
const OP_COMPUTE_VIEW: u64 = Plain::COMPUTE_VIEW as u64;
const OP_GRAPHICS_VIEW: u64 = Plain::GRAPHICS_VIEW as u64;
const OP_COMPUTE_CONSTANT: u64 = Plain::COMPUTE_CONSTANT as u64;
const OP_GRAPHICS_CONSTANT: u64 = Plain::GRAPHICS_CONSTANT as u64;
const OP_COPY_BUFFER: u64 = Plain::COPY_BUFFER as u64;
const OP_COPY_MEMORY: u64 = Plain::COPY_MEMORY as u64;
/// How many state calls are left out when equal to the one before.
const SAME: usize = 7;
/// Where the sample mask is among them.
const MASK: usize = 6;

/// Where the calls of a stream go: the list of ours, or (tests) a record.
trait Sink {
    /// Makes one call; whether it closed the list.
    fn emit(&mut self, op: u64, w: &[u64]) -> bool;
    fn upload(&mut self, w: &[u64]);
    /// Work of ours; run unless `skip`.
    fn external(&mut self, w: &[u64], skip: bool);
    /// Where a buffer's bytes are and how many: none if not known.
    fn span(&self, buffer: u64) -> Option<(u64, u64)>;
}

struct Direct {
    list: This,
}

impl Sink for Direct {
    #[inline]
    fn emit(&mut self, op: u64, w: &[u64]) -> bool {
        emit_one(self.list, op, w)
    }
    fn upload(&mut self, w: &[u64]) {
        // SAFETY: made by `allocate_upload`, named once.
        let block = *unsafe { Box::from_raw(w[0] as *mut Upload) };
        // SAFETY: a list of ours.
        let uploads = unsafe { &(*self.list.cast::<List>()).uploads };
        held(uploads).push(block);
    }
    fn external(&mut self, w: &[u64], skip: bool) {
        // SAFETY: made by `put_external`, named once.
        let work = *unsafe { Box::from_raw(w[0] as *mut super::External) };
        // (A recording let go of drops it unrun.)
        if !skip {
            super::run_external(self.list, work);
        }
    }
    fn span(&self, buffer: u64) -> Option<(u64, u64)> {
        if buffer == 0 {
            return None;
        }
        crate::resource::buffer_bytes(buffer as This).map(|(p, n)| (p as u64, n))
    }
}

/// Which rules are on. All of them, but a test turns one off to see that the
/// stream it makes then differs from the one of the calls as they were made.
#[derive(Clone, Copy)]
struct Rules {
    /// A pipeline bind ends a sample-mask override (GX-A27).
    pipeline_ends_mask: bool,
    /// A reset forgets what was last set.
    reset_forgets: bool,
    /// Held calls go out before each action (not only at the end).
    flush_at_actions: bool,
    /// A non-empty barrier ends a run of copies.
    barrier_ends_copy: bool,
    /// Joined copies must be apart in memory.
    alias_check: bool,
    /// Copies may join at all.
    copies: bool,
}

impl Rules {
    fn now() -> Self {
        Rules {
            pipeline_ends_mask: true,
            reset_forgets: true,
            flush_at_actions: true,
            barrier_ends_copy: true,
            alias_check: true,
            copies: peep_copies(),
        }
    }
}

/// A held call of the draw state that a later one may write over.
#[derive(Clone, Copy)]
struct Held<'a> {
    op: u64,
    w: &'a [u64],
    dead: bool,
}

/// What a held call writes.
enum Writes {
    Heaps,
    Index,
    /// Vertex slots `start..end`.
    Vertex(u64, u64),
    /// A slot of the roots written whole (table, view).
    Root(bool, u32),
    /// Constants `start..end` of a root slot.
    Constants(bool, u32, u64, u64),
}

fn writes(op: u64, w: &[u64]) -> Option<Writes> {
    let first = w.first().copied().unwrap_or(0);
    Some(match op {
        HEAPS => Writes::Heaps,
        INDEX_BUFFER => Writes::Index,
        VERTEX_BUFFERS => Writes::Vertex(first & 0xffff_ffff, (first & 0xffff_ffff) + (first >> 32)),
        OP_COMPUTE_TABLE | OP_COMPUTE_VIEW => Writes::Root(true, first as u32),
        OP_GRAPHICS_TABLE | OP_GRAPHICS_VIEW => Writes::Root(false, first as u32),
        OP_COMPUTE_CONSTANT | OP_GRAPHICS_CONSTANT => {
            let at = w.get(2).copied().unwrap_or(0) & 0xffff_ffff;
            Writes::Constants(op == OP_COMPUTE_CONSTANT, first as u32, at, at + 1)
        }
        COMPUTE_CONSTANTS | GRAPHICS_CONSTANTS => {
            let at = first >> 32;
            let count = w.get(1).copied().unwrap_or(0) & 0xffff_ffff;
            Writes::Constants(op == COMPUTE_CONSTANTS, first as u32, at, at + count)
        }
        _ => return None,
    })
}

/// A call of the draw state that is left out when it equals the one before
/// (its place among the last ones).
fn same_as_before(op: u64) -> Option<usize> {
    Some(match op {
        OP_TOPOLOGY => 0,
        VIEWPORTS => 1,
        SCISSORS => 2,
        BLEND_FACTOR => 3,
        OP_STENCIL_REF => 4,
        OP_DEPTH_BOUNDS => 5,
        OP_SAMPLE_MASK => MASK,
        _ => return None,
    })
}

/// A copy waiting to be joined by the next one.
#[derive(Clone, Copy)]
enum Waiting {
    Buffer { dst: u64, dst_at: u64, src: u64, src_at: u64, len: u64 },
    Memory { dst: u64, src: u64, len: u64, flags: u64 },
}

fn apart(a: u64, b: u64, len: u64) -> bool {
    a.checked_add(len).is_some_and(|e| e <= b) || b.checked_add(len).is_some_and(|e| e <= a)
}

impl Waiting {
    /// The call that makes it: its words, and which.
    fn call(&self) -> ([u64; 5], usize, u64) {
        match *self {
            Waiting::Buffer { dst, dst_at, src, src_at, len } => ([dst, dst_at, src, src_at, len], 5, OP_COPY_BUFFER),
            Waiting::Memory { dst, src, len, flags } => ([dst, src, len, flags, 0], 4, OP_COPY_MEMORY),
        }
    }

    /// Joins `next` (made right after `self`) to `self` if it goes on where
    /// `self` ends on both sides and nothing about the memory is in doubt.
    fn join(&mut self, next: &Waiting, sink: &impl Sink, rules: Rules) -> bool {
        match (self, next) {
            (
                Waiting::Buffer { dst, dst_at, src, src_at, len },
                Waiting::Buffer { dst: d2, dst_at: da2, src: s2, src_at: sa2, len: l2 },
            ) => {
                if *dst != *d2 || *src != *s2 || *len == 0 || *l2 == 0 {
                    return false;
                }
                let Some(all) = len.checked_add(*l2) else { return false };
                if all > COPY_BUFFER_MOST || dst_at.checked_add(*len) != Some(*da2) || src_at.checked_add(*len) != Some(*sa2) {
                    return false;
                }
                // Each piece was inside its buffer; so must the whole be.
                let (Some(to), Some(from)) = (sink.span(*dst), sink.span(*src)) else { return false };
                if dst_at.checked_add(all).is_none_or(|e| e > to.1) || src_at.checked_add(all).is_none_or(|e| e > from.1) {
                    return false;
                }
                if rules.alias_check && !apart(to.0.wrapping_add(*dst_at), from.0.wrapping_add(*src_at), all) {
                    return false;
                }
                *len = all;
                true
            }
            (Waiting::Memory { dst, src, len, flags }, Waiting::Memory { dst: d2, src: s2, len: l2, flags: f2 }) => {
                if *flags != *f2 || *dst == 0 || *src == 0 || *d2 == 0 || *s2 == 0 || *len == 0 || *l2 == 0 {
                    return false;
                }
                let Some(all) = len.checked_add(*l2) else { return false };
                if all > COPY_MEMORY_MOST || dst.checked_add(*len) != Some(*d2) || src.checked_add(*len) != Some(*s2) {
                    return false;
                }
                if rules.alias_check && !apart(*dst, *src, all) {
                    return false;
                }
                // Neither piece crosses a page (its bytes are checked as one).
                let page = |a: u64, n: u64| a >> 12 == a.saturating_add(n - 1) >> 12;
                if !page(*d2, *l2) || !page(*s2, *l2) || !page(*dst, *len) || !page(*src, *len) {
                    return false;
                }
                *len = all;
                true
            }
            _ => false,
        }
    }
}

/// The window: what was last set (to leave out a call that sets it again),
/// what is held back (state calls a later one may write over, one copy).
struct Peephole<'a> {
    rules: Rules,
    last: [Option<&'a [u64]>; SAME],
    held: [Held<'a>; WINDOW],
    n: usize,
    copy: Option<Waiting>,
    left_out: [u64; 4],
}

impl<'a> Peephole<'a> {
    fn new(rules: Rules) -> Self {
        Peephole {
            rules,
            last: [None; SAME],
            held: [Held { op: 0, w: &[], dead: true }; WINDOW],
            n: 0,
            copy: None,
            left_out: [0; 4],
        }
    }

    /// Forgets what is held (the recording is let go of).
    fn discard(&mut self) {
        self.n = 0;
        self.copy = None;
    }

    fn forget(&mut self) {
        self.last = [None; SAME];
    }

    fn flush_copy(&mut self, sink: &mut impl Sink) {
        if let Some(c) = self.copy.take() {
            let (w, n, op) = c.call();
            sink.emit(op, &w[..n]);
        }
    }

    fn flush_held(&mut self, sink: &mut impl Sink) {
        for i in 0..self.n {
            let h = self.held[i];
            if !h.dead {
                sink.emit(h.op, h.w);
            }
        }
        self.n = 0;
    }

    /// Everything held goes out, in the order it came.
    fn flush(&mut self, sink: &mut impl Sink) {
        self.flush_copy(sink);
        self.flush_held(sink);
    }

    /// A state call that fills the roots, vertex or index buffers or heaps:
    /// held, and written over what it covers of the held ones before.
    fn hold(&mut self, sink: &mut impl Sink, op: u64, w: &'a [u64], what: Writes) {
        let mut hidden = false;
        for h in self.held[..self.n].iter_mut().rev() {
            if h.dead {
                continue;
            }
            let Some(old) = writes(h.op, h.w) else { continue };
            let covered = match (&what, &old) {
                (Writes::Heaps, Writes::Heaps) | (Writes::Index, Writes::Index) => true,
                (Writes::Vertex(s, e), Writes::Vertex(os, oe)) => s <= os && oe <= e,
                (Writes::Root(c, slot), Writes::Root(oc, os) | Writes::Constants(oc, os, _, _)) => c == oc && slot == os,
                (Writes::Constants(c, slot, s, e), Writes::Constants(oc, os, ostart, oend)) => {
                    c == oc && slot == os && !hidden && s <= ostart && oend <= e
                }
                _ => false,
            };
            // A table or view of the slot between two constants calls resets
            // the slot's constants: the older call is then not written over
            // by the newer, it is hidden by the table, and stays (dropping it
            // would let its bytes show where the table was dropped too).
            if let (Writes::Constants(c, slot, ..), Writes::Root(oc, os)) = (&what, &old)
                && c == oc
                && slot == os
            {
                hidden = true;
            }
            if covered {
                h.dead = true;
                self.left_out[1] += 1;
            }
        }
        if self.n == WINDOW {
            self.flush_held(sink);
        }
        self.held[self.n] = Held { op, w, dead: false };
        self.n += 1;
    }

    /// A call of the title's `op`. Whether it closed the list.
    fn call(&mut self, sink: &mut impl Sink, op: u64, w: &'a [u64]) -> bool {
        let none = w.first().is_none_or(|&n| n == 0);
        if (op == BARRIER || op == BARRIER_GROUPS) && none {
            // Nothing for the host to do (`barrier`, `barrier_groups`: a
            // count of none makes no host call and no sync mark).
            self.left_out[2] += 1;
            return false;
        }
        if let Some(k) = same_as_before(op) {
            if self.last[k] == Some(w) {
                self.left_out[0] += 1;
                return false;
            }
            self.flush_copy(sink);
            self.last[k] = Some(w);
            return sink.emit(op, w);
        }
        if let Some(what) = writes(op, w) {
            self.flush_copy(sink);
            self.hold(sink, op, w, what);
            return false;
        }
        if op == OP_COPY_BUFFER || op == OP_COPY_MEMORY {
            let at = |i: usize| w.get(i).copied().unwrap_or(0);
            let next = if op == OP_COPY_BUFFER {
                Waiting::Buffer { dst: at(0), dst_at: at(1), src: at(2), src_at: at(3), len: at(4) }
            } else {
                Waiting::Memory { dst: at(0), src: at(1), len: at(2), flags: at(3) & 0xffff_ffff }
            };
            if self.rules.copies
                && let Some(c) = self.copy.as_mut()
                && c.join(&next, &*sink, self.rules)
            {
                self.left_out[3] += 1;
                return false;
            }
            self.flush_copy(sink);
            self.flush_held(sink);
            if self.rules.copies {
                self.copy = Some(next);
                return false;
            }
            return sink.emit(op, w);
        }
        // An action, a pipeline bind or anything else: what is held goes
        // first, then the call.
        let barrier = op == BARRIER || op == BARRIER_GROUPS;
        if !barrier || self.rules.barrier_ends_copy {
            self.flush_copy(sink);
        }
        if self.rules.flush_at_actions || op == OP_SET_PIPELINE || barrier {
            self.flush_held(sink);
        }
        if op == OP_SET_PIPELINE && self.rules.pipeline_ends_mask {
            self.last[MASK] = None;
        }
        sink.emit(op, w)
    }
}

/// Makes the calls of `stream` into `sink` as [`translate`] does, leaving out
/// what the peephole may.
fn translate_peephole<'a>(sink: &mut impl Sink, stream: &'a [u64], left: impl Fn() -> bool, rules: Rules) -> (u64, bool) {
    let (mut i, mut calls, mut closed) = (0, 0, false);
    let mut skip = left();
    let mut window = Peephole::new(rules);
    while i < stream.len() {
        let (op, len) = (stream[i] & 0xffff, (stream[i] >> 16) as usize);
        let w = &stream[i + 1..i + 1 + len];
        i += 1 + len;
        calls += 1;
        if calls % 64 == 0 {
            skip = left();
            if skip {
                window.discard();
            }
        }
        if op == UPLOAD {
            sink.upload(w);
            continue;
        }
        if op == EXTERNAL {
            if skip {
                window.discard();
            } else {
                window.flush(sink);
            }
            if rules.reset_forgets {
                window.forget();
            }
            sink.external(w, skip);
            continue;
        }
        if op == RESET || op == CLOSE {
            if skip {
                window.discard();
            } else {
                window.flush(sink);
            }
            if rules.reset_forgets {
                window.forget();
            }
            if sink.emit(op, w) {
                closed = true;
            }
            continue;
        }
        if skip {
            continue;
        }
        if window.call(sink, op, w) {
            closed = true;
        }
    }
    if skip {
        window.discard();
    } else {
        window.flush(sink);
    }
    for (total, mine) in PEEP.iter().zip(window.left_out) {
        if mine != 0 {
            total.fetch_add(mine, Relaxed);
        }
    }
    (calls, closed)
}

/// One call of a stream made on `list`; whether it closed the list.
fn emit_one(list: This, op: u64, w: &[u64]) -> bool {
    #[cfg(feature="diagnostics")]
    if super::coverage_on() {
        if op == COVERAGE_MARK {
            let t=unsafe{&*list.cast::<List>()};
            match w {
                [bit @ (2|4|8|16)]=>{t.coverage_pending.fetch_or(*bit as u8,Release);},
                [begin @ (0|1),heap,kind,index] if *kind<=u32::MAX as u64 && *index<=u32::MAX as u64=>{
                    if let Ok(mut a)=t.coverage.ledger.lock(){a.event(*begin!=0,*heap,*kind as u32,*index as u32)}
                },
                _=>{t.coverage_pending.fetch_or(8,Release);}
            }
            return false;
        }
        if op==Plain::DRAW as u64 || op==Plain::DRAW_INDEXED as u64 {
            let expected=if op==Plain::DRAW as u64{4}else{5};
            if w.len()!=expected{super::coverage_note(list,8);run_plain(op,list,w);}
            else{super::coverage::in_draw(list,||run_plain(op,list,w));}
            return false;
        }
    }
    if run_plain(op, list, w) {
        return false;
    }
    let n = w.first().map_or(0, |&n| n as usize);
    match op {
        RESET => {
            // (Only whether there is an allocator is looked at.)
            let allocator: This = std::ptr::NonNull::<u64>::dangling().as_ptr().cast_const().cast();
            let _hr=super::reset(list, allocator, w[0] as This);
            #[cfg(feature="diagnostics")] if super::coverage_on() && _hr==S_OK && !list.is_null()
                && let Ok(mut a)=unsafe{&(*list.cast::<List>()).coverage.ledger}.lock(){a.reset()}
        }
        CLOSE => {
            super::close(list);
            return true;
        }
        BARRIER => {
            super::barrier(list, n as u32, at_or(w, 1));
        }
        BARRIER_GROUPS => super::barrier_groups(list, n as u32, std::ptr::null()),
        VIEWPORTS => state::viewports(list, n as u32, at(w, 1, n)),
        SCISSORS => state::scissors(list, n as u32, at(w, 1, n)),
        BLEND_FACTOR => state::blend_factor(list, at(w, 1, n)),
        HEAPS => state::heaps(list, n as u32, at(w, 1, n)),
        COMPUTE_CONSTANTS => {
            state::compute_constants(list, w[0] as u32, w[1] as u32, at(w, 2, w[1] as usize), (w[0] >> 32) as u32)
        }
        GRAPHICS_CONSTANTS => {
            state::graphics_constants(list, w[0] as u32, w[1] as u32, at(w, 2, w[1] as usize), (w[0] >> 32) as u32)
        }
        INDEX_BUFFER => state::index_buffer(list, at(w, 1, n)),
        VERTEX_BUFFERS => {
            let views = if w[1] != 0 { at_or(w, 2) } else { std::ptr::null() };
            state::vertex_buffers(list, w[0] as u32, (w[0] >> 32) as u32, views);
        }
        TARGETS => {
            let mut handles = [0u64; 8];
            let place = |k: usize| w[3 + k * RECORD..].as_ptr() as u64;
            for (k, h) in handles.iter_mut().enumerate().take(n) {
                if w[1] >> k & 1 != 0 {
                    *h = place(k);
                }
            }
            let depth = if w[2] != 0 { place(n) } else { 0 };
            state::targets(list, n as u32, handles.as_ptr(), 0, &depth);
        }
        CLEAR_RTV => {
            super::clear_rtv(
                list,
                w[1..].as_ptr() as u64,
                at_or(w, 1 + RECORD),
                n as u32,
                at(w, 1 + RECORD + 2, n),
            );
        }
        CLEAR_DSV => {
            super::clear_dsv(
                list,
                w[3..].as_ptr() as u64,
                w[1] as u32,
                Word::unword(w[2]),
                (w[1] >> 32) as u8,
                n as u32,
                at(w, 3 + RECORD, n),
            );
        }
        CLEAR_UAV => {
            let (gpu, cpu) = (w[3..].as_ptr() as u64, w[5..].as_ptr() as u64);
            super::clear_uav(
                list,
                if w[2] & 1 != 0 { gpu } else { 0 },
                if w[2] & 2 != 0 { cpu } else { 0 },
                w[1] as This,
                at_or(w, 7),
                w[0] as u32,
                at(w, 9, w[0] as u32 as usize),
                w[0] >> 32 != 0,
            );
        }
        COPY_TEXTURE => {
            let step = size_of::<CopyLocation>().div_ceil(8);
            let boxed = (w[1] >> 32) as usize;
            super::copy_texture_region(
                list,
                at_or(w, 2),
                w[0] as u32,
                (w[0] >> 32) as u32,
                w[1] as u32,
                at_or(w, 2 + step),
                at(w, 2 + 2 * step, boxed),
            );
        }
        _ => {
            #[cfg(feature="diagnostics")]if super::coverage_on()&&!list.is_null(){super::coverage_note(list,8)}
        }
    }
    false
}

/// Makes the calls of a stream on `list`: how many, and whether the last one
/// closed it. Once `left` says so only what must not be lost is done.
fn translate(list: This, stream: &[u64], left: impl Fn() -> bool) -> (u64, bool) {
    if peep_on() {
        return translate_peephole(&mut Direct { list }, stream, left, Rules::now());
    }
    let (mut i, mut calls, mut closed) = (0, 0, false);
    let mut skip = left();
    while i < stream.len() {
        let (op, len) = (stream[i] & 0xffff, (stream[i] >> 16) as usize);
        let w = &stream[i + 1..i + 1 + len];
        i += 1 + len;
        calls += 1;
        if calls % 64 == 0 {
            skip = left();
        }
        if op == UPLOAD {
            // SAFETY: made by `allocate_upload`, named once.
            let block = *unsafe { Box::from_raw(w[0] as *mut Upload) };
            // SAFETY: a list of ours.
            let uploads = unsafe { &(*list.cast::<List>()).uploads };
            held(uploads).push(block);
            continue;
        }
        if op == EXTERNAL {
            // SAFETY: made by `put_external`, named once.
            let work = *unsafe { Box::from_raw(w[0] as *mut super::External) };
            // (A recording let go of drops it unrun.)
            if !skip {
                super::run_external(list, work);
            }
            continue;
        }
        if skip && op != CLOSE && op != RESET {
            continue;
        }
        if emit_one(list, op, w) {
            closed = true;
        }
    }
    (calls, closed)
}

/// The table of a list whose calls are written down: that of the others with
/// the methods that record replaced (slots as in [`super::METHODS`]).
pub(super) const fn table(newer: bool) -> [*const (); 160] {
    let mut f = super::list_table(newer);
    let mut i = 0;
    while i < MINE.len() {
        let (slot, method) = MINE[i];
        f[if newer { newer_slot(slot) } else { slot }] = method;
        i += 1;
    }
    if newer {
        f[142] = sample_mask as *const ();
        f[146] = barrier_groups as *const ();
        f[148] = allocate_upload as *const ();
    }
    f
}

const MINE: [(usize, *const ()); 52] = [
    (9, list_close as *const ()),
    (10, list_reset as *const ()),
    (12, draw as *const ()),
    (13, draw_indexed as *const ()),
    (14, dispatch as *const ()),
    (15, copy_buffer_region as *const ()),
    (16, copy_texture_region as *const ()),
    (17, copy_resource as *const ()),
    (19, resolve as *const ()),
    (20, topology as *const ()),
    (21, viewports as *const ()),
    (22, scissors as *const ()),
    (23, blend_factor as *const ()),
    (24, stencil_ref as *const ()),
    (25, set_pipeline as *const ()),
    (26, barrier as *const ()),
    (30, resolve_queries as *const ()),
    (32, heaps as *const ()),
    (35, compute_table as *const ()),
    (36, graphics_table as *const ()),
    (37, compute_constant as *const ()),
    (38, graphics_constant as *const ()),
    (39, compute_constants as *const ()),
    (40, graphics_constants as *const ()),
    (41, compute_view as *const ()),
    (42, graphics_view as *const ()),
    (43, compute_view as *const ()),
    (44, graphics_view as *const ()),
    (45, compute_view as *const ()),
    (46, graphics_view as *const ()),
    (47, index_buffer as *const ()),
    (48, vertex_buffers as *const ()),
    (50, targets as *const ()),
    (51, clear_dsv as *const ()),
    (52, clear_rtv as *const ()),
    (53, clear_uav_uint as *const ()),
    (54, clear_uav_float as *const ()),
    (59, execute_indirect as *const ()),
    (60, copy_memory as *const ()),
    (68, depth_bounds as *const ()),
    (69, write32 as *const ()),
    (70, write64 as *const ()),
    (71, wait_value as *const ()),
    (72, wait_value64 as *const ()),
    (78, dispatch_x as *const ()),
    (83, copy_texture_region_x as *const ()),
    (84, copy_resource_x as *const ()),
    (98, dispatch_mesh_x as *const ()),
    (127, dispatch_mesh as *const ()),
    (129, sync as *const ()),
    (130, sync as *const ()),
    (137, list_reset_x as *const ()),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Every method of the tables that records is written down too: what is
    /// left in both tables alike records nothing.
    #[test]
    fn every_recording_method_is_written_down() {
        const NOTHING: [usize; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 28, 29, 33, 34, 73, 99, 124];
        let mine: Vec<usize> = MINE.iter().map(|m| m.0).collect();
        for (slot, _) in METHODS.iter().chain(MORE_METHODS.iter()) {
            assert!(mine.contains(slot) != NOTHING.contains(slot), "slot {slot}");
        }
        for &slot in &mine {
            assert!(
                METHODS.iter().chain(MORE_METHODS.iter()).any(|m| m.0 == slot),
                "slot {slot} is written down and not there"
            );
        }
    }

    /// Arguments come out of a stream as they went in.
    #[test]
    fn a_stream_gives_back_what_was_written() {
        let mut f = Front::default();
        f.recording = Some(Arc::new(Recording::new(0)));
        f.put(Plain::DRAW_INDEXED as u64, &[3, 1, 0, Word::word(-7i32), 5]);
        let viewport = [1.0f32, 2.0, 3.0, 4.0, 0.0, 1.0];
        f.put_with(VIEWPORTS, &[1], &[bytes_of(viewport.as_ptr(), 6)]);
        f.put_with(COMPUTE_CONSTANTS, &[4 | 2 << 32, 3], &[bytes_of([7u32, 8, 9].as_ptr(), 3)]);
        let s = std::mem::take(&mut f.words);
        assert_eq!((s[0] & 0xffff, s[0] >> 16), (Plain::DRAW_INDEXED as u64, 5));
        assert_eq!(<i32 as Word>::unword(s[4]), -7);
        let w = &s[6..];
        assert_eq!((w[0] & 0xffff, w[0] >> 16, w[1]), (VIEWPORTS, 4, 1));
        // SAFETY: what was written just now.
        assert_eq!(unsafe { *at::<[f32; 6]>(&w[1..], 1, 1) }, viewport);
        let w = &w[5..];
        assert_eq!((w[0] & 0xffff, w[0] >> 16), (COMPUTE_CONSTANTS, 4));
        // SAFETY: as above.
        assert_eq!(unsafe { *at::<[u32; 3]>(&w[1..], 2, 3) }, [7, 8, 9]);
        assert!(at::<u32>(&w[1..], 2, 0).is_null());
    }

    /// Work of ours written down in a stream is taken out of it once: run
    /// on the list the stream is translated on, or dropped unrun when the
    /// recording was let go of (or there is no host list).
    #[test]
    fn external_work_is_taken_out_once() {
        use std::sync::atomic::AtomicUsize;
        struct Counted(Arc<AtomicUsize>);
        impl Drop for Counted {
            fn drop(&mut self) {
                self.0.fetch_add(1, Relaxed);
            }
        }
        let dropped = Arc::new(AtomicUsize::new(0));
        let ran = Arc::new(AtomicUsize::new(0));
        let make = || -> super::super::External {
            let guard = Counted(dropped.clone());
            let ran = ran.clone();
            Box::new(move |_| {
                let _kept = &guard;
                ran.fetch_add(1, Relaxed);
                true
            })
        };
        let mut f = Front::default();
        f.recording = Some(Arc::new(Recording::new(0)));
        f.put(EXTERNAL, &[Box::into_raw(Box::new(make())) as u64]);
        f.put(Plain::TOPOLOGY as u64, &[4]);
        f.put(EXTERNAL, &[Box::into_raw(Box::new(make())) as u64]);
        let s = std::mem::take(&mut f.words);
        let (calls, closed) = translate(std::ptr::null(), &s, || true);
        assert_eq!((calls, closed), (3, false));
        assert_eq!((ran.load(Relaxed), dropped.load(Relaxed)), (0, 2));
        // Not let go of, but without a host list behind it: dropped unrun.
        f.put(EXTERNAL, &[Box::into_raw(Box::new(make())) as u64]);
        let s = std::mem::take(&mut f.words);
        assert_eq!(translate(std::ptr::null(), &s, || false), (1, false));
        assert_eq!((ran.load(Relaxed), dropped.load(Relaxed)), (0, 3));
        f.recording = None;
    }

    /// A view's record is the one at the call, also if its slot is written
    /// again right after.
    #[test]
    fn a_target_is_the_one_at_the_call() {
        let mut slot = [0x5256_5476u64, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let kept = record(slot.as_ptr() as u64);
        slot[1] = 99;
        assert_eq!(kept[1], 2);
        assert_ne!(kept[1], slot[1]);
        assert_eq!(record(0), [0; RECORD]);
    }

    // ---- the peephole (`VICTORY_THIN_PEEPHOLE`) ----
    //
    // Each test compares the calls the peephole makes (a record of op and
    // words) with what the title wrote. The "control" tests turn one rule
    // off and must see the two differ where no fold is allowed: a test that
    // cannot fail proves nothing.

    type Calls = Vec<(u64, Vec<u64>)>;

    fn put(s: &mut Vec<u64>, op: u64, w: &[u64]) {
        s.push(op | (w.len() as u64) << 16);
        s.extend_from_slice(w);
    }

    /// The calls of a stream as they were written (uploads and work of ours
    /// are not calls on the list).
    fn written(stream: &[u64]) -> Calls {
        let (mut i, mut out) = (0, Vec::new());
        while i < stream.len() {
            let (op, len) = (stream[i] & 0xffff, (stream[i] >> 16) as usize);
            if op != UPLOAD && op != EXTERNAL {
                out.push((op, stream[i + 1..i + 1 + len].to_vec()));
            }
            i += 1 + len;
        }
        out
    }

    /// A sink that keeps what it is told; `spans` are (buffer, bytes at,
    /// size). Work of ours shows as `(EXTERNAL, [skipped])`.
    struct Rec {
        out: Calls,
        spans: Vec<(u64, u64, u64)>,
    }

    impl Sink for Rec {
        fn emit(&mut self, op: u64, w: &[u64]) -> bool {
            self.out.push((op, w.to_vec()));
            op == CLOSE
        }
        fn upload(&mut self, _w: &[u64]) {}
        fn external(&mut self, _w: &[u64], skip: bool) {
            self.out.push((EXTERNAL, vec![u64::from(skip)]));
        }
        fn span(&self, buffer: u64) -> Option<(u64, u64)> {
            self.spans.iter().find(|s| s.0 == buffer).map(|s| (s.1, s.2))
        }
    }

    fn rules() -> Rules {
        Rules {
            pipeline_ends_mask: true,
            reset_forgets: true,
            flush_at_actions: true,
            barrier_ends_copy: true,
            alias_check: true,
            copies: true,
        }
    }

    fn peep_with(stream: &[u64], rules: Rules, spans: &[(u64, u64, u64)], abandoned: bool) -> (Calls, (u64, bool)) {
        let mut sink = Rec { out: Vec::new(), spans: spans.to_vec() };
        let done = translate_peephole(&mut sink, stream, || abandoned, rules);
        (sink.out, done)
    }

    fn peep(stream: &[u64], rules: Rules, spans: &[(u64, u64, u64)]) -> Calls {
        peep_with(stream, rules, spans, false).0
    }

    const DRAW: u64 = Plain::DRAW as u64;
    const TABLE: u64 = Plain::GRAPHICS_TABLE as u64;
    const CTABLE: u64 = Plain::COMPUTE_TABLE as u64;
    const CONSTANT: u64 = Plain::GRAPHICS_CONSTANT as u64;

    fn draw(s: &mut Vec<u64>) {
        put(s, DRAW, &[3, 1, 0, 0]);
    }
    fn constants(s: &mut Vec<u64>, slot: u64, at: u64, values: &[u64]) {
        let mut w = vec![slot | at << 32, values.len() as u64];
        w.extend_from_slice(values);
        put(s, GRAPHICS_CONSTANTS, &w);
    }
    fn call(op: u64, w: &[u64]) -> (u64, Vec<u64>) {
        (op, w.to_vec())
    }

    /// Class A: a state call equal to the one before is left out, until a
    /// reset, and a pipeline bind ends the sample-mask override (GX-A27).
    #[test]
    fn peep_state_calls_equal_to_the_one_before_are_left_out() {
        let mut s = Vec::new();
        put(&mut s, OP_TOPOLOGY, &[4]);
        put(&mut s, VIEWPORTS, &[1, 10, 20, 30, 40, 50, 60]);
        put(&mut s, OP_TOPOLOGY, &[4]); // left out
        draw(&mut s);
        put(&mut s, OP_TOPOLOGY, &[4]); // left out, also over a draw
        put(&mut s, VIEWPORTS, &[1, 10, 20, 30, 40, 50, 60]); // left out
        put(&mut s, VIEWPORTS, &[1, 10, 20, 30, 40, 50, 61]); // one word differs
        put(&mut s, OP_STENCIL_REF, &[1]);
        put(&mut s, OP_STENCIL_REF, &[1]); // left out
        put(&mut s, OP_STENCIL_REF, &[2]);
        draw(&mut s);
        let got = peep(&s, rules(), &[]);
        let want = vec![
            call(OP_TOPOLOGY, &[4]),
            call(VIEWPORTS, &[1, 10, 20, 30, 40, 50, 60]),
            call(DRAW, &[3, 1, 0, 0]),
            call(VIEWPORTS, &[1, 10, 20, 30, 40, 50, 61]),
            call(OP_STENCIL_REF, &[1]),
            call(OP_STENCIL_REF, &[2]),
            call(DRAW, &[3, 1, 0, 0]),
        ];
        assert_eq!(got, want);
    }

    /// A reset ends what was set: the same call after it is made.
    #[test]
    fn peep_a_reset_forgets_what_was_set() {
        let mut s = Vec::new();
        put(&mut s, OP_TOPOLOGY, &[4]);
        put(&mut s, RESET, &[0]);
        put(&mut s, OP_TOPOLOGY, &[4]);
        put(&mut s, CLOSE, &[]);
        put(&mut s, OP_TOPOLOGY, &[4]);
        assert_eq!(peep(&s, rules(), &[]), written(&s));
        // Control: a window that keeps its memory across a reset leaves the
        // second one out, and the streams differ.
        let naive = Rules { reset_forgets: false, ..rules() };
        assert_ne!(peep(&s, naive, &[]), written(&s));
    }

    /// GX-A27: a graphics pipeline bind restores the pipeline's own sample
    /// mask, so the same mask set again afterwards is a change.
    #[test]
    fn peep_a_pipeline_bind_ends_the_sample_mask_override() {
        let mut s = Vec::new();
        put(&mut s, OP_SAMPLE_MASK, &[7]);
        put(&mut s, OP_SET_PIPELINE, &[9]);
        put(&mut s, OP_SAMPLE_MASK, &[7]);
        draw(&mut s);
        assert_eq!(peep(&s, rules(), &[]), written(&s));
        // Control: without the rule the second mask is left out.
        let naive = Rules { pipeline_ends_mask: false, ..rules() };
        assert_ne!(peep(&s, naive, &[]), written(&s));
        // Without a bind between, the equal mask is left out.
        let mut t = Vec::new();
        put(&mut t, OP_SAMPLE_MASK, &[7]);
        put(&mut t, OP_SAMPLE_MASK, &[7]);
        assert_eq!(peep(&t, rules(), &[]), vec![call(OP_SAMPLE_MASK, &[7])]);
    }

    /// Class B: a call that a later one writes over whole is left out; slots,
    /// kinds and ranges are told apart.
    #[test]
    fn peep_dead_writes_respect_slots_and_ranges() {
        // Same slot: the first is dead; another slot or the other pipe is not.
        let mut s = Vec::new();
        put(&mut s, TABLE, &[0, 100]);
        put(&mut s, TABLE, &[1, 101]);
        put(&mut s, CTABLE, &[0, 102]);
        put(&mut s, TABLE, &[0, 200]);
        draw(&mut s);
        assert_eq!(
            peep(&s, rules(), &[]),
            vec![call(TABLE, &[1, 101]), call(CTABLE, &[0, 102]), call(TABLE, &[0, 200]), call(DRAW, &[3, 1, 0, 0])]
        );
        // Constants: a later call that covers the range writes over the
        // earlier; one that does not, does not.
        let mut c = Vec::new();
        constants(&mut c, 0, 0, &[1, 2]);
        constants(&mut c, 0, 0, &[3, 4, 5, 6]);
        constants(&mut c, 0, 1, &[7]);
        draw(&mut c);
        let got = peep(&c, rules(), &[]);
        assert_eq!(got.len(), 3, "{got:?}"); // two constants calls and the draw
        assert_eq!(got[0].1[1], 4);
        assert_eq!(got[1].1[1], 1);
        // A single constant is a range of one.
        let mut one = Vec::new();
        put(&mut one, CONSTANT, &[2, 9, 3]);
        put(&mut one, CONSTANT, &[2, 8, 3]);
        put(&mut one, CONSTANT, &[2, 7, 4]);
        assert_eq!(peep(&one, rules(), &[]), vec![call(CONSTANT, &[2, 8, 3]), call(CONSTANT, &[2, 7, 4])]);
        // A table over constants of its slot writes them over; heaps, index
        // buffer and a covered range of vertex buffers likewise.
        let mut m = Vec::new();
        constants(&mut m, 3, 0, &[1]);
        put(&mut m, TABLE, &[3, 5]);
        put(&mut m, HEAPS, &[1, 11]);
        put(&mut m, HEAPS, &[1, 12]);
        put(&mut m, INDEX_BUFFER, &[0]);
        put(&mut m, INDEX_BUFFER, &[0]);
        put(&mut m, VERTEX_BUFFERS, &[1 << 32, 0]);
        put(&mut m, VERTEX_BUFFERS, &[2 << 32, 0]);
        put(&mut m, VERTEX_BUFFERS, &[1 | 2 << 32, 0]);
        draw(&mut m);
        let got = peep(&m, rules(), &[]);
        let ops: Vec<u64> = got.iter().map(|c| c.0).collect();
        assert_eq!(ops, vec![TABLE, HEAPS, INDEX_BUFFER, VERTEX_BUFFERS, VERTEX_BUFFERS, DRAW]);
        assert_eq!(got[1].1, vec![1, 12]);
        // (Starts 0..1, then 0..2: the first is covered; 1..3 is not.)
        assert_eq!(got[3].1[0], 2 << 32);
    }

    /// A table between two constants calls resets the slot's constants, so
    /// the older constants call is dead, but the table is not dropped (the
    /// newer call then starts a fresh constants root, not one that merges
    /// into what was there before).
    #[test]
    fn peep_a_table_between_constants_stays() {
        let mut s = Vec::new();
        constants(&mut s, 0, 0, &[1, 2, 3, 4]);
        put(&mut s, TABLE, &[0, 5]);
        constants(&mut s, 0, 0, &[9, 9]);
        draw(&mut s);
        let got = peep(&s, rules(), &[]);
        assert_eq!(got.iter().map(|c| c.0).collect::<Vec<_>>(), vec![TABLE, GRAPHICS_CONSTANTS, DRAW]);
        assert_eq!(got[1].1, vec![0, 2, 9, 9]);
        // Control: a window that also drops the table (as a constants call
        // "writes over" the slot) lets the older bytes of the root show.
        let mut t = Vec::new();
        put(&mut t, TABLE, &[0, 5]);
        constants(&mut t, 0, 0, &[9, 9]);
        draw(&mut t);
        assert_eq!(peep(&t, rules(), &[]), written(&t));
    }

    /// Nothing held is moved over an action: what is set before a draw is
    /// made before it, and what is set again after it is not a dead write.
    #[test]
    fn peep_held_calls_go_out_before_each_action() {
        let mut s = Vec::new();
        put(&mut s, TABLE, &[0, 1]);
        draw(&mut s);
        put(&mut s, TABLE, &[0, 2]);
        draw(&mut s);
        assert_eq!(peep(&s, rules(), &[]), written(&s));
        // Control: held to the end, the first table is "written over" and
        // the draw runs with the wrong one.
        let naive = Rules { flush_at_actions: false, ..rules() };
        assert_ne!(peep(&s, naive, &[]), written(&s));
    }

    /// Class C: an empty barrier is left out, one with barriers is not.
    #[test]
    fn peep_empty_barriers_are_left_out() {
        let mut s = Vec::new();
        put(&mut s, BARRIER, &[0]);
        put(&mut s, BARRIER_GROUPS, &[0]);
        put(&mut s, BARRIER, &[1, 5, 6, 7]);
        put(&mut s, BARRIER_GROUPS, &[2]);
        let got = peep(&s, rules(), &[]);
        assert_eq!(got, vec![call(BARRIER, &[1, 5, 6, 7]), call(BARRIER_GROUPS, &[2])]);
    }

    const COPY: u64 = Plain::COPY_BUFFER as u64;
    const MEMORY: u64 = Plain::COPY_MEMORY as u64;

    /// Class C: contiguous buffer copies join under the gates; each gate that
    /// does not hold leaves the calls as they were written.
    #[test]
    fn peep_contiguous_copies_join_under_their_gates() {
        let spans = [(1, 0x10000, 0x1000), (2, 0x20000, 0x1000), (3, 0x30000, 24)];
        let one = |dst, src, at: u64, len: u64| call(COPY, &[dst, at, src, at, len]);
        let mut s = Vec::new();
        put(&mut s, COPY, &[1, 0, 2, 0, 16]);
        put(&mut s, COPY, &[1, 16, 2, 16, 16]);
        put(&mut s, COPY, &[1, 32, 2, 32, 16]);
        assert_eq!(peep(&s, rules(), &spans), vec![one(1, 2, 0, 48)]);
        // Not contiguous on the source side.
        let mut g = Vec::new();
        put(&mut g, COPY, &[1, 0, 2, 0, 16]);
        put(&mut g, COPY, &[1, 16, 2, 64, 16]);
        assert_eq!(peep(&g, rules(), &spans), written(&g));
        // Another destination.
        let mut d = Vec::new();
        put(&mut d, COPY, &[1, 0, 2, 0, 16]);
        put(&mut d, COPY, &[3, 16, 2, 16, 16]);
        assert_eq!(peep(&d, rules(), &spans), written(&d));
        // The whole is outside the buffer (24 bytes), each piece inside.
        let mut o = Vec::new();
        put(&mut o, COPY, &[3, 0, 2, 0, 16]);
        put(&mut o, COPY, &[3, 16, 2, 16, 16]);
        assert_eq!(peep(&o, rules(), &spans), written(&o));
        // (Joined, and inside: 16 and 8 bytes.)
        let mut i = Vec::new();
        put(&mut i, COPY, &[3, 0, 2, 0, 16]);
        put(&mut i, COPY, &[3, 16, 2, 16, 8]);
        assert_eq!(peep(&i, rules(), &spans), vec![one(3, 2, 0, 24)]);
        // A buffer the sink knows nothing about.
        let mut u = Vec::new();
        put(&mut u, COPY, &[9, 0, 2, 0, 16]);
        put(&mut u, COPY, &[9, 16, 2, 16, 16]);
        assert_eq!(peep(&u, rules(), &spans), written(&u));
        // Memory copies: the same flags, contiguous, the cap.
        let mut m = Vec::new();
        put(&mut m, MEMORY, &[0x40000, 0x50000, 16, 1]);
        put(&mut m, MEMORY, &[0x40010, 0x50010, 16, 1]);
        put(&mut m, MEMORY, &[0x40020, 0x50020, 16, 2]);
        assert_eq!(peep(&m, rules(), &spans), vec![call(MEMORY, &[0x40000, 0x50000, 32, 1]), call(MEMORY, &[0x40020, 0x50020, 16, 2])]);
        // Off (`copies` false): every call is made.
        let off = Rules { copies: false, ..rules() };
        assert_eq!(peep(&s, off, &spans), written(&s));
        assert_eq!(peep(&m, off, &spans), written(&m));
    }

    /// Two resources whose memory overlaps: the pieces are apart, the joined
    /// ranges are not, so the calls are not joined.
    #[test]
    fn peep_copies_over_the_same_memory_are_not_joined() {
        // Resource 4 at 0x2000 and resource 5 at 0x2010: the source of the
        // first piece is the destination of the second.
        let spans = [(4, 0x2000, 0x100), (5, 0x2010, 0x100)];
        let mut s = Vec::new();
        put(&mut s, COPY, &[4, 0, 5, 0, 16]);
        put(&mut s, COPY, &[4, 16, 5, 16, 16]);
        assert_eq!(peep(&s, rules(), &spans), written(&s));
        // Control: without the look at the memory they are joined, and the
        // stream differs.
        let naive = Rules { alias_check: false, ..rules() };
        assert_ne!(peep(&s, naive, &spans), written(&s));
        // The same resource, ranges that meet.
        let mut t = Vec::new();
        put(&mut t, COPY, &[4, 0, 4, 16, 16]);
        put(&mut t, COPY, &[4, 16, 4, 32, 16]);
        assert_eq!(peep(&t, rules(), &spans), written(&t));
    }

    /// A barrier between two copies keeps them apart and in order.
    #[test]
    fn peep_a_barrier_ends_a_run_of_copies() {
        let spans = [(1, 0x10000, 0x1000), (2, 0x20000, 0x1000)];
        let mut s = Vec::new();
        put(&mut s, COPY, &[1, 0, 2, 0, 16]);
        put(&mut s, BARRIER, &[1, 5, 6, 7]);
        put(&mut s, COPY, &[1, 16, 2, 16, 16]);
        assert_eq!(peep(&s, rules(), &spans), written(&s));
        // Control: a window that lets a barrier by moves it before the copy.
        let naive = Rules { barrier_ends_copy: false, ..rules() };
        assert_ne!(peep(&s, naive, &spans), written(&s));
    }

    /// Work of ours, a reset and a close let go of what is held, in order; a
    /// recording let go of makes no call but those that must be made.
    #[test]
    fn peep_boundaries_flush_and_an_abandoned_recording_stops() {
        let mut s = Vec::new();
        put(&mut s, TABLE, &[0, 1]);
        put(&mut s, EXTERNAL, &[0]);
        put(&mut s, TABLE, &[0, 2]);
        put(&mut s, UPLOAD, &[0]);
        draw(&mut s);
        put(&mut s, TABLE, &[1, 3]);
        put(&mut s, CLOSE, &[]);
        let (got, (calls, closed)) = peep_with(&s, rules(), &[], false);
        assert_eq!((calls, closed), (7, true));
        assert_eq!(
            got,
            vec![
                call(TABLE, &[0, 1]),
                call(EXTERNAL, &[0]),
                call(TABLE, &[0, 2]),
                call(DRAW, &[3, 1, 0, 0]),
                call(TABLE, &[1, 3]),
                call(CLOSE, &[]),
            ]
        );
        // Let go of: the held and the later calls are dropped, the work of
        // ours is not run, the close is made.
        let mut t = Vec::new();
        put(&mut t, RESET, &[0]);
        put(&mut t, TABLE, &[0, 1]);
        put(&mut t, EXTERNAL, &[0]);
        draw(&mut t);
        put(&mut t, CLOSE, &[]);
        let (got, (_, closed)) = peep_with(&t, rules(), &[], true);
        assert!(closed);
        assert_eq!(got, vec![call(RESET, &[0]), call(EXTERNAL, &[1]), call(CLOSE, &[])]);
    }
}

#[cfg(all(test, feature="diagnostics"))]
mod coverage_wire_tests{
 use super::*;use super::super::coverage::{self,Mode};
 // This test touches only the explicitly selected WARP host. Exercise the actual
 // guest vtable -> front words -> translation -> same-back authority, across chunks.
 #[test]#[ignore="requires explicit WARP + VICTORY_THIN + coverage in a fresh process"]
 fn r14v_thin_cover_regression_clean_direct_not_rejected_merely_for_thin(){
  assert!(std::env::var("VICTORY_D3D12_WARP").as_deref()==Ok("1")&&wanted()&&super::super::coverage_on());
  let mut guest=super::super::boxed(0,std::ptr::null(),true);
  let a=std::ptr::from_mut(guest.as_mut()).cast_const().cast();front(a).begin(0,std::ptr::null());
  let mut g=super::super::boxed(0,std::ptr::null(),false);
  let back:This=std::ptr::from_mut(g.as_mut()).cast_const().cast();
  let foreign=crate::host::host().expect("WARP").new_list().unwrap();
  let h=||super::super::host_list(back).unwrap();
  let check=||coverage::in_draw(back,||coverage::scope(h(),0));
  let chunk=||{let w=std::mem::take(&mut front(a).words);assert!(!w.is_empty());translate(back,&w,||false);};
  // Open host list from creation; reset marker (as in back_list) must precede any proof.
  assert!(check().is_err());super::super::close(back);chunk();assert_eq!(check(),Ok(Mode::WholeThin));
  assert!(coverage::scope(h(),0).is_err());
  assert!(coverage::in_draw(back,||coverage::scope(&foreign,0)).is_err());
  assert!(coverage::in_draw(back,||coverage::in_draw(back,||coverage::in_draw(back,||coverage::scope(h(),0)))).is_err());
  type Query=extern "system" fn(This,This,u32,u32);
  let begin:Query=crate::object::slot(a,28*8);let end:Query=crate::object::slot(a,29*8);
  begin(a,a,0,5);assert_eq!(check(),Ok(Mode::WholeThin));chunk();assert_eq!(check(),Ok(Mode::TaggedRowsGuestQuery));
  end(a,a,0,5);chunk();assert_eq!(check(),Ok(Mode::WholeThin));end(a,a,2,0);chunk();assert_eq!(check(),Ok(Mode::WholeThin));
  end(a,a,1,8);chunk();assert!(check().is_err());
  let reset=||{super::super::close(back);front(a).begin(0,std::ptr::null());chunk();};
  reset();assert_eq!(check(),Ok(Mode::WholeThin));
  for (slot,reason) in [(31,"untracked_guest_predication"),(27,"untracked_guest_bundle"),(110,"unknown_list_op_or_scope")]{
   let op:extern "system" fn(This)->HRESULT=crate::object::slot(a,slot*8);let _=op(a);chunk();assert_eq!(check(),Err(reason));
   reset();
  }
  assert_eq!(coverage::in_draw(back,||coverage::scope(h(),16)),Err("external_native_work"));
  // External closures really execute in order on the translating host and taint its draw state.
  let w:super::super::External=Box::new(|_|false);front(a).put(EXTERNAL,&[Box::into_raw(Box::new(w))as u64]);chunk();
  super::super::with_state(back,|h,s|assert_eq!(coverage::in_draw(back,||coverage::scope(h,s.coverage_taint)),Err("external_native_work")));
  reset();g.kind=1;assert_eq!(check(),Err("guest_not_DIRECT_back"));g.kind=0;assert_eq!(check(),Ok(Mode::WholeThin));
  println!("WARP host: actual front before/after translation, clean/active/balanced/malformed/reset, missing slots, external, foreign and nested lists passed");
 }
}
