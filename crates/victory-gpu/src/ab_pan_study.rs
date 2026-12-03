//! Short, non-renewable normal-input leases for an explicitly enabled local graphics study.
use std::{cell::Cell,sync::{Mutex,OnceLock,atomic::{AtomicBool,Ordering}},time::Instant};
const HARD_MS:u64=2100;const FRESH:u64=300;
#[derive(Clone,Copy,Debug)] pub struct Tag{pub id:u64,pub frame:u64,reads:u64}
#[derive(Clone,Copy,Debug)]struct Run{id:u64,axis:i8,p:u16,start:u64,last:Option<u64>,reads:u64,first:Option<(u64,usize,u64,u64)>}
#[derive(Default)]pub struct Pan{high:u64,r:Option<Run>}
impl Pan{
 pub fn begin(&mut self,now:u64,id:u64,axis:i8,p:u16)->Result<(),&'static str>{
  self.expire(now);if self.r.is_some()||id==0||id<=self.high||id>1_000_000||![-2,-1,1,2].contains(&axis)||!(300..=560).contains(&p){return Err("busy, stale ticket, or outside the bounded input range")}
  self.high=id;self.r=Some(Run{id,axis,p,start:now,last:None,reads:0,first:None});Ok(())
 }
 fn expire(&mut self,now:u64){if self.r.is_some_and(|r|now<r.start||now-r.start>=HARD_MS){self.r=None}}
 pub fn stop(&mut self,id:u64){if self.r.is_some_and(|r|r.id==id){self.r=None}}
 pub fn drive(&mut self,now:u64,idle:bool)->Option<(u64,i8,u16)>{self.expire(now);if !idle{self.r=None} self.r.map(|r|(r.id,r.axis,r.p))}
 pub fn delivered(&mut self,now:u64,id:u64,x:f32,y:f32){self.expire(now);let Some(r)=self.r.as_mut()else{return};if r.id!=id{return}
  let (a,b)=if r.axis.abs()==1{(x,y)}else{(y,x)};if !a.is_finite()||!b.is_finite()||b.abs()>0.012||(a*r.axis.signum() as f32-r.p as f32/1000.).abs()>0.025{self.r=None;return}
  r.reads+=1;r.last=Some(now)
 }
 pub fn record(&mut self,now:u64,frame:u64)->Option<Tag>{self.expire(now);let r=self.r?;let last=r.last?;(frame>0&&now>=last&&now-last<=FRESH).then_some(Tag{id:r.id,frame,reads:r.reads})}
 pub fn submit(&mut self,now:u64,t:Tag,q:usize,f:u64)->u8{
  self.expire(now);let Some(r)=self.r.as_mut()else{return 0};if r.id!=t.id{return 0}
  if q==0||f==0||r.last.is_none_or(|v|now<v||now-v>FRESH){self.r=None;return 0}
  if let Some((frame,queue,fence,reads))=r.first{
   if t.frame==frame&&queue==q&&f==fence{return 0}
   let ok=frame.checked_add(1)==Some(t.frame)&&q==queue&&f>fence&&t.reads>reads;self.r=None;return if ok{2}else{0}
  }
  r.first=Some((t.frame,q,f,t.reads));1
 }
}
pub fn counts(axis:i8,p:u16,dt_us:u64,sens:f32)->Option<(i64,i64)>{
 if ![-2,-1,1,2].contains(&axis)||!(300..=560).contains(&p)||!(2000..=240000).contains(&dt_us)||!(0.02..=1.).contains(&sens){return None}
 let v=((2000./f64::from(sens))*f64::from(p)/1000.*dt_us as f64/1e6).round() as i64*i64::from(axis.signum());Some(if axis.abs()==1{(v,0)}else{(0,-v)})
}
static STATE:Mutex<Pan>=Mutex::new(Pan{high:0,r:None});static LIVE:AtomicBool=AtomicBool::new(false);
fn now()->u64{static I:OnceLock<Instant>=OnceLock::new();I.get_or_init(Instant::now).elapsed().as_millis()as u64}
pub fn enabled()->bool{static ON:OnceLock<bool>=OnceLock::new();*ON.get_or_init(||["VICTORY_NORMAL_PAN_STUDY","VICTORY_NATIVE_SELECTED_TAP","VICTORY_NATIVE_PAN_SEARCH"].iter().all(|k|std::env::var(k).as_deref()==Ok("1"))&&std::env::var_os("VICTORY_KBM").is_none())}
victory_core::launch_var!("VICTORY_NORMAL_PAN_STUDY", "0", "The local normal-input pan study (1; off: none; needs the selected tap, the pan search and no VICTORY_KBM)");
pub fn active()->bool{LIVE.load(Ordering::Acquire)}
fn locked<T>(f:impl FnOnce(&mut Pan)->T)->T{let mut s=STATE.lock().unwrap_or_else(|e|e.into_inner());let t=f(&mut s);LIVE.store(s.r.is_some(),Ordering::Release);t}
thread_local!{static OWNER:Cell<u64>=const{Cell::new(0)};}
pub struct Client;
impl Drop for Client{fn drop(&mut self){let id=OWNER.with(|v|v.replace(0));if id!=0{cancel(id)}}}
pub fn start(token:&str,pid:u32,id:u64,axis:i8,value:u16)->Result<(),&'static str>{
 if !enabled()||std::process::id()!=pid||token.len()!=32||!token.bytes().all(|c|c.is_ascii_hexdigit())||std::env::var("VICTORY_NORMAL_PAN_TOKEN").as_deref()!=Ok(token){return Err("normal-input study not enabled for this session")}
 locked(|s|s.begin(now(),id,axis,value))?;OWNER.with(|v|v.set(id));Ok(())
}
victory_core::launch_var!("VICTORY_NORMAL_PAN_TOKEN", "", "The session token a pan study client must present (unset: none)");
pub fn cancel(id:u64){locked(|s|s.stop(id))}
pub fn stop_client(id:u64)->Result<(),&'static str>{if id==0||OWNER.with(|v|v.get())!=id{return Err("not this connection's lease")}cancel(id);Ok(())}
pub fn physical_input(idle:bool)->Option<(u64,i8,u16)>{if !active(){return None}locked(|s|s.drive(now(),idle))}
pub fn observed(id:u64,x:f32,y:f32){if active(){locked(|s|s.delivered(now(),id,x,y))}}
pub fn tag(frame:u64)->Option<Tag>{if !active(){return None}locked(|s|s.record(now(),frame))}
pub fn sent(t:Tag,q:usize,v:u64)->u8{if !active(){return 0}locked(|s|s.submit(now(),t,q,v))}

#[cfg(test)] mod tests { use super::*;
#[test]fn r14ab_normal_plateau_two_distinct_submitted_frames_release(){
 let mut s=Pan::default();assert!(s.begin(100,1,1,430).is_ok());assert!(s.record(109,44).is_none());assert_eq!(s.drive(119,true),Some((1,1,430)));
 s.delivered(119,1,0.43,0.);let a=s.record(125,44).unwrap();assert_eq!(s.submit(180,a,7,85),1);
 s.delivered(210,1,0.431,0.);let b=s.record(235,45).unwrap();assert_eq!(s.submit(270,b,7,94),2);assert!(s.drive(271,true).is_none());assert!(s.begin(280,1,1,430).is_err());
}
#[test]fn r14ab_no_foreign_owner_duplicate_or_stale_reads(){
 let mut s=Pan::default();assert!(s.begin(0,1,-2,470).is_ok());assert!(s.begin(1,2,1,470).is_err());
 s.delivered(10,1,0.,-0.47);let a=s.record(10,72).unwrap();assert_eq!(s.submit(12,a,3,43),1);
 assert_eq!(s.submit(13,a,3,43),0);let b=s.record(20,73).unwrap();assert_eq!(s.submit(21,b,3,44),0);assert!(s.drive(22,true).is_none());
}
#[test]fn r14ab_human_and_focus_cancel_nonrevivable(){
 for busy in [false,true]{let mut s=Pan::default();s.begin(1,3,-1,450).unwrap();s.delivered(12,3,-0.45,0.);
  if busy {assert!(s.drive(20,false).is_none())}else{s.stop(3)};assert!(s.record(30,2).is_none());assert!(s.drive(31,true).is_none());}
}
#[test]fn r14ab_deadman_and_observed_amplitude_required(){
 let mut s=Pan::default();assert!(s.begin(100,1,0,420).is_err());assert!(s.begin(100,1,1,999).is_err());
 s.begin(100,2,1,460).unwrap();s.delivered(110,2,1.,0.);assert!(s.record(112,30).is_none());
 s.begin(200,3,-1,430).unwrap();s.delivered(201,3,-0.43,0.);assert!(s.record(605,30).is_none());assert!(s.drive(2900,true).is_none());
}
#[test]fn r14ab_counts_use_signed_sensitivity_and_never_carry_a_stall(){
 assert_eq!(counts(1,430,100000,0.04),Some((2150,0)));assert_eq!(counts(2,430,100000,0.04),Some((0,-2150)));assert_eq!(counts(-2,430,100000,0.04),Some((0,2150)));assert_eq!(counts(1,450,2900000,0.04),None);
}


}
