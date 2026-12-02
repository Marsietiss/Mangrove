//! Evidence from authenticated recording THROUGH a positively observed fence;
//! never reconstruct a missing author from a later recycled slot.
#[derive(Clone,Copy,Debug,Default)]pub enum Snapshot<T>{#[default] Empty,Pending(usize,u64,T),Proven(T),Refused}
impl<T:Copy+Eq> Snapshot<T>{
 pub fn submit(&mut self,q:usize,f:u64,v:Option<T>){*self=match(*self,q,f,v){(Self::Empty,1..,1..,Some(x)) if f!=u64::MAX=>Self::Pending(q,f,x),_=>Self::Refused};}
 pub fn poll(&mut self,queue:usize,done:u64,now:Option<T>){if let Self::Pending(q,f,at)=*self && q==queue{
  if done==u64::MAX||now!=Some(at){*self=Self::Refused}else if done>=f{*self=Self::Proven(at)}
 }}
 pub fn value(&self)->Option<T>{if let Self::Proven(x)=*self{Some(x)}else{None}}
}

#[cfg(test)]mod tests{use super::*;
#[test]fn r14s_gain_refuses_reuse_before_observed_fence(){let mut x=Snapshot::default();x.submit(1,3,Some(7u64));x.poll(1,2,Some(7));x.poll(1,2,None);x.poll(1,3,Some(7));assert_eq!(x.value(),None);}
#[test]fn r14s_gain_keeps_fenced_authorship_after_later_slot_reuse(){let mut x=Snapshot::default();x.submit(1,3,Some(7u64));x.poll(2,90,None);x.poll(1,3,Some(7));x.poll(1,4,None);assert_eq!(x.value(),Some(7));}
#[test]fn r14s_gain_refuses_duplicate_wrong_generation_and_removed_device(){
 for k in 0..4{let mut x=Snapshot::default();x.submit(1,3,Some(7u64));match k{0=>x.submit(1,4,Some(7)),1=>x.poll(1,3,Some(8)),2=>x.poll(1,u64::MAX,Some(7)),_=>x.submit(0,0,None)};x.poll(1,4,Some(7));assert_eq!(x.value(),None);}
}
#[test]fn r14s_gain_missing_snapshot_is_never_late_reconstructed(){let mut x=Snapshot::default();x.submit(1,9,None::<u64>);x.poll(1,10,Some(7));assert_eq!(x.value(),None);}

}
