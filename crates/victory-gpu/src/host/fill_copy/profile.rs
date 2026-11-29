//! Submission-side wall time, on only with VICTORY_FILL_COPY_SPLIT=1.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

struct Totals {
    submissions: AtomicU64,
    zero_reads: AtomicU64,
    reads: AtomicU64,
    matched: AtomicU64,
    entries: AtomicU64,
    max_entries: AtomicU64,
    nanos: [AtomicU64; 4],
}

static TOTALS: [Totals; 2] = [const {
    Totals {
        submissions: AtomicU64::new(0),
        zero_reads: AtomicU64::new(0),
        reads: AtomicU64::new(0),
        matched: AtomicU64::new(0),
        entries: AtomicU64::new(0),
        max_entries: AtomicU64::new(0),
        nanos: [const { AtomicU64::new(0) }; 4],
    }
}; 2];

pub(in crate::host) struct Split {
    last: Instant,
    nanos: [u64; 4],
    pub(in crate::host) entries: usize,
    pub(in crate::host) reads: usize,
    pub(in crate::host) matched: usize,
}

impl Split {
    pub(in crate::host) fn begin() -> Self {
        Self { last: Instant::now(), nanos: [0; 4], entries: 0, reads: 0, matched: 0 }
    }

    pub(in crate::host) fn part(&mut self, i: usize) {
        let now = Instant::now();
        self.nanos[i] = now.duration_since(self.last).as_nanos() as u64;
        self.last = now;
    }

    pub(in crate::host) fn record(self, lean: bool) {
        let t = &TOTALS[usize::from(lean)];
        t.zero_reads.fetch_add(u64::from(self.reads == 0), Relaxed);
        t.reads.fetch_add(self.reads as u64, Relaxed);
        t.matched.fetch_add(self.matched as u64, Relaxed);
        t.entries.fetch_add(self.entries as u64, Relaxed);
        t.max_entries.fetch_max(self.entries as u64, Relaxed);
        for (total, nanos) in t.nanos.iter().zip(self.nanos) {
            total.fetch_add(nanos, Relaxed);
        }
        t.submissions.fetch_add(1, Relaxed);
    }
}

pub(in crate::host) fn log(frames: f64) {
    let snapshot = |t: &Totals| {
        let n = t.submissions.swap(0, Relaxed);
        let zero = t.zero_reads.swap(0, Relaxed);
        let reads = t.reads.swap(0, Relaxed);
        let matched = t.matched.swap(0, Relaxed);
        let entries = t.entries.swap(0, Relaxed);
        let max = t.max_entries.swap(0, Relaxed);
        let ms = t.nanos.each_ref().map(|x| x.swap(0, Relaxed) as f64 / (1e6 * frames));
        (n, zero, reads, matched, entries, max, ms)
    };
    let [old, lean] = TOTALS.each_ref().map(snapshot);
    if old.0 == 0 && lean.0 == 0 {
        return;
    }
    let text = |(n, zero, reads, matched, entries, max, ms): (u64, u64, u64, u64, u64, u64, [f64; 4])| {
        let f = |v: u64| v as f64 / frames;
        format!(
            "{:.2} submissions ({:.2} zero reads), {:.2} reads ({:.2} matched), by_copy entries {:.1} mean/{max} max; {:.3} lock+snapshot, {:.3} walk, {:.3} overlap, {:.3} wait",
            f(n), f(zero), f(reads), f(matched), entries as f64 / n.max(1) as f64, ms[0], ms[1], ms[2], ms[3],
        )
    };
    tracing::info!(target: "victory_gpu::host", "fill/copy wait check per frame (ms; VICTORY_FILL_COPY_SPLIT=1): old [{}]; lean [{}]", text(old), text(lean));
}
