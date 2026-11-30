//! Diagnostics: how long streamed data takes to reach the screen.
//! `VICTORY_STREAM_TRACE=1` (read once; unset or anything else: off, and
//! nothing here runs). Each DirectStorage request the runtime finishes is
//! followed from the title's enqueue to the first look of a texture's host
//! copy at its bytes (the refresh, done when a list that samples the texture
//! is submitted, or by the pass over textures picked by index), and on to
//! the next present after that refresh. Every 5 s one line (at the
//! `victory_gpu::host` target, which the launchers already log at info) gives
//! p50/p99/max of each step and what is left over: requests no texture
//! looked at within 10 s (meshes, buffers, textures nothing drew) and
//! requests dropped because too many were pending.
//!
//! Log-only: nothing here changes what is uploaded, when, or in which order.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Whether the trace is on (`VICTORY_STREAM_TRACE=1`).
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_STREAM_TRACE").is_ok_and(|v| v.trim() == "1"))
}

/// Requests pending (done, not yet seen by a texture refresh) at most;
/// more are dropped and counted.
const MOST_PENDING: usize = 1 << 18;
/// Samples per step and window at most (the rest are counted, not kept).
const MOST_SAMPLES: usize = 1 << 17;
/// A done request no texture refresh covered in this long is let go.
const AGE_OUT: Duration = Duration::from_secs(10);
/// The window of a line.
const WINDOW: Duration = Duration::from_secs(5);
/// Destination bytes of one request at most, for the overlap search
/// (the kit's limit on a decompressed stream is 32 MiB).
const LONGEST: usize = 64 << 20;

/// The steps, in order.
const STEPS: [&str; 7] = [
    "enqueue->submit",
    "submit->start",
    "start->done",
    "enqueue->done",
    "done->refresh",
    "refresh->present",
    "enqueue->present",
];

#[derive(Clone, Copy)]
struct Pending {
    end: usize,
    enqueued: Instant,
    done: Instant,
}

#[derive(Clone, Copy)]
struct Refreshed {
    frame: u64,
    enqueued: Instant,
    refreshed: Instant,
}

struct Trace {
    /// Done requests by destination start (several may share one).
    pending: BTreeMap<usize, Vec<Pending>>,
    pending_n: usize,
    /// Refreshed, waiting for the present of their frame.
    shown: Vec<Refreshed>,
    /// Milliseconds of each step in this window, and samples not kept.
    samples: [Vec<u32>; 7],
    unkept: u64,
    /// In this window: requests done, ranges they named, refreshes that
    /// covered at least one, requests aged out, dropped.
    done: u64,
    ranges: u64,
    covering: u64,
    aged: u64,
    dropped: u64,
    since: Instant,
}

static ANY_PENDING: AtomicBool = AtomicBool::new(false);

fn trace() -> &'static Mutex<Trace> {
    static TRACE: OnceLock<Mutex<Trace>> = OnceLock::new();
    TRACE.get_or_init(|| {
        Mutex::new(Trace {
            pending: BTreeMap::new(),
            pending_n: 0,
            shown: Vec::new(),
            samples: Default::default(),
            unkept: 0,
            done: 0,
            ranges: 0,
            covering: 0,
            aged: 0,
            dropped: 0,
            since: Instant::now(),
        })
    })
}

fn ms(from: Instant, to: Instant) -> u32 {
    to.saturating_duration_since(from).as_millis().min(u128::from(u32::MAX)) as u32
}

impl Trace {
    fn sample(&mut self, step: usize, value: u32) {
        let v = &mut self.samples[step];
        if v.len() < MOST_SAMPLES {
            v.push(value);
        } else {
            self.unkept += 1;
        }
    }

    /// The window's line, once it is over; then a new window.
    fn tick(&mut self, now: Instant) {
        if now.saturating_duration_since(self.since) < WINDOW {
            return;
        }
        // Done requests nothing looked at in `AGE_OUT`.
        let before = self.pending_n;
        self.pending.retain(|_, list| {
            list.retain(|p| now.saturating_duration_since(p.done) < AGE_OUT);
            !list.is_empty()
        });
        self.pending_n = self.pending.values().map(Vec::len).sum();
        self.aged += (before - self.pending_n) as u64;
        ANY_PENDING.store(self.pending_n > 0, Relaxed);
        // Refreshed ones whose present never came (no present for that long).
        self.shown.retain(|r| now.saturating_duration_since(r.refreshed) < AGE_OUT);
        let seconds = now.saturating_duration_since(self.since).as_secs_f64();
        let steps: Vec<String> = STEPS
            .iter()
            .zip(self.samples.iter_mut())
            .map(|(name, v)| {
                let [n, p50, p99, most] = summary(v);
                format!("{name} n {n} p50 {p50} p99 {p99} max {most}")
            })
            .collect();
        tracing::info!(
            target: "victory_gpu::host",
            "stream trace (VICTORY_STREAM_TRACE=1), last {seconds:.1} s, ms: {}; requests done {} ({} ranges), refreshes that covered one {}, pending {} (not seen by a texture in {} s: {}, dropped {}), waiting for a present {}, samples not kept {}",
            steps.join("; "),
            self.done,
            self.ranges,
            self.covering,
            self.pending_n,
            AGE_OUT.as_secs(),
            self.aged,
            self.dropped,
            self.shown.len(),
            self.unkept,
        );
        for v in &mut self.samples {
            v.clear();
        }
        self.unkept = 0;
        self.done = 0;
        self.ranges = 0;
        self.covering = 0;
        self.aged = 0;
        self.dropped = 0;
        self.since = now;
    }
}

/// Count, p50, p99 and max of `v` (sorted in place); zeros when empty.
fn summary(v: &mut [u32]) -> [usize; 4] {
    if v.is_empty() {
        return [0; 4];
    }
    v.sort_unstable();
    let at = |p: f64| v[((v.len() as f64 * p) as usize).min(v.len() - 1)] as usize;
    [v.len(), at(0.5), at(0.99), v[v.len() - 1] as usize]
}

/// A DirectStorage request finished and its bytes are in title memory at
/// `ranges` (address, bytes: where the title sees them). The times are the
/// title's enqueue and submit (`None`: not known) and the worker's start;
/// done is now.
pub fn request_done(enqueued: Option<Instant>, submitted: Option<Instant>, started: Instant, ranges: &[(usize, usize)]) {
    if !on() {
        return;
    }
    let done = Instant::now();
    let enqueued = enqueued.or(submitted).unwrap_or(started);
    let submitted = submitted.unwrap_or(enqueued);
    let mut t = trace().lock().unwrap_or_else(|e| e.into_inner());
    t.done += 1;
    t.sample(0, ms(enqueued, submitted));
    t.sample(1, ms(submitted, started));
    t.sample(2, ms(started, done));
    t.sample(3, ms(enqueued, done));
    for &(at, len) in ranges {
        if len == 0 {
            continue;
        }
        t.ranges += 1;
        if t.pending_n >= MOST_PENDING {
            t.dropped += 1;
            continue;
        }
        let end = at.saturating_add(len.min(LONGEST));
        t.pending.entry(at).or_default().push(Pending { end, enqueued, done });
        t.pending_n += 1;
    }
    ANY_PENDING.store(t.pending_n > 0, Relaxed);
    t.tick(done);
}

/// A texture's host copy looked at title memory `[at, at + len)` now (its
/// refresh read or hashed it): the pending requests whose bytes lie there
/// are on their way to the screen.
pub(crate) fn covered(at: usize, len: usize) {
    if !on() || len == 0 || !ANY_PENDING.load(Relaxed) {
        return;
    }
    let now = Instant::now();
    let end = at.saturating_add(len);
    let frame = crate::frame::current();
    let mut t = trace().lock().unwrap_or_else(|e| e.into_inner());
    let starts: Vec<usize> = t
        .pending
        .range(at.saturating_sub(LONGEST)..end)
        .filter(|(_, list)| list.iter().any(|p| p.end > at))
        .map(|(&start, _)| start)
        .collect();
    let mut found = 0usize;
    for start in starts {
        let Some(list) = t.pending.get_mut(&start) else {
            continue;
        };
        let (hit, keep): (Vec<Pending>, Vec<Pending>) = list.drain(..).partition(|p| p.end > at);
        *list = keep;
        if list.is_empty() {
            t.pending.remove(&start);
        }
        for p in hit {
            found += 1;
            t.sample(4, ms(p.done, now));
            t.shown.push(Refreshed { frame, enqueued: p.enqueued, refreshed: now });
        }
    }
    if found > 0 {
        t.pending_n -= found;
        t.covering += 1;
        ANY_PENDING.store(t.pending_n > 0, Relaxed);
    }
    t.tick(now);
}

/// Before a present: the refreshed requests of this frame and earlier are
/// on screen (at the earliest) with it.
pub(crate) fn presented() {
    if !on() {
        return;
    }
    let now = Instant::now();
    let frame = crate::frame::current();
    let mut t = trace().lock().unwrap_or_else(|e| e.into_inner());
    let shown = std::mem::take(&mut t.shown);
    let (now_shown, later): (Vec<Refreshed>, Vec<Refreshed>) = shown.into_iter().partition(|r| r.frame <= frame);
    t.shown = later;
    for r in now_shown {
        t.sample(5, ms(r.refreshed, now));
        t.sample(6, ms(r.enqueued, now));
    }
    t.tick(now);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> Trace {
        Trace {
            pending: BTreeMap::new(),
            pending_n: 0,
            shown: Vec::new(),
            samples: Default::default(),
            unkept: 0,
            done: 0,
            ranges: 0,
            covering: 0,
            aged: 0,
            dropped: 0,
            since: Instant::now(),
        }
    }

    #[test]
    fn summary_gives_count_median_tail_and_most() {
        let mut v: Vec<u32> = (1..=100).rev().collect();
        assert_eq!(summary(&mut v), [100, 51, 100, 100]);
        assert_eq!(summary(&mut []), [0, 0, 0, 0]);
    }

    #[test]
    fn old_pending_requests_age_out_at_the_tick() {
        let mut t = fresh();
        let long_ago = Instant::now() - Duration::from_secs(20);
        t.pending.entry(0x1000).or_default().push(Pending { end: 0x2000, enqueued: long_ago, done: long_ago });
        t.pending.entry(0x3000).or_default().push(Pending {
            end: 0x4000,
            enqueued: Instant::now(),
            done: Instant::now(),
        });
        t.pending_n = 2;
        t.since = long_ago;
        t.tick(Instant::now());
        assert_eq!(t.pending_n, 1);
        assert!(t.pending.contains_key(&0x3000));
        assert_eq!(t.aged, 0, "counters start again after the line");
    }
}
