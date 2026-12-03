//! Opt-in read-only 00fa writer witness. No inferred adaptation value or SDK admission.
use super::*;
#[path="s_history_pair.rs"]pub(crate) mod pair;
const MAX:usize=8;const N:u64=1024;const SECOND:u64=512;
static USED:AtomicUsize=AtomicUsize::new(0);
static MODE:OnceLock<bool>=OnceLock::new();
pub(crate) fn enabled()->bool{*MODE.get_or_init(||super::on()&&std::env::var("VICTORY_NATIVE_TAA_S_HISTORY_VALUE").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_NATIVE_TAA_S_HISTORY_VALUE", "0", "The read-only 00fa history writer witness (1; off: none; with the R buffer)");
static PS:LazyLock<Mutex<Vec<ID3D12PipelineState>>>=LazyLock::new(Default::default);
pub(crate) fn register(p:&ID3D12PipelineState,d:&D3D12_GRAPHICS_PIPELINE_STATE_DESC){
 if !enabled()||d.PS.BytecodeLength!=6530||d.PS.pShaderBytecode.is_null(){return}
 let dx=unsafe{std::slice::from_raw_parts(d.PS.pShaderBytecode.cast::<u8>(),d.PS.BytecodeLength)};if blake3::hash(dx).to_hex().as_str()!=SIDE{return}
 let b=&d.BlendState.RenderTarget[0];
 if d.NumRenderTargets<1||d.RTVFormats[0]!=DXGI_FORMAT_R32G32B32A32_FLOAT||d.SampleDesc.Count!=1||d.SampleDesc.Quality!=0||
 b.RenderTargetWriteMask&3!=3||b.BlendEnable.as_bool()||b.LogicOpEnable.as_bool()||d.BlendState.AlphaToCoverageEnable.as_bool(){
  tracing::info!(target:"victory_gpu::native_taa",mask=b.RenderTargetWriteMask,blend=b.BlendEnable.as_bool(),logic=b.LogicOpEnable.as_bool(),"NTSHIST_REFUSE 00fa PSO does not establish plain RG");return}
 let Ok(mut ps)=PS.lock()else{return};if ps.len()<32&&!ps.iter().any(|x|x==p){ps.push(p.clone());}
}
pub(crate) struct Ticket{f:u64,e:u64,ord:usize,kind:&'static str,c:Arc<crate::resource::HostTexture>,serial:u64,key:usize,_list:ID3D12CommandList,b:ID3D12Resource,sub:pair::Submission}
static ROWS:LazyLock<Mutex<Vec<Ticket>>>=LazyLock::new(Default::default);
fn snapshot(l:&HostList,t:&Ticket,offset:u64)->bool{
 if l.native_sr_copy_state(&t.c)!=Some(D3D12_RESOURCE_STATE_RENDER_TARGET){return false}
 let r=&t.c.texture;
 unsafe{l.list.ResourceBarrier(&[crate::host::transition(r,D3D12_RESOURCE_STATE_RENDER_TARGET,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
 let src=D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::transmute_copy(r),Type:D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{SubresourceIndex:0}};
 let dst=D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::transmute_copy(&t.b),Type:D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{PlacedFootprint:D3D12_PLACED_SUBRESOURCE_FOOTPRINT{Offset:offset,Footprint:D3D12_SUBRESOURCE_FOOTPRINT{Format:DXGI_FORMAT_R32G32B32A32_FLOAT,Width:1,Height:1,Depth:1,RowPitch:256}}}};
 l.list.CopyTextureRegion(&dst,0,0,0,&src,None);l.list.ResourceBarrier(&[crate::host::transition(r,D3D12_RESOURCE_STATE_COPY_SOURCE,D3D12_RESOURCE_STATE_RENDER_TARGET)]);}
 true
}
pub(crate) fn begin(s:&State,l:&HostList,kind:&'static str,n:u32,instances:u32)->Option<Ticket>{
 if !enabled()||n==0||instances==0||!matches!(kind,"draw"|"indexed"){return None}let f=frame()?;
 if s.recording==0||!s.targets_set||s.history.frame!=f||s.history.pso==0||s.host_pipeline!=s.history.pso{return None}
 let p=crate::pipeline::host_pipeline(s.pipeline as crate::object::This)?;if p.compute||p.mesh||p.pso.as_raw()as usize!=s.host_pipeline||
 !p.stages.iter().any(|st|st.shader.stage=="pixel"&&st.shader.hash=="00fae01469d3945d"){return None}
 if !PS.lock().ok()?.iter().any(|x|x==&p.pso){return None}
 let r=side_rtv(s,p)?;let rec=crate::descriptor::rtv_record(*s.target_handles.first()?)?;let c=crate::resource::made_copy(rec.resource)?;
 if r!=c.texture||s.host_targets.as_ref()?.0.iter().filter(|(id,_)|*id==r.as_raw()as usize).count()!=1{return None}
 let ord=USED.fetch_update(Relaxed,Relaxed,|x|(x<MAX).then_some(x+1)).ok()?;let b=crate::host::host()?.read_back_buffer(N)?;
 let list=l.list.cast::<ID3D12CommandList>().ok()?;let t=Ticket{f,e:s.recording,ord,kind,serial:c.serial,c,key:list.as_raw()as usize,_list:list,b,sub:Default::default()};
 if !snapshot(l,&t,0){return None}l.keep(&t.c.texture);l.keep(&t.b);Some(t)
}
pub(crate) fn end(l:&HostList,t:Option<Ticket>){if let Some(t)=t&&snapshot(l,&t,SECOND)&&let Ok(mut a)=ROWS.lock(){a.push(t)}}
pub(crate) fn reset(l:&HostList){if !enabled(){return}let Ok(list)=l.list.cast::<ID3D12CommandList>()else{return};if let Ok(mut a)=ROWS.lock(){for t in a.iter_mut().filter(|t|t.key==list.as_raw()as usize){t.sub.reset()}}}
fn values(t:&Ticket)->Option<([f32;4],[f32;4])>{
 let mut ptr=std::ptr::null_mut();unsafe{t.b.Map(0,Some(&D3D12_RANGE{Begin:0,End:(SECOND+16)as usize}),Some(&mut ptr)).ok()?};
 let pair=if ptr.is_null(){None}else{let view=unsafe{std::slice::from_raw_parts(ptr.cast::<u8>(),(SECOND+16)as usize)};
 let at=|off:usize|std::array::from_fn(|i|f32::from_le_bytes(view[off+4*i..off+4*i+4].try_into().unwrap()));Some((at(0),at(SECOND as usize)))};
 unsafe{t.b.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}))};pair
}
pub(crate) fn send(q:usize,f:u64,lists:&[Option<ID3D12CommandList>],from:usize){
 if !enabled()||USED.load(Relaxed)==0{return}let Ok(mut a)=ROWS.lock()else{return};
 for(i,l)in lists.iter().enumerate(){if let Some(l)=l{for t in a.iter_mut().filter(|t|t.key==l.as_raw()as usize){t.sub.mark(q,f,from+i);}}}
 let Some(done)=crate::host::r_scalar_done(q)else{return};
 a.retain(|t|{
 if t.sub.invalid||t.sub.abandoned()||done==u64::MAX{tracing::info!(target:"victory_gpu::native_taa",frame=t.f,id=t.ord,"NTSHIST_DROP ambiguous submission or removal");return false}
 if !t.sub.complete(q,done){return true}
 if let (Some((_,goal,idx)),Some((a,b)))=(t.sub.pos,values(t)){let (changed,invariant)=pair::compare(a,b);
 tracing::info!(target:"victory_gpu::native_taa",frame=t.f,id=t.ord,epoch=t.e,list=t.key,kind=t.kind,stage="00fae01469d3945d",host=SIDE,queue=q,fence=goal,idx,
 owner=t.c.texture.as_raw()as usize,serial=t.serial,pre_bits=?a.map(f32::to_bits),post_bits=?b.map(f32::to_bits),rg_changed=changed,red_is_exp2_green=?invariant,
 "NTSHIST_VALUE plain exact original RGBA32F RTV immediately before/after real draw; not SDK exposure");}else{tracing::info!(target:"victory_gpu::native_taa",frame=t.f,id=t.ord,"NTSHIST_DROP mapping refused")}
 false});
}
