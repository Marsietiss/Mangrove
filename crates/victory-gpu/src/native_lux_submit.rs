//! The strict renderer's original encoder write/read lease. Diagnostic surveys
//! share the exact bind recorder, but only the preceding fenced writer can
//! authorize the scale for a live frame.
use super::{HostList,HostPipeline,State,RootType,ResourceType};
use std::collections::BTreeMap;
use std::sync::{Arc,Weak,OnceLock,Mutex,LazyLock};
use std::sync::atomic::{AtomicBool,AtomicU64,Ordering::{Relaxed,Acquire,Release}};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::*;
use crate::descriptor::host::HostHeap;
use std::cell::RefCell;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_TYPELESS;
#[derive(Copy,Clone,PartialEq,Eq,Debug)]pub(crate) enum Role{Set,Compute,Smooth,Read,Sky,Scatter}
#[path="native_sky_basis.rs"]pub(crate) mod sky;
#[path="native_scene_scale.rs"]mod scale;
#[path="native_encoder_window.rs"]mod encoder_window;
impl Role{
 fn writer(self)->bool{matches!(self,Self::Set|Self::Compute|Self::Smooth)}
 fn survey(self)->bool{matches!(self,Self::Sky|Self::Scatter)}
 fn scene_slot(self)->Option<u32>{match self{Self::Sky=>Some(9),Self::Scatter=>Some(6),_=>None}}
 fn srv(self)->bool{self==Self::Read||self.survey()}
 fn dest(self)->(u8,u32){match self{Self::Set=>(1,0),Self::Compute|Self::Smooth=>(1,3),Self::Read=>(0,4),Self::Sky|Self::Scatter=>(1,0)}}
 fn cb(self)->Option<u32>{match self{Self::Set=>Some(1),Self::Compute|Self::Smooth=>Some(5),Self::Read|Self::Sky|Self::Scatter=>None}}
}
#[cfg(feature="diagnostics")]
fn trace_on()->bool{static E:OnceLock<bool>=OnceLock::new();*E.get_or_init(||super::native_trace::history::on()&&super::native_trace::photo::on()&&crate::switch::on("VICTORY_NATIVE_LUX_PRODUCER"))}
#[cfg(not(feature="diagnostics"))]
fn trace_on()->bool{false}
victory_core::launch_var!("VICTORY_NATIVE_LUX_PRODUCER", "0", "The strict encoder's diagnostic producer trace (1; off: none; diagnostics builds, with the history and photo traces)");
fn arm_frame()->u64{
 #[cfg(feature="diagnostics")]
 {super::native_trace::FIRST.load(Acquire)}
 #[cfg(not(feature="diagnostics"))]
 {0}
}
pub(crate) fn runtime_on()->bool{static E:OnceLock<bool>=OnceLock::new();*E.get_or_init(||
    crate::streamline::strict_router::provisional() && crate::switch::on("VICTORY_NATIVE_SR_ENCODER"))}
pub(crate) fn on()->bool{trace_on()||runtime_on()}
victory_core::launch_var!("VICTORY_NATIVE_SR_ENCODER", "0", "The strict renderer's original encoder write/read lease (1; off: none; with provisional SR)");
fn capture(f:u64)->bool{let a=arm_frame();a!=0&&f.checked_sub(a).is_some_and(|d|d<2)}
fn tracked(f:u64)->bool{if runtime_on(){f!=0}else{trace_on()&&capture(f)}}
fn kind(p:&HostPipeline)->Option<Role>{
 if !p.compute || p.stages.len()!=1{return None}let st=&p.stages[0];let (r,g,h,n)=match st.shader.hash.as_str(){
 "9502f5c0e56974af"=>(Role::Set,"9502f5c0e56974af34e0bad08474d499737beae075c14151fb55fb74a96016af","650a270dcaedaabe9d88d54445aabe597625432e7d82f7d8ca5992a6200f87b2",2164),
 "441d01cd75dc5d5d"=>(Role::Compute,"441d01cd75dc5d5dbc825bf5b38338c77cc78dd32e897f13bc1105006e5b9061","4472968694f05ec380ebada43df191c5a4b89267ebb18bbfe80561aa04bcf29d",2708),
 "3fe821a8916a4564"=>(Role::Smooth,"3fe821a8916a4564c2a828394d67f57c963157f65d87e6f25809c38364e7f634","a6d837862ba80e94c8aa1460ec30bb215b31312a9b7fdc1a7cbbfbb961346ff7",2992),
 "348e1e8c414c7eca" if sky::enabled()=>(Role::Sky,"","f7ba9076d5d0f02dd579ada4e34f6a8c6089bd9795a19b36d5d33ffaec3388cc",19788),
 "577248728544d74b" if sky::enabled()&&crate::switch::on("VICTORY_NATIVE_SCATTER_BASIS")=>(Role::Scatter,"","47d28e3d128305e9a234cf2d4da978a93278a4a23a1c8921fe87ef822077789a",25960),
 "df11dcd012cd7382"=>(Role::Read,"","7e8c6766ff376821a38ec4a01a54772d316650b437c88b193330085afb32eac7",39568),_=>return None};
 let tr=st.translated();if st.shader.stage!="compute"||tr.host.dxil.len()!=n||blake3::hash(&tr.host.dxil).to_hex().as_str()!=h||!g.is_empty()&&blake3::Hash::from_bytes(st.shader.full_hash).to_hex().as_str()!=g{return None}
 Some(r)
}
victory_core::launch_var!("VICTORY_NATIVE_SCATTER_BASIS", "0", "The native scattering pass's raw SRV basis recorded (1; off: none; with the sky basis)");
#[derive(Default)]pub(crate) struct Prep{pub(crate) role:Option<Role>,resolved:Option<(u32,usize,usize,bool)>,pso:usize}
pub(super) fn begin(s:&mut State,p:&HostPipeline){s.native_encoder=Prep::default();let f=crate::passframe::list_frame();if tracked(f){
 s.native_encoder.role=kind(p).filter(|r|!r.survey()||(trace_on()&&capture(f)));s.native_encoder.pso=p.pso.as_raw()as usize;}}
fn index(base:u32,k:u32)->Option<u32>{let o=base.checked_add(k.checked_mul(32)?)?;if !base.is_multiple_of(32)||o/32>999999{return None}Some(o/32)}
pub(super) fn bound(s:&mut State,p:&HostPipeline,st:&crate::pipeline::host::Stage,values:&[u32],made:&[(u8,u32)]){
 let Some(r)=s.native_encoder.role else{return};s.native_encoder.resolved=None;
 if s.recording==0||s.tables_gone||!s.host_heaps_set||s.heaps!=s.host_heaps||s.native_encoder.pso!=p.pso.as_raw()as usize{return}
 let tr=st.translated();let(t,k)=r.dest();let word=if r==Role::Read{4}else{5};
 let words:Vec<_>=tr.host.user_data.iter().filter(|v|v.root==RootType::Table&&v.slot==t).collect();
 if words.len()!=1||words[0].index!=word||words[0].dword!=0{return}
 let access=if r.srv(){ResourceType::Srv}else{ResourceType::Uav};
 if let Some(out)=r.scene_slot()&& tr.used.iter().filter(|u|u.slot==t&&u.root==RootType::Table&&u.kind==ResourceType::Uav&&u.table_offset_dwords==out*8).count()!=1{return}
 if tr.used.iter().filter(|u|u.root==RootType::Table&&u.kind==access&&u.slot==t&&u.table_offset_dwords==k*8&&(r!=Role::Read||u.lower_bound==90)).count()!=1{return}
 if let Some(c)=r.cb()&& tr.used.iter().filter(|u|u.root==RootType::Table&&u.kind==ResourceType::Cbv&&u.slot==t&&u.table_offset_dwords==8*c).count()!=1{return}
 let Some(&base)=values.get(word as usize)else{return};let Some(i)=index(base,k)else{return};let Some((h,n))=s.native_slot_heap else{return};
 let ok=crate::descriptor::with_heap(h,|g|{
 let host=g.native_trace_host_if_made()?;if host.heap.as_raw()as usize!=n||g.samplers(){return None}
 let mut m=made.iter().filter(|x|x.0==t);let fresh=m.next().map(|x|x.1);if m.next().is_some(){return None}
 let d=i>=host.count();if d{if fresh!=Some(base)||!s.dynamic.iter().any(|&(a,lo,len)|a==h&&i.checked_sub(lo).is_some_and(|z|z<len)){return None}}
 else{if fresh.is_some(){return None}let crate::draw::Root::Table(v)=s.roots_ref(true).get(t as usize)?else{return None};if v.checked_sub(g.start)!=Some(u64::from(base))||g.index(*v)!=Some(base/32){return None}}
 Some((base,h,n,d))}).flatten();s.native_encoder.resolved=ok;
}
#[derive(Clone)]struct View{sh:Arc<crate::shadow::Shadow>,off:u64,bytes:u64,generation:u64,guard:Arc<AtomicBool>}
impl View{fn valid(&self)->bool{self.generation!=0&&self.guard.load(Acquire)&&self.bytes>=16&&self.off.checked_add(self.bytes).is_some_and(|e|e<=self.sh.width())}}
#[derive(Clone,Copy)]pub(crate) struct WordPair{bits:[u32;2]}
impl WordPair{fn parse(b:&[u8])->Option<Self>{Some(Self{bits:[u32::from_le_bytes(b.get(72..76)?.try_into().ok()?),u32::from_le_bytes(b.get(80..84)?.try_into().ok()?)]})}}
struct Cb{res:ID3D12Resource,gpu:u64,dst:usize,size:usize,seen:u32,words:Option<WordPair>}
struct Slot{list:ID3D12CommandList,e:u64,f:u64,r:Role,title:usize,heap:usize,i:u32,id:u64,guard:Arc<AtomicBool>,v:Option<View>,cb:Option<Cb>}
struct Event{f:u64,e:u64,r:Role,shape:[u32;3],list:ID3D12CommandList,seq:u64,v:Option<View>,cb:Option<u64>,pos:Option<(usize,u64,u64,usize)>,sealed:Option<(Addr,u64)>,invalid:bool,barrier:u64}
#[derive(Default)]struct Book{arm:u64,overflow:bool,window:encoder_window::Window,slots:Vec<Slot>,rows:Vec<Event>,seq:u64,call:u64,completed:Vec<(u64,ID3D12Fence,[f32;4])>,reported:Vec<u64>,preflight:Vec<u64>}
static B:LazyLock<Mutex<Book>>=LazyLock::new(Default::default);
static SERIAL:AtomicU64=AtomicU64::new(1);
fn stamp()->u64{SERIAL.fetch_add(1,Relaxed)}
fn live_book(b:&mut Book,f:u64)->bool{
 if runtime_on(){
  let keep=b.window.enter(f);b.slots.retain(|s|b.window.live(s.f));b.rows.retain(|r|b.window.live(r.f));
  let known=|seq:&u64|b.rows.iter().any(|r|r.seq==*seq);
  b.completed.retain(|(id,_,_)|known(id));b.reported.retain(known);b.preflight.retain(known);
  return keep
 }
 if !capture(f){return false}let a=arm_frame();if b.arm!=a{*b=Book{arm:a,..Default::default()}}!b.overflow
}
fn put(b:&mut Book,s:Slot){if runtime_on(){if b.slots.iter().filter(|x|x.f==s.f).count()>=20{b.window.poison(s.f);return}}
 else if b.slots.len()>=48{b.overflow=true;return}b.slots.push(s)}
type Raw=(Arc<crate::shadow::Shadow>,u64,u64);
thread_local!{static W:RefCell<Option<(usize,Option<Raw>)>>=const{RefCell::new(None)};}
pub(crate) fn during<T>(at:usize,f:impl FnOnce()->T)->(T,Option<Raw>){
 if W.with(|x|x.borrow().is_some()){return(f(),None)}
 struct Clear;impl Drop for Clear{fn drop(&mut self){W.with(|w|{w.borrow_mut().take();});}}
 W.with(|x|*x.borrow_mut()=Some((at,None)));let _c=Clear;let out=f();(out,W.with(|x|x.borrow_mut().take().and_then(|v|v.1)))
}
pub(crate) fn authored(at:usize,sh:&Arc<crate::shadow::Shadow>,d:&D3D12_UNORDERED_ACCESS_VIEW_DESC){
 W.with(|w|{let mut w=w.borrow_mut();let Some((ptr,out))=w.as_mut()else{return};if *ptr!=at{return}*out=None;
 if d.ViewDimension!=D3D12_UAV_DIMENSION_BUFFER||d.Format!=DXGI_FORMAT_R32_TYPELESS{return}let v=unsafe{d.Anonymous.Buffer};
 if v.Flags!=D3D12_BUFFER_UAV_FLAG_RAW||v.StructureByteStride!=0||v.CounterOffsetInBytes!=0{return}
 let Some(off)=v.FirstElement.checked_mul(4)else{return};let n=u64::from(v.NumElements)*4;if n>=16&&off.checked_add(n).is_some_and(|e|e<=sh.width()){*out=Some((sh.clone(),off,n));}});
}
pub(crate) fn authored_srv(at:usize,sh:&Arc<crate::shadow::Shadow>,d:&D3D12_SHADER_RESOURCE_VIEW_DESC){
  W.with(|w|{let mut w=w.borrow_mut();let Some((ptr,out))=w.as_mut()else{return};if *ptr!=at{return}*out=None;
    if d.ViewDimension!=D3D12_SRV_DIMENSION_BUFFER||d.Format!=DXGI_FORMAT_R32_TYPELESS{return}let v=unsafe{d.Anonymous.Buffer};
    if v.Flags!=D3D12_BUFFER_SRV_FLAG_RAW||v.StructureByteStride!=0||v.NumElements<4{return}
    let Some(off)=v.FirstElement.checked_mul(4) else{return};let n=u64::from(v.NumElements)*4;if off.checked_add(n).is_some_and(|e|e<=sh.width()) {*out=Some((sh.clone(),off,n));}
  });
}
pub(crate) fn interested(s:&State,t:u8,k:u32,constant:bool)->bool{s.native_encoder.role.is_some_and(|r|if constant{t==1&&r.cb()==Some(k)}else{r.dest()==(t,k)})}
#[allow(clippy::too_many_arguments)]
fn slot(s:&State,l:&HostList,h:&HostHeap,title:usize,i:u32)->Option<Slot>{
 let r=s.native_encoder.role?;let f=crate::passframe::list_frame();if !tracked(f)||s.recording==0||!s.dynamic.iter().any(|&(key,lo,len)|key==title&&i.checked_sub(lo).is_some_and(|z|z<len))||i<h.count(){return None}
 let heap=h.heap.as_raw()as usize;Some(Slot{r,list:l.list.cast().ok()?,f,e:s.recording,title,heap,i,id:stamp(),guard:slot_guard(heap,i)?,v:None,cb:None})}
pub(crate) fn raw(s:&State,l:&HostList,h:&HostHeap,title:usize,i:u32,v:Option<Raw>){
 let Some((sh,off,bytes))=v else{return};let Some(mut a)=slot(s,l,h,title,i)else{return};if a.r==Role::Read&&(bytes!=16||sh.width()!=65536){return}
 if h.finish_retained(i,true).as_ref()!=Some(&sh.buffer){return}
 a.v=Some(View{sh,off,bytes,generation:a.id,guard:a.guard.clone()});if let Ok(mut b)=B.lock()&&live_book(&mut b,a.f){put(&mut b,a)}
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn cb(s:&State,l:&HostList,h:&HostHeap,title:usize,i:u32,res:&ID3D12Resource,gpu:u64,dst:*mut u8,n:usize){
 if !l.native_frame_cpu_lane()||dst.is_null()||!(84..=65536).contains(&n)||!gpu.is_multiple_of(256)||h.finish_retained(i,true).as_ref()!=Some(res){return}
 let base=unsafe{res.GetGPUVirtualAddress()};if base==0||gpu.checked_sub(base).and_then(|x|x.checked_add(n as u64)).is_none_or(|e|e>unsafe{res.GetDesc()}.Width){return}
 let Some(mut a)=slot(s,l,h,title,i)else{return};a.cb=Some(Cb{res:res.clone(),gpu,dst:dst as usize,size:n,seen:0,words:None});if let Ok(mut b)=B.lock()&&live_book(&mut b,a.f){put(&mut b,a)}
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn filled(l:&HostList,h:usize,i:u32,res:&ID3D12Resource,gpu:u64,dst:usize,n:usize,full:bool){
 if !on(){return}let Ok(list)=l.list.cast::<ID3D12CommandList>() else{return};let Ok(mut b)=B.lock()else{return};
 for a in b.slots.iter_mut().filter(|a|a.list==list&&a.title==h&&a.i==i&&a.guard.load(Acquire)){
 let Some(c)=&mut a.cb else{continue};c.seen=c.seen.saturating_add(1);c.words=None;
 if c.seen==1&&full&&c.res==*res&&c.gpu==gpu&&c.dst==dst&&n==c.size&&n>=84{
 // Original list-owned, completed CPU fill only. No title source dereference, no GPU map, no adjacent bytes.
 c.words=WordPair::parse(unsafe{std::slice::from_raw_parts(dst as *const u8,n)});
 }}}
#[derive(Copy,Clone,PartialEq,Eq,Debug)]struct Addr{owner:usize,shadow:usize,byte:u64}
fn addr(v:&View)->Option<Addr>{v.valid().then(||Addr{owner:v.sh.buffer.as_raw()as usize,shadow:Arc::as_ptr(&v.sh)as usize,byte:v.off})}
pub(crate) fn issued(s:&State,l:&HostList,p:&HostPipeline,shape:[u32;3],flags:u32){
 let Some(role)=s.native_encoder.role else{return};if s.native_encoder.pso!=p.pso.as_raw()as usize||s.host_pipeline!=s.native_encoder.pso{return}
 let Ok(list)=l.list.cast::<ID3D12CommandList>()else{return};let f=crate::passframe::list_frame();
 if role.survey(){return}
 let (mut view,mut cb)=(None,None);
 #[cfg(feature="diagnostics")]
 if let Some((base,title,n,dynamic))=s.native_encoder.resolved{let Some(i)=index(base,role.dest().1)else{return};
 if flags==0&&role==Role::Read&&!dynamic&&shape==[320,180,1]{
 view=crate::descriptor::with_heap(title,|g|{let h=g.native_trace_host_if_made()?;if h.heap.as_raw()as usize!=n{return None}let x=h.r_primary(i,false)?;
 (x.bytes==16&&x.sh.width()==65536).then_some(View{sh:x.sh,off:x.offset,bytes:x.bytes,generation:x.generation,guard:x.live})}).flatten();}
 }
 let mut b=match B.lock(){Ok(b)=>b,Err(_)=>return};if !live_book(&mut b,f){return}
 if runtime_on(){if b.rows.iter().filter(|x|x.f==f).count()>=12{b.window.poison(f);return}}
 else if b.rows.len()>=48{b.overflow=true;return}
 if let Some((base,title,n,dynamic))=s.native_encoder.resolved{let Some(i)=index(base,role.dest().1)else{return};
 if flags==0&&dynamic&&shape==if role==Role::Read{[320,180,1]}else{[1,1,1]}{
 let get=|i:u32|{let mut it=b.slots.iter().filter(|x|x.list==list&&x.e==s.recording&&x.f==f&&x.r==role&&x.title==title&&x.heap==n&&x.i==i&&x.guard.load(Acquire));let x=it.next()?;it.next().is_none().then_some(x)};
 view=get(i).and_then(|x|x.v.clone()).filter(View::valid);cb=role.cb().and_then(|k|index(base,k)).and_then(get).filter(|x|x.cb.is_some()).map(|x|x.id);
 }}
 b.seq+=1;let seq=b.seq;let barrier=BARRIER.load(Acquire);b.rows.push(Event{f,e:s.recording,r:role,shape,list,seq,v:view,cb,pos:None,sealed:None,invalid:false,barrier});
}
pub(crate) fn survey_issued(s:&State,l:&HostList,p:&HostPipeline,shape:[u32;3],flags:u32)->bool{
 let f=crate::passframe::list_frame();
 let diagnostic=trace_on()&&capture(f)&&sky::enabled();
 let Some(role)=s.native_encoder.role.filter(|r|diagnostic||(runtime_on()&&r.writer()))else{return false};
 let result=(||->Result<(),&'static str>{
   if flags!=0||shape[0]==0||shape[1]==0||shape[2]!=1||s.native_encoder.pso!=s.host_pipeline||s.host_pipeline!=p.pso.as_raw()as usize{return Err("dispatch_state")}
   let (base,title,n,dynamic)=s.native_encoder.resolved.ok_or("source_table")?;
   let i=index(base,role.dest().1).ok_or("source_slot")?;
   let is_lux=!role.survey();let grid=if role.writer(){[1,1,1]}else{[320,180,1]};
   if is_lux&&(!dynamic||shape!=grid){return Err("not_the_rebuilt_temporal_table")}
   let oi=role.scene_slot().and_then(|v|index(base,v));if !is_lux&&oi.is_none(){return Err("scene_slot")}
   let (output,raw)=crate::descriptor::with_heap(title,|g|{
     let h=g.native_trace_host_if_made()?;if h.heap.as_raw()as usize!=n{return None}
     if dynamic&&!s.dynamic.iter().any(|&(key,lo,len)|key==title&&[Some(i),oi].into_iter().flatten().all(|v|v.checked_sub(lo).is_some_and(|z|z<len))){return None}
     let scene=if let Some(oi)=oi{let scene=h.finish_retained(oi,dynamic)?;let d=unsafe{scene.GetDesc()};
     if d.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D || d.Width!=2560 || d.Height!=1440 || d.MipLevels!=1 || d.DepthOrArraySize!=1 || d.SampleDesc.Count!=1 || d.Format!=windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16G16B16A16_FLOAT{return None}Some(scene)}else{None};
     #[cfg(feature="diagnostics")]
     let v=if dynamic{None}else{let x=h.r_primary(i,false)?;Some(View{sh:x.sh,off:x.offset,bytes:x.bytes,generation:x.generation,guard:x.live})};
     #[cfg(not(feature="diagnostics"))]
     let v=None;
     Some((scene,v))
   }).flatten().ok_or("scene_shape_or_static_source")?;
   let v=if dynamic{
      let id=l.list.cast::<ID3D12CommandList>().map_err(|_|"list")?;let b=B.lock().map_err(|_|"book")?;
      if b.overflow{return Err("capture_cap")}
      let mut slots=b.slots.iter().filter(|x|x.list==id&&x.e==s.recording&&x.f==f&&x.r==role&&x.title==title&&x.heap==n&&x.i==i&&x.guard.load(Acquire));
      let raw=slots.next().and_then(|x|x.v.as_ref()).ok_or("dynamic_raw_view")?;if slots.next().is_some(){return Err("ambiguous_dynamic_raw_view")}raw.clone()
   }else{raw.ok_or("static_raw_view")?};
   sky::record(s,l,p,role,v,output)
 })();
 if let Err(reason)=result{if diagnostic{tracing::info!(target:"victory_gpu::native_taa",frame=f,?role,reason,"NTSKY_SKIP exact raw basis not retained");}return false}
 true
}
static BARRIER:AtomicU64=AtomicU64::new(0);
#[cfg(feature="diagnostics")]
pub(crate) fn other(){if on()&&capture(crate::passframe::list_frame()){BARRIER.fetch_add(1,Relaxed);}}
pub(crate) fn reset(l:&HostList){sky::reset(l);if !on(){return}let Ok(id)=l.list.cast::<ID3D12CommandList>()else{return};if let Ok(mut b)=B.lock(){
 for v in &mut b.rows{if v.list==id&&v.pos.is_none(){v.invalid=true}}
 b.slots.retain(|v|v.list!=id||v.cb.as_ref().is_some_and(|c|c.seen==1));}}
fn ordering(w:(usize,u64,u64,usize),ws:u64,r:(usize,u64,u64,usize),rs:u64)->bool{
 w.0!=0&&w.0==r.0&&w.1>0&&w.1<=r.1&&(w.2,w.3,ws)<(r.2,r.3,rs)&& (w.2!=r.2||w.1==r.1)
}
fn adjacent_writer(wf:u64,w:(usize,u64,u64,usize),ws:u64,rf:u64,r:(usize,u64,u64,usize),rs:u64)->bool{(wf==rf||wf.checked_add(1)==Some(rf))&&ordering(w,ws,r,rs)}
pub(crate) fn sent(q:usize,fence:u64,lists:&[Option<ID3D12CommandList>],from:usize){
 if !on(){return}let Ok(mut b)=B.lock()else{return};if b.rows.is_empty()||b.overflow{return}b.call+=1;let call=b.call;
 for (n,l) in lists.iter().enumerate(){let Some(l)=l else{continue};let ix=from+n;
 for x in &mut b.rows{if x.list!=*l||x.invalid{continue}
 if x.pos.is_some()||q==0||fence==0||lists.iter().flatten().filter(|v|*v==l).count()!=1{x.invalid=true;continue}x.pos=Some((q,fence,call,ix));
 // Preserve the actual validated submit after unrelated descriptor-slot reuse.
 // View still pins the allocation; a duplicate execute makes the row invalid.
 x.sealed=x.v.as_ref().and_then(|v|Some((addr(v)?,v.generation)));}
 }
 for x in &b.rows{if x.invalid||!matches!(x.pos,Some((_,_,c,_))if c==call){continue}
 if !trace_on()||!capture(x.f){continue}
 let a=x.sealed.map(|v|v.0);let c=x.cb.and_then(|id|b.slots.iter().find(|z|z.id==id&&z.guard.load(Acquire))?.cb.as_ref()).filter(|v|v.seen==1).and_then(|v|v.words).map(|v|v.bits);
 tracing::info!(target:"victory_gpu::native_taa",role=?x.r,frame=x.f,recording=x.e,seq=x.seq,shape=?x.shape,position=?x.pos,role_addr=?a,view_gen=?x.sealed.map(|v|v.1),cb_gen=?x.cb,cb_words_72_80=?c,"NTLUX_SUBMIT original dispatch; shader input bits only, not DLSS exposure");
   if x.r!=Role::Read{continue}let Some(ra)=a else{continue};let rp=x.pos.unwrap();let prior=b.rows.iter().filter(|w|!w.invalid&&w.r!=Role::Read&&w.pos.is_some_and(|p|adjacent_writer(w.f,p,w.seq,x.f,rp,x.seq))).collect::<Vec<_>>();
 // The original T91→T90 ping-pong has a distinct preordered prior-frame producer.
 // An ordered same-owner candidate is not proof of exclusive writers or an SDK permit.
 // Keep an ordered same-owner candidate distinct from exclusive ownership; uncovered writes are not certified.
 let same:Vec<_>=prior.iter().copied().filter(|w|w.sealed.is_some_and(|v|v.0==ra)).collect();
 let eligible=match same.as_slice(){[w]=>w.f==x.f&&w.list==x.list&&w.e==x.e&&w.barrier==x.barrier&&prior.len()==1&&w.shape==[1,1,1],_=>false};
 tracing::info!(target:"victory_gpu::native_taa",frame=x.f,reader_seq=x.seq,matched_writer_sequences=?same.iter().map(|z|z.seq).collect::<Vec<_>>(),matched_writer_frames=?same.iter().map(|z|z.f).collect::<Vec<_>>(),same_list_uninterrupted=eligible,exclusive_owner=false,"NTLUX_JOIN ordered address comparison only; SDK authority withheld");
 }publish_scales(&mut b);
}
#[derive(Clone)]pub(crate) struct NativeReadBinding{f:u64,recording:u64,list:ID3D12CommandList,view:View}
/// Snapshot the current exact bound view while the temporal descriptors are live.
/// This never submits or maps anything. The caller still owns the camera/scene lease.
pub(crate) fn bound_scale(s:&State,l:&HostList,frame:u64,recording:u64)->Option<NativeReadBinding>{
 let b=B.lock().ok()?;let list=l.list.cast::<ID3D12CommandList>().ok()?;
 if b.overflow||s.native_encoder.role!=Some(Role::Read)||s.native_encoder.pso!=s.host_pipeline||s.recording!=recording||!tracked(frame){return None}
 let (base,title,n,dynamic)=s.native_encoder.resolved?;if !dynamic{return None}let i=index(base,4)?;
 let mut rows=b.slots.iter().filter(|x|x.list==list&&x.e==s.recording&&x.f==frame&&x.r==Role::Read&&x.title==title&&x.heap==n&&x.i==i);
 let v=rows.next()?.v.as_ref()?.clone();if rows.next().is_some()||!v.valid(){return None}
 Some(NativeReadBinding{f:frame,recording:s.recording,list,view:v})
}
fn prescale(b:&Book,r:&NativeReadBinding,queue:usize)->Option<scale::Resolved>{
 if b.overflow||!tracked(r.f)||(runtime_on()&&!b.window.pair_ok(r.f)){return None}let live=addr(&r.view)?;
 if b.rows.iter().any(|w|w.r.writer()&&w.f==r.f&&{
   if runtime_on(){
    // The current frame's ping-pong destination must be a different range even
    // if its call hasn't reached Execute yet. Unknown or overlapping writes deny.
    w.v.as_ref().is_none_or(|v|{
      v.sh.buffer==r.view.sh.buffer &&
        v.off<r.view.off.saturating_add(16) && r.view.off<v.off.saturating_add(16)
    })
   }else{w.pos.is_some_and(|p|p.0==queue)&&w.sealed.is_none_or(|v|v.0==live)}
 }){return None}
 // Reject reused ranges or another recorded writer for the active read. A writer
 // with no attested primary binding cannot be used to establish an alternative.
 let mut writers=b.rows.iter().filter(|w|w.r.writer()&&w.f.checked_add(1)==Some(r.f)&&w.shape==[1,1,1]);
 let w=writers.next()?;if w.invalid||writers.next().is_some(){return None}
 let (written,wg)=w.sealed?;let pos=w.pos?;if written!=live{return None}
 let mut records=b.completed.iter().filter(|(id,_,_)|*id==w.seq);let (_,fence,v)=records.next()?;if records.next().is_some(){return None}
 let before=scale::Writer{frame:w.f,range:scale_range(written),stamp:wg,pos:scale_position(pos,w.seq)};
 scale::before_consumer(before,r.f,scale_range(live),r.view.generation,queue,unsafe{fence.GetCompletedValue()},*v)
}
impl NativeReadBinding{
 pub(crate) fn still_matches(&self,q:&ID3D12CommandQueue,value:f32)->bool{
   B.lock().ok().and_then(|b|prescale(&b,self,q.as_raw() as usize)).is_some_and(|v|v.scale.to_bits()==value.to_bits())
 }
 /// The app's authenticated scene provider remains responsible for determining
 /// whether this encoder describes the composed linear RGB; here only the scalar
 /// and its lifetime are checked. No previous CPU result can be supplied.
 pub(crate) fn acquire(&self,list:&HostList,frame:u64,recording:u64,q:&ID3D12CommandQueue)->Option<f32>{
   if frame!=self.f||recording!=self.recording||unsafe{q.GetDesc()}.Type!=D3D12_COMMAND_LIST_TYPE_DIRECT||
      list.list.cast::<ID3D12CommandList>().ok()?!=self.list{return None}
   sky::poll();let b=B.lock().ok()?;Some(prescale(&b,self,q.as_raw() as usize)?.scale)
 }
}
/// At the true app-owned queue prelude, test the same acquisition without
/// suppressing the original. Never add a wait to turn a negative into a pass.
#[cfg(feature="diagnostics")]
pub(crate) fn before_execute(queue:usize,goal:u64,lists:&[Option<ID3D12CommandList>]){
 if !trace_on()||!sky::enabled()||queue==0||goal==0||goal==u64::MAX{return}
 sky::poll();let Ok(mut b)=B.lock()else{return};
 let mut found=Vec::new();
 for t in b.rows.iter().filter(|v|v.r==Role::Read&&!v.invalid&&v.pos.is_none()&&!b.preflight.contains(&v.seq)){
   if !capture(t.f){continue}
   if lists.iter().flatten().filter(|x|**x==t.list).take(2).count()!=1 {continue}
   let Some(view)=t.v.clone()else{continue};
   let r=NativeReadBinding{f:t.f,recording:t.e,list:t.list.clone(),view};
   let v=prescale(&b,&r,queue).filter(|p|p.producer.signal<=goal);
   tracing::info!(target:"victory_gpu::native_taa",frame=t.f,bound_reader=r.view.generation,
     writer_fence=?v.map(|a|a.producer.signal),scale=?v.map(|a|a.scale),target_signal=goal,ready=v.is_some(),
     "NTLUX_PRE_EXECUTE before original temporal reader; never waited or evaluated SDK");
   found.push(t.seq);
 }
 b.preflight.extend(found);
}
fn scale_position(p:(usize,u64,u64,usize),sx:u64)->scale::Submit{
 scale::Submit{queue:p.0,fence:p.1,call:p.2,list:p.3,issue:sx}
}
fn scale_range(p:Addr)->scale::Range{scale::Range{owner:p.owner,allocation:p.shadow,byte:p.byte}}
fn publish_scales(b:&mut Book){
 if b.overflow||!trace_on(){return}
 for r in b.rows.iter().filter(|v|v.r==Role::Read&&!v.invalid){
   if !capture(r.f)||b.reported.contains(&r.seq){continue}let (Some((a,rg)),Some(rp))=(r.sealed,r.pos)else{continue};
   let mut writers=b.rows.iter().filter(|w|w.r.writer()&&!w.invalid&&w.shape==[1,1,1]&&w.sealed.is_some_and(|v|v.0==a)&&
                                      w.pos.is_some_and(|p|adjacent_writer(w.f,p,w.seq,r.f,rp,r.seq)));
   let Some(w)=writers.next()else{continue};if writers.next().is_some(){continue}
   let Some((_,fence,rows))=b.completed.iter().find(|(id,_,_)|*id==w.seq)else{continue};
   let writer=scale::Writer{frame:w.f,range:scale_range(a),stamp:w.sealed.unwrap().1,pos:scale_position(w.pos.unwrap(),w.seq)};
   let reader=scale::Read{frame:r.f,range:scale_range(a),stamp:rg,pos:scale_position(rp,r.seq)};
   if let Some(proof)=scale::resolve(writer,reader,unsafe{fence.GetCompletedValue()},*rows){
     b.reported.push(r.seq);tracing::info!(target:"victory_gpu::native_taa",frame=proof.frame,pre_exposure_candidate=proof.scale,writer_frame=proof.producer.writer_frame,
        writer_view=proof.producer.writer_stamp,reader_view=proof.producer.reader_stamp,writer_fence=proof.producer.signal,
        "NTLUX_OWNER_SCALE GPU producer mapped; exact next temporal range; no scene authority");
   }
 }
}
fn complete_encoder(frame:u64,e:u64,r:Role,v:&View,(q,signal):(usize,u64),fence:&ID3D12Fence,val:[f32;4]){
 let Ok(mut b)=B.lock()else{return};let done=unsafe{fence.GetCompletedValue()};if b.overflow||done<signal||done==u64::MAX{return}
 let mut events=b.rows.iter().filter(|w|!w.invalid&&w.f==frame&&w.e==e&&w.r==r&&
   w.pos.is_some_and(|p|p.0==q&&p.1==signal)&&w.sealed.is_some_and(|(a,g)|g==v.generation && a.owner==v.sh.buffer.as_raw()as usize && a.shadow==Arc::as_ptr(&v.sh)as usize&&a.byte==v.off));
 let Some(seq)=events.next().map(|r|r.seq)else{return};if events.next().is_some(){return}
 if b.completed.iter().any(|(i,_,_)|*i==seq){if runtime_on(){b.window.poison(frame)}else{b.overflow=true};return}
 b.completed.push((seq,fence.clone(),val));publish_scales(&mut b);
}
// Encoder leases are independent of the diagnostic capture's reset and slot
// budget. Every published generation is revoked on overwrite or release.
static GUARDS: LazyLock<Mutex<BTreeMap<(usize,u32),Weak<AtomicBool>>>> = LazyLock::new(Default::default);
static MONITOR: AtomicBool = AtomicBool::new(false);
fn slot_guard(heap:usize,index:u32)->Option<Arc<AtomicBool>>{
 let mut m=GUARDS.lock().ok()?;
 if let Some(guard)=m.get(&(heap,index)).and_then(Weak::upgrade){return Some(guard)}
 if m.len()>=192{m.retain(|_,g|g.strong_count()!=0);if m.len()>=192{return None}}
 let guard=Arc::new(AtomicBool::new(true));
 m.insert((heap,index),Arc::downgrade(&guard));MONITOR.store(true,Release);Some(guard)
}
pub(crate) fn monitor()->bool{MONITOR.load(Acquire)}
pub(crate) fn invalidate(heap:usize,first:u32,count:u32){
 if !monitor(){return}
 let mut m=GUARDS.lock().unwrap_or_else(|e|e.into_inner());
 if count==1{
  if let Some(g)=m.remove(&(heap,first)).and_then(|g|g.upgrade()){g.store(false,Release)}
 }else{
  m.retain(|&(h,i),g|{
   if h==heap&&i.checked_sub(first).is_some_and(|x|x<count){
    if let Some(g)=g.upgrade(){g.store(false,Release)}false
   }else{g.strong_count()!=0}
  });
 }
 if m.is_empty(){MONITOR.store(false,Release)}
}
pub(crate) fn fenced(fence:&ID3D12Fence,queue:usize,value:u64,lists:&[Option<ID3D12CommandList>]){
 sky::queue(fence,queue,value,lists);
}

#[cfg(test)]mod tests{use super::*;
 #[test] fn rewritten_slots_revoke_only_overlapping_encoder_leases(){
  let a=slot_guard(1001,12).unwrap();
  let adjacent=slot_guard(1001,15).unwrap();
  let foreign=slot_guard(1002,12).unwrap();
  invalidate(1001,12,3);
  assert!(!a.load(Acquire));
  assert!(adjacent.load(Acquire)&&foreign.load(Acquire));
  let reused=slot_guard(1001,12).unwrap();
  assert!(!Arc::ptr_eq(&a,&reused)&&reused.load(Acquire));
  invalidate(1001,12,1);
  assert!(!reused.load(Acquire));
  invalidate(1001,15,1);
  invalidate(1002,12,1);
 }
 #[test]fn r14am_reader_can_follow_only_the_direct_prior_frame_at_physical_submit(){
  let written=(4,21,5,0);let read=(4,22,6,4);
  assert!(adjacent_writer(48761,written,1,48762,read,2));
  assert!(!adjacent_writer(48762,written,1,48761,read,2));
  assert!(!adjacent_writer(48760,written,1,48762,read,2));
  assert!(!adjacent_writer(48761,(7,21,5,0),1,48762,read,2));
  assert!(!adjacent_writer(48761,(4,23,7,0),1,48762,read,2));
 }
 #[test]fn r14al_lux_relative_bytes_not_heap_twin_or_clamp(){assert_eq!(index(320,3),Some(13));assert_eq!(index(319,3),None);assert_eq!(index(999999*32,1),None);assert_eq!(index(u32::MAX-31,2),None);}
 #[test]fn r14al_lux_ordinary_cpu_rows_are_distinct_from_output_and_prior(){let mut b=[0u8;88];b[72..76].copy_from_slice(&2.5f32.to_le_bytes());b[80..84].copy_from_slice(&0.75f32.to_le_bytes());assert_eq!(WordPair::parse(&b).unwrap().bits,[2.5f32.to_bits(),0.75f32.to_bits()]);assert!(WordPair::parse(&b[..83]).is_none());}
 #[test]fn r14al_lux_original_submit_order_not_recording_or_foreign_queue(){assert!(ordering((4,21,5,0),4,(4,21,5,1),1));assert!(!ordering((5,21,5,0),4,(4,21,5,1),1));assert!(!ordering((4,22,5,0),4,(4,21,5,1),1));assert!(!ordering((4,21,5,1),5,(4,21,5,1),4));}
}
