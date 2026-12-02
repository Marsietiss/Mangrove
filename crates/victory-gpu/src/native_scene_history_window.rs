#[cfg(test)]
mod tests {
    use super::*;
    fn a(f: u64) -> Point<u8> {
        if f % 2 == 1 {
            Point {
                frame: f,
                input: [1, 2],
                output: [3, 4],
            }
        } else {
            Point {
                frame: f,
                input: [3, 4],
                output: [1, 2],
            }
        }
    }
    fn start() -> Window<u8, u8> {
        let mut w = Window::default();
        w.submitted(&1, a(11));
        w
    }
    #[test]
    fn r14s3_steady_is_never_positive_continuity() {
        assert_eq!(start().check(&1, &a(12)), Finding::NoObservedMutation)
    }
    #[test]
    fn r14s3_each_role_distinguishes_clear_from_copy() {
        for (res, bits) in [(3, 1), (4, 2)] {
            let mut w = start();
            w.mutate(&1, &res, Op::Clear);
            assert_eq!(
                w.check(&1, &a(12)),
                Finding::Mutation {
                    cleared: bits,
                    replaced: 0,
                    uncertain: 0
                }
            );
            let mut w = start();
            w.mutate(&1, &res, Op::Copy);
            assert_eq!(
                w.check(&1, &a(12)),
                Finding::Mutation {
                    cleared: 0,
                    replaced: bits,
                    uncertain: 0
                }
            );
        }
    }
    #[test]
    fn r14s3_wrong_side_or_outside_window_not_counted() {
        let mut w = start();
        w.mutate(&1, &1, Op::Clear);
        assert_eq!(w.check(&1, &a(12)), Finding::NoObservedMutation);
        w.submitted(&1, a(12));
        w.mutate(&1, &4, Op::Clear);
        assert_eq!(w.check(&1, &a(13)), Finding::NoObservedMutation);
    }
    #[test]
    fn r14s3_ambiguous_queue_frame_alias_or_pair_declines() {
        let mut w = start();
        assert_eq!(w.check(&2, &a(12)), Finding::Unknown);
        assert_eq!(w.check(&1, &a(14)), Finding::Unknown);
        let mut x = a(12);
        x.output[0] = 3;
        assert_eq!(w.check(&1, &x), Finding::Unknown);
        let mut x = a(12);
        x.input = [3, 7];
        assert_eq!(w.check(&1, &x), Finding::Unknown);
        w.mutate(&2, &3, Op::Clear);
        assert_eq!(
            w.check(&1, &a(12)),
            Finding::Mutation {
                cleared: 0,
                replaced: 0,
                uncertain: 1
            }
        );
    }
    #[test]
    fn r14s3_same_frame_duplicate_cannot_seed_next() {
        let mut w = start();
        w.submitted(&1, a(11));
        assert_eq!(w.check(&1, &a(12)), Finding::Unknown);
    }
}
// A submitted temporal shader bind is not a write proof. Even a physically adjacent
// history pair without an intercepted operation is never a world or continuity permit.
#[derive(Clone)]
pub(super) struct Point<R> {
    pub frame: u64,
    pub input: [R; 2],
    pub output: [R; 2],
}
impl<R: Eq> Point<R> {
    pub(super) fn distinct(&self) -> bool {
        let all = [
            &self.input[0],
            &self.input[1],
            &self.output[0],
            &self.output[1],
        ];
        self.frame > 0 && (0..4).all(|i| all[..i].iter().all(|v| *v != all[i]))
    }
}
#[derive(Clone, Copy)]
pub(super) enum Op {
    Clear,
    Copy,
    Partial,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Finding {
    Unknown,
    NoObservedMutation,
    Mutation {
        cleared: u8,
        replaced: u8,
        uncertain: u8,
    },
}
#[derive(Clone)]
pub(super) struct Window<R, Q> {
    last: Option<(Q, Point<R>)>,
    seen: u64,
    dirty: [u8; 3],
}
impl<R, Q> Default for Window<R, Q> {
    fn default() -> Self {
        Self {
            last: None,
            seen: 0,
            dirty: [0; 3],
        }
    }
}
impl<R: Eq, Q: Eq + Clone> Window<R, Q> {
    pub(super) fn submitted(&mut self, q: &Q, p: Point<R>) {
        self.last = None;
        self.dirty = [0; 3];
        if !p.distinct() || p.frame <= self.seen {
            return;
        }
        self.seen = p.frame;
        self.last = Some((q.clone(), p))
    }
    pub(super) fn mutate(&mut self, q: &Q, r: &R, op: Op) {
        let Some((old, p)) = &self.last else { return };
        for (i, v) in p.output.iter().enumerate() {
            if v == r {
                let k = if old != q {
                    2
                } else {
                    match op {
                        Op::Clear => 0,
                        Op::Copy => 1,
                        Op::Partial => 2,
                    }
                };
                self.dirty[k] |= 1u8 << i;
            }
        }
    }
    pub(super) fn check(&self, q: &Q, p: &Point<R>) -> Finding {
        let Some((old, prev)) = &self.last else {
            return Finding::Unknown;
        };
        if !p.distinct()
            || old != q
            || prev.frame.checked_add(1) != Some(p.frame)
            || prev.output != p.input
        {
            return Finding::Unknown;
        }
        let [cleared, replaced, uncertain] = self.dirty;
        if self.dirty == [0; 3] {
            Finding::NoObservedMutation
        } else {
            Finding::Mutation {
                cleared,
                replaced,
                uncertain,
            }
        }
    }
}

/// The recording fence is a host-list generation, not a game timing or world epoch.
/// Keep the sent tombstone until a *real list reset*; silently replaying a consumed
/// operation against a later frame would manufacture a false history reset.
pub(super) struct Rec<L, E> {
    pub list: L,
    pub generation: u64,
    pub events: Vec<E>,
    pub sent: bool,
}
impl<L: Eq, E> Rec<L, E> {
    pub fn new(list: L, generation: u64) -> Self {
        Self {
            list,
            generation,
            events: vec![],
            sent: false,
        }
    }
    pub fn push(&mut self, list: &L, generation: u64, e: E, limit: usize) -> Result<(), ()> {
        if generation == 0
            || &self.list != list
            || self.generation != generation
            || self.sent
            || self.events.len() >= limit
        {
            return Err(());
        }
        self.events.push(e);
        Ok(())
    }
    pub fn consume(&mut self) -> Result<Vec<E>, ()> {
        if self.sent {
            return Err(());
        }
        self.sent = true;
        Ok(std::mem::take(&mut self.events))
    }
}
#[cfg(test)]
mod capture_tests {
    use super::*;
    #[test]
    fn r14s3_bounds_epoch_replay_and_reset() {
        let mut old = Rec::new(22, 31);
        assert!(old.push(&22, 31, 1, 2).is_ok());
        assert!(old.push(&23, 31, 2, 2).is_err());
        assert!(old.push(&22, 32, 2, 2).is_err());
        assert!(old.push(&22, 31, 3, 2).is_ok());
        assert!(old.push(&22, 31, 4, 2).is_err());
        assert_eq!(old.consume(), Ok(vec![1, 3]));
        assert!(old.consume().is_err());
        assert!(old.push(&22, 31, 5, 2).is_err());
        let mut after_reset = Rec::new(22, 32);
        assert!(after_reset.push(&22, 31, 1, 2).is_err());
        assert!(after_reset.consume().unwrap().is_empty());
    }
    #[test]
    fn r14s3_window_position_and_uncertain_region() {
        let p = Point {
            frame: 11,
            input: [1, 2],
            output: [3, 4],
        };
        let c = Point {
            frame: 12,
            input: [3, 4],
            output: [1, 2],
        };
        let mut w = Window::default();
        w.submitted(&7, p);
        let before = w.check(&7, &c);
        w.mutate(&7, &4, Op::Partial);
        assert_eq!(before, Finding::NoObservedMutation);
        assert_eq!(
            w.check(&7, &c),
            Finding::Mutation {
                cleared: 0,
                replaced: 0,
                uncertain: 2
            }
        );
    }
}
