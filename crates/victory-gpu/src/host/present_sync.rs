//! Completion corroborates a signal; it never supplies the returned fence value.
//! The caller counts the wanted command list in the actual ExecuteCommandLists group.
#[derive(Default)]
pub(super) struct Mark{value:Option<u64>,bad:bool}
impl Mark{
 pub(super)fn group(&mut self,count:usize,signalled:u64,complete:Option<u64>){
   if signalled==0||signalled==u64::MAX||!complete.is_some_and(|v|v!=u64::MAX&&v>=signalled)||count>1{self.bad=true;return}
   if count==1&&self.value.replace(signalled).is_some(){self.bad=true}
 }
 pub(super)fn value(&self)->u64{if self.bad{0}else{self.value.unwrap_or(0)}}
}
pub(crate)fn ordered(hr:i32,copy:u64,producer:u64)->bool{hr==0&&producer>0&&copy!=u64::MAX&&copy>producer}
#[allow(clippy::too_many_arguments)]
pub(crate)fn protected(hr:i32,copy:u64,producer:u64,
  queue:&windows::Win32::Graphics::Direct3D12::ID3D12CommandQueue,
  source:&windows::Win32::Graphics::Direct3D12::ID3D12Resource,
  timeline:&windows::Win32::Graphics::Direct3D12::ID3D12Fence,
  owner_queue:&windows::Win32::Graphics::Direct3D12::ID3D12CommandQueue,
  owner_source:&windows::Win32::Graphics::Direct3D12::ID3D12Resource,
  owner_timeline:&windows::Win32::Graphics::Direct3D12::ID3D12Fence)->bool{
  ordered(hr,copy,producer)&&queue==owner_queue&&source==owner_source&&timeline==owner_timeline
}

#[cfg(test)] mod tests{
 use super::*;
 #[test]fn r14ag_sync_copy_fence_excludes_unrelated_duplicate_failed_and_device_removed(){
  let mut good=Mark::default();good.group(0,4,Some(4));good.group(1,9,Some(11));good.group(0,12,Some(12));
  assert_eq!(good.value(),9); // real Signal(9), NOT the last/largest value
  for (matches,sig,completed) in [(0,9,Some(9)),(2,9,Some(9)),(1,0,Some(12)),(1,u64::MAX,Some(u64::MAX)),(1,9,None),(1,9,Some(8)),(1,9,Some(u64::MAX))]{
   let mut bad=Mark::default();bad.group(matches,sig,completed);assert_eq!(bad.value(),0);
  }
  let mut dup=Mark::default();dup.group(1,3,Some(3));dup.group(1,4,Some(4));assert_eq!(dup.value(),0);
  let mut partial=Mark::default();partial.group(1,3,Some(3));partial.group(0,4,None);assert_eq!(partial.value(),0);
 }
 #[test]fn r14ag_present_success_requires_real_later_copy_signal(){
  assert!(ordered(0,12,9));
  for tuple in [(1,12,9),(-1,12,9),(0,0,9),(0,12,0),(0,9,9),(0,8,9),(0,u64::MAX,9),(0,12,u64::MAX)]{
   assert!(!ordered(tuple.0,tuple.1,tuple.2));
  }
 }
}
