//! Fill/copy reads of title memory under other in-flight writers.

use super::{CopyWrites, Refreshed, Step, hazard};
#[cfg(test)]
use super::fill_copy_reads;

/// The wider asks only replace waits in the card512 fill/copy path.
pub(super) fn offer_on_card() -> bool {
    crate::perf::FILL_ON_CARD.chosen() == 1 && super::refresh_from_writers() && crate::perf::card_fill_copy()
}

#[cfg(feature = "diagnostics")]
mod offer;
#[cfg(feature = "diagnostics")]
pub(super) use offer::{OfferCounts, log_offer};

#[cfg(feature = "diagnostics")]
pub(super) mod profile;

type Range = (usize, usize);

pub(super) enum Snapshot {
    PerCopy(Vec<CopyWrites>),
    Flat(Vec<Range>),
}

impl Snapshot {
    /// Take only `by_copy` ranges, never broader title-memory marks. The
    /// sentinel normally has no copy; preserve the old subtraction if one
    /// exists. This copies ranges in one allocation under LINE; sorting
    /// and querying them are done after releasing it.
    pub(super) fn new(by: &[CopyWrites], lean: bool) -> Self {
        if lean && !by.is_empty() && !by.iter().any(|w| w.copy == u64::MAX) {
            let mut flat = Vec::with_capacity(by.iter().map(|w| w.ranges.len()).sum());
            for w in by {
                flat.extend_from_slice(&w.ranges);
            }
            Self::Flat(flat)
        } else {
            Self::PerCopy(by.to_vec())
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        // Even an entry with no ranges used to cause the deferred scan.
        matches!(self, Self::PerCopy(by) if by.is_empty())
    }

    pub(super) fn matching_reads(self, reads: Vec<Range>) -> Vec<Refreshed> {
        self.matching(reads, |r| *r, |_, matched| Some(matched))
    }

    /// Filter by the same ranges regardless of whether diagnostics attach a
    /// step's taken/refused disposition to each candidate.
    fn matching<T>(
        self,
        reads: Vec<T>,
        span: impl Fn(&T) -> Range,
        mut include: impl FnMut(T, Refreshed) -> Option<Refreshed>,
    ) -> Vec<Refreshed> {
        let refresh = |src, end| (u64::MAX, (0, 0), src, end);
        match self {
            Self::PerCopy(by) => reads.into_iter().filter_map(|read| {
                let (src, len) = span(&read);
                if len > 0 && !hazard::under_ranges(&by, u64::MAX, src, src + len).is_empty() {
                    include(read, refresh(src, src + len))
                } else {
                    None
                }
            }).collect(),
            Self::Flat(mut ranges) => {
                if reads.is_empty() {
                    return Vec::new();
                }
                ranges.sort_unstable();
                // At index i, the end is now the greatest end among all
                // intervals 0..=i. This handles overlapping writers and
                // lets us ask for any hit without constructing intersections.
                for i in 1..ranges.len() {
                    ranges[i].1 = ranges[i].1.max(ranges[i - 1].1);
                }
                reads
                    .into_iter()
                    .filter_map(|read| {
                        let (src, len) = span(&read);
                        if len == 0 {
                            return None;
                        }
                        let end = src + len;
                        let at = ranges.partition_point(|r| r.0 < end);
                        if src < end && at > 0 && ranges[at - 1].1 > src {
                            include(read, refresh(src, end))
                        } else {
                            None
                        }
                    })
                    .collect()
            }
        }
    }
}

pub(super) fn collect_steps<'a>(
    steps: impl IntoIterator<Item = &'a Step>,
    taken: impl Fn(usize) -> bool,
    titles: impl Fn(usize, usize, usize) -> bool,
    reads: &mut Vec<Range>,
) {
    for (i, step) in steps.into_iter().enumerate() {
        match *step {
            Step::Copy(_, src, len) | Step::Fill(_, src, len, _) if !taken(i) => {
                if !(matches!(step, Step::Fill(..)) && titles(i, src, len)) {
                    reads.push((src, len));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
