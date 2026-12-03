//! Independent geometry observations for the *two native reference frames* only.
//! No probe on admitted SDK frames. No depth map, absolute depth, guest pointer, or object ID
//! is exported. Positive matches are depth-pattern motion, not an assertion of whole-field semantics.
use crate::{descriptor::host::sr_provenance::Inputs, draw::State, host::HostList, pipeline::host::HostPipeline};
use windows::{core::{Interface,s},Win32::Graphics::{Direct3D12::*,Dxgi::Common::*}};
use std::sync::{Arc,Mutex,OnceLock,Weak};
use std::sync::atomic::{AtomicBool,AtomicU8,Ordering::{Acquire,Release}};
pub(crate) const TILES: usize = 48;
pub(crate) const PER: usize = 25*25;
const DATA:usize=TILES*PER*4;
use crate::streamline::strict_router::director::bootstrap::collector::subgrid::grid;
const BYTES:usize=DATA+8+8*TILES;
pub(crate) fn on()->bool {
    static ON:OnceLock<bool>=OnceLock::new();
    *ON.get_or_init(||std::env::var("VICTORY_NATIVE_GEOMETRY_TILES").as_deref()==Ok("1")
        && std::env::var("VICTORY_NATIVE_TAA_PHOTOMETRY").as_deref()!=Ok("1"))
}
victory_core::launch_var!("VICTORY_NATIVE_GEOMETRY_TILES", "0", "Depth-pattern motion at 48 fixed windows of the two native reference frames (1; off: none; not with VICTORY_NATIVE_TAA_PHOTOMETRY=1)");
// Read only 48 fixed, predeclared 25Ã—25 windows at the very same native color/motion sites.
// Original view heap remains bound. The typed depth view, not stencil, is the actual table.
const SH:&str=r#"
#define RS "DescriptorTable(SRV(t0)),UAV(u0),RootConstants(num32BitConstants=16,b0)"
cbuffer Ticket : register(b0){uint4 gridWords[4];};
Texture2D<float> zplane : register(t0);
RWByteAddressBuffer result : register(u0);
[RootSignature(RS)] [numthreads(8,8,1)]
void main(uint3 id:SV_DispatchThreadID) {
    if (id.x>=25 || id.y>=25 || id.z>=48) return;
    uint2 size; zplane.GetDimensions(size.x,size.y);
    if(any(size!=uint2(2560,1440)))return;
    if (all(id==uint3(0,0,0))) result.Store2(120000,gridWords[3].zw);
    uint2 tile=uint2(id.z%8,id.z/8);
    uint2 c=uint2(gridWords[tile.x/4][tile.x%4],gridWords[2+tile.y/4][tile.y%4]);
    if(all(id.xy==0)) result.Store2(120008+8*id.z,c);
    uint2 p=c+id.xy-uint2(12,12);
    result.Store((id.z*625+id.y*25+id.x)*4,asuint(zplane.Load(int3(p,0))));
}"#;
struct Pass{device:ID3D12Device,rs:ID3D12RootSignature,pso:ID3D12PipelineState}
fn pass(dev:&ID3D12Device)->Option<&'static Pass>{
    static P:OnceLock<Option<Pass>>=OnceLock::new();
    let p=P.get_or_init(||{
        let b=crate::host::compile(SH,s!("main"),s!("cs_5_1")).ok()?;
        let rs=unsafe{crate::pipeline::create_root_signature(dev,&b,"native motion reference depth tiles")}.ok()?;
        let d=D3D12_COMPUTE_PIPELINE_STATE_DESC{pRootSignature:unsafe{std::mem::transmute_copy(&rs)},
            CS:D3D12_SHADER_BYTECODE{pShaderBytecode:b.as_ptr().cast(),BytecodeLength:b.len()},..Default::default()};
        Some(Pass{device:dev.clone(),rs,pso:unsafe{dev.CreateComputePipelineState(&d)}.ok()?})
    }).as_ref()?;
    (dev.as_raw()==p.device.as_raw()).then_some(p)
}
fn buffer(dev:&ID3D12Device,rb:bool)->Option<ID3D12Resource>{
    let (ty,flags,state)=if rb{(D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_FLAG_NONE,D3D12_RESOURCE_STATE_COPY_DEST)}
        else{(D3D12_HEAP_TYPE_DEFAULT,D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_UNORDERED_ACCESS)};
    let d=D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_BUFFER,Width:BYTES as u64,Height:1,DepthOrArraySize:1,
        MipLevels:1,SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Layout:D3D12_TEXTURE_LAYOUT_ROW_MAJOR,Flags:flags,..Default::default()};
    let h=D3D12_HEAP_PROPERTIES{Type:ty,CreationNodeMask:1,VisibleNodeMask:1,..Default::default()};
    let mut b=None;unsafe{dev.CreateCommittedResource(&h,D3D12_HEAP_FLAG_NONE,&d,state,None,&mut b)}.ok()?;b
}
// A completed private copy outlives its source table. Accept that history only if
// we saw the *first* retirement, under the allocator lock, after its own fence.
const OPEN:u8=0; const CERTIFIED:u8=1; const EARLY:u8=2; const CHANGED:u8=3;
struct Lifetime {inputs:Inputs, submit:OnceLock<(ID3D12Fence,u64)>, first:AtomicU8}
static WATCH:Mutex<Vec<Weak<Lifetime>>>=Mutex::new(Vec::new());
static WATCHING:AtomicBool=AtomicBool::new(false);
fn retirement(done:Option<(u64,u64)>,current:impl FnOnce()->bool)->u8{
    match done {
        Some((completed,goal)) if goal>0 && completed!=u64::MAX && completed>=goal =>
            if current(){CERTIFIED}else{CHANGED},
        _=>EARLY
    }
}
pub(crate) fn before_release(h:&crate::descriptor::host::HostHeap,first:u32,n:u32){
    if !WATCHING.load(Acquire){return}
    let mut w=WATCH.lock().unwrap_or_else(|e|e.into_inner());
    w.retain(|weak|{
        let Some(r)=weak.upgrade()else{return false};
        let i=&r.inputs;
        if i.heap_id==h.heap.as_raw() as usize && r.first.load(Acquire)==OPEN &&
            [i.color.slot,i.depth.slot,i.motion.slot].iter().any(|&s|s.checked_sub(first).is_some_and(|v|v<n)){
            let done=r.submit.get().map(|(f,g)|(unsafe{f.GetCompletedValue()},*g));
            r.first.store(retirement(done,||i.still_current(h)),Release);
        }
        true
    });
    WATCHING.store(!w.is_empty(),Release);
}
pub(crate) struct Capture { life:Arc<Lifetime>, registered:usize, back:ID3D12Resource, ticket:[u32;2] }
impl Capture{
    pub(crate) fn submitted(&self,f:&ID3D12Fence,goal:u64){
        if self.life.submit.set((f.clone(),goal)).is_err(){self.life.first.store(EARLY,Release)}
    }
    pub(crate) fn map(self, fence:&ID3D12Fence, goal:u64)->Result<(Vec<f32>,&'static str),&'static str>{
        if !self.life.submit.get().is_some_and(|(f,g)|*g==goal && f==fence){return Err("depth_submission_mismatch")}
        let current=crate::descriptor::with_heap(self.registered,|g|g.native_trace_host_if_made()
            .is_some_and(|h|self.life.inputs.still_current(h)))==Some(true);
        let proof=match self.life.first.load(Acquire){
            CERTIFIED=>"verified_at_fenced_retirement",
            OPEN if current=>"current_at_poll",
            OPEN=>return Err("changed_without_retirement_receipt"),
            EARLY=>return Err("retired_before_observed_fence"),
            _=>return Err("changed_before_fenced_retirement")
        };
        Ok((read_after_signal(&self.back,self.ticket,fence,goal)?,proof))
    }
}
fn read_after_signal(back:&ID3D12Resource,ticket:[u32;2],fence:&ID3D12Fence,goal:u64)->Result<Vec<f32>,&'static str>{
        let complete=unsafe{fence.GetCompletedValue()};
        if goal==0 || complete==u64::MAX || complete<goal{return Err("depth_fence_incomplete")}
        let mut p=std::ptr::null_mut();
        unsafe{back.Map(0,Some(&D3D12_RANGE{Begin:0,End:BYTES}),Some(&mut p))}.map_err(|_|"depth_map_failed")?;
        // We own this exact private readback. Never map target memory, or read before the real signal.
        let result=if p.is_null(){Err("depth_map_null")}else{
            let bytes=unsafe{std::slice::from_raw_parts(p.cast::<u8>(),BYTES)};
            let stamp=[u32::from_le_bytes(bytes[DATA..DATA+4].try_into().unwrap()),
                       u32::from_le_bytes(bytes[DATA+4..DATA+8].try_into().unwrap())];
            // A skipped/predicated dispatch or copy cannot yield an untouched zero buffer as genuine samples.
            if stamp!=ticket{Err("depth_ticket_mismatch")}
            else if !grid::active([2560,1440]).is_some_and(|g|g.matches_echo(&bytes[DATA+8..])){Err("depth_sample_coordinate_mismatch")}
            else{Ok(unsafe{std::slice::from_raw_parts(p.cast::<f32>(),DATA/4)}.to_vec())}
        };
        unsafe{back.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}));}result
}
pub(crate) fn record(s:&State,l:&HostList,p:&HostPipeline,shape:[u32;3],registered:usize,
    color:&ID3D12Resource,velocity:&ID3D12Resource)->Result<Capture,&'static str>{
    if shape!=[320,180,1] || unsafe{l.list.GetType()}!=D3D12_COMMAND_LIST_TYPE_DIRECT{return Err("non-primary grid/list")}
    if grid::active([2560,1440]).is_none(){return Err("invalid_predeclared_motion_region")}
    let prep=s.native_taa_prepared(l,p,shape).ok_or("missing authored bind")?;
    if !s.native_taa_prepared_current(l,p,shape,&prep){return Err("stale prepared bind")}
    let i=prep.inputs;
    if i.color.copy.texture!=*color || i.motion.copy.texture!=*velocity{return Err("unmatched image/velocity pair")}
    let b=&i.depth;
    let d=unsafe{b.copy.texture.GetDesc()}; let v=&b.srv;
    if b.generation==0 || b.copy.serial==0 || b.copy.base!=0 || b.copy.tiled.is_some() ||
       d.Format!=DXGI_FORMAT_R32G8X24_TYPELESS || d.Width!=2560 || d.Height!=1440 ||
       d.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D || d.MipLevels!=1 || d.DepthOrArraySize!=1 ||
       d.SampleDesc.Count!=1 || d.SampleDesc.Quality!=0 || d.Flags.0&D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0==0 ||
       d.Flags.0&D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0!=0 || v.Format!=DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS ||
       v.ViewDimension!=D3D12_SRV_DIMENSION_TEXTURE2D || v.Shader4ComponentMapping!=D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING{return Err("wrong depth plane")}
    let view=unsafe{v.Anonymous.Texture2D};
    if view.PlaneSlice!=0 || view.MostDetailedMip!=0 || !matches!(view.MipLevels,1|u32::MAX) || view.ResourceMinLODClamp!=0.0 {return Err("wrong depth subview")}
    let state=l.native_sr_copy_state(&b.copy).ok_or("unknown current depth state")?;
    let read=D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0;
    if state.0&read==0 || state.0&!(read|D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0|D3D12_RESOURCE_STATE_DEPTH_READ.0)!=0{return Err("depth not shader-readable")}
    let dev=&crate::host::host().ok_or("host")?.device; let pipe=pass(dev).ok_or("depth sampling pipeline")?;
    let out=buffer(dev,false).ok_or("private output")?;let back=buffer(dev,true).ok_or("private readback")?;
    let addr=unsafe{out.GetGPUVirtualAddress()};if addr==0{return Err("no buffer VA")}
    let table=crate::descriptor::with_heap(registered,|g|{let h=g.native_trace_host_if_made()?;
        if !i.still_current(h){return None}Some(h.gpu_handle(b.slot))}).flatten().filter(|t|t.ptr!=0).ok_or("changed bound depth")?;
    static SERIAL:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(1);
    let v=SERIAL.fetch_update(std::sync::atomic::Ordering::Relaxed,std::sync::atomic::Ordering::Relaxed,|v|v.checked_add(1)).map_err(|_|"exhausted depth ticket")?;
    let ticket=[v as u32,(v>>32) as u32];
    // No descriptor writes, no changes to heaps, no writes/transitions to source.
    let life=Arc::new(Lifetime{inputs:i,submit:OnceLock::new(),first:AtomicU8::new(OPEN)});
    {let mut w=WATCH.lock().unwrap_or_else(|e|e.into_inner());
     w.retain(|v|v.strong_count()!=0);
     if w.len()>=8{return Err("depth_witness_budget")}
     w.push(Arc::downgrade(&life));WATCHING.store(true,Release);}
    l.keep(&life.inputs.depth.copy.texture);
    dispatch_tiles(l,pipe,table,[&out,&back],addr,ticket,(&p.root,&p.pso));
    Ok(Capture{life,registered,back,ticket})
}
fn dispatch_tiles(l:&HostList,pipe:&Pass,table:D3D12_GPU_DESCRIPTOR_HANDLE,[out,back]:[&ID3D12Resource;2],
    addr:u64,ticket:[u32;2],(original_root,original_pso):(&ID3D12RootSignature,&ID3D12PipelineState)){
    l.keep(back);l.keep(out);l.keep(&pipe.rs);l.keep(&pipe.pso);
    unsafe{
        l.list.SetComputeRootSignature(&pipe.rs);l.list.SetPipelineState(&pipe.pso);
        l.list.SetComputeRootDescriptorTable(0,table);l.list.SetComputeRootUnorderedAccessView(1,addr);
        let grid=grid::active([2560,1440]).expect("validated immutable motion grid");
        let constants=grid.constants(ticket);
        l.list.SetComputeRoot32BitConstants(2,16,constants.as_ptr().cast(),0);
        l.list.Dispatch(4,4,48);
        l.list.ResourceBarrier(&[crate::host::transition(out,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        l.list.CopyBufferRegion(back,0,out,0,BYTES as u64);
        l.list.SetComputeRootSignature(original_root);l.list.SetPipelineState(original_pso);
    }
    // Native trace caller MUST invalidate host bind cache after this dispatch.
}

#[cfg(test)] mod tests;
