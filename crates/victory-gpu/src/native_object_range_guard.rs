use std::sync::{Arc,atomic::{AtomicBool,Ordering::Acquire}};
#[cfg(test)] use std::{collections::HashMap,sync::{Weak,atomic::Ordering::Release}};
pub type Token=Arc<AtomicBool>;pub fn valid(t:&Token)->bool{t.load(Acquire)}
#[cfg(test)]
#[derive(Default)]pub struct Tokens(HashMap<(usize,u32),Weak<AtomicBool>>);
#[cfg(test)]
impl Tokens{
 pub fn new_view(&mut self,h:usize,i:u32)->Option<Token>{if h==0{return None}self.touch(h,i,1);if self.0.len()>=2048{self.0.retain(|_,w|w.strong_count()!=0);if self.0.len()>=2048{return None}}
 let t=Arc::new(AtomicBool::new(true));self.0.insert((h,i),Arc::downgrade(&t));Some(t)}
 pub fn touch(&mut self,h:usize,i:u32,n:u32){if n==1{if let Some(t)=self.0.remove(&(h,i)).and_then(|w|w.upgrade()){t.store(false,Release)}}else{
 self.0.retain(|&(k,j),v|{if k==h&&j.checked_sub(i).is_some_and(|d|d<n){if let Some(t)=v.upgrade(){t.store(false,Release)}false}else{v.strong_count()>0}})}}
}
pub fn raw_bytes(first:u64,count:u32,width:u64)->Option<(u64,u64)>{let off=first.checked_mul(4)?;let n=u64::from(count)*4;(n>0&&off.checked_add(n)?<=width).then_some((off,n))}
#[cfg(test)]mod tests{use super::*;#[test]fn r14r_object_actual_slot_rebind_is_not_retained_com_identity(){
 let mut g=Tokens::default();let a=g.new_view(11,200).unwrap();let b=g.new_view(11,201).unwrap();g.touch(11,200,1);
 assert!(!valid(&a));assert!(valid(&b));let c=g.new_view(11,200).unwrap();assert!(valid(&c));
 assert_ne!(raw_bytes(4,8,128),raw_bytes(8,8,128));assert_eq!(raw_bytes(32,1,128),None);assert_eq!(raw_bytes(0,0,128),None);}}
