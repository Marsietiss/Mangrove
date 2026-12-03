//! Optional private geometry producer. Its only new GPU writes target its own raw UAV/readback.
use super::*;
use std::sync::{Arc,LazyLock,Mutex,OnceLock};
use std::sync::atomic::{AtomicBool,Ordering::Acquire};
use windows::Win32::Graphics::Dxgi::Common::*;
#[path="native_object_shader.rs"]mod shader;
#[path="native_object_source.rs"]mod source;
#[path="native_object_geometry.rs"]pub(crate) mod geom;
#[path="native_object_binding.rs"]pub(crate) mod binding;
#[path="native_object_tickets.rs"]mod tickets;
pub(crate) use tickets::{queue,reset,joined,monitor,touch,precopy_compare,precopy_on};
pub(crate) fn on()->bool{static ON:OnceLock<bool>=OnceLock::new();*ON.get_or_init(||native_trace::motion::on()&&
 std::env::var("VICTORY_NATIVE_OBJECT_MOTION").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_NATIVE_OBJECT_MOTION", "0", "The private object-motion geometry producer (1; off: none; with the motion trace)");
pub(super) const M:&str="38ad582f523fd7cf";const P:&str="d42a2d8a9d2c954a";
const MH:&str="81d7e25e420958f15fdfc3223629ee1dc4890f294fc0035db754eedbd633df7d";const PH:&str="26785361a2ab763cfb7d8d0e24e028909e0c25d2dbeb9e637bf905c63619182d";
#[derive(Clone)]pub(super) struct Args{frame:u64,epoch:u64,pso:usize,base:u32,direct:bool,valid:bool}
pub(super) fn uploaded(s:&mut State,p:&HostPipeline,st:&crate::pipeline::host::Stage,v:&[u32],made:&[(u8,u32)]){
 let f=crate::passframe::list_frame();if !p.mesh || st.shader.stage!="mesh"{return}
 s.obj_mesh_args=None;if native_trace::admission_sample(f).is_none() || st.shader.hash!=M || st.user_data!=Some((0,12))||v.len()!=12||v[11]!=0{return}
 let mut it=made.iter().filter(|(a,_)|*a==1);let first=it.next();
 let valid=it.next().is_none()&&first.is_none_or(|v1|v1.1==v[9])&&v[9].is_multiple_of(32);
 s.obj_mesh_args=Some(Args{frame:f,epoch:s.recording,pso:p.pso.as_raw()as usize,base:v[9],direct:first.is_none(),valid})
}
#[derive(Clone)]struct Range{r:ID3D12Resource,off:u64,n:u64}
impl Range{fn key(&self)->geom::Range{(self.r.as_raw()as usize,self.off,self.n)}}
type Id=[geom::Range;3];
struct Owners{inst_writer:Option<std::sync::Weak<crate::shadow::Shadow>>,ranges:[Range;3],heap:usize,indices:[u32;3],tokens:[binding::Guard;3]}
impl Owners{
 fn current(&self)->bool{self.tokens.iter().all(binding::Guard::valid)}
 fn id(&self)->Id{std::array::from_fn(|i|self.ranges[i].key())}
}
struct Reject{why:&'static str,slot:u32,root:Option<geom::Range>}
fn owners(s:&State,g:&crate::descriptor::Heap,h:&crate::descriptor::host::HostHeap,args:&Args)->Result<Owners,Reject>{
 let no=|why|Reject{why,slot:0,root:None};if !args.valid{return Err(no("invalid_uploaded_root"))}
 if !crate::pipeline::host::bounded_root_srvs(){return Err(no("unbounded_root_srv"))}
 let ptr=std::ptr::from_ref(g)as usize;
 let Some(Root::View(a))=s.roots_ref(false).get(3)else{return Err(no("root3_not_view"))};
 let (idx,sh)=s.root_srv_slots.get(&(ptr,*a)).ok_or_else(||no("root3_address_not_bound"))?;
 let sh=sh.as_ref().ok_or_else(||no("root3_shadow_missing"))?;
 let root=s.object_root.get(&(ptr,*a)).ok_or_else(||no("root3_no_constructor_for_binding"))?.as_ref().map_err(|e|no(*e))?;
 let r=binding::resolve(root,h,*idx,u64::MAX).map_err(no)?;
 if sh.buffer!=r.r{return Err(no("root3_owner_changed"))}
 let root_key=r.key();
 let table=|dw:u32,j:usize|->Result<(u32,Range,binding::Guard,Option<std::sync::Weak<crate::shadow::Shadow>>),Reject>{
  let err=|why|Reject{why,slot:dw,root:Some(root_key)};
  let idx=(args.base.checked_add(dw*4).ok_or_else(||err("table_byte_overflow"))?)/32;
  let dynamic=idx>=h.count();if args.direct==dynamic{return Err(err("uploaded_table_arena_conflict"))}
  let Some(Root::Table(handle))=s.roots_ref(false).get(1)else{return Err(err("table1_not_bound"))};
  if dynamic{
   if !s.dynamic.iter().any(|&(k,lo,n)|k==ptr && idx.checked_sub(lo).is_some_and(|v|v<n)){return Err(err("range_not_recording_owned"))}
   let mut iter=s.fresh_tables.iter().filter(|((key,_,_),v)|key==handle&&v.first==args.base/32);
   let tab=iter.next().ok_or_else(||err("rebuilt_table_not_found"))?.1;
   if iter.next().is_some(){return Err(err("ambiguous_rebuilt_table"))}
   let p=tab.diagnostic.get(j).ok_or_else(||err("rebuilt_final_primary_raw_missing"))?;
   Ok((idx,binding::resolve(p,h,idx,s.recording).map_err(err)?,binding::token(p), (dw==24 && crate::instance_writer::on()).then(||binding::writer_owner(p)).flatten().map(|x|Arc::downgrade(&x))))
  }else{
   if handle.checked_sub(g.start)!=Some(u64::from(args.base))||g.index(handle.checked_add(u64::from(dw)*4).ok_or_else(||err("static_address_overflow"))?)!=Some(idx){return Err(err("static_bound_handle_conflict"))}
   let v=h.r_primary(idx,false).ok_or_else(||err("static_final_primary_raw_missing"))?;
   Ok((idx,Range{r:v.sh.buffer.clone(),off:v.offset,n:v.bytes},binding::Guard::Static(v.live), (dw==24&&crate::instance_writer::on()).then(||Arc::downgrade(&v.sh))))
  }
 };
 let (x,inst,ti,inst_writer)=table(24,1)?;let(y,topo,tt,_)=table(8,0)?;
 let o=Owners{inst_writer,ranges:[r,inst,topo],heap:h.heap.as_raw()as usize,indices:[*idx,x,y],tokens:[binding::token(root),ti,tt]};
 if !o.current(){return Err(Reject{why:"generation_changed_before_issue",slot:0,root:Some(root_key)})}Ok(o)
}
#[repr(C,align(8))]struct Sub<T>(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE,T);
#[repr(C)]struct Stream{root:Sub<*mut std::ffi::c_void>,mesh:Sub<D3D12_SHADER_BYTECODE>,depth:Sub<D3D12_DEPTH_STENCIL_DESC>,topo:Sub<D3D12_PRIMITIVE_TOPOLOGY_TYPE>,samples:Sub<DXGI_SAMPLE_DESC>}
fn make(p:&HostPipeline)->Result<ID3D12PipelineState,String>{
 let [m,ps]=p.stages.as_slice()else{return Err("stage_count".into())};
 let hs=&m.translated().host;
 if m.shader.stage!="mesh"||m.shader.hash!=M||ps.shader.stage!="pixel"||ps.shader.hash!=P||m.user_data!=Some((0,12))||hs.user_data_dwords()!=12
 || hs.user_data.iter().map(|u|(u.index,u.slot,u.dword,u.root==RootType::Table)).collect::<Vec<_>>()!=[(8,0,0,true),(9,1,0,true),(10,2,0,true)]
 || !m.root_uavs.is_empty()||blake3::hash(&hs.dxil).to_hex().as_str()!=MH || blake3::hash(&ps.translated().host.dxil).to_hex().as_str()!=PH{return Err("stage_or_root_pin".into())}
 let data=shader::generate(&hs.dxil)?;let host=crate::host::host().ok_or("host")?;
 let d:ID3D12Device2=host.device.cast().map_err(|e|e.to_string())?;
 let stream=Stream{root:Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,p.root.as_raw()),mesh:Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS,D3D12_SHADER_BYTECODE{pShaderBytecode:data.as_ptr().cast(),BytecodeLength:data.len()}),
  depth:Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL,D3D12_DEPTH_STENCIL_DESC{DepthEnable:false.into(),DepthWriteMask:D3D12_DEPTH_WRITE_MASK_ZERO,DepthFunc:D3D12_COMPARISON_FUNC_ALWAYS,
   StencilEnable:false.into(),FrontFace:D3D12_DEPTH_STENCILOP_DESC{StencilFailOp:D3D12_STENCIL_OP_KEEP,StencilDepthFailOp:D3D12_STENCIL_OP_KEEP,StencilPassOp:D3D12_STENCIL_OP_KEEP,StencilFunc:D3D12_COMPARISON_FUNC_ALWAYS},
   BackFace:D3D12_DEPTH_STENCILOP_DESC{StencilFailOp:D3D12_STENCIL_OP_KEEP,StencilDepthFailOp:D3D12_STENCIL_OP_KEEP,StencilPassOp:D3D12_STENCIL_OP_KEEP,StencilFunc:D3D12_COMPARISON_FUNC_ALWAYS},..Default::default()}),
  topo:Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE),samples:Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC,DXGI_SAMPLE_DESC{Count:1,Quality:0})};
 unsafe{d.CreatePipelineState(&D3D12_PIPELINE_STATE_STREAM_DESC{SizeInBytes:std::mem::size_of_val(&stream),pPipelineStateSubobjectStream:std::ptr::from_ref(&stream).cast_mut().cast()})}.map_err(|e|format!("mesh_pso:{e}"))
}
static PSOS:LazyLock<Mutex<Vec<(ID3D12PipelineState,Result<ID3D12PipelineState,String>)>>>=LazyLock::new(Default::default);
fn private(p:&HostPipeline)->Result<ID3D12PipelineState,String>{
 let mut g=PSOS.lock().map_err(|_|"pso_book")?;if let Some((_,r))=g.iter().find(|(s,_)|*s==p.pso){return r.clone()}
 if g.len()>=8{return Err("pso_limit".into())}let r=make(p);g.push((p.pso.clone(),r.clone()));r
}
type Om=(Vec<D3D12_CPU_DESCRIPTOR_HANDLE>,Option<D3D12_CPU_DESCRIPTOR_HANDLE>,ID3D12Resource,Vec<ID3D12DescriptorHeap>,Vec<ID3D12Resource>);
fn restore_om(s:&State,h:&crate::host::Host)->Option<Om>{
 let (rows,dsv)=s.host_targets.as_ref()?;if rows.len()!=s.target_handles.len()||rows.len()<5||rows.len()>8{return None}
 let mut views=Vec::new();let mut field=None;let mut res=Vec::new();
 let heap:ID3D12DescriptorHeap=unsafe{h.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC{Type:D3D12_DESCRIPTOR_HEAP_TYPE_RTV,NumDescriptors:rows.len()as u32,..Default::default()})}.ok()?;
 let mut heaps=vec![heap.clone()];let cpu=unsafe{heap.GetCPUDescriptorHandleForHeapStart()};let stride=unsafe{h.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV)}as usize;
 for(i,(row,handle))in rows.iter().zip(&s.target_handles).enumerate(){let r=crate::descriptor::rtv_record(*handle)?;if row.1!=r.key(){return None}
  let tex=crate::resource::host_resource(r.resource);let desc=r.desc();
  if tex.map_or(0,|t|t.as_raw()as usize)!=row.0{return None}
  if i==4{let t=tex?;let d=unsafe{t.GetDesc()};let v=desc.as_ref()?;if d.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D || d.Width!=2560||d.Height!=1440||d.Format.0!=34||d.MipLevels!=1||d.DepthOrArraySize!=1||d.SampleDesc.Count!=1 ||
     v.ViewDimension!=D3D12_RTV_DIMENSION_TEXTURE2D||v.Format!=d.Format||unsafe{v.Anonymous.Texture2D.MipSlice!=0||v.Anonymous.Texture2D.PlaneSlice!=0}{return None}field=Some(t.clone())}
  if tex.is_none()&&desc.is_none(){return None}
  let dst=D3D12_CPU_DESCRIPTOR_HANDLE{ptr:cpu.ptr.checked_add(i*stride)?};
  unsafe{h.device.CreateRenderTargetView(tex,desc.as_ref().map(std::ptr::from_ref),dst)};views.push(dst);if let Some(t)=tex{res.push(t.clone())}
 }
 let depth=if let Some((id,key))=dsv{let r=crate::descriptor::dsv_record(s.depth_handle)?;let t=crate::resource::host_resource(r.resource)?;
 if t.as_raw()as usize!=*id||r.key()!=*key{return None}
 let hds:ID3D12DescriptorHeap=unsafe{h.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC{Type:D3D12_DESCRIPTOR_HEAP_TYPE_DSV,NumDescriptors:1,..Default::default()})}.ok()?;
 let d=unsafe{hds.GetCPUDescriptorHandleForHeapStart()};unsafe{h.device.CreateDepthStencilView(t,r.depth_desc().as_ref().map(std::ptr::from_ref),d)};heaps.push(hds);res.push(t.clone());Some(d)}else{None};
 Some((views,depth,field?,heaps,res))
}
pub(super) fn direct(s:&mut State,list:&HostList,l:&ID3D12GraphicsCommandList6,x:u32){
 let f=crate::passframe::list_frame();let Some(first)=native_trace::admission_sample(f)else{return};
 let Some(a)=s.obj_mesh_args.take()else{return};if a.frame!=f||a.epoch==0||a.epoch!=s.recording||a.pso!=s.host_pipeline||!a.valid||!(1..=64).contains(&x){return}
 let Some(p)=crate::pipeline::host_pipeline(s.pipeline as This)else{return};if !p.mesh||p.stages.len()!=2||p.stages[0].shader.hash!=M||p.stages[1].shader.hash!=P{return}
 // Census the exact source ranges before allocating or issuing any private GPU work.
 let Some((registered,native))=s.native_slot_heap else{tickets::unknown(first,f,list.list.as_raw()as usize,a.epoch,Reject{why:"heap_id",slot:0,root:None});return};
 let src=crate::descriptor::with_heap(registered,|g|->Result<Owners,Reject>{
    let h=g.native_trace_host_if_made().ok_or(Reject{why:"native_heap_missing",slot:0,root:None})?;
    if h.heap.as_raw()as usize!=native||g.samplers(){return Err(Reject{why:"native_heap_changed",slot:0,root:None})}
    owners(s,g,h,&a)
 }).unwrap_or(Err(Reject{why:"guest_heap_unregistered",slot:0,root:None}));
 let sources=match src{Ok(o)=>o,Err(e)=>{tickets::unknown(first,f,list.list.as_raw()as usize,a.epoch,e);return}};
 if let Some(sh)=sources.inst_writer.as_ref().and_then(std::sync::Weak::upgrade) && sh.buffer==sources.ranges[1].r && sources.current()&&crate::instance_writer::watch(first,f,s.recording,list.list.as_raw()as usize,sources.indices[1],&sh,sources.ranges[1].off,sources.ranges[1].n){list.instance_prior_edges(first,f,s.recording,&sh,sources.ranges[1].off);}
 let id=sources.id();
 if !tickets::reserve(first,f,list.list.as_raw()as usize,a.epoch,id){return}
 let outcome=(||->Result<(),String>{
  if s.tables_gone||!s.host_heaps_set||s.heaps!=s.host_heaps||!s.targets_set||s.host_roots[0]!=p.root.as_raw()as usize||
    p.scene_rt_flags[4]&3!=3||s.scissors.len()!=1||s.viewports.len()!=1{return Err("graphics_state".into())}
  let v=&s.viewports[0];let sc=&s.scissors[0];if [v.TopLeftX,v.TopLeftY,v.Width,v.Height,v.MinDepth,v.MaxDepth]!=[0.,0.,2560.,1440.,0.,1.]||sc.left!=0||sc.top!=0||sc.right!=2560||sc.bottom!=1440{return Err("viewport".into())}
  let ps=private(p)?;let host=crate::host::host().ok_or("host")?;
  let(ret,depth,field,_cpu_heaps,targets)=restore_om(s,host).ok_or("nonrestorable_om")?;
  let size=source::header()as u64+u64::from(x)*128*(source::stride() as u64);let dest=host.uav_buffer(size).ok_or("private_uav")?;let back=host.read_back_buffer(size).ok_or("private_readback")?;
  let (zero,ptr)=host.upload_buffer(size).ok_or("private_init")?;if ptr.is_null(){return Err("private_init_map".into())}
  unsafe{std::ptr::write_bytes(ptr,0,size as usize)}
  let holding=list.list.cast::<ID3D12CommandList>().map_err(|e|e.to_string())?;
  let slot=crate::descriptor::with_heap(registered,|g|{let h=g.native_trace_host_if_made()?;if h.heap.as_raw()as usize!=native||g.samplers(){return None}
    let k=h.dynamic(1)?;s.dynamic.push((std::ptr::from_ref(g)as usize,k,1));h.raw_uav_at(k,&dest,0,size);Some(k)}).flatten().ok_or("private_descriptor")?;
  let inc=source::on().then(||list.mesh_prior_copy(&sources.ranges[1].r,sources.ranges[1].off,sources.ranges[1].n)).flatten();
  let mut ticket=tickets::new_ticket(first,f,x,a.epoch,holding,back.clone(),field,Some(sources))?;ticket.edge=inc;
  // All fallible operations finish before altering any original graphics state. Same root and heaps throughout.
  list.keep(&zero);list.keep(&dest);list.keep(&back);list.keep(&ps);list.keep(&p.pso);for t in &targets{list.keep(t)}
  tickets::issued(ticket);
  let barrier=crate::host::transition;
  unsafe{l.ResourceBarrier(&[barrier(&dest,D3D12_RESOURCE_STATE_COMMON,D3D12_RESOURCE_STATE_COPY_DEST)]);
   l.CopyBufferRegion(&dest,0,&zero,0,size);l.ResourceBarrier(&[barrier(&dest,D3D12_RESOURCE_STATE_COPY_DEST,D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
   l.OMSetRenderTargets(0,None,false,None);l.RSSetScissorRects(&[RECT::default()]);l.SetPipelineState(&ps);
   l.SetGraphicsRoot32BitConstant(0,slot,11);l.DispatchMesh(x,1,1);l.SetGraphicsRoot32BitConstant(0,0,11);
   l.SetPipelineState(&p.pso);l.RSSetScissorRects(&s.scissors);l.OMSetRenderTargets(ret.len()as u32,Some(ret.as_ptr()),false,depth.as_ref().map(std::ptr::from_ref));
   l.ResourceBarrier(&[barrier(&dest,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE)]);l.CopyBufferRegion(&back,0,&dest,0,size)}
  Ok(())
 })();
 if let Err(reason)=outcome{tickets::failed(first,f,id);tracing::info!(target:"victory_gpu::native_taa",frame=f,groups=x,%reason,"NTOBJECT_SKIP");}
}
