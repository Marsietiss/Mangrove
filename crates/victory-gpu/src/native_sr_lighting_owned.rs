//! Trust boundary for the strict host renderer. A real already-completed write
//! may supply the scale only to the scene that reads that exact encoder range.
use super::*;
use crate::streamline::native_sr::{Backing,View};
use windows::core::IUnknown;

#[derive(Clone,Copy,PartialEq,Eq,Debug)]pub(crate) enum Interpretation{
 VerifiedSdkAuto,
 #[expect(dead_code, reason = "no independently calibrated host-exposure provider is registered")]
 KnownHostExposure, // actual current-frame CPU-side exposure, NOT a GPU readback
 #[cfg_attr(not(test), expect(dead_code, reason = "the independent raw exposure authority has no registered provider"))]
 T90{byte:u8,reciprocal:bool}, // only after independently calibrated exposure, NOT preExposure
}
#[derive(Clone,Copy,PartialEq,Eq)]pub(crate) enum SceneDomain{
 LinearHdrBeforeNativeTemporalAndTonemap,
 #[cfg_attr(not(test), expect(dead_code, reason = "negative fixture for providers without scene-domain evidence"))]
 Unknown,
}
#[derive(Clone,Copy)]pub(crate) struct Domain{
 pub scene:SceneDomain,
 pub scene_radiometry:[u8;32],pub independent_reference:[u8;32],pub heldout_validation:[u8;32],
 pub interpretation:Interpretation,
}
impl Domain{fn ok(&self)->bool{let h=[self.scene_radiometry,self.independent_reference,self.heldout_validation];self.scene==SceneDomain::LinearHdrBeforeNativeTemporalAndTonemap&&h.iter().all(|x|*x!=[0;32])
 && h[0]!=h[1]&&h[1]!=h[2]&&h[2]!=h[0]&& !matches!(self.interpretation,Interpretation::T90{byte,..} if !matches!(byte,0|4))}}
#[derive(Clone)]pub(crate) enum PreExposure{
 // Separately established source-domain convention, *not* absence of a value.
 #[cfg_attr(not(test), expect(dead_code, reason = "no registered provider certifies an unscaled scene domain"))]
 ProvenUnscaled{authority:[u8;32]},
 // Actual contemporaneous authoritative producer frame value after ordinary CPU fills.
 #[cfg_attr(not(test), expect(dead_code, reason = "no registered provider supplies an authoritative per-frame CPU value"))]
 HostFrame{key:Key,stamp:cam::Stamp,generation:u64,value:f32,authority:[u8;32]},
 // Only an independently authenticated scene provider can elect this ABI route.
 // The tag identifies its original color storage contract, not a captured value.
 NativeEncoder{key:Key,stamp:cam::Stamp,generation:u64,
   binding:crate::draw::native_sr_encoder::NativeReadBinding,authority:[u8;32]},
}
fn pre(p:PreExposure,key:Key,stamp:cam::Stamp,source_generation:u64)->Option<f32>{match p{
 PreExposure::ProvenUnscaled{authority} if authority!=[0;32]=>Some(1.),
 PreExposure::HostFrame{key:k,stamp:s,generation:g,value,authority} if authority!=[0;32]&&k==key&&s==stamp&&g==source_generation&&value.is_finite()&&value>0.=>Some(value),
 _=>None}}
/// The authority that published current immutable input resources. A changed generation
/// invalidates before submission. Same-frame GPU inputs must remain immutable through retirement.
pub(crate) trait Lease:Send+Sync{fn current(&self,generation:u64)->bool;}
pub(crate) struct Identity{
 pub key:Key,pub stamp:cam::Stamp,pub generation:u64,
 pub scene:ID3D12Resource,pub scene_descriptor_generation:u64,
 pub prefix:ID3D12GraphicsCommandList,pub queue:ID3D12CommandQueue,pub lease:Arc<dyn Lease>,
}
/// Writes the freshly allocated one-pixel R32_FLOAT UAV on the empty SDK sidecar. Safe providers
/// pin all read resources before recording, use prerequisite writes in the exact earlier prefix
/// (or a genuinely immutable private producer copy) on this queue, and never wait or map GPU input.
/// dst is exclusively writable here and remains in UAV state on return. No native bindings on the
/// sidecar are needed after this callback; the SDK records its own commands next.
pub(crate) trait PixelWriter:Send+Sync{
 fn write(&self,identity:&Identity,side:&HostList,dst:&ID3D12Resource,how:Interpretation)->Result<Pins,String>;
}
/// All non-destination GPU resources used by a writer (including heap/PSO/upload if used).
/// The callback must list-keep them before recording. The owner takes these through the real fence as well.
#[derive(Clone)]pub(crate) enum Pin{
 Resource(ID3D12Resource),
 #[expect(dead_code, reason = "retains the unregistered GPU writer's descriptor heap through the fence")]
 Heap(ID3D12DescriptorHeap),
 #[expect(dead_code, reason = "retains the unregistered GPU writer's placed allocation through the fence")]
 Allocation(ID3D12Heap),
 #[expect(dead_code, reason = "retains the unregistered GPU writer's root signature through the fence")]
 Root(ID3D12RootSignature),
 #[expect(dead_code, reason = "retains the unregistered GPU writer's pipeline through the fence")]
 Pipeline(ID3D12PipelineState),
}
impl Pin{fn keep(&self,l:&HostList){match self{Self::Resource(x)=>l.keep(x),Self::Heap(x)=>l.keep(x),Self::Allocation(x)=>l.keep(x),Self::Root(x)=>l.keep(x),Self::Pipeline(x)=>l.keep(x)}}}
pub(crate) struct Pins(pub Vec<Pin>);
pub(crate) enum Payload{
 Auto,
 #[expect(dead_code, reason = "no independently calibrated host-exposure provider is registered")]
 HostValue(f32),
 #[expect(dead_code, reason = "no independently calibrated GPU exposure writer is registered")]
 Gpu(Arc<dyn PixelWriter>),
}
pub(crate) struct Measurement{pub id:Identity,pub proof:Domain,pub pre:PreExposure,pub payload:Payload}
pub(crate) struct Request<'a>{pub key:Key,pub stamp:cam::Stamp,pub prefix:&'a HostList,pub queue:&'a ID3D12CommandQueue}
pub(crate) struct Prefix<'a>{pub key:Key,pub stamp:cam::Stamp,pub state:&'a State,pub list:&'a HostList,
 #[expect(dead_code, reason = "passed to an independent provider to verify the original pipeline identity")]
 pub pso:&'a HostPipeline,
 pub groups:[u32;3],
 #[expect(dead_code, reason = "passed to an independent provider to verify the original scene resource identity")]
 pub scene:&'a ID3D12Resource,
 pub scene_generation:u64}
impl Prefix<'_>{
 #[expect(dead_code, reason = "reserved for an independent scene provider; the live native route acquires its own binding")]
 pub(crate) fn native_encoder(&self,generation:u64,authority:[u8;32])->Option<PreExposure>{
   if generation==0||authority==[0;32]||self.groups!=[320,180,1]||self.key.frame!=self.stamp.sequence||
      self.key.recording==0||self.scene_generation==0{return None}
   let binding=crate::draw::native_sr_encoder::bound_scale(self.state,self.list,self.key.frame,self.key.recording)?;
   Some(PreExposure::NativeEncoder{key:self.key,stamp:self.stamp,generation,binding,authority})
 }
}
pub(crate) trait Provider:Send+Sync{
 /// On the actual prepared temporal site, before depth extraction/replay. Register the true
 /// producer origin and immutable input lease; do not substitute a previously retired sample.
 /// Any ancillary recording must preserve the native list state and pin its owners.
 fn prefix(&self,binding:Prefix<'_>)->Result<(),String>;
 /// False unless the current viewport/history epoch qualifies. A false answer keeps native warmup.
 fn calibrated_for(&self,stamp:cam::Stamp)->bool;
 /// The returned identity is stamped at the true producer, not assigned to cached data on lookup.
 fn measure(&self,input:Request<'_>)->Result<Measurement,String>;
}
struct Checked {
 id:Identity,payload:Payload,interpretation:Interpretation,
 encoder:Option<crate::draw::native_sr_encoder::NativeReadBinding>,
}
pub(crate) struct Owned{m:Arc<Checked>,pre:f32,output:Option<ID3D12Resource>,side:Option<ID3D12GraphicsCommandList>,pins:Vec<Pin>,attempted:bool}
impl Lease for crate::draw::native_sr_direct::late::NativeScene {
 fn current(&self,generation:u64)->bool{generation!=0&&generation==self.color().generation&&self.current()}
}
impl Owned{
 fn checked(m:Checked,pre:f32)->Self{
  Self{m:Arc::new(m),pre,output:None,side:None,pins:Vec::new(),attempted:false}
 }
 /// Strict native adapter: scene identity was minted in `prepared_gap`, not
 /// reconstructed from a previous frame or supplied by an external override.
 pub(super) fn from_native(scene:Arc<crate::draw::native_sr_direct::late::NativeScene>,r:Request<'_>)->Result<Self,String>{
  let key=r.key;let stamp=r.stamp;
  if stamp.sequence!=key.frame||stamp.viewport==0||stamp.history_epoch==0||key!=scene.key||
     key.recording==0||key.issue==0||!r.prefix.list.cast::<IUnknown>().is_ok_and(|v|v.as_raw()as usize==key.parent)||
     !scene.current(){return Err("wrong native HDR scene and original prefix".into())}
  let color=scene.color();let generation=color.generation;
  if generation==0||color.exact_extent()!=Some([2560,1440])||color.srv.Format!=DXGI_FORMAT_R16G16B16A16_FLOAT{
     return Err("not the native HDR T129 descriptor".into())
  }
  let binding=scene.binding.clone();
  let pre=binding.acquire(r.prefix,key.frame,key.recording,r.queue).ok_or("native HDR encoder not ready for this frame")?;
  let id=Identity{key,stamp,generation,scene:color.copy.texture.clone(),scene_descriptor_generation:generation,
      prefix:r.prefix.list.clone(),queue:r.queue.clone(),lease:scene};
  let m=Self::checked(Checked{id,payload:Payload::Auto,interpretation:Interpretation::VerifiedSdkAuto,encoder:Some(binding)},pre);
  if !m.current(){return Err("native HDR binding revoked during acquisition".into())}
  Ok(m)
 }
 pub(super) fn acquire(provider:&dyn Provider,r:Request<'_>)->Result<Self,String>{
  let key=r.key;let stamp=r.stamp;let queue=r.queue.clone();let prefix=r.prefix.list.clone();
  if !provider.calibrated_for(stamp)||key.frame==0||key.recording==0||key.issue==0||key.frame!=stamp.sequence||
      prefix.cast::<IUnknown>().map_err(|_|"no prefix identity")?.as_raw()as usize!=key.parent{return Err("unqualified lighting request".into())}
  let prefix_host=r.prefix;
  let m=provider.measure(r)?;let id=&m.id;
  if id.key!=key||id.stamp!=stamp||id.queue!=queue||id.prefix!=prefix||id.generation==0||
     !id.lease.current(id.generation)||!m.proof.ok(){return Err("stale or unaudited lighting".into())}
  let pre=match &m.pre{
   PreExposure::NativeEncoder{key:k,stamp:st,generation,binding,authority}=>{
      if *k!=key||*st!=stamp||*generation!=id.generation||*authority!=m.proof.scene_radiometry{return Err("mismatched encoder scene contract".into())}
      binding.acquire(prefix_host,key.frame,key.recording,&queue)
   }
   _=>pre(m.pre.clone(),key,stamp,id.generation),
  }.ok_or("CPU preExposure unknown for this frame")?;
  match (&m.payload,m.proof.interpretation){
   (Payload::Auto,Interpretation::VerifiedSdkAuto)|(Payload::Gpu(_),Interpretation::T90{..})=>{},
   (Payload::HostValue(v),Interpretation::KnownHostExposure) if v.is_finite()&&*v>0.=>{},
   _=>return Err("exposure source disagrees with calibrated interpretation".into()),
  }
  let encoder=match m.pre{PreExposure::NativeEncoder{binding,..}=>Some(binding),_=>None};
  Ok(Self::checked(Checked{id:m.id,payload:m.payload,interpretation:m.proof.interpretation,
      encoder},pre))
 }
 // These two builtin recorders only use private resources plus the one shared scene
 // read declared by Gap. An arbitrary GPU writer cannot run behind finalized preludes.
 pub(super) fn terminal_plan_known(&self)->bool{matches!(&self.m.payload,Payload::Auto|Payload::HostValue(_))}
 pub(super) fn scene_is(&self,g:&crate::draw::native_sr_direct::late::Gap)->bool{g.lighting_scene_is(&self.m.id.scene,self.m.id.scene_descriptor_generation)}
 pub(super) fn current(&self)->bool{
  if !self.m.id.lease.current(self.m.id.generation){return false}
  if let Some(binding)=&self.m.encoder{return binding.still_matches(&self.m.id.queue,self.pre)}
  true
 }
 pub(super) fn record<T>(&mut self,key:Key,l:&HostList,eval:impl FnOnce(Exposure<'_>,f32)->Result<T,String>)->Result<T,String>{
  if self.attempted||key!=self.m.id.key||!self.current()||unsafe{l.list.GetType()}!=D3D12_COMMAND_LIST_TYPE_DIRECT{return Err("lighting lost or repeated".into())}
  self.attempted=true;self.side=Some(l.list.clone());
  let dev=&crate::host::host().ok_or("missing host")?.device;
  let state=D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
  let initial=match &self.m.payload{
   Payload::Auto=>return eval(Exposure::VerifiedAuto,self.pre),
   Payload::HostValue(_)=>D3D12_RESOURCE_STATE_COPY_DEST,
   Payload::Gpu(_)=>D3D12_RESOURCE_STATE_UNORDERED_ACCESS};
  let d=D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_TEXTURE2D,Width:1,Height:1,DepthOrArraySize:1,MipLevels:1,
   SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Format:DXGI_FORMAT_R32_FLOAT,Layout:D3D12_TEXTURE_LAYOUT_UNKNOWN,
   Flags:if initial==D3D12_RESOURCE_STATE_UNORDERED_ACCESS{D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS}else{D3D12_RESOURCE_FLAG_NONE},..Default::default()};
  let heap=D3D12_HEAP_PROPERTIES{Type:D3D12_HEAP_TYPE_DEFAULT,..Default::default()};let mut dst:Option<ID3D12Resource>=None;
  unsafe{dev.CreateCommittedResource(&heap,D3D12_HEAP_FLAG_NONE,&d,initial,None,&mut dst)}.map_err(|e|e.to_string())?;
  let dst=dst.ok_or("no private exposure texture")?;l.keep(&dst);
  let pins=match &self.m.payload {
   Payload::Gpu(w)=>w.write(&self.m.id,l,&dst,self.m.interpretation)?.0,
   Payload::HostValue(v)=>vec![upload(l,&dst,*v)?],
   Payload::Auto=>unreachable!(),
  };
  if pins.is_empty()||pins.len()>12{return Err("missing or unbounded GPU input ownership; do not execute".into())}for pin in &pins{pin.keep(l)}self.pins=pins;
  if !self.current(){return Err("changed lighting during GPU preparation; do not execute".into())}
  unsafe{l.list.ResourceBarrier(&[crate::host::transition(&dst,initial,state)])};
  self.output=Some(dst);
  eval(Exposure::Texture(View{resource:self.output.as_ref().ok_or("lost exposure allocation")?,backing:Backing::DedicatedCommitted,
   origin:[0,0],extent:[1,1],subresource:0,format:DXGI_FORMAT_R32_FLOAT,state}),self.pre)
 }
 pub(super) fn arm(&self,k:Key,side:&HostList,q:&ID3D12CommandQueue,f:&ID3D12Fence,n:u64)->Result<(),String>{
  if self.m.id.key!=k||&self.m.id.queue!=q||self.side.as_ref()!=Some(&side.list)||!self.attempted||!self.current()||
     (!matches!(&self.m.payload,Payload::Auto)&&self.output.is_none()){return Err("invalid lighting before execute".into())}
  let done=unsafe{f.GetCompletedValue()};if n==0||done==u64::MAX||done>=n{return Err("unusable lighting fence".into())}
  let mut b=RETIRE.lock().map_err(|_|"lighting retirement poisoned")?;prune(&mut b)?;
  if b.len()>=12||b.iter().any(|x|x.k==k||(x.queue==*q&&x.fence==*f&&x.n>=n)){return Err("retirement full, duplicate or unordered lighting".into())}
  b.push(Flight{k,queue:q.clone(),fence:f.clone(),n,confirmed:false,_side:side.list.clone(),_owned:self.m.clone(),_texture:self.output.clone(),_pins:self.pins.clone()});Ok(())
 }
}
fn upload(l:&HostList,dst:&ID3D12Resource,v:f32)->Result<Pin,String>{
 let host=crate::host::host().ok_or("no upload device")?;
 let(b,p)=host.upload_buffer(256).ok_or("exposure upload allocation")?;if p.is_null(){return Err("exposure upload not mapped".into())}
 l.keep(&b);
 unsafe{p.cast::<f32>().write_unaligned(v);
  let src=D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::transmute_copy(&b),Type:D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
   Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{PlacedFootprint:D3D12_PLACED_SUBRESOURCE_FOOTPRINT{Offset:0,Footprint:D3D12_SUBRESOURCE_FOOTPRINT{
    Format:DXGI_FORMAT_R32_FLOAT,Width:1,Height:1,Depth:1,RowPitch:256}}}};
  let to=D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::transmute_copy(dst),Type:D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
   Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{SubresourceIndex:0}};
  l.list.CopyTextureRegion(&to,0,0,0,&src,None);
 }Ok(Pin::Resource(b))
}
// A slot is created BEFORE Execute, with all owners pinned. No callback failure or unknown
// post-Execute signal can then destruct/recycle them. Only successfully signalled/completed slots
// may retire. Unknown completion quarantines; fixed bound prevents an unbounded leak.
struct Flight{k:Key,queue:ID3D12CommandQueue,fence:ID3D12Fence,n:u64,confirmed:bool,
 _side:ID3D12GraphicsCommandList,_owned:Arc<Checked>,_texture:Option<ID3D12Resource>,_pins:Vec<Pin>}
static RETIRE:Mutex<Vec<Flight>>=Mutex::new(Vec::new());
fn prune(rows:&mut Vec<Flight>)->Result<(),String>{
 if rows.iter().any(|x|unsafe{x.fence.GetCompletedValue()}==u64::MAX){return Err("device removed: lighting owners quarantined".into())}
 rows.retain(|x|{let done=unsafe{x.fence.GetCompletedValue()};!x.confirmed||done==u64::MAX||done<x.n});Ok(())
}
pub(super) fn poll()->Result<(),String>{prune(&mut *RETIRE.lock().map_err(|_|"lighting retirement poisoned")?)}
pub(super) fn confirm(k:Key,q:&ID3D12CommandQueue,f:&ID3D12Fence,n:u64)->Result<(),String>{
 let mut b=RETIRE.lock().map_err(|_|"lighting retirement poisoned")?;let x=b.iter_mut().find(|x|x.k==k&&&x.queue==q&&&x.fence==f&&x.n==n)
 .ok_or("no owning lighting submission")?;if x.confirmed{return Err("lighting signal replay".into())}x.confirmed=true;tracing::debug!(target:"victory_gpu::streamline",frame=k.frame,issue=k.issue,recording=k.recording,generation=x._owned.id.generation,scene_generation=x._owned.id.scene_descriptor_generation,mode=?x._owned.interpretation,fence=n,"strict lighting input signalled; not a display or calibration receipt");prune(&mut b)
}

#[cfg(test)]mod tests{
 use super::*;
 fn key(frame:u64)->Key{Key{frame,recording:44,issue:7,parent:0x100}}
 fn stamp(frame:u64)->cam::Stamp{cam::Stamp{viewport:9,sequence:frame,history_epoch:2}}
 #[test]fn pre_exposure_is_frame_owned_not_a_previous_gpu_sample(){let k=key(21);let st=stamp(21);
 let p=PreExposure::HostFrame{key:k,stamp:st,generation:22,value:0.375,authority:[9;32]};
 assert_eq!(pre(p.clone(),k,st,22),Some(0.375));assert!(pre(p.clone(),key(22),stamp(22),22).is_none());assert!(pre(p,k,st,23).is_none());
 for value in [0.,-1.,f32::INFINITY,f32::NAN]{assert!(pre(PreExposure::HostFrame{key:k,stamp:st,generation:22,value,authority:[9;32]},k,st,22).is_none())}
 assert!(pre(PreExposure::ProvenUnscaled{authority:[0;32]},k,st,22).is_none());
 }
 #[test]fn raw_hash_alone_is_not_calibration(){let mut d=Domain{scene:SceneDomain::Unknown,scene_radiometry:[1;32],independent_reference:[2;32],heldout_validation:[3;32],
 interpretation:Interpretation::T90{byte:0,reciprocal:false}};
 assert!(!d.ok());d.scene=SceneDomain::LinearHdrBeforeNativeTemporalAndTonemap;assert!(d.ok());
 d.interpretation=Interpretation::T90{byte:8,reciprocal:false};assert!(!d.ok());
 d.interpretation=Interpretation::VerifiedSdkAuto;d.heldout_validation=d.independent_reference;assert!(!d.ok());
 }
}
