//! Title front records scope events in the same stream as its draw. Only the
//! executing, reset translator back may authorize a query on its own host list.
use super::*;
use std::cell::Cell;
#[derive(Default)] pub(super) struct Ledger {
    ready: bool, bad: bool, open: Vec<(u64,u32,u32)>,
}
impl Ledger {
    pub(super) fn event(&mut self,begin:bool,heap:u64,kind:u32,index:u32) {
        if !self.ready || heap==0 || kind>3 {self.bad=true;return}
        // Timestamp is an End-only guest write, never an enclosing native scope.
        if kind==2 {self.bad|=begin;return}
        if begin && self.open.iter().any(|&(h,_,i)|h==heap&&i==index){self.bad=true;return} // same physical query slot, even under another type
        let key=(heap,kind,index);
        match(self.open.iter().position(|v|*v==key),begin){
            (None,true) if self.open.len()<8=>self.open.push(key),
            (Some(i),false)=>{self.open.swap_remove(i);},
            _=>self.bad=true,
        }
    }
    pub(super) fn reset(&mut self){self.open.clear();self.bad=false;self.ready=true}
}
pub(super) struct Record { pub(super) front:bool, pub(super) ledger:std::sync::Mutex<Ledger> }
impl Record{pub(super) fn new(front:bool)->Self{Self{front,ledger:Default::default()}}}
thread_local!{static DRAW:Cell<Option<This>>=const{Cell::new(None)};}
pub(super) fn in_draw<R>(back:This, f:impl FnOnce()->R)->R {
    struct Restore(Option<This>); impl Drop for Restore{fn drop(&mut self){DRAW.set(self.0)}}
    let prev=DRAW.replace(Some(back));let _s=Restore(prev);
    if prev.is_some(){DRAW.set(Some(std::ptr::null()))} // no nested authority
    f()
}
#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub(crate) enum Mode{WholeEager,WholeThin,TaggedRowsGuestQuery}
pub(crate) fn scope(l:&crate::host::HostList,taint:u8)->Result<Mode,&'static str>{
    use windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT;
    if unsafe{l.list.GetType()}!=D3D12_COMMAND_LIST_TYPE_DIRECT{return Err("host_not_DIRECT")}
    if taint!=0{return Err(taint_reason(taint))}
    // The protected primary may record native SDK work directly, outside list::external.
    if crate::streamline::strict_router::requested(){return Err("protected_native_primary")}
    if !super::thin::wanted(){return Ok(Mode::WholeEager)}
    let back=DRAW.get().unwrap_or(std::ptr::null()); if back.is_null(){return Err("outside_translated_original_draw")}
    // Set only for run_plain(DRAW/DRAW_INDEXED) on the worker, cleared on return.
    let t=unsafe{&*back.cast::<List>()};
    if t.coverage.front || t.kind!=0{return Err("guest_not_DIRECT_back")}
    if !t.host.as_ref().is_some_and(|h|std::ptr::eq(h,l)){return Err("foreign_physical_list")}
    let flags=t.coverage_pending.load(std::sync::atomic::Ordering::Acquire);
    if flags!=0{return Err(taint_reason(flags))}
    let a=t.coverage.ledger.lock().map_err(|_|"scope_ledger_poisoned")?;
    if !a.ready||a.bad{return Err("scope_reset_or_query_pair_invalid")}
    if a.open.is_empty(){Ok(Mode::WholeThin)}else{Ok(Mode::TaggedRowsGuestQuery)}
}
fn taint_reason(b:u8)->&'static str{if b&16!=0{"external_native_work"}else if b&8!=0{"unknown_list_op_or_scope"}else if b&4!=0{"untracked_guest_bundle"}else if b&2!=0{"untracked_guest_predication"}else{"untracked_guest_query"}}
#[cfg(test)]mod tests{
use super::*;
#[test]fn r14v_cover_scopes_balance_capacity_timestamp_and_reset(){
 let mut a=Ledger::default();a.reset();a.event(true,1,0,0);a.event(true,2,0,0);a.event(false,1,0,0);
 assert_eq!(a.open,[(2,0,0)]);a.event(false,2,0,0);a.event(false,2,2,0);assert!(!a.bad&&a.open.is_empty());
 for i in 0..9{a.event(true,1,3,i)} assert!(a.bad);a.reset();a.event(false,1,0,0);assert!(a.bad);
 a.reset();a.event(true,1,1,2);a.event(true,1,1,2);assert!(a.bad);a.reset();a.event(true,1,2,0);assert!(a.bad);
 a.reset();a.event(true,1,0,7);a.event(true,1,1,7);assert!(a.bad);
 a.reset();a.event(true,0,1,1);assert!(a.bad);a.reset();a.event(true,1,99,1);assert!(a.bad);
}
}
