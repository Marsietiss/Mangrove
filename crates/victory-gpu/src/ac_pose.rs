//! Pure read-only pose continuity ledger. Input is only the validated original camera/HUD/base
//! at real DXGI Present; it cannot install a camera, steer input or change SDK admission.
use std::sync::{Mutex,OnceLock};
use std::time::Instant;
#[derive(Clone,Copy,Debug)]pub(crate) struct Row{pub start:u64,pub frame:u64,pub camera_fence:u64,pub present_fence:u64,when:u64,q:usize,viewport:u64,epoch:u64}
#[derive(Default)]pub(crate) struct Ledger{seen:u64,open:bool,last:Option<Row>}
impl Ledger{
 fn begin(&mut self,f:u64){
   if f==0||f<=self.seen{self.open=false;self.last=None;return}
   if self.open||self.seen.checked_add(1)!=Some(f){self.last=None}
   self.open=true;self.seen=f;
 }
 #[allow(clippy::too_many_arguments)]
 fn accept(&mut self,f:u64,prev:u64,q:usize,v:u64,h:u64,cf:u64,pf:u64,fixed:bool,now:u64){
   if f!=self.seen||!self.open{return}self.open=false;
   if !fixed||prev==0||prev.checked_add(1)!=Some(f)||q==0||v==0||h==0||cf==0||cf>pf{self.last=None;return}
   let start=self.last.filter(|r|r.frame==prev&&r.q==q&&r.viewport==v&&r.epoch==h&&
     r.camera_fence<cf&&r.present_fence<pf&&now.checked_sub(r.when).is_some_and(|age|age<=500)).map_or(prev,|r|r.start);
   self.last=Some(Row{start,frame:f,camera_fence:cf,present_fence:pf,when:now,q,viewport:v,epoch:h});
 }
 fn snapshot(&self,now:u64)->Option<Row>{self.last.filter(|r|!self.open&&self.seen==r.frame&&r.frame.saturating_sub(r.start)>=2&&now.checked_sub(r.when).is_some_and(|age|age<=500))}
 fn matches(&self,start:u64,image_frame:u64,now:u64)->bool{self.snapshot(now).is_some_and(|r|r.start==start&&start<=image_frame&&image_frame<=r.frame)}
}
fn book()->&'static Mutex<Ledger>{static S:OnceLock<Mutex<Ledger>>=OnceLock::new();S.get_or_init(Default::default)}
fn now()->u64{static T:OnceLock<Instant>=OnceLock::new();T.get_or_init(Instant::now).elapsed().as_millis()as u64}
pub(crate)fn enabled()->bool{static ON:OnceLock<bool>=OnceLock::new();*ON.get_or_init(||crate::ab_pan_study::enabled()&&std::env::var("VICTORY_RENDER_POSE_RECEIPT").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_RENDER_POSE_RECEIPT", "0", "The read-only pose continuity ledger at real Present (1; off: none; with the pan study)");
pub(crate)fn begin(f:u64){if enabled()&&let Ok(mut s)=book().lock(){s.begin(f)}}
#[allow(clippy::too_many_arguments)]
pub(crate)fn accept(f:u64,prev:u64,q:usize,v:u64,h:u64,cf:u64,pf:u64,fixed:bool){if enabled()&&let Ok(mut s)=book().lock(){s.accept(f,prev,q,v,h,cf,pf,fixed,now())}}
pub(crate)fn latest()->Option<Row>{if !enabled(){return None}book().lock().ok()?.snapshot(now())}
pub(crate)fn while_same<T>(start:u64,image:u64,f:impl FnOnce()->Result<T,&'static str>)->Result<T,&'static str>{
 let s=book().lock().map_err(|_|"pose receipt lock")?;
 if !s.matches(start,image,now()){return Err("reviewed renderer pose no longer current")}
 // Serialize the short lease claim against actual Present. No waiting or host GPU calls in f.
 f()
}

#[cfg(test)]mod tests{
use super::*;
fn accepted(s:&mut Ledger,f:u64,now:u64,fixed:bool,q:usize,v:u64,h:u64) {
 s.begin(f);s.accept(f, f-1, q,v,h, f*5,f*5+2,fixed,now);
}
#[test]fn r14ac_pose_fresh_contiguous_native_presents_are_required(){
 let mut s=Ledger::default();accepted(&mut s,10,100,true,1,3,4);
 assert!(s.snapshot(100).is_none()); accepted(&mut s,11,200,true,1,3,4);
 let r=s.snapshot(200).unwrap();assert_eq!((r.start,r.frame),(9,11));
 assert!(s.matches(r.start,r.frame,200));assert!(!s.matches(r.start,30,200));
 assert!(s.snapshot(99).is_none());assert!(s.snapshot(701).is_none());
}
#[test]fn r14ac_pose_cut_then_return_cannot_reuse_image(){
 let mut s=Ledger::default();for f in 2..=4{accepted(&mut s,f,f,true,1,3,4);}
 let r=s.snapshot(4).unwrap();accepted(&mut s,5,5,false,1,3,4);
 assert!(s.snapshot(5).is_none());for f in 6..=8 {accepted(&mut s,f,f,true,1,3,4);}
 assert!(!s.matches(r.start,r.frame,8));assert!(s.matches(5,7,8));
}
#[test]fn r14ac_pose_missed_present_view_epoch_queue_order_are_discontinuous(){
 for what in 0..5{let mut s=Ledger::default();
 for f in 10..=12{accepted(&mut s,f,f,true,1,3,4);}let old=s.snapshot(12).unwrap();
 match what{0=>{s.begin(13);assert!(s.snapshot(13).is_none());},
 1=>accepted(&mut s,13,13,true,9,3,4),2=>accepted(&mut s,13,13,true,1,8,4),
 3=>accepted(&mut s,13,13,true,1,3,8),_=>{s.begin(13);s.accept(13,12,1,3,4,3,2,true,13);}}
 assert!(!s.matches(old.start,old.frame,13));}
}
#[test]fn r14ac_pose_delayed_or_duplicate_callbacks_never_reinstate_old_frame(){
 let mut s=Ledger::default();accepted(&mut s,10,10,true,1,3,4);accepted(&mut s,11,11,true,1,3,4);
 s.begin(12);s.begin(13);s.accept(12,11,1,3,4,60,62,true,13);assert!(s.snapshot(13).is_none());
 s.accept(13,12,1,3,4,65,67,true,13);assert!(s.snapshot(13).is_none());
 s.begin(13);s.accept(13,12,1,3,4,66,68,true,14);assert!(s.snapshot(14).is_none());
}
}
