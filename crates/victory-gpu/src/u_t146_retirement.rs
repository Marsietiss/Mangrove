#[cfg(test)]mod tests{
use super::*;
#[test]fn r14u_t146_retirement_requires_actual_own_completed_fence_and_live_views(){
 let first=|f,done,valid|classify(Some((1,f,3)),done,false,false,valid,true);
 assert_eq!(first(8,Some(8),true),First::AfterFence);assert_eq!(first(8,Some(7),true),First::Early);
 assert_eq!(first(8,Some(u64::MAX),true),First::DeviceRemoved);assert_eq!(first(8,None,true),First::UnknownFence);
 assert_eq!(first(8,Some(9),false),First::AlreadyChanged);
 assert_eq!(classify(None,Some(99),false,false,true,true),First::Unsubmitted);
 assert_eq!(classify(Some((1,8,3)),Some(9),true,false,true,true),First::Ambiguous);
}
#[test]fn r14u_t146_no_late_rescue_and_no_uncertified_read(){
 let mut c=Cut::default();c.observe(First::Early);c.observe(First::AfterFence);assert!(!c.permits(false,false));
 let mut d=Cut::default();assert!(d.permits(true,true));assert!(!d.permits(true,false));
 d.observe(First::AfterFence);assert!(d.permits(false,false));assert!(d.permits(true,false));
 assert!(!c.permits(true,true),"early release cannot be hidden by later reused same-address descriptor");
}
}
#[derive(Copy,Clone,Debug,PartialEq,Eq)]
pub(super) enum First {AfterFence,Early,AlreadyChanged,Ambiguous,Unsubmitted,UnknownFence,DeviceRemoved}
#[derive(Default,Debug)]pub(super) struct Cut(Option<First>);
impl Cut{
 pub(super) fn observe(&mut self,why:First){self.0.get_or_insert(why);}
 pub(super) fn first(&self)->Option<First>{self.0}
 pub(super) fn permits(&self,slot:bool,view:bool)->bool{
  match self.0{Some(First::AfterFence)=>true,None=>slot&&view,_=>false}
 }
}
pub(super) fn classify(pos:Option<(usize,u64,usize)>,done:Option<u64>,bad:bool,abandoned:bool,slot:bool,view:bool)->First{
 if bad||abandoned{return First::Ambiguous}
 let Some((q,f,_))=pos else{return First::Unsubmitted};
 if q==0||f==0||f==u64::MAX{return First::UnknownFence}
 let Some(v)=done else{return First::UnknownFence};
 if v==u64::MAX{return First::DeviceRemoved}
 if !slot||!view{return First::AlreadyChanged}
 if v<f{First::Early}else{First::AfterFence}
}
