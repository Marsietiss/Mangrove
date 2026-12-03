//! Ignored synthetic fixture. Run one exact test in an isolated child, no gameplay image.
use super::*;
use crate::descriptor::host::photo_book::SyntheticMirror;
use windows::Win32::Graphics::Dxgi::*;
use std::time::{Duration,Instant};
const FOLLOW:&str=r#"
#define RS "DescriptorTable(SRV(t0)),UAV(u0),RootConstants(num32BitConstants=1,b0)"
ByteAddressBuffer src:register(t0); RWByteAddressBuffer dst:register(u0);cbuffer Mask:register(b0){uint mask;};
[RootSignature(RS)] [numthreads(1,1,1)] void main(){dst.Store2(0,src.Load2(0)^uint2(mask,mask));}
"#;
fn regular(dev:&ID3D12Device)->(ID3D12RootSignature,ID3D12PipelineState){
 let cs=crate::host::compile(FOLLOW,s!("main"),s!("cs_5_1")).expect("ordinary shader compile");
 unsafe{let root=crate::pipeline::create_root_signature(dev,&cs,"raw nonzero-offset fixture ordinary").unwrap();
 let pd=D3D12_COMPUTE_PIPELINE_STATE_DESC{pRootSignature:std::mem::transmute_copy(&root),
 CS:D3D12_SHADER_BYTECODE{pShaderBytecode:cs.as_ptr().cast(),BytecodeLength:cs.len()},..Default::default()};
 let pso=dev.CreateComputePipelineState(&pd).unwrap();(root,pso)}
}
fn shader_command(l:&HostList,m:&SyntheticMirror,result:&ID3D12Resource,back:&ID3D12Resource,mask:u32){
 // Intentionally do not set the PSO, root signature or descriptor heaps here. After the observer,
 // the normal renderer has to resend its own root args; leaving the observer PSO active will fail.
 unsafe{l.list.SetComputeRootDescriptorTable(0,m.heap.gpu_handle(0));
 l.list.SetComputeRootUnorderedAccessView(1,result.GetGPUVirtualAddress());l.list.SetComputeRoot32BitConstant(2,mask,0);
 l.list.Dispatch(1,1,1);
 l.list.ResourceBarrier(&[crate::host::transition(result,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
 l.list.CopyBufferRegion(back,0,result,0,8);}
}
victory_core::launch_var!("VICTORY_PHOTO_FIXTURE_CHILD", "0", "Marks the isolated child the ignored physical fixture test runs in (1: the child; unset: the test refuses)");
#[test]
#[ignore="physical 4090, debug layer, exact isolated fixture child only"]
fn t90_offset_and_rebind(){
 assert_eq!(std::env::var("VICTORY_PHOTO_FIXTURE_CHILD").as_deref(),Ok("1"));
 assert_eq!(std::env::var("VICTORY_D3D12_DEBUG").as_deref(),Ok("1"));
 assert!(on(),"enable diagnostics trace and t90 tracking before process start");
 let h=crate::host::host().expect("not run: no D3D12 host");let dev=&h.device;
 let desc=unsafe{CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap()
    .EnumAdapterByLuid::<IDXGIAdapter1>(dev.GetAdapterLuid()).unwrap().GetDesc1().unwrap()};
 let name=String::from_utf16_lossy(&desc.Description);let luid=unsafe{dev.GetAdapterLuid()};
 assert!(name.contains("4090") && desc.Flags&DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32==0,"wrong/soft adapter {name}");
 let iq=dev.cast::<ID3D12InfoQueue>().expect("not run: D3D12 debug info queue unavailable");
 unsafe{iq.ClearStoredMessages()};
 let mut m=SyntheticMirror::create();let expected=[0x3eaa5678u32,0xc0123456];
 let src=&m.source.resource;let mut ptr=std::ptr::null_mut();
 unsafe{src.Map(0,Some(&D3D12_RANGE{Begin:0,End:0}),Some(&mut ptr)).expect("test buffer cannot be filled");assert!(!ptr.is_null());
 let p=ptr.cast::<u32>();for (idx,v) in [(0,0xfeed0123u32),(1,0xabc00042),(15,0x7f800000),(16,expected[0]),(17,expected[1]),(18,0x7fc0deed)]{p.add(idx).write_unaligned(v)}
 src.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:76}));}
 let regular_out=[eight(dev,false).unwrap(),eight(dev,false).unwrap()];let regular_read=[eight(dev,true).unwrap(),eight(dev,true).unwrap()];
 let out=eight(dev,false).unwrap();let read=eight(dev,true).unwrap();let pass=pipeline(dev).expect("observer pipeline");
 let l=h.new_list().expect("open real DIRECT list");let(root,pso)=regular(dev);
 unsafe{l.list.SetDescriptorHeaps(&[Some(m.heap.heap.clone())]);l.list.SetComputeRootSignature(&root);l.list.SetPipelineState(&pso);}
 let a=0x12345678;let b=0x5a5a0f0f;shader_command(&l,&m,&regular_out[0],&regular_read[0],a);
 record(&l,pass,&m.source,&out,&read,&root,&pso).expect("same recorder used by issued df11");
 let mut state=State::default();state.host_pipeline=1;state.host_roots=[1,1];state.host_heaps_set=true;
 state.host_rebound();assert_eq!(state.host_pipeline,0);assert_eq!(state.host_roots,[0,0]);assert!(!state.host_heaps_set);
 shader_command(&l,&m,&regular_out[1],&regular_read[1],b);unsafe{l.list.Close()}.unwrap();
 let cmd=l.list.cast::<ID3D12CommandList>().unwrap();let queue:ID3D12CommandQueue=unsafe{dev.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC{
 Type:D3D12_COMMAND_LIST_TYPE_DIRECT,..Default::default()})}.unwrap();
 let fence:ID3D12Fence=unsafe{dev.CreateFence(0,D3D12_FENCE_FLAG_NONE)}.unwrap();
 // A post-Execute error/timeout must not unwind through resources that might still be in flight.
 struct InFlight(bool);impl Drop for InFlight{fn drop(&mut self){if self.0{std::process::abort()}}}
 let mut guard=InFlight(true);let until=Instant::now()+Duration::from_secs(8);
 unsafe{queue.ExecuteCommandLists(&[Some(cmd)]);if queue.Signal(&fence,1).is_err(){std::process::abort()}}
 loop{let v=unsafe{fence.GetCompletedValue()};if v==u64::MAX||Instant::now()>=until{std::process::abort()}
 if v>=1{break}std::thread::sleep(Duration::from_millis(2));}
 guard.0=false;assert_eq!(bits(&read),Some(expected),"observer must capture exactly offsets 64/68, not 0/4");
 assert_eq!(bits(&regular_read[0]),Some(expected.map(|x|x^a)),"real SRV descriptor pre-reader");
 assert_eq!(bits(&regular_read[1]),Some(expected.map(|x|x^b)),"real SRV descriptor post-reader/PSO/root");
 m.invalidate();assert!(m.heap.photo_source(0).is_none());
 unsafe{for idx in 0..iq.GetNumStoredMessages(){let mut n=0; iq.GetMessage(idx,None,&mut n).expect("size query");
   assert!(n>0&&n<=1024*1024);let mut words=vec![0u64;n.div_ceil(8)];let msg=words.as_mut_ptr().cast::<D3D12_MESSAGE>();
   iq.GetMessage(idx,Some(msg),&mut n).expect("debug message");let sev=(*msg).Severity;
   assert!(sev!=D3D12_MESSAGE_SEVERITY_ERROR&&sev!=D3D12_MESSAGE_SEVERITY_CORRUPTION,"D3D12 debug id={} severity={}",(*msg).ID.0,sev.0);}}
 eprintln!("NTPHOTO_FIXTURE_PASS adapter={} luid={:08x}:{:08x} debug=true slot=0 first_byte=64 range=8 before/observer/after=exact invalidation=true",name.trim_end_matches('\0'),luid.HighPart,luid.LowPart);
}
