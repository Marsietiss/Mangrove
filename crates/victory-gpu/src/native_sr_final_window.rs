#[derive(Debug,PartialEq,Eq)] pub(super) enum Decision{Native,Materialize}
#[derive(Default)] pub(super) struct FinalSlot{spent:bool}
impl FinalSlot{
    pub(super) fn choose(&mut self, original_intact:bool, strict_live:bool)->Result<Decision,&'static str>{
        if std::mem::replace(&mut self.spent,true){return Err("producer decision or handover already attempted")}
        if !original_intact{return Err("original command packets no longer reserved")}
        Ok(if strict_live{Decision::Materialize}else{Decision::Native})
    }
}
#[cfg(test)] mod tests{
 use super::*;
 #[test] fn r14ab_revoked_before_materialization_sends_only_retained_native_once(){
   let mut w=FinalSlot::default(); assert_eq!(w.choose(true,false),Ok(Decision::Native));
   assert!(w.choose(true,true).is_err());assert!(w.choose(true,false).is_err());
 }
 #[test] fn r14ab_lost_original_or_an_attempted_materialization_is_never_a_retry(){
   for live in [false,true]{let mut w=FinalSlot::default();assert!(w.choose(false,live).is_err());assert!(w.choose(true,false).is_err());}
   let mut w=FinalSlot::default();assert_eq!(w.choose(true,true),Ok(Decision::Materialize));
   assert!(w.choose(true,false).is_err());
 }
}
