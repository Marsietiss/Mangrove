//! Fill/copy reads of title memory under other in-flight writers.

use super::{CopyWrites, Refreshed, Step, fill_copy_reads};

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
        match self {
            Self::PerCopy(by) => fill_copy_reads(&by, reads),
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
                    .filter(|&(src, len)| {
                        if len == 0 {
                            return false;
                        }
                        let end = src + len;
                        let at = ranges.partition_point(|r| r.0 < end);
                        src < end && at > 0 && ranges[at - 1].1 > src
                    })
                    .map(|(src, len)| (u64::MAX, (0, 0), src, src + len))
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
