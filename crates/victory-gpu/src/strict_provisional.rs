//! F−2 is permission to RECORD a protected trial only. Never a camera input.
use super::*;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Seen {
    stamp: cam::Stamp, site: [u8;32], bind: u64, fill: u64, list: ID3D12GraphicsCommandList,
    key: Option<Key>,
}
pub(super) fn seen(frame:u64, h:&cam::Handle, l:&HostList, key:Option<Key>) -> Option<Seen> {
    if !sr::provisional(){return None}
    let st=stamp(frame)?; let (_,bind,fill,site)=h.collector_identity();
    if st.viewport==0 || st.history_epoch==0 || bind==0 || fill==0{return None}
    Some(Seen{stamp:st,site:site.taa,bind,fill,list:l.list.clone(),key})
}
#[derive(Clone)]
pub(super) struct Ack{pub seen:Seen,pub queue:ID3D12CommandQueue}
pub(super) fn acknowledge(r:&Evidence, st:cam::Stamp, q:&ID3D12CommandQueue)->Option<Ack>{
    let s=r.cam.as_ref()?.seen.as_ref()?;
    (s.stamp==st && r.camera_send.as_ref().is_some_and(|x|x.0==*q && x.1!=0))
        .then(||Ack{seen:s.clone(),queue:q.clone()})
}
#[derive(Clone)]
pub(super) struct Expected{
    pub frame:cam::Stamp,pub previous:Seen,pub queue:ID3D12CommandQueue,pub site:[u8;32],
    pub origin:sr::RecordOrigin,pub lookahead:bool,
}
pub(super) struct Trial{pub e:Expected,pub bound:Option<Key>,pub consumed:bool}
// A genuine native TAA with exactly one recorded, possibly already sent dispatch,
// or an already protected producer with its exact non-replayed camera binding.
fn pending(rows:&[Evidence],target:cam::Stamp,site:[u8;32])->Option<Seen>{
    let r=rows.iter().find(|r|r.frame==target.sequence && !r.bad)?;
    let c=r.cam.as_ref()?;let s=c.seen.as_ref()?;
    if s.stamp!=target || s.site!=site || s.key!=c.key || s.list!=c.list{return None}
    match r.decision.as_ref()?{
        Decision::Reference=>{
            let id=c.list.cast::<ID3D12CommandList>().ok()?;
            if c.key.is_some() || !issue_queue::once_native(&id,r.originals.iter().filter(|v|!v.spatial).map(|v|(&v.list,v.recorded,v.sent))){return None}
        }
        Decision::Strict(a)=>{
            if a.frame!=target.sequence || !a.surfaces.belongs_to(a.frame) || !r.originals.is_empty()
                || !r.trial.as_ref().is_some_and(|t|t.bound.is_some() && t.bound==c.key
                    && t.e.frame==target && t.e.site==site) {return None}
        }
    }
    Some(s.clone())
}
// A staged predecessor can still be undecided when the next frame records.
 // A frame number or an empty ticket is not a predecessor. Retain its genuine
 // physical prefix, two indirect alternatives and its once-recorded auxiliary.
fn pending_staged(rows:&[Evidence],target:cam::Stamp,site:[u8;32])->Option<Seen>{
 let mut rows=rows.iter().filter(|r|r.frame==target.sequence);let r=rows.next()?;
 if rows.next().is_some()||r.bad{return None}
 let c=r.cam.as_ref()?;let s=c.seen.as_ref()?;let k=s.key?;
 if s.stamp!=target||s.site!=site||s.bind==0||s.fill==0||s.list!=c.list||k.frame!=target.sequence{return None}
 let t=staged::get(target.sequence)?;
 if !t.retained_temporal(target.sequence,&c.list){return None}
 match r.decision.as_ref(){
  Some(Decision::Reference)=>{
   let id=c.list.cast::<ID3D12CommandList>().ok()?;
   if c.key.is_some()||t.choice()!=Some(staged::Way::Native)||
      !issue_queue::once_native(&id,r.originals.iter().filter(|v|!v.spatial).map(|v|(&v.list,v.recorded,v.sent))){return None}
  }
  route=>{
   if let Some(Decision::Strict(p))=route && !Arc::ptr_eq(p,&t.primary){return None}
   if c.key!=Some(k)||!r.originals.is_empty()||!r.aux.as_ref().is_some_and(|a|a.recorded && a.rec.key==k && a.rec.list==c.list){return None}
  }
 }
 Some(s.clone())
}
pub(super) fn plan(rows:&[Evidence],st:Option<cam::Stamp>,site:Option<[u8;32]>,origin:sr::RecordOrigin,
    prior:Option<(cam::Stamp,Ack)>,allow_staged:bool)->Option<Trial>{
    let (st,site,(anchor,ack))=(st?,site?,prior?);
    if st.viewport==0 || st.history_epoch==0 || anchor.viewport!=st.viewport || anchor.history_epoch!=st.history_epoch
        || ack.seen.stamp!=anchor || ack.seen.site!=site
        || (origin==sr::RecordOrigin::VerifiedGraphics && !sr::active_frame(st.sequence)){return None}
    let delta=st.sequence.checked_sub(anchor.sequence)?;
    let prev=match delta{
        1=>ack.seen,
        2=>{let target=cam::Stamp{sequence:st.sequence.checked_sub(1)?,..st};
            pending(rows,target,site).or_else(||allow_staged.then(||pending_staged(rows,target,site)).flatten())?},
        _=>return None, // no guessing across unbounded recorded-ahead/cut intervals
    };
    Some(Trial{e:Expected{frame:st,previous:prev,queue:ack.queue,site,origin,lookahead:delta==2},bound:None,consumed:false})
}
pub(super) fn bind(k:Key, site:[u8;32])->Result<(),String>{
    if !sr::provisional(){return Ok(())}
    if k.recording==0 || k.issue==0 || k.parent==0{return Err("provisional: empty temporal issue key".into())}
    let now=stamp(k.frame).ok_or("provisional: viewport gone at physical TAA")?;
    let mut b=BOOK.lock().unwrap();
    let r=b.iter_mut().find(|r|r.frame==k.frame && !r.bad && r.originals.is_empty()).ok_or("provisional: no clean recording")?;
    if !matches!(r.decision.as_ref(),Some(Decision::Strict(a)) if a.frame==k.frame){return Err("provisional: TAA not reserved".into())}
    let t=r.trial.as_mut().ok_or("provisional: missing record promise")?;
    if t.bound.is_some() || t.consumed || now!=t.e.frame || t.e.site!=site || !bootstrap::admitted_site(now,Some(site)){
        return Err("provisional: actual TAA site/epoch changed or repeated".into());
    }
    t.bound=Some(k);Ok(())
}
pub(super) fn claim(k:Key, l:&HostList, actual:cam::Stamp)->Result<Option<Expected>,String>{
    if !sr::provisional(){return Ok(None)}
    let id=l.list.cast::<windows::core::IUnknown>().map_err(|_|"provisional: no prefix identity")?;
    let mut b=BOOK.lock().unwrap();
    let r=b.iter_mut().find(|r|r.frame==k.frame && !r.bad && r.originals.is_empty()).ok_or("provisional: producer lost")?;
    let c=r.cam.as_ref().ok_or("provisional: no current camera")?;
    let t=r.trial.as_mut().ok_or("provisional: missing decision at submission")?;
    if id.as_raw() as usize!=k.parent || l.list!=c.list || c.key!=Some(k) || t.bound!=Some(k) || t.consumed
        || t.e.frame!=actual || !c.seen.as_ref().is_some_and(|s|s.key==Some(k) && s.stamp==actual && s.site==t.e.site){
        return Err("provisional: replayed producer or mismatched actual camera/prefix".into());
    }
    t.consumed=true;Ok(Some(t.e.clone()))
}
pub(super) fn checked(e:&Expected, current:Option<cam::Stamp>, committed:Option<(cam::Stamp,&Ack)>, q:&ID3D12CommandQueue)->Result<(),String>{
    checked_with_route(e,current,committed,q,bootstrap::admitted_site(e.frame,Some(e.site)))
}
pub(super) fn checked_with_route(e:&Expected,current:Option<cam::Stamp>,committed:Option<(cam::Stamp,&Ack)>,q:&ID3D12CommandQueue,path_proven:bool)->Result<(),String>{
    let (previous,ack)=committed.ok_or("provisional: exact previous Present not committed")?;
    if !issue_queue::actual(e.frame,current,e.previous.stamp,previous,(&e.previous,&ack.seen),(&e.queue,&ack.queue,q)) || !path_proven{
        return Err("provisional: actual F-1 Present, queue, site or epoch mismatch; no protected send".into());
    }
    Ok(())
}
pub(super) fn report_fill(e:&Expected,k:Key){
    // Do not conflate a protected timing choice with the SDK's independent evaluation meter.
    use std::sync::atomic::{AtomicU32,Ordering};
    static LOGGED:AtomicU32=AtomicU32::new(0);
    if LOGGED.fetch_update(Ordering::Relaxed,Ordering::Relaxed,|n|(n<8).then_some(n+1)).is_ok(){
        tracing::info!(target:"victory_gpu::streamline",frame=k.frame,recording=k.recording,issue=k.issue,
          record_origin=?e.origin,record_lookahead=e.lookahead,physical_taa=?e.site,
          previous_present=e.previous.stamp.sequence,previous_bind=e.previous.bind,previous_fill=e.previous.fill,
          "protected submit timing: exact previous Present joined after CPU fill; not an SDK evaluation");
    }
}
