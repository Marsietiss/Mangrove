//! Freeze counters (`VICTORY_FREEZE_COUNTERS=1`; default off, log only).
//! Once a second, from the system's list of processes: frames begun, this
//! process's hard page faults (pages read from the disk: page file or mapped
//! files) and all its page faults, and its threads by state and, for the
//! waiting ones, by wait reason, with how many of those did not run once
//! since the second before. In a frame of seconds, threads that stay on page
//! reads or free pages point at paging; on user-mode locks
//! (`alert_by_id`: our mutexes and condition variables, the title's locks)
//! at a lock queue; on push locks at the address-space lock.

use std::collections::{BTreeMap, HashMap};

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, out: *mut u8, len: u32, returned: *mut u32) -> i32;
}

/// One process's numbers in the list.
#[derive(Debug, Default)]
pub(crate) struct Sample {
    pub(crate) hard_faults: u32,
    pub(crate) faults: u32,
    /// By thread id: state, wait reason, context switches.
    pub(crate) threads: HashMap<usize, (u32, u32, u32)>,
    /// By thread id: its scheduling priority now and its base priority
    /// (both 0-31; in an above-normal process a title thread at idle is 1
    /// and one at lowest 8, MAX-GDKX-THREADS-1 2.2).
    pub(crate) priorities: HashMap<usize, (i32, i32)>,
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn usize_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?) as usize)
}

/// Process `pid` in a list of the system's processes (class 5, x64 layout:
/// entries of 0x100 bytes, each followed by its threads of 0x50 bytes).
fn parse(b: &[u8], pid: usize) -> Option<Sample> {
    let mut at = 0;
    loop {
        if usize_at(b, at + 0x50)? == pid {
            let mut s = Sample { hard_faults: u32_at(b, at + 0x10)?, faults: u32_at(b, at + 0x80)?, ..Sample::default() };
            for i in 0..u32_at(b, at + 4)? as usize {
                let t = at + 0x100 + i * 0x50;
                s.threads.insert(usize_at(b, t + 0x30)?, (u32_at(b, t + 0x44)?, u32_at(b, t + 0x48)?, u32_at(b, t + 0x40)?));
                s.priorities.insert(usize_at(b, t + 0x30)?, (u32_at(b, t + 0x38)? as i32, u32_at(b, t + 0x3c)? as i32));
            }
            return Some(s);
        }
        match u32_at(b, at)? {
            0 => return None,
            next => at += next as usize,
        }
    }
}

pub(crate) fn sample(buf: &mut Vec<u8>) -> Option<Sample> {
    loop {
        let mut need = 0u32;
        // SAFETY: our buffer and its length; the system fills it.
        let status = unsafe { NtQuerySystemInformation(5, buf.as_mut_ptr(), buf.len() as u32, &mut need) };
        if status == 0 {
            return parse(buf, std::process::id() as usize);
        }
        // Anything but "too small", or a list over 64 MiB: no sample.
        if status as u32 != 0xC000_0004 || buf.len() > 64 << 20 {
            return None;
        }
        buf.resize((need as usize).max(buf.len()) + (256 << 10), 0);
    }
}

pub(crate) fn reason(r: u32) -> String {
    let name = match r {
        1 | 8 => "free_page",
        2 | 9 => "page_in",
        4 | 11 => "delay",
        6 | 13 => "user_request",
        15 => "queue",
        18 => "virtual_memory",
        28 => "push_lock",
        37 => "alert_by_id",
        39 => "physical_fault",
        _ => return format!("r{r}"),
    };
    format!("{name}({r})")
}

/// The line for a second: `prev` is the sample before, `ms` the time between.
fn line(now: &Sample, prev: &Sample, ms: u64, frames: u64) -> String {
    let mut states = [0u32; 8];
    let mut waits: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
    for (id, &(state, why, switches)) in &now.threads {
        states[(state as usize).min(7)] += 1;
        if state == 5 {
            let w = waits.entry(why).or_default();
            w.0 += 1;
            w.1 += u32::from(prev.threads.get(id).is_some_and(|p| p.2 == switches));
        }
    }
    let per_s = |n: u32| u64::from(n) * 1000 / ms.max(1);
    let waits: Vec<String> = waits.iter().map(|(r, (n, still))| format!("{}={n}/{still}", reason(*r))).collect();
    format!(
        "{frames} frames in {ms} ms; {} hard faults/s, {} faults/s; threads {}: running {}, ready {}, stack out {}, waiting {} by reason (all/not run since the last line): {}",
        per_s(now.hard_faults.wrapping_sub(prev.hard_faults)),
        per_s(now.faults.wrapping_sub(prev.faults)),
        now.threads.len(),
        states[2],
        states[1] + states[3] + states[7],
        states[6],
        states[5],
        waits.join(" ")
    )
}

/// Starts the counters' thread if `VICTORY_FREEZE_COUNTERS=1`.
pub(crate) fn start() {
    if std::env::var_os("VICTORY_FREEZE_COUNTERS").is_none_or(|v| v != "1") {
        return;
    }
    let spawned = std::thread::Builder::new().name("freeze counters".into()).spawn(|| {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
        // SAFETY: a plain setting of this thread: it reports while others stall.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
        let mut buf = vec![0u8; 4 << 20];
        let (mut prev, mut at, mut frames) = (sample(&mut buf), std::time::Instant::now(), victory_gpu::frames_begun());
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let now = sample(&mut buf);
            let (ms, f) = (at.elapsed().as_millis() as u64, victory_gpu::frames_begun());
            if let (Some(n), Some(p)) = (&now, &prev) {
                tracing::info!("freeze counters (VICTORY_FREEZE_COUNTERS=1): {}", line(n, p, ms, f - frames));
            }
            (prev, at, frames) = (now, std::time::Instant::now(), f);
        }
    });
    tracing::info!(started = spawned.is_ok(), "freeze counters: threads and hard faults each second");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_process_and_its_threads_in_a_list() {
        let mut b = vec![0u8; 0x100 + 0x100 + 2 * 0x50];
        b[0..4].copy_from_slice(&0x100u32.to_le_bytes()); // first entry, no threads
        b[0x50..0x58].copy_from_slice(&7u64.to_le_bytes());
        let p = 0x100;
        b[p + 4..p + 8].copy_from_slice(&2u32.to_le_bytes());
        b[p + 0x10..p + 0x14].copy_from_slice(&11u32.to_le_bytes());
        b[p + 0x50..p + 0x58].copy_from_slice(&42u64.to_le_bytes());
        b[p + 0x80..p + 0x84].copy_from_slice(&99u32.to_le_bytes());
        for (i, (tid, state, why)) in [(5u64, 2u32, 0u32), (6, 5, 9)].into_iter().enumerate() {
            let t = p + 0x100 + i * 0x50;
            b[t + 0x30..t + 0x38].copy_from_slice(&tid.to_le_bytes());
            b[t + 0x44..t + 0x48].copy_from_slice(&state.to_le_bytes());
            b[t + 0x48..t + 0x4c].copy_from_slice(&why.to_le_bytes());
        }
        let s = parse(&b, 42).unwrap();
        assert_eq!((s.hard_faults, s.faults, s.threads.len()), (11, 99, 2));
        assert_eq!(s.threads[&6], (5, 9, 0));
        assert!(parse(&b, 43).is_none());
        let text = line(&s, &s, 1000, 0);
        assert!(text.contains("running 1") && text.contains("page_in(9)=1/1"), "{text}");
    }

    #[test]
    fn reads_this_process_from_the_system() {
        use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId};
        let mut buf = vec![0u8; 1 << 20];
        let s = sample(&mut buf).expect("this process is in the list");
        // SAFETY: plain data filled in by the call.
        let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        c.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        // SAFETY: a valid out pointer of the given size.
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
        assert!(s.faults > 0 && s.faults <= c.PageFaultCount && s.hard_faults <= s.faults);
        // SAFETY: a plain query.
        let me = unsafe { GetCurrentThreadId() } as usize;
        assert_eq!(s.threads.get(&me).map(|t| t.0), Some(2), "this thread runs");
    }
}
