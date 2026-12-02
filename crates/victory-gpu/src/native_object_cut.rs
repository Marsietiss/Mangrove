//! Prefix of actual queue submissions, not recording/callback order. No GPU or renderer dependencies.
use std::collections::{BTreeMap,BTreeSet};
pub(crate) type Range=(usize,u64,u64);
pub(crate) type Id=[Range;3];
#[derive(Clone,Copy)]pub(crate) enum Seen{Known(Id,bool),Unknown(Option<Range>)}
#[derive(Default)]struct Rec{rows:Vec<Seen>,sent:Option<(usize,u64)>,repeat:bool,reset:bool}
#[derive(Default)]pub(crate) struct Cut{lists:BTreeMap<(usize,u64,usize),Rec>,last:BTreeMap<usize,u64>,rows:usize,overflow:bool}
#[derive(Default)]struct Spans{edges:BTreeMap<(usize,usize,usize),(Vec<u64>,Vec<u64>)>,invalid:bool}
impl Spans{
 fn record(&mut self,k:usize,role:usize,r:Range,count:usize){
    if count==0{return}let Some(end)=r.1.checked_add(r.2)else{self.invalid=true;return};
    if r.0==0||r.2==0{self.invalid=true;return}
    let (lo,hi)=self.edges.entry((k,role,r.0)).or_default();
    for _ in 0..count{lo.push(r.1);hi.push(end)}
 }
 fn finish(&mut self){for(lo,hi)in self.edges.values_mut(){lo.sort_unstable();hi.sort_unstable();}}
 fn count(&self,k:usize,role:usize,r:Range)->Option<usize>{
    if self.invalid||r.0==0||r.2==0{return None}let end=r.1.checked_add(r.2)?;
    let Some((a,b))=self.edges.get(&(k,role,r.0))else{return Some(0)};
    // Starts before the exclusive end, less spans ended at/before the start.
    a.partition_point(|x|*x<end).checked_sub(b.partition_point(|x|*x<=r.1))
 }
}
#[derive(Default)]pub(crate) struct Frozen{pub known:[usize;2],pub unknown:[usize;2],pub submitted:[usize;2],pub same_cut:[usize;2],pub overlap:usize,pub sample:super::sampling::Profile,pub usable:BTreeSet<Id>,pub blocked:bool,eligible:[BTreeSet<Id>;2],spans:Spans,scope5_clean:bool,scope5:[BTreeMap<(usize,usize),Vec<(Id,usize)>>;2]}
impl Frozen{
 /// Scope is defined by the exact two physical view ranges, not a persistent instance.
 pub(super) fn scoped5(&self,old:Id,new:Id)->bool{
   if !self.scope5_clean||!self.both_admitted(old,new)||old[0]!=new[0]||old[2]!=new[2]{return false}
   [old,new].into_iter().enumerate().all(|(k,id)|self.scope5[k].get(&(id[0].0,id[2].0)).is_some_and(|v|{
      let mut a=v.iter().filter(|(x,_)|x[0]==id[0]&&x[2]==id[2]);a.next()==Some(&(id,1))&&a.next().is_none()
   }))
 }
 /// Exclude another actually submitted draw, even an unsampled one with different/overlapping
 /// bounds, that could have fetched ALL of the same physical vertex and topology words.
 pub(super) fn excludes_joint_alias(&self,k:usize,id:Id,r:[Range;2])->bool{
   fn fits(a:Range,b:Range)->bool{a.0==b.0&&b.2!=0&&a.1<=b.1&&a.1.checked_add(a.2).zip(b.1.checked_add(b.2)).is_some_and(|(a,b)|b<=a)}
   if k>1||!self.scope5_clean||!fits(id[0],r[0])||!fits(id[2],r[1]){return false}
   self.scope5[k].get(&(id[0].0,id[2].0)).is_some_and(|v|{let mut it=v.iter().filter(|(x,_)|fits(x[0],r[0])&&fits(x[2],r[1]));it.next()==Some(&(id,1))&&it.next().is_none()})
 }
 /// Two independent cut memberships, never a claim that these represent one primitive/instance.
 pub(super) fn both_admitted(&self,old:Id,now:Id)->bool{!self.blocked && self.eligible[0].contains(&old)&&self.eligible[1].contains(&now)}
 /// Conservative exclusion of a second submitted view in THIS original mesh role. Counts
 /// unsampled draws too. Not a write-generation, a title object ID or a whole-game census.
 pub(super) fn unique_role_span(&self,k:usize,role:usize,id:Id,r:Range)->bool{
    if k>1||role>2||self.blocked||self.unknown!=[0,0]||self.same_cut!=[0,0]||!self.eligible[k].contains(&id){return false}
    let bound=id[role];let fits=r.0==bound.0&&r.1>=bound.1&&r.2>0&&r.1.checked_add(r.2).zip(bound.1.checked_add(bound.2)).is_some_and(|(a,b)|a<=b);
    fits&&self.spans.count(k,role,r)==Some(1)
 }
}
impl Cut{
 pub(crate) fn note(&mut self,k:usize,list:usize,epoch:u64,value:Seen){
  if k>1||list==0||epoch==0||self.rows>=8192{self.overflow=true;return}
  let key=(list,epoch,k);if self.lists.len()>=512&&!self.lists.contains_key(&key){self.overflow=true;return}
  let r=self.lists.entry(key).or_default();if r.reset||r.sent.is_some(){self.overflow=true;return}r.rows.push(value);self.rows+=1
 }
 pub(crate) fn reset(&mut self,list:usize){for((p,_,_),r)in self.lists.range_mut((list,0,0)..=(list,u64::MAX,usize::MAX)){
  debug_assert_eq!(*p,list);r.reset=true;}}
 pub(crate) fn sent(&mut self,list:usize,q:usize,v:u64){
  for (_,r)in self.lists.range_mut((list,0,0)..=(list,u64::MAX,usize::MAX)){if r.reset{continue}
   if r.sent.is_some(){r.repeat=true}else{r.sent=Some((q,v))}}
 }
 pub(crate) fn front(&mut self,q:usize,v:u64){if q==0||v==0||self.last.len()>=16&&!self.last.contains_key(&q){self.overflow=true;return}
  let last=self.last.entry(q).or_default();if v<*last{self.overflow=true}*last=(*last).max(v);
 }
 pub(crate) fn seal(&self,q:usize,signals:[u64;2])->Option<Frozen>{
  if q==0||signals[0]==0||signals[0]>=signals[1]||self.last.get(&q).is_none_or(|&s|s<signals[1]){return None}
  let mut f=Frozen{blocked:self.overflow,..Default::default()};let mut ids:BTreeMap<Id,[(usize,bool);2]>=Default::default();let mut excluded=BTreeSet::new();let mut regions=BTreeSet::new();
  for((_,_,k),r)in &self.lists{
   let k=*k;let Some((queue,v))=r.sent else{continue};if queue==q&&v>signals[k]{continue}
   if queue!=q||v==0{f.blocked=true;continue}
   f.submitted[k]+=r.rows.len();
   // Same-fence list/command order is not established. It can invalidate a candidate, never support it.
   let ambiguous=v==signals[k]||r.repeat||k==1&&v<=signals[0];if v==signals[k]{f.same_cut[k]+=r.rows.len()}
   for v in &r.rows{match *v{Seen::Unknown(root)=>{f.unknown[k]+=1;if let Some(r)=root{regions.insert(r);}else{f.blocked=true;}},
     Seen::Known(id,admitted)=>{if ambiguous{excluded.insert(id);}let z=&mut ids.entry(id).or_default()[k];z.0+=1;z.1|=admitted;}}}
  }
  f.scope5_clean=!f.blocked&&f.unknown==[0,0]&&f.same_cut==[0,0]&&excluded.is_empty();
 f.sample=super::sampling::profile(&ids,!f.blocked && f.unknown==[0,0] && f.same_cut==[0,0] && excluded.is_empty());
  for(id,x)in ids{for k in 0..2{f.known[k]+=usize::from(x[k].0>0)}if x.iter().all(|a|a.0>0){f.overlap+=1}
   for k in 0..2{if x[k].0>0{f.scope5[k].entry((id[0].0,id[2].0)).or_default().push((id,x[k].0));}for(role,&r)in id.iter().enumerate(){f.spans.record(k,role,r,x[k].0)}}
   if !f.blocked&&!excluded.contains(&id)&&!regions.contains(&id[0]){
     for k in 0..2{if x[k]==(1,true){f.eligible[k].insert(id);}}
     if x==[(1,true);2]{f.usable.insert(id);}
   }}
  f.spans.finish();Some(f)
 }
}
#[cfg(test)]mod tests{use super::*;const A:Id=[(1,3,128);3];const B:Id=[(2,3,128);3];
 #[test]fn r14t_sampling_two_one_frame_owners_are_not_proof_of_one_object(){
  let mut c=Cut::default();c.note(0,4,1,Seen::Known(A,true));c.sent(4,1,9);
  c.note(1,5,2,Seen::Known(B,true));c.sent(5,1,19);c.front(1,20);
  let s=c.seal(1,[10,20]).unwrap();assert!(s.both_admitted(A,B));assert!(!s.both_admitted(B,A));
  assert_eq!(s.overlap,0);assert!(s.usable.is_empty());
  c.note(0,6,3,Seen::Known(A,false));c.sent(6,1,8);
  assert!(!c.seal(1,[10,20]).unwrap().both_admitted(A,B));
 }
 #[test]fn r14t_sampling_unread_or_unadmitted_alias_still_blocks_instance_span(){
  let mut c=Cut::default();let mut neighbor=B;neighbor[1]=(1,100,96);
  c.note(0,4,1,Seen::Known(A,true));c.note(0,4,1,Seen::Known(neighbor,false));c.sent(4,1,9);
  c.note(1,5,2,Seen::Known(B,true));c.sent(5,1,19);c.front(1,20);let s=c.seal(1,[10,20]).unwrap();
  assert!(s.unique_role_span(0,1,A,(1,4,96)));
  assert!(!s.unique_role_span(0,1,A,(1,5,96))); // one byte aliases the unsampled draw
  assert!(!s.unique_role_span(0,1,A,(1,0,24)));assert!(!s.unique_role_span(0,1,A,(2,4,24)));
  c.note(1,6,3,Seen::Unknown(Some(B[0])));c.sent(6,1,18);assert!(!c.seal(1,[10,20]).unwrap().unique_role_span(0,1,A,(1,4,24)));
 }
 #[test]fn r14s_object_actual_cut_is_independent_of_recording_order_and_late_unsubmitted_draws(){
  let mut c=Cut::default();c.note(1,2,22,Seen::Known(A,true));c.note(0,1,11,Seen::Known(A,true));
  c.sent(1,4,9);c.front(4,10);assert!(c.seal(4,[10,20]).is_none());c.sent(2,4,18);c.front(4,20);
  c.note(0,3,33,Seen::Unknown(None));c.note(1,3,33,Seen::Known(A,false));let a=c.seal(4,[10,20]).unwrap();assert!(a.usable.contains(&A));assert_eq!(a.submitted,[1,1]);
  c.sent(3,4,21);assert!(c.seal(4,[10,20]).unwrap().usable.contains(&A));
 }
 #[test]fn r14s_object_submit_cut_rejects_duplicate_same_fence_unknown_region_and_foreign_queue(){
  let mut c=Cut::default();for(k,l,v)in[(1,12,18),(0,11,9)]{for id in [A,B]{c.note(k,l,1,Seen::Known(id,true));}c.sent(l,4,v)}c.front(4,20);
  c.note(1,13,2,Seen::Known(A,false));c.sent(13,4,20);let a=c.seal(4,[10,20]).unwrap();assert_eq!(a.same_cut,[0,1]);assert!(!a.usable.contains(&A)&&a.usable.contains(&B));
  c.note(0,14,3,Seen::Unknown(Some(B[0])));c.sent(14,4,8);assert!(c.seal(4,[10,20]).unwrap().usable.is_empty());
  c.note(1,15,4,Seen::Unknown(None));c.sent(15,3,1);assert!(c.seal(4,[10,20]).unwrap().blocked);
 }
 #[test]fn r14s_object_reset_discards_abandoned_recording_and_repeat_refuses_resubmission(){
  let mut c=Cut::default();c.note(0,1,11,Seen::Unknown(None));c.reset(1);c.note(0,1,12,Seen::Known(A,true));c.note(1,2,20,Seen::Known(A,true));
  c.sent(1,4,9);c.sent(2,4,16);c.front(4,20);assert!(c.seal(4,[10,20]).unwrap().usable.contains(&A));
  c.sent(1,4,18);assert!(c.seal(4,[10,20]).unwrap().usable.is_empty());
 }
}

#[cfg(test)]mod scope_tests{
 use super::*;const A:Id=[(10,100,512),(20,64,200),(30,500,128)];const B:Id=[A[0],(20,512,200),A[2]];
 fn base(extra:Option<Seen>)->Frozen{let mut c=Cut::default();c.note(0,1,1,Seen::Known(A,true));c.note(1,2,2,Seen::Known(B,true));if let Some(e)=extra{c.note(0,1,1,e)}
 c.sent(1,4,9);c.sent(2,4,16);c.front(4,20);c.seal(4,[10,20]).unwrap()}
 #[test]fn r14u_scope_requires_unique_submitted_pairs_including_unsampled_instances(){let f=base(None);assert!(f.scoped5(A,B));
 let alias=[A[0],(20,800,200),A[2]];
 assert!(!base(Some(Seen::Known(alias,false))).scoped5(A,B));assert!(!base(Some(Seen::Unknown(None))).scoped5(A,B));}
 #[test]fn r14u_scope_joint_physical_hull_excludes_overlapping_foreign_range(){let other=[(10,104,100),(20,800,200),(30,500,64)];let f=base(Some(Seen::Known(other,false)));assert!(f.scoped5(A,B));assert!(!f.excludes_joint_alias(0,A,[(10,112,36),(30,512,24)]));
 assert!(f.excludes_joint_alias(0,A,[(10,112,36),(30,550,20)]));assert!(!f.excludes_joint_alias(0,A,[(10,75,24),(30,550,20)]));}
}
