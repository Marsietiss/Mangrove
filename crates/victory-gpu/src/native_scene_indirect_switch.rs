//! A frame-owned, upload-once switch for the three exact protected issue sites.
//! The indirect signature carries only Draw or Dispatch (no root/descriptor
//! mutation). Arguments never change; only complementary count words may change
//! before the first Execute. Reuse a sealed ticket for its matching consumer.
use std::sync::Mutex;
use windows::core::Result;
use windows::Win32::Graphics::{Direct3D12::*,Dxgi::Common::*};
#[derive(Clone,Copy,Debug,PartialEq,Eq)] pub(crate) enum Way {Native,Strict}
#[derive(Clone,Copy,Debug,PartialEq,Eq)] pub(crate) enum Op {Temporal,Tone,Finish}
const BYTES:usize=64;
pub(crate) struct Switch { pub(crate) device:ID3D12Device, buf:ID3D12Resource,
    dispatch:ID3D12CommandSignature,draw:ID3D12CommandSignature,chosen:Mutex<Option<Way>> }
impl Switch {
 pub(crate) fn new(device:&ID3D12Device)->Result<Self>{
    let props=D3D12_HEAP_PROPERTIES{Type:D3D12_HEAP_TYPE_UPLOAD,CreationNodeMask:1,VisibleNodeMask:1,..Default::default()};
    let desc=D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_BUFFER,Width:BYTES as u64,Height:1,DepthOrArraySize:1,MipLevels:1,
       SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Layout:D3D12_TEXTURE_LAYOUT_ROW_MAJOR,..Default::default()};
    let mut b=None;unsafe{device.CreateCommittedResource(&props,D3D12_HEAP_FLAG_NONE,&desc,D3D12_RESOURCE_STATE_GENERIC_READ,None,&mut b)}?;
    let b:ID3D12Resource=b.ok_or_else(windows::core::Error::empty)?;
    // count native/strict, pad, native df11 exact dispatch, pad, tone and finish exact original draw arguments
    let words:[u32;16]=[1,0,0,0,320,180,1,0,3,1,3,0,3,1,0,0];
    let mut p=std::ptr::null_mut();unsafe{b.Map(0,Some(&D3D12_RANGE{Begin:0,End:0}),Some(&mut p))}?;
    if p.is_null(){unsafe{b.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}))};return Err(windows::core::Error::empty())}
    unsafe{std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(),p.cast::<u8>(),BYTES);b.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:BYTES}));}
    let sig=|kind,stride|->Result<ID3D12CommandSignature>{
      let arg=D3D12_INDIRECT_ARGUMENT_DESC{Type:kind,..Default::default()};
      let desc=D3D12_COMMAND_SIGNATURE_DESC{ByteStride:stride,NumArgumentDescs:1,pArgumentDescs:&arg,NodeMask:0};
      let mut out=None;unsafe{device.CreateCommandSignature(&desc,None,&mut out)}?;out.ok_or_else(windows::core::Error::empty)
    };
    Ok(Self{device:device.clone(),buf:b,dispatch:sig(D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH,12)?,draw:sig(D3D12_INDIRECT_ARGUMENT_TYPE_DRAW,16)?,chosen:Mutex::new(None)})
 }
 /// Native is the initial executable state even if no selection ever occurs.
 /// Call for a complete, unique producer span only, before it first executes.
 pub(crate) fn seal(&self,way:Way)->Result<()> {
    let mut chosen=self.chosen.lock().map_err(|_|windows::core::Error::empty())?;
    if chosen.is_some(){return Err(windows::core::Error::empty())}
    if way==Way::Strict {
      let mut p=std::ptr::null_mut();unsafe{self.buf.Map(0,Some(&D3D12_RANGE{Begin:0,End:0}),Some(&mut p))}?;
      if p.is_null(){unsafe{self.buf.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}))};return Err(windows::core::Error::empty())}
      let words=[0u32,1u32];
      unsafe{std::ptr::copy_nonoverlapping(words.as_ptr(),p.cast::<u32>(),2);self.buf.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:8}));}
    }
    *chosen=Some(way);Ok(())
 }
 pub(crate) fn choice(&self)->Option<Way>{self.chosen.lock().ok().and_then(|v|*v)}
 /// Caller owns this open direct recording, current root arguments and PSO; and
 /// must pin all three objects to the actual list through its completion fence.
 pub(crate) fn issue(&self,list:&ID3D12GraphicsCommandList,way:Way,op:Op){
   let (sig,off)=match op{Op::Temporal=>(&self.dispatch,16u64),Op::Tone=>(&self.draw,32),Op::Finish=>(&self.draw,48)};
   unsafe{list.ExecuteIndirect(sig,1,&self.buf,off,&self.buf,if way==Way::Native{0}else{4})}
 }
 pub(crate) fn keep(&self,l:&crate::host::HostList){l.keep(&self.buf);l.keep(&self.draw);l.keep(&self.dispatch)}
}
#[cfg(test)] #[path="native_scene_indirect_test.rs"] mod warp_test;
