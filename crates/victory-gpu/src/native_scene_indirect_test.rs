use super::*;
use windows::core::{Interface,s};
use windows::Win32::Graphics::{Direct3D::*,Dxgi::*};
const CS:&str=r#"
#define RS "RootFlags(0),UAV(u0),RootConstants(num32BitConstants=1,b0)"
RWByteAddressBuffer output:register(u0); cbuffer Index:register(b0){uint index;};
[RootSignature(RS)] [numthreads(1,1,1)] void main(uint3 t:SV_DispatchThreadID){
if(all(t==0)) {uint old;output.InterlockedAdd(index*4,1,old);} }"#;
const VS:&str=r#"
#define RS "RootFlags(0),UAV(u0),RootConstants(num32BitConstants=1,b0)"
RWByteAddressBuffer output:register(u0);cbuffer Index:register(b0){uint index;};
[RootSignature(RS)] float4 main(uint v:SV_VertexID):SV_Position{
  if(v%3==0){uint old;output.InterlockedAdd(index*4,1,old);}
  return float4((v%3==1)?2:-1,(v%3==2)?2:-1,0.5,1); }"#;
fn buf(d:&ID3D12Device,heap:D3D12_HEAP_TYPE,flags:D3D12_RESOURCE_FLAGS,state:D3D12_RESOURCE_STATES)->ID3D12Resource{
 let h=D3D12_HEAP_PROPERTIES{Type:heap,CreationNodeMask:1,VisibleNodeMask:1,..Default::default()};
 let r=D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_BUFFER,Width:32,Height:1,DepthOrArraySize:1,MipLevels:1,
  SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Layout:D3D12_TEXTURE_LAYOUT_ROW_MAJOR,Flags:flags,..Default::default()};
 let mut b=None;unsafe{d.CreateCommittedResource(&h,D3D12_HEAP_FLAG_NONE,&r,state,None,&mut b)}.unwrap();b.unwrap()
}
#[test]
fn r14s_warp_real_split_direct_lists_run_exactly_one_temporal_tone_and_finish(){ exercise(false) }
#[test]fn r14ab_warp_closed_side_last_check_preserves_native_then_refuses_post_send_retry(){exercise(true)}
fn exercise(final_window:bool){
 unsafe {
 let a=crate::host::warp_adapter().expect("explicit DXGI software adapter required; no hardware fallback");
 let adapter=a.cast::<IDXGIAdapter1>().unwrap().GetDesc1().unwrap();
 assert_ne!(adapter.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32,0);
 let mut device=None;D3D12CreateDevice(&a,D3D_FEATURE_LEVEL_12_0,&mut device).unwrap();
 let d:ID3D12Device=device.unwrap();
 let q:ID3D12CommandQueue=d.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC{Type:D3D12_COMMAND_LIST_TYPE_DIRECT,..Default::default()}).unwrap();
 let f:ID3D12Fence=d.CreateFence(0,D3D12_FENCE_FLAG_NONE).unwrap();
 let cs=crate::host::compile(CS,s!("main"),s!("cs_5_1")).unwrap();
 let vs=crate::host::compile(VS,s!("main"),s!("vs_5_1")).unwrap();
 let root=crate::pipeline::create_root_signature(&d,&cs,"late CPU software split test").unwrap();
 let csp:ID3D12PipelineState=d.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC{
    pRootSignature:std::mem::transmute_copy(&root),CS:D3D12_SHADER_BYTECODE{pShaderBytecode:cs.as_ptr().cast(),BytecodeLength:cs.len()},..Default::default()}).unwrap();
 let raster=D3D12_RASTERIZER_DESC{FillMode:D3D12_FILL_MODE_SOLID,CullMode:D3D12_CULL_MODE_NONE,DepthClipEnable:true.into(),..Default::default()};
 let gp:ID3D12PipelineState=d.CreateGraphicsPipelineState(&D3D12_GRAPHICS_PIPELINE_STATE_DESC{
    pRootSignature:std::mem::transmute_copy(&root),VS:D3D12_SHADER_BYTECODE{pShaderBytecode:vs.as_ptr().cast(),BytecodeLength:vs.len()},
    RasterizerState:raster,PrimitiveTopologyType:D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,SampleMask:u32::MAX,SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},..Default::default()}).unwrap();
 for (i,way) in [None,Some(Way::Native),Some(Way::Strict)].into_iter().enumerate(){
    let w=Switch::new(&d).unwrap();
    let mut terminal=crate::streamline::strict_router::two::SoftwareWindow::default();
    let b=buf(&d,D3D12_HEAP_TYPE_DEFAULT,D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_DEST);
    let zero=buf(&d,D3D12_HEAP_TYPE_UPLOAD,D3D12_RESOURCE_FLAG_NONE,D3D12_RESOURCE_STATE_GENERIC_READ);
    let read=buf(&d,D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_FLAG_NONE,D3D12_RESOURCE_STATE_COPY_DEST);
    let mut p=std::ptr::null_mut();zero.Map(0,None,Some(&mut p)).unwrap();std::ptr::write_bytes(p.cast::<u8>(),0,32);zero.Unmap(0,None);
    let alloc=||->ID3D12CommandAllocator{d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap()};
    let ax=alloc();let ay=alloc();
    let l:ID3D12GraphicsCommandList=d.CreateCommandList(0,D3D12_COMMAND_LIST_TYPE_DIRECT,&ax,None).unwrap();
    let g:ID3D12GraphicsCommandList=d.CreateCommandList(0,D3D12_COMMAND_LIST_TYPE_DIRECT,&ay,None).unwrap();
    l.CopyBufferRegion(&b,0,&zero,0,32);l.ResourceBarrier(&[crate::host::transition(&b,D3D12_RESOURCE_STATE_COPY_DEST,D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
    l.SetPipelineState(&csp);l.SetComputeRootSignature(&root);l.SetComputeRootUnorderedAccessView(0,b.GetGPUVirtualAddress());
    for(n,m)in [Way::Native,Way::Strict].into_iter().enumerate(){l.SetComputeRoot32BitConstant(1,n as u32,0);w.issue(&l,m,Op::Temporal);}
    l.Close().unwrap();g.SetGraphicsRootSignature(&root);g.SetPipelineState(&gp);g.SetGraphicsRootUnorderedAccessView(0,b.GetGPUVirtualAddress());
    g.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    g.RSSetViewports(&[D3D12_VIEWPORT{Width:4.,Height:4.,MaxDepth:1.,..Default::default()}]);
    g.RSSetScissorRects(&[windows::Win32::Foundation::RECT{right:4,bottom:4,..Default::default()}]);
    for(j,op)in [Op::Tone,Op::Finish].into_iter().enumerate(){for(n,m)in [Way::Native,Way::Strict].into_iter().enumerate(){
       g.SetGraphicsRoot32BitConstant(1,(2+2*j+n)as u32,0);w.issue(&g,m,op);}}
    g.ResourceBarrier(&[crate::host::transition(&b,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
    g.CopyBufferRegion(&read,0,&b,0,32);g.Close().unwrap();
    // Keep a genuinely closed empty list in the original producer array. Its allocator
    // is not reset. Only the strict arm is reopened and gets an unconditional marker.
    let alloc:ID3D12CommandAllocator=d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
    let side:ID3D12GraphicsCommandList=d.CreateCommandList(0,D3D12_COMMAND_LIST_TYPE_DIRECT,&alloc,None).unwrap();
    side.Close().unwrap();
    if final_window{
      let make=terminal.choose(true,way==Some(Way::Strict)).unwrap();
      if make{
        side.Reset(&alloc,None).unwrap();side.SetPipelineState(&csp);side.SetComputeRootSignature(&root);
        side.SetComputeRootUnorderedAccessView(0,b.GetGPUVirtualAddress());side.SetComputeRoot32BitConstant(1,6,0);side.Dispatch(1,1,1);
        side.Close().unwrap();
      }
      w.seal(if make{Way::Strict}else{Way::Native}).unwrap();
    }else if let Some(way)=way {w.seal(way).unwrap();assert!(w.seal(way).is_err());}
    let n=1+2*i as u64;if final_window{q.ExecuteCommandLists(&[Some(l.cast().unwrap()),Some(side.cast().unwrap())])}else{q.ExecuteCommandLists(&[Some(l.cast().unwrap())])};q.Signal(&f,n).unwrap();
    if final_window{assert!(terminal.choose(true,false).is_err());}
    q.ExecuteCommandLists(&[Some(g.cast().unwrap())]);q.Signal(&f,n+1).unwrap();
    f.SetEventOnCompletion(n+1,windows::Win32::Foundation::HANDLE::default()).unwrap();let done=f.GetCompletedValue();assert!(done>=n+1&&done!=u64::MAX);
    let mut p=std::ptr::null_mut();read.Map(0,Some(&D3D12_RANGE{Begin:0,End:32}),Some(&mut p)).unwrap();
    let mut counts=[0u32;8];std::ptr::copy_nonoverlapping(p.cast::<u32>(),counts.as_mut_ptr(),8);
    read.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}));
    let expected=if way==Some(Way::Strict){[0,1,0,1,0,1,u32::from(final_window),0]}else{[1,0,1,0,1,0,0,0]};
    assert_eq!(counts,expected);println!("WARP split choice={way:?} actual signal={} counts={counts:?}",n+1);
 }
 }
}
