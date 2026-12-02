//! Choose what to sample, never what counts as the same object.
//! Full GPU/recording/geometry gates live downstream. Partial keys cannot be exported as an identity.
use std::collections::{BTreeMap,BTreeSet};
type R=(usize,u64,u64);type Id=[R;3];
fn parts(id:Id,mask:u8)->Id{std::array::from_fn(|i|if mask&(1<<i)!=0{id[i]}else{(0,0,0)})}
#[derive(Default,Debug)]
pub(super) struct Profile{
 pub exact_common:[usize;7],pub exact_unique:[usize;7],pub role_backing:[usize;3],
 pub role_start:[usize;3],pub role_range:[usize;3],pub next_mask:u8,
}
pub(super) fn profile(ids:&BTreeMap<Id,[(usize,bool);2]>,clean:bool)->Profile{
 let mut p=Profile::default();
 for mask in 1u8..8{
  let mut hist=BTreeMap::<Id,[usize;2]>::new();
  for (id,rows) in ids{let entry=hist.entry(parts(*id,mask)).or_default();
   for k in 0..2{entry[k]+=rows[k].0;}}
  let i=mask as usize-1;p.exact_common[i]=hist.values().filter(|v|v[0]>0&&v[1]>0).count();
  p.exact_unique[i]=hist.values().filter(|v|**v==[1,1]).count();
 }
 for role in 0..3{
  let count=|level:u8|{
    let mut a:[BTreeSet<R>;2]=Default::default();
    for(id,n)in ids{let (r,o,s)=id[role];for k in 0..2{if n[k].0>0{a[k].insert((r,if level>=1{o}else{0},if level>=2{s}else{0}));}}}
    a[0].intersection(&a[1]).count()
  };
  p.role_backing[role]=count(0);p.role_start[role]=count(1);p.role_range[role]=count(2);
 }
 // A full-key overlap already has a route. Otherwise prefer the largest
 // number of unique candidates, then the mask with most evidence components.
 // 4 is just a sampling-budget threshold; never used as a truth threshold.
 if clean && p.exact_unique[6]==0{
  p.next_mask=(1u8..7).filter(|m|p.exact_unique[*m as usize-1]>=4)
    .max_by_key(|m|(p.exact_unique[*m as usize-1],m.count_ones(),*m)).unwrap_or(7);
 }else{p.next_mask=7}
 p
}
pub(super) struct Plan{mask:u8,pairs:BTreeMap<Id,[bool;2]>,solo:[usize;2],seen:[BTreeSet<Id>;2],duplicates:BTreeSet<Id>}
impl Plan{
 pub(super) fn new(mask:u8)->Self{Self{mask:if(1..=7).contains(&mask){mask}else{7},pairs:Default::default(),
   solo:[0;2],seen:Default::default(),duplicates:Default::default()}}
 pub(super) fn admit(&mut self,k:usize,id:Id)->bool{
  if k>1{return false}
  if self.seen[k].contains(&id){self.duplicates.insert(id);return false}
  let key=parts(id,self.mask);
  let paired=if self.pairs.contains_key(&key)||self.pairs.len()<12{
    let v=self.pairs.entry(key).or_default();let first=!v[k];v[k]=true;first
  }else{false};
  if !paired{if self.solo[k]>=12{return false}self.solo[k]+=1}
  self.seen[k].insert(id);true
 }
 pub(super) fn same_full(&self,id:Id)->bool{self.seen.iter().all(|s|s.contains(&id))&&!self.duplicates.contains(&id)}
 pub(super) fn matched_full(&self)->usize{self.seen[0].iter().filter(|id|self.same_full(**id)).count()}
}
#[cfg(test)]mod tests{
 use super::*;
 fn id(i:usize,frame:usize)->Id{[(100+i,0,128),(200+frame,i as u64,48),(500+i,0,96)]}
 #[test]fn r14t_sampling_finds_real_stable_parts_but_never_mints_instance(){
  let mut rows=BTreeMap::new();for f in 0..2{for i in 0..146{rows.entry(id(i,f)).or_insert([(0,false);2])[f].0+=1}}
  let p=profile(&rows,true);assert_eq!(p.next_mask,5);assert_eq!(p.exact_unique[6],0);
  assert_eq!(p.role_backing,[146,0,146]);assert_eq!(profile(&rows,false).next_mask,7);
  let mut strategy=Plan::new(p.next_mask);let mut counts=[0;2];
  for f in [0,1]{for i in (0..146).map(|n|if f==0{n}else{145-n}){counts[f]+=usize::from(strategy.admit(f,id(i,f)));}}
  assert_eq!(counts,[24,24]);assert_eq!(strategy.matched_full(),0);
  for i in 0..12{assert!(strategy.seen.iter().enumerate().all(|(f,x)|x.contains(&id(i,f))));}
 }
 #[test]fn r14t_sampling_no_components_shared_never_starves_later_frame(){
  for order in [[0usize,1],[1,0]]{let mut plan=Plan::new(7);let mut n=[0;2];
   for f in order{for i in 0..146{n[f]+=usize::from(plan.admit(f,id(i,f)));}}
   assert_eq!(n[order[0]],24);assert_eq!(n[order[1]],12);assert_eq!(plan.matched_full(),0);}
 }
 #[test]fn r14t_sampling_duplicates_refuse_even_when_partial_key_is_selected(){
  let mut plan=Plan::new(5);let a=id(9,0);assert!(plan.admit(1,a));assert!(plan.admit(0,a));
  assert!(plan.same_full(a));assert!(!plan.admit(0,a));assert!(!plan.same_full(a));
 }
}
