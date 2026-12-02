//! In the captured Series X route, temporal and graphics producers are on separate
//! submissions of the SAME DIRECT queue and fence. Never join, delay or reorder them.
//! First send produces an offscreen private output only. No accepted presentation
//! can be claimed unless the real later tone, finish and HUD consume the same chain.
use super::*;
#[path="native_sr_final_window.rs"] mod final_window;
use final_window::{Decision as WindowDecision, FinalSlot};
#[cfg(test)] #[derive(Default)] pub(crate) struct SoftwareWindow(FinalSlot);
#[cfg(test)] impl SoftwareWindow {
 pub(crate) fn choose(&mut self, original:bool, live:bool)->Result<bool,&'static str>{
   self.0.choose(original,live).map(|x|matches!(x,WindowDecision::Materialize))
 }
}
struct Submitted {key:Key, queue:ID3D12CommandQueue, fence:ID3D12Fence, value:u64, out:RecordedOutput, packed:ID3D12Resource, finish:Option<ID3D12Resource>}
fn same_reserved<T:PartialEq>(first:Option<&T>,again:Option<&T>)->bool{first.zip(again).is_some_and(|(a,b)|a==b)}
#[test]fn r14t_path_staged_target_must_exist_and_remain_identical(){
 assert!(!same_reserved::<u32>(None,None));assert!(!same_reserved(Some(&1),None));assert!(!same_reserved(None,Some(&1)));
 assert!(!same_reserved(Some(&1),Some(&2)));assert!(same_reserved(Some(&1),Some(&1)));
}
static PENDING:Mutex<Option<Submitted>>=Mutex::new(None);
type Raw=Vec<Option<ID3D12CommandList>>;
fn in_order(refs:&Raw,actual:&[Option<ID3D12CommandList>])->Result<(),String>{
 let mut last=None;for l in refs.iter().flatten(){let mut x=actual.iter().enumerate().filter(|(_,v)|v.as_ref()==Some(l)).map(|(i,_)|i);
 let i=x.next().ok_or("missing original split list")?;if x.next().is_some()||last.is_some_and(|p|p>=i){return Err("replayed or reordered split list".into())}last=Some(i)}Ok(())
}
pub(crate) struct Produce<'a>{a:&'a HostList,b:&'a HostList,key:Key,refs:Raw,index:usize,q:ID3D12CommandQueue,f:ID3D12Fence,
    window:Option<FinalSlot>, packed:ID3D12Resource,out:Option<RecordedOutput>,camera:Option<director::Prepared>,signal:Option<u64>,finish:Option<ID3D12Resource>}
pub(crate) struct Consume<'a>{t:&'a HostList,f:&'a HostList,refs:Raw,s:Option<Submitted>,signal:Option<u64>}
pub(crate) enum Batch<'a>{Whole(Span<'a>),Producer(Produce<'a>),Consumer(Consume<'a>)}
impl<'a> Batch<'a>{
 pub(crate) fn staged_native_runs(runs:&[&HostList],edge:director::staged::Edge,why:impl std::fmt::Display)->bool{
   if !director::staged::enabled(){return false}
   let mut tickets:Vec<Arc<director::staged::Ticket>>=Vec::new();for l in runs{
    if l.sr_mark.has(){let Some(t)=l.sr_mark.ticket()else{return false};
      if t.choice()==Some(director::staged::Way::Strict){return false}
      if !tickets.iter().any(|x|Arc::ptr_eq(x,&t)){tickets.push(t)}
    }
   }
   if tickets.is_empty(){return false}
   for t in tickets{if t.choice().is_none(){t.edge(edge,&why)} t.poison();t.native();}
   true
 }
 pub(crate) fn inspect(runs:&[&'a HostList],late:bool,publish:bool,q:&ID3D12CommandQueue,fence:&ID3D12Fence)->Result<Option<Self>,String>{
   use director::staged::Edge;
   if director::staged::enabled(){
     if let Some(t)=runs.iter().find_map(|l|l.sr_mark.ticket()){
       if t.choice()==Some(director::staged::Way::Native) &&
           Self::staged_native_runs(runs,Edge::queue_tentative_shape,"native already selected for first ticket"){return Ok(None)}
       // Whole/mixed/graphics-first cannot reserve the observed two distinct sends.
       let roles=runs.iter().filter_map(|l|l.sr_mark.staged_frame().map(|f|(l,f))).collect::<Vec<_>>();
       let has_side=roles.iter().any(|(l,_)|matches!(l.sr_mark.0.lock().unwrap().as_deref(),Some(Role::Side(_))));
       let has_graphics=roles.iter().any(|(l,_)|matches!(l.sr_mark.0.lock().unwrap().as_deref(),Some(Role::Graphics(_))));
       if t.choice().is_none()&& (!has_side||has_graphics||!late||publish||roles.iter().any(|(_,f)|*f!=t.primary.frame)){
           if Self::staged_native_runs(runs,Edge::queue_tentative_shape,
               format_args!("side={has_side} graphics={has_graphics} late={late} publish={publish}")){return Ok(None)}
       }
     }
   }
   match Self::inspect_inner(runs,late,publish,q,fence) {
       Err(e) if Self::staged_native_runs(runs,Edge::queue_batch_error,&e)=>Ok(None),
       Ok(Some(v))=>{
           if let Some(t)=runs.iter().find_map(|l|l.sr_mark.ticket()){
               t.edge(Edge::queue_batch_admitted,match &v{Self::Whole(_)=>"whole",Self::Producer(_)=>"producer",Self::Consumer(_)=>"consumer"});
           }
           Ok(Some(v))
       },
       v=>v,
   }
 }
 pub(crate) fn inspect_inner(runs:&[&'a HostList],late:bool,publish:bool,q:&ID3D12CommandQueue,fence:&ID3D12Fence)->Result<Option<Self>,String>{
  if !requested()||!runs.iter().any(|r|r.sr_mark.has()){return Ok(None)}
  if !late||publish||unsafe{q.GetDesc()}.Type!=D3D12_COMMAND_LIST_TYPE_DIRECT{return Err("split SR requires ordinary direct queue send".into())}
  let refs=runs.iter().map(|l|l.list.cast().map(Some).map_err(|_|"not a raw command list".into())).collect::<Result<Raw,String>>()?;
  in_order(&refs,&refs)?;
  let mut h=None;let mut s=None;let mut e=None;let mut t=None;let mut f=None;
  for(i,l)in runs.iter().enumerate(){let mark=l.sr_mark.0.lock().unwrap();let slot=match mark.as_deref(){
   None=>continue,Some(Role::Prefix(_))=>&mut h,Some(Role::Side(_))=>&mut s,Some(Role::Tail(_))=>&mut e,
   Some(Role::Graphics(r))=>if r.issued==Issued::Tone{&mut t}else{&mut f}};
   if slot.replace(i).is_some(){return Err("duplicate role in split submission".into())}
  }
  match(h,s,e,t,f){
   (Some(_),Some(_),Some(_),Some(_),Some(_))=>{
    if PENDING.lock().unwrap().is_some(){return Err("whole frame overtook unfinished split frame".into())}
    Span::inspect(runs,late,publish,q,fence).map(|p|p.map(Self::Whole))
   },
   (Some(a),Some(b),Some(c),None,None) if b==a+1 && c==b+1=>{
    if PENDING.lock().unwrap().is_some(){return Err("previous split frame did not finish".into())}
    let (x,y,z)=(runs[a].sr_mark.0.lock().unwrap(),runs[b].sr_mark.0.lock().unwrap(),runs[c].sr_mark.0.lock().unwrap());
    let (Some(Role::Prefix(k)),Some(Role::Side(g)),Some(Role::Tail(end)))=(x.as_deref(),y.as_deref(),z.as_deref())else{return Err("producer changed".into())};
    if *k!=g.key||k!=end||!g.prefix_is(runs[a])||!g.current()||k.frame!=crate::passframe::line_frame(){return Err("mismatched producer lifetime/frame".into())}
    let key=*k;let packed=g.surfaces.packed.clone();drop(z);drop(y);drop(x);director::seal_producer(key,runs)?;
    Ok(Some(Self::Producer(Produce{a:runs[a],b:runs[b],key,refs,index:a,q:q.clone(),f:fence.clone(),window:None,packed,out:None,camera:None,signal:None,finish:None})))
   },
   (None,None,None,Some(i),Some(j)) if i<j=>{
    let p=PENDING.lock().unwrap().take().ok_or("graphics batch lacks earlier signalled SDK output")?;
    let (u,v)=(runs[i].sr_mark.0.lock().unwrap(),runs[j].sr_mark.0.lock().unwrap());
    let (Some(Role::Graphics(t)),Some(Role::Graphics(f)))=(u.as_deref(),v.as_deref())else{return Err("graphics role changed".into())};
    if p.queue!=*q||p.fence!=*fence||p.key.frame!=crate::passframe::line_frame()||p.key.frame!=t.sequence
      ||t.list!=runs[i].list||f.list!=runs[j].list||t.dest!=p.packed||p.finish.as_ref().is_some_and(|target|target!=&f.dest)||!GraphicsReceipt::same_chain(t,f,&p.out){return Err("split producer to graphics: wrong queue, fence, frame, list or resource".into())}
    base::bind(p.key.frame,&f.dest)?;director::seal_graphics_only(p.key,runs,t,f)?;
    Ok(Some(Self::Consumer(Consume{t:runs[i],f:runs[j],refs,s:Some(p),signal:None})))
   },_=>Err("unsupported placement of primary roles across submissions".into())
  }
 }
 pub(crate) fn after_deferred_before_prelude(&mut self,l:&HostList,q:&ID3D12CommandQueue)->Result<(),String>{match self{
  Self::Whole(w)=>w.after_deferred_before_prelude(l,q),
  Self::Consumer(_)=>Ok(()),
  Self::Producer(p)=>{if !std::ptr::eq(l,p.b){return Ok(())}if *q!=p.q||p.out.is_some()||p.camera.is_some()||p.window.is_some(){return Err("wrong or repeated SDK sidecar".into())}
   let m=l.sr_mark.0.lock().unwrap();let Some(Role::Side(g))=m.as_deref()else{return Err("missing SDK sidecar".into())};
   if let Some(t)=p.b.sr_mark.ticket(){
      let ready=if t.choice().is_some(){Err("route_already_chosen")}else{
          t.reserve_consumer(p.key,p.a).inspect_err(|reason|
              t.edge(director::staged::Edge::consumer_reservation_error,*reason))
              .and_then(|target|director::deferred_camera_check(p.key,p.a,&p.refs,p.index,q,g,&target).map(|()|target))};
      match ready{Ok(target)=>p.finish=Some(target),Err(reason)=>{t.native();t.note(reason);director::native_after_deferred(p.key,p.a,&p.refs,p.index);return Ok(())}}
      // Preserve the closed no-SDK list and the original selector until the final
      // submit-lock validation. NoSDK means no feature-initialization or history to undo.
      let cam=match owner()?.camera_after_original_fill(p.a,p.key,&p.refs,p.index,q,g){
        Ok(v)=>v,Err(e)=>{
           t.edge(director::staged::Edge::camera_photometry_error,&e);
           t.native();t.note("camera_or_photometry_declined_before_sdk");return Ok(())
        }
      };
      if !cam.terminal_plan_known() || !g.plan_terminal_side(l){
          cam.native_before_record(p.key);t.native();t.note("no_closed_side_prelude_plan");return Ok(())
      }
      p.window=Some(FinalSlot::default());p.camera=Some(cam);return Ok(())
   }
   let mut camera=owner()?.camera_after_original_fill(p.a,p.key,&p.refs,p.index,q,g)?;
   let out=camera.record(g,l)?;if out.output!=g.surfaces.hdr||out.sequence!=p.key.frame{return Err("SDK output not frame private HDR".into())}
   l.close();p.out=Some(out);p.camera=Some(camera);REC.fetch_add(1,Ordering::Relaxed);Ok(())}
 }}
 pub(crate) fn before_first_execute(&mut self,actual:&[Option<ID3D12CommandList>],signal:u64)->Result<(),String>{match self{
  Self::Whole(w)=>w.before_first_execute(actual,signal),
  Self::Producer(p)=>{if p.b.sr_mark.ticket().is_some_and(|t|t.choice()==Some(director::staged::Way::Native)){
       if p.out.is_some()||p.window.is_some(){return Err("cannot retry a decided producer or execute native with an SDK command".into())}return Ok(())
   }
   in_order(&p.refs,actual)?;let m=p.b.sr_mark.0.lock().unwrap();let Some(Role::Side(g))=m.as_deref()else{return Err("lost SDK sidecar".into())};
   if let Some(window)=p.window.as_mut(){
       let t=p.b.sr_mark.ticket().ok_or("terminal producer no longer owns its ticket")?;
       if signal==0 || signal==u64::MAX || p.signal.is_some() || p.out.is_some()||t.choice().is_some(){return Err("bad signal or terminal producer already handed over".into())}
       let original=t.intact() && g.current() && g.terminal_side_unchanged(p.b) && same_reserved(p.finish.as_ref(),t.reserve_consumer(p.key,p.a).ok().as_ref());
       let current=p.camera.as_ref().is_some_and(|c|c.check_before_send(p.key,&p.q).is_ok());
       match window.choose(original,current)?{
          WindowDecision::Native=>{
             p.camera.take().ok_or("no staged camera")?.native_before_record(p.key);
             t.native();t.note("intact_native_last_check_before_any_sdk");return Ok(())
          },
          WindowDecision::Materialize=>{
             if !t.arm(){return Err("conditional ticket changed at materialization".into())}
             g.reopen_terminal_side(p.b)?;
             let out=p.camera.as_mut().ok_or("lost staged camera")?.record(g,p.b)?;
             if out.output!=g.surfaces.hdr||out.sequence!=p.key.frame{return Err("SDK output not frame private HDR".into())}
             p.b.close();if !g.terminal_side_unchanged(p.b){return Err("SDK side exceeded reserved prelude footprint".into())}p.out=Some(out);REC.fetch_add(1,Ordering::Relaxed);
          }
       }
   }
   if signal==0||p.signal.replace(signal).is_some()||p.out.is_none()||!g.current()||!p.camera.as_ref().is_some_and(|c|c.current()){return Err("invalidated camera/descriptor before upstream submission".into())}p.camera.as_ref().ok_or("missing guarded lighting")?.arm(p.key,p.b,&p.q,&p.f,signal)?;
   if let Some(t)=p.b.sr_mark.ticket(){
       if !t.intact()||!same_reserved(p.finish.as_ref(),t.reserve_consumer(p.key,p.a).ok().as_ref()){return Err("staged route or finish target changed after SDK materialization; refuse send".into())}
       director::commit_deferred(&t)?;t.note("strict_committed_at_producer_before_execute");
   }Ok(())},
  Self::Consumer(c)=>{in_order(&c.refs,actual)?;let p=c.s.as_ref().ok_or("no actual SDK submission")?;
   let (t,f)=(c.t.sr_mark.0.lock().unwrap(),c.f.sr_mark.0.lock().unwrap());let(Some(Role::Graphics(t)),Some(Role::Graphics(f)))=(t.as_deref(),f.as_deref())else{return Err("lost downstream role".into())};
   if signal<=p.value||c.signal.replace(signal).is_some()||p.finish.as_ref().is_some_and(|target|target!=&f.dest)||!GraphicsReceipt::same_chain(t,f,&p.out){return Err("nonmonotonic fence or redirection before graphics send".into())}Ok(())}
 }}
 pub(crate) fn sent(&mut self,q:&ID3D12CommandQueue,signal:u64){match self{
  Self::Whole(w)=>w.sent(q,signal),
  Self::Producer(p)=>{if p.b.sr_mark.ticket().is_some_and(|t|t.choice()==Some(director::staged::Way::Native)){return}
   if p.signal.take()!=Some(signal)||q!=&p.q{fatal("wrong upstream signal")};
   must(p.camera.take().ok_or_else(||"no SDK camera".to_string()).and_then(|c|c.accepted_for_send(p.key,q,&p.f,signal)));let out=p.out.take().unwrap_or_else(||fatal("missing recorded SDK receipt"));
   must(director::signal_aux(p.key,q,signal));
   let mut slot=PENDING.lock().unwrap();if slot.is_some(){fatal("overlapping SDK submission receipts")}
   tracing::info!(target:"victory_gpu::streamline",frame=p.key.frame,sdk_id=out.evaluation_id,signal,"strict SDK offscreen producer signalled; no graphics or display claim");
   *slot=Some(Submitted{key:p.key,queue:p.q.clone(),fence:p.f.clone(),value:signal,out,packed:p.packed.clone(),finish:p.finish.clone()});},
  Self::Consumer(c)=>{let s=c.s.take().unwrap_or_else(||fatal("duplicate graphics signal"));if c.signal.take()!=Some(signal)||s.queue!=*q||signal<=s.value{fatal("wrong graphics signal")}
   base::committed(s.key,q,super::live::Signal::new(&s.fence,signal,&s.out));SENT.fetch_add(1,Ordering::Relaxed);tracing::info!(target:"victory_gpu::streamline",frame=s.key.frame,sdk_id=s.out.evaluation_id,producer_fence=s.value,consumer_fence=signal,"strict GPU-ordered DLSS producer and graphics submitted; not yet presented");}
 }}
}
