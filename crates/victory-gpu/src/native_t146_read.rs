//! Opt-in value at the resource bound to the exact native temporal dispatch.
//! No shader modification, SDK value, scene-wide gain claim or speculative descriptor.
use super::*;
#[path="u_t146_retirement.rs"]mod retired;
use super::super::r_buffer::measured_history::pair::Submission;
use std::sync::atomic::AtomicUsize;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32G32B32A32_FLOAT;
const CODE:&str="7e8c6766ff376821a38ec4a01a54772d316650b437c88b193330085afb32eac7";
static USED:AtomicUsize=AtomicUsize::new(0);static LIVE:AtomicBool=AtomicBool::new(false);
static ROWS:LazyLock<Mutex<Vec<Row>>>=LazyLock::new(Default::default);
struct Row{frame:u64,epoch:u64,list:ID3D12CommandList,key:usize,slot:u32,owner:std::sync::Arc<crate::resource::HostTexture>,
 b:ID3D12Resource,cut:retired::Cut,guard:Guard,auth:Guard,generation:u64,mapping:u32,base:u32,heap:usize,sub:Submission}
pub(crate) fn monitor()->bool{LIVE.load(Acquire)}
fn states(v:D3D12_RESOURCE_STATES)->Option<bool>{
 let cs=D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
 if v==cs||v==(cs|D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE){Some(true)}
 else if v==D3D12_RESOURCE_STATE_GENERIC_READ||v==(cs|D3D12_RESOURCE_STATE_COPY_SOURCE)||v==(cs|D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE|D3D12_RESOURCE_STATE_COPY_SOURCE){Some(false)}
 else{None}
}
fn on()->bool{static E:OnceLock<bool>=OnceLock::new();*E.get_or_init(||super::on()&&std::env::var("VICTORY_NATIVE_TAA_T146_READ").as_deref()==Ok("1"))}
pub(crate) fn before(s:&State,l:&HostList,p:&HostPipeline,shape:[u32;3],flags:u32){
 if !on()||shape!=[320,180,1]||flags!=0{return}let Some(f)=in_frame()else{return};
 let [stage]=p.stages.as_slice()else{return};if !p.compute||stage.shader.hash!=DF||s.history.frame!=f||s.recording==0||
     s.history.pso!=p.pso.as_raw() as usize||s.host_pipeline!=s.history.pso{return}
 if USED.load(Relaxed)>=8{return}
 let observe=||->Result<(),&'static str>{
 let mut hits=s.history.photo.iter().filter(|v|v.role==2 && v.stage==DF && v.reg==146 && v.table==1 && v.dw==72 &&
     v.width==1 && v.bytes==39568 && blake3::Hash::from_bytes(v.host).to_hex().as_str()==CODE);
 let src=hits.next().ok_or("no_authentic_t146")?;if hits.next().is_some(){return Err("duplicate_t146")}
 let guard=src.lease.clone().filter(|v|v.load(Acquire)).ok_or("descriptor_revoked")?;
 let (owner,state)=l.t146_tracked_owner(&src.owner).ok_or("no_unique_tracked_texture")?;
 let (listkey,rec,base_bytes)=s.sr_base.ok_or("no_proven_fresh_uploaded_table")?;
 if s.tables_gone||!s.host_heaps_set||s.host_heaps!=s.heaps||s.host_roots[1]!=p.root.as_raw()as usize||s.sr_bind_id==0||
    rec!=s.recording||rec==0||base_bytes%32!=0||listkey!=l.list.as_raw()as usize{return Err("wrong_native_binding_epoch_root_or_base")}
 let base=base_bytes/32;let slot=base.checked_add(9).ok_or("bad_table")?;let(reg,heap)=s.sr_heap.ok_or("no_registered_heap")?;
 if s.native_slot_heap!=Some((reg,heap))||slot!=src.slot{return Err("different_final_table_or_heap")}
 let (view,auth)=crate::descriptor::with_heap(reg,|g|{
  let h=g.native_trace_host_if_made()?;if g.samplers()||h.heap.as_raw()as usize!=heap||!s.dynamic.iter().any(|&(k,first,n)|k==std::ptr::from_ref(g)as usize && base>=first&&slot.checked_sub(first).is_some_and(|i|i<n)){return None}
  h.sr_t146(rec,base)}).flatten().ok_or("missing_or_swizzled_authored_T146")?;
 if !std::sync::Arc::ptr_eq(&view.copy,&owner)||view.slot!=src.slot||view.copy.texture!=src.owner{return Err("authored_and_consumed_owner_differ")}
 if tiny(&owner.texture)!=Some(1){return Err("not_single_fp32_texel")}
 let transition=states(state).ok_or("not_an_explicit_compute_read_state")?;
 let list=l.list.cast::<ID3D12CommandList>().map_err(|_|"list_identity")?;
 let mut rows=ROWS.lock().map_err(|_|"poison")?;
 if USED.fetch_update(Relaxed,Relaxed,|n|(n<8).then_some(n+1)).is_err(){return Ok(())}
 let b=crate::host::host().and_then(|v|v.read_back_buffer(256)).ok_or("readback_allocation")?;
 if !guard.load(Acquire)||!auth.load(Acquire){return Err("descriptor_changed_before_copy")}
 l.keep(&owner.texture);l.keep(&b);
 unsafe{
 let r=&owner.texture;
 if transition{l.list.ResourceBarrier(&[crate::host::transition(r,state,D3D12_RESOURCE_STATE_COPY_SOURCE)]);}
 let from=D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::transmute_copy(r),Type:D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{SubresourceIndex:0}};
 let to=D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::transmute_copy(&b),Type:D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{PlacedFootprint:D3D12_PLACED_SUBRESOURCE_FOOTPRINT{
    Offset:0,Footprint:D3D12_SUBRESOURCE_FOOTPRINT{Format:DXGI_FORMAT_R32G32B32A32_FLOAT,Width:1,Height:1,Depth:1,RowPitch:256}}}};
 l.list.CopyTextureRegion(&to,0,0,0,&from,None);
 if transition{l.list.ResourceBarrier(&[crate::host::transition(r,D3D12_RESOURCE_STATE_COPY_SOURCE,state)]);}
 }
 rows.push(Row{frame:f,epoch:s.recording,key:list.as_raw() as usize,list,slot:src.slot,owner,b,cut:Default::default(),guard,auth,generation:view.generation,mapping:view.srv.Shader4ComponentMapping,heap,base,sub:Default::default()});LIVE.store(true,Release);Ok(())};
 if let Err(reason)=observe(){tracing::info!(target:"victory_gpu::native_taa",frame=f,reason,"NT146_REFUSE no value");}
}
/// Called only on actual allocator range retirement, BEFORE the ordinary slot/view revocations.
pub(crate) fn retiring(heap:usize,first:u32,n:u32){
 if !monitor(){return}let Ok(mut rows)=ROWS.lock() else{return};
 for r in rows.iter_mut().filter(|r|r.heap==heap&&r.slot.checked_sub(first).is_some_and(|v|v<n)&&r.cut.first().is_none()){
   // Read the exact signalled queue's fence first, then both descriptor certificates.
   // No descriptor locks (allocator holds its own range protocol); no GPU waits or reads.
   let done=r.sub.pos.and_then(|(q,_,_)|crate::host::r_scalar_done(q));
   let slot=r.guard.load(Acquire);let view=r.auth.load(Acquire);
   let why=retired::classify(r.sub.pos,done,r.sub.invalid,r.sub.abandoned(),slot,view);
   r.cut.observe(why);
   tracing::info!(target:"victory_gpu::native_taa",frame=r.frame,slot=r.slot,?done,pos=?r.sub.pos,?why,slot_valid=slot,view_valid=view,"NT146_RETIRE first original descriptor retirement");
 }
}
pub(crate) fn reset(l:&HostList){
 if !monitor(){return}let Ok(list)=l.list.cast::<ID3D12CommandList>()else{return};
 if let Ok(mut rs)=ROWS.lock(){for r in rs.iter_mut().filter(|r|r.list==list){r.sub.reset();}}
}
pub(crate) fn send(q:usize,f:u64,lists:&[Option<ID3D12CommandList>],from:usize){
 if !monitor(){return}let Ok(mut rs)=ROWS.lock()else{return};
 for(i,l)in lists.iter().enumerate(){if let Some(l)=l{for r in rs.iter_mut().filter(|r|&r.list==l){r.sub.mark(q,f,from+i);}}}
 let Some(done)=crate::host::r_scalar_done(q)else{return};
 rs.retain(|r|{
 let slot=r.guard.load(Acquire);let view=r.auth.load(Acquire);
 let refuse=if r.sub.invalid{Some("duplicate_or_invalid_submission")}else if r.sub.abandoned(){Some("reset_before_submit")}
 else if done==u64::MAX{Some("device_removed")}else if !r.cut.permits(slot,view){Some("view_or_slot_revoked_without_completion_receipt")}else{None};
 if let Some(reason)=refuse{tracing::info!(target:"victory_gpu::native_taa",frame=r.frame,reason,first=?r.cut.first(),pos=?r.sub.pos,done,slot_valid=slot,view_valid=view,"NT146_DROP refused");return false}
 if !r.sub.complete(q,done){return true}let Some((_,goal,idx))=r.sub.pos else{return false};
 let mut ptr=std::ptr::null_mut();unsafe{if r.b.Map(0,Some(&D3D12_RANGE{Begin:0,End:16}),Some(&mut ptr)).is_err(){return false}
 let words=(!ptr.is_null()).then(||std::array::from_fn::<u32,4,_>(|i|ptr.cast::<u32>().add(i).read_unaligned()));r.b.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}));
 if let Some(bits)=words{tracing::info!(target:"victory_gpu::native_taa",frame=r.frame,epoch=r.epoch,list=r.key,slot=r.slot,owner=r.owner.texture.as_raw() as usize,
    serial=r.owner.serial,base=r.base,heap=r.heap,generation=r.generation,component_mapping=r.mapping,authored_red=true,retirement=?r.cut.first(),queue=q,fence=goal,idx,completed=done,?bits,"NT146_VALUE bound resource at actual native dispatch; authenticated T146 shader red, not global scene exposure");}}
 false});
 LIVE.store(!rs.is_empty(),Release);
}
#[test]fn r14t_t146_refuses_write_states_and_restores_only_when_needed(){
 assert_eq!(states(D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE),Some(true));assert_eq!(states(D3D12_RESOURCE_STATE_GENERIC_READ),Some(false));
 for s in [D3D12_RESOURCE_STATE_COPY_SOURCE,D3D12_RESOURCE_STATE_RENDER_TARGET,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COMMON]{assert_eq!(states(s),None)}
}
