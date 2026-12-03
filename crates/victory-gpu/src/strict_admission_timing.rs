// Compiled only with diagnostics. Observation only: never used by route selection.
use super::{cam, sr, Decision, HostList, BOOK, CHAIN, VIEW};
use std::sync::{OnceLock, atomic::{AtomicBool, AtomicU64, Ordering}};
use windows::{core::{Interface, IUnknown}, Win32::Graphics::Direct3D12::{
    ID3D12CommandList, ID3D12CommandQueue, D3D12_COMMAND_LIST_TYPE_DIRECT,
}};

#[derive(Clone, Copy)]
pub(super) struct Issue {
    arm: u64,
    stamp: Option<cam::Stamp>,
    previous: Option<cam::Stamp>,
    site: Option<[u8; 32]>,
}

fn on() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("VICTORY_SR_ADMISSION_TIMING").as_deref() == Ok("1"))
}
victory_core::launch_var!("VICTORY_SR_ADMISSION_TIMING", "0", "Admission timing observed at the submit lock (1; off: none; diagnostics builds)");
static PENDING: AtomicBool = AtomicBool::new(false);

pub(super) fn issue(frame: u64, stamp: Option<cam::Stamp>, previous: Option<cam::Stamp>, site: Option<[u8; 32]>) -> Option<Issue> {
    if !on() { return None; }
    let arm = crate::draw::native_trace::admission_sample(frame)?;
    PENDING.store(true, Ordering::Release); // caller still owns BOOK
    Some(Issue { arm, stamp, previous, site })
}

fn adjacent(previous: Option<cam::Stamp>, current: Option<cam::Stamp>) -> bool {
    previous.zip(current).is_some_and(|(p,s)| p.viewport == s.viewport
        && p.history_epoch == s.history_epoch && p.sequence.checked_add(1) == Some(s.sequence))
}

/// Called under the normal submit lock immediately *before* Batch::inspect. Does
/// not consult the later line-frame to assign identity, submit, map or wait.
/// try_lock failure leaves a gap, never a negative observation.
pub(crate) fn probe(runs: &[&HostList], late: bool, publish: bool, q: &ID3D12CommandQueue) {
    static EMITTED: AtomicU64 = AtomicU64::new(0);
    if !PENDING.load(Ordering::Acquire) || !sr::requested() || !late || publish || EMITTED.load(Ordering::Relaxed) >= 16 { return; }
    let Ok(mut book) = BOOK.try_lock() else { return };
    let mut hit = None;
    for (row_i,r) in book.iter().enumerate() {
        let Some(issue) = r.admission_issue else { continue };
        if r.bad || !matches!(r.decision.as_ref(), Some(Decision::Reference)) { continue; }
        let Some(c) = r.cam.as_ref() else { continue };
        let Some(handle) = c.handle.as_ref() else { continue };
        if c.key.is_some() { continue; }
        let mut slots = runs.iter().enumerate().filter(|(_,l)| l.list == c.list);
        let Some((slot,_)) = slots.next() else { continue };
        if slots.next().is_some() { return; }
        let Ok(list) = c.list.cast::<ID3D12CommandList>() else { return };
        let mut temporal = r.originals.iter().filter(|x| !x.spatial);
        if !temporal.next().is_some_and(|x| x.list == list && x.recorded == 1 && x.sent == 0)
            || temporal.next().is_some() { return; }
        let (motion,bind,fill,site) = handle.collector_identity();
        if issue.site.is_some_and(|hash| hash != site.taa) || hit.is_some() { return; }
        let Ok(id) = c.list.cast::<IUnknown>() else { return };
        hit = Some((row_i,slot,issue,id,r.frame,motion,bind,fill,site.taa));
    }
    let Some((row,slot,issue,list_id,frame,motion,bind,fill,taa)) = hit else {
        PENDING.store(book.iter().any(|r| r.admission_issue.is_some()),Ordering::Release);
        return;
    };
    if unsafe { q.GetDesc() }.Type != D3D12_COMMAND_LIST_TYPE_DIRECT { return; }
    let Ok(queue_id) = q.cast::<IUnknown>() else { return };
    let (prior,now) = {
        let Ok(chain) = CHAIN.try_lock() else { return };
        let Ok(view) = VIEW.try_lock() else { return };
        (chain.as_ref().map(|x| x.1), view.as_ref().map(|v| cam::Stamp {
            sequence: frame, viewport: v.id, history_epoch: v.epoch,
        }))
    };
    let Ok(n) = EMITTED.fetch_update(Ordering::Relaxed,Ordering::Relaxed,|v| (v < 16).then_some(v+1)) else { return };
    book[row].admission_issue = None; // consume only our instrumentation; never the camera handle
    PENDING.store(book.iter().any(|r| r.admission_issue.is_some()),Ordering::Release);
    drop(book);
    tracing::info!(target:"victory_gpu::streamline", preflight_serial=n+1, arm_first=issue.arm,
        frame, slot, queue_iunknown=queue_id.as_raw() as usize, list_iunknown=list_id.as_raw() as usize,
        taa=?taa, decision_had_site=issue.site.is_some(), expected_bind=bind, expected_fill_generation=fill, motion=?motion,
        issue_stamp=?issue.stamp, issue_prior=?issue.previous, issue_adjacent=adjacent(issue.previous,issue.stamp),
        preflight_stamp=?now, preflight_prior=?prior, preflight_adjacent=adjacent(prior,now),
        same_stamp=issue.stamp.is_some() && issue.stamp==now,
        "NTAA_ADMISSION_PREFLIGHT native TAA decision vs pre-inspect; no route change or evaluation");
}
