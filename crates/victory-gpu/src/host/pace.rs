//! Intervals between the host's counted presents, not title frame tokens.

use std::time::{Duration, Instant};

const FINE_NS: u64 = 250_000;
const COARSE_NS: u64 = 5_000_000;
const FINE_END_NS: u64 = 100_000_000;
const COARSE_END_NS: u64 = 2_000_000_000;
const FINE_BUCKETS: usize = (FINE_END_NS / FINE_NS) as usize;
const OVERFLOW: usize = FINE_BUCKETS + ((COARSE_END_NS - FINE_END_NS) / COARSE_NS) as usize;
const REPORT_EVERY: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Summary {
    pub frames: u64,
    pub mean: f64,
    pub p50: f64,
    pub p90: f64,
    pub p99: f64,
    pub p999: f64,
    pub max: f64,
    pub over: [u64; 3],
}

struct Histogram {
    buckets: [u64; OVERFLOW + 1],
    frames: u64,
    total_ns: u128,
    max_ns: u64,
    over: [u64; 3],
}

impl Histogram {
    const fn new() -> Self {
        Self {
            buckets: [0; OVERFLOW + 1],
            frames: 0,
            total_ns: 0,
            max_ns: 0,
            over: [0; 3],
        }
    }

    fn record(&mut self, interval: Duration) {
        let ns = interval.as_nanos().min(u128::from(u64::MAX)) as u64;
        let bucket = if ns < FINE_END_NS {
            (ns / FINE_NS) as usize
        } else if ns < COARSE_END_NS {
            FINE_BUCKETS + ((ns - FINE_END_NS) / COARSE_NS) as usize
        } else {
            OVERFLOW
        };
        self.buckets[bucket] += 1;
        self.frames += 1;
        self.total_ns += u128::from(ns);
        self.max_ns = self.max_ns.max(ns);
        for (count, threshold) in self
            .over
            .iter_mut()
            .zip([33_000_000, 50_000_000, 100_000_000])
        {
            *count += u64::from(ns > threshold);
        }
    }

    /// Nearest-rank percentile in thousandths, estimated by the bucket's lower edge.
    /// The last bucket holds everything from 2 s up; max and mean are uncapped.
    fn percentile_ms(&self, q: u64) -> f64 {
        let mut rank = (self.frames * q).div_ceil(1_000);
        for (i, &count) in self.buckets.iter().enumerate() {
            if rank <= count {
                let ns = if i < FINE_BUCKETS {
                    i as u64 * FINE_NS
                } else {
                    FINE_END_NS + (i - FINE_BUCKETS) as u64 * COARSE_NS
                };
                return ns as f64 / 1_000_000.0;
            }
            rank -= count;
        }
        unreachable!("rank must be within the histogram")
    }

    fn summary(&self) -> Summary {
        if self.frames == 0 {
            return Summary::default();
        }
        Summary {
            frames: self.frames,
            mean: self.total_ns as f64 / self.frames as f64 / 1_000_000.0,
            p50: self.percentile_ms(500),
            p90: self.percentile_ms(900),
            p99: self.percentile_ms(990),
            p999: self.percentile_ms(999),
            max: self.max_ns as f64 / 1_000_000.0,
            over: self.over,
        }
    }
}

pub(super) struct Pacer {
    last_present: Option<Instant>,
    last_lifetime_report: Option<Instant>,
    second: Histogram,
    lifetime: Histogram,
}

impl Pacer {
    pub(super) const fn new() -> Self {
        Self {
            last_present: None,
            last_lifetime_report: None,
            second: Histogram::new(),
            lifetime: Histogram::new(),
        }
    }

    pub(super) fn presented(&mut self, now: Instant) {
        if let Some(last) = self.last_present.replace(now) {
            let interval = now.duration_since(last);
            self.second.record(interval);
            self.lifetime.record(interval);
        } else {
            self.last_lifetime_report = Some(now);
        }
    }

    pub(super) fn finish_second(&mut self, now: Instant) -> (Summary, Option<Summary>) {
        let second = self.second.summary();
        self.second = Histogram::new();
        let lifetime = if self
            .last_lifetime_report
            .is_some_and(|then| now.duration_since(then) >= REPORT_EVERY)
        {
            self.last_lifetime_report = Some(now);
            Some(self.lifetime.summary())
        } else {
            None
        };
        (second, lifetime)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn us(us: u64) -> Duration {
        Duration::from_micros(us)
    }

    #[test]
    fn frame_pace_percentiles_match_sorted_oracle_within_bucket() {
        // Deterministic random data with tails in the fine, coarse and overflow buckets.
        let mut seed = 0x385921f64e12a64fu64;
        let mut samples = Vec::new();
        let mut hist = Histogram::new();
        for _ in 0..10_001 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let sample = match (seed >> 32) % 1_000 {
                0 => 2_000_000 + ((seed >> 16) % 300_000),
                1..=24 => 100_000 + ((seed >> 16) % 1_900_000),
                _ => (seed >> 16) % 100_000,
            };
            samples.push(sample);
            hist.record(us(sample));
        }
        samples.sort_unstable();
        for q in [1, 500, 900, 990, 999, 1000] {
            let exact = samples[(samples.len() * q).div_ceil(1_000) - 1];
            let estimate = hist.percentile_ms(q as u64);
            if exact >= 2_000_000 {
                assert_eq!(estimate, 2_000.0);
            } else {
                let exact_ms = exact as f64 / 1_000.0;
                let width = if exact < 100_000 { 0.25 } else { 5.0 };
                assert!(
                    estimate <= exact_ms && exact_ms < estimate + width,
                    "q={q}, exact={exact_ms}, estimate={estimate}"
                );
            }
        }
    }

    #[test]
    fn frame_pace_bucket_edges() {
        for (sample_us, estimate_ms) in [
            (0, 0.0),
            (249, 0.0),
            (250, 0.25),
            (99_999, 99.75),
            (100_000, 100.0),
            (104_999, 100.0),
            (105_000, 105.0),
            (1_999_999, 1_995.0),
            (2_000_000, 2_000.0),
            (5_000_000, 2_000.0),
        ] {
            let mut hist = Histogram::new();
            hist.record(us(sample_us));
            let s = hist.summary();
            assert_eq!(s.p99, estimate_ms, "sample={sample_us} us");
            assert_eq!(s.max, sample_us as f64 / 1_000.0);
        }
    }

    #[test]
    fn frame_pace_thresholds_count_strict_exceedances() {
        let mut hist = Histogram::new();
        for (ms, expected) in [(33, [1, 0, 0]), (50, [3, 1, 0]), (100, [5, 3, 1])] {
            let threshold = Duration::from_millis(ms);
            hist.record(threshold);
            hist.record(threshold + Duration::from_nanos(1));
            assert_eq!(hist.summary().over, expected);
        }
    }

    #[test]
    fn frame_pace_second_reset_keeps_interval_and_cumulative_state() {
        let start = Instant::now();
        let mut pace = Pacer::new();
        pace.presented(start);
        let (empty, cumulative) = pace.finish_second(start);
        assert_eq!(empty, Summary::default());
        assert!(cumulative.is_none());

        pace.presented(start + us(16_750));
        pace.presented(start + us(66_750));
        let (second, cumulative) = pace.finish_second(start + us(1_000_000));
        assert_eq!(second.frames, 2);
        assert_eq!(second.mean, 33.375);
        assert_eq!(second.p50, 16.75);
        assert_eq!(second.p90, 50.0);
        assert_eq!(second.max, 50.0);
        assert!(cumulative.is_none());
        assert_eq!(
            pace.finish_second(start + us(2_000_000)).0,
            Summary::default()
        );

        // A hitch crossing a second boundary goes in the second where it ends.
        pace.presented(start + us(10_000_000));
        let (second, cumulative) = pace.finish_second(start + us(10_000_000));
        assert_eq!(second.frames, 1);
        assert_eq!(second.max, 9_933.25);
        let cumulative = cumulative.unwrap();
        assert_eq!(cumulative.frames, 3);
        assert_eq!(cumulative.max, 9_933.25);
        assert_eq!(cumulative.p999, 2_000.0);
        assert_eq!(cumulative.over, [2, 1, 1]);
        assert!(pace.finish_second(start + us(19_000_000)).1.is_none());
        assert_eq!(
            pace.finish_second(start + us(20_000_000)).1,
            Some(cumulative)
        );
    }
}
