//! Loom: the Atlas package's barrier work on the title's own barriers
//! (GPL-3.0-or-later; ported from RicerBoy/DropItLikeItsHot c39a535492
//! `crates/larp-gpu/src/barriers/loom.rs`, GPL-3.0; CREDITS.md), each behind
//! its own switch with the same name as theirs. LOOM-PORT-1: every switch is
//! OFF by default here (theirs has `LARP_COMPUTE_CHAIN_TEX` and
//! `LARP_SYNC_AFTER_COMPUTE` on); off, nothing below runs and every title
//! barrier is recorded as before (byte-identical path: [`on`] is false, each
//! hook returns at its first line).
//!
//! - `LARP_COMPUTE_CHAIN=1` (their C27): a title barrier inside a **compute
//!   chain** waits for compute work only. A chain starts at a title call one
//!   of whose global entries orders all work (level 2) or all shading
//!   (level 1) before it for the same after it, and ends at anything but a
//!   compute dispatch: a draw, copy, clear, resolve, query, value write or
//!   wait, a wait of the layer's own, layer work in the list, the list's
//!   close ([`work`]). Inside it, work before the start is ordered for all
//!   that follows and since then only compute ran, so a later call's
//!   SyncBefore needs to name compute only ([`narrow_to_compute`]).
//! - `LARP_COMPUTE_CHAIN_TEX=1` (C32, C33): the chain's narrowing on texture
//!   entries too, when their layout before is one compute can use
//!   ([`narrow_textures_to_compute`]); such entries keep the chain going, and
//!   a call with a broad global entry starts one even beside texture entries.
//! - `LARP_BARRIER_COALESCE=1` (C34): back-to-back title barrier calls with
//!   nothing between them go to the host as one `Barrier` call (identical
//!   global entries once), split before a second entry on the same texture
//!   or buffer resource.
//! - `LARP_SYNC_AFTER_COMPUTE=1` (C41, C42): title barriers recorded right
//!   before a compute dispatch have a shading-only SyncAfter narrowed to
//!   compute shading ([`narrow_sync_after_for_dispatch`]); the graphics side's
//!   wait is recorded before the list's next work that is not a dispatch,
//!   never on a compute list.
//!
//! Where our rules are stricter than theirs (LOOM-PORT-1 note, "differences"):
//! 1. The chain also keeps the AccessBefore of the entries that started it:
//!    an entry is narrowed only when that access covers the entry's own
//!    AccessBefore ([`Chain::covers_access`]), so writes made before the
//!    chain started stay made visible by the start (theirs lets an entry
//!    with AccessBefore COMMON through on any chain).
//! 2. The owed graphics wait names the narrowed entries' own SyncBefore and
//!    AccessBefore together with compute ([`Owed`]), not `COMPUTE_SHADING`
//!    with `UNORDERED_ACCESS` alone: the graphics work after it then waits
//!    for what the title's barrier named, without relying on the dispatch
//!    between to carry the ordering (a strict reading of D3D12's scopes).
//! 3. Our title barrier calls carry `LARP_SCHED_NARROW`'s buffer barriers
//!    beside the global ones ([`super::Buffer`]); they are narrowed, buffered
//!    and split exactly as the global entries are (theirs has no such group).
//!
//! Buffered barriers (coalesce, sync-after) are recorded before any other
//! command of the list: every title call that records work goes through
//! [`work`] or [`dispatch`] first (`crate::list`), as do the layer's own
//! waits, the layer's work in the middle of a title list
//! (`crate::list::with_recording`, the upscalers' `with_state` work,
//! `copy_into_block`) and the list's close.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed};

use super::{
    ACCESS_COMMON, ACCESS_CONSTANT_BUFFER, ACCESS_SHADER_RESOURCE, ACCESS_UNORDERED_ACCESS, Buffer, Global,
    LAYOUT_COMMON, LAYOUT_DIRECT_GENERIC_READ, LAYOUT_GENERIC_READ, LAYOUT_SHADER_RESOURCE, LAYOUT_UNORDERED_ACCESS,
    SYNC_ALL, SYNC_ALL_SHADING, SYNC_COMPUTE_SHADING, SYNC_COPY, SYNC_NON_PIXEL_SHADING, Texture,
};
use crate::host::HostList;

/// The four switches, read once (launch-only: larp has no channel that
/// changes an environment switch in a running game, I_Lim).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Switches {
    /// `LARP_COMPUTE_CHAIN=1` (C27).
    pub(crate) chain: bool,
    /// `LARP_COMPUTE_CHAIN_TEX=1` (C32, C33; the chain itself comes with it).
    pub(crate) chain_tex: bool,
    /// `LARP_BARRIER_COALESCE=1` (C34).
    pub(crate) coalesce: bool,
    /// `LARP_SYNC_AFTER_COMPUTE=1` (C41, C42).
    pub(crate) sync_after: bool,
}

impl Switches {
    fn any(self) -> bool {
        self.chain || self.chain_tex || self.coalesce || self.sync_after
    }
    fn chains(self) -> bool {
        self.chain || self.chain_tex
    }
    fn buffers(self) -> bool {
        self.coalesce || self.sync_after
    }
}

fn switches() -> Switches {
    static CHAIN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static TEX: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static COALESCE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static AFTER: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    Switches {
        chain: super::port_switch("LARP_COMPUTE_CHAIN", &CHAIN),
        chain_tex: super::port_switch("LARP_COMPUTE_CHAIN_TEX", &TEX),
        coalesce: super::port_switch("LARP_BARRIER_COALESCE", &COALESCE),
        sync_after: super::port_switch("LARP_SYNC_AFTER_COMPUTE", &AFTER),
    }
}

/// Whether any of the four is on (read once; logged once).
pub(crate) fn on() -> bool {
    #[cfg(test)]
    {
        switches().any()
    }
    #[cfg(not(test))]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| {
            let s = switches();
            if s.any() {
                tracing::info!(
                    compute_chain = s.chain,
                    compute_chain_tex = s.chain_tex,
                    barrier_coalesce = s.coalesce,
                    sync_after_compute = s.sync_after,
                    "barriers: the Atlas package's Loom is on (LOOM-PORT-1, from DropItLikeItsHot; each switch off unless =1)"
                );
            }
            s.any()
        })
    }
}

/// Shading stages: vertex, pixel, compute, all shading, non-pixel.
const SYNC_SHADING: u32 = 0x8 | 0x10 | SYNC_COMPUTE_SHADING | SYNC_ALL_SHADING | SYNC_NON_PIXEL_SHADING;
/// What a SyncBefore names to wait for compute: all, compute, all shading, non-pixel.
const SYNC_HAS_COMPUTE: u32 = SYNC_ALL | SYNC_COMPUTE_SHADING | SYNC_ALL_SHADING | SYNC_NON_PIXEL_SHADING;
/// Accesses a compute stage can have: constant, unordered, shader read.
const ACCESS_COMPUTE: u32 = ACCESS_CONSTANT_BUFFER | ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE;
/// All work or all shading.
const BROAD: u32 = SYNC_ALL | SYNC_ALL_SHADING;

/// A recorder of one host `Barrier` call: the real list's
/// (`super::record`), or a test's.
pub(crate) type Rec<'a> = &'a mut dyn FnMut(&[Global], &[Buffer], &[Texture]);

/// A host list's Loom state.
#[derive(Default)]
pub(crate) struct ListState {
    /// The compute chain's level: 0 none, 1 since an all-shading barrier, 2 since an all-work one.
    chain: AtomicU8,
    /// The AccessBefore the chain's start made visible ([`Chain::covers_access`]):
    /// the bits, and whether one of them was COMMON (any access).
    chain_access: AtomicU32,
    chain_any: AtomicBool,
    pending: Mutex<Pending>,
    has_pending: AtomicBool,
    /// A graphics-side wait is owed before the next work that is not a dispatch.
    has_deferred_gfx: AtomicBool,
}

/// The chain as one value (for the pure helpers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Chain {
    pub(crate) level: u8,
    pub(crate) access: u32,
    pub(crate) any: bool,
}

impl Chain {
    /// Whether the chain's start made writes of access `a` before it visible:
    /// its own AccessBefore was COMMON (any), or `a` is not COMMON and its bits
    /// are among the start's.
    fn covers_access(self, a: u32) -> bool {
        self.any || (a != ACCESS_COMMON && a & !self.access == 0)
    }
}

/// The graphics-side wait owed for entries whose SyncAfter was narrowed:
/// their own SyncBefore and AccessBefore (joined with the dispatch's
/// compute writes) and AccessAfter; `any_*` when one of them named COMMON.
/// D3D12_BARRIER_ACCESS_NO_ACCESS.
const NO_ACCESS: u32 = 0x8000_0000;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Owed {
    before: u32,
    access_before: u32,
    access_after: u32,
    any_before: bool,
    any_after: bool,
}

impl Owed {
    fn add(&mut self, sync_before: u32, access: [u32; 2]) {
        self.before |= sync_before;
        if access[0] == ACCESS_COMMON {
            self.any_before = true;
        }
        // NO_ACCESS (nothing to make visible / no access after) adds no bits:
        // D3D12 takes it only alone, never joined with others (debug layer
        // id 1332; the list does not close: run play-one2dbg 12-12 04:42).
        if access[0] != NO_ACCESS {
            self.access_before |= access[0];
        }
        if access[1] == ACCESS_COMMON {
            self.any_after = true;
        }
        if access[1] != NO_ACCESS {
            self.access_after |= access[1];
        }
    }

    fn join(&mut self, o: Owed) {
        self.before |= o.before;
        self.access_before |= o.access_before;
        self.access_after |= o.access_after;
        self.any_before |= o.any_before;
        self.any_after |= o.any_after;
    }

    /// The wait as one global barrier: the narrowed entries' SyncBefore and
    /// compute, to all shading (their SyncAfter named shading stages only),
    /// with their accesses; any access on both sides where one named COMMON
    /// or D3D12 does not take the pair in a global barrier.
    fn global(self) -> Global {
        let sync = [self.before | SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING];
        let g = Global { sync, access: [self.access_before | ACCESS_UNORDERED_ACCESS, self.access_after] };
        if self.any_before || self.any_after || !g.global_takes() {
            Global { sync, access: [ACCESS_COMMON, ACCESS_COMMON] }
        } else {
            g
        }
    }
}

/// Title barrier entries buffered on a host list until its next command.
#[derive(Default)]
struct Pending {
    globals: Vec<Global>,
    buffers: Vec<Buffer>,
    textures: Vec<Texture>,
    calls: u32,
    owed: Option<Owed>,
}

// SAFETY: the textures named are held by the list until its reset
// (`HostList::stated`), the buffers' card resource by the fed heap for the
// run, and the buffer is emptied at the list's open.
unsafe impl Send for Pending {}

impl Pending {
    fn clear_pending(&mut self) {
        self.globals.clear();
        self.buffers.clear();
        self.textures.clear();
        self.calls = 0;
    }

    fn is_empty(&self) -> bool {
        self.globals.is_empty() && self.buffers.is_empty() && self.textures.is_empty()
    }

    /// Whether any of `textures` or `buffers` names a resource already buffered
    /// (two entries on one resource in one call are not ordered between them).
    fn conflicts(&self, buffers: &[Buffer], textures: &[Texture]) -> bool {
        (!self.textures.is_empty() && textures.iter().any(|t| self.textures.iter().any(|p| p.resource == t.resource)))
            || (!self.buffers.is_empty() && buffers.iter().any(|b| self.buffers.iter().any(|p| p.resource == b.resource)))
    }

    /// Appends `globals` (identical ones once), `buffers` and `textures`.
    fn push(&mut self, globals: &[Global], buffers: &[Buffer], textures: &[Texture]) {
        for &g in globals {
            if !self.globals.contains(&g) {
                self.globals.push(g);
            }
        }
        self.buffers.extend_from_slice(buffers);
        self.textures.extend_from_slice(textures);
        self.calls += 1;
    }

    /// Records what is buffered (counted).
    fn record(&mut self, rec: Rec<'_>) {
        if !self.is_empty() {
            rec(&self.globals, &self.buffers, &self.textures);
            if self.calls > 1 {
                count(C_COALESCED, u64::from(self.calls - 1));
            }
        }
        self.clear_pending();
    }
}

// Counters (per frame on the 30-s line). The title-call breakdown: every
// title call Loom sees is exactly one of TWINS, NO_CHAIN, CHAIN_ENDED,
// CHAIN_NOTHING, CHAIN_NARROWED (`unaccounted` = calls - their sum = 0).
const C_TITLE_CALLS: usize = 0;
const C_TWINS: usize = 1;
const C_NO_CHAIN: usize = 2;
const C_CHAIN_ENDED: usize = 3;
const C_CHAIN_NOTHING: usize = 4;
const C_CHAIN_NARROWED: usize = 5;
const C_CHAIN_ENTRIES: usize = 6;
const C_COALESCED: usize = 7;
const C_SYNC_AFTER: usize = 8;
const C_DEFERRED: usize = 9;
const C_DEFERRED_COVERED: usize = 10;
const C_BUFFERED: usize = 11;
const C_ENTRIES_SEEN: usize = 12;
const C_CHAINS_STARTED: usize = 13;
const N: usize = 14;
static C: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];

#[cfg(test)]
thread_local! {
    /// The same counts for the test's thread alone (tests run in parallel).
    static T: std::cell::RefCell<[u64; N]> = const { std::cell::RefCell::new([0; N]) };
}

/// Adds `n` to counter `i`.
fn count(i: usize, n: u64) {
    C[i].fetch_add(n, Relaxed);
    #[cfg(test)]
    T.with_borrow_mut(|t| t[i] += n);
}

impl ListState {
    /// The chain now.
    fn chain(&self) -> Chain {
        Chain { level: self.chain.load(Relaxed), access: self.chain_access.load(Relaxed), any: self.chain_any.load(Relaxed) }
    }

    fn end_chain(&self) {
        self.chain.store(0, Relaxed);
    }

    /// The list was opened: nothing chained, buffered or owed.
    pub(crate) fn opened(&self) {
        self.end_chain();
        self.has_pending.store(false, Relaxed);
        self.has_deferred_gfx.store(false, Relaxed);
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        p.clear_pending();
        p.owed = None;
    }

    /// Work that is not a compute dispatch is about to be recorded (or the
    /// list closes): the chain ends, buffered barriers and an owed
    /// graphics-side wait are recorded first.
    pub(crate) fn work(&self, rec: Rec<'_>) {
        self.end_chain();
        self.flush(rec);
    }

    /// Buffered barriers and an owed graphics-side wait are recorded now (the
    /// chain stays).
    pub(crate) fn flush(&self, rec: Rec<'_>) {
        if !self.has_pending.load(Relaxed) && !self.has_deferred_gfx.load(Relaxed) {
            return;
        }
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        self.has_pending.store(false, Relaxed);
        self.has_deferred_gfx.store(false, Relaxed);
        if let Some(owed) = p.owed.take() {
            let wait = owed.global();
            // (one buffered entry may stand for it already)
            if p.globals.iter().any(|e| e.subsumes(&wait)) {
                count(C_DEFERRED_COVERED, 1);
            } else {
                p.globals.push(wait);
                count(C_DEFERRED, 1);
            }
        }
        p.record(rec);
    }

    /// A compute dispatch is about to be recorded: buffered barriers are
    /// recorded, their shading-only SyncAfter narrowed to compute with
    /// `sync_after`. `compute_list`: the list has no graphics stages (no wait
    /// is owed there, nor may one be recorded).
    pub(crate) fn dispatch(&self, s: Switches, compute_list: bool, rec: Rec<'_>) {
        if !self.has_pending.load(Relaxed) {
            return;
        }
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        self.has_pending.store(false, Relaxed);
        if s.sync_after && !p.is_empty() {
            let pb = &mut *p;
            let (n, owed) = narrow_sync_after_for_dispatch(&mut pb.globals, &mut pb.buffers, &mut pb.textures);
            if n > 0 {
                count(C_SYNC_AFTER, u64::from(n));
                if !compute_list {
                    match &mut pb.owed {
                        Some(o) => o.join(owed),
                        none => *none = Some(owed),
                    }
                    self.has_deferred_gfx.store(true, Relaxed);
                }
            }
        }
        p.record(rec);
    }

    /// A title barrier call's entries `kept`, `buffers` and `textures` (read,
    /// widened, about to be recorded); `twins` whether depth twins are copied
    /// around it. Narrows them inside a compute chain and keeps the chain;
    /// with buffering on, buffers them and returns true (recorded later).
    /// False: the caller records them now (narrowed or not).
    pub(crate) fn title(
        &self,
        s: Switches,
        kept: &mut [Global],
        buffers: &mut [Buffer],
        textures: &mut [Texture],
        twins: bool,
        rec: Rec<'_>,
    ) -> bool {
        count(C_TITLE_CALLS, 1);
        count(C_ENTRIES_SEEN, (kept.len() + buffers.len() + textures.len()) as u64);
        if twins {
            // Copies are recorded around this call: ordered as they come.
            count(C_TWINS, 1);
            self.work(rec);
            return false;
        }
        if s.chains() {
            // (the call's own scopes, before any narrowing: whether it starts a chain, and
            // the accesses it makes visible)
            let start = kept.iter().map(|g| entry_level(g.sync)).max().unwrap_or(0);
            let all_compute_tex = textures.iter().all(|t| compute_layout(t.layout[0]));
            let chain = self.chain();
            let tex_ok = textures.is_empty() || (s.chain_tex && all_compute_tex);
            if chain.level > 0 && tex_ok {
                let mut n = narrow_to_compute(kept, chain);
                n += narrow_buffers_to_compute(buffers, chain);
                if s.chain_tex {
                    n += narrow_textures_to_compute(textures, chain);
                }
                let which = if n > 0 { C_CHAIN_NARROWED } else { C_CHAIN_NOTHING };
                count(which, 1);
                count(C_CHAIN_ENTRIES, u64::from(n));
            } else if chain.level > 0 {
                // A texture leaves a layout compute does not use (a target, depth).
                count(C_CHAIN_ENDED, 1);
            } else {
                count(C_NO_CHAIN, 1);
            }
            if !tex_ok {
                // The chain ends, unless a broad entry of the same call starts one (C33).
                self.end_chain();
            }
            // A chain starts at the call's broad entries that are still broad (a
            // narrowed one waits for compute only and orders nothing else).
            let start = kept.iter().map(|g| entry_level(g.sync)).max().unwrap_or(0).min(start);
            let can_start = if s.chain_tex { start > 0 } else { start > 0 && textures.is_empty() };
            if can_start {
                // The start's AccessBefore: of its broad entries (each orders all before it).
                let (mut access, mut any) = (0, false);
                for g in kept.iter().filter(|g| entry_level(g.sync) > 0) {
                    any |= g.access[0] == ACCESS_COMMON;
                    access |= g.access[0];
                }
                let old = self.chain();
                if old.level > 0 && old.level > start {
                    // A weaker start inside a stronger chain: the chain stays as it was
                    // (only compute ran since its start).
                } else {
                    if old.level == start {
                        // Same level: work before the old start was ordered by both starts,
                        // work since is compute (ordered by any narrowed entry itself).
                        access |= old.access;
                        any |= old.any;
                    }
                    self.chain_access.store(access, Relaxed);
                    self.chain_any.store(any, Relaxed);
                    self.chain.store(start, Relaxed);
                    count(C_CHAINS_STARTED, 1);
                }
            }
        } else {
            count(C_NO_CHAIN, 1);
        }
        if !s.buffers() {
            return false;
        }
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if p.conflicts(buffers, textures) {
            p.record(rec);
        }
        p.push(kept, buffers, textures);
        count(C_BUFFERED, 1);
        self.has_pending.store(true, Relaxed);
        true
    }
}

/// The real list's recorder.
fn recorder(list: &HostList) -> impl FnMut(&[Global], &[Buffer], &[Texture]) + '_ {
    move |g, b, t| super::record(&list.list7, g, b, t)
}

/// The list was opened: nothing chained, buffered or owed.
pub(crate) fn opened(list: &HostList) {
    if !on() {
        return;
    }
    list.loom.opened();
}

/// Work that is not a compute dispatch is about to be recorded into `list`
/// (or the list closes): the chain ends, buffered barriers and an owed
/// graphics-side wait are recorded first.
#[inline]
pub(crate) fn work(list: &HostList) {
    if !on() {
        return;
    }
    list.loom.work(&mut recorder(list));
}

/// Buffered barriers and an owed graphics-side wait are recorded now (the
/// chain stays): after a legacy title barrier call.
#[inline]
pub(crate) fn flush(list: &HostList) {
    if !on() {
        return;
    }
    list.loom.flush(&mut recorder(list));
}

/// A compute dispatch is about to be recorded into `list`.
#[inline]
pub(crate) fn dispatch(list: &HostList) {
    if !on() || !list.loom.has_pending.load(Relaxed) {
        return;
    }
    // SAFETY: an open list of ours.
    let compute_list = unsafe { list.list.GetType() }
        == windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_COMPUTE;
    list.loom.dispatch(switches(), compute_list, &mut recorder(list));
}

/// A title barrier call (`super::title_groups`): narrowed and kept, or
/// buffered (true: recorded later). False with Loom off.
pub(crate) fn title(
    list: &HostList,
    kept: &mut [Global],
    buffers: &mut [Buffer],
    textures: &mut [Texture],
    twins: bool,
) -> bool {
    if !on() {
        return false;
    }
    list.loom.title(switches(), kept, buffers, textures, twins, &mut recorder(list))
}

/// The chain a global entry of syncs `sync` starts: 2 all work before for all
/// work after, 1 all shading (or all) on both sides, else 0.
fn entry_level(sync: [u32; 2]) -> u8 {
    if sync[0] & SYNC_ALL != 0 && sync[1] & SYNC_ALL != 0 {
        2
    } else if sync[0] & BROAD != 0 && sync[1] & BROAD != 0 {
        1
    } else {
        0
    }
}

/// Whether an entry of syncs `[before, after]` and AccessBefore `access` may
/// have its SyncBefore narrowed to compute inside `chain`: its SyncBefore
/// names more than compute (compute among it), its AccessBefore is one a
/// compute stage can have and one the chain's start made visible, and in a
/// level-1 chain its syncs name shading stages only (after: also copy, for a
/// texture going to GENERIC_READ, `copy_after`).
fn narrows_before(before: u32, after: u32, access: u32, chain: Chain, copy_after: bool) -> bool {
    let wider = before & !SYNC_COMPUTE_SHADING != 0 && before & SYNC_HAS_COMPUTE != 0;
    let compute_access = access & !ACCESS_COMPUTE == 0 && chain.covers_access(access);
    let after_ok = after & !SYNC_SHADING == 0 || (copy_after && after & !(SYNC_SHADING | SYNC_COPY) == 0);
    let covered = chain.level >= 2 || (chain.level == 1 && before & !SYNC_SHADING == 0 && after_ok);
    wider && compute_access && covered
}

/// Inside a compute chain: each global entry that [`narrows_before`] gets
/// SyncBefore COMPUTE_SHADING. How many changed.
fn narrow_to_compute(kept: &mut [Global], chain: Chain) -> u32 {
    let mut n = 0;
    for g in kept.iter_mut() {
        if narrows_before(g.sync[0], g.sync[1], g.access[0], chain, false) {
            g.sync[0] = SYNC_COMPUTE_SHADING;
            n += 1;
        }
    }
    n
}

/// [`narrow_to_compute`] for `LARP_SCHED_NARROW`'s buffer barriers.
fn narrow_buffers_to_compute(buffers: &mut [Buffer], chain: Chain) -> u32 {
    let mut n = 0;
    for b in buffers.iter_mut() {
        if narrows_before(b.sync[0], b.sync[1], b.access[0], chain, false) {
            b.sync[0] = SYNC_COMPUTE_SHADING;
            n += 1;
        }
    }
    n
}

/// Texture layouts compute can use (never a target, depth, copy or resolve one).
fn compute_layout(layout: u32) -> bool {
    matches!(
        layout,
        LAYOUT_COMMON | LAYOUT_GENERIC_READ | LAYOUT_UNORDERED_ACCESS | LAYOUT_SHADER_RESOURCE | LAYOUT_DIRECT_GENERIC_READ
    )
}

/// [`narrow_to_compute`] for texture entries whose layout before compute can
/// use, the host's added SYNC_COPY on a GENERIC_READ transition allowed after.
fn narrow_textures_to_compute(textures: &mut [Texture], chain: Chain) -> u32 {
    let mut n = 0;
    for t in textures.iter_mut() {
        let copy_after = t.layout[1] == LAYOUT_GENERIC_READ;
        if compute_layout(t.layout[0]) && narrows_before(t.sync[0], t.sync[1], t.access[0], chain, copy_after) {
            t.sync[0] = SYNC_COMPUTE_SHADING;
            n += 1;
        }
    }
    n
}

/// Whether an entry's SyncAfter `after` (AccessAfter `access`) is narrowed to
/// compute before a dispatch: shading stages only, more than compute, with
/// an access after compute can have (or any).
fn narrows_after(after: u32, access: u32) -> bool {
    after & !SYNC_COMPUTE_SHADING != 0
        && after & SYNC_HAS_COMPUTE != 0
        && after & !SYNC_SHADING == 0
        && (access == ACCESS_COMMON || access & !ACCESS_COMPUTE == 0)
}

/// Right before a compute dispatch: entries whose SyncAfter [`narrows_after`]
/// get SyncAfter COMPUTE_SHADING (texture entries only into a layout compute
/// uses). How many changed, and the wait owed for them.
fn narrow_sync_after_for_dispatch(globals: &mut [Global], buffers: &mut [Buffer], textures: &mut [Texture]) -> (u32, Owed) {
    let (mut n, mut owed) = (0u32, Owed::default());
    for g in globals.iter_mut() {
        if narrows_after(g.sync[1], g.access[1]) {
            owed.add(g.sync[0], g.access);
            g.sync[1] = SYNC_COMPUTE_SHADING;
            n += 1;
        }
    }
    for b in buffers.iter_mut() {
        if narrows_after(b.sync[1], b.access[1]) {
            owed.add(b.sync[0], b.access);
            b.sync[1] = SYNC_COMPUTE_SHADING;
            n += 1;
        }
    }
    for t in textures.iter_mut() {
        if narrows_after(t.sync[1], t.access[1]) && compute_layout(t.layout[1]) {
            owed.add(t.sync[0], t.access);
            t.sync[1] = SYNC_COMPUTE_SHADING;
            n += 1;
        }
    }
    (n, owed)
}

/// Once a second (the frame line's): every 30 s while any LOOM-PORT-1 switch
/// is on, what Loom (and the item-2/3 switches) did, per frame.
pub(crate) fn second(frames: f64) {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    static FRAMES: Mutex<f64> = Mutex::new(0.0);
    // (switches only: with every one off no line, as before the port)
    let others =
        super::scoped_copy_barriers() || super::dedup_on() || super::subsume_on() || crate::rt::enhanced_barriers();
    if !on() && !others {
        return;
    }
    let total = {
        let mut f = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
        *f += frames;
        *f
    };
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let t = last.get_or_insert_with(std::time::Instant::now);
        if t.elapsed() < std::time::Duration::from_secs(30) {
            return;
        }
        *t = std::time::Instant::now();
    }
    *FRAMES.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
    let line = take_line(total);
    tracing::info!("{line}");
}

/// The 30-s line's text from the counters (taken: they restart at 0).
fn take_line(frames: f64) -> String {
    let raw: [u64; N] = std::array::from_fn(|i| C[i].swap(0, Relaxed));
    let per = |v: u64| v as f64 / frames.max(1.0);
    let parts = raw[C_TWINS] + raw[C_NO_CHAIN] + raw[C_CHAIN_ENDED] + raw[C_CHAIN_NOTHING] + raw[C_CHAIN_NARROWED];
    let unaccounted = raw[C_TITLE_CALLS] as i64 - parts as i64;
    let d: [u64; 4] = std::array::from_fn(|i| super::dedup::C[i].swap(0, Relaxed));
    let rt = crate::rt::take_enhanced();
    format!(
        "barriers: Loom per frame over the last 30 s ({frames:.0} frames): title_calls {:.1} = chain_narrowed {:.1} + chain_nothing_narrowable {:.1} + chain_ended_by_texture {:.1} + no_chain {:.1} + twins {:.1} (unaccounted {unaccounted}); entries_seen {:.1}, chain_narrowed_entries {:.1}, chains_started {:.1}; buffered_calls {:.1}, coalesced_calls {:.1}, sync_after_narrowed {:.1}, graphics_waits_owed {:.1} (+{:.1} covered by a buffered entry); dedup same {:.1}, subsumed {:.1}; buffer copy waits scoped {:.1}, full {:.1}; rt enhanced barriers {:.1}",
        per(raw[C_TITLE_CALLS]),
        per(raw[C_CHAIN_NARROWED]),
        per(raw[C_CHAIN_NOTHING]),
        per(raw[C_CHAIN_ENDED]),
        per(raw[C_NO_CHAIN]),
        per(raw[C_TWINS]),
        per(raw[C_ENTRIES_SEEN]),
        per(raw[C_CHAIN_ENTRIES]),
        per(raw[C_CHAINS_STARTED]),
        per(raw[C_BUFFERED]),
        per(raw[C_COALESCED]),
        per(raw[C_SYNC_AFTER]),
        per(raw[C_DEFERRED]),
        per(raw[C_DEFERRED_COVERED]),
        per(d[super::dedup::SAME]),
        per(d[super::dedup::SUBSUMED]),
        per(d[super::dedup::SCOPED]),
        per(d[super::dedup::FULL_COPY_WAITS]),
        per(rt),
    )
}

#[cfg(test)]
mod tests;
