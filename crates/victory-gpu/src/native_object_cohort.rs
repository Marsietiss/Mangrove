//! Bounded selection for a single pair of recorded frames (indices 0 and 1, interleaved recording allowed).
//! Call `admit` for *every* candidate occurrence, even after the capture cap.
//! Consult `usable` only after both frames close. It describes admission, not
//! successful GPU work: the caller must also require both completed receipts.

use std::collections::{BTreeMap, BTreeSet};

pub(crate) type Id = [(usize, u64, u64); 3];
const DRAW_LIMIT: usize = 24;
const DISTINCT_LIMIT: usize = 512;

/// Each physical ID takes a single paired reservation. Both real draws must
/// be observed and admitted; "seen earlier" is never a synthetic capture.
#[derive(Default)]
pub(crate) struct Cohort {
    plan:Option<super::sampling::Plan>,
    reserved: BTreeMap<Id, [u8; 2]>,
    census: [BTreeSet<Id>; 2],
}
impl Cohort {
    pub(super) fn sampled(mask:u8)->Self{Self{plan:Some(super::sampling::Plan::new(mask)),..Self::default()}}
    pub(crate) fn admit(&mut self, frame_index: usize, id: Id) -> bool {
        if frame_index > 1 {
            return false;
        }
        if self.census[frame_index].len() < DISTINCT_LIMIT {
            self.census[frame_index].insert(id);
        }
        if let Some(p)=self.plan.as_mut(){return p.admit(frame_index,id)}
        // A full reservation set is never evicted. Consequently a newly
        // reserved ID cannot have appeared earlier without being recorded.
        if self.reserved.len() >= DRAW_LIMIT && !self.reserved.contains_key(&id) {
            return false;
        }
        let entry = self.reserved.entry(id).or_default();
        entry[frame_index] = entry[frame_index].saturating_add(1).min(2);
        entry[frame_index] == 1 && entry[1 - frame_index] <= 1
    }
    pub(crate) fn usable(&self, id: Id) -> bool {
        if let Some(p)=self.plan.as_ref(){return p.same_full(id)}
        self.reserved.get(&id) == Some(&[1, 1])
    }
    /// Distinct counts saturate at 512; overlap is a lower bound under
    /// saturation. The capture-pair count remains exact regardless of census saturation.
    pub(crate) fn metrics(&self) -> [usize; 4] {
        let [a, b] = &self.census;
        let overlap = a.intersection(b).count()
            + self
                .reserved
                .iter()
                .filter(|(id, n)| !n.contains(&0) && (!a.contains(*id) || !b.contains(*id)))
                .count();
        [
            a.len(),
            b.len(),
            overlap,
            self.plan.as_ref().map_or_else(||self.reserved.values().filter(|n| **n == [1, 1]).count(),|p|p.matched_full()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(i: usize) -> Id {
        [(i, 4, 8), (i, 32, 64), (i, 76, 80)]
    }

    #[test]
    fn r14r_object_cohort_prioritizes_overlap_after_new_only_flood() {
        let mut c = Cohort::default();
        for i in 0..64 {
            assert_eq!(c.admit(0, key(i)), i < 24);
        }
        for i in 1000..1064 {
            assert!(!c.admit(1, key(i)));
        }
        for i in (0..64).rev() {
            assert_eq!(c.admit(1, key(i)), i < 24);
        }
        for i in 0..64 {
            assert_eq!(c.usable(key(i)), i < 24);
        }
        assert_eq!(c.metrics(), [64, 128, 64, 24]);
    }

    #[test]
    fn r14r_object_cohort_duplicates_in_either_frame_permanently_revoke() {
        let mut c = Cohort::default();
        for i in 0..4 {
            assert!(c.admit(0, key(i)));
        }
        assert!(!c.admit(0, key(0)));
        assert!(!c.admit(1, key(0)));
        assert!(c.admit(1, key(1)));
        assert!(!c.admit(1, key(1)));
        assert!(!c.admit(1, key(1)));
        assert!(c.admit(1, key(2)));
        assert!(c.admit(1, key(3)));
        assert!(!c.admit(0, key(2)));
        assert_eq!(
            (0..4).map(|i| c.usable(key(i))).collect::<Vec<_>>(),
            vec![false, false, false, true]
        );
        assert_eq!(c.metrics(), [4, 4, 4, 1]);
    }

    #[test]
    fn r14r_object_cohort_exact_physical_tuple_and_two_frames_required() {
        let mut c = Cohort::default();
        let a = key(7);
        let mut b = a;
        b[2].2 += 1;
        assert!(c.admit(0, a));
        assert!(!c.usable(a));
        assert!(c.admit(1, b)); // reserved only, still not a pair
        assert!(!c.usable(b));
        assert!(c.admit(1, a));
        assert!(c.usable(a));
        assert!(!c.admit(2, a));
        assert_eq!(c.metrics(), [1, 2, 1, 1]);
    }

    #[test]
    fn r14s_late_first_frame_requires_actual_reserved_draws_and_rejects_replay() {
        let mut c = Cohort::default();
        assert!(c.admit(1, key(1)));
        assert!(!c.usable(key(1)));
        assert!(c.admit(0, key(1)));
        assert!(c.usable(key(1)));
        assert!(!c.admit(1, key(1)));
        assert!(!c.usable(key(1)));
    }

    #[test]
    fn r14r_object_cohort_bounded_tracking_preserves_late_admitted_keys() {
        let mut c = Cohort::default();
        for i in 0..8192 {
            assert_eq!(c.admit(0, key(i)), i < 24);
        }
        for i in 9000..18000 {
            assert!(!c.admit(1, key(i)));
        }
        assert!(c.admit(1, key(0)));
        assert!(c.usable(key(0)));
        let [old, new, overlap, usable] = c.metrics();
        assert!(old < 8192 && new < 8192);
        assert_eq!([overlap, usable], [1, 1]);
        assert!(!c.admit(1, key(0)));
        assert!(!c.usable(key(0)));
    }
}
#[cfg(test)]
mod interleaved {
    use super::*;
    fn key(n: usize) -> Id {
        [(n, 11, 16), (n, 17, 256), (n, 20, 32)]
    }
    #[test]
    fn r14s_actual_nonmonotonic_direction_reserves_both_captures() {
        let mut b = Cohort::default();
        // R received the N+1 occurrence while a worker was still recording N.
        assert!(b.admit(0, key(1)));
        assert!(b.admit(1, key(2)));
        for i in 3..113 {
            b.admit(1, key(i));
        }
        assert!(b.admit(0, key(2)));
        assert!(b.admit(1, key(1)));
        assert!(b.usable(key(1)) && b.usable(key(2)));
        assert!(!b.admit(1, key(2)));
        assert!(!b.usable(key(2)));
    }
    #[test]
    fn r14s_both_orders_and_forced_overflow_have_equal_cost() {
        for seed in 0..2 {
            let mut b = Cohort::default();
            let mut total = [0usize; 2];
            for i in 1..=40 {
                total[seed] += usize::from(b.admit(seed, key(i)));
            }
            for i in 1000..9200 {
                total[1 - seed] += usize::from(b.admit(1 - seed, key(i)));
            }
            for i in (1..=40).rev() {
                total[1 - seed] += usize::from(b.admit(1 - seed, key(i)));
            }
            assert_eq!(total, [24, 24]);
            assert_eq!((1..=40).filter(|i| b.usable(key(*i))).count(), 24);
            for i in 1..=24 {
                assert!(!b.admit(seed, key(i)));
                assert!(!b.usable(key(i)));
            }
        }
    }
}
