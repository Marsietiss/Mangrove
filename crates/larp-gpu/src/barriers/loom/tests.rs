//! Loom's rules (LOOM-PORT-1). Each test names the ordering it protects and
//! fails if the rule that keeps it were wrong (a planted wrong rule makes the
//! assertion flip). The core ([`ListState`]) runs with a recorder that keeps
//! what would have gone to the host list.

use super::super::{
    ACCESS_COPY_DEST, ACCESS_INDIRECT_ARGUMENT, LAYOUT_RENDER_TARGET, SYNC_EXECUTE_INDIRECT, WHOLE,
};
use super::*;

const PIXEL: u32 = 0x10;
const ACCESS_RENDER_TARGET: u32 = 0x8;

fn tex(sync: [u32; 2], access: [u32; 2], layout: [u32; 2], resource: usize) -> Texture {
    Texture { sync, access, layout, resource: resource as *mut _, sub: WHOLE, flags: 0 }
}

fn g(sync: [u32; 2], access: [u32; 2]) -> Global {
    Global { sync, access }
}

fn buf(sync: [u32; 2], access: [u32; 2], resource: usize) -> Buffer {
    Buffer { sync, access, resource: resource as *mut _, offset: 0, size: 64 }
}

/// What a sequence recorded: each host `Barrier` call's globals, buffer syncs and texture syncs.
#[derive(Default, Debug)]
struct Log {
    calls: Vec<(Vec<Global>, Vec<[u32; 2]>, Vec<[u32; 2]>)>,
}

impl Log {
    fn rec(&mut self) -> impl FnMut(&[Global], &[Buffer], &[Texture]) + '_ {
        move |gl, b, t| self.calls.push((gl.to_vec(), b.iter().map(|b| b.sync).collect(), t.iter().map(|t| t.sync).collect()))
    }
}

const CHAIN: Switches = Switches { chain: true, chain_tex: false, coalesce: false, sync_after: false };
const CHAIN_TEX: Switches = Switches { chain: false, chain_tex: true, coalesce: false, sync_after: false };
const AFTER: Switches = Switches { chain: false, chain_tex: false, coalesce: false, sync_after: true };
const COALESCE: Switches = Switches { chain: false, chain_tex: false, coalesce: true, sync_after: false };

/// A title call through the core, recorded at once when Loom does not buffer it.
fn call(s: &ListState, sw: Switches, kept: &mut [Global], textures: &mut [Texture], log: &mut Log) -> bool {
    let buffered = s.title(sw, kept, &mut [], textures, false, &mut log.rec());
    if !buffered {
        log.rec()(&*kept, &[], &*textures);
    }
    buffered
}

/// The all-work start of a chain: ALL > ALL, any access.
fn start() -> Global {
    g([SYNC_ALL, SYNC_ALL], [ACCESS_COMMON, ACCESS_COMMON])
}

/// Off (the default): nothing is narrowed or buffered, the caller records
/// the call as before. Fails if Loom acted with every switch off.
#[test]
fn off_changes_nothing() {
    assert!(!on(), "no LOOM switch is set in tests: Loom must be off by default");
    let s = ListState::default();
    let mut log = Log::default();
    let mut k = [start()];
    assert!(!call(&s, Switches::default(), &mut k, &mut [], &mut log));
    let mut k = [g([SYNC_ALL_SHADING, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE])];
    assert!(!call(&s, Switches::default(), &mut k, &mut [], &mut log));
    assert_eq!(k[0].sync, [SYNC_ALL_SHADING, SYNC_ALL_SHADING]);
    assert_eq!(log.calls.len(), 2);
}

/// Inside a chain only compute ran since the start: a later broad SyncBefore
/// is narrowed to compute.
#[test]
fn a_chain_narrows_the_next_call() {
    let s = ListState::default();
    let mut log = Log::default();
    call(&s, CHAIN, &mut [start()], &mut [], &mut log);
    s.dispatch(CHAIN, false, &mut log.rec());
    let mut k = [g([SYNC_ALL_SHADING, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE])];
    call(&s, CHAIN, &mut k, &mut [], &mut log);
    assert_eq!(k[0].sync, [SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING]);
}

/// A draw between the chain's start and the call: the draw's pixel work is
/// not compute, so the call's SyncBefore must keep its graphics stages.
/// Fails if `work` did not end the chain.
#[test]
fn a_draw_between_start_and_call_keeps_the_call_whole() {
    let s = ListState::default();
    let mut log = Log::default();
    call(&s, CHAIN, &mut [start()], &mut [], &mut log);
    s.work(&mut log.rec()); // the draw
    let mut k = [g([SYNC_ALL_SHADING, SYNC_COMPUTE_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE])];
    call(&s, CHAIN, &mut k, &mut [], &mut log);
    assert_eq!(k[0].sync[0], SYNC_ALL_SHADING, "the draw's pixel writes must still be waited for");
}

/// A copy between (a title copy, or a wait of the layer's own around one:
/// both go through `work`): the copy's writes are not compute.
#[test]
fn a_copy_between_start_and_call_keeps_the_call_whole() {
    let s = ListState::default();
    let mut log = Log::default();
    call(&s, CHAIN, &mut [start()], &mut [], &mut log);
    s.dispatch(CHAIN, false, &mut log.rec());
    s.work(&mut log.rec()); // the copy (or `barriers::wait`)
    s.dispatch(CHAIN, false, &mut log.rec());
    let mut k = [g([SYNC_ALL, SYNC_ALL], [ACCESS_COMMON, ACCESS_COMMON])];
    call(&s, CHAIN, &mut k, &mut [], &mut log);
    assert_eq!(k[0].sync[0], SYNC_ALL, "the copy's writes must still be waited for");
}

/// A texture in a render-target layout: its writes are not compute's; the
/// entry is not narrowed, and the chain ends (a later call keeps its stages).
/// Fails if a target layout counted as a compute layout.
#[test]
fn a_render_target_texture_is_not_narrowed_and_ends_the_chain() {
    let s = ListState::default();
    let mut log = Log::default();
    call(&s, CHAIN_TEX, &mut [start()], &mut [], &mut log);
    let mut t = [tex(
        [SYNC_ALL_SHADING, SYNC_ALL_SHADING],
        [ACCESS_RENDER_TARGET, ACCESS_SHADER_RESOURCE],
        [LAYOUT_RENDER_TARGET, LAYOUT_SHADER_RESOURCE],
        0x100,
    )];
    call(&s, CHAIN_TEX, &mut [], &mut t, &mut log);
    assert_eq!(t[0].sync[0], SYNC_ALL_SHADING);
    let mut k = [g([SYNC_ALL_SHADING, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE])];
    call(&s, CHAIN_TEX, &mut k, &mut [], &mut log);
    assert_eq!(k[0].sync[0], SYNC_ALL_SHADING, "the chain must have ended at the target texture");
}

/// A texture in a compute layout keeps the chain and is narrowed (with
/// `LARP_COMPUTE_CHAIN_TEX`); without it the chain ends at any texture.
#[test]
fn compute_layout_textures_narrow_only_with_the_tex_switch() {
    for (sw, narrowed) in [(CHAIN_TEX, true), (CHAIN, false)] {
        let s = ListState::default();
        let mut log = Log::default();
        call(&s, sw, &mut [start()], &mut [], &mut log);
        let mut t = [tex(
            [SYNC_ALL_SHADING, SYNC_ALL_SHADING],
            [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE],
            [LAYOUT_UNORDERED_ACCESS, LAYOUT_SHADER_RESOURCE],
            0x100,
        )];
        call(&s, sw, &mut [], &mut t, &mut log);
        assert_eq!(t[0].sync[0] == SYNC_COMPUTE_SHADING, narrowed, "{sw:?}");
    }
}

/// Our stricter rule 1: the chain's start made visible only the accesses it
/// named. A later entry whose AccessBefore is COMMON (a copy's or a target's
/// write too) is not narrowed on a chain started by an UNORDERED_ACCESS
/// entry; on one started by COMMON it is. Fails without `covers_access`.
#[test]
fn an_entry_is_narrowed_only_for_accesses_the_start_made_visible() {
    for (start_access, narrowed) in [(ACCESS_UNORDERED_ACCESS, false), (ACCESS_COMMON, true)] {
        let s = ListState::default();
        let mut log = Log::default();
        let start_access_after = if start_access == ACCESS_COMMON { ACCESS_COMMON } else { ACCESS_UNORDERED_ACCESS };
        call(&s, CHAIN, &mut [g([SYNC_ALL, SYNC_ALL], [start_access, start_access_after])], &mut [], &mut log);
        let mut k = [g([SYNC_ALL, SYNC_ALL], [ACCESS_COMMON, ACCESS_COMMON])];
        call(&s, CHAIN, &mut k, &mut [], &mut log);
        assert_eq!(k[0].sync[0] == SYNC_COMPUTE_SHADING, narrowed, "start access {start_access:#x}");
    }
}

/// Their unit rules, kept: a level-1 chain covers shading only (not
/// execute-indirect after, nor SyncBefore ALL), a copy access before is never
/// narrowed, nor a SyncBefore that is compute already.
#[test]
fn narrow_to_compute_keeps_what_the_chain_does_not_cover() {
    let any = Chain { level: 1, access: 0, any: true };
    let mut k = [g([SYNC_ALL_SHADING, SYNC_COMPUTE_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_COMMON])];
    assert_eq!(narrow_to_compute(&mut k, any), 1);
    assert_eq!(k[0].sync, [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING]);
    let mut k = [g([SYNC_ALL, SYNC_ALL_SHADING], [ACCESS_COMMON, ACCESS_COMMON])];
    assert_eq!(narrow_to_compute(&mut k, any), 0);
    assert_eq!(narrow_to_compute(&mut k, Chain { level: 2, ..any }), 1);
    let mut k = [g([SYNC_ALL, SYNC_ALL], [ACCESS_COPY_DEST, ACCESS_COMMON]), g([SYNC_COMPUTE_SHADING, SYNC_ALL], [ACCESS_COMMON, ACCESS_COMMON])];
    assert_eq!(narrow_to_compute(&mut k, Chain { level: 2, ..any }), 0);
    let mut k = [g([SYNC_ALL_SHADING, SYNC_EXECUTE_INDIRECT], [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT])];
    assert_eq!(narrow_to_compute(&mut k, any), 0);
}

#[test]
fn a_chain_starts_only_at_an_entry_broad_on_both_sides() {
    assert_eq!(entry_level([SYNC_ALL, SYNC_ALL]), 2);
    assert_eq!(entry_level([SYNC_ALL_SHADING, SYNC_ALL]), 1);
    assert_eq!(entry_level([SYNC_ALL, SYNC_COMPUTE_SHADING]), 0);
    assert_eq!(entry_level([SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING]), 0);
}

/// `LARP_SCHED_NARROW`'s buffer barriers are narrowed as the global entries are.
#[test]
fn sched_narrow_buffers_narrow_like_globals() {
    let s = ListState::default();
    let mut log = Log::default();
    call(&s, CHAIN, &mut [start()], &mut [], &mut log);
    let mut b = [buf([SYNC_ALL_SHADING, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE], 0x10)];
    assert!(!s.title(CHAIN, &mut [], &mut b, &mut [], false, &mut log.rec()));
    assert_eq!(b[0].sync[0], SYNC_COMPUTE_SHADING);
}

/// The owed graphics wait (our stricter rule 2): a barrier before a dispatch
/// has its shading SyncAfter narrowed to compute; before the next draw a wait
/// is recorded that names the barrier's own SyncBefore (pixel) and compute,
/// to all shading. Fails if no wait is owed, or if it names compute alone.
#[test]
fn the_owed_graphics_wait_comes_before_the_next_draw_and_names_the_original_stages() {
    let s = ListState::default();
    let mut log = Log::default();
    let mut k = [g([PIXEL, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE])];
    assert!(call(&s, AFTER, &mut k, &mut [], &mut log), "buffered until the next command");
    assert!(log.calls.is_empty());
    s.dispatch(AFTER, false, &mut log.rec());
    assert_eq!(log.calls.len(), 1);
    assert_eq!(log.calls[0].0[0].sync, [PIXEL, SYNC_COMPUTE_SHADING]);
    s.dispatch(AFTER, false, &mut log.rec()); // a second dispatch: nothing new
    assert_eq!(log.calls.len(), 1);
    s.work(&mut log.rec()); // the draw
    assert_eq!(log.calls.len(), 2, "the graphics-side wait must be recorded before the draw");
    let wait = log.calls[1].0[0];
    assert_eq!(wait.sync[0], PIXEL | SYNC_COMPUTE_SHADING);
    assert_eq!(wait.sync[1], SYNC_ALL_SHADING);
    assert_eq!(wait.access, [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE]);
    s.work(&mut log.rec());
    assert_eq!(log.calls.len(), 2, "owed once");
}

/// A compute list has no graphics stages: no wait is owed or recorded there.
/// Fails if the compute list's narrowing owed a graphics wait.
#[test]
fn a_compute_list_owes_no_graphics_wait() {
    let s = ListState::default();
    let mut log = Log::default();
    call(&s, AFTER, &mut [g([SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE])], &mut [], &mut log);
    s.dispatch(AFTER, true, &mut log.rec());
    assert_eq!(log.calls[0].0[0].sync[1], SYNC_COMPUTE_SHADING);
    s.work(&mut log.rec());
    assert_eq!(log.calls.len(), 1);
}

/// SyncAfter ALL, execute-indirect and a target texture are not narrowed
/// before a dispatch; an entry naming any access owes a wait on any access.
#[test]
fn sync_after_narrows_shading_and_skips_indirect_and_all() {
    let mut k = [
        g([SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE]),
        g([SYNC_COMPUTE_SHADING, SYNC_ALL], [ACCESS_UNORDERED_ACCESS, ACCESS_COMMON]),
        g([SYNC_COMPUTE_SHADING, SYNC_EXECUTE_INDIRECT], [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT]),
    ];
    let mut tx = [
        tex([SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE], [LAYOUT_UNORDERED_ACCESS, LAYOUT_SHADER_RESOURCE], 0),
        tex([SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_RENDER_TARGET], [LAYOUT_UNORDERED_ACCESS, LAYOUT_RENDER_TARGET], 0),
    ];
    let (n, owed) = narrow_sync_after_for_dispatch(&mut k, &mut [], &mut tx);
    assert_eq!(n, 2);
    assert_eq!(k[0].sync[1], SYNC_COMPUTE_SHADING);
    assert_eq!(tx[0].sync[1], SYNC_COMPUTE_SHADING);
    assert_eq!(tx[1].sync[1], SYNC_ALL_SHADING);
    assert_eq!(k[1].sync[1], SYNC_ALL);
    assert_eq!(k[2].sync[1], SYNC_EXECUTE_INDIRECT);
    assert!(!owed.any_after);
    let mut any = [g([SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING], [ACCESS_COMMON, ACCESS_COMMON])];
    let (n, owed) = narrow_sync_after_for_dispatch(&mut any, &mut [], &mut []);
    assert_eq!(n, 1);
    assert_eq!(owed.global().access, [ACCESS_COMMON, ACCESS_COMMON]);
}

/// Coalescing: back-to-back calls go as one; a second entry on the same
/// texture splits (two entries on one subresource in one call are not
/// ordered). Fails if the split were left out.
#[test]
fn coalesce_merges_disjoint_calls_and_splits_on_the_same_texture() {
    let s = ListState::default();
    let mut log = Log::default();
    let gl = g([SYNC_ALL_SHADING, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS; 2]);
    let t = |r| tex([SYNC_ALL_SHADING, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE], [LAYOUT_UNORDERED_ACCESS, LAYOUT_GENERIC_READ], r);
    assert!(call(&s, COALESCE, &mut [gl], &mut [t(0x100)], &mut log));
    assert!(call(&s, COALESCE, &mut [gl], &mut [t(0x200)], &mut log));
    assert!(log.calls.is_empty());
    assert!(call(&s, COALESCE, &mut [], &mut [t(0x100)], &mut log));
    assert_eq!(log.calls.len(), 1, "the same texture again: the first two went out first");
    assert_eq!((log.calls[0].0.len(), log.calls[0].2.len()), (1, 2), "identical globals once");
    s.work(&mut log.rec());
    assert_eq!(log.calls.len(), 2);
    assert_eq!(log.calls[1].2.len(), 1);
}

/// Depth twins are copied around the call: it is recorded now (not
/// buffered), after what was buffered, and the chain ends.
#[test]
fn twins_flush_and_end_the_chain() {
    let all = Switches { chain: true, chain_tex: true, coalesce: true, sync_after: true };
    let s = ListState::default();
    let mut log = Log::default();
    call(&s, all, &mut [start()], &mut [], &mut log);
    let mut k = [g([SYNC_ALL_SHADING, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE])];
    assert!(!s.title(all, &mut k, &mut [], &mut [], true, &mut log.rec()));
    assert_eq!(log.calls.len(), 1, "the buffered start went out first");
    assert_eq!(k[0].sync[0], SYNC_ALL_SHADING);
    assert_eq!(s.chain().level, 0);
}

/// The list's open forgets what was chained, buffered and owed.
#[test]
fn open_forgets_everything() {
    let all = Switches { chain: true, chain_tex: true, coalesce: true, sync_after: true };
    let s = ListState::default();
    let mut log = Log::default();
    call(&s, all, &mut [start()], &mut [], &mut log);
    s.opened();
    s.work(&mut log.rec());
    assert!(log.calls.is_empty());
    assert_eq!(s.chain().level, 0);
}

/// The admission breakdown: every title call is counted in exactly one class
/// (`unaccounted` 0), over a sequence that visits each class.
#[test]
fn every_title_call_is_in_one_class() {
    T.with_borrow_mut(|t| *t = [0; N]);
    let s = ListState::default();
    let mut log = Log::default();
    let rt = || tex([SYNC_ALL_SHADING, SYNC_ALL_SHADING], [ACCESS_RENDER_TARGET, ACCESS_SHADER_RESOURCE], [LAYOUT_RENDER_TARGET, LAYOUT_SHADER_RESOURCE], 1);
    let narrowable = || g([SYNC_ALL_SHADING, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE]);
    call(&s, CHAIN, &mut [narrowable()], &mut [], &mut log); // no chain (all shading on both sides: starts one, UAV)
    call(&s, CHAIN, &mut [start()], &mut [], &mut log); // nothing narrowable (COMMON before is not covered; starts all work)
    call(&s, CHAIN, &mut [narrowable()], &mut [], &mut log); // narrowed
    call(&s, CHAIN, &mut [g([SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], [ACCESS_UNORDERED_ACCESS; 2])], &mut [], &mut log); // nothing narrowable
    call(&s, CHAIN, &mut [], &mut [rt()], &mut log); // ended by a texture
    s.title(CHAIN, &mut [narrowable()], &mut [], &mut [], true, &mut log.rec()); // twins
    let t = T.with_borrow(|t| *t);
    assert_eq!(t[C_TITLE_CALLS], 6);
    assert_eq!([t[C_NO_CHAIN], t[C_CHAIN_NARROWED], t[C_CHAIN_NOTHING], t[C_CHAIN_ENDED], t[C_TWINS]], [1, 1, 2, 1, 1]);
    let parts = t[C_TWINS] + t[C_NO_CHAIN] + t[C_CHAIN_ENDED] + t[C_CHAIN_NOTHING] + t[C_CHAIN_NARROWED];
    assert_eq!(parts, t[C_TITLE_CALLS], "unaccounted must be 0");
}

/// A call whose broad entry was narrowed waits for compute only: it is no new
/// chain start, so the chain keeps its start's accesses and a third call is
/// narrowed as well. Fails if a narrowed call restarted the chain (the start
/// computed before the narrowing, its accesses after: an empty chain).
#[test]
fn a_narrowed_call_keeps_the_chain_and_its_accesses() {
    let s = ListState::default();
    let mut log = Log::default();
    call(&s, CHAIN, &mut [g([SYNC_ALL, SYNC_ALL], [ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS])], &mut [], &mut log);
    s.dispatch(CHAIN, false, &mut log.rec());
    let mut k = [g([SYNC_ALL_SHADING, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE])];
    call(&s, CHAIN, &mut k, &mut [], &mut log);
    assert_eq!(k[0].sync[0], SYNC_COMPUTE_SHADING);
    s.dispatch(CHAIN, false, &mut log.rec());
    let mut k = [g([SYNC_ALL_SHADING, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE])];
    call(&s, CHAIN, &mut k, &mut [], &mut log);
    assert_eq!(k[0].sync[0], SYNC_COMPUTE_SHADING, "the chain from the first call must still cover UAV writes");
    assert_eq!(s.chain().level, 2);
}

/// A weaker start (all shading) inside an all-work chain leaves the chain at
/// all work: only compute ran since the all-work start, so an entry whose
/// SyncBefore names non-shading stages is still narrowed. Fails if the weaker
/// start replaced the chain (level 1 covers shading stages only).
#[test]
fn a_weaker_start_does_not_replace_a_stronger_chain() {
    let s = ListState::default();
    let mut log = Log::default();
    call(&s, CHAIN, &mut [g([SYNC_ALL, SYNC_ALL], [ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS])], &mut [], &mut log);
    s.dispatch(CHAIN, false, &mut log.rec());
    // (SRV before: not one the chain made visible, so it stays broad)
    let mut k = [g([SYNC_ALL_SHADING, SYNC_ALL_SHADING], [ACCESS_SHADER_RESOURCE, ACCESS_SHADER_RESOURCE])];
    call(&s, CHAIN, &mut k, &mut [], &mut log);
    assert_eq!(k[0].sync[0], SYNC_ALL_SHADING);
    assert_eq!(s.chain().level, 2);
    s.dispatch(CHAIN, false, &mut log.rec());
    let mut k = [g([SYNC_ALL, SYNC_COMPUTE_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE])];
    call(&s, CHAIN, &mut k, &mut [], &mut log);
    assert_eq!(k[0].sync[0], SYNC_COMPUTE_SHADING);
}

#[test]
fn owed_wait_never_joins_no_access_with_other_bits() {
    // run play-one2dbg 12-12 04:42: an entry with AccessBefore NO_ACCESS next to
    // a UAV one made the owed wait UNORDERED_ACCESS | NO_ACCESS: the list did not close.
    let mut o = Owed::default();
    o.add(SYNC_COMPUTE_SHADING, [NO_ACCESS, ACCESS_SHADER_RESOURCE]);
    o.add(SYNC_COMPUTE_SHADING, [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE]);
    let g = o.global();
    assert_eq!(g.access[0] & NO_ACCESS, 0, "{:#x}", g.access[0]);
    assert_eq!(g.access[1] & NO_ACCESS, 0, "{:#x}", g.access[1]);
    let mut o = Owed::default();
    o.add(SYNC_COMPUTE_SHADING, [NO_ACCESS, ACCESS_SHADER_RESOURCE]);
    assert_eq!(o.global().access[0], ACCESS_UNORDERED_ACCESS);
}
