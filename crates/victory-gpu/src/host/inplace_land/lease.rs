//! `inplace_land`, the store half's part S1 (ZEROCOPY-Z1-STORES 1c-1d, with
//! REFUTE 2's changes 10 and 12): the lease, the record of who owns each
//! 64 KiB block of title memory, the CPU or the card. A model only: no card,
//! no title memory, no lock and no clock in it; callers pass ids (a block's
//! section and offset, a copy and its piece) and the plan numbers it gives.
//! Nothing calls it yet (parts S5 and S6 do, behind `inplace_land=store`), so
//! with the switch at `0` or `count` the host does as before.
//!
//! Labels: KIT = what the console contract says (the GDK
//! documentation, page named, in our words); MEASURED = our code or run;
//! DESIGN = the proposal, tested here on the model only.
//!
//! What it holds (DESIGN, 1c):
//!
//! - Per block, `card_until`: the newest plan that stores the block in place,
//!   pulls title writes into it, or carries its hand-back copy; `cpu_until`:
//!   the newest plan that lands it on the CPU.
//! - One `consumed` for all: every plan up to it is closed, done (its results
//!   read, its notes flushed) or dropped. It moves over the closed prefix
//!   only, so leases end in plan order whatever order plans finish in.
//! - A block is the card's from the take that flips it until a hand-back of
//!   it has run and that plan is consumed. While it is, no CPU path compares,
//!   fetches, lands or writes the CPU side of it ([`Lease::is_card`]).
//!
//! The rules (DESIGN, 1d):
//!
//! - CPU to card, at a take, only if `cpu_until <= consumed`: no CPU landing
//!   of the block is still to come. Else it lands on the CPU in this plan too.
//! - Card to CPU only through a hand-back, and a hand-back only once
//!   `card_until <= consumed`: no pass, pull or hand-back of it is still to
//!   come. A plan that would land a card block on the CPU gets
//!   [`Decision::Wait`]: nothing is recorded; the caller waits, hands the
//!   block back with a settle ([`Lease::settle`]) and takes it again.
//! - A natural hand-back is queued when a lease ends, rides in the prelude of
//!   a later plan ([`Lease::hand_backs`]) and ends when that plan is
//!   consumed. A take that wants the block on the card before then cancels
//!   it (REFUTE 2 O3, the cancel rule). If that plan is dropped, the block is
//!   queued again: its CPU side was never refilled.
//!
//! Keyed by the physical page, not by the title's address (REFUTE 2 O11,
//! change 10):
//!
//! - KIT: physical pages come in 64 KiB units, and the same physical pages
//!   may be mapped at more than one address, all mappings with the same
//!   caching (the kit's XMemAllocatePhysicalPages page, its page count and
//!   Remarks; XMemMapPhysicalPages, Remarks).
//! - MEASURED (code): the host keeps, per (section, offset of a 64 KiB
//!   page), every title address that shows it and counts the pages shown
//!   twice (`crate::inplace`, `Views::pages` and `pages_twice`); the count
//!   pass's plan resolves each candidate's page to that pair (`Cand::at`,
//!   from `crate::inplace::page_sections`).
//! - So a [`Block`] is (section, offset of its page): a page shown at two
//!   addresses has one lease, and a copy over the second address finds the
//!   ownership a copy over the first one took.
//!
//! Plan numbers of its own, without holes (REFUTE 2 O13, change 12):
//!
//! - MEASURED (code): the queue's number is taken in `Host::card_gather`
//!   ahead of the early returns of `card_gather`, `card_take` and
//!   `card_record`; those numbers never reach `card_done`.
//! - So the lease numbers its own plans ([`Lease::begin`]), and every number
//!   is closed, done or dropped ([`Lease::close`]). A [`Plan`] is a token
//!   only `close` takes; one dropped unclosed is a bug (a debug assertion
//!   says so), because `consumed` would stop at it for good.
//!
//! When the card's writes count for the CPU (KIT): only once the work has
//! run and the end-of-pipe release has written the GPU caches back, which
//! comes before the fence value is written (the kit's GPU synchronization
//! overview, the pipelining and cache coherency parts). So a lease ends at
//! [`Lease::close`], after the plan's fence and results, never at its take
//! or its record.
//!
//! Related prior art: upstream RFC #3703 (per-page ownership states, with a
//! shared state and read faults). This one has neither: ownership moves only
//! at takes, hand-backs and consumption.

use std::collections::{BTreeMap, BTreeSet};

/// A block's bytes: one physical page (KIT, above), and the piece the
/// compare cuts copies into (`PIECE` in the parent).
pub(crate) const BLOCK: u64 = 64 << 10;

/// A block of title memory, named by the physical page under it
/// (change 10): the section's handle and the byte offset of the 64 KiB page
/// in the section.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct Block {
    pub(crate) section: usize,
    pub(crate) offset: u64,
}

impl Block {
    /// The block of a resolved title page: `(section, offset)` as
    /// `crate::inplace::page_sections` gives it (the plan's `Cand::at`), the
    /// offset taken down to its page.
    pub(crate) fn of((section, offset): (usize, u64)) -> Block {
        Block { section, offset: offset - offset % BLOCK }
    }
}

/// A copy's piece that lands a block in place: the copy (the caller's id,
/// as the parent's `ptr(shadow)`) and the piece's number in it. The caller
/// keeps the per-copy mirror of 1c from these: set at [`Decision::Flip`] and
/// [`Decision::Card`], cleared when a block comes back to the CPU.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct Holder {
    pub(crate) copy: usize,
    pub(crate) piece: u32,
}

/// A plan number given by [`Lease::begin`]. Only [`Lease::close`] takes it:
/// a number never closed would stop `consumed` for good (change 12).
#[derive(Debug)]
#[must_use = "every plan number must be closed (Lease::close), or `consumed` stops at it"]
pub(crate) struct Plan {
    number: u64,
}

impl Plan {
    pub(crate) fn number(&self) -> u64 {
        self.number
    }
}

impl Drop for Plan {
    fn drop(&mut self) {
        // (`close` forgets the plans it closes; nothing else may let one go.)
        debug_assert!(
            std::thread::panicking(),
            "lease: plan {} dropped without Lease::close; `consumed` would stop at it",
            self.number
        );
    }
}

/// What a plan wants for a block, one of its copies' pieces at a time.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Want {
    /// Land it in place on the card, through this copy's piece.
    InPlace(Holder),
    /// Land it on the CPU: some piece of it is out of the card's scope in
    /// this plan (no twin, lazy, capture, no room; the parent's `why`).
    Cpu,
    /// This plan's prelude pulls title writes into it (1f).
    Pull,
}

/// What a take decided for a block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Decision {
    /// The CPU's until now, the card's from this plan on: its dirty runs go
    /// up in this plan's sends, its twin pieces are refilled after them, and
    /// its CPU side is frozen from now on (1d). `card_until` = this plan.
    Flip,
    /// The card's, and stays so: this plan stores or pulls it in place.
    /// `card_until` = this plan. A hand-back not consumed yet is cancelled
    /// (a riding one still runs; it refills a frozen CPU side, which is
    /// harmless).
    Card,
    /// Lands on the CPU in this plan, as today: `cpu_until` = this plan.
    /// Also what in-place wants get while a CPU landing of the block is
    /// still to come (the flip waits for it).
    Cpu,
    /// The card holds it and this plan would land it on the CPU, or a settle
    /// holds it: nothing is recorded. The caller waits, holding no lock (see
    /// [`Lease`]), until [`Lease::passed`]; then hands it back by a settle if
    /// it is still the card's, and takes it again in the same plan.
    Wait(Until),
    /// A pull of a block the CPU holds: nothing to pull; its pages go the
    /// CPU's way (refresh, `merge_under_writes`). Nothing is recorded.
    NotCard,
}

/// What a wait waits for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Until {
    /// `consumed` reaching this plan.
    Plan(u64),
    /// The settle that holds the block, or bars it, ending.
    Settle,
}

/// Where a block is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum State {
    /// The CPU's, as today.
    Cpu,
    /// The card's: a plan up to `card_until` stores or pulls it.
    Card,
    /// The card's, its lease ended: queued for a hand-back.
    Queued,
    /// The card's: its hand-back copy rides in this plan's prelude; the
    /// CPU's when that plan is consumed.
    Back(u64),
    /// The card's: a settle hands it back with a list of its own.
    Settling,
}

/// What [`Lease::settle`] says.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Settle {
    /// The CPU's already: nothing to do.
    Cpu,
    /// Settling now: copy each holder's twin piece into its CPU side, in a
    /// list of the caller's own, wait for that list's fence, then
    /// [`Lease::settled`].
    Go(Vec<Holder>),
    /// Not yet: wait (holding no lock) and ask again. The block is barred
    /// meanwhile: takes that want it on the card wait for this settle, so a
    /// block every plan declares still comes back.
    Wait(Until),
}

/// How a plan ends.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Closed {
    /// It ran, its results were read and its notes flushed (`card_done`).
    Done,
    /// Numbered and never sent, or given up: none of its work counts.
    Dropped,
}

/// What a [`Lease::close`] changed.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub(crate) struct Released {
    /// `consumed` now.
    pub(crate) consumed: u64,
    /// Blocks the CPU's from now on (a natural hand-back done), with their
    /// holders, whose mirror bits clear.
    pub(crate) to_cpu: Vec<(Block, Vec<Holder>)>,
    /// Blocks whose lease ended (or whose hand-back's plan was dropped):
    /// queued for a hand-back.
    pub(crate) queued: Vec<Block>,
    /// For a dropped plan: the blocks it took for the card (`true`: it
    /// flipped them). Their pass, pull and twin refill never ran; the host
    /// must make their twins whole again before they hand back (part S6a).
    pub(crate) dropped: Vec<(Block, bool)>,
}

/// Why a call was refused; nothing was changed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Refused {
    /// Takes and hand-backs are made for the newest plan only, so plans are
    /// numbered in take order (submission order).
    NotNewest { plan: u64, newest: u64 },
    /// The plan took this block already: one take per block per plan, all
    /// its wants at once (else a block could wait on its own plan).
    TakenTwice(Block),
    /// The plan drew its hand-backs already; its takes come first.
    AfterHandBacks,
    /// No settle holds this block.
    NotSettling(Block),
}

/// Counts since the lease was made (for the frame line, part S6b).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct Stats {
    pub(crate) plans: u64,
    pub(crate) dropped: u64,
    pub(crate) flips: u64,
    /// In-place wants landed on the CPU: a CPU landing was still to come.
    pub(crate) flips_refused: u64,
    pub(crate) waits: u64,
    /// Hand-backs (queued or riding) cancelled by a take.
    pub(crate) cancelled: u64,
    /// Natural hand-backs given to a plan's prelude.
    pub(crate) handed: u64,
    /// Natural hand-backs whose plan was dropped, queued again.
    pub(crate) requeued: u64,
    pub(crate) settled: u64,
}

#[derive(Clone, Debug)]
struct Entry {
    state: State,
    card_until: u64,
    cpu_until: u64,
    /// Sorted, each once.
    holders: Vec<Holder>,
    /// The last plan that recorded something for it.
    taken_in: u64,
    /// Its place in the queue while [`State::Queued`].
    queued_as: u64,
    /// A settle waits for it: takes for the card wait for the settle.
    barred: bool,
}

impl Entry {
    fn cpu() -> Entry {
        Entry { state: State::Cpu, card_until: 0, cpu_until: 0, holders: Vec::new(), taken_in: 0, queued_as: 0, barred: false }
    }
}

/// One plan's wants for one block, together. (A pull alone is a group with
/// neither: the card's work with no holder.)
#[derive(Default)]
struct Group {
    holders: Vec<Holder>,
    cpu: bool,
}

/// The lease table (DESIGN 1c): ownership of title blocks between the CPU
/// and the card, as plans are taken and consumed.
///
/// # Locks (DESIGN; REFUTE 2 O4)
///
/// The host keeps one `Lease` behind one mutex, the lease mutex. It is
/// taken after, and inside, any of the three locks it meets, never before:
///
/// - the runtime's mapping lock (`crate::watch::title_memory_remapping`).
///   MEASURED (code): victory-hle's xmem module holds it while the view
///   hooks run, and `crate::inplace::views_gone` takes the views lock (for
///   writing) under it: mapping, then views;
/// - a copy's `merging` lock (`Shadow::merging`). MEASURED (code):
///   `Shadow::land_card` holds it while `crate::land::piece` asks
///   `crate::inplace::beside`, which reads the views: `merging`, then views.
///   Under it the mapping lock is only tried (`reading_range_now`, which
///   never waits), so `merging` and the mapping lock have no waiting order;
/// - the views lock (`crate::inplace`'s `VIEWS`);
/// - then the lease mutex, innermost.
///
/// - The lease may be asked with any of those held: a flip is made under
///   the copy's `merging` write lock, a CPU path asks [`Lease::is_card`]
///   under its read lock (1c), an unmap hook may ask under the views lock.
/// - Under the lease mutex nothing else is taken: no method here takes a
///   lock, waits, sleeps, calls the card or calls back.
/// - No wait is ever made under any of them. [`Decision::Wait`],
///   [`Settle::Wait`], a settle's fence, the entry and exit settles (wait
///   for `consumed` to reach [`Lease::newest`]) and the unmap settle are
///   waited for holding none of: the lease mutex, any `merging`, the views
///   lock, the mapping lock, `QUEUE_ORDER` (which `Host::card_gather` holds
///   through a take with the relay). A wait under `merging` or the views
///   lock would stop the CPU landings that move `consumed`, and the wait
///   would never end (O4).
///
/// Two other copies over one block: only holders are under the flip's
/// `merging` lock. A copy that is not a holder (no twin, or another address
/// of the page) must ask [`Lease::is_card`] for the block, not its own
/// mirror (part S5).
#[derive(Default)]
pub(crate) struct Lease {
    /// The last number given; 0 before any.
    newest: u64,
    consumed: u64,
    /// Closed above `consumed`, and how.
    ahead: BTreeMap<u64, Closed>,
    /// The newest plan, once it drew its hand-backs.
    drew: u64,
    /// Blocks not the CPU's, and the CPU's with a landing still to come;
    /// others have no entry.
    blocks: BTreeMap<Block, Entry>,
    /// Blocks in [`State::Card`] and [`State::Back`] by `card_until`, all
    /// above `consumed`.
    card_ends: BTreeSet<(u64, Block)>,
    /// Blocks in [`State::Cpu`] with an entry, by `cpu_until`, all above
    /// `consumed`.
    cpu_ends: BTreeSet<(u64, Block)>,
    /// Natural hand-backs waiting for a prelude, first queued first.
    queue: BTreeSet<(u64, Block)>,
    queued_seq: u64,
    /// Per plan not closed, the blocks it took for the card (`true`:
    /// flipped).
    took: BTreeMap<u64, Vec<(Block, bool)>>,
    /// Blocks not the CPU's.
    cards: usize,
    stats: Stats,
}

impl Lease {
    pub(crate) fn new() -> Lease {
        Lease::default()
    }

    /// A new plan, numbered after every other. Take for it at once
    /// ([`Lease::take`], then [`Lease::hand_backs`]) and close it in the end,
    /// done or dropped, whatever happens to it in between.
    pub(crate) fn begin(&mut self) -> Plan {
        self.newest += 1;
        self.stats.plans += 1;
        Plan { number: self.newest }
    }

    /// The plan's take (on the prep thread, before its sends are taken out of
    /// the CPU sides' dirty runs): what each block it declares does in it.
    /// All the plan's wants for a block are given in one call; a plan may
    /// call again for other blocks, and for a block it was told to wait for.
    /// Decisions come in block order.
    pub(crate) fn take(&mut self, plan: &Plan, wants: &[(Block, Want)]) -> Result<Vec<(Block, Decision)>, Refused> {
        let m = plan.number;
        if m != self.newest {
            return Err(Refused::NotNewest { plan: m, newest: self.newest });
        }
        if self.drew == m {
            return Err(Refused::AfterHandBacks);
        }
        let mut groups: BTreeMap<Block, Group> = BTreeMap::new();
        for &(block, want) in wants {
            let group = groups.entry(block).or_default();
            match want {
                Want::InPlace(holder) => group.holders.push(holder),
                Want::Cpu => group.cpu = true,
                Want::Pull => {}
            }
        }
        if let Some(block) = groups.keys().find(|b| self.blocks.get(b).is_some_and(|e| e.taken_in == m)) {
            return Err(Refused::TakenTwice(*block));
        }
        let mut decided = Vec::with_capacity(groups.len());
        for (block, mut group) in groups {
            group.holders.sort_unstable();
            group.holders.dedup();
            decided.push((block, self.decide(m, block, group)));
        }
        Ok(decided)
    }

    fn decide(&mut self, m: u64, block: Block, group: Group) -> Decision {
        let e = self.blocks.get(&block).cloned().unwrap_or_else(Entry::cpu);
        let in_place = !group.holders.is_empty();
        match e.state {
            State::Settling => self.wait(Until::Settle),
            State::Card | State::Queued | State::Back(_) if e.barred => self.wait(Until::Settle),
            State::Card | State::Queued | State::Back(_) if group.cpu => {
                // (Takes are one per block per plan, and hand-backs come after
                // them: the plan it waits for is an earlier one.)
                debug_assert!(e.card_until < m, "lease: a plan would wait for itself");
                self.wait(Until::Plan(e.card_until))
            }
            State::Card | State::Queued | State::Back(_) => {
                match e.state {
                    State::Queued => {
                        self.queue.remove(&(e.queued_as, block));
                        self.stats.cancelled += 1;
                    }
                    State::Back(_) => {
                        self.card_ends.remove(&(e.card_until, block));
                        self.stats.cancelled += 1;
                    }
                    _ => {
                        self.card_ends.remove(&(e.card_until, block));
                    }
                }
                self.card_ends.insert((m, block));
                let entry = self.blocks.get_mut(&block).expect("lease: a card block has an entry");
                entry.state = State::Card;
                entry.card_until = m;
                entry.taken_in = m;
                join(&mut entry.holders, &group.holders);
                self.took.entry(m).or_default().push((block, false));
                Decision::Card
            }
            // (A pull alone.)
            State::Cpu if !group.cpu && !in_place => Decision::NotCard,
            State::Cpu if !group.cpu && e.cpu_until <= self.consumed => {
                self.cpu_ends.remove(&(e.cpu_until, block));
                self.card_ends.insert((m, block));
                self.blocks.insert(
                    block,
                    Entry { state: State::Card, card_until: m, cpu_until: e.cpu_until, holders: group.holders, taken_in: m, queued_as: 0, barred: false },
                );
                self.cards += 1;
                self.stats.flips += 1;
                self.took.entry(m).or_default().push((block, true));
                Decision::Flip
            }
            State::Cpu => {
                if !group.cpu {
                    self.stats.flips_refused += 1;
                }
                self.cpu_ends.remove(&(e.cpu_until, block));
                self.cpu_ends.insert((m, block));
                let entry = self.blocks.entry(block).or_insert_with(Entry::cpu);
                entry.cpu_until = m;
                entry.taken_in = m;
                Decision::Cpu
            }
        }
    }

    fn wait(&mut self, until: Until) -> Decision {
        self.stats.waits += 1;
        Decision::Wait(until)
    }

    /// Natural hand-backs for the plan's prelude, after its takes: up to
    /// `most` blocks whose lease ended, first queued first. Each now rides in
    /// this plan (`card_until` = it) and is the CPU's when it is consumed.
    /// The caller copies each holder's twin piece into its CPU side in the
    /// plan's prelude, behind the plan's sends and pulls.
    pub(crate) fn hand_backs(&mut self, plan: &Plan, most: usize) -> Result<Vec<(Block, Vec<Holder>)>, Refused> {
        let p = plan.number;
        if p != self.newest {
            return Err(Refused::NotNewest { plan: p, newest: self.newest });
        }
        self.drew = p;
        let mut out = Vec::new();
        while out.len() < most {
            let Some((_, block)) = self.queue.pop_first() else {
                break;
            };
            let entry = self.blocks.get_mut(&block).expect("lease: a queued block has an entry");
            debug_assert_eq!(entry.state, State::Queued);
            entry.state = State::Back(p);
            entry.card_until = p;
            self.card_ends.insert((p, block));
            out.push((block, entry.holders.clone()));
            self.stats.handed += 1;
        }
        Ok(out)
    }

    /// The plan is over (`card_done`, or an early return): `consumed` moves
    /// over the closed prefix, and the leases that ended there end. Any
    /// order of plans; each number once (the token is taken).
    pub(crate) fn close(&mut self, plan: Plan, how: Closed) -> Released {
        let n = plan.number;
        std::mem::forget(plan);
        debug_assert!(n > self.consumed && n <= self.newest && !self.ahead.contains_key(&n), "lease: plan {n} closed twice");
        let took = self.took.remove(&n).unwrap_or_default();
        let mut out = Released::default();
        if how == Closed::Dropped {
            self.stats.dropped += 1;
            out.dropped = took;
        }
        self.ahead.insert(n, how);
        let from = self.consumed;
        let mut dropped: BTreeSet<u64> = BTreeSet::new();
        while let Some(how) = self.ahead.remove(&(self.consumed + 1)) {
            self.consumed += 1;
            if how == Closed::Dropped {
                dropped.insert(self.consumed);
            }
        }
        out.consumed = self.consumed;
        if self.consumed == from {
            return out;
        }
        while let Some(&(until, block)) = self.card_ends.first() {
            if until > self.consumed {
                break;
            }
            self.card_ends.pop_first();
            let entry = self.blocks.get_mut(&block).expect("lease: a card block has an entry");
            debug_assert!(matches!(entry.state, State::Card | State::Back(_)), "lease: {:?} block in the card ends", entry.state);
            match entry.state {
                State::Back(p) if !dropped.contains(&p) => {
                    let holders = std::mem::take(&mut entry.holders);
                    entry.state = State::Cpu;
                    entry.barred = false;
                    self.cards -= 1;
                    out.to_cpu.push((block, holders));
                    self.forget_if_idle(block);
                }
                State::Card | State::Back(_) => {
                    if entry.state != State::Card {
                        self.stats.requeued += 1;
                    }
                    entry.state = State::Queued;
                    self.queued_seq += 1;
                    entry.queued_as = self.queued_seq;
                    self.queue.insert((self.queued_seq, block));
                    out.queued.push(block);
                }
                _ => {}
            }
        }
        while let Some(&(until, block)) = self.cpu_ends.first() {
            if until > self.consumed {
                break;
            }
            self.cpu_ends.pop_first();
            self.forget_if_idle(block);
        }
        out
    }

    /// A settle (exit, unmap, hand-back wait) hands `block` back now, in a
    /// list of the caller's own. See [`Settle`].
    pub(crate) fn settle(&mut self, block: Block) -> Settle {
        let Some(entry) = self.blocks.get_mut(&block) else {
            return Settle::Cpu;
        };
        match entry.state {
            State::Cpu => Settle::Cpu,
            State::Settling => Settle::Wait(Until::Settle),
            State::Card | State::Back(_) => {
                entry.barred = true;
                Settle::Wait(Until::Plan(entry.card_until))
            }
            State::Queued => {
                entry.state = State::Settling;
                entry.barred = false;
                let (seq, holders) = (entry.queued_as, entry.holders.clone());
                self.queue.remove(&(seq, block));
                Settle::Go(holders)
            }
        }
    }

    /// The settle's list has run (its fence passed): the block is the CPU's.
    /// Its holders come back, whose mirror bits clear.
    pub(crate) fn settled(&mut self, block: Block) -> Result<Vec<Holder>, Refused> {
        match self.blocks.get_mut(&block) {
            Some(entry) if entry.state == State::Settling => {
                let holders = std::mem::take(&mut entry.holders);
                entry.state = State::Cpu;
                entry.barred = false;
                self.cards -= 1;
                self.stats.settled += 1;
                self.forget_if_idle(block);
                Ok(holders)
            }
            _ => Err(Refused::NotSettling(block)),
        }
    }

    /// A settle that waited gives up (the unmap's time bound): takes for
    /// the card stop waiting for it. Whether the block was barred.
    pub(crate) fn unbar(&mut self, block: Block) -> bool {
        self.blocks.get_mut(&block).is_some_and(|e| std::mem::replace(&mut e.barred, false))
    }

    /// Whether what a wait waits for has come.
    pub(crate) fn passed(&self, block: Block, until: Until) -> bool {
        match until {
            Until::Plan(n) => self.consumed >= n,
            Until::Settle => self.blocks.get(&block).is_none_or(|e| e.state != State::Settling && !e.barred),
        }
    }

    fn forget_if_idle(&mut self, block: Block) {
        if self.blocks.get(&block).is_some_and(|e| e.state == State::Cpu && e.cpu_until <= self.consumed && !e.barred) {
            self.blocks.remove(&block);
        }
    }

    /// Where the block is.
    pub(crate) fn state(&self, block: Block) -> State {
        self.blocks.get(&block).map_or(State::Cpu, |e| e.state)
    }

    /// Whether the card owns the block: no CPU path may compare, fetch, land
    /// or write its CPU side (1e).
    pub(crate) fn is_card(&self, block: Block) -> bool {
        self.state(block) != State::Cpu
    }

    /// The newest plan that stores, pulls or hands back the block (0: none
    /// pending, or it is the CPU's).
    pub(crate) fn card_until(&self, block: Block) -> u64 {
        self.blocks.get(&block).filter(|e| e.state != State::Cpu).map_or(0, |e| e.card_until)
    }

    /// The newest plan that lands the block on the CPU, while one is still
    /// to come (else 0).
    pub(crate) fn cpu_until(&self, block: Block) -> u64 {
        self.blocks.get(&block).map(|e| e.cpu_until).filter(|&until| until > self.consumed).unwrap_or(0)
    }

    /// The copies' pieces that land the block in place now.
    pub(crate) fn holders(&self, block: Block) -> &[Holder] {
        self.blocks.get(&block).map_or(&[], |e| &e.holders)
    }

    pub(crate) fn consumed(&self) -> u64 {
        self.consumed
    }

    /// The last plan number given: an entry or exit settle waits until
    /// `consumed` reaches it.
    pub(crate) fn newest(&self) -> u64 {
        self.newest
    }

    /// The plan `consumed` waits for, if any is open.
    pub(crate) fn oldest_open(&self) -> Option<u64> {
        (self.consumed < self.newest).then_some(self.consumed + 1)
    }

    /// Blocks the card owns now: while 0, every CPU path can skip asking.
    pub(crate) fn card_blocks(&self) -> usize {
        self.cards
    }

    /// Natural hand-backs waiting for a prelude.
    pub(crate) fn queued(&self) -> usize {
        self.queue.len()
    }

    /// The card's blocks of one section, for a settle when the runtime lets
    /// go of the section or unmaps it (part S6b).
    pub(crate) fn card_blocks_of(&self, section: usize) -> Vec<Block> {
        let from = Block { section, offset: 0 };
        self.blocks.range(from..).take_while(|(b, _)| b.section == section).filter(|(_, e)| e.state != State::Cpu).map(|(b, _)| *b).collect()
    }

    pub(crate) fn stats(&self) -> Stats {
        self.stats
    }

    /// Entries kept (tests: every idle block is forgotten).
    #[cfg(test)]
    fn entries(&self) -> usize {
        self.blocks.len()
    }
}

/// `add` into `holders`, kept sorted, each once.
fn join(holders: &mut Vec<Holder>, add: &[Holder]) {
    for &h in add {
        if let Err(at) = holders.binary_search(&h) {
            holders.insert(at, h);
        }
    }
}

#[cfg(test)]
mod tests;
