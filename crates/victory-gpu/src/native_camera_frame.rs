//! Opt-in native camera source, ordinary CPU-filled TAA b0 scratch only.
//! Authoritative frame tokens and motion/photometry are external contracts, not inferred here.
#[path="native_effective_history.rs"] pub(crate) mod effective_history;
#[path="native_scene_filled_stage.rs"] mod filled_stage;
pub(crate) use filled_stage::FilledLens;
#[path="native_camera_frame_math.rs"] mod math;
#[path="native_camera_calibration.rs"] pub(crate) mod calibration;
pub(crate) use math::{Stamp,MotionId,ConventionProvider,ConventionEvidence};
#[cfg(feature="diagnostics")]
pub(crate) struct OriginTrial{pub previous:Stamp,pub models:math::OriginModels,pub anchor:[f64;3],pub direction:[f64;3]}
use super::{State,HostList,HostPipeline,RootType,ResourceType};
use crate::streamline::abi;
use std::sync::{Arc,Mutex,OnceLock};
use std::sync::atomic::{AtomicBool,AtomicU64,Ordering::{Acquire,Release,Relaxed}};
use windows::core::{IUnknown,Interface};
use windows::Win32::Graphics::Direct3D12::*;
pub(crate) fn on()->bool{static S:OnceLock<bool>=OnceLock::new();*S.get_or_init(||
    crate::descriptor::host::sr_provenance::on() && std::env::var("VICTORY_NATIVE_SR_CAMERA_FRAME").as_deref()==Ok("1"))}
static HINT:[AtomicU64;64]=[const{AtomicU64::new(0)};64];
fn bit(h:usize,i:u32)->(usize,u64){let v=((h>>6)^(i as usize).wrapping_mul(0x9e3779b1))&4095;(v>>6,1u64<<(v&63))}
static ACTIVE:AtomicBool=AtomicBool::new(false);
static NEXT:AtomicU64=AtomicU64::new(1);
static BOOK:Mutex<Vec<Slot>>=Mutex::new(Vec::new());
pub(crate) fn active()->bool{ACTIVE.load(Acquire)}
#[derive(Clone)] struct ListId{identity:usize,_keep:ID3D12CommandList}
#[derive(Clone)] struct QueueId{identity:usize,_keep:ID3D12CommandQueue}
fn raw<T:Interface>(v:&T)->Option<usize>{Some(v.cast::<IUnknown>().ok()?.as_raw() as usize)}
fn list_id<T:Interface>(v:&T)->Option<ListId>{Some(ListId{identity:raw(v)?,_keep:v.cast().ok()?})}
fn queue_id(q:&ID3D12CommandQueue)->Option<QueueId>{Some(QueueId{identity:raw(q)?,_keep:q.clone()})}
fn eq(a:&ListId,b:&ListId)->bool{a.identity==b.identity}
enum Status{New,Taken,Sent(QueueId),Invalid}
struct Life(Mutex<Status>);
#[path="native_history_motion_units.rs"] mod history_units;
struct Slot{list:ListId,native_heap:usize,title_heap:usize,index:u32,epoch:u64,generation:u64,backing:usize,gpu:u64,dst:usize,
    bytes:usize,units:Option<history_units::Units>,choice:Option<effective_history::Choice>,armed:bool,nfill:u8,pose:Option<math::Pose>,life:Arc<Life>}
fn expire(mut pred:impl FnMut(&Slot)->bool){
 if !active(){return}let mut g=BOOK.lock().unwrap_or_else(|x|x.into_inner());
 g.retain(|s|{if pred(s){*s.life.0.lock().unwrap_or_else(|x|x.into_inner())=Status::Invalid;false}else{true}});
 if g.is_empty(){for bits in &HINT{bits.store(0,Release)}} ACTIVE.store(!g.is_empty(),Release)
}
pub(crate) fn touch(heap:usize,first:u32,n:u32){if !active(){return}
if n==1{let (w,b)=bit(heap,first);if HINT[w].load(Acquire)&b==0{return}}expire(|s|s.native_heap==heap && s.index.checked_sub(first).is_some_and(|d|d<n))}
pub(crate) fn reset(l:&HostList){if active() && let Some(id)=list_id(&l.list){expire(|s|eq(&s.list,&id));}}
#[allow(clippy::too_many_arguments)]
pub(crate) fn publish(s:&State,l:&HostList,h:&crate::descriptor::host::HostHeap,title_heap:usize,i:u32,b:&ID3D12Resource,gpu:u64,dst:*mut u8,bytes:usize){
 if !matches!(bytes,208|480) || !on() || !s.sr_collect || !l.native_frame_cpu_lane() || s.tables_gone || s.recording==0 || dst.is_null() || !s.host_heaps_set
    || s.host_heaps!=s.heaps || s.sr_heap!=Some((title_heap,h.heap.as_raw() as usize))
    || !s.dynamic.iter().any(|&(k,a,n)|k==title_heap && i.checked_sub(a).is_some_and(|x|x<n)){return}
 let (hd,d,base)=unsafe{(h.heap.GetDesc(),b.GetDesc(),b.GetGPUVirtualAddress())};
 if hd.Type!=D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV || (hd.Flags.0&D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE.0)==0 || i>=hd.NumDescriptors || i<h.count()
  || d.Dimension!=D3D12_RESOURCE_DIMENSION_BUFFER || !gpu.is_multiple_of(256) || base==0 || !gpu.checked_sub(base).and_then(|v|v.checked_add(if bytes==208{256}else{512})).is_some_and(|end|end<=d.Width){return}
 let Some(list)=list_id(&l.list)else{return};let mut g=BOOK.lock().unwrap_or_else(|x|x.into_inner());if g.len()>=64{return}
 let (w,mask)=bit(h.heap.as_raw() as usize,i);HINT[w].fetch_or(mask,Release);
 g.push(Slot{list,native_heap:h.heap.as_raw() as usize,title_heap,index:i,epoch:s.recording,generation:NEXT.fetch_add(1,Relaxed),
  backing:b.as_raw() as usize,gpu,dst:dst as usize,bytes,units:None,choice:None,armed:false,nfill:0,pose:None,life:Arc::new(Life(Mutex::new(Status::New)))});ACTIVE.store(true,Release)
}
/// Attach once at the exact native bind. The scheduler keeps this in its unexecuted job.
/// A list object, not a guessed frame number, remains pinned through handover.
pub(crate) struct Handle{history:Option<(u64,Arc<Life>)>,site:calibration::Site,list:ListId,fill_generation:u64,bind:u64,motion:MotionId,extent:[u32;2],life:Arc<Life>,df11_pinned:bool}
pub(crate) fn attach(s:&State,l:&HostList,p:&HostPipeline,groups:[u32;3])->Result<Handle,&'static str>{
 if !on(){return Err("camera_gate_off")}
  if !l.native_frame_cpu_lane(){return Err("not_ordinary_cpu_lane")}
 let bound=s.native_taa_prepared(l,p,groups).ok_or("native_taa_triplet_not_prepared")?;
 let stage=p.stages.first().ok_or("missing_stage")?;let t=stage.translated();
 let mv=&bound.inputs.motion;let desc=unsafe{mv.copy.texture.GetDesc()};let v=&mv.srv;
 if v.ViewDimension!=D3D12_SRV_DIMENSION_TEXTURE2D || v.Shader4ComponentMapping!=D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING ||
 desc.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D || desc.DepthOrArraySize!=1 || desc.MipLevels!=1 ||
 desc.SampleDesc.Count!=1 || desc.SampleDesc.Quality!=0 || desc.Width!=u64::from(bound.grid_extent[0]) || desc.Height!=bound.grid_extent[1]{return Err("motion_view_mapping_or_shape")}
 let view=unsafe{v.Anonymous.Texture2D};if view.PlaneSlice!=0 || view.MostDetailedMip!=0 ||
 !matches!(view.MipLevels,1|u32::MAX) || view.ResourceMinLODClamp!=0.{return Err("motion_subresource")}
 let site=calibration::Site{taa:stage.shader.full_hash,view_fmt:v.Format.0,storage_fmt:desc.Format.0,extent:bound.grid_extent};
 let mut cb=t.used.iter().filter(|v|v.kind==ResourceType::Cbv && v.lower_bound==0);let v=cb.next().ok_or("no_b0")?;
 if cb.next().is_some() || v.root!=RootType::Table || v.slot!=1 || v.table_offset_dwords!=168 || v.stride!=0{return Err("b0_not_exact_table_entry")}
 let i=bound.inputs.base_index.checked_add(21).ok_or("b0_slot_overflow")?;let list=list_id(&l.list).ok_or("no_list_identity")?;
 // known_aux requires this same PSO/root and successful creation of both
 // private helpers, including the byte-exact native host DXIL/ABI check.
 let df11_pinned=groups==[320,180,1] && site.extent==[2560,1440] &&
    crate::streamline::strict_router::director::bootstrap::known_aux(p)==Some(site.taa);
 let mut g=BOOK.lock().unwrap_or_else(|x|x.into_inner());
 let history=if df11_pinned && crate::streamline::temporal_build_is_bound() {
  let mut b18=t.used.iter().filter(|u|u.kind==ResourceType::Cbv && u.lower_bound==18);
  let typed=b18.next().is_some_and(|u|u.root==RootType::Table && u.slot==1 && u.table_offset_dwords==176 && u.stride==0) && b18.next().is_none();
  let j=bound.inputs.base_index.checked_add(22);
  let mut slots=g.iter_mut().filter(|s|typed && s.bytes==208 && eq(&s.list,&list) && s.epoch==bound.inputs.recording && Some(s.index)==j && s.native_heap==bound.inputs.heap_id);
  let first=slots.next();let multiple=slots.next().is_some();
  match first{Some(row) if !multiple && !row.armed=>{row.armed=true;Some((row.generation,row.life.clone()))},Some(row)=>{*row.life.0.lock().map_err(|_|"slot_lock")?=Status::Invalid;None},None=>None}
 }else{None};
 let mut found=g.iter_mut().filter(|s|s.bytes==480 && eq(&s.list,&list) && s.epoch==bound.inputs.recording && s.index==i && s.native_heap==bound.inputs.heap_id);
 let a=found.next().ok_or("no_live_b0_generation_for_this_recording_slot_heap")?;if found.next().is_some() || a.armed{*a.life.0.lock().map_err(|_|"slot_lock")?=Status::Invalid;return Err("ambiguous_or_reused_b0_generation")}a.armed=true;
 Ok(Handle{history,site,list,fill_generation:a.generation,bind:bound.bind_id,motion:MotionId{copy:bound.inputs.motion.copy.serial,generation:bound.inputs.motion.generation,slot:bound.inputs.motion.slot},
  extent:bound.grid_extent,life:a.life.clone(),df11_pinned})
}
#[expect(clippy::too_many_arguments, reason = "the slot-fill hook passes the complete heap, descriptor, backing, and copy identity")]
pub(crate) fn filled(l:&HostList,h:usize,i:u32,b:&ID3D12Resource,gpu:u64,dst:usize,n:usize,complete:bool){
 if !active() || !matches!(n,208|480){return}let Some(id)=list_id(&l.list)else{return};
 let mut g=BOOK.lock().unwrap_or_else(|x|x.into_inner());
 for s in g.iter_mut().filter(|s|s.armed && s.bytes==n && eq(&s.list,&id)&&s.title_heap==h&&s.index==i){
  s.nfill=s.nfill.saturating_add(1);
  if !complete || s.nfill!=1 || s.dst!=dst || s.gpu!=gpu || s.backing!=b.as_raw() as usize{*s.life.0.lock().unwrap_or_else(|x|x.into_inner())=Status::Invalid;s.pose=None;continue}
  if !s.life.0.lock().ok().is_some_and(|x|matches!(*x,Status::New)){continue}
  // SAFETY: exactly the list-owned scratch destination of the original successful full
  // 480B SlotFill. The original allocator and COM resource are still alive on this call.
  // Decode only camera fields, never read the source, padding or a neighboring allocation.
  let bytes=unsafe{std::slice::from_raw_parts(dst as *const u8,n)};
  if n==208{s.units=history_units::Units::filled(bytes);s.choice=effective_history::decode(bytes)}else{s.pose=math::decode(bytes)}
 }
}
#[derive(Clone)] struct HistoryReceipt{generation:u64,units:Option<history_units::Units>,choice:effective_history::Choice,life:Arc<Life>}
impl HistoryReceipt{
 fn take(self)->Option<Self>{{
    let mut v=self.life.0.lock().ok()?;if !matches!(*v,Status::New){return None}*v=Status::Taken;
 }Some(self)}
 fn usable(&self,q:Option<usize>)->bool{
   self.generation!=0 && self.choice==effective_history::Choice::Parity && self.life.0.lock().ok().is_some_and(|v|match(q,&*v){
      (None,Status::Taken)=>true,(Some(id),Status::Sent(a))=>a.identity==id,_=>false})
 }
}
#[must_use] pub(crate) struct Sample{history:Option<HistoryReceipt>,site:calibration::Site,pose:math::Pose,life:Arc<Life>,motion:MotionId,extent:[u32;2],bind:u64,fill_generation:u64,df11_pinned:bool}
impl Sample{
 pub(crate) fn original_image_identity(&self)->(MotionId,u64,u64,calibration::Site){(self.motion,self.bind,self.fill_generation,self.site)}
}
impl Handle{
 pub(crate) fn collector_identity(&self)->(MotionId,u64,u64,calibration::Site){(self.motion,self.bind,self.fill_generation,self.site)}
 // A reset can reuse this COM list while an older director row still owns an expired handle.
 // Identity alone is not a recording. Check the original slot generation plus its revocable life.
 pub(crate) fn live_reference_generation(&self)->bool{
  let Ok(g)=BOOK.lock()else{return false};
  g.iter().any(|s|s.armed && s.generation==self.fill_generation && eq(&s.list,&self.list)
   && Arc::ptr_eq(&s.life,&self.life) && s.life.0.lock().ok().is_some_and(|st|matches!(*st,Status::New)))
 }
 /// After all deferred fills, under the actual queue submission lock, BEFORE ExecuteCommandLists.
 /// Refuse repeats anywhere in that original submission; don't supply a one-list surrogate.
 pub(crate) fn take(self,lists:&[Option<ID3D12CommandList>],index:usize)->Result<Sample,&'static str>{
  let intersect=|v:&ID3D12CommandList|raw(v)==Some(self.list.identity);
  if !lists.get(index).and_then(Option::as_ref).is_some_and(intersect){return Err("wrong_submission_slot")}
  if lists.iter().flatten().filter(|v|intersect(v)).take(2).count()!=1{return Err("repeated_list_in_submission")}
  let mut g=BOOK.lock().map_err(|_|"slot_book_lock")?;let slot=g.iter().position(|s|s.generation==self.fill_generation && eq(&s.list,&self.list) && Arc::ptr_eq(&s.life,&self.life)).ok_or("expired_fill_generation")?;
  let history=self.exact_history(&g,&g[slot]);let s=&mut g[slot];
  let mut status=self.life.0.lock().map_err(|_|"slot_lock")?;if !matches!(*status,Status::New){return Err("revoked_or_consumed_generation")}
  if s.nfill!=1{return Err("not_exactly_one_completed_b0_fill")}
  let pose=s.pose.take().ok_or("full_b0_failed_camera_decode")?;*status=Status::Taken;drop(status);
  Ok(Sample{history:history.and_then(HistoryReceipt::take),site:self.site,pose,life:self.life,motion:self.motion,extent:self.extent,bind:self.bind,fill_generation:self.fill_generation,df11_pinned:self.df11_pinned})
 }
}
/// Positive acknowledgement only from immediately AFTER the real Execute. Not GPU completion.
pub(crate) fn sent(q:&ID3D12CommandQueue,lists:&[Option<ID3D12CommandList>]){
 if !active(){return}let Some(qid)=queue_id(q)else{expire(|_|true);return};
 let mut g=BOOK.lock().unwrap_or_else(|x|x.into_inner());
 for l in lists.iter().flatten(){let Some(id)=list_id(l)else{continue};
  if !g.iter().any(|s|eq(&s.list,&id)){continue}
  let unique=lists.iter().flatten().filter(|v|raw(*v)==Some(id.identity)).take(2).count()==1;
  g.retain(|s|{if !eq(&s.list,&id){return true}let mut st=s.life.0.lock().unwrap_or_else(|x|x.into_inner());
   *st=if unique && matches!(*st,Status::Taken){Status::Sent(qid.clone())}else{Status::Invalid};false});
 }if g.is_empty(){for bits in &HINT{bits.store(0,Release)}} ACTIVE.store(!g.is_empty(),Release)
}
pub(crate) struct Ready{content:Option<(u64,u64)>,lease:Option<calibration::Lease>,pub constants:abi::Constants,stamp:Stamp,bind:u64,fill_generation:u64,world:u64,origin:[f64;3],evidence:u64}
/// No GPU handle or SDK pointer; a revocable CPU guard may outlive the submitting thread until the true DXGI base ack.
pub(crate) struct CommitProof{content:Option<(u64,u64)>,lease:Option<calibration::Lease>,stamp:Stamp,bind:u64,fill_generation:u64,world:u64,origin:[f64;3],evidence:u64}
impl Ready{pub(crate) fn commit_proof(&self)->CommitProof{CommitProof{content:self.content,lease:self.lease.clone(),stamp:self.stamp,bind:self.bind,fill_generation:self.fill_generation,world:self.world,origin:self.origin,evidence:self.evidence}}}
impl Ready{
 /// Recheck at late recording AND under submission serialization immediately before handover.
 pub(crate) fn still_valid(&self,s:&Sample)->bool{
    (!s.df11_pinned || s.history.as_ref().is_some_and(|r|r.usable(None))) && self.lease.as_ref().is_none_or(calibration::Lease::live) && self.fill_generation==s.fill_generation && self.bind==s.bind && s.life.0.lock().ok().is_some_and(|p|matches!(*p,Status::Taken))
 }
}
struct Prior{bound_units:Option<history_units::Units>,content:Option<(u64,u64)>,site:calibration::Site,stamp:Stamp,queue:QueueId,pose:math::Pose,extent:[u32;2],world:Option<(u64,[f64;3],u64)>,df11_pinned:bool}
#[derive(Default)]
pub(crate) struct Chain{prior:Option<Prior>}
impl Chain {
 #[cfg(feature="diagnostics")]
 pub(crate) fn origin_trial(&self,s:&Sample,st:Stamp,q:&ID3D12CommandQueue)->Option<OriginTrial>{
    // Reuse the pair validator, including its viewport/queue/sequence/site checks.
    if self.pair_checked(s,st,q,false).err()!=Some("previous_world_origin_translation_differs"){return None}
    let p=self.prior.as_ref()?;
    if !s.df11_pinned || !p.df11_pinned || math::encoded_continuity(&p.pose,&s.pose,true).is_err(){return None}
    let (anchor,direction)=math::origin_motion(&p.pose,&s.pose)?;
    Some(OriginTrial{previous:p.stamp,models:math::diagnostic_origins(&p.pose,&s.pose)?,anchor,direction})
 }
 pub(crate) fn reset(&mut self){self.prior=None;}
 fn pair(&self,s:&Sample,st:Stamp,q:&ID3D12CommandQueue)->Option<calibration::Pair>{
  self.pair_checked(s,st,q,false).ok()
 }
 fn pair_checked(&self,s:&Sample,st:Stamp,q:&ID3D12CommandQueue,native_reference:bool)->Result<calibration::Pair,&'static str>{
  let p=self.prior.as_ref().ok_or("no_prior_committed_camera")?;let qi=queue_id(q).ok_or("invalid_direct_queue")?.identity;
  if st.viewport==0 || st.history_epoch==0 || st.viewport!=p.stamp.viewport || st.history_epoch!=p.stamp.history_epoch{return Err("camera_viewport_epoch_changed")}
  if qi!=p.queue.identity{return Err("camera_queue_changed")}
  if p.stamp.sequence.checked_add(1)!=Some(st.sequence){return Err("camera_sequence_gap")}
  if p.site!=s.site || p.extent!=s.extent{return Err("camera_site_or_extent_changed")}
  // Validate the measured native encoding only on original submitted frames.
  // This is not itself proof of the transform to supply to the SDK.
  let df11_reverse=native_reference && s.df11_pinned && p.df11_pinned;
  math::encoded_continuity(&p.pose,&s.pose,df11_reverse)?;
  let lens=|l:&math::Lens|[l.near,l.far,l.vertical_fov,l.aspect].map(f64::to_bits);
  Ok(calibration::Pair{
       #[cfg(feature="diagnostics")]
       static_map:crate::draw::native_trace::admission_sample(st.sequence).and_then(|_|math::reference_raster_map(&p.pose,&s.pose,df11_reverse)),
       #[cfg(feature="diagnostics")]
       projected_sample_px:crate::draw::native_trace::admission_sample(st.sequence).and_then(|_|
           Some([math::projected_phase(&p.pose,s.extent)?,math::projected_phase(&s.pose,s.extent)?])),
       fixed_pose:math::fixed_pose(&p.pose,&s.pose),lenses:[lens(&p.pose.lens),lens(&s.pose.lens)],previous:p.stamp,current:st,motion:s.motion,site:s.site,bind:s.bind,fill:s.fill_generation,queue:qi,
       raster:[math::raster(&p.pose,s.extent),math::raster(&s.pose,s.extent)]})
 }
 /// Produce only for a *real* original submission and call the observer only after commit_proof succeeds.
 pub(crate) fn original_pair(&self,s:&Sample,st:Stamp,q:&ID3D12CommandQueue)->Option<calibration::Pair>{
   if !s.life.0.lock().ok().is_some_and(|v|matches!(&*v,Status::Sent(sent) if Some(sent.identity)==raw(q))){return None}
   let pair=self.pair_checked(s,st,q,true);
   #[cfg(feature="diagnostics")]
   if let Err(why)=&pair && crate::draw::native_trace::admission_sample(st.sequence).is_some(){
     if *why=="previous_world_origin_translation_differs" && let Some(prior)=&self.prior {
       let h=math::origin_residuals(&prior.pose,&s.pose);
       tracing::info!(target:"victory_gpu::streamline",frame=st.sequence,previous=prior.stamp.sequence,
         world_travel=h.world_travel,embedded_length=h.embedded_length,previous_basis=h.previous_basis,
         reversed_previous_basis=h.reversed_previous_basis,current_basis=h.current_basis,previous_transpose=h.previous_transpose,
         tolerance_per_axis=h.tolerance_per_axis,"NTAA_ORIGIN_RESIDUAL rejected moving camera; no alternate admitted");
     }
     tracing::info!(target:"victory_gpu::streamline",frame=st.sequence,previous=self.prior.as_ref().map(|p|p.stamp.sequence),reason=*why,"NTAA_CAMERA_PAIR");
   }
   pair.ok()
 }
 /// The stamp must originate with the renderer's primary-view/base-present authority, not
 /// an estimated display frame, list epoch or our generation. No previous sample => warmup.
  pub(crate) fn prepare_native_source(&self,s:&Sample,stamp:Stamp,q:&ID3D12CommandQueue,key:crate::draw::native_sr_direct::late::Key)->Result<Ready,&'static str>{
  if !s.life.0.lock().is_ok_and(|r|matches!(*r,Status::Taken)){return Err("native_camera_binding_not_current")}
  self.native_source_constants(s,stamp,q,key,None)
 }
 pub(crate) fn prepare_native_fg(&self,s:&Sample,stamp:Stamp,q:&ID3D12CommandQueue,key:crate::draw::native_sr_direct::late::Key)->Result<Ready,&'static str>{
  let queue=queue_id(q).ok_or("invalid_direct_queue")?.identity;
  if !s.life.0.lock().is_ok_and(|r|matches!(&*r,Status::Sent(actual) if actual.identity==queue)){
   return Err("native_fg_camera_not_sent_on_this_queue");
  }
  self.native_source_constants(s,stamp,q,key,Some(queue))
 }
 fn native_source_constants(&self,s:&Sample,stamp:Stamp,q:&ID3D12CommandQueue,key:crate::draw::native_sr_direct::late::Key,sent_on:Option<usize>)->Result<Ready,&'static str>{
  let p=self.prior.as_ref().ok_or("no_native_camera_predecessor")?;
  if !s.df11_pinned||!p.df11_pinned||key.frame!=stamp.sequence||key.issue==0||key.recording==0||key.parent==0{return Err("native_camera_binding_not_current")}
  self.pair_checked(s,stamp,q,true)?;
  let now=s.history.as_ref().filter(|r|r.usable(sent_on)).and_then(|h|h.units).ok_or("no_current_native_phase")?;
  let old=p.bound_units.ok_or("no_previous_native_phase")?;
  let uv=[1./2560.,1./1440.];
  now.normalized(uv).zip(old.normalized(uv)).ok_or("mvec_units_changed")?;
  let phase=old.raster_phase().zip(now.raster_phase()).map(|(a,b)|[a,b]).ok_or("unusable_native_phase")?;
  let anchor=match p.world{
   Some((view,anchor,epoch)) if view==stamp.viewport&&epoch==stamp.history_epoch=>anchor,
   Some(_)=>return Err("source_camera_world_changed"),
   None=>math::native_anchor(&p.pose),
  };
  if !anchor.iter().all(|v|v.is_finite()){return Err("non_finite_camera_origin")}
  // Preserve the actual selected field. Neighbor selection alone is not proof
  // of NGX's depth-dilation contract, so leave that operation with the SDK.
  let values=math::ConventionValues{world_origin:[0.;3],mvec_scale:uv,invalid_mv:f32::MAX,dilated:false,jittered:false};
  let constants=math::native_common_phase_constants(&p.pose,&s.pose,s.extent,&values,phase,p.world.is_none(),anchor)
      .ok_or("native_motion_phase_or_projection_changed")?;
  Ok(Ready{content:Some((stamp.viewport,key.issue)),lease:None,constants,stamp,bind:s.bind,
      fill_generation:s.fill_generation,world:stamp.viewport,origin:anchor,evidence:stamp.history_epoch})
 }
 pub(crate) fn prepare(&self,s:&Sample,stamp:Stamp,q:&ID3D12CommandQueue,provider:&dyn ConventionProvider)->Option<Ready>{
  let p=self.prior.as_ref()?;
  if !matches!(*s.life.0.lock().ok()?,Status::Taken) || (s.df11_pinned && !s.history.as_ref().is_some_and(|r|r.usable(None))){return None}
  // A native pair identifies what was physically bound. It is NOT by itself
  // authority to select a coordinate convention for SDK camera constants.
  if let Ok(pair)=self.pair_checked(s,stamp,q,true) && let Some(mut r)=provider.receipt(pair){
    let phase=if r.selected_field {
     if !s.df11_pinned || !p.df11_pinned{return None}
     let units=s.history.as_ref()?.units?;r.values.mvec_scale=units.normalized(r.values.mvec_scale)?;
     // Both normal 208-byte fills belong to this validated camera pair; previous
     // is captured only on its acknowledged native submit. The selected SDK
     // path checks projection/embedded history against both phases separately.
     let actual=units.raster_phase()?;
     if (0..2).any(|i|!r.jitter[i].is_finite() || (actual[i]-r.jitter[i]).abs()>0.001){return None}
     Some([p.bound_units?.raster_phase()?,actual])
    }else{None};
    let ev=(r.world,r.values.world_origin,r.id);
    if !r.lease.live() || p.content.is_some_and(|(c,g)|c==r.content.0 && g>=r.content.1) || p.world.is_some_and(|(w,o,_)|w!=ev.0 || o!=ev.1){return None}
    let constants=if let Some(phase)=phase {
        math::selected_constants(&p.pose,&s.pose,s.extent,&r.values,phase,p.world!=Some(ev),r.embedded_anchor)?
    }else if let Some(anchor)=r.embedded_anchor{
        if !s.df11_pinned || !p.df11_pinned{return None}
        math::embedded_constants(&p.pose,&s.pose,s.extent,&r.values,r.jitter,p.world!=Some(ev),anchor)?
    }else{math::constants_from_values(&p.pose,&s.pose,s.extent,&r.values,r.jitter,p.world!=Some(ev))?};
    return Some(Ready{content:Some(r.content),lease:Some(r.lease),constants,stamp,bind:s.bind,fill_generation:s.fill_generation,world:ev.0,origin:ev.1,evidence:ev.2})
  }
  self.pair(s,stamp,q)?;
  let c=provider.evidence(p.stamp,stamp,s.motion,s.extent)?;
  if c.current!=stamp || c.previous!=p.stamp || c.motion!=s.motion || c.extent!=s.extent{return None}
  let ev=(c.world_space_id,c.world_origin,c.evidence_id);
  // A world-origin change requires a new warmup, not a silently reused pose.
  if p.world.is_some_and(|(w,o,_)|w!=ev.0 || o!=ev.1){return None}
  let constants=math::constants(&p.pose,&s.pose,s.extent,&c,p.world!=Some(ev))?;
  Some(Ready{content:None,lease:None,constants,stamp,bind:s.bind,fill_generation:s.fill_generation,world:ev.0,origin:ev.1,evidence:ev.2})
 }
 /// Actual base-present association must now be known; the native list was sent on q.
 /// Pass evaluated only after the corresponding SDK evaluation was recorded AND submitted.
 /// Otherwise keep the observed camera solely as the next warmup; never reuse old ABI data.
 pub(crate) fn commit_proof(&mut self,s:Sample,stamp:Stamp,q:&ID3D12CommandQueue,evaluated:Option<&CommitProof>)->bool{
  let Some(qid)=queue_id(q)else{self.reset();return false};
  if (evaluated.is_some() && s.df11_pinned && !s.history.as_ref().is_some_and(|r|r.usable(Some(qid.identity)))) || stamp.viewport==0 || stamp.history_epoch==0 || !s.life.0.lock().ok().is_some_and(|r|matches!(&*r,Status::Sent(actual) if actual.identity==qid.identity))
   || evaluated.is_some_and(|e|e.lease.as_ref().is_some_and(|l|!l.live()) || e.stamp!=stamp || e.bind!=s.bind || e.fill_generation!=s.fill_generation)
   || self.prior.as_ref().is_some_and(|p|p.stamp.viewport==stamp.viewport && p.stamp.history_epoch==stamp.history_epoch && p.stamp.sequence>=stamp.sequence){self.reset();return false}
  let bound_units=s.history.as_ref().filter(|h|h.usable(Some(qid.identity))).and_then(|h|h.units);
  self.prior=Some(Prior{bound_units,content:evaluated.and_then(|e|e.content),site:s.site,stamp,queue:qid,pose:s.pose,extent:s.extent,world:evaluated.map(|e|(e.world,e.origin,e.evidence)),df11_pinned:s.df11_pinned});true
 }
}

#[cfg(test)]
#[test]fn r14aa_history_lifetime_cannot_survive_rebind_or_author_reset(){
 let g=|choice|HistoryReceipt{generation:4,units:None,choice,life:Arc::new(Life(Mutex::new(Status::New)))};
 let h=g(effective_history::Choice::Parity);assert!(!h.usable(None));let copy=h.clone();
 let taken=h.take().unwrap();assert!(taken.usable(None));assert!(copy.take().is_none());assert!(!taken.usable(Some(1)));
 *taken.life.0.lock().unwrap()=Status::Invalid;assert!(!taken.usable(None));
 let h=g(effective_history::Choice::Current).take().unwrap();assert!(!h.usable(None));
}
