//! Non-consuming post-fill access to the exact physical current camera lens.
//! Deliberately not a scene, origin, continuity, or eligibility authority.
use super::*;
#[must_use]
pub(crate) struct FilledLens {
    pub(crate) lens_bits:[u64;4], pub(crate) recording:u64,
    #[cfg(feature="diagnostics")] pub(crate) motion:MotionId,
    #[cfg(feature="diagnostics")] pub(crate) bind:u64,
    #[cfg(feature="diagnostics")] pub(crate) fill:u64,
    pub(crate) site:calibration::Site,
    history:Option<HistoryReceipt>,
    life:Arc<Life>,
}
impl FilledLens {
    pub(crate) fn title_history(&self)->Option<(u64,effective_history::Choice)>{
        let h=self.history.as_ref()?;
        (self.open() && h.life.0.lock().ok().is_some_and(|s|matches!(*s,Status::New))).then_some((h.generation,h.choice))
    }
    // A replay, reset, a second fill or consuming the camera for the original
    // route makes this late-choice witness unusable. No earlier frame reuse.
    pub(crate) fn open(&self)->bool {
        self.life.0.lock().is_ok_and(|s| matches!(*s,Status::New))
    }
}
fn unique_original(mut ids:impl Iterator<Item=Option<usize>>,index:usize,need:usize)->bool {
    let mut found=false;
    for (i,v) in ids.by_ref().enumerate(){
        let Some(v)=v else{return false};
        if v==need {if i!=index||found{return false} found=true;}
    }
    found
}
fn peek(armed:bool, epoch:u64, fills:u8, state:&Status, pose:Option<&math::Pose>)->Result<[u64;4],&'static str>{
    if !armed||epoch==0||fills!=1{return Err("not_one_armed_completed_fill")}
    if !matches!(state,Status::New){return Err("revoked_or_previously_consumed_fill")}
    let l=&pose.ok_or("no_current_decoded_lens")?.lens;
    Ok([l.near,l.far,l.vertical_fov,l.aspect].map(f64::to_bits))
}
impl Handle {
    pub(super) fn exact_history(&self,g:&[Slot],s:&Slot)->Option<HistoryReceipt>{
        self.history.as_ref().and_then(|(generation,life)|{
          let mut rs=g.iter().filter(|r|r.generation==*generation && r.epoch==s.epoch && r.bytes==208 && r.armed && r.nfill==1 &&
               r.native_heap==s.native_heap && r.title_heap==s.title_heap && s.index.checked_add(1)==Some(r.index) && eq(&r.list,&self.list) && Arc::ptr_eq(&r.life,life));
          let r=rs.next()?;if rs.next().is_some()||!life.0.lock().ok().is_some_and(|v|matches!(*v,Status::New)){return None}
          Some(HistoryReceipt{generation:*generation,units:r.units,choice:r.choice?,life:life.clone()})
        })
    }
    /// True original submission only. Unlike take(), this never removes the pose,
    /// transitions lifetime, or consumes the native fallback's binding.
    pub(crate) fn stage_filled_lens(&self,lists:&[Option<ID3D12CommandList>],index:usize)->Result<FilledLens,&'static str>{
        if !self.df11_pinned || self.bind==0 || self.fill_generation==0 {return Err("not_pinned_native_b0")}
        if !unique_original(lists.iter().map(|v|v.as_ref().and_then(raw)),index,self.list.identity){
            return Err("ambiguous_or_wrong_original_submission")
        }
        let g=BOOK.lock().map_err(|_|"slot_book_lock")?;
        let mut matching=g.iter().filter(|s|s.generation==self.fill_generation && eq(&s.list,&self.list) && Arc::ptr_eq(&s.life,&self.life));
        let s=matching.next().ok_or("expired_fill_generation")?;
        if matching.next().is_some(){return Err("ambiguous_fill_generation")}
        let state=s.life.0.lock().map_err(|_|"slot_lock")?;
        let lens_bits=peek(s.armed,s.epoch,s.nfill,&state,s.pose.as_ref())?;
        let history=self.exact_history(&g,s);
        Ok(FilledLens{history,lens_bits,recording:s.epoch,
            #[cfg(feature="diagnostics")] motion:self.motion,
            #[cfg(feature="diagnostics")] bind:self.bind,
            #[cfg(feature="diagnostics")] fill:self.fill_generation,
            site:self.site,life:s.life.clone()})
    }
}
#[cfg(test)] mod test{
 use super::*;
 #[test]fn r14s_exact_original_list_slot_or_reject(){
   assert!(unique_original([Some(22),Some(11),Some(33)].into_iter(),1,11));
   for xs in [[Some(11),Some(11),Some(33)],[Some(11),Some(22),Some(33)],[None,Some(11),Some(33)],[Some(22),None,Some(33)]]{
      assert!(!unique_original(xs.into_iter(),1,11));
   }
 }
 #[test]fn r14s_current_physical_fill_not_forecast_and_peek_preserves_original(){
   fn decoded(y:f32)->math::Pose{
     let mut b=[0u8;480];
     let id:[[f32;4];4]=std::array::from_fn(|i|std::array::from_fn(|j|if i==j{1.}else{0.}));
     let pr=[[1.6f32,0.,0.,0.],[0.,y,0.,0.],[0.,0.,0.000005,-1.],[0.,0.,0.05000025,0.]];
     for(off,m)in[(0,id),(64,pr),(128,id),(224,id),(288,pr),(352,pr),(416,pr)]{
       for (n,w) in m.into_iter().flatten().enumerate(){b[off+4*n..off+4*n+4].copy_from_slice(&w.to_le_bytes())}
     }
     math::decode(&b).unwrap()
   }
   let prior=decoded(2.4);let mut cur=Some(decoded(2.8));
   let a=peek(true,61,1,&Status::New,Some(&prior)).unwrap();
   let b=peek(true,62,1,&Status::New,cur.as_ref()).unwrap();
   assert_ne!(a[2],b[2]);
   assert_eq!(b[2],cur.as_ref().unwrap().lens.vertical_fov.to_bits());
   for (armed,epoch,count,status) in [(false,62,1,Status::New),(true,0,1,Status::New),(true,62,0,Status::New),(true,62,2,Status::New),(true,62,1,Status::Invalid),(true,62,1,Status::Taken)]{
      assert!(peek(armed,epoch,count,&status,cur.as_ref()).is_err());
   }
   assert!(peek(true,62,1,&Status::New,None).is_err());
   // Native fallback still owns the original Pose: neither success nor refusal consumed it.
   assert_eq!(cur.take().unwrap().lens.vertical_fov.to_bits(),b[2]);
 }
}
