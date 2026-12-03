//! Fences: a 64-bit value and the events waiting for it. Nothing runs on a
//! GPU yet, so only signals (the title's, later our queues') move one.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::object::{self, E_NOTIMPL, FENCE, HRESULT, Iid, Object, S_OK, Table, This, guid};
use crate::resource::PAGEABLE_IIDS;

pub(crate) const FENCE_IIDS: [Iid; 5] = [
    guid(
        0x0a753dcf,
        0xc4d8,
        0x4b91,
        [0xad, 0xf6, 0xbe, 0x5a, 0x60, 0xd9, 0x5a, 0x76],
    ),
    // ID3D12Fence1.
    guid(
        0x433685fe,
        0xe22b,
        0x4ca0,
        [0xa8, 0xdb, 0xb5, 0xb4, 0xf4, 0xdd, 0x0e, 0x4a],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

#[repr(C)]
struct Fence {
    object: Object,
    /// Titles also read it straight from memory, at the fence's GPU
    /// address.
    value: AtomicU64,
    flags: u32,
    /// Events to set once the value reaches theirs (handles as integers).
    waiters: Mutex<Vec<(u64, usize)>>,
}

fn fence<'a>(this: This) -> &'a Fence {
    // SAFETY: called from fence methods only.
    unsafe { &*this.cast::<Fence>() }
}

pub(crate) extern "system" fn create(
    _: This,
    initial: u64,
    flags: u32,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    tracing::debug!(initial, flags, "fence");
    let fence = Box::new(Fence {
        object: Object::new(&FUNCTIONS),
        value: AtomicU64::new(initial),
        flags,
        waiters: Mutex::new(Vec::new()),
    });
    object::hand_out(FENCE, fence, iid, &FENCE_IIDS, out)
}

fn set_event(event: usize) {
    #[cfg(windows)]
    // SAFETY: the title passed an event handle.
    unsafe {
        #[cfg(feature = "diagnostics")]
        let began = crate::timeline::on().then(crate::timeline::ticks);
        let _set = windows_sys::Win32::System::Threading::SetEvent(event as *mut c_void);
        #[cfg(feature = "diagnostics")]
        if _set != 0 {
            crate::timeline::FenceWake::Event.told_at(event, began);
        }
    };
    #[cfg(not(windows))]
    let _ = event;
}

extern "system" fn query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    object::answer(
        FENCE,
        iid,
        object::is(iid, &FENCE_IIDS).then_some(this),
        out,
    )
}
extern "system" fn release(this: This) -> u32 {
    object::release_boxed::<Fence>(this)
}
pub(crate) extern "system" fn completed(this: This) -> u64 {
    fence(this).value.load(Ordering::Acquire)
}
/// The title's `GetCompletedValue`.
extern "system" fn completed_called(this: This) -> u64 {
    let value = completed(this);
    #[cfg(all(windows, feature = "diagnostics"))]
    crate::timeline::polled(this as usize, value);
    value
}
extern "system" fn set_event_on_completion(this: This, value: u64, event: *mut c_void) -> HRESULT {
    #[cfg(all(windows, feature = "diagnostics"))]
    if event.is_null() {
        crate::timeline::TitleWait::Fence.seen();
    }
    let fence = fence(this);
    let mut waiters = fence.waiters.lock().unwrap_or_else(|e| e.into_inner());
    if fence.value.load(Ordering::Acquire) >= value {
        if !event.is_null() {
            set_event(event as usize);
        }
        return S_OK;
    }
    #[cfg(all(windows, feature = "diagnostics"))]
    crate::timeline::told("an event asked for", this as usize, value);
    if event.is_null() {
        // With submissions sent to the card and not waited for
        // (`crate::host::late`) the signal may be behind them: they are
        // settled, which sets it.
        #[cfg(windows)]
        if crate::host::late() {
            drop(waiters);
            #[cfg(feature = "diagnostics")]
            let _title_wait = crate::timeline::TitleWait::Fence.waiting();
            // What the title gave its queues before goes to the card first.
            crate::queue::before_sync();
            // Live switch `fence_narrow` (after trustno1-coder/VIctory-NVIDIA#3500,
            // SackDipo): with the relay the thread that lands flights sets the
            // fence once the flight that signals it has landed, behind every
            // flight before it, so the value alone is waited for; the settle
            // runs only if it is not reached within the first wait.
            let narrow = crate::host::relay() && crate::perf::fence_narrow();
            let met = block_until(fence, value, narrow, STAND, crate::host::settle_for_fence, crate::host::fence_waited);
            if met {
                return S_OK;
            }
            tracing::warn!(value, narrow, "blocking fence wait timed out");
            return E_NOTIMPL;
        }
        // shortcut: a null event means "block until reached"; nothing can
        // reach it while no GPU work runs, so fail instead of hanging.
        tracing::warn!(value, "blocking fence wait not implemented");
        return E_NOTIMPL;
    }
    waiters.push((value, event as usize));
    S_OK
}
/// How long a blocking fence wait stands for its value after a settle (and,
/// with `fence_narrow`, before it).
#[cfg(windows)]
const STAND: std::time::Duration = std::time::Duration::from_millis(250);

/// A blocking fence wait (`SetEventOnCompletion` with no event, with
/// `crate::host::late`): whether `value` was reached. Without `narrow`: one
/// `settle`, then up to `stand` for the value (as before). With it: up to
/// `stand` for the value with no settle, its time told to `stood` (µs);
/// if not reached, one `settle` and up to `stand` again, so a narrow wait
/// never gives up sooner than the old one. The value only ever moves by
/// [`set`] (release order, then a wake), so whoever is woken by it sees
/// what the setter wrote before.
#[cfg(windows)]
fn block_until(
    fence: &Fence,
    value: u64,
    narrow: bool,
    stand: std::time::Duration,
    mut settle: impl FnMut(),
    mut stood: impl FnMut(u64),
) -> bool {
    let reached = || fence.value.load(Ordering::Acquire) >= value;
    if narrow {
        if reached() {
            return true;
        }
        let from = std::time::Instant::now();
        let met = stand_for(fence, value, stand);
        stood(from.elapsed().as_micros() as u64);
        if met {
            return true;
        }
    }
    settle();
    if reached() {
        return true;
    }
    let from = std::time::Instant::now();
    let met = stand_for(fence, value, stand);
    if narrow {
        stood(from.elapsed().as_micros() as u64);
    }
    met
}

/// Up to `stand` until the fence reaches `value`, woken by [`set`] or every
/// 10 ms; what queues hold is looked at again after each wake.
#[cfg(windows)]
fn stand_for(fence: &Fence, value: u64, stand: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + stand;
    loop {
        let current = fence.value.load(Ordering::Acquire);
        if current >= value {
            return true;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return fence.value.load(Ordering::Acquire) >= value;
        }
        let ms = (deadline - now).as_millis().min(10) as u32;
        // SAFETY: wait on the atomic u64 until woken by WakeByAddressAll or timeout.
        unsafe {
            windows_sys::Win32::System::Threading::WaitOnAddress(
                (&raw const fence.value).cast(),
                (&raw const current).cast(),
                size_of::<u64>(),
                ms.max(1),
            );
        }
        crate::queue::release_held(false);
    }
}

/// Moves the fence to `value` and sets the events that waited for it.
#[cfg_attr(all(windows, feature = "diagnostics"), track_caller)]
pub(crate) fn set(this: This, value: u64) {
    let fence = fence(this);
    #[cfg(all(windows, feature = "diagnostics"))]
    crate::timeline::told("a fence set", this as usize, value);
    let mut waiters = fence.waiters.lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(all(windows, feature = "diagnostics"))]
    let publish_start = crate::ringbook::order_trace().then(crate::ringbook::order_ticks);
    fence.value.store(value, Ordering::Release);
    #[cfg(all(windows, feature = "diagnostics"))]
    if let Some(lower) = publish_start {
        let caller = std::panic::Location::caller();
        tracing::info!(
            target: "victory_gpu::ringbook",
            lower,
            upper = crate::ringbook::order_ticks(),
            frame = crate::ringbook::order_frame(),
            caller = caller.file(),
            line = caller.line(),
            fence = this as usize,
            value,
            "ring order: guest fence publish"
        );
    }
    waiters.retain(|&(wanted, event)| {
        let reached = wanted <= value;
        if reached {
            set_event(event);
        }
        !reached
    });
    drop(waiters);
    #[cfg(all(windows, feature = "diagnostics"))]
    crate::timeline::FenceWake::Address.told((&raw const fence.value) as usize);
    #[cfg(windows)]
    // SAFETY: wake any guest thread polling/blocking via WaitOnAddress on the fence's GPU VA.
    unsafe {
        windows_sys::Win32::System::Threading::WakeByAddressAll((&raw const fence.value).cast());
    }
}
pub(crate) extern "system" fn signal(this: This, value: u64) -> HRESULT {
    let _called = crate::timeline::span("a fence set");
    set(this, value);
    // A queue may have waited for it: what it held runs now.
    #[cfg(windows)]
    crate::queue::release_held(false);
    S_OK
}

extern "system" fn creation_flags(this: This) -> u32 {
    fence(this).flags
}
/// Where the value lives (GPU addresses are CPU addresses).
extern "system" fn gpu_address(this: This) -> u64 {
    (&raw const fence(this).value) as u64
}

/// IUnknown 3, object 4, device child 1, fence 3, fence 1 (2, a console
/// one among them).
static FUNCTIONS: Table<24> = {
    let mut f = object::d3d12_object(object::missing_table::<FENCE, 24>());
    f[0] = query as *const ();
    f[2] = release as *const ();
    f[7] = object::parent_device as *const (); // 0x38
    f[8] = completed_called as *const (); // 0x40
    f[9] = set_event_on_completion as *const (); // 0x48
    f[10] = signal as *const (); // 0x50
    f[11] = creation_flags as *const (); // 0x58
    f[12] = gpu_address as *const (); // 0x60
    Table(f)
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::slot;
    #[cfg(windows)]
    use std::time::Duration;

    #[cfg(windows)]
    #[test]
    fn signals_set_waiting_events() {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

        let mut f = std::ptr::null();
        assert_eq!(create(std::ptr::null(), 1, 0, &FENCE_IIDS[0], &mut f), S_OK);
        assert_eq!(slot::<extern "system" fn(This) -> u64>(f, 0x40)(f), 1);
        // SAFETY: plain auto-reset event.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        assert!(!event.is_null());
        let wait = slot::<extern "system" fn(This, u64, *mut c_void) -> HRESULT>(f, 0x48);
        let signal = slot::<extern "system" fn(This, u64) -> HRESULT>(f, 0x50);
        assert_eq!(wait(f, 5, event), S_OK);
        // SAFETY: a valid event.
        assert_ne!(unsafe { WaitForSingleObject(event, 0) }, WAIT_OBJECT_0);
        assert_eq!(signal(f, 5), S_OK);
        // SAFETY: as above.
        assert_eq!(unsafe { WaitForSingleObject(event, 0) }, WAIT_OBJECT_0);
        assert_eq!(wait(f, 5, event), S_OK, "already reached");
        // SAFETY: as above.
        assert_eq!(unsafe { WaitForSingleObject(event, 0) }, WAIT_OBJECT_0);
        assert_eq!(wait(f, 9, std::ptr::null_mut()), E_NOTIMPL);
        // The title reads the value at the fence's address.
        let at = slot::<extern "system" fn(This) -> u64>(f, 0x60)(f);
        // SAFETY: the fence's value.
        assert_eq!(unsafe { *(at as *const u64) }, 5);
        // SAFETY: ours.
        unsafe { CloseHandle(event) };
        assert_eq!(slot::<extern "system" fn(This) -> u32>(f, 0x10)(f), 0);
    }

    /// A fence of our own for the `block_until` tests, released at the end.
    #[cfg(windows)]
    fn with_fence(test: impl FnOnce(This)) {
        let mut f = std::ptr::null();
        assert_eq!(create(std::ptr::null(), 0, 0, &FENCE_IIDS[0], &mut f), S_OK);
        test(f);
        assert_eq!(slot::<extern "system" fn(This) -> u32>(f, 0x10)(f), 0);
    }

    /// `fence_narrow` off: one settle first, then the value, as before.
    #[cfg(windows)]
    #[test]
    fn a_wide_fence_wait_settles_first() {
        with_fence(|f| {
            let mut settles = 0;
            let mut stood = 0;
            let met = block_until(fence(f), 1, false, Duration::from_millis(200), || {
                settles += 1;
                set(f, 1);
            }, |us| stood += us);
            assert!(met);
            assert_eq!((settles, stood), (1, 0), "the old path tells nothing to the narrow count");
            // Reached already: still one settle (the old path settled first).
            let mut settles = 0;
            assert!(block_until(fence(f), 1, false, Duration::from_millis(1), || settles += 1, |_| {}));
            assert_eq!(settles, 1);
        });
    }

    /// `fence_narrow` on: the value set by the landing thread ends the wait,
    /// with no settle, and what that thread wrote before setting it is seen.
    #[cfg(windows)]
    #[test]
    fn a_narrow_fence_wait_waits_for_its_value_alone() {
        use std::sync::atomic::AtomicU32;
        static TITLE_BYTES: AtomicU32 = AtomicU32::new(0);
        with_fence(|f| {
            let at = f as usize;
            let lander = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30));
                // A flight's merge into title memory, then its signal.
                TITLE_BYTES.store(0xC0FFEE, Ordering::Relaxed);
                set(at as This, 7);
            });
            let mut settles = 0;
            let mut stood = 0;
            let from = std::time::Instant::now();
            let met = block_until(fence(f), 7, true, Duration::from_secs(5), || settles += 1, |us| stood += us);
            lander.join().unwrap();
            assert!(met);
            assert_eq!(settles, 0, "nothing settled");
            assert_eq!(TITLE_BYTES.load(Ordering::Relaxed), 0xC0FFEE, "the landing's writes are seen at the value");
            assert!(stood >= 20_000 && from.elapsed() < Duration::from_secs(2), "woken by the set, stood {stood} us");
            // Reached already: no settle, nothing stood.
            let mut settles = 0;
            assert!(block_until(fence(f), 6, true, Duration::from_millis(1), || settles += 1, |_| {}));
            assert_eq!(settles, 0);
        });
    }

    /// `fence_narrow` on, the value not reached in the first wait: the old
    /// settle runs once, and the wait gives up no sooner than the old one.
    #[cfg(windows)]
    #[test]
    fn a_narrow_fence_wait_settles_once_it_has_stood() {
        with_fence(|f| {
            let stand = Duration::from_millis(40);
            let mut settles = 0;
            let mut stood = 0;
            let met = block_until(fence(f), 3, true, stand, || {
                settles += 1;
                set(f, 3);
            }, |us| stood += us);
            assert!(met);
            assert_eq!(settles, 1);
            assert!(stood >= 30_000, "the first wait is counted, {stood} us");
            // Never reached: false after both waits, one settle.
            let mut settles = 0;
            let from = std::time::Instant::now();
            assert!(!block_until(fence(f), 9, true, stand, || settles += 1, |_| {}));
            assert_eq!(settles, 1);
            assert!(from.elapsed() >= 2 * stand - Duration::from_millis(5));
            // The wide path never reached: one settle, one wait.
            let from = std::time::Instant::now();
            assert!(!block_until(fence(f), 9, false, stand, || {}, |_| {}));
            assert!(from.elapsed() >= stand - Duration::from_millis(5));
        });
    }

    /// Signals in order: a narrow wait for an earlier value is met by it and
    /// not held for a later one (the console's `SetEventOnCompletion`
    /// returns at its value).
    #[cfg(windows)]
    #[test]
    fn a_narrow_fence_wait_is_met_by_an_earlier_value_in_order() {
        with_fence(|f| {
            let at = f as usize;
            let lander = std::thread::spawn(move || {
                for v in 1..=4u64 {
                    std::thread::sleep(Duration::from_millis(15));
                    set(at as This, v);
                }
            });
            let mut seen = Vec::new();
            for v in [2u64, 4] {
                assert!(block_until(fence(f), v, true, Duration::from_secs(5), || panic!("no settle"), |_| {}));
                seen.push(completed(f));
            }
            lander.join().unwrap();
            assert!(seen[0] >= 2, "met at its value or later: {seen:?}");
            assert!(seen.windows(2).all(|w| w[0] <= w[1]) && seen[1] == 4, "{seen:?}");
        });
    }

    #[test]
    fn fence1_interface_is_created_and_queried() {
        const FENCE1_IID: Iid = guid(
            0x433685fe,
            0xe22b,
            0x4ca0,
            [0xa8, 0xdb, 0xb5, 0xb4, 0xf4, 0xdd, 0x0e, 0x4a],
        );
        type Query = extern "system" fn(This, *const Iid, *mut This) -> HRESULT;
        type Flags = extern "system" fn(This) -> u32;
        type Release = extern "system" fn(This) -> u32;

        // Direct creation as ID3D12Fence1, and GetCreationFlags at slot 0x58.
        let mut f1 = std::ptr::null();
        assert_eq!(create(std::ptr::null(), 3, 0x5, &FENCE1_IID, &mut f1), S_OK);
        assert!(!f1.is_null());
        assert_eq!(slot::<Flags>(f1, 0x58)(f1), 0x5);
        assert_eq!(slot::<Release>(f1, 0x10)(f1), 0);

        // QueryInterface from ID3D12Fence to ID3D12Fence1 returns the same object.
        let mut f = std::ptr::null();
        assert_eq!(
            create(std::ptr::null(), 0, 0x2, &FENCE_IIDS[0], &mut f),
            S_OK
        );
        let mut queried = std::ptr::null();
        assert_eq!(slot::<Query>(f, 0x00)(f, &FENCE1_IID, &mut queried), S_OK);
        assert_eq!(queried, f);
        assert_eq!(slot::<Flags>(queried, 0x58)(queried), 0x2);
        assert_eq!(slot::<Release>(queried, 0x10)(queried), 1);
        assert_eq!(slot::<Release>(f, 0x10)(f), 0);
    }
}
