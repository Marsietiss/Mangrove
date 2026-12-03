//! Adjacent raw SRV witness, NOT an exposure or units provider.
use super::{HostList,HostPipeline,State,Root,RootType,ResourceType};
use crate::descriptor::host::photo_book::Source;
use windows::core::{Interface,s};
use windows::Win32::Graphics::{Direct3D12::*,Dxgi::Common::*};
use std::sync::{Mutex,OnceLock};
use std::sync::atomic::{AtomicBool,Ordering::{Acquire,Release,Relaxed}};
static ON:OnceLock<bool>=OnceLock::new();
pub(crate) fn on()->bool{*ON.get_or_init(||super::on()&&std::env::var("VICTORY_NATIVE_TAA_PHOTOMETRY").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_NATIVE_TAA_PHOTOMETRY", "0", "The native photometry observers: raw SRV words and the title's typed read-backs (1; off: none; with the TAA trace)");
const SHADER:&str=r#"
#define RS "SRV(t0),UAV(u0)"
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);
[RootSignature(RS)] [numthreads(1,1,1)]
void main(){dst.Store2(0,src.Load2(0));}
"#;
struct Pass { dev:ID3D12Device,root:ID3D12RootSignature,pso:ID3D12PipelineState }
fn pipeline(dev:&ID3D12Device)->Option<&'static Pass>{
 static P:OnceLock<Option<Pass>>=OnceLock::new();
 let p=P.get_or_init(||{
    let cs=crate::host::compile(SHADER,s!("main"),s!("cs_5_1")).ok()?;
    let root=unsafe{crate::pipeline::create_root_signature(dev,&cs,"native TAA raw two-word observer")}.ok()?;
    let d=D3D12_COMPUTE_PIPELINE_STATE_DESC{pRootSignature:unsafe{std::mem::transmute_copy(&root)},
        CS:D3D12_SHADER_BYTECODE{pShaderBytecode:cs.as_ptr().cast(),BytecodeLength:cs.len()},..Default::default()};
    let pso=unsafe{dev.CreateComputePipelineState(&d)}.ok()?;Some(Pass{dev:dev.clone(),root,pso})
 }).as_ref()?;(p.dev.as_raw()==dev.as_raw()).then_some(p)
}
fn eight(dev:&ID3D12Device,readback:bool)->Option<ID3D12Resource>{
 let (ty,flags,state)=if readback{(D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_FLAG_NONE,D3D12_RESOURCE_STATE_COPY_DEST)}
   else{(D3D12_HEAP_TYPE_DEFAULT,D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_UNORDERED_ACCESS)};
 let d=D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_BUFFER,Width:8,Height:1,DepthOrArraySize:1,MipLevels:1,
  SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Layout:D3D12_TEXTURE_LAYOUT_ROW_MAJOR,Flags:flags,..Default::default()};
 let h=D3D12_HEAP_PROPERTIES{Type:ty,..Default::default()};let mut out=None;
 unsafe{dev.CreateCommittedResource(&h,D3D12_HEAP_FLAG_NONE,&d,state,None,&mut out)}.ok()?;out
}
fn record(l:&HostList,pass:&Pass,source:&Source,out:&ID3D12Resource,back:&ID3D12Resource,
 original_root:&ID3D12RootSignature,original_pso:&ID3D12PipelineState)->Result<(),&'static str>{
   let base=unsafe{source.resource.GetGPUVirtualAddress()};let src=base.checked_add(source.offset).ok_or("overflow")?;let dst=unsafe{out.GetGPUVirtualAddress()};
   if base==0||src%16!=0||dst==0||dst%16!=0||source.bytes<8||!source.current(){return Err("invalidated")}
   l.keep(&source.resource);l.keep(back);l.keep(out);l.keep(&pass.root);l.keep(&pass.pso);
   // Original shader just read the source as a non-pixel SRV. Our read uses the identical access class,
   // never a barrier or COPY_SOURCE assumption on a shared title Shadow. No title writable bindings.
   unsafe{
      l.list.SetComputeRootSignature(&pass.root);l.list.SetPipelineState(&pass.pso);
      l.list.SetComputeRootShaderResourceView(0,src);l.list.SetComputeRootUnorderedAccessView(1,dst);
      l.list.Dispatch(1,1,1);
      l.list.ResourceBarrier(&[crate::host::transition(out,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
      l.list.CopyBufferRegion(back,0,out,0,8);
      l.list.SetComputeRootSignature(original_root);l.list.SetPipelineState(original_pso);
   }
   Ok(())
}

#[cfg(test)]
#[path="native_photo_fixture.rs"]mod tests;
struct Packet { frame:u64,token:u64,seq:u64,epoch:u64,slot:u32,source:Source,
 list:ID3D12CommandList,read:ID3D12Resource,bulk:Option<std::sync::Arc<crate::shadow::photo_bulk::Ticket>>,bad:bool,queue:Option<(usize,u64,ID3D12Fence)> }
static BOOK:Mutex<Vec<Packet>>=Mutex::new(Vec::new());
static ATTEMPT:Mutex<[bool;2]>=Mutex::new([false;2]);static ACTIVE:AtomicBool=AtomicBool::new(false);
pub(crate) fn active()->bool{ACTIVE.load(Acquire)||crate::draw::native_sr_encoder::sky::active()}
pub(crate) fn issued(s:&State,l:&HostList,p:&HostPipeline,f:u64,tok:u64,n:u64)->bool{
 let res=(||->Result<(),&'static str>{
   let k=f.checked_sub(super::FIRST.load(Relaxed)).filter(|x|*x<2).ok_or("outside_arm")?as usize;
   {let mut a=ATTEMPT.lock().map_err(|_|"arm_poison")?;if a[k]{return Err("duplicate_frame")}a[k]=true;}
   if !p.compute||p.stages.len()!=1||p.stages[0].shader.hash!="df11dcd012cd7382"||!s.host_heaps_set||s.host_heaps!=s.heaps||s.tables_gone||s.recording==0{return Err("not_exact_issue")}
   let tr=p.stages[0].translated();
   if tr.used.iter().filter(|u|u.kind==ResourceType::Srv&&u.root==RootType::Table&&u.slot==0&&u.table_offset_dwords==32&&u.lower_bound==90).count()!=1{return Err("slot_metadata")}
   let mut bt=s.native_tables.iter().filter(|x|x.0==0&&x.1==0);let v=bt.next().ok_or("table_absent")?;
   if bt.next().is_some()||v.3||v.2%32!=0{return Err("not_unique_direct_table")}
   let mut words=tr.host.user_data.iter().filter(|w|w.root==RootType::Table&&w.slot==0);let w=words.next().ok_or("root_word_absent")?;
   if words.next().is_some()||w.dword!=0||s.user.get(w.index as usize)!=Some(&v.2){return Err("root_word_changed")}
   let Some(&Root::Table(handle))=s.roots_ref(true).first()else{return Err("table_identity")};
   let(registered,native)=s.native_slot_heap.ok_or("no_bound_heap")?;
   let(slot,source)=crate::descriptor::with_heap(registered,|g|{
    let h=g.native_trace_host_if_made().ok_or("registered_heap_not_materialized")?;
    if g.samplers()||h.heap.as_raw()as usize!=native{return Err("bound_heap_identity_changed")}
    if handle.checked_sub(g.start)!=Some(u64::from(v.2))||g.index(handle)!=Some(v.2/32){return Err("direct_table_base_changed")}
    let slot=handle.checked_add(128).and_then(|v|g.index(v)).ok_or("primary_slot_out_of_range")?;
    if Some(slot)!=(v.2/32).checked_add(4)||slot>=h.count(){return Err("primary_slot_not_static")}
    h.photo_source_checked(slot).map(|source|(slot,source))
   }).ok_or("bound_heap_unregistered")??;
   let device=&crate::host::host().ok_or("no_host")?.device;
   let pass=pipeline(device).ok_or("probe_pipeline")?;let back=eight(device,true).ok_or("readback")?;let out=eight(device,false).ok_or("private_uav")?;
   let id=l.list.cast::<ID3D12CommandList>().map_err(|_|"list_id")?;
   let mut b=BOOK.lock().map_err(|_|"book_poison")?;if b.len()>=2{return Err("budget")}
   record(l,pass,&source,&out,&back,&p.root,&p.pso)?;
   tracing::info!(target:"victory_gpu::native_taa","NTPHOTO_ISSUE frame={f} list={tok} seq={n} epoch={} role=df11:t90 reg_slot={slot} generation={} first_byte={} view_bytes={} sampled_relative=[0,4]",s.recording,source.generation,source.offset,source.bytes);
   let bulk=if crate::shadow::photo_bulk::enabled() {match crate::shadow::photo_bulk::arm(&source){
      Ok(t)=>Some(t),Err(reason)=>{tracing::info!(target:"victory_gpu::native_taa",frame=f,seq=n,slot,
        generation=source.generation,reason,"NTPHOTO_BULK_SKIP no CPU exposure inferred");None}
   }}else{None};
   b.push(Packet{frame:f,token:tok,seq:n,epoch:s.recording,slot,source,list:id,read:back,bulk,bad:false,queue:None});ACTIVE.store(true,Release);Ok(())
 })();match res{Ok(())=>true,Err(reason)=>{tracing::info!(target:"victory_gpu::native_taa","NTPHOTO_SKIP frame={f} list={tok} seq={n} reason={reason}");false}}
}
pub(crate) fn reset(l:&HostList){if !ACTIVE.load(Acquire){return}
 let Some(id)=super::list_key(l)else{return};let mut b=BOOK.lock().unwrap_or_else(|e|e.into_inner());
 b.retain(|p|p.queue.is_some()||p.list.as_raw()as usize!=id);if b.is_empty(){ACTIVE.store(false,Release)}
}
fn bits(back:&ID3D12Resource)->Option<[u32;2]>{
 let mut ptr=std::ptr::null_mut();unsafe{back.Map(0,Some(&D3D12_RANGE{Begin:0,End:8}),Some(&mut ptr))}.ok()?;
 let v=if ptr.is_null(){None}else{Some(unsafe{std::ptr::read_unaligned(ptr.cast::<[u32;2]>())})};
 unsafe{back.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}))};v
}
/// Seal at the real ExecuteCommandLists boundary, not at a later polling callback.
pub(crate) fn before_execute(q:usize,goal:u64,lists:&[Option<ID3D12CommandList>]){
 crate::draw::native_sr_encoder::before_execute(q,goal,lists);
 if !ACTIVE.load(Acquire) || !crate::shadow::photo_bulk::enabled(){return}
 let Ok(b)=BOOK.lock()else{return};
 for p in b.iter(){
   if let Some(t)=&p.bulk {
     let n=lists.iter().flatten().filter(|l|l.as_raw()==p.list.as_raw()).take(2).count();
     if n!=0 {t.cut(q,goal,n)}
   }
 }
}
pub(crate) fn queue(fence:&ID3D12Fence,q:usize,value:u64,lists:&[Option<ID3D12CommandList>]){
 if !ACTIVE.load(Acquire){return}
 let mut b=BOOK.lock().unwrap_or_else(|e|e.into_inner());let mut i=0;
 while i<b.len(){let p=&mut b[i];let count=lists.iter().flatten().filter(|x|x.as_raw()==p.list.as_raw()).take(2).count();
 if count!=0{if p.queue.is_some(){p.bad=true}else{let prior=unsafe{fence.GetCompletedValue()};
  p.bad|=count!=1||value==0||prior==u64::MAX||prior>=value;p.queue=Some((q,value,fence.clone()));}}
 let Some((q,goal,joined))=&p.queue else{i+=1;continue};let at=unsafe{joined.GetCompletedValue()};
 if at!=u64::MAX&&at<*goal{i+=1;continue}
 if at!=u64::MAX&&!p.bad&&p.source.current() && let Some(v)=bits(&p.read){
  if let Some(t)=&p.bulk {t.report(p.frame,p.seq,p.source.generation,p.slot,*q,*goal,v);}
  let a=f32::from_bits(v[0]);let c=f32::from_bits(v[1]);
  tracing::info!(target:"victory_gpu::native_taa","NTPHOTO_COMPLETE frame={} list={} seq={} epoch={} queue={q:x} fence={goal} slot={} generation={} resource={:x} first_byte={} view_bytes={} x0_bits={:08x} x4_bits={:08x} x0={a:?} x4={c:?} finite={:?} semantics=unassigned adjacent_gpu_read=true",p.frame,p.token,p.seq,p.epoch,p.slot,p.source.generation,p.source.resource.as_raw() as usize,p.source.offset,p.source.bytes,v[0],v[1],[a.is_finite(),c.is_finite()]);
 }else{tracing::info!(target:"victory_gpu::native_taa","NTPHOTO_DROP frame={} list={} seq={} reason=invalid_lease_duplicate_removed_or_map",p.frame,p.token,p.seq);}
 b.remove(i);
 }
 if b.is_empty(){ACTIVE.store(false,Release)}
}
