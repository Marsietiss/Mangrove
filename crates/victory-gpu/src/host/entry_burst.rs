//! Entry burst `entry_burst` (`crate::perf::ENTRY_BURST`, live, launch
//! variable `VICTORY_ENTRY_BURST`, default 0: everything as before).
//!
//! At world entry some 12,400 host objects are made in about 3 s, each with
//! its own `MakeResident` ([`super::resident`]) and its own wait on the
//! mapping queue ([`super::mapped`]), while the PC's free memory runs out.
//!
//! - `1`: the title stock made by the prewarm (`VICTORY_TITLE_PREWARM_COUNT`)
//!   is kept: no trim and no shared-memory step drops it, and a stop of the
//!   prewarm under pressure keeps what was made (a line says each kept trim,
//!   with the PC's available memory). A line says when the stock runs out.
//!   This counter is on: every `resident()` / `mapped()` call is summed by
//!   caller site, each one over [`SLOW_US`] gets a line of its own, and one
//!   line a second at most gives the sums ([`note`]).
//! - `2`: that, and a new window of title memory (with its card side) is
//!   made outside the windows' table writer, with a ticket per window (as
//!   title buffers' copies are, `VICTORY_SHADOW_TICKETS`), and the waits of
//!   [`super::mapped`] spread over [`super::MAPPED_LANES`] queues of their
//!   own instead of all waiting behind one lock.

use std::cell::Cell;
use std::collections::HashMap;
use std::panic::Location;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

thread_local! {
    /// Tests: this thread's level, in place of the live switch.
    static HERE: Cell<Option<u8>> = const { Cell::new(None) };
    /// The caller of the shared / unordered-access buffer being made on this
    /// thread (level 1 and up), for the lines of its residency waits.
    static OUTER: Cell<Option<&'static Location<'static>>> = const { Cell::new(None) };
    /// The bytes last made resident on this thread (level 1 and up): the
    /// size the next `mapped()` wait is for.
    static LAST_SIZE: Cell<Option<u64>> = const { Cell::new(None) };
}

/// The level in effect for this thread: 0, 1 or 2.
pub(crate) fn level() -> u8 {
    if let Some(level) = HERE.get() {
        return level;
    }
    crate::perf::ENTRY_BURST.now() as u8
}

/// Tests: this thread's [`level`], or `None` for the live switch's.
#[cfg(test)]
pub(crate) fn set_here(level: Option<u8>) {
    HERE.set(level);
}

/// A call of this long or longer gets a line of its own.
pub(crate) const SLOW_US: u64 = 50_000;
/// At most so many such lines a second (the rest are counted).
const SLOW_LINES: u64 = 40;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Kind {
    Resident,
    Mapped,
}

impl Kind {
    fn text(self) -> &'static str {
        match self {
            Kind::Resident => "resident",
            Kind::Mapped => "mapped",
        }
    }
}

/// Until dropped, the buffer being made on this thread is for `site`.
pub(crate) struct For(Option<Option<&'static Location<'static>>>);

impl Drop for For {
    fn drop(&mut self) {
        if let Some(before) = self.0 {
            OUTER.set(before);
        }
    }
}

/// With level 1 and up, names `site` as the maker of what this thread makes
/// until the guard goes. Below: nothing.
pub(crate) fn making_for(site: &'static Location<'static>) -> For {
    if level() == 0 {
        return For(None);
    }
    For(Some(OUTER.replace(Some(site))))
}

/// The size of what was last made resident here, for `mapped()`.
pub(crate) fn last_size() -> Option<u64> {
    LAST_SIZE.get()
}

/// Per site: calls, microseconds, the longest.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Sum {
    pub calls: u64,
    pub us: u64,
    pub longest: u64,
}

type Key = (Kind, &'static Location<'static>, Option<&'static Location<'static>>);

#[derive(Default)]
struct Sums {
    per: HashMap<Key, Sum>,
    slow: u64,
    slow_unsaid: u64,
    /// Microseconds `mapped()` waited for a queue's lock.
    lane_wait_us: u64,
    lane_wait_longest: u64,
    /// Level 2: windows made outside the windows' table writer, windows
    /// taken from a maker after waiting for its ticket, and the
    /// microseconds (and the longest) waited for tickets.
    windows_made: u64,
    windows_waited: u64,
    ticket_wait_us: u64,
    ticket_wait_longest: u64,
    since_ms: u64,
}

static SUMS: Mutex<Option<Sums>> = Mutex::new(None);
/// When the last sums line was said ([`super::coarse_ms`]).
static SAID_MS: AtomicU64 = AtomicU64::new(0);

/// Level 1 and up: one `kind` call at `site` took `us` microseconds, for
/// `size` bytes (if known). Summed; a call of [`SLOW_US`] or more is said at
/// once with the thread, the size and the PC's available memory.
pub(crate) fn note(kind: Kind, site: &'static Location<'static>, us: u64, size: Option<u64>) {
    if kind == Kind::Resident {
        LAST_SIZE.set(size);
    }
    let outer = OUTER.get();
    #[cfg(test)]
    NOTED.with(|n| n.borrow_mut().push((kind, site, outer, us, size)));
    let say = {
        let mut sums = SUMS.lock().unwrap_or_else(|e| e.into_inner());
        let sums = sums.get_or_insert_with(|| Sums { since_ms: super::coarse_ms(), ..Default::default() });
        let s = sums.per.entry((kind, site, outer)).or_default();
        s.calls += 1;
        s.us += us;
        s.longest = s.longest.max(us);
        if us >= SLOW_US {
            sums.slow += 1;
            if sums.slow <= SLOW_LINES {
                true
            } else {
                sums.slow_unsaid += 1;
                false
            }
        } else {
            false
        }
    };
    if say {
        let thread = std::thread::current();
        let available_mb = super::available_physical_ram().map(|b| b >> 20);
        tracing::info!(
            "entry burst: a {} call took {:.1} ms at {site}{} on {} ({:?}), {}, {} MB of the PC's memory available",
            kind.text(),
            us as f64 / 1000.0,
            outer.map(|o| format!(" for {o}")).unwrap_or_default(),
            thread.name().unwrap_or("-"),
            thread.id(),
            size.map_or("size unknown".to_string(), |b| format!("{:.2} MB", b as f64 / (1 << 20) as f64)),
            available_mb.map_or("?".to_string(), |m| m.to_string()),
        );
    }
    tick();
}

/// Level 2: `mapped()` waited `us` microseconds for its queue's lock.
pub(crate) fn note_lane_wait(us: u64) {
    let mut sums = SUMS.lock().unwrap_or_else(|e| e.into_inner());
    let sums = sums.get_or_insert_with(|| Sums { since_ms: super::coarse_ms(), ..Default::default() });
    sums.lane_wait_us += us;
    sums.lane_wait_longest = sums.lane_wait_longest.max(us);
}

/// Level 2: a window was made outside the table's writer (`made`), or
/// taken from its maker, after `waited_us` microseconds for its ticket.
pub(crate) fn note_window(made: bool, waited_us: u64) {
    {
        let mut sums = SUMS.lock().unwrap_or_else(|e| e.into_inner());
        let sums = sums.get_or_insert_with(|| Sums { since_ms: super::coarse_ms(), ..Default::default() });
        if made {
            sums.windows_made += 1;
        } else {
            sums.windows_waited += 1;
        }
        sums.ticket_wait_us += waited_us;
        sums.ticket_wait_longest = sums.ticket_wait_longest.max(waited_us);
    }
    tick();
}

/// Says the sums line if a second has passed since the last one and
/// anything was counted.
pub(crate) fn tick() {
    let now = super::coarse_ms();
    let last = SAID_MS.load(Relaxed);
    if now < last + 1000 || SAID_MS.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let taken = SUMS.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(sums) = taken else { return };
    if sums.per.is_empty() && sums.windows_made + sums.windows_waited == 0 {
        return;
    }
    let available_mb = super::available_physical_ram().map(|b| b >> 20);
    tracing::info!("{}", line(&sums, now.saturating_sub(sums.since_ms), available_mb));
}

/// The sums line.
fn line(sums: &Sums, ms: u64, available_mb: Option<u64>) -> String {
    use std::fmt::Write;
    let mut total = [Sum::default(); 2];
    for ((kind, ..), s) in &sums.per {
        let t = &mut total[*kind as usize];
        t.calls += s.calls;
        t.us += s.us;
        t.longest = t.longest.max(s.longest);
    }
    let mut out = format!(
        "entry burst per {:.1} s ({} MB available): resident {} calls {:.1} ms (the longest {:.1} ms), mapped {} calls {:.1} ms (the longest {:.1} ms), {} calls over {} ms ({} not said), mapped's queue locks waited {:.1} ms (the longest {:.1} ms), {} windows made off the table lock and {} taken from their maker, tickets waited {:.1} ms (the longest {:.1} ms); by site:",
        ms as f64 / 1000.0,
        available_mb.map_or("?".to_string(), |m| m.to_string()),
        total[0].calls,
        total[0].us as f64 / 1000.0,
        total[0].longest as f64 / 1000.0,
        total[1].calls,
        total[1].us as f64 / 1000.0,
        total[1].longest as f64 / 1000.0,
        sums.slow,
        SLOW_US / 1000,
        sums.slow_unsaid,
        sums.lane_wait_us as f64 / 1000.0,
        sums.lane_wait_longest as f64 / 1000.0,
        sums.windows_made,
        sums.windows_waited,
        sums.ticket_wait_us as f64 / 1000.0,
        sums.ticket_wait_longest as f64 / 1000.0,
    );
    let mut sites: Vec<_> = sums.per.iter().collect();
    sites.sort_by(|a, b| b.1.us.cmp(&a.1.us).then(a.0.1.to_string().cmp(&b.0.1.to_string())));
    for ((kind, site, outer), s) in sites.iter().take(10) {
        let _ = write!(
            out,
            " {} {site}{} x{} {:.1} ms (the longest {:.1} ms);",
            kind.text(),
            outer.map(|o| format!(" for {o}")).unwrap_or_default(),
            s.calls,
            s.us as f64 / 1000.0,
            s.longest as f64 / 1000.0
        );
    }
    if sites.len() > 10 {
        let _ = write!(out, " and {} sites more", sites.len() - 10);
    }
    out
}

#[cfg(test)]
thread_local! {
    /// Tests: what [`note`] was given on this thread.
    static NOTED: std::cell::RefCell<Vec<(Kind, &'static Location<'static>, Option<&'static Location<'static>>, u64, Option<u64>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Tests: what [`note`] was given on this thread since the last call.
#[cfg(test)]
pub(crate) fn noted_here() -> Vec<(Kind, &'static Location<'static>, Option<&'static Location<'static>>, u64, Option<u64>)> {
    NOTED.with(|n| std::mem::take(&mut *n.borrow_mut()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_follows_this_threads_override() {
        set_here(Some(2));
        assert_eq!(level(), 2);
        set_here(Some(0));
        assert_eq!(level(), 0);
        set_here(None);
    }

    #[test]
    fn making_for_names_the_site_only_when_on() {
        let site = Location::caller();
        set_here(Some(0));
        {
            let _g = making_for(site);
            assert_eq!(OUTER.get(), None);
        }
        set_here(Some(1));
        {
            let _g = making_for(site);
            assert_eq!(OUTER.get(), Some(site));
        }
        assert_eq!(OUTER.get(), None);
        set_here(None);
    }

    #[test]
    fn slow_calls_are_summed_by_site() {
        set_here(Some(1));
        let outer = Location::caller();
        let site = Location::caller();
        {
            let _g = making_for(outer);
            note(Kind::Resident, site, 120_000, Some(4 << 20));
            assert_eq!(last_size(), Some(4 << 20));
            note(Kind::Resident, site, 10_000, Some(64 << 10));
            note(Kind::Mapped, site, 70_000, last_size());
        }
        set_here(None);
        let noted = noted_here();
        assert_eq!(
            noted,
            [
                (Kind::Resident, site, Some(outer), 120_000, Some(4 << 20)),
                (Kind::Resident, site, Some(outer), 10_000, Some(64 << 10)),
                (Kind::Mapped, site, Some(outer), 70_000, Some(64 << 10)),
            ]
        );
    }

    /// A shared buffer made here, and where this was called from (the
    /// caller site its residency waits are noted for).
    #[track_caller]
    fn made_here(host: &super::super::Host) -> (bool, &'static Location<'static>) {
        (host.shared_buffer(64 << 10).is_some(), Location::caller())
    }

    #[test]
    fn residency_waits_are_noted_only_when_on() {
        let Some(host) = super::super::host() else { return };
        if !super::super::wait_resident() {
            return;
        }
        noted_here();
        set_here(Some(0));
        let (ok, _) = made_here(host);
        assert!(ok);
        assert!(noted_here().is_empty(), "off: nothing noted");
        for level in [1, 2] {
            set_here(Some(level));
            let (ok, outer) = made_here(host);
            assert!(ok);
            let noted = noted_here();
            let kinds: Vec<_> = noted.iter().map(|n| n.0).collect();
            assert_eq!(kinds, [Kind::Resident, Kind::Mapped], "level {level}: {noted:?}");
            for n in &noted {
                assert_eq!(n.2, Some(outer), "level {level}: made for the caller");
                assert!(n.1.file().ends_with("host.rs"), "{}", n.1);
                assert_eq!(n.4, Some(64 << 10), "level {level}: the size");
            }
        }
        set_here(None);
    }

    /// `entry_burst` 2: a `mapped()` wait goes to another queue while the
    /// first is held; below 2 it waits for the first, as before.
    #[test]
    fn mapped_waits_spread_over_queues_only_at_level_two() {
        use std::time::Duration;
        let Some(host) = super::super::host() else { return };
        if !super::super::wait_resident() {
            return;
        }
        for level in [0u8, 1, 2] {
            let held = super::super::ASIDES[0].lock().unwrap_or_else(|e| e.into_inner());
            let (done, finished) = std::sync::mpsc::channel();
            let device = host.device.clone();
            let waiter = std::thread::spawn(move || {
                set_here(Some(level));
                let ok = super::super::mapped(&device).is_ok();
                done.send(ok).unwrap();
            });
            let early = finished.recv_timeout(Duration::from_millis(400));
            drop(held);
            if level >= 2 {
                assert_eq!(early, Ok(true), "level 2: another queue");
            } else {
                assert!(early.is_err(), "level {level}: waits for the first queue");
                assert_eq!(finished.recv_timeout(Duration::from_secs(10)), Ok(true));
            }
            waiter.join().unwrap();
        }
        // Many at once, every queue used, all mapped.
        let device = host.device.clone();
        let threads: Vec<_> = (0..16)
            .map(|_| {
                let device = device.clone();
                std::thread::spawn(move || {
                    set_here(Some(2));
                    (0..20).all(|_| super::super::mapped(&device).is_ok())
                })
            })
            .collect();
        assert!(threads.into_iter().all(|t| t.join().unwrap()));
    }

    #[test]
    fn the_line_has_totals_and_sites_by_time() {
        let a = Location::caller();
        let b = Location::caller();
        let mut sums = Sums::default();
        sums.per.insert((Kind::Resident, a, None), Sum { calls: 3, us: 900_000, longest: 645_800 });
        sums.per.insert((Kind::Mapped, b, Some(a)), Sum { calls: 2, us: 2_000, longest: 1_500 });
        sums.slow = 2;
        sums.lane_wait_us = 5_000;
        sums.lane_wait_longest = 4_000;
        sums.windows_made = 3;
        sums.windows_waited = 1;
        sums.ticket_wait_us = 250_000;
        sums.ticket_wait_longest = 200_000;
        let text = line(&sums, 1_000, Some(343));
        assert!(text.starts_with("entry burst per 1.0 s (343 MB available): resident 3 calls 900.0 ms (the longest 645.8 ms), mapped 2 calls 2.0 ms"), "{text}");
        assert!(text.contains("2 calls over 50 ms (0 not said)"), "{text}");
        assert!(text.contains("queue locks waited 5.0 ms (the longest 4.0 ms)"), "{text}");
        assert!(text.contains("3 windows made off the table lock and 1 taken from their maker, tickets waited 250.0 ms (the longest 200.0 ms)"), "{text}");
        let at_a = text.find(&format!(" resident {a} x3")).expect(&text);
        let at_b = text.find(&format!(" mapped {b} for {a} x2")).expect(&text);
        assert!(at_a < at_b, "{text}");
    }
}
