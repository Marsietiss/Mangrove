//! `title_raise` (`VICTORY_TITLE_RAISE`, live; default 0: as before): a
//! title thread whose priority our `SetThreadPriority` shim left below
//! normal runs at above normal while it is inside our own locked code (the
//! write-fault handler, the guards' lock, the views' lock of the mapping
//! calls, a block being opened outside the guards' lock), and goes back to
//! what the shim last gave it when it leaves the outermost of them.
//!
//! On the console none of that code exists, so the priority the title
//! chose for its own work never decides how long one of our locks is held.
//! Here a title thread at idle that takes the guards' lock and then waits
//! for a processor holds every other title thread and our mapping calls
//! behind it (run 225603: 4.2 s). Raised, it is level with our mapping and
//! submit threads for the microseconds it is ours.
//!
//! What the shim gave each title thread is kept by thread id
//! ([`title_priority_set`]), always (bookkeeping only, it changes nothing);
//! a thread it never saw, or one it gave normal or more, is never raised
//! and asks the system nothing. A raised thread's own call to change its
//! priority meanwhile is kept and given at the end of the raise (one asking
//! for more than the raise is given at once).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

/// `THREAD_PRIORITY_NORMAL`.
const NORMAL: i32 = 0;
/// What a raised thread runs at: `THREAD_PRIORITY_ABOVE_NORMAL`.
pub const RAISED_TO: i32 = 1;

/// A title thread's priority as our shim last gave it.
struct Given {
    /// Given less than normal (read without the lock: a thread that is not
    /// below normal takes no lock and asks the system nothing).
    below: AtomicBool,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    /// The value given last.
    given: i32,
    /// Raised now (by its own thread, at the outermost [`TitleRaise`]).
    raised: bool,
}

/// By thread id.
fn table() -> &'static Mutex<HashMap<u32, Arc<Given>>> {
    static TABLE: OnceLock<Mutex<HashMap<u32, Arc<Given>>>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

/// One more each time a thread comes into [`table`]: a thread looks itself
/// up again only then.
static GENERATION: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// How many [`TitleRaise`]s of this thread are alive.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    /// This thread's entry in [`table`] as of a [`GENERATION`].
    static MINE: RefCell<(u64, Option<Arc<Given>>)> = const { RefCell::new((0, None)) };
    /// Tests: the switch for this thread ([`title_raise_here`]).
    static RAISE_HERE: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Since the last line: 0 raises, 1 the longest raise (ns), 2 its thread,
/// 3 calls of a raised thread kept for the end of its raise, 4 raises
/// refused (the priority was not what the shim gave: another caller's
/// change, or an id the system gave again).
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether the switch is on now (for this thread: [`title_raise_here`]).
pub fn on() -> bool {
    if let Some(on) = RAISE_HERE.get() {
        return on;
    }
    crate::perf::TITLE_RAISE.now_text() == "1"
}

/// Tests (of this crate and of the runtime's): the switch for this thread,
/// or `None` for the live one's.
#[doc(hidden)]
pub fn title_raise_here(on: Option<bool>) {
    RAISE_HERE.set(on);
}

/// Our `SetThreadPriority` shim gives thread `tid` priority `given`; `apply`
/// asks the system for it (and returns what the system returned). Kept as
/// what that thread goes back to after a raise. If the thread is raised now
/// and `given` is less than the raise, the system is not asked: it is given
/// at the end of the raise, and this returns success.
pub fn title_priority_set(tid: u32, given: i32, apply: impl FnOnce(i32) -> i32) -> i32 {
    if tid == 0 {
        return apply(given);
    }
    let entry = {
        let mut t = lock(table());
        match t.get(&tid) {
            Some(e) => e.clone(),
            None => {
                let e = Arc::new(Given { below: AtomicBool::new(false), inner: Mutex::new(Inner::default()) });
                t.insert(tid, e.clone());
                GENERATION.fetch_add(1, Relaxed);
                e
            }
        }
    };
    let mut inner = lock(&entry.inner);
    if inner.raised && given < RAISED_TO {
        inner.given = given;
        entry.below.store(given < NORMAL, Relaxed);
        COUNTS[3].fetch_add(1, Relaxed);
        return 1;
    }
    let r = apply(given);
    if r != 0 {
        inner.given = given;
        entry.below.store(given < NORMAL, Relaxed);
    }
    r
}

/// What the shim last gave thread `tid`, if it gave it anything.
pub fn title_priority_given(tid: u32) -> Option<i32> {
    let e = lock(table()).get(&tid).cloned()?;
    Some(lock(&e.inner).given)
}

/// Until dropped: this thread is inside our locked code
/// ([`title_raise`]).
#[must_use]
pub struct TitleRaise {
    /// Counted in [`DEPTH`].
    counted: bool,
    /// The outermost one, and it raised the thread: when.
    raised: Option<std::time::Instant>,
}

/// From now until what this returns is dropped this thread is inside our
/// locked code: with the switch on, a title thread the shim gave less than
/// normal runs at [`RAISED_TO`] until the outermost one is dropped. Off, or
/// any other thread: a thread-local or two and nothing asked of the system.
pub fn title_raise() -> TitleRaise {
    if !on() {
        return TitleRaise { counted: false, raised: None };
    }
    let Ok(depth) = DEPTH.try_with(|d| {
        let n = d.get();
        d.set(n + 1);
        n
    }) else {
        return TitleRaise { counted: false, raised: None };
    };
    let raised = if depth == 0 { raise_here() } else { None };
    TitleRaise { counted: true, raised }
}

/// The outermost raise of this thread: raised, if it is a title thread the
/// shim left below normal.
fn raise_here() -> Option<std::time::Instant> {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, GetThreadPriority, SetThreadPriority};
    MINE.try_with(|m| {
        let generation = GENERATION.load(Relaxed);
        let mut m = m.try_borrow_mut().ok()?;
        if m.0 != generation {
            // SAFETY: a plain query.
            let tid = unsafe { GetCurrentThreadId() };
            *m = (generation, lock(table()).get(&tid).cloned());
        }
        let e = m.1.as_ref()?;
        if !e.below.load(Relaxed) {
            return None;
        }
        let mut inner = lock(&e.inner);
        if inner.given >= NORMAL {
            return None;
        }
        // SAFETY: plain calls on this thread.
        let now = unsafe { GetThreadPriority(GetCurrentThread()) };
        if now != inner.given {
            // Changed by someone else since (the streaming lift), or this id
            // was another thread's: left as it is.
            COUNTS[4].fetch_add(1, Relaxed);
            return None;
        }
        // SAFETY: as above.
        if unsafe { SetThreadPriority(GetCurrentThread(), RAISED_TO) } == 0 {
            return None;
        }
        inner.raised = true;
        Some(std::time::Instant::now())
    })
    .ok()
    .flatten()
}

/// The end of the outermost raise: back to what the shim gave last.
fn lower_here(began: std::time::Instant) {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, SetThreadPriority};
    let _ = MINE.try_with(|m| {
        let Ok(m) = m.try_borrow() else {
            return;
        };
        let Some(e) = m.1.as_ref() else {
            return;
        };
        let mut inner = lock(&e.inner);
        // SAFETY: plain calls on this thread.
        unsafe { SetThreadPriority(GetCurrentThread(), inner.given) };
        inner.raised = false;
        drop(inner);
        let ns = began.elapsed().as_nanos() as u64;
        COUNTS[0].fetch_add(1, Relaxed);
        if COUNTS[1].fetch_max(ns, Relaxed) < ns {
            // SAFETY: a plain query.
            COUNTS[2].store(u64::from(unsafe { GetCurrentThreadId() }), Relaxed);
        }
    });
    say_now_and_then();
}

impl Drop for TitleRaise {
    fn drop(&mut self) {
        if !self.counted {
            return;
        }
        let outermost = DEPTH
            .try_with(|d| {
                let n = d.get().saturating_sub(1);
                d.set(n);
                n == 0
            })
            .unwrap_or(false);
        if let (true, Some(began)) = (outermost, self.raised) {
            lower_here(began);
        }
    }
}

/// Every 5 s at most, while raises happen: what they were.
fn say_now_and_then() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::coarse_ms();
    let last = LAST.load(Relaxed);
    if now < last.saturating_add(5000) || LAST.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let n: [u64; 5] = std::array::from_fn(|i| COUNTS[i].swap(0, Relaxed));
    let below = lock(table()).values().filter(|e| e.below.load(Relaxed)).count();
    tracing::info!("{}", line(n, below));
}

/// The line of [`say_now_and_then`].
fn line(n: [u64; 5], below: usize) -> String {
    format!(
        "title raise (VICTORY_TITLE_RAISE=1): {} times a title thread below normal ran our locked code at above normal (the longest {:.1} ms, thread {}); {} of its own priority changes kept for the end; {} not raised (priority not as given); {} title threads below normal",
        n[0],
        n[1] as f64 / 1e6,
        n[2],
        n[3],
        n[4],
        below
    )
}

/// Tests: this thread's [`DEPTH`].
#[cfg(test)]
fn depth() -> u32 {
    DEPTH.get()
}

/// Tests of other modules: [`depth`].
#[cfg(test)]
pub(crate) fn depth_here() -> u32 {
    depth()
}

/// Tests (of this crate and of the runtime's): what the shim gave thread
/// `tid` is forgotten (test threads get ids that earlier ones had).
#[doc(hidden)]
pub fn title_priority_forget(tid: u32) {
    lock(table()).remove(&tid);
    GENERATION.fetch_add(1, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, GetThreadPriority, SetThreadPriority};

    fn here() -> i32 {
        // SAFETY: a plain query of this thread.
        unsafe { GetThreadPriority(GetCurrentThread()) }
    }

    fn tid() -> u32 {
        // SAFETY: a plain query.
        unsafe { GetCurrentThreadId() }
    }

    /// As the shim does, for this thread.
    fn shim(p: i32) -> i32 {
        // SAFETY: plain calls on this thread.
        title_priority_set(tid(), p, |p| unsafe { SetThreadPriority(GetCurrentThread(), p) })
    }

    /// The switch on for the closure, on this thread only.
    fn with_switch<R>(f: impl FnOnce() -> R) -> R {
        title_priority_forget(tid());
        title_raise_here(Some(true));
        let r = f();
        title_raise_here(None);
        r
    }

    #[test]
    fn a_thread_below_normal_runs_raised_until_the_outermost_raise_ends() {
        std::thread::spawn(|| {
            with_switch(|| {
                assert_eq!(shim(-15), 1);
                assert_eq!(here(), -15);
                {
                    let _outer = title_raise();
                    assert_eq!(here(), RAISED_TO, "raised");
                    {
                        let _inner = title_raise();
                        assert_eq!(depth(), 2);
                        assert_eq!(here(), RAISED_TO);
                    }
                    assert_eq!(here(), RAISED_TO, "an inner end leaves it raised");
                    assert_eq!(depth(), 1);
                }
                assert_eq!(here(), -15, "back to what the shim gave");
                assert_eq!(depth(), 0);
            });
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_change_made_while_raised_is_given_at_the_end() {
        std::thread::spawn(|| {
            with_switch(|| {
                assert_eq!(shim(-2), 1);
                {
                    let _r = title_raise();
                    assert_eq!(here(), RAISED_TO);
                    // The title asks again meanwhile: kept, not given yet.
                    assert_eq!(shim(-1), 1);
                    assert_eq!(here(), RAISED_TO, "still raised");
                    assert_eq!(title_priority_given(tid()), Some(-1));
                }
                assert_eq!(here(), -1, "the later ask, not the one before the raise");
                // One asking for more than the raise is given at once, and
                // the thread is no longer raised after.
                assert_eq!(shim(-15), 1);
                {
                    let _r = title_raise();
                    assert_eq!(shim(2), 1);
                    assert_eq!(here(), 2);
                }
                assert_eq!(here(), 2);
                {
                    let _r = title_raise();
                    assert_eq!(here(), 2, "not below normal: not touched");
                }
            });
        })
        .join()
        .unwrap();
    }

    #[test]
    fn threads_at_normal_or_unknown_and_the_switch_off_are_left_alone() {
        std::thread::spawn(|| {
            // Never given anything by the shim.
            with_switch(|| {
                // SAFETY: plain calls on this thread.
                unsafe { SetThreadPriority(GetCurrentThread(), -15) };
                {
                    let _r = title_raise();
                    assert_eq!(here(), -15, "not the title's (the shim never saw it)");
                }
                assert_eq!(shim(0), 1);
                {
                    let _r = title_raise();
                    assert_eq!(here(), 0);
                }
            });
        })
        .join()
        .unwrap();
        std::thread::spawn(|| {
            // Switch off (the default): nothing, not even counted.
            title_priority_forget(tid());
            title_raise_here(Some(false));
            assert_eq!(shim(-15), 1);
            {
                let _r = title_raise();
                assert_eq!(depth(), 0);
                assert_eq!(here(), -15);
            }
            assert_eq!(here(), -15);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_priority_changed_by_someone_else_is_not_raised_or_lowered() {
        std::thread::spawn(|| {
            with_switch(|| {
                assert_eq!(shim(-1), 1);
                // As the streaming lift does, past the shim.
                // SAFETY: plain calls on this thread.
                unsafe { SetThreadPriority(GetCurrentThread(), 1) };
                {
                    let _r = title_raise();
                    assert_eq!(here(), 1);
                }
                assert_eq!(here(), 1, "the lift stays");
            });
        })
        .join()
        .unwrap();
    }

    #[test]
    fn the_line_says_the_counts() {
        let text = line([3, 2_500_000, 36700, 1, 0], 6);
        assert!(text.contains("3 times") && text.contains("2.5 ms, thread 36700") && text.contains("6 title threads below normal"), "{text}");
    }
}
