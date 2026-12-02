//! Only the descriptor published by the real primary buffer SRV constructor is observed.
use super::*;use std::{cell::RefCell,sync::Weak};
#[path="native_object_range_guard.rs"]pub(crate) mod r;
#[derive(Clone)]pub(crate) struct Raw{shadow:Weak<crate::shadow::Shadow>,off:u64,n:u64}
#[path="native_object_generation.rs"] pub(crate) mod generation;
#[derive(Clone)]pub(crate) struct Published{raw:Raw,heap:usize,slot:u32,epoch:u64,token:generation::Stamp}
#[derive(Clone)]pub(super) enum Guard{Dynamic(generation::Stamp),Static(r::Token)}
impl Guard{pub(super) fn valid(&self)->bool{match self{Self::Dynamic(v)=>v.valid(),Self::Static(v)=>r::valid(v)}}}
thread_local!{static WATCH:RefCell<Option<(usize,Option<Raw>)>>=const{RefCell::new(None)};}

pub(crate) fn root_raw(s:&Arc<crate::shadow::Shadow>,first:u64,count:u32)->Option<Raw>{
 let(off,n)=r::raw_bytes(first,count,s.width())?;Some(Raw{shadow:Arc::downgrade(s),off,n})
}
pub(super) fn writer_owner(p:&Published)->Option<Arc<crate::shadow::Shadow>>{p.raw.shadow.upgrade()}
pub(super) fn token(p:&Published)->Guard{Guard::Dynamic(p.token.clone())}
#[cfg(test)]thread_local!{static FIXTURE:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};}
pub(crate) fn enabled()->bool{
 #[cfg(test)]if FIXTURE.with(|v|v.get()){return true}
 on()||native_trace::history::r_buffer::on()
}
pub(crate) fn during<T>(at:D3D12_CPU_DESCRIPTOR_HANDLE,f:impl FnOnce()->T)->(T,Option<Raw>){
 if !enabled()||WATCH.with(|w|w.borrow().is_some()){return(f(),None)}
 struct Clear;impl Drop for Clear{fn drop(&mut self){WATCH.with(|w|{w.borrow_mut().take();});}}
 WATCH.with(|w|*w.borrow_mut()=Some((at.ptr,None)));let _clear=Clear;let out=f();(out,WATCH.with(|w|w.borrow_mut().take().and_then(|x|x.1)))
}
pub(crate) fn authored(at:D3D12_CPU_DESCRIPTOR_HANDLE,s:&Arc<crate::shadow::Shadow>,d:&D3D12_SHADER_RESOURCE_VIEW_DESC){
 WATCH.with(|w|{let mut lock=w.borrow_mut();let Some((ptr,out))=lock.as_mut()else{return};if *ptr!=at.ptr{return}
 *out=None;if d.ViewDimension!=D3D12_SRV_DIMENSION_BUFFER||d.Format!=DXGI_FORMAT_R32_TYPELESS||d.Shader4ComponentMapping!=D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING{return}
 let b=unsafe{d.Anonymous.Buffer};if b.Flags!=D3D12_BUFFER_SRV_FLAG_RAW||b.StructureByteStride!=0{return}
 if let Some((off,n))=r::raw_bytes(b.FirstElement,b.NumElements,s.width()){*out=Some(Raw{shadow:Arc::downgrade(s),off,n})}
 });
}
pub(crate) fn publish(raw:Raw,h:&crate::descriptor::host::HostHeap,slot:u32,epoch:u64)->Option<Published>{
 let s=raw.shadow.upgrade()?;let heap=h.heap.as_raw()as usize;if epoch==0||slot<h.count()||h.finish_retained(slot,true).as_ref()!=Some(&s.buffer){return None}
 let token=h.object_stamp(slot)?;
 (h.finish_retained(slot,true).as_ref()==Some(&s.buffer)&&token.valid()).then_some(Published{raw,heap,slot,epoch,token})
}
pub(super) fn resolve(p:&Published,h:&crate::descriptor::host::HostHeap,idx:u32,epoch:u64)->Result<Range,&'static str>{
 if p.slot!=idx||p.epoch!=epoch||p.heap!=h.heap.as_raw()as usize{return Err("rebuilt_raw_slot_or_epoch")}
 if !p.token.valid(){return Err("rebuilt_raw_invalidated")}let s=p.raw.shadow.upgrade().ok_or("rebuilt_raw_expired")?;
 if h.finish_retained(idx,true).as_ref()!=Some(&s.buffer){return Err("rebuilt_raw_wrong_physical_owner")}
 Ok(Range{r:s.buffer.clone(),off:p.raw.off,n:p.raw.n})
}

/// Only the authenticated ordinary graphics s0 table actually uploaded to the six pinned lighting stages.
/// The caller separately authenticates the stage/role, queue submission, and completed fence.
pub(crate) struct PhotoRaw{pub(crate) sh:Arc<crate::shadow::Shadow>,pub(crate) offset:u64,pub(crate) bytes:u64,pub(crate) generation:u64,pub(crate) guard:generation::Stamp}
pub(super) fn photo_site(table:u8,base:u32,word:u32,slot:u32)->Result<usize,&'static str>{
 if table!=0||!base.is_multiple_of(32){return Err("raw_scene_table_or_recording")}
 let j=match word{8=>0,168=>1,304=>2,_=>return Err("raw_scene_word")};
 if (base/32).checked_add(word/8)!=Some(slot){return Err("raw_scene_dynamic_slot")}Ok(j)
}
#[expect(clippy::too_many_arguments, reason="authenticates the raw binding against independent heap, table, slot and recording witnesses")]
pub(crate) fn photo_final_raw(s:&State,h:&crate::descriptor::host::HostHeap,heap_key:usize,table:u8,base:u32,word_dw:u32,slot:u32,recording:u64)->Result<PhotoRaw,&'static str>{
 if table!=0||recording==0||s.recording!=recording||!base.is_multiple_of(32){return Err("raw_scene_table_or_recording")}
 let j=photo_site(table,base,word_dw,slot)?;
 if slot<h.count(){return Err("raw_scene_dynamic_slot")}
 let Some(Root::Table(handle))=s.roots_ref(false).first()else{return Err("raw_scene_table_absent")};
 let g=s.heap_of(*handle).ok_or("raw_scene_guest_heap")?;
 if std::ptr::from_ref(g)as usize!=heap_key||g.native_trace_host_if_made().is_none_or(|v|v.heap.as_raw()!=h.heap.as_raw())||
  !s.dynamic.iter().any(|&(p,start,n)|p==heap_key && slot.checked_sub(start).is_some_and(|i|i<n)){return Err("raw_scene_heap_or_lease")}
 let mut found=s.fresh_tables.iter().filter(|((address,_,_),t)|address==handle&&t.first==base/32);
 let tab=found.next().ok_or("raw_scene_table_not_published")?.1;if found.next().is_some(){return Err("raw_scene_ambiguous_table")}
 let v=tab.diagnostic.get(2+j).ok_or("raw_scene_primary_not_captured")?;
 let r=resolve(v,h,slot,recording)?;let sh=v.raw.shadow.upgrade().ok_or("raw_scene_shadow_expired")?;
 if sh.buffer!=r.r||!v.token.valid(){return Err("raw_scene_generation_changed")}
 Ok(PhotoRaw{sh,offset:r.off,bytes:r.n,generation:v.token.generation(),guard:v.token.clone()})
}

#[cfg(test)]mod actual_rebind_tests{
 use super::*;use crate::descriptor::host::{HostHeap,ListCopies,object_listed};
 #[test]fn r14s_photo_shared_provenance_rejects_wrong_role_or_unaligned_table(){
  assert_eq!(photo_site(0,4096,8,129),Ok(0));assert_eq!(photo_site(0,4096,168,149),Ok(1));assert_eq!(photo_site(0,4096,304,166),Ok(2));
  assert!(photo_site(1,4096,8,129).is_err()&&photo_site(0,4097,8,129).is_err()&&photo_site(0,4096,24,131).is_err()&&photo_site(0,4096,168,150).is_err());
 }
 #[test]fn r14r_object_real_list_descriptor_copy_rebind_same_physical_buffer_invalidates(){
  // Reuse the renderer’s own mirror/list descriptor path; the source, copies, and rebind are all real D3D12 calls.
  let _host=crate::host::host().expect("real D3D12 host required for publication test");
  let memory=vec![0u8;131072];let start=(memory.as_ptr()as u64).next_multiple_of(65536);let tag=memory.as_ptr()as usize;
  crate::shadow::register(tag,start,65536);
  struct Reset(usize,u64);impl Drop for Reset{fn drop(&mut self){FIXTURE.with(|v|v.set(false));crate::shadow::unregister(self.0,self.1);}}
  let _reset=Reset(tag,start);FIXTURE.with(|v|v.set(true));
  let sh=crate::shadow::find(start,65536).expect("registered fixture shadow");
  let heap=HostHeap::new(false,8).expect("test heap");let index=heap.dynamic(2).unwrap();
  let make=|first:u32|{let mut res=[0u32;14];res[0]=1;res[4]=65536;let mut d=[0u32;16];d[..10].copy_from_slice(&[39,1,5768,0,first,0,2,0,1,0]);
   d[10]=start as u32;d[11]=(start>>32)as u32;
   crate::descriptor::host::object_fixture_record(crate::descriptor::View::Placed(false,res,d))};
  for batched in [false,true]{
   let recording=8001+u64::from(batched);let a=make(16);let b=make(20);let mut copies=ListCopies::new(&heap,batched);
   heap.make_listed_in(recording,a,index,&mut copies).unwrap();copies.flush();
   let p=publish(object_listed(recording,a).unwrap(),&heap,index,recording).unwrap();
   let ra=resolve(&p,&heap,index,recording).unwrap();assert_eq!((ra.r.as_raw(),ra.off,ra.n),(sh.buffer.as_raw(),64,8));
   heap.make_listed_in(recording,a,index+1,&mut copies).unwrap();copies.flush();
   assert!(resolve(&p,&heap,index,recording).is_ok());assert!(resolve(&p,&heap,index,recording+1).is_err());
   heap.make_listed_in(recording,b,index,&mut copies).unwrap();copies.flush();
   assert!(!p.token.valid());assert!(resolve(&p,&heap,index,recording).is_err());assert_eq!(heap.finish_retained(index,true).unwrap(),sh.buffer);
   let q=publish(object_listed(recording,b).unwrap(),&heap,index,recording).unwrap();let rb=resolve(&q,&heap,index,recording).unwrap();
   assert_eq!((rb.r.as_raw(),rb.off,rb.n),(ra.r.as_raw(),80,8));heap.null_raw_at(index);assert!(!q.token.valid());
  }
 }
}
