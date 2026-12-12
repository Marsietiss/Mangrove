//! What the micromap path counts, and the line it prints every few seconds while it is on.
//!
//! Every geometry a bottom level offers ends in exactly one place: refused for a named reason,
//! baked, or still in the queue / on the card ("in flight"); the line carries
//! `unaccounted = offered - refused - baked - queued - in flight`, which is 0 by construction
//! and is the check that no early return slipped past a count (a test fails when a refusal
//! reason has no counter). A count of zero says which zero it is: `events 0` means the path
//! was reached and found nothing, `observer none` means the thing that would count it is not
//! running (micromaps off at run time, or the card's counters not read yet).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Why a geometry gets no micromap (the order is the order of the line).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub(crate) enum Refusal {
    /// The title marked the geometry opaque: there is no alpha test to replace.
    OpaqueGeometry,
    /// The bottom level can be updated (`ALLOW_UPDATE`): its triangles move, the baked
    /// micromap is bound to a build.
    Dynamic,
    /// The geometry has no triangles the build reads (no vertices or indices).
    NoTriangles,
    /// The material record's flags say the candidate body does more than decide (it records
    /// the nearest hit, or never commits): the body must see every candidate.
    NotPlain,
    /// The instance contribution does not fit the record index the body reads (14 bits).
    ContributionTooLarge,
    /// The micromaps' memory budget (`LARP_RT_OMM_MB`) is used.
    Budget,
    /// The card's bake pass could not run where the structure was built (no descriptor heap
    /// set on the list, or no bake pass).
    NoBakeContext,
    /// The twin's build or the micromap array's could not be recorded (no memory, no list).
    BuildFailed,
    /// The structure ended (freed, or built again) before its bake finished.
    Gone,
}

impl Refusal {
    pub(crate) const ALL: [Refusal; 9] = [
        Refusal::OpaqueGeometry,
        Refusal::Dynamic,
        Refusal::NoTriangles,
        Refusal::NotPlain,
        Refusal::ContributionTooLarge,
        Refusal::Budget,
        Refusal::NoBakeContext,
        Refusal::BuildFailed,
        Refusal::Gone,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Refusal::OpaqueGeometry => "opaque geometry",
            Refusal::Dynamic => "updatable structure",
            Refusal::NoTriangles => "no triangles",
            Refusal::NotPlain => "record not plain",
            Refusal::ContributionTooLarge => "contribution too large",
            Refusal::Budget => "memory budget",
            Refusal::NoBakeContext => "no bake context",
            Refusal::BuildFailed => "build failed",
            Refusal::Gone => "structure gone",
        }
    }
}

/// Why an instance of a structure with micromaps has them disabled for it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub(crate) enum Disabled {
    /// The instance's contribution is not the one the micromap was baked for (another record).
    OtherContribution,
    /// The instance's InstanceID has bit 23 clear: the title's body commits every candidate of
    /// such an instance without an alpha test at sites 1, 2 and 5 (note section B), so a
    /// micromap that skips a transparent micro-triangle would change its hits.
    NoAlphaTestFlag,
}

impl Disabled {
    pub(crate) const ALL: [Disabled; 2] = [Disabled::OtherContribution, Disabled::NoAlphaTestFlag];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Disabled::OtherContribution => "other contribution",
            Disabled::NoAlphaTestFlag => "instance id bit 23 clear",
        }
    }
}

/// Why micromaps were turned off for the run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum OffReason {
    Tier,
    NoPass,
    DeviceError,
    NotVettedConsumer,
    /// The replacement folder in use is not the one with the micromap bake.
    NoBakeShader,
}

/// Every place a queued geometry can wait or be turned away between "wanted" and "baked", each a
/// counter of events at that place (the admission breakdown, user rule 12-06). A zero is read
/// with [`Snapshot::admission_observer`]: the baking program's dispatches are the observer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub(crate) enum Admit {
    /// A top level was built while bottom levels waited for an instance to name a contribution.
    TopSeen,
    /// The instance descriptions of such a top could not be read (the title's memory).
    TopReadFailed,
    /// Instance descriptions read of such tops (from title memory: not in a buffer the GPU owns).
    InstanceRead,
    /// Such a top's instance array lies in memory the GPU owns (the title's bytes there are not
    /// what the GPU holds): not read from title memory, read on the card instead.
    TopOnCard,
    /// Instance descriptions of those tops, as asked of the card.
    InstancesOnCard,
    /// Of those: descriptions the card's read returned (a frame or more late, from the card's own
    /// bytes at the point of the list where the top level's instance pass reads them).
    InstancesLanded,
    /// Instances of GPU-owned arrays that no correct source was available for: over the slot's
    /// capacity, no free slot (a read of an earlier top level still in flight), no buffer or pass,
    /// or the read never landed. Never read from stale title bytes.
    InstancesUnreadable,
    /// Card reads of instance arrays that never landed (the slot is kept out of use).
    CardReadLost,
    /// An offered bottom level was named by an instance: wanted from then on.
    EntryWanted,
    /// A dispatch of the program that holds the bake, by any path (the observer of the rest):
    /// the sum of the two paths below.
    BakeProgramDispatch,
    /// Of those: by `Dispatch` / `DispatchX` (`State::dispatch`).
    BakeDispatchDirect,
    /// Of those: by `ExecuteIndirect` with a dispatch argument (`State::execute_indirect`,
    /// kind DISPATCH, or the console's single-pass type 105).
    BakeDispatchIndirect,
    /// The program that holds the bake was bound for a dispatch of either path and the dispatch
    /// was not reached by the hook (skipped, amortized on purpose, or its pipeline could not be
    /// bound): no bake could be recorded in it.
    BakeDispatchNotRecorded,
    /// A dispatch of another program while geometries were queued (not the baking program).
    OtherProgramDispatch,
    /// The baking program was dispatched, geometries are queued, but every result slot holds a
    /// bake not yet read (a result never lost counts here until it is).
    PendingBusy,
    /// The baking program was dispatched, geometries are queued, none is wanted yet (no top
    /// level has named a contribution for them).
    NoneWantedYet,
    /// `service` was entered (something wanted, nothing in flight).
    ServiceCalled,
    /// `pick` found nothing to take.
    PickEmpty,
    /// A wanted entry with no geometry to bake (refused, never kept waiting).
    EntryWithoutItems,
    /// A batch was recorded.
    BatchRecorded,
    /// Items (geometries) in recorded batches.
    ItemsRecorded,
    /// An entry with more bake items than one batch takes was started (taken in parts).
    EntrySplit,
    /// A part of an entry was recorded that did not finish the entry (more parts follow).
    PartRecorded,
    /// A batch stopped because the per-dispatch item slots were full (entries left over).
    StoppedItemSlots,
    /// A batch stopped because the per-frame primitive cap (`LARP_RT_OMM_BAKE_PRIMS`) was reached.
    StoppedPrimsCap,
    /// No bake context: the passes, the pool or the counts buffer was not there.
    NoContextPasses,
    /// No bake context: the list is not a ray-tracing list or the device has no DXR interface.
    NoContextList,
    /// No bake context: the pool had no room for the batch.
    NoContextPool,
    /// The memory budget refused a batch.
    OverBudget,
    /// The input buffer, the upload memory, the array or its scratch could not be made, or the
    /// array's size was 0.
    BuildSetupFailed,
    /// The tracer's bake dispatch was not recorded (the pipeline could not be bound again).
    DispatchNotRecorded,
    /// The baking program was dispatched, geometries wait, but another thread was recording a
    /// batch (one recorder at a time).
    ServiceBusy,
    /// The baking program was dispatched, geometries wait, but this frame's batch was recorded
    /// already (the frame budget: one batch of `LARP_RT_OMM_BAKE_PRIMS` triangles a frame).
    FrameBudget,
    /// A top level was built with offers waiting and not asked: asked lately, or this frame's
    /// asks were used (the read-back's budget).
    TopPaced,
    /// Passes recorded to read a top level's instances back from the card (the read-back's own
    /// card time is a kind of `LARP_CARD_TIMES`).
    AsksRecorded,
    /// Instances of a top level larger than a slot that this ask did not read (a later ask's
    /// window does).
    InstancesOutsideWindow,
    /// Geometries wait, but every wanted entry waits for the lists of its earlier parts to be
    /// reset (the twin is built from every part's array, which must be built first).
    PartsPending,
    /// An entry was refused because a part of it finished unsound (a result of its list did not
    /// add up, or its list never ran).
    PartUnsound,
    /// A bottom level seen in a top level whose kit copy was not yet through its list (woken by a
    /// later sighting).
    KitNotReady,
}

impl Admit {
    pub(crate) const ALL: [Admit; 39] = [
        Admit::TopSeen,
        Admit::TopReadFailed,
        Admit::InstanceRead,
        Admit::TopOnCard,
        Admit::InstancesOnCard,
        Admit::InstancesLanded,
        Admit::InstancesUnreadable,
        Admit::CardReadLost,
        Admit::EntryWanted,
        Admit::BakeProgramDispatch,
        Admit::BakeDispatchDirect,
        Admit::BakeDispatchIndirect,
        Admit::BakeDispatchNotRecorded,
        Admit::OtherProgramDispatch,
        Admit::PendingBusy,
        Admit::NoneWantedYet,
        Admit::ServiceCalled,
        Admit::PickEmpty,
        Admit::EntryWithoutItems,
        Admit::BatchRecorded,
        Admit::ItemsRecorded,
        Admit::EntrySplit,
        Admit::PartRecorded,
        Admit::StoppedItemSlots,
        Admit::StoppedPrimsCap,
        Admit::NoContextPasses,
        Admit::NoContextList,
        Admit::NoContextPool,
        Admit::OverBudget,
        Admit::BuildSetupFailed,
        Admit::DispatchNotRecorded,
        Admit::ServiceBusy,
        Admit::FrameBudget,
        Admit::TopPaced,
        Admit::AsksRecorded,
        Admit::InstancesOutsideWindow,
        Admit::PartsPending,
        Admit::PartUnsound,
        Admit::KitNotReady,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Admit::TopSeen => "tops seen with offers waiting",
            Admit::TopReadFailed => "top instance read failed",
            Admit::InstanceRead => "instances read (title memory)",
            Admit::TopOnCard => "tops with GPU-owned instances (read on the card)",
            Admit::InstancesOnCard => "instances asked of the card",
            Admit::InstancesLanded => "instances read back from the card",
            Admit::InstancesUnreadable => "instances unreadable (no slot, buffer or pass)",
            Admit::CardReadLost => "card reads never landed",
            Admit::EntryWanted => "bottom levels wanted",
            Admit::BakeProgramDispatch => "bake program dispatches",
            Admit::BakeDispatchDirect => "  of them direct (Dispatch)",
            Admit::BakeDispatchIndirect => "  of them indirect (ExecuteIndirect)",
            Admit::BakeDispatchNotRecorded => "bake program dispatches the hook never reached",
            Admit::OtherProgramDispatch => "other program dispatches while queued",
            Admit::PendingBusy => "no free result slot (bakes in flight)",
            Admit::NoneWantedYet => "none wanted yet",
            Admit::ServiceCalled => "service called",
            Admit::PickEmpty => "pick empty",
            Admit::EntryWithoutItems => "entry without items",
            Admit::BatchRecorded => "batches recorded",
            Admit::ItemsRecorded => "items recorded",
            Admit::EntrySplit => "entries over the batch's items (taken in parts)",
            Admit::PartRecorded => "partial parts recorded",
            Admit::StoppedItemSlots => "batch stopped: item slots full",
            Admit::StoppedPrimsCap => "batch stopped: primitive cap",
            Admit::NoContextPasses => "no bake context: passes/pool/counters",
            Admit::NoContextList => "no bake context: list/device",
            Admit::NoContextPool => "no bake context: pool full",
            Admit::OverBudget => "over memory budget",
            Admit::BuildSetupFailed => "build setup failed",
            Admit::DispatchNotRecorded => "bake dispatch not recorded",
            Admit::ServiceBusy => "another thread was recording a batch",
            Admit::FrameBudget => "this frame's batch already recorded",
            Admit::TopPaced => "tops not asked (asked lately, or the frame's asks used)",
            Admit::AsksRecorded => "card read-back passes recorded",
            Admit::InstancesOutsideWindow => "instances outside the ask's window",
            Admit::PartsPending => "wanted entries waiting for their earlier parts' lists",
            Admit::PartUnsound => "entries refused: a part's result did not add up",
            Admit::KitNotReady => "sightings of a bottom level whose kit copy had not run",
        }
    }
}

static ADMIT: [AtomicU64; Admit::ALL.len()] = [const { AtomicU64::new(0) }; Admit::ALL.len()];

/// One event at an admission place.
pub(crate) fn admit(a: Admit) {
    ADMIT[a as usize].fetch_add(1, Ordering::Relaxed);
}

/// `n` events at an admission place.
pub(crate) fn admit_n(a: Admit, n: u64) {
    ADMIT[a as usize].fetch_add(n, Ordering::Relaxed);
}

/// Where the queued geometries are now, from the registry: `queued` of the line is the sum of
/// the three, each with its entries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct QueueSplit {
    /// Offered, no top level has named a contribution for the bottom level yet.
    pub kitted: [u64; 2],
    /// Wanted, nothing baked of the entry yet (geometries, entries).
    pub wanted: [u64; 2],
    /// Of `wanted`: entries with more bake items than one batch takes (geometries, entries).
    pub over_batch: [u64; 2],
    /// Wanted, some parts baked (geometries still to bake, entries).
    pub partial: [u64; 2],
    /// The most bake items one entry has.
    pub largest: u64,
}

impl QueueSplit {
    pub(crate) fn total(&self) -> u64 {
        self.kitted[0] + self.wanted[0] + self.partial[0]
    }
}

macro_rules! counters {
    ($($name:ident),* $(,)?) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        #[derive(Clone, Copy)]
        #[repr(usize)]
        enum N { $($name),*, COUNT }
    };
}

counters!(
    GEOMETRIES_OFFERED,
    GEOMETRIES_BAKED,
    PRIMITIVES_BAKED,
    MICRO_OPAQUE,
    MICRO_TRANSPARENT,
    MICRO_UNKNOWN,
    BAKES_SUBMITTED,
    BAKES_DONE,
    BAD_SLOTS,
    RESULTS_LOST,
    BAKE_NS,
    TWINS_BUILT,
    TWINS_READY,
    TWINS_WITHHELD,
    TWIN_BYTES,
    ARRAY_BYTES,
    INSTANCES_SEEN,
    INSTANCES_WITH,
    BINDS_OMM,
    BINDS_PLAIN,
    BINDS_REFUSED,
    PLAIN_TOPS_BUILT,
    PLAIN_TOP_BYTES,
);

/// The counters are the process's: the tests that move them take turns.
#[cfg(test)]
pub(crate) static TEST_TURN: Mutex<()> = Mutex::new(());

static C: [AtomicU64; N::COUNT as usize] = [const { AtomicU64::new(0) }; N::COUNT as usize];
static REFUSED: [AtomicU64; Refusal::ALL.len()] = [const { AtomicU64::new(0) }; Refusal::ALL.len()];
static DISABLED: [AtomicU64; Disabled::ALL.len()] = [const { AtomicU64::new(0) }; Disabled::ALL.len()];
/// Geometries in the queue and on the card, as gauges the line checks against.
static QUEUED: AtomicU64 = AtomicU64::new(0);
static IN_FLIGHT: AtomicU64 = AtomicU64::new(0);
static OFF_REASON: Mutex<Option<OffReason>> = Mutex::new(None);

fn add(n: N, by: u64) {
    C[n as usize].fetch_add(by, Ordering::Relaxed);
}

pub(crate) fn set_off_reason(why: OffReason) {
    *OFF_REASON.lock().unwrap_or_else(|e| e.into_inner()) = Some(why);
}

/// A geometry was offered to the baker (it is queued until it is refused or baked).
pub(crate) fn offered() {
    add(N::GEOMETRIES_OFFERED, 1);
    QUEUED.fetch_add(1, Ordering::Relaxed);
}

/// Geometries queued now (offered, not refused, not in a recorded batch).
pub(crate) fn queued() -> u64 {
    QUEUED.load(Ordering::Relaxed)
}

/// A queued geometry was refused.
pub(crate) fn refused(why: Refusal) {
    REFUSED[why as usize].fetch_add(1, Ordering::Relaxed);
    gauge_down(&QUEUED);
}

/// A queued geometry's bake was recorded on a list and runs on the card.
pub(crate) fn submitted(prims: u64) {
    add(N::BAKES_SUBMITTED, 1);
    let _ = prims;
    gauge_down(&QUEUED);
    IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
}

/// A geometry in flight ended in failure (the card's result was never read, or the structure
/// ended): counted as a refusal.
pub(crate) fn in_flight_refused(why: Refusal) {
    REFUSED[why as usize].fetch_add(1, Ordering::Relaxed);
    gauge_down(&IN_FLIGHT);
}

/// The card finished the bake of one geometry of `prims` primitives and wrote its counts of
/// micro-triangles; `opaque + transparent + unknown` must be `prims * micro` or the slot is
/// bad (counted, the totals take nothing from it).
pub(crate) fn baked(prims: u64, micro: u64, opaque: u64, transparent: u64, unknown: u64, ns: u64) {
    gauge_down(&IN_FLIGHT);
    if opaque + transparent + unknown != prims * micro {
        add(N::BAD_SLOTS, 1);
        REFUSED[Refusal::BuildFailed as usize].fetch_add(1, Ordering::Relaxed);
        return;
    }
    add(N::GEOMETRIES_BAKED, 1);
    add(N::BAKES_DONE, 1);
    add(N::PRIMITIVES_BAKED, prims);
    add(N::MICRO_OPAQUE, opaque);
    add(N::MICRO_TRANSPARENT, transparent);
    add(N::MICRO_UNKNOWN, unknown);
    add(N::BAKE_NS, ns);
}

/// The card's result of a geometry in flight is short once its list was reset (the batch's list
/// never ran, or ran in part): the geometry is no longer in flight, its twin was made (the results are
/// only counts), it is counted baked and lost, and nothing of its micro-triangles is in the
/// totals.
pub(crate) fn result_lost() {
    gauge_down(&IN_FLIGHT);
    add(N::GEOMETRIES_BAKED, 1);
    add(N::RESULTS_LOST, 1);
}

/// A twin's list was reset with every result of its bake adding up: top levels may name it.
pub(crate) fn twin_ready() {
    add(N::TWINS_READY, 1);
}

/// A twin's list was reset and a result of its bake did not add up (or never came): the twin is
/// never named by a top level.
pub(crate) fn twin_withheld() {
    add(N::TWINS_WITHHELD, 1);
}

pub(crate) fn twin_built(array_bytes: u64, twin_bytes: u64) {
    add(N::TWINS_BUILT, 1);
    add(N::ARRAY_BYTES, array_bytes);
    add(N::TWIN_BYTES, twin_bytes);
}

/// Instances the card's instance pass read of structures that have a twin, and how many kept
/// their micromaps and how many had them disabled, by reason (the pass's counters, in deltas).
pub(crate) fn instances(seen: u64, with: u64, disabled: [u64; Disabled::ALL.len()]) {
    add(N::INSTANCES_SEEN, seen);
    add(N::INSTANCES_WITH, with);
    for (i, d) in disabled.iter().enumerate() {
        DISABLED[i].fetch_add(*d, Ordering::Relaxed);
    }
}

/// A trace of a program was given the structure `route` names (every bind, [`super::vet`]).
pub(crate) fn bind(route: super::vet::Route) {
    add(
        match route {
            super::vet::Route::Micromap => N::BINDS_OMM,
            super::vet::Route::Plain => N::BINDS_PLAIN,
        },
        1,
    );
}

/// A trace that was to be given the plain top level had none (counted as refused): the dispatch is dropped (never
/// given the micromap one).
pub(crate) fn bind_without_plain() {
    add(N::BINDS_REFUSED, 1);
}

/// A plain top level was built beside a title top level (`bytes`: the size it holds).
pub(crate) fn plain_top_built(bytes: u64) {
    add(N::PLAIN_TOPS_BUILT, 1);
    let _ = bytes;
}

/// The plain top levels' memory now (a gauge: grows when one is made larger).
pub(crate) fn plain_top_bytes(delta: i64) {
    if delta >= 0 {
        add(N::PLAIN_TOP_BYTES, delta as u64);
    } else {
        let _ = C[N::PLAIN_TOP_BYTES as usize]
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| Some(v.saturating_sub(delta.unsigned_abs())));
    }
}

fn gauge_down(g: &AtomicU64) {
    let _ = g.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| Some(v.saturating_sub(1)));
}

/// The numbers of one line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub offered: u64,
    pub baked: u64,
    pub refused: [u64; Refusal::ALL.len()],
    pub queued: u64,
    pub in_flight: u64,
    pub primitives: u64,
    pub micro: [u64; 3],
    pub bakes_submitted: u64,
    pub bakes_done: u64,
    pub bad_slots: u64,
    pub results_lost: u64,
    pub bake_ns: u64,
    pub twins: u64,
    pub twins_ready: u64,
    pub twins_withheld: u64,
    pub twin_bytes: u64,
    pub array_bytes: u64,
    pub instances_seen: u64,
    pub instances_with: u64,
    pub disabled: [u64; Disabled::ALL.len()],
    /// Binds given the micromap top, the plain top, and refused (no plain top to give).
    pub binds: [u64; 3],
    pub plain_tops: u64,
    pub plain_top_bytes: u64,
    /// The admission breakdown (events per place, [`Admit`]).
    pub admission: [u64; Admit::ALL.len()],
    /// Where the queued geometries are (the registry's view, set by the caller of the line).
    pub queue: QueueSplit,
}

/// (written out: an array of more than 32 has no `Default`)
impl Default for Snapshot {
    fn default() -> Snapshot {
        Snapshot {
            offered: 0,
            baked: 0,
            refused: [0; Refusal::ALL.len()],
            queued: 0,
            in_flight: 0,
            primitives: 0,
            micro: [0; 3],
            bakes_submitted: 0,
            bakes_done: 0,
            bad_slots: 0,
            results_lost: 0,
            bake_ns: 0,
            twins: 0,
            twins_ready: 0,
            twins_withheld: 0,
            twin_bytes: 0,
            array_bytes: 0,
            instances_seen: 0,
            instances_with: 0,
            disabled: [0; Disabled::ALL.len()],
            binds: [0; 3],
            plain_tops: 0,
            plain_top_bytes: 0,
            admission: [0; Admit::ALL.len()],
            queue: QueueSplit::default(),
        }
    }
}

impl Snapshot {
    /// Whether the places of the admission breakdown are observed: the baking program was
    /// dispatched at least once (otherwise a zero at them says "no observer").
    pub(crate) fn admission_observer(&self) -> bool {
        self.admission[Admit::BakeProgramDispatch as usize] > 0
    }

    /// The places before "wanted" are observed once a top level was built with offers waiting.
    pub(crate) fn top_observer(&self) -> bool {
        self.admission[Admit::TopSeen as usize] > 0
    }

    pub(crate) fn refused_total(&self) -> u64 {
        self.refused.iter().sum()
    }

    /// Geometries offered and not in any of the places they end in.
    pub(crate) fn unaccounted(&self) -> i64 {
        self.offered as i64 - self.baked as i64 - self.refused_total() as i64 - self.queued as i64 - self.in_flight as i64
    }

    /// The micromaps' memory: arrays, twins and the plain top levels beside the title's.
    pub(crate) fn memory(&self) -> u64 {
        self.twin_bytes + self.array_bytes + self.plain_top_bytes
    }
}

pub(crate) fn snapshot() -> Snapshot {
    let g = |n: N| C[n as usize].load(Ordering::Relaxed);
    Snapshot {
        offered: g(N::GEOMETRIES_OFFERED),
        baked: g(N::GEOMETRIES_BAKED),
        refused: std::array::from_fn(|i| REFUSED[i].load(Ordering::Relaxed)),
        queued: QUEUED.load(Ordering::Relaxed),
        in_flight: IN_FLIGHT.load(Ordering::Relaxed),
        primitives: g(N::PRIMITIVES_BAKED),
        micro: [g(N::MICRO_OPAQUE), g(N::MICRO_TRANSPARENT), g(N::MICRO_UNKNOWN)],
        bakes_submitted: g(N::BAKES_SUBMITTED),
        bakes_done: g(N::BAKES_DONE),
        bad_slots: g(N::BAD_SLOTS),
        results_lost: g(N::RESULTS_LOST),
        bake_ns: g(N::BAKE_NS),
        twins: g(N::TWINS_BUILT),
        twins_ready: g(N::TWINS_READY),
        twins_withheld: g(N::TWINS_WITHHELD),
        twin_bytes: g(N::TWIN_BYTES),
        array_bytes: g(N::ARRAY_BYTES),
        instances_seen: g(N::INSTANCES_SEEN),
        instances_with: g(N::INSTANCES_WITH),
        disabled: std::array::from_fn(|i| DISABLED[i].load(Ordering::Relaxed)),
        binds: [g(N::BINDS_OMM), g(N::BINDS_PLAIN), g(N::BINDS_REFUSED)],
        plain_tops: g(N::PLAIN_TOPS_BUILT),
        plain_top_bytes: g(N::PLAIN_TOP_BYTES),
        admission: std::array::from_fn(|i| ADMIT[i].load(Ordering::Relaxed)),
        queue: QueueSplit::default(),
    }
}

/// The count line. `observer`: whether the card's counters are being read (the bake's slots
/// and the instance pass's counters); a count read as zero without one is printed as
/// `none (no observer)` rather than `0`.
pub(crate) fn line(s: &Snapshot, observer: bool) -> String {
    let zero = |n: u64, events: bool| -> String {
        if n > 0 {
            n.to_string()
        } else if observer && events {
            "0 (events 0)".to_owned()
        } else {
            "0 (no observer)".to_owned()
        }
    };
    let refused: Vec<String> = Refusal::ALL
        .iter()
        .zip(&s.refused)
        .filter(|(_, n)| **n > 0)
        .map(|(r, n)| format!("{} {n}", r.name()))
        .collect();
    let disabled: Vec<String> = Disabled::ALL
        .iter()
        .zip(&s.disabled)
        .map(|(d, n)| format!("{} {}", d.name(), zero(*n, s.instances_seen > 0)))
        .collect();
    let observed = s.admission_observer();
    let top_observed = s.top_observer();
    let admission: Vec<String> = Admit::ALL
        .iter()
        .zip(&s.admission)
        .map(|(a, n)| {
            let n = if *n > 0 {
                n.to_string()
            } else if *a == Admit::BakeProgramDispatch {
                // (the observer itself: a zero here means the program never ran, or was not recognised)
                "0 (the baking program was never dispatched or not recognised)".to_owned()
            } else if *a == Admit::TopSeen {
                "0 (no top level was built while offers waited, or no offer was made)".to_owned()
            } else if matches!(
                a,
                Admit::TopReadFailed
                    | Admit::InstanceRead
                    | Admit::EntryWanted
                    | Admit::TopOnCard
                    | Admit::InstancesOnCard
                    | Admit::InstancesLanded
                    | Admit::InstancesUnreadable
                    | Admit::CardReadLost
            ) {
                if top_observed { "0 (events 0)".to_owned() } else { "0 (no observer)".to_owned() }
            } else if observed {
                "0 (events 0)".to_owned()
            } else {
                "0 (no observer)".to_owned()
            };
            format!("{} {n}", a.name())
        })
        .collect();
    let q = &s.queue;
    let queue = format!(
        "queued {} = not yet seen in a top {} geometries / {} entries + wanted {} / {} entries (over one batch: {} / {} entries) \
         + part-baked, remaining {} / {} entries; unexplained {}; largest entry {} items",
        s.queued,
        q.kitted[0],
        q.kitted[1],
        q.wanted[0],
        q.wanted[1],
        q.over_batch[0],
        q.over_batch[1],
        q.partial[0],
        q.partial[1],
        s.queued as i64 - q.total() as i64,
        q.largest,
    );
    let micro_total: u64 = s.micro.iter().sum();
    let pct = |n: u64| if micro_total == 0 { 0.0 } else { 100.0 * n as f64 / micro_total as f64 };
    format!(
        "opacity micromaps: geometries offered {}, baked {}, refused {} ({}), queued {}, on the card {}, \
         unaccounted {}; micro-triangles opaque {} ({:.1}%), transparent {} ({:.1}%), unknown {} ({:.1}%) \
         of {} primitives; batches recorded in {:.2} ms of CPU time, {} bakes ({} unread results, {} lost, {} bad; the card's time is in LARP_CARD_TIMES kinds); twins built {} (published {}, withheld {}); \
         instances seen {}, with micromaps {}, disabled: {}; trace binds: micromap top {}, plain top {}, refused {} \
         (plain tops built {}); memory {:.1} MB ({:.1} micromaps + {:.1} twins + {:.1} plain tops); \
         admission: [{}] ({}); pairs: {}",
        zero(s.offered, observer),
        zero(s.baked, observer),
        s.refused_total(),
        if refused.is_empty() { "none".to_owned() } else { refused.join(", ") },
        s.queued,
        s.in_flight,
        s.unaccounted(),
        zero(s.micro[0], observer && s.bakes_done > 0),
        pct(s.micro[0]),
        zero(s.micro[1], observer && s.bakes_done > 0),
        pct(s.micro[1]),
        zero(s.micro[2], observer && s.bakes_done > 0),
        pct(s.micro[2]),
        s.primitives,
        s.bake_ns as f64 / 1e6,
        s.bakes_done,
        s.bakes_submitted.saturating_sub(s.bakes_done),
        s.results_lost,
        s.bad_slots,
        s.twins,
        s.twins_ready,
        s.twins_withheld,
        zero(s.instances_seen, observer),
        zero(s.instances_with, observer && s.instances_seen > 0),
        disabled.join(", "),
        s.binds[0],
        s.binds[1],
        s.binds[2],
        s.plain_tops,
        s.memory() as f64 / 1048576.0,
        s.array_bytes as f64 / 1048576.0,
        s.twin_bytes as f64 / 1048576.0,
        s.plain_top_bytes as f64 / 1048576.0,
        admission.join(", "),
        queue,
        super::vet::seen_pairs(),
    )
}

/// The line to print now, if micromaps are on (`None` when off: nothing is said).
pub(crate) fn report(observer: bool, queue: QueueSplit) -> Option<String> {
    super::on().then(|| {
        let mut s = snapshot();
        s.queue = queue;
        line(&s, observer)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The counters are the process's: the tests that move them take turns (those of `link` too).
    use super::TEST_TURN as TURN;

    #[test]
    fn every_refusal_reason_has_a_counter_and_a_name() {
        // A new reason must be added to ALL (the line, the counters and the arithmetic of
        // `unaccounted` all run over ALL): the discriminants are its positions.
        for (i, r) in Refusal::ALL.iter().enumerate() {
            assert_eq!(*r as usize, i, "{r:?} is not at its discriminant in ALL");
            assert!(!r.name().is_empty());
        }
        assert_eq!(Refusal::ALL.len(), REFUSED.len());
        for (i, d) in Disabled::ALL.iter().enumerate() {
            assert_eq!(*d as usize, i);
        }
    }

    #[test]
    fn a_geometry_ends_in_exactly_one_place_and_unaccounted_is_zero() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        // (this test owns the process-wide counters of the test binary: it takes a baseline)
        let before = snapshot();
        for _ in 0..7 {
            offered();
        }
        refused(Refusal::OpaqueGeometry);
        refused(Refusal::NotPlain);
        submitted(100);
        submitted(100);
        baked(100, 64, 6400 / 2, 6400 / 4, 6400 / 4, 1_000_000);
        // One geometry on the card, three queued.
        let s = snapshot();
        assert_eq!(s.offered - before.offered, 7);
        assert_eq!(s.queued, 3);
        assert_eq!(s.in_flight, 1);
        assert_eq!(s.unaccounted(), before.unaccounted(), "nothing slipped past a count");
        // The one on the card ends in a refusal (its structure ended), the rest are drained.
        in_flight_refused(Refusal::Gone);
        for _ in 0..3 {
            refused(Refusal::Budget);
        }
        assert_eq!(snapshot().unaccounted(), before.unaccounted());
    }

    #[test]
    fn a_result_whose_micro_triangles_do_not_add_up_is_a_bad_slot_and_adds_nothing() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let before = snapshot();
        offered();
        submitted(10);
        baked(10, 64, 1, 1, 1, 5);
        let s = snapshot();
        assert_eq!(s.bad_slots - before.bad_slots, 1);
        assert_eq!(s.micro, before.micro, "the bad result is not in the totals");
        assert_eq!(s.unaccounted(), before.unaccounted());
    }

    #[test]
    fn every_admission_place_has_a_counter_and_a_name() {
        for (i, a) in Admit::ALL.iter().enumerate() {
            assert_eq!(*a as usize, i, "{a:?} is not at its discriminant in ALL");
            assert!(!a.name().is_empty());
        }
        assert_eq!(Admit::ALL.len(), ADMIT.len());
        // The names are all in the line (a place added to ALL cannot be missing from it).
        let l = line(&Snapshot::default(), true);
        for a in Admit::ALL {
            assert!(l.contains(a.name()), "{} missing from {l}", a.name());
        }
    }

    #[test]
    fn an_admission_zero_says_events_or_no_observer() {
        // The positive control: the baking program was dispatched, the other places read
        // "events 0"; the must-fail control: nothing observed reads "no observer", not a bare 0.
        let mut s = Snapshot::default();
        let silent = line(&s, true);
        assert!(silent.contains("service called 0 (no observer)"), "{silent}");
        assert!(silent.contains("bake program dispatches 0 (the baking program was never dispatched"), "{silent}");
        s.admission[Admit::BakeProgramDispatch as usize] = 12;
        s.admission[Admit::ServiceCalled as usize] = 3;
        let seen = line(&s, true);
        assert!(seen.contains("bake program dispatches 12"), "{seen}");
        assert!(seen.contains("service called 3"), "{seen}");
        assert!(seen.contains("pick empty 0 (events 0)"), "{seen}");
        assert!(!seen.contains("pick empty 0 (no observer)"), "{seen}");
    }

    #[test]
    fn the_queue_split_explains_queued_and_says_when_it_does_not() {
        let mut s = Snapshot { offered: 698, queued: 698, ..Snapshot::default() };
        s.queue = QueueSplit { kitted: [10, 2], wanted: [680, 4], over_batch: [680, 4], partial: [8, 1], largest: 300 };
        let l = line(&s, true);
        assert!(l.contains("queued 698 = not yet seen in a top 10 geometries / 2 entries + wanted 680 / 4 entries (over one batch: 680 / 4 entries) + part-baked, remaining 8 / 1 entries; unexplained 0; largest entry 300 items"), "{l}");
        // The must-fail control: a registry that lost a geometry shows an unexplained count.
        s.queue.wanted[0] = 679;
        assert!(line(&s, true).contains("unexplained 1;"));
    }

    #[test]
    fn the_line_says_which_zero_it_is() {
        let s = Snapshot::default();
        let with = line(&s, true);
        assert!(with.contains("geometries offered 0 (events 0)"), "{with}");
        let without = line(&s, false);
        assert!(without.contains("geometries offered 0 (no observer)"), "{without}");
        assert!(without.contains("unaccounted 0"), "{without}");
    }

    #[test]
    fn the_line_carries_every_count_the_experiment_reads() {
        let mut s = Snapshot { offered: 10, baked: 6, queued: 1, in_flight: 1, ..Snapshot::default() };
        s.refused[Refusal::NotPlain as usize] = 2;
        s.micro = [300, 100, 200];
        s.primitives = 10;
        s.bakes_submitted = 7;
        s.bakes_done = 6;
        s.bake_ns = 2_500_000;
        s.twin_bytes = 4 << 20;
        s.array_bytes = 1 << 20;
        s.instances_seen = 50;
        s.instances_with = 48;
        s.disabled[0] = 2;
        let l = line(&s, true);
        for needle in [
            "geometries offered 10",
            "baked 6",
            "refused 2 (record not plain 2)",
            "queued 1",
            "on the card 1",
            "unaccounted 0",
            "opaque 300 (50.0%)",
            "transparent 100 (16.7%)",
            "unknown 200 (33.3%)",
            "batches recorded in 2.50 ms of CPU time, 6 bakes",
            "0 lost, 0 bad",
            "disabled: other contribution 2",
            "memory 5.0 MB",
            "trace binds: micromap top 0, plain top 0, refused 0",
        ] {
            assert!(l.contains(needle), "missing {needle:?} in {l}");
        }
    }
}
