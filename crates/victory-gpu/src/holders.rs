//! Who holds our locks (`VICTORY_FREEZE_HOLDER=1`; default off, log only).
//!
//! For the locks a title's mapping call goes through (the views' lock of
//! `xmem`, the mapping lock, the page table, the guards' lock): each holder
//! and each thread that waits, with its thread, the place it took the lock
//! from (`file:line`, a static location given by `#[track_caller]`) and since
//! when. The freeze holder's watchdog (`victory_hle::freeze_holder`) reads
//! these tables and says, of a wait longer than half a second, who held the
//! lock then and for how long.
//!
//! Off: every hook is one relaxed load and nothing is noted. On: a take or a
//! let-go also takes the lock's table (a leaf lock: nothing is taken under
//! it, and nothing waits under it).

use std::panic::Location;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// The locks that are noted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lock {
    /// `xmem` `PHYSICAL`: held for the whole of a title's mapping call (and
    /// the GPU's page-mapping copies); its wait is the "lock wait" of the
    /// streaming log's mapping column.
    Views = 0,
    /// `watch` `MAPPING`: writers change mappings, readers read title memory
    /// in place.
    Mapping = 1,
    /// `watch` `GUARDS`.
    Guards = 2,
    /// `xmem` `PAGES`: the title's page numbers, read under the views' lock.
    Pages = 3,
    /// Not a lock: a block a write fault opens outside the guards' lock
    /// (`watch` `OPENING`, with `map_decouple=3`), held by the faulting
    /// thread until the block is writable; who needs the block waits for it.
    Opening = 4,
}

pub const LOCKS: [Lock; 5] = [Lock::Views, Lock::Mapping, Lock::Guards, Lock::Pages, Lock::Opening];

impl Lock {
    pub fn name(self) -> &'static str {
        match self {
            Lock::Views => "the views' lock (mapping calls)",
            Lock::Mapping => "the mapping lock",
            Lock::Guards => "the guards' lock",
            Lock::Pages => "the page table's lock",
            Lock::Opening => "an opening outside the guards' lock",
        }
    }

    /// Whether it has readers and writers (else one holder at a time).
    fn shared(self) -> bool {
        matches!(self, Lock::Mapping | Lock::Pages)
    }
}

/// A holder or a waiter.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub tid: u32,
    pub site: &'static Location<'static>,
    /// Taken (a holder) or began to wait (a waiter).
    pub since: Instant,
    pub write: bool,
    /// A waiter that was said in the log ([`long_waits`]).
    pub said: bool,
}

impl Entry {
    /// How the entry takes `lock`, for the log: writer or reader of a lock
    /// with both, nothing for a plain one.
    pub fn mode(&self, lock: Lock) -> &'static str {
        match (lock.shared(), self.write) {
            (false, _) => "",
            (true, true) => " as writer",
            (true, false) => " as reader",
        }
    }
}

const SLOTS: usize = 64;
const GOT: usize = 16;

struct Table {
    holders: [Option<Entry>; SLOTS],
    waiters: [Option<Entry>; SLOTS],
    /// Takes not noted because every slot was in use.
    unnoted: u64,
    /// Waiters that were said and have the lock now: with how long they waited.
    got: [Option<(Entry, Duration)>; GOT],
}

impl Table {
    const fn new() -> Table {
        Table { holders: [const { None }; SLOTS], waiters: [const { None }; SLOTS], unnoted: 0, got: [const { None }; GOT] }
    }

    fn put(&mut self, waiter: bool, e: Entry) -> Option<u8> {
        let slots = if waiter { &mut self.waiters } else { &mut self.holders };
        match slots.iter().position(Option::is_none) {
            Some(i) => {
                slots[i] = Some(e);
                Some(i as u8)
            }
            None => {
                self.unnoted += 1;
                None
            }
        }
    }

    fn remove(&mut self, waiter: bool, slot: usize, now: Instant) {
        if !waiter {
            self.holders[slot] = None;
            return;
        }
        if let Some(e) = self.waiters[slot].take()
            && e.said
        {
            let at = self.got.iter().position(Option::is_none).unwrap_or(GOT - 1);
            self.got[at] = Some((e, now.saturating_duration_since(e.since)));
        }
    }
}

static TABLES: [Mutex<Table>; 5] = [const { Mutex::new(Table::new()) }; 5];

fn table(lock: Lock) -> std::sync::MutexGuard<'static, Table> {
    TABLES[lock as usize].lock().unwrap_or_else(|e| e.into_inner())
}

/// 0 not read yet, 1 off, 2 on.
static ON: AtomicU8 = AtomicU8::new(0);

/// `VICTORY_FREEZE_HOLDER`'s value as [`on`] takes it: on only for `1`.
fn parse(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// Tests (of this crate): holders noted from now, as with the switch.
#[cfg(test)]
pub(crate) fn on_for_tests() {
    ON.store(2, Relaxed);
}

/// Whether holders are noted (`VICTORY_FREEZE_HOLDER=1`).
pub fn on() -> bool {
    match ON.load(Relaxed) {
        0 => {
            let on = parse(std::env::var("VICTORY_FREEZE_HOLDER").ok().as_deref());
            let _ = ON.compare_exchange(0, 1 + u8::from(on), Relaxed, Relaxed);
            ON.load(Relaxed) == 2
        }
        v => v == 2,
    }
}

fn this_thread() -> u32 {
    #[cfg(windows)]
    // SAFETY: a plain query.
    return unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    #[cfg(not(windows))]
    return 0;
}

/// A noted holder or waiter; let go of when dropped.
#[must_use]
pub struct Token(Option<(Lock, u8, bool)>);

impl Token {
    pub const fn none() -> Token {
        Token(None)
    }

    fn note(lock: Lock, waiter: bool, write: bool, site: &'static Location<'static>) -> Token {
        if !on() {
            return Token::none();
        }
        let e = Entry { tid: this_thread(), site, since: Instant::now(), write, said: false };
        Token(table(lock).put(waiter, e).map(|slot| (lock, slot, waiter)))
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        if let Some((lock, slot, waiter)) = self.0.take() {
            table(lock).remove(waiter, slot as usize, Instant::now());
        }
    }
}

/// This thread holds `lock`, taken at `site`, from now until the token is
/// dropped (nothing when off).
pub fn holding(lock: Lock, write: bool, site: &'static Location<'static>) -> Token {
    Token::note(lock, false, write, site)
}

/// This thread is about to wait for `lock` at `site`; until the token is
/// dropped (nothing when off).
pub fn waiting(lock: Lock, write: bool, site: &'static Location<'static>) -> Token {
    Token::note(lock, true, write, site)
}

/// A lock's holders and waiters at a moment.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub lock: Lock,
    pub holders: Vec<Entry>,
    pub waiters: Vec<Entry>,
    pub unnoted: u64,
}

/// Every lock's holders and waiters (each table taken in turn, briefly).
pub fn snapshot() -> Vec<Snapshot> {
    LOCKS
        .iter()
        .map(|&lock| {
            let t = table(lock);
            Snapshot {
                lock,
                holders: t.holders.iter().flatten().copied().collect(),
                waiters: t.waiters.iter().flatten().copied().collect(),
                unnoted: t.unnoted,
            }
        })
        .collect()
}

/// Waits longer than `over` that were not said yet, marked said now: the
/// lock, the waiter and the lock's holders then.
pub fn long_waits(now: Instant, over: Duration) -> Vec<(Lock, Entry, Vec<Entry>)> {
    let mut out = Vec::new();
    for &lock in &LOCKS {
        let mut t = table(lock);
        let holders: Vec<Entry> = t.holders.iter().flatten().copied().collect();
        for w in t.waiters.iter_mut().flatten() {
            if !w.said && now.saturating_duration_since(w.since) > over {
                w.said = true;
                out.push((lock, *w, holders.clone()));
            }
        }
    }
    out
}

/// Waiters that were said and have since got their lock, with their wait.
pub fn take_got() -> Vec<(Lock, Entry, Duration)> {
    let mut out = Vec::new();
    for &lock in &LOCKS {
        let mut t = table(lock);
        out.extend(t.got.iter_mut().filter_map(Option::take).map(|(e, d)| (lock, e, d)));
    }
    out
}

/// What the log says of a thread: id, name and where.
pub fn who(e: &Entry, lock: Lock, name: &str) -> String {
    format!("thread {} \"{name}\"{} at {}:{}", e.tid, e.mode(lock), e.site.file(), e.site.line())
}

/// The line for a long wait. `holders`: each with its name and, if that
/// holder itself waits for another lock, that lock and since when.
pub fn wait_line(lock: Lock, waiter: &Entry, waiter_name: &str, holders: &[(Entry, String, Option<(Lock, Entry)>)], now: Instant) -> String {
    let ms = |since: Instant| now.saturating_duration_since(since).as_millis();
    let held: Vec<String> = holders
        .iter()
        .map(|(h, name, waits)| {
            let mut s = format!("{} for {} ms", who(h, lock, name), ms(h.since));
            if let Some((other, w)) = waits {
                s += &format!(" (itself waiting for {} at {}:{} for {} ms)", other.name(), w.site.file(), w.site.line(), ms(w.since));
            }
            s
        })
        .collect();
    format!(
        "freeze holder (VICTORY_FREEZE_HOLDER=1): {} waited for {} ms by {}; held by {}",
        lock.name(),
        ms(waiter.since),
        who(waiter, lock, waiter_name),
        if held.is_empty() { "nobody noted (let go just now, or between holders)".to_string() } else { held.join("; ") }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_is_on_only_for_one() {
        assert!(parse(Some("1")) && parse(Some(" 1 ")));
        assert!(!parse(None) && !parse(Some("0")) && !parse(Some("yes")));
    }

    #[test]
    fn holders_and_waiters_are_noted_and_let_go() {
        let site = Location::caller();
        let mut t = Table::new();
        let at = Instant::now() - Duration::from_millis(900);
        let h = t.put(false, Entry { tid: 7, site, since: at, write: true, said: false }).unwrap();
        let w = t.put(true, Entry { tid: 8, site, since: at, write: false, said: false }).unwrap();
        assert_eq!((t.holders.iter().flatten().count(), t.waiters.iter().flatten().count()), (1, 1));
        // A waiter never said leaves nothing behind.
        t.remove(true, w as usize, Instant::now());
        assert!(t.got.iter().all(Option::is_none));
        // One that was said is kept with its wait.
        let w = t.put(true, Entry { tid: 9, site, since: at, write: false, said: true }).unwrap();
        t.remove(true, w as usize, at + Duration::from_millis(700));
        let (e, d) = t.got[0].unwrap();
        assert_eq!((e.tid, d.as_millis()), (9, 700));
        t.remove(false, h as usize, Instant::now());
        assert!(t.holders.iter().all(Option::is_none) && t.waiters.iter().all(Option::is_none));
        // Full: counted, not noted.
        for _ in 0..SLOTS {
            t.put(false, Entry { tid: 1, site, since: at, write: true, said: false }).unwrap();
        }
        assert!(t.put(false, Entry { tid: 1, site, since: at, write: true, said: false }).is_none());
        assert_eq!(t.unnoted, 1);
    }

    #[test]
    fn a_long_wait_is_said_once_with_its_holder() {
        // The live tables, switched on for this test (tokens of other tests
        // in this binary may share them; only this test's threads are read).
        ON.store(2, Relaxed);
        let site = Location::caller();
        let holder = holding(Lock::Pages, true, site);
        let me = this_thread();
        let (tx, rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let waiter = std::thread::spawn(move || {
            let w = waiting(Lock::Pages, false, Location::caller());
            tx.send(this_thread()).unwrap();
            go_rx.recv().unwrap();
            drop(w);
        });
        let wtid = rx.recv().unwrap();
        let later = Instant::now() + Duration::from_millis(600);
        let mine = |v: Vec<(Lock, Entry, Vec<Entry>)>| v.into_iter().filter(|(l, w, _)| *l == Lock::Pages && w.tid == wtid).collect::<Vec<_>>();
        assert!(mine(long_waits(Instant::now(), Duration::from_millis(500))).is_empty(), "not yet half a second");
        let said = mine(long_waits(later, Duration::from_millis(500)));
        assert_eq!(said.len(), 1);
        let (_, w, holders) = &said[0];
        assert!(holders.iter().any(|h| h.tid == me && h.write));
        assert!(mine(long_waits(later, Duration::from_millis(500))).is_empty(), "said once");
        let line = wait_line(Lock::Pages, w, "worker", &[(holders.iter().find(|h| h.tid == me).copied().unwrap(), "main".into(), None)], later);
        assert!(line.starts_with("freeze holder (VICTORY_FREEZE_HOLDER=1): the page table's lock waited for "), "{line}");
        assert!(line.contains(&format!("by thread {wtid} \"worker\" as reader at ")) && line.contains(&format!("held by thread {me} \"main\" as writer at ")), "{line}");
        go_tx.send(()).unwrap();
        waiter.join().unwrap();
        assert!(take_got().iter().any(|(l, e, _)| *l == Lock::Pages && e.tid == wtid), "its getting the lock is kept");
        drop(holder);
        assert!(snapshot()[Lock::Pages as usize].holders.iter().all(|h| h.tid != me));
    }

    #[test]
    fn nobody_noted_is_said_so() {
        let site = Location::caller();
        let now = Instant::now();
        let w = Entry { tid: 3, site, since: now - Duration::from_millis(1800), write: true, said: true };
        let line = wait_line(Lock::Views, &w, "", &[], now);
        assert!(line.contains("the views' lock (mapping calls) waited for 1800 ms by thread 3 \"\" at ") && line.ends_with("held by nobody noted (let go just now, or between holders)"), "{line}");
        let h = Entry { tid: 4, site, since: now - Duration::from_millis(2000), write: true, said: false };
        let x = Entry { tid: 4, site, since: now - Duration::from_millis(1900), write: true, said: false };
        let line = wait_line(Lock::Views, &w, "", &[(h, "gpu".into(), Some((Lock::Mapping, x)))], now);
        assert!(line.contains("thread 4 \"gpu\" at ") && line.contains(" for 2000 ms (itself waiting for the mapping lock at ") && line.ends_with(" for 1900 ms)"), "{line}");
    }
}
