//! Diagnostics for matched card512 reads, by what actually happened to them.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use super::Snapshot;
use crate::host::{HostList, Refreshed, Step, card_steps, fill_is_titles};

#[derive(Default)]
struct Totals {
    taken: usize,
    refused: BTreeMap<&'static str, usize>,
    waits: usize,
    time: Duration,
}

static TOTALS: Mutex<Totals> = Mutex::new(Totals {
    taken: 0, refused: BTreeMap::new(), waits: 0, time: Duration::ZERO,
});

pub(in crate::host) struct OfferCounts {
    // One entry per *step*, even when a taken step and a refused step read
    // the same address. Only a recorded replacement removes a CPU read.
    candidates: Vec<(usize, usize, Option<&'static str>)>,
    default_refusal: &'static str,
    totals: Totals,
}

impl OfferCounts {
    pub(in crate::host) fn new(refusal: Option<&'static str>) -> Self {
        Self { candidates: Vec::new(), default_refusal: refusal.unwrap_or("not planned"), totals: Totals::default() }
    }

    pub(in crate::host) fn collect(&mut self, list: &HostList, own: Option<&card_steps::Taken>) {
        for (i, step) in list.deferred().copies.iter().enumerate() {
            let (src, len, why) = match *step {
                Step::Fill(_, src, len, ref to) if !fill_is_titles(src, len) =>
                    (src, len, if to.is_none() { "fill has no GPU destination" } else { self.default_refusal }),
                Step::Copy(_, src, len) =>
                    (src, len, if card_steps::stage() < 2 { "copy needs card steps stage 2" } else { self.default_refusal }),
                _ => continue,
            };
            let reason = (!own.is_some_and(|o| o.takes(list, i))).then_some(why);
            self.candidates.push((src, len, reason));
        }
    }

    pub(in crate::host) fn candidates(&self) -> usize {
        self.candidates.len()
    }

    pub(in crate::host) fn matched(&mut self, writers: Snapshot) -> Vec<Refreshed> {
        writers.matching(std::mem::take(&mut self.candidates), |r| (r.0, r.1), |(_, _, reason), read| {
            if let Some(why) = reason {
                *self.totals.refused.entry(why).or_default() += 1;
                Some(read)
            } else {
                self.totals.taken += 1;
                None
            }
        })
    }

    pub(in crate::host) fn waited(&mut self, time: Duration) {
        self.totals.waits += 1;
        self.totals.time += time;
    }

    pub(in crate::host) fn record(self) {
        if self.totals.taken == 0 && self.totals.refused.is_empty() {
            return;
        }
        let mut total = TOTALS.lock().unwrap_or_else(|e| e.into_inner());
        total.taken += self.totals.taken;
        for (reason, n) in self.totals.refused {
            *total.refused.entry(reason).or_default() += n;
        }
        total.waits += self.totals.waits;
        total.time += self.totals.time;
    }
}

pub(in crate::host) fn log_offer(frames: f64) {
    if crate::perf::FILL_ON_CARD.chosen() != 1 {
        return;
    }
    let total = std::mem::take(&mut *TOTALS.lock().unwrap_or_else(|e| e.into_inner()));
    let refused: usize = total.refused.values().sum();
    let reasons: Vec<_> = total.refused.into_iter().map(|(why, n)| format!("{why}: {:.2}", n as f64 / frames)).collect();
    let reasons = if reasons.is_empty() { "none".into() } else { reasons.join("; ") };
    tracing::info!(
        "fill on card per frame: offered {:.2}, taken {:.2}, refused {:.2} by reason {reasons}, waits left {:.2}, ms waited {:.3}",
        (total.taken + refused) as f64 / frames,
        total.taken as f64 / frames,
        refused as f64 / frames,
        total.waits as f64 / frames,
        total.time.as_secs_f64() * 1e3 / frames,
    );
}
