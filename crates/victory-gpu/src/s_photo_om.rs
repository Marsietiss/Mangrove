//! An independent, private FP16-value witness MRT on the SAME original draw.
//! No replay, no title UAV, no changed original color/depth output or root parameter.
use super::*;
const FMT:DXGI_FORMAT=DXGI_FORMAT_R8G8B8A8_UNORM;
const BYTES:u64=W as u64*H as u64*4;
static PS:LazyLock<Mutex<Vec<(ID3D12PipelineState,ID3D12PipelineState)>>>=LazyLock::new(Default::default);
static CODE:[OnceLock<Result<Vec<u8>,String>>;5]=[const{OnceLock::new()};5];
static ATT:AtomicUsize=AtomicUsize::new(0);
pub(crate) fn enabled()->bool{static E:OnceLock<bool>=OnceLock::new();*E.get_or_init(||super::on()&&std::env::var("VICTORY_NATIVE_TAA_S_EXPORT").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_NATIVE_TAA_S_EXPORT", "0", "A private FP16-value witness MRT on the same original draw (1; off: none; with the R buffer)");
// Limit this proof to full, nonblended/nonlogical RGB writes; other original
// PSOs can still yield physical factor ownership but not color-dependence here.
pub(crate) fn register(dev:&ID3D12Device,original:&ID3D12PipelineState,d:&D3D12_GRAPHICS_PIPELINE_STATE_DESC,depth_bounds:bool){
 if super::blend::enabled(){return super::blend::register(dev,original,d,depth_bounds)}
 if !enabled()||d.PS.pShaderBytecode.is_null()||!super::pixel::known_size(d.PS.BytecodeLength){return}
 let bytes=unsafe{std::slice::from_raw_parts(d.PS.pShaderBytecode.cast::<u8>(),d.PS.BytecodeLength)};let host=blake3::hash(bytes).to_hex();let Some(ix)=PINS[..5].iter().position(|p|p.1==host.as_str())else{return};
 let why=if depth_bounds{"depth_bounds"}else if d.NumRenderTargets!=1{"not_single_rtv"}else if d.RTVFormats[0]!=DXGI_FORMAT_R16G16B16A16_FLOAT{"not_linear_FP16"}
 else if d.SampleDesc.Count!=1||d.SampleDesc.Quality!=0{"multisample"}else if d.BlendState.AlphaToCoverageEnable.as_bool(){"alpha_to_coverage"}
 else if d.BlendState.RenderTarget[0].BlendEnable.as_bool(){"destination_blend"}else if d.BlendState.RenderTarget[0].LogicOpEnable.as_bool(){"logic_op"}
 else if d.BlendState.RenderTarget[0].RenderTargetWriteMask&7!=7{"partial_rgb_write_mask"}else{""};
 if !why.is_empty(){static SEEN:LazyLock<Mutex<std::collections::BTreeSet<(usize,&'static str)>>>=LazyLock::new(Default::default);
 if SEEN.lock().is_ok_and(|mut s|s.insert((ix,why))){tracing::info!(target:"victory_gpu::native_taa",%host,why,"NTSGAIN_PSO_REFUSED original semantics not eligible");}return}
 let Ok(mut b)=PS.lock()else{return};if b.len()>=48||b.iter().any(|(p,_)|p==original){return}
 let w=match CODE[ix].get_or_init(||super::pixel::generate(bytes)){Ok(v)=>v,Err(why)=>{tracing::info!(target:"victory_gpu::native_taa",%host,%why,"NTSGAIN_PSO_REFUSED");return}};
 // D3D12 borrows root-signature/data references for the duration of this call.
 let mut x=std::mem::ManuallyDrop::new(unsafe{std::ptr::read(d)});
 x.NumRenderTargets=2;x.RTVFormats[1]=FMT;x.PS=D3D12_SHADER_BYTECODE{pShaderBytecode:w.as_ptr().cast(),BytecodeLength:w.len()};
 x.BlendState.IndependentBlendEnable=true.into();x.BlendState.RenderTarget[1]=D3D12_RENDER_TARGET_BLEND_DESC{
 BlendEnable:true.into(),LogicOpEnable:false.into(),SrcBlend:D3D12_BLEND_ONE,DestBlend:D3D12_BLEND_ONE,BlendOp:D3D12_BLEND_OP_MAX,
 SrcBlendAlpha:D3D12_BLEND_ONE,DestBlendAlpha:D3D12_BLEND_ONE,BlendOpAlpha:D3D12_BLEND_OP_MAX,LogicOp:D3D12_LOGIC_OP_NOOP,RenderTargetWriteMask:15};
 match unsafe{dev.CreateGraphicsPipelineState::<ID3D12PipelineState>(&*x)}{Ok(sp)=>{b.push((original.clone(),sp));tracing::info!(target:"victory_gpu::native_taa",%host,"NTSGAIN_PSO signed private MRT1; original MRT0 untouched");},Err(why)=>tracing::info!(target:"victory_gpu::native_taa",%host,%why,"NTSGAIN_PSO_REFUSED")}
}
pub(super) struct Legacy{pso:ID3D12PipelineState,colour:D3D12_CPU_DESCRIPTOR_HANDLE,depth:Option<D3D12_CPU_DESCRIPTOR_HANDLE>,tex:ID3D12Resource,read:ID3D12Resource}
pub(super) fn begin_old(s:&State,l:&HostList,p:&HostPipeline,t:&Target)->Result<Legacy,&'static str>{
 let spy={let m=PS.lock().map_err(|_|"pso_registry")?;m.iter().find(|(o,_)|o==&p.pso).ok_or("no_eligible_signed_pso")?.1.clone()};
 let h=crate::host::host().ok_or("host")?;let(rows,dsv)=s.host_targets.as_ref().ok_or("no_original_om")?;
 if rows.len()!=1||s.target_handles.len()!=1||rows[0].0!=t.c.texture.as_raw()as usize{return Err("actual_om_not_one_matching_original_target")}
 let rec=crate::descriptor::rtv_record(s.target_handles[0]).ok_or("original_rtv_record_missing")?;
 if rec.key()!=rows[0].1||crate::resource::host_resource(rec.resource)!=Some(&t.c.texture){return Err("original_rtv_rebound")}
 let od=rec.desc().ok_or("no_exact_original_rtv_desc")?;
 let heap=|kind,n|->Result<ID3D12DescriptorHeap,&'static str>{unsafe{h.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC{Type:kind,NumDescriptors:n,..Default::default()})}.map_err(|_|"diagnostic_cpu_heap")};
 let rt=heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV,2)?;let cpu=unsafe{rt.GetCPUDescriptorHandleForHeapStart()};let step=unsafe{h.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV)}as usize;
 let mask=D3D12_CPU_DESCRIPTOR_HANDLE{ptr:cpu.ptr.checked_add(step).ok_or("cpu_rtv_overflow")?};
 let mut hold_depth=None;let depth=if let Some((id,key))=dsv{
  let dr=crate::descriptor::dsv_record(s.depth_handle).ok_or("original_dsv_missing")?;let rr=crate::resource::host_resource(dr.resource).ok_or("original_depth_missing")?;
  if rr.as_raw()as usize!=*id||dr.key()!=*key{return Err("original_dsv_rebound")}let dh=heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV,1)?;let dh0=unsafe{dh.GetCPUDescriptorHandleForHeapStart()};
  unsafe{h.device.CreateDepthStencilView(rr,dr.depth_desc().as_ref().map(std::ptr::from_ref),dh0)};hold_depth=Some((dh,rr.clone()));Some(dh0)
 }else{None};
 // Limit a two-frame window to six full-resolution private masks (no title color/depth readback).
 if ATT.fetch_update(Relaxed,Relaxed,|n|(n<6).then_some(n+1)).is_err(){return Err("six_private_masks_per_window")}
 let desc=D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_TEXTURE2D,Width:W as u64,Height:H,DepthOrArraySize:1,MipLevels:1,Format:FMT,
 SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Flags:D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,..Default::default()};
 let mut tex=None;unsafe{h.device.CreateCommittedResource(&D3D12_HEAP_PROPERTIES{Type:D3D12_HEAP_TYPE_DEFAULT,CreationNodeMask:1,VisibleNodeMask:1,..Default::default()},D3D12_HEAP_FLAG_NONE,&desc,D3D12_RESOURCE_STATE_RENDER_TARGET,None,&mut tex)}.map_err(|_|"mask_resource")?;
 let tex:ID3D12Resource=tex.ok_or("missing_mask")?;let read=h.read_back_buffer(BYTES).ok_or("mask_readback")?;
 // No fallible operations remain before the original guest draw. All originals
 // and private resources are retained until the actual command list retires.
 l.keep(&rt);l.keep(&spy);l.keep(&p.pso);l.keep(&tex);l.keep(&read);l.keep(&t.c.texture);if let Some((heap,res))=&hold_depth{l.keep(heap);l.keep(res)}
 unsafe{h.device.CreateRenderTargetView(&t.c.texture,Some(&od),cpu);h.device.CreateRenderTargetView(&tex,None,mask);
 l.list.ClearRenderTargetView(mask,&[0.;4],None);l.list.OMSetRenderTargets(2,Some([cpu,mask].as_ptr()),false,depth.as_ref().map(std::ptr::from_ref));l.list.SetPipelineState(&spy);}
 Ok(Legacy{pso:p.pso.clone(),colour:cpu,depth,tex,read})
}
pub(super) fn end_old(l:&HostList,t:&Legacy){unsafe{
 l.list.SetPipelineState(&t.pso);l.list.OMSetRenderTargets(1,Some(&t.colour),false,t.depth.as_ref().map(std::ptr::from_ref));
 l.list.ResourceBarrier(&[crate::host::transition(&t.tex,D3D12_RESOURCE_STATE_RENDER_TARGET,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
 let src=D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::transmute_copy(&t.tex),Type:D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{SubresourceIndex:0}};
 let dst=D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::transmute_copy(&t.read),Type:D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{PlacedFootprint:D3D12_PLACED_SUBRESOURCE_FOOTPRINT{Offset:0,Footprint:D3D12_SUBRESOURCE_FOOTPRINT{Format:FMT,Width:W,Height:H,Depth:1,RowPitch:W*4}}}};
 l.list.CopyTextureRegion(&dst,0,0,0,&src,None);}}
pub(super) fn counts_old(t:&Legacy)->Option<[usize;4]>{let mut ptr=std::ptr::null_mut();unsafe{t.read.Map(0,Some(&D3D12_RANGE{Begin:0,End:BYTES as usize}),Some(&mut ptr)).ok()?};
 let result=(!ptr.is_null()).then(||mask_counts(unsafe{std::slice::from_raw_parts(ptr.cast::<u8>(),BYTES as usize)})).flatten();unsafe{t.read.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}))};result}
fn mask_counts(data:&[u8])->Option<[usize;4]>{if !data.len().is_multiple_of(4){return None}let mut c=[0;4];for p in data.chunks_exact(4){if p.iter().any(|v|!matches!(v,0|255))||p[3]==0&&p[..3]!=[0;3]{return None}for k in 0..4{c[k]+=usize::from(p[k]!=0)}}Some(c)}

pub(super) enum Ticket{Legacy(Legacy),Blend(super::blend::Ticket)}
pub(super) fn begin(s:&State,l:&HostList,p:&HostPipeline,t:&Target)->Result<Ticket,&'static str>{
 if super::blend::enabled(){super::blend::begin(s,l,p,t).map(Ticket::Blend)}else{begin_old(s,l,p,t).map(Ticket::Legacy)}}
pub(super) fn end(l:&HostList,t:&Ticket){match t{Ticket::Legacy(w)=>end_old(l,w),Ticket::Blend(w)=>super::blend::end(l,w)}}
pub(super) fn counts(t:&Ticket)->Option<[usize;4]>{match t{Ticket::Legacy(w)=>counts_old(w),Ticket::Blend(w)=>super::blend::counts(w)}}

#[cfg(test)]mod tests{use super::*;#[test]fn r14s_gain_mask_om_coverage_and_bad_readback(){assert_eq!(mask_counts(&[0,0,0,0,255,0,255,255,0,0,0,255]),Some([1,0,1,2]));assert_eq!(mask_counts(&[255,0,0,0]),None);assert_eq!(mask_counts(&[0,7,0,255]),None);assert_eq!(mask_counts(&[1]),None);}}
