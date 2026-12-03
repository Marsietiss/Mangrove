//! The native sky/scattering pass just read this raw SRV. Record a bounded
//! non-pixel read in the same list, writing ONLY private diagnostic buffers.
use super::*;
use windows::{core::s,Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC};
#[path="native_sky_basis_logic.rs"]mod logic;
const SIZE:u64=44;
const SHADER:&str=r#"
#define RS "SRV(t0),UAV(u0)"
ByteAddressBuffer input : register(t0);
RWByteAddressBuffer output : register(u0);
[RootSignature(RS)] [numthreads(1,1,1)]
void main(){output.Store4(0,input.Load4(16));output.Store4(16,input.Load4(32));
 output.Store(32,input.Load(48));output.Store2(36,input.Load2(76));}
"#;
const LUX:&str=r#"
#define RS "SRV(t0),UAV(u0)"
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dest : register(u0);
[RootSignature(RS)] [numthreads(1,1,1)]
void main(){dest.Store4(0,src.Load4(0));}
"#;
const ENCODER:&str=r#"
#define RS "UAV(u0),UAV(u1)"
RWByteAddressBuffer src : register(u0);
RWByteAddressBuffer dest : register(u1);
[RootSignature(RS)] [numthreads(1,1,1)]
void main(){dest.Store4(0,src.Load4(0));}
"#;
pub(crate) fn enabled()->bool{static E:OnceLock<bool>=OnceLock::new();*E.get_or_init(||crate::switch::on("VICTORY_NATIVE_SKY_BASIS"))}
victory_core::launch_var!("VICTORY_NATIVE_SKY_BASIS", "0", "The native sky pass's raw SRV basis recorded (1; off: none)");
struct Pass{device:ID3D12Device,root:ID3D12RootSignature,pso:ID3D12PipelineState}
fn compiled(device:&ID3D12Device,flavor:usize)->Option<&'static Pass>{
 static P:[OnceLock<Option<Pass>>;3]=[const{OnceLock::new()};3];let p=P.get(flavor)?.get_or_init(||{
  let cs=crate::host::compile([SHADER,LUX,ENCODER][flavor],s!("main"),s!("cs_5_1")).ok()?;
  let root=unsafe{crate::pipeline::create_root_signature(device,&cs,"private native sky basis")}.ok()?;
  let d=D3D12_COMPUTE_PIPELINE_STATE_DESC{pRootSignature:unsafe{std::mem::transmute_copy(&root)},
    CS:D3D12_SHADER_BYTECODE{pShaderBytecode:cs.as_ptr().cast(),BytecodeLength:cs.len()},..Default::default()};
  let pso=unsafe{device.CreateComputePipelineState(&d)}.ok()?;Some(Pass{device:device.clone(),root,pso})
 }).as_ref()?;(p.device==*device).then_some(p)
}
fn private(device:&ID3D12Device,read:bool)->Option<ID3D12Resource>{
 let(ty,flags,state)=if read{(D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_FLAG_NONE,D3D12_RESOURCE_STATE_COPY_DEST)}
 else{(D3D12_HEAP_TYPE_DEFAULT,D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_UNORDERED_ACCESS)};
 let heap=D3D12_HEAP_PROPERTIES{Type:ty,..Default::default()};let d=D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_BUFFER,
  Width:SIZE,Height:1,DepthOrArraySize:1,MipLevels:1,Layout:D3D12_TEXTURE_LAYOUT_ROW_MAJOR,SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Flags:flags,..Default::default()};
 let mut out=None;unsafe{device.CreateCommittedResource(&heap,D3D12_HEAP_FLAG_NONE,&d,state,None,&mut out)}.ok()?;out
}
struct Packet{frame:u64,recording:u64,role:Role,list:ID3D12CommandList,view:View,scene:Option<ID3D12Resource>,
 read:ID3D12Resource,submit:Option<(usize,u64,ID3D12Fence)>,bad:bool}
#[derive(Default)]struct Book{arm:u64,taken:[[bool;4];2],writer_tickets:[u64;4],writer_window:encoder_window::Window,rows:Vec<Packet>}
static BOOK:LazyLock<Mutex<Book>>=LazyLock::new(Default::default);
static ACTIVE:AtomicBool=AtomicBool::new(false);
pub(crate) fn active()->bool{ACTIVE.load(Acquire)}
pub(super) fn record(s:&State,l:&HostList,p:&HostPipeline,role:Role,v:View,scene:Option<ID3D12Resource>)->Result<(),&'static str>{
 let frame=crate::passframe::list_frame();let arm=arm_frame();
 let j=match role{Role::Sky=>0,Role::Scatter=>1,Role::Read=>2,Role::Set|Role::Compute|Role::Smooth=>3};
 let(mut slots, list)=(BOOK.lock().map_err(|_|"book")?,l.list.cast::<ID3D12CommandList>().map_err(|_|"list")?);
 let duplicate=if role.writer()&&runtime_on(){
  if !slots.writer_window.enter(frame){return Err("writer_window_expired")}
  let k=(frame%4)as usize;let repeat=slots.writer_tickets[k]==frame;slots.writer_tickets[k]=frame;repeat
 }else{
  let k=frame.checked_sub(arm).filter(|i|*i<2&&arm>0).ok_or("outside_arm")? as usize;
  if slots.arm!=arm{slots.arm=arm;slots.taken=[[false;4];2];}
  let repeat=slots.taken[k][j];slots.taken[k][j]=true;repeat
 };
 if duplicate{for row in &mut slots.rows{if row.frame==frame&&(row.role==role||(row.role.writer()&&role.writer())){row.bad=true}}return Err("duplicate_pass")}
 // Only the bounded submission/fence book may release in-flight readbacks.
 // If it fills up, omit the new candidate rather than wait or recycle GPU memory.
 if slots.rows.len()>=12{return Err("encoder_readback_capacity")}
 if !v.valid()||(role.writer() && !unsafe{v.sh.buffer.GetDesc()}.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS))||scene.as_ref()==Some(&v.sh.buffer)||unsafe{l.list.GetType()}!=D3D12_COMMAND_LIST_TYPE_DIRECT{return Err("wrong_or_revoked_source")}
 let lux=!role.survey();let writer=role.writer();let base=unsafe{v.sh.buffer.GetGPUVirtualAddress()};
 let src=if lux{logic::visible::<16>(base,v.off,v.bytes,v.sh.width())}else{logic::visible::<84>(base,v.off,v.bytes,v.sh.width())}.ok_or("source_span")?;
 let d=&crate::host::host().ok_or("no_host")?.device;let pass=compiled(d,if writer{2}else{usize::from(lux)}).ok_or("private_pso")?;
 let uav=private(d,false).ok_or("private_uav")?;let read=private(d,true).ok_or("private_readback")?;
 let dst=unsafe{uav.GetGPUVirtualAddress()};if dst==0||dst%16!=0{return Err("destination_address")}
 l.keep(&v.sh.buffer);if let Some(scene)=&scene{l.keep(scene);}l.keep(&uav);l.keep(&read);l.keep(&pass.root);l.keep(&pass.pso);
 unsafe{
  l.list.SetComputeRootSignature(&pass.root);l.list.SetPipelineState(&pass.pso);
  if writer{
    encoder_barrier(&l.list,&v.sh.buffer);
    l.list.SetComputeRootUnorderedAccessView(0,src);
  }else{l.list.SetComputeRootShaderResourceView(0,src);}
  l.list.SetComputeRootUnorderedAccessView(1,dst);l.list.Dispatch(1,1,1);
  l.list.ResourceBarrier(&[crate::host::transition(&uav,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
  l.list.CopyBufferRegion(&read,0,&uav,0,if lux{16}else{SIZE});l.list.SetComputeRootSignature(&p.root);l.list.SetPipelineState(&p.pso);
 }
 slots.rows.push(Packet{frame,recording:s.recording,role,list,view:v,scene,read,submit:None,bad:false});ACTIVE.store(true,Release);Ok(())
}
unsafe fn encoder_barrier(list:&ID3D12GraphicsCommandList,r:&ID3D12Resource){
 let b=D3D12_RESOURCE_BARRIER{Type:D3D12_RESOURCE_BARRIER_TYPE_UAV,Flags:D3D12_RESOURCE_BARRIER_FLAG_NONE,
   Anonymous:D3D12_RESOURCE_BARRIER_0{UAV:std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER{
   pResource:std::mem::ManuallyDrop::new(unsafe{std::mem::transmute_copy(r)})})}};
 // r is kept by the list, so the borrowed COM reference need not be AddRef'd or released here.
 unsafe{list.ResourceBarrier(&[b])};
}
fn payload<const N:usize>(r:&ID3D12Resource)->Option<[u32;N]>{
 let mut p=std::ptr::null_mut();unsafe{r.Map(0,Some(&D3D12_RANGE{Begin:0,End:N*4}),Some(&mut p))}.ok()?;
 let v=if p.is_null(){None}else{Some(unsafe{std::ptr::read_unaligned(p.cast::<[u32;N]>())})};
 unsafe{r.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}))};v
}
pub(crate) fn reset(l:&HostList){
 if !active(){return}let Ok(id)=l.list.cast::<ID3D12CommandList>()else{return};let Ok(mut b)=BOOK.lock()else{return};
 b.rows.retain(|p|p.submit.is_some()||p.list!=id);ACTIVE.store(!b.rows.is_empty(),Release);
}
pub(crate) fn queue(f:&ID3D12Fence,q:usize,val:u64,lists:&[Option<ID3D12CommandList>]){
 if !active(){return}let Ok(mut b)=BOOK.lock()else{return};
 for p in &mut b.rows{
   let n=lists.iter().flatten().filter(|x|**x==p.list).take(2).count();
   if n!=0{if p.submit.is_some(){p.bad=true}else{
     p.bad|=n!=1||q==0||val==0||val==u64::MAX||!p.view.valid();p.submit=Some((q,val,f.clone()));}}
 }
 retire(&mut b);
}
pub(super) fn poll(){if active()&&let Ok(mut b)=BOOK.lock(){retire(&mut b)}}
fn retire(b:&mut Book){
 b.rows.retain_mut(|p|{
  let Some((queue,goal,own))=p.submit.as_ref()else{return true};let done=unsafe{own.GetCompletedValue()};
  if done!=u64::MAX&&done<*goal{return true}
  if p.role.writer(){
   if !p.bad && done!=u64::MAX && let Some(v)=payload(&p.read).and_then(logic::lux){
     complete_encoder(p.frame,p.recording,p.role,&p.view,(*queue,*goal),own,v);
   } else {tracing::info!(target:"victory_gpu::native_taa",frame=p.frame,recording=p.recording,"NTLUX_ENCODER_DROP");}
  } else if p.role==Role::Read{
    if !p.bad&&done!=u64::MAX && let Some(v)=payload(&p.read).and_then(logic::lux){
      tracing::info!(target:"victory_gpu::native_taa",frame=p.frame,recording=p.recording,queue=*queue,fence=*goal,
        source=p.view.sh.buffer.as_raw()as usize,offset=p.view.off,generation=p.view.generation,words=?v,
        "NTLUX_PAYLOAD exact original temporal T90; scene normalization not assigned");
    }else{tracing::info!(target:"victory_gpu::native_taa",frame=p.frame,recording=p.recording,"NTLUX_PAYLOAD_DROP not a verified raw pair");}
  }else if !p.bad&&done!=u64::MAX&&let Some(v)=payload(&p.read).and_then(logic::packet){
    tracing::info!(target:"victory_gpu::native_taa",frame=p.frame,recording=p.recording,role=?p.role,queue=*queue,fence=*goal,
      scene=?p.scene.as_ref().map(|v|v.as_raw()as usize),source=p.view.sh.buffer.as_raw()as usize,offset=p.view.off,generation=p.view.generation,
      basis=?&v[..9],inverse_extent=?&v[9..],"NTSKY_BASIS original submitted raw SRV; phase convention unresolved");
  }else{tracing::info!(target:"victory_gpu::native_taa",frame=p.frame,recording=p.recording,role=?p.role,"NTSKY_DROP ambiguous submit, retired device or wrong raster payload");}
  false
 });ACTIVE.store(!b.rows.is_empty(),Release)
}

#[cfg(test)]
#[test]
fn r14ao_software_dispatch_reads_only_the_selected_sky_and_lux_payloads(){
 use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
 use windows::Win32::Graphics::Dxgi::{IDXGIAdapter1,DXGI_ADAPTER_FLAG_SOFTWARE};
 use std::time::{Duration,Instant};
 unsafe {
  let a=crate::host::warp_adapter().expect("explicit WARP adapter");
  assert_ne!(a.cast::<IDXGIAdapter1>().unwrap().GetDesc1().unwrap().Flags&DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32,0);
  let mut d=None;D3D12CreateDevice(&a,D3D_FEATURE_LEVEL_12_0,&mut d).unwrap();let d:ID3D12Device=d.unwrap();
  let q:ID3D12CommandQueue=d.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC{Type:D3D12_COMMAND_LIST_TYPE_DIRECT,..Default::default()}).unwrap();
  let f:ID3D12Fence=d.CreateFence(0,D3D12_FENCE_FLAG_NONE).unwrap();
  let h=D3D12_HEAP_PROPERTIES{Type:D3D12_HEAP_TYPE_UPLOAD,CreationNodeMask:1,VisibleNodeMask:1,..Default::default()};
  let r=D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_BUFFER,Width:128,Height:1,DepthOrArraySize:1,MipLevels:1,
    SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Layout:D3D12_TEXTURE_LAYOUT_ROW_MAJOR,..Default::default()};
  let mut source=None; d.CreateCommittedResource(&h,D3D12_HEAP_FLAG_NONE,&r,D3D12_RESOURCE_STATE_GENERIC_READ,None,&mut source).unwrap();
  let source:ID3D12Resource=source.unwrap();let data:[u32;32]=std::array::from_fn(|i|0x35700922u32.wrapping_mul(i as u32));
  let mut m=std::ptr::null_mut();source.Map(0,Some(&D3D12_RANGE{Begin:0,End:0}),Some(&mut m)).unwrap();assert!(!m.is_null());
  std::ptr::copy_nonoverlapping(data.as_ptr(),m.cast::<u32>(),data.len());source.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:128}));
  for(i,lux)in [false,true].into_iter().enumerate(){
    let pass=compiled(&d,usize::from(lux)).expect("private shader + PSO");let out=private(&d,false).unwrap();let back=private(&d,true).unwrap();
    let a:ID3D12CommandAllocator=d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
    let c:ID3D12GraphicsCommandList=d.CreateCommandList(0,D3D12_COMMAND_LIST_TYPE_DIRECT,&a,None).unwrap();
    c.SetComputeRootSignature(&pass.root);c.SetPipelineState(&pass.pso);c.SetComputeRootShaderResourceView(0,source.GetGPUVirtualAddress()+16);
    c.SetComputeRootUnorderedAccessView(1,out.GetGPUVirtualAddress());c.Dispatch(1,1,1);
    c.ResourceBarrier(&[crate::host::transition(&out,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
    c.CopyBufferRegion(&back,0,&out,0,if lux{16}else{SIZE});c.Close().unwrap();
    let cmd=c.cast::<ID3D12CommandList>().unwrap();let key=i as u64+1;
    q.ExecuteCommandLists(&[Some(cmd)]);if q.Signal(&f,key).is_err(){std::process::abort()}
    let end=Instant::now()+Duration::from_secs(10);loop{let v=f.GetCompletedValue();if v==u64::MAX||Instant::now()>=end{std::process::abort()}
    if v>=key{break}std::thread::sleep(Duration::from_millis(2));}
    if lux{assert_eq!(payload::<4>(&back).unwrap(),data[4..8]);}
    else{assert_eq!(payload::<11>(&back).unwrap(),logic::OFFSETS.map(|v|data[4+v as usize/4]));}
  }
  // Actual writes of the first compute remain UAV state through our exact-range read.
  let w=compiled(&d,1).unwrap();let recorder=compiled(&d,2).unwrap();
  let encoded=private(&d,false).unwrap();let copy=private(&d,false).unwrap();let back=private(&d,true).unwrap();
  let alloc:ID3D12CommandAllocator=d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
  let c:ID3D12GraphicsCommandList=d.CreateCommandList(0,D3D12_COMMAND_LIST_TYPE_DIRECT,&alloc,None).unwrap();
  c.SetComputeRootSignature(&w.root);c.SetPipelineState(&w.pso);c.SetComputeRootShaderResourceView(0,source.GetGPUVirtualAddress()+16);
  c.SetComputeRootUnorderedAccessView(1,encoded.GetGPUVirtualAddress());c.Dispatch(1,1,1);
  encoder_barrier(&c,&encoded);
  c.SetComputeRootSignature(&recorder.root);c.SetPipelineState(&recorder.pso);c.SetComputeRootUnorderedAccessView(0,encoded.GetGPUVirtualAddress());
  c.SetComputeRootUnorderedAccessView(1,copy.GetGPUVirtualAddress());c.Dispatch(1,1,1);
  c.ResourceBarrier(&[crate::host::transition(&copy,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
  c.CopyBufferRegion(&back,0,&copy,0,16);c.Close().unwrap();q.ExecuteCommandLists(&[Some(c.cast::<ID3D12CommandList>().unwrap())]);
  if q.Signal(&f,3).is_err(){std::process::abort()}
  let end=Instant::now()+Duration::from_secs(10);loop{let n=f.GetCompletedValue();if n==u64::MAX||Instant::now()>=end{std::process::abort()}
  if n>=3{break}std::thread::sleep(Duration::from_millis(2));}
  assert_eq!(payload::<4>(&back).unwrap(),data[4..8]);
 }
}
