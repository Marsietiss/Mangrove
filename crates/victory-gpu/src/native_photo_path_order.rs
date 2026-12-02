#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(super) struct Pos { pub(super) queue:usize,pub(super) fence:u64,pub(super) call:u64,pub(super) index:usize,pub(super) sequence:u64 }
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(super) struct Site {pub(super) frame:u64,pub(super) owner:usize,pub(super) kind:u8,pub(super) pos:Option<Pos>,pub(super) bad:bool}
#[derive(PartialEq,Eq,Debug)]pub(super) enum Table{Direct(u32),Rebuilt(u32)}
pub(super) fn uploaded_table(offset:u32,rebuilt:&[(u8,u32)],slot:u8)->Option<Table>{
 if !offset.is_multiple_of(32){return None}let mut it=rebuilt.iter().filter(|v|v.0==slot);let first=it.next();
 if it.next().is_some(){return None}match first{None=>Some(Table::Direct(offset)),Some(v)if v.1==offset=>Some(Table::Rebuilt(offset)),_=>None}
}
#[cfg(test)]mod ntests{
 use super::*;
 #[test]fn r14n_photo_existing_direct_table_is_not_a_missing_rebuilt_table(){
    assert_eq!(uploaded_table(96,&[(1,352)],0),Some(Table::Direct(96)));
    assert_eq!(uploaded_table(352,&[(1,352)],1),Some(Table::Rebuilt(352)));
    assert_eq!(uploaded_table(95,&[],0),None);
    assert_eq!(uploaded_table(352,&[(1,384)],1),None);
    assert_eq!(uploaded_table(352,&[(1,352),(1,352)],1),None);
 }
 #[test]fn r14n_photo_previous_recorded_writer_stays_separate_from_current(){
  let a=Pos{queue:2,fence:8,call:4,index:0,sequence:9};let b=Pos{queue:2,fence:9,call:6,index:1,sequence:2};
  let w=Site{frame:21,owner:91,kind:0,pos:Some(a),bad:false};let r=Site{frame:22,owner:91,kind:2,pos:Some(b),bad:false};
  assert!(previous(w,r));assert!(!earlier(w,r));assert!(!previous(w,Site{kind:3,..r}));
  assert!(!previous(w,Site{frame:23,..r}));assert!(!previous(w,Site{owner:92,..r}));
 }
 #[test]fn r14n_photo_scene_identity_needs_one_valid_submitted_role(){
  let s=Site{frame:5,owner:700,kind:8,bad:false,pos:Some(Pos{queue:3,fence:19,call:4,index:1,sequence:2})};
  assert_eq!(unique_submitted([s,Site{frame:6,..s},Site{kind:3,..s},Site{pos:None,..s}],5,8),Some(s));
  assert_eq!(unique_submitted([s,s],5,8),None);
  assert_eq!(unique_submitted([s,Site{bad:true,..s}],5,8),None);
  assert_eq!(unique_submitted([Site{bad:true,..s}],5,8),None);
  assert_eq!(unique_submitted([Site{owner:0,..s}],5,8),None);
 }
}
pub(super) fn previous(w:Site,r:Site)->bool{
 matches!(r.kind,2|4) && w.frame.checked_add(1)==Some(r.frame) && ordered(w,r)
}
pub(super) fn unique_submitted(rows:impl IntoIterator<Item=Site>,frame:u64,kind:u8)->Option<Site>{
 let mut r=rows.into_iter().filter(|x|x.frame==frame && x.kind==kind && x.pos.is_some());
 let s=r.next()?;(!s.bad && s.owner!=0 && r.next().is_none()).then_some(s)
}
// 0=issued writer binding; nonzero labels are independently identified consumers.
// Order is a same-queue submit call, native list index, then recording order *within* that list.
pub(super) fn earlier(w:Site,r:Site)->bool{
 w.frame==r.frame && ordered(w,r)
}
fn ordered(w:Site,r:Site)->bool{
 let (Some(a),Some(b))=(w.pos,r.pos)else{return false};
 !w.bad && !r.bad && w.kind==0 && r.kind!=0 && w.frame!=0 && r.frame!=0 &&
 w.owner!=0 && w.owner==r.owner && a.queue!=0 && a.queue==b.queue && a.fence!=0 && a.fence<=b.fence &&
 a.call!=0 && b.call!=0 && (a.call,a.index,a.sequence)<(b.call,b.index,b.sequence)
}
#[cfg(test)]
mod tests {
 use super::*;
 fn sample(kind:u8,call:u64,index:usize,sequence:u64)->Site{
    Site{frame:41,owner:101,kind,bad:false,pos:Some(Pos{queue:9,fence:55,call,index,sequence})}
 }
 #[test] fn r14m_photo_orders_submit_not_record_time_and_never_calls_it_a_value(){
    let r=sample(2,2,1,8);
    assert!(earlier(sample(0,1,8,99),r));
    assert!(earlier(sample(0,2,0,99),r));
    assert!(earlier(sample(0,2,1,7),r));
    assert!(!earlier(sample(0,2,1,8),r));
    assert!(!earlier(sample(0,3,0,1),r));
 }
 #[test] fn r14m_photo_rejects_reuse_wrong_owner_queue_frame_and_missing_submit(){
    let r=sample(2,2,1,8);
    let w=sample(0,1,0,1);
    for other in [Site{owner:321,..w}, Site{frame:42,..w},Site{bad:true,..w},Site{pos:None,..w},Site{kind:3,..w}] {
      assert!(!earlier(other,r))
    }
    let p=w.pos.unwrap();
    for b in [Pos{queue:8,..p},Pos{fence:0,..p},Pos{fence:56,..p},Pos{call:0,..p}]{
      assert!(!earlier(Site{pos:Some(b),..w},r))
    }
    assert!(!earlier(w,Site{bad:true,..r})); assert!(!earlier(w,Site{owner:0,..r}));
 }
}
