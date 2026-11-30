//! `VICTORY_TITLE_AFFINITY=ignore`: where the title asks its threads to run
//! is remembered and told back to it, and never given to the host.
//!
//! A console title ties its threads to the console's processors, whose
//! numbers mean something else on the host: two of them may be the two
//! threads of one host core while other cores idle. With the switch the
//! system places the title's threads on any processor.
//!
//! `VICTORY_THREAD_CALLS_LOG=1` (log only): each of these calls, and the
//! title's `SetThreadPriority` (`kernel`), is said once per thread and
//! value, with what was asked and what was given; with
//! `VICTORY_TITLE_AFFINITY` unset the calls then go to the host as before,
//! and `GetLogicalProcessorInformation` is passed through and what it told
//! the title said once.
//!
//! With both variables unset (the default) this module is not registered,
//! so these imports go to the host exactly as before.
//!
//! Asks the host would refuse for their shape (no processors, another
//! processor group, a handle that is not a thread's) still go to the host,
//! for its own answer. What a thread asked for is kept by its id and not
//! forgotten when it exits.
//!
//! The ignore mode is ported from Marvisak/VIctory PR #3635 (TG0000), which
//! follows maren-halv/VIctory-Fast eb37550c (GPL-3.0).
#![allow(non_snake_case)]
// Title code calls these through its import table, passing pointers the real
// API would trust.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard, OnceLock};

use crate::{HleModule, hle_export};

/// Win32 `GROUP_AFFINITY`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GroupAffinity {
    pub mask: usize,
    pub group: u16,
    pub reserved: [u16; 3],
}

/// Win32 `PROCESSOR_NUMBER`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcessorNumber {
    pub group: u16,
    pub number: u8,
    pub reserved: u8,
}

/// Win32 `SYSTEM_LOGICAL_PROCESSOR_INFORMATION` (x64): the mask, the
/// relation, and 16 bytes that depend on it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LogicalProcessorInformation {
    pub mask: usize,
    pub relationship: u32,
    pub rest: [u32; 5],
}

const _: () = assert!(
    size_of::<GroupAffinity>() == 16 && size_of::<ProcessorNumber>() == 4 && size_of::<LogicalProcessorInformation>() == 32
);

/// `SetThreadIdealProcessor`'s processor that only asks for the current one.
const MAXIMUM_PROCESSORS: u32 = 64;

/// What a thread asked for last (for what it is told back).
#[derive(Clone, Copy, Default)]
struct Asked {
    affinity: Option<GroupAffinity>,
    ideal: Option<u8>,
}

/// By thread id.
fn asked() -> MutexGuard<'static, HashMap<u32, Asked>> {
    static ASKED: OnceLock<Mutex<HashMap<u32, Asked>>> = OnceLock::new();
    ASKED.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// What the variables ask for, read once at registration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Mode {
    /// `VICTORY_TITLE_AFFINITY=ignore`.
    ignore: bool,
    /// `VICTORY_THREAD_CALLS_LOG=1`.
    log: bool,
}

static MODE: OnceLock<Mode> = OnceLock::new();

#[cfg(test)]
thread_local! {
    /// Tests: the mode on this thread.
    static MODE_HERE: std::cell::Cell<Option<Mode>> = const { std::cell::Cell::new(None) };
}

fn mode() -> Mode {
    #[cfg(test)]
    if let Some(m) = MODE_HERE.get() {
        return m;
    }
    MODE.get().copied().unwrap_or_default()
}

/// Whether a `VICTORY_TITLE_AFFINITY` value asks for the asks to be ignored.
fn ignore_from(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim().eq_ignore_ascii_case("ignore"))
}

/// Whether a `VICTORY_THREAD_CALLS_LOG` value asks for the log.
fn log_from(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// `VICTORY_THREAD_CALLS_LOG=1`: the title's thread calls are said (also
/// the priority shim's, `kernel`).
pub(crate) fn logging() -> bool {
    mode().log || MODE.get().is_none() && log_from(std::env::var("VICTORY_THREAD_CALLS_LOG").ok().as_deref())
}

/// Whether this module takes the title's placement calls
/// (`VICTORY_TITLE_AFFINITY=ignore`, or `VICTORY_THREAD_CALLS_LOG=1` to say
/// them).
pub(crate) fn serving() -> bool {
    let value = std::env::var("VICTORY_TITLE_AFFINITY").ok();
    let ignore = ignore_from(value.as_deref());
    let log = log_from(std::env::var("VICTORY_THREAD_CALLS_LOG").ok().as_deref());
    if ignore {
        tracing::info!("VICTORY_TITLE_AFFINITY=ignore: the title's thread placement is remembered, not given to the host");
    } else if let Some(value) = value.filter(|v| !v.is_empty()) {
        tracing::warn!(value, "VICTORY_TITLE_AFFINITY: only `ignore` is known; nothing changes");
    }
    if log {
        tracing::info!("VICTORY_THREAD_CALLS_LOG=1: the title's thread priority and placement calls are said once per thread and value");
    }
    let _ = MODE.set(Mode { ignore, log });
    ignore || log
}

pub(crate) fn module() -> HleModule {
    module_for(mode())
}

fn module_for(mode: Mode) -> HleModule {
    let mut exports = vec![
        hle_export!(SetThreadAffinityMask),
        hle_export!(SetThreadGroupAffinity),
        hle_export!(GetThreadGroupAffinity),
        hle_export!(SetThreadIdealProcessor),
        hle_export!(SetThreadIdealProcessorEx),
    ];
    if mode.log {
        exports.push(hle_export!(GetLogicalProcessorInformation));
    }
    HleModule {
        name: "affinity",
        dlls: &[
            "kernel32.dll",
            "kernelbase.dll",
            "api-ms-win-core-processthreads-*",
            "api-ms-win-core-processtopology-*",
            "api-ms-win-core-sysinfo-*",
        ],
        exports,
    }
}

/// With [`logging`]: whether `(call, thread, value)` is new (then it is to
/// be said). At most 4096 are kept; after that nothing more is said.
fn first_time(call: &'static str, tid: u32, value: u64) -> bool {
    static SAID: OnceLock<Mutex<HashSet<(&'static str, u32, u64)>>> = OnceLock::new();
    if !logging() {
        return false;
    }
    let mut said = SAID.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if said.len() >= 4096 {
        return false;
    }
    let new = said.insert((call, tid, value));
    if new && said.len() == 4096 {
        tracing::info!("title thread calls: 4096 said; no more");
    }
    new
}

/// The caller's thread id.
fn caller() -> u32 {
    sys::thread_id(sys::current()).unwrap_or(0)
}

/// The priority shim's line (`kernel`): thread `tid` was asked `asked` and
/// given `given`, the system answering `ok`; once per thread and value.
pub(crate) fn priority_said(tid: u32, asked: i32, given: i32, ok: i32) {
    if first_time("SetThreadPriority", tid, asked as u32 as u64) {
        tracing::info!(
            "title thread calls: SetThreadPriority by thread {} for thread {tid}: asked {asked}, given {given}{}",
            caller(),
            if ok != 0 { "" } else { " (refused)" }
        );
    }
}

/// A placement call's line, once per call, thread and value.
fn placement_said(call: &'static str, tid: u32, value: u64, asked: std::fmt::Arguments, given: &str) {
    if first_time(call, tid, value) {
        tracing::info!("title thread calls: {call} by thread {} for thread {tid}: asked {asked}; {given}", caller());
    }
}

/// What a placement call did with what was asked, for its line.
fn fate(ignored: bool, r: impl std::fmt::Display) -> String {
    if ignored { format!("kept, not given to the host (VICTORY_TITLE_AFFINITY=ignore), told {r}") } else { format!("given to the host, which returned {r}") }
}

/// Remembers `now` as what thread `id` asked for; what it asked for before,
/// or else what the host had.
fn swap_affinity(id: u32, now: GroupAffinity, host: Option<GroupAffinity>) -> GroupAffinity {
    let before = asked().entry(id).or_default().affinity.replace(now);
    before.or(host).unwrap_or(GroupAffinity { mask: sys::process_mask(), ..Default::default() })
}

/// [`swap_affinity`] for the ideal processor.
fn swap_ideal(id: u32, now: u8, host: Option<u8>) -> u8 {
    let before = asked().entry(id).or_default().ideal.replace(now);
    before.or(host).unwrap_or(0)
}

pub extern "system" fn SetThreadAffinityMask(thread: *mut c_void, mask: usize) -> usize {
    let target = sys::thread_id(thread).unwrap_or(0);
    let id = (mode().ignore && mask != 0).then_some(target).filter(|&id| id != 0);
    let Some(id) = id else {
        let r = sys::set_affinity_mask(thread, mask);
        placement_said("SetThreadAffinityMask", target, mask as u64, format_args!("mask {mask:#x}"), &fate(false, format_args!("{r:#x}")));
        return r;
    };
    let host = sys::group_affinity(thread);
    let now = GroupAffinity { mask, group: host.unwrap_or_default().group, reserved: [0; 3] };
    let r = swap_affinity(id, now, host).mask;
    placement_said("SetThreadAffinityMask", id, mask as u64, format_args!("mask {mask:#x}"), &fate(true, format_args!("{r:#x}")));
    r
}

pub extern "system" fn SetThreadGroupAffinity(
    thread: *mut c_void,
    wanted: *const GroupAffinity,
    previous: *mut GroupAffinity,
) -> i32 {
    // SAFETY: the title passes a `GROUP_AFFINITY` or nothing.
    let asked_for = unsafe { wanted.as_ref() }.copied();
    let target = sys::thread_id(thread).unwrap_or(0);
    let value = asked_for.map_or(0, |w| w.mask as u64 ^ (u64::from(w.group) << 56));
    let ours = asked_for.filter(|w| mode().ignore && w.mask != 0 && w.group == 0 && w.reserved == [0; 3]);
    let Some((now, id)) = ours.and_then(|w| Some((w, Some(target).filter(|&t| t != 0)?))) else {
        let r = sys::set_group_affinity(thread, wanted, previous);
        placement_said(
            "SetThreadGroupAffinity",
            target,
            value,
            format_args!("{}", asked_for.map_or("nothing".to_string(), |w| format!("mask {:#x} group {}", w.mask, w.group))),
            &fate(false, r),
        );
        return r;
    };
    let before = swap_affinity(id, now, sys::group_affinity(thread));
    if !previous.is_null() {
        // SAFETY: the title's own output, checked.
        unsafe { previous.write(before) };
    }
    placement_said(
        "SetThreadGroupAffinity",
        id,
        value,
        format_args!("mask {:#x} group {}", now.mask, now.group),
        &fate(true, format_args!("before {:#x}", before.mask)),
    );
    1
}

pub extern "system" fn GetThreadGroupAffinity(thread: *mut c_void, out: *mut GroupAffinity) -> i32 {
    let told = (mode().ignore && !out.is_null())
        .then(|| sys::thread_id(thread))
        .flatten()
        .and_then(|id| asked().get(&id).and_then(|a| a.affinity));
    match told {
        Some(told) => {
            // SAFETY: the title's own output, checked.
            unsafe { out.write(told) };
            1
        }
        None => sys::get_group_affinity(thread, out),
    }
}

pub extern "system" fn SetThreadIdealProcessor(thread: *mut c_void, ideal: u32) -> u32 {
    let target = sys::thread_id(thread).unwrap_or(0);
    let Some(id) = Some(target).filter(|&t| mode().ignore && t != 0) else {
        let r = sys::set_ideal(thread, ideal);
        if ideal < MAXIMUM_PROCESSORS {
            placement_said("SetThreadIdealProcessor", target, u64::from(ideal), format_args!("processor {ideal}"), &fate(false, r));
        }
        return r;
    };
    if ideal >= MAXIMUM_PROCESSORS {
        // Only asks which it is (or is refused by the host).
        let told = asked().get(&id).and_then(|a| a.ideal);
        return told.map_or_else(|| sys::set_ideal(thread, ideal), u32::from);
    }
    let r = u32::from(swap_ideal(id, ideal as u8, sys::ideal(thread)));
    placement_said("SetThreadIdealProcessor", id, u64::from(ideal), format_args!("processor {ideal}"), &fate(true, r));
    r
}

pub extern "system" fn SetThreadIdealProcessorEx(
    thread: *mut c_void,
    ideal: *const ProcessorNumber,
    previous: *mut ProcessorNumber,
) -> i32 {
    // SAFETY: the title passes a `PROCESSOR_NUMBER` or nothing.
    let asked_for = unsafe { ideal.as_ref() }.copied();
    let target = sys::thread_id(thread).unwrap_or(0);
    let value = asked_for.map_or(u64::MAX, |w| u64::from(w.number) | u64::from(w.group) << 8);
    let ours = asked_for.filter(|w| mode().ignore && w.group == 0 && u32::from(w.number) < MAXIMUM_PROCESSORS);
    let Some((now, id)) = ours.and_then(|w| Some((w, Some(target).filter(|&t| t != 0)?))) else {
        let r = sys::set_ideal_ex(thread, ideal, previous);
        if let Some(w) = asked_for {
            placement_said("SetThreadIdealProcessorEx", target, value, format_args!("processor {} group {}", w.number, w.group), &fate(false, r));
        }
        return r;
    };
    let before = swap_ideal(id, now.number, sys::ideal(thread));
    if !previous.is_null() {
        // SAFETY: the title's own output, checked.
        unsafe { previous.write(ProcessorNumber { number: before, ..Default::default() }) };
    }
    placement_said("SetThreadIdealProcessorEx", id, value, format_args!("processor {}", now.number), &fate(true, format_args!("before {before}")));
    1
}

/// With [`logging`] only: passed through; what it told the title said once.
pub extern "system" fn GetLogicalProcessorInformation(out: *mut LogicalProcessorInformation, len: *mut u32) -> i32 {
    let r = sys::logical_processor_information(out, len);
    if r != 0
        && !out.is_null()
        && !len.is_null()
        && first_time("GetLogicalProcessorInformation", 0, 0)
    {
        // SAFETY: the system filled `*len` bytes of the title's buffer.
        let n = unsafe { *len } as usize / size_of::<LogicalProcessorInformation>();
        // SAFETY: as above.
        let told = unsafe { std::slice::from_raw_parts(out, n) };
        tracing::info!("title thread calls: GetLogicalProcessorInformation by thread {}: {}", caller(), topology_line(told));
    }
    r
}

/// What a list of `GetLogicalProcessorInformation` says, in short: cores,
/// logical processors, packages, level 3 caches, and the cores' masks.
fn topology_line(told: &[LogicalProcessorInformation]) -> String {
    const CORE: u32 = 0;
    const CACHE: u32 = 2;
    const PACKAGE: u32 = 3;
    let cores: Vec<usize> = told.iter().filter(|e| e.relationship == CORE).map(|e| e.mask).collect();
    let logical: u32 = cores.iter().map(|m| m.count_ones()).sum();
    let packages = told.iter().filter(|e| e.relationship == PACKAGE).count();
    // The cache entry's first byte after the relation is its level.
    let l3: Vec<String> = told
        .iter()
        .filter(|e| e.relationship == CACHE && e.rest[1] & 0xff == 3)
        .map(|e| format!("{:#x}", e.mask))
        .collect();
    let masks: Vec<String> = cores.iter().map(|m| format!("{m:#x}")).collect();
    format!(
        "{} entries, {} cores, {logical} logical processors, {packages} packages, level 3 caches [{}]; cores [{}]",
        told.len(),
        cores.len(),
        l3.join(" "),
        masks.join(" ")
    )
}

/// The host's own calls.
mod sys {
    use std::ffi::c_void;

    use super::{GroupAffinity, LogicalProcessorInformation, ProcessorNumber};

    mod raw {
        use std::ffi::c_void;

        use super::{GroupAffinity, LogicalProcessorInformation, ProcessorNumber};

        #[link(name = "kernel32")]
        unsafe extern "system" {
            pub(super) fn SetThreadAffinityMask(thread: *mut c_void, mask: usize) -> usize;
            pub(super) fn SetThreadGroupAffinity(
                thread: *mut c_void,
                wanted: *const GroupAffinity,
                previous: *mut GroupAffinity,
            ) -> i32;
            pub(super) fn GetThreadGroupAffinity(thread: *mut c_void, out: *mut GroupAffinity) -> i32;
            pub(super) fn SetThreadIdealProcessor(thread: *mut c_void, ideal: u32) -> u32;
            pub(super) fn SetThreadIdealProcessorEx(
                thread: *mut c_void,
                ideal: *const ProcessorNumber,
                previous: *mut ProcessorNumber,
            ) -> i32;
            pub(super) fn GetThreadIdealProcessorEx(thread: *mut c_void, out: *mut ProcessorNumber) -> i32;
            pub(super) fn GetThreadId(thread: *mut c_void) -> u32;
            pub(super) fn GetCurrentThread() -> *mut c_void;
            pub(super) fn GetCurrentProcess() -> *mut c_void;
            pub(super) fn GetProcessAffinityMask(
                process: *mut c_void,
                process_mask: *mut usize,
                system_mask: *mut usize,
            ) -> i32;
            pub(super) fn GetLogicalProcessorInformation(out: *mut LogicalProcessorInformation, len: *mut u32) -> i32;
        }
    }

    // SAFETY (every function): forwarding the title's own arguments to the
    // host API of the same name, or asking it about a handle it checks.

    pub(super) fn set_affinity_mask(thread: *mut c_void, mask: usize) -> usize {
        // SAFETY: see above.
        unsafe { raw::SetThreadAffinityMask(thread, mask) }
    }

    pub(super) fn set_group_affinity(
        thread: *mut c_void,
        wanted: *const GroupAffinity,
        previous: *mut GroupAffinity,
    ) -> i32 {
        // SAFETY: see above.
        unsafe { raw::SetThreadGroupAffinity(thread, wanted, previous) }
    }

    pub(super) fn get_group_affinity(thread: *mut c_void, out: *mut GroupAffinity) -> i32 {
        // SAFETY: see above.
        unsafe { raw::GetThreadGroupAffinity(thread, out) }
    }

    /// The processors the host has the thread on, if it says.
    pub(super) fn group_affinity(thread: *mut c_void) -> Option<GroupAffinity> {
        let mut out = GroupAffinity::default();
        (get_group_affinity(thread, &mut out) != 0 && out.mask != 0).then_some(out)
    }

    pub(super) fn set_ideal(thread: *mut c_void, ideal: u32) -> u32 {
        // SAFETY: see above.
        unsafe { raw::SetThreadIdealProcessor(thread, ideal) }
    }

    pub(super) fn set_ideal_ex(
        thread: *mut c_void,
        ideal: *const ProcessorNumber,
        previous: *mut ProcessorNumber,
    ) -> i32 {
        // SAFETY: see above.
        unsafe { raw::SetThreadIdealProcessorEx(thread, ideal, previous) }
    }

    /// The host's ideal processor of the thread, if it says.
    pub(super) fn ideal(thread: *mut c_void) -> Option<u8> {
        let mut out = ProcessorNumber::default();
        // SAFETY: see above.
        (unsafe { raw::GetThreadIdealProcessorEx(thread, &mut out) } != 0).then_some(out.number)
    }

    /// The thread's id: none for a handle that is not a thread's (or may not
    /// be asked).
    pub(super) fn thread_id(thread: *mut c_void) -> Option<u32> {
        // SAFETY: see above.
        Some(unsafe { raw::GetThreadId(thread) }).filter(|&id| id != 0)
    }

    /// This thread's pseudo handle.
    pub(super) fn current() -> *mut c_void {
        // SAFETY: a plain call.
        unsafe { raw::GetCurrentThread() }
    }

    /// The processors this process may use (every one, if the host does not
    /// say).
    pub(super) fn process_mask() -> usize {
        let (mut process, mut system) = (0usize, 0usize);
        // SAFETY: our own process and two outputs.
        let ok = unsafe { raw::GetProcessAffinityMask(raw::GetCurrentProcess(), &mut process, &mut system) };
        if ok != 0 && process != 0 { process } else { usize::MAX }
    }

    pub(super) fn logical_processor_information(out: *mut LogicalProcessorInformation, len: *mut u32) -> i32 {
        // SAFETY: see above.
        unsafe { raw::GetLogicalProcessorInformation(out, len) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// This thread's pseudo handle.
    fn me() -> *mut c_void {
        -2isize as *mut c_void
    }

    #[test]
    fn only_ignore_takes_the_calls() {
        assert!(ignore_from(Some("ignore")));
        assert!(ignore_from(Some(" Ignore ")));
        for off in [None, Some(""), Some("0"), Some("1"), Some("passthrough")] {
            assert!(!ignore_from(off), "{off:?}");
        }
        assert!(log_from(Some("1")) && !log_from(Some("0")) && !log_from(None));
    }

    #[test]
    fn the_calls_are_served_for_every_dll_that_exports_them() {
        let module = module_for(Mode { ignore: true, log: false });
        for dll in [
            "kernel32.dll",
            "KernelBase.dll",
            "api-ms-win-core-processthreads-l1-1-3.dll",
            "api-ms-win-core-processtopology-l1-1-0.dll",
            "api-ms-win-core-processtopology-obsolete-l1-1-0.dll",
            "api-ms-win-core-sysinfo-l1-1-0.dll",
        ] {
            assert!(module.serves(dll), "{dll}");
        }
        assert_eq!(module.exports.len(), 5);
        // The topology query only to be said.
        let logging = module_for(Mode { ignore: false, log: true });
        assert_eq!(logging.exports.len(), 6);
        assert!(logging.exports.iter().any(|e| e.name == "GetLogicalProcessorInformation"));
    }

    #[test]
    fn asks_are_told_back_and_leave_the_host_as_it_was() {
        std::thread::spawn(|| {
            MODE_HERE.set(Some(Mode { ignore: true, log: false }));
            // This id may have been another thread's.
            asked().remove(&sys::thread_id(me()).expect("this thread's id"));
            let host = sys::group_affinity(me()).expect("where this thread runs");
            let ideal = sys::ideal(me()).expect("this thread's ideal processor");

            // The first ask is told what the host had, the next what was asked.
            assert_eq!(SetThreadAffinityMask(me(), 0b1), host.mask);
            assert_eq!(SetThreadAffinityMask(me(), 0b10), 0b1);
            let mut told = GroupAffinity::default();
            assert_eq!(GetThreadGroupAffinity(me(), &mut told), 1);
            assert_eq!((told.mask, told.group), (0b10, host.group));
            let wanted = GroupAffinity { mask: 0x80, ..Default::default() };
            let mut before = GroupAffinity::default();
            assert_eq!(SetThreadGroupAffinity(me(), &wanted, &mut before), 1);
            assert_eq!(before.mask, 0b10);
            assert_eq!(GetThreadGroupAffinity(me(), &mut told), 1);
            assert_eq!(told.mask, 0x80, "told what it asked");
            assert_eq!(sys::group_affinity(me()), Some(host), "never moved");

            assert_eq!(SetThreadIdealProcessor(me(), 3), u32::from(ideal));
            assert_eq!(SetThreadIdealProcessor(me(), MAXIMUM_PROCESSORS), 3);
            let wanted = ProcessorNumber { number: 5, ..Default::default() };
            let mut before = ProcessorNumber::default();
            assert_eq!(SetThreadIdealProcessorEx(me(), &wanted, &mut before), 1);
            assert_eq!(before.number, 3);
            assert_eq!(sys::ideal(me()), Some(ideal), "never moved");

            // What is not remembered gets the host's own answer: no processors
            // (some Windows versions accept an empty group mask), no pointer,
            // no thread.
            assert_eq!(SetThreadAffinityMask(me(), 0), 0);
            assert_eq!(SetThreadAffinityMask(std::ptr::null_mut(), 1), 0);
            for wanted in [&GroupAffinity::default() as *const _, std::ptr::null()] {
                assert_eq!(
                    SetThreadGroupAffinity(me(), wanted, std::ptr::null_mut()),
                    sys::set_group_affinity(me(), wanted, std::ptr::null_mut())
                );
            }
        })
        .join()
        .expect("the thread");
    }

    #[test]
    fn logged_only_the_calls_reach_the_host_and_nothing_is_kept() {
        std::thread::spawn(|| {
            MODE_HERE.set(Some(Mode { ignore: false, log: true }));
            let id = sys::thread_id(me()).expect("this thread's id");
            asked().remove(&id);
            let host = sys::group_affinity(me()).expect("where this thread runs");
            let one = host.mask & host.mask.wrapping_neg();
            let wanted = GroupAffinity { mask: one, group: host.group, reserved: [0; 3] };
            let mut before = GroupAffinity::default();
            assert_eq!(SetThreadGroupAffinity(me(), &wanted, &mut before), 1);
            assert_eq!(before, host);
            let mut told = GroupAffinity::default();
            assert_eq!(GetThreadGroupAffinity(me(), &mut told), 1);
            assert_eq!(told.mask, one, "the host has it now");
            assert!(asked().get(&id).is_none(), "nothing kept");
            // Each value once.
            assert!(first_time("test call", id, 7));
            assert!(!first_time("test call", id, 7));
            assert!(first_time("test call", id, 8));
            // Back as it was.
            assert_eq!(SetThreadGroupAffinity(me(), &host, std::ptr::null_mut()), 1);
            // The topology passes through.
            let mut len = 0u32;
            assert_eq!(GetLogicalProcessorInformation(std::ptr::null_mut(), &mut len), 0);
            let mut list = vec![LogicalProcessorInformation::default(); len as usize / size_of::<LogicalProcessorInformation>()];
            assert_ne!(GetLogicalProcessorInformation(list.as_mut_ptr(), &mut len), 0);
            let text = topology_line(&list);
            assert!(text.contains(" cores, ") && !text.contains(" 0 cores"), "{text}");
        })
        .join()
        .expect("the thread");
    }

    #[test]
    fn the_topology_line_counts_cores_and_caches() {
        let core = |mask| LogicalProcessorInformation { mask, relationship: 0, rest: [0; 5] };
        let mut l3 = LogicalProcessorInformation { mask: 0xf, relationship: 2, rest: [0; 5] };
        l3.rest[1] = 3;
        let list = [core(0b11), core(0b1100), l3, LogicalProcessorInformation { mask: 0xf, relationship: 3, rest: [0; 5] }];
        assert_eq!(
            topology_line(&list),
            "4 entries, 2 cores, 4 logical processors, 1 packages, level 3 caches [0xf]; cores [0x3 0xc]"
        );
    }
}
