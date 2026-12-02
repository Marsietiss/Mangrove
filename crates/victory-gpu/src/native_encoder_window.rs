//! Bounded frame ownership, independent of pending GPU resource retirement.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retains_previous_publisher_and_never_rewinds_with_late_workers() {
        let mut w = Window::default();
        assert!(w.enter(40));
        assert!(w.enter(43));
        assert!(w.enter(41));
        assert!(w.pair_ok(42));
        assert!(w.enter(44));
        assert!(!w.enter(40));
        assert!(!w.live(40));
        assert!(w.pair_ok(42));
        assert!(!w.pair_ok(41));
        assert!(w.pair_ok(44));
        assert!(!w.enter(0));
    }

    #[test]
    fn overflow_invalidates_both_uses_of_a_frame_and_expires() {
        let mut w = Window::default();
        assert!(w.enter(200));
        assert!(w.enter(203));
        w.poison(202);
        assert!(w.live(202)); // pruning must keep a poisoned event as negative evidence
        assert!(!w.pair_ok(202));
        assert!(!w.pair_ok(203));
        assert!(w.pair_ok(201));
        assert!(!w.enter(202));
        assert!(w.enter(206));
        assert!(!w.live(202));
        assert!(w.pair_ok(205));
        w.poison(202); // late completion cannot poison a new frame in the same slot
        assert!(w.pair_ok(206));
    }
}
#[derive(Default)]
pub(super) struct Window {
    high: u64,
    poisoned: [u64; 4],
}

impl Window {
    pub(super) fn enter(&mut self, frame: u64) -> bool {
        self.high = self.high.max(frame);
        self.live(frame) && !self.poisoned(frame)
    }

    pub(super) fn live(&self, frame: u64) -> bool {
        frame != 0 && self.high.checked_sub(frame).is_some_and(|gap| gap < 4)
    }

    pub(super) fn poison(&mut self, frame: u64) {
        if self.live(frame) {
            self.poisoned[(frame % 4) as usize] = frame;
        }
    }

    fn poisoned(&self, frame: u64) -> bool {
        self.poisoned[(frame % 4) as usize] == frame
    }

    /// Both generations must be inside the same horizon. The window itself
    /// never supplies facts about whether either original issue occurred.
    pub(super) fn pair_ok(&self, reader: u64) -> bool {
        reader.checked_sub(1).is_some_and(|prev|
            [prev, reader].into_iter().all(|f| self.live(f) && !self.poisoned(f)))
    }
}
