//! Part S1's tests: the lease on its own, on the host (no card, no title
//! memory). ZEROCOPY-Z1-STORES 1c-1d and section 6 (S1), REFUTE 2 changes 10
//! and 12, and O3's cancel rule.

use std::collections::{BTreeMap, BTreeSet};

use super::*;

/// A section handle.
const S: usize = 0x40;

fn b(section: usize, page: u64) -> Block {
    Block::of((section, page * BLOCK))
}

fn h(copy: usize, piece: u32) -> Holder {
    Holder { copy, piece }
}

/// One want for one block, its one decision.
fn one(lease: &mut Lease, plan: &Plan, block: Block, want: Want) -> Decision {
    let decided = lease.take(plan, &[(block, want)]).unwrap();
    assert_eq!(decided.len(), 1);
    assert_eq!(decided[0].0, block);
    decided[0].1
}

/// Hands back whatever is queued in a plan of its own and consumes it, then
/// checks that nothing is left: every block the CPU's, every entry gone.
fn hand_all_back(lease: &mut Lease) {
    let plan = lease.begin();
    let backs = lease.hand_backs(&plan, usize::MAX).unwrap();
    let released = lease.close(plan, Closed::Done);
    assert_eq!(released.to_cpu.len(), backs.len());
    assert_eq!(lease.card_blocks(), 0);
    assert_eq!(lease.queued(), 0);
    assert_eq!(lease.oldest_open(), None);
    assert_eq!(lease.entries(), 0);
}

/// Ownership, card side (fault b's other order, 1i): while a CPU landing of a
/// block is still to come, an in-place want does not take it for the card;
/// it lands on the CPU in that plan too, and the flip comes only once every
/// CPU landing of it is consumed (plans finishing out of order included).
#[test]
fn exclusion_a_cpu_landing_to_come_keeps_the_block_off_the_card() {
    let mut lease = Lease::new();
    let block = b(S, 3);
    let p1 = lease.begin();
    assert_eq!(one(&mut lease, &p1, block, Want::Cpu), Decision::Cpu);
    let p2 = lease.begin();
    assert_eq!(one(&mut lease, &p2, block, Want::InPlace(h(1, 0))), Decision::Cpu);
    assert!(!lease.is_card(block));
    assert_eq!(lease.cpu_until(block), 2);
    // p2 is done first: p1's landing is still to come.
    assert_eq!(lease.close(p2, Closed::Done).consumed, 0);
    let p3 = lease.begin();
    assert_eq!(one(&mut lease, &p3, block, Want::InPlace(h(1, 0))), Decision::Cpu);
    assert_eq!(lease.close(p1, Closed::Done).consumed, 2);
    // p3 lands it on the CPU, still to come.
    let p4 = lease.begin();
    assert_eq!(one(&mut lease, &p4, block, Want::InPlace(h(1, 0))), Decision::Cpu);
    lease.close(p3, Closed::Done);
    lease.close(p4, Closed::Done);
    assert_eq!(lease.cpu_until(block), 0);
    assert_eq!(lease.entries(), 0);
    let p5 = lease.begin();
    assert_eq!(one(&mut lease, &p5, block, Want::InPlace(h(1, 0))), Decision::Flip);
    assert!(lease.is_card(block));
    assert_eq!(lease.card_until(block), 5);
    assert_eq!(lease.holders(block), &[h(1, 0)]);
    assert_eq!(lease.stats().flips_refused, 3);
    assert_eq!(lease.stats().flips, 1);
    assert_eq!(lease.close(p5, Closed::Done).queued, vec![block]);
    hand_all_back(&mut lease);
}

/// Ownership, CPU side (fault a, 1h; fault b, 1i): while a plan that stores a
/// block is not consumed, the block is the card's (a CPU compare of it is
/// refused: `is_card`), a later plan that would land it on the CPU waits,
/// and so does a settle. Once the passes are consumed the block hands back,
/// and the waiting plan takes it for the CPU; a flip then waits for that
/// landing.
#[test]
fn exclusion_a_pass_to_come_makes_a_cpu_landing_wait() {
    let mut lease = Lease::new();
    let block = b(S, 7);
    let n = lease.begin();
    assert_eq!(one(&mut lease, &n, block, Want::InPlace(h(1, 2))), Decision::Flip);
    let n1 = lease.begin();
    assert_eq!(one(&mut lease, &n1, block, Want::InPlace(h(1, 2))), Decision::Card);
    // Fault a: M is prepared while N and N+1 are in the air; its
    // `merge_under_writes` would compare the block: the lease says card.
    let m = lease.begin();
    assert!(lease.is_card(block));
    // Fault b: M cannot land it on the CPU (one copy out of scope) while a
    // pass of it is to come; nothing is recorded for M.
    let wants = [(block, Want::InPlace(h(2, 0))), (block, Want::Cpu)];
    assert_eq!(lease.take(&m, &wants).unwrap(), vec![(block, Decision::Wait(Until::Plan(2)))]);
    assert_eq!(lease.cpu_until(block), 0);
    assert_eq!(lease.settle(block), Settle::Wait(Until::Plan(2)));
    assert!(!lease.passed(block, Until::Plan(2)));
    // N+1 finishes first: the lease holds (plan order).
    assert_eq!(lease.close(n1, Closed::Done).consumed, 0);
    assert!(lease.is_card(block));
    assert_eq!(lease.settle(block), Settle::Wait(Until::Plan(2)));
    let released = lease.close(n, Closed::Done);
    assert_eq!(released.consumed, 2);
    assert_eq!(released.queued, vec![block]);
    assert!(lease.passed(block, Until::Plan(2)));
    // Queued is still the card's: the CPU side waits for its refill.
    assert!(lease.is_card(block));
    assert_eq!(lease.settle(block), Settle::Go(vec![h(1, 2)]));
    assert_eq!(lease.state(block), State::Settling);
    assert!(lease.is_card(block));
    assert_eq!(lease.settled(block), Ok(vec![h(1, 2)]));
    assert!(!lease.is_card(block));
    // M, again: now for the CPU.
    assert_eq!(lease.take(&m, &wants).unwrap(), vec![(block, Decision::Cpu)]);
    let q = lease.begin();
    assert_eq!(one(&mut lease, &q, block, Want::InPlace(h(1, 2))), Decision::Cpu);
    lease.close(m, Closed::Done);
    lease.close(q, Closed::Done);
    assert_eq!(lease.stats().waits, 1);
    assert_eq!(lease.stats().settled, 1);
    assert_eq!(lease.card_blocks(), 0);
    assert_eq!(lease.entries(), 0);
}

/// Leases end in plan order: plans that finish out of order release
/// nothing until every plan before them is closed; then all at once, queued
/// in the order their leases ended. Hand-backs ride in later plans, first
/// queued first, and are the CPU's when those are consumed.
#[test]
fn leases_end_in_plan_order_whatever_order_plans_finish_in() {
    let mut lease = Lease::new();
    let (x, y, z) = (b(S, 0), b(S, 1), b(S + 1, 0));
    let p1 = lease.begin();
    assert_eq!(one(&mut lease, &p1, x, Want::InPlace(h(1, 0))), Decision::Flip);
    let p2 = lease.begin();
    assert_eq!(one(&mut lease, &p2, y, Want::InPlace(h(1, 1))), Decision::Flip);
    let p3 = lease.begin();
    let decided = lease.take(&p3, &[(z, Want::InPlace(h(2, 0))), (x, Want::Pull)]).unwrap();
    assert_eq!(decided, vec![(x, Decision::Card), (z, Decision::Flip)]);
    assert_eq!(lease.close(p3, Closed::Done), Released::default());
    assert_eq!(lease.close(p2, Closed::Done), Released::default());
    assert!(lease.is_card(x) && lease.is_card(y) && lease.is_card(z));
    assert_eq!(lease.oldest_open(), Some(1));
    let released = lease.close(p1, Closed::Done);
    assert_eq!(released.consumed, 3);
    // y's lease ended at 2; x's and z's at 3 (x's pull), in block order.
    assert_eq!(released.queued, vec![y, x, z]);
    assert!(released.to_cpu.is_empty());
    assert_eq!(lease.queued(), 3);
    assert_eq!(lease.oldest_open(), None);
    let p4 = lease.begin();
    assert_eq!(lease.hand_backs(&p4, 2).unwrap(), vec![(y, vec![h(1, 1)]), (x, vec![h(1, 0)])]);
    assert_eq!(lease.state(y), State::Back(4));
    assert_eq!(lease.queued(), 1);
    let p5 = lease.begin();
    assert_eq!(lease.hand_backs(&p5, 9).unwrap(), vec![(z, vec![h(2, 0)])]);
    // p5 first: z waits for p4.
    assert_eq!(lease.close(p5, Closed::Done), Released { consumed: 3, ..Released::default() });
    assert_eq!(lease.state(z), State::Back(5));
    let released = lease.close(p4, Closed::Done);
    assert_eq!(released.consumed, 5);
    assert_eq!(released.to_cpu, vec![(x, vec![h(1, 0)]), (y, vec![h(1, 1)]), (z, vec![h(2, 0)])]);
    assert_eq!(lease.card_blocks(), 0);
    assert_eq!(lease.entries(), 0);
    assert_eq!(lease.stats().handed, 3);
}

/// Change 12 (O13): a plan that is numbered and then dropped closes its
/// number, so `consumed` moves on. A dropped plan that took blocks for the
/// card names them (their twins were never made whole by it).
#[test]
fn a_numbered_plan_that_is_dropped_closes_its_number() {
    let mut lease = Lease::new();
    let (block, other) = (b(S, 2), b(S, 5));
    // As `card_gather` with nothing declared: numbered, nothing taken.
    let p1 = lease.begin();
    let p2 = lease.begin();
    assert_eq!(one(&mut lease, &p2, block, Want::InPlace(h(1, 0))), Decision::Flip);
    assert_eq!(lease.close(p2, Closed::Done).consumed, 0);
    assert_eq!(lease.oldest_open(), Some(1));
    let released = lease.close(p1, Closed::Dropped);
    assert_eq!(released.consumed, 2);
    assert_eq!(released.queued, vec![block]);
    assert!(released.dropped.is_empty());
    // A plan that took for the card and is then dropped (as `card_record`
    // returning None).
    let p3 = lease.begin();
    let decided = lease.take(&p3, &[(other, Want::InPlace(h(1, 1))), (block, Want::InPlace(h(1, 0)))]).unwrap();
    assert_eq!(decided, vec![(block, Decision::Card), (other, Decision::Flip)]);
    let released = lease.close(p3, Closed::Dropped);
    assert_eq!(released.consumed, 3);
    assert_eq!(released.dropped, vec![(block, false), (other, true)]);
    assert_eq!(released.queued, vec![block, other]);
    assert_eq!(lease.stats().dropped, 2);
    assert_eq!(lease.stats().plans, 3);
    hand_all_back(&mut lease);
}

/// A hand-back whose plan is dropped never refilled the CPU side: the block
/// is queued again, not given to the CPU.
#[test]
fn a_hand_back_whose_plan_is_dropped_is_queued_again() {
    let mut lease = Lease::new();
    let block = b(S, 4);
    let p1 = lease.begin();
    assert_eq!(one(&mut lease, &p1, block, Want::InPlace(h(5, 3))), Decision::Flip);
    lease.close(p1, Closed::Done);
    let p2 = lease.begin();
    assert_eq!(lease.hand_backs(&p2, 1).unwrap(), vec![(block, vec![h(5, 3)])]);
    let released = lease.close(p2, Closed::Dropped);
    assert!(released.to_cpu.is_empty());
    assert_eq!(released.queued, vec![block]);
    assert_eq!(lease.state(block), State::Queued);
    assert_eq!(lease.stats().requeued, 1);
    hand_all_back(&mut lease);
}

/// A plan let go without `close` would stop `consumed` for good: caught.
#[test]
#[should_panic(expected = "without Lease::close")]
fn a_plan_let_go_without_close_is_caught() {
    let mut lease = Lease::new();
    drop(lease.begin());
}

/// Change 10 (O11): the same physical page shown at two title addresses is
/// one block. Two copies over the two addresses: what one takes for the
/// card the other finds, its CPU landing waits, and both hold one lease.
#[test]
fn two_addresses_of_one_section_page_share_one_lease() {
    // Two title views of section S from its offset 0x20000, as
    // `crate::inplace` records them: (address, bytes, section, offset).
    let views: [(usize, usize, usize, u64); 2] = [(0x1_0000_0000, 0x40000, S, 0x20000), (0x2_0004_0000, 0x40000, S, 0x20000)];
    // As `crate::inplace::page_sections` resolves a title page (`Cand::at`).
    let at = |page: usize| {
        let view = views.iter().find(|v| page >= v.0 && page < v.0 + v.1).unwrap();
        (view.2, view.3 + (page - view.0) as u64)
    };
    let first = Block::of(at(0x1_0000_0000 + 0x10000));
    let second = Block::of(at(0x2_0004_0000 + 0x10000));
    assert_eq!(first, second);
    assert_eq!(first, Block { section: S, offset: 0x30000 });
    // Any byte of the page names it; another page or section does not.
    assert_eq!(Block::of((S, 0x30000 + 0x1234)), first);
    assert_ne!(Block::of((S, 0x40000)), first);
    assert_ne!(Block::of((S + 1, 0x30000)), first);

    let mut lease = Lease::new();
    let p1 = lease.begin();
    assert_eq!(one(&mut lease, &p1, first, Want::InPlace(h(1, 1))), Decision::Flip);
    // The copy over the second address: the card's, so no compare of it and
    // its CPU landing waits.
    assert!(lease.is_card(second));
    let p2 = lease.begin();
    assert_eq!(one(&mut lease, &p2, second, Want::Cpu), Decision::Wait(Until::Plan(1)));
    // It lands in place instead: one lease, both holders.
    assert_eq!(one(&mut lease, &p2, second, Want::InPlace(h(2, 5))), Decision::Card);
    assert_eq!(lease.holders(first), &[h(1, 1), h(2, 5)]);
    assert_eq!(lease.card_until(first), 2);
    assert_eq!(lease.card_blocks(), 1);
    assert_eq!(lease.card_blocks_of(S), vec![first]);
    assert!(lease.card_blocks_of(S + 1).is_empty());
    lease.close(p1, Closed::Done);
    assert!(lease.is_card(second));
    assert_eq!(lease.close(p2, Closed::Done).queued, vec![first]);
    assert_eq!(lease.queued(), 1);
    let p3 = lease.begin();
    assert_eq!(lease.hand_backs(&p3, 4).unwrap(), vec![(first, vec![h(1, 1), h(2, 5)])]);
    assert_eq!(lease.close(p3, Closed::Done).to_cpu, vec![(second, vec![h(1, 1), h(2, 5)])]);
    assert_eq!(lease.entries(), 0);
}

/// O3's cancel rule: a queued hand-back is cancelled by a take that wants the
/// block on the card again, and so is one riding in a plan not yet consumed
/// (its copy still runs; the block stays the card's). The next one that is
/// not cancelled gives the block back.
#[test]
fn a_hand_back_queued_then_cancelled() {
    let mut lease = Lease::new();
    let block = b(S, 9);
    let p1 = lease.begin();
    assert_eq!(one(&mut lease, &p1, block, Want::InPlace(h(3, 0))), Decision::Flip);
    assert_eq!(lease.close(p1, Closed::Done).queued, vec![block]);
    assert_eq!(lease.state(block), State::Queued);
    assert_eq!(lease.queued(), 1);
    // Queued, then cancelled.
    let p2 = lease.begin();
    assert_eq!(one(&mut lease, &p2, block, Want::InPlace(h(3, 0))), Decision::Card);
    assert_eq!(lease.queued(), 0);
    assert_eq!(lease.state(block), State::Card);
    assert_eq!(lease.stats().cancelled, 1);
    // A plan with nothing queued draws none.
    let p3 = lease.begin();
    assert!(lease.hand_backs(&p3, 4).unwrap().is_empty());
    lease.close(p2, Closed::Done);
    lease.close(p3, Closed::Done);
    assert_eq!(lease.queued(), 1);
    // Riding, then cancelled by a pull.
    let p4 = lease.begin();
    assert_eq!(lease.hand_backs(&p4, 4).unwrap(), vec![(block, vec![h(3, 0)])]);
    assert_eq!(lease.state(block), State::Back(4));
    let p5 = lease.begin();
    assert_eq!(one(&mut lease, &p5, block, Want::Pull), Decision::Card);
    assert_eq!(lease.state(block), State::Card);
    assert_eq!(lease.card_until(block), 5);
    assert_eq!(lease.stats().cancelled, 2);
    let released = lease.close(p4, Closed::Done);
    assert_eq!(released.consumed, 4);
    assert!(released.to_cpu.is_empty() && released.queued.is_empty());
    assert!(lease.is_card(block));
    assert_eq!(lease.close(p5, Closed::Done).queued, vec![block]);
    // Not cancelled: back to the CPU.
    let p6 = lease.begin();
    assert_eq!(lease.hand_backs(&p6, 4).unwrap(), vec![(block, vec![h(3, 0)])]);
    assert_eq!(lease.take(&p6, &[(block, Want::InPlace(h(3, 0)))]), Err(Refused::AfterHandBacks));
    assert_eq!(lease.close(p6, Closed::Done).to_cpu, vec![(block, vec![h(3, 0)])]);
    assert!(!lease.is_card(block));
    // A pull of a block the CPU holds is nothing.
    let p7 = lease.begin();
    assert_eq!(one(&mut lease, &p7, block, Want::Pull), Decision::NotCard);
    lease.close(p7, Closed::Done);
    assert_eq!(lease.stats().handed, 2);
    assert_eq!(lease.entries(), 0);
}

/// Takes are for the newest plan, once per block, before its hand-backs;
/// a refused call changes nothing.
#[test]
fn takes_are_for_the_newest_plan_once_per_block_and_before_its_hand_backs() {
    let mut lease = Lease::new();
    let (x, y, z) = (b(S, 0), b(S, 1), b(S, 2));
    let p1 = lease.begin();
    let p2 = lease.begin();
    assert_eq!(lease.take(&p1, &[(x, Want::Cpu)]), Err(Refused::NotNewest { plan: 1, newest: 2 }));
    assert_eq!(lease.hand_backs(&p1, 1), Err(Refused::NotNewest { plan: 1, newest: 2 }));
    assert_eq!(one(&mut lease, &p2, x, Want::InPlace(h(1, 0))), Decision::Flip);
    assert_eq!(lease.take(&p2, &[(y, Want::Cpu), (x, Want::Pull)]), Err(Refused::TakenTwice(x)));
    assert_eq!(lease.cpu_until(y), 0);
    assert_eq!(one(&mut lease, &p2, y, Want::Cpu), Decision::Cpu);
    assert!(lease.take(&p2, &[]).unwrap().is_empty());
    assert!(lease.hand_backs(&p2, 0).unwrap().is_empty());
    assert_eq!(lease.take(&p2, &[(z, Want::Cpu)]), Err(Refused::AfterHandBacks));
    assert_eq!(lease.settled(z), Err(Refused::NotSettling(z)));
    assert_eq!(lease.settle(z), Settle::Cpu);
    assert!(!lease.unbar(z));
    lease.close(p1, Closed::Dropped);
    lease.close(p2, Closed::Done);
    hand_all_back(&mut lease);
}

/// An unmap or exit settle of a block every plan declares: the settle bars
/// new takes for the card, so the lease ends and the block comes back.
/// Giving up lifts the bar.
#[test]
fn a_settle_bars_card_takes_so_a_hot_block_comes_back() {
    let mut lease = Lease::new();
    let block = b(S, 6);
    let p1 = lease.begin();
    assert_eq!(one(&mut lease, &p1, block, Want::InPlace(h(4, 0))), Decision::Flip);
    assert_eq!(lease.settle(block), Settle::Wait(Until::Plan(1)));
    let p2 = lease.begin();
    assert_eq!(one(&mut lease, &p2, block, Want::InPlace(h(4, 0))), Decision::Wait(Until::Settle));
    assert!(!lease.passed(block, Until::Settle));
    // The settle gives up: the plan takes it after all.
    assert!(lease.unbar(block));
    assert!(lease.passed(block, Until::Settle));
    assert_eq!(one(&mut lease, &p2, block, Want::InPlace(h(4, 0))), Decision::Card);
    // A settle that holds on.
    assert_eq!(lease.settle(block), Settle::Wait(Until::Plan(2)));
    let p3 = lease.begin();
    assert_eq!(one(&mut lease, &p3, block, Want::InPlace(h(4, 0))), Decision::Wait(Until::Settle));
    lease.close(p1, Closed::Done);
    assert_eq!(lease.close(p2, Closed::Done).queued, vec![block]);
    assert_eq!(lease.settle(block), Settle::Go(vec![h(4, 0)]));
    assert_eq!(lease.settle(block), Settle::Wait(Until::Settle));
    assert_eq!(one(&mut lease, &p3, block, Want::Pull), Decision::Wait(Until::Settle));
    assert_eq!(lease.settled(block), Ok(vec![h(4, 0)]));
    assert!(lease.passed(block, Until::Settle));
    assert_eq!(one(&mut lease, &p3, block, Want::InPlace(h(4, 0))), Decision::Flip);
    lease.close(p3, Closed::Done);
    hand_all_back(&mut lease);
}

// ---- The randomised model test ----

/// A small generator: the same draws every run.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

#[derive(Clone)]
struct RefBlock {
    state: State,
    card_until: u64,
    cpu_until: u64,
    holders: Vec<Holder>,
    taken_in: u64,
    barred: bool,
}

impl Default for RefBlock {
    fn default() -> RefBlock {
        RefBlock { state: State::Cpu, card_until: 0, cpu_until: 0, holders: Vec::new(), taken_in: 0, barred: false }
    }
}

/// The reference: the same rules (ZEROCOPY-Z1-STORES 1c-1d, changes 10 and
/// 12, the cancel rule) the plainest way: no index, nothing forgotten,
/// `consumed` counted from the closed plans every time, the queue a list.
#[derive(Default)]
struct Model {
    newest: u64,
    closed: BTreeMap<u64, Closed>,
    drew: u64,
    blocks: BTreeMap<Block, RefBlock>,
    queue: Vec<Block>,
    took: BTreeMap<u64, Vec<(Block, bool)>>,
}

impl Model {
    fn consumed(&self) -> u64 {
        let mut n = 0;
        while self.closed.contains_key(&(n + 1)) {
            n += 1;
        }
        n
    }

    fn get(&self, block: Block) -> RefBlock {
        self.blocks.get(&block).cloned().unwrap_or_default()
    }

    fn begin(&mut self) -> u64 {
        self.newest += 1;
        self.newest
    }

    fn take(&mut self, m: u64, wants: &[(Block, Want)]) -> Result<Vec<(Block, Decision)>, Refused> {
        if m != self.newest {
            return Err(Refused::NotNewest { plan: m, newest: self.newest });
        }
        if self.drew == m {
            return Err(Refused::AfterHandBacks);
        }
        let mut named: Vec<Block> = wants.iter().map(|w| w.0).collect();
        named.sort_unstable();
        named.dedup();
        for &block in &named {
            if self.get(block).taken_in == m {
                return Err(Refused::TakenTwice(block));
            }
        }
        let consumed = self.consumed();
        let mut out = Vec::new();
        for block in named {
            let cpu = wants.iter().any(|w| w.0 == block && w.1 == Want::Cpu);
            let mut holders: Vec<Holder> = wants
                .iter()
                .filter(|w| w.0 == block)
                .filter_map(|w| match w.1 {
                    Want::InPlace(holder) => Some(holder),
                    _ => None,
                })
                .collect();
            holders.sort_unstable();
            holders.dedup();
            let mut e = self.get(block);
            let decision = match e.state {
                State::Settling => Decision::Wait(Until::Settle),
                State::Cpu if cpu => {
                    e.cpu_until = m;
                    e.taken_in = m;
                    Decision::Cpu
                }
                State::Cpu if holders.is_empty() => Decision::NotCard,
                State::Cpu if e.cpu_until <= consumed => {
                    e.state = State::Card;
                    e.card_until = m;
                    e.holders = holders;
                    e.taken_in = m;
                    self.took.entry(m).or_default().push((block, true));
                    Decision::Flip
                }
                State::Cpu => {
                    e.cpu_until = m;
                    e.taken_in = m;
                    Decision::Cpu
                }
                _ if e.barred => Decision::Wait(Until::Settle),
                _ if cpu => Decision::Wait(Until::Plan(e.card_until)),
                _ => {
                    self.queue.retain(|&q| q != block);
                    e.state = State::Card;
                    e.card_until = m;
                    e.taken_in = m;
                    e.holders.extend(holders);
                    e.holders.sort_unstable();
                    e.holders.dedup();
                    self.took.entry(m).or_default().push((block, false));
                    Decision::Card
                }
            };
            self.blocks.insert(block, e);
            out.push((block, decision));
        }
        Ok(out)
    }

    fn hand_backs(&mut self, p: u64, most: usize) -> Result<Vec<(Block, Vec<Holder>)>, Refused> {
        if p != self.newest {
            return Err(Refused::NotNewest { plan: p, newest: self.newest });
        }
        self.drew = p;
        let n = most.min(self.queue.len());
        let backs: Vec<Block> = self.queue.drain(..n).collect();
        Ok(backs
            .into_iter()
            .map(|block| {
                let e = self.blocks.get_mut(&block).unwrap();
                e.state = State::Back(p);
                e.card_until = p;
                (block, e.holders.clone())
            })
            .collect())
    }

    fn close(&mut self, n: u64, how: Closed) -> Released {
        let before = self.consumed();
        self.closed.insert(n, how);
        let after = self.consumed();
        let took = self.took.remove(&n).unwrap_or_default();
        let mut out = Released { consumed: after, dropped: if how == Closed::Dropped { took } else { Vec::new() }, ..Released::default() };
        let mut ended: Vec<(u64, Block)> = self
            .blocks
            .iter()
            .filter(|(_, e)| matches!(e.state, State::Card | State::Back(_)) && e.card_until > before && e.card_until <= after)
            .map(|(block, e)| (e.card_until, *block))
            .collect();
        ended.sort_unstable();
        for (_, block) in ended {
            let e = self.blocks.get_mut(&block).unwrap();
            match e.state {
                State::Back(p) if self.closed[&p] == Closed::Done => {
                    e.state = State::Cpu;
                    e.barred = false;
                    out.to_cpu.push((block, std::mem::take(&mut e.holders)));
                }
                _ => {
                    e.state = State::Queued;
                    self.queue.push(block);
                    out.queued.push(block);
                }
            }
        }
        out
    }

    fn settle(&mut self, block: Block) -> Settle {
        let Some(e) = self.blocks.get_mut(&block) else {
            return Settle::Cpu;
        };
        match e.state {
            State::Cpu => Settle::Cpu,
            State::Settling => Settle::Wait(Until::Settle),
            State::Card | State::Back(_) => {
                e.barred = true;
                Settle::Wait(Until::Plan(e.card_until))
            }
            State::Queued => {
                e.state = State::Settling;
                e.barred = false;
                self.queue.retain(|&q| q != block);
                Settle::Go(e.holders.clone())
            }
        }
    }

    fn settled(&mut self, block: Block) -> Result<Vec<Holder>, Refused> {
        match self.blocks.get_mut(&block) {
            Some(e) if e.state == State::Settling => {
                e.state = State::Cpu;
                e.barred = false;
                Ok(std::mem::take(&mut e.holders))
            }
            _ => Err(Refused::NotSettling(block)),
        }
    }

    fn unbar(&mut self, block: Block) -> bool {
        self.blocks.get_mut(&block).is_some_and(|e| std::mem::replace(&mut e.barred, false))
    }

    fn passed(&self, block: Block, until: Until) -> bool {
        match until {
            Until::Plan(n) => self.consumed() >= n,
            Until::Settle => {
                let e = self.get(block);
                e.state != State::Settling && !e.barred
            }
        }
    }
}

/// What happened to a block, from the calls alone (not from either model's
/// rules): what is still to come on the card and on the CPU, and whether its
/// CPU side is behind the twin (a pass or pull since its last refill).
#[derive(Default)]
struct History {
    /// Plans not closed with a pass, pull or hand-back of it.
    card: BTreeSet<u64>,
    /// Plans not closed that land it on the CPU.
    cpu: BTreeSet<u64>,
    /// Plans that carry its hand-back.
    backs: BTreeSet<u64>,
    last_card: u64,
    behind: bool,
    settling: bool,
}

fn record_take(history: &mut BTreeMap<Block, History>, m: u64, decided: &[(Block, Decision)]) {
    for &(block, decision) in decided {
        let h = history.get_mut(&block).unwrap();
        match decision {
            Decision::Flip | Decision::Card => {
                h.card.insert(m);
                h.last_card = m;
                h.behind = true;
            }
            Decision::Cpu => {
                assert!(!h.behind, "{block:?}: a CPU landing over a CPU side behind the twin");
                h.cpu.insert(m);
            }
            Decision::Wait(_) | Decision::NotCard => {}
        }
    }
}

fn record_close(history: &mut BTreeMap<Block, History>, n: u64, how: Closed) {
    for h in history.values_mut() {
        h.card.remove(&n);
        h.cpu.remove(&n);
        // A hand-back that ran (its plan done) behind every pass before it.
        if h.backs.remove(&n) && how == Closed::Done && h.last_card < n {
            h.behind = false;
        }
    }
}

/// The lease against the reference, and the invariants against the history.
fn check(lease: &Lease, model: &Model, history: &BTreeMap<Block, History>, at: &str) {
    let consumed = model.consumed();
    assert_eq!(lease.consumed(), consumed, "{at}");
    assert_eq!(lease.newest(), model.newest, "{at}");
    assert_eq!(lease.queued(), model.queue.len(), "{at}");
    let mut cards = 0;
    for (&block, h) in history {
        let e = model.get(block);
        assert_eq!(lease.state(block), e.state, "{at} {block:?}");
        let card = lease.is_card(block);
        if card {
            cards += 1;
            assert_eq!(lease.card_until(block), e.card_until, "{at} {block:?}");
            assert_eq!(lease.holders(block), &e.holders[..], "{at} {block:?}");
        } else {
            assert!(lease.holders(block).is_empty(), "{at} {block:?}");
        }
        assert_eq!(lease.cpu_until(block), if e.cpu_until > consumed { e.cpu_until } else { 0 }, "{at} {block:?}");
        assert_eq!(lease.passed(block, Until::Settle), model.passed(block, Until::Settle), "{at} {block:?}");
        // Never a pass (or pull, or hand-back) and a CPU landing of one block
        // to come at once.
        assert!(h.card.is_empty() || h.cpu.is_empty(), "{at} {block:?}: card {:?} and CPU {:?} to come", h.card, h.cpu);
        // While anything of the card's is to come, or a settle holds it, no
        // CPU path may compare it.
        if !h.card.is_empty() || h.settling {
            assert!(card, "{at} {block:?}: the CPU's with card work to come");
        }
        if !h.cpu.is_empty() {
            assert!(!card, "{at} {block:?}: the card's with a CPU landing to come");
        }
        // Back to the CPU only with its CPU side refilled after the last pass.
        if !card {
            assert!(!h.behind, "{at} {block:?}: the CPU's with its CPU side behind the twin");
        }
    }
    assert_eq!(lease.card_blocks(), cards, "{at}");
    let kept = model.blocks.values().filter(|e| e.state != State::Cpu || e.cpu_until > consumed).count();
    assert_eq!(lease.entries(), kept, "{at}: entries kept");
}

/// A close, on both, compared, and in the history.
fn close(lease: &mut Lease, model: &mut Model, history: &mut BTreeMap<Block, History>, plan: Plan, how: Closed, at: &str) {
    let n = plan.number();
    let got = lease.close(plan, how);
    assert_eq!(got, model.close(n, how), "{at}");
    record_close(history, n, how);
}

fn random_run(seed: u64, steps: usize, totals: &mut Stats) {
    let universe: Vec<Block> = (0..2).flat_map(|s| (0..4).map(move |p| b(S + s, p))).collect();
    let mut rng = Rng::new(seed);
    let mut lease = Lease::new();
    let mut model = Model::default();
    let mut open: Vec<Plan> = Vec::new();
    let mut history: BTreeMap<Block, History> = universe.iter().map(|&block| (block, History::default())).collect();
    for step in 0..steps {
        let at = format!("seed {seed:#x} step {step}");
        let newest = lease.newest();
        match rng.below(100) {
            0..15 => {
                if open.len() < 24 {
                    let plan = lease.begin();
                    assert_eq!(plan.number(), model.begin(), "{at}");
                    open.push(plan);
                }
            }
            15..45 => {
                if let Some(plan) = open.iter().find(|p| p.number() == newest) {
                    let k = 1 + rng.below(4);
                    let wants: Vec<(Block, Want)> = (0..k)
                        .map(|_| {
                            let block = universe[rng.below(universe.len())];
                            let want = match rng.below(20) {
                                0..11 => Want::InPlace(h(1 + rng.below(3), rng.below(4) as u32)),
                                11..17 => Want::Cpu,
                                _ => Want::Pull,
                            };
                            (block, want)
                        })
                        .collect();
                    let got = lease.take(plan, &wants);
                    assert_eq!(got, model.take(newest, &wants), "{at} take {wants:?}");
                    if let Ok(decided) = got {
                        record_take(&mut history, newest, &decided);
                    }
                }
            }
            45..53 => {
                if let Some(plan) = open.iter().find(|p| p.number() == newest) {
                    let most = rng.below(4);
                    let got = lease.hand_backs(plan, most);
                    assert_eq!(got, model.hand_backs(newest, most), "{at} hand_backs");
                    for (block, _) in got.unwrap() {
                        let h = history.get_mut(&block).unwrap();
                        h.card.insert(newest);
                        h.backs.insert(newest);
                    }
                }
            }
            53..80 => {
                if !open.is_empty() {
                    let plan = open.swap_remove(rng.below(open.len()));
                    let how = if rng.below(100) < 15 { Closed::Dropped } else { Closed::Done };
                    close(&mut lease, &mut model, &mut history, plan, how, &at);
                }
            }
            80..88 => {
                let block = universe[rng.below(universe.len())];
                let got = lease.settle(block);
                assert_eq!(got, model.settle(block), "{at} settle {block:?}");
                if let Settle::Go(_) = got {
                    let h = history.get_mut(&block).unwrap();
                    assert!(h.card.is_empty(), "{at} {block:?}: settled with card work to come");
                    h.settling = true;
                }
            }
            88..94 => {
                let settling: Vec<Block> = universe.iter().copied().filter(|&b| lease.state(b) == State::Settling).collect();
                let block = if !settling.is_empty() && rng.below(5) != 0 {
                    settling[rng.below(settling.len())]
                } else {
                    universe[rng.below(universe.len())]
                };
                let got = lease.settled(block);
                assert_eq!(got, model.settled(block), "{at} settled {block:?}");
                if got.is_ok() {
                    let h = history.get_mut(&block).unwrap();
                    h.settling = false;
                    h.behind = false;
                }
            }
            94..97 => {
                let block = universe[rng.below(universe.len())];
                assert_eq!(lease.unbar(block), model.unbar(block), "{at} unbar {block:?}");
            }
            _ => {
                let block = universe[rng.below(universe.len())];
                let until = Until::Plan(rng.below(newest as usize + 2) as u64);
                assert_eq!(lease.passed(block, until), model.passed(block, until), "{at} passed");
            }
        }
        check(&lease, &model, &history, &at);
    }
    // The end: every plan closed, every settle ended, one plan for the
    // hand-backs left: everything is the CPU's again, nothing kept (no
    // number left open stalls `consumed`).
    let at = format!("seed {seed:#x} end");
    while !open.is_empty() {
        let plan = open.swap_remove(rng.below(open.len()));
        close(&mut lease, &mut model, &mut history, plan, Closed::Done, &at);
        check(&lease, &model, &history, &at);
    }
    for &block in &universe {
        if lease.state(block) == State::Settling {
            assert_eq!(lease.settled(block), model.settled(block), "{at}");
            let h = history.get_mut(&block).unwrap();
            h.settling = false;
            h.behind = false;
        }
    }
    let plan = lease.begin();
    let p = model.begin();
    let backs = lease.hand_backs(&plan, usize::MAX);
    assert_eq!(backs, model.hand_backs(p, usize::MAX), "{at}");
    for (block, _) in backs.unwrap() {
        let h = history.get_mut(&block).unwrap();
        h.card.insert(p);
        h.backs.insert(p);
    }
    close(&mut lease, &mut model, &mut history, plan, Closed::Done, &at);
    check(&lease, &model, &history, &at);
    assert_eq!(lease.card_blocks(), 0, "{at}");
    assert_eq!(lease.queued(), 0, "{at}");
    assert_eq!(lease.oldest_open(), None, "{at}");
    assert_eq!(lease.consumed(), lease.newest(), "{at}");
    assert_eq!(lease.entries(), 0, "{at}");
    let s = lease.stats();
    eprintln!("lease model, {at}: {s:?}");
    totals.plans += s.plans;
    totals.dropped += s.dropped;
    totals.flips += s.flips;
    totals.flips_refused += s.flips_refused;
    totals.waits += s.waits;
    totals.cancelled += s.cancelled;
    totals.handed += s.handed;
    totals.requeued += s.requeued;
    totals.settled += s.settled;
}

/// Random interleavings of takes, hand-backs, closes in any order (done or
/// dropped), settles and bars, on 8 blocks in 2 sections, against the plain
/// reference, with the invariants checked from the calls after every step:
/// no pass and CPU landing of a block to come at once; the card's while any
/// card work of it is to come; the CPU's only with its CPU side refilled;
/// and at the end, with every plan closed, everything back on the CPU.
/// Fixed seeds: the same draws every run.
#[test]
fn random_interleavings_match_the_reference() {
    let mut totals = Stats::default();
    for seed in [1, 2, 3, 0x5EED, 0xC0FFEE, 20_261_130, 0xDEAD_BEEF, 77] {
        random_run(seed, 5000, &mut totals);
    }
    eprintln!("lease model, all seeds: {totals:?}");
    // Every path was taken, many times.
    for (name, n) in [
        ("flips", totals.flips),
        ("flips refused", totals.flips_refused),
        ("waits", totals.waits),
        ("cancelled", totals.cancelled),
        ("handed", totals.handed),
        ("requeued", totals.requeued),
        ("settled", totals.settled),
        ("dropped", totals.dropped),
    ] {
        assert!(n >= 20, "the random test took the path \"{name}\" only {n} times");
    }
}
