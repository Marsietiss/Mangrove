//! Scope the original GPU encoder's output to the frame that reads it. No use of
//! a CPU guess, old frame's temporal readback, or wait for a late GPU packet.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(super) struct Range{pub(super) owner:usize,pub(super) allocation:usize,pub(super) byte:u64}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(super) struct Submit{pub(super) queue:usize,pub(super) fence:u64,pub(super) call:u64,pub(super) list:usize,pub(super) issue:u64}
#[derive(Clone,Copy,Debug)]
pub(super) struct Writer{pub(super) frame:u64,pub(super) range:Range,pub(super) stamp:u64,pub(super) pos:Submit}
#[derive(Clone,Copy,Debug)]
pub(super) struct Read{pub(super) frame:u64,pub(super) range:Range,pub(super) stamp:u64,pub(super) pos:Submit}
#[derive(Clone,Copy,Debug)]
pub(super) struct Resolved{pub(super) frame:u64,pub(super) scale:f32,pub(super) producer:Digest}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(super) struct Digest{pub(super) writer_frame:u64,pub(super) writer_stamp:u64,pub(super) reader_stamp:u64,pub(super) signal:u64}

/// Ratio/linear-domain interpretation comes from the caller's pinned native shader contract:
/// the stored source is decoded by C; the input's pre-exposure is therefore its reciprocal.
/// A matching result is only an encoder scale, not a scene radiometry or permission receipt.
pub(super) fn resolve(writer:Writer,reader:Read,observed:u64,rows:[f32;4])->Option<Resolved>{
 let (w,r)=(writer.pos,reader.pos);
 if w.fence>r.fence||r.fence==0||(w.call,w.list,w.issue)>=(r.call,r.list,r.issue){return None}
 before_consumer(writer,reader.frame,reader.range,reader.stamp,r.queue,observed,rows)
}
/// A reader that has not executed yet cannot have a submit position. Its queue,
/// unique list identity and live descriptor lease are checked by the caller
/// within a serialized submission. Only an already completed prior writer fits.
pub(super) fn before_consumer(writer:Writer,frame:u64,range:Range,stamp:u64,queue:usize,observed:u64,rows:[f32;4])->Option<Resolved>{
 let w=writer.pos;
 if writer.frame==0||writer.frame.checked_add(1)!=Some(frame)||writer.range!=range||
  writer.range.owner==0||writer.range.allocation==0||writer.stamp==0||stamp==0||
  w.queue==0||w.queue!=queue||w.fence==0||
  observed==u64::MAX||observed<w.fence||
  !rows.iter().all(|v|v.is_finite()&&*v>0.){return None}
 if (f64::from(rows[0])*f64::from(rows[1])-1.).abs()>1e-4 ||
    (f64::from(rows[2])*f64::from(rows[3])-1.).abs()>1e-4{return None}
 Some(Resolved{frame,scale:rows[1],producer:Digest{writer_frame:writer.frame,writer_stamp:writer.stamp,reader_stamp:stamp,signal:w.fence}})
}

#[cfg(test)]mod tests{
 use super::*;
 fn case()->(Writer,Read){let range=Range{owner:45,allocation:20,byte:64};let pos=Submit{queue:10,fence:31,call:45,list:8,issue:2};
  (Writer{frame:18,range,stamp:6,pos},Read{frame:19,range,stamp:12,pos:Submit{fence:33,call:54,..pos}})}
 #[test]fn r14aq_exact_previous_encoder_yields_its_variable_inverse_not_a_default(){
  let(w,r)=case();for c in [2.5f32,63.,256.]{let x=resolve(w,r,31,[c,c.recip(),8.,0.125]).unwrap();assert_eq!((x.frame,x.scale,x.producer.writer_stamp,x.producer.reader_stamp),(19,c.recip(),6,12));}
 }
 #[test]fn r14ar_encoder_can_be_ready_before_current_list_has_executed(){
  let(w,r)=case();let words=[16.,1./16.,4.,0.25];let get=|frame,range,q,at|before_consumer(w,frame,range,7,q,at,words);
  assert_eq!(get(r.frame,r.range,10,31).map(|x|x.scale),Some(0.0625));
  assert!(get(r.frame,r.range,10,30).is_none());assert!(get(r.frame,r.range,10,u64::MAX).is_none());
  assert!(get(r.frame,Range{byte:0,..r.range},10,31).is_none());assert!(get(r.frame,r.range,11,31).is_none());
 }
 #[test]fn r14aq_refuses_late_foreign_or_reused_scale(){
  let(w,r)=case();let b=[32.,1./32.,4.,0.25];assert!(resolve(w,r,30,b).is_none());assert!(resolve(w,r,u64::MAX,b).is_none());
  for bad in [Read{frame:20,..r},Read{range:Range{byte:128,..r.range},..r},Read{range:Range{allocation:21,..r.range},..r},Read{pos:Submit{queue:11,..r.pos},..r},Read{pos:Submit{call:44,..r.pos},..r},Read{stamp:0,..r}]{assert!(resolve(w,bad,31,b).is_none())}
  assert!(resolve(w,r,31,[32.,1.,4.,0.25]).is_none());assert!(resolve(w,r,31,[32.,1./32.,f32::NAN,0.25]).is_none());
 }
}
