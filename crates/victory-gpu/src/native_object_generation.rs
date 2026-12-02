//! Diagnostic generations belong to actual allocated slots of this host heap, not process-wide observer order.
use std::sync::{Arc,OnceLock,atomic::{AtomicU64,Ordering::{Acquire,AcqRel}}};
const PAGE:usize=256;
type Page=OnceLock<Box<[AtomicU64]>>;
pub(crate) struct Bank { first:u32,n:u32,pages:Box<[Page]> }
#[derive(Clone)] pub(crate) struct Stamp { bank:Arc<Bank>, i:usize, generation:u64 }
impl Stamp {
 pub(crate) fn generation(&self)->u64{self.generation}
 pub(crate) fn valid(&self)->bool{self.bank.pages[self.i/PAGE].get().is_some_and(|p|p[self.i%PAGE].load(Acquire)==self.generation)}
}
impl Bank {
 pub(crate) fn new(first:u32,n:u32)->Option<Arc<Self>>{
  if n==0||first.checked_add(n-1).is_none(){return None}
  // DYNAMIC is a MINIMUM, not a cap. Materialize only 2 KiB pages actually containing watched slots.
  let pages=(n as usize).div_ceil(PAGE);let mut v=Vec::new();v.try_reserve_exact(pages).ok()?;v.resize_with(pages,OnceLock::new);
  Some(Arc::new(Self{first,n,pages:v.into_boxed_slice()}))
 }
 pub(crate) fn next(self:&Arc<Self>,index:u32)->Option<Stamp>{
  let i=index.checked_sub(self.first)?;if i>=self.n{return None}let i=i as usize;
  let page=self.pages[i/PAGE].get_or_init(||(0..PAGE).map(|_|AtomicU64::new(0)).collect());
  let old=page[i%PAGE].fetch_update(AcqRel,Acquire,|v|v.checked_add(1).filter(|a|*a<u64::MAX)).ok()?;
  Some(Stamp{bank:self.clone(),i,generation:old+1})
 }
 pub(crate) fn touch(&self,start:u32,n:u32){
  let a=u64::from(self.first);let z=a+u64::from(self.n);let v=u64::from(start);let lo=a.max(v);let hi=z.min(v+u64::from(n));if lo>=hi{return}
  let (lo,hi)=((lo-a)as usize,(hi-a)as usize);for i in lo/PAGE..=(hi-1)/PAGE{if let Some(p)=self.pages[i].get(){
   let begin=lo.saturating_sub(i*PAGE);let end=(hi-i*PAGE).min(PAGE);
   for s in &p[begin..end]{let _=s.fetch_update(AcqRel,Acquire,|v|v.checked_add(1));}
  }}
 }
}
#[cfg(test)]mod tests{use super::*;
 #[test]fn r14s_object_actual_capped_or_expanded_arena_and_cross_page_invalidation(){
 for n in [458752,1048576]{let b=Bank::new(8,n).unwrap();let x=b.next(8+n-1).unwrap();assert!(x.valid()&&x.generation()>0);assert!(b.next(8+n).is_none());let y=b.next(8+255).unwrap();let z=b.next(8+256).unwrap();b.touch(8+255,2);assert!(!y.valid()&&!z.valid()&&x.valid());b.touch(8+n-1,32);assert!(!x.valid());}}
 #[test]fn r14s_object_heap_scoped_generations_outlive_the_old_2048_cap_and_revoke_exact_ranges(){
 let a=Bank::new(900,8192).unwrap();let b=Bank::new(900,8192).unwrap();let rs:Vec<_>=(900..5900).map(|i|a.next(i).unwrap()).collect();
 let other=b.next(4999).unwrap();a.touch(4999,2);assert!(other.valid());assert!(rs[4098].valid()&&!rs[4099].valid()&&!rs[4100].valid()&&rs[4101].valid());assert!(rs.last().unwrap().valid());let x=a.next(4999).unwrap();let y=a.next(4999).unwrap();assert!(!x.valid()&&y.valid());
 assert!(a.next(899).is_none()&&Bank::new(u32::MAX,2).is_none());}
}
