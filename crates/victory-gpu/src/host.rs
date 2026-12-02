//! The host GPU: one D3D12 device and direct queue (decision 0007), and a
//! window to present on.
//!
//! shortcut: every submission is waited for, so CPU and GPU never overlap
//! (unless `VICTORY_LATE_WAIT=1`, see [`late`]);
//! overlap them with per-submission fences once more than clears run.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, PCWSTR, w};

use crate::perf::Live;

/// Resource states without the console's own bits (compression hints from
/// bit 25 up), which the host rejects.
pub(crate) fn pc_state(state: u32) -> u32 {
    state & 0x01ff_ffff
}

/// A console state as a host texture state: PC bits only, and none of the
/// buffer-only ones the console allows on textures (vertex, constant and
/// index buffer, stream out, indirect arguments, as in "generic read").
pub(crate) fn texture_state(state: u32) -> u32 {
    const BUFFER_ONLY: u32 = 0x1 | 0x2 | 0x100 | 0x200;
    pc_state(state) & !BUFFER_ONLY
}

/// Render target views live only until their command is recorded, so a
/// ring of host descriptors is enough.
const RTV_RING: u32 = 1024;

pub(crate) struct Host {
    pub(crate) device: ID3D12Device,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    /// The last value signalled on `fence`, behind the submission lock.
    submitted: Mutex<u64>,
    event: HANDLE,
    rtvs: ID3D12DescriptorHeap,
    rtv_cpu: usize,
    rtv_size: u32,
    /// A ring of depth views, used as `rtvs`.
    dsvs: ID3D12DescriptorHeap,
    dsv_cpu: usize,
    dsv_size: u32,
    next_dsv: AtomicU32,
    /// With `VICTORY_D3D12_DEBUG` set (diagnostics builds): the debug
    /// layer's messages.
    messages: Option<ID3D12InfoQueue>,
    next_rtv: AtomicU32,
    presenter: Mutex<Option<Presenter>>,
    title_stock: title_stock::Stock,
    /// The adapter the device is on, for its memory budget
    /// ([`Host::video_memory`]); `None` if the system does not name it.
    adapter: Option<IDXGIAdapter3>,
    /// 1-descriptor shader-visible fallback heaps bound when a command list
    /// omits a view or sampler heap while using directly-indexed root signatures.
    fallback_view: OnceLock<Option<ID3D12DescriptorHeap>>,
    fallback_sampler: OnceLock<Option<ID3D12DescriptorHeap>>,
}

// SAFETY: D3D12 devices, queues, fences and descriptor heaps are
// free-threaded; the event handle is only waited on under `submitted`.
unsafe impl Send for Host {}
// SAFETY: as above.
unsafe impl Sync for Host {}

/// Host objects the title let go of while a submission may still use them
/// (a texture its descriptors name, a descriptor slot's old resource), by
/// the submission count they wait for. The title's descriptor writes and
/// releases reach the host at once, from its own threads, while the host
/// runs a submission: freeing there is a GPU page fault on the freed
/// texture (a device hang).
const RETIRED_SHARDS: usize = 64;
static RETIRED: [Mutex<std::collections::VecDeque<(u64, Retired)>>; RETIRED_SHARDS] =
    [const { Mutex::new(std::collections::VecDeque::new()) }; RETIRED_SHARDS];
/// The oldest submission number in each [`RETIRED`] shard, or `u64::MAX`
/// when it is empty: written under the shard's lock when it changes, read
/// without the lock by `bury` (`VICTORY_LOCK_TRIM`), which then leaves a
/// shard whose oldest entry has not finished yet alone. Cache-line padded so
/// neighbouring shards' watermarks never share a line.
#[repr(align(64))]
struct RetiredOldest(std::sync::atomic::AtomicU64);
static RETIRED_OLDEST: [RetiredOldest; RETIRED_SHARDS] =
    [const { RetiredOldest(std::sync::atomic::AtomicU64::new(u64::MAX)) }; RETIRED_SHARDS];
static RETIRED_NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// [`RETIRED_OLDEST`]`[shard]` from `queue`, its oldest entry (or none): the
/// caller holds the shard's lock, so the value it stores is the queue's.
fn note_retired_oldest(shard: usize, queue: &std::collections::VecDeque<(u64, Retired)>) {
    let oldest = queue.front().map_or(u64::MAX, |(at, _)| *at);
    RETIRED_OLDEST[shard].0.store(oldest, Ordering::Release);
}
/// Submissions started and finished (waited for).
static STARTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static FINISHED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A retired object, dropped on whatever thread finishes the submission.
#[allow(dead_code)]
enum Retired {
    Any(Box<dyn std::any::Any>),
    /// What a descriptor slot showed: 20,000 a frame, without a box each.
    Resource(ID3D12Resource),
}
// SAFETY: what is retired is D3D12 objects (free-threaded) and the
// reference-counted wrappers holding them, dropped once.
unsafe impl Send for Retired {}

/// Milliseconds since the first call.
pub(crate) fn now_ms() -> u64 {
    static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

/// [`now_ms`] to the system's tick (16 ms): a few nanoseconds, where the
/// performance counter's are 25. For what is noted tens of thousands of
/// times a frame and read in tenths of a second.
pub(crate) fn coarse_ms() -> u64 {
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    // The same beginning as `now_ms`.
    static BEGAN: OnceLock<u64> = OnceLock::new();
    // SAFETY: a plain query.
    let now = unsafe { GetTickCount64() };
    now.saturating_sub(*BEGAN.get_or_init(|| now.saturating_sub(now_ms())))
}

/// This moment, for telling later how long ago it was ([`long_ago`]): the
/// frames begun so far (high half, `crate::frame::current`) and tenths of a
/// second since the start. Host copies of title memory, staging buffers and
/// host textures note when they were last used with it.
pub(crate) fn moment() -> u64 {
    (crate::frame::current() << 32) | ((coarse_ms() / 100) & 0xffff_ffff)
}

/// Whether `moment` lies at least `ms` milliseconds and `frames` frames
/// back. Both: at seconds per frame, what every frame uses is not touched
/// for seconds, and at many frames per second not for many frames. (A title
/// that never waits for frames has no frame count: nothing is then idle.)
pub(crate) fn long_ago(moment: u64, ms: u64, frames: u64) -> bool {
    let now = self::moment();
    let tenths = (now & 0xffff_ffff).saturating_sub(moment & 0xffff_ffff);
    (now >> 32).saturating_sub(moment >> 32) >= frames && tenths * 100 >= ms
}

/// Available physical RAM on the host in bytes, from `GlobalMemoryStatusEx`.
/// (`VICTORY_SIMULATE_RAM_MB`: as a PC with that much RAM would have.)
pub(crate) fn available_physical_ram() -> Option<u64> {
    crate::residency::memory_status().map(|m| m.ullAvailPhys)
}

/// Logs the memory line ([`memory_line`]) of this moment. In every build,
/// with the frame-rate line: the card's own budget is the only one the
/// layer checks, and without this line a run that ran out of the PC's
/// shared memory or of Windows commit left nothing in the log to show it.
/// (After flamingo 87afcb05b.)
pub(crate) fn log_memory_line() {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: plain data the call fills in.
    let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    // SAFETY: plain data the call fills in.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a sized structure.
    unsafe { GlobalMemoryStatusEx(&mut m) };
    let card = host().and_then(|h| h.video_memory()).unwrap_or_default();
    tracing::info!(
        "{}",
        memory_line(
            [c.PagefileUsage as u64, c.WorkingSetSize as u64, m.ullTotalPageFile, m.ullAvailPageFile, m.ullAvailPhys],
            u64::from(c.PageFaultCount),
            card,
            upload_heaps(),
        )
    );
    // `VICTORY_OTHER_COUNT=1`: our live buffers in the shared memory, by who
    // asked, beside the use above.
    if let Some(line) = crate::othercount::line(host().is_some().then_some(card[3])) {
        tracing::info!("{line}");
    }
}

/// The memory line: the process's private bytes and working set, the PC's
/// commit limit, commit left and free physical memory (`bytes`, in that
/// order), the process's page faults so far, the card's own and the PC's
/// shared memory as [`Host::video_memory`] gives them, and whether the card
/// offers GPU upload heaps ([`upload_heaps`]). In MiB, one line shape for
/// log tools to read.
fn memory_line(bytes: [u64; 5], faults: u64, card: [u64; 4], upload: Option<bool>) -> String {
    let [private, working, limit, left, free] = bytes.map(|b| b >> 20);
    let [own_budget, own_use, shared_budget, shared_use] = card.map(|b| b >> 20);
    format!(
        "memory limits: process {private} MB private, {working} MB working set, {faults} page faults; commit {} of {limit} MB, {free} MB physical free; card's own {own_use} of {own_budget} MB; shared with the card {shared_use} of {shared_budget} MB; GPU upload heaps {}",
        limit.saturating_sub(left),
        upload_heaps_text(upload)
    )
}

/// Whether buffers can lie in the card's memory and be mapped by the CPU
/// (`D3D12_HEAP_TYPE_GPU_UPLOAD`: a resizable BAR, and a system and driver
/// that offer it), asked once of the device and logged ("card memory the
/// CPU maps supported=..."): at device creation, and by
/// [`Host::mapped_card_memory`].
static MAPPED_CARD: OnceLock<bool> = OnceLock::new();

fn mapped_card_memory_of(device: &ID3D12Device) -> bool {
    *MAPPED_CARD.get_or_init(|| {
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
        // SAFETY: writes `options` of the given size.
        let ok = unsafe {
            device
                .CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS16, (&raw mut options).cast(), size_of_val(&options) as u32)
                .is_ok()
        };
        let supported = ok && options.GPUUploadHeapSupported.as_bool();
        tracing::info!(supported, "card memory the CPU maps");
        supported
    })
}

/// [`MAPPED_CARD`] as asked so far; `None` before the device was asked. Never
/// waits (the memory reports read it while memory runs out).
pub(crate) fn upload_heaps() -> Option<bool> {
    MAPPED_CARD.get().copied()
}

/// "yes", "no" or "unknown".
pub(crate) fn upload_heaps_text(upload: Option<bool>) -> &'static str {
    match upload {
        Some(true) => "yes",
        Some(false) => "no",
        None => "unknown",
    }
}

/// How long host copies of textures the title fills must have been idle to
/// be let go, in milliseconds, and how many bytes of them go at most (the
/// longest idle first): none but those of ten minutes while what is in use
/// of the card (`used`: without what our own blocks have free, with what is
/// kept free for others) is under 88 % of its budget, else enough to come
/// down to 85 %. `VICTORY_TEXTURE_KEEP=0`: [`vram_idle_ms`]' older rule,
/// all that are idle; `=1`: that rule with its two longer times.
///
/// (By those times everything idle for 2.5 s went from 75 % of the budget
/// on: 61,000 of them in the first 300 s of session play-1125-0203, at 78 to
/// 80 %, of which 13,000 were made and uploaded again.)
pub(crate) fn vram_keep(budget: u64, used: u64) -> (u64, u64) {
    const KEPT_MS: u64 = 600_000;
    const IDLE_MS: u64 = 5_000;
    const SHORT_MS: u64 = 1_500;
    if budget == 0 {
        return (IDLE_MS, u64::MAX);
    }
    let share = |percent: u64| budget / 100 * percent;
    if used < share(88) {
        (KEPT_MS, u64::MAX)
    } else if used < share(95) {
        (IDLE_MS, used - share(85))
    } else {
        (SHORT_MS, used - share(85))
    }
}

victory_core::launch_var!("VICTORY_TEXTURE_KEEP", "1", "Card textures idle on a card with room are kept, not let go after 5 s (0: let go)");

/// Effective idle timeout (in milliseconds) for VRAM-backed host textures,
/// scaled down under VRAM pressure. Never returns less than 1,000 ms so
/// handles not yet recorded into a list or slot remain protected.
///
/// With room on the card nothing has to go: in session play-1125-0127 88,000
/// of them (31 GB) went after 5 s with 7 GB of the card free, and 24,700
/// (12 GB) had to be made and uploaded again.
/// `VICTORY_TEXTURE_KEEP=0`: 5 s there too, as before.
pub(crate) fn vram_idle_ms(video_memory: Option<[u64; 4]>) -> u64 {
    static KEEP: OnceLock<bool> = OnceLock::new();
    let keep = *KEEP.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_KEEP").is_none_or(|v| v != "0"));
    vram_idle_for(video_memory, keep)
}

fn vram_idle_for(video_memory: Option<[u64; 4]>, keep: bool) -> u64 {
    const KEPT_MS: u64 = 600_000;
    const LONG_MS: u64 = 30_000;
    const NORMAL_MS: u64 = 5_000;
    const MODERATE_MS: u64 = 2_500;
    const HIGH_MS: u64 = 1_000;
    let Some([budget, used, ..]) = video_memory else {
        return NORMAL_MS;
    };
    if budget == 0 {
        return NORMAL_MS;
    }
    let used_pct = (u128::from(used) * 100) / u128::from(budget);
    if used_pct >= 85 {
        HIGH_MS
    } else if used_pct >= 75 {
        MODERATE_MS
    } else if !keep {
        NORMAL_MS
    } else if used_pct >= 68 {
        LONG_MS
    } else {
        KEPT_MS
    }
}

/// Whether new memory is made resident, and waited for, before anything can
/// name it (on by default; `VICTORY_WAIT_RESIDENT=0`: as before). A heap or
/// resource of the default kind is resident once it is made, but its
/// mapping into the card's address space is work of the system's that runs
/// later: only lists sent after it wait for it. Lists sent before run on,
/// and read our descriptor heaps as they are: a slot that shows a texture
/// in a new block is a page fault for them until the block is mapped. The
/// device losses of the night of 2026-11-25 were that (run n08: the fault
/// lay in a texture made in the same tenth of a second, in a new block).
fn wait_resident() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_WAIT_RESIDENT").is_none_or(|v| v != "0"))
}

/// The flag memory is made with that [`resident`] waits for.
pub(crate) fn not_resident() -> D3D12_HEAP_FLAGS {
    if wait_resident() { D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT } else { D3D12_HEAP_FLAG_NONE }
}

/// A queue of its own that new memory is waited for with ([`mapped`]).
struct Aside {
    queue: ID3D12CommandQueue,
    list: ID3D12CommandList,
    fence: ID3D12Fence,
    event: windows::Win32::Foundation::HANDLE,
    value: u64,
    /// The markers with [`mapping_fence`] (`VICTORY_MAPPED_CONFIRM`, on).
    progress: mapping_fence::Progress,
    _keep: (ID3D12CommandAllocator, [ID3D12Resource; 2]),
}
// SAFETY: D3D12 objects are free-threaded, the event is waited on by one
// thread at a time (the lock).
unsafe impl Send for Aside {}

/// New memory of the card is mapped into its address space when this
/// returns: a copy of a few bytes is sent to a queue of ours after the
/// memory was made, which the system starts only when all mappings asked
/// for so far are done, and waited for. (`MakeResident` came back before
/// that: run n11 was lost as n08 was with it alone.) Best done off a hot
/// path: a tenth of a millisecond to some.
#[track_caller]
pub(crate) fn mapped(device: &ID3D12Device) -> windows::core::Result<()> {
    if !wait_resident() {
        return Ok(());
    }
    let started = std::time::Instant::now();
    // `entry_burst` 2: the waits spread over queues of their own, one lock
    // each; below, the first queue alone, as before.
    let burst = entry_burst::level();
    let lanes = if burst >= 2 { MAPPED_LANES } else { 1 };
    // The copies begun so far: one begun after this moment is started by the
    // system only once the memory made before it is mapped, ours too.
    let seen: [u64; MAPPED_LANES] = std::array::from_fn(|i| if i < lanes { MAPPED_BEGUN[i].load(Ordering::SeqCst) } else { 0 });
    let (lane, mut aside) = mapped_lane(lanes);
    if burst >= 2 {
        entry_burst::note_lane_wait(started.elapsed().as_micros() as u64);
    }
    let begun = &MAPPED_BEGUN[lane];
    // Every holder of the lock waits for its copy before letting go: one
    // begun after `seen` on this queue has ended, and ours is mapped.
    if mapped_share() && begun.load(Ordering::SeqCst) > seen[lane] {
        MAPPED_SHARED.fetch_add(1, Ordering::Relaxed);
        return Ok(());
    }
    // SAFETY: plain object creation; the objects the list names are kept.
    unsafe {
        if aside.is_none() {
            let buffer = |kind: D3D12_HEAP_TYPE, state: D3D12_RESOURCE_STATES| -> windows::core::Result<ID3D12Resource> {
                let mut made: Option<ID3D12Resource> = None;
                device.CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: 256,
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        ..Default::default()
                    },
                    state,
                    None,
                    &mut made,
                )?;
                made.ok_or_else(windows::core::Error::empty)
            };
            let from = buffer(D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ)?;
            let to = buffer(D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST)?;
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_COPY,
                ..Default::default()
            })?;
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None)?;
            list.CopyBufferRegion(&to, 0, &from, 0, 16);
            list.Close()?;
            *aside = Some(Aside {
                queue,
                list: list.cast()?,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                event: CreateEventW(None, false, false, None)?,
                value: 0,
                progress: Default::default(),
                _keep: (allocator, [from, to]),
            });
        }
        let Some(a) = aside.as_mut() else { return Ok(()) };
        if mapped_confirm() {
            // Vice-Tay #203: a fence value of u64::MAX (device removed) or a
            // failed event wait is no mapping; a submission not confirmed is
            // confirmed before the list is sent again.
            let Aside { queue, list, fence, event, progress, .. } = a;
            progress.run(
                || {
                    // (Counted before the copy is sent, as below.)
                    begun.fetch_add(1, Ordering::SeqCst);
                    queue.ExecuteCommandLists(&[Some(list.clone())]);
                },
                |value, recovering| mapping_fence::confirm(device, queue, fence, *event, value, recovering),
            )?;
        } else {
            // (Counted before the copy is sent: a thread that reads the count
            // after it reads an older one.)
            begun.fetch_add(1, Ordering::SeqCst);
            a.queue.ExecuteCommandLists(&[Some(a.list.clone())]);
            a.value += 1;
            a.queue.Signal(&a.fence, a.value)?;
            if a.fence.GetCompletedValue() < a.value {
                a.fence.SetEventOnCompletion(a.value, a.event)?;
                WaitForSingleObject(a.event, INFINITE);
            }
        }
    }
    let us = started.elapsed().as_micros() as u64;
    if burst >= 1 {
        drop(aside);
        entry_burst::note(entry_burst::Kind::Mapped, std::panic::Location::caller(), us, entry_burst::last_size());
    }
    crate::winaudit::thread_spent(crate::winaudit::In::Mapped, us);
    MAPPED[0].fetch_add(1, Ordering::Relaxed);
    MAPPED[1].fetch_add(us, Ordering::Relaxed);
    MAPPED[2].fetch_max(us, Ordering::Relaxed);
    let n = MAPPED[0].load(Ordering::Relaxed);
    if n == 1 || n.is_multiple_of(200) {
        tracing::info!(
            "new card memory waited for until it is mapped (VICTORY_WAIT_RESIDENT=0: not), since the start: {n} times, {:.1} ms, the longest {:.1} ms; {} more covered by a wait another thread began after them (VICTORY_MAPPED_SHARE)",
            MAPPED[1].load(Ordering::Relaxed) as f64 / 1000.0,
            MAPPED[2].load(Ordering::Relaxed) as f64 / 1000.0,
            MAPPED_SHARED.load(Ordering::Relaxed)
        );
    }
    Ok(())
}

/// `VICTORY_MAPPED_CONFIRM` (on unless `0`): [`mapped`] confirms its marker
/// with [`mapping_fence`] (TaynanGT/Vice-Tay #203, ISS #200): a completed
/// value of `u64::MAX` (the device removed) passed `>= value` and a failed
/// `WaitForSingleObject` was ignored, so memory was published as mapped
/// when it was not. `0`: as before. The two never mix: the switch is read once.
fn mapped_confirm() -> bool {
    {
        // Read once, never flipped while the title runs (not `toggled!`, which
        // `VICTORY_AB` flips): the two ways keep different state.
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("VICTORY_MAPPED_CONFIRM").is_none_or(|v| v != "0"))
    }
}

/// Times, microseconds and the longest of [`mapped`].
pub(crate) static MAPPED: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];
/// Copies [`mapped`] has begun, per queue.
static MAPPED_BEGUN: [std::sync::atomic::AtomicU64; MAPPED_LANES] = [const { std::sync::atomic::AtomicU64::new(0) }; MAPPED_LANES];

/// The queues [`mapped`] waits with at `entry_burst` 2 (below, the first
/// alone). Each is the one queue of before, with its own lock, list, fence
/// and event: a holder sends its copy and waits for it before letting go,
/// so no list is sent again while it may still run, no event has two
/// waiters, and "a copy begun on this queue after my memory was made has
/// ended" still holds per queue for `VICTORY_MAPPED_SHARE`. The system
/// starts a copy on any queue of the device only once the mappings asked
/// for before it are done, the rule the one queue stood on.
pub(crate) const MAPPED_LANES: usize = 4;

/// The locks of [`MAPPED_LANES`]; the first is the one of before.
static ASIDES: [Mutex<Option<Aside>>; MAPPED_LANES] = [const { Mutex::new(None) }; MAPPED_LANES];

/// A queue of the first `lanes` for [`mapped`]: the first free one, else
/// the first's (one lane: the first's, as before).
fn mapped_lane(lanes: usize) -> (usize, std::sync::MutexGuard<'static, Option<Aside>>) {
    if lanes > 1 {
        for (i, lane) in ASIDES.iter().enumerate().take(lanes) {
            match lane.try_lock() {
                Ok(held) => return (i, held),
                Err(std::sync::TryLockError::Poisoned(e)) => return (i, e.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) => {}
            }
        }
        // All busy: this thread's own, so waiters spread.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let i = NEXT.fetch_add(1, Ordering::Relaxed) % lanes;
        return (i, ASIDES[i].lock().unwrap_or_else(|e| e.into_inner()));
    }
    (0, ASIDES[0].lock().unwrap_or_else(|e| e.into_inner()))
}
/// Waits of [`mapped`] left out: a copy begun after the caller's memory was
/// made had ended when the caller got the queue.
pub(crate) static MAPPED_SHARED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `VICTORY_MAPPED_SHARE=1`: a thread that finds, once it has the queue of
/// [`mapped`], that a copy was begun (and waited for) after its memory was
/// made sends none of its own: the system started that copy only once all
/// mappings asked for before it were done, the caller's among them. Off by
/// default (each caller sends and waits for its own copy, as before).
/// TB1: 44,000 waits, 5.8 s, ~5,000 a minute in play.
fn mapped_share() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_MAPPED_SHARE") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_MAPPED_SHARE").is_ok_and(|v| v.trim() == "1"))
}

/// New memory (made with [`not_resident`]) is resident when this returns.
#[track_caller]
pub(crate) fn resident(device: &ID3D12Device, object: &impl Interface) -> windows::core::Result<()> {
    if !wait_resident() {
        return Ok(());
    }
    let started = std::time::Instant::now();
    let object: ID3D12Pageable = object.cast()?;
    let objects = [Some(object)];
    // SAFETY: a live heap or resource of the device's.
    let made = unsafe { device.MakeResident(&objects) };
    let us = started.elapsed().as_micros() as u64;
    if entry_burst::level() >= 1 {
        let size = objects[0].as_ref().and_then(|o| pageable_bytes(device, o));
        entry_burst::note(entry_burst::Kind::Resident, std::panic::Location::caller(), us, size);
    }
    crate::winaudit::thread_spent(crate::winaudit::In::Resident, us);
    RESIDENT[0].fetch_add(1, Ordering::Relaxed);
    RESIDENT[1].fetch_add(us, Ordering::Relaxed);
    RESIDENT[2].fetch_max(us, Ordering::Relaxed);
    static SAID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = RESIDENT[0].load(Ordering::Relaxed);
    if n >= 1000 * (SAID.load(Ordering::Relaxed) + 1) {
        SAID.store(n / 1000, Ordering::Relaxed);
        tracing::info!(
            "new memory waited for (VICTORY_WAIT_RESIDENT=0: not), since the start: {n} times, {:.1} ms, the longest {:.1} ms",
            RESIDENT[1].load(Ordering::Relaxed) as f64 / 1000.0,
            RESIDENT[2].load(Ordering::Relaxed) as f64 / 1000.0
        );
    }
    made
}

/// The bytes of a heap or resource (`entry_burst` lines).
fn pageable_bytes(device: &ID3D12Device, object: &ID3D12Pageable) -> Option<u64> {
    if let Ok(heap) = object.cast::<ID3D12Heap>() {
        // SAFETY: a live heap.
        return Some(unsafe { heap.GetDesc() }.SizeInBytes);
    }
    let resource = object.cast::<ID3D12Resource>().ok()?;
    // SAFETY: a live resource; a plain query of the device.
    unsafe {
        let desc = resource.GetDesc();
        if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            return Some(desc.Width);
        }
        Some(device.GetResourceAllocationInfo(0, &[desc]).SizeInBytes)
    }
}

/// Microseconds [`resident`] has waited since the start.
pub(crate) fn resident_waited_us() -> u64 {
    RESIDENT[1].load(Ordering::Relaxed)
}

/// Times, microseconds and the longest of [`resident`].
static RESIDENT: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// Whether memory the card was given stays with it while there is room (on
/// by default; `VICTORY_KEEP_FREED=0`: it is given back as before). A shader
/// that reads past a view (a raw load through a typed, structured or
/// constant buffer view has no end on AMD: `indirect::tests::raw_loads_past_views`)
/// or through a slot that shows wrong data reads whatever lies there, and
/// nothing happens; where memory was given back it is a page fault, and the
/// device is lost. Both losses of 2026-11-25 were reads in memory given back
/// seconds before (a block of textures; a list's scratch and a window of
/// title memory). Kept are: empty blocks of textures ([`crate::pool`]) below
/// 85 % of the card's budget, windows of title memory and staging buffers
/// for five minutes with 12 GiB of the PC's memory free, and 1 GiB of
/// scratch chunks.
pub(crate) fn keep_freed() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_KEEP_FREED").is_none_or(|v| v != "0"))
}

/// Effective idle timeout (in milliseconds) for system-RAM caches (staging
/// buffers, loose shadows, and the mapped pipeline library), scaled down
/// when free physical RAM is low. Never returns less than 2,000 ms.
/// With plenty of it five minutes ([`keep_freed`]).
pub(crate) fn ram_idle_ms(avail_phys: Option<u64>) -> u64 {
    let effective = match (avail_phys, crate::residency::headroom()) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    ram_idle_for(effective, keep_freed() && !crate::residency::limited_host_ram())
}

fn ram_idle_for(avail_phys: Option<u64>, keep: bool) -> u64 {
    const GIB: u64 = 1024 * 1024 * 1024;
    const KEPT_MS: u64 = 300_000;
    if keep && avail_phys.is_some_and(|avail| avail >= 12 * GIB) {
        return KEPT_MS;
    }
    const NORMAL_MS: u64 = 10_000;
    const MODERATE_MS: u64 = 5_000;
    const HIGH_MS: u64 = 2_000;
    let Some(avail) = avail_phys else {
        return NORMAL_MS;
    };
    if avail < 2 * GIB {
        HIGH_MS
    } else if avail < 4 * GIB {
        MODERATE_MS
    } else {
        NORMAL_MS
    }
}

/// How many references are held on a host object (its COM count): ours
/// all, since the host's views and commands hold none. A buffer or texture
/// with one is held by its owner alone: no descriptor slot keeps it
/// (`HostHeap::kept`) and no list (`HostList::keep`).
pub(crate) fn references(object: &impl Interface) -> u32 {
    type Method = unsafe extern "system" fn(*mut std::ffi::c_void) -> u32;
    let raw = object.as_raw();
    // SAFETY: a live COM object, whose first three methods are those of
    // `IUnknown` (query, add a reference, release one); the pair leaves the
    // count as it was, and the release returns it. The first is not called.
    unsafe {
        let methods = *raw.cast::<*const [Method; 3]>();
        ((*methods)[1])(raw);
        ((*methods)[2])(raw)
    }
}

/// Once a second, before a submission starts: lets go of what nothing
/// names any more (copies of windows of title memory, staging buffers,
/// host copies of textures the title fills).
/// `VICTORY_SWEEP=0` keeps everything, as before.
fn sweep() {
    // The in-place probe and census, if asked for (`VICTORY_INPLACE_PROBE`).
    crate::inplace::tick();
    // The onion placement book (`VICTORY_PLACE_ONION`): what waited for the
    // device opens here, and `VICTORY_PLACEMENT_BOOK` prints it.
    crate::placeonion::tick();
    static ON: OnceLock<bool> = OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("VICTORY_SWEEP").is_none_or(|v| v != "0")) {
        return;
    }
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = now_ms();
    let last = LAST.load(Ordering::Relaxed);
    if now < last + 1000
        || LAST
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    // (Timed step by step for the line of [`burial`], if that is kept.)
    let mut timed = burial::Swept::begin();
    #[cfg(feature = "diagnostics")]
    crate::book::check();
    crate::autotrim::start();
    crate::residency::refresh();
    timed.step(0);
    if crate::residency::pressured() {
        trim_spare_chunks();
    }
    timed.step(1);
    let gone = trim_upload_pool_gone(upload_pool_budget());
    sweep_spares(swept::UPLOADS, gone.len(), gone);
    timed.step(2);
    let host = host();
    let memory = host.and_then(|h| h.video_memory());
    timed.step(3);
    if let Some(host) = host {
        host.trim_title_stock(memory);
    }
    timed.step(4);
    if entry_burst::level() >= 1 {
        entry_burst::tick();
    }
    timed.step(5);
    crate::pool::room(memory);
    timed.step(6);
    crate::bufferheaps::trim();
    timed.step(7);
    crate::pipeline::trim_library();
    timed.step(8);
    crate::shadow::let_go_idle();
    timed.step(9);
    crate::texture::let_go_idle();
    timed.step(10);
    crate::resource::let_go_idle();
    timed.step(11);
    timed.end();
}

pub(crate) use burial::swept;

/// `count` spares of `kind` ([`swept`]) that the sweep trimmed are let go
/// of: dropped here, by the submitting thread, as before; or, with
/// `sweep_aside` (`VICTORY_SWEEP_ASIDE`, [`crate::perf::SWEEP_ASIDE`]),
/// listed with the retired objects ([`retire_spares`]), which whoever
/// buries drops (`victory-drops`, or the thread of [`burial`]). Only for
/// what the sweep trims: who needs the memory back before going on (a
/// commit refused, a hard flush) drops in place.
pub(crate) fn sweep_spares<T: 'static>(kind: usize, count: usize, spares: T) {
    if count == 0 {
        return;
    }
    let aside = crate::perf::sweep_aside();
    burial::trimmed(kind, count, aside);
    if aside {
        retire_spares(spares);
    } else {
        drop(spares);
    }
}

/// `spares` wait with the retired objects for every submission begun or
/// queued by now, and the lag ([`bury_lag`]) after that: never dropped
/// here, whatever is running (not [`retire`]'s shortcut). No list names a
/// spare; this keeps them even from one that would.
fn retire_spares<T: 'static>(spares: T) {
    let number = burial::held_until(STARTED.load(Ordering::Acquire), crate::queue::queued());
    push_retired((number, Retired::Any(Box::new(spares))));
}

/// The number of the newest submission begun, and of the newest of which all
/// before it have finished too.
pub(crate) fn submissions() -> (u64, u64) {
    (STARTED.load(Ordering::Acquire), FINISHED.load(Ordering::Acquire))
}

/// Ticket assigned when retiring a pooled host buffer (`shadow::ExactPool`).
pub(crate) fn next_flight_ticket() -> u64 {
    STARTED.load(Ordering::Acquire) + crate::queue::queued()
}

/// Oldest flight ticket guaranteed finished and past `bury_lag()`.
pub(crate) fn landed_ticket() -> u64 {
    FINISHED.load(Ordering::Acquire).saturating_sub(bury_lag())
}

/// [`landed_ticket`] for memory of heaps handed out again
/// (`crate::bufferheaps`): at least two submissions behind, whatever
/// `VICTORY_BURY_LAG` says.
pub(crate) fn heap_landed_ticket() -> u64 {
    FINISHED.load(Ordering::Acquire).saturating_sub(bury_lag().max(2))
}

/// Releases `object` on the drop thread ([`drop_aside`]), without waiting for
/// any submission: for what the card is known to be done with.
pub(crate) fn drop_later<T: 'static>(object: T) {
    drop_aside(vec![(0, Retired::Any(Box::new(object)))]);
}

fn with_retired_shard(f: impl FnOnce(&mut std::collections::VecDeque<(u64, Retired)>)) {
    let start = RETIRED_NEXT.fetch_add(1, Ordering::Relaxed) & (RETIRED_SHARDS - 1);
    for offset in 0..RETIRED_SHARDS {
        let index = (start + offset) & (RETIRED_SHARDS - 1);
        if let Ok(mut shard) = RETIRED[index].try_lock() {
            f(&mut shard);
            note_retired_oldest(index, &shard);
            return;
        }
    }
    let mut shard = RETIRED[start].lock().unwrap_or_else(|e| e.into_inner());
    f(&mut shard);
    note_retired_oldest(start, &shard);
}

fn push_retired(entry: (u64, Retired)) {
    with_retired_shard(|queue| {
        if queue.back().is_none_or(|last| last.0 <= entry.0) {
            queue.push_back(entry);
        } else {
            let at = queue.partition_point(|e| e.0 <= entry.0);
            queue.insert(at, entry);
        }
    });
}

/// Drops `object` once every submission running now has finished: at once
/// if none is.
pub(crate) fn retire<T: 'static>(object: T) {
    // (Those the title made and the host has not begun get the next numbers.)
    let queued = crate::queue::queued();
    let started = STARTED.load(Ordering::Acquire) + queued;
    if bury_lag() == 0 && started <= FINISHED.load(Ordering::Acquire) {
        RETIREMENTS[0].fetch_add(1, Ordering::Relaxed);
        drop(object);
        return;
    }
    RETIREMENTS[1].fetch_add(1, Ordering::Relaxed);
    push_retired((started, Retired::Any(Box::new(object))));
}

/// [`retire`] for a resource.
pub(crate) fn retire_resource(object: ID3D12Resource) {
    let queued = crate::queue::queued();
    let started = STARTED.load(Ordering::Acquire) + queued;
    if bury_lag() == 0 && started <= FINISHED.load(Ordering::Acquire) {
        RETIREMENTS[0].fetch_add(1, Ordering::Relaxed);
        drop(object);
        return;
    }
    RETIREMENTS[1].fetch_add(1, Ordering::Relaxed);
    let entry = (started, Retired::Resource(object));
    let mut entry = Some(entry);
    if crate::perf::batch_retire() {
        // (A thread whose batch is gone already, ending: to the list.)
        let _ = RETIRED_BATCH.try_with(|b| {
            if let Some(e) = entry.take() {
                entry = b.borrow_mut().keep(e);
            }
        });
    }
    if let Some(entry) = entry {
        push_retired(entry);
    }
}

/// With [`crate::perf::batch_retire`] (TaynanGT/Vice-Tay#295, PREP8): the
/// resources a list-translating thread lets go wait here, up to
/// [`RetiredBatch::MOST`], and join [`RETIRED`] together, under one lock
/// instead of one each, at the end of each list it translates
/// ([`flush_retired`]), when full, and when the thread ends. A resource is
/// only ever dropped later this way, never earlier: its number is the one
/// it was let go with, and it goes into [`RETIRED`] in number order
/// ([`merge_retired`]) so [`bury`] finds it in the prefix it drops.
struct RetiredBatch {
    eligible: bool,
    entries: Vec<(u64, Retired)>,
}

impl RetiredBatch {
    const MOST: usize = 256;

    /// Keeps `entry` (None) or gives it back for [`RETIRED`] at once.
    fn keep(&mut self, entry: (u64, Retired)) -> Option<(u64, Retired)> {
        if !self.eligible {
            return Some(entry);
        }
        self.entries.push(entry);
        if self.entries.len() >= Self::MOST {
            self.flush();
        }
        None
    }

    fn flush(&mut self) {
        if self.entries.is_empty() {
            return;
        }
        with_retired_shard(|retired| merge_retired(retired, &mut self.entries));
    }
}

impl Drop for RetiredBatch {
    fn drop(&mut self) {
        self.flush();
    }
}

thread_local! {
    static RETIRED_BATCH: std::cell::RefCell<RetiredBatch> =
        const { std::cell::RefCell::new(RetiredBatch { eligible: false, entries: Vec::new() }) };
}

/// Puts `batch` (taken) into `queue`, which is in number order, keeping it
/// so: each where its number goes, after those of the same number (they
/// are near the end: a batch is at most a list's translation old).
fn merge_retired(queue: &mut std::collections::VecDeque<(u64, Retired)>, batch: &mut Vec<(u64, Retired)>) {
    batch.sort_by_key(|e| e.0);
    for entry in batch.drain(..) {
        if queue.back().is_none_or(|last| last.0 <= entry.0) {
            queue.push_back(entry);
        } else {
            let at = queue.partition_point(|e| e.0 <= entry.0);
            queue.insert(at, entry);
        }
    }
}

/// The calling thread (a list-translating one) batches the resources it
/// lets go while [`crate::perf::batch_retire`] is on.
pub(crate) fn retire_in_batches() {
    let _ = RETIRED_BATCH.try_with(|b| b.borrow_mut().eligible = true);
}

/// The calling thread's batch of retired resources joins [`RETIRED`] (each
/// list it translated; also once the switch is turned off meanwhile).
pub(crate) fn flush_retired() {
    let _ = RETIRED_BATCH.try_with(|b| b.borrow_mut().flush());
}

victory_core::launch_var!("VICTORY_BURY_LAG", "64", "Submissions an object let go waits before it is dropped (16 with little host RAM)");

/// How many submissions later than it could (the last one that may use it
/// has finished) an object let go is dropped, and a host list that has run
/// is reset, about two frames: the device losses of the night of 2026-11-25
/// were page faults in memory nothing of ours named any more, at no command
/// in particular. Objects let go while nothing runs wait as well: lists
/// recorded and not yet sent may name them. `VICTORY_BURY_LAG=0`: not.
pub(crate) fn bury_lag() -> u64 {
    static LAG: OnceLock<u64> = OnceLock::new();
    *LAG.get_or_init(|| {
        let default = if crate::residency::limited_host_ram() { 16 } else { 64 };
        std::env::var("VICTORY_BURY_LAG").ok().and_then(|v| v.parse().ok()).unwrap_or(default)
    })
}

/// Drops what waited for submissions up to `finished` ([`bury_lag`]). The
/// numbers come in order, but for threads that overtake each other: one of
/// those is dropped a little later than it could be.
///
/// `site`: which caller ([`burial::RELAY`] and the others). With
/// `bury_aside` (`VICTORY_BURY_ASIDE`, [`crate::perf::BURY_ASIDE`]) the
/// thread of [`burial`] does it: the caller posts the number (1) or hands
/// over what it took (2).
fn bury(finished: u64, site: usize) {
    let mode = crate::perf::bury_aside();
    let began = burial::began(mode);
    if mode == 0 || !burial::bury(finished.saturating_sub(bury_lag()), mode) {
        bury_lagged(finished, bury_lag());
    }
    burial::spent(site, began);
}

/// [`bury`] for memory the PC's shared budget needs back now: what finished
/// at least two submissions ago (`VICTORY_BURY_LAG` is kept when lower).
pub(crate) fn bury_now() {
    bury_lagged(FINISHED.load(Ordering::Acquire), bury_lag().min(2));
}

#[cfg(test)]
thread_local! {
    /// Tests: bury's shard skip for this thread (None: the switch).
    static BURY_SKIP_HERE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// `VICTORY_LOCK_TRIM`: whether `bury` may skip a shard by its watermark.
fn retired_skip() -> bool {
    #[cfg(test)]
    if let Some(on) = BURY_SKIP_HERE.get() {
        return on;
    }
    crate::watch::lock_trim()
}

fn bury_lagged(finished: u64, lag: u64) {
    let finished = finished.saturating_sub(lag);
    // `VICTORY_LOCK_TRIM`: a shard whose oldest entry has not finished has
    // nothing due; leave it without taking its lock (one load when off).
    let watermark = retired_skip();
    let mut done = Vec::new();
    for (index, shard) in RETIRED.iter().enumerate() {
        if watermark && RETIRED_OLDEST[index].0.load(Ordering::Acquire) > finished {
            continue;
        }
        let mut retired = shard.lock().unwrap_or_else(|e| e.into_inner());
        let n = retired.iter().take_while(|(at, _)| *at <= finished).count();
        if n > 0 {
            done.extend(retired.drain(..n));
        }
        note_retired_oldest(index, &retired);
    }
    if !done.is_empty() {
        burial::handed_old(done.len());
        drop_aside(done);
    }
}

/// What [`bury`] lets go is dropped on a thread of its own (after Flamingo's
/// `drop_aside`, realblastex/flamingo run 43, and fxceless issue #1349: on an
/// RTX 5080 the relay spent 50-70 ms a frame in `bury` releasing 70-83k
/// retired objects). The final Release of a D3D12 object can take the
/// driver a while, and [`bury`] runs where a submission lands (the relay's
/// thread or the submitting one), which the next frames wait for. The
/// objects are past [`bury_lag`] already; only the thread that drops them
/// changes. `VICTORY_DROP_THREAD=0`: dropped in place, as before.
fn drop_aside(items: Vec<(u64, Retired)>) {
    use std::sync::mpsc::{Sender, channel};
    type Drops = Mutex<Sender<Vec<(u64, Retired)>>>;
    static DROPS: OnceLock<Option<Drops>> = OnceLock::new();
    let drops = DROPS.get_or_init(|| {
        if std::env::var_os("VICTORY_DROP_THREAD").is_some_and(|v| v == "0") {
            return None;
        }
        let (send, receive) = channel::<Vec<(u64, Retired)>>();
        std::thread::Builder::new()
            .name("victory-drops".into())
            .spawn(move || {
                for items in receive {
                    drop(items);
                }
            })
            .ok()
            .map(|_| Mutex::new(send))
    });
    let items = match drops {
        Some(send) => match send.lock().unwrap_or_else(|e| e.into_inner()).send(items) {
            Ok(()) => return,
            Err(e) => e.0,
        },
        None => items,
    };
    drop(items);
}

/// Objects [`retire`] dropped at once (no submission was running) and
/// kept until a running submission finished, since the start.
static RETIREMENTS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// What the layer did to the host's objects lately, newest last (sweeps
/// that let host copies go, pipeline library calls, saves and trims): said
/// once when the host device is removed ([`log_removal_context`]), with
/// what the submitting thread and the pipeline workers were doing at that
/// moment. A device the driver removes "internally" names no command, and
/// the pass that happens to notice first names only the view it was at:
/// the three such losses of runs 72, 73 and 82 each came within 5 ms of a
/// pipeline library call that no line of the log tied to them.
/// `VICTORY_TRAIL=0`: nothing is kept and nothing is said.
static TRAIL: Mutex<std::collections::VecDeque<(u64, u32, String)>> = Mutex::new(std::collections::VecDeque::new());
/// The entries kept.
const TRAIL_MOST: usize = 96;

fn trail_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TRAIL").is_none_or(|v| v != "0"))
}

/// Microseconds since the first call.
pub(crate) fn now_us() -> u64 {
    static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64
}

/// The calling thread, as the log's other lines name threads.
pub(crate) fn thread_id() -> u32 {
    // SAFETY: a plain query.
    unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }
}

/// Notes something done to the host's objects ([`TRAIL`]); `what` is only
/// run when the trail is kept.
pub(crate) fn trail(what: impl FnOnce() -> String) {
    if !trail_on() {
        return;
    }
    let entry = (now_us(), thread_id(), what());
    let mut trail = TRAIL.lock().unwrap_or_else(|e| e.into_inner());
    if trail.len() >= TRAIL_MOST {
        trail.pop_front();
    }
    trail.push_back(entry);
}

/// What the submitting thread is doing (0 nothing: between submissions,
/// 1 preparing one, 2 waiting for the card to run it, 3 copying back what
/// it wrote), the lists of that submission, and since when ([`now_us`]).
static SUBMITTING: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

fn submitting(phase: u64, lists: usize) {
    SUBMITTING[1].store(lists as u64, Ordering::Relaxed);
    SUBMITTING[2].store(now_us(), Ordering::Relaxed);
    SUBMITTING[0].store(phase, Ordering::Relaxed);
}

/// What was going on when the host device went: whether a submission was
/// on the card, the pipeline library's state and the calls running in it,
/// and the trail.
pub(crate) fn removal_context() -> String {
    use std::fmt::Write;
    let now = now_us();
    let ms = |at: u64| now.saturating_sub(at) as f64 / 1000.0;
    let phase = match SUBMITTING[0].load(Ordering::Relaxed) {
        0 => "between submissions (nothing of ours was running on the card)",
        1 => "preparing a submission (nothing of ours was running on the card)",
        2 => "waiting for the card to run a submission",
        _ => "copying back what a submission wrote (nothing of ours was running on the card)",
    };
    let mut text = format!(
        "the submitting thread was {phase}, of {} lists, for {:.1} ms; {}; objects let go at once {} and after a running submission {}; submissions started {} finished {}",
        SUBMITTING[1].load(Ordering::Relaxed),
        ms(SUBMITTING[2].load(Ordering::Relaxed)),
        crate::pipeline::library_removal_note(),
        RETIREMENTS[0].load(Ordering::Relaxed),
        RETIREMENTS[1].load(Ordering::Relaxed),
        STARTED.load(Ordering::Relaxed),
        FINISHED.load(Ordering::Relaxed),
    );
    let trail = TRAIL.lock().unwrap_or_else(|e| e.into_inner());
    let _ = write!(text, "; the last {} things done, newest last:", trail.len());
    for (at, thread, what) in trail.iter() {
        let _ = write!(text, "\n  {:.1} ms before, thread {thread}: {what}", ms(*at));
    }
    text
}

/// Says [`removal_context`] in the log, once: called by whoever finds the
/// host device removed.
pub(crate) fn log_removal_context() {
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !(trail_on() || dred_any()) || SAID.swap(true, Ordering::Relaxed) {
        return;
    }
    tracing::error!("when the host device went: {}", removal_context());
    if dred_any() {
        let data = host().map(|h| h.removal_data(&[])).unwrap_or_default();
        tracing::error!("device-removed data{}", if data.is_empty() { "; none" } else { &data });
    }
}

/// Time spent in submissions since the last frame-rate line, in
/// microseconds: preparing them on the CPU (title memory copies, texture
/// detiling), then waiting for the GPU.
static SUBMISSION_US: [std::sync::atomic::AtomicU64; 2] =
    [std::sync::atomic::AtomicU64::new(0), std::sync::atomic::AtomicU64::new(0)];

/// After submissions: shader-written ranges compared and copied back into
/// title memory (microseconds, bytes that differed), since the last
/// frame-rate line.
static COPY_BACK: [std::sync::atomic::AtomicU64; 2] =
    [std::sync::atomic::AtomicU64::new(0), std::sync::atomic::AtomicU64::new(0)];

/// Of [`COPY_BACK`]'s time (PREP8): microseconds waited for the card to
/// fetch what shaders wrote in its memory (the relay's copy-queue round
/// trip, or the submitting thread's in `card_back`), and the bytes fetched.
static COPY_BACK_WAIT: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// The card's clock, for the frame line of every run, in microseconds since
/// the last one: how long the card had nothing of ours queued; how much of
/// that while the thread that holds the submission lock was working (the
/// card idle behind us: preparing and copying back are done with the card
/// standing); and how long that thread stood waiting for the card.
///
/// Every send of lists to the queue is followed by a signal on a fence of
/// the clock's own ([`Host::card_sent`]). A thread of the clock waits for
/// the newest signal and notes the moment the card reached it with nothing
/// newer sent; the next send ends that idle stretch.
static CARD_CLOCK_US: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// Of the thread that holds the submission lock: the microseconds it has
/// worked so far (preparing, copying back; not its waits for the card), and
/// since when it works now ([`now_us`] plus one; 0: it does not).
static WORKING: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// The thread that holds the submission lock starts (`on`) or stops
/// working; whether it worked until now.
fn working(on: bool) -> bool {
    let now = now_us() + 1;
    let since = WORKING[1].swap(if on { now } else { 0 }, Ordering::Relaxed);
    if since != 0 {
        WORKING[0].fetch_add(now.saturating_sub(since), Ordering::Relaxed);
    }
    since != 0
}

/// [`WORKING`] as of now: microseconds worked so far.
fn worked() -> u64 {
    let since = WORKING[1].load(Ordering::Relaxed);
    let now = if since != 0 { (now_us() + 1).saturating_sub(since) } else { 0 };
    WORKING[0].load(Ordering::Relaxed) + now
}

/// The thread that holds the submission lock stood waiting for the card
/// from `since` until now ([`CARD_CLOCK_US`]).
fn stood(since: std::time::Instant) {
    CARD_CLOCK_US[2].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
}

/// What [`CARD_CLOCK_US`] is measured with.
struct CardClock {
    fence: ID3D12Fence,
    /// Signals sent so far; and, while the card has reached the last of
    /// them, since when and what [`worked`] said then.
    state: Mutex<(u64, Option<(std::time::Instant, u64)>)>,
    sent: std::sync::Condvar,
}

// SAFETY: a fence (free-threaded) behind a lock.
unsafe impl Send for CardClock {}
// SAFETY: as above.
unsafe impl Sync for CardClock {}

/// The clock's thread: waits for the newest signal sent and notes when the
/// card got there with nothing newer behind it.
fn card_clock_watch(clock: &'static CardClock) {
    // SAFETY: a plain event of our own.
    let Ok(event) = (unsafe { CreateEventW(None, false, false, None) }) else {
        return;
    };
    let mut seen = 0;
    loop {
        let target = {
            let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
            while state.0 == seen {
                state = clock.sent.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            state.0
        };
        // SAFETY: the clock's fence and this thread's event.
        unsafe {
            if clock.fence.SetEventOnCompletion(target, event).is_ok() {
                WaitForSingleObject(event, INFINITE);
            }
        }
        seen = target;
        let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.0 == target && state.1.is_none() {
            state.1 = Some((std::time::Instant::now(), worked()));
        }
    }
}

/// For the frame-rate line: [`CARD_CLOCK_US`] per frame, `ms` being the
/// frame's time.
fn card_clock_line(frames: f64, ms: f64) {
    let [idle, behind, stood] = [0, 1, 2].map(|i| CARD_CLOCK_US[i].swap(0, Ordering::Relaxed) as f64 / 1000.0 / frames);
    tracing::info!(
        "the card's clock per frame: nothing of ours queued {idle:.1} ms (the card about {:.0}% busy by this count), \
         {behind:.1} ms of that while the submitting thread was working (the card idle behind us), the rest while the title \
         had not submitted; the submitting thread stood waiting for the card {stood:.1} ms",
        if ms > 0.0 { (100.0 * (1.0 - idle / ms)).clamp(0.0, 100.0) } else { 0.0 }
    );
}

/// Of the preparing: title memory copies (microseconds, bytes) and texture
/// refreshes (microseconds, bytes hashed), since the last frame-rate line.
pub(crate) static PREPARING: [std::sync::atomic::AtomicU64; 4] = [
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
];

/// Host buffers made since the start, as (count, bytes): in the upload heap
/// (staging, list scratch), shared with the processor (host copies of title
/// memory) and the graphics card's own (indirect arguments, twins' copies).
/// For the memory line: against what is alive, they show what was let go.
pub(crate) static MADE: [std::sync::atomic::AtomicU64; 6] = [const { std::sync::atomic::AtomicU64::new(0) }; 6];

/// What of that is alive now, for the memory line (`MADE` counts what was
/// ever made: 42,607 upload buffers, 77.9 GB, in five minutes of run 60,
/// and nothing said how many were alive): host lists; the lists' scratch
/// chunks and their bytes; of those, the chunks no list holds (kept for the
/// next list, [`Spare`]) and their bytes; chunks taken from those kept
/// instead of made, since the start; and the lists' other upload buffers
/// (texture data copied from buffers, scratch too big for a chunk) and
/// their bytes.
pub(crate) static ALIVE: [std::sync::atomic::AtomicU64; 8] = [const { std::sync::atomic::AtomicU64::new(0) }; 8];

/// About host lists, for the memory line: lists made by the host since the
/// start; preludes made (a list's second allocator and list, made when it
/// first needs one, [`lazy_prelude`]); and, in diagnostics builds, the
/// bytes the process's private memory grew by while lists were being made
/// (what a list costs: host objects with the driver's command memory; 631
/// lists were alive in run 65, each with a prelude it may never use).
/// Then the lists alive that were never reset since they were made: the
/// host sides of title lists the title made and has not used (a host list
/// cost 0.68 MB of private memory in run 69: 431 MB for the 632 the title
/// makes at its start).
pub(crate) static LISTS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// The process's private bytes (diagnostics: around the making of lists).
#[cfg(feature = "diagnostics")]
fn private_bytes() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    c.PagefileUsage as u64
}

/// What the runtime does when the host GPU fails for good: report it like a
/// crash and end the run. The console has no such state, and carrying on
/// draws nothing at seconds per frame.
static ON_FAILURE: OnceLock<fn(&str) -> !> = OnceLock::new();

/// Sets what a host GPU failure does (the runtime's crash report).
pub fn on_failure(report: fn(&str) -> !) {
    let _ = ON_FAILURE.set(report);
}

/// Ends the run on a host GPU failure: what failed, the removal reason and
/// the debug layer's first error, if any (`VICTORY_D3D12_DEBUG=1` in a
/// diagnostics build names the command).
pub(crate) fn fail(what: std::fmt::Arguments) -> ! {
    let mut text = what.to_string();
    if let Some(host) = host() {
        // SAFETY: a plain query.
        if let Err(e) = unsafe { host.device.GetDeviceRemovedReason() } {
            text.push_str(&format!("; device removed: {e}"));
            // A snapshot of memory, once; the failure report below is the original error.
            crate::oomrec::state(host, crate::oomrec::StateKind::DeviceRemoved, Some(e.code().0));
            log_removal_context();
        }
        match host.log_messages() {
            Some(first) => text.push_str(&format!("; debug layer: {first}")),
            None if host.messages.is_none() => text.push_str(
                "; a diagnostics build with VICTORY_D3D12_DEBUG=1 names the command",
            ),
            None => {}
        }
    }
    tracing::error!("{text}");
    // Tests have no log: the reason goes to their output.
    #[cfg(test)]
    eprintln!("host GPU failure: {text}");
    match ON_FAILURE.get() {
        Some(report) => report(&text),
        None => std::process::abort(),
    }
}

static HOST: OnceLock<Option<Host>> = OnceLock::new();

/// The host GPU if it is made already.
#[cfg(feature = "diagnostics")]
pub(crate) fn made_host() -> Option<&'static Host> {
    HOST.get()?.as_ref()
}

impl Host {
    /// Ticks a second of the timestamps of the host queue's lists (0 if not
    /// known): `crate::streamline` times DLSS on the card with them.
    pub(crate) fn timestamp_frequency(&self) -> u64 {
        // SAFETY: a plain query.
        unsafe { self.queue.GetTimestampFrequency() }.unwrap_or(0)
    }
}

/// The host GPU, created on first use; `None` without one (a run then
/// behaves as before: nothing executes).
pub(crate) fn host() -> Option<&'static Host> {
    HOST.get_or_init(|| match create() {
        Ok(host) => Some(host),
        Err(e) => {
            tracing::warn!(error = %e, "no host D3D12 device; command lists will not run");
            None
        }
    })
    .as_ref()
}

/// `VICTORY_VRAM_BALLAST_MB=N`: N MB of the card's own memory held from the
/// start to the exit, so a big card behaves as a small one (its usage and the
/// room left are what our gates and sweeps see).
fn vram_ballast_mb() -> Option<u64> {
    ballast_from(std::env::var("VICTORY_VRAM_BALLAST_MB").ok().as_deref())
}

pub(crate) fn ballast_from(raw: Option<&str>) -> Option<u64> {
    raw.and_then(|v| v.trim().parse::<u64>().ok()).filter(|&mb| mb > 0)
}

/// Sizes (MB) of the buffers that make `total_mb`: 256 MB each, the rest last.
pub(crate) fn ballast_chunks(total_mb: u64) -> Vec<u64> {
    let mut v = vec![256; (total_mb / 256) as usize];
    if total_mb % 256 > 0 {
        v.push(total_mb % 256);
    }
    v
}

/// What holds the ballast until the process ends.
static BALLAST: Mutex<Vec<ID3D12Resource>> = Mutex::new(Vec::new());

fn hold_ballast(device: &ID3D12Device, queue: &ID3D12CommandQueue, adapter: Option<&IDXGIAdapter3>, total_mb: u64) {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let mut held: Vec<ID3D12Resource> = Vec::new();
    let mut mb_held = 0u64;
    for mb in ballast_chunks(total_mb) {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: mb << 20,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a device-local buffer, made resident at once.
        let made = unsafe {
            device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut buffer,
                )
                .and_then(|()| {
                    let b = buffer.as_ref().ok_or_else(windows::core::Error::empty)?;
                    let pageable: ID3D12Pageable = b.cast()?;
                    device.MakeResident(&[Some(pageable)])
                })
        };
        match (made, buffer) {
            (Ok(()), Some(b)) => {
                mb_held += mb;
                held.push(b);
            }
            (Err(e), _) => {
                tracing::warn!(error = %e, mb, "VRAM ballast: a buffer could not be made");
                break;
            }
            _ => break,
        }
    }
    // Touch each once (a copy of 64 KiB from the first) so the driver backs them.
    // SAFETY: a short copy list on the direct queue, waited for.
    let touched = unsafe {
        (|| -> windows::core::Result<()> {
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            if let Some((first, rest)) = held.split_first() {
                for b in rest {
                    list.CopyBufferRegion(b, 0, first, 0, 64 << 10);
                }
            }
            list.Close()?;
            queue.ExecuteCommandLists(&[Some(list.cast()?)]);
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let event = CreateEventW(None, false, false, None)?;
            queue.Signal(&fence, 1)?;
            fence.SetEventOnCompletion(1, event)?;
            WaitForSingleObject(event, INFINITE);
            let _ = windows::Win32::Foundation::CloseHandle(event);
            Ok(())
        })()
    };
    if let Err(e) = touched {
        tracing::warn!(error = %e, "VRAM ballast: touch failed");
    }
    let mut local = (0u64, 0u64);
    if let Some(a) = adapter {
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: a plain query that fills our structure.
        if unsafe { a.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info) }.is_ok() {
            local = (info.Budget >> 20, info.CurrentUsage >> 20);
        }
    }
    tracing::info!(
        "VRAM ballast: {} MB held, local budget now {} MB ({} MB in use, {} MB left)",
        mb_held,
        local.0,
        local.1,
        local.0.saturating_sub(local.1)
    );
    BALLAST.lock().unwrap_or_else(|e| e.into_inner()).extend(held);
}

fn create() -> windows::core::Result<Host> {
    // SAFETY: plain D3D12 object creation with valid descriptions.
    unsafe {
        // The debug layer only in builds with diagnostics.
        let debug = cfg!(feature = "diagnostics") && crate::switch::on("VICTORY_D3D12_DEBUG");
        if debug {
            let mut layer: Option<ID3D12Debug> = None;
            match D3D12GetDebugInterface(&mut layer) {
                Ok(()) => layer.iter().for_each(|l| l.EnableDebugLayer()),
                Err(e) => tracing::warn!(error = %e, "no D3D12 debug layer"),
            }
            // GPU-based validation (`VICTORY_D3D12_GBV`): out-of-range
            // descriptor heap indices and the like become messages naming
            // the command instead of page faults. Without state tracking
            // (directly indexed textures are not transitioned).
            if crate::switch::on("VICTORY_D3D12_GBV")
                && let Some(l) = &layer
            {
                if let Ok(d1) = l.cast::<ID3D12Debug1>() {
                    d1.SetEnableGPUBasedValidation(true);
                }
                if let Ok(d2) = l.cast::<ID3D12Debug2>() {
                    d2.SetGPUBasedValidationFlags(
                        D3D12_GPU_BASED_VALIDATION_FLAGS_DISABLE_STATE_TRACKING,
                    );
                }
                tracing::info!("GPU-based validation on");
            }
        }
        // Diagnostics: device-removed data (the command that faulted, the
        // faulting address), read when the device is removed.
        if dred_any() {
            let mut dred: Option<ID3D12DeviceRemovedExtendedDataSettings> = None;
            if D3D12GetDebugInterface(&mut dred).is_ok()
                && let Some(dred) = dred
            {
                if dred_on() || dred_light() {
                    dred.SetAutoBreadcrumbsEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
                }
                dred.SetPageFaultEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
                tracing::info!(
                    breadcrumbs = dred_on() || dred_light(),
                    markers = dred_on(),
                    "crash tracing on (device-removed data)"
                );
            } else {
                tracing::warn!("crash tracing asked for and not there: no device-removed data settings");
            }
        }
        let mut device: Option<ID3D12Device> = None;
        // Diagnostics: the software adapter, on which a shader's wild access
        // is an access violation in this process (a crash report with the
        // address and instruction) instead of a GPU fault and driver reset.
        if cfg!(feature = "diagnostics") && crate::switch::on("VICTORY_D3D12_WARP") {
            let adapter = warp_adapter()?;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device)?;
            tracing::info!("host device on the software adapter (WARP)");
        } else {
            let made = D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device);
            // The runtime this runs on (`D3D12\` beside the exe or Windows'
            // own), also when the device was refused.
            crate::d3d12core::log();
            made?;
            // Whether a GPU hang ends the run or freezes the PC (#1054).
            crate::tdr::log();
        }
        let device = device.ok_or_else(windows::core::Error::empty)?;
        // Before anything is made with it (`VICTORY_RECORD`).
        #[cfg(feature = "diagnostics")]
        crate::replay::record::from_env(&device);
        // The samplers of the cache's list are the device's first, before
        // any heap, view or root signature (`VICTORY_SAMPLER_FIRST`).
        crate::pipeline::device_made(&device);
        // `VICTORY_D3D12_BACKGROUND=0`: the runtime's background work (the
        // driver compiling shaders again on the "D3D Background Thread"s,
        // for minutes after pipelines were made or loaded) is switched off.
        // An experiment: while those threads ran, the same shot took
        // 1,000-1,200 ms a frame, and 830-950 ms from the moment they
        // stopped (run 54, 08:32:01 to 08:32:06). Left as it is by default:
        // whether the card is slower with the shaders it then keeps is not
        // known.
        if std::env::var_os("VICTORY_D3D12_BACKGROUND").is_some_and(|v| v == "0")
            && let Ok(device6) = device.cast::<ID3D12Device6>()
        {
            let set = device6.SetBackgroundProcessingMode(
                D3D12_BACKGROUND_PROCESSING_MODE_DISABLE_BACKGROUND_WORK,
                D3D12_MEASUREMENTS_ACTION_KEEP_ALL,
                None,
                None,
            );
            tracing::info!(ok = set.is_ok(), "the host's background shader work is switched off (VICTORY_D3D12_BACKGROUND=0)");
        }
        // the widest wave the GPU runs: 32 (NVIDIA) gets console wave64 compute programs whose
        // cross-lane code stays in 32-lane halves translated for waves of 32
        let mut o1 = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
        if device
            .CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS1, (&raw mut o1).cast(), size_of_val(&o1) as u32)
            .is_ok()
        {
            tracing::info!(min = o1.WaveLaneCountMin, max = o1.WaveLaneCountMax, "host wave lanes");
            victory_shader::emit::set_host_max_wave(o1.WaveLaneCountMax);
            // (RDNA has waves of 32 and 64, the vendor's older cards of 64 alone.)
            let amd = crate::indirect::amd(&device);
            victory_shader::emit::set_host_rdna(amd && o1.WaveLaneCountMin == 32 && o1.WaveLaneCountMax == 64);
        }
        // What later work depends on, in every run's log (tiers as the API
        // numbers them: 10 is 1.0; 0 where a query fails). After flamingo
        // 87afcb05b.
        {
            let mut o = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
            let mut o5 = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
            let mut o7 = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
            let mut o16 = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
            let _ = device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, (&raw mut o).cast(), size_of_val(&o) as u32);
            let _ = device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, (&raw mut o5).cast(), size_of_val(&o5) as u32);
            let _ = device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS7, (&raw mut o7).cast(), size_of_val(&o7) as u32);
            let _ = device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS16, (&raw mut o16).cast(), size_of_val(&o16) as u32);
            tracing::info!(
                ray_tracing = o5.RaytracingTier.0,
                binding = o.ResourceBindingTier.0,
                mesh = o7.MeshShaderTier.0,
                upload_heaps = o16.GPUUploadHeapSupported.as_bool(),
                "host capabilities"
            );
        }
        // Whether windows can lie in the card's memory (`VICTORY_WINDOWS_BAR_MB`,
        // `VICTORY_SEND_BAR`), said at the start of every run and in every
        // memory line, not only when a switch first asks.
        mapped_card_memory_of(&device);
        let messages = debug
            .then(|| device.cast::<ID3D12InfoQueue>().ok())
            .flatten();
        // Streamline is given the device (DLSS, `VICTORY_DLSS`); for frame
        // generation (`VICTORY_FRAMEGEN`) the direct queue is made through
        // its device proxy.
        let queue: ID3D12CommandQueue = match crate::streamline::device_made(&device) {
            Some(queue) => queue,
            None => device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })?,
        };
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let event = CreateEventW(None, false, false, None)?;
        let rtvs: ID3D12DescriptorHeap =
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: RTV_RING,
                ..Default::default()
            })?;
        let rtv_cpu = rtvs.GetCPUDescriptorHandleForHeapStart().ptr;
        let rtv_size = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV);
        let dsvs: ID3D12DescriptorHeap =
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV,
                NumDescriptors: RTV_RING,
                ..Default::default()
            })?;
        let dsv_cpu = dsvs.GetCPUDescriptorHandleForHeapStart().ptr;
        let dsv_size = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_DSV);
        let adapter = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
            .and_then(|factory| factory.EnumAdapterByLuid::<IDXGIAdapter3>(device.GetAdapterLuid()))
            .ok();
        tracing::info!("host D3D12 device ready");
        crate::upload::reserve_early();
        if let Some(mb) = vram_ballast_mb() {
            hold_ballast(&device, &queue, adapter.as_ref(), mb);
        }
        Ok(Host {
            device,
            queue,
            fence,
            submitted: Mutex::new(0),
            event,
            rtvs,
            rtv_cpu,
            rtv_size,
            dsvs,
            dsv_cpu,
            dsv_size,
            next_dsv: AtomicU32::new(0),
            messages,
            next_rtv: AtomicU32::new(0),
            presenter: Mutex::new(None),
            title_stock: Default::default(),
            adapter,
            fallback_view: OnceLock::new(),
            fallback_sampler: OnceLock::new(),
        })
    }
}

impl Host {
    /// The driver's version, as the system counts it (0: not known).
    pub(crate) fn driver(&self) -> i64 {
        let adapter = self.adapter.as_ref();
        // SAFETY: a plain query.
        adapter.map_or(0, |a| unsafe { a.CheckInterfaceSupport(&IDXGIDevice::IID) }.unwrap_or(0))
    }
}

/// DXGI may return hardware for `EnumWarpAdapter` (notably under Proton).
/// Reject it before creating a device in diagnostics' software-only mode.
pub(crate) fn warp_adapter() -> windows::core::Result<IDXGIAdapter> {
    // SAFETY: plain DXGI adapter queries.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
        let adapter: IDXGIAdapter = factory.EnumWarpAdapter()?;
        let desc = adapter.cast::<IDXGIAdapter1>()?.GetDesc1()?;
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
            tracing::warn!(
                vendor = format_args!("{:#x}", desc.VendorId),
                flags = format_args!("{:#x}", desc.Flags),
                "DXGI did not identify the WARP adapter as software; refusing device"
            );
            return Err(windows::core::Error::from_hresult(
                windows::Win32::Foundation::E_FAIL,
            ));
        }
        Ok(adapter)
    }
}

/// The ring's byte share of a whole, in percent (0 when the whole is 0). Pure so
/// the frame line's share arithmetic is testable (EPOCH-COUNT-REVIEW-3 P1-A: the
/// share must use the same captured per-frame value as the MB field, not a
/// re-swapped counter).
pub(crate) fn ring_share_pct(part: f64, whole: f64) -> f64 {
    if whole > 0.0 {
        100.0 * part / whole
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ring_share_and_capture_once_arithmetic() {
        use super::ring_share_pct;
        // The live ring's true shares (run 20261202-085042): 7.71 of 16.80 fetched
        // (~46%), 7.71 of 7.83 landed (~98%). The line must print these, not 0%.
        assert!((ring_share_pct(7.71, 16.80) - 45.9).abs() < 0.1);
        assert!((ring_share_pct(7.71, 7.83) - 98.5).abs() < 0.1);
        assert_eq!(ring_share_pct(5.0, 0.0), 0.0);
        // Capture-once: n reads a captured per-frame value, so the MB field and the
        // share see the SAME number (a per-read swap would give the share 0).
        let once = vec![7.71_f64, 16.80_f64];
        let n = |i: usize| once[i];
        assert_eq!(n(0), n(0));
        assert!((ring_share_pct(n(0), n(1)) - 45.9).abs() < 0.1);
    }

    /// Foxhound pull request 460, adapted: the asking made beside the
    /// submission's first steps is not made a second time by the front
    /// refresh when its spans are unchanged and no flight was waited for or
    /// settled; it is made again when they were, and nothing changes when
    /// the beside asking was not made (the default in this tree).
    #[test]
    fn the_front_refresh_asks_again_only_when_the_beside_asking_does_not_stand() {
        use super::{Batch, asked_beside_stands};
        let stands = |once, ask_first, beside_done, redone| {
            let mut batch = Batch::default();
            batch.asked_beside = asked_beside_stands(once, ask_first, beside_done, redone);
            !batch.front_asks_again()
        };
        // VICTORY_ASK_FIRST=1, the beside asking made on these spans, no
        // settle since: the second asking (where `guard_ahead` stood) is
        // skipped.
        assert!(stands(true, true, true, false), "the beside asking stands: the front refresh must not ask again");
        // The controls: each alone makes the front refresh ask again.
        // A flight was waited for, or a sweep settled, after the asking.
        assert!(!stands(true, true, true, true), "a settle: the front refresh must ask again");
        // The beside asking failed (its thread panicked).
        assert!(!stands(true, true, false, false), "no beside asking was made: the front refresh asks");
        // VICTORY_ASK_FIRST=0: the asking stayed on the submitting thread.
        assert!(!stands(true, false, true, false), "ask_first off: the front refresh asks, as before");
        // VICTORY_ASK_ONCE=0: no beside asking is started at all.
        assert!(!stands(false, true, true, false), "ask_once off: no beside asking, the front refresh asks");
    }

    #[test]
    fn write_states_stand_alone_when_asked() {
        use super::{legal_for, write_alone_with};
        // Copy source with copy destination (console: copies inside one
        // subresource): kept as is by default, the write alone when asked.
        assert_eq!(write_alone_with(0xc00, false), 0xc00);
        assert_eq!(write_alone_with(0xc00, true), 0x400);
        // Read-only combinations and single states are never changed.
        assert_eq!(write_alone_with(0x20 | 0x40 | 0x80, true), 0xe0);
        assert_eq!(write_alone_with(0x8, true), 0x8);
        assert_eq!(write_alone_with(0, true), 0);
        // A forbidden write is dropped first, so the reads stay
        // (render target on a texture without the flag).
        assert_eq!(legal_for(0, 0x4 | 0x80), 0x80);
    }

    #[test]
    fn ballast_parses_and_splits() {
        assert_eq!(super::ballast_from(None), None);
        assert_eq!(super::ballast_from(Some("0")), None);
        assert_eq!(super::ballast_from(Some("x")), None);
        assert_eq!(super::ballast_from(Some(" 8192 ")), Some(8192));
        let c = super::ballast_chunks(8192);
        assert_eq!((c.len(), c.iter().sum::<u64>()), (32, 8192));
        assert_eq!(super::ballast_chunks(300), vec![256, 44]);
        assert!(super::ballast_chunks(100) == vec![100]);
    }

    use super::{SPARE_BIG, SPARE_KEPT, SPARE_MOST, Spare, spare_limit, upload_alloc_size};

    #[test]
    fn spare_limit_honors_big_pool_on_limited_hosts_and_explicit_override() {
        assert_eq!(spare_limit(None, true, false, false), SPARE_KEPT);
        assert_eq!(spare_limit(None, true, true, true), SPARE_BIG);
        assert_eq!(spare_limit(None, true, true, false), SPARE_MOST);
        assert_eq!(spare_limit(Some(64), true, true, true), 64 << 20);
    }

    #[test]
    fn spare_trim_to_keeps_newest_entries_up_to_floor() {
        let mut s = Spare::new();
        assert!(s.give(1, 30, 100).is_none());
        assert!(s.give(2, 40, 100).is_none());
        assert!(s.give(3, 25, 100).is_none());
        assert_eq!(s.trim_to(65), vec![(1, 30)]);
        assert_eq!(s.bytes, 65);
        assert_eq!(s.take(25), Some(3));
        assert_eq!(s.take(40), Some(2));
        assert_eq!(s.bytes, 0);
    }

    #[test]
    fn upload_alloc_size_rounds_to_power_of_two_and_megabytes() {
        assert_eq!(upload_alloc_size(1), 4096);
        assert_eq!(upload_alloc_size(4096), 4096);
        assert_eq!(upload_alloc_size(4097), 8192);
        assert_eq!(upload_alloc_size(512 << 10), 512 << 10);
        assert_eq!(upload_alloc_size((1 << 20) + 1), 2 << 20);
    }

    /// (UP #3379's test.) A list keeps an object once until its reset when
    /// asked to; every time when not.
    #[test]
    fn keep_once_keeps_an_object_once_until_the_reset() {
        let Some(host) = super::host() else { return };
        let list = host.new_list().unwrap();
        let (a, _) = host.upload_buffer(256).unwrap();
        let (b, _) = host.upload_buffer(256).unwrap();
        for _ in 0..100 {
            list.keep_as(&a, true);
        }
        assert_eq!(list.deferred().kept.len(), 1);
        list.keep_as(&b, true);
        assert_eq!(list.deferred().kept.len(), 2);
        list.close();
        host.execute(&[&list]);
        list.reset();
        assert!(list.deferred().kept.is_empty() && list.deferred().kept_once.is_empty());
        list.keep_as(&a, true);
        list.keep_as(&a, false);
        list.keep_as(&a, false);
        assert_eq!(list.deferred().kept.len(), 3, "off: kept every time, as before");
        list.close();
    }

    /// (avatarmanz PR #474.) A list whose submission has landed holds no
    /// scratch chunks until its reset: they go to the spare pool; the next
    /// list and the list itself after its reset still get scratch.
    #[test]
    fn a_landed_list_gives_its_scratch_back_before_its_reset() {
        let Some(host) = super::host() else { return };
        if !super::scratch_pool() || !super::scratch_at_landing() {
            return;
        }
        let list = host.new_list().unwrap();
        for _ in 0..3 {
            assert!(list.scratch(1 << 20).is_some());
        }
        assert!(!list.scratch.lock().unwrap().chunks.is_empty());
        list.close();
        host.execute(&[&list]);
        list.release_scratch();
        {
            let s = list.scratch.lock().unwrap();
            assert!(s.chunks.is_empty(), "a landed list kept {} chunks", s.chunks.len());
            assert_eq!((s.current, s.used), (0, 0));
        }
        let next = host.new_list().unwrap();
        assert!(next.scratch(1 << 20).is_some());
        next.close();
        list.reset();
        assert!(list.scratch(256).is_some());
        list.close();
    }

    /// A list of ours is found by its name, with the debug layer's note or not.
    #[cfg(feature = "diagnostics")]
    #[test]
    fn a_list_is_found_by_the_number_in_its_name() {
        assert_eq!(super::list_number("victory host list 7"), Some(7));
        assert_eq!(super::list_number("victory host list 158 (debug layer indirect)"), Some(158));
        assert_eq!(super::list_number("victory host list 7x"), None);
        assert_eq!(super::list_number("victory host list 7 x"), None);
        assert_eq!(super::list_number("another list 7"), None);
        assert_eq!(super::list_number(""), None);
    }

    /// What is there of a range some of whose pages are not: those bytes,
    /// counted, and zeros for the rest, whatever the buffer held.
    #[test]
    fn what_is_there_is_read_and_the_rest_is_zeros() {
        use windows_sys::Win32::System::Memory::*;
        const SIZE: usize = 0x8_0000;
        // SAFETY: a reservation of ours; only committed pages are written.
        unsafe {
            let at = VirtualAlloc(std::ptr::null(), SIZE, MEM_RESERVE, PAGE_NOACCESS).cast::<u8>();
            assert!(!at.is_null());
            // 0-0x1_1000 and 0x3_0000-0x4_0000 are there.
            for (from, len) in [(0, 0x1_1000), (0x3_0000, 0x1_0000)] {
                assert!(!VirtualAlloc(at.add(from).cast(), len, MEM_COMMIT, PAGE_READWRITE).is_null());
                at.add(from).write_bytes(0x5a, len);
            }
            // From an address inside a page, as textures are packed.
            let mut out = vec![0x77u8; SIZE - 0x300];
            assert_eq!(super::read_there(at.add(0x300), &mut out), 0x1_1000 - 0x300 + 0x1_0000);
            for (i, &b) in out.iter().enumerate() {
                let from = i + 0x300;
                let there = from < 0x1_1000 || (0x3_0000..0x4_0000).contains(&from);
                assert_eq!(b, if there { 0x5a } else { 0 }, "byte {from:#x}");
            }
            // All there: one read.
            let mut out = vec![0x77u8; 0x1_0000];
            assert_eq!(super::read_there(at.add(0x1000), &mut out), 0x1_0000);
            assert!(out.iter().all(|&b| b == 0x5a));
            // Nothing there.
            let mut out = vec![0x77u8; 0x1_0000];
            assert_eq!(super::read_there(at.add(0x5_0000), &mut out), 0);
            assert!(out.iter().all(|&b| b == 0));
            assert_ne!(VirtualFree(at.cast(), 0, MEM_RELEASE), 0);
        }
    }

    /// mem5 (#47): zeroing only the gaps and then reading the runs gives
    /// the same bytes as the old zero-everything-first, for runs that cover
    /// a buffer in part (gaps over memory that is there and holds data,
    /// runs over pages that are not there, touching and lone runs), from a
    /// buffer full of other bytes.
    #[test]
    fn gaps_only_zeroing_equals_zeroing_everything_first() {
        use windows_sys::Win32::System::Memory::*;
        const SIZE: usize = 0x8_0000;
        // SAFETY: a reservation of ours; only committed pages are written.
        unsafe {
            let at = VirtualAlloc(std::ptr::null(), SIZE, MEM_RESERVE, PAGE_NOACCESS).cast::<u8>();
            assert!(!at.is_null());
            for (from, len) in [(0, 0x2_1000), (0x3_0000, 0x1_0000), (0x6_0000, 0x2_0000)] {
                assert!(!VirtualAlloc(at.add(from).cast(), len, MEM_COMMIT, PAGE_READWRITE).is_null());
                for i in 0..len {
                    at.add(from + i).write((from + i) as u8 | 1);
                }
            }
            let start = at as usize + 0x300;
            let len = SIZE - 0x300 - 0x500;
            let r = |from: usize, n: usize| (start + from, n);
            let cases: Vec<Vec<(usize, usize)>> = vec![
                vec![(start, len)],
                vec![r(0, 0x100)],
                vec![r(0x40, 0x1_0000), r(0x1_0040, 0x800), r(0x2_8000, 0x1_4000)],
                vec![r(0x1000, 0x2000), r(0x5_0000, 0x1_8000), r(len - 0x10, 0x10)],
                vec![r(0x2_f000, 0x3000), r(0x7_0000, len - 0x7_0000)],
                vec![],
            ];
            for runs in cases {
                let mut old = vec![0xa5u8; len];
                old.fill(0);
                let got_old = super::read_runs(&mut old, start, runs.clone());
                let mut new = vec![0xa5u8; len];
                super::zero_between(&mut new, start, &runs);
                let got_new = super::read_runs(&mut new, start, runs.clone());
                assert_eq!(got_old, got_new, "{runs:x?}");
                assert!(old == new, "bytes differ for runs {runs:x?}");
            }
            assert_ne!(VirtualFree(at.cast(), 0, MEM_RELEASE), 0);
        }
    }

    /// Only what lies between, before and after the runs is zeroed.
    #[test]
    fn only_bytes_outside_the_runs_are_zeroed() {
        let mut dst = [7u8; 16];
        super::zero_between(&mut dst, 100, &[(102, 3), (104, 2), (110, 4)]);
        assert_eq!(dst, [0, 0, 7, 7, 7, 7, 0, 0, 0, 0, 7, 7, 7, 7, 0, 0]);
        let mut dst = [7u8; 4];
        super::zero_between(&mut dst, 100, &[(100, 4)]);
        assert_eq!(dst, [7; 4]);
        super::zero_between(&mut dst, 100, &[]);
        assert_eq!(dst, [0; 4]);
    }

    /// Zeros for a title destination that went meanwhile are no fault.
    #[test]
    fn zeros_where_nothing_is_are_lost() {
        use windows_sys::Win32::System::Memory::*;
        // SAFETY: a reservation of ours, its first page committed.
        unsafe {
            let at = VirtualAlloc(std::ptr::null(), 1 << 16, MEM_RESERVE, PAGE_NOACCESS).cast::<u8>();
            assert!(!VirtualAlloc(at.cast(), 4096, MEM_COMMIT, PAGE_READWRITE).is_null());
            at.write_bytes(7, 4096);
            super::zero(at, 4096);
            assert!(std::slice::from_raw_parts(at, 4096).iter().all(|&b| b == 0));
            super::zero(at.add(4096), 4096);
            VirtualFree(at.cast(), 0, MEM_RELEASE);
        }
    }

    #[test]
    fn sparse_copies_preserve_islands_and_observe_remaps() {
        use windows_sys::Win32::System::Memory::*;
        const N: usize = 5 << 16;
        // SAFETY: we reserve a private region, commit selected pages inside it,
        // and only directly access the pages while they are writable.
        unsafe {
            let base = VirtualAlloc(std::ptr::null(), N, MEM_RESERVE, PAGE_NOACCESS).cast::<u8>();
            assert!(!base.is_null());
            let mut expected = vec![0; N];
            for (offset, value) in [(0, 9), (2 << 16, 37), (N - 4096, 85)] {
                let at = base.add(offset);
                assert_eq!(VirtualAlloc(at.cast(), 4096, MEM_COMMIT, PAGE_READWRITE), at.cast());
                at.write_bytes(value, 4096);
                expected[offset..offset + 4096].fill(value);
            }
            for remap in [false, true] {
                if remap {
                    let mut old = 0;
                    assert_ne!(VirtualProtect(base.cast(), 4096, PAGE_NOACCESS, &mut old), 0);
                    expected[..4096].fill(0);
                    let at = base.add(1 << 16);
                    assert_eq!(VirtualAlloc(at.cast(), 4096, MEM_COMMIT, PAGE_READWRITE), at.cast());
                    at.write_bytes(0xc7, 4096);
                    expected[1 << 16..(1 << 16) + 4096].fill(0xc7);
                }
                let mut out = vec![0xee; N];
                super::copy_mapped(out.as_mut_ptr().add(27), base.add(27), N - 54, false);
                assert_eq!(out[27..N - 27], expected[27..N - 27]);
                assert!(out[..27].iter().chain(&out[N - 27..]).all(|&v| v == 0xee));
            }
            assert_ne!(VirtualFree(base.cast(), 0, MEM_RELEASE), 0);
        }
    }

    use super::*;

    #[test]
    fn warp_adapter_accepts_only_software() {
        // This probes DXGI without creating a D3D12 device or running a title.
        // SAFETY: plain DXGI adapter queries.
        let raw = unsafe {
            let Ok(factory) = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
            else {
                return;
            };
            factory.EnumWarpAdapter::<IDXGIAdapter>()
        };
        let Ok(raw) = raw else { return };
        // SAFETY: EnumWarpAdapter returns a DXGI adapter, which implements
        // IDXGIAdapter1; `raw` owns that interface.
        let desc = unsafe { raw.cast::<IDXGIAdapter1>().unwrap().GetDesc1().unwrap() };
        eprintln!(
            "EnumWarpAdapter: vendor={:#x}, flags={:#x}",
            desc.VendorId, desc.Flags
        );
        assert_eq!(
            warp_adapter().is_ok(),
            desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0,
        );
    }
}

/// The batches of clamped records in one scratch buffer
/// ([`HostList::batch_place`]).
const BATCHES: u32 = 8;

/// A host command list and its allocator, always used together.
pub(crate) struct HostList {
    allocator: ID3D12CommandAllocator,
    pub(crate) list: ID3D12GraphicsCommandList,
    /// Work for submission time, in recorded order.
    deferred: Mutex<Deferred>,
    /// Upload memory for data the list's draws make (expanded vertices),
    /// reused after a reset.
    scratch: Mutex<Scratch>,
    /// Host texture states the list assumes, by host copy: at its start and
    /// at its end. Lists are recorded on many threads and run in submission
    /// order, so the transitions from a texture's real state are made at
    /// submission, in `prelude`. Holding the copies keeps every texture the
    /// list names alive until it is reset, even if the title releases the
    /// resource first.
    states: Mutex<States>,
    /// What the list does with depth textures that have a colour twin, by
    /// twin ([`TwinUse`]).
    twins: Mutex<ByCopy<TwinUse>>,
    /// Whether the draw or dispatch being recorded writes any twin (`PR #347`
    /// fast-path so `twins_written` skips locking `twins` otherwise).
    twins_writing: std::sync::atomic::AtomicBool,
    /// The list that runs those transitions just before this one, made
    /// when the list first has such transitions ([`lazy_prelude`]).
    prelude: prelude_pool::Slot,
    /// The pipelines the list binds, for reports of slow submissions.
    pipelines: std::sync::Arc<Mutex<std::collections::BTreeSet<String>>>,
    /// What its indirect executions ran, for the report of a removed device.
    #[cfg(feature = "diagnostics")]
    indirects: indirects::Shared,
    /// The work its indirect executions may still do (`indirect`): a
    /// shader-writable word, zeroed when the list is submitted, and after
    /// it what the clamp notes about mesh records. In memory the CPU maps.
    budget: OnceLock<Option<(ID3D12Resource, usize)>>,
    /// The same words in the card's own memory ([`card_budget`]), which the
    /// clamp uses instead when there is one: zeroed in the list before its
    /// first clamp, its notes copied to `budget` when the list closes.
    card_budget: OnceLock<Option<ID3D12Resource>>,
    /// Device-local scratch buffer for clamped indirect arguments (`indirect`),
    /// grown to the largest indirect execution recorded on the list.
    indirect_args: Mutex<Option<(ID3D12Resource, u64)>>,
    /// Scratch buffers of the batched clamps (`crate::indirect::batch`), and
    /// how many batches of this recording have a place in them.
    batch_args: Mutex<(Vec<ID3D12Resource>, u32)>,
    /// Refreshes of host copies that a thread of ours is still finding, and
    /// where among the list's steps they belong ([`aside`]).
    coming: Mutex<Option<(usize, std::sync::Arc<aside::Coming>)>>,
    /// The heap pass asked for and carried since the reset
    /// (`crate::passframe`, counters only).
    pub(crate) pass_note: crate::passframe::Note,
    /// Another number each time something changes that what a draw reads
    /// depends on ([`HostList::changed_something`]); no two lists have the
    /// same.
    epoch: std::sync::atomic::AtomicU64,
    /// The upscaling (`crate::streamline`) recorded in the list, noted for
    /// the present after its submission; 0 for none.
    upscale: std::sync::atomic::AtomicU64,
    /// The copy of the colour without the interface (`crate::streamline`)
    /// recorded in the list, noted likewise; 0 for none.
    hudless: std::sync::atomic::AtomicU64,
    /// Counts the list in [`ALIVE`] while it lives.
    _alive: Counted,
    /// The texts of the markers `note_op` set, in order (for device-removed
    /// data without marker texts), with the host GPU range a copy reads.
    #[cfg(feature = "diagnostics")]
    notes: std::sync::Arc<Mutex<Vec<Note>>>,
    /// With `VICTORY_GPU_TIMING`: a GPU timestamp before each noted command
    /// and at the end, and where they are read back.
    #[cfg(feature = "diagnostics")]
    stamps: OnceLock<Option<(ID3D12QueryHeap, ID3D12Resource)>>,
}

/// A list's prelude: an allocator and a closed list.
type Prelude = (ID3D12CommandAllocator, ID3D12GraphicsCommandList);

/// Whether a host list's prelude is made when the list first needs one. A
/// prelude runs the texture transitions and twin copies a list needs before
/// it; lists that name no texture never have one, and every host list was
/// made with one all the same: twice the host objects per list, for the
/// title's 630 lists and for every list made anew.
/// `VICTORY_LAZY_PRELUDE=0`: made with the list, as before.
fn lazy_prelude() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LAZY_PRELUDE").is_none_or(|v| v != "0"))
}

/// `prelude_shared_alloc` (`VICTORY_PRELUDE_SHARED_ALLOC`, default 0: every
/// host list records its prelude into its own allocator, as before; `1`: all
/// preludes recorded for one submission share ONE command allocator, and
/// `Batch::add` keeps its last-key cache).
///
/// D3D12: an allocator may back any number of command lists as long as at
/// most one of them is in the recording state at a time, and it is reset
/// only after every list recorded from it has finished on the GPU. A
/// submission's preludes are recorded on the submitting thread, one list
/// after another ([`Host::submit`]); the shared allocator is then held by
/// the submission's [`Flight`] (or until the synchronous wait returns) and
/// returned to the pool on drop, which is only after that wait
/// ([`SharedPreludeAlloc`]).
pub(crate) static PRELUDE_SHARED_ALLOC: Live = Live::new(
    "prelude_shared_alloc",
    "VICTORY_PRELUDE_SHARED_ALLOC",
    &["0", "1"],
    "One command allocator for a submission's preludes and Batch::add's last-key cache (VICTORY_PRELUDE_SHARED_ALLOC)",
);

/// [`PRELUDE_SHARED_ALLOC`] in effect now.
fn prelude_shared_alloc() -> bool {
    PRELUDE_SHARED_ALLOC.now_text() == "1"
}

/// Command allocators kept for shared preludes, each returned only after the
/// GPU finished every list recorded from it (bounded: what is in flight).
static SHARED_PRELUDE_ALLOCS: Mutex<Vec<ID3D12CommandAllocator>> = Mutex::new(Vec::new());
const SHARED_PRELUDE_ALLOCS_KEPT: usize = 32;

/// One submission's shared prelude allocator: taken from the pool (or made)
/// when the submission first needs a prelude, moved into the submission's
/// [`Sent`] and then [`Flight`], and returned to the pool when that drops,
/// which is only after the GPU finished every list recorded from it (a
/// flight's landing, or the synchronous wait's return).
struct SharedPreludeAlloc {
    allocator: Option<ID3D12CommandAllocator>,
    /// At most one list of this allocator is recording (D3D12); [`HostList::record_shared_prelude`]
    /// keeps it so and a second one is refused rather than recorded.
    recording: bool,
}

// SAFETY: D3D12 allocators are free-threaded; a shared allocator is owned by
// the submitting thread while recording, then by the flight.
unsafe impl Send for SharedPreludeAlloc {}

impl SharedPreludeAlloc {
    /// An allocator for a submission's preludes, reset and ready for its
    /// first list; `None` (and the per-list path is used) if none can be had.
    fn take() -> Option<Self> {
        let kept = SHARED_PRELUDE_ALLOCS.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let allocator = match kept {
            Some(allocator) => allocator,
            None => {
                let host = host()?;
                // SAFETY: plain object creation.
                match unsafe { host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) } {
                    Ok(allocator) => allocator,
                    Err(e) => {
                        tracing::warn!(error = %e, "no shared prelude allocator");
                        return None;
                    }
                }
            }
        };
        // SAFETY: a pooled allocator is given back only after the GPU
        // finished every list recorded from it; a fresh one has none.
        if let Err(e) = unsafe { allocator.Reset() } {
            tracing::warn!(error = %e, "a shared prelude allocator did not reset");
            return None;
        }
        PRELUDE_ALLOC_RESETS.fetch_add(1, Ordering::Relaxed);
        Some(Self { allocator: Some(allocator), recording: false })
    }

    fn allocator(&self) -> Option<&ID3D12CommandAllocator> {
        self.allocator.as_ref()
    }

    /// The one-list-at-a-time guard: false if a list of this allocator is
    /// still recording. In production never false: `record` closes its list
    /// before it returns, and `&mut self` keeps two callers apart.
    fn begin_recording(&mut self) -> bool {
        if self.recording {
            return false;
        }
        self.recording = true;
        true
    }

    fn end_recording(&mut self) {
        self.recording = false;
    }
}

impl Drop for SharedPreludeAlloc {
    fn drop(&mut self) {
        if let Some(allocator) = self.allocator.take() {
            let mut kept = SHARED_PRELUDE_ALLOCS.lock().unwrap_or_else(|e| e.into_inner());
            if kept.len() < SHARED_PRELUDE_ALLOCS_KEPT {
                kept.push(allocator);
            }
            // Else dropped here: the GPU finished its lists (see the type).
        }
    }
}

/// A prelude's work: texture states moved for the twin copies, the copies,
/// and the textures' states set to what the list starts with.
struct HostPreludePlan {
    to_copy: Vec<D3D12_RESOURCE_BARRIER>,
    syncs: Vec<(
        std::sync::Arc<crate::resource::HostTexture>,
        std::sync::Arc<crate::resource::Twin>,
        bool,
    )>,
    barriers: Vec<D3D12_RESOURCE_BARRIER>,
}

/// Records `plan` into an open prelude command list and closes it.
fn record_prelude_commands(list: &ID3D12GraphicsCommandList, plan: &HostPreludePlan) -> windows::core::Result<()> {
    PRELUDE_RECORDS.fetch_add(1, Ordering::Relaxed);
    // SAFETY: `list` is open; the textures and twins the plan names are held
    // by the list's owner until the flight that runs it landed.
    unsafe {
        if !plan.to_copy.is_empty() {
            list.ResourceBarrier(&plan.to_copy);
        }
        for (depth, twin, colour) in &plan.syncs {
            record_twin_copy(list, &depth.texture, twin, *colour);
        }
        if !plan.barriers.is_empty() {
            list.ResourceBarrier(&plan.barriers);
        }
        list.Close()
    }
}

/// Allocator resets (per list in the old path, per submission with the
/// shared one) and preludes recorded, for the frame line
/// (`VICTORY_PRELUDE_SHARED_ALLOC`).
static PRELUDE_ALLOC_RESETS: AtomicU64 = AtomicU64::new(0);
static PRELUDE_RECORDS: AtomicU64 = AtomicU64::new(0);

/// Timestamps per list (diagnostics); commands past them are not timed.
#[cfg(feature = "diagnostics")]
const STAMPS: u32 = 4096;

/// A marker's text and the host range its command reads (diagnostics).
#[cfg(feature = "diagnostics")]
type Note = (String, Option<(u64, u64)>);

type States = ByCopy<(u32, u32, std::sync::Arc<crate::resource::HostTexture>)>;

/// What a list does with a depth texture that has a colour twin
/// ([`crate::resource::Twin`]). Lists are recorded on many threads and run
/// in submission order, so a list cannot know which side an earlier list
/// leaves behind: it notes which sides it uses as it finds them, and its
/// prelude copies one side into the other at submission if that side is
/// behind then. From its first use of a side on, the list knows.
struct TwinUse {
    /// The depth texture (the title resource's host copy) and its twin.
    depth: std::sync::Arc<crate::resource::HostTexture>,
    twin: std::sync::Arc<crate::resource::Twin>,
    /// The sides (depth texture, twin) the list uses as it finds them.
    needs: [bool; 2],
    /// Whether each side lacks what the other was written last, where the
    /// list is now; `None`: as the list found it.
    behind: [Option<bool>; 2],
    /// The draw or dispatch being prepared writes the twin.
    writing: bool,
    /// The depth plane's twin holds what the plane lacks although the list
    /// copied the twins since: the plane's pass waits for the list's close.
    late: bool,
}

/// The pass that draws the twin of a depth plane into the plane: one
/// triangle over each mip of each slice, its pixel shader writing the
/// twin's texel as the depth, with the depth test "always" and no stencil
/// (the stencil plane is copied through a buffer and not touched here).
///
/// A 16-bit twin holds whole steps of 1/65535, and the depth written is
/// the step times the float nearest 1/65535 (0x37800080). That is how
/// The title's tiled lighting computes the depth of the
/// rectangles it then draws with the test "equal", one class of materials
/// a draw (all six of its vertex shaders multiply the class number by that
/// constant), so the pass and the draw give the host the same float, and
/// the host turns the same float into the same 24 bits. The step divided
/// by 65535 is another float for 512 of the 65,536 steps (none under 257),
/// and lands in another 24-bit step for 127 of them (none under 385).
const PLANE_CORNERS: &str = r#"
float4 corner(uint i : SV_VertexID) : SV_Position {
    return float4(float(i & 1) * 4.0 - 1.0, float(i >> 1) * 4.0 - 1.0, 0.0, 1.0);
}
"#;
const PLANE_STEPS: &str = r#"
#define RS "DescriptorTable(SRV(t0), visibility = SHADER_VISIBILITY_PIXEL)"
Texture2DArray<uint> twin : register(t0);
[RootSignature(RS)]
float plane(float4 p : SV_Position) : SV_Depth {
    return float(twin.Load(int4(int2(p.xy), 0, 0))) * asfloat(0x37800080);
}
"#;
const PLANE_FLOATS: &str = r#"
#define RS "DescriptorTable(SRV(t0), visibility = SHADER_VISIBILITY_PIXEL)"
Texture2DArray<float> twin : register(t0);
[RootSignature(RS)]
float plane(float4 p : SV_Position) : SV_Depth {
    return twin.Load(int4(int2(p.xy), 0, 0));
}
"#;

/// Views of twins the pass reads, in a heap of ours used as a ring.
/// shortcut: a view must last until its list has run; with one or two
/// passes a frame the ring is far from coming round.
const PLANE_VIEWS: u32 = 256;

/// What the pass draws with: the heap of its views of twins, and per kind
/// of twin (16-bit steps or floats) and depth format the root signature
/// and pipeline, made when first needed (`None`: the host refused).
struct PlanePass {
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
    made: Mutex<Vec<(bool, i32, Option<PlanePipeline>)>>,
}

/// The pass's root signature and pipeline for one kind of twin and one
/// depth format.
type PlanePipeline = (ID3D12RootSignature, ID3D12PipelineState);

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for PlanePass {}
// SAFETY: as above.
unsafe impl Sync for PlanePass {}

fn plane_pass() -> Option<&'static PlanePass> {
    static PASS: OnceLock<Option<PlanePass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let host = host()?;
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        // SAFETY: plain heap creation and queries.
        unsafe {
            let views: ID3D12DescriptorHeap = host
                .device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: PLANE_VIEWS,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .ok()?;
            Some(PlanePass {
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: host.device.GetDescriptorHandleIncrementSize(kind),
                views,
                next: AtomicU32::new(0),
                made: Mutex::default(),
            })
        }
    })
    .as_ref()
}

/// Compiles function `entry` of `source` for `target` with the system's
/// compiler, as the indirect-argument clamp is (`crate::indirect`).
pub(crate) fn compile(
    source: &str,
    entry: windows::core::PCSTR,
    target: windows::core::PCSTR,
) -> windows::core::Result<Vec<u8>> {
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; out pointers ours.
    let compiled = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            windows::core::s!("victory"),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = compiled {
        if let Some(errors) = errors {
            // SAFETY: the blob's own bytes.
            let text = unsafe {
                std::slice::from_raw_parts(
                    errors.GetBufferPointer().cast::<u8>(),
                    errors.GetBufferSize(),
                )
            };
            tracing::warn!("a shader of ours: {}", String::from_utf8_lossy(text));
        }
        return Err(e);
    }
    let code = code.ok_or_else(windows::core::Error::empty)?;
    // SAFETY: the blob's own bytes.
    let bytes = unsafe {
        std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize())
    };
    Ok(bytes.to_vec())
}

impl PlanePass {
    /// The root signature and pipeline for a twin of 16-bit steps (`steps`)
    /// or of floats and the depth format `format`.
    fn pipeline(&self, steps: bool, format: DXGI_FORMAT) -> Option<PlanePipeline> {
        let mut made = self.made.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, _, pipeline)) = made.iter().find(|m| (m.0, m.1) == (steps, format.0)) {
            return pipeline.clone();
        }
        let pipeline = match Self::make(steps, format) {
            Ok(pipeline) => Some(pipeline),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    steps,
                    format = format.0,
                    "no pipeline to draw a depth plane from its twin: such planes stay as they are"
                );
                None
            }
        };
        made.push((steps, format.0, pipeline.clone()));
        pipeline
    }

    fn make(steps: bool, format: DXGI_FORMAT) -> windows::core::Result<PlanePipeline> {
        use windows::core::s;
        let device = &host().ok_or_else(windows::core::Error::empty)?.device;
        let vs = compile(PLANE_CORNERS, s!("corner"), s!("vs_5_1"))?;
        let source = if steps { PLANE_STEPS } else { PLANE_FLOATS };
        let ps = compile(source, s!("plane"), s!("ps_5_1"))?;
        let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE {
            pShaderBytecode: bytes.as_ptr().cast(),
            BytecodeLength: bytes.len(),
        };
        // SAFETY: the root signature is inside the pixel shader; the
        // description points at live data and never releases its pointer.
        unsafe {
            let root: ID3D12RootSignature = crate::pipeline::create_root_signature(&device, &ps[..], "plane")?;
            let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                VS: code(&vs[..]),
                PS: code(&ps[..]),
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                // Every texel is written; stencil stays off.
                DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
                    DepthEnable: true.into(),
                    DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ALL,
                    DepthFunc: D3D12_COMPARISON_FUNC_ALWAYS,
                    ..Default::default()
                },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                DSVFormat: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                ..Default::default()
            };
            let pipeline: ID3D12PipelineState = device.CreateGraphicsPipelineState(&desc)?;
            Ok((root, pipeline))
        }
    }
}

/// Records into `list` the pass that draws `plane`, the twin of the depth
/// plane of `depth`, into that plane: `depth` in the depth-write state,
/// `plane` readable by pixel shaders. The pass sets the list's descriptor
/// heap, graphics root signature, pipeline, depth target, viewport,
/// scissor and topology and puts none of them back: it is for a list that
/// records nothing of the title's after it.
fn record_plane_pass(
    list: &ID3D12GraphicsCommandList,
    depth: &ID3D12Resource,
    plane: &ID3D12Resource,
) {
    let (Some(host), Some(pass)) = (host(), plane_pass()) else {
        return;
    };
    // SAFETY: live resources.
    let (of, twin) = unsafe { (depth.GetDesc(), plane.GetDesc()) };
    // An R16 typeless twin (53) holds steps, read as R16_UINT (57); an R32
    // typeless one floats, read as R32_FLOAT (41). The depth view names
    // the depth-stencil format of the texture's family (44: 45, 19: 20).
    let steps = twin.Format.0 == 53;
    let format = DXGI_FORMAT(match of.Format.0 {
        44 => 45,
        19 => 20,
        typed => typed,
    });
    let Some((root, pipeline)) = pass.pipeline(steps, format) else {
        return;
    };
    for slice in 0..u32::from(of.DepthOrArraySize) {
        for mip in 0..u32::from(of.MipLevels) {
            let slot = pass.next.fetch_add(1, Ordering::Relaxed) % PLANE_VIEWS;
            let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT(if steps { 57 } else { 41 }),
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2DARRAY,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2DArray: D3D12_TEX2D_ARRAY_SRV {
                        MostDetailedMip: mip,
                        MipLevels: 1,
                        FirstArraySlice: slice,
                        ArraySize: 1,
                        ..Default::default()
                    },
                },
            };
            let target = D3D12_DEPTH_STENCIL_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2DARRAY,
                Anonymous: D3D12_DEPTH_STENCIL_VIEW_DESC_0 {
                    Texture2DArray: D3D12_TEX2D_ARRAY_DSV {
                        MipSlice: mip,
                        FirstArraySlice: slice,
                        ArraySize: 1,
                    },
                },
                ..Default::default()
            };
            let target = host.dsv(depth, Some(&target));
            let (width, height) = ((of.Width >> mip).max(1) as u32, (of.Height >> mip).max(1));
            let cpu = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: pass.cpu + (slot * pass.step) as usize,
            };
            let gpu = D3D12_GPU_DESCRIPTOR_HANDLE {
                ptr: pass.gpu + u64::from(slot * pass.step),
            };
            // SAFETY: an open list; a slot of our heap; live resources and
            // objects (the pass's own live as long as the process).
            unsafe {
                host.device
                    .CreateShaderResourceView(plane, Some(&view), cpu);
                list.SetDescriptorHeaps(&[Some(pass.views.clone())]);
                list.SetGraphicsRootSignature(&root);
                list.SetPipelineState(&pipeline);
                list.SetGraphicsRootDescriptorTable(0, gpu);
                list.OMSetRenderTargets(0, None, false, Some(&target));
                list.RSSetViewports(&[D3D12_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: width as f32,
                    Height: height as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                }]);
                list.RSSetScissorRects(&[RECT {
                    left: 0,
                    top: 0,
                    right: width as i32,
                    bottom: height as i32,
                }]);
                list.IASetPrimitiveTopology(
                    windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY(4),
                );
                list.DrawInstanced(3, 1, 0, 0);
            }
            crate::resource::PLANES[0].fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Records into `list` the copy of a depth texture into its colour twin
/// (`colour`) or of the twin into the depth texture, both already in their
/// copy states: whole textures of one size in one format family, which the
/// host copies as they are; or, for the twin of a stencil plane, that plane
/// alone, through the twin's buffer.
fn record_twin_copy(
    list: &ID3D12GraphicsCommandList,
    depth: &ID3D12Resource,
    twin: &crate::resource::Twin,
    colour: bool,
) {
    let (from, to) = if colour {
        (depth, &twin.colour.texture)
    } else {
        (&twin.colour.texture, depth)
    };
    crate::resource::TWINS[2 + usize::from(colour)].fetch_add(1, Ordering::Relaxed);
    // shortcut: the depth plane's twin is not given the plane (that is a
    // pass the other way: the plane read by a shader, the twin as its
    // target). The twin then lacks what draws and clears wrote to the
    // plane since shaders last wrote the twin. In the title
    // nothing writes that plane but the twin's pass (its 192 draws against
    // it only test, run 29), so the twin lacks nothing. Counted.
    if colour && twin.plane.is_some() {
        crate::resource::PLANES[1].fetch_add(1, Ordering::Relaxed);
    }
    let Some(through) = &twin.through else {
        // SAFETY: an open list and two live textures.
        unsafe { list.CopyResource(to, from) };
        return;
    };
    // A stencil plane and its twin: each mip and slice of the plane goes
    // into the buffer, laid out as the host lays the plane out for copies,
    // and from the buffer into the other texture, whole subresources both
    // times. In the depth texture the stencil plane's subresources follow
    // the depth plane's; the twin has the one plane.
    let Some(host) = host() else { return };
    // SAFETY: a live texture.
    let of = unsafe { depth.GetDesc() };
    let planes = u32::from(of.MipLevels) * u32::from(of.DepthOrArraySize);
    let mut rows = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); planes as usize];
    // SAFETY: a plain query writing `planes` footprints.
    unsafe {
        host.device.GetCopyableFootprints(
            &of,
            planes,
            planes,
            0,
            Some(rows.as_mut_ptr()),
            None,
            None,
            None,
        );
    }
    let (first_from, first_to) = if colour { (planes, 0) } else { (0, planes) };
    let subresource = |texture: &ID3D12Resource, index: u32| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer the location never releases.
        pResource: unsafe { std::mem::transmute_copy(texture) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: index,
        },
    };
    let placed = |row: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: as above.
        pResource: unsafe { std::mem::transmute_copy(through) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: *row,
        },
    };
    let (common, source, dest) = (
        D3D12_RESOURCE_STATE_COMMON,
        D3D12_RESOURCE_STATE_COPY_SOURCE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    // SAFETY: an open list and live resources; the buffer was made as big
    // as these footprints, and rests in the common state between copies.
    unsafe {
        list.ResourceBarrier(&[transition(through, common, dest)]);
        for (i, row) in rows.iter().enumerate() {
            let index = first_from + i as u32;
            list.CopyTextureRegion(&placed(row), 0, 0, 0, &subresource(from, index), None);
        }
        list.ResourceBarrier(&[transition(through, dest, source)]);
        for (i, row) in rows.iter().enumerate() {
            let index = first_to + i as u32;
            list.CopyTextureRegion(&subresource(to, index), 0, 0, 0, &placed(row), None);
        }
        list.ResourceBarrier(&[transition(through, source, common)]);
    }
}

/// Whether device-removed data is on (`VICTORY_D3D12_DRED`, diagnostics
/// builds).
pub(crate) fn dred_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cfg!(feature = "diagnostics") && crate::switch::on("VICTORY_D3D12_DRED") && !dred_faults() && !dred_light())
}

/// Breadcrumbs and the faulting address, but no markers and no texts
/// (`VICTORY_D3D12_DRED=light`): which list a removed device stopped in, at
/// which of its commands, and the pipelines the list binds; formatting a text
/// for every command is what makes the whole of it slow.
pub(crate) fn dred_light() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(feature = "diagnostics") && std::env::var_os("VICTORY_D3D12_DRED").is_some_and(|v| v == "light")
    })
}

/// Any of the three.
pub(crate) fn dred_any() -> bool {
    dred_on() || dred_light() || dred_faults()
}

/// Whether only the faulting address of a removed device is kept
/// (`VICTORY_D3D12_DRED=faults`): no breadcrumbs, no markers and no texts, so
/// it costs next to nothing and can stay on while the title is played.
pub(crate) fn dred_faults() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(feature = "diagnostics") && std::env::var_os("VICTORY_D3D12_DRED").is_some_and(|v| v == "faults")
    })
}

/// The lists alive while device-removed data is on, by the number their name
/// ends in, with their marker texts and the pipelines they bind: a report made
/// on another thread than the one that submits has no lists of its own.
#[cfg(feature = "diagnostics")]
#[allow(clippy::type_complexity)]
static LIST_NOTES: Mutex<
    std::collections::BTreeMap<
        u32,
        (
            std::sync::Weak<Mutex<Vec<Note>>>,
            std::sync::Weak<Mutex<std::collections::BTreeSet<String>>>,
            std::sync::Weak<Mutex<indirects::Indirects>>,
        ),
    >,
> = Mutex::new(std::collections::BTreeMap::new());

/// The number in the name of a list of ours ("victory host list 7", which the
/// debug layer ends with a note of its own in brackets).
#[cfg(feature = "diagnostics")]
fn list_number(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("victory host list ")?;
    let digits = rest.split(' ').next()?;
    (rest.len() == digits.len() || rest[digits.len()..].starts_with(" (")).then(|| digits.parse().ok()).flatten()
}

/// Indirect mesh dispatches since the last frame line: the largest group
/// count a record asked for, and the groups asked in all (from the lists'
/// budget buffers, a run late).
static MESH_GROUPS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Indirect records that ran empty for want of their list's budget, and the
/// largest cost of one (told from 2^22 on), likewise.
static BUDGET_NOTES: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Whether a list's indirect-work budget lives in the card's own memory
/// (`VICTORY_INDIRECT_CARD_BUDGET=0` keeps it in memory the CPU maps, as
/// before). The clamp charges it with atomics, at least two in a row for
/// every clamp; in mapped memory on a card of its own each of them
/// crosses the bus.
fn card_budget() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_INDIRECT_CARD_BUDGET").is_none_or(|v| v != "0"))
}

/// Whether each list of a submission runs and is timed on its own, slow
/// ones logged with their commands (`VICTORY_GPU_TIMING`, diagnostics
/// builds; the commands are noted with `VICTORY_D3D12_DRED` on).
#[cfg(feature = "diagnostics")]
fn timing() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_GPU_TIMING"))
}

/// Names a host object for the device-removed report, which names the
/// allocations a page fault hit (only with device-removed data on), or for
/// the frame recorder (`VICTORY_RECORD`).
pub(crate) fn name(object: &impl Interface, text: impl FnOnce() -> String) {
    #[cfg(feature = "diagnostics")]
    if crate::book::on()
        && let Ok(resource) = object.cast::<ID3D12Resource>()
    {
        let text = text();
        crate::book::made(&resource, || text.clone());
        return name_it(object, || text);
    }
    name_it(object, text);
}

fn name_it(object: &impl Interface, text: impl FnOnce() -> String) {
    #[cfg(feature = "diagnostics")]
    if crate::replay::record::on() {
        let text = text();
        crate::replay::record::name(object, &text);
        if dred_any()
            && let Ok(object) = object.cast::<ID3D12Object>()
        {
            // SAFETY: a plain call on a live object.
            let _ = unsafe { object.SetName(&windows::core::HSTRING::from(text)) };
        }
        return;
    }
    if dred_any()
        && let Ok(object) = object.cast::<ID3D12Object>()
    {
        // SAFETY: a plain call on a live object.
        let _ = unsafe { object.SetName(&windows::core::HSTRING::from(text())) };
    }
}

/// One in [`ALIVE`]`[0]` while it lives (a host list), and one in
/// [`LISTS`]`[3]` until it is first reset.
struct Counted {
    /// Not reset since it was made.
    fresh: std::sync::atomic::AtomicBool,
}

impl Counted {
    fn new() -> Counted {
        ALIVE[0].fetch_add(1, Ordering::Relaxed);
        LISTS[3].fetch_add(1, Ordering::Relaxed);
        Counted {
            fresh: std::sync::atomic::AtomicBool::new(true),
        }
    }

    /// The list is reset: it is in use.
    fn used(&self) {
        if self.fresh.swap(false, Ordering::Relaxed) {
            LISTS[3].fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        ALIVE[0].fetch_sub(1, Ordering::Relaxed);
        self.used();
    }
}

/// A chunk of upload memory for lists' scratch data: the buffer, its
/// mapping.
struct Chunk {
    buffer: ID3D12Resource,
    data: usize,
}

// SAFETY: a D3D12 resource (free-threaded) and its persistent mapping,
// written only by the list that holds the chunk.
unsafe impl Send for Chunk {}

/// Upload chunks handed out front to back: the chunks (each with its
/// bytes), the one in use and the bytes used in it.
#[derive(Default)]
struct Scratch {
    chunks: Vec<(Chunk, u64)>,
    current: usize,
    used: u64,
}

// SAFETY: the chunk pointers are persistent mappings of upload buffers.
unsafe impl Send for Scratch {}

impl Drop for Scratch {
    fn drop(&mut self) {
        give_chunks(std::mem::take(&mut self.chunks));
    }
}

const SCRATCH_CHUNK: u64 = 4 << 20;
/// A list's first chunk when the chunks are shared ([`scratch_pool`]): most
/// lists put a few constants or a rectangle's corners there, and every
/// list that did took 4 MiB of the PC's memory for it.
const SCRATCH_FIRST: u64 = 256 << 10;
/// The most bytes of chunks kept while no list holds them.
const SPARE_MOST: u64 = 128 << 20;
/// The same with `VICTORY_LIST_POOL_BIG` on <= 32 GiB hosts.
const SPARE_BIG: u64 = 512 << 20;
/// Floor kept under non-critical host pressure when `VICTORY_LIST_POOL_BIG` is on.
const SPARE_PRESSURED_FLOOR: u64 = 64 << 20;
/// The same with [`keep_freed`].
const SPARE_KEPT: u64 = 1 << 30;

victory_core::launch_var!("VICTORY_SCRATCH_SPARE_MB", "", "Spare scratch memory kept, in MB (unset: by host RAM and the pools)");

fn spare_most() -> u64 {
    static ASKED: OnceLock<Option<u64>> = OnceLock::new();
    let asked = *ASKED.get_or_init(|| {
        std::env::var("VICTORY_SCRATCH_SPARE_MB")
            .ok()
            .and_then(|v| v.trim().parse().ok())
    });
    spare_limit(asked, keep_freed(), crate::residency::limited_host_ram(), crate::perf::list_pool_big())
}

/// `VICTORY_WINDOW_AUDIT`: (buffers, bytes) of submission sends kept.
pub(crate) fn audit_send_spare() -> [u64; 2] {
    send::spare_held()
}

/// `VICTORY_WINDOW_AUDIT`: bytes of list scratch at rest, and alive.
pub(crate) fn audit_scratch() -> [u64; 2] {
    [ALIVE[4].load(Ordering::Relaxed), ALIVE[2].load(Ordering::Relaxed)]
}

fn spare_limit(asked_mb: Option<u64>, keep: bool, limited: bool, big: bool) -> u64 {
    match asked_mb {
        Some(mb) => mb.saturating_mul(1 << 20),
        None if keep && !limited => SPARE_KEPT,
        None if big => SPARE_BIG,
        None => SPARE_MOST,
    }
}

/// Whether lists share their scratch chunks: a list takes a chunk when it
/// first needs one, a small one first, and gives all of them back when it
/// is reset or dropped, for the next list. Before, a list kept every chunk
/// it ever took (4 MiB each) for as long as it lived, used or not, and the
/// host lists of held submissions, which live for one submission, each
/// made theirs anew: some 57 upload buffers of 4 MiB made, zeroed and
/// freed per frame of gameplay (run 60).
/// `VICTORY_SCRATCH_POOL=0`: chunks of 4 MiB kept by their list, as before.
fn scratch_pool() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SCRATCH_POOL").is_none_or(|v| v != "0"))
}

/// Whether a list gives its scratch chunks back when its submission lands
/// ([`HostList::release_scratch`]; on by default, `VICTORY_SCRATCH_AT_LANDING=0`: at its reset).
/// Port of avatarmanz/VIctory-7900XTX PR #474.
fn scratch_at_landing() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SCRATCH_AT_LANDING").is_none_or(|v| v != "0"))
}

/// Things of some sizes that nothing holds now, kept for whoever next asks
/// for one of the same size.
struct Spare<T> {
    kept: Vec<(T, u64)>,
    bytes: u64,
}

impl<T> Spare<T> {
    const fn new() -> Self {
        Spare { kept: Vec::new(), bytes: 0 }
    }

    /// A kept thing of `size` bytes, the one given last.
    fn take(&mut self, size: u64) -> Option<T> {
        let at = self.kept.iter().rposition(|(_, s)| *s == size)?;
        self.bytes -= size;
        Some(self.kept.remove(at).0)
    }

    /// Keeps `thing` (`size` bytes) unless that takes the kept bytes past
    /// `most`: then it comes back.
    fn give(&mut self, thing: T, size: u64, most: u64) -> Option<T> {
        if self.bytes + size > most {
            return Some(thing);
        }
        self.bytes += size;
        self.kept.push((thing, size));
        None
    }

    /// Drops oldest entries from the front until kept bytes fit within `floor`.
    fn trim_to(&mut self, floor: u64) -> Vec<(T, u64)> {
        if self.kept.is_empty() || self.bytes <= floor {
            return Vec::new();
        }
        let mut drop_count = 0usize;
        let mut remaining = self.bytes;
        while drop_count < self.kept.len() && remaining > floor {
            remaining = remaining.saturating_sub(self.kept[drop_count].1);
            drop_count += 1;
        }
        self.bytes = remaining;
        self.kept.drain(..drop_count).collect()
    }
}

/// Scratch chunks no list holds.
static SPARE: Mutex<Spare<Chunk>> = Mutex::new(Spare::new());

/// A scratch chunk of `size` bytes: one kept ([`SPARE`]) or a new one.
fn take_chunk(host: &Host, size: u64) -> Option<Chunk> {
    if scratch_pool()
        && let Some(chunk) = SPARE.lock().unwrap_or_else(|e| e.into_inner()).take(size)
    {
        ALIVE[3].fetch_sub(1, Ordering::Relaxed);
        ALIVE[4].fetch_sub(size, Ordering::Relaxed);
        ALIVE[5].fetch_add(1, Ordering::Relaxed);
        crate::bufpool::reused();
        return Some(chunk);
    }
    crate::shared::scratch_taken(crate::frame::current(), size);
    host.ensure_shared_room(size, None);
    let Some((buffer, data)) = host.upload_buffer(size) else {
        // No room: wait for submissions in flight to land and give their
        // scratch back, rather than asking the driver again.
        return wait_for_chunk(size);
    };
    crate::shared::note(crate::shared::Site::Scratch, size);
    name(&buffer, || "list scratch".into());
    ALIVE[1].fetch_add(1, Ordering::Relaxed);
    ALIVE[2].fetch_add(size, Ordering::Relaxed);
    Some(Chunk {
        buffer,
        data: data as usize,
    })
}

/// What spare scratch is worth keeping when memory is short: what the last
/// frames took (capped, [`crate::shared::floor_cap`]).
fn scratch_floor() -> u64 {
    let budget = crate::shared::cached().0;
    let cap = if budget == 0 { 256 << 20 } else { crate::shared::floor_cap(budget) };
    crate::shared::scratch_floor(crate::frame::current()).min(cap)
}

/// A chunk of `size` when none could be made: up to 4 waits of 2 ms (one round
/// in 40 ms) for landed submissions to hand theirs back.
fn wait_for_chunk(size: u64) -> Option<Chunk> {
    if !scratch_pool() || !crate::shared::may_wait() {
        return None;
    }
    for _ in 0..4 {
        std::thread::sleep(std::time::Duration::from_millis(2));
        crate::shared::WAITS.fetch_add(1, Ordering::Relaxed);
        bury_now();
        if let Some(chunk) = SPARE.lock().unwrap_or_else(|e| e.into_inner()).take(size) {
            ALIVE[3].fetch_sub(1, Ordering::Relaxed);
            ALIVE[4].fetch_sub(size, Ordering::Relaxed);
            ALIVE[5].fetch_add(1, Ordering::Relaxed);
            crate::bufpool::reused();
            return Some(chunk);
        }
    }
    None
}

/// A list is done with `chunks` (it was reset after its submissions ran,
/// or dropped): kept for the next list, or freed past [`spare_most`] and
/// without the pool.
fn give_chunks(chunks: Vec<(Chunk, u64)>) {
    if chunks.is_empty() {
        return;
    }
    // Short of shared memory a chunk freed here is made again within frames:
    // keep what the last frames used.
    let limit = if crate::shared::is_low() { spare_most().max(scratch_floor()) } else { spare_most() };
    let mut freed = Vec::new();
    {
        let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
        for (chunk, size) in chunks {
            let back = if scratch_pool() {
                spare.give(chunk, size, limit)
            } else {
                Some(chunk)
            };
            match back {
                None => {
                    ALIVE[3].fetch_add(1, Ordering::Relaxed);
                    ALIVE[4].fetch_add(size, Ordering::Relaxed);
                }
                Some(chunk) => {
                    ALIVE[1].fetch_sub(1, Ordering::Relaxed);
                    ALIVE[2].fetch_sub(size, Ordering::Relaxed);
                    freed.push(chunk);
                }
            }
        }
    }
    // Freed outside the lock.
    crate::shared::freed(freed.len() as u64, 0);
    drop(freed);
}

/// [`give_chunks`] for a list whose submission has landed but which is reset only after the
/// bury lag ([`HostList::release_scratch`]): the chunks the spare pool takes go there, and
/// the others are handed back, to be freed at that reset as before (nothing is freed earlier
/// than it was).
fn spare_what_fits(chunks: Vec<(Chunk, u64)>) -> Vec<(Chunk, u64)> {
    let mut kept = Vec::new();
    let limit = if crate::shared::is_low() { spare_most().max(scratch_floor()) } else { spare_most() };
    let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
    for (chunk, size) in chunks {
        match spare.give(chunk, size, limit) {
            None => {
                ALIVE[3].fetch_add(1, Ordering::Relaxed);
                ALIVE[4].fetch_add(size, Ordering::Relaxed);
            }
            Some(chunk) => kept.push((chunk, size)),
        }
    }
    kept
}

/// Drops oldest spare scratch chunks down to a budget floor when host memory is pressured.
fn trim_spare_chunks() {
    let floor = if crate::shared::is_low() {
        scratch_floor()
    } else if crate::residency::critical_commit() || !crate::perf::list_pool_big() {
        0
    } else {
        SPARE_PRESSURED_FLOOR
    };
    let freed = SPARE.lock().unwrap_or_else(|e| e.into_inner()).trim_to(floor);
    if freed.is_empty() {
        return;
    }
    let count = freed.len() as u64;
    let bytes: u64 = freed.iter().map(|(_, s)| *s).sum();
    ALIVE[1].fetch_sub(count, Ordering::Relaxed);
    ALIVE[2].fetch_sub(bytes, Ordering::Relaxed);
    ALIVE[3].fetch_sub(count, Ordering::Relaxed);
    ALIVE[4].fetch_sub(bytes, Ordering::Relaxed);
    // (The sweep's alone: dropped here, or with `sweep_aside` apart.)
    sweep_spares(swept::CHUNKS, count as usize, freed);
}

/// Drops every spare scratch chunk, whatever the floor, when a commit was
/// refused (trustno1 #1118). Returns the bytes freed; zero if none were kept.
pub fn trim_spare_all() -> u64 {
    trim_spare_to(0)
}

/// [`trim_spare_all`] down to `floor` bytes kept.
fn trim_spare_to(floor: u64) -> u64 {
    let freed = SPARE.lock().unwrap_or_else(|e| e.into_inner()).trim_to(floor);
    if freed.is_empty() {
        return 0;
    }
    let count = freed.len() as u64;
    let bytes: u64 = freed.iter().map(|(_, s)| *s).sum();
    ALIVE[1].fetch_sub(count, Ordering::Relaxed);
    ALIVE[2].fetch_sub(bytes, Ordering::Relaxed);
    ALIVE[3].fetch_sub(count, Ordering::Relaxed);
    ALIVE[4].fetch_sub(bytes, Ordering::Relaxed);
    crate::shared::freed(count, bytes);
    drop(freed);
    bytes
}

/// What the host keeps for copies in the card's own memory
/// ([`crate::shadow::cards`]): three lists of ours and the compare.
mod card_passes;

struct CardPipeline {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    pso_wide: ID3D12PipelineState,
}

impl CardPipeline {
    unsafe fn bind(&self, list: &ID3D12GraphicsCommandList, differs: &ID3D12Resource) {
        unsafe {
            list.SetComputeRootSignature(&self.root);
            list.SetPipelineState(if compare_wide() { &self.pso_wide } else { &self.pso });
            list.SetComputeRootUnorderedAccessView(3, differs.GetGPUVirtualAddress());
        }
    }
}

struct CardWork {
    /// Before a submission's lists: what changed on the copies' CPU side
    /// goes to their card side. Those not in use: a plan takes one and
    /// gives it back when its submission has run (`Host::card_done`), so
    /// that submissions sent ahead ([`late`]) each have their own.
    sync: Vec<Prelude>,
    /// After them, in the same submission: the compare of the declared
    /// ranges with their bytes from before. As `sync`.
    check: Vec<Prelude>,
    /// After it ran: the pieces that differ come down.
    fetch: Prelude,
    pipeline: CardPipeline,
    batched: OnceLock<Option<CardPipeline>>,
    /// One dword per piece compared, odd where the piece differs: PC
    /// memory, mapped (buffer, mapping, bytes).
    differs: (ID3D12Resource, usize, u64),
    /// Where the pieces that differ are fetched to: PC memory, mapped.
    fetched: Option<(ID3D12Resource, usize, u64)>,
    /// The dwords of `differs` taken by plans whose results were not read
    /// yet.
    taken: u32,
    /// Plans made and not done with (`Host::card_done`).
    out: u32,
    /// `VICTORY_FLIGHT_CAPTURE` ([`flight`]): made at its first use.
    capture: Option<flight::Gear>,
    /// Whether making it failed (said once; the switch then does nothing).
    capture_failed: bool,
}

// SAFETY: D3D12 objects (free-threaded) and persistent mappings, used only
// under the submission lock.
unsafe impl Send for CardWork {}

static CARD_WORK: Mutex<Option<CardWork>> = Mutex::new(None);

/// The compare of a declared range of a copy in the card's memory with
/// its bytes from before, one group per 64 KiB piece (cut at multiples of
/// 64 KiB of title memory, as `Shadow::card_piece` cuts them): `differs`
/// gets a dword per piece, odd where a byte differs. The offsets are widened
/// to 16 bytes; buffers are multiples of 64 KiB, and a piece flagged for a
/// byte just outside the range costs a fetch that finds nothing.
///
/// A piece's 64 threads walk it side by side, each every 64th 16 bytes, and
/// one of them hashes their 64 hashes: 64 steps after one another. One thread
/// walked the piece before, 4,096 steps; the passes took 24.8 ms of a frame's
/// 82 on the card (capture replay1, 405 of them), most of it waiting for
/// those steps.
pub(crate) const CARD_COMPARE: &str = r#"
#if BATCH
#define RS "RootConstants(num32BitConstants=56, b0), SRV(t0), UAV(u0), UAV(u1)"
#else
#define RS "RootConstants(num32BitConstants=6, b0), SRV(t0), UAV(u0), UAV(u1)"
#endif
cbuffer Span : register(b0) {
    uint first;    // the first piece
    uint skew;     // where the copy starts in its piece 0
    uint size;     // the copy's buffer, in bytes (a multiple of 64 KiB)
    uint pieces;
    uint out_at;   // the first piece's dword in `differs`, in bytes
    uint compare;  // 0: the hashes are stored; else compared with those stored (2: and then stored)
#if BATCH
    uint4 spans[12]; // first piece, exclusive group end, output byte offset, unused
#endif
};
uint2 card_piece(uint group) {
#if BATCH
    uint start = 0u;
    [loop]
    for (uint i = 0u; i < pieces; ++i) {
        uint4 span = spans[i];
        if (group < span.y) {
            uint offset = group - start;
            return uint2(span.x + offset, span.z + offset * 4u);
        }
        start = span.y;
    }
    return uint2(0u, 0u); // CPU dispatches exactly the groups covered by the spans.
#else
    return uint2(first + group, out_at + group * 4u);
#endif
}
ByteAddressBuffer now : register(t0);
// 16 bytes per piece of the copy: the hash of its bytes when they were
// last sent up (or hashed whole, the first time).
RWByteAddressBuffer hashes : register(u0);
RWByteAddressBuffer differs : register(u1);
groupshared uint4 parts[64];
#if !WIDE
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_GroupID, uint thread : SV_GroupIndex) {
    uint2 item = card_piece(id.x);
    uint piece = item.x;
    uint lo = piece * 65536u;
    lo = lo > skew ? lo - skew : 0u;
    uint hi = min((piece + 1u) * 65536u - skew, size);
    lo = lo & ~15u;
    hi = (hi + 15u) & ~15u;
    uint4 h = uint4(0x9E3779B9u, 0x85EBCA6Bu, 0xC2B2AE35u, 0x27D4EB2Fu) + thread;
    uint at = lo + thread * 16u;
    // Eight loads at once: one after the other, each waits for memory.
    [loop]
    for (; at + 7168u < hi; at += 8192u) {
        uint4 v0 = now.Load4(at + 0u);
        uint4 v1 = now.Load4(at + 1024u);
        uint4 v2 = now.Load4(at + 2048u);
        uint4 v3 = now.Load4(at + 3072u);
        uint4 v4 = now.Load4(at + 4096u);
        uint4 v5 = now.Load4(at + 5120u);
        uint4 v6 = now.Load4(at + 6144u);
        uint4 v7 = now.Load4(at + 7168u);
        h = (h ^ v0) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v1) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v2) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v3) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v4) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v5) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v6) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v7) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
    }
    [loop]
    for (; at < hi; at += 1024u) {
        h = (h ^ now.Load4(at)) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
    }
    parts[thread] = h;
    GroupMemoryBarrierWithGroupSync();
    if (thread != 0u) return;
    h = parts[0];
    [loop]
    for (uint i = 1u; i < 64u; ++i) {
        h = (h ^ parts[i]) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
    }
    if (compare != 0u) {
        // The flag, and above it 31 bits of the hash (`torn`).
        uint folded = h.x ^ (h.y * 3u) ^ (h.z * 5u) ^ (h.w * 7u);
        differs.Store(item.y, (folded << 1u) | (any(h != hashes.Load4(piece * 16u)) ? 1u : 0u));
        // With the copy-back on its own thread: the next compare of the
        // piece finds what is written from here on.
        if (compare == 2u) hashes.Store4(piece * 16u, h);
    } else {
        hashes.Store4(piece * 16u, h);
    }
}
#else
// WIDE (`VICTORY_COMPARE_WIDE=1`): four threads for each of the narrow
// build's, each walking a quarter of the piece (16 rows of 1,024 bytes), so
// a group waits for 16 loads one after another instead of 64. The piece's
// hash is another one, made the same way by `torn::hash` on the CPU.
uint4 mix4(uint4 h, uint4 v) {
    h = (h ^ v) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
    return h.yzwx ^ (h >> 15);
}
groupshared uint4 quarters[256];
[RootSignature(RS)]
[numthreads(256, 1, 1)]
void main(uint3 id : SV_GroupID, uint t : SV_GroupIndex) {
    uint lane = t & 63u;
    uint q = t >> 6u;
    uint2 item = card_piece(id.x);
    uint piece = item.x;
    uint lo = piece * 65536u;
    lo = lo > skew ? lo - skew : 0u;
    uint hi = min((piece + 1u) * 65536u - skew, size);
    lo = lo & ~15u;
    hi = (hi + 15u) & ~15u;
    uint4 h = uint4(0x9E3779B9u, 0x85EBCA6Bu, 0xC2B2AE35u, 0x27D4EB2Fu) + t;
    [loop]
    for (uint s = q * 4u; s < q * 4u + 4u; s += 2u) {
        uint base = lo + s * 4096u + lane * 16u;
        if (base + 7168u < hi) {
            uint4 v0 = now.Load4(base + 0u);
            uint4 v1 = now.Load4(base + 1024u);
            uint4 v2 = now.Load4(base + 2048u);
            uint4 v3 = now.Load4(base + 3072u);
            uint4 v4 = now.Load4(base + 4096u);
            uint4 v5 = now.Load4(base + 5120u);
            uint4 v6 = now.Load4(base + 6144u);
            uint4 v7 = now.Load4(base + 7168u);
            h = mix4(h, v0);
            h = mix4(h, v1);
            h = mix4(h, v2);
            h = mix4(h, v3);
            h = mix4(h, v4);
            h = mix4(h, v5);
            h = mix4(h, v6);
            h = mix4(h, v7);
        } else {
            [loop]
            for (uint i = 0u; i < 8u; ++i) {
                uint one = base + i * 1024u;
                if (one >= hi) break;
                h = mix4(h, now.Load4(one));
            }
        }
    }
    quarters[t] = h;
    GroupMemoryBarrierWithGroupSync();
    // Each lane's four quarters as one, in order.
    if (t < 64u) {
        uint4 l = quarters[t];
        l = mix4(l, quarters[64u + t]);
        l = mix4(l, quarters[128u + t]);
        l = mix4(l, quarters[192u + t]);
        parts[t] = l;
    }
    GroupMemoryBarrierWithGroupSync();
    if (t != 0u) return;
    h = parts[0];
    [loop]
    for (uint i = 1u; i < 64u; ++i) {
        h = mix4(h, parts[i]);
    }
    if (compare != 0u) {
        uint folded = h.x ^ (h.y * 3u) ^ (h.z * 5u) ^ (h.w * 7u);
        differs.Store(item.y, (folded << 1u) | (any(h != hashes.Load4(piece * 16u)) ? 1u : 0u));
        if (compare == 2u) hashes.Store4(piece * 16u, h);
    } else {
        hashes.Store4(piece * 16u, h);
    }
}
#endif
"#;

victory_core::launch_var!("VICTORY_COMPARE_WIDE", "0", "The compare on the card runs four threads per piece (1)");

/// Whether the compare on the card runs four threads for each of the narrow
/// build's ([`CARD_COMPARE`]'s WIDE): a pass waited for 64 loads one after
/// another per piece (dkdknight: ~44 us a dispatch in the city, the card's
/// most costly pipeline, ~6 ms a frame in ~133 dispatches; in-run A/B
/// -4..5 ms a frame, fetches unchanged, picture checked).
/// `VICTORY_COMPARE_WIDE=1`, off by default; with `VICTORY_AB` naming it
/// (diagnostics builds) it changes during a run: a piece hashed one way and
/// compared the other is flagged once, which costs a fetch that finds
/// nothing.
pub(crate) fn compare_wide() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_COMPARE_WIDE") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_COMPARE_WIDE").is_ok_and(|v| v.trim() == "1"))
}

/// The hash [`CARD_COMPARE`] built WIDE gives of a piece with its flag.
#[cfg(test)]
pub(crate) fn piece_hash_wide(bytes: &[u8]) -> u32 {
    torn::hash_wide(bytes)
}

/// The hash [`CARD_COMPARE`] gives of a piece with its flag.
#[cfg(test)]
pub(crate) fn piece_hash(bytes: &[u8]) -> u32 {
    torn::hash(bytes)
}

/// One pass of [`CARD_COMPARE`] over a span's pieces, into `differs` from
/// dword `at` on (`mode` as the shader's `compare`): a group per piece, in
/// parts a dispatch can hold.
///
/// # Safety
/// The list is open with the compare's root signature, pipeline and buffers
/// set, and the pieces lie in the buffer.
unsafe fn card_pass(list: &ID3D12GraphicsCommandList, span: &crate::shadow::CardSpan, size: u32, at: u32, mode: u32) {
    const MOST: u32 = D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION;
    let mut done = 0;
    while done < span.pieces {
        let n = (span.pieces - done).min(MOST);
        let constants = [span.first + done, span.skew, size, n, (at + done) * 4, mode];
        // SAFETY: the caller's.
        unsafe {
            list.SetComputeRoot32BitConstants(0, 6, constants.as_ptr().cast(), 0);
            list.Dispatch(n, 1, 1);
        }
        done += n;
    }
}

/// Records passes with the buffers for one card copy already bound.
pub(crate) unsafe fn record_card_passes<'a>(
    list: &ID3D12GraphicsCommandList,
    spans: impl Iterator<Item = (&'a crate::shadow::CardSpan, u32)>,
    size: u32,
    mode: u32,
    batched: bool,
) -> u64 {
    const MOST: u32 = D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION;
    if !batched {
        let mut count = 0;
        for (span, at) in spans {
            unsafe { card_pass(list, span, size, at, mode) };
            count += u64::from(span.pieces.div_ceil(MOST));
        }
        return count;
    }

    let dispatch = |batch: &card_passes::Batch| unsafe {
        list.SetComputeRoot32BitConstants(0, batch.constants.len() as u32, batch.constants.as_ptr().cast(), 0);
        list.Dispatch(batch.groups, 1, 1);
    };
    let mut count = 0;
    let mut batch = card_passes::Batch::new(size, mode);
    for (span, at) in spans {
        let mut done = 0;
        while done < span.pieces {
            let n = (span.pieces - done).min(MOST);
            if !batch.push(span.first + done, n, span.skew, at + done, MOST) {
                dispatch(&batch);
                count += 1;
                batch = card_passes::Batch::new(size, mode);
                let added = batch.push(span.first + done, n, span.skew, at + done, MOST);
                debug_assert!(added);
            }
            done += n;
        }
    }
    if batch.groups != 0 {
        dispatch(&batch);
        count += 1;
    }
    count
}

victory_core::launch_var!("VICTORY_CARD_REHASH_RUNS", "0", "Pieces hashed again after sends are hashed in runs that touch, each once (1)");

/// Whether the pieces hashed again after ranges were sent up to a copy in
/// the card's memory are hashed in runs of pieces that touch, each piece
/// once (`VICTORY_CARD_REHASH_RUNS=1`; off by default), and not in a pass
/// per range sent up.
///
/// These passes are ours, they run on the card before every submission's
/// lists: a pass takes the time of one piece however few its pieces are.
/// Run 102 sent up 514 ranges a frame: 514 such passes. The same pieces are hashed either way;
/// a piece hashed when it need not be, or not hashed when it should, costs
/// a fetch that finds nothing and loses no shader write.
fn rehash_runs() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CARD_REHASH_RUNS").is_some_and(|v| v == "1"))
}

/// Since the last frame-rate line, of our own passes over copies in the
/// card's memory: hash passes after ranges were sent up, the pieces they
/// hashed, and compare passes after the lists.
static CARD_PASSES: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// Whether what shaders wrote to copies in the card's memory is merged
/// into title memory on several threads (`VICTORY_WIDE_MERGE=1`; off by
/// default). The pieces the card's compare found differing come down in
/// one fetch and were then merged one after the other on the thread that
/// settles: about 630 pieces and 40 MB a frame (run 104), each compared
/// with the copy's CPU side byte by byte and put into title memory through
/// the kernel. A piece is its own bytes of its copy and of title memory,
/// so eight threads take an eighth of them each. (Not with [`relay`], whose
/// landings do not come here: `crate::land` has threads of its own.)
fn wide_merge() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_WIDE_MERGE").is_some_and(|v| v == "1"))
}

/// One declared range of a copy in the card's memory, in a submission.
struct CardRange {
    shadow: std::sync::Arc<crate::shadow::Shadow>,
    /// As declared (title addresses), for the statistics.
    declared: (usize, usize),
    span: crate::shadow::CardSpan,
    /// Its first piece's dword in the compare's results.
    at: u32,
    /// Whether the card compares it; else every piece is fetched.
    compared: bool,
    /// Looked at by `crate::picked`, and not declared: what is found changed
    /// there was written through a view nobody declared. Not landed.
    picked: bool,
    /// Picked by [`lazy`]: compared and stored (mode 2), and what is found
    /// tells `lazy` which pieces were written lately.
    lazy: bool,
    /// Of a copy in [`flight`]'s class, compared: with the plan's room
    /// (`CardPlan::capture`) the compare captures what it flags.
    capture: bool,
}

impl CardPlan {
    /// [`lazy`] is told which of its pieces the compare found written.
    fn lazy_found(&self, differs: &[u32]) {
        for r in self.ranges.iter().filter(|r| r.lazy && r.compared) {
            lazy::found(&r.shadow, &r.span, |p| differs.get((r.at + p) as usize).is_some_and(|&d| torn::flagged(d)));
        }
    }

    /// `crate::picked` is told where what it looked at changed, by the
    /// compare's results.
    fn picked_found(&self, differs: &[u32]) {
        for r in self.ranges.iter().filter(|r| r.picked) {
            let changed = (0..r.span.pieces).find(|p| differs.get((r.at + p) as usize).is_some_and(|&d| torn::flagged(d)));
            if let Some(p) = changed {
                crate::picked::found(&r.shadow, r.shadow.card_piece(&r.span, p).0);
            }
        }
    }
}

/// What a submission does for copies in the card's memory.
struct CardPlan {
    ranges: Vec<CardRange>,
    /// The compare, run after the submission's lists.
    check: Option<ID3D12CommandList>,
    /// The copies whose card side was brought up to date, alive until the
    /// submission has run.
    _synced: Vec<std::sync::Arc<crate::shadow::Shadow>>,
    /// The lists of ours the plan recorded (whether the compare, the
    /// list), given back by `Host::card_done`.
    lists: Vec<(bool, Prelude)>,
    /// With [`relay`]: the number of the send to copies in the card's memory
    /// that the submission ran behind ([`QUEUE_ORDER`]).
    sent_as: u64,
    /// With [`upcheck`]: the look at what it sent up.
    looks: Option<upcheck::Looks>,
    /// With [`send`]: the memory its sends come from.
    sends: Option<send::Memory>,
    /// With [`flight`]: its room in the arena, until `Host::card_done`.
    capture: Option<flight::Taken>,
}

/// One piece of submission-time work, in recorded order.
enum Step {
    /// A copy into title memory (destination, source, bytes): the title's
    /// buffer copies, which later refreshes must see.
    Copy(usize, usize, usize),
    /// A copy of title memory into the list's own upload memory, and how
    /// the card could bring the bytes instead.
    Fill(usize, usize, usize, Option<card_steps::FillTo>),
    /// Brings a range (address, bytes) of a buffer's host copy up to date:
    /// once per submission, whichever lists ask, until a `Copy` or `Run`
    /// intervenes.
    Refresh(std::sync::Arc<crate::shadow::Shadow>, usize, usize),
    /// Work that may write title memory.
    Run(Box<dyn Fn() + Send>),
    /// Work that writes host memory only, and the title memory it reads
    /// (from, to; empty for none).
    Host(Box<dyn Fn() + Send>, (usize, usize)),
    /// Shaders write a range (address, bytes) of a buffer's host copy.
    GpuWrite(std::sync::Arc<crate::shadow::Shadow>, usize, usize),
    /// Brings a texture's staging buffer up to date: once per submission,
    /// whichever lists sample it, until a `Copy` or `Run` intervenes.
    Texture(std::sync::Arc<crate::texture::Staging>),
    /// Reads a CPU-written linear movie plane into a per-list upload buffer.
    Plane((usize, usize), Box<dyn Fn() + Send>),
    /// A title buffer copy that the list does on the card ([`place`]): what
    /// is done on the CPU for it.
    Placed(place::Placed),
}

impl Step {
    /// Its kind for `prep_split` ([`crate::prepsplit::STEP_KINDS`]).
    fn kind(&self) -> usize {
        use crate::prepsplit::step;
        match self {
            Step::Refresh(..) => step::REFRESH,
            Step::Fill(..) => step::FILL,
            Step::Copy(..) => step::COPY,
            Step::Placed(_) => step::PLACED,
            Step::Run(_) => step::RUN,
            Step::Host(..) => step::HOST,
            Step::Texture(_) => step::TEXTURE,
            Step::GpuWrite(..) => step::GPU_WRITE,
            Step::Plane(..) => step::PLANE,
        }
    }
}

/// Largest single buffer kept in [`UPLOAD_POOL`].
const UPLOAD_POOL_MAX_ONE: u64 = 32 << 20;

struct UploadEntry {
    buffer: ID3D12Resource,
    data: usize,
    size: u64,
    shared: bool,
}

// SAFETY: upload/shared buffers hold persistent CPU mappings and D3D12 resources are free-threaded.
unsafe impl Send for UploadEntry {}

#[derive(Default)]
struct UploadPool {
    kept: Vec<UploadEntry>,
    bytes: u64,
}

static UPLOAD_POOL: Mutex<UploadPool> = Mutex::new(UploadPool { kept: Vec::new(), bytes: 0 });

fn upload_pool_budget() -> u64 {
    if !crate::perf::upload_pool() || crate::residency::critical_commit() {
        0
    } else if crate::residency::pressured() {
        64 << 20
    } else if crate::perf::list_pool_big() || !crate::residency::limited_host_ram() {
        256 << 20
    } else {
        128 << 20
    }
}

fn upload_alloc_size(size: u64) -> u64 {
    let s = size.max(4096);
    if s <= (1 << 20) {
        s.next_power_of_two()
    } else {
        s.next_multiple_of(1 << 20)
    }
}

fn take_upload(host: &Host, size: u64, shared: bool) -> Option<(ID3D12Resource, *mut u8, u64)> {
    let pooled = crate::perf::upload_pool();
    if pooled {
        let max_fit = size.saturating_mul(2).max(256 << 10);
        let mut pool = UPLOAD_POOL.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((idx, _)) = pool
            .kept
            .iter()
            .enumerate()
            .filter(|(_, e)| e.shared == shared && e.size >= size && e.size <= max_fit)
            .min_by_key(|(_, e)| e.size)
        {
            let entry = pool.kept.swap_remove(idx);
            pool.bytes = pool.bytes.saturating_sub(entry.size);
            crate::bufpool::reused();
            return Some((entry.buffer, entry.data as *mut u8, entry.size));
        }
    }
    let alloc = if pooled { upload_alloc_size(size) } else { size };
    host.ensure_shared_room(alloc, None);
    crate::shared::note(if pooled { crate::shared::Site::Pools } else { crate::shared::Site::Other }, alloc);
    let (buffer, data) = if shared { host.shared_buffer(alloc)? } else { host.upload_buffer(alloc)? };
    name(&buffer, || format!("list upload {alloc:#x}"));
    Some((buffer, data, alloc))
}

fn give_uploads(entries: Vec<UploadEntry>) {
    if entries.is_empty() {
        return;
    }
    let budget = upload_pool_budget();
    let mut dropped = Vec::new();
    {
        let mut pool = UPLOAD_POOL.lock().unwrap_or_else(|e| e.into_inner());
        for entry in entries {
            if entry.size <= UPLOAD_POOL_MAX_ONE
                && pool.bytes + entry.size <= budget
                && references(&entry.buffer) == 1
            {
                pool.bytes += entry.size;
                pool.kept.push(entry);
            } else {
                dropped.push(entry);
            }
        }
    }
    drop(dropped);
}

/// Drops every upload buffer the pool keeps; the bytes.
fn trim_upload_all() -> u64 {
    let before = UPLOAD_POOL.lock().unwrap_or_else(|e| e.into_inner()).bytes;
    trim_upload_pool(0);
    before
}

/// For the memory line: the bytes the upload pool keeps.
pub(crate) fn upload_pool_bytes() -> u64 {
    UPLOAD_POOL.lock().unwrap_or_else(|e| e.into_inner()).bytes
}

/// The heap kinds named in an allocation-failure record.
const SHARED_HEAP: &str = "custom L0 write-back, UAV-capable buffer (shared with the card)";
const UPLOAD_HEAP: &str = "upload, committed buffer (mapped)";

/// [`upload_pool_bytes`] for the allocation-failure record: `None` if the pool is busy (never waits).
pub(crate) fn upload_pool_try() -> Option<u64> {
    match UPLOAD_POOL.try_lock() {
        Ok(p) => Some(p.bytes),
        Err(std::sync::TryLockError::Poisoned(p)) => Some(p.into_inner().bytes),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

fn trim_upload_pool(budget: u64) {
    drop(trim_upload_pool_gone(budget));
}

/// [`trim_upload_pool`], the buffers let go of handed back (the pool's
/// lock let go): for the sweep ([`sweep_spares`]).
fn trim_upload_pool_gone(budget: u64) -> Vec<UploadEntry> {
    let mut pool = UPLOAD_POOL.lock().unwrap_or_else(|e| e.into_inner());
    if pool.kept.is_empty() || pool.bytes <= budget {
        return Vec::new();
    }
    let mut drop_count = 0usize;
    let mut remaining = pool.bytes;
    while drop_count < pool.kept.len() && remaining > budget {
        remaining = remaining.saturating_sub(pool.kept[drop_count].size);
        drop_count += 1;
    }
    pool.bytes = remaining;
    pool.kept.drain(..drop_count).collect()
}

struct HeldUpload {
    buffer: ID3D12Resource,
    data: usize,
    size: u64,
    shared: bool,
    poolable: bool,
}

/// What a list does on the CPU when it is submitted: copies between host
/// memory regions (title buffers, upload buffers and buffer copies), and
/// the upload buffers its GPU commands read, kept until the list is reset.
#[derive(Default)]
struct Deferred {
    /// Destination, source, bytes.
    copies: Vec<Step>,
    uploads: Vec<HeldUpload>,
    /// Standalone upload footprints kept through this list's fence (movie planes).
    plane_uploads: Vec<(Chunk, u64)>,
    /// The bytes of `uploads` (counted in [`ALIVE`] while they are held).
    upload_bytes: u64,
    /// Host objects the list's commands name (pipelines, root signatures,
    /// descriptor heaps): the title may release its objects before it
    /// submits the list.
    kept: Vec<windows::core::IUnknown>,
    /// The objects [`HostList::keep`] kept, by the interface pointer it was
    /// given: a kept object stays alive, so its address names no other until
    /// the reset (which makes `Deferred` anew).
    kept_once: std::collections::HashSet<usize, std::hash::BuildHasherDefault<AddressHash>>,
    /// The pipelines [`HostList::bind_pipeline`] kept, by address.
    bound: std::collections::HashSet<usize, std::hash::BuildHasherDefault<AddressHash>>,
    /// Buffer ranges refreshed since the last title copy (host copy,
    /// address, bytes): refreshing them again would find the same bytes.
    refreshed: std::collections::HashSet<(usize, usize, usize), std::hash::BuildHasherDefault<AddressHash>>,
    /// Ranges declared written by shaders since the list last wrote title
    /// memory (host copy, address, bytes): declaring them again would
    /// change nothing.
    gpu_written: std::collections::HashSet<(usize, usize, usize), std::hash::BuildHasherDefault<AddressHash>>,
    /// Scratch memory [`HostList::fill_scratch`] fills since the list last
    /// wrote title memory (source, bytes): its host address.
    filled: std::collections::HashMap<(usize, usize), u64, std::hash::BuildHasherDefault<AddressHash>>,
    /// Disjoint placed copies that can supply constants in this recording, sorted by address.
    placed_constants: Vec<place::ConstantSource>,
    /// Reusable snapshots by title address and length.
    constant_values: std::collections::BTreeMap<(usize, usize), place::ConstantSnapshot>,
    /// Changes when a recorded write or reset can invalidate a pending snapshot.
    constant_write_version: u64,
    /// GPU snapshots of constant data, held through every use of the list.
    constant_snapshots: Vec<ID3D12Resource>,
    /// Textures whose contents the list brings up to date.
    textures: std::collections::HashSet<usize, std::hash::BuildHasherDefault<AddressHash>>,
    /// Bottom-of-pipe writes, done once the list has run: address, what,
    /// bytes.
    writes: Vec<(usize, crate::queue::Written, usize)>,
    /// Textures read back (texture to buffer copies), done once the list
    /// has run: the host buffer the list copies the texels into, the title
    /// memory they go to, the bytes of a row, the rows, the title's row
    /// pitch.
    backs: Vec<(ID3D12Resource, usize, [usize; 3])>,
    /// Title textures of the kinds copied back ([`crate::texback`]) that
    /// the list's shaders write, copied when the list closes.
    back_wanted: Vec<crate::texback::Target>,
    /// Those copies, whose texels go to title memory once the list has run.
    texture_backs: Vec<crate::texback::Back>,
    /// Whether the indirect-work budget is zeroed for this recording (a
    /// step on the CPU, or in the list for the card's copy).
    budget_zeroed: bool,
    /// A0-RIGHT (`crate::indirect`): whether this recording's budget words
    /// were zeroed with the counts of `a0_count` (it counted then); only
    /// then are count slots given out and the counts copied back.
    a0_zeroed: bool,
    /// The pipelines of the count slots (`crate::indirect::a0_slot_in`) of
    /// the recording that counted last: kept through the reset, taken when
    /// the next recording zeroes the budget and reads that run's counts.
    a0_slots: Vec<(u64, u64)>,
    /// The indirect scratch buffer (`HostList::indirect_args`, by its
    /// interface pointer) that a clamp in this recording left readable as
    /// indirect arguments; 0 if none. It stays readable until the next
    /// clamp into it ([`HostList::indirect_state`]).
    indirect_readable: usize,
}

impl Deferred {
    /// Title memory written when this list's flight lands: its texture
    /// copy-backs, and with `backs` its texture read-backs too
    /// (`crate::perf::READBACK_PENDING`; gomeaw, avatarmanz/VIctory#150 via
    /// notquiteog/victory-nvidia f99ea56b: the relay's in-air index left the
    /// read-backs out, so a later CPU copy of those bytes could read what
    /// was there before the flight landed).
    fn readback_ranges(&self, backs: bool) -> impl Iterator<Item = (usize, usize)> + '_ {
        let backs = if backs { &self.backs[..] } else { &[] };
        self.texture_backs
            .iter()
            .map(crate::texback::Back::range)
            .chain(backs.iter().map(|&(_, at, [row, rows, pitch])| (at, at + rows.saturating_sub(1) * pitch + row)))
    }

    /// Holds `buffer` (`size` bytes of upload memory) until the list is
    /// reset.
    fn hold_upload(&mut self, buffer: ID3D12Resource, size: u64) {
        ALIVE[6].fetch_add(1, Ordering::Relaxed);
        ALIVE[7].fetch_add(size, Ordering::Relaxed);
        self.upload_bytes += size;
        self.uploads.push(HeldUpload {
            buffer,
            data: 0,
            size,
            shared: false,
            poolable: false,
        });
    }

    fn hold_pooled_upload(&mut self, buffer: ID3D12Resource, data: *mut u8, size: u64, shared: bool) {
        ALIVE[6].fetch_add(1, Ordering::Relaxed);
        ALIVE[7].fetch_add(size, Ordering::Relaxed);
        self.upload_bytes += size;
        self.uploads.push(HeldUpload {
            buffer,
            data: data as usize,
            size,
            shared,
            poolable: true,
        });
    }

    fn clear_keep_capacity(&mut self) {
        if !self.plane_uploads.is_empty() {
            give_chunks(self.plane_uploads.drain(..).collect());
        }
        ALIVE[6].fetch_sub(self.uploads.len() as u64, Ordering::Relaxed);
        ALIVE[7].fetch_sub(self.upload_bytes, Ordering::Relaxed);
        self.upload_bytes = 0;
        let reusable: Vec<UploadEntry> = self
            .uploads
            .drain(..)
            .filter(|u| u.poolable)
            .map(|u| UploadEntry {
                buffer: u.buffer,
                data: u.data,
                size: u.size,
                shared: u.shared,
            })
            .collect();
        give_uploads(reusable);
        self.copies.clear();
        self.kept.clear();
        self.kept_once.clear();
        self.bound.clear();
        self.refreshed.clear();
        self.gpu_written.clear();
        self.filled.clear();
        self.placed_constants.clear();
        self.constant_values.clear();
        self.constant_write_version = self.constant_write_version.wrapping_add(1);
        self.constant_snapshots.clear();
        self.textures.clear();
        self.writes.clear();
        self.backs.clear();
        self.back_wanted.clear();
        self.texture_backs.clear();
        self.budget_zeroed = false;
        self.a0_zeroed = false;
        self.indirect_readable = 0;
    }

    /// The steps recorded last write title memory. A copy already recorded on the GPU
    /// only replaces sources it overlaps. Deferred CPU writes invalidate them all.
    fn title_written(&mut self, placed: Option<(usize, usize)>) {
        self.refreshed.clear();
        self.gpu_written.clear();
        self.filled.clear();
        if let Some((address, len)) = placed {
            self.forget_placed_constants(address, len);
        } else if !self.placed_constants.is_empty() || !self.constant_values.is_empty() {
            self.constant_write_version = self.constant_write_version.wrapping_add(1);
            self.placed_constants.clear();
            self.constant_values.clear();
        }
    }
}

impl Drop for Deferred {
    fn drop(&mut self) {
        give_chunks(std::mem::take(&mut self.plane_uploads));
        ALIVE[6].fetch_sub(self.uploads.len() as u64, Ordering::Relaxed);
        ALIVE[7].fetch_sub(self.upload_bytes, Ordering::Relaxed);
        let reusable: Vec<UploadEntry> = std::mem::take(&mut self.uploads)
            .into_iter()
            .filter(|u| u.poolable)
            .map(|u| UploadEntry {
                buffer: u.buffer,
                data: u.data,
                size: u.size,
                shared: u.shared,
            })
            .collect();
        give_uploads(reusable);
    }
}

/// Whether a queue's submissions go to the card without a wait for each
/// (`VICTORY_LATE_WAIT=1`; off by default, and off in the timing run, which
/// waits for every list on its own).
///
/// Every submission was prepared, sent, waited for and copied back before
/// the next one was looked at, so the card stood idle while we prepared
/// and we stood idle while it ran: in run 86 a frame of 446 ms is 134 ms of
/// preparing, 194 ms of waiting and 78 ms of copying back, one after the
/// other, on the one thread that submits.
///
/// With the switch a queue's submission is sent and joins a line of
/// "flights" ([`Flight`]); the thread goes on to the next one while the
/// card runs. The flights are settled together ([`Host::settle`]: one wait
/// for the card, what their shaders wrote copied back once per byte, then
/// their bottom-of-pipe writes and the fence signals behind them, in
/// order) at the next point where the title, or our own preparing, can
/// observe what they do. Those points, exactly:
///
/// 1. a synchronous submission of ours ([`Host::execute`]): a present, a
///    read-back or map of a texture, a clear or upload run at once;
/// 2. the next submission reads title memory that a flight's shaders may
///    write: a title buffer copy, a fill of upload memory, a texture's
///    memory, any step that runs code of ours on title memory
///    ([`late_blocked`]);
/// 3. the next submission refreshes a range of a host copy that a flight's
///    shaders may write, and the title wrote a page of it since it was last
///    copied ([`stale_under_flights`]): the refresh leaves such a range
///    alone until the flight's writes are back, as it always did within a
///    submission;
/// 4. a queue stands at a wait for a memory value that no flight's
///    bottom-of-pipe write is known to satisfy, at an address a flight may
///    write ([`late_met`]);
/// 5. the title blocks on a fence without an event;
/// 6. the card has run every flight (a thread of ours waits for that:
///    [`late_helper`]), or the flights hold [`late_most`] host lists.
///
/// What the title is told (bottom-of-pipe writes, fence values) is told
/// when the card has really run the work, later than before and never
/// earlier; a fence signalled on a queue while flights are in the air is
/// set behind them. A wait for a memory value that a flight's
/// bottom-of-pipe write satisfies counts as met: the waiting part goes to
/// the card behind that flight, which is the order the wait asks for.
///
/// What it assumes beyond today: memory the title rewrites between two of
/// its submissions, without waiting for the first, may be seen by the
/// first's shaders (as on the console, where the card reads title memory
/// when it runs, not when the list is submitted).
pub(crate) fn late() -> bool {
    late_stage() > 0
}

/// `VICTORY_LATE_WAIT`: 0 (off), 1, or 2 ([`late_exact`]).
fn late_stage() -> u8 {
    static STAGE: OnceLock<u8> = OnceLock::new();
    *STAGE.get_or_init(|| {
        if std::env::var_os("VICTORY_GPU_TIMING").is_some() {
            return 0;
        }
        match std::env::var("VICTORY_LATE_WAIT").as_deref() {
            Ok("1") => 1,
            Ok("2") => 2,
            Ok("3") => 3,
            // The relay alone: on top of stage 3.
            Err(_) if crate::shadow::relay() => 3,
            _ => 0,
        }
    })
}

/// Stage 2 of [`late`] (`VICTORY_LATE_WAIT=2`): point 3 of its list is no
/// longer a point. Where the title wrote a page that lies in a range a
/// flight's shaders may write, the bytes the title changed are found (the
/// page as it is now against what the copy held when the flight was
/// prepared) and put into the copy, and only those: what the flight's
/// shaders write beside them stays (`Shadow::merge_under_writes`). The
/// flights are settled for it only where that cannot be done: memory that
/// is not write-watched, or a copy in the card's memory with more changed
/// runs than a submission should send up one by one.
///
/// In run 92 (stage 1) this point settled the flights five times a frame
/// of twelve, each time with the card's work still to wait for: 172 ms a
/// frame of waiting were left of 200.
///
/// What differs from settling first: a byte both the title and a flight's
/// shader wrote is the title's if the shader wrote it first, the shader's
/// if it wrote it afterwards; settled first it was always the shader's.
/// The title writing a byte a shader of its own is writing is a race on
/// the console too.
fn late_exact() -> bool {
    late_stage() > 1
}

/// Stage 3 of [`late`] (`VICTORY_LATE_WAIT=3`: stage 2, and the present is
/// no longer a point where flights are settled). The copy to the back
/// buffer is sent as a flight of its own (`Host::execute_own`, a list of
/// its own for each present in the air) and the swap chain is told to
/// present behind it; the queue's call returns, and the card finishes the
/// frame while the title records the next one. What the title is told
/// about the frame (bottom-of-pipe writes, fences) is told when the card
/// has run it, by the settling thread.
///
/// What is left out with it: the look whether the presented frame is black
/// (diagnostics; it reads the frame back at once). A frame that is saved
/// or listed is presented the old way. Once every second and a half a
/// submission settles the flights all the same, for the sweep that lets
/// idle host objects go (it needs nothing in the air).
pub(crate) fn late_free_present() -> bool {
    late_stage() > 2
}

/// The relay's first stage (`VICTORY_RELAY=1`; off by default; it turns
/// [`late`] on at stage 3 unless `VICTORY_LATE_WAIT` says another stage,
/// and is off with it, in the timing run and with kept snapshots).
///
/// With [`late`] alone every settle does three things on the thread that
/// holds the submission lock: it waits for everything in the air, copies
/// back with the card standing, and only then goes on preparing. The frame
/// stays a relay: the card works about 242 ms of it and one thread
/// prepares, waits and copies back for about 220.
///
/// With the switch a thread of its own ([`relay_worker`]) lands flights as
/// soon as the card has run them, in the order they were sent and without
/// the submission lock: it fetches and merges what their shaders wrote to
/// copies in the card's memory, compares and merges the other copies,
/// frees the flights' ranges, and then does their read-backs, their
/// bottom-of-pipe writes and the fence signals behind them, in the line's
/// order. The submitting thread meanwhile prepares and sends the next
/// submissions. [`Host::settle`] no longer settles anything: it waits until
/// that thread has landed everything in the air, at the same points as
/// before (the list in [`late`]), so whoever can observe title memory, a
/// fence or a present still does so only after the flights before it are
/// merged.
///
/// What makes that safe is in `crate::shadow::relay` (ranges counted per
/// flight; a merge that never stores into memory the card may be writing;
/// sends to card copies numbered) and here: flights land in the order of
/// [`LINE`] by one thread, so a later flight's results never reach title
/// memory before an earlier flight's; the compare on the card stores the
/// hash it made, so each flight's compare flags exactly what changed since
/// the compare before it, however late the pieces are fetched; the fetch
/// goes to the queue under [`QUEUE_ORDER`], which says which sends of
/// title bytes the card had received when it ran.
pub(crate) fn relay() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| late_stage() > 0 && crate::shadow::relay())
}

/// The relay's second stage (`VICTORY_RELAY=2`): a submission that reads
/// title memory a flight's shaders may write (a title buffer copy, a fill
/// of upload memory, a texture) waits only until the flights that declared
/// that memory have landed, not for everything in the air; and at
/// [`late_most`] lists in the air it waits until there are fewer. At `1`
/// both wait for everything.
fn relay_exact() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    // Stage 2 unless `VICTORY_RELAY=1` asks for the first one (the default
    // since the walls of the first room were found drawn in every run with
    // this set and in fewer than half without it).
    *ON.get_or_init(|| relay() && std::env::var_os("VICTORY_RELAY").is_none_or(|v| v == "2"))
}

victory_core::launch_var!("VICTORY_RELAY_COPY", "0", "The relay's fetches from the card come over the copy queue (1)");

/// Whether the pieces the relay fetches from the card's memory come over the
/// card's copy queue (`VICTORY_RELAY_COPY=1`) and not over the queue that
/// draws.
///
/// On the drawing queue a fetch runs behind whatever was sent meanwhile,
/// and with the relay that is most of a frame: the thread that lands flights
/// stood 48 ms of a 120 ms frame waiting for seven fetches of 94 MB in all,
/// a few milliseconds of copying, and everything that waits for a landing
/// (the title's fences, reads of memory flights may write) waited with it.
///
/// What changes: the fetch runs when its flights are done and beside later
/// submissions, so of the sends of title bytes it is only known to have run
/// behind those its own flights ran behind (`CardPlan::sent_as`). Bytes sent
/// later are left out of the merge (`Shadow::card_merge_relay`): they are
/// the title's, newer than what the flights wrote. A later flight's bytes
/// may be in what is fetched, as before.
fn relay_copy() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_RELAY_COPY").is_some_and(|v| v == "1"))
}

/// Whether `VICTORY_FLIGHT_CAPTURE` is in effect ([`flight`]): copies in the
/// card's memory are then put in its class (`crate::shadow`).
pub(crate) fn flight_capture_on() -> bool {
    flight::on()
}

/// Told when something joins [`LINE`], for the thread that lands flights
/// ([`relay`]); [`LINE_MOVED`] stays the word for the thread that looks at
/// what queues hold.
static RELAY_MOVED: std::sync::Condvar = std::sync::Condvar::new();

/// Told when flights have landed ([`relay`]): who waits for that looks
/// again.
static LINE_LANDED: std::sync::Condvar = std::sync::Condvar::new();

/// With [`relay`], the order of what we put on the queue: the number of
/// sends of changed ranges to copies in the card's memory so far
/// (`Host::card_before`). Held from the taking of the ranges until their
/// list is on the queue, and while a fetch of pieces goes to the queue: a
/// fetch sent with the count at N ran behind sends 1..N and ahead of every
/// later one.
static QUEUE_ORDER: Mutex<u64> = Mutex::new(0);

/// Since the last frame-rate line, of the thread that lands flights
/// ([`relay`]): landings, flights landed, microseconds it waited for the
/// card with nothing to land, microseconds it waited for fetches of card
/// copies' pieces, microseconds of landing in all.
static RELAY_STATS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// Of the line's things in order (a flight: the value signalled on the
/// host's fence behind it; a write or a signal behind a flight: `None`):
/// how many, from the front, can be landed when the card has reached
/// `completed`: everything ahead of the first flight it has not run. A
/// later flight never lands before an earlier one, and what follows a
/// flight (its bottom-of-pipe writes, signals) never before the flight.
#[inline]
pub(crate) const fn fence_device_removed(completed: u64) -> bool {
    completed == u64::MAX
}

fn landable(line: &[Option<u64>], completed: u64) -> usize {
    line.iter().position(|f| f.is_some_and(|f| f > completed)).unwrap_or(line.len())
}

/// Test only (`VICTORY_LAND_NEVER_LEN`, a copy's length in hex): whether a
/// piece of a copy of that length is not brought back from the card at all,
/// to measure what its landing costs. Unsafe if the CPU reads that memory;
/// the bytes left out are counted for the log.
fn land_never(shadow: &crate::shadow::Shadow, lo: usize, hi: usize) -> bool {
    crate::probe::saw(shadow.span().0, shadow.span().1);
    static LEN: OnceLock<Option<u64>> = OnceLock::new();
    let len = *LEN.get_or_init(|| {
        std::env::var("VICTORY_LAND_NEVER_LEN")
            .ok()
            .and_then(|v| u64::from_str_radix(v.trim().trim_start_matches("0x"), 16).ok())
    });
    // (The copy may be the view's length or rounded up to 64 KiB.)
    if len.is_none_or(|len| !(len..=(len + 0xffff) & !0xffff).contains(&shadow.span().1)) {
        return false;
    }
    static LEFT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static TOLD: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let left = LEFT.fetch_add(hi.saturating_sub(lo) as u64, Ordering::Relaxed);
    let now = now_ms();
    if now >= TOLD.load(Ordering::Relaxed) + 5_000 {
        TOLD.store(now, Ordering::Relaxed);
        tracing::info!(
            "VICTORY_LAND_NEVER_LEN: {} MB of a copy {:#x} long left on the card since the start (test only)",
            left >> 20,
            shadow.span().1
        );
    }
    true
}

/// `attr_skip` (`crate::perf::ATTR_SKIP`): whether the piece `[lo, hi)` of
/// `shadow` lies in memory the title said only the CPU writes and the GPU
/// reads, or that it maps write-combined, and is not fetched back. Only the
/// fetch is left out: the write guard and the watch of the copy stay.
fn attr_skipped(shadow: &crate::shadow::Shadow, lo: usize, hi: usize) -> bool {
    crate::allocclass::skip_back(shadow.span().0 as usize + lo, hi.saturating_sub(lo))
}

/// `attr_skip` 3: the pieces fetched of the kinds it would leave out
/// (one in eight) against the CPU side's bytes, counting those that differ.
/// `gpu` gives the fetched bytes of a piece (copy, start, end, offset).
fn attr_verify<'a>(pieces: impl Iterator<Item = (&'a crate::shadow::Shadow, usize, usize, &'a [u8])>) {
    for (shadow, lo, _hi, gpu) in pieces {
        let address = shadow.span().0 as usize + lo;
        if crate::allocclass::skippable(2, crate::allocclass::kind_at(address)) {
            crate::allocclass::verify(address, shadow.card_differs(lo, gpu));
        }
    }
}

/// For one plan of copies in the card's memory, with [`relay`]: `flags`
/// holds, for every piece of every range of the plan, the copy, the
/// piece's number in the copy and whether the compare flagged it there (or
/// did not run). The pieces to fetch, under whichever range, in order: all
/// of them flagged under any. Two ranges of a plan may hold parts of the same
/// 64 KiB piece; the compare hashes the whole piece for each and stores
/// the hash, so the second of them may find it stored already and not
/// flag it.
fn flagged_pieces(flags: &[(usize, u32, bool)]) -> Vec<(usize, u32)> {
    let mut pieces: Vec<(usize, u32)> = flags.iter().filter(|f| f.2).map(|f| (f.0, f.1)).collect();
    pieces.sort_unstable();
    pieces.dedup();
    pieces
}

#[cfg(test)]
mod relay_tests {
    use super::{flagged_pieces, landable};

    /// Two flights and what follows each: nothing of the second lands
    /// before the card has run it, and nothing behind a flight lands
    /// before the flight.
    #[test]
    fn flights_land_in_the_order_they_were_sent() {
        // Flight (fence 5), its write, a signal, flight (fence 6), its write.
        let line = [Some(5), None, None, Some(6), None];
        assert_eq!(landable(&line, 4), 0);
        assert_eq!(landable(&line, 5), 3);
        assert_eq!(landable(&line, 6), 5);
        assert_eq!(landable(&line, u64::MAX), 5);
        // Signals with no flight ahead land at once; behind one they wait.
        assert_eq!(landable(&[None, None], 0), 2);
        assert_eq!(landable(&[None, Some(9), None], 8), 1);
        assert_eq!(landable(&[], 3), 0);
        // After the first three landed, the rest when its turn comes.
        assert_eq!(landable(&line[3..], 5), 0);
        assert_eq!(landable(&line[3..], 6), 2);
    }

    /// A piece flagged under one range of a plan is fetched under every
    /// range that holds a part of it; pieces of other copies are not.
    #[test]
    fn a_piece_flagged_under_one_range_is_fetched_under_all() {
        let (a, b) = (0x1000usize, 0x2000usize);
        // Copy a: piece 3 under two ranges, flagged under the first only;
        // piece 4 not flagged; copy b: piece 3 not flagged, piece 9 flagged.
        let flags = [(a, 3, true), (a, 4, false), (a, 3, false), (b, 3, false), (b, 9, true)];
        let fetch = flagged_pieces(&flags);
        assert!(fetch.contains(&(a, 3)));
        assert!(!fetch.contains(&(a, 4)));
        assert!(!fetch.contains(&(b, 3)));
        assert!(fetch.contains(&(b, 9)));
        assert_eq!(fetch.len(), 2);
    }
}

/// The most host lists in the air before the flights are settled
/// (`VICTORY_LATE_WAIT_LISTS`, 32 when unset, the safe pair's; 256 is the
/// opt-in fast pair's, see [`parse_late_most`]; at `=128`, the value before 256, with the
/// relay it stopped the submitting thread twice a frame for 92-103 ms in
/// all while the card stood idle 64-113 ms a frame, runs 158, 159 and 162;
/// 32 settled the flights three times a
/// frame in run 92 and 64 still 1.3-1.7 times in run 99, with 12,919 tables
/// asked and none refused; watch "tables asked, N refused"): their dynamic
/// descriptor slots, upload
/// memory and scratch chunks are held until then, and a frame's lists held
/// all at once ran the slots out before (run 45).
fn late_most() -> usize {
    let most = late_most_asked();
    if settle_room() { most * 2 } else { most }
}

/// [`late_most`] as asked, before `VICTORY_SETTLE_ROOM` doubles it: the
/// variable, read at the first use, or what the mod menu set since
/// (`VICTORY_MOD_MENU`, [`set_late_most`]). 0 is "not read yet" (a value is
/// at least 1).
static LATE_MOST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// `VICTORY_LATE_WAIT_LISTS`'s value as [`late_most`] takes it: a number, at
/// least 1; unset or not a number, 32 (the safe pair's; 256 is the opt-in fast pair's, which
/// stretches faces without copy-back by class).
pub(crate) fn parse_late_most(value: Option<&str>) -> usize {
    value.and_then(|v| v.trim().parse().ok()).unwrap_or(32).max(1)
}

/// [`LATE_MOST`], read from the variable at the first call.
pub(crate) fn late_most_asked() -> usize {
    let most = LATE_MOST.load(Ordering::Relaxed);
    if most != 0 {
        return most;
    }
    let read = parse_late_most(std::env::var("VICTORY_LATE_WAIT_LISTS").ok().as_deref());
    // A value the menu set meanwhile is kept.
    match LATE_MOST.compare_exchange(0, read, Ordering::Relaxed, Ordering::Relaxed) {
        Ok(_) => read,
        Err(now) => now,
    }
}

/// Changes [`late_most`] while the title runs (the mod menu). Safe at any
/// moment: each submission compares its count of lists in the air with it
/// as it is sent (the late path, `*flying >= late_most()`), and the relay's wait reads it
/// again each time it looks (`relay_wait(WHY_MOST, ..)`). Lowered, the next
/// submission settles (or waits for fewer) as it would at that cap; raised,
/// more lists stay in the air, holding their dynamic slots, upload memory
/// and scratch chunks longer (a frame's lists all held ran the slots out in
/// run 45: watch "tables asked, N refused" at 512). Nothing is sized from it.
pub(crate) fn set_late_most(most: usize) {
    LATE_MOST.store(most.max(1), Ordering::Relaxed);
}

victory_core::launch_var!("VICTORY_SETTLE_ROOM", "0", "Flights get twice the room before lists in the air settles them (1; alt in turn)");

/// Whether the flights get twice the room before "lists in the air"
/// settles them ([`late_most`]) and eight times the changed runs before
/// the merge under shaders' writes gives up and settles them
/// ([`stale_under_flights`]) (`VICTORY_SETTLE_ROOM=1`; off by default: the
/// caps as set; `alt`: twenty seconds with, twenty without, in turn, each
/// change said in the log).
///
/// From fxceless/victory-fork commit 06702fe8 (GPL-3.0-or-later, as this),
/// which measured 11.5 ms less of the preparing thread's work a frame at
/// its boat save, where the submitting thread waited 4.9 to 6.6 ms a frame
/// in settles for these two reasons. Watch the "settled for" line ("256
/// lists in the air", "title memory changed under shader writes") and the
/// tables line ("N refused": dynamic slots are held while lists fly).
fn settle_room() -> bool {
    /// 0 off, 1 on, 2 in turn.
    static MODE: OnceLock<u8> = OnceLock::new();
    match *MODE.get_or_init(|| match std::env::var("VICTORY_SETTLE_ROOM").as_deref().map(str::trim) {
        Ok("1") => 1,
        Ok("alt") => 2,
        _ => 0,
    }) {
        0 => false,
        1 => true,
        _ => {
            static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
            let on = (EPOCH.get_or_init(std::time::Instant::now).elapsed().as_secs() / 20) % 2 == 1;
            static LAST: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);
            if LAST.swap(u8::from(on), Ordering::Relaxed) != u8::from(on) {
                tracing::info!(
                    "flights get more room (lists in the air x2, changed runs merged x8) before they are settled from now (VICTORY_SETTLE_ROOM=alt): {}",
                    if on { "ON" } else { "off, the caps as set" }
                );
            }
            on
        }
    }
}

/// Whether a submission with bottom-of-pipe writes may fly
/// (`VICTORY_LATE_WAIT_WRITES=0`: it is settled as soon as it is sent, so
/// the title is told at once, as before; for telling a title that polls
/// such a value from one that does not).
fn late_writes() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LATE_WAIT_WRITES").is_none_or(|v| v != "0"))
}

/// Per host copy, the ranges a submission's shaders may write, as declared
/// (address, end).
type Declared = (std::sync::Arc<crate::shadow::Shadow>, Vec<(usize, usize)>);

/// What [`Host::submit`] hands back for a submission it sent and did not
/// wait for.
struct Sent {
    /// Its number among the submissions started.
    number: u64,
    card: Option<CardPlan>,
    back: Vec<Declared>,
    /// What was taken off it to be done on the card.
    own: Option<card_steps::Taken>,
    /// Title-memory ranges written when its shader textures are copied back.
    texture_back_ranges: Vec<(usize, usize)>,
    /// Its bottom-of-pipe writes.
    writes: Vec<(usize, crate::queue::Written, usize)>,
    /// Published ([`split_send`]): what the thread that sends it does.
    handoff: Option<Box<Handoff>>,
    /// Its preludes' shared allocator (`VICTORY_PRELUDE_SHARED_ALLOC`), kept
    /// until the flight lands ([`Flight::prelude_alloc`]).
    prelude_alloc: Option<SharedPreludeAlloc>,
}

/// Whether a submission sent ahead is prepared by the line's thread and
/// sent by [`sender`], the next one prepared meanwhile (the live switch
/// `submit_split`, `VICTORY_SUBMIT_SPLIT`; 0, the default: one thread does
/// both, exactly as before). Only with the relay's second stage, its fetches
/// on the card's copy queue as the thread that lands flights made them
/// ([`RELAY_FETCH_COPY`]) and the sends taken at preparing (`send::own`);
/// not with the diagnostics' look at what goes up (`upcheck`) nor the flight
/// capture, which record on the submitting thread. Asked once per
/// submission ([`Host::send_late`]): with it off a submission waits for every
/// one published ([`wait_sent`]) before anything of its goes to the queue,
/// so it may change while the title runs (`alt` in one session).
///
/// After trustno1-coder/VIctory-NVIDIA #1418 (Biskwit's d5bd9d8 with the
/// review fixes of yeedgrthfgv: the copy queue checked, the wait for every
/// flight ahead, the sender's own counts and its own wait) and #3103 (qlfu:
/// waits for everything go behind the sender's tail).
///
/// What the next submission's preparing may assume of a published one:
/// - It is in the air: in [`LINE`] with its declared ranges and
///   bottom-of-pipe writes, so whatever asks what flights write waits for it
///   or has the card read behind it; the relay lands it only once the card
///   reached its fence, which the sender signals after its lists.
/// - Its CPU work is done: title memory its steps wrote, its refreshes and
///   snapshots, its bytes for copies in the card's memory (taken,
///   [`Host::card_take`]), its placed copies' references, the copies of
///   other flights' bytes it asked for ([`Host::send_from_writers`], recorded,
///   their CPU notes made).
/// - Not done: nothing of it is on the queue, its compare plan is not made
///   (only [`Host::relay_land`] reads it, once the card ran it), the heaps'
///   records it waits for and the slots that wait for textures are the
///   sender's.
///
/// Order on the drawing queue: published ones are sent by [`sender`] alone,
/// in publishing order (their fence values, given under the submission
/// lock, rise in that order); every other submission waits under that lock
/// until every one published was sent ([`wait_sent`]) and gets a higher
/// value. The relay's fetches go to the copy queue and know their order
/// from their plans' numbers, which are given in the same order.
///
/// Locks: the sender never takes the submission lock nor waits for the
/// line's thread, only for landings of flights it sent ([`sender_wait`]) and
/// for the heaps' records' thread. So a holder of the submission lock may
/// wait for published flights to land.
pub(crate) fn split_send() -> bool {
    crate::perf::submit_split()
        && relay_exact()
        && relay_copy()
        && send::own()
        && RELAY_FETCH_COPY.load(Ordering::Acquire) == 1
        && !upcheck::on()
        && !flight::on()
        && !crate::tiles::wanted()
}

/// How the thread that lands flights fetches card copies' pieces
/// ([`Host::make_relay_fetch`]): 0 not made yet, 1 on the card's copy queue,
/// 2 on the drawing queue. [`split_send`] waits for 1: a fetch on the
/// drawing queue takes every flight in the line as given to the queue
/// already (`line().target`), which a published one is not until sent.
static RELAY_FETCH_COPY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// What [`Host::card_gather`] (and with [`split_send`] [`Host::card_take`])
/// took for copies in the card's memory, for [`Host::card_record`].
struct CardTake {
    declared: Vec<Declared>,
    looked: Vec<crate::picked::Range>,
    sent_as: u64,
    dirty: Vec<(std::sync::Arc<crate::shadow::Shadow>, crate::shadow::DirtyRanges)>,
    /// Copies sent whole, made already ([`Host::card_take`]).
    whole: Option<Vec<std::sync::Arc<crate::shadow::Shadow>>>,
    /// The bytes going up, taken already ([`Host::card_take`]).
    own: Option<Option<send::Own>>,
}

/// A published submission ([`split_send`]), for [`sender`].
struct Handoff {
    /// Its number among the submissions started, and its fence value.
    number: u64,
    fence: u64,
    lists: Vec<Option<ID3D12CommandList>>,
    /// Where each run's lists begin in `lists`, and the runs at which
    /// another part begins.
    firsts: Vec<usize>,
    parts: Vec<usize>,
    take: Option<CardTake>,
    /// The copies of other flights' bytes, recorded ([`Host::send_from_writers`]).
    from_writers: Option<ID3D12CommandList>,
    flown: bool,
    heaps: crate::descriptor::SyncedHeaps,
}

// SAFETY: D3D12 objects are free-threaded; a handoff is touched by the
// thread that publishes it and then by the sender alone.
unsafe impl Send for Handoff {}

/// With [`split_send`]: the submissions published and not taken by [`sender`]
/// yet, oldest first; how many were published, and how many sent.
static SENDS: Mutex<(std::collections::VecDeque<Box<Handoff>>, u64, u64)> =
    Mutex::new((std::collections::VecDeque::new(), 0, 0));
static SENDS_MOVED: std::sync::Condvar = std::sync::Condvar::new();

/// Since the last frame line, of [`sender`]: submissions sent, microseconds
/// it worked, of them waiting for landings; microseconds other submissions
/// waited for it ([`wait_sent`]).
static SEND_STATS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// Tests: milliseconds [`Host::send_published`] waits before it begins.
#[cfg(test)]
static SENDER_SLOW_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Whether anything was ever published ([`publish`]); until then
/// [`wait_sent`] has nothing to wait for and does not take [`SENDS`], so a run
/// without `VICTORY_SUBMIT_SPLIT` never touches it.
static EVER_PUBLISHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A submission is published ([`split_send`]): the sender sends it. Called
/// under the submission lock, after the flight joined [`LINE`].
fn publish(handoff: Box<Handoff>) {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        if let Err(e) = std::thread::Builder::new().name("victory-send".into()).spawn(sender) {
            fail(format_args!("no thread to send prepared submissions (VICTORY_SUBMIT_SPLIT): {e}"));
        }
        tracing::info!("submissions are sent by a thread of their own, the next one prepared meanwhile (VICTORY_SUBMIT_SPLIT)");
    });
    EVER_PUBLISHED.store(true, Ordering::Release);
    let mut sends = SENDS.lock().unwrap_or_else(|e| e.into_inner());
    sends.0.push_back(handoff);
    sends.1 += 1;
    drop(sends);
    SENDS_MOVED.notify_all();
}

/// Waits until [`sender`] has sent every submission published so far, its
/// tail after the signal included. Every caller holds the submission lock,
/// under which [`publish`] sets [`EVER_PUBLISHED`]: never missed by one that
/// must wait.
fn wait_sent() {
    if !EVER_PUBLISHED.load(Ordering::Acquire) {
        return;
    }
    let mut sends = SENDS.lock().unwrap_or_else(|e| e.into_inner());
    if sends.1 == sends.2 {
        return;
    }
    let waiting = std::time::Instant::now();
    let _waiting = crate::timeline::span("waiting for published submissions to be sent");
    while sends.1 != sends.2 {
        sends = SENDS_MOVED.wait(sends).unwrap_or_else(|e| e.into_inner());
    }
    SEND_STATS[3].fetch_add(waiting.elapsed().as_micros() as u64, Ordering::Relaxed);
}

/// Whether a submission was ever published ([`split_send`]): the waits for
/// everything then go behind the sender too (#3103).
fn ever_published() -> bool {
    EVER_PUBLISHED.load(Ordering::Acquire)
}

/// The thread that sends published submissions ([`split_send`]), in order.
fn sender() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
    // SAFETY: this thread's own priority.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
    crate::cores::keep_on_fast_cores("victory-send");
    // It does work the line of the title's submissions waits for.
    crate::queue::no_drain_here();
    let Some(host) = host() else {
        return;
    };
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        loop {
            let handoff = {
                let mut sends = SENDS.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(handoff) = sends.0.pop_front() {
                        break handoff;
                    }
                    sends = SENDS_MOVED.wait(sends).unwrap_or_else(|e| e.into_inner());
                }
            };
            host.send_published(*handoff);
            SENDS.lock().unwrap_or_else(|e| e.into_inner()).2 += 1;
            SENDS_MOVED.notify_all();
        }
    }));
    if ended.is_err() {
        // Nothing published would ever be sent, nor land.
        fail(format_args!("the thread that sends prepared submissions panicked (VICTORY_SUBMIT_SPLIT)"));
    }
}

/// For the frame line: the sender's work ([`split_send`]), once anything
/// was published.
fn send_line(frames: f64) {
    let sends: Vec<f64> = SEND_STATS.iter().map(|s| s.swap(0, Ordering::Relaxed) as f64 / frames).collect();
    if !ever_published() {
        return;
    }
    tracing::info!(
        "the thread that sends prepared submissions, per frame (VICTORY_SUBMIT_SPLIT): {:.1} sent, it worked {:.1} ms, \
         {:.1} of them waiting for landings; other submissions waited {:.1} ms for it",
        sends[0],
        sends[1] / 1000.0,
        sends[2] / 1000.0,
        sends[3] / 1000.0
    );
}

/// Whether a submission sent ahead writes title memory when it lands: a
/// writer flight of the `writer` frame throttle. The same
/// things [`card_steps::writers`] names, and the copies in the card's memory
/// it fetches and merges:
/// - `back`: shader writes declared into host copies, copied back or (copies
///   in the card's memory) compared, fetched and merged ([`Host::relay_land`]);
/// - `card`: those fetches, also the pieces `lazy` left pending and sweeps
///   now (not the ranges only looked at, `picked`);
/// - `texture_back_ranges` and the lists' read-backs (`HostList::defer_read_back`,
///   [`read_backs`]): texels and query or buffer read-backs put into title
///   memory;
/// - `own`: copies into title memory done on the card ([`card_steps`]);
/// - `writes`: its bottom-of-pipe writes (`Late::Write`).
///
/// Not writers: fence signals behind it (whoever reads one waits for it), and
/// everything that only writes the card's own memory (render targets, host
/// textures, the present's copy).
///
/// Which of them, as `crate::throttle::WRITES_` bits (0: not a writer); the
/// frame throttle line counts them.
fn writes_title(sent: &Sent, runs: &[&HostList]) -> u8 {
    use crate::throttle::{WRITES_BACK, WRITES_BOTTOM, WRITES_CARD_COPY, WRITES_READ_BACK};
    let mut w = 0;
    if sent.back.iter().any(|(_, ranges)| !ranges.is_empty())
        || sent.card.as_ref().is_some_and(|c| c.ranges.iter().any(|r| !r.picked))
    {
        w |= WRITES_BACK;
    }
    if !sent.texture_back_ranges.is_empty()
        || runs.iter().any(|list| {
            let d = list.deferred();
            !d.backs.is_empty() || !d.texture_backs.is_empty()
        })
    {
        w |= WRITES_READ_BACK;
    }
    if sent.own.as_ref().is_some_and(card_steps::Taken::copies_any) {
        w |= WRITES_CARD_COPY;
    }
    if !sent.writes.is_empty() {
        w |= WRITES_BOTTOM;
    }
    w
}

/// The title memory `runs` read (or wrote on the CPU) when they were
/// prepared, for the throttle probe (`crate::throttle::probe`).
fn prepared_ranges(runs: &[&HostList]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for list in runs {
        for step in &list.deferred().copies {
            match step {
                &Step::Copy(dst, src, len) => {
                    out.push((src, src.saturating_add(len)));
                    out.push((dst, dst.saturating_add(len)));
                }
                &Step::Fill(_, src, len, _) => out.push((src, src.saturating_add(len))),
                &Step::Refresh(_, at, len) => out.push((at, at.saturating_add(len))),
                &Step::Host(_, (from, to)) => out.push((from, to)),
                Step::Texture(staging) => {
                    let (at, len) = staging.memory();
                    out.push((at, at.saturating_add(len)));
                }
                &Step::Plane((at, len), _) => out.push((at, at.saturating_add(len))),
                Step::Placed(p) => {
                    out.push((p.src, p.src.saturating_add(p.len)));
                    out.push((p.dst, p.dst.saturating_add(p.len)));
                }
                Step::Run(_) | Step::GpuWrite(..) => {}
            }
        }
    }
    out
}

/// A submission on the card that has not been waited for ([`late`]): its
/// host lists, taken from the title's (which it may reset meanwhile), and
/// what is to be done once it has run.
struct Flight {
    number: u64,
    /// The value signalled on the host's fence behind it.
    fence: u64,
    lists: Vec<crate::list::Detached>,
    order: Vec<usize>,
    card: Option<CardPlan>,
    back: Vec<Declared>,
    /// The list of ours that ran ahead of them ([`card_steps`]).
    own: Option<card_steps::Taken>,
    texture_back_ranges: Vec<(usize, usize)>,
    /// Its preludes' shared allocator (`VICTORY_PRELUDE_SHARED_ALLOC`):
    /// dropped when the flight lands, after every list recorded from it ran.
    prelude_alloc: Option<SharedPreludeAlloc>,
}

/// One thing in the line of what waits for the card, in order.
enum Late {
    Run(Flight),
    /// A bottom-of-pipe write of the flight before it: address, what, bytes.
    Write(usize, crate::queue::Written, usize),
    /// A fence (its address) signalled behind the flights before it.
    Signal(usize, u64),
}

struct Line {
    line: Vec<Late>,
    /// The title memory the flights' shaders and texture readbacks may write
    /// (address, end), in order and joined.
    written: Vec<(usize, usize)>,
    /// `written`, with big card copies' parts only where written lately
    /// ([`lazy::narrow`]; empty when that is off): what steps wait for.
    narrow: Vec<(usize, usize)>,
    /// Host lists in the flights.
    lists: usize,
    /// The value signalled on the host's fence behind the last flight.
    target: u64,
    /// A settle has taken the line and is not done: a signal still goes
    /// behind it.
    settling: bool,
    /// Something was settled away from a queue's own calls: the helper
    /// thread looks at what queues hold.
    poke: bool,
    /// Host lists of settled flights, reset and given back outside the
    /// submission lock ([`land`]: a settle may run under a caller's own
    /// locks).
    landed: Vec<(Vec<crate::list::Detached>, Vec<usize>)>,
    /// With [`relay`]: the bottom-of-pipe writes of the flights being
    /// landed (taken out of `line`, not done yet), for [`late_met`].
    in_hand: Vec<(usize, crate::queue::Written, usize)>,
    /// With [`card_steps`]: what the flights being landed write.
    landing: Vec<card_steps::Writer>,
    /// `written` per host copy it is written through ([`CopyWrites`]), for
    /// the flights in the air and those being landed, as `written`.
    by_copy: Vec<CopyWrites>,
    /// With [`relay`]: things of the line landed so far, and how many the
    /// landing under way took ([`crate::perf::settle_unlocked`]).
    landed_items: u64,
    taking: u64,
}

// SAFETY: D3D12 objects (free-threaded) and host lists nothing records
// into; touched under the lock.
unsafe impl Send for Line {}

static LINE: Mutex<Line> = Mutex::new(Line {
    line: Vec::new(),
    written: Vec::new(),
    narrow: Vec::new(),
    lists: 0,
    target: 0,
    settling: false,
    poke: false,
    landed: Vec::new(),
    in_hand: Vec::new(),
    landing: Vec::new(),
    by_copy: Vec::new(),
    landed_items: 0,
    taking: 0,
});
/// Told when a flight joins [`LINE`] or it is poked.
static LINE_MOVED: std::sync::Condvar = std::sync::Condvar::new();

/// Host lists in the air, for the menu's plate: `None` while the line is in
/// use (it is never waited for).
pub(crate) fn lists_in_air() -> Option<usize> {
    LINE.try_lock().ok().map(|l| l.lists)
}

fn line() -> std::sync::MutexGuard<'static, Line> {
    LINE.lock().unwrap_or_else(|e| e.into_inner())
}

impl Line {
    /// What steps of a submission wait for (or are done on the card for):
    /// `written`, or with [`lazy::narrow`] its narrowed form.
    fn blocking(&self) -> &Vec<(usize, usize)> {
        if lazy::narrow() { &self.narrow } else { &self.written }
    }

    /// A flight's declared writes and texture read-backs join `written` (and
    /// `narrow`).
    fn joined(&mut self, back: &[Declared], textures: &[(usize, usize)]) {
        join_ranges(&mut self.written, back.iter().flat_map(|(_, r)| r.iter().copied()).chain(textures.iter().copied()));
        if lazy::narrow() {
            let mut more: Vec<(usize, usize)> = textures.to_vec();
            for (shadow, ranges) in back {
                if lazy::on(shadow) {
                    for &(from, to) in ranges {
                        lazy::hot_within(shadow, from, to, &mut more);
                    }
                } else {
                    more.extend(ranges.iter().copied());
                }
            }
            join_ranges(&mut self.narrow, more);
        }
    }
}

/// Why flights were settled ([`LATE_STATS`]' places from 2 on).
const WHY_SYNC: usize = 2;
const WHY_CARD_DONE: usize = 3;
const WHY_VALUE: usize = 4;
const WHY_STALE: usize = 5;
const WHY_READ: usize = 6;
const WHY_RUN: usize = 7;
const WHY_MOST: usize = 8;
const WHY_WRITES: usize = 9;
const WHY_FENCE: usize = 10;

/// Since the last frame-rate line: submissions sent without a wait;
/// settles; settles by reason ([`WHY_SYNC`]..); flights settled;
/// microseconds settles waited for the card; value waits met by a flight's
/// bottom-of-pipe write; fence signals set behind flights.
/// Then: the settles for title memory read, by what read it (a buffer
/// copy, a fill of upload memory, a texture).
static LATE_STATS: [std::sync::atomic::AtomicU64; 18] = [const { std::sync::atomic::AtomicU64::new(0) }; 18];

/// Since the last frame-rate line: the microseconds settles waited for the
/// card, by why they settled (the `WHY_` places).
static LATE_WAITED: [std::sync::atomic::AtomicU64; 11] = [const { std::sync::atomic::AtomicU64::new(0) }; 11];

/// Whether `[from, to)` touches one of `ranges` (in order, joined).
fn touches(ranges: &[(usize, usize)], from: usize, to: usize) -> bool {
    if from >= to {
        return false;
    }
    let at = ranges.partition_point(|r| r.1 <= from);
    ranges.get(at).is_some_and(|r| r.0 < to)
}

/// `ranges` with `more`, in order, joined where they overlap or touch.
fn join_ranges(ranges: &mut Vec<(usize, usize)>, more: impl IntoIterator<Item = (usize, usize)>) {
    ranges.extend(more.into_iter().filter(|r| r.0 < r.1));
    ranges.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for &(from, to) in ranges.iter() {
        match out.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => out.push((from, to)),
        }
    }
    *ranges = out;
}

/// Whether anything is in the air.
fn flying() -> bool {
    if !late() {
        return false;
    }
    let line = line();
    // (With the relay: also while flights are being landed.)
    line.settling || line.line.iter().any(|l| matches!(l, Late::Run(_)))
}

/// With flights in the air ([`late`]): why `runs` cannot be prepared
/// before they are settled, if so. Preparing reads title memory on the
/// CPU (the title's buffer copies, fills of upload memory, textures) and
/// runs steps of ours that may read or write it anywhere; what the
/// flights' shaders write is not there yet.
fn late_blocked(runs: &[&HostList]) -> Option<usize> {
    let (written, copies) = {
        let line = line();
        if line.blocking().is_empty() {
            return None;
        }
        (line.blocking().clone(), card_steps::copies(&line))
    };
    blocked_by(&written, runs, true).or_else(|| card_steps::copied_read(&copies, runs).then_some(WHY_READ))
}

/// Whether a small fill of upload memory, or copy of a title buffer, goes on without waiting for
/// flights when the title itself wrote the memory since they were given it
/// (`VICTORY_FILL_TITLE=1`; off by default).
///
/// The title's 174 MB heap is declared written as a whole (a root view has
/// no size), and the title keeps a ring of constants in it: one fill of 480
/// bytes a frame, at a new place each time, waited for every flight's
/// copy-back, some 30 ms of a 130 ms frame (run blame1: 38 of the 40 waits
/// named). The title writes those bytes just before the draw that reads
/// them, which takes the block's guard off ([`crate::watch::written_since_taken`]).
///
/// Or no shader's write went into that page in the last 600 frames
/// ([`crate::watch::landed_lately`]): the first alone left two thirds of
/// the wait, for constants at the end of a 64 KiB page that the title wrote
/// before the page was taken.
///
/// What can go wrong: a constant a flight's shader really writes, in a
/// block that the title (or an earlier flight's copy-back) also wrote, or
/// for the first time, is read as it was before that flight.
fn fill_is_titles(src: usize, len: usize) -> bool {
    const SMALL: usize = 64 << 10;
    static ON: OnceLock<bool> = OnceLock::new();
    let on = *ON.get_or_init(|| std::env::var_os("VICTORY_FILL_TITLE").is_some_and(|v| v == "1"));
    on && len <= SMALL && (crate::watch::written_since_taken(src, len) || !crate::watch::landed_lately(src, len, 600))
}

fn fill_title_mode() -> u32 {
    static MODE: OnceLock<u32> = OnceLock::new();
    *MODE.get_or_init(|| u32::from(std::env::var_os("VICTORY_FILL_TITLE").is_some_and(|v| v == "1")))
}

/// Diagnostics: the waits for flights, by what waited, why it was not done
/// on the card ([`card_steps`]), its bytes, and the declared write it lies
/// in (start, bytes).
#[cfg(feature = "diagnostics")]
type Blamed = (&'static str, &'static str, usize, usize, usize);
/// How often and how long, and the address the last one read.
#[cfg(feature = "diagnostics")]
static BLAME: Mutex<Option<std::collections::HashMap<Blamed, (u64, u64, usize)>>> = Mutex::new(None);
/// What the wait that comes next is for, and why not on the card.
#[cfg(feature = "diagnostics")]
static BLAMED: Mutex<(Option<(Blamed, usize)>, &'static str)> = Mutex::new((None, ""));

/// Diagnostics: shader writes declared over a megabyte or more: the range
/// (from, to) and what declares it ([`wide_write`]): how often, and its
/// shaders.
#[cfg(feature = "diagnostics")]
static WIDE_WRITES: Mutex<Option<std::collections::HashMap<(usize, usize, usize), (u64, String)>>> = Mutex::new(None);

/// Diagnostics: a draw or dispatch declares that it writes `len` bytes at
/// `address`, through a root view of `pipeline`, a view in a table (0) or a
/// raw address (1).
#[cfg(feature = "diagnostics")]
pub(crate) fn wide_write(address: u64, len: u64, pipeline: usize) {
    if len < 1 << 20 {
        return;
    }
    let mut all = WIDE_WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let e = all
        .get_or_insert_with(Default::default)
        .entry((address as usize, (address + len) as usize, pipeline))
        .or_insert_with(|| {
            let shaders = match pipeline {
                0 => "a view in a table".into(),
                1 => "a raw address".into(),
                p => crate::pipeline::host_pipeline(p as crate::object::This).map_or_else(String::new, |p| {
                    p.stages.iter().map(|s| s.shader.hash.to_string()).collect::<Vec<_>>().join("+")
                }),
            };
            (0, shaders)
        });
    e.0 += 1;
}

#[cfg(feature = "diagnostics")]
fn blame(kind: &'static str, written: &[(usize, usize)], at: usize, len: usize) {
    let i = written.partition_point(|r| r.1 <= at);
    let (from, to) = written.get(i).copied().unwrap_or((0, 0));
    let mut blamed = BLAMED.lock().unwrap_or_else(|e| e.into_inner());
    let why = blamed.1;
    blamed.0 = Some(((kind, why, len, from, to - from), at));
}

/// Why [`card_steps`] left the submission to the wait that comes next.
#[cfg(feature = "diagnostics")]
fn refused(why: &'static str) {
    *BLAMED.lock().unwrap_or_else(|e| e.into_inner()) = (None, why);
}

/// The wait that comes next is for these ranges ([`stale_under_flights`]).
#[cfg(feature = "diagnostics")]
fn blame_stale(stale: &[(std::sync::Arc<crate::shadow::Shadow>, usize, usize)]) {
    if let Some((shadow, from, _)) = stale.first() {
        let (start, len) = shadow.span();
        let key = ("title memory changed under shader writes", crate::shadow::stale_why(), 0, start as usize, len as usize);
        BLAMED.lock().unwrap_or_else(|e| e.into_inner()).0 = Some((key, *from));
    }
}

/// The wait for what [`blame`] last named, or a wait of another reason than
/// title memory read, took `us`.
#[cfg(feature = "diagnostics")]
fn blamed(why: usize, us: u64) {
    let (named, refused) = std::mem::replace(&mut *BLAMED.lock().unwrap_or_else(|e| e.into_inner()), (None, ""));
    let (key, at) = match (why, named) {
        (WHY_READ | WHY_STALE, Some(named)) => named,
        (WHY_READ, None) => (("a host copy of what a copy done on the card wrote", refused, 0, 0, 0), 0),
        _ => {
            let kind = match why {
                WHY_SYNC => "a synchronous submission, a present or the sweep",
                WHY_VALUE => "a memory value",
                WHY_STALE => "title memory changed under shader writes",
                WHY_RUN => "a step of ours",
                WHY_MOST => "lists in the air",
                WHY_FENCE => "a blocking fence wait",
                _ => "another reason",
            };
            ((kind, "", 0, 0, 0), 0)
        }
    };
    let mut all = BLAME.lock().unwrap_or_else(|e| e.into_inner());
    let e = all.get_or_insert_with(Default::default).entry(key).or_default();
    *e = (e.0 + 1, e.1 + us, at);
}

/// For the frame-rate line: the five that waited longest.
#[cfg(feature = "diagnostics")]
fn log_blame(frames: f64) {
    let all = BLAME.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
    let wide = WIDE_WRITES.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
    let mut all: Vec<_> = all.into_iter().collect();
    all.sort_unstable_by_key(|(_, (_, us, _))| std::cmp::Reverse(*us));
    for ((kind, why, len, from, size), (n, us, at)) in all.into_iter().take(5) {
        // The passes that declare it written, the ones that do so most.
        let mut passes: std::collections::BTreeMap<&str, u64> = std::collections::BTreeMap::new();
        for ((a, b, _), (n, shaders)) in &wide {
            if *a < at + len && at < *b {
                *passes.entry(shaders).or_default() += n;
            }
        }
        let mut passes: Vec<(&str, u64)> = passes.into_iter().collect();
        passes.sort_unstable_by_key(|p| std::cmp::Reverse(p.1));
        let passes: Vec<String> =
            passes.into_iter().take(5).map(|(shaders, n)| format!("{shaders} {:.1}x", n as f64 / frames)).collect();
        tracing::info!(
            "waited for flights, per frame: {:.1} ms in {:.2} waits for {kind} +{len:#x} (last at {at:#x}), in shader writes declared \
             over {from:#x}+{size:#x} (declared per frame over a megabyte or more there, by shader: {}){}{why}",
            us as f64 / 1e3 / frames,
            n as f64 / frames,
            passes.join(", "),
            match (why.is_empty(), kind) {
                (true, _) => "",
                (_, "title memory changed under shader writes") => "; not put in under them: ",
                _ => "; not done on the card: ",
            },
        );
    }
}

/// Whether flights that write `written` stop a read of `len` bytes at `src`.
fn read_blocked(written: &[(usize, usize)], src: usize, len: usize) -> bool {
    touches(written, src, src + len) && !fill_is_titles(src, len)
}

/// Whether they stop a title buffer copy, and if so whether by its source.
fn copy_blocked(written: &[(usize, usize)], dst: usize, src: usize, len: usize) -> Option<bool> {
    let read = read_blocked(written, src, len);
    (read || touches(written, dst, dst + len)).then_some(read)
}

/// [`late_blocked`] against `written`, the title memory flights' shaders
/// may write (in order, joined); `count` whether the kind of read is
/// counted for the frame line.
fn blocked_by(written: &[(usize, usize)], runs: &[&HostList], count: bool) -> Option<usize> {
    if written.is_empty() {
        return None;
    }
    // Destinations of copies at their place, if a step reads them.
    let mut placed: Vec<(usize, usize)> = Vec::new();
    for list in runs {
        for step in &list.deferred().copies {
            match step {
                &Step::Copy(dst, src, len) => {
                    if let Some(_read) = copy_blocked(written, dst, src, len) {
                        if count {
                            LATE_STATS[15].fetch_add(1, Ordering::Relaxed);
                            #[cfg(feature = "diagnostics")]
                            if _read {
                                blame("a buffer copy's source", written, src, len);
                            } else {
                                blame("a buffer copy's destination", written, dst, len);
                            }
                        }
                        return Some(WHY_READ);
                    }
                }
                &Step::Fill(_, src, len, _) => {
                    if read_blocked(written, src, len) {
                        if count {
                            LATE_STATS[16].fetch_add(1, Ordering::Relaxed);
                            #[cfg(feature = "diagnostics")]
                            blame("a fill of upload memory", written, src, len);
                        }
                        return Some(WHY_READ);
                    }
                }
                Step::Texture(staging) => {
                    let (at, len) = staging.memory();
                    if touches(written, at, at + len) {
                        if count {
                            LATE_STATS[17].fetch_add(1, Ordering::Relaxed);
                            #[cfg(feature = "diagnostics")]
                            blame("a texture", written, at, len);
                        }
                        return Some(WHY_READ);
                    }
                }
                &Step::Plane((at, len), _) => {
                    if touches(written, at, at.saturating_add(len)) {
                        if count {
                            LATE_STATS[17].fetch_add(1, Ordering::Relaxed);
                            #[cfg(feature = "diagnostics")]
                            blame("a movie plane", written, at, len);
                        }
                        return Some(WHY_READ);
                    }
                }
                Step::Run(_) => return Some(WHY_RUN),
                Step::Placed(p) => match p.waits(written) {
                    place::Waits::No => {}
                    place::Waits::ForReaders => placed.push((p.dst, p.dst + p.len)),
                    place::Waits::Yes => {
                        if count {
                            LATE_STATS[15].fetch_add(1, Ordering::Relaxed);
                            #[cfg(feature = "diagnostics")]
                            blame("a buffer copy at its place", written, p.src, p.len);
                        }
                        return Some(WHY_READ);
                    }
                },
                Step::Refresh(..) | Step::GpuWrite(..) | Step::Host(..) => {}
            }
        }
    }
    (!placed.is_empty() && place::read_by(runs, placed)).then_some(WHY_READ)
}

/// Since the last frame line: submissions whose one asking was made beside
/// them (`crate::watch::ask_beside`), and (from bit 32 on) those for which
/// it was made again after flights landed.
static BESIDE_USED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// What a submission's one write-watch asking (`VICTORY_ASK_ONCE`) takes:
/// per copy that `runs` refresh, the span of its refreshed ranges.
fn asked_spans(runs: &[&HostList]) -> Vec<(usize, usize)> {
    let mut spans: ByCopy<(usize, usize)> = ByCopy::default();
    for list in runs {
        for step in &list.deferred().copies {
            if let Step::Refresh(shadow, address, len) = step
                && shadow.asked_ahead()
            {
                let span = spans.entry(std::sync::Arc::as_ptr(shadow) as usize).or_insert((*address, *address + *len));
                *span = (span.0.min(*address), span.1.max(*address + *len));
            }
        }
    }
    spans.into_values().collect()
}

/// With flights in the air, after the submission's write-watch asking:
/// whether `runs` refresh a range of a host copy that a flight's shaders
/// may write and that the title wrote since it was last copied. The
/// refresh leaves ranges shaders are writing alone (`Shadow::update`), so
/// the title's bytes there would reach the card a submission late.
fn stale_under_flights(runs: &[&HostList]) -> Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)> {
    use std::sync::Arc;
    // Per copy, the span of what is refreshed (a flush brings that much
    // up to date at most).
    let mut spans: Vec<(Arc<crate::shadow::Shadow>, usize, usize)> = Vec::new();
    // Where each copy is in it, if shaders may be writing it (none begins to
    // while this runs): a frame has 20,000 refreshes of some 4,500 copies.
    let mut places: ByCopy<Option<usize>> = ByCopy::default();
    for list in runs {
        for step in &list.deferred().copies {
            if let Step::Refresh(shadow, address, len) = step {
                let place = places.entry(Arc::as_ptr(shadow) as usize).or_insert_with(|| {
                    shadow.writes_pending().then(|| {
                        spans.push((shadow.clone(), *address, *address + *len));
                        spans.len() - 1
                    })
                });
                if let Some(i) = *place {
                    let s = &mut spans[i];
                    (s.1, s.2) = (s.1.min(*address), s.2.max(*address + *len));
                }
            }
        }
    }
    if late_exact() {
        // The title's bytes are put in beside the flights' writes; a
        // settle is still due where that could not be done. At most this
        // many changed runs go up to copies in the card's memory, each a
        // copy of its own there. With [`card_steps`] the pages of the
        // title's ring of constants come here too, which were waited for
        // before: hundreds of short runs each, at about 1.5 us a run.
        let mut runs_left = if card_steps::stage() > 0 { 4096 } else { 512 };
        if settle_room() {
            runs_left = (runs_left * 8).min(1 << 16);
        }
        spans.retain(|(shadow, from, to)| shadow.merge_under_writes(*from, *to - *from, &mut runs_left));
        return spans;
    }
    spans.retain(|(shadow, from, to)| shadow.stale_under_writes(*from, *to - *from));
    spans
}

/// What flights in the air (and those being landed) may write, per host
/// copy they write it through ([`Line::by_copy`]): the copy's number
/// (`Shadow::id`; 0 for texels copied back into title memory, which no
/// copy holds), its title span (start, bytes) and the declared ranges, in
/// order and joined.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CopyWrites {
    copy: u64,
    span: (u64, u64),
    ranges: Vec<(usize, usize)>,
}

/// `by` with what a flight declares: `back` per copy, `texture` the title
/// ranges its texels go back to.
fn add_copy_writes(by: &mut Vec<CopyWrites>, back: &[Declared], texture: &[(usize, usize)]) {
    let mut add = |copy: u64, span: (u64, u64), ranges: &mut dyn Iterator<Item = (usize, usize)>| {
        let at = match by.iter().position(|w| w.copy == copy) {
            Some(at) => at,
            None => {
                by.push(CopyWrites { copy, span, ranges: Vec::new() });
                by.len() - 1
            }
        };
        join_ranges(&mut by[at].ranges, ranges);
    };
    for (shadow, ranges) in back {
        add(shadow.id(), shadow.span(), &mut ranges.iter().copied());
    }
    if !texture.is_empty() {
        add(0, (0, 0), &mut texture.iter().copied());
    }
}

/// Of a refresh of the host copy `copy` over title memory `[from, to)`: the
/// bytes of it that a flight in the air writes through another host copy
/// (or as texels copied back), outside what it writes through `copy`
/// itself; and which of `by` write them.
///
/// The refresh copies title memory as it is now, before those flights
/// landed: the card reads the bytes they had before the flights ran
/// through this copy, until a refresh after the landing. What a flight
/// writes through `copy` itself the refresh leaves alone
/// (`Shadow::update`, [`stale_under_flights`]): not counted.
fn under_others(by: &[CopyWrites], copy: u64, from: usize, to: usize) -> (usize, Vec<usize>) {
    if from >= to {
        return (0, Vec::new());
    }
    let mut others: Vec<(usize, usize)> = Vec::new();
    let mut writers = Vec::new();
    for (i, w) in by.iter().enumerate() {
        if w.copy == copy || !touches(&w.ranges, from, to) {
            continue;
        }
        let at = w.ranges.partition_point(|r| r.1 <= from);
        let cut = w.ranges[at..].iter().take_while(|r| r.0 < to).map(|r| (r.0.max(from), r.1.min(to)));
        others.extend(cut);
        writers.push(i);
    }
    if others.is_empty() {
        return (0, writers);
    }
    let mut joined = Vec::new();
    join_ranges(&mut joined, others);
    let own: &[(usize, usize)] = by.iter().find(|w| w.copy == copy).map_or(&[][..], |w| w.ranges.as_slice());
    let mut bytes = 0;
    for (a, e) in joined {
        // Less what `copy`'s own declared ranges hold.
        let mut at = a;
        let first = own.partition_point(|r| r.1 <= a);
        for r in own[first..].iter().take_while(|r| r.0 < e) {
            if r.0 > at {
                bytes += r.0 - at;
            }
            at = at.max(r.1);
        }
        if at < e {
            bytes += e - at;
        }
    }
    if bytes == 0 {
        writers.clear();
    }
    (bytes, writers)
}

/// A refresh as [`refreshes_under_others`] looks at it: the copy's number,
/// its span (start, bytes), from, to.
type Refreshed = (u64, (u64, u64), usize, usize);

/// What [`refreshes_under_others`] found in a submission.
#[derive(Debug, Default, PartialEq, Eq)]
struct UnderOthers {
    /// Refreshes with bytes under other copies' writes in the air, and
    /// those bytes.
    refreshes: u64,
    bytes: u64,
    /// The bytes those refreshes span (most are views to the end of their
    /// buffer, `root_view`, so far wider than what is written under them).
    width: u64,
    /// Of them, those under texels copied back only (no host copy).
    textures: u64,
    /// The first of them: from, to.
    first: Option<(usize, usize)>,
    /// Per (refreshed copy, writing copy): their spans, refreshes, bytes.
    pairs: Vec<((u64, (u64, u64)), (u64, (u64, u64)), u64, u64)>,
}

/// Of `refreshes`, those over title bytes that flights in the air write
/// through another host copy ([`under_others`]); `written` is all the line
/// writes (in order, joined), for a quick no. With `first`, it stops at the
/// first one (for a wait: whether there is any).
fn refreshes_under_others(
    by: &[CopyWrites],
    written: &[(usize, usize)],
    refreshes: impl IntoIterator<Item = Refreshed>,
    first: bool,
) -> UnderOthers {
    let mut found = UnderOthers::default();
    if by.is_empty() {
        return found;
    }
    for (copy, span, from, to) in refreshes {
        if !touches(written, from, to) {
            continue;
        }
        let (bytes, writers) = under_others(by, copy, from, to);
        if bytes == 0 {
            continue;
        }
        found.refreshes += 1;
        found.bytes += bytes as u64;
        found.width += (to - from) as u64;
        found.first.get_or_insert((from, to));
        found.textures += u64::from(writers.iter().all(|&i| by[i].copy == 0));
        if first {
            return found;
        }
        for i in writers {
            let (writer, wspan) = (by[i].copy, by[i].span);
            match found.pairs.iter_mut().find(|p| p.0.0 == copy && p.1.0 == writer) {
                Some(p) => {
                    p.2 += 1;
                    p.3 += bytes as u64;
                }
                None => found.pairs.push(((copy, span), (writer, wspan), 1, bytes as u64)),
            }
        }
    }
    found
}

/// Whether none of `refreshes` is under other copies' writes in `by` (all
/// the line writes: `written`): the end of [`Host::wait_for_other_writers`].
fn writers_landed(by: &[CopyWrites], written: &[(usize, usize)], refreshes: &[Refreshed]) -> bool {
    refreshes_under_others(by, written, refreshes.iter().copied(), true).refreshes == 0
}

/// Whether a refresh of a host copy under another copy's writes in the air
/// gets the writer's bytes on the card instead of waiting for it
/// (`VICTORY_REFRESH_FROM_WRITERS=1`; off by default; read once). Unset,
/// everything is as before. Set, it goes ahead of
/// [`refresh_waits_writers`], whose wait stays for what cannot be done so
/// ([`NotOnCard`]).
///
/// What is done ([`card_refs`]): the refresh copies title memory as before
/// (the bytes from before the writers' flights ran), and a list of ours, in
/// a call of its own behind the copies in the card's memory being brought
/// up to date and ahead of the submission's lists, copies the writer's
/// declared bytes inside the refresh from the writer's host copy into the
/// refreshed one. Every flight that writes them is in an earlier call on
/// the queue, so they are done; with one writing copy per byte its buffer
/// holds what its landing will put into title memory: a write is declared
/// only after a refresh of the same range (`Shadow::gpu_writes`), the
/// landing puts back only what the shaders changed, and a writer the title
/// wrote since is refused ([`NotOnCard::TitleWrote`]).
pub(crate) fn refresh_from_writers_mode() -> u8 {
    crate::perf::refresh_from_writers_mode()
}

pub(crate) fn refresh_from_writers() -> bool {
    refresh_from_writers_mode() != 0
}

/// `VICTORY_REFRESH_FROM_WRITERS`'s value: `0` off, `1` PR #7, `2` fixed.
#[cfg(test)]
fn parse_refresh_from_writers(value: Option<&str>) -> u8 {
    match value.map(str::trim) {
        Some("1") => 1,
        Some("2") => 2,
        _ => 0,
    }
}

/// A copy on the card for [`refresh_from_writers`]: title bytes `[at, at +
/// len)`, from the buffer of the host copy numbered `writer` into the
/// refreshed copy's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CardRef {
    writer: u64,
    at: usize,
    len: usize,
}

/// Why a submission's refreshes under other copies' writes are not served on
/// the card ([`refresh_from_writers`]): it waits for the writers instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NotOnCard {
    /// Texels copied back: no host copy holds them before the landing.
    Texels,
    /// Two host copies declare the same bytes: the later one's buffer holds
    /// the earlier one's bytes only if its own refresh got them, which the
    /// line cannot tell.
    TwoCopies,
    /// The refreshed copy's own flights declare some of them too: which
    /// flight's bytes are last is not known here.
    OwnWrites,
    /// They lie outside the writing copy or the refreshed one.
    Outside,
    /// Shaders are declared to write the refreshed copy: what it is compared
    /// with after them would take the writer's bytes for its shaders'.
    RefreshedWritten,
    /// The writing copy is not found (let go meanwhile).
    NoWriter,
    /// The writing copy is in place, or its buffer is one the copies write.
    SameBuffer,
    /// The title wrote the writer's bytes since its copy took them (or
    /// there is no one asking of the write watch to tell).
    TitleWrote,
    /// No list of ours to do it.
    NoList,
    /// Views picked from the heap are declared or looked at
    /// (`VICTORY_PICKED_WRITES`): which copies, only known after the
    /// refreshes; their compare would take the copied bytes for shaders'.
    Picked,
    /// Flights were landed or settled after the plan was made, twice: what
    /// it was made against is not what is in the air.
    LineMoved,
}

impl NotOnCard {
    const ALL: [NotOnCard; 11] = [
        NotOnCard::Texels,
        NotOnCard::TwoCopies,
        NotOnCard::OwnWrites,
        NotOnCard::Outside,
        NotOnCard::RefreshedWritten,
        NotOnCard::NoWriter,
        NotOnCard::SameBuffer,
        NotOnCard::TitleWrote,
        NotOnCard::NoList,
        NotOnCard::Picked,
        NotOnCard::LineMoved,
    ];

    fn says(self) -> &'static str {
        match self {
            NotOnCard::Texels => "texels copied back",
            NotOnCard::TwoCopies => "two copies write the same bytes",
            NotOnCard::OwnWrites => "the refreshed copy's own flights write them",
            NotOnCard::Outside => "outside the writing copy",
            NotOnCard::RefreshedWritten => "shaders write the refreshed copy",
            NotOnCard::NoWriter => "no writing copy",
            NotOnCard::SameBuffer => "in place or the same buffer",
            NotOnCard::TitleWrote => "the title wrote the writer's bytes",
            NotOnCard::NoList => "no list",
            NotOnCard::Picked => "views picked from the heap",
            NotOnCard::LineMoved => "flights landed after the plan, again",
        }
    }
}

/// Of a refresh of the host copy `copy` (its title span `span`) over
/// `[from, to)`: the copies on the card that give it the bytes flights in
/// the air write through other host copies (`by`, [`Line::by_copy`]), by
/// address, each cut to the refresh, to the refreshed copy and to the
/// writer's declared ranges; or why that cannot be done. Nothing if no
/// other copy's flight writes any of it.
fn card_refs(by: &[CopyWrites], copy: u64, span: (u64, u64), from: usize, to: usize) -> Result<Vec<CardRef>, NotOnCard> {
    let (from, to) = (from.max(span.0 as usize), to.min((span.0 + span.1) as usize));
    if from >= to {
        return Ok(Vec::new());
    }
    // (from, to, writer, writer's span)
    let mut pieces: Vec<(usize, usize, u64, (u64, u64))> = Vec::new();
    for w in by.iter().filter(|w| w.copy != copy) {
        let at = w.ranges.partition_point(|r| r.1 <= from);
        for r in w.ranges[at..].iter().take_while(|r| r.0 < to) {
            let (a, e) = (r.0.max(from), r.1.min(to));
            if a >= e {
                continue;
            }
            if w.copy == 0 {
                return Err(NotOnCard::Texels);
            }
            pieces.push((a, e, w.copy, w.span));
        }
    }
    pieces.sort_unstable();
    let own: &[(usize, usize)] = by.iter().find(|w| w.copy == copy).map_or(&[][..], |w| w.ranges.as_slice());
    let mut out = Vec::with_capacity(pieces.len());
    // A copy's ranges are joined: a piece that begins before the end of one
    // ahead of it is another copy's.
    let mut end = 0;
    for (a, e, writer, (start, len)) in pieces {
        if a < end {
            return Err(NotOnCard::TwoCopies);
        }
        end = e;
        if touches(own, a, e) {
            return Err(NotOnCard::OwnWrites);
        }
        if (a as u64) < start || e as u64 > start + len {
            return Err(NotOnCard::Outside);
        }
        out.push(CardRef { writer, at: a, len: e - a });
    }
    Ok(out)
}

/// What a submission behind flights does about refreshes under other
/// copies' writes: nothing, the wait ([`refresh_waits_writers`]; with the
/// reason the card could not, if it was asked), or the copies `P` on the
/// card ([`refresh_from_writers`]). `found`: there are such refreshes;
/// `plan` is called only with `from_writers`.
#[derive(Debug, PartialEq, Eq)]
enum UnderOthersDo<P> {
    Nothing,
    Wait(Option<NotOnCard>),
    Card(P),
}

fn under_others_do<P>(
    found: bool,
    waits: bool,
    from_writers: bool,
    plan: impl FnOnce() -> Result<P, NotOnCard>,
) -> UnderOthersDo<P> {
    if !found {
        return UnderOthersDo::Nothing;
    }
    if from_writers {
        return match plan() {
            Ok(p) => UnderOthersDo::Card(p),
            Err(why) => UnderOthersDo::Wait(Some(why)),
        };
    }
    if waits { UnderOthersDo::Wait(None) } else { UnderOthersDo::Nothing }
}

/// A copy on the card planned for a submission ([`refresh_from_writers`]):
/// the refreshed copy, the writing one, the title address, the bytes.
type FromWriter = (std::sync::Arc<crate::shadow::Shadow>, std::sync::Arc<crate::shadow::Shadow>, usize, usize);

/// What [`Host::plan_from_writers`] gives a submission: the copies, the list
/// of ours that does them, the refreshes they serve, and [`line_moves`] when
/// the line was looked at.
type FromWriters = (Vec<FromWriter>, Prelude, u64, u64);

/// Times the line was moved: flights taken out of it by the relay (not with
/// `VICTORY_REPLAN_TAKE`, which leaves the take out: [`LINE_TAKEN`] still
/// counts it), its writes rebuilt after a landing (`Line::by_copy`), and a
/// settle without the relay: changed under the line's lock at those three
/// places. What it is for: a plan of
/// [`refresh_from_writers`] made before such a move is made again from the
/// line as it is ([`plan_holds`]). What it is not: a guarantee about a
/// writer's copy. Between the take and the rebuild the relay merges into
/// title memory and empties `pending` without the line's lock, so a plan
/// made in that window sees no move; that the plan is still right rests on
/// the title-wrote test (`Shadow::title_wrote_in`), which asks the journal
/// and the bytes, never `pending`. (Not bumped at `copy_back_done` too: it
/// runs per copy on the landing threads, after the merge it would have to
/// stand for, so it would add nothing the test does not already cover.)
static LINE_MOVES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Takes of flights out of the line, counted whether `VICTORY_REPLAN_TAKE`
/// leaves them out of [`LINE_MOVES`] or not (for the count of
/// [`SENT_UNDER_N`] slot 10, which asks whether flights were taken to be
/// landed since a decision).
static LINE_TAKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn line_moves() -> u64 {
    LINE_MOVES.load(Ordering::Acquire)
}

fn line_taken() -> u64 {
    LINE_TAKEN.load(Ordering::Acquire)
}

fn line_moved(kind: crate::replan::Bump) {
    if kind == crate::replan::Bump::Take {
        LINE_TAKEN.fetch_add(1, Ordering::AcqRel);
    }
    // (`VICTORY_REPLAN_TAKE`: read only at a take.)
    let left_out = kind == crate::replan::Bump::Take && crate::replan::take_left_out();
    if !line_moved_in(&LINE_MOVES, kind, left_out) {
        crate::replan::GLOBAL.add(crate::replan::TAKES_LEFT_OUT, 1);
    } else if crate::replan::counting() {
        crate::replan::GLOBAL.bumped(kind);
    }
}

/// [`line_moved`] on `counter`: the move of `kind` counts, except a take
/// with `left_out` (E1: between the take and the rebuild the line's
/// `by_copy` and `written`, which a plan reads, are unchanged, so a plan
/// made before the take is the one made after it; the rebuild that follows
/// every landing, and a settle without the relay, still count). Whether it
/// counted.
fn line_moved_in(counter: &std::sync::atomic::AtomicU64, kind: crate::replan::Bump, left_out: bool) -> bool {
    if kind == crate::replan::Bump::Take && left_out {
        return false;
    }
    counter.fetch_add(1, Ordering::AcqRel);
    true
}

/// With [`refresh_from_writers`]: the host fence's completed value as the
/// submission being prepared saw it before its refreshes (one look a
/// submission; older is only more careful).
static FENCE_SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// With [`refresh_from_writers`] (or the count, [`under_others_counted`]):
/// the lowest number of the flights taken out
/// of the line to be landed (or settled) and not yet let go of; `u64::MAX`
/// when none is. Changed under the line's lock.
static LANDING_FLOOR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);

/// Flights `items` taken out of the line: the floor of those being landed.
fn landing_from(items: &[Late]) {
    if let Some(oldest) = items.iter().filter_map(|l| if let Late::Run(f) = l { Some(f.number) } else { None }).min() {
        LANDING_FLOOR.fetch_min(oldest, Ordering::AcqRel);
    }
}

/// The flights taken out are let go of: nothing is being landed.
fn landing_done() {
    LANDING_FLOOR.store(u64::MAX, Ordering::Release);
}

/// Why a refresh of a copy in the PC's memory leaves alone bytes the card
/// copied in for submission `number`, done at fence value `done`
/// (`Shadow::card_ahead`), if it does: 0 the copy may not have run or that
/// submission's draws may still read them (`completed` below `done`), 1 a
/// flight from before `number` that writes them through another copy is in
/// the air or being landed (`older`, asked only if needed).
fn held_by(done: u64, completed: u64, older: impl FnOnce() -> bool) -> Option<u8> {
    if completed < done {
        Some(0)
    } else if older() {
        Some(1)
    } else {
        None
    }
}

/// Whether one of `flights` (number, copy, its declared ranges in order and
/// joined) from before `number` writes `[from, to)` through a copy other
/// than `me`, or a flight from before it is being landed (`floor`,
/// [`LANDING_FLOOR`]). Flights of `number` and later, and declarations of
/// the submission being prepared (not in the line yet), do not count.
fn older_writes(flights: &[(u64, u64, Vec<(usize, usize)>)], floor: u64, number: u64, from: usize, to: usize, me: u64) -> bool {
    floor < number || flights.iter().any(|(n, copy, ranges)| *n < number && *copy != me && touches(ranges, from, to))
}

/// Tests that set the fence as seen take this first (they run on several
/// threads).
#[cfg(test)]
pub(crate) fn fence_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
pub(crate) fn landing_floor_for_tests(value: u64) {
    LANDING_FLOOR.store(value, Ordering::Release);
}

/// Tests: the fence as a submission saw it, first and before its refreshes.
#[cfg(test)]
pub(crate) fn fence_seen_for_tests(value: u64) {
    FENCE_FIRST.store(value, Ordering::Release);
    FENCE_SEEN.store(value, Ordering::Release);
}

/// The fence's completed value at the submission's first look (with the
/// switch on), before any wait of its own: for the count of marks the look
/// just before the refreshes ([`FENCE_SEEN`]) released.
static FENCE_FIRST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Since the frame line: looks at the fence before a submission's refreshes,
/// of them those that found it moved since the first look, and marks it
/// released that the first look would have held.
static FENCE_LOOKS: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// What flights in the line write, per flight and copy (number, copy,
/// declared ranges joined), as the submission `.0` first looked: one look
/// a submission, not one a mark (flights only leave the line meanwhile:
/// older answers hold longer, never shorter; the floor is read live).
#[allow(clippy::type_complexity)]
static HELD_LINE: Mutex<(u64, Vec<(u64, u64, Vec<(usize, usize)>)>)> = Mutex::new((u64::MAX, Vec::new()));

/// Ranges planned for card-to-card copy in the current submission (`mode 2`)
/// before [`Host::send_from_writers`] submits and records `AHEAD`: held on
/// `self.card.is_none()` windows during CPU `Shadow::update` so CPU `memcpy`
/// does not overwrite slots before card copy + fence tracking take over.
static PLANNED_AHEAD: Mutex<Vec<(u64, usize, usize)>> = Mutex::new(Vec::new());
static PLANNED_AHEAD_ANY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Overlapping `[from, to)` slices of `copy` planned in [`PLANNED_AHEAD`].
pub(crate) fn planned_from_writers_in(copy: u64, from: usize, to: usize) -> Vec<(usize, usize)> {
    if !PLANNED_AHEAD_ANY.load(Ordering::Relaxed) {
        return Vec::new();
    }
    PLANNED_AHEAD
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|&&(id, a, e)| id == copy && a < to && from < e)
        .map(|&(_, a, e)| (a.max(from), e.min(to)))
        .collect()
}

struct PlannedAheadGuard(bool);

impl PlannedAheadGuard {
    fn new(enabled: bool, planned: &[FromWriter]) -> Self {
        if !enabled || planned.is_empty() {
            return Self(false);
        }
        let mut guard = PLANNED_AHEAD.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
        guard.extend(planned.iter().map(|(to, _, at, len)| (to.id(), *at, *at + *len)));
        PLANNED_AHEAD_ANY.store(true, Ordering::Release);
        Self(true)
    }

    fn clear(&mut self) {
        if self.0 {
            PLANNED_AHEAD.lock().unwrap_or_else(|e| e.into_inner()).clear();
            PLANNED_AHEAD_ANY.store(false, Ordering::Release);
            self.0 = false;
        }
    }
}

impl Drop for PlannedAheadGuard {
    fn drop(&mut self) {
        self.clear();
    }
}

/// [`held_by`] for `Shadow::held_in` in submission `now`: the fence as the
/// submission saw it just before its refreshes ([`FENCE_SEEN`]) and the line
/// as it first looked ([`HELD_LINE`]).
pub(crate) fn from_writers_held(done: u64, number: u64, from: usize, to: usize, me: u64, now: u64) -> Option<u8> {
    let seen = FENCE_SEEN.load(Ordering::Acquire);
    held_by(done, seen, || {
        let mut cache = HELD_LINE.lock().unwrap_or_else(|e| e.into_inner());
        let floor = line_then_floor(
            &mut cache,
            now,
            || {
                let line = line();
                let mut flights = Vec::new();
                for f in line.line.iter().filter_map(|l| if let Late::Run(f) = l { Some(f) } else { None }) {
                    for (shadow, ranges) in &f.back {
                        let mut joined = Vec::new();
                        join_ranges(&mut joined, ranges.iter().copied());
                        flights.push((f.number, shadow.id(), joined));
                    }
                }
                // Under the line's guard: a flight taken out of the line
                // before this look is in the floor.
                (flights, LANDING_FLOOR.load(Ordering::Acquire))
            },
            || LANDING_FLOOR.load(Ordering::Acquire),
        );
        older_writes(&cache.1, floor, number, from, to, me)
    })
}

/// `stretch_route` A': what flights in the line (with their numbers) and
/// those being landed ([`crate::stretchroute::BEING_LANDED`]) declare they
/// write through a host copy other than `me` (0: texels copied back) in
/// `[from, to)`. Copies whose span lies outside are passed over unread.
pub(crate) fn stretch_writers(me: u64, from: usize, to: usize) -> Vec<crate::stretchroute::Writer> {
    use crate::stretchroute::{BEING_LANDED, Writer};
    let cut = |ranges: &mut dyn Iterator<Item = (usize, usize)>| -> Vec<(usize, usize)> {
        ranges.filter(|r| r.0 < to && from < r.1).map(|r| (r.0.max(from), r.1.min(to))).collect()
    };
    let line = line();
    let mut out = Vec::new();
    for f in line.line.iter().filter_map(|l| if let Late::Run(f) = l { Some(f) } else { None }) {
        for (shadow, ranges) in &f.back {
            let (start, len) = shadow.span();
            if shadow.id() == me || start as usize >= to || ((start + len) as usize) <= from {
                continue;
            }
            let ranges = cut(&mut ranges.iter().copied());
            if !ranges.is_empty() {
                out.push(Writer::new(shadow.id(), f.number, ranges));
            }
        }
        if me != 0 {
            let ranges = cut(&mut f.texture_back_ranges.iter().copied());
            if !ranges.is_empty() {
                out.push(Writer::new(0, f.number, ranges));
            }
        }
    }
    for w in &line.landing {
        if w.copy_id() == me {
            continue;
        }
        let ranges = cut(&mut std::iter::once(w.span()));
        if !ranges.is_empty() {
            out.push(Writer::new(w.copy_id(), BEING_LANDED, ranges));
        }
    }
    out
}

/// The line, then the floor ([`LANDING_FLOOR`]), never the other way: a
/// flight taken out of the line between a floor read first and the line's
/// look would be in neither. On a miss of `cache` (another submission than
/// `now`) `build` looks at the line and reads the floor under the same
/// guard; on a hit the floor is read after (a flight that left the line
/// since the look is still in the cache, or in the floor until its merge
/// is done).
#[allow(clippy::type_complexity)]
fn line_then_floor(
    cache: &mut (u64, Vec<(u64, u64, Vec<(usize, usize)>)>),
    now: u64,
    build: impl FnOnce() -> (Vec<(u64, u64, Vec<(usize, usize)>)>, u64),
    floor: impl FnOnce() -> u64,
) -> u64 {
    if cache.0 != now {
        let (flights, floor) = build();
        *cache = (now, flights);
        return floor;
    }
    floor()
}

/// A window's mark (copy done at fence value `done`) taken whole by a
/// refresh: counted if only the look before the refreshes let it go
/// ([`FENCE_FIRST`] would have held it).
pub(crate) fn fence_let_go(done: u64) {
    if refresh_from_writers() && done > FENCE_FIRST.load(Ordering::Acquire) {
        FENCE_LOOKS[2].fetch_add(1, Ordering::Relaxed);
    }
}

/// Just before a submission's refreshes (with the switch on): the fence
/// looked at again, after whatever the submission waited for.
fn fence_before_refreshes(completed: u64) {
    FENCE_SEEN.store(completed, Ordering::Release);
    FENCE_LOOKS[0].fetch_add(1, Ordering::Relaxed);
    if completed != FENCE_FIRST.load(Ordering::Acquire) {
        FENCE_LOOKS[1].fetch_add(1, Ordering::Relaxed);
    }
}

/// Whether a plan of [`refresh_from_writers`] made at `made` ([`line_moves`])
/// may be sent. `stale` asks whether the title wrote a writer's bytes since
/// its copy took them (`Shadow::title_wrote_in`); it is asked first, then
/// `now`: if flights were taken out of the line or its writes rebuilt since
/// the plan, the plan is made again from the line as it is (a writer may
/// have landed: then nothing is under it any more). The move only asks for
/// a new plan; the stale test is what keeps a writer's older bytes off newer
/// title bytes, with or without a move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlanHolds {
    Holds,
    /// The title wrote a writer's bytes: wait.
    Stale,
    /// The line moved: decide again.
    Moved,
}

fn plan_holds(made: u64, now: impl FnOnce() -> u64, stale: impl FnOnce() -> bool) -> PlanHolds {
    let stale = stale();
    if now() != made {
        return PlanHolds::Moved;
    }
    if stale { PlanHolds::Stale } else { PlanHolds::Holds }
}

/// What [`Host::from_writers_checked`] does with a plan by what
/// [`plan_holds`] said, `again` if it was made again already: sends it, waits
/// for the writers (why), or makes it again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AfterCheck {
    Send,
    Wait(NotOnCard),
    Again,
}

fn after_check(holds: PlanHolds, again: bool) -> AfterCheck {
    match holds {
        PlanHolds::Holds => AfterCheck::Send,
        PlanHolds::Stale => AfterCheck::Wait(NotOnCard::TitleWrote),
        PlanHolds::Moved if again => AfterCheck::Wait(NotOnCard::LineMoved),
        PlanHolds::Moved => AfterCheck::Again,
    }
}

/// How [`Host::from_writers_checked`] ended: the plan to send, nothing
/// (made again, nothing under others any more), or the wait and why.
#[derive(Debug, PartialEq, Eq)]
enum Checked<P> {
    Send(P),
    Nothing,
    Wait(NotOnCard),
}

/// [`Host::from_writers_checked`] without the host: `holds` says what
/// [`plan_holds`] says of a plan, `again` makes one from the line as it is,
/// `unused` takes one that is not sent; `replanned` counts each new plan;
/// `reask` asks the write watch again (`VICTORY_REPLAN_ASK`, [`reask_after_again`]).
/// The order: `moves` is read first (m0), then the
/// old plan is given back and the asking made, then the new plan is made.
/// A landing rebuilt after m0 moves the line, and is then either in the new
/// plan's `moves_of` (made after it: not in the asking, and its bytes are
/// not in the new plan any more) or after it (the check says Moved and
/// waits). So if the new plan's `moves_of` is not m0 the write watch is
/// asked once more, before the check and the refreshes. `stale_after`
/// (the stale-under-flights test, redone after any asking made again) is
/// asked of a plan to be sent that followed an asking made again: true
/// waits (the title wrote what flights write).
#[allow(clippy::too_many_arguments)]
fn checked_flow<P>(
    plan: P,
    mut holds: impl FnMut(&P) -> PlanHolds,
    mut again: impl FnMut() -> Result<Option<P>, NotOnCard>,
    mut unused: impl FnMut(P),
    mut replanned: impl FnMut(),
    mut reask: impl FnMut(),
    mut moves: impl FnMut() -> u64,
    moves_of: impl Fn(&P) -> u64,
    mut stale_after: impl FnMut() -> bool,
) -> Checked<P> {
    let mut plan = plan;
    for made_again in [false, true] {
        match after_check(holds(&plan), made_again) {
            AfterCheck::Send => {
                if made_again && stale_after() {
                    unused(plan);
                    return Checked::Wait(NotOnCard::TitleWrote);
                }
                return Checked::Send(plan);
            }
            AfterCheck::Wait(why) => {
                unused(plan);
                return Checked::Wait(why);
            }
            AfterCheck::Again => {
                unused(plan);
                replanned();
                let m0 = moves();
                reask();
                match again() {
                    Ok(Some(next)) => {
                        if moves_of(&next) != m0 {
                            reask();
                        }
                        plan = next;
                    }
                    Ok(None) => return Checked::Nothing,
                    Err(why) => return Checked::Wait(why),
                }
            }
        }
    }
    unreachable!("the second round sends or waits")
}

/// The `reask` of [`checked_flow`]: with `on` (`VICTORY_REPLAN_ASK`) the
/// submission's asking of the write watch over `ranges` is made again
/// (`watch::ask_once`: the standing one ends, a new one stands until the
/// submission's last flush); off, nothing, as before.
fn reask_after_again(on: bool, ranges: &[(usize, usize)]) -> impl FnMut() + '_ {
    move || {
        if on {
            crate::watch::ask_once(ranges);
            crate::replan::GLOBAL.add(crate::replan::ASKS_AGAIN, 1);
        }
    }
}

/// Why a refreshed copy cannot be given the writers' bytes on the card, if
/// it cannot: views picked from the heap on (`picked`), or shaders declared
/// to write it. A copy in the PC's memory (the game's windows outside
/// buffers) is served: its next refreshes leave the copied bytes alone while
/// the writer's flights declare them (`Shadow::card_ahead`).
fn refreshed_refused(picked: bool, written: bool) -> Option<NotOnCard> {
    if picked {
        Some(NotOnCard::Picked)
    } else if written {
        Some(NotOnCard::RefreshedWritten)
    } else {
        None
    }
}

/// Of pooled lists (`done`: the fence value after which each is free), the
/// copies held by those the card is done with (`completed`) let go.
fn release_done<P, T>(entries: &mut [(u64, P, Vec<T>)], completed: u64) {
    for entry in entries.iter_mut().filter(|e| e.0 <= completed) {
        entry.2.clear();
    }
}

/// A plan that is not sent: its list goes back to the pool, free at once.
fn from_writers_unused((_, list, _, _): FromWriters) {
    FROM_WRITERS_LISTS.lock().unwrap_or_else(|e| e.into_inner()).push((0, list, Vec::new()));
}

/// Since the last frame line ([`log_from_writers`]): refreshes served on
/// the card, bytes copied, copies recorded, submissions served; then
/// submissions that waited instead, by [`NotOnCard::ALL`]; then plans made
/// again because flights left the line after them, and of those the ones
/// that found nothing under others any more.
static FROM_WRITERS: [std::sync::atomic::AtomicU64; 6 + NotOnCard::ALL.len()] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 6 + NotOnCard::ALL.len()];

/// Since the last frame line: writer pieces the title-wrote test found
/// untouched by the journal, written in their page but not in their bytes,
/// written in their bytes, not to be told; and the bytes compared.
static TITLE_WROTE: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

fn from_writers_refused(why: NotOnCard) {
    let i = NotOnCard::ALL.iter().position(|&w| w == why).unwrap_or(0);
    FROM_WRITERS[4 + i].fetch_add(1, Ordering::Relaxed);
}

/// The lists of [`refresh_from_writers`] on the card, each with the value
/// of the host fence after which it is done and the copies it names.
#[allow(clippy::type_complexity)]
static FROM_WRITERS_LISTS: Mutex<Vec<(u64, Prelude, Vec<std::sync::Arc<crate::shadow::Shadow>>)>> = Mutex::new(Vec::new());

/// For the frame line, beside [`log_under_others`], with the switch on.
fn log_from_writers(frames: f64) {
    let n: Vec<u64> = FROM_WRITERS.iter().map(|s| s.swap(0, Ordering::Relaxed)).collect();
    let w: Vec<u64> = TITLE_WROTE.iter().map(|s| s.swap(0, Ordering::Relaxed)).collect();
    if !refresh_from_writers() {
        return;
    }
    let m = crate::shadow::ahead_stats();
    let looks: Vec<u64> = FENCE_LOOKS.iter().map(|s| s.swap(0, Ordering::Relaxed)).collect();
    // The copies of lists the card is done with go, used again or not.
    if let Some(host) = host() {
        // SAFETY: our fence.
        let completed = unsafe { host.fence.GetCompletedValue() };
        release_done(&mut FROM_WRITERS_LISTS.lock().unwrap_or_else(|e| e.into_inner()), completed);
    }
    let f = |i: usize| n[i] as f64 / frames;
    let refused: Vec<String> =
        NotOnCard::ALL.iter().enumerate().map(|(i, why)| format!("{:.2} {}", f(4 + i), why.says())).collect();
    tracing::info!(
        "refreshes under other copies' writes served on the card (VICTORY_REFRESH_FROM_WRITERS on), per frame: {:.1} refreshes \
         in {:.2} submissions, {:.1} KB copied in {:.1} card copies, {:.2} plans made again (flights landed after them), \
         {:.2} of them found nothing under others any more; the title-wrote test, per writer: {:.1} untouched, {:.2} the title \
         wrote the writer's page but not its bytes, {:.2} its bytes, {:.2} could not tell ({:.1} KB compared); marks in windows \
         left alone by refreshes: {:.1} until the copy and its draws are done, {:.1} for older flights that write them, {:.1} KB; \
         {:.1} marks taken whole; the oldest held {} submissions; {} marks, {:.1} KB marked now; the fence looked at again \
         before the refreshes {:.1} times, {:.2} of them moved since the first look, {:.2} marks let go by that look; \
         waited instead: {}",
        f(0),
        f(3),
        f(1) / 1024.0,
        f(2),
        f(4 + NotOnCard::ALL.len()),
        f(5 + NotOnCard::ALL.len()),
        w[0] as f64 / frames,
        w[1] as f64 / frames,
        w[2] as f64 / frames,
        w[3] as f64 / frames,
        w[4] as f64 / 1024.0 / frames,
        m[0] as f64 / frames,
        m[1] as f64 / frames,
        m[2] as f64 / 1024.0 / frames,
        m[3] as f64 / frames,
        m[4],
        m[5],
        m[6] as f64 / 1024.0,
        looks[0] as f64 / frames,
        looks[1] as f64 / frames,
        looks[2] as f64 / frames,
        refused.join(", "),
    );
}

/// What one flight writes per host copy ([`CopyWrites`]), as
/// [`add_copy_writes`] adds it to the line's.
fn flight_writes(back: &[Declared], texture: &[(usize, usize)]) -> Vec<CopyWrites> {
    let mut by = Vec::new();
    add_copy_writes(&mut by, back, texture);
    by
}

/// `by` with what one more flight writes (`flight`, [`flight_writes`]),
/// joined per copy as the line keeps it ([`Line::by_copy`]).
fn add_flight_writes(by: &mut Vec<CopyWrites>, flight: &[CopyWrites]) {
    for w in flight {
        match by.iter_mut().find(|b| b.copy == w.copy) {
            Some(b) => join_ranges(&mut b.ranges, w.ranges.iter().copied()),
            None => by.push(w.clone()),
        }
    }
}

/// Diagnostics, same output: of `flights` (what each flight in the line
/// writes, in the order sent, [`flight_writes`]), how many from the front
/// have to land before [`writers_landed`] says so of `refreshes`: the
/// place of the last flight a [`Host::wait_for_other_writers`] waits for.
/// The relay lands flights in that order and rebuilds [`Line::by_copy`]
/// from those left after each landing, so the wait ends as soon as these
/// have landed (or later, when one landing takes several). 0: none of
/// them (only what is being landed, if anything). A settle lands all.
fn flights_to_land(flights: &[Vec<CopyWrites>], refreshes: &[Refreshed]) -> usize {
    // Only refreshes that touch what some flight writes can wait (a frame
    // has thousands of refreshes, a line hundreds of flights).
    let mut all = Vec::new();
    join_ranges(&mut all, flights.iter().flatten().flat_map(|w| w.ranges.iter().copied()));
    let refreshes: Vec<Refreshed> = refreshes.iter().copied().filter(|r| touches(&all, r.2, r.3)).collect();
    if refreshes.is_empty() {
        return 0;
    }
    // From the back: what the flights from `j` on write, for every `j`.
    let (mut by, mut written) = (Vec::new(), Vec::new());
    let mut needed = flights.len();
    for j in (0..flights.len()).rev() {
        add_flight_writes(&mut by, &flights[j]);
        join_ranges(&mut written, flights[j].iter().flat_map(|w| w.ranges.iter().copied()));
        if writers_landed(&by, &written, &refreshes) {
            needed = j;
        }
    }
    needed
}

/// The refreshes of `runs` as [`refreshes_under_others`] takes them; copies
/// in place left out (nothing is copied for them: the card reads title
/// memory when it runs). One list's lock at a time.
fn refreshes_of(runs: &[&HostList]) -> Vec<Refreshed> {
    let mut out = Vec::new();
    for list in runs {
        for step in &list.deferred().copies {
            if let Step::Refresh(shadow, at, len) = step
                && !shadow.in_place()
            {
                out.push((shadow.id(), shadow.span(), *at, *at + *len));
            }
        }
    }
    out
}

/// Refreshes planned for `runs`/`parts`: in mode `2` with [`refresh_front`],
/// includes the coalesced [`front_spans`] bounding boxes (so gaps between two
/// refreshes on one copy are checked against writers) plus any trailing raw
/// [`Step::Refresh`] outside them; otherwise raw non-in-place refreshes.
fn effective_refreshes_with(
    runs: &[&HostList],
    parts: &[usize],
    mode: u8,
    front: bool,
) -> Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)> {
    let mut out = if mode == 2 && front {
        let mut spans = collect_front_spans(runs, parts, |_| {});
        spans.retain(|(shadow, _, _)| !shadow.in_place());
        spans
    } else {
        Vec::new()
    };
    for list in runs {
        for step in &list.deferred().copies {
            if let Step::Refresh(shadow, at, len) = step
                && !shadow.in_place()
            {
                let end = *at + *len;
                let id = shadow.id();
                if mode == 2 && front && out.iter().any(|(s, a, e)| s.id() == id && *a <= *at && end <= *e) {
                    continue;
                }
                out.push((shadow.clone(), *at, end));
            }
        }
    }
    out
}

fn refreshes_for_submit(runs: &[&HostList], parts: &[usize]) -> Vec<Refreshed> {
    let mode = refresh_from_writers_mode();
    if mode == 2 && refresh_front() {
        effective_refreshes_with(runs, parts, mode, true)
            .into_iter()
            .map(|(shadow, from, to)| (shadow.id(), shadow.span(), from, to))
            .collect()
    } else {
        refreshes_of(runs)
    }
}

/// Whether a submission that refreshes a host copy over title bytes that a
/// flight in the air writes through another host copy waits until the
/// flights that write them have landed (`VICTORY_REFRESH_WAITS_WRITERS=1`;
/// off by default; live in the mod menu: [`set_refresh_waits_writers`]).
///
/// Every other read of title memory that flights may write waits exactly
/// for them ([`late_blocked`]: buffer copies, fills, textures; a copy's own
/// declared ranges, [`stale_under_flights`]; values, [`late_met`]), but a
/// refresh of another host copy of the same bytes did not: the title's
/// 174 MB heap has a copy of its own, declared written whole by the
/// skinning passes, and the buffers inside it copies of theirs. Such a
/// refresh gave the card the bytes from before those flights ran, until a
/// refresh after they landed; how long, only the cap on lists in the air
/// ([`late_most`]) bounded. With the switch the refresh reads what a settle
/// first would give it (title memory with those flights landed), so it is
/// at least as fresh as under any cap, and the cap no longer bounds it.
/// Counted with the waits for title memory read; the count of such
/// refreshes, with and without the switch, has a frame line of its own
/// ([`log_under_others`]).
pub(crate) fn refresh_waits_writers() -> bool {
    match REFRESH_WAITS.load(Ordering::Relaxed) {
        0 => {
            let on = parse_refresh_waits(std::env::var("VICTORY_REFRESH_WAITS_WRITERS").ok().as_deref());
            // A value the menu set meanwhile is kept.
            let _ = REFRESH_WAITS.compare_exchange(0, 1 + u8::from(on), Ordering::Relaxed, Ordering::Relaxed);
            REFRESH_WAITS.load(Ordering::Relaxed) == 2
        }
        v => v == 2,
    }
}

/// [`refresh_waits_writers`]: 0 not read yet, 1 off, 2 on.
static REFRESH_WAITS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// `VICTORY_REFRESH_WAITS_WRITERS`'s value as [`refresh_waits_writers`]
/// takes it: on only for `1`.
pub(crate) fn parse_refresh_waits(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// Changes [`refresh_waits_writers`] while the title runs (the mod menu).
/// Safe at any moment: each submission looks once, before its write-watch
/// asking; on, it waits for flights that have been sent (never for one not
/// sent yet); off, it goes on as before.
pub(crate) fn set_refresh_waits_writers(on: bool) {
    REFRESH_WAITS.store(1 + u8::from(on), Ordering::Relaxed);
}

/// Whether every submission behind flights is looked at for refreshes
/// under other copies' writes in the air with [`refresh_waits_writers`]
/// off: the frame line's count of them ([`count_under_others`],
/// `VICTORY_UNDER_OTHERS_COUNT=1`; off by default). Same output either
/// way: the count decides nothing while the wait is off. Off, a submission
/// spends no time on it (the frame line's "the heaps' records and what is
/// swept": 0.5-0.9 ms a frame before the count came in mod4, 1.9-2.8 with
/// it, at the spawn by day): the line's ranges were copied out under its
/// lock and every refresh of the submission's lists looked up, each time.
/// With the wait on, the submissions are looked at as before, and counted.
fn under_others_counted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_under_others_count(std::env::var("VICTORY_UNDER_OTHERS_COUNT").ok().as_deref()))
}

/// `VICTORY_UNDER_OTHERS_COUNT`'s value as [`under_others_counted`] takes
/// it: on only for `1`.
fn parse_under_others_count(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// Whether a submission behind flights looks for refreshes under other
/// copies' writes ([`count_under_others`]): when they are waited for
/// (`waits`, [`refresh_waits_writers`]) or counted for the frame line
/// (`counted`, [`under_others_counted`]). Otherwise nothing it found would
/// change what is done.
fn looks_under_others(waits: bool, counted: bool) -> bool {
    waits || counted
}

/// Since the last frame line ([`log_under_others`]): submissions behind
/// flights looked at; of them with a refresh under other copies' writes;
/// such refreshes; their bytes; of them under texels copied back only;
/// waits for them ([`refresh_waits_writers`]); microseconds waited; over
/// the waits: flights in the line as each began, of them those it needed
/// landed ([`flights_to_land`]), those landed while it waited, those
/// still in the air as it ended; waits that needed none of the line (only
/// a landing in hand); the bytes the refreshes under others span.
static UNDER_OTHERS: [std::sync::atomic::AtomicU64; 13] = [const { std::sync::atomic::AtomicU64::new(0) }; 13];

/// Since the last frame line: per (refreshed copy, writing copy) and their
/// spans, refreshes and bytes.
#[allow(clippy::type_complexity)]
static UNDER_PAIRS: Mutex<Vec<((u64, (u64, u64)), (u64, (u64, u64)), u64, u64)>> = Mutex::new(Vec::new());

/// Diagnostics (`VICTORY_UNDER_OTHERS_COUNT=1`, same output): pieces of
/// refreshes under other copies' writes that a submission sent from title
/// memory as it was (neither waited for nor copied on the card).
///
/// Each piece is hashed as sent, and again in two steps: (1) once the flight
/// that wrote it through its copy and was newest at the decision is no
/// longer in the line nor being landed: a different hash is what that
/// landing (or a title write meanwhile) changed, the bytes the card was
/// given early; (2) once no flight writes it through that copy any more: a
/// different hash from (1) is what later flights of the writer changed.
/// Title writes cannot be told from landings here: the write watch sees the
/// landing's own writes into title memory as writes. Bounded; what does
/// not fit is counted.
#[derive(Clone, Copy, Debug)]
struct SentPiece {
    writer: u64,
    at: usize,
    len: usize,
    sent: u64,
    /// The newest flight writing it through `writer` at the decision.
    first: u64,
    /// The hash after that flight's landing.
    after_first: Option<u64>,
    /// `sent` was taken: just before the submission's refreshes, after its
    /// waits and settles ([`hash_sent_under`]).
    hashed: bool,
    /// [`line_moves`] at the decision.
    moves: u64,
    /// [`line_taken`] at the decision.
    taken: u64,
}

static SENT_UNDER: Mutex<Vec<SentPiece>> = Mutex::new(Vec::new());

/// Since the last frame line: pieces noted; changed in the end and their
/// bytes, the same in the end; not noted (no room); not readable; at the
/// first landing changed, the same; by later flights changed, the same;
/// noted before flights were landed or settled ahead of the send.
static SENT_UNDER_N: [std::sync::atomic::AtomicU64; 11] = [const { std::sync::atomic::AtomicU64::new(0) }; 11];

/// With `VICTORY_REPLAN_COUNT`: the ranges a plan made again dropped
/// (reader copy, title address, bytes, and whether a landing noted since the
/// asking began touches it: the address-overlap "upper bound"), until the
/// submission's last refreshes are done ([`compare_stale_pieces`]).
static CHECK_STALE: Mutex<Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize, bool)>> = Mutex::new(Vec::new());

/// After the submission's last refreshes (`batch.flush()`), before its
/// asking ends: for each range its plan made again dropped, whether the
/// reader copy's CPU side differs from title memory by bytes
/// ([`crate::shadow::Shadow::stale_against_title`]), told to the count.
/// The only count of the replan work that says a wrong byte stood.
fn compare_stale_pieces() {
    let todo = std::mem::take(&mut *CHECK_STALE.lock().unwrap_or_else(|e| e.into_inner()));
    for (reader, at, len, exposed) in todo {
        let found = reader.stale_against_title(at, len);
        crate::replan::GLOBAL.compared(reader.id(), reader.span(), at, len, exposed, found);
    }
}

/// The most pieces [`SENT_UNDER`] holds.
const SENT_UNDER_MOST: usize = 4096;

/// What flights in the line write, for [`SENT_UNDER`]: per flight, its
/// number, and per copy the declared ranges.
type LineWrites = Vec<(u64, Vec<(u64, Vec<(usize, usize)>)>)>;

fn line_writes(line: &Line) -> LineWrites {
    line.line
        .iter()
        .filter_map(|l| if let Late::Run(f) = l { Some(f) } else { None })
        .map(|f| {
            let copies = f
                .back
                .iter()
                .map(|(s, r)| {
                    let mut joined = Vec::new();
                    join_ranges(&mut joined, r.iter().copied());
                    (s.id(), joined)
                })
                .collect();
            (f.number, copies)
        })
        .collect()
}

/// The newest of `flights` writing `[at, at + len)` through `writer`.
fn newest_writer(flights: &LineWrites, writer: u64, at: usize, len: usize) -> Option<u64> {
    flights.iter().filter(|(_, c)| c.iter().any(|(id, r)| *id == writer && touches(r, at, at + len))).map(|f| f.0).max()
}

/// A hash of title memory `[at, at + len)`, if it can be read.
fn title_hash(at: usize, len: usize) -> Option<u64> {
    let mut bytes = vec![0u8; len];
    read_into(at as *const u8, &mut bytes).then(|| bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)))
}

/// [`SENT_UNDER`]: the pieces of `refreshes` under other copies' writes in
/// `by` ([`card_refs`]; those it refuses left out) as sent now.
fn note_sent_under(by: &[CopyWrites], flights: &LineWrites, refreshes: &[Refreshed]) {
    let mut table = SENT_UNDER.lock().unwrap_or_else(|e| e.into_inner());
    for &(copy, span, from, to) in refreshes {
        for r in card_refs(by, copy, span, from, to).unwrap_or_default() {
            if table.len() >= SENT_UNDER_MOST {
                SENT_UNDER_N[4].fetch_add(1, Ordering::Relaxed);
                continue;
            }
            // (Being landed only: its first landing is under way.)
            let first = newest_writer(flights, r.writer, r.at, r.len).unwrap_or(0);
            let (moves, taken) = (line_moves(), line_taken());
            table.push(SentPiece { writer: r.writer, at: r.at, len: r.len, sent: 0, first, after_first: None, hashed: false, moves, taken });
            SENT_UNDER_N[0].fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Just before a submission's refreshes: [`SENT_UNDER`]'s pieces noted for
/// it hashed as they are sent, after whatever the submission waited for or
/// settled (those whose line moved since the decision are counted: a
/// settle there lands flights before the bytes go out).
fn hash_sent_under() {
    let mut table = SENT_UNDER.lock().unwrap_or_else(|e| e.into_inner());
    let (moves, taken) = (line_moves(), line_taken());
    table.retain_mut(|p| {
        if p.hashed {
            return true;
        }
        // (A take alone counts too: with `VICTORY_REPLAN_TAKE` it is not a move.)
        if p.moves != moves || p.taken != taken {
            SENT_UNDER_N[10].fetch_add(1, Ordering::Relaxed);
        }
        match title_hash(p.at, p.len) {
            Some(sent) => {
                (p.sent, p.hashed) = (sent, true);
                true
            }
            None => {
                SENT_UNDER_N[5].fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    });
}

/// [`SENT_UNDER`]'s pieces hashed again where their step is due: `flights`
/// in the line now, `floor` the oldest being landed ([`LANDING_FLOOR`];
/// `u64::MAX` none), `by` what is written in the air per copy.
fn check_sent_under(by: &[CopyWrites], flights: &LineWrites, floor: u64) {
    let mut table = SENT_UNDER.lock().unwrap_or_else(|e| e.into_inner());
    if table.is_empty() {
        return;
    }
    let count = |i: usize| {
        SENT_UNDER_N[i].fetch_add(1, Ordering::Relaxed);
    };
    table.retain_mut(|p| {
        if !p.hashed {
            return true;
        }
        if p.after_first.is_none() {
            // `first` 0: only being landed at the decision; its landing is
            // done when nothing is.
            let flying = if p.first == 0 { floor != u64::MAX } else { flights.iter().any(|f| f.0 == p.first) || floor <= p.first };
            if flying {
                return true;
            }
            let Some(now) = title_hash(p.at, p.len) else {
                count(5);
                return false;
            };
            count(if now != p.sent { 6 } else { 7 });
            p.after_first = Some(now);
        }
        if by.iter().any(|c| c.copy == p.writer && touches(&c.ranges, p.at, p.at + p.len)) {
            return true;
        }
        let Some(now) = title_hash(p.at, p.len) else {
            count(5);
            return false;
        };
        if p.after_first.is_some_and(|h| h != now) {
            count(8);
        } else {
            count(9);
        }
        if now != p.sent {
            count(1);
            SENT_UNDER_N[2].fetch_add(p.len as u64, Ordering::Relaxed);
        } else {
            count(3);
        }
        false
    });
}

/// Diagnostics, same output (step 0 of [`refresh_waits_writers`]): counts
/// `refreshes` (a submission's, [`refreshes_of`]) under other copies' writes
/// in the air. Whether there was one.
fn count_under_others(refreshes: &[Refreshed]) -> bool {
    let (by, written) = {
        let line = line();
        if line.by_copy.is_empty() {
            drop(line);
            UNDER_OTHERS[0].fetch_add(1, Ordering::Relaxed);
            if under_others_counted() {
                check_sent_under(&[], &Vec::new(), LANDING_FLOOR.load(Ordering::Acquire));
            }
            return false;
        }
        (line.by_copy.clone(), line.written.clone())
    };
    if under_others_counted() {
        let (flights, floor) = {
            let line = line();
            (line_writes(&line), LANDING_FLOOR.load(Ordering::Acquire))
        };
        check_sent_under(&by, &flights, floor);
    }
    let found = refreshes_under_others(&by, &written, refreshes.iter().copied(), false);
    UNDER_OTHERS[0].fetch_add(1, Ordering::Relaxed);
    if found.refreshes == 0 {
        return false;
    }
    UNDER_OTHERS[1].fetch_add(1, Ordering::Relaxed);
    UNDER_OTHERS[2].fetch_add(found.refreshes, Ordering::Relaxed);
    UNDER_OTHERS[3].fetch_add(found.bytes, Ordering::Relaxed);
    UNDER_OTHERS[4].fetch_add(found.textures, Ordering::Relaxed);
    UNDER_OTHERS[12].fetch_add(found.width, Ordering::Relaxed);
    let mut pairs = UNDER_PAIRS.lock().unwrap_or_else(|e| e.into_inner());
    for p in found.pairs {
        let room = pairs.len() < 4096;
        match pairs.iter_mut().find(|q| q.0.0 == p.0.0 && q.1.0 == p.1.0) {
            Some(q) => {
                q.2 += p.2;
                q.3 += p.3;
            }
            // (Bounded: a frame line's worth.)
            None if room => pairs.push(p),
            None => {}
        }
    }
    true
}

/// For the frame line: [`count_under_others`] and the waits, per frame.
fn log_under_others(frames: f64) {
    let sent: Vec<u64> = SENT_UNDER_N.iter().map(|s| s.swap(0, Ordering::Relaxed)).collect();
    if under_others_counted() {
        let waiting = SENT_UNDER.lock().unwrap_or_else(|e| e.into_inner()).len();
        let f = |i: usize| sent[i] as f64 / frames;
        let ratio = |changed: u64, same: u64| if changed + same == 0 { 0.0 } else { changed as f64 / (changed + same) as f64 };
        let saturated = waiting >= SENT_UNDER_MOST || sent[4] > 0;
        tracing::info!(
            "refreshes under other copies' writes that sent title bytes the flight then changed (VICTORY_UNDER_OTHERS_COUNT=1), \
             per frame: {:.2} pieces ({:.1} KB) of {:.2} sent from title memory under them; {:.2} the same after the landing; \
             changed/(changed+same) {:.2}; at the first landing after the send {:.2} changed, {:.2} the same ({:.2}); by later \
             flights of the writer {:.2} changed, {:.2} not; {:.2} not noted (no room), {:.2} not readable; {:.2} with flights \
             landed or settled between the decision and the send (hashed as sent); {} waiting for their writers{}",
            f(1),
            f(2) / 1024.0,
            f(0),
            f(3),
            ratio(sent[1], sent[3]),
            f(6),
            f(7),
            ratio(sent[6], sent[7]),
            f(8),
            f(9),
            f(4),
            f(5),
            f(10),
            waiting,
            if saturated { "; SATURATED: the counts are a lower bound" } else { "" },
        );
    }
    let n: Vec<u64> = UNDER_OTHERS.iter().map(|s| s.swap(0, Ordering::Relaxed)).collect();
    let mut pairs = std::mem::take(&mut *UNDER_PAIRS.lock().unwrap_or_else(|e| e.into_inner()));
    if n[0] == 0 {
        return;
    }
    pairs.sort_unstable_by_key(|p| std::cmp::Reverse(p.2));
    let named = |(copy, (start, len)): (u64, (u64, u64))| {
        if copy == 0 { "texels copied back".to_string() } else { format!("copy #{copy} {start:#x}+{len:#x}") }
    };
    let top: Vec<String> = pairs
        .iter()
        .take(4)
        .map(|p| format!("{} under {} {:.1}x {:.1} KB", named(p.0), named(p.1), p.2 as f64 / frames, p.3 as f64 / 1024.0 / frames))
        .collect();
    let f = |i: usize| n[i] as f64 / frames;
    // Per wait.
    let w = |i: usize| n[i] as f64 / n[5].max(1) as f64;
    tracing::info!(
        "refreshes under other copies' writes in the air, per frame: {:.1} refreshes ({:.2} MB, spanning {:.1} MB) in {:.1} of {:.1} \
         submissions behind flights, {:.1} of them under texels copied back only; most: {}; waited for the writers \
         (VICTORY_REFRESH_WAITS_WRITERS {}): {:.2} waits, {:.2} ms; per wait {:.1} flights in the air, the last writer {:.1} of \
         them in (needed landed), {:.1} landed, {:.1} still in the air after; {:.2} waits only for a landing in hand",
        f(2),
        f(3) / (1 << 20) as f64,
        f(12) / (1 << 20) as f64,
        f(1),
        f(0),
        f(4),
        if top.is_empty() { "none".to_string() } else { top.join(", ") },
        if refresh_waits_writers() { "on" } else { "off" },
        f(5),
        f(6) / 1000.0,
        w(7),
        w(8),
        w(9),
        w(10),
        f(11),
    );
}

/// How many parts of submissions, and lists, the line's thread gives to the
/// host as one (`VICTORY_JOIN_PARTS=<n>`; off by default, 1; `VICTORY_JOIN_LISTS`,
/// 48).
///
/// The idea is fxceless/victory-fork's, commit 39731795 (GPL-3.0-or-later, as
/// this): the title's lists wait for memory values, which cuts a frame into
/// some 29 parts, each prepared on its own: the write watch asked, the heaps'
/// records, the title's bytes under the flights' writes, a list that sends
/// what changed and one that compares. (Run submit-1, the dorm, 12 of 28 parts
/// joined, eight at most: the thread works 51.4 ms a frame instead of 54.8, the
/// frame is 0.6 to 3 ms shorter.) What differs here: the parts are taken
/// off one queue's entries of the line (`crate::queue`), still go to the queue
/// in calls of their own, and everything they refresh is brought up to date in
/// front of the first ([`refresh_front`], without which a later part's title
/// bytes under an earlier part's declared writes would go missing).
pub(crate) fn joins() -> (usize, usize) {
    if ahead_of_writes() { joins_asked() } else { (1, 1) }
}

victory_core::launch_var!("VICTORY_JOIN_PARTS", "1", "Parts joined into one when sends are ahead of writes (with VICTORY_JOIN_LISTS, 48)");

fn joins_asked() -> (usize, usize) {
    static MOST: OnceLock<(usize, usize)> = OnceLock::new();
    let of = |name: &str| std::env::var(name).ok().and_then(|v| v.trim().parse::<usize>().ok());
    let (parts, lists) = *MOST.get_or_init(|| (of("VICTORY_JOIN_PARTS").unwrap_or(1).max(1), of("VICTORY_JOIN_LISTS").unwrap_or(48).max(1)));
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_JOIN_PARTS") {
        return (if on { 8 } else { 1 }, lists);
    }
    (parts, lists)
}

/// Whether the part `next` can be prepared together with `ahead`, which goes
/// before it and has not been sent: nothing done on the CPU for it reads what
/// those give their shaders, write back or write when they are done, and it
/// changes no title memory that they read ([`Step::Copy`], [`Step::Run`]).
pub(crate) fn joinable<'a>(ahead: impl Iterator<Item = &'a HostList>, next: &[&HostList]) -> bool {
    if next.iter().any(|l| l.deferred().copies.iter().any(|s| matches!(s, Step::Copy(..) | Step::Run(_)))) {
        return false;
    }
    let ahead: Vec<&HostList> = ahead.collect();
    let mut written: Vec<(usize, usize)> = declared_writes(&ahead).into_iter().flat_map(|(_, ranges)| ranges).collect();
    for list in &ahead {
        let deferred = list.deferred();
        written.extend(deferred.writes.iter().map(|&(at, _, bytes)| (at, at + bytes)));
        written.extend(deferred.backs.iter().map(|&(_, at, [row, rows, pitch])| (at, at + rows.saturating_sub(1) * pitch + row)));
    }
    let mut joined = Vec::new();
    join_ranges(&mut joined, written);
    blocked_by(&joined, next, false).is_none()
}

/// Whether a bottom-of-pipe write of `list` meets `wait`.
pub(crate) fn will_meet(list: &HostList, wait: &crate::list::ValueWait) -> bool {
    let (address, bytes) = wait.place();
    // The last write there says.
    let deferred = list.deferred();
    let last = deferred.writes.iter().rev().find(|(at, _, n)| *at < address + bytes && address < *at + *n);
    matches!(last, Some((at, crate::queue::Written::Value(v), n)) if *at == address && *n >= bytes && wait.holds_for(*v))
}

/// Since the last frame-rate line ([`crate::perf::send_free_first`]):
/// submissions cut, the lists sent in front, and all the lists of those
/// submissions.
static FREE_FIRST: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// With `VICTORY_SEND_FREE_FIRST=1` (live switch `send_free_first`, off by
/// default): before which of `runs` a submission sent ahead is cut, the
/// first that flights in the air stop, if lists come before it that they
/// stop in no way (taken together, as a submission of their own). Those go
/// to the card at once, behind the flights, while the rest waits for them
/// and is prepared: the card stood with nothing queued during that wait.
/// After trustno1-coder/VIctory-NVIDIA#1728 (101Leafy). Lists with a step
/// done at its place on the card ([`Step::Placed`]) are left whole: their
/// destinations are tracked across the whole submission.
fn free_cut(runs: &[&HostList]) -> Option<usize> {
    if !crate::perf::send_free_first() || runs.len() < 2 {
        return None;
    }
    let (written, copies) = {
        let line = line();
        if line.blocking().is_empty() {
            return None;
        }
        (line.blocking().clone(), card_steps::copies(&line))
    };
    let cut = (0..runs.len()).find(|&n| blocked_by(&written, &runs[n..=n], false).is_some())?;
    let ahead = &runs[..cut];
    if cut == 0
        || ahead.iter().any(|l| l.deferred().copies.iter().any(|s| matches!(s, Step::Placed(_))))
        || blocked_by(&written, ahead, false).is_some()
        || card_steps::copied_read(&copies, ahead)
    {
        return None;
    }
    FREE_FIRST[0].fetch_add(1, Ordering::Relaxed);
    FREE_FIRST[1].fetch_add(cut as u64, Ordering::Relaxed);
    FREE_FIRST[2].fetch_add(runs.len() as u64, Ordering::Relaxed);
    Some(cut)
}

/// Lists and the order they run in.
type Run<T> = (Vec<T>, Vec<usize>);

/// `order`'s first `cut` places and the rest, each with the lists they name;
/// as it was if a list is named on both sides.
fn split<T>(lists: Vec<T>, order: Vec<usize>, cut: usize) -> Result<[Run<T>; 2], Run<T>> {
    let (first, second) = order.split_at(cut);
    if first.is_empty() || second.is_empty() || first.iter().any(|i| second.contains(i)) {
        return Err((lists, order));
    }
    let behind: Vec<bool> = (0..lists.len()).map(|i| second.contains(&i)).collect();
    let place = |i: usize| behind[..i].iter().filter(|&&b| b == behind[i]).count();
    let orders = [first, second].map(|half| half.iter().map(|&i| place(i)).collect::<Vec<_>>());
    let mut halves: [Vec<T>; 2] = [Vec::new(), Vec::new()];
    for (list, behind) in lists.into_iter().zip(&behind) {
        halves[usize::from(*behind)].push(list);
    }
    let [a, b] = halves;
    let [x, y] = orders;
    Ok([(a, x), (b, y)])
}

/// A fence signal on a queue ([`late`]): goes behind the flights in the
/// air, if there are any, and is set when they are settled. Whether it
/// did; if not the caller sets the fence now.
pub(crate) fn late_signal(fence: usize, value: u64) -> bool {
    if !late() {
        return false;
    }
    let mut line = line();
    if line.line.is_empty() && !line.settling {
        return false;
    }
    line.line.push(Late::Signal(fence, value));
    LATE_STATS[14].fetch_add(1, Ordering::Relaxed);
    drop(line);
    // A signal alone (behind a settle under way) has no flight to wake
    // the helper thread for it.
    LINE_MOVED.notify_one();
    RELAY_MOVED.notify_one();
    true
}

/// A queue stands at `wait`, which memory does not meet now ([`late`]):
/// whether it is met once the flights in the air have run. A flight's
/// bottom-of-pipe write of a value that meets it says yes without a wait
/// for the card: the part behind the wait goes to the card behind that
/// flight, which is the order the wait asks for. If the flights may write
/// the value in a way not known here (shaders, a timestamp, another
/// width), they are settled and memory is asked again.
pub(crate) fn late_met(wait: &crate::list::ValueWait) -> bool {
    if let Some(met) = late_met_known(wait) {
        return met;
    }
    settle_now(WHY_VALUE);
    wait.met()
}

/// [`late_met`] without a wait for the card; `None`: it has to be waited for.
pub(crate) fn late_met_known(wait: &crate::list::ValueWait) -> Option<bool> {
    let (address, bytes) = wait.place();
    {
        let line = line();
        if line.line.is_empty() && line.in_hand.is_empty() {
            return Some(false);
        }
        let mut unsure = touches(&line.written, address, address + bytes);
        // (With the relay: first the writes of flights being landed.)
        let writes = line.in_hand.iter().map(|(at, what, n)| (at, what, n)).chain(line.line.iter().filter_map(|item| match item {
            Late::Write(at, what, n) => Some((at, what, n)),
            _ => None,
        }));
        for (at, what, n) in writes {
            if *at >= address + bytes || address >= *at + *n {
                continue;
            }
            match what {
                crate::queue::Written::Value(v) if *at == address && *n >= bytes => {
                    if wait.holds_for(*v) {
                        LATE_STATS[13].fetch_add(1, Ordering::Relaxed);
                        return Some(true);
                    }
                }
                _ => unsure = true,
            }
        }
        if !unsure {
            return Some(false);
        }
    }
    None
}

/// Settles the flights in the air, if any ([`Host::settle`]), for reason
/// `why` (one of the `WHY_` places). Not from inside a submission.
pub(crate) fn settle_now(why: usize) {
    if !late() {
        return;
    }
    let Some(host) = host() else {
        return;
    };
    // Once a submission was published ([`split_send`], #3103): a wait for
    // everything (a present, a resize, a teardown) takes the lock and waits
    // for the sender's tail too; the others leave the lock holder's counts.
    let split = ever_published();
    if relay() && crate::perf::settle_unlocked() && !(split && why == WHY_SYNC) {
        // What was in the line (and being landed) when this was called: the
        // thread that lands flights never takes the submission lock, so this
        // needs none. Flights other threads send meanwhile are not waited
        // for; nothing orders them before this call anyway. A signal in the
        // line counts as an item, so fences behind earlier flights are met.
        let mark = {
            let line = line();
            line.landed_items + line.taking + line.line.len() as u64
        };
        if split {
            relay_wait_unlocked(why, |line| line.landed_items >= mark);
        } else {
            relay_wait(why, |line| line.landed_items >= mark);
        }
        return;
    }
    let mut submitted = host.submitted.lock().unwrap_or_else(|e| e.into_inner());
    host.settle(&mut submitted, why);
    if split && why == WHY_SYNC {
        // Every flight in the line has landed, so the sender passed its
        // signal for each one published and needs nothing here: its tail
        // after the signal ends too.
        wait_sent();
    }
}

/// [`settle_now`] at a present, and for a fence the title blocks on.
pub(crate) fn settle_for_present() {
    settle_now(WHY_SYNC);
}
pub(crate) fn settle_for_fence() {
    settle_now(WHY_FENCE);
}

/// Microseconds a blocking fence wait stood without settling (live switch
/// `fence_narrow`, after trustno1-coder/VIctory-NVIDIA#3500): counted as a
/// blocking fence wait in the waits' line, as its settle was.
pub(crate) fn fence_waited(us: u64) {
    LATE_WAITED[WHY_FENCE].fetch_add(us, Ordering::Relaxed);
}

/// Resets the host lists of settled flights and keeps them for reuse, as
/// a queue does for the lists it ran (`crate::list::recycle`).
fn land() {
    let landed: Vec<_> = {
        let mut line = line();
        let n = line.landed.len().saturating_sub(bury_lag() as usize);
        line.landed.drain(..n).collect()
    };
    for (lists, order) in landed {
        crate::list::recycle(lists, &order);
    }
}

/// Whether `victory-late-wait` runs and answers `line.poke` (then
/// `send_late` can leave landed lists to it: `crate::perf::land_on_helper`).
static LATE_HELPER_LIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The thread that settles the flights once the card has run them all
/// ([`late`]): without it a bottom-of-pipe write would reach the title only
/// at the next call that settles, and a title thread that polls such a
/// value while the submitting thread waits for that thread would never
/// see it.
fn late_helper() {
    crate::cores::keep_on_fast_cores("victory-late-wait");
    let Some(host) = host() else {
        return;
    };
    // SAFETY: a plain event of our own.
    let Ok(event) = (unsafe { CreateEventW(None, false, false, None) }) else {
        tracing::warn!("no event for the thread that settles submissions sent ahead");
        return;
    };
    LATE_HELPER_LIVE.store(true, Ordering::Release);
    loop {
        let target = {
            let mut line = line();
            loop {
                if line.poke {
                    line.poke = false;
                    break None;
                }
                // (With the relay the flights are another thread's.)
                if !relay() && !line.line.is_empty() && !line.settling {
                    break Some(line.target);
                }
                line = LINE_MOVED.wait(line).unwrap_or_else(|e| e.into_inner());
            }
        };
        let Some(target) = target else {
            let mut helping = crate::timeline::span("helper: landed lists reset and given back");
            land();
            helping.next("helper: looking at what queues hold");
            crate::queue::release_held(false);
            continue;
        };
        // The card first, without the submission lock: the submitting
        // thread prepares and sends meanwhile.
        // SAFETY: our fence and event.
        unsafe {
            if fence_device_removed(host.fence.GetCompletedValue()) {
                fail(format_args!("host fence reported device removal during late wait"));
            }
            match host.fence.SetEventOnCompletion(target, event) {
                Ok(()) => {
                    #[cfg(feature = "diagnostics")]
                    let _card = crate::timeline::card_wait(Some(target));
                    WaitForSingleObject(event, INFINITE);
                }
                Err(e) => {
                    if fence_device_removed(host.fence.GetCompletedValue()) {
                        fail(format_args!("host fence SetEventOnCompletion failed ({e}) with device removed"));
                    }
                    tracing::warn!(error = %e, target, "late_helper SetEventOnCompletion failed");
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
        }
        {
            let mut submitted = host.submitted.lock().unwrap_or_else(|e| e.into_inner());
            // Something newer went up meanwhile: the card is waited for
            // again, the submitting thread is not held up for it.
            if line().target != target {
                continue;
            }
            host.settle(&mut submitted, WHY_CARD_DONE);
        }
        land();
        crate::queue::release_held(false);
    }
}

/// Starts the threads of [`late`], once: the one that settles flights when
/// the card has run them and looks at what queues hold, and with [`relay`]
/// the one that lands flights.
fn late_threads() {
    static HELPER: std::sync::Once = std::sync::Once::new();
    HELPER.call_once(|| {
        if let Err(e) = std::thread::Builder::new().name("victory-late-wait".into()).spawn(late_helper) {
            tracing::warn!(error = %e, "no thread to settle submissions sent ahead: they are settled by the calls that follow");
        }
        tracing::info!(
            most = late_most(),
            writes = late_writes(),
            "submissions are sent to the card without a wait for each (VICTORY_LATE_WAIT=1)"
        );
        if relay() {
            // Without it nothing would ever land.
            if let Err(e) = std::thread::Builder::new().name("victory-relay".into()).spawn(relay_worker) {
                fail(format_args!("no thread to land submissions sent ahead (VICTORY_RELAY=1): {e}"));
            }
            tracing::info!(
                exact = relay_exact(),
                "what shaders wrote is copied back by a thread of its own, beside the submitting thread (VICTORY_RELAY=1)"
            );
        }
    });
}

/// With [`relay`]: waits until `done` says so of the line, looked at each
/// time flights have landed. Counted as a settle for `why`, and its time
/// as waiting for the card. The caller may hold the submission lock: the
/// thread that lands flights never takes it.
fn relay_wait(why: usize, done: impl Fn(&Line) -> bool) {
    let mut line = line();
    if done(&line) {
        return;
    }
    LATE_STATS[1].fetch_add(1, Ordering::Relaxed);
    LATE_STATS[why].fetch_add(1, Ordering::Relaxed);
    let was_working = working(false);
    let waiting = std::time::Instant::now();
    let _waiting = crate::timeline::span(match why {
        WHY_SYNC => "waiting for landings: everything (a present, the sweep)",
        WHY_VALUE => "waiting for landings: a memory value",
        WHY_STALE => "waiting for landings: title memory changed under shader writes",
        WHY_READ => "waiting for landings: title memory read",
        WHY_MOST => "waiting for landings: lists in the air",
        WHY_FENCE => "waiting for landings: a blocking fence wait",
        _ => "waiting for landings: another reason",
    });
    while !done(&line) {
        line = LINE_LANDED.wait(line).unwrap_or_else(|e| e.into_inner());
    }
    drop(line);
    stood(waiting);
    working(was_working);
    let us = waiting.elapsed().as_micros() as u64;
    drain::settled(us);
    LATE_STATS[12].fetch_add(us, Ordering::Relaxed);
    LATE_WAITED[why.min(10)].fetch_add(us, Ordering::Relaxed);
    SUBMISSION_US[1].fetch_add(us, Ordering::Relaxed);
    #[cfg(feature = "diagnostics")]
    blamed(why, us);
}

/// As [`relay_wait`], for [`sender`], which does not hold the submission
/// lock: the wait alone. None of the lock holder's counts are touched,
/// which may be moving on its thread at this moment: whether it works or
/// stands ([`WORKING`], the card's clock), the settles and their waits by
/// reason, the frame line's wait for the card (`SUBMISSION_US`), what it
/// last named as the memory it waits for (`blamed`). The sender's wait has
/// its own count ([`SEND_STATS`]). (yeedgrthfgv's fix in #1418.)
fn sender_wait(done: impl Fn(&Line) -> bool) {
    let mut line = line();
    if done(&line) {
        return;
    }
    let _waiting = crate::timeline::span("waiting for landings: lists in the air (the sender)");
    while !done(&line) {
        line = LINE_LANDED.wait(line).unwrap_or_else(|e| e.into_inner());
    }
}

/// As [`relay_wait`], for [`settle_now`]'s wait without the submission lock
/// once a submission was published ([`split_send`]): counted as a settle for
/// `why` with its time, but the lock holder's own state is left alone
/// ([`WORKING`] and the card's clock, `SUBMISSION_US`, `blamed`), as that
/// thread or the sender may be working meanwhile (#3103, qlfu).
fn relay_wait_unlocked(why: usize, done: impl Fn(&Line) -> bool) {
    let mut line = line();
    if done(&line) {
        return;
    }
    LATE_STATS[1].fetch_add(1, Ordering::Relaxed);
    LATE_STATS[why].fetch_add(1, Ordering::Relaxed);
    let waiting = std::time::Instant::now();
    let _waiting = crate::timeline::span("waiting for landings without the submission lock");
    while !done(&line) {
        line = LINE_LANDED.wait(line).unwrap_or_else(|e| e.into_inner());
    }
    drop(line);
    let us = waiting.elapsed().as_micros() as u64;
    LATE_STATS[12].fetch_add(us, Ordering::Relaxed);
    LATE_WAITED[why.min(10)].fetch_add(us, Ordering::Relaxed);
}

/// With [`relay`]: things of the line landed so far (`Line::landed_items`);
/// without it everything has landed (`crate::throttle`).
pub(crate) fn landed_items() -> u64 {
    if !relay() {
        return u64::MAX;
    }
    line().landed_items
}

/// The line's count of things once everything in it now has landed (0
/// without [`relay`]: nothing to wait for), for [`wait_landed`].
pub(crate) fn line_mark() -> u64 {
    if !relay() {
        return 0;
    }
    let line = line();
    line.landed_items + line.taking + line.line.len() as u64
}

/// With [`relay`]: waits until the line has landed `mark` things
/// (`Line::landed_items`), or `most` has gone by: whether it has. Not
/// counted as a settle (`drain::gate`). Nothing this waits for needs the
/// caller: landings take neither the submission lock nor the title's.
pub(crate) fn wait_landed(mark: u64, most: std::time::Duration) -> bool {
    if !relay() {
        return true;
    }
    let until = std::time::Instant::now() + most;
    let mut line = line();
    while line.landed_items < mark {
        let now = std::time::Instant::now();
        if now >= until {
            return false;
        }
        line = LINE_LANDED.wait_timeout(line, until - now).unwrap_or_else(|e| e.into_inner()).0;
    }
    true
}

/// What the thread that lands flights fetches card copies' pieces with
/// ([`relay`]): a list, a fence and an event of its own (the host's are
/// behind the submission lock), and the memory the pieces come down to.
struct RelayFetch {
    list: Prelude,
    /// With [`relay_copy`]: the card's copy queue, which `list` is for.
    queue: Option<ID3D12CommandQueue>,
    fence: ID3D12Fence,
    event: HANDLE,
    /// The last value signalled on `fence`.
    sent: u64,
    /// Buffer, mapping, bytes.
    buffer: Option<(ID3D12Resource, usize, u64)>,
    /// Pieces caught while a later flight was writing them.
    suspects: torn::Suspects,
    /// What earlier fetches brought of flights not landed yet.
    had: crate::land::Had,
}

/// The thread that lands flights ([`relay`]): as soon as the card has run
/// the first flights of the line it takes them, with what follows them,
/// and does what they left to do ([`Host::relay_land`]); else it waits for
/// the card, or for a flight. It takes neither the submission lock nor
/// anything a caller of [`Host::settle`] may hold: resetting the landed
/// lists and looking at what queues hold are left to [`late_helper`].
fn relay_worker() {
    crate::cores::keep_on_fast_cores("victory-relay");
    let Some(host) = host() else {
        return;
    };
    // SAFETY: a plain event of our own.
    let Ok(event) = (unsafe { CreateEventW(None, false, false, None) }) else {
        fail(format_args!("no event for the thread that lands submissions sent ahead (VICTORY_RELAY=1)"));
    };
    let mut fetch: Option<RelayFetch> = None;
    loop {
        let next = {
            let mut line = line();
            loop {
                if line.line.is_empty() {
                    line = RELAY_MOVED.wait(line).unwrap_or_else(|e| e.into_inner());
                    continue;
                }
                let fences: Vec<Option<u64>> = line
                    .line
                    .iter()
                    .map(|l| match l {
                        Late::Run(flight) => Some(flight.fence),
                        _ => None,
                    })
                    .collect();
                // SAFETY: a plain query.
                let completed = unsafe { host.fence.GetCompletedValue() };
                if fence_device_removed(completed) {
                    fail(format_args!("host fence reported device removal in relay_worker"));
                }
                let n = landable(&fences, completed);
                if n == 0 {
                    // The first thing is a flight the card has not run.
                    break Err(fences[0].unwrap_or(0));
                }
                line.settling = true;
                let items: Vec<Late> = line.line.drain(..n).collect();
                line.taking = n as u64;
                line_moved(crate::replan::Bump::Take);
                landing_from(&items);
                line.in_hand = items
                    .iter()
                    .filter_map(|l| match l {
                        Late::Write(at, what, bytes) => Some((*at, *what, *bytes)),
                        _ => None,
                    })
                    .collect();
                if card_steps::stage() > 0 {
                    line.landing = card_steps::writers(&items);
                }
                break Ok(items);
            }
        };
        match next {
            Ok(items) => host.relay_land(items, &mut fetch),
            Err(target) => {
                let waiting = std::time::Instant::now();
                #[cfg(feature = "diagnostics")]
                let _card = crate::timeline::card_wait(Some(target));
                // SAFETY: the host's fence and this thread's event.
                let waited = unsafe {
                    host.fence.SetEventOnCompletion(target, event).map(|()| {
                        WaitForSingleObject(event, INFINITE);
                    })
                };
                if waited.is_err() {
                    // SAFETY: plain fence completion query.
                    if fence_device_removed(unsafe { host.fence.GetCompletedValue() }) {
                        fail(format_args!("host fence SetEventOnCompletion failed with device removed in relay_worker"));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                RELAY_STATS[2].fetch_add(waiting.elapsed().as_micros() as u64, Ordering::Relaxed);
            }
        }
    }
}

/// [`relay`]: what shaders wrote to the declared ranges `back` of copies
/// in the PC's memory goes into title memory. As [`hand_back`], each byte
/// once, the pieces that differ found on several threads; but the merge is
/// `Shadow::relay_merge`, which does not write the copy, and the ranges
/// are not done with here (each flight's are, afterwards). In two steps:
/// what is to be looked through and what of it differs ([`RelayBack::look`],
/// which needs nothing that the fetch from the card's memory brings), and
/// the merge.
struct RelayBack {
    work: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)>,
    found: Option<Vec<Vec<(usize, usize)>>>,
}

fn relay_hand_back(back: &[Declared]) -> RelayBack {
    let mut work: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)> = Vec::new();
    for (shadow, declared) in back {
        if shadow.carded() {
            continue;
        }
        let mut spans: Vec<(usize, usize)> = Vec::new();
        join_ranges(&mut spans, declared.iter().copied());
        for &(from, to) in &spans {
            shadow.relay_compared(from, to - from);
        }
        work.extend(spans.into_iter().map(|(from, to)| (shadow.clone(), from, to)));
    }
    RelayBack { work, found: None }
}

impl RelayBack {
    /// Looks the ranges through, once; its time counts as `stat`.
    fn look(&mut self, stat: usize) {
        if self.work.is_empty() || self.found.is_some() {
            return;
        }
        let scanning = std::time::Instant::now();
        // Looked through without a lock: a piece that changes meanwhile (a
        // later flight writing, the title's bytes going in) is found now or
        // by that flight's landing, and the merge looks again under the
        // lock.
        self.found = Some(crate::shadow::find_all(&self.work));
        crate::land::spent(stat, scanning);
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::BackScanUs, scanning.elapsed().as_micros() as u64);
    }

    /// What differs goes into title memory.
    fn merge(mut self) {
        use crate::land;
        self.look(land::stat::SCAN);
        let Some(found) = self.found else {
            return;
        };
        let merging = std::time::Instant::now();
        let mut written: Vec<u64> = Vec::new();
        if land::on() {
            // Pieces in the same block of title memory in one job, in order.
            let pieces: Vec<(usize, usize, usize)> =
                found.iter().enumerate().flat_map(|(i, found)| found.iter().map(move |&(at, n)| (i, at, n))).collect();
            let start = |i: usize| self.work[i].0.span().0 as usize;
            let mut order: Vec<usize> = (0..pieces.len()).collect();
            order.sort_by_key(|&p| (start(pieces[p].0) + pieces[p].1) / crate::land::BLOCK);
            let cut: Vec<(usize, usize)> = order.iter().map(|&p| (start(pieces[p].0) + pieces[p].1, pieces[p].2)).collect();
            let jobs = land::jobs(&cut);
            let put: Vec<std::sync::atomic::AtomicU64> = self.work.iter().map(|_| Default::default()).collect();
            land::each(jobs.len(), &|j| {
                let working = std::time::Instant::now();
                let mut notes = land::Notes::default();
                for &p in &order[jobs[j].clone()] {
                    let (i, at, n) = pieces[p];
                    put[i].fetch_add(self.work[i].0.land_back(at, n, &mut notes), Ordering::Relaxed);
                }
                notes.flush();
                land::spent(land::stat::BACK_ALL, working);
            });
            land::count(land::stat::JOBS, jobs.len() as u64);
            written.extend(put.iter().map(|p| p.load(Ordering::Relaxed)));
        } else {
            let (mut now, mut title) = (Vec::new(), Vec::new());
            for ((shadow, ..), found) in self.work.iter().zip(found) {
                let merge = |(at, n)| shadow.relay_merge(at, n, &mut now, &mut title) as u64;
                written.push(found.into_iter().map(merge).sum());
            }
        }
        land::spent(land::stat::BACK, merging);
        for ((_, from, to), written) in self.work.iter().zip(written) {
            COPY_BACK[1].fetch_add(written, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            crate::copystat::compared(*from, to - from, written as usize);
            let _ = (from, to);
        }
    }
}

/// For the frame-rate line, with [`late`]: what the line of flights did
/// per frame since the last one.
fn late_line(frames: f64) {
    if !late() {
        return;
    }
    let s: Vec<f64> = LATE_STATS.iter().map(|s| s.swap(0, Ordering::Relaxed) as f64 / frames).collect();
    tracing::info!(
        "submissions sent ahead per frame: {:.1} in {:.1} settles ({:.1} flights each time), {:.1} ms waiting for the card in them; \
         settled for: a synchronous submission or present {:.1}, the card had run them {:.1}, a wait for a memory value {:.1}, \
         title memory changed under shader writes {:.1}, title memory read {:.1} (by a buffer copy {:.1}, a fill of upload memory {:.1}, \
         a texture {:.1}), a step of ours {:.1}, {} lists in the air {:.1}, \
         bottom-of-pipe writes (VICTORY_LATE_WAIT_WRITES=0) {:.1}, a blocking fence wait {:.1}; \
         {:.1} waits for memory values met by a flight's bottom-of-pipe write, {:.1} fence signals set behind flights",
        s[0],
        s[1],
        if s[1] > 0.0 { s[11] / s[1] } else { 0.0 },
        s[12] / 1000.0,
        s[WHY_SYNC],
        s[WHY_CARD_DONE],
        s[WHY_VALUE],
        s[WHY_STALE],
        s[WHY_READ],
        s[15],
        s[16],
        s[17],
        s[WHY_RUN],
        late_most(),
        s[WHY_MOST],
        s[WHY_WRITES],
        s[WHY_FENCE],
        s[13],
        s[14],
    );
    drain::line(late_most());
    crate::passframe::line(frames);
    crate::throttle::line(frames);
    {
        let w: Vec<f64> = LATE_WAITED.iter().map(|w| w.swap(0, Ordering::Relaxed) as f64 / 1000.0 / frames).collect();
        tracing::info!(
            "of the waiting for the card in settles, per frame, by what settled: a synchronous submission or present {:.1} ms, \
             the card had run them {:.1}, a wait for a memory value {:.1}, title memory changed under shader writes {:.1}, \
             title memory read {:.1}, a step of ours {:.1}, lists in the air {:.1}, bottom-of-pipe writes {:.1}, a blocking fence wait {:.1}",
            w[WHY_SYNC],
            w[WHY_CARD_DONE],
            w[WHY_VALUE],
            w[WHY_STALE],
            w[WHY_READ],
            w[WHY_RUN],
            w[WHY_MOST],
            w[WHY_WRITES],
            w[WHY_FENCE],
        );
    }
    if relay() {
        let r: Vec<f64> = RELAY_STATS.iter().map(|r| r.swap(0, Ordering::Relaxed) as f64 / frames).collect();
        tracing::info!(
            "the relay per frame (VICTORY_RELAY=1): {:.1} flights landed in {:.1} landings by the thread that copies back, \
             beside the submitting thread; that thread waited {:.1} ms for the card with nothing to land and {:.1} ms for \
             fetches of card copies' pieces, and was {:.1} ms landing in all (the frame line's \"copying back\" is its time; \
             \"settles\" above are waits of other threads for it)",
            r[1],
            r[0],
            r[2] / 1000.0,
            r[3] / 1000.0,
            r[4] / 1000.0,
        );
        if send::own() {
            let t: Vec<f64> = send::STATS.iter().map(|r| r.swap(0, Ordering::Relaxed) as f64 / frames).collect();
            let n: Vec<f64> = send::TAKE_NS.iter().map(|r| r.swap(0, Ordering::Relaxed) as f64 / 1e6 / frames).collect();
            tracing::info!(
                "taking the sends out per frame: {:.2} ms finding room, {:.2} storing the pairs, {:.2} copying the runs",
                n[0],
                n[1],
                n[2]
            );
            tracing::info!(
                "bytes of submissions' own sent up per frame (VICTORY_SEND_OWN): {:.1} MB in {:.0} runs, {:.0} words in scatters; {:.2} ms \
                 taking them out of the CPU sides",
                t[0] / (1 << 20) as f64,
                t[1],
                t[2],
                t[3] / 1000.0,
            );
        }
        flight::log(frames);
        let t: Vec<f64> = torn::STATS.iter().map(|r| r.swap(0, Ordering::Relaxed) as f64 / frames).collect();
        if t[0] > 0.0 {
            tracing::info!(
                "fetched pieces checked per frame (VICTORY_FETCH_CHECK): {:.1}, of which {:.2} were not what their flight ended                  with (caught while a later flight was at them, or title bytes went up meanwhile); {:.2} were found whole when                  fetched again",
                t[0],
                t[1],
                t[2],
            );
        }
    }
    crate::land::log(frames);
    #[cfg(feature = "diagnostics")]
    place::constant_snapshots_line(frames);
    if place::on() {
        let t: Vec<f64> = place::STATS.iter().map(|r| r.swap(0, Ordering::Relaxed) as f64 / frames).collect();
        tracing::info!(
            "title buffer copies at their place in the lists, per frame (VICTORY_COPIES_IN_PLACE): {:.1} of {:.1} KB, {:.1} of them out              of what shaders wrote; {:.2} copies into textures out of what shaders wrote",
            t[0],
            t[1] / 1024.0,
            t[2],
            t[3],
        );
    }
    card_steps::log(frames);
    crate::copykeep::line();
    if crate::perf::send_free_first() {
        let f: Vec<f64> = FREE_FIRST.iter().map(|f| f.swap(0, Ordering::Relaxed) as f64 / frames).collect();
        tracing::info!(
            "submissions cut in front of their first list that waits for flights, per frame (VICTORY_SEND_FREE_FIRST=1): {:.1}, {:.1} lists sent in front of {:.1}",
            f[0],
            f[1],
            f[2]
        );
    }
    crate::picked::log(frames);
    log_under_others(frames);
    log_from_writers(frames);
    crate::replan::log(frames);
    #[cfg(feature = "diagnostics")]
    log_blame(frames);
    if late_exact() {
        let [pages, runs, bytes] = crate::shadow::merged_stats().map(|n| n as f64 / frames);
        tracing::info!(
            "title bytes put in under flights' shader writes per frame (VICTORY_LATE_WAIT=2): {pages:.0} pages looked at, \
             {runs:.0} changed runs, {:.2} MB",
            bytes / (1 << 20) as f64
        );
    }
    if crate::shadow::low_l0_dma() {
        let [bytes, runs, ..] = crate::shadow::L0_DMA_STATS.each_ref().map(|n| n.swap(0, Ordering::Relaxed));
        let [opened, opened_bytes] = crate::shadow::L0_OPENED.each_ref().map(|n| n.load(Ordering::Relaxed));
        let [tried, no_candidate, wrong_run, host_refused, run_opened, no_slot, watch_silent] =
            crate::shadow::L0_FALLBACK.each_ref().map(|n| n.load(Ordering::Relaxed));
        let [let_go, let_go_timeouts] = crate::shadow::L0_LET_GO.each_ref().map(|n| n.load(Ordering::Relaxed));
        tracing::info!(
            "L0_DMA per frame (VICTORY_LOW_L0_DMA=1): {:.1} MB in {:.0} runs sent straight from the title's memory to the \
             card's side; since the start a heap opened on {opened} card copies ({opened_bytes} MB); whole-buffer refused \
             and per-run fallback tried {tried} ({run_opened} opened, {no_candidate} no eligible GPU-read-only run, \
             {wrong_run} run gone, {host_refused} host refused, {watch_silent} watch silent on the opened span); {no_slot} \
             laid-out runs had no heap at record (sent the CPU way on the next refresh); heaps let go {let_go} \
             ({let_go_timeouts} timed out waiting for the card)",
            bytes as f64 / (1 << 20) as f64 / frames.max(1.0),
            runs as f64 / frames.max(1.0),
        );
        if crate::shadow::l0_ring_count() {
            use crate::shadow::{L0_RING, ring_stat as r};
            // Capture each counter ONCE (EPOCH-COUNT-REVIEW-3 P1-A): swapping per
            // read made the byte-share fields re-swap an already-consumed counter
            // and print 0%. `n` reads the captured per-frame value, so the MB field
            // and the share use the same number.
            let once: Vec<f64> = (0..r::COUNT)
                .map(|i| L0_RING[i].swap(0, Ordering::Relaxed) as f64 / frames.max(1.0))
                .collect();
            let n = |i: usize| once[i];
            let (mb, ms) = (|v: f64| v / (1 << 20) as f64, |v: f64| v / 1000.0);
            let share = ring_share_pct;
            tracing::info!(
                "L0_RING per frame (VICTORY_L0_RING_COUNT=1), on the GPU-RO per-run heap's own span (the ring; \
                 whole-buffer and small heaps are not counted). EVERY ms BELOW IS AN UPPER BOUND on the ring's share, \
                 scale by the byte share: hashing {:.0} passes over {:.0} pieces, comparing {:.0} passes over {:.0} pieces \
                 (a group with a ring range counts whole; no GPU ms); fetching {:.0} pieces {:.2} MB in {:.1} waits \
                 holding a ring piece ({:.2} ms whole waits, {:.2} ms scaled by ring bytes/plan bytes; those plans fetched \
                 {:.2} MB, ring share {:.0}%; all fetch waits: {:.1}, {:.2} ms); landing {:.0} pieces {:.2} MB, {:.2} MB \
                 put back in title memory ({:.2} ms merging, summed over land threads = CPU time, may exceed wall; runs \
                 holding a ring piece are timed whole: those runs held {:.2} MB, {:.2} MB put back, ring byte share \
                 {:.0}%; the put-back split by byte share is an estimate)",
                n(r::HASH_PASSES),
                n(r::HASH_PIECES),
                n(r::COMPARE_PASSES),
                n(r::COMPARE_PIECES),
                n(r::FETCH_PIECES),
                mb(n(r::FETCH_BYTES)),
                n(r::FETCH_WAITS),
                ms(n(r::FETCH_US)),
                ms(n(r::FETCH_SCALED_US)),
                mb(n(r::FETCH_PLAN_BYTES)),
                share(n(r::FETCH_BYTES), n(r::FETCH_PLAN_BYTES)),
                n(r::FETCH_ALL_WAITS),
                ms(n(r::FETCH_ALL_US)),
                n(r::LAND_PIECES),
                mb(n(r::LAND_BYTES)),
                mb(n(r::LAND_MERGED)),
                ms(n(r::LAND_US)),
                mb(n(r::LAND_ALL_BYTES)),
                mb(n(r::LAND_ALL_MERGED)),
                share(n(r::LAND_BYTES), n(r::LAND_ALL_BYTES)),
            );
        }
        if crate::shadow::l0_prompt() {
            use crate::shadow::{L0_PROMPT_STATS, prompt_stat as p};
            // Read each counter once, for the same reason as the ring line.
            let once: Vec<f64> = (0..p::COUNT)
                .map(|i| L0_PROMPT_STATS[i].swap(0, Ordering::Relaxed) as f64 / frames.max(1.0))
                .collect();
            let n = |i: usize| once[i];
            tracing::info!(
                "L0 prompt per frame (VICTORY_L0_PROMPT=1): {:.0} lists, {:.0} runs, {:.1} MB sent at once ahead of the \
                 submissions' lists; {:.2} ms from submit to the fence seen complete (an upper bound: the value is read \
                 when a slot or the canary next looks), {:.0} lists seen complete; {:.0} submissions fell back to the \
                 deferred list; canary (VICTORY_L0_PROMPT_CANARY=1) {:.0} runs compared, {:.0} not the record-time bytes",
                n(p::LISTS),
                n(p::RUNS),
                n(p::BYTES) / (1 << 20) as f64,
                n(p::US) / 1000.0,
                n(p::EXECUTED),
                n(p::FALLBACK),
                n(p::CANARY_RUNS),
                n(p::CANARY_MISMATCH),
            );
        }
    }
}

pub(crate) mod aside;
mod burial;
pub(crate) mod awake;
pub(crate) mod entry_burst;
mod title_stock;
pub(crate) mod card_steps;
pub(crate) mod drain;
mod mapping_fence;
mod prelude_pool;
pub(crate) mod indirects;
pub(crate) mod modmenu;
mod pace;
mod lazy;
#[cfg(feature = "diagnostics")]
mod panel;
pub(crate) mod place;
mod send;
pub(crate) use send::{goes_as_words, words_under};

/// `VICTORY_L0_PROMPT`: the newest prompt list's fence value
/// ([`crate::shadow::l0_dma_let_go`] waits for it).
pub(crate) fn l0_prompt_value() -> u64 {
    send::prompt_value()
}

/// `VICTORY_L0_PROMPT`: the prompt fence's completed value (`u64::MAX`: no
/// prompt list ever ran).
pub(crate) fn l0_prompt_completed() -> u64 {
    send::prompt_completed()
}
#[cfg(feature = "diagnostics")]
pub(crate) mod spans;
mod torn;
mod flight;
#[cfg(test)]
pub(crate) use flight::CARD_COMPARE_CAPTURE;
#[cfg(feature = "diagnostics")]
mod traffic;
pub(crate) mod upcheck;
#[cfg(feature = "diagnostics")]
mod stamps;
#[cfg(feature = "diagnostics")]
pub(crate) use stamps::{timeline_ready, timeline_restart, timeline_stamps};

#[cfg(test)]
mod split_tests {
    use super::*;

    /// A device buffer of `size` bytes in the common state.
    fn device_buffer(host: &Host, size: u64) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a device-local buffer.
        unsafe {
            host.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut buffer)
                .unwrap();
        }
        buffer.unwrap()
    }

    /// `N` submissions sent ahead, each a list that first copies what the
    /// head buffer holds into its place in the trail and then puts its own
    /// number (one more than its place) into the head; `published(i)` says
    /// which go to the thread that sends ([`publish`]), the others are sent
    /// under the lock after [`wait_sent`]. The trail as the card left it, and
    /// the fence values given, in order.
    fn trail(host: &'static Host, n: usize, published: impl Fn(usize) -> bool) -> (Vec<u32>, Vec<u64>) {
        let head = device_buffer(host, 256);
        let trail = host.read_back_buffer(16 * n as u64).unwrap();
        let (numbers, at) = host.upload_buffer(16 * n as u64).unwrap();
        for i in 0..n {
            // SAFETY: the upload mapping holds 16 bytes per list.
            unsafe { (at.add(16 * i) as *mut [u32; 4]).write_unaligned([i as u32 + 1; 4]) };
        }
        let mut lists = Vec::new();
        let mut fences = Vec::new();
        for i in 0..n {
            let list = host.new_list().unwrap();
            // SAFETY: an open list; live buffers holding the ranges; the head
            // is promoted to a copy source by the first copy and moved to
            // a copy destination before the second.
            unsafe {
                list.list.CopyBufferRegion(&trail, 16 * i as u64, &head, 0, 16);
                list.list.ResourceBarrier(&[transition(&head, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST)]);
                list.list.CopyBufferRegion(&head, 0, &numbers, 16 * i as u64, 16);
            }
            list.close();
            let publish_it = published(i);
            let (submitted, sent) = host.submit(&[&list], &[], true, None, publish_it).unwrap();
            assert_eq!(sent.handoff.is_some(), publish_it);
            fences.push(*submitted);
            if let Some(handoff) = sent.handoff {
                // As [`Host::send_late`]: under the lock, after the line.
                super::publish(handoff);
            }
            drop(submitted);
            lists.push(list);
        }
        // Every one published is sent; then the card is waited for.
        {
            let submitted = host.submitted.lock().unwrap_or_else(|e| e.into_inner());
            wait_sent();
            let sends = SENDS.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(sends.1, sends.2, "every published submission sent");
            assert!(sends.0.is_empty());
            drop(sends);
            // SAFETY: the host's fence and event, under its lock.
            unsafe {
                host.fence.SetEventOnCompletion(*submitted, host.event).unwrap();
                WaitForSingleObject(host.event, INFINITE);
            }
        }
        let mut out = vec![0u32; n];
        let range = D3D12_RANGE { Begin: 0, End: 16 * n };
        let mut bytes = std::ptr::null_mut();
        // SAFETY: the card is done with the read-back buffer; only read.
        unsafe {
            trail.Map(0, Some(&range), Some(&mut bytes)).unwrap();
            for (i, word) in out.iter_mut().enumerate() {
                *word = (bytes.cast::<u8>().add(16 * i) as *const u32).read_unaligned();
            }
            trail.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
        }
        drop(lists);
        (out, fences)
    }

    /// `submit_split`: the card runs submissions in the
    /// order of their fence values whether they are published to the thread
    /// that sends or sent under the lock, mixed as the switch and the
    /// present's copy mix them: the trail each list leaves is the same as
    /// with every one sent under the lock (the old path), and each list saw
    /// the one before it.
    #[test]
    fn published_submissions_reach_the_card_in_their_order() {
        let _fence = fence_test_lock();
        let Some(host) = host() else {
            eprintln!("no D3D12 device: the split's order not tested");
            return;
        };
        const N: usize = 24;
        let (old, old_fences) = trail(host, N, |_| false);
        let expected: Vec<u32> = (0..N as u32).collect();
        assert_eq!(old, expected, "the old path: each list after the one before");
        // All published, and mixed (every third under the lock, as a
        // present's copy or a submission with the switch off), with a
        // sender as fast as it is and a slow one (the lists sent under the
        // lock then come while published ones still wait).
        for (mixed, slow) in [(false, 0), (true, 0), (false, 3), (true, 3)] {
            SENDER_SLOW_MS.store(slow, std::sync::atomic::Ordering::Relaxed);
            let (split, fences) = trail(host, N, |i| !mixed || i % 3 != 2);
            SENDER_SLOW_MS.store(0, std::sync::atomic::Ordering::Relaxed);
            assert_eq!(split, old, "published (mixed: {mixed}, slow: {slow}): the same trail as the old path");
            assert!(fences.windows(2).all(|w| w[1] == w[0] + 1), "fence values rise by one: {fences:?}");
            assert!(fences[0] > old_fences[N - 1]);
        }
    }

    /// With nothing published since the start, [`wait_sent`] returns at once
    /// and touches no lock; once published, it returns only when the sender
    /// has finished every one (its tail after the signal included).
    #[test]
    fn wait_sent_returns_when_the_sender_is_done() {
        let _fence = fence_test_lock();
        let Some(host) = host() else {
            return;
        };
        let (trail_old, _) = trail(host, 4, |_| true);
        assert_eq!(trail_old, [0, 1, 2, 3]);
        assert!(ever_published());
        wait_sent();
        let sends = SENDS.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(sends.1, sends.2);
    }

    /// #3103 (qlfu), as fitted here: the sender's wait for landings and a
    /// settle's wait without the submission lock leave the lock holder's
    /// state alone (whether it works, its stand at the card, its wait on the
    /// frame line); only the unlocked settle counts as a settle.
    #[test]
    fn waits_without_the_submission_lock_leave_its_counts() {
        use std::sync::atomic::Ordering::Relaxed;
        let _fence = fence_test_lock();
        // Whoever holds the submission lock is this test (none of the lock
        // holder's moves happen meanwhile).
        let _submitted = host().map(|h| h.submitted.lock().unwrap_or_else(|e| e.into_inner()));
        let was = working(true);
        for unlocked in [false, true] {
            let before = (WORKING[0].load(Relaxed), WORKING[1].load(Relaxed), CARD_CLOCK_US[2].load(Relaxed), SUBMISSION_US[1].load(Relaxed));
            let settles = LATE_STATS[1].load(Relaxed);
            line().settling = true;
            let waker = std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(30));
                line().settling = false;
                LINE_LANDED.notify_all();
            });
            if unlocked {
                relay_wait_unlocked(WHY_FENCE, |line| !line.settling);
            } else {
                sender_wait(|line| !line.settling);
            }
            waker.join().unwrap();
            let after = (WORKING[0].load(Relaxed), WORKING[1].load(Relaxed), CARD_CLOCK_US[2].load(Relaxed), SUBMISSION_US[1].load(Relaxed));
            assert_eq!(after, before, "unlocked {unlocked}: the lock holder's counts as they were");
            assert_eq!(LATE_STATS[1].load(Relaxed), settles + u64::from(unlocked));
        }
        working(was);
    }
}

#[cfg(test)]
mod late_tests {
    use super::{CopyWrites, UnderOthers, continues, join_ranges, refreshes_under_others, touches, under_others};
    use super::{CardRef, NotOnCard, UnderOthersDo, card_refs, looks_under_others, parse_refresh_from_writers, under_others_do};
    use super::{AfterCheck, Checked, PlanHolds, after_check, checked_flow, plan_holds, refreshed_refused, release_done};
    use super::{held_by, line_moved_in, older_writes};

    /// A submission saw the fence at 5, then waited (for writers, a settle):
    /// the copy of the submission before it (done at 8) has run by its
    /// refreshes. The look just before them lets the bytes go, and counts
    /// it; with only the first look they were held (a frame-late skin).
    #[test]
    fn the_fence_is_looked_at_again_before_the_refreshes() {
        use super::{FENCE_LOOKS, fence_before_refreshes, fence_seen_for_tests, from_writers_held};
        // (Taken whole: counted per mark, by `Shadow::resend_ahead`; the
        // switch is off in tests, so `fence_let_go` counts nothing here.)
        use std::sync::atomic::Ordering;
        let _fence = super::fence_test_lock();
        let at = 0x7ff0_0000_0000usize;
        fence_seen_for_tests(5);
        assert_eq!(from_writers_held(8, 3, at, at + 0x100, 77, u64::MAX - 1), Some(0), "the first look holds them");
        let (looks, moved) = (FENCE_LOOKS[0].load(Ordering::Relaxed), FENCE_LOOKS[1].load(Ordering::Relaxed));
        fence_before_refreshes(10);
        assert!(FENCE_LOOKS[0].load(Ordering::Relaxed) > looks && FENCE_LOOKS[1].load(Ordering::Relaxed) > moved);
        assert_eq!(from_writers_held(8, 3, at, at + 0x100, 77, u64::MAX - 2), None, "let go after the wait");
        fence_seen_for_tests(0);
    }

    /// The diagnostic: a piece sent under writer flight 5 is hashed again
    /// once flight 5 has landed (the first landing: changed), and once no
    /// flight writes it (later flight 6 changed it again); one whose writer
    /// lands without a change is the same at both steps; none is looked at
    /// while its flight is in the line or being landed.
    #[test]
    fn sent_under_others_is_compared_after_the_landing() {
        use super::{SENT_UNDER, SENT_UNDER_N, check_sent_under, hash_sent_under, note_sent_under};
        use std::sync::atomic::Ordering;
        let mut title = vec![0u8; 0x4000];
        let at = title.as_ptr() as usize;
        let span = (at as u64, 0x4000u64);
        let w = |copy: u64, a: usize, e: usize| CopyWrites { copy, span, ranges: vec![(a, e)] };
        let (r1, r2) = ((at + 0x100, at + 0x200), (at + 0x1000, at + 0x1100));
        let air = vec![w(901, r1.0, r1.1), w(902, r2.0, r2.1)];
        let flights = vec![(5u64, vec![(901u64, vec![r1]), (902, vec![r2])]), (6, vec![(901, vec![r1])])];
        let n = |i: usize| SENT_UNDER_N[i].load(Ordering::Relaxed);
        let before: Vec<u64> = (0..10).map(n).collect();
        note_sent_under(&air, &flights, &[(900, span, at, at + 0x4000)]);
        // Not hashed before the send: nothing is compared.
        check_sent_under(&[], &Vec::new(), u64::MAX);
        assert_eq!(n(7), before[7]);
        hash_sent_under();
        let ours = || SENT_UNDER.lock().unwrap().iter().filter(|p| p.writer == 901 || p.writer == 902).map(|p| (p.writer, p.first)).collect::<Vec<_>>();
        assert_eq!(ours(), vec![(901, 6), (902, 5)], "the newest flight of each writer at the decision");
        // Flight 5 being landed: nothing is looked at.
        title[0x1050] = 1;
        check_sent_under(&air, &flights[1..].to_vec(), 5);
        assert_eq!(n(6), before[6]);
        title[0x1050] = 0;
        // 5 and 6 landed for 902 (unchanged); 901's newest (6) still flies.
        title[0x150] = 7;
        check_sent_under(&[w(901, r1.0, r1.1)], &vec![(6, vec![(901, vec![r1])])], u64::MAX);
        assert_eq!(n(7), before[7] + 1, "902 the same at its first landing");
        assert_eq!(n(3), before[3] + 1, "902 the same in the end");
        assert_eq!(ours(), vec![(901, 6)]);
        // 6 lands: 901 changed at its first landing; then nothing flies.
        check_sent_under(&[], &Vec::new(), u64::MAX);
        assert_eq!(n(6), before[6] + 1);
        assert_eq!(n(1), before[1] + 1);
        assert!(ours().is_empty());
        // A writer only being landed at the decision (first 0): looked at
        // once nothing is being landed, not before.
        note_sent_under(&[w(903, r1.0, r1.1)], &Vec::new(), &[(900, span, at, at + 0x4000)]);
        hash_sent_under();
        let firsts = || SENT_UNDER.lock().unwrap().iter().filter(|p| p.writer == 903).map(|p| p.first).collect::<Vec<_>>();
        assert_eq!(firsts(), vec![0]);
        let same = n(7);
        check_sent_under(&[], &Vec::new(), 3);
        assert_eq!((n(7), firsts().len()), (same, 1), "its landing may not be merged yet: waits");
        check_sent_under(&[], &Vec::new(), u64::MAX);
        assert!(firsts().is_empty());
        drop(title);
    }

    /// The floor is read after the line, never before: a flight the relay
    /// takes out of the line just as the line is looked at (it is then in
    /// neither the line nor a floor read first) holds the bytes.
    #[test]
    fn the_floor_is_read_after_the_line() {
        use super::line_then_floor;
        use std::cell::Cell;
        let (floor, line) = (Cell::new(u64::MAX), Cell::new(vec![5u64]));
        // The relay drains flight 5 the moment the line is looked at.
        let drain = || {
            line.set(Vec::new());
            floor.set(5);
        };
        let mut cache = (u64::MAX, Vec::new());
        let read = line_then_floor(
            &mut cache,
            9,
            || {
                drain();
                (line.take().into_iter().map(|n| (n, 2, vec![(0x1000, 0x2000)])).collect(), floor.get())
            },
            || panic!("a miss reads the floor with the line"),
        );
        assert_eq!(read, 5, "the drained flight is in the floor read after the line");
        assert!(super::older_writes(&cache.1, read, 7, 0x1000, 0x2000, 1));
        // A hit: the floor as it is now.
        floor.set(u64::MAX);
        assert_eq!(line_then_floor(&mut cache, 9, || panic!("a hit does not build"), || floor.get()), u64::MAX);
    }

    /// A window's bytes copied in on the card ahead of submission 7, done at
    /// fence value 10, are left alone by refreshes until the fence has
    /// reached 10 (the copy ran, the draws that read them are done), and
    /// while a flight from before 7 writes them through another copy (in the
    /// line, or being landed: the floor). The writer redeclared by 7 and
    /// later (and by the submission being prepared, which is not in the
    /// line) does not hold them: the mark clears.
    #[test]
    fn a_mark_holds_for_its_copy_and_older_flights_only() {
        assert_eq!(held_by(10, 9, || panic!("the fence decides first")), Some(0));
        assert_eq!(held_by(10, 10, || true), Some(1));
        assert_eq!(held_by(10, 11, || false), None);
        let b = 2;
        let r = || vec![(0x1000, 0x2910)];
        let redeclared = [(7, b, r()), (8, b, r()), (9, b, r())];
        assert!(!older_writes(&redeclared, u64::MAX, 7, 0x1000, 0x2910, 1), "B written every submission from 7 on: no hold");
        let older = [(6, b, r()), (7, b, r())];
        assert!(older_writes(&older, u64::MAX, 7, 0x1000, 0x2910, 1));
        assert!(!older_writes(&[(6, b, r())], u64::MAX, 7, 0x3000, 0x4000, 1), "beside the bytes");
        assert!(!older_writes(&[(6, 1, r())], u64::MAX, 7, 0x1000, 0x2910, 1), "the window's own flights are its own declared ranges");
        assert!(older_writes(&[], 6, 7, 0x1000, 0x2910, 1), "a flight from before 7 being landed");
        assert!(!older_writes(&[], 7, 7, 0x1000, 0x2910, 1));
        // Several ranges of one flight and copy, joined: found by search.
        let many = [(6, b, vec![(0x100, 0x200), (0x2000, 0x2100), (0x9000, 0x9100)])];
        assert!(older_writes(&many, u64::MAX, 7, 0x20f0, 0x2200, 1));
        assert!(!older_writes(&many, u64::MAX, 7, 0x2100, 0x9000, 1));
    }

    /// A plan made before flights were taken out of the line is made again
    /// (and a second move waits), whatever the stale test said: after a
    /// settle landed writer B (its `pending` gone) the old test
    /// (`Shadow::stale_under_writes`) answers no for a title write inside
    /// B's range. That the plan is right when it is sent rests on the
    /// title-wrote test (`Shadow::title_wrote_in`, tested in the shadow's
    /// tests with `pending` empty); the move only makes the plan again.
    #[test]
    fn a_plan_made_before_a_line_move_is_made_again() {
        use std::cell::Cell;
        // B as cf57fbab's check saw it.
        let pending = Cell::new(true);
        let title_wrote = Cell::new(false);
        let stale_by_pending = || pending.get() && title_wrote.get();
        let moves = Cell::new(7u64);
        let made = moves.get();
        // The title writes the byte; a settle lands B.
        title_wrote.set(true);
        pending.set(false);
        moves.set(moves.get() + 1);
        // cf57fbab: sent, because the stale check is vacuous now.
        assert!(!stale_by_pending(), "the old check says nothing: the hole");
        let holds = plan_holds(made, || moves.get(), stale_by_pending);
        assert_eq!(holds, PlanHolds::Moved);
        assert_eq!(after_check(holds, false), AfterCheck::Again);
        assert_eq!(after_check(holds, true), AfterCheck::Wait(NotOnCard::LineMoved));
        // Nothing moved: the stale answer counts, asked before the line is
        // looked at again (so it was asked of the line the plan saw).
        let order = Cell::new(Vec::new());
        let holds = plan_holds(
            8,
            || {
                let mut o = order.take();
                o.push("moves");
                order.set(o);
                8
            },
            || {
                let mut o = order.take();
                o.push("stale");
                order.set(o);
                true
            },
        );
        assert_eq!(order.take(), ["stale", "moves"]);
        assert_eq!(holds, PlanHolds::Stale);
        assert_eq!(after_check(holds, false), AfterCheck::Wait(NotOnCard::TitleWrote));
        assert_eq!(after_check(plan_holds(8, || 8, || false), false), AfterCheck::Send);
    }

    /// The check's flow: made again after a move, then sent; or nothing under
    /// others any more (no copy, no wait); or a refusal of the new plan; a
    /// second move, or a stale writer, waits. Plans not sent are given back,
    /// each once.
    #[test]
    fn the_check_makes_a_plan_again_once_then_sends_or_waits() {
        use std::cell::{Cell, RefCell};
        let run = |answers: Vec<PlanHolds>, next: Result<Option<u32>, NotOnCard>| {
            let answers = RefCell::new(answers.into_iter());
            let (given_back, replanned) = (RefCell::new(Vec::new()), Cell::new(0));
            let mut next = Some(next);
            let out = checked_flow(
                1u32,
                |_| answers.borrow_mut().next().expect("asked once per plan"),
                || next.take().expect("made again once"),
                |p| given_back.borrow_mut().push(p),
                || replanned.set(replanned.get() + 1),
                || {},
                || 0,
                |_| 0,
                || false,
            );
            (out, given_back.into_inner(), replanned.get())
        };
        assert_eq!(run(vec![PlanHolds::Holds], Ok(Some(2))), (Checked::Send(1), vec![], 0));
        assert_eq!(run(vec![PlanHolds::Moved, PlanHolds::Holds], Ok(Some(2))), (Checked::Send(2), vec![1], 1));
        assert_eq!(run(vec![PlanHolds::Moved], Ok(None)), (Checked::Nothing, vec![1], 1));
        assert_eq!(run(vec![PlanHolds::Moved], Err(NotOnCard::NoList)), (Checked::Wait(NotOnCard::NoList), vec![1], 1));
        assert_eq!(
            run(vec![PlanHolds::Moved, PlanHolds::Moved], Ok(Some(2))),
            (Checked::Wait(NotOnCard::LineMoved), vec![1, 2], 1)
        );
        assert_eq!(
            run(vec![PlanHolds::Moved, PlanHolds::Stale], Ok(Some(2))),
            (Checked::Wait(NotOnCard::TitleWrote), vec![1, 2], 1)
        );
        assert_eq!(run(vec![PlanHolds::Stale], Ok(Some(2))), (Checked::Wait(NotOnCard::TitleWrote), vec![1], 0));
    }

    /// T3 and E1: with `replan_take` the relay's take
    /// does not move the line, its rebuild and a settle without the relay do.
    /// A plan made before a take and checked after the rebuild is made again
    /// (never sent across the landing); the rebuild's bump is what does it.
    #[test]
    fn the_take_does_not_move_the_line_the_rebuild_does() {
        use crate::replan::Bump;
        use std::sync::atomic::{AtomicU64, Ordering};
        let moves_after = |left_out: bool, rebuild_bumps: bool, events: &[Bump]| {
            let counter = AtomicU64::new(7);
            let made = counter.load(Ordering::Acquire);
            for &kind in events {
                if kind == Bump::Rebuild && !rebuild_bumps {
                    continue;
                }
                line_moved_in(&counter, kind, left_out);
            }
            plan_holds(made, || counter.load(Ordering::Acquire), || false)
        };
        // Today (off): the take alone moves the line, the rebuild again.
        assert_eq!(moves_after(false, true, &[Bump::Take]), PlanHolds::Moved);
        assert_eq!(moves_after(false, true, &[Bump::Take, Bump::Rebuild]), PlanHolds::Moved);
        // On: the take alone leaves the plan standing: it is the same plan.
        assert_eq!(moves_after(true, true, &[Bump::Take]), PlanHolds::Holds);
        // On: the plan made across a take is not sent across the landing:
        // the rebuild after it moves the line.
        assert_eq!(moves_after(true, true, &[Bump::Take, Bump::Rebuild]), PlanHolds::Moved);
        assert_eq!(moves_after(true, true, &[Bump::Rebuild]), PlanHolds::Moved);
        // And a settle without the relay (it clears `by_copy`) moves it.
        assert_eq!(moves_after(true, true, &[Bump::Settle]), PlanHolds::Moved);
        // The must-fail: with the rebuild's bump removed too, the plan made
        // across a landing would be sent. The test sees it: Holds is wrong.
        assert_eq!(
            moves_after(true, false, &[Bump::Take, Bump::Rebuild]),
            PlanHolds::Holds,
            "no rebuild bump: the landed plan stands (what must not be)"
        );
        assert_ne!(moves_after(true, false, &[Bump::Take, Bump::Rebuild]), moves_after(true, true, &[Bump::Take, Bump::Rebuild]));
    }

    /// The rebuild of the line after a landing and the settle without the
    /// relay keep their bump in the code (a source pin: take them out and
    /// this fails, as the must-fail of the test above says it should), and
    /// the take's goes through [`line_moved`]'s `replan_take` check.
    #[test]
    fn the_rebuild_and_the_settle_still_move_the_line_in_the_code() {
        let source = include_str!("host.rs");
        let call = |kind: &str| format!("line_moved(crate::replan::{}::{kind})", "Bump");
        assert_eq!(source.matches(&call("Rebuild")).count(), 1, "the relay's rebuild");
        assert_eq!(source.matches(&call("Settle")).count(), 1, "the settle without the relay");
        assert_eq!(source.matches(&call("Take")).count(), 1, "the relay's take");
        assert_eq!(source.matches(&format!("{}()", "line_moved")).count(), 0, "no bump without a kind");
    }

    /// Off pins today's: every kind of move counts when `replan_take` is 0.
    #[test]
    fn replan_take_off_moves_the_line_at_every_kind() {
        use crate::replan::Bump;
        use std::sync::atomic::Ordering;
        let counter = std::sync::atomic::AtomicU64::new(0);
        for kind in [Bump::Take, Bump::Rebuild, Bump::Settle] {
            assert!(line_moved_in(&counter, kind, false));
        }
        assert_eq!(counter.load(Ordering::Acquire), 3);
        assert!(!line_moved_in(&counter, Bump::Take, true));
        assert_eq!(counter.load(Ordering::Acquire), 3);
    }

    /// `SENT_UNDER_N[10]`: a take alone, which
    /// `replan_take` leaves out of the line's moves, is still counted as
    /// "flights taken since the decision". Must fail without [`LINE_TAKEN`]:
    /// the moves are equal then and the slot reads 0.
    #[test]
    fn a_take_left_out_of_the_moves_is_still_counted_by_the_sent_under_count() {
        use super::{LINE_MOVES, LINE_TAKEN, SENT_UNDER, SENT_UNDER_N, line_moved, hash_sent_under, note_sent_under, CopyWrites};
        use crate::replan::Bump;
        use std::sync::atomic::Ordering;
        let title = vec![0u8; 0x1000];
        let at = title.as_ptr() as usize;
        let span = (at as u64, 0x1000u64);
        let air = vec![CopyWrites { copy: 931, span, ranges: vec![(at + 0x100, at + 0x200)] }];
        let flights = vec![(5u64, vec![(931u64, vec![(at + 0x100, at + 0x200)])])];
        let n = || SENT_UNDER_N[10].load(Ordering::Relaxed);
        let was = crate::perf::REPLAN_TAKE.on();
        crate::perf::REPLAN_TAKE.set("1").unwrap();
        note_sent_under(&air, &flights, &[(930, span, at, at + 0x1000)]);
        let (moves, taken, counted) = (LINE_MOVES.load(Ordering::Acquire), LINE_TAKEN.load(Ordering::Acquire), n());
        line_moved(Bump::Take);
        let (moves_now, taken_now) = (LINE_MOVES.load(Ordering::Acquire), LINE_TAKEN.load(Ordering::Acquire));
        hash_sent_under();
        crate::perf::REPLAN_TAKE.set(if was { "1" } else { "0" }).unwrap();
        SENT_UNDER.lock().unwrap().retain(|p| p.writer != 931);
        assert_eq!(moves_now, moves, "the take is left out of the moves");
        assert_eq!(taken_now, taken + 1);
        assert_eq!(n(), counted + 1, "and still counted as flights taken since the decision");
    }

    /// T2: the
    /// order is `holds, unused, replanned, m0, ask, plan`, and if the new
    /// plan's moves are not m0 (a landing rebuilt between m0 and the plan's
    /// look at the line: in neither the asking nor the plan) one more `ask`
    /// before the check (`holds`). With no new plan, no asking and no m0. The
    /// stale-under-flights test is redone only for a plan to be sent after
    /// an asking made again; true waits.
    #[test]
    fn the_check_reads_m0_asks_makes_the_plan_and_asks_again_if_the_line_moves() {
        use std::cell::RefCell;
        let flow = |answers: Vec<PlanHolds>, next: Result<Option<u64>, NotOnCard>, next_moves: u64, stale: bool| {
            let events = RefCell::new(Vec::<&str>::new());
            let mut answers = answers.into_iter();
            let mut next = Some(next);
            let out = checked_flow(
                1u64,
                |_| {
                    events.borrow_mut().push("holds");
                    answers.next().expect("asked once per plan")
                },
                || {
                    events.borrow_mut().push("plan");
                    next.take().expect("made again once").map(|p| p.map(|_| next_moves))
                },
                |_| events.borrow_mut().push("unused"),
                || events.borrow_mut().push("replanned"),
                || events.borrow_mut().push("ask"),
                || {
                    events.borrow_mut().push("m0");
                    5
                },
                |moves| *moves,
                || {
                    events.borrow_mut().push("stale");
                    stale
                },
            );
            (out, events.into_inner())
        };
        // Nothing moved between m0 and the plan: one asking, before the plan.
        let (out, events) = flow(vec![PlanHolds::Moved, PlanHolds::Holds], Ok(Some(0)), 5, false);
        assert_eq!(out, Checked::Send(5));
        assert_eq!(events, ["holds", "unused", "replanned", "m0", "ask", "plan", "holds", "stale"]);
        // A landing was rebuilt after m0, before the plan: asked again, before the check.
        let (out, events) = flow(vec![PlanHolds::Moved, PlanHolds::Holds], Ok(Some(0)), 6, false);
        assert_eq!(out, Checked::Send(6));
        assert_eq!(events, ["holds", "unused", "replanned", "m0", "ask", "plan", "ask", "holds", "stale"]);
        // The stale test after an asking made again: true waits for the writers.
        let (out, events) = flow(vec![PlanHolds::Moved, PlanHolds::Holds], Ok(Some(0)), 6, true);
        assert_eq!(out, Checked::Wait(NotOnCard::TitleWrote));
        assert!(events.contains(&"stale"));
        assert_eq!(events.iter().filter(|e| **e == "unused").count(), 2, "both plans given back");
        // No plan made again, no asking, no m0, no stale test (the first plan is the submission's).
        assert_eq!(flow(vec![PlanHolds::Holds], Ok(Some(0)), 5, true).1, ["holds"]);
        assert_eq!(flow(vec![PlanHolds::Stale], Ok(Some(0)), 5, false).1, ["holds", "unused"]);
        // One asking (and no stale test), whatever the new plan found.
        assert_eq!(flow(vec![PlanHolds::Moved], Ok(None), 5, false).1, ["holds", "unused", "replanned", "m0", "ask", "plan"]);
        assert_eq!(flow(vec![PlanHolds::Moved], Err(NotOnCard::NoList), 5, false).1, ["holds", "unused", "replanned", "m0", "ask", "plan"]);
        let (out, events) = flow(vec![PlanHolds::Moved, PlanHolds::Moved], Ok(Some(0)), 6, false);
        assert_eq!(out, Checked::Wait(NotOnCard::LineMoved), "the bound of two plans is today's");
        assert_eq!(events.iter().filter(|e| **e == "ask").count(), 2, "the asking and the one after the move");
        assert!(!events.contains(&"stale"), "a plan that waits is not asked of the title");
        // The author's third (T5), which today's code passes too: a new plan
        // the title wrote under waits at every setting.
        let (out, _) = flow(vec![PlanHolds::Moved, PlanHolds::Stale], Ok(Some(0)), 5, false);
        assert_eq!(out, Checked::Wait(NotOnCard::TitleWrote));
    }

    /// Pooled lists let go of the copies they held once the card is done
    /// with them, used again or not; those still on the card keep theirs.
    #[test]
    fn pooled_lists_let_go_of_copies_by_fence_value() {
        let held = std::sync::Arc::new(());
        let mut pool: Vec<(u64, (), Vec<std::sync::Arc<()>>)> =
            vec![(3, (), vec![held.clone(), held.clone()]), (5, (), vec![held.clone()]), (0, (), Vec::new())];
        assert_eq!(std::sync::Arc::strong_count(&held), 4);
        release_done(&mut pool, 2);
        assert_eq!(std::sync::Arc::strong_count(&held), 4);
        release_done(&mut pool, 3);
        assert_eq!(std::sync::Arc::strong_count(&held), 2);
        assert_eq!(pool.len(), 3, "the lists stay pooled");
        release_done(&mut pool, 9);
        assert_eq!(std::sync::Arc::strong_count(&held), 1);
    }

    /// A refreshed copy the card cannot serve: picked views on, or shaders
    /// write it; each named and counted on the line. One in the PC's memory
    /// is served (the game's windows outside buffers are).
    #[test]
    fn refreshed_copies_the_card_cannot_serve_are_named() {
        assert_eq!(refreshed_refused(false, false), None);
        assert_eq!(refreshed_refused(true, false), Some(NotOnCard::Picked));
        assert_eq!(refreshed_refused(false, true), Some(NotOnCard::RefreshedWritten));
        let said: Vec<&str> = NotOnCard::ALL.iter().map(|w| w.says()).collect();
        assert!(!said.iter().any(|s| s.contains("system memory")), "no blanket refusal of copies in the PC's memory");
        for new in ["views picked from the heap", "flights landed after the plan, again"] {
            assert!(said.contains(&new), "{new}");
        }
        let mut unique = said.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), said.len());
    }

    /// Run 065523's shape: a 4 MB vertex buffer's copy (#219) refreshed from
    /// a view to its end over two 6.4 KB buffers inside it that dispatches
    /// write (#1265 whole, #35 in part), and a third (#58) that begins ahead
    /// of the refresh: one copy on the card per writer, from where the
    /// refresh, the buffer and what was declared all hold, by address.
    #[test]
    fn card_refs_copy_each_writers_declared_bytes_inside_the_refresh() {
        let a = (0x98bc0_0000u64, 0x40_0000u64);
        let from = 0x98be7_0000usize;
        let to = (a.0 + a.1) as usize;
        let by = vec![
            CopyWrites { copy: 1265, span: (0x98be7_4680, 0x1910), ranges: vec![(0x98be7_4680, 0x98be7_4680 + 0x1910)] },
            CopyWrites { copy: 35, span: (0x98be7_1460, 0x1910), ranges: vec![(0x98be7_1500, 0x98be7_1600), (0x98be7_2000, 0x98be7_2100)] },
            CopyWrites { copy: 58, span: (0x98be6_f000, 0x1910), ranges: vec![(0x98be6_f000, 0x98be6_f000 + 0x1910)] },
            // Elsewhere: nothing of it.
            CopyWrites { copy: 7, span: (0x1000, 0x1000), ranges: vec![(0x1000, 0x2000)] },
        ];
        let refs = card_refs(&by, 219, a, from, to).unwrap();
        assert_eq!(
            refs,
            vec![
                // #58 cut to the refresh's start.
                CardRef { writer: 58, at: 0x98be7_0000, len: 0x98be6_f000 + 0x1910 - 0x98be7_0000 },
                CardRef { writer: 35, at: 0x98be7_1500, len: 0x100 },
                CardRef { writer: 35, at: 0x98be7_2000, len: 0x100 },
                CardRef { writer: 1265, at: 0x98be7_4680, len: 0x1910 },
            ]
        );
        // A refresh that ends inside #1265: cut there too.
        let refs = card_refs(&by, 219, a, 0x98be7_4000, 0x98be7_5000).unwrap();
        assert_eq!(refs, vec![CardRef { writer: 1265, at: 0x98be7_4680, len: 0x5000 - 0x4680 }]);
        // A refresh past the refreshed copy's end is cut to the copy.
        let refs = card_refs(&by, 219, (0x98be7_4000, 0x1000), 0x98be7_4000, 0x98be8_0000).unwrap();
        assert_eq!(refs, vec![CardRef { writer: 1265, at: 0x98be7_4680, len: 0x5000 - 0x4680 }]);
    }

    /// Nothing to copy: nothing in the air, or only the refreshed copy's own
    /// flights write it (the refresh leaves that alone), or bytes beside it.
    #[test]
    fn card_refs_nothing_without_another_copys_writes() {
        assert_eq!(card_refs(&[], 2, (0x1000, 0x1000), 0x1000, 0x2000), Ok(vec![]));
        let own = vec![CopyWrites { copy: 2, span: (0x1000, 0x1000), ranges: vec![(0x1000, 0x2000)] }];
        assert_eq!(card_refs(&own, 2, (0x1000, 0x1000), 0x1000, 0x2000), Ok(vec![]));
        let beside = vec![CopyWrites { copy: 3, span: (0x2000, 0x1000), ranges: vec![(0x2000, 0x3000)] }];
        assert_eq!(card_refs(&beside, 2, (0x1000, 0x1000), 0x1000, 0x2000), Ok(vec![]));
    }

    /// Two copies over the same bytes: refused (the later one's buffer need
    /// not hold the earlier one's bytes), whichever came first; over bytes of
    /// their own each is copied. Texels copied back, the refreshed copy's own
    /// flights over a writer's bytes, a writer's range outside its copy:
    /// refused, each named.
    #[test]
    fn card_refs_refuse_what_the_card_cannot_serve() {
        let span = (0x1_0000u64, 0x1_0000u64);
        let w = |copy: u64, from: usize, to: usize| CopyWrites { copy, span: (0x1_0000, 0x1_0000), ranges: vec![(from, to)] };
        let two = vec![w(3, 0x1_1000, 0x1_2000), w(4, 0x1_1800, 0x1_2800)];
        assert_eq!(card_refs(&two, 2, span, 0x1_0000, 0x2_0000), Err(NotOnCard::TwoCopies));
        let two = vec![w(4, 0x1_1800, 0x1_2800), w(3, 0x1_1000, 0x1_2000)];
        assert_eq!(card_refs(&two, 2, span, 0x1_0000, 0x2_0000), Err(NotOnCard::TwoCopies));
        // Same bytes, but the refresh holds only one's: served.
        assert_eq!(
            card_refs(&two, 2, span, 0x1_2000, 0x1_3000),
            Ok(vec![CardRef { writer: 4, at: 0x1_2000, len: 0x800 }])
        );
        let apart = vec![w(4, 0x1_3000, 0x1_4000), w(3, 0x1_1000, 0x1_2000)];
        assert_eq!(
            card_refs(&apart, 2, span, 0x1_0000, 0x2_0000),
            Ok(vec![CardRef { writer: 3, at: 0x1_1000, len: 0x1000 }, CardRef { writer: 4, at: 0x1_3000, len: 0x1000 }])
        );
        let texels = vec![w(3, 0x1_1000, 0x1_2000), CopyWrites { copy: 0, span: (0, 0), ranges: vec![(0x1_5000, 0x1_5100)] }];
        assert_eq!(card_refs(&texels, 2, span, 0x1_0000, 0x2_0000), Err(NotOnCard::Texels));
        let own = vec![w(3, 0x1_1000, 0x1_2000), w(2, 0x1_1f00, 0x1_3000)];
        assert_eq!(card_refs(&own, 2, span, 0x1_0000, 0x2_0000), Err(NotOnCard::OwnWrites));
        // Own writes beside the writer's: served.
        let own = vec![w(3, 0x1_1000, 0x1_2000), w(2, 0x1_2000, 0x1_3000)];
        assert_eq!(card_refs(&own, 2, span, 0x1_0000, 0x2_0000), Ok(vec![CardRef { writer: 3, at: 0x1_1000, len: 0x1000 }]));
        let outside = vec![CopyWrites { copy: 3, span: (0x1_1000, 0x100), ranges: vec![(0x1_1000, 0x1_1200)] }];
        assert_eq!(card_refs(&outside, 2, span, 0x1_0000, 0x2_0000), Err(NotOnCard::Outside));
    }

    /// Off (unset or anything other than 1 or 2): the plan is never made and
    /// the decision is the old one: the wait with
    /// `VICTORY_REFRESH_WAITS_WRITERS=1`, else nothing; and submissions are
    /// looked at as before. `1`: PR #7 card copies; `2`: PR #7 + cap-512 fix.
    #[test]
    fn from_writers_off_keeps_the_old_decision() {
        assert_eq!(parse_refresh_from_writers(None), 0);
        assert_eq!(parse_refresh_from_writers(Some("0")), 0);
        assert_eq!(parse_refresh_from_writers(Some(" 1 ")), 1);
        assert_eq!(parse_refresh_from_writers(Some("2")), 2);
        assert_eq!(parse_refresh_from_writers(Some("yes")), 0);
        let never = || -> Result<u32, NotOnCard> { panic!("planned with the switch off") };
        for found in [false, true] {
            for waits in [false, true] {
                let did = under_others_do(found, waits, false, never);
                assert_eq!(did, if found && waits { UnderOthersDo::Wait(None) } else { UnderOthersDo::Nothing });
                for counted in [false, true] {
                    let from_writers = false;
                    assert_eq!(looks_under_others(waits || from_writers, counted), looks_under_others(waits, counted));
                }
            }
        }
        assert_eq!(under_others_do(true, false, true, || Ok(7)), UnderOthersDo::Card(7));
        assert_eq!(under_others_do(true, false, true, || Err::<u32, _>(NotOnCard::TwoCopies)), UnderOthersDo::Wait(Some(NotOnCard::TwoCopies)));
        assert_eq!(under_others_do(false, true, true, || -> Result<u32, NotOnCard> { panic!("nothing found") }), UnderOthersDo::Nothing);
    }

    /// [`PLANNED_AHEAD`] holds `[at, at + len)` for the planned destination copy
    /// during submission preparation and releases cleanly once cleared/dropped.
    #[test]
    fn planned_ahead_holds_and_clears() {
        let _fence = super::fence_test_lock();
        let at = 0x7ff1_0000_0000usize;
        assert!(super::planned_from_writers_in(99, at, at + 0x1000).is_empty());
        {
            let mut lock = super::PLANNED_AHEAD.lock().unwrap();
            lock.clear();
            lock.push((99, at + 0x100, at + 0x500));
            super::PLANNED_AHEAD_ANY.store(true, std::sync::atomic::Ordering::Release);
        }
        assert_eq!(super::planned_from_writers_in(99, at, at + 0x300), vec![(at + 0x100, at + 0x300)]);
        assert!(super::planned_from_writers_in(100, at, at + 0x1000).is_empty());
        let mut guard = super::PlannedAheadGuard(true);
        guard.clear();
        assert!(super::planned_from_writers_in(99, at, at + 0x1000).is_empty());
    }

    /// With `VICTORY_READBACK_PENDING=1` a texture read-back still in the air
    /// holds back a later CPU copy of the title memory it fills, and its
    /// range is the flight's; off, as before, it is not among them (gomeaw's
    /// test from avatarmanz/VIctory#150, picked in notquiteog f99ea56b, run
    /// both ways).
    #[test]
    fn a_late_texture_readback_blocks_a_following_cpu_copy() {
        use super::{INFINITE, WHY_READ, WaitForSingleObject, blocked_by, host, read_backs};
        let Some(host) = host() else {
            eprintln!("no D3D12 device; texture readback dependency not tested");
            return;
        };
        let live = &crate::perf::READBACK_PENDING;
        let launched = live.text();
        for on in [false, true] {
            live.set(if on { "1" } else { "0" }).unwrap();
            let mut title = [0u8; 64];
            let producer = host.new_list().unwrap();
            let (upload, upload_bytes) = host.upload_buffer(512).unwrap();
            let readback = host.read_back_buffer(512).unwrap();
            // SAFETY: the live upload mapping holds 512 bytes; the producer
            // is open and both buffers hold the whole transfer.
            unsafe {
                upload_bytes.write_bytes(0x5a, 512);
                producer.list.CopyBufferRegion(&readback, 0, &upload, 0, 512);
            }
            producer.defer_read_back(readback, title.as_mut_ptr(), [16, 2, 32]);
            producer.close();
            let (submitted, sent) = host.submit(&[&producer], &[], true, None, false).unwrap();
            // SAFETY: the submission lock is held and the event and fence are
            // ours; the test keeps the producer, upload and destination alive.
            unsafe {
                host.fence.SetEventOnCompletion(*submitted, host.event).unwrap();
                WaitForSingleObject(host.event, INFINITE);
            }
            if let Some(plan) = sent.card {
                host.card_done(plan);
            }
            if let Some(own) = sent.own {
                own.landed();
            }
            drop(submitted);
            let consumer = host.new_list().unwrap();
            let mut taken = [0u8; 16];
            consumer.defer_copy(taken.as_mut_ptr(), title[32..].as_ptr(), taken.len());
            let at = title.as_ptr() as usize;
            if on {
                assert_eq!(blocked_by(&sent.texture_back_ranges, &[&consumer], false), Some(WHY_READ));
                assert_eq!(sent.texture_back_ranges, [(at, at + 48)]);
            } else {
                assert!(sent.texture_back_ranges.is_empty(), "as before: read-backs not among them");
                assert_eq!(blocked_by(&sent.texture_back_ranges, &[&consumer], false), None);
            }
            read_backs(&producer);
            assert_eq!(title[..16], [0x5a; 16]);
            assert_eq!(title[16..32], [0; 16]);
            assert_eq!(title[32..48], [0x5a; 16]);
            consumer.close();
        }
        live.set(launched.split(' ').next().unwrap_or("0")).unwrap();
    }

    /// What the line holds per copy: the heap's copy (#1, declared whole by a
    /// flight), a buffer inside it (#2, a range of its own declared), and
    /// texels going back (0).
    fn air() -> (Vec<CopyWrites>, Vec<(usize, usize)>) {
        let by = vec![
            CopyWrites { copy: 1, span: (0x10_0000, 0x10_0000), ranges: vec![(0x10_0000, 0x20_0000)] },
            CopyWrites { copy: 2, span: (0x18_0000, 0x1000), ranges: vec![(0x18_0800, 0x18_0c00)] },
            CopyWrites { copy: 0, span: (0, 0), ranges: vec![(0x40_0000, 0x40_1000)] },
        ];
        let mut written = Vec::new();
        join_ranges(&mut written, by.iter().flat_map(|w| w.ranges.iter().copied()));
        (by, written)
    }

    /// A refresh of a copy over bytes another copy's flight writes is
    /// found, with its bytes and the writer; what a copy's own flights write
    /// is not (the refresh leaves it alone), nor bytes nobody writes, nor a
    /// range that only touches a declared one's end.
    #[test]
    fn refreshes_under_other_copies_writes_are_found() {
        let (by, _) = air();
        // The buffer (#2) refreshed whole: the heap's flight writes all of
        // it, less what #2's own flight writes.
        assert_eq!(under_others(&by, 2, 0x18_0000, 0x18_1000), (0x1000 - 0x400, vec![0]));
        // Only what #2 itself writes: nothing to wait for.
        assert_eq!(under_others(&by, 2, 0x18_0800, 0x18_0c00).0, 0);
        // The heap's copy (#1) refreshed over the buffer: #2 writes 0x400 of
        // it, but #1's own flight declares all of it (the refresh leaves it
        // alone): nothing.
        assert_eq!(under_others(&by, 1, 0x18_0000, 0x18_1000), (0, vec![]));
        // A copy nobody declares, inside the heap: all of it.
        assert_eq!(under_others(&by, 7, 0x1f_f000, 0x20_1000), (0x1000, vec![0]));
        // Outside everything, or only touching an end.
        assert_eq!(under_others(&by, 7, 0x20_0000, 0x30_0000).0, 0);
        assert_eq!(under_others(&by, 7, 0x0f_0000, 0x10_0000).0, 0);
        assert_eq!(under_others(&by, 7, 0x18_0000, 0x18_0000).0, 0);
        // Under texels going back.
        assert_eq!(under_others(&by, 7, 0x40_0800, 0x40_2000), (0x800, vec![2]));
        // Nothing in the air.
        assert_eq!(under_others(&[], 7, 0, usize::MAX).0, 0);
    }

    /// With `VICTORY_REFRESH_WAITS_WRITERS`: a refresh under a flight that
    /// writes through another copy waits until that flight has landed, and
    /// only that long; refreshes under their own copy's flights, or under
    /// nothing in the air, do not wait. The line as `relay_land` keeps it:
    /// after each landing, what the flights still in the air declare.
    #[test]
    fn a_refresh_under_another_copys_flight_waits_for_that_flight() {
        use super::{Declared, Refreshed, add_copy_writes, writers_landed};
        use crate::shadow::Shadow;
        let copy = |start: u64, len: u64| {
            let data: &'static mut [u8] = Vec::leak(vec![0u8; 16]);
            Shadow::unbacked(start, data.as_mut_ptr(), len, false)
        };
        // The title's heap, a buffer inside it, a buffer elsewhere, another
        // buffer inside the heap that no flight writes through.
        let (heap, inner, apart, quiet) = (
            copy(0x1000_0000, 0x100_0000),
            copy(0x1080_0000, 0x1_0000),
            copy(0x2000_0000, 0x1000),
            copy(0x1040_0000, 0x1000),
        );
        // Flights in the order sent: the skinning pass through the heap's
        // copy (declared whole), one through the inner buffer, one through
        // the buffer elsewhere, texels going back into the heap.
        let mut flights: Vec<(Vec<Declared>, Vec<(usize, usize)>)> = vec![
            (vec![(heap.clone(), vec![(0x1000_0000, 0x1100_0000)])], vec![]),
            (vec![(inner.clone(), vec![(0x1080_0000, 0x1080_1000)])], vec![]),
            (vec![(apart.clone(), vec![(0x2000_0000, 0x2000_1000)])], vec![(0x1060_0000, 0x1060_0100)]),
        ];
        let line = |flights: &[(Vec<Declared>, Vec<(usize, usize)>)]| {
            let (mut by, mut written) = (Vec::new(), Vec::new());
            for (back, texture) in flights {
                join_ranges(&mut written, back.iter().flat_map(|(_, r)| r.iter().copied()).chain(texture.iter().copied()));
                add_copy_writes(&mut by, back, texture);
            }
            (by, written)
        };
        let refresh = |shadow: &std::sync::Arc<Shadow>, from: usize, to: usize| -> Refreshed { (shadow.id(), shadow.span(), from, to) };
        let inner_all = [refresh(&inner, 0x1080_0000, 0x1081_0000)];
        let inner_own = [refresh(&inner, 0x1080_0000, 0x1080_1000)];
        let heap_over_inner = [refresh(&heap, 0x1080_0000, 0x1081_0000)];
        let heap_elsewhere = [refresh(&heap, 0x10f0_0000, 0x10f1_0000)];
        let quiet_all = [refresh(&quiet, 0x1040_0000, 0x1040_1000)];
        let apart_all = [refresh(&apart, 0x2000_0000, 0x2000_1000)];
        let heap_under_texels = [refresh(&heap, 0x1060_0000, 0x1060_1000)];
        let waits = |flights: &[(Vec<Declared>, Vec<(usize, usize)>)], r: &[Refreshed]| {
            let (by, written) = line(flights);
            !writers_landed(&by, &written, r)
        };
        // All three in the air.
        assert!(waits(&flights, &inner_all), "the inner buffer under the heap's flight");
        assert!(waits(&flights, &quiet_all), "a copy no flight writes through, inside the heap");
        assert!(!waits(&flights, &inner_own), "only what its own flight writes");
        assert!(!waits(&flights, &heap_elsewhere), "only what its own flight writes");
        assert!(!waits(&flights, &apart_all), "only what its own flight writes");
        // The heap's own flight declares all of it: its refresh leaves the
        // bytes alone (`Shadow::update`), whoever else writes them.
        assert!(!waits(&flights, &heap_over_inner), "under its own flight too");
        assert!(!waits(&flights, &heap_under_texels), "under its own flight too");
        assert!(!waits(&[], &inner_all), "nothing in the air");
        // The heap's flight landed: the inner buffer and the quiet copy go
        // on; the heap's copy now waits for the inner buffer's flight, and
        // for the texels.
        flights.remove(0);
        assert!(!waits(&flights, &inner_all));
        assert!(!waits(&flights, &quiet_all));
        assert!(waits(&flights, &heap_over_inner), "the heap's copy under the inner buffer's flight");
        assert!(waits(&flights, &heap_under_texels), "the heap's copy under texels going back");
        assert!(!waits(&flights, &heap_elsewhere));
        // The inner buffer's flight landed: only the texels are left.
        flights.remove(0);
        assert!(!waits(&flights, &heap_over_inner));
        assert!(waits(&flights, &heap_under_texels));
        flights.remove(0);
        assert!(!waits(&flights, &heap_under_texels));
        // The switch: off unless 1, and live.
        assert!(super::parse_refresh_waits(Some("1")) && super::parse_refresh_waits(Some(" 1 ")));
        assert!(!super::parse_refresh_waits(Some("0")) && !super::parse_refresh_waits(Some("on")));
        assert!(!super::parse_refresh_waits(None));
    }

    /// Flights as the tests give them: per flight its declared writes per
    /// host copy and the title ranges its texels go back to.
    type Flights = [(Vec<super::Declared>, Vec<(usize, usize)>)];

    /// The line as `relay_land` rebuilds it from the flights still in the
    /// air: what they write per copy and all they write.
    fn line_of(flights: &Flights) -> (Vec<CopyWrites>, Vec<(usize, usize)>) {
        let (mut by, mut written) = (Vec::new(), Vec::new());
        for (back, texture) in flights {
            join_ranges(&mut written, back.iter().flat_map(|(_, r)| r.iter().copied()).chain(texture.iter().copied()));
            super::add_copy_writes(&mut by, back, texture);
        }
        (by, written)
    }

    /// Where `relay_wait(WHY_READ, writers_landed)` stops when one flight
    /// lands at a time: the fewest flights from the front whose landing
    /// leaves `writers_landed` true.
    fn wait_ends_after(flights: &Flights, refreshes: &[super::Refreshed]) -> usize {
        (0..=flights.len())
            .find(|&j| {
                let (by, written) = line_of(&flights[j..]);
                super::writers_landed(&by, &written, refreshes)
            })
            .unwrap_or(flights.len())
    }

    fn needed(flights: &Flights, refreshes: &[super::Refreshed]) -> usize {
        let each: Vec<Vec<CopyWrites>> = flights.iter().map(|(back, texture)| super::flight_writes(back, texture)).collect();
        super::flights_to_land(&each, refreshes)
    }

    fn copy_at(start: u64, len: u64) -> std::sync::Arc<crate::shadow::Shadow> {
        let data: &'static mut [u8] = Vec::leak(vec![0u8; 16]);
        crate::shadow::Shadow::unbacked(start, data.as_mut_ptr(), len, false)
    }

    /// The writer wait (`VICTORY_REFRESH_WAITS_WRITERS=1`, relay stage 2)
    /// lands only the flights up to the last one that writes the refreshed
    /// bytes through another copy; those sent after it stay in the air. As
    /// in run 065523: a 4 MB vertex buffer refreshed from a view to its end
    /// (`root_view`: 1.7 MB) over two 6.4 KB buffers inside it that
    /// dispatches write. When the last writer is the last flight, the wait
    /// lands everything, as a settle would: no narrower set exists then.
    #[test]
    fn the_writer_wait_lands_only_up_to_the_last_writer() {
        let big = copy_at(0x9800_0000, 0x40_0000);
        let (w1, w2) = (copy_at(0x983e_0000, 0x1910), copy_at(0x983f_0000, 0x1910));
        let apart = copy_at(0x2000_0000, 0x1000);
        let writes = |c: &std::sync::Arc<crate::shadow::Shadow>| -> (Vec<super::Declared>, Vec<(usize, usize)>) {
            let (start, len) = c.span();
            (vec![(c.clone(), vec![(start as usize, (start + len) as usize)])], vec![])
        };
        let refresh = |c: &std::sync::Arc<crate::shadow::Shadow>, from: usize, to: usize| -> super::Refreshed { (c.id(), c.span(), from, to) };
        // w1, elsewhere, w2, elsewhere, elsewhere.
        let flights = vec![writes(&w1), writes(&apart), writes(&w2), writes(&apart), writes(&apart)];
        let to_end = [refresh(&big, 0x983c_0000, 0x9840_0000)];
        assert_eq!(wait_ends_after(&flights, &to_end), 3);
        assert_eq!(needed(&flights, &to_end), 3, "two flights stay in the air; a settle lands five");
        // Over w1 only: the first flight.
        let over_w1 = [refresh(&big, 0x983e_0000, 0x983e_1000)];
        assert_eq!((wait_ends_after(&flights, &over_w1), needed(&flights, &over_w1)), (1, 1));
        // Over neither: no wait; nor of a writer over its own bytes.
        let elsewhere = [refresh(&big, 0x9800_0000, 0x9810_0000)];
        assert_eq!((wait_ends_after(&flights, &elsewhere), needed(&flights, &elsewhere)), (0, 0));
        let own = [refresh(&w2, 0x983f_0000, 0x983f_1910)];
        assert_eq!(needed(&flights, &own), 0);
        // The last writer sent last: everything lands.
        let last = vec![writes(&apart), writes(&w1), writes(&apart), writes(&w2)];
        assert_eq!((wait_ends_after(&last, &to_end), needed(&last, &to_end)), (4, 4));
        assert_eq!(needed(&[], &to_end), 0);
    }

    /// [`super::flights_to_land`] is exactly where the wait stops, for
    /// every line of up to four flights out of six kinds (the heap's copy
    /// declared whole, a buffer inside it, one elsewhere, texels going
    /// back into the heap, a small buffer inside the inner one, the inner
    /// buffer over part of its range) and refreshes of each copy: the
    /// count on the frame line is the wait as it is, which the diagnostics
    /// leave as it was (same bytes read).
    #[test]
    fn flights_to_land_is_where_the_writer_wait_stops() {
        let heap = copy_at(0x1000_0000, 0x100_0000);
        let inner = copy_at(0x1080_0000, 0x1_0000);
        let apart = copy_at(0x2000_0000, 0x1000);
        let small = copy_at(0x1080_4000, 0x100);
        let kinds: Vec<(Vec<super::Declared>, Vec<(usize, usize)>)> = vec![
            (vec![(heap.clone(), vec![(0x1000_0000, 0x1100_0000)])], vec![]),
            (vec![(inner.clone(), vec![(0x1080_0000, 0x1080_1000)])], vec![]),
            (vec![(apart.clone(), vec![(0x2000_0000, 0x2000_1000)])], vec![]),
            (vec![], vec![(0x1080_0800, 0x1080_0900)]),
            (vec![(small.clone(), vec![(0x1080_4000, 0x1080_4100)])], vec![]),
            (vec![(inner.clone(), vec![(0x1080_8000, 0x1080_9000)]), (apart.clone(), vec![(0x2000_0800, 0x2000_0900)])], vec![]),
        ];
        let refresh = |c: &std::sync::Arc<crate::shadow::Shadow>, from: usize, to: usize| -> super::Refreshed { (c.id(), c.span(), from, to) };
        let sets: Vec<Vec<super::Refreshed>> = vec![
            vec![refresh(&inner, 0x1080_0000, 0x1081_0000)],
            vec![refresh(&heap, 0x1080_0000, 0x1081_0000)],
            vec![refresh(&heap, 0x10f0_0000, 0x1100_0000)],
            vec![refresh(&small, 0x1080_4000, 0x1080_4100)],
            vec![refresh(&apart, 0x2000_0000, 0x2000_1000)],
            vec![refresh(&inner, 0x1080_0000, 0x1080_1000), refresh(&small, 0x1080_4000, 0x1080_4100)],
            vec![refresh(&inner, 0x1080_0400, 0x1080_0c00)],
        ];
        // Every line of up to four flights (kinds in the order sent).
        let mut lines: Vec<Vec<usize>> = vec![Vec::new()];
        let mut longest: Vec<Vec<usize>> = vec![Vec::new()];
        for _ in 0..4 {
            longest = longest.iter().flat_map(|l| (0..kinds.len()).map(move |k| l.iter().copied().chain([k]).collect())).collect();
            lines.extend(longest.iter().cloned());
        }
        let (mut waited, mut short) = (0, 0);
        for picked in &lines {
            let flights: Vec<_> = picked.iter().map(|&k| kinds[k].clone()).collect();
            for r in &sets {
                let stops = wait_ends_after(&flights, r);
                assert_eq!(needed(&flights, r), stops, "line {picked:?}, refreshes {r:x?}");
                waited += usize::from(stops > 0);
                short += usize::from(stops > 0 && stops < flights.len());
            }
        }
        assert_eq!(lines.len(), 1 + 6 + 36 + 216 + 1296);
        // The cases are not all trivial: waits, some ending before the last.
        assert!(waited > 1000 && short > 500, "{waited} waits, {short} before the last flight");
    }

    /// The count per submission: refreshes, bytes, pairs; the quick look
    /// stops at the first.
    #[test]
    fn refreshes_under_others_are_counted_by_pair() {
        let (by, written) = air();
        let refreshes = [
            (2, (0x18_0000, 0x1000), 0x18_0000, 0x18_1000),
            (2, (0x18_0000, 0x1000), 0x18_0000, 0x18_0400),
            (2, (0x18_0000, 0x1000), 0x18_0800, 0x18_0c00),
            (9, (0x40_0000, 0x10_0000), 0x40_0000, 0x40_0100),
            (9, (0x40_0000, 0x10_0000), 0x50_0000, 0x50_0100),
        ];
        let found = refreshes_under_others(&by, &written, refreshes, false);
        assert_eq!(found.refreshes, 3);
        assert_eq!(found.bytes, 0xc00 + 0x400 + 0x100);
        assert_eq!(found.textures, 1);
        assert_eq!(
            found.pairs,
            [((2, (0x18_0000, 0x1000)), (1, (0x10_0000, 0x10_0000)), 2, 0x1000), ((9, (0x40_0000, 0x10_0000)), (0, (0, 0)), 1, 0x100)]
        );
        let first = refreshes_under_others(&by, &written, refreshes, true);
        assert_eq!((first.refreshes, first.bytes), (1, 0xc00));
        // Its own writes only, or nothing in the air: none.
        assert_eq!(refreshes_under_others(&by, &written, [refreshes[2]], false), UnderOthers::default());
        assert_eq!(refreshes_under_others(&[], &[], refreshes, false), UnderOthers::default());
    }

    /// The count of refreshes under other copies' writes is made only when
    /// the wait is on or VICTORY_UNDER_OTHERS_COUNT=1 asks for it, and the
    /// wait happens exactly as before in every case: with the wait on the
    /// submission is looked at as ever; off, no submission waited before
    /// either (the wait needs both a find and the switch).
    #[test]
    fn refreshes_under_others_are_looked_for_only_when_waited_for_or_counted() {
        assert!(!super::parse_under_others_count(None));
        assert!(!super::parse_under_others_count(Some("0")));
        assert!(!super::parse_under_others_count(Some("")));
        assert!(!super::parse_under_others_count(Some("on")));
        assert!(super::parse_under_others_count(Some("1")));
        assert!(super::parse_under_others_count(Some(" 1 ")));
        for waits in [false, true] {
            for counted in [false, true] {
                let looks = super::looks_under_others(waits, counted);
                assert_eq!(looks, waits || counted, "waits {waits} counted {counted}");
                for found in [false, true] {
                    // Before: every submission behind flights was looked at.
                    let waited_before = found && waits;
                    let waited_now = looks && found && waits;
                    assert_eq!(waited_now, waited_before, "waits {waits} counted {counted} found {found}");
                }
            }
        }
        // Unset (as the play launchers leave it): not counted.
        if std::env::var_os("VICTORY_UNDER_OTHERS_COUNT").is_none() {
            assert!(!super::under_others_counted());
        }
    }

    /// Copies join only when both ends continue and the whole does not
    /// overlap itself.
    #[test]
    fn copies_join_only_end_to_end_and_apart() {
        // (destination, source, bytes)
        assert!(continues((1000, 5000, 16), (1016, 5016, 32)));
        assert!(continues((5000, 1000, 16), (5016, 1016, 32)));
        // A gap, or only one side continues.
        assert!(!continues((1000, 5000, 16), (1020, 5016, 32)));
        assert!(!continues((1000, 5000, 16), (1016, 5020, 32)));
        assert!(!continues((1000, 5000, 16), (1000, 5000, 16)));
        // Together they would overlap: the second reads what the first wrote.
        assert!(!continues((1000, 1016, 16), (1016, 1032, 16)));
        assert!(!continues((1016, 1000, 16), (1032, 1016, 16)));
        // They touch without overlapping.
        assert!(continues((1000, 1032, 16), (1016, 1048, 16)));
        assert!(!continues((usize::MAX - 8, 0, 8), (0, 8, 8)));
    }

    /// Ranges are found by what they hold, not by where they start, and a
    /// range that only touches another's end does not touch it.
    #[test]
    fn ranges_touch_where_they_overlap() {
        let mut ranges = Vec::new();
        join_ranges(&mut ranges, [(40, 50), (10, 20), (20, 25), (45, 60), (7, 7)]);
        assert_eq!(ranges, [(10, 25), (40, 60)]);
        join_ranges(&mut ranges, [(25, 40)]);
        assert_eq!(ranges, [(10, 60)]);
        let ranges = [(10usize, 25usize), (40, 60), (100, 101)];
        for (from, to, hit) in [
            (0, 10, false),
            (0, 11, true),
            (24, 25, true),
            (25, 40, false),
            (25, 41, true),
            (59, 200, true),
            (60, 100, false),
            (100, 101, true),
            (101, 500, false),
            (30, 30, false),
            (50, 50, false),
        ] {
            assert_eq!(touches(&ranges, from, to), hit, "{from}..{to}");
        }
        assert!(!touches(&[], 0, usize::MAX));
    }
}

victory_core::launch_var!("VICTORY_JOIN_COPIES", "0", "A title buffer copy that continues the one before it in its list becomes one step with it (1)");

/// Whether a title buffer copy that continues the one recorded before it
/// in its list becomes one step with it (`VICTORY_JOIN_COPIES=1`; off by
/// default).
///
/// Each copy is done at submission through the kernel, which reports a
/// page that is not there instead of faulting (`copy_mapped`), tells the
/// write watch and the guards, and ends the refreshes gathered so far: a
/// call into the kernel for some 480 bytes, 14,042 times a frame in run 86
/// (6.8 MB; "moves 19 ms" with the refreshes' own reads). How many of them
/// continue the one before is counted either way and said on its own line
/// with the frame rate; the switch is worth that many kernel calls.
///
/// Joined, the same bytes move: [`continues`] joins only copies whose
/// ranges, taken together, do not overlap, and nothing is recorded between
/// two steps that follow each other. What differs: a page that is not
/// mapped now fails the joined copy as a whole (it then goes page by page,
/// zeros for what cannot be read, as a single copy does), where before
/// only the copy that held it did.
fn join_copies() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_JOIN_COPIES").is_some_and(|v| v == "1"))
}

/// Since the last frame-rate line: title buffer copies recorded, and those
/// that continue the one before ([`join_copies`]).
static COPIES_JOINED: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Whether the copy `next` (destination, source, bytes) goes on exactly
/// where `last` ended, source and destination both, and the two as one do
/// not overlap (source over destination): then one copy of both moves the
/// bytes the two would move in turn.
fn continues(last: (usize, usize, usize), next: (usize, usize, usize)) -> bool {
    let ((d, s, n), (dst, src, len)) = (last, next);
    let Some(all) = n.checked_add(len) else {
        return false;
    };
    d.checked_add(n) == Some(dst)
        && s.checked_add(n) == Some(src)
        && (d.checked_add(all).is_some_and(|end| end <= s) || s.checked_add(all).is_some_and(|end| end <= d))
}

/// See [`HostList::defer_gpu_write`].
fn declare_once() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_DECLARE_ONCE").map_or(true, |v| v != "0"))
}

/// The ranges the shaders of `runs` may write, per host copy, as declared.
/// One list's lock at a time: a submission may name a list twice.
fn declared_writes(runs: &[&HostList]) -> Vec<Declared> {
    let mut back: Vec<Declared> = Vec::new();
    // Where each copy is in it, and the ranges seen: dispatches declare the
    // same ranges thousands of times a frame.
    let mut places: ByCopy<usize> = ByCopy::default();
    let mut seen = std::collections::HashSet::<(usize, usize, usize), std::hash::BuildHasherDefault<AddressHash>>::default();
    for list in runs {
        for step in &list.deferred().copies {
            if let Step::GpuWrite(shadow, address, len) = step {
                let key = std::sync::Arc::as_ptr(shadow) as usize;
                if !seen.insert((key, *address, *len)) {
                    continue;
                }
                let i = *places.entry(key).or_insert_with(|| {
                    back.push((shadow.clone(), Vec::new()));
                    back.len() - 1
                });
                back[i].1.push((*address, *address + *len));
            }
        }
    }
    back
}

/// The walls trace (`VICTORY_WALLS_TRACE=1` or `2`; off by default): log
/// lines that say what the title's CPU was given while it decided whether
/// the camera is in a room. The values of the small read-backs
/// ([`read_backs`]), the frame's main pass by scissor rectangle with its
/// culling dispatches (`draw.rs`, `walls_census`), the shader-written
/// buffers merged into title memory (`shadow.rs`, `walls_merged`), host
/// copies found stale after their refresh (`shadow.rs`; only with
/// `VICTORY_REFRESH_CHECK=1` as well: it costs about 100 ms a frame), and, in the
/// runtime, the read requests that fail (with 2: every request).
pub(crate) fn walls_trace() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_WALLS_TRACE").is_some_and(|v| v == "1" || v == "2"))
}

/// After `list` has run: the texels its read-backs copied into host
/// buffers of ours go to the title's memory (`HostList::defer_read_back`).
///
/// A submission that is waited for did this itself. One sent ahead
/// ([`late`]) did not, at any stage: the flights' lists were settled
/// without it, so the title read a buffer nobody wrote, as before read-backs
/// were made (the exposure metering's two small float targets, every frame).
fn read_backs(list: &HostList) {
    read_backs_but(list, &[]);
}

/// The texture read-backs of `lists`, landing in this order, that can be
/// left out ([`crate::texback::dropped`], live `texback_dedupe`): per list,
/// one flag per read-back. `told_after(list)`: whether something the title
/// may look at (a bottom-of-pipe write, a fence's value) is put after that
/// list's read-backs land and before the next list's; none is dropped
/// across such a point. `None`: all land, as before.
fn texback_plan(lists: &[&HostList], told_after: impl Fn(&HostList) -> bool) -> Option<Vec<Vec<bool>>> {
    if !crate::perf::texback_dedupe() {
        return None;
    }
    let mut shapes = Vec::new();
    let mut counts = Vec::with_capacity(lists.len());
    for list in lists {
        let deferred = list.deferred();
        counts.push(deferred.texture_backs.len());
        shapes.extend(deferred.texture_backs.iter().map(|back| Some(back.shape())));
        drop(deferred);
        if told_after(list) {
            shapes.push(None);
        }
    }
    if counts.iter().sum::<usize>() < 2 {
        return None;
    }
    let flags = crate::texback::dropped(&shapes);
    let mut flags = shapes.iter().zip(flags).filter_map(|(shape, d)| shape.as_ref().map(|_| d));
    Some(counts.into_iter().map(|n| flags.by_ref().take(n).collect()).collect())
}

/// The read-backs of a flight's lists in `order` ([`read_backs`] each): the
/// flight's bottom-of-pipe writes and fence values are put after all of
/// them, so with `texback_dedupe` a texture read-back a later one in the
/// flight overwrites is left out.
fn read_backs_flight(lists: &[crate::list::Detached], order: &[usize]) {
    let hosts: Vec<&HostList> = order.iter().map(|&i| lists[i].host()).collect();
    let plan = texback_plan(&hosts, |_| false);
    for (n, list) in hosts.into_iter().enumerate() {
        read_backs_but(list, plan.as_ref().map_or(&[][..], |p| &p[n][..]));
    }
}

/// [`read_backs`], leaving out the texture read-backs flagged in `dropped`
/// (none past its end).
fn read_backs_but(list: &HostList, dropped: &[bool]) {
    // Textures shaders wrote that the title reads on the CPU
    // ([`crate::texback`]).
    for (i, back) in list.deferred().texture_backs.iter().enumerate() {
        if !dropped.get(i).copied().unwrap_or(false) {
            crate::texback::land(back);
        }
    }
    for (buffer, at, [row, rows, pitch]) in &list.deferred().backs {
        let mut data = std::ptr::null_mut();
        // SAFETY: a read-back buffer of ours, written by the list that has
        // run; the title's destination holds every row (checked when the
        // copy was recorded).
        unsafe {
            if buffer.Map(0, None, Some(&mut data)).is_ok() && !data.is_null() {
                let from = data.cast::<u8>().cast_const();
                for line in 0..*rows {
                    std::ptr::copy_nonoverlapping(from.add(line * row.next_multiple_of(256)), (*at as *mut u8).add(line * pitch), *row);
                }
                // The walls trace: what the title is handed (one row of at
                // most 24 values: its 5x1 and 1x1 float targets).
                if walls_trace() && *rows == 1 && *row <= 96 {
                    let mut values = [0f32; 24];
                    std::ptr::copy_nonoverlapping(from, values.as_mut_ptr().cast::<u8>(), *row & !3);
                    tracing::info!(
                        frame = crate::frame::current(),
                        to = format_args!("{:#x}", *at),
                        bytes = *row,
                        values = ?&values[..*row / 4],
                        "walls trace: a read-back lands in title memory"
                    );
                }
                buffer.Unmap(0, None);
            }
        }
    }
}

/// After the card ran what declared `back`: what shaders wrote there goes
/// into title memory, and the ranges are done with.
fn hand_back(back: &[Declared]) {
    if crate::shadow::wide_back() {
        // Every range first (the pieces that differ, found on several
        // threads), then the merges, in order, as below.
        let mut work: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)> = Vec::new();
        for (shadow, declared) in back {
            if shadow.carded() {
                continue;
            }
            let mut sorted = declared.clone();
            sorted.sort_unstable();
            let mut spans: Vec<(usize, usize)> = Vec::new();
            for (from, to) in sorted {
                match spans.last_mut() {
                    Some(last) if from <= last.1 => last.1 = last.1.max(to),
                    _ => spans.push((from, to)),
                }
            }
            work.extend(spans.into_iter().map(|(from, to)| (shadow.clone(), from, to)));
        }
        #[cfg(feature = "diagnostics")]
        let scanning = std::time::Instant::now();
        let found = crate::shadow::find_all(&work);
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::BackScanUs, scanning.elapsed().as_micros() as u64);
        for ((shadow, from, to), found) in work.iter().zip(found) {
            let written = shadow.copy_back_with(*from, to - from, Some(found));
            COPY_BACK[1].fetch_add(written as u64, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            crate::copystat::compared(*from, to - from, written);
        }
        for (shadow, declared) in back {
            shadow.copy_back_done(declared);
        }
        return;
    }
    for (shadow, declared) in back {
        if shadow.carded() {
            // Done before (`Host::card_back`).
            shadow.copy_back_done(declared);
            continue;
        }
        // Each byte compared once: the world declares dozens of views
        // of its 174 MB heap that overlap almost entirely, and comparing
        // every one whole was gigabytes a frame (0.3-0.5 s) for the few
        // MB shaders wrote. Only ranges that overlap or touch are
        // joined: what lies between two was not given to shaders (the
        // snapshot does not hold it).
        let mut sorted = declared.clone();
        sorted.sort_unstable();
        let mut spans: Vec<(usize, usize)> = Vec::new();
        for (from, to) in sorted {
            match spans.last_mut() {
                Some(last) if from <= last.1 => last.1 = last.1.max(to),
                _ => spans.push((from, to)),
            }
        }
        for (from, to) in spans {
            let written = shadow.copy_back(from, to - from);
            COPY_BACK[1].fetch_add(written as u64, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            crate::copystat::compared(from, to - from, written);
        }
        shadow.copy_back_done(declared);
    }
}

impl Host {
    /// Whether the host runs mesh shaders at shader model 6.6 (translated
    /// mesh shaders need both); logged once.
    pub(crate) fn mesh_shaders(&self) -> bool {
        static MESH: OnceLock<bool> = OnceLock::new();
        *MESH.get_or_init(|| {
            let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
            let mut model = D3D12_FEATURE_DATA_SHADER_MODEL {
                HighestShaderModel: D3D_SHADER_MODEL_6_6,
            };
            // SAFETY: each query writes its own structure of the given size.
            let ok = unsafe {
                self.device
                    .CheckFeatureSupport(
                        D3D12_FEATURE_D3D12_OPTIONS7,
                        (&raw mut options).cast(),
                        size_of_val(&options) as u32,
                    )
                    .is_ok()
                    && self
                        .device
                        .CheckFeatureSupport(
                            D3D12_FEATURE_SHADER_MODEL,
                            (&raw mut model).cast(),
                            size_of_val(&model) as u32,
                        )
                        .is_ok()
            };
            let mesh = ok
                && options.MeshShaderTier != D3D12_MESH_SHADER_TIER_NOT_SUPPORTED
                && model.HighestShaderModel.0 >= D3D_SHADER_MODEL_6_6.0;
            tracing::info!(mesh, "host mesh shader support");
            mesh
        })
    }

    /// Whether the host GPU supports the depth bounds test; logged once.
    pub(crate) fn depth_bounds(&self) -> bool {
        static BOUNDS: OnceLock<bool> = OnceLock::new();
        *BOUNDS.get_or_init(|| {
            let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS2::default();
            // SAFETY: writes `options` of the given size.
            let ok = unsafe {
                self.device
                    .CheckFeatureSupport(
                        D3D12_FEATURE_D3D12_OPTIONS2,
                        (&raw mut options).cast(),
                        size_of_val(&options) as u32,
                    )
                    .is_ok()
            };
            let supported = ok && options.DepthBoundsTestSupported.as_bool();
            tracing::info!(supported, "host depth bounds support");
            supported
        })
    }

    /// A new list, open for recording.
    pub(crate) fn new_list(&self) -> windows::core::Result<HostList> {
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        let before = private_bytes();
        let list = self.make_list();
        LISTS[0].fetch_add(1, Ordering::Relaxed);
        // (May shrink while a list is made, on another thread's account:
        // added as it is, the sum is what counts.)
        #[cfg(feature = "diagnostics")]
        LISTS[2].fetch_add(private_bytes().wrapping_sub(before), Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        {
            use crate::copystat::{C, add};
            add(C::HostLists, 1);
            add(C::HostListNs, started.elapsed().as_nanos() as u64);
        }
        list
    }

    /// An allocator and a closed list for a prelude.
    fn make_prelude(&self) -> Option<Prelude> {
        // SAFETY: plain object creation.
        let made: windows::core::Result<Prelude> = unsafe {
            (|| {
                let allocator: ID3D12CommandAllocator =
                    self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
                let list: ID3D12GraphicsCommandList =
                    self.device
                        .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
                list.Close()?;
                Ok((allocator, list))
            })()
        };
        LISTS[1].fetch_add(1, Ordering::Relaxed);
        match made {
            Ok(prelude) => Some(prelude),
            Err(e) => {
                tracing::warn!(error = %e, "no host list for a prelude");
                None
            }
        }
    }

    fn make_list(&self) -> windows::core::Result<HostList> {
        // SAFETY: plain object creation.
        unsafe {
            let allocator: ID3D12CommandAllocator = self
                .device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList = self.device.CreateCommandList(
                0,
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                &allocator,
                None,
            )?;
            let prelude = prelude_pool::Slot::new(self);
            #[cfg(feature = "diagnostics")]
            let notes = std::sync::Arc::<Mutex<Vec<Note>>>::default();
            let pipelines = std::sync::Arc::<Mutex<std::collections::BTreeSet<String>>>::default();
            #[cfg(feature = "diagnostics")]
            let indirects = indirects::Shared::default();
            #[cfg(feature = "diagnostics")]
            if dred_on() || dred_light() {
                static NUMBER: AtomicU32 = AtomicU32::new(0);
                let number = NUMBER.fetch_add(1, Ordering::Relaxed);
                name(&list, || format!("victory host list {number}"));
                let mut all = LIST_NOTES.lock().unwrap_or_else(|e| e.into_inner());
                if number.is_multiple_of(256) {
                    all.retain(|_, l| l.0.strong_count() > 0);
                }
                all.insert(
                    number,
                    (
                        std::sync::Arc::downgrade(&notes),
                        std::sync::Arc::downgrade(&pipelines),
                        std::sync::Arc::downgrade(&indirects),
                    ),
                );
            }
            Ok(HostList {
                allocator,
                list,
                deferred: Mutex::default(),
                scratch: Mutex::default(),
                states: Mutex::default(),
                twins: Mutex::default(),
                twins_writing: std::sync::atomic::AtomicBool::new(false),
                prelude,
                pipelines,
                #[cfg(feature = "diagnostics")]
                indirects,
                budget: OnceLock::new(),
                card_budget: OnceLock::new(),
                indirect_args: Mutex::default(),
                batch_args: Mutex::default(),
                coming: Mutex::default(),
                pass_note: crate::passframe::Note::default(),
                epoch: std::sync::atomic::AtomicU64::new(next_epoch()),
                upscale: std::sync::atomic::AtomicU64::new(0),
                hudless: std::sync::atomic::AtomicU64::new(0),
                _alive: Counted::new(),
                #[cfg(feature = "diagnostics")]
                notes,
                #[cfg(feature = "diagnostics")]
                stamps: OnceLock::new(),
            })
        }
    }

    /// The card's clock ([`CARD_CLOCK_US`]), made at the first send.
    fn card_clock(&self) -> Option<&'static CardClock> {
        static CLOCK: OnceLock<Option<CardClock>> = OnceLock::new();
        static WATCH: std::sync::Once = std::sync::Once::new();
        let clock = CLOCK
            .get_or_init(|| {
                // SAFETY: a plain fence on our device.
                let fence = unsafe { self.device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }.ok()?;
                Some(CardClock {
                    fence,
                    state: Mutex::new((0, None)),
                    sent: std::sync::Condvar::new(),
                })
            })
            .as_ref()?;
        WATCH.call_once(|| {
            if let Err(e) = std::thread::Builder::new().name("victory-card-clock".into()).spawn(move || card_clock_watch(clock)) {
                tracing::warn!(error = %e, "no thread for the card's clock: the frame line's idle times stay 0");
            }
        });
        Some(clock)
    }

    /// Lists of ours just went to the queue: the clock's signal goes
    /// behind them, and an idle stretch of the card, if one was under way,
    /// ends here ([`CARD_CLOCK_US`]).
    fn card_sent(&self) {
        let Some(clock) = self.card_clock() else {
            return;
        };
        let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
        state.0 += 1;
        // SAFETY: our queue and the clock's fence.
        let _ = unsafe { self.queue.Signal(&clock.fence, state.0) };
        if let Some((since, worked_then)) = state.1.take() {
            CARD_CLOCK_US[0].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
            CARD_CLOCK_US[1].fetch_add(worked().saturating_sub(worked_then), Ordering::Relaxed);
        }
        drop(state);
        clock.sent.notify_one();
    }

    /// Whether the host has what copies in the card's memory need (three
    /// lists and the compare); made at the first ask. A copy goes to the
    /// card's memory only if it has.
    pub(crate) fn card_ready(&self) -> bool {
        static READY: OnceLock<bool> = OnceLock::new();
        *READY.get_or_init(|| match self.make_card_work() {
            Ok(work) => {
                *CARD_WORK.lock().unwrap_or_else(|e| e.into_inner()) = Some(work);
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "no host copies in the card's memory: the compare could not be made");
                false
            }
        })
    }

    fn make_card_pipeline(&self, batch: bool) -> windows::core::Result<CardPipeline> {
        use windows::Win32::Graphics::Direct3D::D3D_SHADER_MACRO;
        use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
        use windows::Win32::Graphics::Direct3D::ID3DBlob;
        // Built narrow and wide ([`compare_wide`]).
        let compile = |wide: bool| -> windows::core::Result<ID3DBlob> {
            let bit = |on| if on { windows::core::s!("1") } else { windows::core::s!("0") };
            let defines = [
                D3D_SHADER_MACRO { Name: windows::core::s!("WIDE"), Definition: bit(wide) },
                D3D_SHADER_MACRO { Name: windows::core::s!("BATCH"), Definition: bit(batch) },
                D3D_SHADER_MACRO::default(),
            ];
            let mut code: Option<ID3DBlob> = None;
            // SAFETY: the source, names and defines live through the call;
            // the out pointer is ours.
            unsafe {
                D3DCompile(
                    CARD_COMPARE.as_ptr().cast(),
                    CARD_COMPARE.len(),
                    windows::core::s!("card compare"),
                    Some(defines.as_ptr()),
                    None,
                    windows::core::s!("main"),
                    windows::core::s!("cs_5_1"),
                    0,
                    0,
                    &mut code,
                    None,
                )?;
            }
            code.ok_or_else(windows::core::Error::empty)
        };
        let code = compile(false)?;
        let wide_code = compile(true)?;
        // SAFETY: the blobs' own bytes; the root signature is inside the
        // shader (the same in both builds).
        unsafe {
            let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
            let wide_bytes = std::slice::from_raw_parts(wide_code.GetBufferPointer().cast::<u8>(), wide_code.GetBufferSize());
            let root: ID3D12RootSignature = crate::pipeline::create_root_signature(&self.device, bytes, "card compare")?;
            let pso: ID3D12PipelineState = self.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: bytes.as_ptr().cast(),
                    BytecodeLength: bytes.len(),
                },
                ..Default::default()
            })?;
            let pso_wide: ID3D12PipelineState = self.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: wide_bytes.as_ptr().cast(),
                    BytecodeLength: wide_bytes.len(),
                },
                ..Default::default()
            })?;
            name(&pso_wide, || if batch { "card compare, batched wide" } else { "card compare, wide" }.into());
            #[cfg(feature = "diagnostics")]
            name(&pso, || if batch { "card compare, batched" } else { crate::replay::play::COMPARE }.into());
            Ok(CardPipeline { root, pso, pso_wide })
        }
    }

    fn make_card_work(&self) -> windows::core::Result<CardWork> {
        let pipeline = self.make_card_pipeline(false)?;
        let list = || self.make_prelude().ok_or_else(windows::core::Error::empty);
        // One dword per piece, with room for 16 GB of declared ranges.
        const RESULTS: u64 = 1 << 20;
        let (differs, data) = self.shared_buffer(RESULTS).ok_or_else(windows::core::Error::empty)?;
        name(&differs, || "card compare results".into());
        Ok(CardWork {
            sync: vec![list()?],
            check: vec![list()?],
            fetch: list()?,
            pipeline,
            batched: OnceLock::new(),
            differs: (differs, data as usize, RESULTS),
            fetched: None,
            taken: 0,
            out: 0,
            capture: None,
            capture_failed: false,
        })
    }

    /// Before a submission's lists run, for copies in the card's memory
    /// ([`crate::shadow::cards`]): what changed on their CPU side since
    /// the last submission goes to their card side (a list of ours, run
    /// now; the submission's lists follow it on the queue), and the ranges
    /// this submission's shaders may write get a compare to run after its
    /// lists. `None` if there is nothing to do.
    ///
    /// `flown`: the submission is sent ahead with [`relay`]. Its compare
    /// then stores the hashes it makes (see [`flagged_pieces`] and
    /// `relay`).
    /// `picked`: ranges that may be written too, and ranges to look at
    /// (`crate::picked`).
    fn card_before(&self, declared: &[Declared], picked: &crate::picked::Ranges, flown: bool) -> Option<CardPlan> {
        // `prep_split`: the gathering and the recording, each.
        let gathering = crate::prepsplit::sub(crate::prepsplit::sub::CARD_GATHER);
        let (take, order) = self.card_gather(declared, picked)?;
        drop(gathering);
        let _recording = crate::prepsplit::sub(crate::prepsplit::sub::CARD_RECORD);
        self.card_record(take, order, flown)
    }

    /// [`Host::card_before`]'s first part: the copies' ranges declared and
    /// looked at, and what changed on their CPU sides, numbered (with the
    /// relay the order of the queue is held from here, and comes back with
    /// it, until what is taken is on the queue). `None` if there is nothing
    /// to do.
    fn card_gather(
        &self,
        declared: &[Declared],
        picked: &crate::picked::Ranges,
    ) -> Option<(CardTake, Option<std::sync::MutexGuard<'static, u64>>)> {
        use std::sync::Arc;
        if !crate::shadow::cards() {
            return None;
        }
        // The ranges this submission's shaders may write, per copy.
        let declared: Vec<Declared> = declared.iter().filter(|(shadow, _)| shadow.carded()).cloned().collect();
        let declared = if crate::picked::lands() { crate::picked::with(declared, &picked.written) } else { declared };
        // (Of a copy with a declared range here, that says it.)
        let looked: Vec<crate::picked::Range> =
            picked.looked.iter().filter(|l| !declared.iter().any(|(s, _)| Arc::ptr_eq(s, &l.0))).cloned().collect();
        // With the relay: the order of the queue is held from here until
        // what is taken is on the queue, and the taking is numbered.
        let mut order = relay().then(|| QUEUE_ORDER.lock().unwrap_or_else(|e| e.into_inner()));
        let sent_as = match order.as_mut() {
            Some(order) => {
                **order += 1;
                **order
            }
            None => 0,
        };
        let gathering = crate::timeline::span("copies in the card's memory: what changed");
        let dirty = crate::shadow::card_dirty(sent_as);
        gathering.end();
        if declared.is_empty() && dirty.is_empty() && looked.is_empty() {
            return None;
        }
        Some((CardTake { declared, looked, sent_as, dirty, whole: None, own: None }, order))
    }

    /// With [`split_send`]: [`Host::card_gather`], and then on this thread,
    /// before the submission is published, the copies declared for the first
    /// time get their hashes' buffers and the bytes going up are taken as
    /// they are now ([`send::take`]): the next submission's refreshes of the
    /// CPU sides do not reach them. The order of the queue is let go here;
    /// the numbers are given in publishing order, which is the sender's.
    fn card_take(&self, declared: &[Declared], picked: &crate::picked::Ranges) -> Option<CardTake> {
        // `prep_split`: gathered and taken, together.
        let _taking = crate::prepsplit::sub(crate::prepsplit::sub::CARD_TAKE);
        let (mut take, order) = self.card_gather(declared, picked)?;
        // (Not under CARD_WORK's lock, which the thread that sends holds while
        // it records: the work is made once, before any copy is the card's.)
        if !self.card_ready() {
            return None;
        }
        take.whole = Some(self.card_whole(&take.declared, &take.looked, &mut take.dirty));
        let taking = crate::timeline::span("copies in the card's memory: taken");
        take.own = Some(if send::own() { send::take(self, &take.dirty) } else { None });
        taking.end();
        drop(order);
        Some(take)
    }

    /// A copy whose shader writes are declared (or looked at) for the first
    /// time gets its bytes from before, whole: those copies, each also in
    /// `dirty`.
    fn card_whole(
        &self,
        declared: &[Declared],
        looked: &[crate::picked::Range],
        dirty: &mut Vec<(std::sync::Arc<crate::shadow::Shadow>, crate::shadow::DirtyRanges)>,
    ) -> Vec<std::sync::Arc<crate::shadow::Shadow>> {
        use std::sync::Arc;
        let mut whole: Vec<Arc<crate::shadow::Shadow>> = Vec::new();
        for shadow in declared.iter().map(|d| &d.0).chain(looked.iter().map(|l| &l.0)) {
            if shadow.card_make_before(|bytes| {
                // (Stale or not: every hash is made below, in this prelude;
                // a slice of a shared hash buffer is too.)
                let (before, _) = self.title_card_buffer(bytes)?;
                name(&before, || "title buffers on the card, hashes of their pieces".into());
                Some(before)
            }) {
                whole.push(shadow.clone());
                if !dirty.iter().any(|(s, _)| Arc::ptr_eq(s, shadow)) {
                    dirty.push((shadow.clone(), Default::default()));
                }
            }
        }
        whole
    }

    /// [`Host::card_before`]'s second part: the list that sends what was
    /// taken goes to the queue (`order`, if held, is let go once it is
    /// there), and the compare of the declared ranges is recorded. With
    /// [`split_send`] the thread that sends does it, `take` made by
    /// [`Host::card_take`] (its bytes taken already, `order` `None`).
    fn card_record(
        &self,
        take: CardTake,
        order: Option<std::sync::MutexGuard<'static, u64>>,
        flown: bool,
    ) -> Option<CardPlan> {
        use std::sync::Arc;
        let CardTake { declared, looked, sent_as, mut dirty, whole: taken_whole, own: taken_own } = take;
        let mut work = CARD_WORK.lock().unwrap_or_else(|e| e.into_inner());
        let work = work.as_mut()?;
        let batched = crate::perf::CARD_PASS_BATCH.on()
            && work.batched.get_or_init(|| match self.make_card_pipeline(true) {
                Ok(pipeline) => Some(pipeline),
                Err(error) => {
                    tracing::warn!(%error, "could not make the batched card passes; using single-range passes");
                    None
                }
            }).is_some();
        let pipeline = if batched { work.batched.get().and_then(Option::as_ref).unwrap() } else { &work.pipeline };
        // A copy whose shader writes are declared for the first time gets
        // its bytes from before, whole.
        let whole = match taken_whole {
            Some(whole) => whole,
            None => self.card_whole(&declared, &looked, &mut dirty),
        };
        let mut used: Vec<(bool, Prelude)> = Vec::new();
        let mut looks = None;
        // Each byte once, as the copy-back joins the declared ranges. The
        // results go behind those of plans still in the air.
        let mut ranges: Vec<CardRange> = Vec::new();
        let mut at = work.taken;
        // `VICTORY_FLIGHT_CAPTURE`: only for flights whose pieces the copy
        // queue fetches.
        let capturing = flown && flight::on() && !work.capture_failed;
        let capture_now = coarse_ms();
        for (shadow, decl_ranges) in &declared {
            let mut sorted = decl_ranges.clone();
            sorted.sort_unstable();
            let mut spans: Vec<(usize, usize)> = Vec::new();
            for (from, to) in sorted {
                match spans.last_mut() {
                    Some(last) if from <= last.1 => last.1 = last.1.max(to),
                    _ => spans.push((from, to)),
                }
            }
            let twin = shadow.card_sides().is_some_and(|(_, before, _)| before.is_some());
            // In `flight`'s class: every declared piece is compared (no lazy
            // pick), so that none is fetched unhashed.
            let capture_copy = capturing && twin && shadow.capture_wanted(capture_now);
            let lazy_copy = twin && lazy::on(shadow) && !capture_copy;
            let start = shadow.span().0 as usize;
            for (from, to) in spans {
                let Some(span) = shadow.card_span(from, to) else {
                    continue;
                };
                if lazy_copy {
                    // Only what `lazy` picks; the rest is left pending.
                    for (i0, i1) in lazy::select(shadow, &span) {
                        let (lo, hi) = (shadow.card_piece(&span, i0).0, shadow.card_piece(&span, i1 - 1).1);
                        if lo >= hi {
                            continue;
                        }
                        let span = shadow.card_run(lo, hi);
                        let compared = u64::from(at + span.pieces) * 4 <= work.differs.2;
                        ranges.push(CardRange {
                            shadow: shadow.clone(),
                            declared: (start + lo, start + hi),
                            span,
                            at,
                            compared,
                            picked: false,
                            lazy: true,
                            capture: false,
                        });
                        if compared {
                            at += span.pieces;
                        }
                    }
                    continue;
                }
                let compared = twin && u64::from(at + span.pieces) * 4 <= work.differs.2;
                ranges.push(CardRange {
                    shadow: shadow.clone(),
                    declared: (from, to),
                    span,
                    at,
                    compared,
                    picked: false,
                    lazy: false,
                    capture: capture_copy && compared,
                });
                if compared {
                    at += span.pieces;
                }
            }
        }
        // `lazy`: the pieces forced by a send and the sweep's next ones, of
        // the copies declared or sent up here.
        if lazy::min().is_some() {
            let mut copies: Vec<&Arc<crate::shadow::Shadow>> = Vec::new();
            for shadow in declared.iter().map(|d| &d.0).chain(dirty.iter().map(|d| &d.0)) {
                if lazy::on(shadow)
                    && shadow.card_sides().is_some_and(|(_, before, _)| before.is_some())
                    && !copies.iter().any(|s| Arc::ptr_eq(s, shadow))
                {
                    copies.push(shadow);
                }
            }
            for shadow in copies {
                let start = shadow.span().0 as usize;
                for span in lazy::sweep(shadow) {
                    let compared = u64::from(at + span.pieces) * 4 <= work.differs.2;
                    ranges.push(CardRange {
                        shadow: shadow.clone(),
                        declared: (start + span.from as usize, start + span.to as usize),
                        span,
                        at,
                        compared,
                        picked: false,
                        lazy: true,
                        capture: false,
                    });
                    if compared {
                        at += span.pieces;
                    }
                }
            }
        }
        for (shadow, from, len) in &looked {
            let twin = shadow.card_sides().is_some_and(|(_, before, _)| before.is_some());
            if let Some(span) = shadow.card_span(*from, from + len)
                && twin
                && u64::from(at + span.pieces) * 4 <= work.differs.2
            {
                ranges.push(CardRange {
                    shadow: shadow.clone(),
                    declared: (*from, from + len),
                    span,
                    at,
                    compared: true,
                    picked: true,
                    lazy: false,
                    capture: false,
                });
                at += span.pieces;
            }
        }
        work.taken = at;
        // The plan's room for what its compare captures: as many slots as
        // it compares pieces of the class, or what is left.
        let want: u32 = ranges.iter().filter(|r| r.capture).map(|r| r.span.pieces).sum();
        let capture = if want == 0 {
            None
        } else {
            if work.capture.is_none() {
                work.capture = self.make_capture_gear(work.differs.2);
                work.capture_failed = work.capture.is_none();
            }
            let taken = work.capture.as_mut().and_then(|gear| gear.alloc.reserve(want));
            match taken {
                Some(_) => flight::STATS[flight::PLANS].fetch_add(1, Ordering::Relaxed),
                None => flight::STATS[flight::NO_ROOM].fetch_add(1, Ordering::Relaxed),
            };
            taken
        };
        let gear = capture.and_then(|_| work.capture.as_ref());
        let sync_prelude = if !dirty.is_empty() {
            let Some(sync) = work.sync.pop().or_else(|| self.make_prelude()) else {
                fail(format_args!("no host list to bring host copies in the card's memory up to date"));
            };
            Some(sync)
        } else {
            None
        };
        let check_prelude = if ranges.iter().any(|r| r.compared) {
            let Some(check) = work.check.pop().or_else(|| self.make_prelude()) else {
                fail(format_args!("no host list for the compare of host copies in the card's memory"));
            };
            Some(check)
        } else {
            None
        };

        let record_sync = |sync: &Prelude, own: Option<&send::Own>, with_upcheck: bool| -> windows::core::Result<(ID3D12CommandList, Option<upcheck::Looks>)> {
            let (allocator, list) = sync;
            // SAFETY: the list's last run finished; live buffers, and the ranges lie in them.
            unsafe {
                allocator.Reset()?;
                list.Reset(allocator, None)?;
                let looks = with_upcheck.then(|| upcheck::record(self, list, &dirty)).flatten();
                // Every copy first, then one barrier call, then every
                // pass: a wait between each copy and its pass had the
                // card do them one after the other.
                let mut sent = Vec::new();
                let mut transitioned = Vec::new();
                if let Some(own) = own {
                    own.record(self, list, &dirty, |shadow| looks.as_ref().is_some_and(|l| l.hold(shadow)));
                }
                for (shadow, ranges) in &dirty {
                    let Some((staging, before, _)) = shadow.card_sides() else {
                        continue;
                    };
                    if own.is_none() {
                        for &(a, b) in ranges.iter() {
                            list.CopyBufferRegion(&shadow.buffer, a as u64, staging, a as u64, (b - a) as u64);
                        }
                    }
                    let bytes: u64 = ranges.iter().map(|&(a, b)| (b - a) as u64).sum();
                    crate::shadow::CARD_STATS[0].fetch_add(bytes, Ordering::Relaxed);
                    crate::shadow::CARD_STATS[1].fetch_add(ranges.len() as u64, Ordering::Relaxed);
                    #[cfg(feature = "diagnostics")]
                    traffic::moved(traffic::UP, shadow.span(), ranges.iter().copied());
                    if own.is_none() && before.is_some() && !ranges.is_empty() {
                        let raw = shadow.buffer.as_raw();
                        if !transitioned.contains(&raw) {
                            transitioned.push(raw);
                            sent.push(transition(
                                &shadow.buffer,
                                D3D12_RESOURCE_STATE_COPY_DEST,
                                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                            ));
                        }
                    }
                }
                if !sent.is_empty() {
                    list.ResourceBarrier(&sent);
                }
                pipeline.bind(list, &work.differs.0);
                for (shadow, ranges) in &dirty {
                    let (Some((_, Some(before), _)), size) = (shadow.card_sides(), shadow.card_hash_size()) else {
                        continue;
                    };
                    list.SetComputeRootShaderResourceView(1, shadow.buffer.GetGPUVirtualAddress());
                    list.SetComputeRootUnorderedAccessView(2, shadow.card_before_gpu().unwrap_or_else(|| before.GetGPUVirtualAddress()));
                    let joins = rehash_runs() || own.is_some();
                    let runs: Vec<crate::shadow::CardSpan> = if whole.iter().any(|s| Arc::ptr_eq(s, shadow)) {
                        vec![shadow.card_run(0, usize::MAX)]
                    } else {
                        let mut runs: Vec<crate::shadow::CardSpan> = Vec::new();
                        for run in ranges.iter().map(|&(a, b)| shadow.card_run(a, b)) {
                            match runs.last_mut() {
                                Some(last) if joins && (last.first, last.pieces) == (run.first, run.pieces) => last.to = last.to.max(run.to),
                                _ => runs.push(run),
                            }
                        }
                        runs
                    };
                    let runs = if joins { crate::shadow::joined_piece_runs(runs) } else { runs };
                    CARD_PASSES[0].fetch_add(runs.len() as u64, Ordering::Relaxed);
                    CARD_PASSES[1].fetch_add(runs.iter().map(|r| u64::from(r.pieces)).sum::<u64>(), Ordering::Relaxed);
                    // The ring's share of the rehash work, when the count is on.
                    if crate::shadow::l0_ring_count() {
                        let on_ring = runs.iter().filter(|r| shadow.l0_ring_covers(r.from as usize, r.to as usize));
                        let (passes, pieces) =
                            on_ring.map(|r| (1u64, u64::from(shadow.l0_ring_pieces(r.from as usize, r.to as usize)))).fold(
                                (0u64, 0u64),
                                |(a, b), (c, d)| (a + c, b + d),
                            );
                        crate::shadow::l0_ring_add(crate::shadow::ring_stat::HASH_PASSES, passes);
                        crate::shadow::l0_ring_add(crate::shadow::ring_stat::HASH_PIECES, pieces);
                    }
                    for run in runs {
                        card_pass(list, &run, size as u32, 0, 0);
                    }
                }
                list.Close()?;
                Ok((list.cast()?, looks))
            }
        };

        let record_check = |check: &Prelude| -> windows::core::Result<ID3D12CommandList> {
            let (allocator, list) = check;
            // SAFETY: the list's last run finished (its submission was
            // waited for, and it came back after that); live buffers; the
            // compare's own root signature.
            unsafe {
                allocator.Reset()?;
                list.Reset(allocator, None)?;
                // `flight`: the plan's counter cleared, ordered ahead of its
                // passes by the barrier.
                let capture = capture.as_ref().zip(gear);
                if let Some((taken, gear)) = capture {
                    flight::capture_bind(list, gear, &work.differs.0);
                    flight::capture_clear(list, taken);
                }
                // What the submission's shaders wrote, first.
                list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                            pResource: std::mem::ManuallyDrop::new(None),
                        }),
                    },
                }]);
                pipeline.bind(list, &work.differs.0);
                let mut capture_bound = false;
                for group in ranges.chunk_by(|a, b| {
                    batched
                        && std::sync::Arc::ptr_eq(&a.shadow, &b.shadow)
                        && a.picked == b.picked
                        && a.lazy == b.lazy
                        && a.capture == b.capture
                }) {
                    let mut compared = group.iter().filter(|r| r.compared).peekable();
                    let Some(first) = compared.peek() else {
                        continue;
                    };
                    let shadow = &first.shadow;
                    let Some((_, Some(before), _)) = shadow.card_sides() else {
                        continue;
                    };
                    // A copy in `flight`'s class, with room: compared and
                    // captured, a pass per range (not batched).
                    if let Some((taken, gear)) = capture.filter(|_| first.capture) {
                        if !capture_bound {
                            flight::capture_bind(list, gear, &work.differs.0);
                            capture_bound = true;
                        }
                        list.SetComputeRootShaderResourceView(1, shadow.buffer.GetGPUVirtualAddress());
                        list.SetComputeRootUnorderedAccessView(2, before.GetGPUVirtualAddress());
                        let size = shadow.card_hash_size() as u32;
                        for r in compared {
                            flight::capture_pass(list, &r.span, size, r.at, 2, taken);
                            let passes = u64::from(r.span.pieces.div_ceil(D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION));
                            CARD_PASSES[2].fetch_add(passes, Ordering::Relaxed);
                            if crate::shadow::l0_ring_count()
                                && shadow.l0_ring_pieces(r.span.from as usize, r.span.to as usize) > 0
                            {
                                crate::shadow::l0_ring_add(crate::shadow::ring_stat::COMPARE_PASSES, passes);
                            }
                        }
                        continue;
                    }
                    if capture_bound {
                        pipeline.bind(list, &work.differs.0);
                        capture_bound = false;
                    }
                    list.SetComputeRootShaderResourceView(1, shadow.buffer.GetGPUVirtualAddress());
                    list.SetComputeRootUnorderedAccessView(2, shadow.card_before_gpu().unwrap_or_else(|| before.GetGPUVirtualAddress()));
                    // Looked-at ranges keep their hashes for the next declared write.
                    let mode = if first.lazy || flown && !first.picked { 2 } else { 1 };
                    // The ring's share of the compare passes, from the same ranges
                    // (batched, any ring range's group pass count is an upper
                    // bound).
                    let mut ring_passes = 0u64;
                    let mut ring_any = false;
                    if crate::shadow::l0_ring_count() {
                        for r in group.iter().filter(|r| r.compared) {
                            if shadow.l0_ring_pieces(r.span.from as usize, r.span.to as usize) > 0 {
                                ring_any = true;
                                if !batched {
                                    ring_passes += u64::from(
                                        r.span.pieces.div_ceil(D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION),
                                    );
                                }
                            }
                        }
                    }
                    let passes = record_card_passes(
                        list, compared.map(|r| (&r.span, r.at)), shadow.card_hash_size() as u32, mode, batched,
                    );
                    CARD_PASSES[2].fetch_add(passes, Ordering::Relaxed);
                    if ring_any {
                        crate::shadow::l0_ring_add(
                            crate::shadow::ring_stat::COMPARE_PASSES,
                            if batched { passes } else { ring_passes },
                        );
                    }
                }
                list.Close()?;
                list.cast()
            }
        };
        let (own, check_cmd) = if taken_own.is_some() || upcheck::on() || !crate::perf::send_overlap() {
            // Diagnostics path: keep `upcheck::record` before `own.record` on the submitting thread.
            // (With [`split_send`] the bytes were taken before publishing.)
            let own = match taken_own {
                Some(own) => own,
                None => {
                    let taking = crate::timeline::span("copies in the card's memory: taken");
                    let own = if send::own() { send::take(self, &dirty) } else { None };
                    taking.end();
                    own
                }
            };
            if let Some(sync) = sync_prelude {
                let _recording = crate::timeline::span("copies in the card's memory: the list");
                match record_sync(&sync, own.as_ref(), upcheck::on()) {
                    // SAFETY: closed list; live queue.
                    Ok((cmd, recorded_looks)) => {
                        looks = recorded_looks;
                        unsafe { self.queue.ExecuteCommandLists(&[Some(cmd)]) };
                    }
                    Err(e) => fail(format_args!("host copies in the card's memory could not be brought up to date ({e})")),
                }
                used.push((false, sync));
            }
            drop(order);
            let check_cmd = check_prelude.map(|check| {
                let cmd = match record_check(&check) {
                    Ok(list) => list,
                    Err(e) => fail(format_args!("the compare of host copies in the card's memory could not be recorded ({e})")),
                };
                used.push((true, check));
                cmd
            });
            (own, check_cmd)
        } else {
            // Prepare upload buffer layout, then overlap upload copies/scatters
            // with D3D12 recording of both `sync` and `check` command lists.
            let taking = crate::timeline::span("copies in the card's memory: taken");
            let prepared = if send::own() { send::prepare(self, &dirty, true) } else { None };
            let send_jobs = prepared.as_ref().map_or(0, send::Prepared::job_count);
            let sync_idx = sync_prelude.is_some().then_some(0usize);
            let check_idx = check_prelude.is_some().then_some(usize::from(sync_prelude.is_some()));
            let send_base = usize::from(sync_prelude.is_some()) + usize::from(check_prelude.is_some());
            let total_jobs = send_base + send_jobs;
            let sync_res: Mutex<Option<windows::core::Result<ID3D12CommandList>>> = Mutex::new(None);
            let check_res: Mutex<Option<windows::core::Result<ID3D12CommandList>>> = Mutex::new(None);
            let send_end_us = std::sync::atomic::AtomicU64::new(0);
            struct CardJobs<'a, FS, FC> {
                sync: &'a Option<Prelude>,
                check: &'a Option<Prelude>,
                prepared: &'a Option<send::Prepared<'a>>,
                record_sync: FS,
                record_check: FC,
                sync_res: &'a Mutex<Option<windows::core::Result<ID3D12CommandList>>>,
                check_res: &'a Mutex<Option<windows::core::Result<ID3D12CommandList>>>,
                send_end_us: &'a std::sync::atomic::AtomicU64,
                sync_idx: Option<usize>,
                check_idx: Option<usize>,
                send_base: usize,
            }
            // SAFETY: `sync` and `check` are distinct free-threaded D3D12 lists
            // executed by unique job indices; `prepared` fills disjoint upload
            // memory ranges while `record_sync` only reads `memory.buffer` COM handle.
            unsafe impl<FS, FC> Sync for CardJobs<'_, FS, FC> {}
            impl<FS, FC> CardJobs<'_, FS, FC>
            where
                FS: Fn(&Prelude, Option<&send::Own>, bool) -> windows::core::Result<(ID3D12CommandList, Option<upcheck::Looks>)>,
                FC: Fn(&Prelude) -> windows::core::Result<ID3D12CommandList>,
            {
                fn run(&self, i: usize) {
                    if Some(i) == self.sync_idx {
                        if let Some(sync) = self.sync {
                            let res = (self.record_sync)(sync, self.prepared.as_ref().map(send::Prepared::own), false)
                                .map(|(cmd, _)| cmd);
                            *self.sync_res.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
                        }
                    } else if Some(i) == self.check_idx {
                        if let Some(check) = self.check {
                            let res = (self.record_check)(check);
                            *self.check_res.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
                        }
                    } else if let Some(prepared) = self.prepared {
                        prepared.run_job(i - self.send_base);
                        self.send_end_us.fetch_max(prepared.elapsed_us(), Ordering::Relaxed);
                    }
                }
            }
            let jobs = CardJobs {
                sync: &sync_prelude,
                check: &check_prelude,
                prepared: &prepared,
                record_sync,
                record_check,
                sync_res: &sync_res,
                check_res: &check_res,
                send_end_us: &send_end_us,
                sync_idx,
                check_idx,
                send_base,
            };
            if total_jobs > 1 {
                crate::land::each_under(total_jobs, &|i| jobs.run(i));
            } else if total_jobs == 1 {
                jobs.run(0);
            }
            taking.end();
            let recorded_us = send_end_us.into_inner();
            let own = prepared.map(|p| {
                let elapsed = if send_jobs > 0 { recorded_us } else { p.elapsed_us() };
                p.finish(elapsed)
            });
            if let Some(sync) = sync_prelude {
                match sync_res.into_inner().unwrap_or_else(|e| e.into_inner()) {
                    // SAFETY: closed list and all upload bytes flushed before `each_under` returned.
                    Some(Ok(cmd)) => unsafe { self.queue.ExecuteCommandLists(&[Some(cmd)]) },
                    Some(Err(e)) => fail(format_args!("host copies in the card's memory could not be brought up to date ({e})")),
                    None => fail(format_args!("host copies in the card's memory sync list did not run")),
                }
                used.push((false, sync));
            }
            drop(order);
            let check_cmd = check_prelude.map(|check| {
                let cmd = match check_res.into_inner().unwrap_or_else(|e| e.into_inner()) {
                    Some(Ok(list)) => list,
                    Some(Err(e)) => fail(format_args!("the compare of host copies in the card's memory could not be recorded ({e})")),
                    None => fail(format_args!("the compare of host copies in the card's memory did not run")),
                };
                used.push((true, check));
                cmd
            });
            (own, check_cmd)
        };
        let plan = CardPlan {
            ranges,
            check: check_cmd,
            _synced: dirty.into_iter().map(|(shadow, _)| shadow).collect(),
            lists: used,
            sent_as,
            looks,
            sends: own.map(send::Own::memory),
            capture,
        };
        work.out += 1;
        Some(plan)
    }

    /// With [`relay`]: whether the compare's result area is half taken by
    /// plans in the air. It starts from the beginning only when no plan is
    /// out, so the caller lets the flights land first.
    fn card_results_low(&self) -> bool {
        CARD_WORK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|work| u64::from(work.taken) * 8 > work.differs.2)
    }

    /// The plan's submission has run and its results were read
    /// ([`Host::card_back`]): its lists are free for the next plan. Called
    /// when nothing of ours is on the card, so the compare's results start
    /// from the beginning again.
    fn card_done(&self, plan: CardPlan) {
        if let Some(looks) = plan.looks {
            looks.read();
        }
        if let Some(memory) = plan.sends {
            send::give_back(memory);
        }
        let mut work = CARD_WORK.lock().unwrap_or_else(|e| e.into_inner());
        let Some(work) = work.as_mut() else {
            return;
        };
        for (check, list) in plan.lists {
            if check { work.check.push(list) } else { work.sync.push(list) }
        }
        // `flight`: the landing has merged, its slots are free.
        if let (Some(taken), Some(gear)) = (plan.capture, work.capture.as_mut()) {
            gear.alloc.release(taken.id);
        }
        work.out = work.out.saturating_sub(1);
        // With the relay other plans may be on the card, their results
        // not read yet: the area starts again only when none is out.
        if !relay() || work.out == 0 {
            work.taken = 0;
        }
    }

    /// The relay's own list, fence, event for [`Host::relay_card_back`].
    fn make_relay_fetch(&self) -> Option<RelayFetch> {
        // SAFETY: plain object creation.
        let copying = relay_copy().then(|| unsafe {
            (|| -> windows::core::Result<(Prelude, ID3D12CommandQueue)> {
                let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)?;
                let list: ID3D12GraphicsCommandList =
                    self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None)?;
                list.Close()?;
                let queue: ID3D12CommandQueue = self.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_COPY,
                    Priority: D3D12_COMMAND_QUEUE_PRIORITY_HIGH.0,
                    ..Default::default()
                })?;
                Ok(((allocator, list), queue))
            })()
        });
        let (list, queue) = match copying {
            Some(Ok((list, queue))) => (list, Some(queue)),
            Some(Err(e)) => {
                tracing::warn!(error = %e, "no copy queue: what shaders wrote to the card's memory is fetched on the drawing queue");
                (self.make_prelude()?, None)
            }
            None => (self.make_prelude()?, None),
        };
        // (For [`split_send`]: set once, before the first submission could be
        // published; never back.)
        RELAY_FETCH_COPY.store(if queue.is_some() { 1 } else { 2 }, Ordering::Release);
        // SAFETY: plain objects of our own.
        unsafe {
            let fence: ID3D12Fence = self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
            let event = CreateEventW(None, false, false, None).ok()?;
            Some(RelayFetch {
                list,
                queue,
                fence,
                event,
                sent: 0,
                buffer: None,
                suspects: torn::Suspects::default(),
                had: crate::land::Had::default(),
            })
        }
    }

    /// [`relay`], on the thread that lands flights: for the plans of the
    /// flights being landed (the card has run them), the pieces their
    /// compares flagged are fetched, once each, with a list and a wait of
    /// this thread's own, and what shaders wrote in them goes into title
    /// memory (`Shadow::card_merge_relay`). As [`Host::card_back`], but:
    /// no submission lock; a piece flagged under one range of a plan is
    /// fetched under all ([`flagged_pieces`]); the fetch runs behind
    /// whatever was sent meanwhile, so it may bring a later flight's
    /// bytes, which that flight's landing then finds merged already; and
    /// nothing is sent back up. `plans` come with the value signalled behind
    /// their flight. `meanwhile` is called while the fetch is on its way, if
    /// there is one.
    fn relay_card_back(&self, plans: &[(&CardPlan, u64)], fetch: &mut Option<RelayFetch>, meanwhile: &mut dyn FnMut()) {
        use crate::land;
        let gathering = std::time::Instant::now();
        let (differs, gear) = {
            let work = CARD_WORK.lock().unwrap_or_else(|e| e.into_inner());
            let gear = work.as_ref().and_then(|w| w.capture.as_ref());
            (
                work.as_ref().map(|work| (work.differs.1, (work.differs.2 / 4) as usize)),
                gear.map(|g| (g.captured.1, (g.captured.2 / 4) as usize, g.arena.clone())),
            )
        };
        // `flight`: of each piece, the capture to fetch it from.
        let capturing = gear.is_some() && plans.iter().any(|p| p.0.capture.is_some());
        let mut sources = flight::Sources::default();
        let mut class: std::collections::HashSet<torn::Piece> = std::collections::HashSet::new();
        let mut shrinks: Vec<(u64, u32)> = Vec::new();
        let mut pieces: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize, u64)> = Vec::new();
        let mut total = 0u64;
        if let (Some(fetch), Some(first)) = (fetch.as_mut(), plans.iter().map(|p| p.1).min()) {
            fetch.had.landing(first);
        }
        // SAFETY: the mapping of the results. The compares of these plans
        // have run, and their dwords are given to no other plan before these
        // are done with (`card_done`).
        let differs = differs.map(|(differs, dwords)| unsafe { std::slice::from_raw_parts(differs as *const u32, dwords) });
        if let Some(differs) = differs {
            // Pieces caught while a later flight was at them (`torn`).
            let suspects = fetch.as_ref().map(|f| &f.suspects);
            let mut seen = std::collections::HashSet::new();
            for &(plan, behind) in plans {
                plan.picked_found(differs);
                plan.lazy_found(differs);
                let flags: Vec<(usize, u32, bool)> = plan
                    .ranges
                    .iter()
                    .filter(|r| !r.picked)
                    .flat_map(|r| {
                        (0..r.span.pieces).map(move |p| {
                            let flagged = !r.compared || differs.get((r.at + p) as usize).is_none_or(|&d| torn::flagged(d));
                            let wanted = suspects.map_or(flagged, |s| s.wanted((r.shadow.id(), r.span.first + p), flagged));
                            (std::sync::Arc::as_ptr(&r.shadow) as usize, r.span.first + p, wanted)
                        })
                    })
                    .collect();
                let fetched = flagged_pieces(&flags);
                if let Some((captured, dwords, _)) = gear.as_ref().filter(|_| capturing) {
                    // SAFETY: the mapping of the capture's results, as
                    // `differs` (the same dwords, given out with them).
                    let captured = unsafe { std::slice::from_raw_parts(*captured as *const u32, *dwords) };
                    let mut used = 0u32;
                    for r in plan.ranges.iter().filter(|r| !r.picked) {
                        for p in 0..r.span.pieces {
                            let piece = (r.shadow.id(), r.span.first + p);
                            let flagged = !r.compared || differs.get((r.at + p) as usize).is_none_or(|&d| torn::flagged(d));
                            let seen = match plan.capture.filter(|_| r.capture && r.compared) {
                                Some(taken) => match captured.get((r.at + p) as usize).copied().unwrap_or(0) {
                                    0 if flagged => {
                                        flight::STATS[flight::OVERFLOW].fetch_add(1, Ordering::Relaxed);
                                        flight::Seen::Changed
                                    }
                                    0 => flight::Seen::Same,
                                    slot => {
                                        used = used.max(slot.saturating_sub(taken.base));
                                        flight::Seen::Captured(slot - 1)
                                    }
                                },
                                None if flagged => flight::Seen::Changed,
                                None => flight::Seen::Same,
                            };
                            if r.capture {
                                class.insert(piece);
                            }
                            sources.see(piece, plan.sent_as, seen);
                        }
                    }
                    if let Some(taken) = plan.capture {
                        shrinks.push((taken.id, used));
                    }
                }
                for r in plan.ranges.iter().filter(|r| !r.picked) {
                    let copy = std::sync::Arc::as_ptr(&r.shadow) as usize;
                    if upcheck::on() {
                        upcheck::declared(r.shadow.id(), r.span.from as usize, r.span.to as usize);
                    }
                    for p in 0..r.span.pieces {
                        if fetched.binary_search(&(copy, r.span.first + p)).is_err() {
                            continue;
                        }
                        let (lo, hi) = r.shadow.card_piece(&r.span, p);
                        if land_never(&r.shadow, lo, hi) || attr_skipped(&r.shadow, lo, hi) {
                            continue;
                        }
                        if lo < hi && !seen.contains(&(copy, lo, hi)) {
                            let key = (r.shadow.id(), r.shadow.span().0 as usize + lo, hi - lo);
                            if fetch.as_ref().is_some_and(|f| f.had.holds(behind, key)) {
                                land::count(land::stat::HAD, 1);
                                land::count(land::stat::HAD_BYTES, (hi - lo) as u64);
                                if land::skip_on() {
                                    continue;
                                }
                            }
                            if upcheck::on() {
                                upcheck::fetched(r.shadow.id(), lo);
                            }
                            seen.insert((copy, lo, hi));
                            pieces.push((r.shadow.clone(), lo, hi, total));
                            total += (hi - lo) as u64;
                        }
                    }
                    crate::shadow::CARD_STATS[2].fetch_add(u64::from(r.span.pieces), Ordering::Relaxed);
                    if crate::shadow::l0_ring_count() {
                        let n = r.shadow.l0_ring_pieces(r.span.from as usize, r.span.to as usize);
                        if n > 0 {
                            crate::shadow::l0_ring_add(crate::shadow::ring_stat::COMPARE_PIECES, u64::from(n));
                        }
                    }
                }
            }
        }
        if land::on() {
            // In the order they are landed, each byte of a copy once.
            let keys: Vec<land::Piece> =
                pieces.iter().map(|(shadow, lo, hi, _)| (shadow.id(), shadow.span().0 as usize + lo, hi - lo)).collect();
            total = 0;
            pieces = land::ordered(&keys)
                .into_iter()
                .map(|(i, title, len)| {
                    let shadow = &pieces[i].0;
                    let lo = title - shadow.span().0 as usize;
                    let at = total;
                    total += len as u64;
                    (shadow.clone(), lo, lo + len, at)
                })
                .collect();
        }
        land::spent(land::stat::GATHER, gathering);
        if fetch.is_none() {
            *fetch = self.make_relay_fetch();
        }
        // On the copy queue a later flight may be at a piece while it is
        // fetched: the pieces come down whole, to be hashed.
        let check = (torn::on() && fetch.as_ref().is_some_and(|f| f.queue.is_some()))
            .then(|| torn::Check::new(plans.iter().map(|p| p.0), differs.unwrap_or_default(), &mut pieces));
        if let Some(check) = &check {
            total = check.total;
        }
        #[cfg(feature = "diagnostics")]
        for (shadow, lo, hi, _) in &pieces {
            traffic::moved(traffic::FETCHED, shadow.span(), std::iter::once((*lo, *hi)));
        }
        // The sends these flights ran behind, all a fetch on the copy queue
        // is known to have run behind.
        let behind = plans.iter().map(|p| p.0.sent_as).max().unwrap_or(0);
        // `flight`: the compares have run; what they did not take of their
        // room is free. Of what is copied down, where each comes from; of
        // what is merged, the sends it ran behind.
        if !shrinks.is_empty()
            && let Some(gear) = CARD_WORK.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|w| w.capture.as_mut())
        {
            for (id, used) in shrinks {
                gear.alloc.shrink(id, used);
            }
        }
        let (copied_from, merged_after): (Vec<(Option<u64>, u64)>, Vec<u64>) = if capturing && !sources.is_empty() {
            let copies = check.as_ref().map_or(&pieces, |c| &c.copies);
            // Of each part copied down: its piece, the piece's hashed start, the part's.
            let parts: Vec<(u64, u32, usize, usize)> = copies
                .iter()
                .enumerate()
                .map(|(i, (shadow, lo, _, _))| {
                    let piece = check.as_ref().map_or_else(|| (shadow.id(), shadow.card_piece_of(*lo)), |c| c.piece(i));
                    (piece.0, piece.1, shadow.card_hashed(piece.1).0, *lo)
                })
                .collect();
            let from = flight::sourced(parts.iter().copied(), &sources, behind);
            for (i, (((_, lo, hi, _), (arena, _)), part)) in copies.iter().zip(&from).zip(&parts).enumerate() {
                if arena.is_some() {
                    flight::STATS[flight::PIECES].fetch_add(1, Ordering::Relaxed);
                    flight::STATS[flight::BYTES].fetch_add((hi - lo) as u64, Ordering::Relaxed);
                    if let Some(check) = &check {
                        check.exact(i);
                    }
                } else if class.contains(&(part.0, part.1)) {
                    flight::STATS[flight::LIVE].fetch_add(1, Ordering::Relaxed);
                }
            }
            let after = pieces
                .iter()
                .map(|(shadow, lo, _, _)| sources.of((shadow.id(), shadow.card_piece_of(*lo))).map_or(behind, |(_, sent_as)| sent_as))
                .collect();
            (from, after)
        } else {
            if capturing {
                flight::STATS[flight::LIVE].fetch_add(
                    pieces.iter().filter(|(shadow, lo, _, _)| class.contains(&(shadow.id(), shadow.card_piece_of(*lo)))).count() as u64,
                    Ordering::Relaxed,
                );
            }
            (Vec::new(), Vec::new())
        };
        let arena = gear.map(|g| g.2);
        if pieces.is_empty() {
            // Nothing to fetch: every send so far is older than the next
            // fetch, if that goes to the queue the sends went to.
            let after = match fetch.as_ref().is_some_and(|f| f.queue.is_some()) {
                true => behind,
                false => *QUEUE_ORDER.lock().unwrap_or_else(|e| e.into_inner()),
            };
            crate::shadow::relay_fetched(after);
            return;
        }
        let Some(f) = fetch.as_mut() else {
            fail(format_args!("no list, fence or event to fetch what shaders wrote to the card's memory (VICTORY_RELAY=1)"));
        };
        if f.buffer.as_ref().is_none_or(|b| b.2 < total) {
            // The old one, too small, is let go first: its memory may be
            // what the new one needs (the last fetch on it was waited for).
            f.buffer = None;
            f.buffer = self.fetch_buffer(total);
        }
        let Some((buffer, data, _)) = f.buffer.clone() else {
            if !crate::fetchmem::on() {
                fail(format_args!("no memory to fetch what shaders wrote to the card's memory ({total} bytes, VICTORY_RELAY=1)"));
            }
            // Not fatal: the pieces stay as they were in title memory until
            // a later fetch of them, and the sends so far are older than that
            // fetch, as when there is nothing to fetch.
            crate::fetchmem::skipped("relay", total, pieces.len());
            let after = match f.queue.is_some() {
                true => behind,
                false => *QUEUE_ORDER.lock().unwrap_or_else(|e| e.into_inner()),
            };
            crate::shadow::relay_fetched(after);
            return;
        };
        f.sent += 1;
        let ((allocator, list), fence, event, sent) = (f.list.clone(), f.fence.clone(), f.event, f.sent);
        let copy_queue = f.queue.clone();
        let waiting = std::time::Instant::now();
        // The flights the fetch runs behind: those in the line by now have
        // been given to the queue. On the copy queue, those landed here.
        let ahead = match copy_queue {
            Some(_) => 0,
            None => line().target,
        };
        // SAFETY: the list's last run was waited for by this thread; live
        // buffers (the copies are held by the plans); the fence and the
        // event are this thread's.
        let ran = unsafe {
            (|| -> windows::core::Result<u64> {
                allocator.Reset()?;
                list.Reset(&allocator, None)?;
                for (i, (shadow, lo, hi, at)) in check.as_ref().map_or(&pieces, |c| &c.copies).iter().enumerate() {
                    // `flight`: from the slot the piece was captured into at
                    // its flight's end, else from the live side.
                    if let (Some((Some(offset), _)), Some(arena)) = (copied_from.get(i), arena.as_ref()) {
                        list.CopyBufferRegion(&buffer, *at, arena, *offset, (*hi - *lo) as u64);
                        continue;
                    }
                    list.CopyBufferRegion(&buffer, *at, &shadow.buffer, *lo as u64, (*hi - *lo) as u64);
                }
                list.Close()?;
                let lists = [Some(list.cast::<ID3D12CommandList>()?)];
                let _fetching = crate::timeline::span("landing: fetching pieces");
                if let Some(queue) = &copy_queue {
                    queue.ExecuteCommandLists(&lists);
                    queue.Signal(&fence, sent)?;
                    meanwhile();
                    fence.SetEventOnCompletion(sent, event)?;
                    #[cfg(feature = "diagnostics")]
                    let _card = crate::timeline::card_wait(None);
                    WaitForSingleObject(event, INFINITE);
                    return Ok(behind);
                }
                // In the order of the queue: the sends of title bytes so
                // far are ahead of this fetch, every later one behind it.
                let order = QUEUE_ORDER.lock().unwrap_or_else(|e| e.into_inner());
                self.queue.ExecuteCommandLists(&lists);
                let after = *order;
                drop(order);
                self.card_sent();
                self.queue.Signal(&fence, sent)?;
                meanwhile();
                fence.SetEventOnCompletion(sent, event)?;
                #[cfg(feature = "diagnostics")]
                let _card = crate::timeline::card_wait(None);
                WaitForSingleObject(event, INFINITE);
                Ok(after)
            })()
        };
        let after = match ran {
            Ok(after) => after,
            Err(e) => fail(format_args!("what shaders wrote to the card's memory could not be fetched ({e}, VICTORY_RELAY=1)")),
        };
        let us = waiting.elapsed().as_micros() as u64;
        RELAY_STATS[3].fetch_add(us, Ordering::Relaxed);
        {
            use crate::shadow::CARD_STATS;
            CARD_STATS[3].fetch_add(pieces.len() as u64, Ordering::Relaxed);
            CARD_STATS[4].fetch_add(total, Ordering::Relaxed);
            CARD_STATS[5].fetch_add(1, Ordering::Relaxed);
            CARD_STATS[6].fetch_add(us, Ordering::Relaxed);
        }
        COPY_BACK_WAIT[0].fetch_add(us, Ordering::Relaxed);
        COPY_BACK_WAIT[1].fetch_add(total, Ordering::Relaxed);
        if crate::shadow::l0_ring_count() {
            let (mut ring_pieces, mut ring_bytes) = (0u64, 0u64);
            for (shadow, lo, hi, _) in &pieces {
                if shadow.l0_ring_covers(*lo, *hi) {
                    ring_pieces += 1;
                    ring_bytes += (hi - lo) as u64;
                }
            }
            crate::shadow::ring_fetched(ring_pieces, ring_bytes, total, us);
        }
        if crate::allocclass::verifying() {
            // SAFETY: the mapping of the fetched bytes, `total` of them; the
            // copy into it has run.
            attr_verify(pieces.iter().map(|(shadow, lo, hi, at)| {
                (&**shadow, *lo, *hi, unsafe { std::slice::from_raw_parts((data + *at as usize) as *const u8, hi - lo) })
            }));
        }
        let merging = std::time::Instant::now();
        let _merging = crate::timeline::span("landing: merging fetched pieces");
        let mut written = 0;
        if land::on() {
            let titles: Vec<(usize, usize)> =
                pieces.iter().map(|(shadow, lo, hi, _)| (shadow.span().0 as usize + lo, hi - lo)).collect();
            let jobs = land::jobs(&titles);
            let put = std::sync::atomic::AtomicU64::new(0);
            land::each(jobs.len(), &|j| {
                let working = std::time::Instant::now();
                if let Some(check) = &check {
                    for i in jobs[j].clone() {
                        // SAFETY: as below.
                        unsafe { check.look(i, data) };
                    }
                }
                let mut notes = land::Notes::default();
                if merged_after.is_empty() {
                    for run in pieces[jobs[j].clone()].chunk_by(|a, b| std::sync::Arc::ptr_eq(&a.0, &b.0)) {
                        let addressed: Vec<(usize, usize, usize)> =
                            run.iter().map(|(_, lo, hi, at)| (*lo, *hi, data + *at as usize)).collect();
                        let shadow = &run[0].0;
                        let (ring_pieces, ring_bytes, all_bytes) = crate::shadow::ring_of(shadow, &addressed);
                        let began = (ring_pieces > 0).then(std::time::Instant::now);
                        // SAFETY: the mapping of the fetched bytes, `total` of
                        // them; the copy into it has run, and the next waits
                        // for this call.
                        let merged = unsafe { shadow.land_card(&addressed, after, &mut notes) };
                        put.fetch_add(merged, Ordering::Relaxed);
                        if let Some(began) = began {
                            crate::shadow::ring_landed(ring_pieces, ring_bytes, all_bytes, merged, began.elapsed().as_micros() as u64);
                        }
                    }
                } else {
                    // `flight`: a run per copy and per sends merged behind.
                    let job: Vec<usize> = jobs[j].clone().collect();
                    for run in job.chunk_by(|&a, &b| std::sync::Arc::ptr_eq(&pieces[a].0, &pieces[b].0) && merged_after[a] == merged_after[b]) {
                        let addressed: Vec<(usize, usize, usize)> =
                            run.iter().map(|&i| (pieces[i].1, pieces[i].2, data + pieces[i].3 as usize)).collect();
                        let shadow = &pieces[run[0]].0;
                        let (ring_pieces, ring_bytes, all_bytes) = crate::shadow::ring_of(shadow, &addressed);
                        let began = (ring_pieces > 0).then(std::time::Instant::now);
                        // SAFETY: as above.
                        let merged = unsafe { shadow.land_card(&addressed, merged_after[run[0]], &mut notes) };
                        put.fetch_add(merged, Ordering::Relaxed);
                        if let Some(began) = began {
                            crate::shadow::ring_landed(ring_pieces, ring_bytes, all_bytes, merged, began.elapsed().as_micros() as u64);
                        }
                    }
                }
                notes.flush();
                land::spent(land::stat::CARD_ALL, working);
            });
            land::count(land::stat::JOBS, jobs.len() as u64);
            written = put.into_inner();
        } else {
            let mut title = Vec::new();
            for (i, (shadow, lo, hi, at)) in pieces.iter().enumerate() {
                if let Some(check) = &check {
                    // SAFETY: as below.
                    unsafe { check.look(i, data) };
                }
                // SAFETY: the mapping of the fetched bytes, `total` of them;
                // the copy into it has run.
                let gpu = unsafe { std::slice::from_raw_parts((data + *at as usize) as *const u8, hi - lo) };
                let after = merged_after.get(i).copied().unwrap_or(after);
                let began = shadow.l0_ring_begin(*lo, *lo + gpu.len());
                let merged = shadow.card_merge_relay(*lo, gpu, after, &mut title);
                if let Some(began) = began {
                    shadow.l0_ring_note(gpu.len(), merged, began.elapsed().as_micros() as u64);
                }
                shadow.walls_merged(gpu.len(), merged);
                written += merged as u64;
            }
        }
        land::spent(land::stat::CARD, merging);
        COPY_BACK[1].fetch_add(written, Ordering::Relaxed);
        if let Some(f) = fetch.as_mut() {
            if let Some(check) = &check {
                check.done(&mut f.suspects);
            }
            f.had.fetched(
                ahead,
                pieces.iter().map(|(shadow, lo, hi, _)| (shadow.id(), shadow.span().0 as usize + lo, hi - lo)),
            );
        }
        // Sends up to `after` are of no use to any later merge.
        crate::shadow::relay_fetched(after);
    }

    /// [`relay`], on the thread that lands flights: `items` are the first
    /// things of the line, flights the card has run and what follows them.
    /// What their shaders wrote goes into title memory (copies in the
    /// card's memory first, then the others, each byte once whichever
    /// flights declared it); then every flight's ranges are done with;
    /// then, in the line's order, each flight's read-backs, its
    /// bottom-of-pipe writes and the fence signals behind it. Title memory
    /// is complete before the title is told anything.
    fn relay_land(&self, items: Vec<Late>, fetch: &mut Option<RelayFetch>) {
        let landing = std::time::Instant::now();
        let mut stage = crate::timeline::span("landing: what is to be looked through");
        {
            let flights: Vec<&Flight> = items
                .iter()
                .filter_map(|l| match l {
                    Late::Run(flight) => Some(flight),
                    _ => None,
                })
                .collect();
            if !flights.is_empty() {
                // `stretch_route` L: per copy, the oldest flight of this
                // landing that declared it (switch off: not looked at).
                let _route = crate::stretchroute::Landing::begin(|| {
                    flights.iter().flat_map(|f| f.back.iter().map(move |(shadow, _)| (shadow.id(), f.number))).collect::<Vec<_>>()
                });
                // SAFETY: a plain query.
                if unsafe { self.device.GetDeviceRemovedReason() }.is_err() {
                    let runs: Vec<&HostList> = flights.iter().flat_map(|f| f.order.iter().map(|&i| f.lists[i].host())).collect();
                    fail(format_args!(
                        "host GPU device removed after {} submissions sent ahead (VICTORY_RELAY=1) of {} lists{}{}",
                        flights.len(),
                        runs.len(),
                        self.removal_data(&runs),
                        last_notes(&runs)
                    ));
                }
                let plans: Vec<(&CardPlan, u64)> = flights.iter().filter_map(|f| Some((f.card.as_ref()?, f.fence))).collect();
                // (Each byte once: the ranges are joined.)
                let mut back: Vec<Declared> = Vec::new();
                for flight in &flights {
                    for (shadow, ranges) in flight.back.iter().filter(|(shadow, _)| !shadow.carded()) {
                        match back.iter_mut().find(|(s, _)| std::sync::Arc::ptr_eq(s, shadow)) {
                            Some((_, all)) => all.extend_from_slice(ranges),
                            None => back.push((shadow.clone(), ranges.clone())),
                        }
                    }
                }
                let mut hand_back = relay_hand_back(&back);
                stage.next("landing: copies in the card's memory");
                self.relay_card_back(&plans, fetch, &mut || {
                    if crate::land::on() {
                        let _looking = crate::timeline::span("landing: looking through copies, beside the fetch");
                        hand_back.look(crate::land::stat::SCAN_BESIDE);
                    }
                });
                stage.next("landing: copies in the PC's memory");
                hand_back.merge();
                stage.next("landing: ranges done with");
                let finishing = std::time::Instant::now();
                // Only now, and flight by flight: a range another flight
                // in the air declared too stays closed to refreshes.
                for flight in &flights {
                    for (shadow, ranges) in &flight.back {
                        shadow.copy_back_done(ranges);
                    }
                }
                crate::land::spent(crate::land::stat::DONE, finishing);
                COPY_BACK[0].fetch_add(landing.elapsed().as_micros() as u64, Ordering::Relaxed);
                RELAY_STATS[0].fetch_add(1, Ordering::Relaxed);
                RELAY_STATS[1].fetch_add(flights.len() as u64, Ordering::Relaxed);
            }
        }
        // In the order given: what tells the title the card is done.
        stage.next("landing: read-backs, telling the title");
        let mut last = 0;
        let mut landed = Vec::new();
        let mut telling = std::time::Instant::now();
        for item in items {
            telling = match item {
                Late::Run(mut flight) => {
                    last = flight.number;
                    read_backs_flight(&flight.lists, &flight.order);
                    if let Some(card) = flight.card {
                        self.card_done(card);
                    }
                    if let Some(own) = flight.own {
                        own.landed();
                    }
                    // Its preludes ran with the flight: the shared allocator
                    // may be reset by a later submission now.
                    drop(flight.prelude_alloc);
                    let giving_back = burial::tables_began();
                    for detached in &mut flight.lists {
                        detached.release_tables();
                        detached.release_scratch();
                    }
                    burial::tables_spent(flight.lists.len(), giving_back);
                    landed.push((flight.lists, flight.order));
                    crate::land::spent(crate::land::stat::READ_BACKS, telling)
                }
                Late::Write(at, what, bytes) => {
                    what.write(at as *mut u8, bytes);
                    crate::land::spent(crate::land::stat::TOLD, telling)
                }
                Late::Signal(fence, value) => {
                    crate::fence::set(fence as crate::object::This, value);
                    crate::land::spent(crate::land::stat::TOLD, telling)
                }
            };
        }
        if last > 0 {
            FINISHED.store(last, Ordering::Release);
            bury(last, burial::RELAY);
        }
        stage.next("landing: the rest");
        self.log_messages();
        crate::land::spent(crate::land::stat::REST, telling);
        RELAY_STATS[4].fetch_add(landing.elapsed().as_micros() as u64, Ordering::Relaxed);
        {
            let mut line = line();
            let Line {
                line: items,
                written,
                narrow,
                lists,
                settling,
                poke,
                landed: kept,
                in_hand,
                landing,
                by_copy,
                landed_items,
                taking,
                ..
            } = &mut *line;
            kept.extend(landed);
            *landed_items += std::mem::take(taking);
            crate::throttle::probe::landed(*landed_items);
            in_hand.clear();
            landing.clear();
            // What is still in the air, from the flights that are.
            written.clear();
            by_copy.clear();
            line_moved(crate::replan::Bump::Rebuild);
            landing_done();
            narrow.clear();
            *lists = 0;
            let mut ranges = Vec::new();
            let mut narrowed = Vec::new();
            for item in items.iter() {
                if let Late::Run(flight) = item {
                    *lists += flight.order.len().max(1);
                    ranges.extend(flight.back.iter().flat_map(|(_, r)| r.iter().copied()));
                    ranges.extend(flight.texture_back_ranges.iter().copied());
                    add_copy_writes(by_copy, &flight.back, &flight.texture_back_ranges);
                    if lazy::narrow() {
                        narrowed.extend(flight.texture_back_ranges.iter().copied());
                        for (shadow, r) in &flight.back {
                            if lazy::on(shadow) {
                                for &(from, to) in r {
                                    lazy::hot_within(shadow, from, to, &mut narrowed);
                                }
                            } else {
                                narrowed.extend(r.iter().copied());
                            }
                        }
                    }
                }
            }
            join_ranges(written, ranges);
            join_ranges(narrow, narrowed);
            *settling = false;
            // The landed lists are reset, and what queues hold looked at,
            // by the helper thread (they take locks a waiter may hold).
            *poke = true;
        }
        LINE_MOVED.notify_all();
        LINE_LANDED.notify_all();
    }

    /// After a submission ran, for copies in the card's memory: the pieces
    /// of the declared ranges that the compare found differing (all of a
    /// range it did not compare) are fetched, with one more wait for the
    /// card, and what shaders wrote in them goes into title memory.
    /// `submitted` is the last value signalled on the fence. `seen` holds
    /// the pieces fetched already since the card was last waited for
    /// (several submissions settled together name the same ones).
    fn card_back(
        &self,
        plan: &CardPlan,
        submitted: &mut u64,
        seen: &mut std::collections::HashSet<(usize, usize, usize)>,
    ) {
        if plan.ranges.is_empty() {
            return;
        }
        let mut work = CARD_WORK.lock().unwrap_or_else(|e| e.into_inner());
        let Some(work) = work.as_mut() else {
            return;
        };
        // SAFETY: the mapping of the results, which the compare (it has
        // run) wrote.
        let differs = unsafe { std::slice::from_raw_parts(work.differs.1 as *const u32, (work.differs.2 / 4) as usize) };
        // The pieces to fetch: the range, the offsets in its copy, and
        // where the bytes come down.
        let mut pieces: Vec<(usize, usize, usize, u64)> = Vec::new();
        let mut total = 0u64;
        plan.picked_found(differs);
        plan.lazy_found(differs);
        for (i, r) in plan.ranges.iter().enumerate().filter(|(_, r)| !r.picked) {
            for p in 0..r.span.pieces {
                if r.compared && !torn::flagged(differs[(r.at + p) as usize]) {
                    continue;
                }
                let (lo, hi) = r.shadow.card_piece(&r.span, p);
                if land_never(&r.shadow, lo, hi) || attr_skipped(&r.shadow, lo, hi) {
                    continue;
                }
                if lo < hi && seen.insert((std::sync::Arc::as_ptr(&r.shadow) as usize, lo, hi)) {
                    pieces.push((i, lo, hi, total));
                    total += (hi - lo) as u64;
                }
            }
            crate::shadow::CARD_STATS[2].fetch_add(u64::from(r.span.pieces), Ordering::Relaxed);
            if crate::shadow::l0_ring_count() {
                let n = r.shadow.l0_ring_pieces(r.span.from as usize, r.span.to as usize);
                if n > 0 {
                    crate::shadow::l0_ring_add(crate::shadow::ring_stat::COMPARE_PIECES, u64::from(n));
                }
            }
        }
        let mut written = vec![0usize; plan.ranges.len()];
        if !pieces.is_empty() {
            if work.fetched.as_ref().is_none_or(|f| f.2 < total) {
                work.fetched = None;
                work.fetched = self.fetch_buffer(total);
            }
            let Some((fetched, data, _)) = &work.fetched else {
                if !crate::fetchmem::on() {
                    fail(format_args!("no memory to fetch what shaders wrote to the card's memory ({total} bytes)"));
                }
                // Not fatal: nothing is merged, and the pieces stay as they
                // were in title memory until a later fetch of them.
                crate::fetchmem::skipped("card back", total, pieces.len());
                return;
            };
            let waiting = std::time::Instant::now();
            let (allocator, list) = &work.fetch;
            // SAFETY: the list's last run was waited for; live buffers; the
            // fence and event are ours, under the submission lock.
            let ran = unsafe {
                (|| -> windows::core::Result<()> {
                    allocator.Reset()?;
                    list.Reset(allocator, None)?;
                    for &(i, lo, hi, at) in &pieces {
                        list.CopyBufferRegion(fetched, at, &plan.ranges[i].shadow.buffer, lo as u64, (hi - lo) as u64);
                    }
                    list.Close()?;
                    self.queue.ExecuteCommandLists(&[Some(list.cast()?)]);
                    self.card_sent();
                    *submitted += 1;
                    self.queue.Signal(&self.fence, *submitted)?;
                    self.fence.SetEventOnCompletion(*submitted, self.event)?;
                    let was_working = working(false);
                    WaitForSingleObject(self.event, INFINITE);
                    stood(waiting);
                    working(was_working);
                    Ok(())
                })()
            };
            if let Err(e) = ran {
                fail(format_args!("what shaders wrote to the card's memory could not be fetched ({e})"));
            }
            {
                use crate::shadow::CARD_STATS;
                CARD_STATS[3].fetch_add(pieces.len() as u64, Ordering::Relaxed);
                CARD_STATS[4].fetch_add(total, Ordering::Relaxed);
                CARD_STATS[5].fetch_add(1, Ordering::Relaxed);
                CARD_STATS[6].fetch_add(waiting.elapsed().as_micros() as u64, Ordering::Relaxed);
            }
            COPY_BACK_WAIT[0].fetch_add(waiting.elapsed().as_micros() as u64, Ordering::Relaxed);
            COPY_BACK_WAIT[1].fetch_add(total, Ordering::Relaxed);
            let us = waiting.elapsed().as_micros() as u64;
            if crate::shadow::l0_ring_count() {
                let (mut ring_pieces, mut ring_bytes) = (0u64, 0u64);
                for &(i, lo, hi, _) in &pieces {
                    if plan.ranges[i].shadow.l0_ring_covers(lo, hi) {
                        ring_pieces += 1;
                        ring_bytes += (hi - lo) as u64;
                    }
                }
                crate::shadow::ring_fetched(ring_pieces, ring_bytes, total, us);
            }
            if crate::allocclass::verifying() {
                // SAFETY: the mapping of the fetched bytes; the copy into it has run.
                attr_verify(pieces.iter().map(|&(i, lo, hi, at)| {
                    (&*plan.ranges[i].shadow, lo, hi, unsafe { std::slice::from_raw_parts((*data + at as usize) as *const u8, hi - lo) })
                }));
            }
            if wide_merge() && pieces.len() >= 8 {
                // The pieces are apart from one another (each its own bytes
                // of its copy and of title memory): several at a time.
                let fetched = *data;
                let counts: std::sync::Arc<Vec<std::sync::atomic::AtomicUsize>> =
                    std::sync::Arc::new((0..plan.ranges.len()).map(|_| std::sync::atomic::AtomicUsize::new(0)).collect());
                let each = pieces.len().div_ceil(8);
                let jobs: Vec<Box<dyn FnOnce() + Send>> = pieces
                    .chunks(each)
                    .map(|chunk| {
                        let chunk: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize, usize, u64)> =
                            chunk.iter().map(|&(i, lo, hi, at)| (plan.ranges[i].shadow.clone(), i, lo, hi, at)).collect();
                        let counts = counts.clone();
                        Box::new(move || {
                            let mut title = Vec::new();
                            for (shadow, i, lo, hi, at) in chunk {
                                // SAFETY: the mapping of the fetched bytes;
                                // the copy into it has run, and the caller
                                // waits for this job.
                                let gpu = unsafe { std::slice::from_raw_parts((fetched + at as usize) as *const u8, hi - lo) };
                                let began = shadow.l0_ring_begin(lo, lo + gpu.len());
                                let merged = shadow.card_merge(lo, gpu, &mut title);
                                if let Some(began) = began {
                                    shadow.l0_ring_note(gpu.len(), merged, began.elapsed().as_micros() as u64);
                                }
                                shadow.walls_merged(gpu.len(), merged);
                                counts[i].fetch_add(merged, Ordering::Relaxed);
                            }
                        }) as Box<dyn FnOnce() + Send>
                    })
                    .collect();
                crate::shadow::wide_run(jobs);
                for (written, count) in written.iter_mut().zip(counts.iter()) {
                    *written += count.load(Ordering::Relaxed);
                }
            } else {
                let mut title = Vec::new();
                for &(i, lo, hi, at) in &pieces {
                    // SAFETY: the mapping of the fetched bytes, `total` of
                    // them; the copy into it has run.
                    let gpu = unsafe { std::slice::from_raw_parts((*data + at as usize) as *const u8, hi - lo) };
                    let shadow = &plan.ranges[i].shadow;
                    let began = shadow.l0_ring_begin(lo, lo + gpu.len());
                    let merged = shadow.card_merge(lo, gpu, &mut title);
                    if let Some(began) = began {
                        shadow.l0_ring_note(gpu.len(), merged, began.elapsed().as_micros() as u64);
                    }
                    shadow.walls_merged(gpu.len(), merged);
                    written[i] += merged;
                }
            }
        }
        for (r, written) in plan.ranges.iter().zip(written) {
            COPY_BACK[1].fetch_add(written as u64, Ordering::Relaxed);
            let (from, to) = r.declared;
            #[cfg(feature = "diagnostics")]
            crate::copystat::compared(from, to - from, written);
            let _ = (from, to);
        }
    }

    /// Runs closed lists and waits for them, and with [`late`] for
    /// everything sent to the card before them, which is settled first.
    pub(crate) fn execute(&self, runs: &[&HostList]) {
        // `VICTORY_GUARD_SUBMIT_WAIT`: this thread submits.
        let _submitting = crate::watch::submitwait::submitting();
        // Behind what the title's queues were given before it.
        crate::queue::before_sync();
        let _ = self.submit(runs, &[], false, None, false);
    }

    /// Runs a closed internal upload-only host list synchronously without
    /// draining title queues (`queue::before_sync`), so it is deadlock-safe
    /// when invoked from `VICTORY_THIN=1` worker threads. Settles in-flight
    /// GPU work and waits for the upload list's fence before returning.
    pub(crate) fn execute_sync_internal(&self, list: &HostList) {
        let _ = self.submit(&[list], &[], false, None, false);
    }

    /// A queue's submission with [`late`]: the host lists `lists`, taken
    /// from the title's, go to the card in `order` and are not waited for.
    /// They join the line of flights and are settled, with the others in
    /// the air, at the next point where what they do can be observed
    /// ([`late`] lists those points); their host lists are reset and kept
    /// for reuse then, as a queue does for the lists it ran.
    pub(crate) fn execute_late(&self, lists: Vec<crate::list::Detached>, order: Vec<usize>) {
        self.execute_parts(lists, order, &[]);
    }

    /// [`Host::execute_late`] of parts of submissions in one: another begins
    /// at each place of `order` in `parts` ([`joins`]).
    pub(crate) fn execute_parts(&self, lists: Vec<crate::list::Detached>, order: Vec<usize>, parts: &[usize]) {
        if order.is_empty() {
            crate::list::recycle(lists, &order);
            return;
        }
        let _submitting = crate::watch::submitwait::submitting();
        late_threads();
        let mut free = None;
        let preplan = {
            let runs: Vec<&HostList> = order.iter().map(|&i| lists[i].host()).collect();
            match card_steps::cut_or_plan(&runs) {
                card_steps::CutOrPlan::Cut(decision) => {
                    let cut = decision.at;
                    match split(lists, order, cut) {
                        Ok([(lists, order), (more, behind)]) => {
                            #[cfg(feature = "diagnostics")]
                            decision.applied();
                            let first: Vec<usize> = parts.iter().copied().filter(|&p| p < cut).collect();
                            let second: Vec<usize> = parts.iter().filter(|&&p| p > cut).map(|p| p - cut).collect();
                            self.execute_parts(lists, order, &first);
                            self.execute_parts(more, behind, &second);
                        }
                        Err((lists, order)) => self.send_late(lists, order, parts, None),
                    }
                    return;
                }
                card_steps::CutOrPlan::Plan(plan) => Some(plan),
                card_steps::CutOrPlan::None => {
                    free = free_cut(&runs);
                    None
                }
            }
        };
        if let Some(cut) = free {
            match split(lists, order, cut) {
                Ok([(lists, order), (more, behind)]) => {
                    let first: Vec<usize> = parts.iter().copied().filter(|&p| p < cut).collect();
                    let second: Vec<usize> = parts.iter().filter(|&&p| p > cut).map(|p| p - cut).collect();
                    self.execute_parts(lists, order, &first);
                    self.execute_parts(more, behind, &second);
                }
                Err((lists, order)) => self.send_late(lists, order, parts, None),
            }
            return;
        }
        self.send_late(lists, order, parts, preplan);
    }

    fn send_late(
        &self,
        lists: Vec<crate::list::Detached>,
        order: Vec<usize>,
        parts: &[usize],
        preplan: Option<card_steps::Preplan>,
    ) {
        // Asked once for the submission ([`split_send`], live).
        let apart = split_send();
        let sent = {
            let runs: Vec<&HostList> = order.iter().map(|&i| lists[i].host()).collect();
            self.submit(&runs, parts, true, preplan, apart)
        };
        let Some((mut submitted, sent)) = sent else {
            // (Not reached: a submission sent ahead always comes back.)
            crate::list::recycle(lists, &order);
            return;
        };
        // `prep_split`: the flight noted and what follows, beside the
        // preparing.
        let after = crate::prepsplit::since();
        let told = !sent.writes.is_empty();
        let sizes = crate::memory::asked_sizes(order.iter().map(|&i| lists[i].host()));
        // `frame_throttle`: whether it lands anything in title memory (the
        // `writer` throttle), and with the probe what it read when prepared.
        let (writer, prepared) = {
            let runs: Vec<&HostList> = order.iter().map(|&i| lists[i].host()).collect();
            (writes_title(&sent, &runs), crate::throttle::probe::on().then(|| prepared_ranges(&runs)))
        };
        crate::throttle::writer_kinds(writer);
        let most = {
            let mut line = line();
            let first = line.line.len();
            line.joined(&sent.back, &sent.texture_back_ranges);
            let Line { line: items, lists: flying, target, by_copy, .. } = &mut *line;
            add_copy_writes(by_copy, &sent.back, &sent.texture_back_ranges);
            *flying += order.len();
            drain::in_air(*flying);
            *target = *submitted;
            items.push(Late::Run(Flight {
                number: sent.number,
                fence: *target,
                lists,
                order,
                card: sent.card,
                back: sent.back,
                own: sent.own,
                texture_back_ranges: sent.texture_back_ranges,
                prelude_alloc: sent.prelude_alloc,
            }));
            items.extend(sent.writes.into_iter().map(|(at, what, bytes)| Late::Write(at, what, bytes)));
            let most = *flying >= late_most();
            // Of the frame the title gave it in, landed at this mark
            // (`crate::throttle`), and whether it writes
            // title memory.
            let mark = line.landed_items + line.taking + line.line.len() as u64;
            crate::throttle::flight(crate::passframe::entry_frame(), mark, writer != 0);
            if let Some(prepared) = prepared {
                let writes: Vec<(usize, usize)> = card_steps::writers(&line.line[first..]).iter().map(card_steps::Writer::span).collect();
                crate::throttle::probe::flight(crate::passframe::entry_frame(), mark, prepared, writes);
            }
            most
        };
        // Published: in the air from here on; the sender sends it.
        if let Some(handoff) = sent.handoff {
            publish(handoff);
        }
        LATE_STATS[0].fetch_add(1, Ordering::Relaxed);
        RELAY_MOVED.notify_one();
        if told && !late_writes() {
            self.settle(&mut submitted, WHY_WRITES);
        } else if sizes {
            self.settle(&mut submitted, WHY_READ);
        } else if most && relay_exact() {
            // Until there are fewer, not until there are none.
            relay_wait(WHY_MOST, |line| line.lists < late_most());
        } else if most {
            self.settle(&mut submitted, WHY_MOST);
        } else {
            LINE_MOVED.notify_one();
        }
        drop(submitted);
        // With `land_on_helper` (TaynanGT/Vice-Tay#284 fc5c64bd) the thread
        // that settles flights resets them, woken once more have landed
        // than the bury lag keeps; without that thread, here as before.
        if crate::perf::land_on_helper() && LATE_HELPER_LIVE.load(Ordering::Acquire) {
            let wake = {
                let mut line = line();
                let many = line.landed.len() > bury_lag() as usize;
                if many {
                    line.poke = true;
                }
                many
            };
            if wake {
                LINE_MOVED.notify_one();
            }
        } else {
            let _landing = crate::timeline::span("landed lists reset and given back");
            land();
        }
        after.beside(crate::prepsplit::beside::AFTER);
    }

    /// [`sender`]: the rest of [`Host::submit`] for a published submission
    /// ([`split_send`]), without the submission lock, in the order the old
    /// path puts them on the queue: the copies in the card's memory brought
    /// up to date, the copies of other flights' bytes, the lists, the
    /// compare, the fence's signal.
    fn send_published(&self, mut h: Handoff) {
        // Tests: a slow sender, so that the order is the waits' doing.
        #[cfg(test)]
        std::thread::sleep(std::time::Duration::from_millis(SENDER_SLOW_MS.load(Ordering::Relaxed)));
        let began = std::time::Instant::now();
        let mut stage = crate::timeline::span("sending: copies in the card's memory");
        // The compare's results start from the beginning only when no plan
        // is out: until every flight ahead of this one has landed (those
        // published behind it have no plan yet, and only this thread sends
        // them). Ahead of it is every flight with a lower fence value, each
        // on the queue by now: the values are given under the submission
        // lock in publishing order, this thread sends the published ones in
        // that order, and one sent under the lock (the present's copy, one
        // from before the switch) was on the queue before the lock was let
        // go, which is before this one was published.
        if h.flown && self.card_results_low() {
            let waiting = std::time::Instant::now();
            sender_wait(|line| !line.settling && !line.line.iter().any(|l| matches!(l, Late::Run(f) if f.fence < h.fence)));
            SEND_STATS[2].fetch_add(waiting.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
        let card = h.take.take().and_then(|take| self.card_record(take, None, h.flown));
        let check = card.as_ref().and_then(|c| c.check.clone()).map(|list| [Some(list)]);
        // The plan goes with its flight before the card can reach it.
        if let Some(card) = card {
            let mut line = line();
            match line.line.iter_mut().find_map(|l| match l {
                Late::Run(f) if f.number == h.number => Some(f),
                _ => None,
            }) {
                Some(flight) => flight.card = Some(card),
                None => fail(format_args!("a published submission is not in the line (VICTORY_SUBMIT_SPLIT)")),
            }
        }
        if let Some(recorded) = h.from_writers.take() {
            // SAFETY: a closed list of ours; its buffers are held until this
            // submission's fence value ([`FROM_WRITERS_LISTS`]).
            unsafe { self.queue.ExecuteCommandLists(&[Some(recorded)]) };
        }
        stage.next("sending: waiting for the heaps' records");
        drop(h.heaps);
        // The slots that waited for a texture's host copy, before the
        // lists that may read them run.
        crate::descriptor::make_waiting();
        stage.next("sending: the lists");
        // When it runs on the card, for the timeline.
        #[cfg(feature = "diagnostics")]
        let stamp = stamps::take();
        #[cfg(feature = "diagnostics")]
        if let Some((ahead, behind)) = stamp.and_then(stamps::lists) {
            h.lists.insert(0, Some(ahead));
            h.lists.push(Some(behind));
            h.firsts.iter_mut().for_each(|first| *first += 1);
        }
        #[cfg(feature = "diagnostics")]
        let sending = crate::timeline::ticks();
        #[cfg(feature = "diagnostics")]
        if let Some([front, behind]) = self.span_lists() {
            h.lists.insert(0, Some(front));
            h.lists.push(Some(behind));
            h.firsts.iter_mut().for_each(|first| *first += 1);
        }
        let cuts: Vec<usize> = h.parts.iter().filter_map(|&n| h.firsts.get(n).copied()).collect();
        // SAFETY: closed lists; the fence is ours, and its value was given
        // under the submission lock, in the order of this thread's sends.
        let signalled = unsafe {
            let mut from = 0;
            for to in cuts.into_iter().chain([h.lists.len()]) {
                self.queue.ExecuteCommandLists(&h.lists[from..to]);
                from = to;
            }
            if let Some(check) = &check {
                self.queue.ExecuteCommandLists(check);
            }
            self.queue.Signal(&self.fence, h.fence)
        };
        awake::sent(&self.device);
        #[cfg(feature = "diagnostics")]
        crate::timeline::sent(sending, h.fence, stamp);
        self.card_sent();
        if let Err(e) = signalled {
            fail(format_args!("a submission sent ahead could not be followed by a signal ({e})"));
        }
        SEND_STATS[0].fetch_add(1, Ordering::Relaxed);
        SEND_STATS[1].fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
    }

    /// Sends `list`, a closed list of ours (the present's copy), as a
    /// flight ([`late_free_present`]): not waited for, settled with the
    /// others. The caller keeps the list and does not reset it before the
    /// submission whose number comes back has finished ([`FINISHED`]); 0 if
    /// it ran and was waited for after all.
    fn execute_own(&self, list: &HostList) -> u64 {
        self.execute_own_marked(list).0
    }

    /// [`Host::execute_own`], and the line's count of things (with
    /// [`relay`]: `Line::landed_items`) once it has landed (`drain::gate`).
    fn execute_own_marked(&self, list: &HostList) -> (u64, u64) {
        late_threads();
        let Some((submitted, sent)) = self.submit(&[list], &[], true, None, false) else {
            return (0, 0);
        };
        let number = sent.number;
        let writer = writes_title(&sent, &[list]);
        crate::throttle::writer_kinds(writer);
        let prepared = crate::throttle::probe::on().then(|| prepared_ranges(&[list]));
        let mark = {
            let mut line = line();
            let first = line.line.len();
            line.joined(&sent.back, &sent.texture_back_ranges);
            let Line { line: items, lists: flying, target, by_copy, .. } = &mut *line;
            add_copy_writes(by_copy, &sent.back, &sent.texture_back_ranges);
            *flying += 1;
            drain::in_air(*flying);
            *target = *submitted;
            items.push(Late::Run(Flight {
                number,
                fence: *target,
                lists: Vec::new(),
                order: Vec::new(),
                card: sent.card,
                back: sent.back,
                own: sent.own,
                texture_back_ranges: sent.texture_back_ranges,
                prelude_alloc: sent.prelude_alloc,
            }));
            items.extend(sent.writes.into_iter().map(|(at, what, bytes)| Late::Write(at, what, bytes)));
            let mark = line.landed_items + line.taking + line.line.len() as u64;
            // (The present's copy writes no title memory; anything of ours
            // that does is a writer of the frame.)
            if writer != 0 {
                crate::throttle::flight(crate::passframe::entry_frame(), mark, true);
            }
            if let Some(prepared) = prepared {
                let writes: Vec<(usize, usize)> = card_steps::writers(&line.line[first..]).iter().map(card_steps::Writer::span).collect();
                crate::throttle::probe::flight(crate::passframe::entry_frame(), mark, prepared, writes);
            }
            mark
        };
        LATE_STATS[0].fetch_add(1, Ordering::Relaxed);
        LINE_MOVED.notify_one();
        RELAY_MOVED.notify_one();
        drop(submitted);
        (number, mark)
    }

    /// Waits for the card to run every flight in the air ([`late`]) and
    /// does what they left to do, as [`Host::execute`] does for one
    /// submission after its wait: the pieces their shaders wrote in copies
    /// in the card's memory are fetched and merged (each once), the ranges
    /// they declared in the other copies are compared and copied back
    /// (each byte once, whichever flights declared it), and then, in the
    /// order they were given: their bottom-of-pipe writes and the fence
    /// signals behind them. `submitted` is the submission lock's value;
    /// `why` one of the `WHY_` places. Nothing happens if nothing flies.
    ///
    /// Everything in the air is settled, never the first flights alone:
    /// the merge writes the copies' CPU side, which a flight still on the
    /// card may be writing too.
    fn settle(&self, submitted: &mut u64, why: usize) {
        if !late() {
            return;
        }
        if relay() {
            // Nothing is settled here: the thread that lands flights does
            // it, in order, and this waits until nothing is in the air and
            // nothing is being landed. Every point that settled before
            // comes here, so each still sees title memory, fences and
            // bottom-of-pipe values as after a settle.
            relay_wait(why, |line| line.line.is_empty() && !line.settling);
            return;
        }
        let was_working = working(true);
        let _settling = crate::timeline::span("settling flights");
        let mut counted = false;
        loop {
            let items = {
                let mut line = line();
                if line.line.is_empty() {
                    line.settling = false;
                    landing_done();
                    break;
                }
                line.settling = true;
                line.written.clear();
                line.by_copy.clear();
                line_moved(crate::replan::Bump::Settle);
                line.narrow.clear();
                line.lists = 0;
                let items = std::mem::take(&mut line.line);
                landing_from(&items);
                items
            };
            let flights = items.iter().filter(|i| matches!(i, Late::Run(_))).count();
            if !counted {
                counted = true;
                LATE_STATS[1].fetch_add(1, Ordering::Relaxed);
                LATE_STATS[why].fetch_add(1, Ordering::Relaxed);
            }
            LATE_STATS[11].fetch_add(flights as u64, Ordering::Relaxed);
            if flights > 0 {
                submitting(2, flights);
                let waiting = std::time::Instant::now();
                // SAFETY: the fence and event are ours, under the
                // submission lock; `submitted` is the last value signalled.
                unsafe {
                    match self.fence.SetEventOnCompletion(*submitted, self.event) {
                        Ok(()) => {
                            working(false);
                            #[cfg(feature = "diagnostics")]
                            let _card = crate::timeline::card_wait(Some(*submitted));
                            WaitForSingleObject(self.event, INFINITE);
                            stood(waiting);
                            working(true);
                        }
                        Err(e) => tracing::warn!(error = %e, "submissions sent ahead not waited for"),
                    }
                }
                let gpu = waiting.elapsed();
                drain::settled(gpu.as_micros() as u64);
                LATE_STATS[12].fetch_add(gpu.as_micros() as u64, Ordering::Relaxed);
                LATE_WAITED[why.min(10)].fetch_add(gpu.as_micros() as u64, Ordering::Relaxed);
                SUBMISSION_US[1].fetch_add(gpu.as_micros() as u64, Ordering::Relaxed);
                #[cfg(feature = "diagnostics")]
                crate::copystat::card_waited(gpu.as_micros() as u64, || {
                    format!("{flights} submissions sent ahead, settled together")
                });
                // SAFETY: a plain query.
                if unsafe { self.device.GetDeviceRemovedReason() }.is_err() {
                    let runs: Vec<&HostList> = items
                        .iter()
                        .filter_map(|i| match i {
                            Late::Run(f) => Some(f),
                            _ => None,
                        })
                        .flat_map(|f| f.order.iter().map(|&i| f.lists[i].host()))
                        .collect();
                    fail(format_args!(
                        "host GPU device removed after {flights} submissions sent ahead (VICTORY_LATE_WAIT=1) of {} lists{}{}",
                        runs.len(),
                        self.removal_data(&runs),
                        last_notes(&runs)
                    ));
                }
                submitting(3, flights);
                let copying = std::time::Instant::now();
                let mut seen = std::collections::HashSet::new();
                let mut back: Vec<Declared> = Vec::new();
                for item in &items {
                    let Late::Run(flight) = item else {
                        continue;
                    };
                    if let Some(card) = &flight.card {
                        self.card_back(card, submitted, &mut seen);
                    }
                    for (shadow, ranges) in &flight.back {
                        match back.iter_mut().find(|(s, _)| std::sync::Arc::ptr_eq(s, shadow)) {
                            Some((_, all)) => {
                                for range in ranges {
                                    if !all.contains(range) {
                                        all.push(*range);
                                    }
                                }
                            }
                            None => back.push((shadow.clone(), ranges.clone())),
                        }
                    }
                }
                hand_back(&back);
                COPY_BACK[0].fetch_add(copying.elapsed().as_micros() as u64, Ordering::Relaxed);
            }
            // In the order given: what tells the title the card is done.
            let mut last = 0;
            let mut landed = Vec::new();
            for item in items {
                match item {
                    Late::Run(mut flight) => {
                        last = flight.number;
                        read_backs_flight(&flight.lists, &flight.order);
                        if let Some(card) = flight.card {
                            self.card_done(card);
                        }
                        // Its preludes ran with the flight (see the landing above).
                        drop(flight.prelude_alloc);
                        for detached in &mut flight.lists {
                            detached.release_tables();
                            detached.release_scratch();
                        }
                        landed.push((flight.lists, flight.order));
                    }
                    Late::Write(at, what, bytes) => what.write(at as *mut u8, bytes),
                    Late::Signal(fence, value) => crate::fence::set(fence as crate::object::This, value),
                }
            }
            if last > 0 {
                FINISHED.store(last, Ordering::Release);
                bury(last, burial::SETTLE);
            }
            line().landed.extend(landed);
        }
        if counted {
            self.log_messages();
            submitting(0, 0);
            // What was settled may be what a queue stands at, and the
            // caller may not be one that looks (a read-back, a present).
            if why != WHY_CARD_DONE {
                line().poke = true;
                LINE_MOVED.notify_one();
            }
        }
        working(was_working);
    }

    /// For a submission of `runs` that refreshes the ranges `stale` of host
    /// copies, which flights may be writing and the title wrote too
    /// ([`stale_under_flights`]): the flights land first. `ranges` are
    /// those of the submission's one asking, which is made again.
    ///
    /// With [`card_steps`] only the flights that declared them: a range of
    /// a copy nobody declared any more is refreshed like any other. What
    /// they landed is title memory written, so everything is asked and
    /// looked at again; what is left after three times waits as before.
    fn settle_stale(
        &self,
        submitted: &mut u64,
        runs: &[&HostList],
        mut stale: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)>,
        ranges: &[(usize, usize)],
    ) {
        if relay_exact() && card_steps::stage() > 0 {
            for _ in 0..3 {
                #[cfg(feature = "diagnostics")]
                blame_stale(&stale);
                relay_wait(WHY_STALE, |_| stale.iter().all(|(shadow, from, to)| !shadow.writes_pending_in(*from, *to)));
                crate::watch::ask_once(ranges);
                stale = stale_under_flights(runs);
                if stale.is_empty() {
                    return;
                }
            }
        }
        #[cfg(feature = "diagnostics")]
        blame_stale(&stale);
        self.settle(submitted, WHY_STALE);
        crate::watch::ask_once(ranges);
    }

    /// With [`refresh_waits_writers`]: `refreshes` (the submission's) wait
    /// until no flight in the air or being landed writes their title bytes
    /// through another host copy ([`refreshes_under_others`], looked at again
    /// each time flights have landed): with the relay's second stage only
    /// for the flights that do, as a read of title memory waits
    /// ([`late_blocked`]); else everything is settled. Counted as a wait for
    /// title memory read.
    fn wait_for_other_writers(&self, submitted: &mut u64, refreshes: &[Refreshed]) {
        // For the frame line: the flights in the line, and how many of them
        // the wait needs landed (the last writer's place).
        let flights: Vec<Vec<CopyWrites>> = line()
            .line
            .iter()
            .filter_map(|l| match l {
                Late::Run(flight) => Some(flight_writes(&flight.back, &flight.texture_back_ranges)),
                _ => None,
            })
            .collect();
        let needed = flights_to_land(&flights, refreshes);
        let waiting = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        {
            let line = line();
            let found = refreshes_under_others(&line.by_copy, &line.written, refreshes.iter().copied(), true);
            if let Some((from, to)) = found.first {
                let written = line.written.clone();
                drop(line);
                blame("a refresh of another host copy", &written, from, to - from);
            }
        }
        if relay_exact() {
            relay_wait(WHY_READ, |line| writers_landed(&line.by_copy, &line.written, refreshes));
        } else {
            self.settle(submitted, WHY_READ);
        }
        UNDER_OTHERS[5].fetch_add(1, Ordering::Relaxed);
        UNDER_OTHERS[6].fetch_add(waiting.elapsed().as_micros() as u64, Ordering::Relaxed);
        // No flight joins the line meanwhile: this thread holds the
        // submission lock.
        let left = line().line.iter().filter(|l| matches!(l, Late::Run(_))).count();
        UNDER_OTHERS[7].fetch_add(flights.len() as u64, Ordering::Relaxed);
        UNDER_OTHERS[8].fetch_add(needed as u64, Ordering::Relaxed);
        UNDER_OTHERS[9].fetch_add(flights.len().saturating_sub(left) as u64, Ordering::Relaxed);
        UNDER_OTHERS[10].fetch_add(left as u64, Ordering::Relaxed);
        UNDER_OTHERS[11].fetch_add(u64::from(needed == 0), Ordering::Relaxed);
    }

    /// With [`refresh_from_writers`]: the copies on the card that give the
    /// refreshes of `runs` the bytes flights in the air write through other
    /// host copies ([`card_refs`]), joined per pair of copies, and the list
    /// of ours that will do them; or why the submission waits instead.
    /// Nothing (and no list) if none is under such writes any more.
    fn plan_from_writers(&self, runs: &[&HostList], parts: &[usize]) -> Result<Option<FromWriters>, NotOnCard> {
        use std::sync::Arc;
        // Whether the title wrote a writer's bytes is told by the
        // submission's one asking of the write watch.
        if !crate::watch::once() {
            return Err(NotOnCard::TitleWrote);
        }
        let refreshed = effective_refreshes_with(runs, parts, refresh_from_writers_mode(), refresh_front());
        let (by, written, writers, moves) = {
            let line = line();
            if line.by_copy.is_empty() {
                return Ok(None);
            }
            // (Under the lock that changes it.)
            let moves = line_moves();
            if crate::replan::counting() {
                crate::replan::GLOBAL.plan_made();
            }
            let mut writers: Vec<Arc<crate::shadow::Shadow>> = Vec::new();
            for item in &line.line {
                if let Late::Run(flight) = item {
                    for (shadow, _) in &flight.back {
                        if !writers.iter().any(|w| w.id() == shadow.id()) {
                            writers.push(shadow.clone());
                        }
                    }
                }
            }
            (line.by_copy.clone(), line.written.clone(), writers, moves)
        };
        // Per (refreshed, writer): the copies and the title ranges, joined.
        let mut pairs: Vec<(Arc<crate::shadow::Shadow>, Arc<crate::shadow::Shadow>, Vec<(usize, usize)>)> = Vec::new();
        let mut served = 0u64;
        for (shadow, from, to) in refreshed {
            if !touches(&written, from, to) || under_others(&by, shadow.id(), from, to).0 == 0 {
                continue;
            }
            let refs = card_refs(&by, shadow.id(), shadow.span(), from, to)?;
            if refs.is_empty() {
                return Err(NotOnCard::Outside);
            }
            if let Some(why) = refreshed_refused(crate::picked::on(), shadow.written()) {
                return Err(why);
            }
            served += 1;
            for r in refs {
                let writer = match writers.iter().find(|w| w.id() == r.writer) {
                    Some(w) => w.clone(),
                    None => {
                        // (Being landed: out of the line, still in `by`.) A
                        // copy that is there, never a new one.
                        let span = by.iter().find(|w| w.copy == r.writer).map(|w| w.span).ok_or(NotOnCard::NoWriter)?;
                        crate::shadow::peek(span.0, span.1).filter(|s| s.id() == r.writer).ok_or(NotOnCard::NoWriter)?
                    }
                };
                if writer.in_place() || writer.buffer.as_raw() == shadow.buffer.as_raw() {
                    return Err(NotOnCard::SameBuffer);
                }
                match pairs.iter_mut().find(|p| Arc::ptr_eq(&p.0, &shadow) && Arc::ptr_eq(&p.1, &writer)) {
                    Some(p) => join_ranges(&mut p.2, [(r.at, r.at + r.len)]),
                    None => pairs.push((shadow.clone(), writer, vec![(r.at, r.at + r.len)])),
                }
            }
        }
        if pairs.is_empty() {
            return Ok(None);
        }
        // A buffer read by one copy and written by another: refused.
        if pairs.iter().any(|(_, w, _)| pairs.iter().any(|(s, ..)| s.buffer.as_raw() == w.buffer.as_raw())) {
            return Err(NotOnCard::SameBuffer);
        }
        let planned: Vec<FromWriter> = pairs
            .into_iter()
            .flat_map(|(s, w, ranges)| ranges.into_iter().map(move |(a, e)| (s.clone(), w.clone(), a, e - a)))
            .collect();
        let pooled = {
            // SAFETY: our fence.
            let completed = unsafe { self.fence.GetCompletedValue() };
            let mut lists = FROM_WRITERS_LISTS.lock().unwrap_or_else(|e| e.into_inner());
            release_done(&mut lists, completed);
            lists.iter().position(|l| l.0 <= completed).map(|i| lists.swap_remove(i).1)
        };
        let list = pooled.or_else(|| self.make_prelude()).ok_or(NotOnCard::NoList)?;
        Ok(Some((planned, list, served, moves)))
    }

    /// Whether the title wrote the bytes of a writer of `planned` since its
    /// copy took them (`Shadow::title_wrote_in`, after the submission's
    /// asking, whether or not its flight is still declared): that copy holds
    /// older title bytes where its shaders did not write.
    fn from_writers_stale(planned: &[FromWriter]) -> bool {
        use crate::shadow::TitleWrote;
        let mut stale = false;
        for (_, writer, at, len) in planned {
            let found = writer.title_wrote_in(*at, *len);
            let i = match found {
                TitleWrote::Untouched => 0,
                TitleWrote::PageNotBytes => 1,
                TitleWrote::Bytes => 2,
                TitleWrote::Unknown => 3,
            };
            TITLE_WROTE[i].fetch_add(1, Ordering::Relaxed);
            if matches!(found, TitleWrote::PageNotBytes | TitleWrote::Bytes | TitleWrote::Unknown) {
                TITLE_WROTE[4].fetch_add(*len as u64, Ordering::Relaxed);
            }
            stale |= !found.holds();
        }
        stale
    }

    /// After the submission's asking, before its refreshes: whether the plan
    /// still holds ([`plan_holds`]); if the line moved, decided again once
    /// from what is in the air now (nothing under others any more: neither
    /// copies nor a wait). Waits where it does not hold.
    fn from_writers_checked(
        &self,
        submitted: &mut u64,
        runs: &[&HostList],
        parts: &[usize],
        ranges: &[(usize, usize)],
        plan: FromWriters,
    ) -> Option<FromWriters> {
        use std::cell::{Cell, RefCell};
        // `VICTORY_REPLAN_COUNT`: the first plan's pieces when it is made
        // again, and what the line had moved by when it was made.
        let counting = crate::replan::counting();
        let seen_at_plan = crate::replan::GLOBAL.plan_seen();
        let first: RefCell<Option<Vec<crate::replan::Piece>>> = RefCell::new(None);
        // (With the count: the first plan's readers, for the compare of
        // bytes after the last refreshes, [`compare_stale_pieces`].)
        let first_readers: RefCell<Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)>> = RefCell::new(Vec::new());
        let made_again = Cell::new(false);
        let flow = checked_flow(
            plan,
            |plan| {
                let _timed = crate::replan::CheckTimer::begin();
                plan_holds(plan.3, line_moves, || Self::from_writers_stale(&plan.0))
            },
            || self.plan_from_writers(runs, parts),
            |plan| {
                if counting && first.borrow().is_none() {
                    *first.borrow_mut() = Some(plan.0.iter().map(|(to, _, at, len)| (to.id(), *at, *len)).collect());
                    *first_readers.borrow_mut() = plan.0.iter().map(|(to, _, at, len)| (to.clone(), *at, *len)).collect();
                }
                from_writers_unused(plan)
            },
            || {
                made_again.set(true);
                FROM_WRITERS[4 + NotOnCard::ALL.len()].fetch_add(1, Ordering::Relaxed);
            },
            reask_after_again(crate::replan::ask(), ranges),
            line_moves,
            |plan| plan.3,
            // (`stale_under_flights` again, after an asking made again: only
            // with the switch, as the asking is.)
            || crate::replan::ask() && !stale_under_flights(runs).is_empty(),
        );
        if counting && made_again.get() {
            use crate::replan::Again;
            let before = first.take().unwrap_or_default();
            let (end, after) = match &flow {
                Checked::Send(p) => (Again::Send, p.0.iter().map(|(to, _, at, len)| (to.id(), *at, *len)).collect()),
                Checked::Nothing => (Again::Nothing, Vec::new()),
                Checked::Wait(_) => (Again::Wait, Vec::new()),
            };
            crate::replan::GLOBAL.again_ended(end, seen_at_plan, &before, &after);
            if end == Again::Send {
                let readers = first_readers.take();
                let left = crate::replan::GLOBAL.dropped_ranges(&before, &after);
                let mut todo = CHECK_STALE.lock().unwrap_or_else(|e| e.into_inner());
                for (copy, at, len, exposed) in left {
                    if let Some((reader, _, _)) = readers.iter().find(|(r, _, _)| r.id() == copy) {
                        todo.push((reader.clone(), at, len, exposed));
                    }
                }
            }
        }
        match flow {
            Checked::Send(plan) => return Some(plan),
            Checked::Nothing => {
                FROM_WRITERS[5 + NotOnCard::ALL.len()].fetch_add(1, Ordering::Relaxed);
                return None;
            }
            Checked::Wait(why) => from_writers_refused(why),
        }
        self.wait_for_other_writers(submitted, &refreshes_for_submit(runs, parts));
        None
    }

    /// Records `planned` into `list` and sends it in a call of its own: after
    /// the copies in the card's memory were brought up to date
    /// ([`Host::card_before`]), ahead of the submission's lists. `done`: the
    /// value of the host fence behind the submission.
    fn send_from_writers(&self, plan: FromWriters, done: u64, number: u64) {
        if let Some(recorded) = self.record_from_writers(plan, done, number, false) {
            // SAFETY: a closed list of ours; live buffers, held until `done`.
            unsafe { self.queue.ExecuteCommandLists(&[Some(recorded)]) };
        }
    }

    /// [`Host::send_from_writers`]'s list recorded and its notes made; with
    /// `keep` ([`split_send`]) it comes back, closed, for the sender to put on
    /// the queue in the submission's place; else it goes to the queue here.
    fn record_from_writers(
        &self,
        (planned, list, served, _): FromWriters,
        done: u64,
        number: u64,
        keep: bool,
    ) -> Option<ID3D12CommandList> {
        let mut kept = None;
        let (sources, dests) = {
            let (mut sources, mut dests): (Vec<&ID3D12Resource>, Vec<&ID3D12Resource>) = (Vec::new(), Vec::new());
            for (to, from, ..) in &planned {
                if !sources.iter().any(|b| b.as_raw() == from.buffer.as_raw()) {
                    sources.push(&from.buffer);
                }
                if !dests.iter().any(|b| b.as_raw() == to.buffer.as_raw()) {
                    dests.push(&to.buffer);
                }
            }
            (sources, dests)
        };
        let mut after: Vec<D3D12_RESOURCE_BARRIER> =
            sources.iter().map(|b| transition(b, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON)).collect();
        after.extend(dests.iter().map(|b| transition(b, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON)));
        let (allocator, gl) = &list;
        // SAFETY: the list's last run is done (its fence value was reached,
        // or it is new); live buffers, held until this one is done, and the
        // ranges lie in both copies ([`card_refs`]). Each buffer is in the
        // common state at the call's start and promoted by its first use; no
        // buffer is both read and written ([`Host::plan_from_writers`]).
        let recorded = unsafe {
            (|| -> windows::core::Result<()> {
                allocator.Reset()?;
                gl.Reset(allocator, None)?;
                // What earlier lists' shaders wrote, first.
                gl.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                            pResource: std::mem::ManuallyDrop::new(None),
                        }),
                    },
                }]);
                for (to, from, at, len) in &planned {
                    gl.CopyBufferRegion(&to.buffer, to.offset(*at as u64), &from.buffer, from.offset(*at as u64), *len as u64);
                }
                gl.ResourceBarrier(&after);
                gl.Close()?;
                if keep {
                    kept = Some(gl.cast()?);
                } else {
                    self.queue.ExecuteCommandLists(&[Some(gl.cast()?)]);
                }
                Ok(())
            })()
        };
        if let Err(e) = recorded {
            fail(format_args!("the bytes of other copies' flights could not be copied on the card ({e})"));
        }
        FROM_WRITERS[0].fetch_add(served, Ordering::Relaxed);
        FROM_WRITERS[1].fetch_add(planned.iter().map(|p| p.3 as u64).sum(), Ordering::Relaxed);
        FROM_WRITERS[2].fetch_add(planned.len() as u64, Ordering::Relaxed);
        FROM_WRITERS[3].fetch_add(1, Ordering::Relaxed);
        // Its CPU side does not hold them: sent whole at the next refresh;
        // in the PC's memory left alone until this copy and the flights ahead
        // of it that write them are done (`Shadow::card_ahead`).
        for (to, _, at, len) in &planned {
            to.card_ahead(*at, *len, done, number);
        }
        // `stretch_route` L: what serves the refreshed copies.
        if crate::stretchroute::on() {
            for (to, from, at, len) in &planned {
                crate::stretchroute::served(to.id(), from.id(), *at, *at + *len);
            }
        }
        let held = planned.into_iter().flat_map(|(to, from, ..)| [to, from]).collect();
        FROM_WRITERS_LISTS.lock().unwrap_or_else(|e| e.into_inner()).push((done, list, held));
        kept
    }

    /// [`Host::execute`], or with `late` the first half of
    /// [`Host::execute_late`]: the lists are prepared and sent, and what is
    /// to be done once they have run comes back with the submission lock
    /// still held.
    ///
    /// `parts`: the lists of `runs` at which another part begins
    /// ([`joins`]): those go to the queue in calls of their own, one after the
    /// other, as they would have.
    fn submit<'a>(
        &'a self,
        runs: &[&HostList],
        parts: &[usize],
        late: bool,
        preplan: Option<card_steps::Preplan>,
        publish: bool,
    ) -> Option<(std::sync::MutexGuard<'a, u64>, Sent)> {
        let _submitting = crate::watch::submitwait::submitting();
        // `prep_split`: this submission's time cut at each stage
        // (`prep_split`; at 0 no clock is read).
        let mut lap = crate::prepsplit::Lap::begin();
        #[cfg(feature = "diagnostics")]
        let called = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        crate::copystat::submission_begins();
        // One submission at a time from preparation to copy-back: snapshots
        // and the ranges shaders write are per host copy, not per submission.
        let mut stage = crate::timeline::span("submit: the submission lock");
        let mut submitted = self.submitted.lock().unwrap_or_else(|e| e.into_inner());
        // What goes to the queue from here goes behind what was published
        // ([`split_send`]; unset, nothing ever is and this returns at once).
        if !publish {
            wait_sent();
        }
        // `stretch_route`: this submission's number and what the line's
        // flights declare, for what its preparing gives copies (switch off:
        // not looked at). Flights join the line only under this lock.
        let _route = crate::stretchroute::Submission::begin(|| (STARTED.load(Ordering::Acquire) + 1, line().written.clone()));
        // Upscalings these lists recorded, in submission order: the next
        // present tags the latest (frame generation).
        for run in runs {
            let id = run.take_upscale();
            if id != 0 {
                crate::streamline::submitted(id);
            }
            let id = run.take_hudless();
            if id != 0 {
                crate::streamline::hudless_submitted(id);
            }
        }
        let was_working = working(true);
        submitting(1, runs.len());
        lap.beside(crate::prepsplit::beside::LOCK);
        #[cfg(feature = "diagnostics")]
        let ahead = Split::begin();
        #[cfg(feature = "diagnostics")]
        SPLIT[11].fetch_add(called.elapsed().as_nanos() as u64, Ordering::Relaxed);
        // The submission's one asking, by a thread of its own meanwhile
        // (`crate::watch::ask_beside`); `redo`: it is made again where it
        // was, for what flights landed since.
        let ask_first = crate::perf::ASK_FIRST.on() && !upcheck::on();
        let mut beside = if late && crate::watch::once() && (ask_first || crate::watch::ask_beside()) {
            let early = asked_spans(runs);
            crate::watch::AskBeside::start(early.clone()).map(|asking| (asking, early))
        } else {
            None
        };
        let mut redo = false;
        // The beside asking covered this submission's spans, and nothing was
        // awaited or settled since (`asked_beside_stands`): the front refresh
        // asks nothing again (foxhound pull request 460, adapted).
        let mut asked_beside = false;
        stage.next("submit: steps given to the card");
        // Flights in the air ([`late`]): a submission that is waited for
        // settles them first, one sent ahead only if preparing it reads
        // what they write.
        // Or the reads are done on the card, behind the flights.
        #[cfg(feature = "diagnostics")]
        let mut redirect_wait = None;
        let own = if late {
            self.card_steps(
                runs, preplan,
                #[cfg(feature = "diagnostics")]
                &mut redirect_wait,
            )
        } else {
            None
        };
        lap.beside(crate::prepsplit::beside::CARD_PLAN);
        #[cfg(feature = "diagnostics")]
        ahead.part(12);
        stage.next("submit: waiting for flights it reads from");
        if !late {
            self.settle(&mut submitted, WHY_SYNC);
        } else if own.is_none()
            && let Some(why) = late_blocked(runs)
        {
            redo = true;
            #[cfg(feature = "diagnostics")]
            let timer = redirect_wait.map(|wait| (wait, std::time::Instant::now()));
            if relay_exact() && why == WHY_READ {
                // Only until the flights that may write what is read have
                // landed: their copy-back's end, not the card's other work.
                relay_wait(why, |line| {
                    blocked_by(line.blocking(), runs, false).is_none() && !card_steps::copied_read(&card_steps::copies(line), runs)
                });
            } else {
                self.settle(&mut submitted, why);
            }
            #[cfg(feature = "diagnostics")]
            if let Some((wait, began)) = timer {
                wait.finished(began.elapsed());
            }
        }
        lap.beside(crate::prepsplit::beside::WAITS);
        #[cfg(feature = "diagnostics")]
        ahead.part(13);
        // Descriptors the title copied into placed heaps directly, before
        // command lists that index those slots are submitted.
        let heaps_synced = crate::descriptor::begin_sync_heaps();
        // That list runs first, and is one of the submission's from here on.
        let with: Vec<&HostList>;
        let runs = match &own {
            Some(own) => {
                with = std::iter::once(own.list()).chain(runs.iter().copied()).collect();
                &with[..]
            }
            None => runs,
        };
        let parts: Vec<usize> = parts.iter().map(|&n| n + usize::from(own.is_some())).collect();
        stage.next("submit: the sweep");
        let behind = late && flying();
        // Before this submission counts as started: what the sweep lets go
        // of is named by no list, and nothing runs now (behind flights the
        // sweep waits for a submission that finds none in the air: there is
        // one at every present).
        static SWEPT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if !behind {
            if upcheck::on() {
                upcheck::at_rest(self);
            }
            sweep();
            SWEPT.store(now_ms(), Ordering::Relaxed);
        } else if late_free_present()
            && now_ms() > SWEPT.load(Ordering::Relaxed) + Self::sweep_every_ms(crate::residency::pressured())
        {
            // With the present sent ahead nothing else brings a moment
            // with nothing in the air: one is made for the sweep.
            redo = true;
            self.settle(&mut submitted, WHY_SYNC);
            if upcheck::on() {
                upcheck::at_rest(self);
            }
            sweep();
            SWEPT.store(now_ms(), Ordering::Relaxed);
        }
        let behind = late && flying();
        // Refreshes over title bytes that flights write through other host
        // copies: counted (the frame line's "refreshes under other copies'
        // writes in the air") when they are waited for, or with
        // VICTORY_UNDER_OTHERS_COUNT=1; else not looked for.
        // With VICTORY_REFRESH_FROM_WRITERS=1 the writers' bytes are copied
        // on the card instead where that can be done ([`card_refs`]), and
        // waited for where not.
        let mut from_writers: Option<FromWriters> = None;
        if refresh_from_writers() || crate::shadow::any_ahead() {
            // SAFETY: our fence.
            let completed = unsafe { self.fence.GetCompletedValue() };
            FENCE_FIRST.store(completed, Ordering::Release);
            FENCE_SEEN.store(completed, Ordering::Release);
        }
        if behind && looks_under_others(refresh_waits_writers() || refresh_from_writers(), under_others_counted()) {
            let refreshes = refreshes_for_submit(runs, &parts);
            let found = count_under_others(&refreshes);
            match under_others_do(found, refresh_waits_writers(), refresh_from_writers(), || self.plan_from_writers(runs, &parts)) {
                UnderOthersDo::Nothing => {
                    // (Counted: what is sent from title memory under them.)
                    if found && under_others_counted() {
                        let (by, flights) = {
                            let line = line();
                            (line.by_copy.clone(), line_writes(&line))
                        };
                        note_sent_under(&by, &flights, &refreshes);
                    }
                }
                UnderOthersDo::Card(plan) => from_writers = plan,
                UnderOthersDo::Wait(why) => {
                    if let Some(why) = why {
                        from_writers_refused(why);
                    }
                    self.wait_for_other_writers(&mut submitted, &refreshes);
                    // The landings wrote title memory: the asking is made again.
                    redo = true;
                }
            }
        }
        stage.next("submit: gathering what to ask about");
        let this_submission = STARTED.fetch_add(1, Ordering::AcqRel) + 1;
        // The ranges shaders write are counted for it (with the relay).
        crate::shadow::preparing(this_submission);
        let started = std::time::Instant::now();
        // (The frame line's preparing is from here.)
        lap.beside(crate::prepsplit::beside::SWEEP);
        lap.preparing();
        #[cfg(feature = "diagnostics")]
        ahead.part(14);
        #[cfg(feature = "diagnostics")]
        let lock = (started - called).as_micros() as u64;
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::Submissions, 1);
        let mut lists: Vec<Option<ID3D12CommandList>> = Vec::with_capacity(2 * runs.len());
        // Where each run's lists start in `lists`.
        let mut firsts = Vec::with_capacity(runs.len());
        let mut batch = Batch {
            // `VICTORY_PRELUDE_SHARED_ALLOC`: the last-key cache of `add`
            // with it (off: one hash lookup more per step, as before).
            last_cache: prelude_shared_alloc(),
            ..Batch::default()
        };
        // (`VICTORY_CHEAP_PREP`: read once, for the whole submission.)
        if crate::perf::CHEAP_PREP.on() {
            batch.keyed = Some(Box::default());
        }
        #[cfg(feature = "diagnostics")]
        let split = Split::begin();
        // The time a settle of flights takes inside this preparing: the
        // wait for the card and the copy-back have their own places on the
        // frame line (run 92 showed them twice, "preparing" 250 ms for 135).
        let mut settled = std::time::Duration::ZERO;
        // One write-watch asking for everything the submission refreshes
        // (`VICTORY_ASK_ONCE`): per copy, the span of its refreshed ranges.
        if crate::watch::once() {
            // (Asked beside: what the list of steps on the card refreshes
            // is the rest.)
            let (ranges, also) = match &beside {
                Some((_, early)) => {
                    let also = own.as_ref().map(|own| asked_spans(&[own.list()])).unwrap_or_default();
                    (early.iter().chain(&also).copied().collect(), also)
                }
                None => (asked_spans(runs), Vec::new()),
            };
            #[cfg(feature = "diagnostics")]
            SPLIT[8].fetch_add(split.so_far(), Ordering::Relaxed);
            lap.stage(crate::prepsplit::stage::GATHER);
            stage.next("submit: asking the write watch");
            match beside.take().map(|(asking, _)| asking.end() && !redo) {
                Some(true) => {
                    BESIDE_USED.fetch_add(1, Ordering::Relaxed);
                    if ask_first {
                        crate::watch::ask_uncovered(&ranges);
                        // The beside thread asked about these spans already:
                        // what it holds stands, and what it does not is left
                        // to `writes`. The front refresh need not ask again.
                        asked_beside = true;
                    } else {
                        crate::watch::ask_also(&also);
                    }
                }
                Some(false) => {
                    BESIDE_USED.fetch_add(1 << 32, Ordering::Relaxed);
                    crate::watch::ask_once(&ranges);
                }
                None => crate::watch::ask_once(&ranges),
            }
            lap.stage(crate::prepsplit::stage::ASK);
            #[cfg(feature = "diagnostics")]
            split.part(0);
            stage.next("submit: title bytes under flights' writes");
            // Behind flights: the title wrote memory that a flight's shaders
            // may write too, and this submission refreshes it. The flights
            // are settled, and the asking made again: the copy-back wrote
            // title memory, which other copies of it must see.
            if upcheck::on() {
                upcheck::order(runs);
                if behind {
                    upcheck::reads(runs);
                }
            }
            let stale = if behind { stale_under_flights(runs) } else { Vec::new() };
            if !stale.is_empty() {
                lap.stage(crate::prepsplit::stage::UNDER);
                let settling = std::time::Instant::now();
                self.settle_stale(&mut submitted, runs, stale, &ranges);
                settled += settling.elapsed();
                lap.beside(crate::prepsplit::beside::SETTLES);
                // A flight was settled: the asking was made again after it,
                // so the beside asking no longer stands for these spans.
                asked_beside = false;
            }
            // The plan holds only for the line it was made against, and
            // for writers the title did not write since: else decided
            // again, or the wait after all and the asking again (as for
            // `stale`).
            if let Some(plan) = from_writers.take() {
                lap.stage(crate::prepsplit::stage::UNDER);
                let settling = std::time::Instant::now();
                from_writers = self.from_writers_checked(&mut submitted, runs, &parts, &ranges, plan);
                // (Flights may have landed: title memory written.)
                if from_writers.is_none() {
                    crate::watch::ask_once(&ranges);
                    // A flight was waited for: the beside asking no longer
                    // stands for these spans.
                    asked_beside = false;
                }
                settled += settling.elapsed();
                lap.beside(crate::prepsplit::beside::SETTLES);
            }
        } else if behind && !stale_under_flights(runs).is_empty() {
            lap.stage(crate::prepsplit::stage::UNDER);
            let settling = std::time::Instant::now();
            self.settle(&mut submitted, WHY_STALE);
            settled += settling.elapsed();
            lap.beside(crate::prepsplit::beside::SETTLES);
        }
        // (The beside asking stands only if nothing since wrote title memory:
        // `asked_beside_stands`.)
        batch.asked_beside = asked_beside_stands(crate::watch::once(), ask_first, asked_beside, redo);
        lap.stage(crate::prepsplit::stage::UNDER);
        #[cfg(feature = "diagnostics")]
        split.part(1);
        // What flights in the air may write.
        let air = line().written.clone();
        stage.next("submit: refreshes ahead of writes");
        // After every wait of this submission (for writers, stale ranges, a
        // settle): what the refreshes leave alone is decided by the fence as
        // it is now, not as it was before those waits.
        if refresh_from_writers() || crate::shadow::any_ahead() {
            // SAFETY: our fence.
            fence_before_refreshes(unsafe { self.fence.GetCompletedValue() });
        }
        if under_others_counted() {
            hash_sent_under();
        }
        let mut _planned_ahead = PlannedAheadGuard::new(
            refresh_from_writers_mode() == 2,
            from_writers.as_ref().map(|p| p.0.as_slice()).unwrap_or(&[]),
        );
        lap.stage(crate::prepsplit::stage::AIR);
        if refresh_front() {
            batch.refresh_front(runs, &parts);
        } else if ahead_of_writes() {
            batch.refresh_ahead(runs, |list, i| own.as_ref().is_some_and(|own| own.takes(list, i)));
        }
        lap.stage(crate::prepsplit::stage::FRONT);
        stage.next("submit: the lists' steps");
        // `VICTORY_PRELUDE_SHARED_ALLOC`: one allocator for all preludes of
        // this submission, made when the first list needs one (`None` until
        // then, so a submission with no preludes has no allocator).
        let shared_on = prelude_shared_alloc();
        let mut shared_preludes: Option<SharedPreludeAlloc> = None;
        for list in runs {
            list.run_deferred(&mut batch, &air, |i| own.as_ref().is_some_and(|own| own.takes(list, i)));
            firsts.push(lists.len());
            if shared_on {
                if let Some(plan) = list.prelude_plan() {
                    if shared_preludes.is_none() {
                        shared_preludes = SharedPreludeAlloc::take();
                    }
                    let recorded = match shared_preludes.as_mut() {
                        Some(shared) => list.record_shared_prelude(shared, &plan),
                        // None could be had: this list's own, as before.
                        None => list.record_own_prelude(&plan),
                    };
                    if let Some(prelude) = recorded {
                        lists.push(Some(prelude));
                    }
                }
            } else if let Some(prelude) = list.prelude() {
                lists.push(Some(prelude));
            }
            lists.push(list.list.cast().ok());
        }
        lap.stage(crate::prepsplit::stage::STEPS);
        batch.fill();
        stage.next("submit: the last refreshes");
        batch.flush();
        if crate::replan::counting() {
            compare_stale_pieces();
        }
        crate::watch::ask_once_end();
        lap.stage(crate::prepsplit::stage::FLUSH);
        #[cfg(feature = "diagnostics")]
        split.part(2);
        stage.next("submit: snapshots");
        // The snapshots of the ranges shaders may write, if they were left
        // for now (`crate::shadow::wide_back`): the refreshes are done, the
        // lists have not gone to the card.
        {
            #[cfg(feature = "diagnostics")]
            let snapshots = std::time::Instant::now();
            crate::shadow::take_snapshots();
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::SnapshotUs, snapshots.elapsed().as_micros() as u64);
        }
        lap.stage(crate::prepsplit::stage::SNAPSHOTS);
        #[cfg(feature = "diagnostics")]
        split.part(3);
        stage.next("submit: copies in the card's memory");
        // Copies in the card's memory: what changed on their CPU side goes
        // up ahead of the lists, and a compare of what the shaders may
        // write follows them in the same submission.
        let flown = late && relay();
        // (Published: the thread that sends it waits, for the flights ahead.)
        if flown && !publish && self.card_results_low() {
            lap.stage(crate::prepsplit::stage::DECLARE);
            let settling = std::time::Instant::now();
            self.settle(&mut submitted, WHY_MOST);
            settled += settling.elapsed();
            lap.beside(crate::prepsplit::beside::SETTLES);
        }
        // What shaders may write through views they pick: last, so that no
        // refresh of this submission leaves it alone.
        crate::passframe::prepared(runs.iter().map(|l| &l.pass_note));
        let picked = crate::picked::declare(runs);
        for (shadow, at, len) in &picked.written {
            shadow.writing(*at, *len);
        }
        let declared = declared_writes(runs);
        lap.stage(crate::prepsplit::stage::DECLARE);
        // Published: what goes up is taken here, before the next
        // submission's steps and refreshes write the CPU sides; the list that
        // sends it is recorded by the thread that sends ([`split_send`]).
        let (card, take) = if publish {
            (None, self.card_take(&declared, &picked))
        } else {
            (self.card_before(&declared, &picked, flown), None)
        };
        lap.stage(crate::prepsplit::stage::CARD);
        // Behind the copies in the card's memory brought up to date, ahead
        // of the lists: the writers' bytes over what the refreshes sent.
        _planned_ahead.clear();
        let mut from_writers_list = None;
        if let Some(plan) = from_writers.take() {
            if publish {
                from_writers_list = self.record_from_writers(plan, *submitted + 1, this_submission, true);
            } else {
                self.send_from_writers(plan, *submitted + 1, this_submission);
            }
            if refresh_from_writers_mode() == 2 && late {
                let key = crate::passframe::key(crate::passframe::Kind::Ahead);
                crate::passframe::fired(crate::passframe::Kind::Ahead, crate::frame::current(), crate::passframe::line_frame());
                crate::shadow::record_ahead_frame(key, this_submission);
            }
        }
        lap.stage(crate::prepsplit::stage::WRITERS);
        // The sends are taken: from here on the references hold what the
        // copies in the lists put.
        for (shadow, at, bytes) in batch.placed.drain(..) {
            shadow.placed_copy(at, &bytes);
        }
        // A title list can leave a buffer promoted to COPY_DEST. Buffers
        // decay to COMMON between ExecuteCommandLists calls, so submit
        // the compare separately before signalling this submission's fence.
        let check = card.as_ref().and_then(|c| c.check.clone()).map(|list| [Some(list)]);
        lap.stage(crate::prepsplit::stage::PLACED);
        #[cfg(feature = "diagnostics")]
        split.part(4);
        if publish {
            // Its fence value now, under the lock: what is sent later, by
            // any thread, signals a higher one. The rest is the sender's
            // ([`Host::send_published`]).
            *submitted += 1;
            if refresh_from_writers_mode() == 2 && crate::shadow::any_ahead() {
                crate::shadow::extend_ahead_for_frame(crate::passframe::key(crate::passframe::Kind::Ahead), *submitted);
            }
            let back = crate::picked::with(declared, &picked.written);
            let mut texture_back_ranges = Vec::new();
            let backs = crate::perf::READBACK_PENDING.on();
            for list in runs {
                texture_back_ranges.extend(list.deferred().readback_ranges(backs));
            }
            let writes = runs.iter().flat_map(|l| l.deferred().writes.clone()).collect();
            SUBMISSION_US[0].fetch_add(started.elapsed().saturating_sub(settled).as_micros() as u64, Ordering::Relaxed);
            lap.stage(crate::prepsplit::stage::TAIL);
            lap.prepared();
            submitting(0, 0);
            #[cfg(feature = "diagnostics")]
            crate::copystat::submission_ends(lock);
            let handoff = Handoff {
                number: this_submission,
                fence: *submitted,
                lists,
                firsts,
                parts,
                take,
                from_writers: from_writers_list,
                flown,
                heaps: heaps_synced,
            };
            let sent = Sent {
                number: this_submission,
                card: None,
                back,
                own,
                texture_back_ranges,
                writes,
                handoff: Some(Box::new(handoff)),
                prelude_alloc: shared_preludes.take(),
            };
            working(was_working);
            lap.beside(crate::prepsplit::beside::SENDING);
            return Some((submitted, sent));
        }
        stage.next("submit: waiting for the heaps' records");
        {
            let _heaps = crate::prepsplit::sub(crate::prepsplit::sub::HEAPS_WAIT);
            drop(heaps_synced);
        }
        // The slots that waited for a texture's host copy, before the
        // lists that may read them run.
        {
            let _waiting = crate::prepsplit::sub(crate::prepsplit::sub::MAKE_WAITING);
            crate::descriptor::make_waiting();
        }
        #[cfg(feature = "diagnostics")]
        split.part(15);
        let prepared = std::time::Instant::now();
        lap.stage(crate::prepsplit::stage::TAIL);
        lap.prepared();
        stage.next("submit: sending");
        // When it runs on the card, for the timeline.
        #[cfg(feature = "diagnostics")]
        let stamp = stamps::take();
        #[cfg(feature = "diagnostics")]
        if let Some((ahead, behind)) = stamp.and_then(stamps::lists) {
            lists.insert(0, Some(ahead));
            lists.push(Some(behind));
            firsts.iter_mut().for_each(|first| *first += 1);
        }
        #[cfg(feature = "diagnostics")]
        let sending = crate::timeline::ticks();
        if late {
            *submitted += 1;
            #[cfg(feature = "diagnostics")]
            if let Some([front, behind]) = self.span_lists() {
                lists.insert(0, Some(front));
                lists.push(Some(behind));
                firsts.iter_mut().for_each(|first| *first += 1);
            }
            let cuts: Vec<usize> = parts.iter().filter_map(|&n| firsts.get(n).copied()).collect();
            // SAFETY: closed lists; the fence is ours.
            let signalled = unsafe {
                let mut from = 0;
                for to in cuts.into_iter().chain([lists.len()]) {
                    self.queue.ExecuteCommandLists(&lists[from..to]);
                    from = to;
                }
                if let Some(check) = &check {
                    self.queue.ExecuteCommandLists(check);
                }
                self.queue.Signal(&self.fence, *submitted)
            };
            awake::sent(&self.device);
            #[cfg(feature = "diagnostics")]
            crate::timeline::sent(sending, *submitted, stamp);
            self.card_sent();
            stage.next("submit: noting what is in the air");
            if let Err(e) = signalled {
                fail(format_args!("a submission sent ahead could not be followed by a signal ({e})"));
            }
            if refresh_from_writers_mode() == 2 && crate::shadow::any_ahead() {
                crate::shadow::extend_ahead_for_frame(crate::passframe::key(crate::passframe::Kind::Ahead), *submitted);
            }
            #[cfg(feature = "diagnostics")]
            split.part(5);
            let back = crate::picked::with(declared, &picked.written);
            let mut texture_back_ranges = Vec::new();
            let backs = crate::perf::READBACK_PENDING.on();
            for list in runs {
                texture_back_ranges.extend(list.deferred().readback_ranges(backs));
            }
            let writes = runs.iter().flat_map(|l| l.deferred().writes.clone()).collect();
            SUBMISSION_US[0].fetch_add((prepared - started).saturating_sub(settled).as_micros() as u64, Ordering::Relaxed);
            submitting(0, 0);
            #[cfg(feature = "diagnostics")]
            crate::copystat::submission_ends(lock);
            let sent = Sent {
                number: this_submission,
                card,
                back,
                own,
                texture_back_ranges,
                writes,
                handoff: None,
                prelude_alloc: shared_preludes.take(),
            };
            working(was_working);
            lap.beside(crate::prepsplit::beside::SENDING);
            return Some((submitted, sent));
        }
        // Diagnostics: each list on its own, timed (`VICTORY_GPU_TIMING`).
        #[cfg(feature = "diagnostics")]
        let groups: Vec<&[Option<ID3D12CommandList>]> = if timing() {
            firsts
                .iter()
                .zip(firsts.iter().skip(1).chain([&lists.len()]))
                .map(|(&a, &b)| &lists[a..b])
                .collect()
        } else {
            vec![&lists[..]]
        };
        #[cfg(not(feature = "diagnostics"))]
        let groups = [&lists[..]];
        submitting(2, runs.len());
        for (i, group) in groups.iter().enumerate() {
            *submitted += 1;
            let started = std::time::Instant::now();
            // SAFETY: closed lists; the fence and event are ours.
            unsafe {
                self.queue.ExecuteCommandLists(group);
                if i + 1 == groups.len() && let Some(check) = &check {
                    self.queue.ExecuteCommandLists(check);
                }
                self.card_sent();
                let waited = self
                    .queue
                    .Signal(&self.fence, *submitted)
                    .and_then(|()| self.fence.SetEventOnCompletion(*submitted, self.event));
                #[cfg(feature = "diagnostics")]
                crate::timeline::sent(sending, *submitted, stamp);
                match waited {
                    Ok(()) => {
                        working(false);
                        #[cfg(feature = "diagnostics")]
                        let _card = crate::timeline::card_wait(Some(*submitted));
                        WaitForSingleObject(self.event, INFINITE);
                        stood(started);
                        working(true);
                    }
                    Err(e) => tracing::warn!(error = %e, "host submission not waited for"),
                }
            }
            // With timing on each group is one of `runs`: every
            // command's time on the card goes to the sums by pipeline.
            #[cfg(feature = "diagnostics")]
            if timing() {
                // SAFETY: a plain query.
                let frequency = unsafe { self.queue.GetTimestampFrequency() }.unwrap_or(1);
                for (ms, op) in runs[i].slowest(frequency, usize::MAX) {
                    crate::copystat::command_took(&op, ms);
                }
            }
            // A submission of one list was never named here (`groups.len()
            // > 1` was the test): the two 50 ms lists of the gameplay
            // frame, each a submission of its own, printed nothing.
            #[cfg(feature = "diagnostics")]
            if timing() && started.elapsed() > std::time::Duration::from_millis(50) {
                // SAFETY: a plain query.
                let frequency = unsafe { self.queue.GetTimestampFrequency() }.unwrap_or(1);
                let commands = runs[i].notes.lock().unwrap_or_else(|e| e.into_inner()).len();
                tracing::warn!(ms = started.elapsed().as_millis(), commands, "slow host list");
                for (ms, op) in runs[i].slowest(frequency, 6) {
                    tracing::warn!("slow list command, {ms:.1} ms: {op}");
                }
            }
            let _ = (i, started);
        }
        // The waits above are done: every list recorded from the shared
        // allocator finished (a later submission may reset it).
        drop(shared_preludes);
        // (A synchronous submission: its wait for the card with it.)
        lap.beside(crate::prepsplit::beside::SENDING);
        let _ = &firsts;
        FINISHED.store(this_submission, Ordering::Release);
        bury(this_submission, burial::SUBMIT);
        let gpu = prepared.elapsed();
        SUBMISSION_US[0].fetch_add((prepared - started).as_micros() as u64, Ordering::Relaxed);
        SUBMISSION_US[1].fetch_add(gpu.as_micros() as u64, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        crate::copystat::card_waited(gpu.as_micros() as u64, || {
            let pipelines: std::collections::BTreeSet<String> = runs
                .iter()
                .flat_map(|l| l.pipelines.lock().unwrap_or_else(|e| e.into_inner()).clone())
                .collect();
            let text = format!("{} lists, pipelines {pipelines:?}", runs.len());
            text.chars().take(1200).collect()
        });
        // The host resets a device whose submission runs for about 2 s.
        if gpu > std::time::Duration::from_millis(250) {
            let pipelines: std::collections::BTreeSet<String> = runs
                .iter()
                .flat_map(|l| l.pipelines.lock().unwrap_or_else(|e| e.into_inner()).clone())
                .collect();
            tracing::warn!(ms = gpu.as_millis(), lists = runs.len(), ?pipelines, "slow host submission");
        }
        // SAFETY: a plain query.
        if unsafe { self.device.GetDeviceRemovedReason() }.is_err() {
            fail(format_args!(
                "host GPU device removed after a submission of {} lists{}{}",
                runs.len(),
                self.removal_data(runs),
                last_notes(runs)
            ));
        }
        submitting(3, runs.len());
        stage.next("submit: copying back");
        // What shaders wrote goes back before the bottom-of-pipe writes,
        // which tell the title the GPU is done; each range once per
        // submission, however many dispatches declared it (the world's
        // passes declare the same big ranges dozens of times).
        let copying = std::time::Instant::now();
        // For copies in the card's memory the compare has run there: the
        // pieces that differ are fetched and merged.
        if let Some(card) = &card {
            self.card_back(card, &mut submitted, &mut std::collections::HashSet::new());
        }
        let back = crate::picked::with(declared, &picked.written);
        hand_back(&back);
        if let Some(card) = card {
            self.card_done(card);
        }
        #[cfg(feature = "diagnostics")]
        if !back.is_empty() {
            crate::copystat::add(crate::copystat::C::BackSubmissions, 1);
        }
        // Nothing of this submission goes back to the title: no range of
        // shader writes, no value written when it is done. The wait for
        // such a one is only for order and for what the card still holds.
        #[cfg(feature = "diagnostics")]
        if back.is_empty() && runs.iter().all(|l| l.deferred().writes.is_empty()) {
            use crate::copystat::{C, add};
            add(C::NothingBack, 1);
            add(C::NothingBackUs, gpu.as_micros() as u64);
        }
        COPY_BACK[0].fetch_add(copying.elapsed().as_micros() as u64, Ordering::Relaxed);
        // (`texback_dedupe`: not across a list whose values are written.)
        let plan = texback_plan(runs, |list| !list.deferred().writes.is_empty());
        for (n, list) in runs.iter().enumerate() {
            // Read backs first: a value written at the bottom of the pipe
            // may be what tells the title that they are there.
            read_backs_but(list, plan.as_ref().map_or(&[][..], |p| &p[n][..]));
            for &(at, what, bytes) in &list.deferred().writes {
                what.write(at as *mut u8, bytes);
            }
        }
        self.log_messages();
        submitting(0, 0);
        #[cfg(feature = "diagnostics")]
        crate::copystat::submission_ends(lock);
        // With the relay: nothing is in the air now, so no fetch still to
        // be merged is older than the sends to card copies so far, and
        // their notes can go.
        if relay() {
            crate::shadow::relay_fetched(*QUEUE_ORDER.lock().unwrap_or_else(|e| e.into_inner()));
        }
        working(was_working);
        None
    }

    /// With `VICTORY_D3D12_DRED`: the faulting address and the allocations
    /// it lies in (by the names we give them) or the title memory copy just
    /// below it; for each list that did not finish, the command it stopped
    /// at and what the draws and dispatches in flight there run (or, in
    /// lists that never started, the pipelines they bind).
    fn removal_data(&self, runs: &[&HostList]) -> String {
        let Ok(dred) = self.device.cast::<ID3D12DeviceRemovedExtendedData1>() else {
            return String::new();
        };
        let mut text = String::new();
        let mut fault_va = None;
        // SAFETY: the outputs are the runtime's, valid while the device
        // lives; nodes are walked as linked, histories have their counts.
        unsafe {
            if let Ok(fault) = dred.GetPageFaultAllocationOutput1()
                && fault.PageFaultVA != 0
            {
                let va = fault.PageFaultVA;
                fault_va = Some(va);
                text.push_str(&format!("; page fault at {va:#x}"));
                for (what, head) in [
                    ("inside", fault.pHeadExistingAllocationNode),
                    ("inside freed", fault.pHeadRecentFreedAllocationNode),
                ] {
                    let mut names = Vec::new();
                    let mut node = head;
                    while let Some(n) = node.as_ref()
                        && names.len() < 8
                    {
                        let name = if n.ObjectNameW.is_null() {
                            "unnamed".to_owned()
                        } else {
                            n.ObjectNameW.to_string().unwrap_or_default()
                        };
                        names.push(format!("{name} (type {})", n.AllocationType.0));
                        node = n.pNext;
                    }
                    if !names.is_empty() {
                        text.push_str(&format!("; {what} {names:?}"));
                    }
                }
                text.push_str(&crate::shadow::near(va));
                text.push_str(&crate::descriptor::host::near_heaps(va));
                #[cfg(feature = "diagnostics")]
                text.push_str(&crate::book::at_loss(va));
            }
            // The plain output: the extended one (with marker texts) came
            // back without stopped lists on this host.
            if dred_faults() {
                return text;
            }
            let crumbs = match dred.GetAutoBreadcrumbsOutput() {
                Ok(crumbs) => crumbs,
                Err(e) => {
                    text.push_str(&format!("; no breadcrumbs ({e})"));
                    return text;
                }
            };
            // Every list's progress (done/count), in the runtime's order.
            let mut progress = Vec::new();
            let mut node = crumbs.pHeadAutoBreadcrumbNode;
            while let Some(p) = node.as_ref() {
                let done = p.pLastBreadcrumbValue.as_ref().copied().unwrap_or(0);
                let ours = p.pCommandList.as_ref().map(|l| l.as_raw());
                let index = runs.iter().position(|r| Some(r.list.as_raw()) == ours);
                progress.push(format!("{done}/{} {index:?}", p.BreadcrumbCount));
                node = p.pNext;
            }
            text.push_str(&format!("; breadcrumbs (done/count, list) {progress:?}"));
            let mut plain = crumbs.pHeadAutoBreadcrumbNode;
            while let Some(p) = plain.as_ref() {
                let done = p.pLastBreadcrumbValue.as_ref().copied().unwrap_or(0);
                if done < p.BreadcrumbCount && !p.pCommandHistory.is_null() {
                    let history =
                        std::slice::from_raw_parts(p.pCommandHistory, p.BreadcrumbCount as usize);
                    text.push_str(&format!(
                        "; a list stopped at command {done} of {} (op {})",
                        p.BreadcrumbCount, history[done as usize].0
                    ));
                    let list = p.pCommandList.as_ref().map(|l| l.as_raw());
                    let run = runs.iter().find(|r| Some(r.list.as_raw()) == list);
                    let named = [
                        (!p.pCommandListDebugNameW.is_null()).then(|| p.pCommandListDebugNameW.to_string().unwrap_or_default()),
                        (!p.pCommandListDebugNameA.is_null()).then(|| {
                            std::ffi::CStr::from_ptr(p.pCommandListDebugNameA.cast()).to_string_lossy().into_owned()
                        }),
                    ]
                    .into_iter()
                    .flatten()
                    .next()
                    .unwrap_or_default();
                    text.push_str(&format!(" of \"{named}\""));
                    // Not one of the caller's: by the name.
                    #[cfg(feature = "diagnostics")]
                    let by_name = list_number(&named).and_then(|n| {
                        let all = LIST_NOTES.lock().unwrap_or_else(|e| e.into_inner());
                        all.get(&n).map(|(notes, pipelines, _)| (notes.upgrade(), pipelines.upgrade()))
                    });
                    #[cfg(feature = "diagnostics")]
                    let indirects = run.map(|r| r.indirects.clone()).or_else(|| {
                        let n = list_number(&named)?;
                        LIST_NOTES.lock().unwrap_or_else(|e| e.into_inner()).get(&n)?.2.upgrade()
                    });
                    #[cfg(not(feature = "diagnostics"))]
                    #[allow(clippy::type_complexity)]
                    let by_name: Option<(Option<()>, Option<std::sync::Arc<Mutex<std::collections::BTreeSet<String>>>>)> = None;
                    #[cfg(feature = "diagnostics")]
                    let noted = run.map(|r| r.notes.clone()).or_else(|| by_name.as_ref().and_then(|b| b.0.clone()));
                    let bound = run.map(|r| r.pipelines.clone()).or_else(|| by_name.as_ref().and_then(|b| b.1.clone()));
                    // The k-th marker command is the k-th note.
                    #[cfg(feature = "diagnostics")]
                    let markers: Vec<(u32, String)> = noted.map_or_else(Vec::new, |notes| {
                        let notes = notes.lock().unwrap_or_else(|e| e.into_inner());
                        history
                            .iter()
                            .enumerate()
                            .filter(|(_, op)| **op == D3D12_AUTO_BREADCRUMB_OP_SETMARKER)
                            .zip(notes.iter())
                            .map(|((at, _), (note, range))| {
                                let place = fault_va.zip(*range).map(|(va, r)| fault_in(va, r));
                                (at as u32, format!("{note}{}", place.unwrap_or_default()))
                            })
                            .collect()
                    });
                    #[cfg(not(feature = "diagnostics"))]
                    let markers: Vec<(u32, String)> = Vec::new();
                    #[cfg(not(feature = "diagnostics"))]
                    let _ = fault_va;
                    if done > 0 {
                        text.push_str(&in_flight(history, &markers, done as usize));
                    }
                    #[cfg(feature = "diagnostics")]
                    if let Some(indirects) = indirects {
                        text.push_str(&indirects_around(history, done as usize, &indirects));
                    }
                    // (Without markers a list that stopped midway says what
                    // it may have been at only by what it binds.)
                    if (done == 0 || markers.is_empty())
                        && let Some(bound) = bound
                    {
                        let pipelines = bound.lock().unwrap_or_else(|e| e.into_inner());
                        text.push_str(&format!(", its pipelines {pipelines:?}"));
                    }
                }
                plain = p.pNext;
            }
        }
        text
    }

    /// Moves the debug layer's messages into our log; returns the first
    /// error among them.
    pub(crate) fn log_messages(&self) -> Option<String> {
        let Some(queue) = &self.messages else {
            return None;
        };
        let mut first_error = None;
        // SAFETY: each message is read into a buffer of the size the queue
        // reports, then the queue is emptied.
        unsafe {
            for i in 0..queue.GetNumStoredMessages() {
                let mut size = 0;
                if queue.GetMessage(i, None, &mut size).is_err() || size == 0 {
                    continue;
                }
                let mut buffer = vec![0u64; size.div_ceil(8)];
                let message = buffer.as_mut_ptr().cast::<D3D12_MESSAGE>();
                if queue.GetMessage(i, Some(message), &mut size).is_ok() {
                    let m = &*message;
                    let text = std::slice::from_raw_parts(m.pDescription, m.DescriptionByteLength);
                    let text = String::from_utf8_lossy(text);
                    let text = text.trim_end_matches('\0');
                    tracing::warn!(id = m.ID.0, severity = m.Severity.0, "D3D12: {text}");
                    if m.Severity.0 <= D3D12_MESSAGE_SEVERITY_ERROR.0 && first_error.is_none() {
                        first_error = Some(text.to_owned());
                    }
                }
            }
            queue.ClearStoredMessages();
        }
        first_error
    }

    /// Interval (ms) before [`Host::present`] drains all flights for [`sweep`]
    /// when `late_free_present()` is active (`PR #340`: 15 s when unpressured,
    /// 1.5 s under memory pressure, or `VICTORY_SWEEP_EVERY_MS`).
    pub(crate) fn sweep_every_ms(pressured: bool) -> u64 {
        static OVERRIDE: OnceLock<Option<u64>> = OnceLock::new();
        let configured = *OVERRIDE.get_or_init(|| {
            std::env::var("VICTORY_SWEEP_EVERY_MS")
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|&v| v > 0)
        });
        configured.unwrap_or(if pressured { 1_500 } else { 15_000 })
    }

    /// A host render target view of `resource`, valid until it is recorded.
    pub(crate) fn rtv(
        &self,
        resource: Option<&ID3D12Resource>,
        desc: Option<&D3D12_RENDER_TARGET_VIEW_DESC>,
    ) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        let slot = self.next_rtv.fetch_add(1, Ordering::Relaxed) % RTV_RING;
        let handle = D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.rtv_cpu + (slot * self.rtv_size) as usize,
        };
        // SAFETY: a slot of our heap and a live resource, or none with a
        // description (a typed null view).
        unsafe {
            self.device
                .CreateRenderTargetView(resource, desc.map(|d| d as *const _), handle);
        }
        handle
    }

    /// A host depth view of `resource`, valid until it is recorded.
    pub(crate) fn dsv(
        &self,
        resource: &ID3D12Resource,
        desc: Option<&D3D12_DEPTH_STENCIL_VIEW_DESC>,
    ) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        let slot = self.next_dsv.fetch_add(1, Ordering::Relaxed) % RTV_RING;
        let handle = D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.dsv_cpu + (slot * self.dsv_size) as usize,
        };
        // SAFETY: a slot of our heap and a live resource.
        unsafe {
            self.device
                .CreateDepthStencilView(resource, desc.map(|d| d as *const _), handle);
        }
        handle
    }

    /// 1-descriptor shader-visible CBV/SRV/UAV fallback heap for directly-indexed root signatures.
    pub(crate) fn fallback_view_heap(&self) -> Option<&ID3D12DescriptorHeap> {
        self.fallback_view
            .get_or_init(|| {
                // SAFETY: plain 1-descriptor shader-visible heap + null SRV initialization.
                unsafe {
                    let heap: ID3D12DescriptorHeap = self
                        .device
                        .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                            NumDescriptors: 1,
                            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                            NodeMask: 0,
                        })
                        .ok()?;
                    let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                        Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT,
                        ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                            Buffer: D3D12_BUFFER_SRV::default(),
                        },
                    };
                    self.device.CreateShaderResourceView(
                        None,
                        Some(&desc),
                        heap.GetCPUDescriptorHandleForHeapStart(),
                    );
                    Some(heap)
                }
            })
            .as_ref()
    }

    /// 1-descriptor shader-visible Sampler fallback heap for directly-indexed root signatures.
    pub(crate) fn fallback_sampler_heap(&self) -> Option<&ID3D12DescriptorHeap> {
        self.fallback_sampler
            .get_or_init(|| {
                // SAFETY: plain 1-descriptor shader-visible sampler heap initialization.
                unsafe {
                    let heap: ID3D12DescriptorHeap = self
                        .device
                        .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                            Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
                            NumDescriptors: 1,
                            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                            NodeMask: 0,
                        })
                        .ok()?;
                    let desc = D3D12_SAMPLER_DESC {
                        Filter: D3D12_FILTER_MIN_MAG_MIP_POINT,
                        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                        MaxLOD: f32::MAX,
                        ..Default::default()
                    };
                    crate::pipeline::create_sampler(&self.device, &desc, heap.GetCPUDescriptorHandleForHeapStart());
                    Some(heap)
                }
            })
            .as_ref()
    }
}

impl HostList {
    /// The timestamp heap and its read-back buffer (diagnostics, timing on).
    #[cfg(feature = "diagnostics")]
    fn stamps(&self) -> Option<&(ID3D12QueryHeap, ID3D12Resource)> {
        if !timing() {
            return None;
        }
        self.stamps
            .get_or_init(|| {
                let device = &host()?.device;
                let mut heap: Option<ID3D12QueryHeap> = None;
                let mut back: Option<ID3D12Resource> = None;
                let readback = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: u64::from(STAMPS) * 8,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                };
                // SAFETY: plain object creation.
                unsafe {
                    device
                        .CreateQueryHeap(
                            &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: STAMPS, NodeMask: 0 },
                            &mut heap,
                        )
                        .ok()?;
                    device
                        .CreateCommittedResource(
                            &readback,
                            D3D12_HEAP_FLAG_NONE,
                            &desc,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            None,
                            &mut back,
                        )
                        .ok()?;
                }
                Some((heap?, back?))
            })
            .as_ref()
    }

    /// The noted commands that took longest on the GPU, longest first, as
    /// (milliseconds, text) (diagnostics, timing on, after the list ran).
    #[cfg(feature = "diagnostics")]
    fn slowest(&self, frequency: u64, n: usize) -> Vec<(f64, String)> {
        let notes = self.notes.lock().unwrap_or_else(|e| e.into_inner());
        let (Some((_, back)), count) = (self.stamps(), notes.len().min(STAMPS as usize - 1)) else {
            return Vec::new();
        };
        let mut data = std::ptr::null_mut();
        let range = D3D12_RANGE { Begin: 0, End: (count + 1) * 8 };
        // SAFETY: a read-back buffer the finished list resolved into.
        let stamps: Vec<u64> = unsafe {
            if back.Map(0, Some(&range), Some(&mut data)).is_err() {
                return Vec::new();
            }
            let s = std::slice::from_raw_parts(data.cast::<u64>(), count + 1).to_vec();
            back.Unmap(0, None);
            s
        };
        let mut times: Vec<(f64, String)> = (0..count)
            .map(|i| {
                let ticks = stamps[i + 1].saturating_sub(stamps[i]);
                (ticks as f64 * 1e3 / frequency.max(1) as f64, notes[i].0.chars().take(300).collect())
            })
            .collect();
        times.sort_by(|a, b| b.0.total_cmp(&a.0));
        times.truncate(n);
        times
    }

    pub(crate) fn close(&self) {
        let _closing = crate::timeline::span("closing a host list");
        self.twins_to_depth();
        self.textures_back();
        let scratch = self.indirect_args.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some((scratch, _)) = scratch {
            self.indirect_common(&scratch);
        }
        self.batches_common();
        self.card_budget_out();
        self.take_coming();
        self.close_constant_snapshots();
        #[cfg(feature = "diagnostics")]
        if let Some((heap, back)) = self.stamps() {
            let count = (self.notes.lock().unwrap_or_else(|e| e.into_inner()).len() as u32).min(STAMPS - 1);
            // SAFETY: an open list, our heap and read-back buffer.
            unsafe {
                self.list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, count);
                self.list.ResolveQueryData(heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, count + 1, back, 0);
            }
        }
        // SAFETY: our list.
        if let Err(e) = unsafe { self.list.Close() } {
            if let Some(h) = host() {
                crate::oomrec::state(h, crate::oomrec::StateKind::CloseFailed, Some(e.code().0));
            }
            fail(format_args!("{}", crate::oomrec::close_failed_text(e.code().0)));
        }
    }

    /// `work` finds, on a thread of ours, refreshes that belong at this
    /// place among the list's steps; they are there when the list is closed.
    pub(crate) fn refreshes_coming(&self, work: impl FnOnce() -> Vec<aside::Refresh> + Send + 'static) {
        self.take_coming();
        let at = self.deferred().copies.len();
        let coming = aside::begin(work);
        *self.coming.lock().unwrap_or_else(|e| e.into_inner()) = Some((at, coming));
    }

    /// The refreshes that were still to come are put among the steps.
    fn take_coming(&self) {
        let Some((at, coming)) = self.coming.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return;
        };
        let found = coming.wait();
        let mut deferred = self.deferred();
        let at = at.min(deferred.copies.len());
        deferred
            .copies
            .splice(at..at, found.into_iter().map(|(shadow, from, to)| Step::Refresh(shadow, from as usize, (to - from) as usize)));
    }

    /// Its submission has landed: the card read its scratch chunks for the last time, so
    /// the next lists may take them now ([`spare_what_fits`]) rather than at its reset,
    /// after the bury lag (a list held 4 MiB chunks all that time, 546 MB for 170 landed
    /// lists in avatarmanz's memory bench at only 8 lists a frame). Only with shared
    /// chunks ([`scratch_pool`]); `VICTORY_SCRATCH_AT_LANDING=0`: at the reset, as before.
    pub(crate) fn release_scratch(&self) {
        if !scratch_pool() || !scratch_at_landing() {
            return;
        }
        let mut scratch = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
        (scratch.current, scratch.used) = (0, 0);
        let chunks = std::mem::take(&mut scratch.chunks);
        scratch.chunks = spare_what_fits(chunks);
    }

    /// Only after the list's last submission finished (every one is waited
    /// for).
    pub(crate) fn reset(&self) {
        self.changed_something();
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        let _resetting = crate::timeline::span("resetting a host list");
        self._alive.used();
        self.upscale.store(0, Ordering::Relaxed);
        self.hudless.store(0, Ordering::Relaxed);
        *self.coming.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.pass_note.clear();
        {
            self.deferred().clear_keep_capacity();
        }
        self.states.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.twins.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.twins_writing.store(false, Ordering::Relaxed);
        self.pipelines.lock().unwrap_or_else(|e| e.into_inner()).clear();
        #[cfg(feature = "diagnostics")]
        self.indirects.lock().unwrap_or_else(|e| e.into_inner()).clear();
        #[cfg(feature = "diagnostics")]
        self.notes.lock().unwrap_or_else(|e| e.into_inner()).clear();
        {
            let mut scratch = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
            (scratch.current, scratch.used) = (0, 0);
            // Every submission of the list has run: nothing reads its
            // scratch memory any more, and the next list to ask takes it.
            if scratch_pool() {
                give_chunks(std::mem::take(&mut scratch.chunks));
            }
        }
        // SAFETY: the list is not executing.
        let reset = unsafe {
            self.allocator
                .Reset()
                .and_then(|()| self.list.Reset(&self.allocator, None))
        };
        if let Err(e) = reset {
            fail(format_args!("a host command list did not reset ({e})"));
        }
        // Its prelude ran with that submission: idle, for any list
        // (`VICTORY_PRELUDE_POOL=1`; otherwise the list keeps its own).
        self.prelude.recycle(&prelude_pool::IDLE);
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::ResetNs, started.elapsed().as_nanos() as u64);
    }

    /// Something changed in this list that bringing a draw's textures and
    /// buffers up to date depends on: a texture's state, a twin, what was
    /// refreshed.
    pub(crate) fn changed_something(&self) {
        self.epoch.store(next_epoch(), Ordering::Relaxed);
    }

    /// See [`HostList::changed_something`].
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Relaxed)
    }

    /// Whether any deferred steps or texture state transitions have been
    /// recorded into this list since creation or its last [`HostList::reset`].
    pub(crate) fn has_recorded_work(&self) -> bool {
        !self.deferred().copies.is_empty()
            || !self.states.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// Moves a title texture's host copy to `wanted` (a host state) in this
    /// list: the host texture, the state it leaves and the (legal) state it
    /// takes, if that is a change: callers need not ask the driver for the
    /// texture's flags again (`legal_state`; after upstream PR #3258).
    /// The list's first use of a texture records nothing: its prelude brings
    /// the texture there at submission.
    pub(crate) fn transition(
        &self,
        resource: crate::object::This,
        wanted: u32,
    ) -> Option<(&'static ID3D12Resource, u32, u32)> {
        let copy = crate::resource::host_copy(resource)?;
        // SAFETY: as in `crate::resource::host_resource`; the list's states
        // hold the copy from here on.
        let texture: &'static ID3D12Resource = unsafe { &*std::ptr::from_ref(&copy.texture) };
        let wanted = legal_for(copy.flags(), wanted);
        let mut states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        match states.entry(std::sync::Arc::as_ptr(&copy) as usize) {
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert((wanted, wanted, copy));
                self.changed_something();
                None
            }
            std::collections::hash_map::Entry::Occupied(mut o) => {
                let before = std::mem::replace(&mut o.get_mut().1, wanted);
                if before != wanted {
                    self.changed_something();
                }
                (before != wanted).then_some((texture, before, wanted))
            }
        }
    }

    /// The state this list has title texture `resource`'s host copy in by
    /// now, if the list has used it; records and changes nothing.
    pub(crate) fn tracked_state(&self, resource: crate::object::This) -> Option<u32> {
        let copy = crate::resource::made_copy(resource)?;
        let states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        states.get(&(std::sync::Arc::as_ptr(&copy) as usize)).map(|s| s.1)
    }

    /// Moves host texture `copy` to `wanted` (a host state) in this list,
    /// as [`HostList::transition`] does a title resource's host copy, and
    /// records the barrier: for textures that are not a title resource's
    /// host copy (colour twins) and for the copies between the two.
    pub(crate) fn settle(&self, copy: &std::sync::Arc<crate::resource::HostTexture>, wanted: u32) {
        let wanted = legal_for(copy.flags(), wanted);
        self.changed_something();
        let mut states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        let before = match states.entry(std::sync::Arc::as_ptr(copy) as usize) {
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert((wanted, wanted, copy.clone()));
                None
            }
            std::collections::hash_map::Entry::Occupied(mut o) => {
                let before = std::mem::replace(&mut o.get_mut().1, wanted);
                (before != wanted).then_some(before)
            }
        };
        drop(states);
        if let Some(before) = before {
            let barrier = transition(
                &copy.texture,
                D3D12_RESOURCE_STATES(before as i32),
                D3D12_RESOURCE_STATES(wanted as i32),
            );
            // SAFETY: an open list and a live texture.
            unsafe { self.list.ResourceBarrier(&[barrier]) };
        }
    }

    /// A use of title texture `resource` about to be recorded, if it is a
    /// depth texture with a colour twin (false if it is not): of the twin
    /// (`colour`: unordered access) or of the depth texture (depth target,
    /// clear, shader read, copy, resolve), writing it or only reading. The
    /// side used is first brought up to date: by a copy recorded here if
    /// this list wrote the other side since, by the list's prelude if the
    /// list uses the side as it finds it. The twin is left in the
    /// unordered access state; the caller moves the depth texture to the
    /// state its use needs, as for any texture. A twin still ahead when the
    /// list closes is copied then (`twins_to_depth`).
    /// shortcut: every depth target bound for a draw counts as written
    /// (also when the draw only tests), and every unordered access view a
    /// shader names as written; views a shader picks from the heap by a
    /// computed index are not seen here at all.
    pub(crate) fn twin_use(
        &self,
        resource: crate::object::This,
        colour: bool,
        write: bool,
    ) -> bool {
        const UNORDERED_ACCESS: u32 = 0x8;
        // Asked for every texture a draw reads: most have no twin.
        let Some(twin) = crate::resource::twin(resource) else {
            return false;
        };
        let Some(depth) = crate::resource::host_copy(resource) else {
            return false;
        };
        let side = usize::from(colour);
        let mut twins = self.twins.lock().unwrap_or_else(|e| e.into_inner());
        let u = twins
            .entry(std::sync::Arc::as_ptr(&twin) as usize)
            .or_insert_with(|| TwinUse {
                depth: depth.clone(),
                twin: twin.clone(),
                needs: [false; 2],
                behind: [None; 2],
                writing: false,
                late: false,
            });
        let was = (u.needs, u.behind, u.writing);
        let copy = match u.behind[side] {
            Some(behind) => behind,
            None => {
                u.needs[side] = true;
                false
            }
        };
        u.behind[side] = Some(false);
        match (write, colour) {
            // Shaders write the twin when the draw or dispatch runs: what
            // the same one reads of the depth texture is prepared before
            // (`twins_written`).
            (true, true) => {
                u.writing = true;
                self.twins_writing.store(true, Ordering::Relaxed);
            }
            (true, false) => u.behind[1] = Some(true),
            (false, _) => {}
        }
        if was != (u.needs, u.behind, u.writing) || copy || colour {
            self.changed_something();
        }
        // shortcut: the depth plane's twin is not drawn into the plane
        // here: the pass sets a pipeline and a target of ours, which a list
        // still recording the title's commands cannot take. This use sees
        // the plane as it was; the pass runs when the list closes
        // (`twins_to_depth`). Counted.
        if copy && !colour && twin.plane.is_some() {
            u.late = true;
            crate::resource::PLANES[2].fetch_add(1, Ordering::Relaxed);
        }
        drop(twins);
        if copy {
            self.twin_copy(&depth, &twin, colour);
        } else if colour {
            self.settle(&twin.colour, UNORDERED_ACCESS);
        }
        // The depth plane's twin is written through unordered access too.
        if colour && let Some(plane) = &twin.plane {
            self.settle(plane, UNORDERED_ACCESS);
        }
        true
    }

    /// Records the pass that draws the twin of the depth plane of `depth`
    /// into the plane, if `twin` has one, with the moves to the states the
    /// pass needs; the twin is left in the unordered access state. Only
    /// for a list that records nothing of the title's afterwards
    /// (`record_plane_pass`).
    fn pass_plane(
        &self,
        depth: &std::sync::Arc<crate::resource::HostTexture>,
        twin: &crate::resource::Twin,
    ) {
        const UNORDERED_ACCESS: u32 = 0x8;
        const DEPTH_WRITE: u32 = 0x10;
        const PIXEL_SHADER_RESOURCE: u32 = 0x80;
        let Some(plane) = &twin.plane else { return };
        self.settle(depth, DEPTH_WRITE);
        self.settle(plane, PIXEL_SHADER_RESOURCE);
        record_plane_pass(&self.list, &depth.texture, &plane.texture);
        self.settle(plane, UNORDERED_ACCESS);
    }

    /// Records the copy of a depth texture into its colour twin (`colour`)
    /// or of the twin into the depth texture, with the moves to the copy
    /// states. The twin is left in the unordered access state.
    fn twin_copy(
        &self,
        depth: &std::sync::Arc<crate::resource::HostTexture>,
        twin: &crate::resource::Twin,
        colour: bool,
    ) {
        const UNORDERED_ACCESS: u32 = 0x8;
        const COPY_DEST: u32 = 0x400;
        const COPY_SOURCE: u32 = 0x800;
        let (from, to) = if colour {
            (depth, &twin.colour)
        } else {
            (&twin.colour, depth)
        };
        self.settle(from, COPY_SOURCE);
        self.settle(to, COPY_DEST);
        record_twin_copy(&self.list, &depth.texture, twin, colour);
        self.settle(&twin.colour, UNORDERED_ACCESS);
    }

    /// Before the list closes: the depth textures whose twins it wrote last
    /// are given what was written, and left readable by shaders. Shaders
    /// that pick a view from the heap by a computed index are not seen by
    /// `twin_use` and read the depth texture in lists that never name it
    /// (in a captured frame of the title no table names a shadow
    /// map for reading but the pass that fills the next one).
    fn twins_to_depth(&self) {
        const SHADER_RESOURCE: u32 = 0x40 | 0x80;
        let mut twins = self.twins.lock().unwrap_or_else(|e| e.into_inner());
        let written: Vec<_> = twins
            .values_mut()
            .filter(|u| u.behind[0] == Some(true) || u.late)
            .map(|u| {
                // Not copied again if the list copied since the last write
                // and only the depth plane's pass is left.
                let copy = u.behind[0] == Some(true);
                u.behind[0] = Some(false);
                u.late = false;
                (u.depth.clone(), u.twin.clone(), copy)
            })
            .collect();
        drop(twins);
        for (depth, twin, copy) in &written {
            if *copy {
                self.twin_copy(depth, twin, false);
            }
            // Nothing of the title's is recorded after this: the pass may
            // leave its own pipeline and target set.
            self.pass_plane(depth, twin);
            self.settle(depth, SHADER_RESOURCE);
        }
    }

    /// A draw or dispatch being prepared writes title texture `resource`
    /// through unordered access: if it is of a kind copied back
    /// ([`crate::texback`]), the list copies what the view with description
    /// `view` (none: the default view) exposes of it when it closes.
    pub(crate) fn texture_written(&self, resource: crate::object::This, view: Option<&[u32; 10]>) {
        if !crate::texback::wanted(resource) {
            return;
        }
        let mut deferred = self.deferred();
        if let Some(target) = deferred.back_wanted.iter_mut().find(|target| target.owner() == resource as usize) {
            target.include(view);
        } else if let Some(target) = crate::texback::Target::new(resource, view) {
            deferred.back_wanted.push(target);
        }
    }

    /// Before the list closes: the textures its shaders wrote that are copied
    /// back go into read-back buffers ([`crate::texback::record`]). Each
    /// texture is then put back in the state the list left it in, so the
    /// copy does not leave it in COPY_SOURCE for a later list that uses it
    /// without naming it (fxceless/victory-fork #1170).
    fn textures_back(&self) {
        const COPY_SOURCE: u32 = 0x800;
        let wanted = std::mem::take(&mut self.deferred().back_wanted)
            .into_iter()
            .filter(crate::texback::Target::can_tile);
        for target in wanted {
            let copy = target.copy.clone();
            // The state this list leaves, title barriers after the write
            // included.
            let last = self
                .states
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&(std::sync::Arc::as_ptr(&copy) as usize))
                .map(|(_, last, _)| *last);
            // A read state that includes COPY_SOURCE needs no barrier; on the
            // list's first use the prelude brings it there.
            let barrier = last.is_none_or(|state| state & COPY_SOURCE == 0);
            if barrier {
                self.settle(&copy, COPY_SOURCE);
            }
            let back = crate::texback::record(&self.list, target);
            if barrier && let Some(last) = last {
                self.settle(&copy, last);
            }
            if let Some(back) = back {
                self.deferred().texture_backs.push(back);
            }
        }
    }

    /// The draw or dispatch just prepared is recorded: the twins it writes
    /// now hold what their depth textures lack.
    pub(crate) fn twins_written(&self) {
        if !self.twins_writing.swap(false, Ordering::Relaxed) {
            return;
        }
        let mut twins = self.twins.lock().unwrap_or_else(|e| e.into_inner());
        for u in twins.values_mut().filter(|u| u.writing) {
            u.writing = false;
            u.behind[0] = Some(true);
            self.changed_something();
        }
    }

    /// [`HostList::prelude_plan`] recorded into this list's own prelude
    /// allocator (the default; `VICTORY_PRELUDE_SHARED_ALLOC=0`).
    fn prelude(&self) -> Option<ID3D12CommandList> {
        let plan = self.prelude_plan()?;
        self.record_own_prelude(&plan)
    }

    /// At submission: the work that moves each texture this list uses from
    /// its real state to the one the list starts with, and the textures'
    /// real states become those the list ends with. For depth textures with
    /// a colour twin it first copies the side the list uses as it finds it
    /// from the other, if a list submitted earlier left it behind.
    fn prelude_plan(&self) -> Option<HostPreludePlan> {
        const COPY_DEST: u32 = 0x400;
        const COPY_SOURCE: u32 = 0x800;
        let host_state = |state: u32| D3D12_RESOURCE_STATES(state as i32);
        let states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        // The copies (depth texture, twin, whether into the twin); the
        // sides are then as this list leaves them.
        let mut syncs = Vec::new();
        let twins = self.twins.lock().unwrap_or_else(|e| e.into_inner());
        for u in twins.values() {
            let real = u.twin.behind.load(Ordering::Relaxed);
            let mut behind = [real & 1 != 0, real & 2 != 0];
            for side in [0, 1] {
                if u.needs[side] && behind[side] {
                    syncs.push((u.depth.clone(), u.twin.clone(), side == 1));
                    behind = [false; 2];
                }
            }
            let left = [0, 1].map(|side| u.behind[side].unwrap_or(behind[side]));
            let left = u32::from(left[0]) | (u32::from(left[1]) << 1);
            u.twin.behind.store(left, Ordering::Relaxed);
        }
        drop(twins);
        // A copy runs with its textures in the copy states: each moves
        // there from its real state, and from there to the state the list
        // starts with (back to its real state if the list does not use it).
        let mut to_copy = Vec::new();
        let mut barriers = Vec::new();
        let mut copying = std::collections::HashMap::new();
        for (depth, twin, colour) in &syncs {
            let (from, to) = if *colour {
                (depth, &twin.colour)
            } else {
                (&twin.colour, depth)
            };
            for (texture, state) in [(from, COPY_SOURCE), (to, COPY_DEST)] {
                let key = std::sync::Arc::as_ptr(texture) as usize;
                let real = texture.state.load(Ordering::Relaxed);
                copying.insert(key, state);
                if real != state {
                    to_copy.push(transition(
                        &texture.texture,
                        host_state(real),
                        host_state(state),
                    ));
                    if !states.contains_key(&key) {
                        barriers.push(transition(
                            &texture.texture,
                            host_state(state),
                            host_state(real),
                        ));
                    }
                }
            }
        }
        barriers.extend(states.iter().filter_map(|(key, (first, last, copy))| {
            let real = copy.state.swap(*last, Ordering::Relaxed);
            let real = copying.get(key).copied().unwrap_or(real);
            (real != *first)
                .then(|| transition(&copy.texture, host_state(real), host_state(*first)))
        }));
        if barriers.is_empty() && syncs.is_empty() {
            return None;
        }
        Some(HostPreludePlan { to_copy, syncs, barriers })
    }

    /// Records `plan` into this list's own prelude (its allocator and list).
    fn record_own_prelude(&self, plan: &HostPreludePlan) -> Option<ID3D12CommandList> {
        self.prelude_with_retries(|(allocator, list): &Prelude| {
            // SAFETY: the prelude is not executing (every submission is
            // waited for); the textures are live.
            unsafe {
                allocator.Reset()?;
            }
            PRELUDE_ALLOC_RESETS.fetch_add(1, Ordering::Relaxed);
            unsafe {
                list.Reset(allocator, None)?;
                record_prelude_commands(list, plan)?;
            }
            Ok(list.cast().ok())
        })
    }

    /// Records `plan` into this list's prelude command list but against the
    /// submission's shared allocator ([`prelude_shared_alloc`]). The command
    /// list is this list's own: it is not reset before the list's last
    /// submission finished, as in [`HostList::record_own_prelude`].
    fn record_shared_prelude(
        &self,
        shared: &mut SharedPreludeAlloc,
        plan: &HostPreludePlan,
    ) -> Option<ID3D12CommandList> {
        let Some(allocator) = shared.allocator().cloned() else {
            return None;
        };
        if !shared.begin_recording() {
            tracing::error!("a shared prelude allocator already had a list recording");
            return None;
        }
        let recorded = self.prelude_with_retries(|(_, list): &Prelude| {
            // SAFETY: the shared allocator was reset for this submission and
            // no other list of it is recording (the guard above); `list` is
            // this host list's, not reset before its last submission
            // finished; the textures are live.
            unsafe {
                list.Reset(&allocator, None)?;
                record_prelude_commands(list, plan)?;
            }
            Ok(list.cast().ok())
        });
        shared.end_recording();
        recorded
    }

    /// [`HostList::record_own_prelude`] under the memory-shortage retry.
    ///
    /// Out of memory for it (a 16 GB PC's spike: LOWRAM-3): what is idle is
    /// given back and what landed freed, and it is tried again, at most
    /// PRELUDE_TRIES times 16 ms apart; then this list runs without it (its
    /// textures not moved to the states it starts with: a frame that may
    /// look wrong, not the end of the run). The list itself still runs: its
    /// steps were taken already (read-backs into title memory among them).
    fn prelude_with_retries(
        &self,
        mut record: impl FnMut(&Prelude) -> windows::core::Result<Option<ID3D12CommandList>>,
    ) -> Option<ID3D12CommandList> {
        const PRELUDE_TRIES: u32 = 8;
        let mut last: Option<windows::core::Error> = None;
        for tries in 0..=PRELUDE_TRIES {
            match self.prelude.record(&prelude_pool::IDLE, &mut record) {
                Some(Ok(list)) => {
                    if tries > 0 {
                        tracing::warn!(tries, frame = crate::frame::current(), "a state prelude made after a memory shortage");
                    }
                    return list;
                }
                Some(Err(e)) => last = Some(e),
                None => {}
            }
            let Some(h) = host() else { break };
            if tries == 0 {
                crate::oomrec::state(
                    h,
                    crate::oomrec::StateKind::PreludeFailed,
                    last.as_ref().map(|e| e.code().0).or(Some(crate::oomrec::E_OUTOFMEMORY)),
                );
            }
            if tries == PRELUDE_TRIES {
                break;
            }
            h.trim_shared(u64::MAX, None);
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        let dropped = crate::residency::LOW_RAM_COUNTS[4].fetch_add(1, Ordering::Relaxed) + 1;
        if dropped <= 20 || dropped.is_multiple_of(100) {
            let (physical, commit) = crate::residency::memory_status()
                .map_or((0, 0), |m| (m.ullAvailPhys >> 20, m.ullAvailPageFile >> 20));
            tracing::error!(
                dropped,
                frame = crate::frame::current(),
                physical_free_mb = physical,
                commit_left_mb = commit,
                error = %last.map_or_else(|| "no host list for a state prelude".to_string(), |e| e.to_string()),
                "state prelude dropped after {PRELUDE_TRIES} tries: the list runs without it (was the end of the run)"
            );
        }
        None
    }

    /// Notes what the command about to be recorded does, as a marker
    /// command whose text the list keeps (diagnostics, with device-removed
    /// data on): the report pairs the breadcrumbs' marker commands with the
    /// texts in order and names the commands a fault stopped among.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn note_op(&self, what: impl FnOnce() -> String) {
        self.note(what, None);
    }

    /// As [`HostList::note_op`], for a copy that reads the host GPU range
    /// `(address, bytes)`: the report places the faulting address in it.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn note_read(&self, what: impl FnOnce() -> String, range: (u64, u64)) {
        self.note(what, Some(range));
    }

    #[cfg(feature = "diagnostics")]
    fn note(&self, what: impl FnOnce() -> String, range: Option<(u64, u64)>) {
        if !dred_on() {
            crate::capture::op(std::ptr::from_ref(self) as usize, what);
            return;
        }
        {
            let started = std::time::Instant::now();
            let at = self.notes.lock().unwrap_or_else(|e| e.into_inner()).len() as u32;
            if let Some((heap, _)) = self.stamps() && at < STAMPS - 1 {
                // SAFETY: an open list and our query heap.
                unsafe { self.list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, at) };
            }
            let what = what();
            crate::capture::op(std::ptr::from_ref(self) as usize, || what.clone());
            let text: Vec<u16> = what.encode_utf16().chain([0]).collect();
            const UNICODE: u32 = 0;
            // SAFETY: an open list; the marker is copied when recorded.
            unsafe {
                self.list.SetMarker(UNICODE, Some(text.as_ptr().cast()), 2 * text.len() as u32)
            };
            self.notes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((what, range));
            crate::copystat::add(crate::copystat::C::NoteNs, started.elapsed().as_nanos() as u64);
        }
    }

    /// Whether nothing recorded since the list was opened does any work:
    /// no draw or dispatch (the first keeps its pipeline), no copy, clear,
    /// upload or resolve (they defer a step or move a texture's state), no
    /// bottom-of-pipe write. State set on the list does not count.
    pub(crate) fn untouched(&self) -> bool {
        {
            let deferred = self.deferred();
            if !(deferred.copies.is_empty()
                && deferred.uploads.is_empty()
                && deferred.kept.is_empty()
                && deferred.textures.is_empty()
                && deferred.writes.is_empty()
                && deferred.backs.is_empty()
                && deferred.texture_backs.is_empty())
            {
                return false;
            }
        }
        self.states.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
            && self.twins.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// Notes an indirect execution, while device-removed data is kept
    /// ([`indirects`]).
    #[cfg(feature = "diagnostics")]
    pub(crate) fn ran_indirect(&self, pipeline: usize, name: &str, kind: u32, count: u32, user: &[u32]) {
        if dred_on() || dred_light() {
            self.indirects.lock().unwrap_or_else(|e| e.into_inner()).note(pipeline, name, kind, count, user);
        }
    }

    /// Notes a pipeline the list binds.
    pub(crate) fn used_pipeline(&self, name: &str) {
        let mut pipelines = self.pipelines.lock().unwrap_or_else(|e| e.into_inner());
        if !pipelines.contains(name) {
            pipelines.insert(name.to_owned());
        }
    }

    /// The list binds a pipeline: it and its root signature are kept until
    /// the list is reset, and its name noted, the first time only (a kept
    /// pipeline's address names no other).
    pub(crate) fn bind_pipeline(&self, name: &str, pso: &ID3D12PipelineState, root: &ID3D12RootSignature) {
        {
            let mut deferred = self.deferred();
            if !deferred.bound.insert(pso.as_raw() as usize) {
                return;
            }
            deferred.kept.push(pso.clone().into());
            deferred.kept.push(root.clone().into());
        }
        self.used_pipeline(name);
    }

    fn deferred(&self) -> std::sync::MutexGuard<'_, Deferred> {
        self.deferred.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Copies `len` bytes from `src` to `dst` when the list is submitted.
    pub(crate) fn defer_copy(&self, dst: *mut u8, src: *const u8, len: usize) {
        let mut deferred = self.deferred();
        COPIES_JOINED[0].fetch_add(1, Ordering::Relaxed);
        // A copy that goes on where the one recorded just before it ended,
        // source and destination both: with `join_copies` the two are one
        // step.
        if let Some(Step::Copy(d, s, n)) = deferred.copies.last_mut()
            && continues((*d, *s, *n), (dst as usize, src as usize, len))
        {
            COPIES_JOINED[1].fetch_add(1, Ordering::Relaxed);
            if join_copies() {
                *n += len;
                return;
            }
        }
        deferred
            .copies
            .push(Step::Copy(dst as usize, src as usize, len));
        deferred.title_written(None);
        self.changed_something();
    }

    /// Copies `len` bytes of title memory at `src` into the list's upload
    /// memory at `dst` when the list is submitted.
    pub(crate) fn defer_fill(&self, dst: *mut u8, src: *const u8, len: usize) {
        self.deferred()
            .copies
            .push(Step::Fill(dst as usize, src as usize, len, None));
    }

    /// The host address of `len` bytes of scratch memory that hold the title
    /// memory at `src` as of the list's submission: one fill for every ask
    /// until the list next writes title memory.
    pub(crate) fn fill_scratch(&self, src: *const u8, len: u64) -> Option<u64> {
        let key = (src as usize, len as usize);
        let known = self.deferred().filled.get(&key).copied();
        if known.is_some() {
            return known;
        }
        let (gpu, to) = self.scratch(len)?;
        self.defer_fill(to, src, len as usize);
        self.deferred().filled.insert(key, gpu);
        Some(gpu)
    }

    /// As [`HostList::defer_fill`], for upload memory that only `slot` (a
    /// title heap's address, and the slot) shows.
    /// `scratch` and `gpu`: the upload memory's buffer and address, which the
    /// slot shows.
    pub(crate) fn defer_constants(
        &self,
        dst: *mut u8,
        src: *const u8,
        len: usize,
        slot: (usize, u32),
        scratch: &ID3D12Resource,
        gpu: u64,
    ) {
        let to = card_steps::FillTo::Slot(card_steps::SlotFill::new(slot.0, slot.1, scratch, gpu, len as u32));
        self.deferred().copies.push(Step::Fill(dst as usize, src as usize, len, Some(to)));
    }

    /// As [`HostList::defer_fill`], for the beginning of a buffer
    /// [`HostList::upload`] made.
    pub(crate) fn defer_fill_buffer(&self, buffer: &ID3D12Resource, dst: *mut u8, src: *const u8, len: usize) {
        let to = (card_steps::stage() > 1).then(|| card_steps::FillTo::Buffer(buffer.clone()));
        self.deferred().copies.push(Step::Fill(dst as usize, src as usize, len, to));
    }

    /// Brings `[address, address + len)` of a buffer's host copy up to date
    /// when the list is submitted (once per range until a title copy
    /// intervenes), keeping the copy alive until the list is reset.
    pub(crate) fn defer_refresh(
        &self,
        shadow: &std::sync::Arc<crate::shadow::Shadow>,
        address: usize,
        len: usize,
    ) {
        let mut deferred = self.deferred();
        let key = (std::sync::Arc::as_ptr(shadow) as usize, address, len);
        if deferred.refreshed.insert(key) {
            deferred
                .copies
                .push(Step::Refresh(shadow.clone(), address, len));
        }
    }

    /// Shaders of the list write `[address, address + len)` of a buffer's
    /// host copy: copied back into title memory once the list has run.
    /// Declared once until the list next writes title memory (but with
    /// `VICTORY_DECLARE_ONCE=0`): the dispatches of a frame declared the
    /// same ranges thousands of times, each a step of its own.
    pub(crate) fn defer_gpu_write(
        &self,
        shadow: &std::sync::Arc<crate::shadow::Shadow>,
        address: usize,
        len: usize,
    ) {
        let mut deferred = self.deferred();
        deferred.forget_placed_constants(address, len);
        let key = (std::sync::Arc::as_ptr(shadow) as usize, address, len);
        if deferred.gpu_written.insert(key) || !declare_once() {
            deferred.copies.push(Step::GpuWrite(shadow.clone(), address, len));
        }
    }

    /// A read back: once the list has run, `rows` rows of `row` bytes go
    /// from `buffer` (rows 256-byte pitched, see `PlacedFootprint::host_rows`)
    /// to title memory at `dst`, pitched `pitch`. The buffer lives until
    /// the list is reset.
    pub(crate) fn defer_read_back(&self, buffer: ID3D12Resource, dst: *mut u8, [row, rows, pitch]: [usize; 3]) {
        self.deferred().backs.push((buffer, dst as usize, [row, rows, pitch]));
    }

    /// Stores `what` (`bytes` of it) at `dst` once the list has run.
    pub(crate) fn defer_write(&self, dst: *mut u8, what: crate::queue::Written, bytes: usize) {
        self.deferred().writes.push((dst as usize, what, bytes));
    }

    /// A mapped upload buffer of `size` bytes, alive until the list is
    /// reset (reused from [`UPLOAD_POOL`] when `VICTORY_UPLOAD_POOL=1`).
    pub(crate) fn upload(&self, host: &Host, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
        // With [`card_steps`] the card may be the one that fills it.
        let shared = card_steps::stage() > 1;
        let (buffer, data, alloc) = take_upload(host, size, shared)?;
        self.deferred().hold_pooled_upload(buffer.clone(), data, alloc, shared);
        Some((buffer, data))
    }

    /// `len` bytes of upload memory (256-byte aligned) until the list is
    /// reset: the host GPU address and the CPU pointer.
    pub(crate) fn scratch(&self, len: u64) -> Option<(u64, *mut u8)> {
        let (buffer, at, data) = self.scratch_at(len)?;
        // SAFETY: a live buffer.
        Some((unsafe { buffer.GetGPUVirtualAddress() } + at, data))
    }

    /// [`HostList::scratch`] and the buffer it lies in, for a descriptor
    /// slot to hold: the slot outlives the list's use of it.
    pub(crate) fn scratch_held(&self, len: u64) -> Option<(ID3D12Resource, u64, *mut u8)> {
        let (buffer, at, data) = self.scratch_at(len)?;
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() } + at;
        Some((buffer, gpu, data))
    }

    /// [`HostList::scratch`]: the buffer, the offset in it and the CPU
    /// pointer.
    fn scratch_at(&self, len: u64) -> Option<(ID3D12Resource, u64, *mut u8)> {
        let host = host()?;
        let mut s = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
        let len = len.max(1).next_multiple_of(256);
        if len > SCRATCH_CHUNK {
            let (buffer, data) = host.upload_buffer(len)?;
            name(&buffer, || format!("list scratch {len:#x}"));
            self.deferred().hold_upload(buffer.clone(), len);
            return Some((buffer, 0, data));
        }
        // The chunk in use while `len` fits in what is left of it, else the
        // next one (a list's first chunk may be a small one).
        while s.current < s.chunks.len() && s.used + len > s.chunks[s.current].1 {
            (s.current, s.used) = (s.current + 1, 0);
        }
        if s.current == s.chunks.len() {
            let size = if scratch_pool() && s.chunks.is_empty() && len <= SCRATCH_FIRST {
                SCRATCH_FIRST
            } else {
                SCRATCH_CHUNK
            };
            let chunk = take_chunk(host, size)?;
            s.chunks.push((chunk, size));
            s.used = 0;
        }
        let (data, buffer) = (s.chunks[s.current].0.data, s.chunks[s.current].0.buffer.clone());
        let at = s.used;
        s.used += len;
        Some((buffer, at, (data + at as usize) as *mut u8))
    }

    /// The bytes of scratch chunks the list holds now (after a reset:
    /// none while lists share their chunks).
    pub(crate) fn scratch_kept(&self) -> u64 {
        let scratch = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
        scratch.chunks.iter().map(|c| c.1).sum()
    }

    /// The host address of the list's indirect-work budget, zeroed at each
    /// submission of the list from the first use after a reset on.
    pub(crate) fn budget(&self) -> Option<u64> {
        let (buffer, data) = self
            .budget
            .get_or_init(|| {
                let (b, d) = host()?.shared_buffer(256)?;
                Some((b, d as usize))
            })
            .as_ref()?;
        let card = self.card_budget.get_or_init(|| self.make_card_budget()).as_ref();
        let mut deferred = self.deferred();
        if !deferred.budget_zeroed {
            deferred.budget_zeroed = true;
            // A0-RIGHT: the counts of the run before are those of its
            // slots; this recording counts (and zeroes its count words)
            // only if `a0_count` is on now.
            let a0_before = std::mem::take(&mut deferred.a0_slots);
            let a0 = crate::perf::a0_counting();
            deferred.a0_zeroed = a0;
            let at = *data;
            // SAFETY: the list's own mapped words, written before it runs.
            // The words after the budget hold what the clamp noted about the
            // list's last run (mesh dispatches: the largest group count
            // asked for, the groups asked in all; the records refused, the
            // largest cost; with the card's copy, as
            // the list's end copied them here): taken, then zeroed.
            let notes = Box::new(move || unsafe {
                let words = at as *mut u32;
                let (largest, all) = (words.add(1).read_volatile(), words.add(2).read_volatile());
                MESH_GROUPS[0].fetch_max(u64::from(largest), Ordering::Relaxed);
                MESH_GROUPS[1].fetch_add(u64::from(all), Ordering::Relaxed);
                let (refused, biggest) = (words.add(3).read_volatile(), words.add(4).read_volatile());
                BUDGET_NOTES[0].fetch_add(u64::from(refused), Ordering::Relaxed);
                BUDGET_NOTES[1].fetch_max(u64::from(biggest), Ordering::Relaxed);
                for k in 0..5 {
                    words.add(k).write_volatile(0);
                }
                if !a0_before.is_empty() || a0 {
                    let first = (crate::indirect::A0_ADDED / 4) as usize;
                    let end = (crate::indirect::A0_END / 4) as usize;
                    let counts: Vec<u32> = (0..end).map(|k| if k < first { 0 } else { words.add(k).read_volatile() }).collect();
                    crate::indirect::a0_note(&a0_before, &counts);
                    for k in first..end {
                        words.add(k).write_volatile(0);
                    }
                }
            });
            deferred.copies.push(Step::Host(notes, (0, 0)));
            drop(deferred);
            if let Some(card) = card {
                self.zero_card_budget(card, a0);
            }
        }
        // SAFETY: a live buffer.
        Some(unsafe { card.unwrap_or(buffer).GetGPUVirtualAddress() })
    }

    /// The budget's words in the card's own memory ([`card_budget`]), if
    /// the list can zero them itself (`WriteBufferImmediate`).
    fn make_card_budget(&self) -> Option<ID3D12Resource> {
        if !card_budget() {
            return None;
        }
        self.list.cast::<ID3D12GraphicsCommandList2>().ok()?;
        let buffer = host()?.uav_buffer(256)?;
        name(&buffer, || "indirect budget".to_owned());
        Some(buffer)
    }

    /// Records, before the list's first clamp, the zeroing of the card's
    /// copy of the budget: common, written as a copy, then left for
    /// unordered access until the list closes ([`HostList::card_budget_out`]).
    fn zero_card_budget(&self, card: &ID3D12Resource, a0: bool) {
        let Ok(list2) = self.list.cast::<ID3D12GraphicsCommandList2>() else {
            return;
        };
        // SAFETY: a live buffer.
        let at = unsafe { card.GetGPUVirtualAddress() };
        let mut zeros: Vec<D3D12_WRITEBUFFERIMMEDIATE_PARAMETER> = [0u64, 4, 8, 12, 16]
            .map(|offset| D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: at + offset, Value: 0 })
            .to_vec();
        // A0-RIGHT: the count words too, while `a0_count` counts.
        if a0 {
            zeros.extend(
                (crate::indirect::A0_ADDED..crate::indirect::A0_END)
                    .step_by(4)
                    .map(|offset| D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: at + u64::from(offset), Value: 0 }),
            );
        }
        // SAFETY: an open list; the buffer is the list's own and in the
        // common state at the start of every recording.
        unsafe {
            self.list.ResourceBarrier(&[transition(
                card,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )]);
            list2.WriteBufferImmediate(zeros.len() as u32, zeros.as_ptr(), None);
            self.list.ResourceBarrier(&[transition(
                card,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )]);
        }
    }

    /// Before the list closes, if this recording charged the card's copy
    /// of the budget: its notes on mesh records go to the mapped words
    /// (read at the next submission), and it goes back to common.
    fn card_budget_out(&self) {
        let (zeroed, a0) = {
            let d = self.deferred();
            (d.budget_zeroed, d.a0_zeroed)
        };
        if !zeroed {
            return;
        }
        // A0-RIGHT: with the counts of `a0_count` when this recording counted.
        let bytes = if a0 { u64::from(crate::indirect::A0_END) - 4 } else { 16 };
        let (Some(Some(card)), Some(Some((mapped, _)))) =
            (self.card_budget.get(), self.budget.get())
        else {
            return;
        };
        // SAFETY: an open list; both buffers are the list's own. The
        // mapped one is promoted from common to the copy destination.
        unsafe {
            self.list.ResourceBarrier(&[transition(
                card,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            self.list.CopyBufferRegion(mapped, 4, card, 4, bytes);
            self.list.ResourceBarrier(&[transition(
                card,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_COMMON,
            )]);
        }
    }

    /// A0-RIGHT: the count slot of the mesh pipeline `key` in this
    /// recording (`crate::indirect::mesh_flags`), 0 if the recording does
    /// not count (`a0_count` was off when it zeroed its budget) or has no
    /// budget. The budget is zeroed first, so the slots of the run before
    /// are taken before this one's are given out.
    pub(crate) fn a0_slot(&self, key: (u64, u64)) -> u32 {
        if self.budget().is_none() {
            return 0;
        }
        let mut d = self.deferred();
        if !d.a0_zeroed {
            return 0;
        }
        crate::indirect::a0_slot_in(&mut d.a0_slots, key)
    }

    /// A device-local unordered-access buffer of at least `size` bytes for
    /// clamped indirect arguments, reused across executions and resets of the
    /// list. Smaller buffers replaced mid-list stay alive until
    /// [`HostList::reset`].
    pub(crate) fn indirect_scratch(&self, size: u64) -> Option<ID3D12Resource> {
        let needed = size.max(64 << 10);
        let mut slot = self.indirect_args.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((buffer, cap)) = &*slot
            && *cap >= needed
        {
            return Some(buffer.clone());
        }
        let prev = slot.as_ref().map_or(0, |(_, cap)| *cap);
        let alloc = prev
            .saturating_mul(2)
            .max(needed)
            .next_multiple_of(64 << 10);
        let buffer = host()?.uav_buffer(alloc)?;
        name(&buffer, || format!("indirect arguments {alloc:#x}"));
        let old = slot.replace((buffer.clone(), alloc));
        drop(slot);
        if let Some((old_buf, _)) = old {
            // It ends the list common, as every scratch buffer does.
            self.indirect_common(&old_buf);
            self.keep(&old_buf);
        }
        Some(buffer)
    }

    /// Where the next batch of clamped records goes: a device-local buffer
    /// the list keeps from recording to recording, the batch's place in it
    /// and the state the buffer is in. Every batch of a recording has a place
    /// of its own: the executions before it may still read theirs.
    pub(crate) fn batch_place(&self) -> Option<(ID3D12Resource, u32, D3D12_RESOURCE_STATES)> {
        use crate::indirect::batch::{JOBS, SLOT};
        let mut args = self.batch_args.lock().unwrap_or_else(|e| e.into_inner());
        let (buffer, i) = ((args.1 / BATCHES) as usize, args.1 % BATCHES);
        if buffer == args.0.len() {
            let size = u64::from(BATCHES * JOBS * SLOT);
            let made = host()?.uav_buffer(size)?;
            name(&made, || format!("indirect batches {size:#x}"));
            args.0.push(made);
        }
        args.1 += 1;
        // (Its first batch finds it as the recording before left it:
        // `batches_common`.)
        let state = if i == 0 { D3D12_RESOURCE_STATE_COMMON } else { D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT };
        Some((args.0[buffer].clone(), i * JOBS * SLOT, state))
    }

    /// Before the list closes: the scratch buffers of the batched clamps go
    /// back to the common state, where the next recording expects them.
    fn batches_common(&self) {
        let mut args = self.batch_args.lock().unwrap_or_else(|e| e.into_inner());
        let used = std::mem::take(&mut args.1).div_ceil(BATCHES) as usize;
        let barriers: Vec<D3D12_RESOURCE_BARRIER> = args.0[..used]
            .iter()
            .map(|b| transition(b, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT, D3D12_RESOURCE_STATE_COMMON))
            .collect();
        if !barriers.is_empty() {
            // SAFETY: an open list and live buffers this recording left in
            // `INDIRECT_ARGUMENT`.
            unsafe { self.list.ResourceBarrier(&barriers) };
        }
    }

    /// Moves `scratch` back to the common state if a clamp left it readable
    /// as indirect arguments ([`HostList::indirect_readable`]): where the
    /// list's first clamp expects it. Done before the list closes and before
    /// a bigger scratch buffer replaces it: one barrier per list (where
    /// there was one per indirect execution), and the list ends as it
    /// begins however it is submitted.
    fn indirect_common(&self, scratch: &ID3D12Resource) {
        {
            let mut deferred = self.deferred();
            if deferred.indirect_readable != scratch.as_raw() as usize {
                return;
            }
            deferred.indirect_readable = 0;
        }
        let barrier = transition(
            scratch,
            D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
            D3D12_RESOURCE_STATE_COMMON,
        );
        // SAFETY: an open list and a live buffer this recording left in
        // `INDIRECT_ARGUMENT`.
        unsafe { self.list.ResourceBarrier(&[barrier]) };
    }

    /// The state the list's indirect scratch buffer `scratch` is in at this
    /// point of the recording: indirect arguments if a clamp in this
    /// recording left it so ([`HostList::indirect_readable`]), otherwise
    /// common: the state a buffer is made in, and the one a recording
    /// leaves it in when it closes or replaces it ([`HostList::indirect_common`]).
    pub(crate) fn indirect_state(&self, scratch: &ID3D12Resource) -> D3D12_RESOURCE_STATES {
        if self.deferred().indirect_readable == scratch.as_raw() as usize {
            D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT
        } else {
            D3D12_RESOURCE_STATE_COMMON
        }
    }

    /// A clamp recorded in this list left `scratch` readable as indirect
    /// arguments. It stays so for every execution that reads it, until the
    /// next clamp moves it back to unordered access.
    pub(crate) fn indirect_readable(&self, scratch: &ID3D12Resource) {
        self.deferred().indirect_readable = scratch.as_raw() as usize;
    }

    /// Keeps `object` alive until the list is reset.
    ///
    /// Once per object until the reset (UP PR #3379, 9e13b518): per-draw
    /// binds of the same descriptor heaps took a QueryInterface, an AddRef,
    /// a slot of `kept` and a Release at the reset each. The object lives as
    /// long either way. `VICTORY_CPU2_KEEP_ONCE=0` keeps it every time, as
    /// before.
    pub(crate) fn keep(&self, object: &impl Interface) {
        static ONCE: OnceLock<bool> = OnceLock::new();
        self.keep_as(object, *ONCE.get_or_init(|| std::env::var("VICTORY_CPU2_KEEP_ONCE").map_or(true, |v| v.trim() != "0")));
    }

    /// [`HostList::keep`], once per object (`once`) or every time.
    fn keep_as(&self, object: &impl Interface, once: bool) {
        let raw = object.as_raw() as usize;
        let mut deferred = self.deferred();
        if once && deferred.kept_once.contains(&raw) {
            return;
        }
        if let Ok(object) = object.cast::<windows::core::IUnknown>() {
            deferred.kept.push(object);
            if once {
                deferred.kept_once.insert(raw);
            }
        }
    }

    /// Whether this is the first time since the reset that the list asks
    /// about `key` (a texture to bring up to date).
    pub(crate) fn first_use(&self, key: usize) -> bool {
        self.deferred().textures.insert(key)
    }

    /// Whether `key` was asked about ([`HostList::first_use`]) since the
    /// reset.
    pub(crate) fn used(&self, key: usize) -> bool {
        self.deferred().textures.contains(&key)
    }

    /// The list recorded upscaling `id` (`crate::streamline`).
    pub(crate) fn mark_upscale(&self, id: u64) {
        self.upscale.store(id, Ordering::Relaxed);
    }

    /// The upscaling the list recorded, taken (0 for none).
    pub(crate) fn take_upscale(&self) -> u64 {
        self.upscale.swap(0, Ordering::Relaxed)
    }

    /// The list recorded copy `id` of the colour without the interface
    /// (`crate::streamline`, frame generation).
    pub(crate) fn mark_hudless(&self, id: u64) {
        self.hudless.store(id, Ordering::Relaxed);
    }

    /// The copy the list recorded (0 for none).
    pub(crate) fn hudless(&self) -> u64 {
        self.hudless.load(Ordering::Relaxed)
    }

    /// As [`HostList::hudless`], taken.
    pub(crate) fn take_hudless(&self) -> u64 {
        self.hudless.swap(0, Ordering::Relaxed)
    }

    /// Runs `work` when the list is submitted, in order with its copies.
    /// `work` may write title memory (refreshes after it copy again).
    pub(crate) fn defer(&self, work: impl Fn() + Send + 'static) {
        let mut deferred = self.deferred();
        deferred.copies.push(Step::Run(Box::new(work)));
        deferred.title_written(None);
        drop(deferred);
        self.changed_something();
    }

    /// As [`HostList::defer`], for work that writes only host memory.
    pub(crate) fn defer_host(&self, work: impl Fn() + Send + 'static) {
        self.deferred().copies.push(Step::Host(Box::new(work), (0, 0)));
    }

    /// As [`HostList::defer_host`], for work that reads `len` bytes of title
    /// memory at `from`.
    pub(crate) fn defer_host_read(&self, from: usize, len: usize, work: impl Fn() + Send + 'static) {
        self.deferred().copies.push(Step::Host(Box::new(work), (from, from + len)));
    }

    /// Brings a texture's staging buffer up to date when the list is
    /// submitted, keeping it alive until the list is reset.
    pub(crate) fn defer_texture(&self, staging: std::sync::Arc<crate::texture::Staging>) {
        self.deferred().copies.push(Step::Texture(staging));
    }

    /// A copy source owned exclusively by this list until reset after its
    /// last execution. A different list can prepare its movie plane concurrently.
    pub(crate) fn plane_upload(
        &self,
        size: u64,
        read: (usize, usize),
        fill: impl Fn(usize) + Send + 'static,
    ) -> Option<ID3D12Resource> {
        let chunk = take_chunk(host()?, size)?;
        let source = chunk.buffer.clone();
        let destination = chunk.data;
        let mut deferred = self.deferred();
        deferred.plane_uploads.push((chunk, size));
        deferred.copies.push(Step::Plane(read, Box::new(move || fill(destination))));
        Some(source)
    }

    /// Runs the list's submission-time steps; refreshes go into `batch`
    /// (the title's big buffers, a 174 MB one among them, are read by most
    /// lists of a submission, through many ranges). Copies and fills that
    /// `taken` names (by their place) are left out: they are done on the
    /// card ([`card_steps`]).
    fn run_deferred(&self, batch: &mut Batch, air: &[(usize, usize)], taken: impl Fn(usize) -> bool) {
        // The submission's copies and fills produce the copies (R0's reader
        // kind, R1's exemption).
        let _kind = crate::readcensus::with_kind(crate::readcensus::Kind::Send);
        #[cfg(feature = "diagnostics")]
        use crate::copystat::{C, add};
        // The time and the bytes of the copies and fills, some 13,000 a
        // frame between 20,000 refreshes: summed here and added once.
        let (mut us, mut bytes) = (std::time::Duration::ZERO, 0u64);
        #[cfg(feature = "diagnostics")]
        let (mut copies, mut refreshes, mut refreshed) = (0u64, 0u64, 0u64);
        // `prep_split`: the steps counted by kind (timed at 2).
        let mut kinds = crate::prepsplit::Steps::begin();
        // `stretch_route` L: the submission's, while the switch is on.
        let route = if crate::stretchroute::on() { crate::stretchroute::snapshot() } else { None };
        let gave = |kind: u8, reader: u64, from: usize, len: usize| {
            if let Some(snap) = &route {
                crate::stretchroute::gave_in(snap, kind, reader, from, from.saturating_add(len), 0, crate::stretchroute::Src::Title);
            }
        };
        for (i, step) in self.deferred().copies.iter().enumerate() {
            if matches!(step, Step::Copy(..) | Step::Fill(..)) && taken(i) {
                continue;
            }
            kinds.step(step.kind());
            let (started, copied) = match step {
                &Step::Copy(dst, src, len) => {
                    gave(crate::stretchroute::COPY, 0, src, len);
                    let started = std::time::Instant::now();
                    #[cfg(feature = "diagnostics")]
                    {
                        copies += 1;
                    }
                    {
                        let _flushed = crate::prepsplit::sub(crate::prepsplit::sub::WRITTEN_AT);
                        if crate::perf::WRITTEN_AT.on() {
                            batch.title_written_at(dst, len);
                        } else {
                            batch.fill();
                            batch.title_wrote(dst, len, crate::perf::KEEP_AHEAD.on());
                        }
                    }
                    copy_mapped(dst as *mut u8, src as *const u8, len, true);
                    // With the submission's one asking: the journal learns it.
                    crate::watch::wrote(dst, len);
                    // What the card holds there may be another value although
                    // ours did not change.
                    if send::own() {
                        crate::shadow::send_copied(dst, len);
                    }
                    (started, len)
                }
                Step::Fill(dst, src, len, to) => {
                    let (dst, src, len) = (*dst, *src, *len);
                    gave(crate::stretchroute::CPU_FILL, 0, src, len);
                    #[cfg(feature = "diagnostics")]
                    {
                        copies += 1;
                    }
                    // A slot that a fill done on the card made show a buffer
                    // of ours, for this list run again.
                    if let Some(card_steps::FillTo::Slot(slot)) = to {
                        slot.on_cpu();
                    }
                    if gather_fills(wide_fills(), soft_fast()) {
                        batch.push_fill(dst, src, len);
                        bytes += len as u64;
                        continue;
                    }
                    let started = std::time::Instant::now();
                    copy_mapped(dst as *mut u8, src as *const u8, len, false);
                    (started, len)
                }
                Step::Placed(p) => {
                    let started = std::time::Instant::now();
                    let free = !touches(air, p.src, p.src + p.len) && !touches(air, p.dst, p.dst + p.len);
                    // (Its source is read out of title memory below.)
                    if free || p.reads_upload() {
                        gave(crate::stretchroute::PLACED, p.shadow.id(), p.src, p.len);
                    }
                    // (Not free: title memory is not written, and what the
                    // fills read stays; only the old path does them here.)
                    {
                        let _flushed = crate::prepsplit::sub(crate::prepsplit::sub::WRITTEN_AT);
                        if crate::perf::WRITTEN_AT.on() {
                            if free {
                                batch.title_written_at(p.dst, p.len);
                            }
                        } else {
                            batch.fill();
                            if free {
                                batch.title_wrote(p.dst, p.len, crate::perf::KEEP_AHEAD.on());
                            }
                        }
                    }
                    if let Some(bytes) = p.prepare(free) {
                        batch.placed.push((p.shadow.clone(), p.dst, bytes));
                    }
                    (started, p.len)
                }
                Step::Refresh(shadow, address, len) => {
                    #[cfg(feature = "diagnostics")]
                    {
                        refreshes += 1;
                        refreshed += *len as u64;
                    }
                    if let Some(snap) = &route {
                        shadow.stretch_refresh(snap, *address, *len);
                    }
                    batch.add(shadow, *address, *len);
                    continue;
                }
                Step::Run(work) | Step::Host(work, _) => {
                    // (A step that writes title memory: what is pending is
                    // done first, as for our copies.)
                    let flushed = matches!(step, Step::Run(_)).then(|| crate::prepsplit::sub(crate::prepsplit::sub::WRITTEN_AT));
                    batch.fill();
                    #[cfg(feature = "diagnostics")]
                    let started = std::time::Instant::now();
                    if matches!(step, Step::Run(_)) {
                        batch.title_written();
                        drop(flushed);
                    } else if !batch.due.is_empty() && checks_before_host() {
                        // Host callbacks can use a check's result: levels on
                        // demand read the levels it detiled, `note_held` what
                        // the buffer holds ([`checks_before_host`]).
                        batch.refresh_textures();
                    }
                    let _step = crate::timeline::span("a step of ours");
                    work();
                    // It wrote title memory, where is not known here: the
                    // submission's one asking ends, later refreshes ask anew.
                    if matches!(step, Step::Run(_)) {
                        crate::watch::ask_once_end();
                    }
                    #[cfg(feature = "diagnostics")]
                    {
                        add(C::Runs, 1);
                        add(C::RunUs, started.elapsed().as_micros() as u64);
                    }
                    continue;
                }
                Step::GpuWrite(shadow, address, len) => {
                    // The shaders start from the title's data: this copy's
                    // pending refresh first. The other copies' wait for
                    // the next flush of all (flushing all of them at every
                    // range a dispatch writes made thousands of write-watch
                    // askings a frame).
                    batch.flush_one(shadow);
                    if crate::shadow::batch_dedup()
                        && !batch.gpu_writes_seen.insert((std::sync::Arc::as_ptr(shadow) as usize, *address, *len))
                    {
                        continue;
                    }
                    #[cfg(feature = "diagnostics")]
                    let snapshot = std::time::Instant::now();
                    shadow.writing(*address, *len);
                    #[cfg(feature = "diagnostics")]
                    {
                        add(C::GpuWrites, 1);
                        add(C::SnapshotUs, snapshot.elapsed().as_micros() as u64);
                    }
                    continue;
                }
                Step::Texture(staging) => {
                    if batch.texture_due_at(staging, staging.memory()) {
                        batch.push_due(staging.clone());
                        if !wide_textures() {
                            batch.refresh_textures();
                        }
                    }
                    continue;
                }
                Step::Plane((_, len), fill) => {
                    let started = std::time::Instant::now();
                    fill();
                    PREPARING[2].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
                    PREPARING[3].fetch_add(*len as u64, Ordering::Relaxed);
                    continue;
                }
            };
            us += started.elapsed();
            bytes += copied as u64;
        }
        PREPARING[0].fetch_add(us.as_micros() as u64, Ordering::Relaxed);
        PREPARING[1].fetch_add(bytes, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        {
            add(C::Copies, copies);
            add(C::CopyBytes, bytes);
            add(C::Refreshes, refreshes);
            add(C::RefreshBytes, refreshed);
            SPLIT[7].fetch_add(us.as_nanos() as u64, Ordering::Relaxed);
        }
    }
}

/// The numbers of [`HostList::epoch`].
fn next_epoch() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A table by a copy's address.
pub(crate) type ByCopy<T> = std::collections::HashMap<usize, T, std::hash::BuildHasherDefault<AddressHash>>;

/// A hash for addresses of ours: the bits that tell them apart, spread. The
/// tables it serves are asked 40,000 times a frame, and hold no one's keys
/// but our own.
#[derive(Default)]
pub(crate) struct AddressHash(u64);

impl std::hash::Hasher for AddressHash {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_usize(usize::from(b));
        }
    }
    fn write_usize(&mut self, n: usize) {
        let h = (self.0.rotate_left(5) ^ n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = h ^ (h >> 32);
    }
    fn write_u64(&mut self, n: u64) {
        self.write_usize(n as usize);
    }
    fn write_u32(&mut self, n: u32) {
        self.write_usize(n as usize);
    }
}

/// Since the last frame-rate line, nanoseconds of the submitting thread's
/// preparing: the write-watch asking for a submission; the title's bytes put
/// in under flights' writes; the lists' steps, the refreshes among them; the
/// snapshots; what goes to copies in the card's memory; the lists sent; and
/// of the steps: the refreshes, and the copies and fills (those with the
/// refreshes a copy of title memory flushes). Of the asking, which ranges it
/// is of. Of the refreshes, those before ranges are given to shaders, one
/// copy at a time: nanoseconds, and how many. Ahead of all that: the wait for
/// the submission lock, the steps done on the card planned ([`card_steps`]),
/// the flights waited for, the heaps' records and what is swept; and, at the
/// end, the wait for the heaps' records.
#[cfg(feature = "diagnostics")]
static SPLIT: [std::sync::atomic::AtomicU64; 16] = [const { std::sync::atomic::AtomicU64::new(0) }; 16];

/// Since the last frame-rate line: flushes of refreshes, their refreshes,
/// those known to copy nothing, and those done on several threads.
#[cfg(feature = "diagnostics")]
static FLUSHES: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// Since the last frame-rate line, title writes of ours with
/// [`crate::perf::WRITTEN_AT`]: all flushed as before (an alias, or empty);
/// the refreshes flushed (one read the bytes), or else the textures due
/// (one read them); none.
static WRITTEN_AT: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// Since the last frame-rate line, with [`crate::perf::CHEAP_PREP`]: copies
/// of ours into title memory that found what they touch by index
/// ([`Batch::title_written_keyed`]), the items they looked at so, and the
/// items pending when they did (what a walk over all would look at, at most).
static KEYED: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// For the frame-rate line, while [`crate::perf::CHEAP_PREP`] is or was on
/// since the last: the fan-outs (`crate::shadow::wide_each_at`) spread and
/// those done on the calling thread alone, the helpers woken and the wait
/// for them; the title writes that found what they touch by index.
fn cheap_prep_line(frames: f64) {
    let f = crate::shadow::fanout_take();
    let k = KEYED.each_ref().map(|n| n.swap(0, Ordering::Relaxed));
    if f.iter().chain(&k).all(|&v| v == 0) {
        return;
    }
    tracing::info!(
        "cheap prep per frame (VICTORY_CHEAP_PREP {}): fan-outs {:.1} spread, {:.1} skipped (done on the calling thread \
         alone), {:.1} helpers woken, {:.2} ms waited for helpers; title writes found by index {:.0}, {:.0} items looked at \
         of {:.0} pending",
        crate::perf::CHEAP_PREP.now_text(),
        f[0] as f64 / frames,
        f[1] as f64 / frames,
        f[2] as f64 / frames,
        f[3] as f64 / 1e6 / frames,
        k[0] as f64 / frames,
        k[1] as f64 / frames,
        k[2] as f64 / frames,
    );
}

/// Since the last frame-rate line: refresh ranges examined and retained after narrow writes.
#[cfg(feature = "diagnostics")]
static KEPT_AHEAD: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Since the last frame-rate line, where the refreshes' time goes: of all
/// threads, nanoseconds and how many of the textures checked beside them
/// ([`Batch::refresh_front`]) and of the refreshes that copy or ask
/// ([`Batch::update`]); the longest of each; nanoseconds of the
/// submitting thread's spread flushes from handing out to the last done;
/// nanoseconds it spent telling those known to copy nothing before the
/// threads were woken, and how many it looked at so.
#[cfg(feature = "diagnostics")]
static REFRESH_SPLIT: [std::sync::atomic::AtomicU64; 9] = [const { std::sync::atomic::AtomicU64::new(0) }; 9];

/// Counts the time from its start to its drop as a spread flush's
/// ([`REFRESH_SPLIT`]).
#[cfg(feature = "diagnostics")]
struct SpreadTimed(std::time::Instant);

#[cfg(feature = "diagnostics")]
impl Drop for SpreadTimed {
    fn drop(&mut self) {
        REFRESH_SPLIT[6].fetch_add(self.0.elapsed().as_nanos() as u64, Ordering::Relaxed);
    }
}

/// Counts into [`SPLIT`].
#[cfg(feature = "diagnostics")]
struct Split(std::cell::Cell<std::time::Instant>);

#[cfg(feature = "diagnostics")]
impl Split {
    fn begin() -> Split {
        Split(std::cell::Cell::new(std::time::Instant::now()))
    }

    /// Nanoseconds since the last part.
    fn so_far(&self) -> u64 {
        self.0.get().elapsed().as_nanos() as u64
    }

    /// What came since the last part was part `i`.
    fn part(&self, i: usize) {
        let now = std::time::Instant::now();
        SPLIT[i].fetch_add((now - self.0.replace(now)).as_nanos() as u64, Ordering::Relaxed);
    }
}

/// The split of the preparing, per frame, for the frame-rate line.
#[cfg(feature = "diagnostics")]
fn split_line(frames: f64) {
    let [examined, kept] = KEPT_AHEAD.each_ref().map(|n| n.swap(0, Ordering::Relaxed));
    if examined != 0 {
        tracing::info!(
            "refresh ranges after narrow title writes per frame (VICTORY_KEEP_AHEAD): {:.1} kept of {:.1} examined",
            kept as f64 / frames,
            examined as f64 / frames
        );
    }
    let ms: Vec<f64> = SPLIT.iter().map(|n| n.swap(0, Ordering::Relaxed) as f64 / 1e6 / frames).collect();
    let f: Vec<f64> = FLUSHES.iter().map(|n| n.swap(0, Ordering::Relaxed) as f64 / frames).collect();
    let e: Vec<f64> = crate::watch::early_asks().iter().map(|&n| n as f64 / frames).collect();
    let a: Vec<f64> = crate::watch::asks().iter().map(|&n| n as f64 / frames).collect();
    let h: Vec<f64> = crate::draw::HEAP_SPLIT.iter().map(|n| n.swap(0, Ordering::Relaxed) as f64 / 1e6 / frames).collect();
    let s: Vec<f64> = crate::shadow::send_stats().iter().map(|&n| n as f64 / frames).collect();
    crate::perf::set_prep(
        crate::perf::prep::SPLIT,
        &[ms[0], ms[8], ms[1], ms[2], ms[6], ms[7], ms[3], ms[4], ms[5], ms[11], ms[12], ms[13], ms[14], ms[15]],
    );
    tracing::info!(
        "submissions' write-watch askings per frame: {:.0} MB asked for, before ranges near one another were joined (VICTORY_ASK_TIGHT: only those that touch)",
        crate::watch::wanted_kib() as f64 / 1024.0 / frames
    );
    let skips = crate::watch::view_skips();
    if skips != 0 {
        tracing::info!(
            "write-watch askings not made per frame, known views the kernel would refuse (VICTORY_SKIP_VIEW_ASK): {:.0}",
            skips as f64 / frames
        );
    }
    let beside = BESIDE_USED.swap(0, Ordering::Relaxed);
    if beside != 0 {
        tracing::info!(
            "submissions whose one asking was made beside them per frame (VICTORY_ASK_BESIDE): {:.1}, {:.1} more made again after flights landed",
            (beside & 0xffff_ffff) as f64 / frames,
            (beside >> 32) as f64 / frames
        );
    }
    tracing::info!(
        "preparing per frame, the submitting thread: {:.1} ms asking the write watch ({:.1} of them finding what to ask), {:.1} putting the title's bytes under flights' \
         writes, {:.1} in the lists' steps (refreshes {:.1} in {:.0} flushes of {:.0}, {:.0} of them known to copy nothing, {:.0} on \
         several threads, {:.1} one at a time in {:.0} before shader writes; copies and fills {:.1}, the refreshes before copies among them), {:.1} snapshots, {:.1} for copies in the \
         card's memory, {:.1} sending the lists (VICTORY_LIGHT_REFRESH is {}); ahead of these {:.1} waiting for the submission lock, {:.1} \
         planning steps done on the card, {:.1} waiting for flights, {:.1} the heaps' records and what is swept; at the end {:.1} waiting \
         for the heaps' records; asked early by a thread of its own {:.0} pieces of 2 MiB, {:.1} ms (VICTORY_ASK_EARLY)",
        ms[0],
        ms[8],
        ms[1],
        ms[2],
        ms[6],
        f[0],
        f[1],
        f[2],
        f[3],
        ms[9],
        ms[10] * 1e6,
        ms[7],
        ms[3],
        ms[4],
        ms[5],
        if crate::watch::light() { "on" } else { "off" },
        ms[11],
        ms[12],
        ms[13],
        ms[14],
        ms[15],
        e[0],
        e[1] / 1e3,
    );
    {
        let r: Vec<f64> = REFRESH_SPLIT.iter().map(|n| n.swap(0, Ordering::Relaxed) as f64).collect();
        tracing::info!(
            "refreshes of copies per frame, where their time goes: {:.1} ms from handing them out to the threads to the last done; of all threads' time \
             {:.1} ms in {:.0} refreshes that copy or ask (the longest {:.2} ms), {:.1} ms in {:.0} textures checked beside them (the longest {:.2} ms); \
             {:.1} ms of the submitting thread telling those known to copy nothing before the threads ({:.0} looked at); the rest is those told beside the threads and the handing out",
            r[6] / 1e6 / frames,
            r[2] / 1e6 / frames,
            r[3] / frames,
            r[4] / 1e6,
            r[0] / 1e6 / frames,
            r[1] / frames,
            r[5] / 1e6,
            r[7] / 1e6 / frames,
            r[8] / frames,
        );
    }
    tracing::info!(
        "asking about title memory per frame, all threads: {:.0} kernel askings over {:.0} MB ({:.1} ms, {:.0} pages of 4 KiB found \
         written, {:.0} askings refused); {:.0} questions about holes; view ranges: {:.0} answered by their \
         bits, {:.0} by the guards whole, {:.0} block by block; {:.0} blocks made read-only, {:.0} opened by ourselves; {:.1} ms \
         waiting for the guards, {:.1} ms changing protections; pages taken for the card: {:.1} MB compared, {:.1} MB of them \
         as they were, {:.1} MB to go up in {:.0} runs (VICTORY_SEND_CHANGED). Windows spent {:.2} ms in refused write-watch calls",
        a[0],
        a[1] / 1024.0,
        a[11] / 1e6,
        a[12],
        a[10],
        a[9],
        a[2],
        a[3],
        a[4],
        a[5],
        a[6],
        a[7] / 1e6,
        a[8] / 1e6,
        s[0] / 1048576.0,
        s[1] / 1048576.0,
        s[2] / 1048576.0,
        s[3],
        a[13] / 1e6,
    );
    if let Some(line) = crate::watch::lock_profile_line(frames) {
        tracing::info!("{line}");
    }
    tracing::info!(
        "the pass over the heap's views per frame: {:.1} ms looking at slots, {:.1} their copies' spans and refreshes, {:.1} textures; the \
         first two beside the recording (VICTORY_HEAP_PASS_ASIDE), {:.1} ms waited for at the lists' close",
        h[0],
        h[1],
        h[2],
        aside::WAITED.swap(0, Ordering::Relaxed) as f64 / 1e3 / frames,
    );
}

/// Whether a submission's refreshes of host copies run on several threads,
/// a copy to a thread (`VICTORY_WIDE_REFRESH=0` disables it; `=1` forces it).
///
/// A submission brings some sixty copies up to date, one after the other
/// on the submitting thread: for each, the pages the title wrote are asked
/// for and read through the kernel into the copy. That is the frame line's
/// "copies", 45-50 ms a frame, and the copies have nothing to do with one
/// another: each refresh writes its own copy and its own notes, and reads
/// title memory. With the switch the copies of a flush (four or more) are
/// spread over the threads kept for the snapshots (`crate::shadow::wide`).
/// The write-watch journal and the guards are behind their own locks, as
/// they are for the title's threads.
fn wide_refresh() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        wide_refresh_enabled(
            std::env::var("VICTORY_WIDE_REFRESH").ok().as_deref(),
            std::thread::available_parallelism().ok().map(|n| n.get()),
        )
    })
}

fn wide_refresh_enabled(setting: Option<&str>, logical_cpus: Option<usize>) -> bool {
    match setting {
        Some("1") => true,
        Some("0") => false,
        _ => logical_cpus.is_some_and(|n| n >= 4),
    }
}

#[cfg(test)]
mod wide_refresh_tests {
    use super::wide_refresh_enabled;

    #[test]
    fn parallel_refresh_is_default_on_multicore_and_can_be_overridden() {
        assert!(wide_refresh_enabled(None, Some(4)));
        assert!(wide_refresh_enabled(None, Some(16)));
        assert!(!wide_refresh_enabled(None, Some(2)));
        assert!(!wide_refresh_enabled(None, None));
        assert!(wide_refresh_enabled(Some("1"), Some(1)));
        assert!(!wide_refresh_enabled(Some("0"), Some(16)));
        assert!(wide_refresh_enabled(Some("auto"), Some(4)));
    }
}

/// A submission's refreshes not done yet, merged per buffer copy into the
/// range that covers them: done before a step that writes title memory or
/// gives a range to shaders, and before the lists run.
///
/// Also the textures brought up to date in the submission so far: most
/// lists of a world submission sample the same textures, and a texture in
/// physical-page memory is hashed whole each time it is checked. Checked
/// once, it is checked again only after a step that writes title memory.
#[derive(Default)]
struct Batch {
    /// Shader writes declared in this submission so far (copy, address,
    /// bytes): the same declared again changes nothing (`VICTORY_BATCH_DEDUP`).
    gpu_writes_seen: std::collections::HashSet<(usize, usize, usize), std::hash::BuildHasherDefault<AddressHash>>,
    refreshes: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)>,
    /// Where each copy (by address) is in `refreshes`: the list that makes
    /// the heap's buffers ready adds some 4,100 copies, and searching them
    /// for every refresh of a submission was tens of millions of
    /// comparisons a frame.
    index: ByCopy<usize>,
    /// Staging buffers (by address) refreshed since the last title write,
    /// or due to be, each with the title memory it reads (from, to): a
    /// write of ours elsewhere leaves them refreshed
    /// ([`Batch::title_written_at`]).
    textures: ByCopy<(usize, usize)>,
    /// Those due ([`Batch::refresh_textures`]).
    due: Vec<std::sync::Arc<crate::texture::Staging>>,
    /// What copies at their place in the submission's lists put into title
    /// memory ([`place`]): the host copy, the title address, the bytes.
    placed: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, Vec<u8>)>,
    /// Fills not done yet (destination, source, bytes): [`wide_fills`].
    fills: Vec<(usize, usize, usize)>,
    /// Copies (by address) brought up to date ahead of the steps, and the
    /// range (from, to) ([`Batch::refresh_ahead`]).
    ahead: ByCopy<(usize, usize)>,
    /// `VICTORY_STEPS_FAST`: the envelope `[ahead_min, ahead_max)` of
    /// `ahead`, the longest span in it (`ahead_max_len`), and `ahead` as
    /// (from, to, key) in address order (`ahead_sorted`, made again when
    /// `ahead_index_dirty`), so a title write finds the spans it forgets by
    /// binary search instead of a walk over all of them. `ahead` is never
    /// larger than the envelope and no span longer than `ahead_max_len`, so
    /// both are safe when out of date (they only let more be looked at).
    ahead_min: usize,
    ahead_max: usize,
    ahead_max_len: usize,
    ahead_sorted: Vec<(usize, usize, usize)>,
    ahead_index_dirty: bool,
    /// `ahead` holds everything the submission refreshes
    /// ([`Batch::refresh_front`]).
    front: bool,
    /// The submission's asking was made on this batch's spans by the beside
    /// thread and nothing was awaited or settled since
    /// ([`asked_beside_stands`]): [`Batch::refresh_front`] asks nothing again
    /// (foxhound pull request 460, adapted: its second `guard_ahead` here is
    /// the front refresh's batched asking).
    asked_beside: bool,
    /// With [`crate::perf::CHEAP_PREP`] (read once a submission): where the
    /// ranges of `fills`, `refreshes`, `due`, `ahead` and `textures` lie, for
    /// [`Batch::title_written_at`]. `None`: as before.
    keyed: Option<Box<Keyed>>,
    /// `VICTORY_PRELUDE_SHARED_ALLOC=1`: most [`Step::Refresh`] calls of a
    /// submission name the same copy again and again; these remember the
    /// last `ahead` range and the last entry in `refreshes`, so such a call
    /// needs no hash lookup. Every change to `ahead` or `index` clears the
    /// one it could make stale.
    last_cache: bool,
    /// (copy, from, to) of the last `ahead` range `add` found.
    last_ahead: (usize, usize, usize),
    /// (copy, where in `refreshes`) of the last entry `add` extended.
    last_index: (usize, usize),
}

/// [`crate::perf::CHEAP_PREP`]: where the ranges of one kind of a
/// [`Batch`]'s pending work lie, by 1 MiB block of title memory, so that a
/// copy of ours into title memory finds the ones it touches without a walk
/// over all of them (after trustno1-coder #3905, dyshay's
/// profile: a linear sweep on the submitting thread at each submission).
///
/// An item is noted with every block from the one its first byte is in to
/// the one its last byte is in (an empty or reversed range: the block of its
/// start); one over more than [`Where::WIDE`] blocks goes to `wide`, which
/// every write looks at. A range that overlaps a write (`from < end && dst <
/// to`) has a byte inside the write, so its block is one of the write's (an
/// empty or reversed one overlaps only when its start is inside the write):
/// the items found are all those that overlap, and maybe others, which the
/// caller checks against the item's range as it is now. Items let go stay
/// noted until [`Where::clear`]; the caller finds them gone or elsewhere.
#[derive(Default)]
struct Where {
    /// Block -> one more than the newest node of it (0: none).
    heads: ByCopy<u32>,
    /// (item, one more than the next node of the same block).
    nodes: Vec<(usize, u32)>,
    /// Items over more than [`Where::WIDE`] blocks.
    wide: Vec<usize>,
}

impl Where {
    /// 1 MiB blocks.
    const SHIFT: u32 = 20;
    /// More blocks than this: [`Where::wide`].
    const WIDE: usize = 64;

    /// The blocks of `[from, to)` as [`Where`] counts them.
    fn blocks(from: usize, to: usize) -> (usize, usize) {
        (from >> Self::SHIFT, (to.max(from.saturating_add(1)) - 1) >> Self::SHIFT)
    }

    /// `item` covers `[from, to)` (from now on, or now more of it).
    fn note(&mut self, item: usize, from: usize, to: usize) {
        let (first, last) = Self::blocks(from, to);
        if last - first >= Self::WIDE {
            self.wide.push(item);
            return;
        }
        for block in first..=last {
            let head = self.heads.entry(block).or_insert(0);
            self.nodes.push((item, *head));
            *head = self.nodes.len() as u32;
        }
    }

    /// Whether a write of `[dst, end)` (not empty) is narrow enough to look
    /// up by block.
    fn narrow(dst: usize, end: usize) -> bool {
        let (first, last) = Self::blocks(dst, end);
        last - first < Self::WIDE
    }

    /// Calls `found` with each item noted in a block of `[dst, end)` (not
    /// empty; an item may come more than once) and each wide one, until it
    /// says yes; whether it did.
    fn find(&self, dst: usize, end: usize, mut found: impl FnMut(usize) -> bool) -> bool {
        if self.wide.iter().any(|&item| found(item)) {
            return true;
        }
        let (first, last) = Self::blocks(dst, end);
        for block in first..=last {
            let mut at = self.heads.get(&block).copied().unwrap_or(0);
            while at != 0 {
                let (item, next) = self.nodes[at as usize - 1];
                if found(item) {
                    return true;
                }
                at = next;
            }
        }
        false
    }

    fn clear(&mut self) {
        if !self.nodes.is_empty() || !self.wide.is_empty() {
            self.heads.clear();
            self.nodes.clear();
            self.wide.clear();
        }
    }
}

/// [`Batch::keyed`]: a [`Where`] for each kind a copy of ours into title
/// memory looks at. Items: a fill's and a texture due's place in its list,
/// a refresh's, a range's and a texture's copy (by address).
#[derive(Default)]
struct Keyed {
    fills: Where,
    refreshes: Where,
    due: Where,
    ahead: Where,
    textures: Where,
    /// Kept for [`Batch::title_written_keyed`]'s keys to forget.
    gone: Vec<usize>,
}

/// Whether the copies that a submission's shaders write are brought up to
/// date together, on several threads, ahead of its steps
/// (`VICTORY_REFRESH_AHEAD=0`: each before the step that gives it to them).
///
/// 580 copies a frame, one after the other on the submitting thread, 3.4 to
/// 6.5 ms (session play-1125-0203).
fn ahead_of_writes() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_REFRESH_AHEAD").is_none_or(|v| v != "0") && wide_refresh() && crate::watch::light())
}

/// Whether everything a submission refreshes is brought up to date in one go,
/// on several threads, ahead of its steps (`VICTORY_REFRESH_FRONT=1`, and with
/// `VICTORY_JOIN_PARTS`, which needs it; else in groups where the steps ask
/// for it). Measured on its own at nothing (run submit-1: refreshes 17.1 ms a
/// frame without, 18.3 with).
///
/// A submission's refreshes were done in up to five groups one after the other
/// (the copies its shaders write, those between its steps, what is left),
/// each ending with the threads waiting for the last copy; and the submitting
/// thread went over all the steps once for each question it has (what to ask
/// about, what flights may write too, what shaders write). A refresh may come
/// earlier than its step: the title's bytes are the same until a step writes
/// title memory, and behind such a step everything is asked for again, as it
/// was.
fn refresh_front() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    ahead_of_writes() && (joins_asked().0 > 1 || *ON.get_or_init(|| crate::switch::on("VICTORY_REFRESH_FRONT")))
}

/// Per copy what is refreshed in front of a submission's steps, as
/// [`written_spans`]'s but of all copies, up to the copy's first write by
/// shaders in each part of the submission (`Touch::Part`: another begins).
/// What a part refreshes of a copy it has given to its shaders stays where it
/// stands: around what they write. What a later part refreshes is the
/// title's bytes of before either.
fn front_spans(steps: impl Iterator<Item = Touch>) -> Vec<(usize, usize, usize)> {
    let mut at: ByCopy<usize> = ByCopy::default();
    // (Copy, from, to), in the order they come, and the part that gave it to
    // shaders last.
    let mut spans: Vec<(usize, usize, usize)> = Vec::new();
    let mut given: Vec<u32> = Vec::new();
    let (mut part, mut last) = (1, usize::MAX);
    for step in steps {
        match step {
            Touch::Refresh(copy, from, to) => {
                // (Most come several times on end.)
                let i = if spans.get(last).is_some_and(|s| s.0 == copy) {
                    last
                } else {
                    *at.entry(copy).or_insert_with(|| {
                        spans.push((copy, usize::MAX, 0));
                        given.push(0);
                        spans.len() - 1
                    })
                };
                last = i;
                if given[i] != part {
                    let span = &mut spans[i];
                    (span.1, span.2) = (span.1.min(from), span.2.max(to));
                }
            }
            Touch::Write(copy) => {
                let i = *at.entry(copy).or_insert_with(|| {
                    spans.push((copy, usize::MAX, 0));
                    given.push(0);
                    spans.len() - 1
                });
                given[i] = part;
            }
            Touch::Part => part += 1,
            Touch::Title | Touch::Nothing => {}
        }
    }
    spans.retain(|s| s.1 < s.2);
    spans
}

/// What a step is to the copies' refreshes, for [`written_spans`].
enum Touch {
    /// A refresh of a copy (by address), from, to.
    Refresh(usize, usize, usize),
    /// The copy is given to shaders.
    Write(usize),
    /// Title memory is written.
    Title,
    Nothing,
    /// Another part of the submission begins.
    Part,
}

/// Of `steps`, up to the first that writes title memory: the copies given to
/// shaders, each with the range its refreshes before that cover.
fn written_spans(steps: impl Iterator<Item = Touch>) -> Vec<(usize, usize, usize)> {
    // (From, to, given to shaders.)
    let mut spans: ByCopy<(usize, usize, bool)> = ByCopy::default();
    for step in steps {
        match step {
            Touch::Refresh(copy, from, to) => {
                let span = spans.entry(copy).or_insert((from, to, false));
                if !span.2 {
                    (span.0, span.1) = (span.0.min(from), span.1.max(to));
                }
            }
            // (Not refreshed before: nothing of it is due.)
            Touch::Write(copy) => {
                if let Some(span) = spans.get_mut(&copy) {
                    span.2 = true;
                }
            }
            Touch::Title => break,
            Touch::Nothing | Touch::Part => {}
        }
    }
    spans.into_iter().filter(|(_, s)| s.2).map(|(copy, (from, to, _))| (copy, from, to)).collect()
}

#[cfg(test)]
mod written_spans_tests {
    use super::{Touch, front_spans, split, written_spans};

    #[test]
    fn everything_is_refreshed_in_front_but_what_a_part_gave_its_shaders() {
        use Touch::{Nothing, Part, Refresh, Title, Write};
        let found = front_spans(
            [
                Refresh(1, 10, 20),
                Refresh(1, 12, 25),
                Refresh(2, 0, 5),
                Nothing,
                Write(1),
                // (Around what the part's own shaders write.)
                Refresh(1, 0, 100),
                Write(3),
                Refresh(3, 1, 2),
                Title,
                Refresh(4, 7, 9),
                Part,
                // The next part's bytes under the first one's writes.
                Refresh(1, 30, 40),
                Write(4),
                Refresh(4, 0, 9),
            ]
            .into_iter(),
        );
        assert_eq!(found, [(1, 10, 40), (2, 0, 5), (4, 7, 9)]);
    }

    #[test]
    fn a_submission_is_cut_between_its_lists() {
        // Lists c and e are in neither half's order: they go with the first.
        let Ok([first, second]) = split(vec!['a', 'b', 'c', 'd', 'e'], vec![1, 3, 0], 1) else {
            panic!("no list is named twice");
        };
        let run = |(lists, order): &(Vec<char>, Vec<usize>)| order.iter().map(|&i| lists[i]).collect::<String>();
        assert_eq!((run(&first), run(&second)), ("b".into(), "da".into()));
        assert_eq!(first.0.len() + second.0.len(), 5);
        assert!(split(vec!['a', 'b'], vec![0, 1, 0], 2).is_err());
        assert!(split(vec!['a', 'b'], vec![0, 1], 0).is_err());
    }

    #[test]
    fn what_is_written_is_refreshed_ahead_up_to_its_write_and_to_title_writes() {
        use Touch::{Nothing, Refresh, Title, Write};
        let mut found = written_spans(
            [
                Refresh(1, 10, 20),
                Refresh(2, 0, 5),
                Nothing,
                Refresh(1, 30, 40),
                Write(1),
                Refresh(1, 0, 100),
                Write(3),
                Refresh(3, 1, 2),
                Refresh(4, 7, 9),
                Write(4),
                Title,
                Write(2),
            ]
            .into_iter(),
        );
        found.sort_unstable();
        assert_eq!(found, [(1, 10, 40), (4, 7, 9)]);
    }
}

/// Whether the fills of a submission's upload memory are done together on
/// several threads (`VICTORY_WIDE_FILLS=0`: one after the other, where the
/// lists name them).
///
/// They are 7,000 to 12,000 a frame, some 500 bytes each, 5 ms of the
/// submitting thread. Each reads title memory and writes memory of its own
/// that the card alone reads, when the lists run; they are done before the
/// next step that writes title memory or runs code of ours, and before the
/// submission goes on from its steps.
fn wide_fills() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_WIDE_FILLS").is_none_or(|v| v != "0") && wide_refresh())
}

victory_core::launch_var!("VICTORY_SOFT_FAST", "0", "Fills are gathered even with wide fills off: one timer per flush, drained in order (1)");

/// Whether a submission's fills are gathered even where wide fills are off
/// (`VICTORY_SOFT_FAST=1`, opt-in, from foxhound #413 patch 08): ~7,000 to
/// 12,000 a frame, each was a timer reading and a copy of its own in the
/// lists (some 20,000 QPC readings a frame with both off); gathered, they
/// are one QPC reading and one drain per flush, done one after the other
/// (the order the lists name them) when [`wide_fills`] is off.
fn soft_fast() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_SOFT_FAST") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SOFT_FAST").is_some_and(|v| v == "1"))
}

/// Whether a `Step::Fill` is gathered into the batch (`wide_fills`, or
/// `soft_fast` where those are off).
fn gather_fills(wide: bool, soft: bool) -> bool {
    wide || soft
}

victory_core::launch_var!("VICTORY_STEPS_FAST", "0", "Title writes forget the ranges kept ahead by a binary search, not a walk (1)");

/// Fast `lists' steps` invalidation of the ranges kept ahead
/// (`VICTORY_STEPS_FAST=1`, opt-in, from foxhound #413 patch 02): a title
/// write forgets the `ahead` spans it overlaps by an envelope test and a
/// binary search ([`Batch::ahead_forget_over`]) instead of a walk over all
/// of them (thousands of spans at the world's submission).
fn steps_fast() -> bool {
    #[cfg(test)]
    match STEPS_FAST_IN_TEST.get() {
        1 => return false,
        2 => return true,
        _ => {}
    }
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_STEPS_FAST") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_STEPS_FAST").is_some_and(|v| v == "1"))
}

#[cfg(test)]
thread_local! {
    /// [`steps_fast`] for this thread: as the environment says (0), off (1),
    /// on (2).
    static STEPS_FAST_IN_TEST: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

victory_core::launch_var!("VICTORY_CHECKS_BEFORE_HOST", "0", "Textures due a check are checked before each host callback of the submission's steps (1)");

/// Whether the textures due a check ([`wide_textures`]) are checked before
/// each host callback of the submission's steps, as they are one after the
/// other (`VICTORY_CHECKS_BEFORE_HOST=1`; off by default, as before).
///
/// After fxceless/victory-fork pull request #1314 (commit cf3c7717, by
/// cuebert, GPL-3.0-or-later, as this), the fix to the same gathering there
/// (`VICTORY_PARALLEL_REFRESH`): a reserved texture's first upload read the
/// resident levels' mask inside a callback before the check that sets it,
/// and saw 0. Here the callbacks after a texture's check are
/// `Staging::note_held` and, with levels on demand, the upload's
/// `uploaded(detiled)`; with the gathering on (the default) they can run
/// before the check. The cost: most checks then run alone, not side by
/// side, since a texture's callbacks follow its check (compare with
/// `VICTORY_WIDE_TEXTURES=0`).
fn checks_before_host() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CHECKS_BEFORE_HOST").is_some_and(|v| v == "1"))
}

/// Whether a submission's textures are brought up to date on several
/// threads (`VICTORY_WIDE_TEXTURES=0`: one after the other, where the lists
/// name them, as before).
///
/// They are read, hashed and, if they changed, detiled into their staging
/// buffers: 5 ms a frame of the submitting thread, for some 16 MB. Each has
/// its own buffer, notes and lock, and is refreshed by the title's own
/// threads as it is. They are done before the next step that writes title
/// memory, as the copies' refreshes are, and before the lists go to the
/// card. What is new: the note of a list that its upload takes what the
/// buffer then holds (`texture.rs`, `dirty`) may come ahead of the refresh
/// an earlier list of the submission asked for, not behind it. The texture
/// is then uploaded by a later list too, once more than needed.
fn wide_textures() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_WIDE_TEXTURES").is_none_or(|v| v != "0") && wide_refresh())
}

/// Collects coalesced before-write refresh spans across `runs` and `parts`,
/// invoking `on_texture` for each [`Step::Texture`] seen.
fn collect_front_spans(
    runs: &[&HostList],
    parts: &[usize],
    mut on_texture: impl FnMut(&std::sync::Arc<crate::texture::Staging>),
) -> Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)> {
    let mut copies: ByCopy<std::sync::Arc<crate::shadow::Shadow>> = ByCopy::default();
    let mut touches = Vec::new();
    for (n, list) in runs.iter().enumerate() {
        if parts.contains(&n) {
            touches.push(Touch::Part);
        }
        let mut last = 0;
        for step in &list.deferred().copies {
            match step {
                Step::Refresh(shadow, at, len) => {
                    let key = std::sync::Arc::as_ptr(shadow) as usize;
                    if key != last {
                        copies.entry(key).or_insert_with(|| shadow.clone());
                        last = key;
                    }
                    touches.push(Touch::Refresh(key, *at, *at + *len));
                }
                Step::GpuWrite(shadow, ..) => touches.push(Touch::Write(std::sync::Arc::as_ptr(shadow) as usize)),
                Step::Texture(staging) => on_texture(staging),
                _ => {}
            }
        }
    }
    front_spans(touches.into_iter())
        .into_iter()
        .filter_map(|(key, from, to)| Some((copies.remove(&key)?, from, to)))
        .collect()
}

/// Spans checked together for [`crate::shadow::nothing_new_chunk`].
const NOTHING_NEW_CHUNK: usize = 32;

/// Drops from `spans` those known to copy nothing, in order, the checks under
/// one read of the journal per chunk (`VICTORY_JOURNAL_BATCH=0`: one each).
fn retain_changed(spans: &mut Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)>) -> u64 {
    if !crate::watch::journal_batch() {
        let all = spans.len();
        spans.retain(|(shadow, from, to)| !shadow.nothing_new(*from, *to - *from));
        return (all - spans.len()) as u64;
    }
    let (mut write, mut skipped_all, mut start) = (0usize, 0u64, 0usize);
    let len = spans.len();
    while start < len {
        let end = (start + NOTHING_NEW_CHUNK).min(len);
        let (mut dirty, skipped) = crate::shadow::nothing_new_chunk(&spans[start..end]);
        skipped_all += skipped;
        while dirty != 0 {
            let k = dirty.trailing_zeros() as usize;
            dirty &= dirty - 1;
            if write != start + k {
                spans.swap(write, start + k);
            }
            write += 1;
        }
        start = end;
    }
    spans.truncate(write);
    skipped_all
}

/// Updates those of `chunk` (up to 32 spans) not known to copy nothing.
fn update_changed_chunk(chunk: &[(std::sync::Arc<crate::shadow::Shadow>, usize, usize)]) {
    let (mut dirty, _skipped) = crate::shadow::nothing_new_chunk(chunk);
    #[cfg(feature = "diagnostics")]
    if _skipped > 0 {
        FLUSHES[2].fetch_add(_skipped, Ordering::Relaxed);
    }
    while dirty != 0 {
        let k = dirty.trailing_zeros() as usize;
        dirty &= dirty - 1;
        let (shadow, from, to) = &chunk[k];
        Batch::update(shadow, *from, *to);
    }
}

/// Whether a submission's asking made beside its first steps still stands
/// for the spans [`Batch::refresh_front`] would ask about, so the front
/// refresh asks nothing again: `once` is the submission's one asking
/// ([`crate::watch::once`], which is what starts the beside asking),
/// `ask_first` the switch that moves that asking to the beside thread
/// ([`crate::perf::ASK_FIRST`]), `beside_done` whether it was made on these
/// spans, and `redone` whether a flight was waited for or a sweep settled
/// since (title memory may then have been written, and the asking is made
/// again). After foxhound pull request 460, where the second `guard_ahead`
/// is here the front refresh's own batched asking (`ask_ahead`).
fn asked_beside_stands(once: bool, ask_first: bool, beside_done: bool, redone: bool) -> bool {
    once && ask_first && beside_done && !redone
}

impl Batch {
    /// Whether [`Batch::refresh_front`] makes its own batched asking.
    fn front_asks_again(&self) -> bool {
        !self.asked_beside
    }

    fn add(&mut self, shadow: &std::sync::Arc<crate::shadow::Shadow>, address: usize, len: usize) {
        let end = address + len;
        let key = std::sync::Arc::as_ptr(shadow) as usize;
        if self.last_cache && key != 0 && self.last_ahead.0 == key {
            if self.last_ahead.1 <= address && end <= self.last_ahead.2 {
                return;
            }
        } else if let Some(&(from, to)) = self.ahead.get(&key) {
            if self.last_cache {
                self.last_ahead = (key, from, to);
            }
            if from <= address && end <= to {
                return;
            }
        }
        if self.last_cache && key != 0 && self.last_index.0 == key {
            self.extend_refresh(key, self.last_index.1, address, end);
            return;
        }
        match self.index.get(&key) {
            Some(&at) => {
                if self.last_cache {
                    self.last_index = (key, at);
                }
                self.extend_refresh(key, at, address, end);
            }
            None => {
                let at = self.refreshes.len();
                self.index.insert(key, at);
                self.refreshes.push((shadow.clone(), address, end));
                if let Some(keyed) = self.keyed.as_deref_mut() {
                    keyed.refreshes.note(key, address, end);
                }
                if self.last_cache {
                    self.last_index = (key, at);
                }
            }
        }
    }

    /// [`Batch::add`] of a copy already in `refreshes` at `at`: its range
    /// grows to take `[address, end)`, and what it newly covers is noted in
    /// the keyed index, as the walk of [`Batch::title_written_at`] finds it.
    fn extend_refresh(&mut self, key: usize, at: usize, address: usize, end: usize) {
        let r = &mut self.refreshes[at];
        let was = (r.1, r.2);
        (r.1, r.2) = (r.1.min(address), r.2.max(end));
        // What it covers now and did not.
        if let Some(keyed) = self.keyed.as_deref_mut() {
            if r.1 < was.0 {
                keyed.refreshes.note(key, r.1, was.0);
            }
            if r.2 > was.1 {
                keyed.refreshes.note(key, was.1, r.2);
            }
        }
    }

    /// A fill not done yet ([`wide_fills`]).
    fn push_fill(&mut self, dst: usize, src: usize, len: usize) {
        if let Some(keyed) = self.keyed.as_deref_mut() {
            keyed.fills.note(self.fills.len(), src, src.saturating_add(len));
        }
        self.fills.push((dst, src, len));
    }

    /// A texture due ([`Batch::refresh_textures`]).
    fn push_due(&mut self, staging: std::sync::Arc<crate::texture::Staging>) {
        if let Some(keyed) = self.keyed.as_deref_mut() {
            let (at, len) = staging.memory();
            keyed.due.note(self.due.len(), at, at.saturating_add(len));
        }
        self.due.push(staging);
    }

    /// `ahead[key] = range`.
    fn ahead_insert(&mut self, key: usize, range: (usize, usize)) {
        // Kept whether or not `VICTORY_STEPS_FAST` is on now: the switch may
        // be turned mid-run (an A/B window), and an envelope made only in
        // the on-windows would be narrower than `ahead`.
        if self.ahead.is_empty() {
            (self.ahead_min, self.ahead_max, self.ahead_max_len) = (range.0, range.1, range.1.saturating_sub(range.0));
        } else {
            self.ahead_min = self.ahead_min.min(range.0);
            self.ahead_max = self.ahead_max.max(range.1);
            self.ahead_max_len = self.ahead_max_len.max(range.1.saturating_sub(range.0));
        }
        self.ahead_index_dirty = true;
        if self.ahead.insert(key, range) != Some(range)
            && let Some(keyed) = self.keyed.as_deref_mut()
        {
            keyed.ahead.note(key, range.0, range.1);
        }
        self.last_ahead = (0, 0, 0);
    }

    /// Forgets every kept range over `[dst, dst + len)` (not empty), as
    /// `ahead.retain` does, and with `VICTORY_STEPS_FAST` finds them by the
    /// envelope and the sorted index instead of looking at each: a range
    /// that starts before `dst` lies within `ahead_max_len` of `dst` (it is
    /// at most that long), so the search starts there; each found is
    /// checked against the write as the walk checks it.
    fn ahead_forget_over(&mut self, dst: usize, end: usize) {
        // The last-key cache of `add` (VICTORY_PRELUDE_SHARED_ALLOC) is cleared
        // by every change to `ahead`, as the walk it replaces cleared it.
        self.last_ahead = (0, 0, 0);
        if !steps_fast() {
            self.ahead.retain(|_, &mut (from, to)| from >= end || dst >= to);
            return;
        }
        if self.ahead.is_empty() || !(dst < self.ahead_max && self.ahead_min < end) {
            return;
        }
        if self.ahead_index_dirty {
            self.ahead_sorted.clear();
            self.ahead_sorted.extend(self.ahead.iter().map(|(&key, &(from, to))| (from, to, key)));
            self.ahead_sorted.sort_unstable_by_key(|x| x.0);
            self.ahead_index_dirty = false;
        }
        let mut idx = self.ahead_sorted.partition_point(|x| x.0 < dst.saturating_sub(self.ahead_max_len));
        while idx < self.ahead_sorted.len() && self.ahead_sorted[idx].0 < end {
            let (from, to, key) = self.ahead_sorted[idx];
            if dst < to && from < end {
                self.ahead.remove(&key);
            }
            idx += 1;
        }
        if self.ahead.is_empty() {
            self.ahead_clear();
        }
    }

    /// `ahead` emptied, the envelope and index with it.
    fn ahead_clear(&mut self) {
        self.ahead.clear();
        self.last_ahead = (0, 0, 0);
        self.ahead_min = usize::MAX;
        self.ahead_max = 0;
        self.ahead_max_len = 0;
        self.ahead_sorted.clear();
        self.ahead_index_dirty = false;
    }

    /// Before shaders are given a range of `shadow`'s copy: its pending
    /// refresh is done, the others stay pending.
    fn flush_one(&mut self, shadow: &std::sync::Arc<crate::shadow::Shadow>) {
        // From here on it is refreshed around what the shaders write. (What
        // is in front of all the steps was, up to here.)
        let key = std::sync::Arc::as_ptr(shadow) as usize;
        if !self.front {
            self.ahead.remove(&key);
            if self.last_ahead.0 == key {
                self.last_ahead = (0, 0, 0);
            }
        }
        let Some(at) = self.index.remove(&key) else {
            return;
        };
        // Its entry is gone and another moved into its place.
        self.last_index = (0, 0);
        let (shadow, from, to) = self.refreshes.swap_remove(at);
        // The last entry took its place.
        if let Some(moved) = self.refreshes.get(at) {
            self.index.insert(std::sync::Arc::as_ptr(&moved.0) as usize, at);
        }
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        if !(crate::watch::light() && shadow.nothing_new(from, to - from)) {
            Self::update(&shadow, from, to);
        }
        #[cfg(feature = "diagnostics")]
        {
            let ns = started.elapsed().as_nanos() as u64;
            SPLIT[6].fetch_add(ns, Ordering::Relaxed);
            SPLIT[9].fetch_add(ns, Ordering::Relaxed);
            SPLIT[10].fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Brings `[from, to)` of a copy up to date, timed.
    fn update(shadow: &crate::shadow::Shadow, from: usize, to: usize) {
        let started = std::time::Instant::now();
        let _one = crate::timeline::span("a copy's refresh");
        let copied = shadow.update(from, to - from);
        #[cfg(feature = "diagnostics")]
        {
            let ns = started.elapsed().as_nanos() as u64;
            REFRESH_SPLIT[2].fetch_add(ns, Ordering::Relaxed);
            REFRESH_SPLIT[3].fetch_add(1, Ordering::Relaxed);
            REFRESH_SPLIT[4].fetch_max(ns, Ordering::Relaxed);
        }
        let us = started.elapsed().as_micros() as u64;
        #[cfg(feature = "diagnostics")]
        crate::copystat::range(from, to - from, us, 0);
        PREPARING[0].fetch_add(us, Ordering::Relaxed);
        PREPARING[1].fetch_add(copied as u64, Ordering::Relaxed);
    }

    /// Whether `staging` is still to be refreshed in this submission (and
    /// notes it refreshed), as one that reads all of title memory: any write
    /// of ours makes it due again.
    fn texture_due<T>(&mut self, staging: &std::sync::Arc<T>) -> bool {
        self.texture_due_at(staging, (0, usize::MAX))
    }

    /// [`Batch::texture_due`] of a texture reading `(at, len)` of title
    /// memory, which is noted with it.
    fn texture_due_at<T>(&mut self, staging: &std::sync::Arc<T>, (at, len): (usize, usize)) -> bool {
        let key = std::sync::Arc::as_ptr(staging) as *const () as usize;
        let range = (at, at.saturating_add(len));
        let was = self.textures.insert(key, range);
        if was != Some(range)
            && let Some(keyed) = self.keyed.as_deref_mut()
        {
            keyed.textures.note(key, range.0, range.1);
        }
        was.is_none()
    }

    /// Before a step that writes title memory: pending refreshes are done
    /// first, and textures are checked again after it.
    fn title_written(&mut self) {
        self.flush();
        self.ahead_clear();
        self.textures.clear();
        if let Some(keyed) = self.keyed.as_deref_mut() {
            keyed.ahead.clear();
            keyed.textures.clear();
        }
    }

    /// As in Vice-Tay #388, preserve earlier refreshes outside a known write.
    /// Mapped physical pages may be visible at other addresses.
    fn title_wrote(&mut self, dst: usize, len: usize, keep: bool) {
        if !keep || self.ahead.is_empty() || crate::inplace::shown_bytes(dst, len).is_some() {
            self.title_written();
            return;
        }
        self.flush();
        self.textures.clear();
        if let Some(keyed) = self.keyed.as_deref_mut() {
            keyed.textures.clear();
        }
        let end = dst.saturating_add(len);
        #[cfg(feature = "diagnostics")]
        let examined = self.ahead.len();
        if len == 0 {
            self.ahead_clear();
        } else {
            self.ahead_forget_over(dst, end);
        }
        #[cfg(feature = "diagnostics")]
        {
            KEPT_AHEAD[0].fetch_add(examined as u64, Ordering::Relaxed);
            KEPT_AHEAD[1].fetch_add(self.ahead.len() as u64, Ordering::Relaxed);
        }
    }

    /// Before a copy of ours writes title memory `[dst, dst + len)`
    /// ([`crate::perf::WRITTEN_AT`]; in place of [`Batch::fill`] and
    /// [`Batch::title_wrote`]): the pending fills are done first only if one
    /// reads those bytes, the pending refreshes only if one reads them, the
    /// textures due only if one reads them, and only the `ahead` spans and
    /// the refreshed textures over them are forgotten (those are checked
    /// again after it). Pages the title shows at another address too (or an
    /// empty write) do all of it, as before: a write through one address is
    /// a write of the bytes the other shows.
    ///
    /// After trustno1-coder/VIctory-NVIDIA pull request #3524, commits
    /// a8ef506 and fc05a1b5 (Maverick0351a): 32-46 full flushes a frame on an
    /// RTX 5080 Laptop, frame preparing 151-172 ms there with the commit's
    /// sibling; then 25-31 a frame left, from textures every own write
    /// made due again.
    fn title_written_at(&mut self, dst: usize, len: usize) {
        let end = dst.saturating_add(len);
        if len == 0 || crate::inplace::has_alias(dst, end) {
            WRITTEN_AT[0].fetch_add(1, Ordering::Relaxed);
            self.fill();
            self.title_written();
            return;
        }
        if self.keyed.is_some() && Where::narrow(dst, end) {
            self.title_written_keyed(dst, end);
            return;
        }
        let over = |from: usize, to: usize| from < end && dst < to;
        if self.fills.iter().any(|&(_, src, n)| over(src, src.saturating_add(n))) {
            self.fill();
        }
        if self.refreshes.iter().any(|r| over(r.1, r.2)) {
            WRITTEN_AT[1].fetch_add(1, Ordering::Relaxed);
            self.flush();
        } else if self.due.iter().any(|staging| {
            let (at, len) = staging.memory();
            over(at, at.saturating_add(len))
        }) {
            WRITTEN_AT[1].fetch_add(1, Ordering::Relaxed);
            self.refresh_textures();
        } else {
            WRITTEN_AT[2].fetch_add(1, Ordering::Relaxed);
        }
        self.ahead_forget_over(dst, end);
        self.textures.retain(|_, &mut (from, to)| !over(from, to));
    }

    /// [`Batch::title_written_at`] of `[dst, end)` (not empty, no alias)
    /// with [`crate::perf::CHEAP_PREP`]: the pending fills, refreshes and
    /// textures and the kept ranges and textures it touches are found through
    /// [`Batch::keyed`] ([`Where`]: all those that overlap, and maybe others,
    /// each checked as the walk checks it), not by a walk over all of them.
    /// The same is done first and the same is forgotten, in the same order;
    /// `ahead` and `textures` are never walked in order, so which way their
    /// entries go makes no difference.
    fn title_written_keyed(&mut self, dst: usize, end: usize) {
        let over = |from: usize, to: usize| from < end && dst < to;
        let pending = (self.fills.len() + self.refreshes.len() + self.due.len() + self.ahead.len() + self.textures.len()) as u64;
        let mut looked = 0u64;
        // (A fill done changes neither the refreshes nor the textures due.)
        let (fills, refreshes, due) = {
            let keyed = self.keyed.as_deref().expect("keyed");
            let fills = keyed.fills.find(dst, end, |i| {
                looked += 1;
                self.fills.get(i).is_some_and(|&(_, src, n)| over(src, src.saturating_add(n)))
            });
            let refreshes = keyed.refreshes.find(dst, end, |key| {
                looked += 1;
                self.index.get(&key).and_then(|&at| self.refreshes.get(at)).is_some_and(|r| over(r.1, r.2))
            });
            let due = !refreshes
                && keyed.due.find(dst, end, |i| {
                    looked += 1;
                    self.due.get(i).is_some_and(|staging| {
                        let (at, len) = staging.memory();
                        over(at, at.saturating_add(len))
                    })
                });
            (fills, refreshes, due)
        };
        if fills {
            self.fill();
        }
        if refreshes {
            WRITTEN_AT[1].fetch_add(1, Ordering::Relaxed);
            self.flush();
        } else if due {
            WRITTEN_AT[1].fetch_add(1, Ordering::Relaxed);
            self.refresh_textures();
        } else {
            WRITTEN_AT[2].fetch_add(1, Ordering::Relaxed);
        }
        let mut gone = std::mem::take(&mut self.keyed.as_deref_mut().expect("keyed").gone);
        gone.clear();
        self.keyed.as_deref().expect("keyed").ahead.find(dst, end, |key| {
            looked += 1;
            if self.ahead.get(&key).is_some_and(|&(from, to)| over(from, to)) {
                gone.push(key);
            }
            false
        });
        for key in gone.drain(..) {
            self.ahead.remove(&key);
        }
        self.last_ahead = (0, 0, 0);
        self.keyed.as_deref().expect("keyed").textures.find(dst, end, |key| {
            looked += 1;
            if self.textures.get(&key).is_some_and(|&(from, to)| over(from, to)) {
                gone.push(key);
            }
            false
        });
        for key in gone.drain(..) {
            self.textures.remove(&key);
        }
        self.keyed.as_deref_mut().expect("keyed").gone = gone;
        KEYED[0].fetch_add(1, Ordering::Relaxed);
        KEYED[1].fetch_add(looked, Ordering::Relaxed);
        KEYED[2].fetch_add(pending, Ordering::Relaxed);
    }

    /// Before the steps of `runs` ([`refresh_front`]), a new part of the
    /// submission beginning at each of `parts`.
    fn refresh_front(&mut self, runs: &[&HostList], parts: &[usize]) {
        let mut due = Vec::new();
        let textures = &mut self.textures;
        let keyed = &mut self.keyed;
        // `prep_split`: every step of every list walked for the spans.
        let gathering = crate::prepsplit::sub(crate::prepsplit::sub::FRONT_SPANS);
        let spans = collect_front_spans(runs, parts, |staging| {
            let (at, len) = staging.memory();
            let key = std::sync::Arc::as_ptr(staging) as *const () as usize;
            if wide_textures() {
                let range = (at, at.saturating_add(len));
                let was = textures.insert(key, range);
                if was != Some(range)
                    && let Some(keyed) = keyed.as_deref_mut()
                {
                    keyed.textures.note(key, range.0, range.1);
                }
                if was.is_none() {
                    due.push(staging.clone());
                }
            }
        });
        self.front = true;
        for (shadow, from, to) in &spans {
            self.ahead_insert(std::sync::Arc::as_ptr(shadow) as usize, (*from, *to));
        }
        drop(gathering);
        #[cfg(feature = "diagnostics")]
        {
            FLUSHES[0].fetch_add(1, Ordering::Relaxed);
            FLUSHES[1].fetch_add(spans.len() as u64, Ordering::Relaxed);
        }
        let _flush = crate::timeline::span("refreshes of copies");
        let started = std::time::Instant::now();
        let before = [0, 2].map(|i| PREPARING[i].load(Ordering::Relaxed));
        // Those known to copy nothing are said so here, unless they are very
        // many: then beside the others.
        const FEW: usize = 256;
        let mut spans = spans;
        let many = spans.len() > FEW;
        if !many {
            #[cfg(feature = "diagnostics")]
            let (all, told) = (spans.len(), std::time::Instant::now());
            retain_changed(&mut spans);
            #[cfg(feature = "diagnostics")]
            {
                FLUSHES[2].fetch_add((all - spans.len()) as u64, Ordering::Relaxed);
                REFRESH_SPLIT[7].fetch_add(told.elapsed().as_nanos() as u64, Ordering::Relaxed);
                REFRESH_SPLIT[8].fetch_add(all as u64, Ordering::Relaxed);
            }
        }
        let ahead = spans.len() > 1;
        // (Unless the submission's asking, made beside its first steps on
        // these same spans, still stands: then this is the same asking a
        // second time on the submitting thread. Foxhound pull request 460,
        // adapted.)
        if ahead && self.front_asks_again() {
            let ranges: Vec<(usize, usize)> = spans.iter().filter(|r| r.0.asked_ahead()).map(|r| (r.1, r.2)).collect();
            if !(crate::watch::ask_flush() && crate::watch::is_kept() && crate::watch::ask_more(&ranges)) {
                crate::watch::ask_ahead(&ranges);
            }
        }
        #[cfg(feature = "diagnostics")]
        FLUSHES[3].fetch_add(spans.len() as u64, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        let spread = SpreadTimed(std::time::Instant::now());
        // With `VICTORY_REFRESH_BATCH` (trustno1-coder/VIctory-NVIDIA#59):
        // the textures in groups, a group under one take of the mapping lock.
        let group = crate::perf::refresh_group();
        let groups = due.len().div_ceil(group);
        let chunked = many && crate::watch::journal_batch();
        let span_jobs = if chunked { spans.len().div_ceil(NOTHING_NEW_CHUNK) } else { spans.len() };
        let place = if chunked { crate::shadow::Fanout::FrontChunked } else { crate::shadow::Fanout::Front };
        crate::shadow::wide_each_from_at(place, span_jobs + groups, groups, crate::shadow::wide_chunk(), move |i| {
            // The textures first: they are the longer pieces.
            let Some(i) = i.checked_sub(groups) else {
                #[cfg(feature = "diagnostics")]
                let checked = std::time::Instant::now();
                if group == 1 {
                    due[i].refresh();
                } else {
                    crate::texture::refresh_group(&due[crate::texture::group_range(due.len(), group, i)]);
                }
                #[cfg(feature = "diagnostics")]
                {
                    let ns = checked.elapsed().as_nanos() as u64;
                    REFRESH_SPLIT[0].fetch_add(ns, Ordering::Relaxed);
                    REFRESH_SPLIT[1].fetch_add((due.len() - i * group).min(group) as u64, Ordering::Relaxed);
                    REFRESH_SPLIT[5].fetch_max(ns, Ordering::Relaxed);
                }
                return;
            };
            if chunked {
                let start = i * NOTHING_NEW_CHUNK;
                update_changed_chunk(&spans[start..(start + NOTHING_NEW_CHUNK).min(spans.len())]);
                return;
            }
            let (shadow, from, to) = &spans[i];
            if many && shadow.nothing_new(*from, *to - *from) {
                #[cfg(feature = "diagnostics")]
                FLUSHES[2].fetch_add(1, Ordering::Relaxed);
                return;
            }
            Self::update(shadow, *from, *to);
        });
        #[cfg(feature = "diagnostics")]
        drop(spread);
        if ahead {
            crate::watch::ask_ahead_done();
        }
        // The time counted is the time it took, not the threads' sum.
        let took = started.elapsed().as_micros() as u64;
        let summed = [
            PREPARING[0].load(Ordering::Relaxed).saturating_sub(before[0]),
            PREPARING[2].load(Ordering::Relaxed).saturating_sub(before[1]),
        ];
        PREPARING[2].fetch_sub(summed[1], Ordering::Relaxed);
        PREPARING[0].fetch_sub(summed[0], Ordering::Relaxed);
        PREPARING[0].fetch_add(took, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        SPLIT[6].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
    }

    /// Before the steps of `runs` ([`ahead_of_writes`]); copies and fills
    /// that `taken` names are not done on the CPU.
    fn refresh_ahead(&mut self, runs: &[&HostList], taken: impl Fn(&HostList, usize) -> bool) {
        // `prep_split`: the steps walked for the spans.
        let gathering = crate::prepsplit::sub(crate::prepsplit::sub::FRONT_SPANS);
        let mut copies: ByCopy<std::sync::Arc<crate::shadow::Shadow>> = ByCopy::default();
        let mut touches = Vec::new();
        'steps: for list in runs {
            for (i, step) in list.deferred().copies.iter().enumerate() {
                touches.push(match step {
                    Step::Refresh(shadow, at, len) => {
                        let key = std::sync::Arc::as_ptr(shadow) as usize;
                        copies.entry(key).or_insert_with(|| shadow.clone());
                        Touch::Refresh(key, *at, *at + *len)
                    }
                    Step::GpuWrite(shadow, ..) => Touch::Write(std::sync::Arc::as_ptr(shadow) as usize),
                    Step::Copy(..) if taken(list, i) => Touch::Nothing,
                    Step::Copy(..) | Step::Run(_) | Step::Placed(_) => break 'steps,
                    _ => Touch::Nothing,
                });
            }
        }
        let due: Vec<_> = written_spans(touches.into_iter())
            .into_iter()
            .filter_map(|(key, from, to)| Some((copies.get(&key)?.clone(), from, to)))
            .collect();
        for (shadow, from, to) in &due {
            self.ahead_insert(std::sync::Arc::as_ptr(shadow) as usize, (*from, *to));
        }
        drop(gathering);
        #[cfg(feature = "diagnostics")]
        let began = std::time::Instant::now();
        let started = std::time::Instant::now();
        let before = PREPARING[0].load(Ordering::Relaxed);
        if crate::watch::journal_batch() {
            crate::shadow::wide_each_at(crate::shadow::Fanout::Ahead, due.len().div_ceil(NOTHING_NEW_CHUNK), move |i| {
                let start = i * NOTHING_NEW_CHUNK;
                update_changed_chunk(&due[start..(start + NOTHING_NEW_CHUNK).min(due.len())]);
            });
        } else {
            crate::shadow::wide_each_at(crate::shadow::Fanout::Ahead, due.len(), move |i| {
                let (shadow, from, to) = &due[i];
                if !shadow.nothing_new(*from, *to - *from) {
                    Self::update(shadow, *from, *to);
                }
            });
        }
        // The time counted is the time it took, not the threads' sum.
        let summed = PREPARING[0].load(Ordering::Relaxed).saturating_sub(before);
        PREPARING[0].fetch_sub(summed.saturating_sub(started.elapsed().as_micros() as u64), Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        {
            let ns = began.elapsed().as_nanos() as u64;
            SPLIT[6].fetch_add(ns, Ordering::Relaxed);
            SPLIT[9].fetch_add(ns, Ordering::Relaxed);
        }
    }

    /// The fills noted are done.
    fn fill(&mut self) {
        // The submission's fills produce copies: what they read of title
        // memory is the copies' own (R0's reader kind, R1's exemption).
        let _kind = crate::readcensus::with_kind(crate::readcensus::Kind::Send);
        // Below this many the threads cost more than they save.
        const FEW: usize = 96;
        const PART: usize = 64;
        if self.fills.is_empty() {
            return;
        }
        if let Some(keyed) = self.keyed.as_deref_mut() {
            keyed.fills.clear();
        }
        let started = std::time::Instant::now();
        if !wide_fills() || self.fills.len() < FEW {
            for (dst, src, len) in self.fills.drain(..) {
                copy_mapped(dst as *mut u8, src as *const u8, len, false);
            }
        } else {
            let fills = std::mem::take(&mut self.fills);
            crate::shadow::wide_each_at(crate::shadow::Fanout::Fills, fills.len().div_ceil(PART), move |i| {
                for &(dst, src, len) in fills.iter().skip(i * PART).take(PART) {
                    copy_mapped(dst as *mut u8, src as *const u8, len, false);
                }
            });
        }
        let took = started.elapsed();
        PREPARING[0].fetch_add(took.as_micros() as u64, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        SPLIT[7].fetch_add(took.as_nanos() as u64, Ordering::Relaxed);
    }

    /// The textures due are brought up to date.
    fn refresh_textures(&mut self) {
        if let Some(keyed) = self.keyed.as_deref_mut() {
            keyed.due.clear();
        }
        if self.due.len() < 2 || !wide_textures() {
            self.due.drain(..).for_each(|staging| staging.refresh());
            return;
        }
        let _textures = crate::timeline::span("textures brought up to date");
        // The time counted is the time it took, not the threads' sum.
        let started = std::time::Instant::now();
        let before = PREPARING[2].load(Ordering::Relaxed);
        let due = std::mem::take(&mut self.due);
        let group = crate::perf::refresh_group();
        if group == 1 {
            crate::shadow::wide_each_at(crate::shadow::Fanout::Textures, due.len(), move |i| due[i].refresh());
        } else {
            crate::shadow::wide_each_at(crate::shadow::Fanout::Textures, due.len().div_ceil(group), move |i| {
                crate::texture::refresh_group(&due[crate::texture::group_range(due.len(), group, i)]);
            });
        }
        let summed = PREPARING[2].load(Ordering::Relaxed).saturating_sub(before);
        PREPARING[2].fetch_sub(summed.saturating_sub(started.elapsed().as_micros() as u64), Ordering::Relaxed);
    }

    fn flush(&mut self) {
        // The textures due ask the kernel once for all of them while the
        // submission's asking stands (`VICTORY_ASK_FLUSH=1`), not once each
        // on the threads that refresh them.
        if self.due.len() > 1 && crate::watch::ask_flush() && crate::watch::is_kept() {
            let ranges: Vec<(usize, usize)> = self.due.iter().map(|staging| staging.memory()).collect();
            crate::watch::ask_more(&ranges);
        }
        self.refresh_textures();
        self.index.clear();
        self.last_index = (0, 0);
        // (`flush_all` leaves none.)
        if let Some(keyed) = self.keyed.as_deref_mut() {
            keyed.refreshes.clear();
        }
        if self.refreshes.is_empty() {
            return;
        }
        #[cfg(feature = "diagnostics")]
        let (began, all) = (std::time::Instant::now(), self.refreshes.len());
        let _flush = crate::timeline::span("refreshes of copies");
        self.flush_all();
        #[cfg(feature = "diagnostics")]
        {
            SPLIT[6].fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
            FLUSHES[0].fetch_add(1, Ordering::Relaxed);
            FLUSHES[1].fetch_add(all as u64, Ordering::Relaxed);
        }
    }

    fn flush_all(&mut self) {
        // Most of a flush's copies are as they were: they are told so here,
        // from what the submission's asking found, before anything is asked
        // and any thread woken. (Thousands of them, the heap's buffer views
        // once a frame: on the threads, below.)
        const FEW: usize = 256;
        let light = crate::watch::light();
        if light && self.refreshes.len() <= FEW {
            let started = std::time::Instant::now();
            #[cfg(feature = "diagnostics")]
            let all = self.refreshes.len();
            retain_changed(&mut self.refreshes);
            PREPARING[0].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            {
                FLUSHES[2].fetch_add((all - self.refreshes.len()) as u64, Ordering::Relaxed);
                REFRESH_SPLIT[7].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
                REFRESH_SPLIT[8].fetch_add(all as u64, Ordering::Relaxed);
            }
        }
        // One write-watch asking for the copies that lie close together,
        // not one per copy.
        let ahead = self.refreshes.len() > 1;
        if ahead {
            let started = std::time::Instant::now();
            let ranges: Vec<(usize, usize)> = self
                .refreshes
                .iter()
                .filter(|r| r.0.asked_ahead())
                .map(|r| (r.1, r.2))
                .collect();
            if !(crate::watch::ask_flush() && crate::watch::is_kept() && crate::watch::ask_more(&ranges)) {
                crate::watch::ask_ahead(&ranges);
            }
            PREPARING[0].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
        if wide_refresh() && self.refreshes.len() >= 4 {
            // Each copy on its own, several at a time: a copy's refresh
            // writes that copy and reads title memory, nothing of another's.
            // The time counted is the time it took, not the threads' sum.
            let started = std::time::Instant::now();
            let before = PREPARING[0].load(Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            FLUSHES[3].fetch_add(self.refreshes.len() as u64, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            let _spread = SpreadTimed(std::time::Instant::now());
            if light {
                // A number to a free thread, not a job to each copy.
                let refreshes = std::mem::take(&mut self.refreshes);
                let chunked = refreshes.len() > FEW && crate::watch::journal_batch();
                let jobs = if chunked { refreshes.len().div_ceil(NOTHING_NEW_CHUNK) } else { refreshes.len() };
                let place = if chunked { crate::shadow::Fanout::FlushChunked } else { crate::shadow::Fanout::Flush };
                crate::shadow::wide_each_from_at(place, jobs, 0, crate::shadow::wide_chunk(), move |i| {
                    if chunked {
                        let start = i * NOTHING_NEW_CHUNK;
                        update_changed_chunk(&refreshes[start..(start + NOTHING_NEW_CHUNK).min(refreshes.len())]);
                        return;
                    }
                    let (shadow, from, to) = &refreshes[i];
                    if refreshes.len() > FEW && shadow.nothing_new(*from, *to - *from) {
                        #[cfg(feature = "diagnostics")]
                        FLUSHES[2].fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                    Self::update(shadow, *from, *to);
                });
            } else {
                let jobs: Vec<Box<dyn FnOnce() + Send>> = self
                    .refreshes
                    .drain(..)
                    .map(|(shadow, from, to)| Box::new(move || Self::update(&shadow, from, to)) as Box<dyn FnOnce() + Send>)
                    .collect();
                crate::shadow::wide_run(jobs);
            }
            let summed = PREPARING[0].load(Ordering::Relaxed).saturating_sub(before);
            PREPARING[0].fetch_sub(summed.saturating_sub(started.elapsed().as_micros() as u64), Ordering::Relaxed);
        } else {
            for (shadow, from, to) in self.refreshes.drain(..) {
                Self::update(&shadow, from, to);
            }
        }
        if ahead {
            crate::watch::ask_ahead_done();
        }
    }
}

/// Copies title memory at submission. The ranges were checked against their
/// resources when recorded, but the title may since have unmapped pages of
/// them (tiled memory, page mappings), which read as zeros here; a title
/// destination (`title_dst`) that is not all mapped is left alone.
///
/// The source is read through the kernel (`ReadProcessMemory`), which
/// reports an unmapped page instead of faulting. Asking `VirtualQuery` first
/// cost about 2 ms per copy in the title's big pools (it walks the page
/// tables to the region's end), which made copies run at 100-200 MB/s.
pub(crate) fn copy_mapped(dst: *mut u8, src: *const u8, len: usize, title_dst: bool) {
    #[cfg(feature = "diagnostics")]
    match crate::copystat::mode() {
        1 => {
            // SAFETY: timing only: the caller vouches for the source.
            unsafe { std::ptr::copy(src, dst, len) };
            return;
        }
        2 => return,
        _ => {}
    }
    if len == 0 {
        return;
    }
    // The live read census (`VICTORY_READ_CENSUS`, diag): a copy with the
    // title as its source reads title memory; with the title as its
    // destination it writes title memory and reads ours, and marks nothing.
    if !title_dst {
        crate::readcensus::record(src as usize, len);
    }
    // A title destination that is not all mapped is left alone. Asking
    // Windows first (`VirtualQuery`) walks the page tables to the end of
    // the destination's region: in the title's big blocks that is
    // milliseconds a copy, and it was a seventh of the submitting thread's
    // time in gameplay (run 60: 71 of 500 looks). The kernel's copy below
    // says the same when it fails, so the question is only asked then.
    // `VICTORY_COPY_ASK=1` asks first, as before.
    static ASK: OnceLock<bool> = OnceLock::new();
    let ask_first = title_dst
        && *ASK.get_or_init(|| std::env::var_os("VICTORY_COPY_ASK").is_some_and(|v| v == "1"));
    if ask_first && !crate::texture::committed(dst, len) {
        return;
    }
    if title_dst {
        // The kernel writes the destination: it must not be guarded, nor a page a lazy copy holds ahead (`crate::lazy`).
        crate::watch::kernel_will_write(dst as usize, len);
    }
    #[cfg(feature = "diagnostics")]
    let moved = std::time::Instant::now();
    let since = crate::watch::changes();
    // (A title destination that is away only while the runtime changes a
    // mapping beside it is written when that is done.)
    let whole = read(src, dst, len) || title_dst && crate::watch::again_after_change(since, || read(src, dst, len));
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::MoveUs, moved.elapsed().as_micros() as u64);
    if whole {
        return;
    }
    // The copy failed: a source page is not there, or the destination is
    // not all mapped. Then the destination stays as it is (the kernel may
    // have written its first pages).
    if title_dst && !ask_first && !crate::texture::committed(dst, len) {
        crate::watch::lost("a copy of the title's", dst as usize, len);
        return;
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::Fallbacks, 1);
    #[cfg(feature = "diagnostics")]
    let sparse = std::time::Instant::now();
    if !title_dst && len >= 64 << 10 {
        read_sparse(src, dst, len);
    } else {
        read_pieces(src, dst, len);
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::SparseUs, sparse.elapsed().as_micros() as u64);
}

/// After a failed bulk read into host memory, skip contiguous holes. Never
/// cache the query across copies: the title may remap the same address.
fn read_sparse(src: *const u8, dst: *mut u8, len: usize) {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_NOACCESS, VirtualQuery,
    };
    let mut offset = 0;
    while offset < len {
        let at = src.wrapping_add(offset);
        let to = dst.wrapping_add(offset);
        let remaining = len - offset;
        // SAFETY: the query inspects an address and fills a local structure.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let size = unsafe { VirtualQuery(at.cast(), &mut info, size_of_val(&info)) };
        let n = (info.BaseAddress as usize).saturating_add(info.RegionSize)
            .saturating_sub(at as usize).min(remaining);
        if size != size_of_val(&info) || n == 0 {
            read_pieces(at, to, remaining);
            break;
        }
        if info.State != MEM_COMMIT || info.Protect == PAGE_NOACCESS {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::Unmapped, n as u64);
            // SAFETY: this path is only used with a writable host destination.
            unsafe { to.write_bytes(0, n) };
        } else if !read(at, to, n) {
            // A mapping may change between query and read.
            read_pieces(at, to, n);
        }
        offset += n;
    }
}

fn read_pieces(src: *const u8, dst: *mut u8, len: usize) {
    // Something is unmapped: page by page (64 KiB, then 4 KiB in a piece
    // that fails), zeros for what cannot be read.
    for_pieces(src as usize, len, 64 << 10, |at, n| {
        let to = dst.wrapping_add(at - src as usize);
        if !read(at as *const u8, to, n) {
            for_pieces(at, n, 4 << 10, |at, n| {
                let to = dst.wrapping_add(at - src as usize);
                if !read(at as *const u8, to, n) {
                    #[cfg(feature = "diagnostics")]
                    crate::copystat::add(crate::copystat::C::Unmapped, n as u64);
                    zero(to, n);
                }
            });
        }
    });
}

/// Zeros at `to`, in one 4 KiB page or two. It may be title memory (the
/// destination of a title's copy), which can go between the question whether
/// it is there and this.
fn zero(to: *mut u8, n: usize) {
    static ZEROS: [u8; 4096] = [0; 4096];
    if n <= ZEROS.len() && crate::safecopy::on() {
        // SAFETY: a destination that is not there fails the copy.
        if !unsafe { crate::safecopy::copy(to, ZEROS.as_ptr(), n) } {
            crate::watch::lost("zeros", to as usize, n);
        }
        return;
    }
    // SAFETY: inside the destination, which is mapped.
    unsafe { to.write_bytes(0, n) };
}

/// Reads title memory at `src` into `dst`; false if a page of it is not
/// readable.
pub(crate) fn read_into(src: *const u8, dst: &mut [u8]) -> bool {
    // The live read census (`VICTORY_READ_CENSUS`, diag): this is title
    // memory our code reads on the CPU.
    crate::readcensus::record(src as usize, dst.len());
    read(src, dst.as_mut_ptr(), dst.len())
}

/// Reads what is there of the `dst.len()` bytes of title memory at `src`,
/// zeros for the rest; returns how many bytes were there. Safe while the
/// runtime remaps title memory (the kernel, or a copy that takes the fault,
/// reads). What the runtime's record says is mapped is read in one go each,
/// and by pieces where that fails; memory it has no record of by pieces.
pub(crate) fn read_there(src: *const u8, dst: &mut [u8]) -> usize {
    let (start, len) = (src as usize, dst.len());
    let mut runs = crate::inplace::shown_runs(start, len);
    if runs.is_empty() {
        runs.push((start, len));
    }
    // Every byte of a run is read or zeroed below: only the rest is zeroed
    // here, not the whole buffer first (one write over all of it less).
    zero_between(dst, start, &runs);
    read_runs(dst, start, runs)
}

/// Reads each of `runs` (in order, within `dst`: address, bytes) of title
/// memory from `start` into its place in `dst`, by pieces where that fails,
/// zeros where a piece is not there: every byte of every run is written.
/// Returns how many bytes were there.
fn read_runs(dst: &mut [u8], start: usize, runs: Vec<(usize, usize)>) -> usize {
    let mut got = 0;
    for (at, n) in runs {
        let piece = &mut dst[at - start..at - start + n];
        if read_into(at as *const u8, piece) {
            got += n;
            continue;
        }
        // (What failed may have written its first pages.)
        piece.fill(0);
        for_pieces(at, n, 64 << 10, |from, n| {
            let piece = &mut dst[from - start..from - start + n];
            if read_into(from as *const u8, piece) {
                got += n;
                return;
            }
            piece.fill(0);
            for_pieces(from, n, 4 << 10, |from, n| {
                let piece = &mut dst[from - start..from - start + n];
                if read_into(from as *const u8, piece) {
                    got += n;
                } else {
                    piece.fill(0);
                }
            });
        });
    }
    got
}

/// Zeros what of `dst` (title memory from `start`) `runs` (in order,
/// within `dst`: address, bytes) leave out.
fn zero_between(dst: &mut [u8], start: usize, runs: &[(usize, usize)]) {
    let mut done = 0;
    for &(at, n) in runs {
        let from = at - start;
        if from > done {
            dst[done..from].fill(0);
        }
        done = done.max(from + n);
    }
    dst[done..].fill(0);
}

/// Copies `len` bytes from `src` to `dst` unless a source page is not
/// readable.
fn read(src: *const u8, dst: *mut u8, len: usize) -> bool {
    // Pages a lazy copy holds ahead of title memory (`crate::lazy`) would
    // fault into its handler, but a read that fails elsewhere is looked at
    // again by asking Windows, which takes them for pages not there.
    crate::lazy::land_range(src as usize, len, crate::lazy::Who::Read);
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if crate::safecopy::on() {
        // SAFETY: the destination is mapped writable memory of `len` bytes;
        // a source page that is not there fails the copy.
        return unsafe { crate::safecopy::copy(dst, src, len) };
    }
    let mut done = 0;
    // SAFETY: the destination is mapped writable memory of `len` bytes; the
    // kernel checks the source.
    unsafe { ReadProcessMemory(GetCurrentProcess(), src.cast(), dst.cast(), len, &mut done) != 0 }
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    /// The kernel's write into a process's memory, `(process, address,
    /// bytes, length, written out)`: an NTSTATUS, negative when a page of
    /// the range is not there or not writable. It changes no protection.
    fn NtWriteVirtualMemory(
        process: *mut std::ffi::c_void,
        base: *mut std::ffi::c_void,
        buffer: *const std::ffi::c_void,
        size: usize,
        written: *mut usize,
    ) -> i32;
}

/// Whether title memory is written with the kernel's own call
/// (`NtWriteVirtualMemory`) and not `WriteProcessMemory`, which first asks
/// what the pages are (as `VirtualQuery` does: about 2 ms a call in the
/// title's big pools, see [`copy_mapped`]): putting back what shaders wrote
/// cost 1.2-1.9 s a frame for 430-800 pieces, 2 ms each whatever their size
/// (run 24). On by default; `VICTORY_DIRECT_WRITES=0` writes as before.
fn direct_writes() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_DIRECT_WRITES").is_none_or(|v| v != "0"))
}

/// Copies host memory into title memory after a submission (what shaders
/// wrote), leaving pages that are not mapped alone.
pub(crate) fn write_mapped(dst: *mut u8, src: *const u8, len: usize) {
    use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // (The kernel's write would fail on a page ahead: `crate::lazy`.)
    crate::lazy::land_range(dst as usize, len, crate::lazy::Who::WriteMapped);
    let direct = direct_writes();
    let since = crate::watch::changes();
    let write = |at: usize, n: usize| {
        let from = src.wrapping_add(at - dst as usize);
        if crate::safecopy::on() {
            // SAFETY: the source is ours; a destination page that is not
            // there, or not writable, fails the copy.
            return unsafe { crate::safecopy::copy(at as *mut u8, from, n) };
        }
        let mut done = 0;
        if direct {
            // SAFETY: as below; the kernel checks the destination and
            // writes nothing it cannot (the caller opened its guards:
            // `crate::watch::writing`).
            return unsafe {
                NtWriteVirtualMemory(GetCurrentProcess(), at as _, from.cast(), n, &mut done) >= 0
            };
        }
        // SAFETY: the source is our mapped host copy; the kernel checks the
        // destination.
        unsafe { WriteProcessMemory(GetCurrentProcess(), at as _, from.cast(), n, &mut done) != 0 }
    };
    if len == 0 || write(dst as usize, len) {
        return;
    }
    for_pieces(dst as usize, len, 64 << 10, |at, n| {
        if !write(at, n) {
            for_pieces(at, n, 4 << 10, |at, n| {
                if write(at, n) {
                    return;
                }
                // The kernel's write (`VICTORY_SAFE_COPY=0`) fails where a
                // refresh guarded the block again since the caller opened
                // it; and any where the runtime was changing a mapping.
                crate::watch::writing(at, n);
                if !write(at, n) && !crate::watch::again_after_change(since, || write(at, n)) {
                    crate::watch::lost("a host copy's bytes", at, n);
                }
            });
        }
    });
}

/// Calls `f` with the pieces of `[start, start + len)` cut at multiples of
/// `step`.
fn for_pieces(start: usize, len: usize, step: usize, mut f: impl FnMut(usize, usize)) {
    let end = start + len;
    let mut at = start;
    while at < end {
        let next = ((at / step + 1) * step).min(end);
        f(at, next - at);
        at = next;
    }
}

impl Host {
    /// The queue everything of ours runs on, for a call that must go to it
    /// in order with the lists (`crate::tiles`: a texture's levels are
    /// given memory ahead of the list that uploads them).
    pub(crate) fn queue(&self) -> &ID3D12CommandQueue {
        &self.queue
    }

    /// A buffer in the upload heap, mapped for writing.
    /// A buffer of `size` bytes the card writes and we read (a read back),
    /// in the state copies into it need.
    pub(crate) fn read_back_buffer(&self, size: u64) -> Option<ID3D12Resource> {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_READBACK,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(1),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        let create = |buffer: &mut Option<ID3D12Resource>| {
            // SAFETY: plain creation of a read-back buffer.
            unsafe {
                self.device.CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    buffer,
                )
            }
        };
        let mut made = create(&mut buffer);
        if made.is_err() && crate::fetchmem::on() {
            // A small buffer must not cost the title its life: one more try
            // after a moment, while the card retires what it holds; the
            // caller goes on without a read back.
            std::thread::sleep(std::time::Duration::from_millis(5));
            buffer = None;
            made = create(&mut buffer);
        }
        match made {
            Ok(()) => buffer,
            Err(e) => {
                tracing::warn!(error = %e, size, "no read-back buffer");
                None
            }
        }
    }

    #[track_caller]
    pub(crate) fn upload_buffer(&self, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
        use crate::oomrec::{Retry, Stage, Staged};
        let caller = std::panic::Location::caller();
        crate::bufpool::made(caller, "upload");
        if self.shared_backed_off(size) {
            let record = self.alloc_failed("upload buffer", UPLOAD_HEAP, size, Staged::ours(Stage::RefusedBackoff));
            self.alloc_finished(record, None, Retry::NotTried);
            return None;
        }
        let first = match self.upload_buffer_once(size, true) {
            Ok(pair) => {
                crate::shared::forgiven(size);
                crate::othercount::made(&self.device, &pair.0, caller, size);
                return Some(pair);
            }
            Err(first) => first,
        };
        // The record's first snapshot is taken here, before any trim or retry.
        let record = self.alloc_failed("upload buffer", UPLOAD_HEAP, size, first);
        // Out of the PC's memory shared with the card: give back what is idle, retry.
        let mut again = None;
        if self.recover_shared("upload buffer", size, record, || match self.upload_buffer_once(size, false) {
            Ok(pair) => {
                again = Some(pair);
                Ok(())
            }
            Err(st) => Err(st),
        }) {
            crate::shared::forgiven(size);
            if let Some((buffer, _)) = &again {
                crate::othercount::made(&self.device, buffer, caller, size);
            }
            return again;
        }
        crate::shared::refused(size);
        None
    }

    /// One try at an upload buffer; `loud` says a failure other than running out of memory.
    /// A failure says which stage it was and its HRESULT (none when our own cap refused).
    fn upload_buffer_once(&self, size: u64, loud: bool) -> Result<(ID3D12Resource, *mut u8), crate::oomrec::Staged> {
        use crate::oomrec::{Stage, Staged};
        if self.simulated_full(size) {
            return Err(Staged::ours(Stage::RefusedCap));
        }
        let _timed = crate::winaudit::creating();
        MADE[0].fetch_add(1, Ordering::Relaxed);
        MADE[1].fetch_add(size, Ordering::Relaxed);
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_UPLOAD,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(1),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        let mut data = std::ptr::null_mut();
        let stage = std::cell::Cell::new(Stage::Create);
        // SAFETY: plain creation and mapping of an upload buffer.
        let made = unsafe {
            self.device
                .CreateCommittedResource(
                    &heap,
                    not_resident(),
                    &desc,
                    D3D12_RESOURCE_STATE_GENERIC_READ,
                    None,
                    &mut buffer,
                )
                .and_then(|()| {
                    let Some(b) = buffer.as_ref() else {
                        stage.set(Stage::CreateNoObject);
                        return Err(windows::core::Error::empty());
                    };
                    stage.set(Stage::MakeResident);
                    resident(&self.device, b)?;
                    stage.set(Stage::Map);
                    b.Map(0, None, Some(&mut data))
                })
        };
        #[cfg(feature = "diagnostics")]
        if made.is_ok()
            && let Some(b) = &buffer
        {
            crate::book::made(b, || "an upload buffer".into());
        }
        match made {
            Ok(()) => {
                crate::shared::made(size);
                crate::shared::CREATES.fetch_add(1, Ordering::Relaxed);
                match buffer {
                    Some(b) => Ok((b, data.cast())),
                    None => Err(Staged { stage: Stage::CreateNoObject, hr: None }),
                }
            }
            Err(e) => {
                crate::residency::allocation_error(&e);
                if loud && e.code() != windows::Win32::Foundation::E_OUTOFMEMORY {
                    tracing::warn!(error = %e, size, "no upload buffer");
                }
                Err(Staged::driver(stage.get(), &e))
            }
        }
    }
}

/// The swap chain formats a presented texture can be copied into: its own
/// family's.
pub(crate) fn swap_format(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match format.0 {
        27..=32 => DXGI_FORMAT_R8G8B8A8_UNORM,
        87 | 90 | 91 => DXGI_FORMAT_B8G8R8A8_UNORM,
        23..=25 => DXGI_FORMAT_R10G10B10A2_UNORM,
        9..=14 => DXGI_FORMAT_R16G16B16A16_FLOAT,
        _ => return None,
    })
}

fn swap_buffers_from(raw: Option<&str>) -> u32 {
    raw.and_then(|v| v.trim().parse::<u32>().ok())
        .map_or(2, |n| n.clamp(2, 4))
}

victory_core::launch_var!("VICTORY_SWAP_BUFFERS", "2", "Swap chain back buffers, 2 to 4");

/// Swap chain back buffer count (`VICTORY_SWAP_BUFFERS`, 2..=4; 2 by default
/// = prior path). Setting `3` allows parallel prepare/render/present when
/// presents are sent ahead (`late_free_present`).
pub(crate) fn swap_buffers() -> u32 {
    static BUFFERS: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *BUFFERS.get_or_init(|| {
        let raw = std::env::var("VICTORY_SWAP_BUFFERS").ok();
        swap_buffers_from(raw.as_deref())
    })
}

#[cfg(test)]
mod swap_buffers_tests {
    use super::swap_buffers_from;

    #[test]
    fn defaults_to_double_and_clamps_range() {
        assert_eq!(swap_buffers_from(None), 2);
        assert_eq!(swap_buffers_from(Some("")), 2);
        assert_eq!(swap_buffers_from(Some("invalid")), 2);
        assert_eq!(swap_buffers_from(Some("2")), 2);
        assert_eq!(swap_buffers_from(Some(" 3 ")), 3);
        assert_eq!(swap_buffers_from(Some("4")), 4);
        assert_eq!(swap_buffers_from(Some("1")), 2);
        assert_eq!(swap_buffers_from(Some("8")), 4);
    }
}

struct Presenter {
    swap_chain: IDXGISwapChain3,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    copy: HostList,
    /// With presents sent ahead ([`late_free_present`]): a list for each
    /// present in the air, and the submission it last flew as (it is used
    /// again once that one has finished).
    ahead: Vec<(HostList, u64)>,
    hwnd: HWND,
    meter: Meter,
    composer: Option<crate::compose::Composer>,
    /// The mod menu drawn in the frame (`VICTORY_MENU_FRAME`): nothing made until it is asked for and shown.
    menu: modmenu::frame::drawer::Drawer,
    #[cfg(feature = "diagnostics")]
    panel: panel::Panel,
}

/// The frame rate, shown in the window's caption every second and logged
/// every few seconds.
struct Meter {
    since: std::time::Instant,
    frames: u32,
    #[cfg(feature = "diagnostics")]
    copy_stats_frames: u64,
    drawn: u64,
    logged: std::time::Instant,
    /// Allocated once only when pacing is enabled; the off path checks a null pointer.
    pace: Option<Box<pace::Pacer>>,
    /// The caption the window had, once read.
    caption: Option<Vec<u16>>,
}

impl Meter {
    fn new() -> Self {
        static PACE_ENABLED: OnceLock<bool> = OnceLock::new();
        let pace_enabled = *PACE_ENABLED.get_or_init(|| {
            std::env::var_os("VICTORY_FRAME_PACE").is_some_and(|value| value == "1")
        });
        let now = std::time::Instant::now();
        Meter {
            since: now,
            frames: 0,
            #[cfg(feature = "diagnostics")]
            copy_stats_frames: 0,
            drawn: crate::draw::drawn(),
            logged: now,
            pace: pace_enabled.then(|| Box::new(pace::Pacer::new())),
            caption: None,
        }
    }

    /// Whether the next frame counted makes the frame-rate line.
    #[cfg(feature = "diagnostics")]
    fn line_due(&self) -> bool {
        self.since.elapsed() >= std::time::Duration::from_secs(1)
    }

    /// Counts a presented frame.
    fn frame(&mut self, hwnd: HWND) {
        #[cfg(feature = "diagnostics")]
        tracing::debug!(target: "victory_gpu::frame", token = crate::frame::current(), "present");
        #[cfg(feature = "diagnostics")]
        crate::copystat::presented();
        self.frames += 1;
        #[cfg(feature = "diagnostics")]
        {
            self.copy_stats_frames += 1;
        }
        // Reuse the frame meter's clock read, including when pacing is off.
        let now = std::time::Instant::now();
        if let Some(pace) = &mut self.pace {
            pace.presented(now);
        }
        let elapsed = now.duration_since(self.since);
        if elapsed < std::time::Duration::from_secs(1) {
            return;
        }
        if modmenu::log_paused() {
            // The mod menu's "pause stats in the log": the lines below are
            // made as ever (every counter drained, the numbers published),
            // only not written: this thread logs to no one meanwhile.
            let none = tracing::Dispatch::none();
            tracing::dispatcher::with_default(&none, || self.lines(hwnd, now, elapsed));
        } else {
            self.lines(hwnd, now, elapsed);
        }
    }

    /// The frame-rate line and the others of [`Self::frame`], over the
    /// frames counted in `elapsed`.
    fn lines(&mut self, hwnd: HWND, now: std::time::Instant, elapsed: std::time::Duration) {
        if let Some(pace) = &mut self.pace {
            let (second, lifetime) = pace.finish_second(now);
            modmenu::publish_pace(second);
            let pace::Summary { frames: n, mean, p50, p90, p99, max, over: [o33, o50, o100], .. } = second;
            tracing::info!(target: "victory_gpu::host",
                "frame pace per second: {n} frames, mean {mean:.1} ms, p50 {p50:.1} ms, p90 {p90:.1} ms, p99 {p99:.1} ms, max {max:.1} ms, over 33 ms {o33}, over 50 ms {o50}, over 100 ms {o100}"
            );
            if let Some(pace::Summary { frames: n, p99, p999, max, over: [_, o50, o100], .. }) = lifetime {
                tracing::info!(target: "victory_gpu::host",
                    "frame pace since start: {n} frames, p99 {p99:.1} ms, p999 {p999:.1} ms, max {max:.1} ms, over 50 ms {o50}, over 100 ms {o100}"
                );
            }
        }
        let drawn = crate::draw::drawn();
        let frames = f64::from(self.frames);
        let fps = frames / elapsed.as_secs_f64();
        let ms = elapsed.as_secs_f64() * 1000.0 / frames;
        let draws = (drawn - self.drawn) as f64 / frames;
        (self.since, self.frames, self.drawn) = (std::time::Instant::now(), 0, drawn);
        // Of a frame, ms preparing submissions and ms waiting for the GPU.
        let [cpu, gpu] = [0, 1].map(|i| {
            SUBMISSION_US[i].swap(0, Ordering::Relaxed) as f64 / 1000.0 / frames
        });
        // For the mod menu and the control port (`VICTORY_MOD_MENU`,
        // `VICTORY_CONTROL`): a few stores; they start their threads here.
        modmenu::publish(modmenu::Frame { fps, ms, preparing: cpu, gpu, draws }, hwnd.0 as usize);
        let [copy_ms, copy_mb, texture_ms, texture_mb] = [0, 1, 2, 3].map(|i| {
            let scale = if i % 2 == 0 { 1e3 } else { 1e6 };
            PREPARING[i].swap(0, Ordering::Relaxed) as f64 / scale / frames
        });
        let [back_ms, back_mb] = [0, 1].map(|i| {
            COPY_BACK[i].swap(0, Ordering::Relaxed) as f64 / [1e3, 1e6][i] / frames
        });
        // Texture read-backs landed ([`crate::texback::frame_note`]): the
        // "copying back" part's, beside (not in) its own ms and MB.
        let texback = crate::texback::frame_note(frames);
        crate::perf::set_prep(crate::perf::prep::COPIES_MS, &[copy_ms, copy_mb, texture_ms, texture_mb, back_ms, back_mb]);
        let [wait_ms, fetch_mb] = [0, 1].map(|i| COPY_BACK_WAIT[i].swap(0, Ordering::Relaxed) as f64 / [1e3, 1e6][i] / frames);
        crate::perf::set_prep(crate::perf::prep::COPY_BACK_WAIT_MS, &[wait_ms, fetch_mb]);
        let dropped = crate::draw::take_dropped() as f64 / frames;
        modmenu::publish_dropped(dropped);
        let indirect = crate::list::take_indirect() as f64 / frames;
        // Their reasons, taken with them (`VICTORY_DROP_REASONS=1`; else None).
        let drop_reasons = crate::dropwhy::take(frames);
        let mesh_largest = MESH_GROUPS[0].swap(0, Ordering::Relaxed);
        crate::memclass::indirect_largest(mesh_largest as u64);
        let mesh_groups = MESH_GROUPS[1].swap(0, Ordering::Relaxed) as f64 / frames;
        let refused = BUDGET_NOTES[0].swap(0, Ordering::Relaxed) as f64 / frames;
        let biggest = BUDGET_NOTES[1].swap(0, Ordering::Relaxed);
        let shift = crate::indirect::budget_shift();
        tracing::info!(
            "indirect mesh dispatches: the largest group count asked for {mesh_largest} (run: at most 65535), {mesh_groups:.0} groups asked per frame; {refused:.2} indirect records a frame ran empty for want of their list's budget (2^{shift}), the largest cost of one {biggest} (0: under 2^22)"
        );
        crate::indirect::a0_line();
        crate::shadow::exact_line(frames);
        crate::bufpool::line(frames);
        crate::descriptor::sync_line(frames);
        // (Here, under this module's name: the launchers' log keeps the
        // host's frame lines.)
        if let Some(line) = crate::perf::line(frames) {
            tracing::info!("{line}");
        }
        if let Some(line) = crate::tile_lists::line(frames) {
            tracing::info!("{line}");
        }
        tracing::info!("{}", crate::watch::guard_lock_line(frames));
        if let Some(line) = crate::watch::low_private_line(frames) {
            tracing::info!("{line}");
        }
        if let Some(line) = crate::watch::epochs_line(frames) {
            tracing::info!("{line}");
        }
        if let Some(line) = crate::watch::submitwait::line(frames) {
            tracing::info!("{line}");
        }
        late_line(frames);
        burial::line(frames);
        send_line(frames);
        crate::stretchroute::line(frames);
        crate::queue::behind_line(frames);
        crate::streamline::line(frames);
        if let Some(line) = modmenu::frame::line(frames) {
            tracing::info!("{line}");
        }
        card_clock_line(frames, ms);
        #[cfg(feature = "diagnostics")]
        spans::line(frames);
        crate::shadow::back_line(frames);
        cheap_prep_line(frames);
        if let Some(line) = crate::wcnoback::line(frames) {
            tracing::info!("{line}");
        }
        if let Some(line) = crate::memclass::line(frames) {
            tracing::info!("{line}");
        }
        if let Some(line) = crate::home::line(frames) {
            tracing::info!("{line}");
        }
        if let Some(line) = crate::readcensus::line(frames) {
            tracing::info!("{line}");
        }
        #[cfg(feature = "diagnostics")]
        split_line(frames);
        // `prep_split`: the preparing's stages over the
        // same frames as the frame line's preparing and copies.
        if let Some(line) = crate::prepsplit::line(frames, cpu, copy_ms, STARTED.load(Ordering::Relaxed)) {
            tracing::info!(target: "victory_gpu::host", "{line}");
        }
        {
            let [passes, pieces, compares] = [0, 1, 2].map(|i| CARD_PASSES[i].swap(0, Ordering::Relaxed) as f64 / frames);
            if passes + compares > 0.0 {
                tracing::info!(
                    "our passes over copies in the card's memory per frame: {passes:.0} hash passes over {pieces:.0} pieces after \
                     ranges were sent up (VICTORY_CARD_REHASH_RUNS=1 joins them: now {}), {compares:.0} compare passes",
                    if rehash_runs() { "on" } else { "off" }
                );
            }
        }
        {
            let [own, asking, still, all] =
                [0, 1, 2, 3].map(|i| crate::texture::REFRESH_WAITS[i].swap(0, Ordering::Relaxed) as f64 / 1000.0 / frames);
            if all >= 1.0 {
                tracing::info!(
                    "texture refreshes per frame, all threads: {all:.1} ms, of them {own:.1} ms waiting for a texture another thread \
                     is refreshing, {asking:.1} ms asking the write watch and the guards, {still:.1} ms waiting for title memory to \
                     hold still (the runtime remapping it); the rest is reading, hashing and detiling"
                );
            }
            let [through, left, filled, short] =
                [0, 1, 2, 3].map(|i| crate::texture::UNLOCKED[i].swap(0, Ordering::Relaxed) as f64 / frames);
            if through + left + filled > 0.0 {
                tracing::info!(
                    "texture refreshes that did not wait for title memory to hold still, per frame (VICTORY_TEXTURE_NO_WAIT=1): \
                     {through:.1} read through the kernel, {left:.1} left for the next refresh (a page was not there), \
                     {filled:.1} first fillings from the pages there (VICTORY_TEXTURE_FILL=0: left empty), {short:.1} of them \
                     with less than was mapped (looked at again)"
                );
            }
            let [deferred, first] = [4, 5].map(|i| crate::texture::UNLOCKED[i].swap(0, Ordering::Relaxed) as f64 / frames);
            if deferred + first > 0.0 {
                tracing::info!(
                    "texture refreshes while title memory was remapping, per frame (VICTORY_TEXTURE_NO_WAIT=1, \
                     VICTORY_TEXTURE_FIRST_WAIT on): {deferred:.1} deferred with the staged contents kept, \
                     {first:.1} first fillings that waited for the remap to end"
                );
            }
        }
        {
            let [copies, joined] = [0, 1].map(|i| COPIES_JOINED[i].swap(0, Ordering::Relaxed) as f64 / frames);
            if copies > 0.0 {
                tracing::info!(
                    "title buffer copies recorded per frame: {copies:.0}, of them {joined:.0} continue the one before \
                     (VICTORY_JOIN_COPIES=1 makes those one copy with it: now {})",
                    if join_copies() { "on" } else { "off" }
                );
            }
        }
        // Passes over the heap's buffer views for shaders that pick them by index.
        let picked = crate::draw::HEAP_BUFFER_PASSES.swap(0, Ordering::Relaxed) as f64 / frames;
        let picked_ms =
            crate::draw::HEAP_BUFFER_MICROS.swap(0, Ordering::Relaxed) as f64 / 1e3 / frames;
        // Copies between depth textures and their colour twins, each way.
        let [twin_to_depth, twin_to_colour] =
            [2, 3].map(|i| crate::resource::TWINS[i].swap(0, Ordering::Relaxed) as f64 / frames);
        // Depth planes drawn from their twins.
        let planes = crate::resource::PLANES[0].swap(0, Ordering::Relaxed) as f64 / frames;
        // Copies in the card's memory (`crate::shadow::cards`).
        let card = crate::shadow::card_stats();
        #[cfg(feature = "diagnostics")]
        let slow = crate::watch::slow_asks();
        // Over the same frames as the counts above.
        #[cfg(feature = "diagnostics")]
        let drops = crate::pipeline::take_drops();
        if self.logged.elapsed() >= std::time::Duration::from_secs(5) {
            self.logged = std::time::Instant::now();
            tracing::info!(
                "placed texture views: {} writes of another view of the texture a slot showed (it kept the old view until the new was made)",
                crate::descriptor::host::KEPT_VIEWS.load(Ordering::Relaxed)
            );
            crate::tiles::status();
            {
                let [queued, due, away, partly, oldest] =
                    [0, 1, 2, 3, 4].map(|i| crate::draw::HEAP_TEXTURES_QUEUE[i].load(Ordering::Relaxed));
                let [same, parts, tails] =
                    [0, 1, 2].map(|i| crate::draw::HEAP_TEXTURES_PARTLY[i].load(Ordering::Relaxed));
                tracing::info!(
                    "textures picked by index, the queue: {queued} slots, {due} of them due (the oldest written {oldest} frames ago), \
                     {away} waiting for their memory, {partly} uploaded in part; since the start: {} slots found uploaded already by \
                     the draws that read them through tables, {} writes of tables' slots (due some frames later), {} slots taken out \
                     as read through a table, {parts} uploads of textures not all mapped ({tails} of them without their first page), \
                     {same} looks that found no more mapped; {} slots made stale by a newer view of other memory there, \
                     {} ranges of memory mapped, unmapped or written under texture views ({} dropped), {} slots made due by them, \
                     {} made slots found unmapped and made null; tabled_keep {}: {} slots kept back for their grace, {} of them past it",
                    crate::draw::HEAP_TEXTURES_TABLED.load(Ordering::Relaxed),
                    crate::descriptor::host::TABLED_WRITES[0].load(Ordering::Relaxed),
                    crate::descriptor::host::TABLED_WRITES[1].load(Ordering::Relaxed),
                    crate::descriptor::host::STALE[0].load(Ordering::Relaxed),
                    crate::descriptor::host::STALE[1].load(Ordering::Relaxed),
                    crate::descriptor::host::STALE[2].load(Ordering::Relaxed),
                    crate::descriptor::host::STALE[3].load(Ordering::Relaxed),
                    crate::descriptor::host::STALE[4].load(Ordering::Relaxed),
                    crate::perf::TABLED_KEEP.now_text(),
                    crate::descriptor::host::TABLED_KEEP_COUNTS[0].load(Ordering::Relaxed),
                    crate::descriptor::host::TABLED_KEEP_COUNTS[1].load(Ordering::Relaxed)
                );
            }
            if crate::watch::tells_textures() {
                let [told, views, armed, already] =
                    [0, 1, 2, 3].map(|i| crate::watch::TEXTURE_TELLS[i].load(Ordering::Relaxed));
                let [ranges, dropped, due] =
                    [0, 1, 2].map(|i| crate::descriptor::host::GUARD_TELLS[i].load(Ordering::Relaxed));
                tracing::info!(
                    "guards that tell the texture pass (VICTORY_GUARD_TELLS_TEXTURES=1), since the start: {told} title writes \
                     that opened a guard told ({views} addresses, every view of their pages; {ranges} of them under texture \
                     views, {dropped} dropped), {due} slots made due by them; {armed} texture spans guarded by the pass, \
                     {already} found guarded already"
                );
            }
            if let Some(line) = crate::titlewrite::line() {
                tracing::info!("{line}");
            }
            if crate::resource::held_only() {
                let [copies, bytes, grown, whole] = [0, 1, 2, 3].map(|i| crate::resource::HELD[i].load(Ordering::Relaxed));
                let [flipped, missed] = [0, 1].map(|i| crate::descriptor::host::FLIPPED[i].load(Ordering::Relaxed));
                tracing::info!(
                    "textures from the first level viewed (VICTORY_HELD_LEVELS=0: whole), since the start: {copies} host copies of the \
                     levels viewed alone ({} MB on the card, {} MB of title memory whole), {grown} replaced by one with more levels, \
                     {flipped} slots made from their new view after its upload had run ({missed} written again first); {} uploads left \
                     out as the host copy held those bytes (VICTORY_TEXTURE_SAME=0: made); {} MB of texture blocks free; \
                     {} looks for textures to let go, {:.2} ms each, the longest {:.1}",
                    bytes >> 20,
                    whole >> 20,
                    crate::draw::HEAP_TEXTURES_SAME.load(Ordering::Relaxed),
                    crate::pool::texture_room() >> 20,
                    crate::resource::SWEPT_US[0].load(Ordering::Relaxed),
                    crate::resource::SWEPT_US[1].load(Ordering::Relaxed) as f64
                        / 1e3
                        / crate::resource::SWEPT_US[0].load(Ordering::Relaxed).max(1) as f64,
                    crate::resource::SWEPT_US[2].load(Ordering::Relaxed) as f64 / 1e3
                );
            }
            {
                let mode = crate::watch::page_writes();
                let [writes, bytes, guarded, plain] = [0, 1, 2, 3].map(|i| crate::watch::WRITTEN[i].load(Ordering::Relaxed));
                let [kept, dropped, slots, uploaded] =
                    [0, 1, 2, 3].map(|i| crate::descriptor::host::PAGE_WRITES[i].load(Ordering::Relaxed));
                tracing::info!(
                    "writes behind the guards, since the start: {writes} DirectStorage writes into physical pages at addresses the                      title had mapped ({} MB); {guarded} guarded 64 KiB blocks of host copies lay under them ({}); {plain} reads to                      plain addresses finished ({}); {kept} ranges under texture views kept for the texture pass ({dropped} dropped);                      {slots} slots of placed textures held their bytes, {uploaded} of them uploaded before the write ({})                      (VICTORY_PAGE_WRITES: unset or guards opens the guarded blocks, 0 counts only, 1, slots, all)",
                    bytes >> 20,
                    if mode & 1 != 0 { "opened, taken again" } else { "left as they were" },
                    if mode & 4 != 0 { "told as well" } else { "counted only" },
                    if mode & 2 != 0 { "made due again" } else { "left as they were" }
                );
            }
            #[cfg(feature = "diagnostics")]
            tracing::info!(
                "write-watch askings of a millisecond or more: {:.1} a frame, {:.1} ms a frame; the longest asking {:.1} ms",
                slow[0] as f64 / frames,
                slow[1] as f64 / 1e3 / frames,
                slow[2] as f64 / 1e3
            );
            if crate::shadow::cards() {
                let per_frame = |i: usize| card[i] as f64 / frames;
                tracing::info!(
                    "host copies in the card's memory: {} copies {} MB, their bytes from before {} MB; per frame: \
                     {:.1} MB sent up in {:.0} ranges, {:.0} pieces compared on the card, {:.0} of them fetched \
                     ({:.1} MB) with {:.1} more waits for the card ({:.1} ms){}{}",
                    card[7],
                    card[8] >> 20,
                    card[9] >> 20,
                    per_frame(0) / 1e6,
                    per_frame(1),
                    per_frame(2),
                    per_frame(3),
                    per_frame(4) / 1e6,
                    per_frame(5),
                    per_frame(6) / 1e3,
                    crate::shadow::card_cap_text(),
                    crate::shadow::wc_bar_text()
                );
            }
            tracing::info!(
                "{fps:.1} fps, {ms:.1} ms/frame ({cpu:.1} preparing: copies {copy_ms:.1} ms \
                 {copy_mb:.1} MB, textures {texture_ms:.1} ms {texture_mb:.1} MB; {gpu:.1} on the \
                 GPU; {back_ms:.1} copying back {back_mb:.1} MB), {draws:.0} draws/frame, \
                 dropped {dropped:.0} without a host pipeline ({making} being made) and \
                 {indirect:.0} indirect; heap buffers {picked:.1} passes {picked_ms:.1} ms;                  texture slots written so far: {placed} placed, {objects} of objects; \
                 textures picked by index: {picked_textures} uploaded so far ({picked_mb} MB), \
                 {picked_waiting} waiting, {picked_away} passed over unmapped; depth textures with                  unordered access: {du0} made, bound as depth {du1}x, cleared as depth {du2}x,                  unordered views refused {du3}x; buffer views left null as the host would refuse them: {refused}{memo}{spread}",
                memo = {
                    // `range_memo`: ranges of copies the memo alone knew as
                    // taken whole, and their bytes not read again (nothing
                    // said with the switch off and nothing served).
                    let [ranges, bytes] = [0, 1].map(|i| crate::shadow::MEMO_SERVED[i].swap(0, Ordering::Relaxed));
                    if ranges == 0 && !crate::perf::range_memo() {
                        String::new()
                    } else {
                        format!(
                            "; copies served by the memo (VICTORY_RANGE_MEMO): {:.0} ranges {:.1} MB a frame",
                            ranges as f64 / frames,
                            bytes as f64 / 1e6 / frames
                        )
                    }
                },
                spread = crate::land::spread_line(frames),
                picked_textures = crate::draw::HEAP_TEXTURES.load(Ordering::Relaxed),
                picked_mb = crate::draw::HEAP_TEXTURE_BYTES.load(Ordering::Relaxed) >> 20,
                picked_waiting = crate::draw::HEAP_TEXTURES_WAITING.load(Ordering::Relaxed),
                picked_away = crate::draw::HEAP_TEXTURES_AWAY.load(Ordering::Relaxed),
                du0 = crate::resource::DEPTH_UNORDERED[0].load(Ordering::Relaxed),
                du1 = crate::resource::DEPTH_UNORDERED[1].load(Ordering::Relaxed),
                du2 = crate::resource::DEPTH_UNORDERED[2].load(Ordering::Relaxed),
                du3 = crate::resource::DEPTH_UNORDERED[3].load(Ordering::Relaxed),
                refused = format!(
                    "{} ({} copies made of views off their buffer's elements); depth twins: {} alive, {} depth textures left without one; twin copies per frame: {twin_to_depth:.1} into depth textures, {twin_to_colour:.1} into twins; depth planes: {planes:.1} drawn from their twins per frame, {} times not given back to a twin, {} times used before the pass",
                    crate::descriptor::host::REFUSED_VIEWS.load(Ordering::Relaxed),
                    crate::shadow::OWN_MADE.load(Ordering::Relaxed),
                    crate::resource::TWINS[0].load(Ordering::Relaxed),
                    crate::resource::TWINS[1].load(Ordering::Relaxed),
                    crate::resource::PLANES[1].load(Ordering::Relaxed),
                    crate::resource::PLANES[2].load(Ordering::Relaxed)
                ),
                making = crate::pipeline::making(),
                placed = crate::descriptor::host::PLACED_TEXTURE_SLOTS.load(Ordering::Relaxed),
                objects = crate::descriptor::host::OBJECT_TEXTURE_SLOTS.load(Ordering::Relaxed)
            );
            // The copying back's texture read-backs, on a line of their own
            // right after it (the frame line's parsers read its "copying
            // back ... MB)" as it is).
            tracing::info!("copying back, per frame: {texback}");
            // The frame line's drops by reason, over the same frames.
            if let Some(line) = drop_reasons {
                tracing::info!("{line}");
            }
            crate::pipeline::gate_line();
            {
                let [aliased, flushed, kept] = WRITTEN_AT.each_ref().map(|n| n.swap(0, Ordering::Relaxed));
                if aliased + flushed + kept != 0 {
                    tracing::info!(
                        "title writes of ours per frame (VICTORY_WRITTEN_AT): {:.1} flushed all (alias or empty), {:.1} flushed the refreshes or textures they read, {:.1} flushed none",
                        aliased as f64 / frames,
                        flushed as f64 / frames,
                        kept as f64 / frames
                    );
                }
            }
            log_memory_line();
            if prelude_shared_alloc() {
                tracing::info!(
                    "preludes, shared allocator (VICTORY_PRELUDE_SHARED_ALLOC): {} allocator resets since the start, {} preludes recorded",
                    PRELUDE_ALLOC_RESETS.load(Ordering::Relaxed),
                    PRELUDE_RECORDS.load(Ordering::Relaxed),
                );
            }
            #[cfg(feature = "diagnostics")]
            {
                let put = [0, 1, 2, 3].map(|i| crate::shadow::PUT[i].swap(0, Ordering::Relaxed) as f64 / frames);
                tracing::info!(
                    "what shaders wrote put into title memory per frame (VICTORY_EXACT_BACK): {:.0} pieces in {:.0} writes, {:.1} MB; {:.0} pieces joined over gaps",
                    put[0],
                    put[1],
                    put[2] / 1e6,
                    put[3]
                );
                traffic::line(self.copy_stats_frames as f64);
                crate::copystat::log(std::mem::take(&mut self.copy_stats_frames) as f64);
                for (why, n) in drops.iter().take(40) {
                    tracing::info!(
                        "dropped {:.1}/frame without a host pipeline: {why}",
                        *n as f64 / frames
                    );
                }
            }
        }
        if self.caption.is_none() {
            // The window's own text, read without a message.
            let mut buffer = vec![0u16; 512];
            // SAFETY: a window handle and a buffer of that length.
            let n = unsafe { InternalGetWindowText(hwnd, &mut buffer) };
            buffer.truncate(n.max(0) as usize);
            self.caption = Some(buffer);
        }
        let Some(caption) = &self.caption else { return };
        let text = format!(" | VIctory {fps:.0} fps {ms:.1} ms/frame {draws:.0} draws/frame");
        let mut text: Vec<u16> = caption.iter().copied().chain(text.encode_utf16()).collect();
        text.push(0);
        // Setting the text waits for the window's thread (a title thread,
        // which may not pump for a while), so a thread of ours does it and
        // presenting never waits; it takes the newest text when free.
        static PENDING: Mutex<Option<(usize, Vec<u16>)>> = Mutex::new(None);
        static SETTER: std::sync::Once = std::sync::Once::new();
        *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = Some((hwnd.0 as usize, text));
        SETTER.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("victory-caption".into())
                .spawn(|| {
                    loop {
                        let next = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take();
                        match next {
                            // SAFETY: a window handle and a NUL-terminated text.
                            Some((hwnd, text)) => unsafe {
                                let _ = SetWindowTextW(HWND(hwnd as *mut _), PCWSTR(text.as_ptr()));
                            },
                            None => std::thread::sleep(std::time::Duration::from_millis(100)),
                        }
                    }
                });
        });
    }
}

impl Host {
    /// Shows `texture`, which is in `state` (a host state) and stays in it,
    /// as frame `frame` (saved if captures are on). `None` if nothing was
    /// shown; else, in diagnostics builds, whether the frame was black.
    #[allow(dead_code)]
    pub(crate) fn present(&self, texture: &ID3D12Resource, state: u32, frame: u64) -> Option<bool> {
        self.present_planes(texture, state, None, frame)
    }

    /// Shows `texture`, optionally alpha-compositing a second `overlay` plane
    /// over it (Series S two-plane presentation), and returns them to their states.
    pub(crate) fn present_planes(
        &self,
        texture: &ID3D12Resource,
        state: u32,
        overlay: Option<(&ID3D12Resource, u32)>,
        frame: u64,
    ) -> Option<bool> {
        // SAFETY: a live resource.
        let desc = unsafe { texture.GetDesc() };
        let planes = overlay.and_then(|(over, over_state)| {
            // SAFETY: a live overlay resource.
            let over_desc = unsafe { over.GetDesc() };
            Some((
                over,
                D3D12_RESOURCE_STATES(over_state as i32),
                crate::compose::view(&desc)?,
                crate::compose::view(&over_desc)?,
            ))
        });
        let format = if planes.is_some() {
            DXGI_FORMAT_R8G8B8A8_UNORM
        } else {
            let Some(format) = swap_format(desc.Format) else {
                tracing::warn!(format = desc.Format.0, "cannot present this format");
                return None;
            };
            format
        };
        let (width, height) = (desc.Width as u32, desc.Height);
        let mut presenter = self.presenter.lock().unwrap_or_else(|e| e.into_inner());
        if presenter.is_none() {
            *presenter = match self.presenter(width, height, format) {
                Ok(p) => Some(p),
                Err(e) => {
                    tracing::warn!(error = %e, "no swap chain");
                    return None;
                }
            };
        }
        let state_u32 = state;
        let p = presenter.as_mut()?;
        if planes.is_some() && p.composer.is_none() {
            match crate::compose::Composer::new(self, format) {
                Ok(c) => p.composer = Some(c),
                Err(e) => {
                    tracing::warn!(error = %e, "two-plane composer not made; showing base plane only");
                    drop(presenter);
                    return self.present_planes(texture, state_u32, None, frame);
                }
            }
        }
        if (p.width, p.height, p.format) != (width, height, format) {
            // Presents sent ahead hold back buffers until they have run.
            settle_now(WHY_SYNC);
            crate::streamline::resizing();
            // SAFETY: no back buffer is held; every submission was waited for.
            let resized = unsafe {
                p.swap_chain
                    .ResizeBuffers(swap_buffers(), width, height, format, DXGI_SWAP_CHAIN_FLAG(0))
            };
            match resized {
                Ok(()) => {
                    if p.format != format {
                        p.composer = None;
                    }
                    (p.width, p.height, p.format) = (width, height, format);
                    tracing::info!(
                        width,
                        height,
                        format = format.0,
                        frame,
                        "the swap chain's buffers were made again for another size or format"
                    );
                    self.log_video_memory("right after the swap chain's buffers were made again");
                }
                Err(e) => {
                    tracing::warn!(error = %e, width, height, "swap chain not resized");
                    return None;
                }
            }
        }
        if planes.is_some() && p.composer.is_none() {
            match crate::compose::Composer::new(self, format) {
                Ok(c) => p.composer = Some(c),
                Err(e) => {
                    tracing::warn!(error = %e, "two-plane composer not made after resize; showing base plane only");
                    drop(presenter);
                    return self.present_planes(texture, state_u32, None, frame);
                }
            }
        }
        let state = D3D12_RESOURCE_STATES(state_u32 as i32);
        // SAFETY: our swap chain, list and live source texture(s).
        unsafe {
            let index = p.swap_chain.GetCurrentBackBufferIndex();
            let Ok(back) = p.swap_chain.GetBuffer::<ID3D12Resource>(index) else {
                return None;
            };
            // Sent ahead ([`late_free_present`]) unless the frame is to be
            // read back at once (a saved or listed frame): then a list of
            // its own, one whose last flight has finished or a new one.
            #[cfg(feature = "diagnostics")]
            let grab_due = crate::grab::due(frame);
            #[cfg(feature = "diagnostics")]
            let read_now = crate::capture::wanted(frame) || crate::capture::listed(frame) || grab_due;
            #[cfg(not(feature = "diagnostics"))]
            let read_now = false;
            // With the drain (`VICTORY_PRESENT_DRAIN`, [`drain`]): the old
            // way, so this present settles every flight in the air before
            // the next frame's first submission (trustno1-coder/VIctory-NVIDIA#2185).
            let drained = late_free_present() && drain::on();
            let slot = if late_free_present() && !read_now && !drained {
                let finished = FINISHED.load(Ordering::Acquire);
                p.ahead.iter().position(|(_, flown)| *flown <= finished).or_else(|| {
                    let list = self.new_list().ok()?;
                    list.close();
                    p.ahead.push((list, 0));
                    Some(p.ahead.len() - 1)
                })
            } else {
                None
            };
            let copy = match slot {
                Some(i) => &p.ahead[i].0,
                None => &p.copy,
            };
            copy.reset();
            copy.keep(texture);
            let list = &copy.list;
            let mut converted: Option<(ID3D12Resource, u32)> = None;
            let composed = if let Some((over, over_state, base_fmt, over_fmt)) = planes {
                copy.keep(over);
                if let Some(composer) = p.composer.as_mut() {
                    let mut pre = Vec::with_capacity(3);
                    if state != D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE {
                        pre.push(transition(texture, state, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE));
                    }
                    if over_state != D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE {
                        pre.push(transition(over, over_state, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE));
                    }
                    pre.push(transition(&back, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET));
                    list.ResourceBarrier(&pre);
                    let compose_slot = slot.map_or(0, |i| i + 1);
                    if let Err(err) = composer.record(
                        self,
                        compose_slot,
                        list,
                        [(texture, base_fmt), (over, over_fmt)],
                        &back,
                        (width, height),
                    ) {
                        copy.close();
                        drop(back);
                        drop(presenter);
                        tracing::warn!(%err, "could not record display composite; presenting the base plane");
                        return self.present_planes(texture, state_u32, None, frame);
                    }
                    static ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                    if !ONCE.swap(true, Ordering::Relaxed) {
                        tracing::info!(
                            frame,
                            width,
                            height,
                            base_format = base_fmt.0,
                            overlay_format = over_fmt.0,
                            "display output: compositing two planes (overlay active)"
                        );
                    }
                    // Frame generation's UI tag: the interface plane at the back
                    // buffer's size (and straight alpha), VICTORY_FRAMEGEN_UI.
                    if let Some(straight) = crate::streamline::ui_convert()
                        && let Some(dst) = crate::streamline::ui_plane([width, height], frame)
                    {
                        copy.keep(&dst);
                        list.ResourceBarrier(&[transition(
                            &dst,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                            D3D12_RESOURCE_STATE_RENDER_TARGET,
                        )]);
                        let done = composer.record_convert(
                            self,
                            compose_slot,
                            list,
                            (over, over_fmt),
                            &dst,
                            straight,
                            (width, height),
                        );
                        list.ResourceBarrier(&[transition(
                            &dst,
                            D3D12_RESOURCE_STATE_RENDER_TARGET,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        )]);
                        match done {
                            Ok(()) => converted = Some((dst, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0 as u32)),
                            Err(e) => tracing::warn!(error = %e, "interface plane conversion failed; tagging it as it is"),
                        }
                    }
                    let mut post = Vec::with_capacity(3);
                    if state != D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE {
                        post.push(transition(texture, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, state));
                    }
                    if over_state != D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE {
                        post.push(transition(over, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, over_state));
                    }
                    post.push(transition(
                        &back,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    ));
                    list.ResourceBarrier(&post);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if !composed {
                let mut pre = Vec::with_capacity(2);
                if state != D3D12_RESOURCE_STATE_COPY_SOURCE {
                    pre.push(transition(texture, state, D3D12_RESOURCE_STATE_COPY_SOURCE));
                }
                pre.push(transition(
                    &back,
                    D3D12_RESOURCE_STATE_PRESENT,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                ));
                list.ResourceBarrier(&pre);
                list.CopyResource(&back, texture);
            }
            #[cfg(feature = "diagnostics")]
            let capture = (crate::capture::wanted(frame) || grab_due)
                .then(|| {
                    if composed {
                        list.ResourceBarrier(&[transition(
                            &back,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                        )]);
                        let res = crate::capture::read_back(&self.device, list, &back);
                        list.ResourceBarrier(&[transition(
                            &back,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                        )]);
                        res
                    } else {
                        crate::capture::read_back(&self.device, list, texture)
                    }
                })
                .flatten();
            #[cfg(feature = "diagnostics")]
            let probe = if slot.is_some() || composed || drained {
                None
            } else {
                crate::capture::probe(&self.device, list, texture)
            };
            #[cfg(feature = "diagnostics")]
            let watched = if composed {
                None
            } else {
                crate::popwatch::take(&self.device, list, texture)
            };
            #[cfg(feature = "diagnostics")]
            p.panel.draw(self, copy, &back, (width, height), format);
            #[cfg(not(feature = "diagnostics"))]
            let _ = frame;
            if composed {
                list.ResourceBarrier(&[transition(
                    &back,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_PRESENT,
                )]);
            } else {
                let mut post = Vec::with_capacity(2);
                if state != D3D12_RESOURCE_STATE_COPY_SOURCE {
                    post.push(transition(texture, D3D12_RESOURCE_STATE_COPY_SOURCE, state));
                }
                post.push(transition(
                    &back,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_PRESENT,
                ));
                list.ResourceBarrier(&post);
            }
            copy.close();
            // The mod menu in the frame (`VICTORY_MENU_FRAME=1`, shown): a list
            // of its own, recorded here and run right behind the copy list, the
            // same way. Off or hidden: one load, nothing else.
            let menu = if modmenu::frame::shown() { p.menu.record(self, &back, format, (width, height)) } else { None };
            let flown = match slot {
                Some(i) => {
                    let (flown, mut mark) = self.execute_own_marked(copy);
                    p.ahead[i].1 = flown;
                    if let Some(m) = menu {
                        let began = std::time::Instant::now();
                        if flown != 0 {
                            let (menu_flown, menu_mark) = self.execute_own_marked(p.menu.list(m));
                            p.menu.flew(m, menu_flown);
                            if menu_flown != 0 {
                                mark = menu_mark;
                            }
                        } else {
                            self.execute(&[p.menu.list(m)]);
                        }
                        p.menu.add_cpu(began);
                    }
                    if flown != 0 {
                        drain::sent_ahead(frame, mark);
                        // Recorded here, before the host's present and frame
                        // generation.
                        crate::throttle::sent(frame, mark);
                    }
                    flown
                }
                None if drained => {
                    // Settled first (`submit`, not sent ahead), then run and
                    // waited for: the drain's wait.
                    let in_air = line().lists;
                    drain::at_present(in_air, || {
                        self.execute(&[copy]);
                        if let Some(m) = menu {
                            self.execute(&[p.menu.list(m)]);
                        }
                    });
                    0
                }
                None => {
                    self.execute(&[copy]);
                    if let Some(m) = menu {
                        self.execute(&[p.menu.list(m)]);
                    }
                    0
                }
            };
            if flown == 0 {
                crate::throttle::sent(frame, line_mark());
            }
            if !drained {
                drain::presented();
            }
            #[cfg(feature = "diagnostics")]
            if let Some(taken) = watched {
                crate::popwatch::sent(taken, flown, frame);
            }
            #[cfg(not(feature = "diagnostics"))]
            let _ = flown;
            #[cfg(feature = "diagnostics")]
            // `capture_frames` (`grab`): the readback of the composed image (or
            // the title's frame), taken before the copy to the back buffer
            // and before our panel is drawn; never the screen.
            match capture {
                Some((buffer, footprint)) => {
                    if crate::capture::wanted(frame) {
                        crate::capture::save_read_back(frame, &buffer, &footprint);
                    }
                    if grab_due {
                        crate::grab::deliver(frame, &buffer, &footprint, composed);
                    }
                }
                None if grab_due => crate::grab::fail("the frame could not be read back".into()),
                None => {}
            }
            #[cfg(feature = "diagnostics")]
            crate::replay::record::present(texture, state);
            let mut showing = crate::timeline::span("the host's Present");
            // Frame generation: the frame's markers, constants and tags.
            let presenting = crate::streamline::present_begins(
                frame,
                crate::streamline::Planes {
                    base: (texture, state_u32),
                    overlay: converted.as_ref().map(|(r, st)| (r, *st)).or(overlay.filter(|_| composed)),
                    size: [width, height],
                },
            );
            let called = crate::streamline::present_called(&presenting);
            crate::frame::before_present();
            let presented = p.swap_chain.Present(0, DXGI_PRESENT(0));
            // `VICTORY_WINDOW=background`: occluded presents counted (`background`).
            crate::background::presented(presented);
            crate::picture::swap_chain(p.width, p.height);
            crate::streamline::present_returned(called);
            crate::streamline::present_ends(presenting);
            showing.next("the frame meter");
            #[cfg(feature = "diagnostics")]
            p.panel.frame(p.meter.line_due());
            p.meter.frame(p.hwnd);
            showing.end();
            self.start_title_stock();
            #[cfg(feature = "diagnostics")]
            return Some(probe.is_some_and(|b| crate::capture::black(&b)));
            #[cfg(not(feature = "diagnostics"))]
            Some(false)
        }
    }

    /// Lets the swap chain and what presents with it go, once everything
    /// sent has run (`victory upscaler-check`: before Streamline is shut
    /// down; nothing presents afterwards).
    pub(crate) fn drop_presenter(&self) {
        settle_now(WHY_SYNC);
        *self.presenter.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn presenter(
        &self,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    ) -> windows::core::Result<Presenter> {
        let hwnd = match title_window() {
            Some(hwnd) => hwnd,
            None => window(width, height)?,
        };
        self.log_video_memory("right before the swap chain is made");
        // SAFETY: plain object creation for our window.
        unsafe {
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let buffers = swap_buffers();
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: buffers,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                ..Default::default()
            };
            // With frame generation, through Streamline's factory proxy and
            // on its queue proxy: the swap chain is its proxy.
            let proxied = crate::streamline::swap_chain_factory(&factory).map(|(proxy, queue)| {
                proxy
                    .CreateSwapChainForHwnd(&queue, hwnd, &desc, None, None)
                    .and_then(|s| s.cast::<IDXGISwapChain3>())
            });
            let swap_chain = match proxied {
                Some(Ok(swap_chain)) => {
                    crate::streamline::swap_chain_made(true, None);
                    // Frame generation must be off across a change between
                    // windowed and full screen (Streamline's guide, 12.0):
                    // the system's own Alt+Enter is not taken for this window.
                    if let Ok(parent) = swap_chain.GetParent::<IDXGIFactory1>() {
                        let _ = parent.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);
                    }
                    swap_chain
                }
                Some(Err(e)) => {
                    crate::streamline::swap_chain_made(false, Some(&e));
                    factory.CreateSwapChainForHwnd(&self.queue, hwnd, &desc, None, None)?.cast::<IDXGISwapChain3>()?
                }
                // (`VICTORY_STREAMLINE_PRESENT=1`, DLSS without frame
                // generation: Streamline's proxy of it, for its present hook.)
                None => crate::streamline::present_hooked(
                    factory.CreateSwapChainForHwnd(&self.queue, hwnd, &desc, None, None)?.cast::<IDXGISwapChain3>()?,
                ),
            };
            let copy = self.new_list()?;
            copy.close();
            tracing::info!(buffers, width, height, format = format.0, "presenting to a window");
            self.log_video_memory("right after the swap chain is made");
            Ok(Presenter {
                swap_chain,
                width,
                height,
                format,
                copy,
                ahead: Vec::new(),
                hwnd,
                meter: Meter::new(),
                composer: None,
                menu: modmenu::frame::drawer::Drawer::new(),
                #[cfg(feature = "diagnostics")]
                panel: panel::Panel::new(),
            })
        }
    }
}

/// A visible top-level window of this process: the one the title made, if
/// it made one.
fn title_window() -> Option<HWND> {
    extern "system" fn visit(hwnd: HWND, found: LPARAM) -> windows::core::BOOL {
        let mut process = 0;
        // SAFETY: a window handle from the enumeration; `found` is ours.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut process));
            if process == windows::Win32::System::Threading::GetCurrentProcessId()
                && IsWindowVisible(hwnd).as_bool()
            {
                *(found.0 as *mut Option<HWND>) = Some(hwnd);
                return false.into();
            }
        }
        true.into()
    }
    let mut found: Option<HWND> = None;
    // SAFETY: the callback only writes `found`, which outlives the call.
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&raw mut found as isize)) };
    found
}

/// `state` without the bits the host texture's flags forbid: the console
/// lets the title name states its own resources allow (unordered access on
/// a depth target, whose host copy cannot have both).
pub(crate) fn legal_state(texture: &ID3D12Resource, state: u32) -> u32 {
    // SAFETY: a plain query.
    legal_for(unsafe { texture.GetDesc() }.Flags.0 as u32, state)
}

/// [`legal_state`] for a texture with resource flags `flags`.
pub(crate) fn legal_for(flags: u32, state: u32) -> u32 {
    // (flag, set or clear forbids, state bits): render target, unordered
    // access, depth, denied shader resource.
    const FORBIDDEN: [(u32, bool, u32); 4] = [
        (0x1, false, 0x4),
        (0x4, false, 0x8),
        (0x2, false, 0x10 | 0x20),
        (0x8, true, 0x40 | 0x80),
    ];
    let state = FORBIDDEN
        .iter()
        .filter(|&&(flag, deny, _)| (flags & flag != 0) == deny)
        .fold(state, |s, &(_, _, bits)| s & !bits);
    write_alone(state)
}

/// The host's write states: render target, unordered access, depth write,
/// copy destination and resolve destination.
const WRITE_STATES: [u32; 5] = [0x4, 0x8, 0x10, 0x400, 0x1000];

/// A write state combined with other bits, as the console allows (its
/// barriers accept copy source with copy destination, for copies inside one
/// subresource) and the host does not: on the PC a write state has to stand
/// alone (public D3D12 docs, D3D12_RESOURCE_STATES: "write states" cannot
/// be combined). Counted and said once whatever the switch; with
/// `VICTORY_STATE_WRITE_ALONE=1` the write state alone is kept (our copies
/// and draws move the texture to the state each use needs anyway). Off by
/// default: the host gets the combination as before.
fn write_alone(state: u32) -> u32 {
    write_alone_with(state, write_alone_on())
}

fn write_alone_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_STATE_WRITE_ALONE").is_some_and(|v| v == "1"))
}

/// Combined write states seen so far (see [`write_alone`]).
pub(crate) static WRITE_COMBINED_STATES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn write_alone_with(state: u32, on: bool) -> u32 {
    let Some(&write) = WRITE_STATES.iter().find(|&&w| state & w != 0) else {
        return state;
    };
    if state == write {
        return state;
    }
    if WRITE_COMBINED_STATES.fetch_add(1, Ordering::Relaxed) == 0 {
        tracing::warn!(
            state = format_args!("{state:#x}"),
            kept = format_args!("{:#x}", if on { write } else { state }),
            "a write state combined with others (allowed on the console, not on the host); VICTORY_STATE_WRITE_ALONE=1 keeps the write state alone"
        );
    }
    if on { write } else { state }
}

impl Host {
    /// The card's memory as the system accounts it to this process, in
    /// bytes: the budget and the use of the card's own memory, then of the
    /// PC's memory shared with the card (where the system moves what does
    /// not fit on the card).
    pub(crate) fn video_memory(&self) -> Option<[u64; 4]> {
        let adapter = self.adapter.as_ref()?;
        let mut own = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let mut shared = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: plain queries that fill our structures.
        unsafe {
            adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut own)
                .ok()?;
            adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut shared)
                .ok()?;
        }
        // The card's budget moved by 256 MB or more since the last look:
        // said at once, with what was in use at the last look, so the log
        // has the moment. (It fell from 11,242 MB to some 10,300 MB with
        // the first world frame in runs 179 to 185, and the memory line,
        // seconds later, was the first to show it. We reserve nothing
        // and make the swap chain once, at the start.)
        // With `VICTORY_SHARED_BUDGET_MB` the shared budget is the lower of it and the system's.
        shared.Budget = crate::shared::capped(shared.Budget, crate::shared::cap());
        crate::shared::store(shared.Budget, shared.CurrentUsage);
        static LAST: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];
        let now = [own.Budget, own.CurrentUsage, shared.CurrentUsage];
        let last = [0, 1, 2].map(|i| LAST[i].swap(now[i], Ordering::Relaxed));
        if last[0] != 0 && last[0].abs_diff(own.Budget) >= (256u64 << 20) {
            tracing::info!(
                "the system changed the budget of the card's memory from {} MB to {} MB (frame {}); at the last look {} MB of the card's and {} MB of the PC's shared memory were in use",
                last[0] >> 20,
                own.Budget >> 20,
                crate::frame::current(),
                last[1] >> 20,
                last[2] >> 20
            );
            self.log_video_memory("right after that change");
        }
        Some([own.Budget, own.CurrentUsage, shared.Budget, shared.CurrentUsage])
    }

    /// Both of the system's memory groups for this process, in bytes: for
    /// the card's own memory and then for the PC's memory shared with the
    /// card, the budget, the use, what could still be reserved and what
    /// is reserved (the layer reserves none).
    pub(crate) fn video_memory_groups(&self) -> Option<[[u64; 4]; 2]> {
        let adapter = self.adapter.as_ref()?;
        let mut own = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let mut shared = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: plain queries that fill our structures.
        unsafe {
            adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut own)
                .ok()?;
            adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut shared)
                .ok()?;
        }
        shared.Budget = crate::shared::capped(shared.Budget, crate::shared::cap());
        let all = |m: &DXGI_QUERY_VIDEO_MEMORY_INFO| {
            [m.Budget, m.CurrentUsage, m.AvailableForReservation, m.CurrentReservation]
        };
        Some([all(&own), all(&shared)])
    }

    /// Logs [`Self::video_memory_groups`], with `when` it is said.
    pub(crate) fn log_video_memory(&self, when: &str) {
        let Some([own, shared]) = self.video_memory_groups() else {
            return;
        };
        tracing::info!(
            "video memory as the system counts it, {}: the card's own: budget {} MB, in use {} MB, {} MB could still be reserved, {} MB reserved; the PC's shared with the card: budget {} MB, in use {} MB, {} MB could still be reserved, {} MB reserved (the layer reserves none)",
            when,
            own[0] >> 20,
            own[1] >> 20,
            own[2] >> 20,
            own[3] >> 20,
            shared[0] >> 20,
            shared[1] >> 20,
            shared[2] >> 20,
            shared[3] >> 20
        );
    }

    /// A buffer to fetch `total` bytes into: the usual size (16 MiB steps)
    /// while the PC has room, smaller ones when host memory pressure is on or
    /// the system turns it down, and one more try of the least after a
    /// moment (the card retires what it holds meanwhile). `None` only when
    /// not even the least fits: the caller skips the fetch
    /// (`crate::fetchmem::skipped`). The buffer, its mapping and its size.
    fn fetch_buffer(&self, total: u64) -> Option<(ID3D12Resource, usize, u64)> {
        crate::fetchmem::buffer(
            total,
            crate::residency::pressured(),
            |size| self.shared_buffer(size),
            || std::thread::sleep(std::time::Duration::from_millis(5)),
        )
        .map(|((buffer, data), size)| (buffer, data as usize, size))
    }

    /// A buffer in system memory that the CPU maps (write-back, so reading
    /// it is fast too) and shaders read and write: for host copies of title
    /// memory that shaders write, which upload memory cannot be. Starts in
    /// the common state (buffers move out of it implicitly).
    #[track_caller]
    pub(crate) fn shared_buffer(&self, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
        use crate::oomrec::{Retry, Stage, Staged};
        let caller = std::panic::Location::caller();
        crate::bufpool::made(caller, "shared");
        // (`entry_burst`: the residency waits' lines name this caller.)
        let _for = entry_burst::making_for(caller);
        if self.shared_backed_off(size) {
            let record = self.alloc_failed("shared buffer", SHARED_HEAP, size, Staged::ours(Stage::RefusedBackoff));
            self.alloc_finished(record, None, Retry::NotTried);
            return None;
        }
        let first = match self.shared_buffer_once(size) {
            Ok(pair) => {
                crate::shared::forgiven(size);
                crate::othercount::made(&self.device, &pair.0, caller, size);
                return Some(pair);
            }
            Err(first) => first,
        };
        // The record's first snapshot is taken here, before any trim or retry.
        let record = self.alloc_failed("shared buffer", SHARED_HEAP, size, first);
        if first.is_oom() || first.stage == Stage::RefusedCap {
            crate::residency::allocation_error(&windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY));
            // Give back what is idle, free what landed, try again.
            let mut again = None;
            if self.recover_shared("shared buffer", size, record, || match self.shared_buffer_once(size) {
                Ok(pair) => {
                    again = Some(pair);
                    Ok(())
                }
                Err(st) => Err(st),
            }) {
                crate::shared::forgiven(size);
                if let Some((buffer, _)) = &again {
                    crate::othercount::made(&self.device, buffer, caller, size);
                }
                return again;
            }
            crate::shared::refused(size);
            return None;
        }
        self.alloc_finished(record, None, Retry::NotTried);
        tracing::warn!(error = %first.error(), size, "no shared buffer");
        None
    }

    fn shared_buffer_once(&self, size: u64) -> Result<(ID3D12Resource, *mut u8), crate::oomrec::Staged> {
        use crate::oomrec::{Stage, Staged};
        let _timed = crate::winaudit::creating();
        if self.simulated_full(size) {
            return Err(Staged::ours(Stage::RefusedCap));
        }
        let buffer = self
            .create_shared_buffer(size)
            .map_err(|e| Staged::driver(if e.code().is_ok() { Stage::CreateNoObject } else { Stage::Create }, &e))?;
        resident(&self.device, &buffer).map_err(|e| Staged::driver(Stage::MakeResident, &e))?;
        mapped(&self.device).map_err(|e| Staged::driver(Stage::MappedWait, &e))?;
        let pair = self.map_shared_buffer(buffer).map_err(|e| Staged::driver(Stage::Map, &e))?;
        crate::shared::made(size);
        crate::shared::CREATES.fetch_add(1, Ordering::Relaxed);
        Ok(pair)
    }

    /// Starts the allocation-failure record (see `oomrec`): the limiter decides, and
    /// when a full record is due the first snapshot is taken now. Only called on a failure.
    fn alloc_failed(
        &self,
        what: &'static str,
        heap: &'static str,
        size: u64,
        first: crate::oomrec::Staged,
    ) -> Option<crate::oomrec::Pending> {
        use crate::oomrec::Removed;
        let n = crate::oomrec::gate(first.stage)?;
        let before = crate::oomrec::take(Some(self));
        let removed = if first.stage.ours() {
            Removed::NotAsked
        } else {
            // SAFETY: a plain query.
            match unsafe { self.device.GetDeviceRemovedReason() } {
                Ok(()) => Removed::Alive,
                Err(e) => Removed::Gone(e.code().0),
            }
        };
        Some(crate::oomrec::Pending { n, what, heap, size, frame: crate::frame::current(), first, removed, before })
    }

    /// Ends the record: a second snapshot if the retry also failed, then the line.
    fn alloc_finished(&self, record: Option<crate::oomrec::Pending>, trimmed: Option<[u64; 4]>, retry: crate::oomrec::Retry) {
        let Some(record) = record else { return };
        let after = matches!(retry, crate::oomrec::Retry::Failed { .. }).then(|| crate::oomrec::take(Some(self)));
        crate::oomrec::emit(&record.into_record(trimmed, retry, after));
        // `VICTORY_OTHER_COUNT=1`: who holds the non-local memory just now.
        if let Some(line) = crate::othercount::line(self.video_memory_raw()[1].map(|m| m[1])) {
            tracing::info!("{line}");
        }
    }

    /// (budget, in use) of the card's own memory and of the PC's shared with it, each read on its
    /// own and not capped, for the record. Changes no counter. `None` where the call failed.
    pub(crate) fn video_memory_raw(&self) -> [Option<[u64; 2]>; 2] {
        let Some(adapter) = self.adapter.as_ref() else { return [None, None] };
        let ask = |group| {
            let mut m = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            // SAFETY: a plain query that fills our structure.
            unsafe { adapter.QueryVideoMemoryInfo(0, group, &mut m) }.ok().map(|()| [m.Budget, m.CurrentUsage])
        };
        [ask(DXGI_MEMORY_SEGMENT_GROUP_LOCAL), ask(DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL)]
    }

    /// Whether a request for `size` bytes just failed, nothing was freed since,
    /// and the system's numbers show no room: it is not tried (the caller gets
    /// None as after a failed retry, without another call into the driver).
    fn shared_backed_off(&self, size: u64) -> bool {
        let (mut budget, mut used, stale) = crate::shared::cached();
        if stale && self.video_memory().is_some() {
            (budget, used, _) = crate::shared::cached();
        }
        let room = budget == 0 || crate::shared::fits(budget, used, size, 0);
        if crate::shared::backed_off(size, room) {
            crate::shared::WAITS.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        false
    }

    /// With `VICTORY_SHARED_BUDGET_MB`: whether `size` more bytes go past the
    /// capped budget (the system's use read afresh), as they would on the PC
    /// with that much, where the allocation fails with E_OUTOFMEMORY.
    fn simulated_full(&self, size: u64) -> bool {
        if !crate::shared::hard() {
            return false;
        }
        self.video_memory().is_some_and(|[_, _, budget, used]| used.saturating_add(size) > budget)
    }

    /// The PC's shared memory has run out for `size` bytes: everything idle is
    /// given back (title stock, upload pools, spare scratch, windows nothing
    /// holds), what finished is freed, and `retry` is tried, again after short
    /// waits for submissions to land (at most 8 waits of 16 ms, and only if the
    /// last such wait failed more than 200 ms ago). Says so in a counted line.
    /// Returns whether `retry` made it.
    fn recover_shared(
        &self,
        what: &str,
        size: u64,
        record: Option<crate::oomrec::Pending>,
        mut retry: impl FnMut() -> Result<(), crate::oomrec::Staged>,
    ) -> bool {
        use crate::oomrec::Retry;
        static LAST_FAILED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let count = crate::shared::FULL.fetch_add(1, Ordering::Relaxed) + 1;
        let first = record.as_ref().map(|r| r.first);
        let (mut steps, mut tries, mut last) = ([0u64; 4], 1u32, first);
        let mut freed = self.trim_shared_steps(u64::MAX, None, crate::residency::last_ditch_frames(), &mut steps);
        let mut ok = match retry() {
            Ok(()) => true,
            Err(st) => {
                last = Some(st);
                false
            }
        };
        let patient = coarse_ms() >= LAST_FAILED.load(Ordering::Relaxed).saturating_add(200);
        if !ok && patient {
            for _ in 0..8 {
                std::thread::sleep(std::time::Duration::from_millis(16));
                freed += self.trim_shared_steps(u64::MAX, None, crate::residency::last_ditch_frames(), &mut steps);
                tries += 1;
                match retry() {
                    Ok(()) => {
                        ok = true;
                        break;
                    }
                    Err(st) => last = Some(st),
                }
            }
            if !ok {
                LAST_FAILED.store(coarse_ms().max(1), Ordering::Relaxed);
            }
        }
        if count <= 50 || count % 100 == 0 {
            // (-1: unknown; the window table busy.)
            let (physical, commit) = crate::residency::memory_status()
                .map_or((-1, -1), |m| ((m.ullAvailPhys >> 20) as i64, (m.ullAvailPageFile >> 20) as i64));
            let (windows, window_mb) =
                crate::shadow::windows_try().map_or((-1, -1), |(n, b)| (n as i64, (b >> 20) as i64));
            let low = crate::residency::low_ram_counts();
            tracing::warn!(
                count,
                size,
                what,
                frame = crate::frame::current(),
                physical_free_mb = physical,
                commit_left_mb = commit,
                windows,
                window_mb,
                texture_copies = crate::resource::KINDS[0].load(Ordering::Relaxed),
                texture_copy_mb = crate::resource::KINDS[1].load(Ordering::Relaxed) >> 20,
                shedding = crate::residency::shedding(),
                windows_shed = low[crate::residency::WINDOWS_SHED],
                draws_without_window = low[crate::residency::DRAWS_SKIPPED],
                "shared memory full: trimmed {} MB, retry {}",
                freed >> 20,
                if ok { "ok" } else { "failed" }
            );
        }
        let state = match (ok, last) {
            (true, _) => Retry::Ok { tries },
            (false, Some(last)) => Retry::Failed { tries, last },
            (false, None) => Retry::NotTried,
        };
        self.alloc_finished(record, Some(steps), state);
        ok
    }

    /// Whether `size` more bytes fit in the PC's shared budget with the reserve
    /// (`VICTORY_SHARED_RESERVE_MB`, 512) kept free; from a look at most 250 ms
    /// old plus what we made since.
    pub(crate) fn shared_room(&self, size: u64) -> bool {
        let (mut budget, mut used, stale) = crate::shared::cached();
        if stale && self.video_memory().is_some() {
            (budget, used, _) = crate::shared::cached();
        }
        budget == 0 || crate::shared::fits(budget, used, size, crate::shared::reserve())
    }

    /// [`Self::shared_room`] for `size` bytes about to be made; when short, the
    /// pressure trims run first (at most one run in 100 ms; `windows` is the
    /// caller's way to let go windows when it holds their table). The
    /// allocation is tried whatever comes of it.
    pub(crate) fn ensure_shared_room(&self, size: u64, windows: Option<&mut dyn FnMut() -> u64>) {
        if self.shared_room(size) {
            return;
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let now = coarse_ms();
        if now < NEXT.load(Ordering::Relaxed) {
            return;
        }
        NEXT.store(now + 100, Ordering::Relaxed);
        let (budget, used, _) = crate::shared::cached();
        let need = size.saturating_add(crate::shared::reserve()).saturating_sub(budget.saturating_sub(used)).max(size);
        let freed = self.trim_shared(need, windows);
        self.video_memory();
        tracing::debug!(size, need_mb = need >> 20, freed_mb = freed >> 20, "shared memory short: trimmed");
    }

    /// Gives shared memory back in [`crate::shared::ORDER`] until `need` bytes
    /// are let go; what was let go is freed once what finished has landed
    /// ([`bury_now`]). Returns the bytes.
    pub(crate) fn trim_shared(&self, need: u64, windows: Option<&mut dyn FnMut() -> u64>) -> u64 {
        self.trim_shared_steps(need, windows, crate::residency::room_frames(), &mut [0; 4])
    }

    /// [`Self::trim_shared`], adding what each step gave back to `steps` (in [`crate::shared::ORDER`]);
    /// without `windows`, windows idle for `frames` frames go
    /// ([`crate::residency::room_frames`], or [`crate::residency::last_ditch_frames`] after a failure).
    fn trim_shared_steps(
        &self,
        need: u64,
        windows: Option<&mut dyn FnMut() -> u64>,
        frames: u64,
        steps: &mut [u64; 4],
    ) -> u64 {
        use crate::shared::Step;
        let mut windows = windows;
        // Empty heaps of title buffers' copies first (nothing without
        // `VICTORY_TITLE_BUFFER_HEAPS`).
        let heaps = crate::bufferheaps::trim_for_room();
        let (freed, _) = crate::shared::trim(
            need.saturating_sub(heaps),
            |step| {
                let (index, gave) = match step {
                    Step::TitleStock => (0, self.drop_title_stock()),
                    Step::UploadPool => (1, trim_upload_all()),
                    Step::ScratchSpare => (2, trim_spare_to(scratch_floor())),
                    Step::Windows => (
                        3,
                        match windows.as_mut() {
                            Some(f) => f(),
                            None => crate::shadow::let_go_for_room_after(None, frames),
                        },
                    ),
                };
                steps[index] = steps[index].saturating_add(gave);
                gave
            },
            bury_now,
        );
        freed.saturating_add(heaps)
    }

    fn map_shared_buffer(&self, buffer: ID3D12Resource) -> windows::core::Result<(ID3D12Resource, *mut u8)> {
        let mut data = std::ptr::null_mut();
        // SAFETY: CPU-visible L0 memory. The owner keeps the map alive.
        unsafe {
            buffer.Map(0, None, Some(&mut data))?;
        }
        #[cfg(feature = "diagnostics")]
        crate::book::made(&buffer, || "a shared buffer".into());
        Ok((buffer, data.cast()))
    }

    fn create_shared_buffer(&self, size: u64) -> windows::core::Result<ID3D12Resource> {
        MADE[2].fetch_add(1, Ordering::Relaxed);
        MADE[3].fetch_add(size, Ordering::Relaxed);
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let desc = uav_desc(size);
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: plain creation with a live device and valid descriptor.
        unsafe {
            self.device.CreateCommittedResource(
                &heap,
                not_resident(),
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut buffer,
            )?;
        }
        buffer.ok_or_else(windows::core::Error::empty)
    }

    /// Whether buffers can lie in the card's memory and be mapped by the CPU
    /// (`D3D12_HEAP_TYPE_GPU_UPLOAD`: a resizable BAR, and a system and driver
    /// that offer it); logged once.
    pub(crate) fn mapped_card_memory(&self) -> bool {
        mapped_card_memory_of(&self.device)
    }

    /// A buffer in the card's own memory that the CPU maps, shaders read and
    /// (with `written`) may write. The CPU should only write it: a read of the
    /// mapping crosses the bus a few bytes at a time.
    pub(crate) fn mapped_card_buffer(&self, size: u64, written: bool) -> Option<(ID3D12Resource, *mut u8)> {
        if !self.mapped_card_memory() {
            return None;
        }
        MADE[4].fetch_add(1, Ordering::Relaxed);
        MADE[5].fetch_add(size, Ordering::Relaxed);
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_GPU_UPLOAD,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(1),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: if written {
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
            } else {
                D3D12_RESOURCE_FLAG_NONE
            },
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        let mut data = std::ptr::null_mut();
        // SAFETY: plain creation and mapping of a CPU-visible buffer.
        let made = unsafe {
            self.device
                .CreateCommittedResource(
                    &heap,
                    not_resident(),
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut buffer,
                )
                .and_then(|()| {
                    let b = buffer.as_ref().ok_or_else(windows::core::Error::empty)?;
                    resident(&self.device, b)?;
                    mapped(&self.device)?;
                    b.Map(0, None, Some(&mut data))
                })
        };
        match made {
            Ok(()) => Some((buffer?, data.cast())),
            Err(e) => {
                tracing::warn!(error = %e, size, "no buffer in card memory the CPU maps");
                None
            }
        }
    }

    /// The card side of a title buffer's copy, or the hashes of its pieces:
    /// buffers that live as long as the title keeps the buffer. In a heap of
    /// ours with `VICTORY_CARD_BUFFER_HEAPS` (`crate::bufferheaps`), else
    /// [`Self::uav_buffer`].
    ///
    /// The flag: the buffer holds an older one's bytes, not zeros (a piece of
    /// a heap used again), and the caller writes all of it before any use.
    pub(crate) fn title_card_buffer(&self, size: u64) -> Option<(ID3D12Resource, bool)> {
        use crate::bufferheaps::{Kind, on};
        if on(Kind::Card) {
            let _timed = crate::winaudit::creating();
            // SAFETY: a buffer's description.
            if let Some(placed) = unsafe { crate::bufferheaps::buffer(&self.device, Kind::Card, &uav_desc(size)) } {
                MADE[4].fetch_add(1, Ordering::Relaxed);
                MADE[5].fetch_add(size, Ordering::Relaxed);
                #[cfg(feature = "diagnostics")]
                crate::book::made(&placed.resource, || "an unordered access buffer in a heap".into());
                return Some((placed.resource, placed.stale));
            }
        }
        self.uav_buffer(size).map(|buffer| (buffer, false))
    }

    /// A device-local buffer shaders may write (unordered access) and indirect
    /// execution may read, starting in the common state.
    #[track_caller]
    pub(crate) fn uav_buffer(&self, size: u64) -> Option<ID3D12Resource> {
        let _for = entry_burst::making_for(std::panic::Location::caller());
        let _timed = crate::winaudit::creating();
        MADE[4].fetch_add(1, Ordering::Relaxed);
        MADE[5].fetch_add(size, Ordering::Relaxed);
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let desc = uav_desc(size);
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a device-local buffer.
        let made = unsafe {
            self.device.CreateCommittedResource(
                &heap,
                not_resident(),
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut buffer,
            )
        };
        #[cfg(feature = "diagnostics")]
        if let Some(b) = &buffer {
            crate::book::made(b, || "an unordered access buffer".into());
        }
        let made = made.and_then(|()| buffer.as_ref().map_or(Ok(()), |b| resident(&self.device, b))).and_then(|()| mapped(&self.device));
        match made {
            Ok(()) => buffer,
            Err(e) => {
                tracing::warn!(error = %e, size, "no unordered-access buffer");
                None
            }
        }
    }
}

/// The description of a buffer of `size` bytes shaders may write.
fn uav_desc(size: u64) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    }
}

/// For adapters without device-removed data (the software one): the last
/// commands each list of the failed submission noted (diagnostics, with
/// `VICTORY_D3D12_DRED`).
fn last_notes(runs: &[&HostList]) -> String {
    #[cfg(feature = "diagnostics")]
    {
        let mut text = String::new();
        for (i, r) in runs.iter().enumerate() {
            let notes = r.notes.lock().unwrap_or_else(|e| e.into_inner());
            for (n, _) in notes.iter().rev().take(6).rev() {
                text.push_str(&format!("; list {i} of {}, of its {}: {n}", runs.len(), notes.len()));
            }
        }
        text
    }
    #[cfg(not(feature = "diagnostics"))]
    {
        let _ = runs;
        String::new()
    }
}

/// Where the faulting address `va` lies against a range `(start, bytes)` a
/// command reads (diagnostics).
#[cfg(feature = "diagnostics")]
fn fault_in(va: u64, (start, bytes): (u64, u64)) -> String {
    let end = start + bytes;
    if va < start {
        format!(" (fault {:#x} below its source)", start - va)
    } else if va < end {
        format!(" (fault at source +{:#x})", va - start)
    } else {
        format!(" (fault {:#x} past its source's end)", va - end)
    }
}

/// The commands that may have been running where a list stopped at
/// command `done`: those between the barriers around it (work between
/// barriers overlaps on the GPU), by kind, and what the markers just
/// before them say (`HostList::note_op`: diagnostics builds with
/// device-removed data on).
/// For a list that stopped at command `done`: what the indirect executions
/// there ran, from the one before it to the next barrier (four at most), and
/// what the heap slots their user data names hold now.
#[cfg(feature = "diagnostics")]
fn indirects_around(history: &[D3D12_AUTO_BREADCRUMB_OP], done: usize, all: &indirects::Shared) -> String {
    let indirect = |op: &D3D12_AUTO_BREADCRUMB_OP| *op == D3D12_AUTO_BREADCRUMB_OP_EXECUTEINDIRECT;
    let all = all.lock().unwrap_or_else(|e| e.into_inner());
    let mut text = String::new();
    let mut shown = 0;
    let mesh = |op: &D3D12_AUTO_BREADCRUMB_OP| *op == D3D12_AUTO_BREADCRUMB_OP_DISPATCHMESH;
    for (at, op) in history.iter().enumerate().skip(done.saturating_sub(1)) {
        if shown == 4 || (at > done && *op == D3D12_AUTO_BREADCRUMB_OP_RESOURCEBARRIER) {
            break;
        }
        if !indirect(op) && !mesh(op) {
            continue;
        }
        shown += 1;
        let direct = mesh(op);
        let nth = if direct { indirects::before(history, at, mesh) } else { indirects::before(history, at, indirect) };
        let Some((what, words)) = all.nth(nth, direct) else {
            continue;
        };
        text.push_str(&format!("; command {at} ran {what}"));
        for (word, slot, what) in crate::descriptor::host::describe_slots(words) {
            text.push_str(&format!(", word {word} slot {slot}: {what}"));
        }
    }
    text
}

fn in_flight(history: &[D3D12_AUTO_BREADCRUMB_OP], markers: &[(u32, String)], done: usize) -> String {
    let barrier = |op: &D3D12_AUTO_BREADCRUMB_OP| *op == D3D12_AUTO_BREADCRUMB_OP_RESOURCEBARRIER;
    let from = history[..done].iter().rposition(barrier).map_or(0, |b| b + 1);
    let to = history[done..]
        .iter()
        .position(barrier)
        .map_or(history.len(), |b| (done + b).max(done + 1));
    let mut text = format!(", commands {from}..{to} between its barriers:");
    let mut shown = 0;
    // From just before the command the GPU had not finished: the first
    // twelve after the barrier named draws long done when a list of 79
    // mesh draws stopped at its 45th (run 41).
    for i in from.max(done.saturating_sub(4))..to {
        let op = history[i];
        if op == D3D12_AUTO_BREADCRUMB_OP_SETMARKER || shown == 12 {
            continue;
        }
        shown += 1;
        let marker = i
            .checked_sub(1)
            .filter(|&m| history[m] == D3D12_AUTO_BREADCRUMB_OP_SETMARKER)
            .and_then(|m| markers.iter().find(|(at, _)| *at as usize == m))
            .map_or("no marker", |(_, s)| s.as_str());
        text.push_str(&format!("; command {i} (op {}): {marker}", op.0));
    }
    text
}

pub(crate) fn transition(
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed pointer; the barrier never releases it.
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

/// A window of the given client size, owned by its own message thread.
fn window(width: u32, height: u32) -> windows::core::Result<HWND> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("victory-window".into())
        .spawn(move || {
            let made = make_window(width, height);
            let ok = made.is_ok();
            let _ = sender.send(made.map(|h| h.0 as usize));
            if ok {
                pump();
            }
        })
        .map_err(|_| windows::core::Error::empty())?;
    let hwnd = receiver
        .recv()
        .map_err(|_| windows::core::Error::empty())??;
    Ok(HWND(hwnd as *mut _))
}

extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: the default handling for our window.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn make_window(width: u32, height: u32) -> windows::core::Result<HWND> {
    const CLASS: PCWSTR = w!("VIctory");
    // SAFETY: registers our class once and creates a window of it.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassExW(&class);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        AdjustWindowRect(&mut rect, WS_OVERLAPPEDWINDOW, false)?;
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("VIctory"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            rect.right - rect.left,
            rect.bottom - rect.top,
            None,
            None,
            Some(instance.into()),
            None,
        )
    }
}

fn pump() {
    let mut message = MSG::default();
    // SAFETY: the standard message loop of this thread's window.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

#[cfg(test)]
mod trail {
    /// The trail keeps the newest things, and the report made when the
    /// host device is removed says them and the pipeline library's state
    /// (no card is asked for any of it).
    #[test]
    fn the_removal_report_says_the_newest_things_done() {
        for n in 0..super::TRAIL_MOST + 5 {
            super::trail(|| format!("thing {n} done"));
        }
        let text = super::removal_context();
        assert!(text.contains("the submitting thread was"));
        assert!(text.contains("pipeline library: no call running"));
        assert!(text.contains(&format!("thing {} done", super::TRAIL_MOST + 4)));
        assert!(!text.contains("thing 4 done"), "the oldest entries are dropped");
    }
}

#[cfg(test)]
mod spare {
    use super::Spare;

    /// Kept things come back by size, the last given first, and nothing is
    /// kept past the limit.
    #[test]
    fn kept_things_come_back_by_size_within_the_limit() {
        let mut spare: Spare<u32> = Spare::new();
        assert_eq!(spare.take(4), None);
        assert_eq!(spare.give(1, 4, 10), None);
        assert_eq!(spare.give(2, 1, 10), None);
        assert_eq!(spare.give(3, 4, 10), None);
        assert_eq!(spare.bytes, 9);
        // Past the limit: handed back, nothing changes.
        assert_eq!(spare.give(4, 4, 10), Some(4));
        assert_eq!(spare.bytes, 9);
        assert_eq!(spare.take(2), None, "no thing of that size");
        assert_eq!(spare.take(4), Some(3));
        assert_eq!(spare.take(4), Some(1));
        assert_eq!(spare.take(4), None);
        assert_eq!(spare.take(1), Some(2));
        assert_eq!(spare.bytes, 0);
        assert!(spare.kept.is_empty());
    }
}

#[cfg(test)]
mod refresh_tests {
    use super::Batch;
    use crate::shadow::Shadow;
    use std::sync::Arc;
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_WRITE, MEM_COMMIT, MEM_RESERVE, MapViewOfFile, PAGE_READWRITE,
        VirtualAlloc,
    };

    const PAGE: usize = 64 << 10;
    const MEM_WRITE_WATCH: u32 = 0x20_0000;

    /// Title memory for the tests (never given back: copies of it stay in
    /// the guards): write-watched, or a view of a section.
    fn title(len: usize, view: bool) -> usize {
        // SAFETY: plain allocations.
        let at = unsafe {
            if view {
                let section =
                    CreateFileMappingW(-1isize as _, std::ptr::null(), PAGE_READWRITE, 0, len as u32, std::ptr::null());
                let at = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, len).Value as usize;
                // As the runtime tells of it.
                crate::title_memory_section(section as usize, len as u64, true);
                crate::title_memory_remapped(at, len);
                crate::title_memory_view(at, len, section as usize, 0);
                at
            } else {
                VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE) as usize
            }
        };
        assert_ne!(at, 0);
        at
    }

    /// Title memory of `blocks` pages in a placeholder, one view to a page,
    /// and every fourth page not there: as a title that streams has it.
    fn with_holes(blocks: usize) -> usize {
        use windows_sys::Win32::System::Memory::{
            MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER, MEM_RESERVE_PLACEHOLDER, MapViewOfFile3, PAGE_NOACCESS,
            VirtualAlloc2, VirtualFree,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: a placeholder and a section of our own.
        unsafe {
            let at = VirtualAlloc2(
                GetCurrentProcess(),
                std::ptr::null(),
                blocks * PAGE,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
                PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            ) as usize;
            assert_ne!(at, 0);
            let len = blocks * PAGE;
            let section =
                CreateFileMappingW(-1isize as _, std::ptr::null(), PAGE_READWRITE, (len >> 32) as u32, len as u32, std::ptr::null());
            for block in (0..blocks).filter(|b| b % 4 != 3) {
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
                crate::title_memory_remapped(to, PAGE);
            }
            at
        }
    }

    fn memory(len: usize) -> *mut u8 {
        // SAFETY: a plain allocation.
        unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).cast() }
    }

    #[test]
    fn narrow_title_write_keeps_only_unaffected_refreshes() {
        let private = title(PAGE, false);
        let mapped = title(PAGE, true);
        for (at, keep, retained) in [(private, true, 2), (private, false, 0), (mapped, true, 0)] {
            let mut batch = Batch::default();
            for (key, from, to) in [(1, 0, 16), (2, 16, 32), (3, 32, 48), (4, 24, 40)] {
                batch.ahead.insert(key, (at + from, at + to));
            }
            let texture = Arc::new(());
            assert!(batch.texture_due(&texture));
            batch.title_wrote(at + 16, 16, keep);
            assert_eq!(batch.ahead.len(), retained);
            if retained != 0 {
                assert!(batch.ahead.contains_key(&1));
                assert!(batch.ahead.contains_key(&3));
            }
            assert!(batch.texture_due(&texture));
        }
    }

    #[test]
    fn narrow_title_write_refreshes_changed_bytes_with_the_switch_on_and_off() {
        for keep in [false, true] {
            let region = title(PAGE, false);
            let copies = [(0, 128), (256, 128)].map(|(offset, len)| {
                let start = region + offset;
                let data = memory(len);
                assert!(!data.is_null());
                // SAFETY: these bytes are in the test's private allocation.
                unsafe { std::ptr::write_bytes(start as *mut u8, 0x19, len) };
                (Shadow::unbacked(start as u64, data, len as u64, false), data, start, len)
            });
            crate::watch::ask_once(&[(region, region + PAGE)]);
            let mut batch = Batch::default();
            for (shadow, _, start, len) in &copies {
                batch.add(shadow, *start, *len);
            }
            batch.flush();
            for (shadow, _, start, len) in &copies {
                batch.ahead.insert(Arc::as_ptr(shadow) as usize, (*start, *start + *len));
            }
            let bytes = [0xA5u8; 32];
            let dst = region + 96;
            batch.title_wrote(dst, bytes.len(), keep);
            super::copy_mapped(dst as *mut u8, bytes.as_ptr(), bytes.len(), true);
            crate::watch::wrote(dst, bytes.len());
            for (shadow, _, start, len) in &copies {
                batch.add(shadow, *start, *len);
            }
            assert_eq!(batch.refreshes.len(), if keep { 1 } else { 2 });
            batch.flush();
            crate::watch::ask_once_end();
            for (_, data, start, len) in &copies {
                // SAFETY: the private test allocations remain live, and flush has finished.
                unsafe {
                    assert_eq!(
                        std::slice::from_raw_parts(*data, *len),
                        std::slice::from_raw_parts(*start as *const u8, *len)
                    );
                }
            }
        }
    }

    /// `VICTORY_WRITTEN_AT` (`Batch::title_written_at`, #3524 a8ef506): over
    /// random submissions of refreshes, fills and copies of ours into title
    /// memory, everything a refresh or a fill asked for before a copy that
    /// writes its bytes was done before that copy (the bytes it holds are
    /// those of before), and at the end every refresh and fill holds the
    /// bytes of the time it was asked: no write lost, none seen early. The
    /// old path (all done before each copy) is run the same way, and
    /// `VICTORY_CHEAP_PREP`'s (what a copy touches found by index).
    #[test]
    fn written_at_does_first_whatever_reads_the_written_bytes() {
        const SPAN: usize = 4096;
        let mut random = Random(0x9E37_79B9_7F4A_7C15);
        for round in 0..60 {
            // 0: written_at; 1: the old path; 2: written_at with the index.
            let mode = round % 3;
            let scoped = mode != 1;
            let region = title(PAGE, false);
            for i in 0..SPAN {
                // SAFETY: the test's own private allocation.
                unsafe { (region as *mut u8).add(i).write((i * 7 + round) as u8) };
            }
            // Copies of four ranges, refreshed whole and given as ahead (as
            // `refresh_front` does), then asked for in pieces.
            let ranges = [(0usize, 1024usize), (768, 1024), (2048, 512), (2560, 1536)];
            let copies: Vec<(Arc<Shadow>, *mut u8, usize, usize)> = ranges
                .iter()
                .map(|&(offset, len)| {
                    let data = memory(len);
                    assert!(!data.is_null());
                    (Shadow::unbacked((region + offset) as u64, data, len as u64, false), data, region + offset, len)
                })
                .collect();
            crate::watch::ask_once(&[(region, region + PAGE)]);
            let mut batch = Batch::default();
            if mode == 2 {
                batch.keyed = Some(Box::default());
            }
            for (shadow, _, start, len) in &copies {
                batch.add(shadow, *start, *len);
            }
            batch.flush();
            if random.below(2) == 0 {
                for (shadow, _, start, len) in &copies {
                    batch.ahead_insert(Arc::as_ptr(shadow) as usize, (*start, *start + *len));
                }
            }
            // What was asked and not yet seen done: refreshes (copy, from,
            // to, the bytes then), fills (destination, from, to, the bytes).
            let mut refreshes: Vec<(usize, usize, usize, Vec<u8>)> = Vec::new();
            let mut fills: Vec<(*mut u8, usize, usize, Vec<u8>)> = Vec::new();
            let held = |c: usize, from: usize, to: usize| -> Vec<u8> {
                let (_, data, start, _) = &copies[c];
                // SAFETY: inside the copy's own allocation.
                unsafe { std::slice::from_raw_parts(data.add(from - start), to - from).to_vec() }
            };
            // SAFETY: inside the test's title memory.
            let now = |from: usize, to: usize| unsafe { std::slice::from_raw_parts(from as *const u8, to - from).to_vec() };
            for _ in 0..40 {
                match random.below(3) {
                    0 => {
                        let c = random.below(copies.len());
                        let (shadow, _, start, len) = &copies[c];
                        let from = start + random.below(*len);
                        let to = (from + 1 + random.below(256)).min(start + len);
                        batch.add(shadow, from, to - from);
                        refreshes.push((c, from, to, now(from, to)));
                    }
                    1 => {
                        let from = region + random.below(SPAN - 64);
                        let len = 1 + random.below(64);
                        let dst = memory(len);
                        batch.push_fill(dst as usize, from, len);
                        fills.push((dst, from, from + len, now(from, from + len)));
                    }
                    _ => {
                        let dst = region + random.below(SPAN - 128);
                        let len = 1 + random.below(128);
                        if scoped {
                            batch.title_written_at(dst, len);
                        } else {
                            batch.fill();
                            batch.title_wrote(dst, len, false);
                        }
                        let over = |from: usize, to: usize| from < dst + len && dst < to;
                        refreshes.retain(|(c, from, to, then)| {
                            if !over(*from, *to) {
                                return true;
                            }
                            assert_eq!(&held(*c, *from, *to), then, "round {round}: a refresh over the write was not done before it");
                            false
                        });
                        fills.retain(|(dst, from, to, then)| {
                            if !over(*from, *to) {
                                return true;
                            }
                            // SAFETY: the fill's own allocation.
                            let got = unsafe { std::slice::from_raw_parts(*dst, to - from) };
                            assert_eq!(got, &then[..], "round {round}: a fill over the write was not done before it");
                            false
                        });
                        let bytes: Vec<u8> = (0..len).map(|_| random.below(256) as u8).collect();
                        super::copy_mapped(dst as *mut u8, bytes.as_ptr(), len, true);
                        crate::watch::wrote(dst, len);
                    }
                }
            }
            batch.fill();
            batch.flush();
            crate::watch::ask_once_end();
            for (c, from, to, then) in &refreshes {
                assert_eq!(&held(*c, *from, *to), then, "round {round}: a refresh holds other bytes than when asked");
            }
            for (dst, from, to, then) in &fills {
                // SAFETY: the fill's own allocation.
                let got = unsafe { std::slice::from_raw_parts(*dst, to - from) };
                assert_eq!(got, &then[..], "round {round}: a fill holds other bytes than when asked");
            }
        }
    }

    /// `VICTORY_WRITTEN_AT` and pages the title shows twice: a write through
    /// one address is a write of the bytes at the other, so a refresh pending
    /// there is done before it, though the addresses do not overlap.
    #[test]
    fn written_at_does_all_first_for_pages_shown_twice() {
        use windows_sys::Win32::System::Memory::{FILE_MAP_WRITE, MapViewOfFile};
        let len = PAGE;
        // SAFETY: a section of the test's own, shown at two addresses.
        let (a, b) = unsafe {
            let section = CreateFileMappingW(-1isize as _, std::ptr::null(), PAGE_READWRITE, 0, len as u32, std::ptr::null());
            let a = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, len).Value as usize;
            let b = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, len).Value as usize;
            assert!(a != 0 && b != 0);
            crate::title_memory_section(section as usize, len as u64, true);
            for at in [a, b] {
                crate::title_memory_remapped(at, len);
                crate::title_memory_view(at, len, section as usize, 0);
            }
            (a, b)
        };
        assert!(crate::inplace::has_alias(a, a + 64));
        // SAFETY: the views above.
        unsafe { std::ptr::write_bytes(a as *mut u8, 0x11, 256) };
        let data = memory(256);
        let shadow = Shadow::unbacked(b as u64, data, 256, false);
        let mut batch = Batch::default();
        batch.add(&shadow, b, 256);
        // At `a`, the same bytes as `b`.
        batch.title_written_at(a + 64, 32);
        // SAFETY: the copy's allocation.
        let held = unsafe { std::slice::from_raw_parts(data, 256) };
        assert_eq!(held, &[0x11u8; 256][..], "the refresh at the other address was done before the write");
        assert!(batch.refreshes.is_empty());
    }

    /// `VICTORY_CHEAP_PREP` (`super::Where`): over random items (empty,
    /// reversed, short, long, over the top of the address space) and random
    /// writes, every item whose range overlaps a write (`from < end && dst <
    /// to`) is among those the write finds, whatever the blocks.
    #[test]
    fn cheap_prep_index_finds_every_item_a_write_overlaps() {
        use super::Where;
        let mut random = Random(0x2545_F491_4F6C_DD1D);
        const MIB: usize = 1 << 20;
        let base = 0x7_0000_0000usize;
        for round in 0..200 {
            let mut at = Where::default();
            let mut items: Vec<(usize, usize)> = Vec::new();
            for item in 0..(1 + random.below(300)) {
                let from = match random.below(8) {
                    0 => usize::MAX - random.below(4 * MIB),
                    _ => base + random.below(256 * MIB),
                };
                let to = match random.below(6) {
                    0 => from,
                    1 => from.saturating_sub(random.below(3 * MIB)),
                    2 => from.saturating_add(random.below(128 * MIB)),
                    3 => usize::MAX,
                    _ => from.saturating_add(random.below(3 * MIB)),
                };
                at.note(item, from, to);
                items.push((from, to));
            }
            for _ in 0..200 {
                let dst = match random.below(8) {
                    0 => usize::MAX - random.below(4 * MIB),
                    _ => base + random.below(260 * MIB),
                };
                let most = if random.below(4) == 0 { 2 * MIB } else { 4096 };
                let end = dst.saturating_add(1 + random.below(most));
                if end == dst || !Where::narrow(dst, end) {
                    continue;
                }
                let mut seen = vec![false; items.len()];
                at.find(dst, end, |item| {
                    seen[item] = true;
                    false
                });
                for (item, &(from, to)) in items.iter().enumerate() {
                    if from < end && dst < to {
                        assert!(seen[item], "round {round}: item {item} [{from:#x}, {to:#x}) not found by [{dst:#x}, {end:#x})");
                    }
                }
            }
            at.clear();
            assert!(!at.find(base, base + 1, |_| true));
        }
    }

    /// `VICTORY_CHEAP_PREP`: a copy of ours into title memory forgets the
    /// same kept ranges and textures with the index as without, over random
    /// ranges spread over 256 MiB (many blocks), writes narrow and wide, and
    /// textures that read all of title memory; and the frame line's counters
    /// count the writes found by index.
    #[test]
    fn cheap_prep_title_writes_forget_the_same_as_the_walk() {
        use std::sync::atomic::Ordering;
        const MIB: usize = 1 << 20;
        let base = 0x6_0000_0000usize;
        let mut random = Random(0x9E37_79B9_7F4A_7C15 ^ 0x51);
        let sorted = |m: &super::ByCopy<(usize, usize)>| {
            let mut v: Vec<(usize, (usize, usize))> = m.iter().map(|(&k, &r)| (k, r)).collect();
            v.sort_unstable();
            v
        };
        let keyed_before = super::KEYED[0].load(Ordering::Relaxed);
        // Narrow writes that made the index forget something, so that the
        // test is not one of writes that touch nothing.
        let mut forgot = 0;
        for round in 0..40 {
            let mut plain = Batch::default();
            let mut keyed = Batch::default();
            keyed.keyed = Some(Box::default());
            let textures: Vec<Arc<u64>> = (0..64).map(Arc::new).collect();
            for step in 0..400 {
                match random.below(10) {
                    0..=3 => {
                        let key = 1 + random.below(500);
                        let from = base + random.below(256 * MIB);
                        let most = if random.below(8) == 0 { 96 * MIB } else { 64 << 10 };
                        let to = from + random.below(most);
                        plain.ahead_insert(key, (from, to));
                        keyed.ahead_insert(key, (from, to));
                    }
                    4..=5 => {
                        let t = &textures[random.below(textures.len())];
                        if random.below(16) == 0 {
                            assert_eq!(plain.texture_due(t), keyed.texture_due(t));
                        } else {
                            let at = base + random.below(256 * MIB);
                            let len = random.below(4 * MIB);
                            assert_eq!(plain.texture_due_at(t, (at, len)), keyed.texture_due_at(t, (at, len)));
                        }
                    }
                    _ => {
                        let dst = base + random.below(256 * MIB);
                        let most = if random.below(10) == 0 { 128 * MIB } else { 8192 };
                        let len = 1 + random.below(most);
                        let held = keyed.ahead.len() + keyed.textures.len();
                        plain.title_written_at(dst, len);
                        keyed.title_written_at(dst, len);
                        if len <= 8192 && keyed.ahead.len() + keyed.textures.len() < held {
                            forgot += 1;
                        }
                    }
                }
                assert_eq!(sorted(&plain.ahead), sorted(&keyed.ahead), "round {round} step {step}: kept ranges");
                assert_eq!(sorted(&plain.textures), sorted(&keyed.textures), "round {round} step {step}: textures");
            }
        }
        assert!(super::KEYED[0].load(Ordering::Relaxed) > keyed_before);
        assert!(forgot >= 100, "only {forgot} narrow writes forgot anything");
    }

    /// `VICTORY_STEPS_FAST`: a title write forgets the same kept ranges with
    /// the envelope and the binary search as with the walk, over random
    /// ranges spread over 256 MiB (many spans), writes narrow and wide, and
    /// re-inserts of a forgotten key (the index must be made again).
    #[test]
    fn steps_fast_forgets_the_same_ranges_as_the_walk() {
        const MIB: usize = 1 << 20;
        let base = 0x6_0000_0000usize;
        let mut random = Random(0x1234_5678_9ABC_DEF0);
        let sorted = |m: &super::ByCopy<(usize, usize)>| {
            let mut v: Vec<(usize, (usize, usize))> = m.iter().map(|(&k, &r)| (k, r)).collect();
            v.sort_unstable();
            v
        };
        let mut forgot = 0;
        for round in 0..30 {
            let mut plain = Batch::default();
            let mut fast = Batch::default();
            // The same spans in both, the plain one with the walk.
            let mut spans: Vec<(usize, (usize, usize))> = Vec::new();
            for _ in 0..300 {
                let key = 1 + random.below(500);
                let from = base + random.below(256 * MIB);
                let most = if random.below(8) == 0 { 96 * MIB } else { 64 << 10 };
                let to = from + random.below(most);
                spans.push((key, (from, to)));
            }
            super::STEPS_FAST_IN_TEST.with(|s| s.set(1));
            for &(key, range) in &spans {
                plain.ahead_insert(key, range);
            }
            super::STEPS_FAST_IN_TEST.with(|s| s.set(2));
            for &(key, range) in &spans {
                fast.ahead_insert(key, range);
            }
            for step in 0..300 {
                match random.below(10) {
                    0..=5 => {
                        let dst = base + random.below(256 * MIB);
                        let most = if random.below(10) == 0 { 128 * MIB } else { 8192 };
                        let len = 1 + random.below(most);
                        super::STEPS_FAST_IN_TEST.with(|s| s.set(1));
                        let held = plain.ahead.len();
                        plain.title_written_at(dst, len);
                        super::STEPS_FAST_IN_TEST.with(|s| s.set(2));
                        fast.title_written_at(dst, len);
                        if len <= 8192 && fast.ahead.len() < held {
                            forgot += 1;
                        }
                    }
                    _ => {
                        // Make one gone by the write before it live again:
                        // the index is made again from the map.
                        let key = 1 + random.below(500);
                        let from = base + random.below(256 * MIB);
                        let to = from + 1 + random.below(64 << 10);
                        super::STEPS_FAST_IN_TEST.with(|s| s.set(1));
                        plain.ahead_insert(key, (from, to));
                        super::STEPS_FAST_IN_TEST.with(|s| s.set(2));
                        fast.ahead_insert(key, (from, to));
                    }
                }
                assert_eq!(
                    sorted(&plain.ahead),
                    sorted(&fast.ahead),
                    "round {round} step {step}: kept ranges"
                );
            }
        }
        super::STEPS_FAST_IN_TEST.with(|s| s.set(0));
        assert!(forgot >= 100, "only {forgot} writes forgot a kept range: the test proves too little");
    }

    /// `VICTORY_STEPS_FAST`, the boundary the binary search must get right:
    /// a write that only touches a kept span (its end at the write's start,
    /// or the other way round) forgets nothing; the first byte of one, and
    /// its last, forget it. A search that used `<=` where the walk uses `<`
    /// (or a `min_from` one span too late) fails one of these.
    #[test]
    fn steps_fast_keeps_the_spans_a_write_only_touches() {
        super::STEPS_FAST_IN_TEST.with(|s| s.set(2));
        let base = 0x1000_0000usize;
        let mut b = Batch::default();
        b.ahead_insert(1, (base + 0x1000, base + 0x2000));
        b.ahead_insert(2, (base + 0x9000, base + 0xA000));
        // [0x2000, 0x3000) begins where the first ends: neither is forgotten.
        b.title_written_at(base + 0x2000, 0x1000);
        assert!(b.ahead.contains_key(&1) && b.ahead.contains_key(&2), "touching is not overlapping");
        // The first byte of the second: it is forgotten, the first stays.
        b.title_written_at(base + 0x9000, 1);
        assert!(b.ahead.contains_key(&1) && !b.ahead.contains_key(&2), "the first byte forgets the span");
        // The last byte of the first: it is forgotten.
        b.title_written_at(base + 0x1FFF, 1);
        assert!(!b.ahead.contains_key(&1), "the last byte forgets the span");
        super::STEPS_FAST_IN_TEST.with(|s| s.set(0));
    }

    /// `VICTORY_SOFT_FAST`: every fill gathered is done by `fill`, and a
    /// title write that overlaps what a gathered fill reads does it first
    /// (the fill must not read the title's new bytes). A drain that skipped
    /// one, or a `title_written_at` that looked only at fill destinations,
    /// fails these.
    #[test]
    fn soft_fast_gathered_fills_all_land_and_before_a_write_they_read() {
        let mut dst = vec![0u8; 3 * 16];
        let mut src = [1u8; 16];
        let mut b = Batch::default();
        let (d, s) = (dst.as_mut_ptr() as usize, src.as_ptr() as usize);
        assert!(!super::gather_fills(false, false) && super::gather_fills(false, true) && super::gather_fills(true, false));
        b.push_fill(d, s, 16);
        b.push_fill(d + 16, s, 16);
        b.fill();
        assert_eq!(&dst[..32], &[1u8; 32], "every gathered fill is done");
        // A fill reading the title bytes a step writes: `title_written_at`
        // is called before the step's bytes land, and must do the fill
        // first (it reads what the title held before), or it would copy the
        // new bytes.
        b.push_fill(d + 32, s, 16);
        b.title_written_at(s, 1);
        src[0] = 2; // the step's write, after `title_written_at`
        b.fill();
        assert_eq!(dst[32], 1, "the fill reading the written byte ran before the write");
    }

    struct Random(u64);

    impl Random {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as usize % n
        }
    }

    /// Prepares as a submission does: one asking for all the ranges, the
    /// refreshes in several flushes, the asking's end.
    fn submission(ranges: &[(Arc<Shadow>, usize, usize)], flushes: usize) {
        // One at a time, as submissions are.
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let asked: Vec<(usize, usize)> = ranges.iter().filter(|r| !r.0.unwatched()).map(|r| (r.1, r.1 + r.2)).collect();
        crate::watch::ask_once(&asked);
        let mut batch = Batch::default();
        for part in ranges.chunks(ranges.len().div_ceil(flushes).max(1)) {
            for (shadow, at, len) in part {
                batch.add(shadow, *at, *len);
            }
            batch.flush();
        }
        crate::watch::ask_once_end();
    }

    /// Whatever is written where, by the title or by us, and whichever
    /// copies (of both kinds of memory, over one another, none on a page
    /// line) are refreshed in which ranges: a refreshed range holds what
    /// title memory holds.
    #[test]
    fn refreshed_ranges_hold_title_memory() {
        // SAFETY (all blocks): title memory and copies of the test's own,
        // written by this thread and, in `Batch::flush`, by the threads that
        // refresh, which are done when it returns.
        let mut random = Random(0x1234_5678_9ABC_DEF1);
        const LEN: usize = 24 * PAGE;
        let regions = [title(LEN, false), title(LEN, true)];
        let mut copies = Vec::new();
        for &region in &regions {
            for (from, to) in [(0, LEN), (100, LEN - 5000), (3 * PAGE + 777, 9 * PAGE + 10), (8 * PAGE, 8 * PAGE + 300), (PAGE, 20 * PAGE)] {
                let data = memory(to - from);
                copies.push((Shadow::unbacked((region + from) as u64, data, (to - from) as u64, false), data));
            }
        }
        let byte = |at: usize| unsafe { (at as *const u8).read_volatile() };
        for round in 0..600 {
            for _ in 0..random.below(4) {
                let at = regions[random.below(2)] + random.below(LEN - 64);
                let n = 1 + random.below(60);
                if random.below(3) == 0 {
                    // What shaders wrote.
                    let was: Vec<u8> = (0..n).map(|i| byte(at + i)).collect();
                    let now: Vec<u8> = was.iter().map(|b| if random.below(2) == 0 { *b } else { random.below(256) as u8 }).collect();
                    Shadow::put(at, &was, &now);
                    assert!(now.iter().enumerate().all(|(i, &b)| byte(at + i) == b), "not put");
                    continue;
                }
                for i in 0..n {
                    unsafe { ((at + i) as *mut u8).write_volatile(random.below(256) as u8) };
                }
            }
            let mut ranges = Vec::new();
            for (shadow, _) in &copies {
                if random.below(3) == 0 {
                    continue;
                }
                let (start, len) = shadow.span();
                let (start, len) = (start as usize, len as usize);
                // Often the range of the time before, as a list's is.
                let from = if random.below(2) == 0 { 0 } else { random.below(len) };
                let n = if random.below(2) == 0 { len - from } else { 1 + random.below(len - from) };
                ranges.push((shadow.clone(), start + from, n));
            }
            if ranges.is_empty() {
                continue;
            }
            let flushes = 1 + random.below(3);
            submission(&ranges, flushes);
            for (shadow, at, n) in &ranges {
                let data = copies.iter().find(|c| Arc::ptr_eq(&c.0, shadow)).unwrap().1;
                let start = shadow.span().0 as usize;
                let same = unsafe {
                    std::slice::from_raw_parts(*at as *const u8, *n) == std::slice::from_raw_parts(data.add(at - start), *n)
                };
                assert!(same, "round {round}: {at:#x}+{n:#x} of a copy at {start:#x}; first byte {}", byte(*at));
            }
        }
    }

    /// A copy in the card's memory, with the card's side and the sends to it
    /// played by the test.
    struct Carded {
        shadow: Arc<Shadow>,
        data: usize,
        start: usize,
        len: usize,
        /// The last send, the last send every fetch to come is behind, and
        /// the card's bytes: the queue's order is the order it is locked in.
        card: std::sync::Mutex<(u64, u64, Vec<u8>)>,
        /// Whether a flight that writes it has not landed.
        flying: std::sync::atomic::AtomicBool,
        /// The dword of each eight its shaders write.
        class: usize,
    }

    impl Carded {
        fn new(start: usize, len: usize, class: usize) -> Carded {
            let data = memory(len);
            Carded {
                shadow: Shadow::unbacked(start as u64, data, len as u64, true),
                data: data as usize,
                start,
                len,
                card: std::sync::Mutex::new((0, 0, vec![0; len])),
                flying: std::sync::atomic::AtomicBool::new(false),
                class,
            }
        }

        /// What changed on the CPU's side goes up.
        fn send(&self) {
            let mut card = self.card.lock().unwrap();
            card.0 += 1;
            let (number, merged) = (card.0, card.1);
            for (a, b) in self.shadow.send_up(number, merged) {
                // SAFETY: the copy's bytes; nothing writes those that are to
                // go up.
                unsafe { std::ptr::copy_nonoverlapping((self.data + a) as *const u8, card.2[a..b].as_mut_ptr(), b - a) };
            }
        }
    }

    /// Everything at once: the title writes its memory on two threads, the
    /// submitting thread puts its bytes in under shader writes
    /// (`Shadow::merge_under_writes`), refreshes copies that overlap (two in
    /// the card's memory, one not), sends up what changed and declares what
    /// the next flight's shaders write, and what flights wrote is landed
    /// meanwhile (`crate::land`, beside the guards). When all of it stands
    /// still and the copies are refreshed once more, each of them, and the
    /// card's side of those that have one, hold what title memory holds, and
    /// title memory what was written last.
    ///
    /// Into the first copy shaders write besides through a view nobody
    /// declared, words the title does not write: nothing that goes up ever
    /// puts an older value over those.
    ///
    /// (It fails in the first rounds if `landed_beside` notes nothing, or
    /// only takes the block out of the guards' clean ones and leaves its bit,
    /// or if a fault leaves the bit; in some thousand rounds,
    /// `VICTORY_TEST_ROUNDS`, if what is landed is noted before it is in.)
    #[test]
    fn landings_title_writes_and_light_refreshes_at_once() {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        assert!(crate::safecopy::on());
        const LEN: usize = 24 * PAGE;
        let rounds: usize = std::env::var("VICTORY_TEST_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(120);
        let region = title(LEN, true);
        let dword = |at: usize| unsafe { &*((region + at) as *const AtomicU32) };
        let carded = [Carded::new(region, LEN, 3), Carded::new(region + 4 * PAGE + 1000, LEN - 6 * PAGE - 4, 5)];
        let plain = {
            let (start, len) = (region + 700, LEN - 9000);
            let data = memory(len);
            (Shadow::unbacked(start as u64, data, len as u64, false), start, len, data as usize)
        };
        // What was last written so, by offset.
        let mut undeclared = std::collections::HashMap::new();
        let exact = std::env::var_os("VICTORY_SEND_CHANGED").is_some_and(|v| v != "0");
        let stop = AtomicBool::new(false);
        // Also when an assertion fails on one of the threads.
        struct Stop<'a>(&'a AtomicBool);
        impl Drop for Stop<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        // Held shared by who writes title memory, alone while it is looked at.
        let still = std::sync::RwLock::new(());
        let (fly, flights) = std::sync::mpsc::channel::<(usize, Vec<(usize, usize)>, u32)>();
        std::thread::scope(|s| {
            for t in 0..2usize {
                let (stop, still) = (&stop, &still);
                s.spawn(move || {
                    let mut random = Random(0x7777_1234_0000_0001 + t as u64 * 0x1111);
                    let mut value = 0u32;
                    while !stop.load(Ordering::Relaxed) {
                        {
                            let _moving = still.read().unwrap();
                            for _ in 0..3 {
                                value += 1;
                                // Of each eight dwords, one a thread.
                                let at = random.below(LEN / 32) * 32 + 4 * (1 + t);
                                dword(at).store(value, Ordering::Relaxed);
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_micros(20));
                    }
                });
            }
            // Lands flights.
            {
                let (carded, stop) = (&carded, &stop);
                s.spawn(move || {
                    let _stop = Stop(stop);
                    while let Ok((which, ranges, value)) = flights.recv() {
                        let c = &carded[which];
                        // Fetched: the card's bytes, behind every send so far.
                        let (after, now) = {
                            let card = c.card.lock().unwrap();
                            (card.0, card.2.clone())
                        };
                        // By piece: 64 KiB of title memory.
                        let mut pieces = Vec::new();
                        for &(from, to) in &ranges {
                            let mut at = from;
                            while at < to {
                                let next = ((c.start + at) / PAGE * PAGE + PAGE - c.start).min(to);
                                pieces.push((at, next, now.as_ptr() as usize + at));
                                at = next;
                            }
                        }
                        let parts: Vec<_> = pieces.chunks(3).collect();
                        crate::land::each(parts.len(), &|i| {
                            let mut notes = crate::land::Notes::default();
                            // SAFETY: the bytes of `now`; each piece once.
                            unsafe { c.shadow.land_card(parts[i], after, &mut notes) };
                            notes.flush();
                        });
                        for &(from, to) in &ranges {
                            for at in (from..to).filter(|at| (c.start - region + at) % 32 == 4 * c.class) {
                                // (The next fetch may have brought more.)
                                assert!(dword(c.start - region + at).load(Ordering::Relaxed) >= value, "not landed");
                            }
                        }
                        let done: Vec<_> = ranges.iter().map(|&(a, b)| (c.start + a, c.start + b)).collect();
                        c.shadow.copy_back_done(&done);
                        c.card.lock().unwrap().1 = after;
                        c.flying.store(false, Ordering::Release);
                    }
                });
            }
            let _stop = Stop(&stop);
            let mut random = Random(0xABCD_EF01_2345_6789);
            let check = |round: usize, random: &mut Random, quiet: bool| {
                for c in &carded {
                    if c.shadow.writes_pending() {
                        let mut runs = usize::MAX;
                        assert!(!c.shadow.merge_under_writes(c.start, c.len, &mut runs), "round {round}");
                    }
                }
                let mut ranges = Vec::new();
                for (shadow, start, len) in
                    carded.iter().map(|c| (&c.shadow, c.start, c.len)).chain([(&plain.0, plain.1, plain.2)])
                {
                    // All of it, or a part; often the same part.
                    let (from, n) = match random.below(3) {
                        _ if quiet => (0, len),
                        0 => (0, len),
                        1 => (len / 3 / 4 * 4, len / 2 / 4 * 4),
                        _ => {
                            let from = random.below(len / 4) * 4;
                            (from, (4 + random.below((len - from) / 4) * 4).min(len - from))
                        }
                    };
                    ranges.push((shadow.clone(), start + from, n));
                }
                submission(&ranges, 1 + random.below(3));
                carded.iter().for_each(Carded::send);
            };
            let mut value = 1u32;
            for round in 0..rounds {
                check(round, &mut random, false);
                if exact {
                    let c = &carded[0];
                    let mut card = c.card.lock().unwrap();
                    for _ in 0..40 {
                        value += 1;
                        let at = random.below(LEN / 32) * 32 + 4 * 6;
                        card.2[at..at + 4].copy_from_slice(&value.to_le_bytes());
                        undeclared.insert(at, value);
                    }
                }
                // The flight of this submission: its shaders' writes.
                for (which, c) in carded.iter().enumerate() {
                    if c.flying.swap(true, Ordering::Acquire) {
                        continue;
                    }
                    value += 1;
                    let mut ranges: Vec<(usize, usize)> = Vec::new();
                    let first = random.below(6) * PAGE / 2;
                    for k in 0..2 {
                        let from = first + k * 9 * PAGE + 4 * random.below(9000);
                        let to = (from + 4 * (1 + random.below(7 * PAGE / 4))).min(c.len);
                        if from < to {
                            ranges.push((from, to));
                        }
                    }
                    for &(from, to) in &ranges {
                        c.shadow.writing(c.start + from, to - from);
                    }
                    {
                        let mut card = c.card.lock().unwrap();
                        for &(from, to) in &ranges {
                            for at in (from..to).filter(|at| (c.start - region + at) % 32 == 4 * c.class) {
                                card.2[at..at + 4].copy_from_slice(&value.to_le_bytes());
                            }
                        }
                    }
                    fly.send((which, ranges, value)).unwrap();
                }
                if round % 20 != 19 {
                    continue;
                }
                // Still: no flight in the air, no title write.
                let _still = still.write().unwrap();
                while carded.iter().any(|c| c.flying.load(Ordering::Acquire)) {
                    assert!(!stop.load(Ordering::Relaxed), "the landing thread failed");
                    std::thread::yield_now();
                }
                check(round, &mut random, true);
                // SAFETY: the test's own memory, written by nobody now.
                let bytes = |at: usize, len: usize| unsafe { std::slice::from_raw_parts(at as *const u8, len) };
                let first = |a: &[u8], b: &[u8]| a.iter().zip(b).position(|(x, y)| x != y);
                for c in &carded {
                    let (held, there) = (bytes(c.data, c.len), bytes(c.start, c.len));
                    assert_eq!(first(held, there), None, "round {round}: a card copy's CPU side (class {})", c.class);
                    let card = c.card.lock().unwrap();
                    let mut side = card.2.clone();
                    if c.class == carded[0].class {
                        // (They may have been landed meanwhile, by a flight
                        // that declared their range, and may not.)
                        for (&at, &value) in &undeclared {
                            let on_card = u32::from_le_bytes(side[at..at + 4].try_into().unwrap());
                            assert_eq!(on_card, value, "round {round}: an older value at {at:#x}");
                            side[at..at + 4].copy_from_slice(&there[at..at + 4]);
                        }
                    }
                    assert_eq!(first(&side, there), None, "round {round}: a card copy's card side (class {})", c.class);
                }
                assert_eq!(first(bytes(plain.3, plain.2), bytes(plain.1, plain.2)), None, "round {round}: the other copy");
            }
            drop(fly);
        });
    }

    /// The title's bytes put in under shader writes, for a copy of 174 MB
    /// whose shader writes were declared as 40 ranges that overlap, with 12
    /// pages written since. Run with `--ignored --nocapture`, and with
    /// `VICTORY_LIGHT_REFRESH=0` for the way it was.
    #[test]
    #[ignore]
    fn bytes_under_overlapping_ranges() {
        const BIG: usize = 174 << 20;
        let big = title(BIG, true);
        // SAFETY (both): the test's own memory.
        unsafe { std::ptr::write_bytes(big as *mut u8, 1, BIG) };
        let copy = Shadow::unbacked(big as u64, memory(BIG), BIG as u64, true);
        copy.update(big, BIG);
        copy.take_dirty();
        for i in 0..40 {
            copy.writing(big + i * 5920, BIG - i * 5920);
        }
        let mut best = f64::MAX;
        for round in 0..30 {
            for i in 0..12 {
                unsafe { ((big + (i * 211 + round) % 2700 * PAGE + 64) as *mut u8).write_volatile(round as u8) };
            }
            let started = std::time::Instant::now();
            let mut runs = usize::MAX;
            assert!(!copy.merge_under_writes(big, BIG, &mut runs));
            best = best.min(started.elapsed().as_secs_f64() * 1e3);
            copy.take_dirty();
        }
        println!("VICTORY_LIGHT_REFRESH {}: best {best:.3} ms", crate::watch::light());
    }

    /// What the refreshes known to copy nothing cost: 8,192 small copies of
    /// view memory and of write-watched memory, all taken, looked at under
    /// the submission's one asking as a flush of more than 256 does (on the
    /// threads) and as one of fewer does (here). Run with `--ignored
    /// --nocapture`.
    #[test]
    #[ignore]
    fn known_unchanged_refreshes_cost() {
        const N: usize = 8192;
        const PAGES: usize = 2048;
        for view in [true, false] {
            let region = title(PAGES * PAGE, view);
            // SAFETY: the test's own memory.
            unsafe { std::ptr::write_bytes(region as *mut u8, 1, PAGES * PAGE) };
            let copies: Arc<Vec<(Arc<Shadow>, usize, usize)>> = Arc::new(
                (0..N)
                    .map(|i| {
                        let (at, len) = (region + (i % PAGES) * PAGE + (i / PAGES) * 8192, 3000);
                        (Shadow::unbacked(at as u64, memory(len), len as u64, false), at, len)
                    })
                    .collect(),
            );
            let asked: Vec<(usize, usize)> = copies.iter().map(|r| (r.1, r.1 + r.2)).collect();
            crate::watch::ask_once(&asked);
            for (copy, at, len) in copies.iter() {
                copy.update(*at, *len);
            }
            crate::watch::ask_once_end();
            let (mut serial, mut wide) = (f64::MAX, f64::MAX);
            for _ in 0..20 {
                crate::watch::ask_once(&asked);
                let started = std::time::Instant::now();
                let known = copies.iter().filter(|(copy, at, len)| copy.nothing_new(*at, *len)).count();
                serial = serial.min(started.elapsed().as_secs_f64() * 1e6);
                assert_eq!(known, N, "view {view}");
                let all = copies.clone();
                let started = std::time::Instant::now();
                crate::shadow::wide_each(N, move |i| {
                    let (copy, at, len) = &all[i];
                    assert!(copy.nothing_new(*at, *len));
                });
                wide = wide.min(started.elapsed().as_secs_f64() * 1e6);
                crate::watch::ask_once_end();
            }
            println!(
                "view {view}: {N} known unchanged: one thread {serial:.0} us ({:.2} us each), on the threads {wide:.0} us",
                serial / N as f64
            );
        }
    }

    /// A range nothing wrote is known to be as it was, at its ends too, and
    /// is so no more once something wrote it.
    #[test]
    fn unchanged_ranges_are_known() {
        for view in [false, true] {
            let region = title(8 * PAGE, view);
            // (A page read for the first time counts as written.)
            // SAFETY: the test's own memory.
            unsafe { std::ptr::write_bytes(region as *mut u8, 1, 8 * PAGE) };
            let data = memory(8 * PAGE);
            let copy = Shadow::unbacked(region as u64, data, (8 * PAGE) as u64, false);
            // Ends in the middle of pages.
            let (at, len) = (region + 500, 5 * PAGE);
            let look = |expected: bool, what: &str| {
                // The submission's one asking, which takes two ranges. (Again
                // if a submission of another test ended it.)
                let mut known = false;
                for _ in 0..100 {
                    crate::watch::ask_once(&[(at, at + len), (region + 7 * PAGE, region + 8 * PAGE)]);
                    known = copy.nothing_new(at, len);
                    if known || !expected {
                        break;
                    }
                }
                assert_eq!(known, expected, "view {view}: {what}");
                let copied = copy.update(at, len);
                crate::watch::ask_once_end();
                copied
            };
            assert_eq!(look(false, "never taken"), len);
            assert_eq!(look(true, "taken"), 0);
            assert_eq!(look(true, "taken"), 0);
            // SAFETY: the test's own memory.
            unsafe { ((region + 600) as *mut u8).write_volatile(1) };
            // (The kernel names the 4 KiB, the guards only the block.)
            assert_eq!(look(false, "written at its end"), if view { PAGE } else { 4096 } - 500);
            assert_eq!(look(true, "taken again"), 0);
            // Outside the range, on its last page.
            // SAFETY: as above.
            unsafe { ((region + 5 * PAGE + 600) as *mut u8).write_volatile(1) };
            assert_eq!(look(false, "written on its last page"), 500);
            // A longer range was never taken whole.
            assert!(!copy.nothing_new(region, 6 * PAGE));
        }
    }

    /// The checks of a chunk, under one read of the journal, say what one
    /// check each says, for every state a range goes through; and the
    /// chunk's drop of the known ones keeps the order of the rest.
    #[test]
    fn chunked_checks_agree_with_single_ones() {
        for view in [false, true] {
            let region = title(8 * PAGE, view);
            // SAFETY: the test's own memory.
            unsafe { std::ptr::write_bytes(region as *mut u8, 1, 8 * PAGE) };
            let data = memory(8 * PAGE);
            let copy = Shadow::unbacked(region as u64, data, (8 * PAGE) as u64, false);
            let (at, len) = (region + 500, 5 * PAGE);
            let spans = vec![
                (copy.clone(), at, at + len),
                (copy.clone(), region, region + 6 * PAGE),
                (copy.clone(), region + 7 * PAGE, region + 8 * PAGE),
                (copy.clone(), region + 100, region + 200),
            ];
            let mut step = |what: &str, take: bool| {
                for _ in 0..100 {
                    crate::watch::ask_once(&[(at, at + len), (region + 7 * PAGE, region + 8 * PAGE)]);
                    let single: Vec<bool> = spans.iter().map(|(s, a, b)| s.nothing_new(*a, *b - *a)).collect();
                    let (dirty, skipped) = crate::shadow::nothing_new_chunk(&spans);
                    let chunk: Vec<bool> = (0..spans.len()).map(|i| dirty >> i & 1 == 0).collect();
                    // (The submission's asking may end between the two.)
                    let agreed = single == chunk && skipped == single.iter().filter(|k| **k).count() as u64;
                    let mut kept = spans.clone();
                    let dropped = super::retain_changed(&mut kept);
                    if agreed {
                        let expected: Vec<usize> = (0..spans.len()).filter(|i| !single[*i]).collect();
                        let got: Vec<usize> = kept.iter().map(|k| spans.iter().position(|s| s.1 == k.1 && s.2 == k.2).unwrap()).collect();
                        assert_eq!(got, expected, "view {view}: {what}: order");
                        assert_eq!(dropped, skipped, "view {view}: {what}");
                        if take {
                            crate::watch::ask_once_end();
                        }
                        return;
                    }
                    crate::watch::ask_once_end();
                }
                panic!("view {view}: {what}: chunk and single checks never agreed");
            };
            step("never taken", false);
            for (s, a, b) in &spans {
                s.update(*a, *b - *a);
            }
            step("taken", false);
            // SAFETY: the test's own memory.
            unsafe { ((region + 600) as *mut u8).write_volatile(2) };
            step("written", false);
            for (s, a, b) in &spans {
                s.update(*a, *b - *a);
            }
            step("taken again", false);
            // SAFETY: as above.
            unsafe { ((region + 5 * PAGE + 600) as *mut u8).write_volatile(2) };
            step("written on a last page", true);
        }
    }

    /// Of a copy in the card's memory only the dwords title memory changed go
    /// up, and none beside them, not even between two in 64 bytes; a page
    /// never taken goes up whole.
    #[test]
    fn only_what_differs_goes_up() {
        let region = title(4 * PAGE, true);
        let data = memory(4 * PAGE);
        let copy = Shadow::unbacked(region as u64, data, (4 * PAGE) as u64, true);
        copy.update(region, 4 * PAGE);
        assert_eq!(copy.take_dirty(), [(0, 4 * PAGE)], "all of it, though zeros are no change");
        // What the relay does: shader writes into title memory, and into the
        // CPU's side.
        crate::watch::landing(region + PAGE + 640, 64);
        // SAFETY: the test's own memory.
        unsafe {
            std::ptr::write_bytes((region + PAGE + 640) as *mut u8, 7, 64);
            std::ptr::write_bytes(data.add(PAGE + 640), 7, 64);
        }
        copy.update(region, 4 * PAGE);
        let again = copy.take_dirty();
        // SAFETY: as above.
        unsafe {
            ((region + 2 * PAGE + 129) as *mut u8).write_volatile(9);
            ((region + 2 * PAGE + 136) as *mut u32).write_volatile(9);
            ((region + 2 * PAGE + 140) as *mut u32).write_volatile(9);
            // The value that was there.
            ((region + 2 * PAGE + 132) as *mut u32).write_volatile(0);
        }
        copy.update(region, 4 * PAGE);
        let written = copy.take_dirty();
        if std::env::var_os("VICTORY_SEND_CHANGED").is_some_and(|v| v != "0") {
            assert_eq!(again, []);
            assert_eq!(written, [(2 * PAGE + 128, 2 * PAGE + 132), (2 * PAGE + 136, 2 * PAGE + 144)]);
        } else {
            assert_eq!(again, [(PAGE, 2 * PAGE)]);
            assert_eq!(written, [(2 * PAGE, 3 * PAGE)]);
        }
        // SAFETY: as above.
        assert_eq!(unsafe { data.add(2 * PAGE + 129).read() }, 9);
    }

    /// The refreshes of a frame as run record-1 had them: 30 submissions, the
    /// first with a copy for each of 4,400 ranges, the others with 60 and a
    /// big copy that 55 landed pieces and 9 title writes opened, while a
    /// thread lands what shaders wrote. Run with `--ignored --nocapture`,
    /// and with `VICTORY_LIGHT_REFRESH=0` for the way it was.
    #[test]
    #[ignore]
    fn frame_of_refreshes() {
        let mut random = Random(0x9876_5432_1234_5671);
        const EACH: usize = 224 << 10;
        const BIG: usize = 174 << 20;
        let watched = title(3000 * EACH, false);
        // `VICTORY_BENCH_HOLES=0`: views without holes.
        let holes = std::env::var_os("VICTORY_BENCH_HOLES").is_none_or(|v| v != "0");
        let views = if holes { with_holes(1400 * EACH / PAGE) } else { title(1400 * EACH, true) };
        let there = |at: usize| !holes || (at - views) / PAGE % 4 != 3;
        let big = title(BIG, true);
        // SAFETY: the test's own memory.
        unsafe {
            std::ptr::write_bytes(watched as *mut u8, 1, 3000 * EACH);
            for at in (views..views + 1400 * EACH).step_by(PAGE).filter(|&at| there(at)) {
                std::ptr::write_bytes(at as *mut u8, 1, PAGE);
            }
            std::ptr::write_bytes(big as *mut u8, 1, BIG);
        }
        let mut small = Vec::new();
        for i in 0..4400 {
            let (start, at) = if i < 3000 { (watched, i * EACH) } else { (views, (i - 3000) * EACH) };
            let data = memory(EACH);
            // The range views read, not all of the copy.
            small.push((Shadow::unbacked((start + at) as u64, data, EACH as u64, false), start + at + 4000, EACH - 9000));
        }
        let heap = (Shadow::unbacked(big as u64, memory(BIG), BIG as u64, true), big, BIG);
        // The same memory, as another copy: what is landed is landed through
        // it, and the refreshes are of the first.
        let lands = Shadow::unbacked(big as u64, memory(BIG), BIG as u64, true);
        let (mut best, mut asking) = ([f64::MAX; 2], [0f64; 2]);
        let (mut sum, mut landing) = (0.0, 0.0);
        const FRAMES: usize = 12;
        for frame in 0..FRAMES {
            let mut took = [0f64; 2];
            for i in 0..30 {
                // The title's writes, and the relay's beside the submission.
                for _ in 0..9 {
                    let at = views + random.below(1400 * EACH / 8) * 8;
                    if there(at) {
                        // SAFETY: the test's own memory.
                        unsafe { (at as *mut u64).write_volatile(frame as u64) };
                    }
                }
                for _ in 0..60 {
                    let at = watched + random.below(3000 * EACH / 8) * 8;
                    // SAFETY: the test's own memory.
                    unsafe { (at as *mut u64).write_volatile(frame as u64) };
                }
                let first = random.below(BIG / PAGE - 60);
                let lands = lands.clone();
                let land = std::thread::spawn(move || {
                    let now = vec![frame as u8 ^ i as u8 ^ 0x55; PAGE];
                    let started = std::time::Instant::now();
                    for pieces in (first..first + 55).collect::<Vec<_>>().chunks(4) {
                        let pieces: Vec<_> =
                            pieces.iter().map(|p| (p * PAGE + 8, (p + 1) * PAGE - 8, now.as_ptr() as usize)).collect();
                        let mut notes = crate::land::Notes::default();
                        // SAFETY: the bytes of `now`; nothing else lands here.
                        unsafe { lands.land_card(&pieces, 0, &mut notes) };
                        notes.flush();
                    }
                    started.elapsed().as_secs_f64() * 1e3
                });
                let ranges: Vec<(Arc<Shadow>, usize, usize)> = if i == 0 {
                    small.iter().cloned().chain([heap.clone()]).collect()
                } else {
                    (0..60).map(|_| small[random.below(4400)].clone()).chain([heap.clone()]).collect()
                };
                let started = std::time::Instant::now();
                submission(&ranges, 3);
                took[usize::from(i != 0)] += started.elapsed().as_secs_f64() * 1e3;
                let put = land.join().unwrap();
                if frame >= 2 {
                    landing += put;
                }
                heap.0.take_dirty();
            }
            if frame >= 2 {
                sum += took[0] + took[1];
                for k in 0..2 {
                    best[k] = best[k].min(took[k]);
                    asking[k] += took[k];
                }
            }
        }
        println!(
            "VICTORY_LIGHT_REFRESH {}: a frame's refreshes {:.2} ms in the mean; the submission of all copies {:.2} (best {:.2}), the 29 \
             others {:.2} (best {:.2}); the landing thread's puts {:.2}",
            crate::watch::light(),
            sum / (FRAMES - 2) as f64,
            asking[0] / (FRAMES - 2) as f64,
            best[0],
            asking[1] / (FRAMES - 2) as f64,
            best[1],
            landing / (FRAMES - 2) as f64,
        );
        #[cfg(feature = "diagnostics")]
        println!("per frame, as `crate::watch::asks`: {:?}", crate::watch::asks().map(|n| n / FRAMES as u64));
    }

    /// Where the relay's landing of W1's bytes, A, is planted in the flow of
    /// [`flow_with_a_landing`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Plant {
        /// T1: before the asking of the plan made again (the old hole).
        InHolds,
        /// T6: after that asking, before the new plan is made (the narrower
        /// hole: in the `again` closure).
        InAgain,
        /// After the new plan is made, before its check: the line has moved
        /// again, the plan must not be sent.
        AfterPlan,
    }

    /// How the submission's first asking (t1) is made: one for all
    /// (`ask_once`), `VICTORY_ASK_FIRST` (an early asking of part of the
    /// ranges, completed by `ask_uncovered`) or `VICTORY_ASK_BESIDE` (the
    /// asking thread's `AskBeside`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum First {
        Once,
        AskFirst,
        AskBeside,
    }

    struct Landed {
        out: super::Checked<u64>,
        /// The bytes the refresh over A took (0: the old A stood).
        copied: usize,
        /// The compare of the reader's CPU side with title memory over A, by
        /// bytes, after that refresh ([`Shadow::stale_against_title`]).
        stale: Option<crate::replan::StaleBytes>,
    }

    /// The flow of one submission whose plan is made again after a landing
    /// of W1's bytes, A (title memory written through the title's own
    /// address, which `watch::landing` tells the guards and not the
    /// journal), planted at `plant`; then the refresh of the reader copy R
    /// over A, which asks the standing asking's journal, and the byte compare
    /// of the count. With `ask_on` false, the least of up to 200 tries when
    /// the old A stood (another test's asking may end the one standing,
    /// which only heals it); single-threaded runs only.
    fn flow_with_a_landing(ask_on: bool, plant: Plant, how: First) -> Landed {
        use std::cell::Cell;
        use std::sync::atomic::{AtomicU64, Ordering};
        let region = title(8 * PAGE, false);
        // SAFETY: the test's own memory.
        unsafe { std::ptr::write_bytes(region as *mut u8, 1, 8 * PAGE) };
        let data = memory(8 * PAGE);
        let reader = Shadow::unbacked(region as u64, data, (8 * PAGE) as u64, false);
        reader.update(region, 8 * PAGE);
        let ranges = [(region, region + 8 * PAGE)];
        let (landed, len) = (region + 6 * PAGE, PAGE);
        let moves = AtomicU64::new(10);
        let mut least: Option<Landed> = None;
        for round in 0..200u8 {
            // The submission's asking (t1).
            match how {
                First::Once => crate::watch::ask_once(&ranges),
                First::AskFirst => {
                    crate::watch::ask_once(&[(region, region + 4 * PAGE)]);
                    crate::watch::ask_uncovered(&ranges);
                }
                First::AskBeside => {
                    let asking = crate::watch::AskBeside::start(ranges.to_vec()).expect("the asking thread");
                    assert!(asking.end(), "the beside asking was made");
                }
            }
            // The relay lands A after t1 and rebuilds the line (a move).
            let land = || {
                crate::watch::landing(landed, len);
                // SAFETY: the test's own memory.
                unsafe { std::ptr::write_bytes(landed as *mut u8, 2 + round, len) };
                moves.fetch_add(1, Ordering::AcqRel);
            };
            let first = Cell::new(true);
            let out = super::checked_flow(
                moves.load(Ordering::Acquire),
                |plan| {
                    if first.replace(false) {
                        if plant == Plant::InHolds {
                            land();
                        } else {
                            // Some other move of the line, no bytes.
                            moves.fetch_add(1, Ordering::AcqRel);
                        }
                    } else if plant == Plant::AfterPlan {
                        land();
                    }
                    super::plan_holds(*plan, || moves.load(Ordering::Acquire), || false)
                },
                || {
                    if plant == Plant::InAgain {
                        land();
                    }
                    // Made under the line's lock: the moves then.
                    Ok(Some(moves.load(Ordering::Acquire)))
                },
                |_| {},
                || {},
                super::reask_after_again(ask_on, &ranges),
                || moves.load(Ordering::Acquire),
                |plan| *plan,
                || false,
            );
            // The refresh over A, as the submission's: taken if not known unchanged.
            let copied = if matches!(out, super::Checked::Send(_)) {
                if reader.nothing_new(landed, len) { 0 } else { reader.update(landed, len) }
            } else {
                0
            };
            let stale = reader.stale_against_title(landed, len);
            crate::watch::ask_once_end();
            let found = Landed { out, copied, stale };
            if ask_on || plant == Plant::AfterPlan || found.copied == 0 {
                return found;
            }
            // Another test's asking healed it (copied > 0 with the switch off):
            // again.
            least = Some(found);
        }
        least.expect("one round at least")
    }

    /// T1's claim: after a plan made again the refresh takes the landed
    /// bytes A.
    fn the_landed_bytes_are_taken(ask_on: bool, plant: Plant, how: First) {
        let found = flow_with_a_landing(ask_on, plant, how);
        assert!(
            matches!(found.out, super::Checked::Send(_)) && found.copied > 0,
            "P0-1: the refresh over the landed bytes A took {} bytes, flow {:?} (replan_ask {}, {plant:?}, {how:?})",
            found.copied,
            found.out,
            u8::from(ask_on)
        );
    }

    /// T1 with `replan_ask` 1: the refresh takes the landed bytes.
    #[test]
    fn a_plan_made_again_is_followed_by_an_asking_that_sees_the_landing() {
        the_landed_bytes_are_taken(true, Plant::InHolds, First::Once);
    }

    /// T6 (narrower): T1 with the landing after the
    /// asking of the plan made again and before that plan is made (so it is
    /// in neither the asking nor the new plan). The new plan's `moves` is not
    /// the m0 read before the asking, so the asking is made once more.
    #[test]
    fn t6_a_landing_between_the_asking_and_the_new_plan_is_taken() {
        the_landed_bytes_are_taken(true, Plant::InAgain, First::Once);
    }

    /// T6 under `VICTORY_ASK_FIRST` and `VICTORY_ASK_BESIDE` (P1 (c)): the
    /// first asking is early / on its own thread, the asking after a plan
    /// made again is `ask_once` (it ends whatever stands and asks for all),
    /// so the landing is taken on those paths as well. (What the switches
    /// leave open is the FIRST plan under an old asking: P1-3, not this.)
    #[test]
    fn t6_holds_under_ask_first_and_ask_beside() {
        the_landed_bytes_are_taken(true, Plant::InAgain, First::AskFirst);
        the_landed_bytes_are_taken(true, Plant::InAgain, First::AskBeside);
        the_landed_bytes_are_taken(true, Plant::InHolds, First::AskFirst);
        the_landed_bytes_are_taken(true, Plant::InHolds, First::AskBeside);
    }

    /// The same under those switches with `replan_ask` 0: the hole.
    #[test]
    fn the_hole_is_there_under_ask_first_and_ask_beside_with_replan_ask_off() {
        for how in [First::AskFirst, First::AskBeside] {
            assert_eq!(flow_with_a_landing(false, Plant::InAgain, how).copied, 0, "{how:?}: today the standing asking says nothing of A");
        }
    }

    /// A landing after the new plan is made, before its check: the line
    /// moved, the plan is not sent (it waits), with `replan_ask` on or off.
    #[test]
    fn a_landing_after_the_new_plan_is_waited_for_not_sent() {
        for ask_on in [true, false] {
            let found = flow_with_a_landing(ask_on, Plant::AfterPlan, First::Once);
            assert_eq!(found.out, super::Checked::Wait(super::NotOnCard::LineMoved), "replan_ask {}", u8::from(ask_on));
        }
    }

    /// T1 with `replan_ask` 0 must FAIL (the control that it can): the same
    /// claim, with today's flow, panics with 0 bytes taken.
    #[test]
    fn t1_fails_with_replan_ask_off() {
        let failed = std::panic::catch_unwind(|| the_landed_bytes_are_taken(false, Plant::InHolds, First::Once));
        assert!(failed.is_err(), "T1 passed with replan_ask 0: the hole is not reachable here, or the test is blind");
    }

    /// T6 with `replan_ask` 0 must FAIL too.
    #[test]
    fn t6_fails_with_replan_ask_off() {
        let failed = std::panic::catch_unwind(|| the_landed_bytes_are_taken(false, Plant::InAgain, First::Once));
        assert!(failed.is_err(), "T6 passed with replan_ask 0: the hole is not reachable here, or the test is blind");
    }

    /// The same flow with `replan_ask` 0, today's: no asking after the plan
    /// made again, the refresh takes nothing of the landed bytes (the hole of
    /// P0-1, and the control of the test above: that it can fail).
    #[test]
    fn without_the_switch_the_landed_bytes_are_not_taken_which_is_the_hole() {
        assert_eq!(flow_with_a_landing(false, Plant::InHolds, First::Once).copied, 0, "today: the standing asking's journal knows nothing of the landing");
    }

    /// Count 2, planted: the compare of
    /// the reader's CPU side with title memory, by bytes, after the last
    /// refresh. With `replan_ask` 0 it must show stale bytes (A, a page), in
    /// the class "none of the others"; with 1 none. With the hook removed
    /// (the dropped range never given to the compare) the count shows 0, and
    /// the test says so: a zero is worth what this shows the count can see.
    #[test]
    fn the_byte_count_sees_the_old_bytes_with_ask_off_and_not_with_ask_on() {
        use crate::replan::StaleKind;
        let off = flow_with_a_landing(false, Plant::InAgain, First::Once);
        let stale = off.stale.expect("readable");
        assert_eq!(stale.bytes, PAGE, "ask 0: the whole landed page is old in the reader");
        assert_eq!(stale.compared, PAGE);
        assert!(matches!(stale.kind, StaleKind::None | StaleKind::Uncovered), "ask 0: not marked, not noted: {:?}", stale.kind);
        let on = flow_with_a_landing(true, Plant::InAgain, First::Once);
        assert_eq!(on.stale.expect("readable").bytes, 0, "ask 1: the refresh took A");
        // The pipeline into the tally: the dropped range registered, compared
        // after the flush, counted (the hook), and the hook removed.
        let reader = {
            let region = title(2 * PAGE, false);
            // SAFETY: the test's own memory.
            unsafe { std::ptr::write_bytes(region as *mut u8, 1, 2 * PAGE) };
            let reader = Shadow::unbacked(region as u64, memory(2 * PAGE), (2 * PAGE) as u64, false);
            reader.update(region, 2 * PAGE);
            // Title memory changes, the reader is not refreshed: old bytes.
            // SAFETY: the test's own memory.
            unsafe { std::ptr::write_bytes((region + 16) as *mut u8, 9, 100) };
            (reader, region)
        };
        let tally = |slot: usize| crate::replan::GLOBAL.peek(slot);
        let before = (tally(crate::replan::STALE_PIECES), tally(crate::replan::STALE_BYTES), tally(crate::replan::COMPARED));
        // The hook removed: nothing registered.
        super::compare_stale_pieces();
        assert_eq!(tally(crate::replan::STALE_PIECES), before.0, "hook removed: stale 0 (blind)");
        super::CHECK_STALE.lock().unwrap().push((reader.0.clone(), reader.1, PAGE, true));
        super::compare_stale_pieces();
        assert_eq!(tally(crate::replan::STALE_PIECES), before.0 + 1, "hook in: one stale range");
        assert_eq!(tally(crate::replan::STALE_BYTES), before.1 + 100);
        assert_eq!(tally(crate::replan::COMPARED), before.2 + 1);
    }

    /// `VICTORY_PRELUDE_SHARED_ALLOC` (`Batch::add`'s last-key cache): a
    /// cached batch makes every decision the plain one makes, whatever
    /// changes `ahead` and `refreshes` in between: a kept range, a narrowed
    /// ahead range, a refresh entry moved by a flush, a full flush.
    #[test]
    fn the_last_key_cache_of_add_changes_no_decision() {
        let region = title(PAGE, false);
        // SAFETY: the test's own memory.
        unsafe { std::ptr::write_bytes(region as *mut u8, 0x5a, PAGE) };
        crate::watch::ask_once(&[(region, region + PAGE)]);
        let data_a = memory(128);
        let data_b = memory(128);
        assert!(!data_a.is_null() && !data_b.is_null());
        let a = Shadow::unbacked(region as u64, data_a, 128, false);
        let b = Shadow::unbacked((region + 256) as u64, data_b, 128, false);
        let ka = Arc::as_ptr(&a) as usize;
        let mut plain = Batch::default();
        let mut cached = Batch { last_cache: true, ..Batch::default() };
        let state = |batch: &Batch| {
            let mut refreshes: Vec<(usize, usize, usize)> = batch
                .refreshes
                .iter()
                .map(|(s, from, to)| (Arc::as_ptr(s) as usize, *from, *to))
                .collect();
            refreshes.sort_unstable();
            let mut index: Vec<(usize, usize)> = batch.index.iter().map(|(k, at)| (*k, *at)).collect();
            index.sort_unstable();
            (refreshes, index)
        };
        let run = |batch: &mut Batch, phase: u8| match phase {
            0 => {
                batch.add(&a, region, 16);
                batch.add(&a, region, 16);
                batch.add(&a, region + 16, 16);
                batch.add(&b, region + 256, 16);
            }
            1 => {
                batch.ahead_insert(ka, (region, region + 0x100));
                batch.add(&a, region + 32, 16);
            }
            2 => {
                // Narrower than the last kept range: must not be trusted.
                batch.ahead_insert(ka, (region, region + 16));
                batch.add(&a, region + 32, 16);
            }
            3 => {
                // The last entry moves into the flushed one's place.
                batch.flush_one(&a);
                batch.add(&b, region + 272, 16);
            }
            4 => {
                batch.add(&a, region, 16);
                batch.title_written();
            }
            _ => {}
        };
        for phase in 0..5 {
            run(&mut plain, phase);
            run(&mut cached, phase);
            assert_eq!(state(&plain), state(&cached), "after phase {phase}");
        }
        crate::watch::ask_once_end();
    }

    /// `VICTORY_PRELUDE_SHARED_ALLOC`: one submission's preludes share one
    /// command allocator, and D3D12 lets at most one list of it record at a
    /// time. The guard refuses a second list; in production `&mut self` and
    /// the submitting thread's loop record them one after another.
    #[test]
    fn a_shared_prelude_allocator_records_one_list_at_a_time() {
        let mut shared = super::SharedPreludeAlloc { allocator: None, recording: false };
        assert!(shared.begin_recording(), "the first list may record");
        assert!(
            !shared.begin_recording(),
            "a second list must not record on an allocator whose list is still open"
        );
        shared.end_recording();
        assert!(shared.begin_recording(), "after a close the next list may record");
    }

    /// The shared allocator goes back to the pool only when its holder is
    /// dropped (at a flight's landing, or after the synchronous wait): a
    /// later submission never resets one the GPU may still be running lists
    /// from.
    #[test]
    fn a_shared_prelude_allocator_returns_to_the_pool_only_when_dropped() {
        use windows::core::Interface;
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        if super::host().is_none() {
            return;
        }
        let raw = |a: &super::SharedPreludeAlloc| a.allocator().map(|a| a.as_raw() as usize);
        let mut parked: Vec<_> = super::SHARED_PRELUDE_ALLOCS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        let a = super::SharedPreludeAlloc::take().expect("an allocator");
        let a_raw = raw(&a).expect("its allocator");
        let b = super::SharedPreludeAlloc::take().expect("another allocator");
        assert_ne!(raw(&b), Some(a_raw), "two live shared allocators are never one");
        drop(a);
        let c = super::SharedPreludeAlloc::take().expect("an allocator");
        assert_eq!(raw(&c), Some(a_raw), "a dropped allocator came back to the pool");
        drop(b);
        drop(c);
        // Leave the pool as it was found: everything in it is free.
        let mut pool = super::SHARED_PRELUDE_ALLOCS.lock().unwrap_or_else(|e| e.into_inner());
        for allocator in parked.drain(..) {
            if pool.len() < super::SHARED_PRELUDE_ALLOCS_KEPT {
                pool.push(allocator);
            }
        }
    }
}

#[cfg(test)]
mod batch {   // Batch::texture_due lives here; `mod tests` is already taken at the top of this file
    use super::Batch;
    use std::sync::Arc;

    #[test]
    fn a_texture_is_checked_once_per_submission() {
        let mut batch = Batch::default();
        let (a, b) = (Arc::new([0u8; 16]), Arc::new([0u8; 16]));
        // The first list sampling each texture checks it ...
        assert!(batch.texture_due(&a));
        assert!(batch.texture_due(&b));
        // ... later lists of the same submission do not.
        assert!(!batch.texture_due(&a));
        assert!(!batch.texture_due(&a.clone()));
        assert!(!batch.texture_due(&b));
    }

    #[test]
    fn title_writes_make_textures_due_again() {
        let mut batch = Batch::default();
        let a = Arc::new(1u32);
        assert!(batch.texture_due(&a));
        assert!(!batch.texture_due(&a));
        // A copy into title memory or work that may write it may have
        // changed the texture's memory.
        batch.title_written();
        assert!(batch.texture_due(&a));
        assert!(!batch.texture_due(&a));
        // A fresh submission starts over.
        let mut next = Batch::default();
        assert!(next.texture_due(&a));
    }

    /// `VICTORY_WRITTEN_AT` (#3524 fc05a1b5): a write of ours into title
    /// memory makes due again only the textures that read the written
    /// bytes; one refreshed before a write elsewhere is not checked again.
    /// The old path (`title_written`) and an aliased or empty write make
    /// every texture due again, as before.
    #[test]
    fn title_writes_at_range_only_invalidate_overlapping_textures() {
        let mut batch = Batch::default();
        let (a, b, c) = (Arc::new(1u32), Arc::new(2u32), Arc::new(3u32));
        assert!(batch.texture_due_at(&a, (0x1000, 0x1000)));
        assert!(batch.texture_due_at(&b, (0x4000, 0x1000)));
        // One that reads all of title memory (as `texture_due` notes it).
        assert!(batch.texture_due(&c));
        // A write elsewhere: `a` and `b` stay refreshed.
        batch.title_written_at(0x2000, 0x100);
        assert!(!batch.texture_due_at(&a, (0x1000, 0x1000)));
        assert!(!batch.texture_due_at(&b, (0x4000, 0x1000)));
        assert!(batch.texture_due(&c), "a texture of unknown memory is due after any write");
        // A write over `a` (its last byte) makes only `a` due again.
        batch.title_written_at(0x1fff, 0x100);
        assert!(batch.texture_due_at(&a, (0x1000, 0x1000)));
        assert!(!batch.texture_due_at(&b, (0x4000, 0x1000)));
        // Right after `b`'s end: none.
        batch.title_written_at(0x5000, 0x10);
        assert!(!batch.texture_due_at(&b, (0x4000, 0x1000)));
        // An empty write does all of it, as before.
        batch.title_written_at(0x9000, 0);
        assert!(batch.texture_due_at(&b, (0x4000, 0x1000)));
        // The old path forgets them all.
        batch.title_written();
        assert!(batch.texture_due_at(&a, (0x1000, 0x1000)));
        assert!(batch.texture_due_at(&b, (0x4000, 0x1000)));
    }

    /// The hashing a submission does for textures in physical-page memory,
    /// with every list checking the textures it samples (before) and with
    /// each checked once (after). Run with
    /// `cargo test --release -p victory-gpu -- --ignored --nocapture texture_checks`.
    #[test]
    #[ignore = "benchmark"]
    fn texture_checks_per_submission() {
        const TEXTURES: usize = 48;
        const SIZE: usize = 4 << 20;
        const LISTS: usize = 12;
        let textures: Vec<Arc<Vec<u8>>> = (0..TEXTURES)
            .map(|t| Arc::new((0..SIZE).map(|i| (i * 31 + t) as u8).collect()))
            .collect();
        let submit = |dedupe: bool| {
            let mut batch = Batch::default();
            let mut hashed = 0usize;
            let started = std::time::Instant::now();
            for _ in 0..LISTS {
                for t in &textures {
                    if !dedupe || batch.texture_due(t) {
                        std::hint::black_box(blake3::hash(t));
                        hashed += 1;
                    }
                }
            }
            (started.elapsed(), hashed)
        };
        submit(false); // warm up
        let (before, n_before) = submit(false);
        let (after, n_after) = submit(true);
        assert_eq!((n_before, n_after), (TEXTURES * LISTS, TEXTURES));
        println!(
            "{LISTS} lists sampling {TEXTURES} textures of {} MiB: \
             before {n_before} hashes in {before:?}, after {n_after} in {after:?} ({:.1}x)",
            SIZE >> 20,
            before.as_secs_f64() / after.as_secs_f64()
        );
    }

    #[test]
    fn vram_idle_ms_scales_with_pressure() {
        let vram_idle_ms = |memory| super::vram_idle_for(memory, false);
        let keeps = |memory| super::vram_idle_for(memory, true);
        let gib = 1024 * 1024 * 1024;
        assert_eq!(keeps(Some([100, 67, 0, 0])), 600_000);
        assert_eq!(keeps(Some([100, 68, 0, 0])), 30_000);
        assert_eq!(keeps(Some([100, 75, 0, 0])), 2_500);
        assert_eq!(keeps(Some([100, 85, 0, 0])), 1_000);
        assert_eq!(keeps(None), 5_000);
        // Normal (< 75%)
        assert_eq!(vram_idle_ms(Some([10 * gib, 0, 0, 0])), 5_000);
        assert_eq!(vram_idle_ms(Some([10 * gib, 7 * gib, 0, 0])), 5_000);
        assert_eq!(vram_idle_ms(Some([100, 74, 0, 0])), 5_000);
        // Moderate (75%..85%)
        assert_eq!(vram_idle_ms(Some([100, 75, 0, 0])), 2_500);
        assert_eq!(vram_idle_ms(Some([100, 84, 0, 0])), 2_500);
        // High (>= 85%, including over-budget)
        assert_eq!(vram_idle_ms(Some([100, 85, 0, 0])), 1_000);
        assert_eq!(vram_idle_ms(Some([10 * gib, 12 * gib, 0, 0])), 1_000);
        // Missing or zero budget falls back to normal
        assert_eq!(vram_idle_ms(None), 5_000);
        assert_eq!(vram_idle_ms(Some([0, 100, 0, 0])), 5_000);
    }

    #[test]
    fn textures_are_kept_while_the_card_has_room() {
        use super::vram_keep;
        let gib = 1 << 30;
        assert_eq!(vram_keep(100 * gib, 87 * gib).0, 600_000);
        // Past it: the longest idle ones, enough to come down to 85 %.
        let (ms, bytes) = vram_keep(100 * gib, 90 * gib);
        assert_eq!((ms, bytes), (5_000, 5 * gib));
        assert_eq!(vram_keep(100 * gib, 120 * gib), (1_500, 35 * gib));
        assert_eq!(vram_keep(0, 7).0, 5_000);
    }

    #[test]
    fn ram_idle_ms_scales_with_pressure() {
        let ram_idle_ms = |avail| super::ram_idle_for(avail, false);
        assert_eq!(super::ram_idle_for(Some(12 << 30), true), 300_000);
        assert_eq!(super::ram_idle_for(Some((12 << 30) - 1), true), 10_000);
        assert_eq!(super::ram_idle_for(None, true), 10_000);
        let gib = 1024 * 1024 * 1024;
        // Normal (>= 4 GiB)
        assert_eq!(ram_idle_ms(Some(8 * gib)), 10_000);
        assert_eq!(ram_idle_ms(Some(4 * gib)), 10_000);
        // Moderate (2 GiB..4 GiB)
        assert_eq!(ram_idle_ms(Some(4 * gib - 1)), 5_000);
        assert_eq!(ram_idle_ms(Some(2 * gib)), 5_000);
        // High (< 2 GiB)
        assert_eq!(ram_idle_ms(Some(2 * gib - 1)), 2_000);
        assert_eq!(ram_idle_ms(Some(0)), 2_000);
        // Missing falls back to normal
        assert_eq!(ram_idle_ms(None), 10_000);
    }

    /// The memory line keeps its shape: log tools read it by these words.
    #[test]
    fn memory_line_shape() {
        let mib = 1 << 20;
        let line = super::memory_line(
            [18_000 * mib, 9_000 * mib, 51_100 * mib, 20_100 * mib, 3_000 * mib],
            123_456,
            [10_300 * mib, 10_400 * mib, 15_900 * mib, 6_200 * mib],
            Some(false),
        );
        assert_eq!(
            line,
            "memory limits: process 18000 MB private, 9000 MB working set, 123456 page faults; commit 31000 of 51100 MB, 3000 MB physical free; card's own 10400 of 10300 MB; shared with the card 6200 of 15900 MB; GPU upload heaps no"
        );
        // No adapter: the card's part reads zero, and commit never goes below zero.
        assert!(super::memory_line([0, 0, 1, 2 * mib, 0], 0, [0; 4], None).contains("commit 0 of 0 MB"));
        assert!(super::memory_line([0; 5], 0, [0; 4], None).ends_with("; GPU upload heaps unknown"));
        assert!(super::memory_line([0; 5], 0, [0; 4], Some(true)).ends_with("; GPU upload heaps yes"));
    }
}

#[cfg(test)]
mod retired_batch_tests {
    use super::{Retired, merge_retired};

    fn stamps(q: &std::collections::VecDeque<(u64, Retired)>) -> Vec<u64> {
        q.iter().map(|e| e.0).collect()
    }

    /// A batch goes in number order, behind entries of its numbers, so the
    /// prefix `bury` drops is the same as had each gone in at once (sorted).
    #[test]
    fn a_late_batch_keeps_the_list_in_number_order() {
        let any = |n: u64| (n, Retired::Any(Box::new(n)));
        let mut q: std::collections::VecDeque<_> = [1, 3, 3, 7].into_iter().map(any).collect();
        let mut batch: Vec<_> = [8, 2, 3, 0, 9].into_iter().map(any).collect();
        merge_retired(&mut q, &mut batch);
        assert!(batch.is_empty());
        assert_eq!(stamps(&q), [0, 1, 2, 3, 3, 3, 7, 8, 9]);
        let mut none = Vec::new();
        merge_retired(&mut q, &mut none);
        assert_eq!(q.len(), 9);
    }

    /// Nothing is dropped by batching: every object is still held until
    /// the list lets it go.
    #[test]
    fn batched_objects_live_until_the_list_drops_them() {
        let alive = std::sync::Arc::new(());
        let mut q = std::collections::VecDeque::new();
        let mut batch: Vec<(u64, Retired)> = (0..300).map(|n| (n % 7, Retired::Any(Box::new(alive.clone())))).collect();
        merge_retired(&mut q, &mut batch);
        assert_eq!(std::sync::Arc::strong_count(&alive), 301);
        q.clear();
        assert_eq!(std::sync::Arc::strong_count(&alive), 1);
    }

    #[test]
    fn sweep_interval_and_removed_fence_sentinel() {
        assert_eq!(super::Host::sweep_every_ms(false), 15_000);
        assert_eq!(super::Host::sweep_every_ms(true), 1_500);
        assert!(super::fence_device_removed(u64::MAX));
        assert!(!super::fence_device_removed(u64::MAX - 1));
    }
}

#[cfg(test)]
mod retired_watermark_tests {
    use super::{
        BURY_SKIP_HERE, RETIRED, RETIRED_OLDEST, Retired, bury_lagged, note_retired_oldest,
    };
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// `bury_lagged` walks every shard, so these two tests do not run beside
    /// each other (they would drop each other's entries).
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Dropped when the retired object is let go.
    struct Flag(Arc<AtomicBool>);

    impl Drop for Flag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    /// Put `at` into shard `shard` in number order (as `push_retired` does)
    /// and note the watermark, as that path does.
    fn push_into(shard: usize, at: u64, dropped: &Arc<AtomicBool>) {
        let mut queue = RETIRED[shard].lock().unwrap_or_else(|e| e.into_inner());
        let entry = (at, Retired::Any(Box::new(Flag(dropped.clone()))));
        let index = queue.partition_point(|e| e.0 <= at);
        queue.insert(index, entry);
        note_retired_oldest(shard, &queue);
    }

    fn clear(shard: usize) {
        let mut queue = RETIRED[shard].lock().unwrap_or_else(|e| e.into_inner());
        queue.clear();
        note_retired_oldest(shard, &queue);
    }

    fn wait_dropped(flag: &AtomicBool, ms: u64) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < deadline {
            if flag.load(Ordering::Acquire) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        flag.load(Ordering::Acquire)
    }

    /// `VICTORY_LOCK_TRIM`: the watermark leaves a shard whose oldest entry
    /// has not finished alone, and drops exactly what a lock-every-shard bury
    /// would. `must fail` control below shows the skip is not blind.
    #[test]
    fn a_shard_whose_oldest_has_not_finished_is_left_alone() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let due = Arc::new(AtomicBool::new(false));
        let later = Arc::new(AtomicBool::new(false));
        push_into(60, 5, &due);
        push_into(61, 100, &later);
        BURY_SKIP_HERE.with(|skip| skip.set(Some(true)));
        bury_lagged(50, 0);
        assert!(wait_dropped(&due, 2000), "the entry that finished is dropped");
        assert!(!later.load(Ordering::Acquire), "the one that has not is kept");
        // And the kept one goes at the next bury that reaches it.
        bury_lagged(100, 0);
        assert!(wait_dropped(&later, 2000), "the kept entry goes once due");
        clear(60);
        clear(61);
        BURY_SKIP_HERE.with(|skip| skip.set(None));
    }

    /// Must fail: a watermark trusted blindly (here stored too high by hand,
    /// as a push that forgot to lower it would leave it) skips a shard with a
    /// due entry, and nothing is dropped. `bury_lagged` restores the true
    /// watermark after every push and drain, so the live path cannot leave it
    /// so; this shows the counter is not blind to what it guards.
    #[test]
    fn a_wrong_watermark_would_hold_a_due_entry() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let due = Arc::new(AtomicBool::new(false));
        push_into(62, 5, &due);
        RETIRED_OLDEST[62].0.store(u64::MAX, Ordering::Release);
        BURY_SKIP_HERE.with(|skip| skip.set(Some(true)));
        bury_lagged(5, 0);
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(!due.load(Ordering::Acquire), "a trusted-high watermark skips a due entry");
        // The true watermark (recomputed from the queue) drops it.
        note_retired_oldest(62, &RETIRED[62].lock().unwrap_or_else(|e| e.into_inner()));
        bury_lagged(5, 0);
        assert!(wait_dropped(&due, 2000), "with the right watermark it goes");
        clear(62);
        BURY_SKIP_HERE.with(|skip| skip.set(None));
    }
}

/// HOMES-2-REVIEW-1 P1-2: no logged run has ever placed a CPU-mapped copy,
/// so a CPU store into `D3D12_HEAP_TYPE_GPU_UPLOAD` memory reaching the card
/// was unproven. This asks the real adapter, in both directions, and
/// compares every byte. Run alone:
///
/// `cargo test -p victory-gpu --lib -- --ignored --exact --nocapture --test-threads=1 host::gpu_upload_canary::card_gpu_upload_cpu_store_reaches_card`
#[cfg(test)]
mod gpu_upload_canary {
    use super::*;

    const SIZE: usize = 1 << 20;

    /// A per-byte pattern: every byte of the range is read and compared.
    fn pattern(i: usize) -> u8 {
        (i as u8) ^ ((i >> 8) & 0xff) as u8 ^ ((i >> 16) & 0xff) as u8 ^ 0x5a
    }

    fn other(i: usize) -> u8 {
        pattern(i) ^ 0xa5
    }

    fn buffer_desc(size: u64) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(1),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_NONE,
            ..Default::default()
        }
    }

    fn adapter_text(device: &ID3D12Device) -> String {
        let name = |text: &[u16]| -> String {
            text.iter().take_while(|&&c| c != 0).map(|&c| char::from_u32(c as u32).unwrap_or('?')).collect()
        };
        // SAFETY: plain DXGI queries on a live device.
        unsafe {
            // The adapter the device was made on, by its LUID (as the
            // runtime does); the device need not offer IDXGIDevice.
            let adapter = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
                .and_then(|factory| factory.EnumAdapterByLuid::<IDXGIAdapter1>(device.GetAdapterLuid()));
            match adapter {
                Ok(adapter) => match adapter.GetDesc1() {
                    Ok(desc) => {
                        format!("{} (vendor {:#x}, flags {:#x})", name(&desc.Description), desc.VendorId, desc.Flags)
                    }
                    Err(e) => format!("unknown (GetDesc1: {e})"),
                },
                Err(e) => format!("unknown (EnumAdapterByLuid: {e})"),
            }
        }
    }

    fn differs(back: *const u8, want: fn(usize) -> u8) -> (usize, Option<usize>) {
        let (mut bad, mut first) = (0usize, None);
        for i in 0..SIZE {
            // SAFETY: the caller's mapping of SIZE bytes.
            if unsafe { back.add(i).read_volatile() } != want(i) {
                bad += 1;
                first.get_or_insert(i);
            }
        }
        (bad, first)
    }

    fn wait(queue: &ID3D12CommandQueue, fence: &ID3D12Fence, value: u64) {
        // SAFETY: a live queue and fence of the test's.
        unsafe { queue.Signal(fence, value) }.unwrap();
        // A null event: returns when the card has reached the value.
        // SAFETY: a live queue and fence of the test's.
        unsafe { fence.SetEventOnCompletion(value, HANDLE::default()) }.unwrap();
    }

    #[test]
    #[ignore = "opens the card; needs the real adapter; run alone (--ignored --exact --nocapture)"]
    fn card_gpu_upload_cpu_store_reaches_card() {
        let Some(host) = host() else {
            println!("CANARY FAIL: no D3D12 device");
            panic!("CANARY FAIL: no D3D12 device");
        };
        let device = &host.device;
        let adapter = adapter_text(device);
        // SAFETY: a feature query writing its own struct.
        let supported = unsafe {
            let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
            let ok = device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS16,
                    (&raw mut options).cast(),
                    size_of_val(&options) as u32,
                )
                .is_ok();
            ok && options.GPUUploadHeapSupported.as_bool()
        };
        println!("CANARY adapter={adapter}");
        println!("CANARY GPUUploadHeapSupported={supported}");
        assert!(supported, "CANARY FAIL: GPUUploadHeapSupported is false (no CPU-mapped card memory)");
        assert!(!adapter.contains("flags 0x2"), "CANARY FAIL: not the real adapter: {adapter}");

        // A buffer in card memory the CPU maps, as `mapped_card_buffer`
        // makes it for the non-shader-written buffers WC_BAR places.
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_GPU_UPLOAD,
            ..Default::default()
        };
        let mut gpu: Option<ID3D12Resource> = None;
        // SAFETY: creation with a valid description.
        let made = unsafe {
            device.CreateCommittedResource(
                &heap,
                not_resident(),
                &buffer_desc(SIZE as u64),
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut gpu,
            )
        };
        if let Err(e) = made {
            println!("CANARY FAIL: CreateCommittedResource(GPU_UPLOAD): {e}");
            panic!("CANARY FAIL: CreateCommittedResource(GPU_UPLOAD): {e}");
        }
        let gpu = gpu.expect("a resource");
        if let Err(e) = resident(device, &gpu).and_then(|()| mapped(device)) {
            println!("CANARY FAIL: make resident/mapped: {e}");
            panic!("CANARY FAIL: make resident/mapped: {e}");
        }
        let mut data = std::ptr::null_mut();
        // SAFETY: mapping the test's own resource.
        if let Err(e) = unsafe { gpu.Map(0, None, Some(&mut data)) } {
            println!("CANARY FAIL: Map: {e}");
            panic!("CANARY FAIL: Map: {e}");
        }
        for i in 0..SIZE {
            // SAFETY: inside the mapping.
            unsafe { data.cast::<u8>().add(i).write_volatile(pattern(i)) };
        }
        // SAFETY: the mapping, written above.
        unsafe { gpu.Unmap(0, None) };

        let readback_heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_READBACK,
            ..Default::default()
        };
        let mut readback: Option<ID3D12Resource> = None;
        // SAFETY: creation with a valid description.
        let made = unsafe {
            device.CreateCommittedResource(
                &readback_heap,
                D3D12_HEAP_FLAG_NONE,
                &buffer_desc(SIZE as u64),
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut readback,
            )
        };
        if let Err(e) = made {
            println!("CANARY FAIL: CreateCommittedResource(READBACK): {e}");
            panic!("CANARY FAIL: CreateCommittedResource(READBACK): {e}");
        }
        let readback = readback.expect("a readback resource");
        let queue: ID3D12CommandQueue = unsafe {
            device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .expect("a queue")
        };
        // SAFETY: plain D3D12 object creation on a live device.
        let (allocator, list, fence) = unsafe {
            let allocator: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("an allocator");
            let list: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                .expect("a list");
            let fence: ID3D12Fence = device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
            (allocator, list, fence)
        };
        // The card copies what the CPU stored into the mapping.
        // SAFETY: the test's own list and resources.
        unsafe { list.CopyBufferRegion(&readback, 0, &gpu, 0, SIZE as u64) };
        // SAFETY: the test's own list.
        unsafe { list.Close() }.expect("close");
        unsafe { queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]) };
        wait(&queue, &fence, 1);
        let mut back = std::ptr::null_mut();
        // SAFETY: mapping the test's own readback resource after the fence.
        if let Err(e) = unsafe { readback.Map(0, None, Some(&mut back)) } {
            println!("CANARY FAIL: Map(readback): {e}");
            panic!("CANARY FAIL: Map(readback): {e}");
        }
        let (bad, first) = differs(back.cast::<u8>(), pattern);
        // SAFETY: the mapping.
        unsafe { readback.Unmap(0, None) };
        println!("CANARY direction 1 (CPU store into the mapping reaches the card): {bad} of {SIZE} bytes differ, first {first:?}");

        // The other direction, if legal: the card writes the mapped buffer
        // and the CPU reads it through the same mapping.
        let upload_heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_UPLOAD,
            ..Default::default()
        };
        let mut upload: Option<ID3D12Resource> = None;
        // SAFETY: creation with a valid description.
        let made = unsafe {
            device.CreateCommittedResource(
                &upload_heap,
                D3D12_HEAP_FLAG_NONE,
                &buffer_desc(SIZE as u64),
                D3D12_RESOURCE_STATE_GENERIC_READ,
                None,
                &mut upload,
            )
        };
        let mut back2 = 0usize;
        if made.is_ok()
            && let Some(upload) = &upload
        {
            let mut src = std::ptr::null_mut();
            // SAFETY: mapping the test's own upload resource.
            if unsafe { upload.Map(0, None, Some(&mut src)) }.is_ok() {
                for i in 0..SIZE {
                    // SAFETY: inside the mapping.
                    unsafe { src.cast::<u8>().add(i).write_volatile(other(i)) };
                }
                // SAFETY: the mapping.
                unsafe { upload.Unmap(0, None) };
                // SAFETY: plain D3D12 object creation on a live device.
                let (allocator, list) = unsafe {
                    let allocator: ID3D12CommandAllocator =
                        device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("an allocator");
                    let list: ID3D12GraphicsCommandList = device
                        .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                        .expect("a list");
                    (allocator, list)
                };
                // SAFETY: the test's own list and resources.
                unsafe { list.CopyBufferRegion(&gpu, 0, upload, 0, SIZE as u64) };
                // SAFETY: the test's own list.
                unsafe { list.Close() }.expect("close");
                unsafe { queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]) };
                wait(&queue, &fence, 2);
                let mut seen = std::ptr::null_mut();
                // SAFETY: mapping the test's own resource after the fence.
                if unsafe { gpu.Map(0, None, Some(&mut seen)) }.is_ok() {
                    let (bad, first) = differs(seen.cast::<u8>(), other);
                    back2 = bad;
                    // SAFETY: the mapping.
                    unsafe { gpu.Unmap(0, None) };
                    println!("CANARY direction 2 (a card write reaches the CPU's read of the mapping): {bad} of {SIZE} bytes differ, first {first:?}");
                } else {
                    println!("CANARY direction 2: Map refused");
                }
            } else {
                println!("CANARY direction 2: Map(upload) refused");
            }
        } else {
            println!("CANARY direction 2: no upload buffer");
        }

        if bad == 0 {
            println!("CANARY PASS: GPUUploadHeapSupported={supported}, every byte of the CPU store reached the card");
        } else {
            println!("CANARY FAIL: {bad} of {SIZE} bytes of the CPU store did not reach the card");
        }
        assert_eq!(bad, 0, "CANARY FAIL: a CPU store into the GPU upload mapping did not reach the card");
        let _ = back2;
    }
}
