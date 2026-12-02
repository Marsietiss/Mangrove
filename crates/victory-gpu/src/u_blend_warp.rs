// Same Raw::start/finish/resolve/count as the production observer, WARP only.
#[test]fn r14u_blend_cover_real_warp_exact_single_draw_and_zero(){
 use windows::Win32::Graphics::{Direct3D::{Fxc::D3DCompile,ID3DBlob,D3D_FEATURE_LEVEL_11_0,D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST},Dxgi::Common::*};
 use windows::{core::{s,PCSTR},Win32::Foundation::RECT};
 let warp=crate::host::warp_adapter().expect("verified software adapter required; no hardware fallback");
 unsafe{
 let mut dev=None;D3D12CreateDevice(&warp,D3D_FEATURE_LEVEL_11_0,&mut dev).unwrap();let d:ID3D12Device=dev.unwrap();
 let q:ID3D12CommandQueue=d.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
 let alloc:ID3D12CommandAllocator=d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
 let l:ID3D12GraphicsCommandList=d.CreateCommandList(0,D3D12_COMMAND_LIST_TYPE_DIRECT,&alloc,None).unwrap();
 let f:ID3D12Fence=d.CreateFence(0,D3D12_FENCE_FLAG_NONE).unwrap();
 let create=|ty,desc:&D3D12_RESOURCE_DESC,st|{let mut v=None;d.CreateCommittedResource(&D3D12_HEAP_PROPERTIES{Type:ty,CreationNodeMask:1,VisibleNodeMask:1,..Default::default()},D3D12_HEAP_FLAG_NONE,desc,st,None,&mut v).unwrap();let r:ID3D12Resource=v.unwrap();r};
 let buf=D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_BUFFER,Width:32,Height:1,DepthOrArraySize:1,MipLevels:1,SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Layout:D3D12_TEXTURE_LAYOUT_ROW_MAJOR,..Default::default()};
 let rb=create(D3D12_HEAP_TYPE_READBACK,&buf,D3D12_RESOURCE_STATE_COPY_DEST);let upload=create(D3D12_HEAP_TYPE_UPLOAD,&buf,D3D12_RESOURCE_STATE_GENERIC_READ);
 let mut ptr=std::ptr::null_mut();upload.Map(0,Some(&D3D12_RANGE{Begin:0,End:0}),Some(&mut ptr)).unwrap();
 for(i,v)in [u64::MAX,COOKIE,u64::MAX,COOKIE].into_iter().enumerate(){ptr.cast::<u64>().add(i).write_unaligned(v)}
 upload.Unmap(0,None);l.CopyBufferRegion(&rb,0,&upload,0,32);
 let src=r#"[RootSignature("")]float4 vs(uint i:SV_VertexID):SV_Position{float2 uv=float2((i<<1)&2,i&2);return float4(uv*float2(2,-2)+float2(-1,1),0.5,1);}
 [RootSignature("")]void ps(out float4 a:SV_Target0,out float4 b:SV_Target1,out float4 c:SV_Target2){a=b=c=float4(0,0,0,1);}"#;
 let compile=|entry:PCSTR,kind:PCSTR|{let mut b=None;D3DCompile(src.as_ptr().cast(),src.len(),s!("coverage"),None,None,entry,kind,0,0,&mut b,None).unwrap();let b:ID3DBlob=b.unwrap();b};
 let(v,p)=(compile(s!("vs"),s!("vs_5_1")),compile(s!("ps"),s!("ps_5_1")));
 let code=|v:&ID3DBlob|D3D12_SHADER_BYTECODE{pShaderBytecode:v.GetBufferPointer(),BytecodeLength:v.GetBufferSize()};
 let root=crate::pipeline::create_root_signature(&d,std::slice::from_raw_parts(v.GetBufferPointer().cast(),v.GetBufferSize()),"blend coverage WARP fixture").unwrap();
 let format=DXGI_FORMAT_R16G16B16A16_FLOAT;
 let mut pd=D3D12_GRAPHICS_PIPELINE_STATE_DESC{pRootSignature:std::mem::ManuallyDrop::new(Some(root.clone())),VS:code(&v),PS:code(&p),RasterizerState:D3D12_RASTERIZER_DESC{FillMode:D3D12_FILL_MODE_SOLID,CullMode:D3D12_CULL_MODE_NONE,DepthClipEnable:true.into(),..Default::default()},SampleMask:u32::MAX,
  PrimitiveTopologyType:D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,NumRenderTargets:3,SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},..Default::default()};
 let desc=D3D12_RENDER_TARGET_BLEND_DESC{BlendEnable:true.into(),SrcBlend:D3D12_BLEND_ONE,DestBlend:D3D12_BLEND_ONE,
  BlendOp:D3D12_BLEND_OP_ADD,SrcBlendAlpha:D3D12_BLEND_ONE,DestBlendAlpha:D3D12_BLEND_ONE,BlendOpAlpha:D3D12_BLEND_OP_ADD,RenderTargetWriteMask:7,..Default::default()};
 assert!(taggable(4,&desc));assert!(!taggable(3,&desc));pd.BlendState.IndependentBlendEnable=true.into();
 for i in 0..3{pd.RTVFormats[i]=format;pd.BlendState.RenderTarget[i]=desc}enable_tag(&mut pd.BlendState.RenderTarget[2]);
 let pipeline:ID3D12PipelineState=d.CreateGraphicsPipelineState(&pd).unwrap();std::mem::ManuallyDrop::drop(&mut pd.pRootSignature);
 let rt:[ID3D12Resource;3]=std::array::from_fn(|_|create(D3D12_HEAP_TYPE_DEFAULT,&D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_TEXTURE2D,Width:16,Height:32,DepthOrArraySize:1,MipLevels:1,Format:format,SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Flags:D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,..Default::default()},D3D12_RESOURCE_STATE_RENDER_TARGET));
 let h:ID3D12DescriptorHeap=d.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC{Type:D3D12_DESCRIPTOR_HEAP_TYPE_RTV,NumDescriptors:3,..Default::default()}).unwrap();
 let rtv=h.GetCPUDescriptorHandleForHeapStart();let rtvs:[D3D12_CPU_DESCRIPTOR_HANDLE;3]=std::array::from_fn(|i|D3D12_CPU_DESCRIPTOR_HANDLE{ptr:rtv.ptr+i*d.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV)as usize});
 for i in 0..3{d.CreateRenderTargetView(&rt[i],None,rtvs[i])}l.OMSetRenderTargets(3,Some(rtvs.as_ptr()),false,None);
 l.SetGraphicsRootSignature(&root);l.SetPipelineState(&pipeline);l.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
 l.RSSetViewports(&[D3D12_VIEWPORT{Width:16.,Height:32.,MaxDepth:1.,..Default::default()}]);
 let pos=Raw::new(&d,rb.clone(),0,&l).unwrap();let zero=Raw::new(&d,rb.clone(),16,&l).unwrap();assert_eq!(pos.count(),None);
 let rect=|left,top,right,bottom|RECT{left,top,right,bottom};
 l.RSSetScissorRects(&[rect(0,0,16,32)]);l.DrawInstanced(3,1,0,0); // preceding full draw must not be counted
 for &r in &rtvs{l.ClearRenderTargetView(r,&[0.25,0.25,0.25,1.],None)}
 l.RSSetScissorRects(&[rect(3,4,8,7)]);pos.start(&l);l.DrawInstanced(3,1,0,0);pos.finish(&l);
 l.RSSetScissorRects(&[rect(0,0,0,0)]);zero.start(&l);l.DrawInstanced(3,1,0,0);zero.finish(&l);
 let image=create(D3D12_HEAP_TYPE_READBACK,&D3D12_RESOURCE_DESC{Width:3*32*256,..buf},D3D12_RESOURCE_STATE_COPY_DEST);
 for i in 0..3{
  l.ResourceBarrier(&[crate::host::transition(&rt[i],D3D12_RESOURCE_STATE_RENDER_TARGET,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
  let src=D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::transmute_copy(&rt[i]),Type:D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{SubresourceIndex:0}};
  let dst=D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::transmute_copy(&image),Type:D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{PlacedFootprint:D3D12_PLACED_SUBRESOURCE_FOOTPRINT{Offset:(i*32*256)as u64,Footprint:D3D12_SUBRESOURCE_FOOTPRINT{Format:format,Width:16,Height:32,Depth:1,RowPitch:256}}}};
  l.CopyTextureRegion(&dst,0,0,0,&src,None);l.ResourceBarrier(&[crate::host::transition(&rt[i],D3D12_RESOURCE_STATE_COPY_SOURCE,D3D12_RESOURCE_STATE_RENDER_TARGET)]);
 }
 l.RSSetScissorRects(&[rect(0,0,16,32)]);l.DrawInstanced(3,1,0,0); // following draw also must not be counted
 l.Close().unwrap();q.ExecuteCommandLists(&[Some(l.cast().unwrap())]);q.Signal(&f,1).unwrap();
 let start=std::time::Instant::now();while f.GetCompletedValue()<1{assert!(start.elapsed()<std::time::Duration::from_secs(10));std::thread::sleep(std::time::Duration::from_millis(3))}
 assert_ne!(f.GetCompletedValue(),u64::MAX);println!("verified WARP, two full bracketing draws excluded; query={:?}/{:?}",pos.count(),zero.count());
 assert_eq!((pos.count(),zero.count()),(Some(15),Some(0)));
 let planes:[Vec<u8>;3]=std::array::from_fn(|i|map(&image,i*32*256,32*256,|b|b.chunks_exact(256).flat_map(|r|r[..128].to_vec()).collect()).unwrap());
 let seed:Vec<_>=(0..16*32).flat_map(|_|[0,52,0,52,0,52,0,60]).collect();assert_eq!(planes[0],seed);assert_eq!(planes[1],seed);
 let mut rows=[0;32];rows[4..7].fill(5);assert_eq!(super::super::witness::compare(&planes[0],&planes[1],&planes[2]),Some([0,0,0,512]));
 let r=bounds(pos.count().unwrap(),&seed,&planes[0],&planes[2],16,true).unwrap();assert_eq!((r.lower,r.upper,r.covered,r.unknown),(15,15,rows,[0;32]));
 let rows_only=bounds_opt(None,&seed,&planes[0],&planes[2],16,true).unwrap();
 assert_eq!((rows_only.lower,rows_only.upper,rows_only.covered,rows_only.unknown),(15,15,rows,[0;32]));
 println!("Independent sampled bounds without passing a whole-draw count: 15/512, exact by row");
 println!("three actual FP16 targets; native==reference==seed, 0 changed RGB, exactly 15 / 512 covered texels (5 on rows 4,5,6)");

 }}
