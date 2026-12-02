use super::cam::Stamp;
#[derive(Debug,PartialEq,Eq,Clone,Copy)] pub(super) enum Allocation{Adjacent,OnePending}
pub(super) fn allocation(p:Option<Stamp>,c:Option<Stamp>,same_pending:bool)->Option<Allocation>{
 let (p,c)=(p?,c?);
 if p.viewport==0||p.history_epoch==0||c.viewport!=p.viewport||c.history_epoch!=p.history_epoch{return None}
 if p.sequence==0{return None}
 match c.sequence.checked_sub(p.sequence)?{1=>Some(Allocation::Adjacent),2 if same_pending=>Some(Allocation::OnePending),_=>None}
}
pub(super) fn once_native<'a,T:Eq+'a>(id:&T,mut entries:impl Iterator<Item=(&'a T,u32,u32)>)->bool{
 entries.next().is_some_and(|(v,recorded,sent)|v==id && recorded==1 && sent<=1) && entries.next().is_none()
}
pub(super) fn actual<P:Eq,Q:Eq>(wanted:Stamp,now:Option<Stamp>,expected:Stamp,actual:Stamp,
    keys:(&P,&P),queues:(&Q,&Q,&Q))->bool{
 now==Some(wanted) && actual==expected && allocation(Some(actual),Some(wanted),false)==Some(Allocation::Adjacent)
 && keys.0==keys.1 && queues.0==queues.1 && queues.1==queues.2
}
#[cfg(test)]mod tests{
 use super::*;
 #[test]fn r14ac_duplicate_late_or_wrong_recording_cannot_be_the_one_pending(){
  assert!(once_native(&8,[(&8,1,0)].into_iter()));assert!(once_native(&8,[(&8,1,1)].into_iter()));
  for rows in [vec![],vec![(&9,1,0)],vec![(&8,1,2)],vec![(&8,2,0)],vec![(&8,1,0),(&8,1,0)]]{assert!(!once_native(&8,rows.into_iter()))}
 }
 fn s(n:u64)->Stamp{Stamp{sequence:n,viewport:17,history_epoch:6}}
 #[test]fn r14ac_observed_fminus2_can_only_allocate_with_one_actual_pending(){
  for f in [52200,52201]{
   assert_eq!(allocation(Some(s(f-2)),Some(s(f)),true),Some(Allocation::OnePending));
   assert_eq!(allocation(Some(s(f-2)),Some(s(f)),false),None);
   assert_eq!(allocation(Some(s(f-1)),Some(s(f)),false),Some(Allocation::Adjacent));
   assert!(actual(s(f),Some(s(f)),s(f-1),s(f-1),(&54,&54),(&7,&7,&7)));
   assert!(!actual(s(f),Some(s(f)),s(f-1),s(f-2),(&54,&54),(&7,&7,&7)));
  }
 }
 #[test]fn r14ac_cut_replay_and_delayed_or_different_predecessor_never_authorize(){
  let f=s(52200);let prior=s(52199);
  for p in [s(52197),f,s(52201),s(u64::MAX),Stamp{viewport:28,..prior},Stamp{history_epoch:7,..prior}]{assert_eq!(allocation(Some(p),Some(f),true),None)}
  assert!(!actual(f,None,prior,prior,(&3,&3),(&1,&1,&1)));
  for v in [s(52198),f,Stamp{viewport:22,..prior},Stamp{history_epoch:7,..prior}]{assert!(!actual(f,Some(f),prior,v,(&3,&3),(&1,&1,&1)))}
  assert!(!actual(f,Some(f),prior,prior,(&3,&4),(&1,&1,&1)));
  for q in [(1,2,1),(2,1,1),(1,1,2)]{assert!(!actual(f,Some(f),prior,prior,(&3,&3),(&q.0,&q.1,&q.2)))}
 }
}
