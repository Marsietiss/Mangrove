//! What goes up to copies in the card's memory goes up as it was when its
//! submission was prepared (`VICTORY_SEND_OWN`, on by default; `0`: as
//! before).
//!
//! The sends were copies out of the copies' CPU sides, which the card makes
//! when it comes to the submission. By then later submissions are prepared
//! (two frames of them with `VICTORY_RELAY`), and their refreshes have
//! written the same CPU sides: the earlier submission's shaders then read a
//! later one's bytes. For what the title's CPU writes that is as on the
//! console (it does not write what the card still reads). But the title's
//! own buffer copies are commands in its lists, and those are done by us
//! when a submission is prepared: "a value to a buffer, a draw that reads
//! it" in one submission and the same with another value in the next is
//! ordinary, and both draws read the second value.
//!
//! So each submission's bytes are taken out of the CPU sides into memory of
//! the submission's own when they are taken from the dirty lists, and the
//! card copies them from there. Runs of a few words, which a refresh that
//! sends only what changed makes many of, go as pairs of offset and value,
//! stored by one dispatch per copy; the others as a copy each.

use super::*;
use crate::shadow::Shadow;

pub(super) fn own() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SEND_OWN").is_none_or(|v| v != "0"))
}

/// Runs up to this many bytes go as pairs.
const SHORT: usize = 256;

/// Whether a run of `len` bytes at offset `at` of a copy goes as pairs.
fn short(at: usize, len: usize) -> bool {
    len <= SHORT && at.is_multiple_of(4) && len.is_multiple_of(4)
}

/// Whether a run of `len` bytes at offset `at` of a copy in the card's memory
/// is no copy command of its own, but pairs of one dispatch.
pub(crate) fn goes_as_words(at: usize, len: usize) -> bool {
    own() && short(at, len)
}

/// Whether the title's bytes that go in under flights' writes
/// (`Shadow::merge_under_writes`) go in by whole words
/// (`VICTORY_UNDER_WORDS=0`: by the bytes that changed, as before).
///
/// By bytes nearly every run (a float's three low bytes) was a copy command
/// of its own, and a submission with more than 4,096 of them stood until the
/// flights had landed: 4 to 14 ms of a steady frame (session play-1125-0203:
/// "more changed runs than a submission sends up"), for some 20 KB. Whole
/// words are pairs of one dispatch, and are not counted.
///
/// A word is taken to be the title's or the shaders', not shared: where the
/// title changed a byte of a word of which a flight's shader writes another
/// byte, that byte is as it was before the flight. The landing rests on the
/// same ([`crate::shadow::exact_back`]).
pub(crate) fn words_under() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| own() && std::env::var_os("VICTORY_UNDER_WORDS").is_none_or(|v| v != "0"))
}

const SCATTER: &str = r#"
#define RS "RootConstants(num32BitConstants=2, b0), SRV(t0), UAV(u0)"
cbuffer Part : register(b0) { uint at; uint count; };
ByteAddressBuffer pairs : register(t0);
RWByteAddressBuffer card : register(u0);
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= count) return;
    uint2 p = pairs.Load2(at + id.x * 8u);
    card.Store(p.x, p.y);
}
"#;

struct Pass {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

fn pass(host: &Host) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let code = compile(SCATTER, windows::core::s!("main"), windows::core::s!("cs_5_1")).ok()?;
        // SAFETY: the code lives through the calls; the root signature is
        // inside it.
        unsafe {
            let root: ID3D12RootSignature = crate::pipeline::create_root_signature(&host.device, &code, "send").ok()?;
            let pso: ID3D12PipelineState = host
                .device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: code.as_ptr().cast(),
                        BytecodeLength: code.len(),
                    },
                    ..Default::default()
                })
                .ok()?;
            name(&pso, || "victory: changed words sent to the card".into());
            Some(Pass { root, pso })
        }
    })
    .as_ref()
}

/// Memory a submission's sends come from, mapped.
pub(super) struct Memory {
    buffer: ID3D12Resource,
    data: usize,
    size: u64,
}

// SAFETY: a D3D12 object (free-threaded) and its mapping, with one owner.
unsafe impl Send for Memory {}

/// What submissions that have run gave back.
static SPARE: Mutex<Vec<Memory>> = Mutex::new(Vec::new());

/// At most this much is kept (of the card's memory, with [`on_card`]).
fn kept() -> u64 {
    if on_card() { 256 << 20 } else { 768 << 20 }
}

/// (buffers, bytes) kept now.
pub(super) fn spare_held() -> [u64; 2] {
    let spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
    [spare.len() as u64, spare.iter().map(|m| m.size).sum()]
}

/// Whether the memory lies in the card's memory, written by the CPU through
/// the bus (`VICTORY_SEND_BAR=1`): the copies on the card's drawing queue, which
/// nothing overlaps, then cross no bus. In a captured frame they took 5.4 ms of
/// the card's 30 (342 copies), and take 0.4 this way; but filling it takes the
/// submitting thread 8-9 ms a frame instead of 3 (73-93 MB, run card-3 against
/// card-1), so it is a loss while the card waits for that thread: off by
/// default.
fn on_card() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SEND_BAR").is_some_and(|v| v == "1"))
}

fn memory(host: &Host, size: u64) -> Option<Memory> {
    {
        let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
        let fit = spare.iter().enumerate().filter(|(_, m)| m.size >= size).min_by_key(|(_, m)| m.size).map(|(i, _)| i);
        if let Some(i) = fit {
            return Some(spare.swap_remove(i));
        }
    }
    // By doubles, so that the next of about this size finds it: what
    // submissions send differs from frame to frame.
    let size = size.max(8 << 20).next_power_of_two();
    let mapped = if on_card() { host.mapped_card_buffer(size, false) } else { None };
    let (buffer, data) = match mapped {
        Some(made) => made,
        None => {
            // Same shared-memory gate as list scratch: trim idle bytes first, count the new ones.
            host.ensure_shared_room(size, None);
            let made = host.upload_buffer(size)?;
            crate::shared::note(crate::shared::Site::Other, size);
            made
        }
    };
    name(&buffer, || "bytes a submission sends up".into());
    Some(Memory {
        buffer,
        data: data as usize,
        size,
    })
}

/// The submission has run.
pub(super) fn give_back(memory: Memory) {
    let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
    spare.push(memory);
    spare.sort_by_key(|m| std::cmp::Reverse(m.size));
    while spare.iter().map(|m| m.size).sum::<u64>() > kept() {
        spare.remove(0);
    }
}

/// Since the last frame-rate line: bytes copied, runs copied, words stored,
/// microseconds of taking them out of the CPU sides.
pub(super) static STATS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// One copy's sends: ranges copied (offset in the copy, in the memory,
/// bytes), and its pairs (where in the memory, how many).
#[cfg_attr(test, derive(Debug, PartialEq))]
struct Copy {
    runs: Vec<(usize, u64, usize)>,
    pairs: (u64, u32),
}

/// Where a submission's bytes are taken to.
pub(super) struct Own {
    #[cfg(feature="diagnostics")] probe: Option<Box<crate::instance_writer::transfer::Probe>>,
    memory: Memory,
    copies: Vec<Copy>,
}

/// Whether a submission's sends are copied out on several threads from
/// [`WIDE_FROM`] bytes on (`VICTORY_SEND_WIDE=1`, or `VICTORY_CPU_CARD=1`;
/// off by default: from 4 MiB, as every [`crate::shadow::copy_all`]).
///
/// Taking them out was 2.2-2.3 ms a frame of the submitting thread in the
/// heavy scenes, 45-48 MB in some 300 copies over 37 submissions (run
/// P3-AB1): about a megabyte and a half a submission, so nearly all of it
/// one copy after another on that thread.
///
/// Run CC1 (the umbrella's A/B): no change at all (2.30 ms either way), so
/// it is not under `VICTORY_CPU_CARD`; `TAKE_NS` says where the time goes.
fn send_wide() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_SEND_WIDE").is_ok_and(|v| v.trim() == "1"))
}

/// Since the last frame-rate line, nanoseconds of [`take`]: finding room
/// for the sends, storing the pairs, copying the runs.
pub(super) static TAKE_NS: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// With [`send_wide`]: the bytes from which the copies are spread.
const WIDE_FROM: usize = 256 << 10;

/// Runs whose pairs are one piece of work.
const RUNS_AT_A_TIME: usize = 4096;

/// One copy's part of what a submission sends up, in one pass over its
/// `ranges` (TaynanGT/Vice-Tay#286 a9b49046): the runs copied get their
/// places in the memory from `at` on and the pairs come behind them (`at`
/// is moved past both), and the pieces of work that store the pairs (their
/// ranges, where in the memory their pairs begin, as offsets).
fn laid_out<'a>(ranges: &'a [(usize, usize)], at: &mut u64) -> (Copy, Vec<(&'a [(usize, usize)], usize)>) {
    let mut runs = Vec::new();
    // (80,000 runs of some words a frame: in pieces of work. Each with the
    // words of the pieces before it, until the pairs' place is known.)
    let mut pieces = Vec::new();
    let (mut words, mut before) = (0, 0);
    for piece in ranges.chunks(RUNS_AT_A_TIME) {
        for &(a, b) in piece {
            // Runs of whole words of the copy: only those are pairs. (A byte
            // beside them in a word may be the card's.)
            if short(a, b - a) {
                words += (b - a) / 4;
            } else {
                runs.push((a, *at, b - a));
                *at += ((b - a) as u64).next_multiple_of(16);
            }
        }
        if words > before {
            pieces.push((piece, before));
            before = words;
        }
    }
    let pairs = *at;
    for piece in &mut pieces {
        piece.1 = pairs as usize + piece.1 * 8;
    }
    *at += (words as u64 * 8).next_multiple_of(16);
    (Copy { runs, pairs: (pairs, words as u32) }, pieces)
}

/// Takes what `dirty` sends up out of the CPU sides.
/// Target bytes per parallel `memcpy` job when filling upload memory
/// (`VICTORY_SEND_OVERLAP`).
const MOVE_CHUNK_BYTES: usize = 256 << 10;

/// Splits large `(src, dst, len)` copies into slices of at most `chunk_bytes`
/// and groups small adjacent copies into ranges of roughly `chunk_bytes`.
/// After trustno1-coder/VIctory-NVIDIA#1403.
fn chunk_moves(raw: &[(usize, usize, usize)], chunk_bytes: usize) -> (Vec<(usize, usize, usize)>, Vec<std::ops::Range<usize>>) {
    let chunk_bytes = chunk_bytes.max(1);
    let mut flat = Vec::with_capacity(raw.len());
    let mut chunks = Vec::new();
    let mut start = 0usize;
    let mut acc = 0usize;
    for &(src, dst, len) in raw {
        let mut off = 0usize;
        while off < len {
            let take = (len - off).min(chunk_bytes);
            if acc > 0 && acc + take > chunk_bytes {
                chunks.push(start..flat.len());
                start = flat.len();
                acc = 0;
            }
            flat.push((src + off, dst + off, take));
            acc += take;
            off += take;
            if acc >= chunk_bytes {
                chunks.push(start..flat.len());
                start = flat.len();
                acc = 0;
            }
        }
    }
    if start < flat.len() {
        chunks.push(start..flat.len());
    }
    (flat, chunks)
}

/// Upload memory and copy/scatter layout prepared before the bytes are
/// stored. `own()`'s D3D12 buffer and offsets are final, so the lists that
/// copy from it can be recorded while other threads fill disjoint ranges
/// of the memory with [`Prepared::run_job`] (`VICTORY_SEND_OVERLAP`).
pub(super) struct Prepared<'a> {
    own: Own,
    work: Vec<(usize, &'a [(usize, usize)], usize)>,
    moves: Vec<(usize, usize, usize)>,
    move_chunks: Vec<std::ops::Range<usize>>,
    began: std::time::Instant,
}

impl Prepared<'_> {
    pub(super) fn own(&self) -> &Own {
        &self.own
    }

    /// Independent jobs: the pair stores, then the copy chunks.
    pub(super) fn job_count(&self) -> usize {
        self.work.len() + self.move_chunks.len()
    }

    pub(super) fn elapsed_us(&self) -> u64 {
        self.began.elapsed().as_micros() as u64
    }

    /// One piece of pair stores into the memory.
    fn run_work(&self, index: usize) {
        let short = |&(a, b): &(usize, usize)| short(a, b - a);
        let (from, ranges, to) = self.work[index];
        let mut to = to as *mut [u32; 2];
        for &(a, b) in ranges.iter().filter(|r| short(r)) {
            for offset in (a..b).step_by(4) {
                // SAFETY: inside the copy's mapping (its CPU side, which
                // the thread that asked, and waits, alone writes in these
                // ranges) and inside the memory, which has room for every
                // pair, a piece of work's behind the last one's.
                unsafe {
                    let word = ((from + offset) as *const u32).read_unaligned();
                    to.write([offset as u32, word]);
                    to = to.add(1);
                }
            }
        }
    }

    /// Executes one independent scatter or memcpy chunk into the memory.
    pub(super) fn run_job(&self, index: usize) {
        if index < self.work.len() {
            return self.run_work(index);
        }
        let chunk = &self.move_chunks[index - self.work.len()];
        for &(src, dst, len) in &self.moves[chunk.clone()] {
            // SAFETY: disjoint ranges of live CPU-side shadow memory and upload memory.
            unsafe { std::ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, len) };
        }
    }

    pub(super) fn finish(self, elapsed_us: u64) -> Own {
        STATS[3].fetch_add(elapsed_us, Ordering::Relaxed);
        self.own
    }
}

/// Computes the upload layout and gets the memory, without copying bytes
/// yet. `chunked`: the copies in 256 KiB jobs ([`Prepared::run_job`]), else
/// whole, for [`take`].
pub(super) fn prepare<'a>(
    host: &Host,
    dirty: &'a [(std::sync::Arc<Shadow>, crate::shadow::DirtyRanges)],
    chunked: bool,
) -> Option<Prepared<'a>> {
    let began = std::time::Instant::now();
    pass(host)?;
    // Runs of whole words of the copy: only those are pairs. (A byte beside
    // them in a word may be the card's.)
    let short = |&(a, b): &(usize, usize)| short(a, b - a);
    let one_pass = crate::perf::send_one_pass();
    let mut at = 0u64;
    let mut copies = Vec::with_capacity(dirty.len());
    // With [`crate::perf::send_one_pass`]: the pieces of work, their pairs'
    // places as offsets into the memory (made once its size is known).
    let mut laid: Vec<(usize, &[(usize, usize)], usize)> = Vec::new();
    for (shadow, ranges) in dirty {
        if one_pass {
            let (copy, pieces) = laid_out(ranges, &mut at);
            let from = shadow.card_data() as usize;
            laid.extend(pieces.into_iter().map(|(ranges, to)| (from, ranges, to)));
            copies.push(copy);
            continue;
        }
        let mut runs = Vec::new();
        let mut words = 0usize;
        for &(a, b) in ranges.iter() {
            let len = b - a;
            if short(&(a, b)) {
                words += len / 4;
            } else {
                runs.push((a, at, len));
                at += (len as u64).next_multiple_of(16);
            }
        }
        copies.push(Copy { runs, pairs: (at, words as u32) });
        at += (words as u64 * 8).next_multiple_of(16);
    }
    if at == 0 {
        return None;
    }
    let roomed = std::time::Instant::now();
    let memory = memory(host, at)?;
    TAKE_NS[0].fetch_add(roomed.elapsed().as_nanos() as u64, Ordering::Relaxed);
    let mut moves: Vec<(usize, usize, usize)> = Vec::with_capacity(copies.iter().map(|c| c.runs.len()).sum());
    let mut work: Vec<(usize, &'a [(usize, usize)], usize)> = Vec::new();
    if one_pass {
        work = laid.into_iter().map(|(from, ranges, to)| (from, ranges, memory.data + to)).collect();
    }
    for ((shadow, ranges), copy) in dirty.iter().zip(&copies) {
        let from = shadow.card_data() as usize;
        moves.extend(copy.runs.iter().map(|&(a, to, n)| (from + a, memory.data + to as usize, n)));
        if one_pass {
            continue;
        }
        // (80,000 runs of some words a frame: in pieces of work.)
        let mut to = memory.data + copy.pairs.0 as usize;
        for ranges in ranges.chunks(RUNS_AT_A_TIME) {
            let words: usize = ranges.iter().filter(|r| short(r)).map(|r| (r.1 - r.0) / 4).sum();
            if words > 0 {
                work.push((from, ranges, to));
                to += words * 8;
            }
        }
    }
    STATS[0].fetch_add(moves.iter().map(|m| m.2 as u64).sum(), Ordering::Relaxed);
    STATS[1].fetch_add(moves.len() as u64, Ordering::Relaxed);
    STATS[2].fetch_add(copies.iter().map(|c| u64::from(c.pairs.1)).sum(), Ordering::Relaxed);
    let (moves, move_chunks) = if chunked { chunk_moves(&moves, MOVE_CHUNK_BYTES) } else { (moves, Vec::new()) };
    Some(Prepared { own: Own { memory, copies, #[cfg(feature="diagnostics")] probe:crate::instance_writer::transfer::prepare(dirty) }, work, moves, move_chunks, began })
}

/// Takes what `dirty` sends up out of the CPU sides.
pub(super) fn take(host: &Host, dirty: &[(std::sync::Arc<Shadow>, crate::shadow::DirtyRanges)]) -> Option<Own> {
    let prepared = prepare(host, dirty, false)?;
    let paired = std::time::Instant::now();
    crate::land::each_under(prepared.work.len(), &|i| prepared.run_work(i));
    TAKE_NS[1].fetch_add(paired.elapsed().as_nanos() as u64, Ordering::Relaxed);
    let copying = std::time::Instant::now();
    let Prepared { own, moves, began, .. } = prepared;
    if send_wide() {
        crate::shadow::copy_all_from(moves, WIDE_FROM);
    } else {
        crate::shadow::copy_all(moves);
    }
    TAKE_NS[2].fetch_add(copying.elapsed().as_nanos() as u64, Ordering::Relaxed);
    STATS[3].fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
    Some(own)
}

impl Own {
    /// Records the sends into `list`; the copies that `looked` says are in
    /// `COPY_DEST`, the others in the common state. Those with a "before" are
    /// left readable by compute shaders.
    ///
    /// # Safety
    /// An open list of ours, whose compute state is set anew behind this.
    pub(super) unsafe fn record(
        &self,
        host: &Host,
        list: &ID3D12GraphicsCommandList,
        dirty: &[(std::sync::Arc<Shadow>, crate::shadow::DirtyRanges)],
        looked: impl Fn(&Shadow) -> bool,
    ) {
        #[cfg(feature="diagnostics")]
        if let Some(p)=&self.probe{p.list.store(list.as_raw() as usize,Ordering::Release)}
        let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        let write = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let dest = D3D12_RESOURCE_STATE_COPY_DEST;
        let (mut first, mut last) = (Vec::new(), Vec::new());
        for ((shadow, _), copy) in dirty.iter().zip(&self.copies) {
            for &(a, from, n) in &copy.runs {
                // SAFETY: the caller's; live buffers, ranges inside them.
                unsafe { list.CopyBufferRegion(&shadow.buffer, a as u64, &self.memory.buffer, from, n as u64) };
            }
            let mut state = (looked(shadow) || !copy.runs.is_empty()).then_some(dest);
            if copy.pairs.1 > 0 {
                if let Some(was) = state {
                    first.push(transition(&shadow.buffer, was, write));
                }
                state = Some(write);
            }
            let hashed = shadow.card_sides().is_some_and(|(_, before, _)| before.is_some());
            if let Some(was) = state
                && hashed
                && (!copy.runs.is_empty() || copy.pairs.1 > 0)
            {
                last.push(transition(&shadow.buffer, was, read));
            }
        }
        // SAFETY: the caller's; live objects.
        unsafe {
            if !first.is_empty() {
                list.ResourceBarrier(&first);
            }
            if let Some(pass) = pass(host)
                && self.copies.iter().any(|c| c.pairs.1 > 0)
            {
                list.SetComputeRootSignature(&pass.root);
                list.SetPipelineState(&pass.pso);
                list.SetComputeRootShaderResourceView(1, self.memory.buffer.GetGPUVirtualAddress());
                for ((shadow, _), copy) in dirty.iter().zip(&self.copies).filter(|(_, c)| c.pairs.1 > 0) {
                    list.SetComputeRootUnorderedAccessView(2, shadow.buffer.GetGPUVirtualAddress());
                    const MOST: u32 = 64 * D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION;
                    let (at, words) = copy.pairs;
                    let mut done = 0;
                    while done < words {
                        let n = (words - done).min(MOST);
                        let constants = [at as u32 + done * 8, n];
                        list.SetComputeRoot32BitConstants(0, 2, constants.as_ptr().cast(), 0);
                        list.Dispatch(n.div_ceil(64), 1, 1);
                        #[cfg(feature="diagnostics")]
                        if let Some(p)=&self.probe{p.scatter.store(true,Ordering::Release)}
                        done += n;
                    }
                }
            }
            if !last.is_empty() {
                list.ResourceBarrier(&last);
            }
        }
    }

    /// Called only after the real prelude was closed and enqueued and all owned-upload jobs joined.
    #[cfg(feature="diagnostics")]
    pub(super) fn transfer_batch(&self,prelude:usize,dirty:&[(std::sync::Arc<Shadow>, crate::shadow::DirtyRanges)])->Option<std::sync::Arc<crate::instance_writer::transfer::Batch>>{
        use crate::instance_writer::transfer::{Row,Batch,words};
        let p=self.probe.as_ref()?;if prelude==0||p.list.load(Ordering::Acquire)!=prelude||self.copies.len()!=dirty.len(){return None}
        let mut rows=Vec::new();for seed in &p.seeds{
          let(id,native,off)=seed.key();let mut matched=dirty.iter().zip(&self.copies).filter(|((s,_),_)|s.id()==id&&s.buffer.as_raw()as usize==native);
          let Some(((_,ranges),c))=matched.next()else{continue};let words=if matched.next().is_some(){Err("multiple_dirty_entries_for_view")}else{
           words::gather(off,&c.runs,ranges,c.pairs,p.scatter.load(Ordering::Acquire),|i|{
             if i.checked_add(4)?>self.memory.size||self.memory.data==0{return None}
             let ptr=self.memory.data.checked_add(usize::try_from(i).ok()?)? as *const u32;
             // Owned immutable upload, finished on all workers. Only the 24 intersecting words and their pair destinations.
             Some(u32::from_le(unsafe{ptr.read_unaligned()}))
           })};
          rows.push(Row{seed:seed.clone(),words,prelude,upload:self.memory.buffer.as_raw()as usize});
        }Some(std::sync::Arc::new(Batch{rows,_lease:p.lease.clone()}))
    }
    /// The memory, to be kept until the submission has run.
    pub(super) fn memory(self) -> Memory {
        self.memory
    }
}

#[cfg(test)]
mod tests {
    use super::{RUNS_AT_A_TIME, chunk_moves, laid_out, short};

    /// The places of a copy's runs and pairs as three passes over its ranges
    /// gave them: the runs, the pairs' place and number, the pieces of work
    /// (first range, ranges, where their pairs begin), and the end.
    #[allow(clippy::type_complexity)]
    fn in_three_passes(
        ranges: &[(usize, usize)],
        mut at: u64,
    ) -> (Vec<(usize, u64, usize)>, (u64, u32), Vec<(usize, usize, usize)>, u64) {
        let short = |&(a, b): &(usize, usize)| short(a, b - a);
        let mut runs = Vec::new();
        for &(a, b) in ranges.iter().filter(|r| !short(r)) {
            runs.push((a, at, b - a));
            at += ((b - a) as u64).next_multiple_of(16);
        }
        let words: usize = ranges.iter().filter(|r| short(r)).map(|r| (r.1 - r.0) / 4).sum();
        let pairs = (at, words as u32);
        let mut pieces = Vec::new();
        let mut to = at as usize;
        for (index, piece) in ranges.chunks(RUNS_AT_A_TIME).enumerate() {
            let words: usize = piece.iter().filter(|r| short(r)).map(|r| (r.1 - r.0) / 4).sum();
            if words > 0 {
                pieces.push((index * RUNS_AT_A_TIME, piece.len(), to));
                to += words * 8;
            }
        }
        (runs, pairs, pieces, at + (words as u64 * 8).next_multiple_of(16))
    }

    /// One pass lays a copy's runs and pairs out as the three did: copies of
    /// no range, of one piece of work and of several, with pieces that hold
    /// no pair, and one behind the other in the memory.
    #[test]
    fn one_pass_lays_out_what_three_did() {
        let mut seed = 2026u32;
        let mut random = move |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) % n
        };
        let mut at = 0u64;
        let (mut pairs_seen, mut runs_seen, mut several) = (0, 0, 0);
        for count in [0, 1, 7, RUNS_AT_A_TIME - 1, RUNS_AT_A_TIME, RUNS_AT_A_TIME + 1, 3 * RUNS_AT_A_TIME + 5] {
            for long_piece in [false, true] {
                let mut next = 0usize;
                let ranges: Vec<(usize, usize)> = (0..count)
                    .map(|i| {
                        // A piece of work of long runs only, in one of the two.
                        let long = long_piece && i / RUNS_AT_A_TIME == 1;
                        let len = match random(8) {
                            _ if long => 260 + random(900) as usize,
                            0 => 257 + random(4000) as usize,
                            1 => 1 + random(255) as usize,
                            _ => 4 * (1 + random(64) as usize),
                        };
                        let from = next + random(3) as usize * if random(4) == 0 { 1 } else { 4 };
                        next = from + len;
                        (from, next)
                    })
                    .collect();
                let (runs, pairs, pieces, end) = in_three_passes(&ranges, at);
                let (copy, work) = laid_out(&ranges, &mut at);
                assert_eq!(copy, super::Copy { runs: runs.clone(), pairs });
                assert_eq!(copy.runs, runs);
                assert_eq!(copy.pairs, pairs);
                let work: Vec<(usize, usize, usize)> = work
                    .iter()
                    .map(|&(piece, to)| {
                        // SAFETY: `piece` is a sub-slice of `ranges`.
                        let first = unsafe { piece.as_ptr().offset_from(ranges.as_ptr()) } as usize;
                        (first, piece.len(), to)
                    })
                    .collect();
                assert_eq!(work, pieces);
                assert_eq!(at, end);
                pairs_seen += pairs.1;
                runs_seen += runs.len();
                several += usize::from(pieces.len() > 1);
            }
        }
        assert!(pairs_seen > 0 && runs_seen > 0 && several > 0);
    }
    /// Chunked copies cover exactly the bytes of the whole ones, each chunk
    /// group within the limit unless one copy piece alone is.
    #[test]
    fn chunk_moves_copy_what_whole_copies_did() {
        let raw = vec![(1000, 2000, 600), (3000, 4000, 100), (5000, 6000, 120), (7000, 8000, 90)];
        let (flat, chunks) = chunk_moves(&raw, 256);
        assert_eq!(chunks, vec![0..1, 1..2, 2..4, 4..6]);
        let src: Vec<u8> = (0..10_000u32).map(|i| (i * 7 + 3) as u8).collect();
        let (mut whole, mut parts) = (vec![0u8; 10_000], vec![0u8; 10_000]);
        for &(a, b, n) in &raw {
            whole[b..b + n].copy_from_slice(&src[a..a + n]);
        }
        for chunk in &chunks {
            for &(a, b, n) in &flat[chunk.clone()] {
                parts[b..b + n].copy_from_slice(&src[a..a + n]);
            }
        }
        assert_eq!(whole, parts);
        assert_eq!(chunk_moves(&[], 256).1.len(), 0);
        assert_eq!(chunk_moves(&[(0, 0, 0)], 256).1.len(), 0);
    }
}
