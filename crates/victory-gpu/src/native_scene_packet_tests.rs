use super::*;
use std::cell::RefCell;
use std::rc::Rc;
type Packet = (&'static str, &'static str);
struct Setup {
    selected: Rc<RefCell<Vec<&'static str>>>,
    run: Paired<&'static str, &'static str>,
    q: usize,
}
fn setup() -> Setup {
    Setup {selected: Default::default(), run: Paired::new(("original df11","original tone+finish")), q:7}
}
fn record(s:Setup, offer:Option<Packet>,permit:bool)->Vec<&'static str>{
    let Setup{selected,run,q}=s;
    let prepared=run.stage(offer);
    let c=prepared.send_producer(q,|_|permit.then_some(()),Ok,|p|{selected.borrow_mut().push(p); Ok::<_,()>(41)}).unwrap();
    assert_eq!(c.strict(),offer.is_some() && permit);
    c.send_consumer(q,42,|c|{selected.borrow_mut().push(c);Ok::<_,()>(())}).unwrap();
    Rc::try_unwrap(selected).unwrap().into_inner()
}
#[test] fn r14s_missing_or_revoked_authority_uses_only_native(){
    assert_eq!(record(setup(),None,true), ["original df11","original tone+finish"]);
    assert_eq!(record(setup(),Some(("sdk","strict finish")),false), ["original df11","original tone+finish"]);
}
#[test] fn r14s_strict_path_cannot_schedule_double_upscaling(){
    assert_eq!(record(setup(),Some(("sdk","strict finish")),true), ["sdk","strict finish"]);
}
#[test] fn r14s_no_consumer_after_failed_or_unsignalled_producer(){
    for s in [Err(()),Ok(0)] {
      let p=setup().run.stage(None::<Packet>);
      assert!(p.send_producer(7,|_|None::<()>,Ok,|_|s).is_err());
    }
}
#[test] fn r14s_refuses_queue_migration_and_nonmonotonic_consumer_without_work(){
    for (q,f) in [(8,42),(7,41),(7,0)] {
      let p=setup().run.stage(Some(("sdk","finish")));
      let c=p.send_producer(7,|_|Some(()),Ok,|_| Ok::<_,()>(41)).unwrap();
      let called=std::cell::Cell::new(false);
      assert!(c.send_consumer(q,f,|_|{called.set(true);Ok::<_,()>(())}).is_err());
      assert!(!called.get());
    }
}

#[test] fn r14s_scene_lease_acquired_at_send_and_pinned_across_first_execute() {
    use std::cell::Cell;
    struct Borrow<'a>(&'a Cell<bool>);
    impl Drop for Borrow<'_>{fn drop(&mut self){self.0.set(false);}}
    let held=Cell::new(false);
    let p=setup().run.stage(Some(("sdk","strict finish")));
    let c=p.send_producer(7,|_|{held.set(true);Some(Borrow(&held))},Ok,
       |role|{assert!(held.get());assert_eq!(role,"sdk");Ok::<_,()>(1)}).unwrap();
    assert!(c.strict());assert!(!held.get());
    let valid=Cell::new(true);
    let p=setup().run.stage(Some(("sdk","strict finish")));
    valid.set(false);
    let c=p.send_producer(7,|_|valid.get().then_some(()),Ok,
       |role|{assert_eq!(role,"original df11");Ok::<_,()>(2)}).unwrap();
    assert!(!c.strict());
}
#[test] fn r14s_sdk_materializer_not_called_on_fallback_or_retried_after_error(){
    let calls=std::cell::Cell::new(0);
    let gate=std::cell::Cell::new(false);
    for permit in [false,true]{
      let p=setup().run.stage(Some(("sdk","strict finish")));
      let result=p.send_producer(7,|_|permit.then_some(()),
         |_|{calls.set(calls.get()+1); Err::<Packet,_>("failed materializing strict")},
         |stage|{assert_eq!(stage,"original df11");gate.set(true);Ok(2)});
      if permit{assert!(result.is_err());assert!(!gate.get());assert_eq!(calls.get(),1);}
      else{assert!(result.is_ok());assert!(gate.replace(false));assert_eq!(calls.get(),0);}
    }
}
