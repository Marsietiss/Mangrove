//! Final *primary* raw SRVs published by the ordinary locked mirror route.
//! Ineligible authoring paths invalidate, never synthesize a certificate.
use super::*;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc,Weak,Mutex,OnceLock};
use std::sync::atomic::{AtomicBool,AtomicU64,Ordering::{Acquire,Release,Relaxed}};
use windows::core::Interface;
pub(super) struct Raw { shadow:Weak<crate::shadow::Shadow>,off:u64,bytes:u64 }
pub(super) enum Observation { RExtra(RExtra), Raw(Raw), Rejected(Weak<crate::shadow::Shadow>, &'static str) }
thread_local!{static WATCH:RefCell<Option<(usize,Option<Observation>)>>=const{RefCell::new(None)};}
pub(super) fn during<T>(at:D3D12_CPU_DESCRIPTOR_HANDLE,f:impl FnOnce()->T)->(T,Option<Observation>){
 struct Clear; impl Drop for Clear{fn drop(&mut self){WATCH.with(|w|{w.borrow_mut().take();});}}
 if WATCH.with(|w|w.borrow().is_some()){return(f(),None)}
 WATCH.with(|w|*w.borrow_mut()=Some((at.ptr,None)));let _clear=Clear;let v=f();
 let found=WATCH.with(|w|w.borrow_mut().take().and_then(|x|x.1));(v,found)
}
// This is called at the real primary CreateShaderResourceView, before any twin adjustment.
pub(super) fn authored(at:D3D12_CPU_DESCRIPTOR_HANDLE,shadow:&Arc<crate::shadow::Shadow>,d:&D3D12_SHADER_RESOURCE_VIEW_DESC){
 WATCH.with(|w|{let mut w=w.borrow_mut();let Some((dest,found))=w.as_mut()else{return};
 if *dest!=at.ptr{return}*found=None;
 let desc=unsafe{shadow.buffer.GetDesc()};
 if desc.Dimension!=D3D12_RESOURCE_DIMENSION_BUFFER{return}
if (crate::draw::native_trace::history::r_buffer::on() || crate::draw::object_motion::on()) && (desc.Width!=65536||primary_range(d,desc.Width).is_err()) &&
  d.ViewDimension==D3D12_SRV_DIMENSION_BUFFER&&d.Format==DXGI_FORMAT_R32_TYPELESS&&d.Shader4ComponentMapping==D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING {
 let b=unsafe{d.Anonymous.Buffer};if b.Flags==D3D12_BUFFER_SRV_FLAG_RAW&&b.StructureByteStride==0&&b.NumElements>=2{
 let bytes=u64::from(b.NumElements)*4;if let Some(offset)=b.FirstElement.checked_mul(4) && offset.checked_add(bytes).is_some_and(|e|e<=desc.Width){
 *found=Some(Observation::RExtra(RExtra{shadow:Arc::downgrade(shadow),offset,bytes,typed:false}));return} }}

 if desc.Width!=65536{return}
 *found=Some(match primary_range(d,desc.Width){
     Ok((off,bytes))=>{if off==0 && bytes==16 {crate::draw::native_trace::history::photo_path::authored(shadow)}
         Observation::Raw(Raw{shadow:Arc::downgrade(shadow),off,bytes})},
     Err(reason)=>Observation::Rejected(Arc::downgrade(shadow),reason),
 });
 });
}
fn primary_range(d:&D3D12_SHADER_RESOURCE_VIEW_DESC,width:u64)->Result<(u64,u64),&'static str>{
 if width!=65536{return Err("authored_backing_not_64k")}
 if d.ViewDimension!=D3D12_SRV_DIMENSION_BUFFER{return Err("authored_not_buffer_srv")}
 if d.Format!=DXGI_FORMAT_R32_TYPELESS{return Err("authored_not_r32_typeless")}
 if d.Shader4ComponentMapping!=D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING{return Err("authored_component_mapping")}
 let b=unsafe{d.Anonymous.Buffer};
 if b.Flags!=D3D12_BUFFER_SRV_FLAG_RAW{return Err("authored_not_raw")}
 if b.StructureByteStride!=0{return Err("authored_structured_stride")}
 if b.NumElements<2{return Err("authored_short_range")}
 let off=b.FirstElement.checked_mul(4).ok_or("authored_range_overflow")?;
 let bytes=u64::from(b.NumElements)*4;
 if off%16!=0{return Err("authored_unaligned_range")}
 if !off.checked_add(bytes).is_some_and(|end|end<=width){return Err("authored_range_overrun")}
 Ok((off,bytes))
}
struct Entry{key:u64,observation:Observation,id:u64,current:Arc<AtomicBool>}
#[derive(Default)]pub(super) struct Book{inner:OnceLock<Records>}
struct Records{hints:[AtomicU64;128],map:Mutex<BTreeMap<u32,Entry>>}
impl Default for Records{fn default()->Self{Self{hints:std::array::from_fn(|_|AtomicU64::new(0)),map:Mutex::new(BTreeMap::new())}}}
fn bucket(i:u32)->(usize,u64){let x=i.wrapping_mul(0x9e3779b9)>>19;((x>>6) as usize,1u64<<(x&63))}
static SEQ:AtomicU64=AtomicU64::new(1);
impl Book{
 pub(super) fn inner_ready(&self)->bool{self.inner.get().is_some()}
 pub(super) fn forget(&self,idx:u32){if let Some(m)=self.inner.get(){
   let (w,b)=bucket(idx);if m.hints[w].load(Acquire)&b==0{return}
   if let Some(e)=m.map.lock().unwrap_or_else(|p|p.into_inner()).remove(&idx){e.current.store(false,Release)}
 }}
 pub(super) fn publish(&self,idx:u32,count:u32,key:u64,observation:Option<Observation>){
   if idx>=count || key==0{return}
   let Some(observation)=observation else{return};let rec=self.inner.get_or_init(Default::default);let(w,b)=bucket(idx);rec.hints[w].fetch_or(b,Release);let mut m=rec.map.lock().unwrap_or_else(|p|p.into_inner());
   // At most one record per eligible static slot in this heap. Other slots do not revoke a lease.
   if matches!(&observation,Observation::RExtra(_))&&m.len()>=32768&&!m.contains_key(&idx){return}
   if let Some(old)=m.insert(idx,Entry{key,observation,id:SEQ.fetch_add(1,Relaxed),current:Arc::new(AtomicBool::new(true))}){old.current.store(false,Release)}
 }
}
pub(crate) struct Source{pub(crate) resource:ID3D12Resource,pub(crate) offset:u64,pub(crate) bytes:u64,
 pub(crate) generation:u64, pub(crate) bulk_shadow:Weak<crate::shadow::Shadow>, current:Arc<AtomicBool>}
impl Source{pub(crate) fn current(&self)->bool{self.current.load(Acquire)}}
impl HostHeap{
 #[cfg(test)]
 pub(crate) fn photo_source(&self,idx:u32)->Option<Source>{self.photo_source_checked(idx).ok()}
 pub(crate) fn photo_source_checked(&self,idx:u32)->Result<Source,&'static str>{
    if self.sampler||idx>=self.count{return Err("not_static_view_slot")}
    let _guard=self.made.lock(idx);let key=self.made.get(idx).filter(|k|*k!=0).ok_or("slot_no_made_key")?;
    let owner=self.kept_in(idx).ok_or("slot_no_retained_owner")?;
    let d=unsafe{owner.GetDesc()};
    if d.Dimension!=D3D12_RESOURCE_DIMENSION_BUFFER||d.Width!=65536{return Err("slot_owner_not_64k_buffer")}
    let rec=self.photo.inner.get().ok_or("no_authored_64k_record")?;
    let m=rec.map.lock().map_err(|_|"photo_record_lock")?;
    let e=m.get(&idx).ok_or("no_authored_64k_record")?;
    if e.key!=key || !e.current.load(Acquire){return Err("slot_generation_changed")}
    let weak=match &e.observation{Observation::RExtra(r)=>&r.shadow,Observation::Raw(r)=>&r.shadow,Observation::Rejected(w,_)=>w};
    let shadow=weak.upgrade().ok_or("authored_shadow_expired")?;
    if owner.as_raw()!=shadow.buffer.as_raw(){return Err("retained_owner_changed")}
    let raw=match &e.observation{Observation::RExtra(_)=>return Err("r_extra_not_legacy_source"),Observation::Raw(r)=>r,Observation::Rejected(_,reason)=>return Err(*reason)};
    Ok(Source{resource:owner,offset:raw.off,bytes:raw.bytes,generation:e.id,bulk_shadow:Arc::downgrade(&shadow),current:e.current.clone()})
 }
}

pub(super) struct RExtra{shadow:Weak<crate::shadow::Shadow>,offset:u64,bytes:u64,typed:bool}
fn r_seen(at:D3D12_CPU_DESCRIPTOR_HANDLE,sh:&Arc<crate::shadow::Shadow>,first:u64,count:u32,step:u64,typed:bool){
 let width=unsafe{sh.buffer.GetDesc()}.Width;let Some(off)=first.checked_mul(step)else{return};let bytes=u64::from(count)*step;
 if bytes<8||off.checked_add(bytes).is_none_or(|e|e>width){return}
 WATCH.with(|w|{let mut w=w.borrow_mut();if let Some((dst,seen))=w.as_mut()&& *dst==at.ptr{
  *seen=Some(Observation::RExtra(RExtra{shadow:Arc::downgrade(sh),offset:off,bytes,typed}));
 }});
}
pub(super) fn r_uav(at:D3D12_CPU_DESCRIPTOR_HANDLE,sh:&Arc<crate::shadow::Shadow>,d:&D3D12_UNORDERED_ACCESS_VIEW_DESC){
 if !crate::draw::native_trace::history::r_buffer::on()||d.ViewDimension!=D3D12_UAV_DIMENSION_BUFFER||d.Format!=DXGI_FORMAT_R32G32B32A32_FLOAT{return}
 let b=unsafe{d.Anonymous.Buffer};if b.Flags.0==0&&b.StructureByteStride==0&&b.CounterOffsetInBytes==0{r_seen(at,sh,b.FirstElement,b.NumElements,16,true)}
}
#[derive(Clone)]pub(crate) struct RView{pub(crate) sh:Arc<crate::shadow::Shadow>,pub(crate) offset:u64,pub(crate) bytes:u64,pub(crate) generation:u64,pub(crate) live:Arc<AtomicBool>}
impl HostHeap{pub(crate) fn r_primary(&self,i:u32,typed:bool)->Option<RView>{
 if self.sampler||i>=self.count{return None}let _g=self.made.lock(i);let key=self.made.get(i)?;let owner=self.kept_in(i)?;
 let m=self.photo.inner.get()?.map.lock().ok()?;let e=m.get(&i)?;if key==0||key!=e.key||!e.current.load(Acquire){return None}
 let (sh,off,bytes)=match &e.observation{Observation::Raw(r)if !typed=>(r.shadow.upgrade()?,r.off,r.bytes),
 Observation::RExtra(r) if r.typed==typed=>(r.shadow.upgrade()?,r.offset,r.bytes),_=>return None};
 if owner!=sh.buffer||bytes<8||off.checked_add(bytes)?>unsafe{owner.GetDesc()}.Width{return None}
 Some(RView{sh,offset:off,bytes,generation:e.id,live:e.current.clone()})}}

#[cfg(test)]
pub(crate) struct SyntheticMirror{
 pub(crate) heap:HostHeap,pub(crate) source:Source,start:u64,tag:usize,
 // Own the CPU storage for the dummy registered resource and logical descriptor.
 _memory:Vec<u8>, words:[u32;8], _shadow:Arc<crate::shadow::Shadow>,
}
#[cfg(test)]
impl SyntheticMirror{
 pub(crate) fn create()->Self{
  assert!(crate::draw::native_trace::photo::on(),"need the diagnostics photo opt-in");
  let memory=vec![0u8;131072];let start=(memory.as_ptr()as u64).next_multiple_of(65536);
  let tag=memory.as_ptr()as usize;crate::shadow::register(tag,start,65536);
  let shadow=crate::shadow::find(start,65536).expect("synthetic registered shadow");
  let heap=HostHeap::new(false,8).expect("private SRV heap");let mut res=[0u32;14];res[0]=1;res[4]=65536;
  let mut d=[0u32;16];d[..10].copy_from_slice(&[39,1,5768,0,16,0,2,0,1,0]);
  d[10]=start as u32;d[11]=(start>>32)as u32;
  let v=View::Placed(false,res,d);let [i,g]=super::super::words_for(v);let mut words=[0u32;8];
  words[..3].copy_from_slice(&[VIEW_TAG,i,g]);
  assert!(heap.mirror(0,words.as_ptr()as u64,true).is_some());
  let source=heap.photo_source(0).expect("real original primary mirror must be acquired");
  assert_eq!((source.offset,source.bytes),(64,8));assert_eq!(source.resource.as_raw(),shadow.buffer.as_raw());
  let _read_only=heap.cpu_for_read(0);
  assert!(source.current(),"observing a physical handle must not revoke it");
  // Same 64 KiB owner, two genuinely different descriptor writes. No fixture-only
  // certificate insertion: use the existing locked static writer and final staging copy.
  let publish=|desc|{
      let [id,generation]=super::super::words_for(View::Placed(false,res,desc));
      let record=[VIEW_TAG,id,generation,0,0,0,0,0];
      let key=u64::from(generation)<<32|u64::from(id);
      assert!(heap.publish_uploaded_slot(0,record.as_ptr() as u64,key));
  };
  let mut changed=d;changed[4]=20;publish(changed);
  let second=heap.photo_source_checked(0).expect("positive final primary from a second static writer");
  assert!(!source.current());assert!(second.current());assert_ne!(source.generation,second.generation);
  assert_eq!((second.offset,second.bytes),(80,8));assert_eq!(second.resource.as_raw(),shadow.buffer.as_raw());
  let mut typed=d;typed[0]=DXGI_FORMAT_R32_FLOAT.0 as u32;typed[8]=0;publish(typed);
  assert!(!second.current());
  assert_eq!(heap.photo_source_checked(0).err(),Some("authored_not_r32_typeless"));
  assert!(heap.mirror(0,words.as_ptr()as u64,true).is_some());
  let source=heap.photo_source_checked(0).expect("restored ordinary raw primary");
  assert_ne!(second.generation,source.generation);assert_eq!((source.offset,source.bytes),(64,8));
  Self{heap,source,start,tag,_memory:memory,words,_shadow:shadow}
 }
 pub(crate) fn invalidate(&mut self){
  self.words=[0;8];self.heap.mirror(0,self.words.as_ptr()as u64,true);
  assert!(!self.source.current());assert!(self.heap.photo_source(0).is_none());
 }
}
#[cfg(test)]
impl Drop for SyntheticMirror{fn drop(&mut self){crate::shadow::unregister(self.tag,self.start);}}


#[cfg(test)]
mod photo_r13_tests {
 use super::*;
 #[test]
 fn primary_range_is_about_the_authored_srv_not_allocation_size(){
    let d=|first,count|D3D12_SHADER_RESOURCE_VIEW_DESC{
        Format:DXGI_FORMAT_R32_TYPELESS,ViewDimension:D3D12_SRV_DIMENSION_BUFFER,
        Shader4ComponentMapping:D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous:D3D12_SHADER_RESOURCE_VIEW_DESC_0{Buffer:D3D12_BUFFER_SRV{
            FirstElement:first,NumElements:count,StructureByteStride:0,Flags:D3D12_BUFFER_SRV_FLAG_RAW}},
    };
    assert_eq!(primary_range(&d(16,2),65536),Ok((64,8)));
    assert_eq!(primary_range(&d(16,2),131072),Err("authored_backing_not_64k"));
    assert_eq!(primary_range(&d(17,2),65536),Err("authored_unaligned_range"));
    assert_eq!(primary_range(&d(16384,2),65536),Err("authored_range_overrun"));
    assert_eq!(primary_range(&d(16,1),65536),Err("authored_short_range"));
    let mut typed=d(16,2);typed.Format=DXGI_FORMAT_R32_FLOAT;
    assert_eq!(primary_range(&typed,65536),Err("authored_not_r32_typeless"));
 }
 #[test]
 fn unrelated_static_slots_never_revoke_a_current_generation(){
    let book=Book::default();
    let raw=||Some(Observation::Raw(Raw{shadow:Weak::new(),off:64,bytes:8}));
    book.publish(0,2050,1,raw());
    let lease=||book.inner.get().unwrap().map.lock().unwrap().get(&0).unwrap().current.clone();
    let old=lease();
    for idx in 1..2050{book.publish(idx,2050,1,raw());}
    book.publish(2050,2050,1,raw()); // outside bounded static heap
    assert_eq!(book.inner.get().unwrap().map.lock().unwrap().len(),2050);
    assert!(old.load(Acquire));
    book.publish(0,2050,2,raw());let new=lease();
    assert!(!old.load(Acquire));assert!(new.load(Acquire));
    book.forget(0);assert!(!new.load(Acquire));
 }
}
