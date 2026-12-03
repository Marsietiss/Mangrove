//! An independent, private FP16-value witness MRT on the SAME original draw.
//! No replay, no title UAV, no changed original color/depth output or root parameter.
use super::*;
const FMT:DXGI_FORMAT=DXGI_FORMAT_R16G16B16A16_FLOAT;
const LINES:usize=32;const PLANE:usize=W as usize*8*LINES;const BYTES:u64=PLANE as u64*3;
#[path="t_blend_result.rs"]mod witness;
#[path="u_blend_coverage.rs"]mod coverage;
static PS:LazyLock<Mutex<Vec<(ID3D12PipelineState,ID3D12PipelineState,usize,bool)>>>=LazyLock::new(Default::default);
static CODE:[OnceLock<Result<Vec<u8>,String>>;5]=[const{OnceLock::new()};5];
static ATT:AtomicUsize=AtomicUsize::new(0);
fn take_budget(host:usize,fi:u64)->bool{if fi>1{return false}let bit=if host==4{1usize<<fi}else{4usize};ATT.fetch_or(bit,Relaxed)&bit==0}
pub(crate) fn enabled()->bool{static E:OnceLock<bool>=OnceLock::new();*E.get_or_init(||super::om::enabled()&&std::env::var("VICTORY_NATIVE_TAA_T_BLEND_EXPORT").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_NATIVE_TAA_T_BLEND_EXPORT", "0", "The private FP16 blend witness MRTs on the same original draw (1; off: none; with the S export)");
// Limit this proof to full, nonblended/nonlogical RGB writes; other original
// PSOs can still yield physical factor ownership but not color-dependence here.
pub(crate) fn register(dev:&ID3D12Device,original:&ID3D12PipelineState,d:&D3D12_GRAPHICS_PIPELINE_STATE_DESC,depth_bounds:bool){
 if !enabled()||d.PS.pShaderBytecode.is_null()||!super::blend_pixel::known_size(d.PS.BytecodeLength){return}
 let bytes=unsafe{std::slice::from_raw_parts(d.PS.pShaderBytecode.cast::<u8>(),d.PS.BytecodeLength)};let host=blake3::hash(bytes).to_hex();let Some(ix)=PINS[..5].iter().position(|p|p.1==host.as_str())else{return};
 let desc=&d.BlendState.RenderTarget[0];
 tracing::info!(target:"victory_gpu::native_taa",%host,pso=original.as_raw()as usize,format=d.RTVFormats[0].0,src=desc.SrcBlend.0,dst=desc.DestBlend.0,op=desc.BlendOp.0,src_a=desc.SrcBlendAlpha.0,dst_a=desc.DestBlendAlpha.0,op_a=desc.BlendOpAlpha.0,write_mask=desc.RenderTargetWriteMask,blend=desc.BlendEnable.as_bool(),logic=desc.LogicOpEnable.as_bool(),"NTTGAIN_BLEND_DESC original PSO");
 let why=if depth_bounds{"depth_bounds"}else if d.NumRenderTargets!=1{"not_single_rtv"}else if d.RTVFormats[0]!=DXGI_FORMAT_R16G16B16A16_FLOAT{"not_linear_FP16"}
 else if d.SampleDesc.Count!=1||d.SampleDesc.Quality!=0{"multisample"}else if d.BlendState.AlphaToCoverageEnable.as_bool(){"alpha_to_coverage"}
 else if !d.BlendState.RenderTarget[0].BlendEnable.as_bool(){"blending_not_enabled"}else if !blends_supported(desc){"unsupported_or_dual_source_blend"}else if d.BlendState.RenderTarget[0].LogicOpEnable.as_bool(){"logic_op"}
 else if d.BlendState.RenderTarget[0].RenderTargetWriteMask&7==0{"partial_rgb_write_mask"}else{""};
 if !why.is_empty(){static SEEN:LazyLock<Mutex<std::collections::BTreeSet<(usize,&'static str)>>>=LazyLock::new(Default::default);
 if SEEN.lock().is_ok_and(|mut s|s.insert((ix,why))){tracing::info!(target:"victory_gpu::native_taa",%host,why,"NTTGAIN_PSO_REFUSED original semantics not eligible");}return}
 let Ok(mut b)=PS.lock()else{return};if b.len()>=48||b.iter().any(|(p,_,_,_)|p==original){return}
 let w=match CODE[ix].get_or_init(||super::blend_pixel::generate(bytes)){Ok(v)=>v,Err(why)=>{tracing::info!(target:"victory_gpu::native_taa",%host,%why,"NTTGAIN_PSO_REFUSED");return}};
 // D3D12 borrows root-signature/data references for the duration of this call.
 let mut x=std::mem::ManuallyDrop::new(unsafe{std::ptr::read(d)});
 x.NumRenderTargets=3;x.RTVFormats[1]=FMT;x.RTVFormats[2]=FMT;x.PS=D3D12_SHADER_BYTECODE{pShaderBytecode:w.as_ptr().cast(),BytecodeLength:w.len()};
 x.BlendState.IndependentBlendEnable=true.into();x.BlendState.RenderTarget[1]= *desc;x.BlendState.RenderTarget[2]= *desc;
 let tagged=crate::list::coverage_on()&&coverage::taggable(ix,desc);if tagged{coverage::enable_tag(&mut x.BlendState.RenderTarget[2])}
 match unsafe{dev.CreateGraphicsPipelineState::<ID3D12PipelineState>(&*x)}{Ok(sp)=>{b.push((original.clone(),sp,ix,tagged));tracing::info!(target:"victory_gpu::native_taa",%host,alternate_private_alpha_coverage_tag=tagged,"NTTGAIN_PSO reference uses native blending; alternate uses native RGB blending and same source alpha");},Err(why)=>tracing::info!(target:"victory_gpu::native_taa",%host,%why,"NTTGAIN_PSO_REFUSED")}
}
fn blends_supported(b:&D3D12_RENDER_TARGET_BLEND_DESC)->bool{
 let factors=[b.SrcBlend,b.DestBlend,b.SrcBlendAlpha,b.DestBlendAlpha];let ops=[b.BlendOp,b.BlendOpAlpha];factors.iter().all(|v|matches!(*v,D3D12_BLEND_ZERO|D3D12_BLEND_ONE|D3D12_BLEND_SRC_COLOR|D3D12_BLEND_INV_SRC_COLOR|D3D12_BLEND_SRC_ALPHA|D3D12_BLEND_INV_SRC_ALPHA|D3D12_BLEND_DEST_ALPHA|D3D12_BLEND_INV_DEST_ALPHA|D3D12_BLEND_DEST_COLOR|D3D12_BLEND_INV_DEST_COLOR|D3D12_BLEND_SRC_ALPHA_SAT|D3D12_BLEND_BLEND_FACTOR|D3D12_BLEND_INV_BLEND_FACTOR)) &&ops.iter().all(|v|matches!(*v,D3D12_BLEND_OP_ADD|D3D12_BLEND_OP_SUBTRACT|D3D12_BLEND_OP_REV_SUBTRACT|D3D12_BLEND_OP_MIN|D3D12_BLEND_OP_MAX))}
pub(super) struct Ticket{pso:ID3D12PipelineState,colour:D3D12_CPU_DESCRIPTOR_HANDLE,depth:Option<D3D12_CPU_DESCRIPTOR_HANDLE>,orig:Arc<crate::resource::HostTexture>,tex:[ID3D12Resource;2],read:ID3D12Resource,coverage:Option<coverage::Ticket>}
pub(super) fn begin(s:&State,l:&HostList,p:&HostPipeline,t:&Target)->Result<Ticket,&'static str>{
 let(spy,ix,tagged)={let m=PS.lock().map_err(|_|"pso_registry")?;let (_,sp,ix,tagged)=m.iter().find(|(o,_,_,_)|o==&p.pso).ok_or("no_eligible_signed_pso")?;(sp.clone(),*ix,*tagged)};
 let h=crate::host::host().ok_or("host")?;let(rows,dsv)=s.host_targets.as_ref().ok_or("no_original_om")?;
 if rows.len()!=1||s.target_handles.len()!=1||rows[0].0!=t.c.texture.as_raw()as usize{return Err("actual_om_not_one_matching_original_target")}
 let rec=crate::descriptor::rtv_record(s.target_handles[0]).ok_or("original_rtv_record_missing")?;
 if rec.key()!=rows[0].1||crate::resource::host_resource(rec.resource)!=Some(&t.c.texture){return Err("original_rtv_rebound")}
 let od=rec.desc().ok_or("no_exact_original_rtv_desc")?;
 let heap=|kind,n|->Result<ID3D12DescriptorHeap,&'static str>{unsafe{h.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC{Type:kind,NumDescriptors:n,..Default::default()})}.map_err(|_|"diagnostic_cpu_heap")};
 let rt=heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV,3)?;let cpu=unsafe{rt.GetCPUDescriptorHandleForHeapStart()};let step=unsafe{h.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV)}as usize;
 let mask=D3D12_CPU_DESCRIPTOR_HANDLE{ptr:cpu.ptr.checked_add(step).ok_or("cpu_rtv_overflow")?};
 let alt=D3D12_CPU_DESCRIPTOR_HANDLE{ptr:mask.ptr.checked_add(step).ok_or("cpu_rtv_overflow")?};
 let mut hold_depth=None;let depth=if let Some((id,key))=dsv{
  let dr=crate::descriptor::dsv_record(s.depth_handle).ok_or("original_dsv_missing")?;let rr=crate::resource::host_resource(dr.resource).ok_or("original_depth_missing")?;
  if rr.as_raw()as usize!=*id||dr.key()!=*key{return Err("original_dsv_rebound")}let dh=heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV,1)?;let dh0=unsafe{dh.GetCPUDescriptorHandleForHeapStart()};
  unsafe{h.device.CreateDepthStencilView(rr,dr.depth_desc().as_ref().map(std::ptr::from_ref),dh0)};hold_depth=Some((dh,rr.clone()));Some(dh0)
 }else{None};

 if l.native_sr_copy_state(&t.c)!=Some(D3D12_RESOURCE_STATE_RENDER_TARGET){return Err("unknown_original_copy_state")}
 let rd=unsafe{t.c.texture.GetDesc()};if rd.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D||rd.Format!=FMT||rd.SampleDesc.Count!=1||rd.SampleDesc.Quality!=0||rd.MipLevels!=1||rd.DepthOrArraySize!=1||rd.Width!=W as u64||rd.Height!=H||rd.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS){return Err("copy_incompatible_original")}
 let fi=frame().and_then(|f|f.checked_sub(super::super::super::FIRST.load(Acquire))).ok_or("out_of_window")?;if !take_budget(ix,fi){return Err("three_seeded_draws_per_window")}
 let desc=D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_TEXTURE2D,Width:W as u64,Height:H,DepthOrArraySize:1,MipLevels:1,Format:FMT,SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Flags:D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,..Default::default()};
 let make=||->Result<ID3D12Resource,&'static str>{let mut tex=None;unsafe{h.device.CreateCommittedResource(&D3D12_HEAP_PROPERTIES{Type:D3D12_HEAP_TYPE_DEFAULT,CreationNodeMask:1,VisibleNodeMask:1,..Default::default()},D3D12_HEAP_FLAG_NONE,&desc,D3D12_RESOURCE_STATE_COPY_DEST,None,&mut tex)}.map_err(|_|"private_seed_resource")?;tex.ok_or("missing_resource")};
 let tex=[make()?,make()?];let read=h.read_back_buffer(BYTES).ok_or("private_sample_buffer")?;
 l.keep(&rt);l.keep(&spy);l.keep(&p.pso);l.keep(&read);l.keep(&t.c.texture);for r in &tex{l.keep(r)}if let Some((heap,res))=&hold_depth{l.keep(heap);l.keep(res)}
 let probe=if ix==4 && crate::list::coverage_on(){
  match coverage::allocate(s,l,h,tagged){Ok(q)=>Some(q),Err(reason)=>{tracing::info!(target:"victory_gpu::native_taa",taint=s.coverage_taint,reason,"NTUCOVER_SKIP independent query unavailable; T comparison unaffected");None}}
 }else{None};
 let orig=&t.c.texture;unsafe{h.device.CreateRenderTargetView(orig,Some(&od),cpu);for(r,handle)in tex.iter().zip([mask,alt]){h.device.CreateRenderTargetView(r,None,handle)}
 l.list.ResourceBarrier(&[crate::host::transition(orig,D3D12_RESOURCE_STATE_RENDER_TARGET,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
 if let Some(c)=&probe{c.seed(l,orig)}
 for r in &tex{l.list.CopyResource(r,orig);l.list.ResourceBarrier(&[crate::host::transition(r,D3D12_RESOURCE_STATE_COPY_DEST,D3D12_RESOURCE_STATE_RENDER_TARGET)])}
 l.list.ResourceBarrier(&[crate::host::transition(orig,D3D12_RESOURCE_STATE_COPY_SOURCE,D3D12_RESOURCE_STATE_RENDER_TARGET)]);
 l.list.OMSetRenderTargets(3,Some([cpu,mask,alt].as_ptr()),false,depth.as_ref().map(std::ptr::from_ref));l.list.SetPipelineState(&spy);}
 Ok(Ticket{pso:p.pso.clone(),colour:cpu,depth,orig:t.c.clone(),tex,read,coverage:probe})
}
pub(super) fn start_query(l:&HostList,t:&Ticket){if let Some(q)=&t.coverage{q.start(&l.list)}}
pub(super) fn finish_query(l:&HostList,t:&Ticket){if let Some(q)=&t.coverage{q.finish(&l.list)}}
pub(super) fn samples(t:&Ticket)->Option<u64>{t.coverage.as_ref()?.samples()}
pub(super) fn coverage(t:&Ticket,reference:Option<[usize;4]>,samples:Option<u64>)->Option<coverage::Reading>{t.coverage.as_ref()?.result(&t.read,reference?,samples)}
pub(super) fn end(l:&HostList,t:&Ticket){unsafe{
 l.list.SetPipelineState(&t.pso);l.list.OMSetRenderTargets(1,Some(&t.colour),false,t.depth.as_ref().map(std::ptr::from_ref));
 for(i,r)in [&t.orig.texture,&t.tex[0],&t.tex[1]].into_iter().enumerate(){
 l.list.ResourceBarrier(&[crate::host::transition(r,D3D12_RESOURCE_STATE_RENDER_TARGET,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
 let src=D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::transmute_copy(r),Type:D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{SubresourceIndex:0}};
 for j in 0..LINES{let y=((2*j+1)*H as usize/(2*LINES)) as u32;let offset=(i*PLANE+j*W as usize*8)as u64;
 let dst=D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::transmute_copy(&t.read),Type:D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{PlacedFootprint:D3D12_PLACED_SUBRESOURCE_FOOTPRINT{Offset:offset,Footprint:D3D12_SUBRESOURCE_FOOTPRINT{Format:FMT,Width:W,Height:1,Depth:1,RowPitch:W*8}}}};
 l.list.CopyTextureRegion(&dst,0,0,0,&src,Some(&D3D12_BOX{left:0,top:y,front:0,right:W,bottom:y+1,back:1}));}
 if i==0{l.list.ResourceBarrier(&[crate::host::transition(r,D3D12_RESOURCE_STATE_COPY_SOURCE,D3D12_RESOURCE_STATE_RENDER_TARGET)])}
 }}}
pub(super) fn counts(t:&Ticket)->Option<[usize;4]>{let mut ptr=std::ptr::null_mut();unsafe{t.read.Map(0,Some(&D3D12_RANGE{Begin:0,End:BYTES as usize}),Some(&mut ptr)).ok()?};
 let result=if ptr.is_null(){None}else{let b=unsafe{std::slice::from_raw_parts(ptr.cast::<u8>(),BYTES as usize)};witness::compare(&b[..PLANE],&b[PLANE..2*PLANE],&b[2*PLANE..])};unsafe{t.read.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}))};result}
#[cfg(test)]mod tests{use super::*;
#[test]fn r14t_blend_dual_source_and_unknown_refused(){let mut b=D3D12_RENDER_TARGET_BLEND_DESC{SrcBlend:D3D12_BLEND_SRC_ALPHA,DestBlend:D3D12_BLEND_INV_SRC_ALPHA,BlendOp:D3D12_BLEND_OP_ADD,SrcBlendAlpha:D3D12_BLEND_ONE,DestBlendAlpha:D3D12_BLEND_ZERO,BlendOpAlpha:D3D12_BLEND_OP_ADD,..Default::default()};assert!(blends_supported(&b));b.SrcBlendAlpha=D3D12_BLEND_SRC1_ALPHA;assert!(!blends_supported(&b));}}
