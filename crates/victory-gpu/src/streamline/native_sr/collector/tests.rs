use super::*;
use windows::Win32::{Foundation::RECT,Graphics::Dxgi::*};
use std::time::{Duration,Instant};

#[test]
fn r14k_retirement_requires_completed_own_fence_and_original_generation(){
    for done in [None,Some((0,0)),Some((3,4)),Some((u64::MAX,4))]{
        assert_eq!(retirement(done,||panic!("no live proof for pending work")),EARLY);
    }
    assert_eq!(retirement(Some((4,4)),||false),CHANGED);
    assert_eq!(retirement(Some((5,4)),||true),CERTIFIED);
}

const BASE:f32=0.125;
const MARK:f32=0.625;
fn rect(i:usize,shift:i32,roi:bool)->RECT {
    // Fixture oracle: precomputed from the declared example, not the implementation's table.
    let (x,y)=if roi{([144,432,652,804,956,1108,1528,2216][i%8],[120,314,462,610,758,1136][i/8])}
      else{((2*(i%8) as i32+1)*2560/16,(2*(i/8) as i32+1)*1440/12)};
    RECT{left:x-5+shift,top:y-3+shift,right:x+2+shift,bottom:y+4+shift}
}
const CHECK:&str=r#"
#define RS "DescriptorTable(SRV(t0)),UAV(u0)"
Texture2D<float> z:register(t0); RWByteAddressBuffer dst:register(u0);
[RootSignature(RS)] [numthreads(1,1,1)] void main(){dst.Store(0,asuint(z.Load(int3(160,120,0))));}
"#;
#[test]
#[ignore="physical 4090 only; no game; private debug-layer fixture"]
fn exact_depth_tiles_and_rebind(){
    assert_eq!(std::env::var("VICTORY_GEOMETRY_FIXTURE_CHILD").as_deref(),Ok("1"));
    assert_eq!(std::env::var("VICTORY_D3D12_DEBUG").as_deref(),Ok("1"));
    assert!(std::env::var_os("VICTORY_NATIVE_MOTION_SAMPLE_RECT").is_none());
    fixture(false)
}
#[test] #[ignore="private software-only process with independently declared sample coordinates"]
fn r14u_shared_grid_warp_readback(){
    assert_eq!(std::env::var("VICTORY_D3D12_WARP").as_deref(),Ok("1"));
    assert_eq!(std::env::var("VICTORY_NATIVE_MOTION_SAMPLE_RECT").as_deref(),Ok("576,240,1184,832"));
    fixture(true)
}
fn fixture(roi:bool){
    let h=crate::host::host().expect("real D3D12 host");let dev=&h.device;
    unsafe{
    let adapter=CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap()
        .EnumAdapterByLuid::<IDXGIAdapter1>(dev.GetAdapterLuid()).unwrap().GetDesc1().unwrap();
    if roi{assert_ne!(adapter.Flags&DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32,0,"WARP only")}else{assert!(String::from_utf16_lossy(&adapter.Description).contains("RTX 4090") &&
        adapter.Flags&DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32==0);}
    let iq=dev.cast::<ID3D12InfoQueue>().ok();if !roi{assert!(iq.is_some(),"physical debug layer required")}
     if let Some(q)=&iq{q.ClearStoredMessages();}
    let l=h.new_list().unwrap();
    let heap=|ty,flags|->ID3D12DescriptorHeap{dev.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC{
        Type:ty,NumDescriptors:1,Flags:flags,NodeMask:0}).unwrap()};
    let srv=heap(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE);
    let dsv=heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV,D3D12_DESCRIPTOR_HEAP_FLAG_NONE);
    let prop=D3D12_HEAP_PROPERTIES{Type:D3D12_HEAP_TYPE_DEFAULT,CreationNodeMask:1,VisibleNodeMask:1,..Default::default()};
    let d=D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_TEXTURE2D,Width:2560,Height:1440,
        DepthOrArraySize:1,MipLevels:1,Format:DXGI_FORMAT_R32G8X24_TYPELESS,
        SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Flags:D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,..Default::default()};
    let mut res:Option<ID3D12Resource>=None;
    dev.CreateCommittedResource(&prop,D3D12_HEAP_FLAG_NONE,&d,D3D12_RESOURCE_STATE_DEPTH_WRITE,None,&mut res).unwrap();
    let z=res.unwrap();let cpu=dsv.GetCPUDescriptorHandleForHeapStart();let gpu=srv.GetGPUDescriptorHandleForHeapStart();
    let dv=D3D12_DEPTH_STENCIL_VIEW_DESC{Format:DXGI_FORMAT_D32_FLOAT_S8X24_UINT,ViewDimension:D3D12_DSV_DIMENSION_TEXTURE2D,..Default::default()};
    dev.CreateDepthStencilView(&z,Some(&dv),cpu);
    let sv=D3D12_SHADER_RESOURCE_VIEW_DESC{Format:DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,ViewDimension:D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping:D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,Anonymous:D3D12_SHADER_RESOURCE_VIEW_DESC_0{Texture2D:D3D12_TEX2D_SRV{
            MipLevels:1,PlaneSlice:0,..Default::default()}}};
    dev.CreateShaderResourceView(&z,Some(&sv),srv.GetCPUDescriptorHandleForHeapStart());
    let pipe=pass(dev).expect("real tile pipeline");
    let control=if roi{CHECK.replace("160,120","144,120")}else{CHECK.to_owned()};
    let c=crate::host::compile(&control,s!("main"),s!("cs_5_1")).unwrap();
    let orig=crate::pipeline::create_root_signature(dev,&c,"depth control reader").unwrap();
    let state=dev.CreateComputePipelineState::<ID3D12PipelineState>(&D3D12_COMPUTE_PIPELINE_STATE_DESC{
        pRootSignature:std::mem::transmute_copy(&orig),CS:D3D12_SHADER_BYTECODE{
            pShaderBytecode:c.as_ptr().cast(),BytecodeLength:c.len()},..Default::default()}).unwrap();
    let write=D3D12_RESOURCE_STATE_DEPTH_WRITE;let read=D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    let barrier=crate::host::transition;
    let mut stored=Vec::new();
    l.list.SetDescriptorHeaps(&[Some(srv.clone())]);
    for f in 0..2 {
        let shift=if f==0{0}else{6};
        if f>0 {l.list.ResourceBarrier(&[barrier(&z,read,write)])}
        l.list.ClearDepthStencilView(cpu,D3D12_CLEAR_FLAG_DEPTH|D3D12_CLEAR_FLAG_STENCIL,BASE,197,None);
        let rectangles:Vec<_>=(0..TILES).map(|i|rect(i,shift,roi)).collect();
        l.list.ClearDepthStencilView(cpu,D3D12_CLEAR_FLAG_DEPTH,MARK,0,Some(&rectangles));
        l.list.ResourceBarrier(&[barrier(&z,write,read)]);
        let out=buffer(dev,false).unwrap();let back=buffer(dev,true).unwrap();let ticket=[100+f as u32,0x1701];
        let normal_out=buffer(dev,false).unwrap();let normal_back=buffer(dev,true).unwrap();
        l.list.SetComputeRootSignature(&orig);l.list.SetPipelineState(&state);
        dispatch_tiles(&l,pipe,gpu,[&out,&back],out.GetGPUVirtualAddress(),ticket,(&orig,&state));
        // Only resend ordinary root arguments; the observer itself restores the root signature and PSO.
        l.list.SetComputeRootDescriptorTable(0,gpu);l.list.SetComputeRootUnorderedAccessView(1,normal_out.GetGPUVirtualAddress());
        l.list.Dispatch(1,1,1);
        l.list.ResourceBarrier(&[barrier(&normal_out,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        l.list.CopyBufferRegion(&normal_back,0,&normal_out,0,4);stored.push((shift,ticket,back,normal_out,normal_back));
    }
    l.list.Close().unwrap();let list=l.list.cast::<ID3D12CommandList>().unwrap();
    let q:ID3D12CommandQueue=dev.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC{Type:D3D12_COMMAND_LIST_TYPE_DIRECT,..Default::default()}).unwrap();
    let fence:ID3D12Fence=dev.CreateFence(0,D3D12_FENCE_FLAG_NONE).unwrap();
    assert_eq!(read_after_signal(&stored[0].2,stored[0].1,&fence,1).unwrap_err(),"depth_fence_incomplete");
    q.ExecuteCommandLists(&[Some(list)]);if q.Signal(&fence,1).is_err(){std::process::abort()}
    let limit=Instant::now()+Duration::from_secs(10);loop{let v=fence.GetCompletedValue();
        if v==u64::MAX || Instant::now()>=limit {std::process::abort()}
         if v>=1{break}std::thread::sleep(Duration::from_millis(2));}
    for (shift,ticket,back,_normal_out,normal_back) in stored{
        assert_eq!(read_after_signal(&back,[ticket[0]+1,ticket[1]],&fence,1).unwrap_err(),"depth_ticket_mismatch");
        let tiles=read_after_signal(&back,ticket,&fence,1).unwrap();assert_eq!(tiles.len(),TILES*PER);
        for tile in tiles.chunks_exact(PER){for y in -12..=12{for x in -12..=12{
            let inside=(-5+shift..2+shift).contains(&x)&&(-3+shift..4+shift).contains(&y);
            assert_eq!(tile[((y+12)*25+x+12) as usize],if inside{MARK}else{BASE});
        }}}
        let mut ptr=std::ptr::null_mut();normal_back.Map(0,Some(&D3D12_RANGE{Begin:0,End:4}),Some(&mut ptr)).unwrap();
        assert!(!ptr.is_null());let v=ptr.cast::<f32>().read_unaligned();normal_back.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}));
        assert_eq!(v,if shift==0{MARK}else{BASE},"ordinary post-reader or depth changed");
    }
    if let Some(iq)=iq{for n in 0..iq.GetNumStoredMessages(){let mut size=0;iq.GetMessage(n,None,&mut size).unwrap();assert!((1..1024*1024).contains(&size));
        let mut msg=vec![0u64;size.div_ceil(8)];let ptr=msg.as_mut_ptr().cast::<D3D12_MESSAGE>();iq.GetMessage(n,Some(ptr),&mut size).unwrap();
        assert!(!matches!((*ptr).Severity,D3D12_MESSAGE_SEVERITY_ERROR|D3D12_MESSAGE_SEVERITY_CORRUPTION),"debug error {:?}",(*ptr).ID);}}
    println!("NTGEOM_FIXTURE_PASS roi_software={roi} frames=2 tiles=96 depth_values=60000 shifted=6 stencil_distinct=true cookie_rejected=true fence_checked=true ordinary_reader=exact");
    }
}
