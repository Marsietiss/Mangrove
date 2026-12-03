//! Recording and submit-time registry for the observed split direct-queue topology.
//! Allocation is not admission. The upload defaults to native until the one
//! authorized original producer chooses, before first Execute. Never mutate it afterwards.
use super::*;
pub(crate) use super::indirect_switch::{Op,Way};
use super::indirect_switch::Switch;
use std::sync::atomic::{AtomicBool,Ordering};
struct Recorded { list:ID3D12GraphicsCommandList, stamp:u64, generation:u64 }
#[derive(Default)] struct Seen { native:[Option<Recorded>;3],strict:[Option<Recorded>;3],
    finish_target:Option<ID3D12Resource>, tone_native:Option<ID3D12Resource>, poisoned:bool, duplicate:bool }
pub(crate) struct Ticket {pub(crate) primary:Arc<sr::Primary>,pub(super) lookahead:Option<splice::Expected>, gate:Switch, seen:Mutex<Seen>,native_booked:AtomicBool, arming:AtomicBool, retired:AtomicBool}
static LIVE:Mutex<Vec<Arc<Ticket>>>=Mutex::new(Vec::new());
#[allow(non_camel_case_types)]
#[derive(Clone,Copy,Debug)]
pub(crate) enum Edge {
 dispatch_preconditions,dispatch_fresh_lists,dispatch_device,dispatch_occupied_lists,dispatch_prepare_error,
 dispatch_gap_prepared,graphics_preconditions,graphics_record_error,graphics_recorded,unqualified_original,
 host_submission_not_ordinary,queue_tentative_shape,queue_batch_error,queue_batch_admitted,camera_photometry_error,
 consumer_reservation_error,retired_before_selection,
}
const BLOCKS:usize=Edge::retired_before_selection as usize+1;
fn idx(op:Op)->usize{match op{Op::Temporal=>0,Op::Tone=>1,Op::Finish=>2}}
pub(crate) fn enabled()->bool{static E:OnceLock<bool>=OnceLock::new();*E.get_or_init(||std::env::var("VICTORY_NATIVE_SR_LATE_SELECT").as_deref()==Ok("1"))&&sr::requested()}
victory_core::launch_var!("VICTORY_NATIVE_SR_LATE_SELECT", "0", "The split direct-queue topology's late selection registry (1; off: none; with strict SR)");
thread_local!{static LOCAL:std::cell::RefCell<Option<Arc<Ticket>>>=const{std::cell::RefCell::new(None)};}
pub(crate) struct Scope(Option<Arc<Ticket>>);
impl Drop for Scope{fn drop(&mut self){LOCAL.with(|l|{l.replace(self.0.take());});}}
pub(crate) fn scope(t:Option<Arc<Ticket>>)->Scope{Scope(LOCAL.with(|l|l.replace(t)))}
pub(crate) fn get(f:u64)->Option<Arc<Ticket>>{if !enabled(){return None}
 if let Some(t)=LOCAL.with(|l|l.borrow().as_ref().filter(|v|v.primary.frame==f).cloned()){return Some(t)}
 LIVE.lock().ok()?.iter().find(|t|t.primary.frame==f).cloned()}
pub(super) fn offer(p:Arc<sr::Primary>,lookahead:Option<splice::Expected>)->Option<Arc<Ticket>>{
 let d=&crate::host::host()?.device; let mut v=LIVE.lock().ok()?;
 if let Some(t)=v.iter().find(|t|t.primary.frame==p.frame){return Some(t.clone())}
 if v.len()>=6{return None}
 let t=Arc::new(Ticket{primary:p,lookahead,gate:Switch::new(d).ok()?,seen:Default::default(),native_booked:false.into(),arming:false.into(),retired:false.into()});v.push(t.clone());Some(t)
}
pub(crate) fn retire(f:u64){
 if !enabled(){return}let t=LIVE.lock().ok().and_then(|mut v|v.iter().position(|t|t.primary.frame==f).map(|i|v.swap_remove(i)));
 if let Some(t)=t{let mut s=t.seen.lock().unwrap_or_else(|e|e.into_inner());t.retired.store(true,Ordering::Release);
   s.poisoned=true;if !t.arming.load(Ordering::Acquire)&&t.choice().is_none(){
     t.edge(Edge::retired_before_selection,"no protected selection before this Present");
     t.select(Way::Native).unwrap_or_else(|e|sr::fatal(e));}}
}
impl Ticket {
 pub(crate) fn same_device(&self,l:&HostList)->bool{
   let mut d:Option<ID3D12Device>=None;
   unsafe{l.list.GetDevice(&mut d)}.is_ok() && d.as_ref()==Some(&self.gate.device)
 }
 pub(crate) fn note(&self,why:&'static str){
   static COUNT:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
   let n=COUNT.fetch_add(1,Ordering::Relaxed);if n<40 || n.is_multiple_of(256) {
     tracing::info!(target:"victory_gpu::streamline",frame=self.primary.frame,reason=why,choice=?self.choice(),"NTS_LATE_ROUTE queue/recording stage; not acceptance");
   }
 }
 /// First samples are reserved independently for recording, host and queue
 /// edges. No mutex, deferred wait, or extra command: this only names routes.
 pub(crate) fn edge(&self,edge:Edge,why:impl std::fmt::Display){
   static COUNTS:[std::sync::atomic::AtomicU64;BLOCKS]=[const {std::sync::atomic::AtomicU64::new(0)};BLOCKS];
   let n=COUNTS[edge as usize].fetch_add(1,Ordering::Relaxed);
   if n<24 || n.is_multiple_of(128) {
     tracing::info!(target:"victory_gpu::streamline",frame=self.primary.frame,edge=?edge,reason=%why,
       choice=?self.choice(),"NTS_ROUTE_EDGE before Streamline");
   }
 }
 pub(crate) fn poison(&self){if let Ok(mut s)=self.seen.lock(){s.poisoned=true}}
 pub(crate) fn choice(&self)->Option<Way>{self.gate.choice()}
 // Caller holds the director book. Never wait for seen here: native() takes
 // seen before that book. Both actual alternatives have to name one recording.
 pub(super) fn retained_temporal(&self,frame:u64,list:&ID3D12GraphicsCommandList)->bool{
   self.seen.try_lock().is_ok_and(|s|!s.poisoned && !s.duplicate && !self.retired.load(Ordering::Acquire) &&
     s.native[0].as_ref().zip(s.strict[0].as_ref()).is_some_and(|(a,b)|a.stamp==frame&&b.stamp==frame&&
       a.generation!=0&&a.generation==b.generation&&&a.list==list&&b.list==a.list))
 }
 pub(crate) fn held_native(&self,l:&HostList,op:Op)->bool{self.seen.lock().is_ok_and(|s|s.native[idx(op)].as_ref().is_some_and(|a|a.list==l.list))}
 pub(crate) fn write(&self,l:&HostList,w:Way,op:Op){
   let mut s=self.seen.lock().unwrap_or_else(|e|e.into_inner());
   let a=match w {Way::Native=>&mut s.native[idx(op)],Way::Strict=>&mut s.strict[idx(op)]};
   if a.is_some(){s.poisoned=true;s.duplicate=true}else{*a=Some(Recorded{list:l.list.clone(),stamp:self.primary.frame,generation:l.sr_choice_id()})}
   self.gate.keep(l);self.gate.issue(&l.list,w,op);drop(s);
   if self.native_booked.load(Ordering::Acquire){self.native()}
 }
 /// The selected-motion projection and the auxiliary shader are two distinct
 /// strict dispatches on this same exact original recording. Count its role once.
 pub(crate) fn helper(&self,l:&HostList){self.gate.keep(l);self.gate.issue(&l.list,Way::Strict,Op::Temporal)}
 pub(crate) fn graphic(&self,r:&GraphicsReceipt){
   let mut s=self.seen.lock().unwrap_or_else(|e|e.into_inner());
   use crate::draw::native_sr_graphics::Issued;
   if r.sequence!=self.primary.frame || match r.issued{
      Issued::Tone=>r.source!=self.primary.surfaces.hdr || r.dest!=self.primary.surfaces.packed || r.native_scene.is_none(),
      Issued::Finish=>r.source!=self.primary.surfaces.packed || r.dest==self.primary.surfaces.hdr || r.dest==r.source
   }{s.poisoned=true;return}
   match r.issued{Issued::Tone=>s.tone_native=r.native_scene.clone(),Issued::Finish=>s.finish_target=Some(r.dest.clone())}
 }
 pub(crate) fn reserve_consumer(&self,k:Key,prefix:&HostList)->Result<ID3D12Resource,&'static str>{
   let (tone,finish,target,native)={
     let s=self.seen.lock().map_err(|_|"consumer_recording_lock")?;
     if s.poisoned{return Err("consumer_recording_poisoned")}
     let tags=["consumer_missing_temporal_pair","consumer_missing_tone_pair","consumer_missing_spatial_pair"];
     for (i,reason) in tags.into_iter().enumerate(){
         if !s.native[i].as_ref().zip(s.strict[i].as_ref()).is_some_and(|(a,b)|
             a.list==b.list && a.generation==b.generation && a.stamp==k.frame && b.stamp==a.stamp){
             return Err(reason)
         }
     }
     if s.native[0].as_ref().unwrap().generation!=prefix.sr_choice_id() || s.native[0].as_ref().unwrap().list!=prefix.list{
         return Err("consumer_temporal_prefix_changed")
     }
     let target=s.finish_target.as_ref().ok_or("consumer_no_validated_finish_target")?;
     let native=s.tone_native.as_ref().ok_or("consumer_no_original_tone_resource")?;
     ((s.native[1].as_ref().unwrap().list.clone(),s.native[1].as_ref().unwrap().generation),
      (s.native[2].as_ref().unwrap().list.clone(),s.native[2].as_ref().unwrap().generation),target.clone(),native.clone())
   };
   let hud={
      let b=BOOK.lock().map_err(|_|"consumer_director_lock")?;
      let r=b.iter().find(|r|r.frame==k.frame&&!r.bad).ok_or("consumer_director_frame_missing")?;
      if !r.aux.as_ref().is_some_and(|a|a.rec.main==native&&a.rec.key==k){return Err("consumer_sidecar_not_current")}
      let h=r.hud.as_ref().filter(|h|h.target==target).ok_or("consumer_missing_same_target_hud")?;
      (h.list.clone(),h.generation)
   };
   crate::queue::next_owned_sr_graphics(k.frame,&tone,&finish,&hud)?;
   Ok(target)
 }
 pub(crate) fn arm(&self)->bool{
   let Ok(s)=self.seen.lock()else{return false};!s.poisoned && self.choice().is_none() && self.arming.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).is_ok()
 }
 pub(crate) fn intact(&self)->bool{self.seen.lock().is_ok_and(|s|!s.poisoned)}
 pub(crate) fn select(&self,w:Way)->Result<(),String>{self.gate.seal(w).map_err(|e|format!("late conditional selection: {e}"))}
 /// Reclassify only if no SDK call occurred. A lot of pre-issue reasons can
 /// invalidate native *evidence*, none is a license to execute a partial SDK route.
 pub(crate) fn native(&self){
   let s=self.seen.lock().unwrap_or_else(|e|e.into_inner());
   if self.arming.load(Ordering::Acquire)||self.choice()==Some(Way::Strict){sr::fatal("cannot retry native after late SDK materialization began")}
   if self.choice().is_none(){self.select(Way::Native).unwrap_or_else(|e|sr::fatal(e));}
   if self.retired.load(Ordering::Acquire){return}self.native_booked.store(true,Ordering::Release);
   let mut b=BOOK.lock().unwrap();let Some(r)=entry(self.primary.frame,&mut b)else{return};
   if s.duplicate{r.bad=true;} r.decision=Some(Decision::Reference);r.trial=None;r.aux=None;
   if let Some(c)=&mut r.cam{c.key=None}
   for (ix,spatial) in [(0,false),(2,true)]{
     let Some(a)=&s.native[ix]else{continue};let Ok(id)=a.list.cast()else{r.bad=true;continue};
     if r.originals.iter().any(|o|o.list==id&&o.spatial==spatial){continue}
     r.originals.push(Original{list:id,spatial,recorded:1,sent:0});
     if spatial && let Some(target)=&s.finish_target{r.spatial=Some(Graphic{list:a.list.clone(),target:target.clone(),generation:a.generation,send:None});}
   }
 }
}
pub(crate) fn write(frame:u64,l:&HostList,w:Way,op:Op)->bool{if let Some(t)=get(frame){t.write(l,w,op);true}else{false}}

pub(crate) fn consumer_matches<T:Eq>(ordered:&[(T,Option<(u64,u8)>)],frame:u64,t:&T,f:&T,h:&T)->bool{
 if frame==0 || t==f || t==h || f==h {return false}
 let mut found=[None;3];
 for(i,(id,mark)) in ordered.iter().enumerate(){
    let role=if id==t{Some(0)}else if id==f{Some(1)}else if id==h{Some(2)}else{None};
    let expected=match role{Some(0)=>Some((frame,1)),Some(1)=>Some((frame,2)),_=>None};
    if *mark!=expected{return false}
    if let Some(j)=role && found[j].replace(i).is_some(){return false}
 }
 matches!(found,[Some(a),Some(b),Some(c)] if a<b && b<c)
}
#[cfg(test)] mod tests{
 use super::*;
 #[test]fn r14s_queue_reserves_exact_next_consumer_and_no_other_protected_work(){
   let t=(13,4);let f=(14,7);let h=(15,6);
   let original=vec![(t,Some((25,1))),(f,Some((25,2))),(h,None)];
   assert!(consumer_matches(&original,25,&t,&f,&h));
   for dirty in 0..8{let mut seen=original.clone();match dirty{
      0=>{seen.swap(0,1)},1=>{seen.push((h,None))},2=>seen[0].0.1+=1,3=>seen[1].1=Some((24,2)),
      4=>seen[2].1=Some((25,0)),5=>{seen.push(((16,1),Some((25,2))))},6=>{seen.pop();},_=>seen[0].1=None}
      assert!(!consumer_matches(&seen,25,&t,&f,&h));}
 }
}
