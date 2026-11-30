//! Freeze holder (`VICTORY_FREEZE_HOLDER=1`; default off, log only).
//!
//! The freezes of 0.3.0-dev.1 are one mapping call waiting seconds for a
//! lock of ours whose holder is not on a processor (run 214227). With the
//! switch, the locks a mapping call goes through note their holders and
//! waiters (`victory_gpu::holders`), and one thread of ours, every 100 ms:
//! - says, of each wait longer than half a second (once per wait), the lock,
//!   the waiter and every holder then, with the place each took it from and
//!   how long it has held it, and later how long the wait was in all;
//! - when no frame has begun for two seconds (at most three such stalls a
//!   run, `VICTORY_FREEZE_HOLDER_STALLS` up to 10), says every thread of the
//!   process with its state and wait reason, whether it ran in the last half
//!   second and what it holds or waits for, and then the stacks of the
//!   holders and waiters of our locks and of the threads that are running
//!   or ready (at most 12 threads, 32 frames each). A thread is suspended
//!   only while its context is read and unwound; this thread is never one,
//!   and it holds none of our locks meanwhile (it works from copies).

use std::time::{Duration, Instant};

use victory_gpu::holders::{self, Entry, Lock, Snapshot};

use crate::freeze_counters::{Sample, reason, sample};

const WAIT: Duration = Duration::from_millis(500);
const STALL: Duration = Duration::from_secs(2);
const FRAMES: usize = 32;
const STACKS: usize = 12;
/// Wait lines a run says at most.
const WAIT_LINES: u32 = 400;

/// `VICTORY_FREEZE_HOLDER_STALLS`: stalls said a run (1-10; unset or not a
/// number, 3).
fn stalls_said(value: Option<&str>) -> u32 {
    value.and_then(|v| v.trim().parse().ok()).unwrap_or(3).clamp(1, 10)
}

/// The name a thread was given, or "".
fn thread_name(tid: u32) -> String {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::System::Threading::{GetThreadDescription, OpenThread, THREAD_QUERY_LIMITED_INFORMATION};
    // SAFETY: opens a thread of any process for a query of its name; the
    // system allocates the string, freed with LocalFree.
    unsafe {
        let thread = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, tid);
        if thread.is_null() {
            return String::new();
        }
        let mut name = std::ptr::null_mut();
        let mut text = String::new();
        if GetThreadDescription(thread, &mut name) >= 0 && !name.is_null() {
            let len = (0..).take_while(|&i| *name.add(i) != 0).count();
            text = String::from_utf16_lossy(std::slice::from_raw_parts(name, len));
            LocalFree(name.cast());
        }
        CloseHandle(thread);
        text
    }
}

fn state(s: u32) -> &'static str {
    match s {
        0 => "initialized",
        1 => "ready",
        2 => "running",
        3 => "standby",
        4 => "terminated",
        5 => "waiting",
        6 => "stack out",
        7 => "deferred ready",
        _ => "unknown",
    }
}

/// What `tid` holds and waits for, from a copy of the tables.
fn roles(snap: &[Snapshot], tid: u32, now: Instant) -> Vec<String> {
    let ms = |e: &Entry| now.saturating_duration_since(e.since).as_millis();
    let mut out = Vec::new();
    for s in snap {
        for h in s.holders.iter().filter(|h| h.tid == tid) {
            out.push(format!("holds {}{} (at {}:{}, {} ms)", s.lock.name(), h.mode(s.lock), h.site.file(), h.site.line(), ms(h)));
        }
        for w in s.waiters.iter().filter(|w| w.tid == tid) {
            out.push(format!("waits for {}{} (at {}:{}, {} ms)", s.lock.name(), w.mode(s.lock), w.site.file(), w.site.line(), ms(w)));
        }
    }
    out
}

/// The lock a holder itself waits for, if any.
fn waits_of(snap: &[Snapshot], tid: u32) -> Option<(Lock, Entry)> {
    snap.iter().find_map(|s| s.waiters.iter().find(|w| w.tid == tid).map(|w| (s.lock, *w)))
}

/// Starts the watchdog if `VICTORY_FREEZE_HOLDER=1`.
pub(crate) fn start() {
    if !holders::on() {
        return;
    }
    let spawned = std::thread::Builder::new().name("freeze holder".into()).spawn(watch);
    tracing::info!(
        started = spawned.is_ok(),
        "freeze holder (VICTORY_FREEZE_HOLDER=1): holders of the views', mapping, page table and guards' locks noted; waits over 500 ms and stalls of 2 s said"
    );
}

fn watch() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
    // SAFETY: plain calls on this thread: it reports while others stall.
    let me = unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        GetCurrentThreadId()
    };
    let most = stalls_said(std::env::var("VICTORY_FREEZE_HOLDER_STALLS").ok().as_deref());
    let mut buf = vec![0u8; 4 << 20];
    let (mut frames, mut moved) = (victory_gpu::frames_begun(), Instant::now());
    let mut before: Option<(Instant, Sample)> = None;
    let (mut stalled, mut stalls, mut said) = (false, 0u32, 0u32);
    let say = |text: String, said: &mut u32| {
        if *said < WAIT_LINES {
            *said += 1;
            tracing::info!("{text}");
            if *said == WAIT_LINES {
                tracing::info!("freeze holder (VICTORY_FREEZE_HOLDER=1): {WAIT_LINES} wait lines said, no more this run");
            }
        }
    };
    loop {
        std::thread::sleep(Duration::from_millis(100));
        let now = Instant::now();
        let long = holders::long_waits(now, WAIT);
        if !long.is_empty() {
            let snap = holders::snapshot();
            for (lock, w, hs) in long {
                let hs: Vec<(Entry, String, Option<(Lock, Entry)>)> =
                    hs.into_iter().map(|h| (h, thread_name(h.tid), waits_of(&snap, h.tid))).collect();
                say(holders::wait_line(lock, &w, &thread_name(w.tid), &hs, now), &mut said);
            }
        }
        for (lock, w, waited) in holders::take_got() {
            let text = format!(
                "freeze holder (VICTORY_FREEZE_HOLDER=1): {} got after {} ms by {}",
                lock.name(),
                waited.as_millis(),
                holders::who(&w, lock, &thread_name(w.tid))
            );
            say(text, &mut said);
        }
        let f = victory_gpu::frames_begun();
        if f != frames {
            (frames, moved, stalled, before) = (f, now, false, None);
            continue;
        }
        if f == 0 || stalled {
            continue;
        }
        let still = now.saturating_duration_since(moved);
        if before.is_none() && still >= STALL - WAIT {
            before = sample(&mut buf).map(|s| (now, s));
        }
        if still >= STALL {
            stalled = true;
            if stalls < most {
                stalls += 1;
                stall(stalls, most, still, f, before.take(), &mut buf, me);
            }
        }
    }
}

/// Says one stall: the locks, every thread, then the stacks.
fn stall(n: u32, most: u32, still: Duration, frames: u64, before: Option<(Instant, Sample)>, buf: &mut Vec<u8>, me: u32) {
    let snap = holders::snapshot();
    let now = Instant::now();
    let ms = |e: &Entry| now.saturating_duration_since(e.since).as_millis();
    // (An opening outside the guards' lock, `map_decouple=3`, only when
    // there is one: the line stays as it was at the other levels.)
    let locks: Vec<String> = snap
        .iter()
        .filter(|s| s.lock != Lock::Opening || !s.holders.is_empty() || !s.waiters.is_empty())
        .map(|s| {
            let list = |v: &[Entry]| v.iter().map(|e| format!("{}{} at {}:{} {} ms", e.tid, e.mode(s.lock), e.site.file(), e.site.line(), ms(e))).collect::<Vec<_>>().join(", ");
            format!("{}: held by {} [{}], waited for by {} [{}]", s.lock.name(), s.holders.len(), list(&s.holders), s.waiters.len(), list(&s.waiters))
        })
        .collect();
    tracing::info!(
        "freeze holder (VICTORY_FREEZE_HOLDER=1): stall {n} of at most {most}: no frame begun for {} ms (frames begun {frames}); {}",
        still.as_millis(),
        locks.join("; ")
    );
    let threads = sample(buf);
    let mut ready = Vec::new();
    if let Some(s) = &threads {
        let mut ids: Vec<_> = s.threads.iter().collect();
        ids.sort_by_key(|(id, _)| **id);
        for (&id, &(st, why, switches)) in ids {
            let tid = id as u32;
            let mut text = format!("freeze holder: stall {n} thread {tid} \"{}\": {}", thread_name(tid), state(st));
            if st == 5 {
                text += &format!(" on {}", reason(why));
            }
            // Every thread's priority, running and ready ones too (not only
            // those whose stacks are taken): who could have had the holder's
            // processor.
            if let Some(&(now_at, base)) = s.priorities.get(&id) {
                text += &priority_part(now_at, base);
            }
            if let Some((at, b)) = &before
                && let Some(&(_, _, was)) = b.threads.get(&id)
            {
                let quiet = now.saturating_duration_since(*at).as_millis();
                text += if was == switches { ", not run" } else { ", ran" };
                text += &format!(" in the last {quiet} ms");
            }
            for r in roles(&snap, tid, now) {
                text += ", ";
                text += &r;
            }
            tracing::info!("{text}");
            if matches!(st, 1 | 2 | 3 | 7) {
                ready.push(tid);
            }
        }
    } else {
        tracing::info!("freeze holder: stall {n}: no list of threads");
    }
    // Whose stacks: our locks' holders, then their waiters (longest first),
    // then threads that are running or ready.
    let mut wanted: Vec<(u32, String)> = Vec::new();
    for pick_waiters in [false, true] {
        for s in &snap {
            let mut v: Vec<Entry> = if pick_waiters { s.waiters.clone() } else { s.holders.clone() };
            v.sort_by_key(|e| e.since);
            for e in v {
                let role = format!("{} {}", if pick_waiters { "waits for" } else { "holds" }, s.lock.name());
                wanted.push((e.tid, role));
            }
        }
    }
    wanted.extend(ready.into_iter().map(|t| (t, "running or ready".to_string())));
    let mut seen = std::collections::HashSet::new();
    wanted.retain(|(t, _)| *t != me && seen.insert(*t));
    wanted.truncate(STACKS);
    stacks(n, &wanted);
}

#[cfg(feature = "diagnostics")]
fn stacks(n: u32, wanted: &[(u32, String)]) {
    for (tid, role) in wanted {
        // Walked first, named after: no name is looked up while a thread
        // is suspended.
        let Some((frames, name, (priority, base, affinity))) = victory_loader::stack_and_priority_of(*tid, FRAMES) else {
            tracing::info!("freeze holder: stall {n} stack of thread {tid} ({role}): gone");
            continue;
        };
        let at: Vec<String> = frames.iter().map(|&pc| victory_gpu::timeline::code_name(pc as usize)).collect();
        tracing::info!("{}{}", stack_head(n, *tid, &name, role, (priority, base, affinity)), at.join(" <- "));
    }
}

/// A stall's thread line's priority: now and base, both 0-31 (the system's
/// list of threads; in an above-normal process 1 is a thread at idle, 8 one
/// at lowest, 10 normal).
fn priority_part(now: i32, base: i32) -> String {
    format!(", priority {now} (base {base})")
}

/// The start of a stall's stack line: the thread, its role, and the
/// scheduling priority it had when its stack was read (0-31; in a process
/// of normal priority 1 is a thread at idle and 6 one at lowest, which busy
/// processors may leave unrun for seconds), its base priority relative to
/// the process's class (-15 idle, -2 lowest, 0 normal) and its affinity.
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
fn stack_head(n: u32, tid: u32, name: &str, role: &str, (priority, base, affinity): (i32, i32, usize)) -> String {
    format!("freeze holder: stall {n} stack of thread {tid} \"{name}\" ({role}; priority {priority}, base {base:+} of the class, affinity {affinity:#x}): ")
}

#[cfg(not(feature = "diagnostics"))]
fn stacks(n: u32, wanted: &[(u32, String)]) {
    let _ = FRAMES;
    tracing::info!("freeze holder: stall {n}: {} stacks wanted; stacks need a diagnostics build", wanted.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalls_said_are_bounded() {
        assert_eq!(stalls_said(None), 3);
        assert_eq!(stalls_said(Some("x")), 3);
        assert_eq!(stalls_said(Some("0")), 1);
        assert_eq!(stalls_said(Some(" 5 ")), 5);
        assert_eq!(stalls_said(Some("99")), 10);
    }

    #[test]
    fn roles_name_what_a_thread_holds_and_waits_for() {
        let site = std::panic::Location::caller();
        let now = Instant::now();
        let e = |tid, write| Entry { tid, site, since: now - Duration::from_millis(1200), write, said: false };
        let snap = vec![
            Snapshot { lock: Lock::Views, holders: vec![e(5, true)], waiters: vec![e(6, true)], unnoted: 0 },
            Snapshot { lock: Lock::Mapping, holders: vec![e(9, false)], waiters: vec![e(5, true)], unnoted: 0 },
        ];
        let r = roles(&snap, 5, now);
        assert_eq!(r.len(), 2, "{r:?}");
        assert!(r[0].starts_with("holds the views' lock (mapping calls) (at ") && r[0].ends_with(", 1200 ms)"), "{r:?}");
        assert!(r[1].starts_with("waits for the mapping lock as writer (at "), "{r:?}");
        assert_eq!(waits_of(&snap, 5).map(|(l, w)| (l, w.tid)), Some((Lock::Mapping, 5)));
        assert!(waits_of(&snap, 9).is_none());
    }

    #[test]
    fn a_stack_line_says_the_threads_priority() {
        let line = stack_head(2, 36700, "", "holds the guards' lock", (1, -15, 0xffff));
        assert_eq!(line, "freeze holder: stall 2 stack of thread 36700 \"\" (holds the guards' lock; priority 1, base -15 of the class, affinity 0xffff): ");
    }

    #[test]
    fn every_thread_line_says_its_priority() {
        assert_eq!(priority_part(1, 1), ", priority 1 (base 1)");
        // From the system's list: this thread runs at its base or above.
        let mut buf = vec![0u8; 1 << 20];
        let s = sample(&mut buf).expect("this process is in the list");
        // SAFETY: a plain query.
        let me = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() } as usize;
        let (now, base) = s.priorities[&me];
        assert!((base..=31).contains(&now) && (1..=31).contains(&base), "{now} {base}");
    }

    #[cfg(feature = "diagnostics")]
    #[test]
    fn a_parked_threads_stack_is_walked_and_named() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let parked = std::thread::Builder::new()
            .name("parked for the test".into())
            .spawn(move || {
                // SAFETY: plain query.
                tx.send(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }).unwrap();
                stop_rx.recv().ok();
            })
            .unwrap();
        let tid = rx.recv().unwrap();
        assert_eq!(thread_name(tid), "parked for the test");
        let (frames, name) = victory_loader::stack_of(tid, FRAMES).expect("walked");
        assert_eq!(name, "parked for the test");
        assert!((3..=FRAMES).contains(&frames.len()), "{frames:?}");
        let named: Vec<String> = frames.iter().map(|&pc| victory_gpu::timeline::code_name(pc as usize)).collect();
        assert!(named.iter().any(|n| n.starts_with("ntdll")), "{named:?}");
        // SAFETY: plain query.
        assert!(victory_loader::stack_of(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }, FRAMES).is_none(), "never this thread");
        stop_tx.send(()).unwrap();
        parked.join().unwrap();
    }
}
