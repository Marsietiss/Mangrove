//! Concrete bridge for the actual filled constant buffer, queued frame and submitted originals.
//! No SDK ABI object is stored cross-thread: only camera::CommitProof and Sample travel to Present.
use crate::streamline::{strict_router as sr,native_sr::{Exposure,surfaces::PrimarySurfaces}};
use crate::{draw::{State,native_sr_direct::{Calibrated,late::Key},native_sr_finish::FinishPass,native_sr_graphics::GraphicsReceipt,native_camera_frame as cam},
    host::{HostList,native_sr_depth::DepthPass},pipeline::host::HostPipeline};
use std::sync::{Arc,Mutex,OnceLock};
use windows::{core::Interface,Win32::Graphics::{Direct3D12::*,Dxgi::{IDXGISwapChain3,Common::*}}};
#[cfg(feature = "diagnostics")]
#[path="strict_admission_timing.rs"] pub(crate) mod admission_timing;
#[path="native_scene_indirect_switch.rs"] pub(crate) mod indirect_switch;
#[path="native_scene_switch_live.rs"] pub(crate) mod staged;
#[path="native_sr_observed_path.rs"] mod observed_path;
#[path="native_sr_source_path.rs"] mod native_source;
#[path="strict_provisional.rs"] mod splice;
#[path="strict_issue_queue_window.rs"] mod issue_queue;
pub(crate) fn provisional_site(k:Key,physical_taa:[u8;32])->Result<(),String>{if let Some(t)=staged::get(k.frame){
 if t.lookahead.as_ref().is_some_and(|e|e.site!=physical_taa||Some(e.frame)!=stamp(k.frame)||k.issue==0||k.recording==0||k.parent==0){return Err("staged prior reservation does not describe this physical issue".into())}
 Ok(())}else{splice::bind(k,physical_taa)}}
#[path="native_sr_bootstrap.rs"] pub(crate) mod bootstrap;
#[path="native_sr_lighting_owned.rs"] pub(crate) mod lighting;
/// Independent measurements, NOT a blanket Owner implementation. No constructor from
/// env/guesses. lighting requires the title's proven linear-HDR convention; auxiliary
/// must record/validate the necessary secondary outputs and prove no competing resolve.
pub(crate) struct Inputs {
    pub convention:&'static (dyn cam::ConventionProvider+Send+Sync),
    pub lighting:&'static dyn lighting::Provider,
    // Auxiliary evidence is minted by the actual dispatch recorder, not injectable.
}
static INPUT:OnceLock<Inputs>=OnceLock::new();
pub(crate) fn install(measurements:Inputs)->Result<(),&'static str>{
    INPUT.set(measurements).map_err(|_|"strict measurements already installed")?;
    sr::install(&DIRECTOR)
}
pub(super) fn preflight_source()->Result<(),String>{
    if native_source::enabled(){crate::draw::native_sr_finish::preflight()?;}
    Ok(())
}

#[cfg(test)]
mod runtime_source_tests {
    use super::*;

    #[test]
    fn exact_source_route_is_opt_in_in_standard_builds() {
        const CHILD: &str = "MANGROVE_TEST_SOURCE_EXPECTED";
        if let Some(expected) = std::env::var_os(CHILD) {
            let live = native_source::enabled();
            assert_eq!(live, expected == "1");
            return;
        }

        const FLAGS: &[&str] = &[
            "VICTORY_NATIVE_SR_STRICT",
            "VICTORY_NATIVE_SR_PROVISIONAL",
            "VICTORY_NATIVE_SR_LATE_SELECT",
            "VICTORY_NATIVE_SR_ENCODER",
            "VICTORY_NATIVE_SR_SOURCE_ADAPTER",
        ];
        let name = format!(
            "{}::exact_source_route_is_opt_in_in_standard_builds",
            module_path!().split_once("::").unwrap().1,
        );
        for missing in std::iter::once(None).chain(FLAGS.iter().copied().map(Some)) {
            let mut run = std::process::Command::new(std::env::current_exe().unwrap());
            run.args(["--exact", &name])
                .env(CHILD, if missing.is_none() { "1" } else { "0" });
            for &flag in FLAGS {
                if Some(flag) == missing {
                    run.env_remove(flag);
                } else {
                    run.env(flag, "1");
                }
            }
            let result = run.output().unwrap();
            let stdout = String::from_utf8_lossy(&result.stdout);
            assert!(
                result.status.success() && stdout.contains("1 passed"),
                "omitted {missing:?}: {stdout}",
            );
        }
    }
}
struct Director;static DIRECTOR:Director=Director;
struct Viewport{swap:IDXGISwapChain3,id:u64,epoch:u64}
struct Binding{path:Option<observed_path::Recorded>,seen:Option<splice::Seen>,list:ID3D12GraphicsCommandList,handle:Option<cam::Handle>,key:Option<Key>}
struct Graphic{list:ID3D12GraphicsCommandList,generation:u64,target:ID3D12Resource,send:Option<(ID3D12CommandQueue,u64,usize)>,hudless:u64}
struct Original{list:ID3D12CommandList,spatial:bool,recorded:u32,sent:u32}
#[path="strict_frame_route.rs"] mod routes;
#[cfg(test)]
#[path="native_scene_staged_packets.rs"] pub(crate) mod staged_packets;
type Decision=routes::FrameRoute<Arc<sr::Primary>>;
impl Decision{fn recording(&self)->sr::Recording{match self{Self::Reference=>sr::Recording::Native,Self::Strict(v)=>sr::Recording::Strict(v.clone())}}}
struct Evidence{
    trial:Option<splice::Trial>,
    #[cfg(feature = "diagnostics")] admission_issue:Option<admission_timing::Issue>,
    frame:u64,aux:Option<AuxStamp>,originals:Vec<Original>,decision:Option<Decision>,cam:Option<Binding>,spatial:Option<Graphic>,hud:Option<Graphic>,
    taken:Option<(cam::Sample,cam::Stamp,Option<cam::CommitProof>)>,camera_send:Option<(ID3D12CommandQueue,u64,usize)>,bad:bool,
    native_fg: Option<(crate::draw::native_sr_aux_issue::NativeFgMotion, crate::host::native_sr_depth::PrivateDepth)>,
    native_fg_sent: bool,
    fg_camera: Option<cam::CommitProof>,
}
use crate::draw::native_sr_aux_issue::Receipt as AuxReceipt;
struct AuxStamp{rec:Arc<AuxReceipt>,recorded:bool,sealed:bool,signal:Option<(ID3D12CommandQueue,u64)>}
pub(crate) fn reserve_aux(rec:Arc<AuxReceipt>)->Result<(),String>{
 let mut b=BOOK.lock().unwrap();let k=rec.key;
 let r=b.iter_mut().find(|r|r.frame==k.frame && !r.bad && r.cam.as_ref().is_some_and(|x|x.key==Some(k) && x.list==rec.list)).ok_or("aux: missing exact producer row")?;
 if r.aux.is_some() || !r.originals.is_empty() || !rec.current(){return Err("aux: duplicate, original, or stale receipt".into())}
 r.aux=Some(AuxStamp{rec,recorded:false,sealed:false,signal:None});Ok(())
}
pub(crate) fn recorded_aux(k:Key)->Result<(),String>{
 let mut b=BOOK.lock().unwrap();
 let a=b.iter_mut().find(|r|r.frame==k.frame && !r.bad).and_then(|r|r.aux.as_mut()).ok_or("aux: unreserved issue")?;
 if a.rec.key!=k || a.recorded || !a.rec.current(){return Err("aux: duplicate or invalidated recording".into())}
 a.recorded=true;Ok(())
}
pub(crate) fn signal_aux(k:Key,q:&ID3D12CommandQueue,value:u64)->Result<(),String>{
 let mut b=BOOK.lock().unwrap();let r=b.iter_mut().find(|r|r.frame==k.frame&&!r.bad).ok_or("aux: lost producer row")?;
 let a=r.aux.as_mut().ok_or("aux: no actual dispatch")?;
 if !a.sealed || a.rec.key!=k || a.signal.is_some() || !a.rec.current() || value==0 ||
   !r.camera_send.as_ref().is_some_and(|(queue,n,_)|queue==q && *n==value){return Err("aux: wrong actual queue/signal or stale/replayed prefix".into())}
 a.signal=Some((q.clone(),value));
 tracing::info!(target:"victory_gpu::streamline",frame=k.frame,issue=k.issue,signal=value,
    erased=a.rec.erased,keep=?a.rec.writes,aux_dxil=?a.rec.digest,"native auxiliary prefix submitted; not GPU completion");Ok(())
}

static BOOK:Mutex<Vec<Evidence>>=Mutex::new(Vec::new());
// Advance under BOOK, together with removal. Never recreate a retired decision
// just because a late translation worker still carries the old frame number.
static LAST_DISPLAY:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
static VIEW:Mutex<Option<Viewport>>=Mutex::new(None);
static CHAIN:Mutex<Option<(cam::Chain,cam::Stamp,Option<splice::Ack>)>>=Mutex::new(None);
static DEPTH:OnceLock<Arc<DepthPass>>=OnceLock::new();
static FINISH:OnceLock<Arc<FinishPass>>=OnceLock::new();
pub(crate) fn original(l:&HostList,spatial:bool){
 if !sr::observes_native(){return}
 let frame=crate::passframe::list_frame();if frame==0{return}
 let mut b=BOOK.lock().unwrap();let Some(r)=entry(frame,&mut b)else{
    if sr::requested(){sr::fatal("native issue bookkeeping full")}
    return;
 };
 if !routes::lock_reference(&mut r.decision){sr::fatal("original main image recorded on a frame already reserved for SR")}
 let id=l.list.cast::<ID3D12CommandList>().unwrap_or_else(|_|sr::fatal("no typed native list identity"));
 if let Some(x)=r.originals.iter_mut().find(|x|x.list==id && x.spatial==spatial){x.recorded=x.recorded.saturating_add(1);return}
 if r.originals.len()>=8{r.bad=true;return}r.originals.push(Original{list:id,spatial,recorded:1,sent:0});
}
fn entry(frame:u64,g:&mut Vec<Evidence>)->Option<&mut Evidence>{
 if let Some(i)=g.iter().position(|x|x.frame==frame){return g.get_mut(i)}
 if frame==0 || sr::active_frame(frame) && !routes::can_open(frame,LAST_DISPLAY.load(std::sync::atomic::Ordering::Relaxed)){return None}
 if g.len()>=12{ // Discard only old, unadmitted observational rows, not owned work.
    g.retain(|x|x.frame.saturating_add(12)>=frame || matches!(x.decision,Some(Decision::Strict(_))) || x.taken.is_some()
        || sr::active_frame(x.frame) && x.decision.is_some() && routes::can_open(x.frame,LAST_DISPLAY.load(std::sync::atomic::Ordering::Relaxed)));
    if g.len()>=12{return None}
 }
 g.push(Evidence{
    trial:None,
    #[cfg(feature = "diagnostics")] admission_issue:None,
    frame,aux:None,originals:Vec::new(),decision:None,cam:None,spatial:None,hud:None,taken:None,camera_send:None,bad:false,
    native_fg:None,native_fg_sent:false,fg_camera:None});g.last_mut()
}
// Called only after the session has used SR: a new unserved frame may take
// the normal native path. Never mix native work with a reserved/submitted frame.
pub(super) fn lock_native_for_present(frame:u64)->bool{
 let mut b=BOOK.lock().unwrap();entry(frame,&mut b).is_some_and(|r|routes::lock_reference(&mut r.decision))
}
fn stamp(frame:u64)->Option<cam::Stamp>{let v=VIEW.lock().ok()?;let v=v.as_ref()?;
    Some(cam::Stamp{viewport:v.id,sequence:frame,history_epoch:v.epoch})}
pub(crate) fn temporal_source(site:&crate::draw::native_sr_direct::late::TemporalSite){
    if let Some(st)=stamp(crate::passframe::list_frame()){bootstrap::collector::observe_authored(st,site.authored_motion())}
}
#[derive(Clone,Copy)]
#[expect(clippy::large_enum_variant, reason = "The predecessor route is a stack-local Copy witness; an indirection would change ownership")]
enum PredecessorRoute {
    Legacy,
    Live(cam::calibration::Path),
}
impl PredecessorRoute {
    fn live_for(self,st:Option<cam::Stamp>,q:&ID3D12CommandQueue)->bool{
        match self {
            Self::Legacy=>true,
            Self::Live(path)=>st.is_some_and(|st|native_source::submitted(st,path,q)),
        }
    }
}
fn verified_predecessor(e:&splice::Expected,st:Option<cam::Stamp>,prior:Option<(cam::Stamp,&splice::Ack)>,
    q:&ID3D12CommandQueue,route:PredecessorRoute)->Result<(),String>{
    match route {
        PredecessorRoute::Legacy=>splice::checked(e,st,prior,q),
        PredecessorRoute::Live(path)=>splice::checked_with_route(e,st,prior,q,
            path.site.taa==e.site && route.live_for(st,q)),
    }
}
impl sr::Owner for Director {
 fn primary(&self,frame:u64,site:Option<[u8;32]>,origin:sr::RecordOrigin)->Result<sr::Recording,String>{
    lighting::poll()?;
    let mut book=BOOK.lock().unwrap();
    // An already-observed later native frame cannot be retroactively made strict.
    let later=book.iter().any(|x|x.frame>frame);
    if let Some(r)=book.iter().find(|r|r.frame==frame) && let Some(d)=r.decision.as_ref(){
        if let Some(t)=&r.trial && site.is_some_and(|s|s!=t.e.site){return Err("provisional: conflicting protected recording sites".into())}
        return Ok(d.recording())
    }
    let opt=sr::provisional();
    let (prior,ack)={let lock=CHAIN.lock().unwrap();(lock.as_ref().map(|x|x.1),
        if opt{lock.as_ref().and_then(|x|x.2.clone().map(|a|(x.1,a)))}else{None})};
    let stamp=stamp(frame);
    let trial=if opt{splice::plan(&book,stamp,site,origin,ack,staged::enabled())}else{None};
    let row=entry(frame,&mut book).ok_or("primary registry full")?;
    if staged::enabled() {
      if let Some(t)=staged::get(frame){
          return match t.choice(){
              Some(staged::Way::Native)=>Ok(sr::Recording::Native),
              None=>Ok(sr::Recording::Staged(t.primary.clone())),
              // Strict selection and the director decision are committed
              // together under BOOK. A strict ticket here cannot be accepted.
              Some(staged::Way::Strict)=>Err("strict selector without its committed director row".into()),
          }
      }
      // The F-2 branch can reserve private lists only. Carry the exact intervening
      // recording (not a predicted stamp) all the way to the actual F-1 acknowledgement.
      let held=trial.as_ref().filter(|x|x.e.lookahead).map(|x|&x.e);
      let timing=issue_queue::allocation(prior,stamp,held.is_some());
      let path_ready=stamp.is_some_and(|st|{
        if native_source::enabled(){return native_source::prospective(st).is_some_and(|p|Some(p.site.taa)==site)}
        bootstrap::stage_path(st,site)
      });
      let passive=timing.is_some() && site.is_some() && !later && !row.bad && row.cam.is_none() && row.originals.is_empty() && row.spatial.is_none() && path_ready;
      if passive && let Some(h)=crate::host::host(){
        if DEPTH.get().is_none() && let Ok(p)=DepthPass::new(&h.device){let _=DEPTH.set(Arc::new(p));}
        if FINISH.get().is_none() && let Ok(p)=FinishPass::new(h){let _=FINISH.set(Arc::new(p));}
        if let (Some(depth),Some(finish),Ok(surf))=(DEPTH.get(),FINISH.get(),PrimarySurfaces::staged(&h.device,frame)){
          let p=Arc::new(sr::Primary{frame,surfaces:Arc::new(surf),depth:depth.clone(),finish:finish.clone()});
          if let Some(t)=staged::offer(p,held.cloned()){
            t.note("private_recording_offer_not_committed");
            return Ok(sr::Recording::Staged(t.primary.clone()))
          }
        }
      }
      row.decision=Some(Decision::Reference);return Ok(sr::Recording::Native);
    }

    let ready=(!later || sr::active_frame(frame)) && !row.bad && row.cam.is_none() && row.originals.is_empty()
        && row.spatial.is_none() && prior.zip(stamp).is_some_and(|(p,s)|p.viewport==s.viewport && p.history_epoch==s.history_epoch &&
      (if opt{trial.is_some()}else{p.sequence.checked_add(1)==Some(frame)}) && bootstrap::admitted_site(s,site) && INPUT.get().is_some_and(|i|i.convention.calibrated_for(s) && i.lighting.calibrated_for(s)));
    // A frame's native/strict decision is immutable across translation workers.
    let d=if !ready {None}else{
        let h=crate::host::host().ok_or("no host for primary surface allocation")?;
        if DEPTH.get().is_none(){let _=DEPTH.set(Arc::new(DepthPass::new(&h.device).map_err(|e|e.to_string())?));}
        if FINISH.get().is_none(){let _=FINISH.set(Arc::new(FinishPass::new(h).map_err(|e|e.to_string())?));}
        Some(Arc::new(sr::Primary{frame,surfaces:Arc::new(PrimarySurfaces::new(&h.device,frame)?),
            depth:DEPTH.get().unwrap().clone(),finish:FINISH.get().unwrap().clone()}))
    };
    static WARM:std::sync::Once=std::sync::Once::new();static STRICT:std::sync::Once=std::sync::Once::new();
    if d.is_some(){STRICT.call_once(||tracing::info!(target:"victory_gpu::streamline",frame,"strict SR candidate recording; not evaluated/submitted yet"))}
    else{WARM.call_once(||tracing::info!(target:"victory_gpu::streamline",frame,"native warmup only; no strict SR evaluation or display accepted"))}
    #[cfg(feature = "diagnostics")]
    if d.is_none(){row.admission_issue=admission_timing::issue(frame,stamp,prior,site);}
    if d.is_some(){row.trial=trial;}
    let decided=match d{Some(p)=>{sr::latch(frame);Decision::Strict(p)},None=>Decision::Reference};
    let recording=decided.recording();row.decision=Some(decided);Ok(recording)
 }
 fn capture_camera_binding(&self,s:&State,l:&HostList,p:&HostPipeline,groups:[u32;3],k:Key)->Result<(),String>{
    capture(s,l,p,groups,k.frame,Some(k))?;
    let st=stamp(k.frame).ok_or("no primary lighting stamp")?;
    let i=s.native_taa_inputs(l,p).ok_or("no physical TAA scene color for lighting")?;
    if i.recording!=k.recording||i.color.generation==0{return Err("unverifiable lighting source generation".into())}
    if crate::draw::native_sr_encoder::runtime_on(){return Ok(())}
    INPUT.get().ok_or("no verified lighting source")?.lighting.prefix(lighting::Prefix{
        key:k,stamp:st,state:s,list:l,pso:p,groups,scene:&i.color.copy.texture,scene_generation:i.color.generation})
 }
 fn camera_after_original_fill(&self,l:&HostList,k:Key,lists:&[Option<ID3D12CommandList>],i:usize,
    q:&ID3D12CommandQueue,gap:&crate::draw::native_sr_direct::late::Gap)->Result<Prepared,String>{
    let (sample,stamp)=take(k.frame,Some(k),l,lists,i)?;
    let gated=staged::get(k.frame).is_some();
    let outcome=(|| ->Result<_,String>{
    if !gap.prefix_is(l){return Err("selected motion: wrong temporal prefix".into())}
    bootstrap::collector::selected_after_fill(stamp,k,gap)?;
    let expected=if let Some(t)=staged::get(k.frame){t.lookahead.clone()}else{splice::claim(k,l,stamp)?};
    let facts=INPUT.get().ok_or("missing independent measurements")?;let lock=CHAIN.lock().unwrap();
    let route=if gated&&native_source::enabled(){
        let path=native_source::prospective(stamp).ok_or("no live source path")?;
        let (motion,_,_,site)=sample.original_image_identity();
        if site!=path.site||!native_source::submitted(stamp,path,q)||!native_source::motion(path,k,gap,motion){
            return Err("selected motion and live camera no longer match".into())
        }
        PredecessorRoute::Live(path)
    }else{PredecessorRoute::Legacy};
    if let Some(e)=&expected{
        verified_predecessor(e,Some(stamp),lock.as_ref().and_then(|x|x.2.as_ref().map(|a|(x.1,a))),q,route)?;
        splice::report_fill(e,k);
    }
    let chain=&lock.as_ref().ok_or("no camera chain after original fill")?.0;
    let ready=match route{
        PredecessorRoute::Legacy=>chain.prepare(&sample,stamp,q,facts.convention).ok_or("unproved current/previous transforms or signed motion")?,
        PredecessorRoute::Live(_)=>chain.prepare_native_source(&sample,stamp,q,k)?,
    };
    if !ready.still_valid(&sample){return Err("camera changed after fill".into())}
    drop(lock); // No camera-chain lock across independent lighting resource acquisition.
    let request=lighting::Request{key:k,stamp,prefix:l,queue:q};
    let light=if crate::draw::native_sr_encoder::runtime_on(){
        lighting::Owned::from_native(gap.native_scene.clone().ok_or("missing exact native HDR descriptor")?,request)?
    }else{lighting::Owned::acquire(facts.lighting,request)?};
    Ok((ready,light,expected,route))})();
    match outcome{Ok((ready,light,expected,route))=>Ok(Prepared{sample,ready,stamp,light,expected,route}),
      Err(e)=>{if gated{
          if native_source::enabled(){native_source::declined(k.frame,&e)}
          restore_staged_native_sample(k,sample,stamp)
      }Err(e)}}
 }
 fn seal_frame(&self,k:Key,runs:&[&HostList],t:&GraphicsReceipt,f:&GraphicsReceipt)->Result<(),String>{
    seal_graphics_only(k,runs,t,f)?;seal_producer(k,runs)
 }
}
/// The producer batch may write private output and validated auxiliaries only; it cannot present.
pub(crate) fn seal_producer(k:Key,runs:&[&HostList])->Result<(),String>{
 let mut book=BOOK.lock().unwrap();let row=book.iter_mut().find(|r|r.frame==k.frame&&!r.bad).ok_or("missing primary row at producer")?;
 if !row.originals.is_empty(){return Err("known native main-image work on strict producer frame".into())}
 let a=row.aux.as_mut().ok_or("no native auxiliary dispatch in this producer")?;
 if !a.recorded || a.sealed || a.rec.key!=k || !a.rec.current() || a.rec.erased==0 ||
    runs.iter().filter(|l|l.list==a.rec.list).count()!=1 {return Err("aux: unrecorded, duplicate, or wrong prefix/lease".into())}
 a.sealed=true;Ok(())
}
pub(crate) fn seal_graphics_only(k:Key,runs:&[&HostList],tone:&GraphicsReceipt,f:&GraphicsReceipt)->Result<(),String>{
    let book=BOOK.lock().unwrap();let row=book.iter().find(|r|r.frame==k.frame && !r.bad).ok_or("missing unambiguous render frame")?;
    if !row.originals.is_empty(){return Err("known original main TAA/spatial commands recorded anywhere on this admitted frame".into())}
    let a=row.aux.as_ref().ok_or("aux: no temporal producer for tone")?;
    if a.rec.key!=k || !a.recorded || tone.native_scene.as_ref()!=Some(&a.rec.main){
        return Err("aux: original tone input does not name suppressed main".into())
    }
    let hud=row.hud.as_ref().ok_or("no actual HUD draw on final frame")?;
    let pos=|v:&ID3D12GraphicsCommandList|->Option<usize>{let mut it=runs.iter().enumerate().filter(|(_,l)|&l.list==v);let n=it.next()?.0;it.next().is_none().then_some(n)};
    if hud.target!=f.dest || !pos(&f.list).zip(pos(&hud.list)).is_some_and(|(a,b)|a<b){return Err("finish to actual same-target HUD order failed".into())}
    Ok(())
}
pub(crate) struct Prepared{expected:Option<splice::Expected>,sample:cam::Sample,ready:cam::Ready,stamp:cam::Stamp,light:lighting::Owned,route:PredecessorRoute}
impl Prepared {
 pub(crate) fn terminal_plan_known(&self)->bool{self.light.terminal_plan_known()}
 pub(crate) fn native_before_record(self,k:Key){restore_staged_native_sample(k,self.sample,self.stamp)}
 pub(crate) fn current(&self)->bool{self.ready.still_valid(&self.sample)&&self.light.current()}
 pub(crate) fn check_before_send(&self,k:Key,q:&ID3D12CommandQueue)->Result<(),String>{
    let st=stamp(k.frame);
    if let Some(e)=&self.expected{
        let lock=CHAIN.lock().unwrap();
        verified_predecessor(e,st,lock.as_ref().and_then(|x|x.2.as_ref().map(|a|(x.1,a))),q,self.route)?;
    }else if !self.route.live_for(st,q){
        return Err("live camera path revoked before execute".into())
    }
    if st!=Some(self.stamp)||!self.current(){return Err("camera/lighting changed before execute".into())}Ok(())
 }
 pub(crate) fn arm(&self,k:Key,side:&HostList,q:&ID3D12CommandQueue,f:&ID3D12Fence,n:u64)->Result<(),String>{
    self.check_before_send(k,q)?;self.light.arm(k,side,q,f,n)
 }
 pub(crate) fn record(&mut self,g:&crate::draw::native_sr_direct::late::Gap,l:&HostList)->Result<crate::streamline::native_sr::RecordedOutput,String>{
    if !self.current(){return Err("camera invalid at SDK call".into())}
    // Move only the actually verified exposure; no replacement if consumed or stale.
    if !self.light.scene_is(g){return Err("lighting domain not tied to current color descriptor generation".into())}
    let sequence=self.stamp.sequence;let constants=self.ready.constants;
    self.light.record(g.key,l,|exposure,pre_exposure|g.record_after_fill(l,Calibrated{sequence,constants,exposure,linear_hdr:true,pre_exposure}))
 }
 pub(crate) fn accepted_for_send(self,k:Key,q:&ID3D12CommandQueue,f:&ID3D12Fence,n:u64)->Result<(),String>{
    lighting::confirm(k,q,f,n)?;
    let mut b=BOOK.lock().unwrap();let row=b.iter_mut().find(|r|r.frame==k.frame && !r.bad).ok_or("camera row gone at signal")?;
    if row.taken.is_some(){return Err("camera stamp reused".into())}let proof=self.ready.commit_proof();
    row.taken=Some((self.sample,self.stamp,Some(proof)));Ok(())
 }
}
fn capture(s:&State,l:&HostList,p:&HostPipeline,groups:[u32;3],frame:u64,key:Option<Key>)->Result<(),String>{
 let h=cam::attach(s,l,p,groups)?;
 if key.is_some() && staged::get(frame).is_none(){
   let st=stamp(frame).ok_or("missing current collector viewport")?;
   let seen=s.native_taa_prepared(l,p,groups).ok_or("lost same-issue native field")?;
   let (m,bind,fill,site)=h.collector_identity();
   let v=&seen.inputs.motion;
   if seen.bind_id!=bind || m.copy!=v.copy.serial || m.generation!=v.generation || m.slot!=v.slot{return Err("collector TAA binding changed".into())}
   bootstrap::collector::binding(st,m,bind,fill,site,&seen.inputs)?;
 }
 let observed=if native_source::enabled() || cfg!(feature="diagnostics"){observed_path::record(p,h.collector_identity().3)}else{None};
 let mut b=BOOK.lock().unwrap();let r=entry(frame,&mut b).ok_or("camera frame budget exceeded")?;
 if r.cam.is_some(){r.bad=true;return Err("duplicate TAA binding for frame".into())}
 let seen=splice::seen(frame,&h,l,key);r.cam=Some(Binding{
 path:observed,seen,list:l.list.clone(),handle:Some(h),key});Ok(())
}
// Only report the already-open physical trace window. Not an admission switch, not a receipt.
#[inline] fn ref_gate(_frame:u64,_stage:&str,_reason:&str){
 #[cfg(feature="diagnostics")]
 if crate::draw::native_trace::admission_sample(_frame).is_some(){
  tracing::info!(target:"victory_gpu::streamline",frame=_frame,stage=_stage,reason=_reason,"NTAA_REFERENCE_GATE");
 }
}
fn take(frame:u64,key:Option<Key>,l:&HostList,lists:&[Option<ID3D12CommandList>],i:usize)->Result<(cam::Sample,cam::Stamp),&'static str>{
 let st=stamp(frame).ok_or("no_accepted_viewport_stamp")?;
 let h={let mut b=BOOK.lock().map_err(|_|"director_book_lock")?;let r=b.iter_mut().find(|r|r.frame==frame && !r.bad).ok_or("no_unique_camera_row")?;
  let a=r.cam.as_mut().ok_or("no_camera_binding")?;if a.key!=key || a.list!=l.list{return Err("wrong_camera_binding")}a.handle.take().ok_or("binding_already_consumed")?};
 Ok((h.take(lists,i)?,st))
}
pub(crate) fn warm_issue(s:&State,l:&HostList,p:&HostPipeline,groups:[u32;3]){
 if sr::observes_native() && matches!(p.stages.as_slice(),[cs] if cs.shader.hash=="df11dcd012cd7382"){
   if groups==[320,180,1] && unsafe{l.list.GetType()}==D3D12_COMMAND_LIST_TYPE_DIRECT {bootstrap::warm_aux(p);}
   let frame=crate::passframe::list_frame();
   let result=capture(s,l,p,groups,frame,None);
   ref_gate(frame,"bind",result.as_ref().err().map_or("exact_binding",|e|e.as_str()));
 }
}
// A reusable COM command-list pointer can match several outstanding frames. Select *only*
// one live original recording lease; never take the first address match, or prefer the newest.
fn unique_live(mut ids:impl Iterator<Item=u64>)->Result<u64,&'static str>{
 let id=ids.next().ok_or("no_live_generation")?;
 if ids.next().is_some(){return Err("multiple_live_generations")} Ok(id)
}
/// Only this director maps the retained camera binding to a logical stamp.
/// This non-consuming reference route stage is not a published scene receipt.
#[cfg(feature="diagnostics")]
fn current_filled_lens(frame:u64,l:&HostList,ids:&[Option<ID3D12CommandList>],index:usize)
    ->Result<(cam::Stamp,cam::FilledLens),&'static str>{
    let st=stamp(frame).ok_or("missing_current_viewport")?;
    let book=BOOK.lock().map_err(|_|"director_book_lock")?;
    let mut rows=book.iter().filter(|r|r.frame==frame);
    let r=rows.next().ok_or("missing_recorded_frame")?;
    if rows.next().is_some()||r.bad||r.taken.is_some(){return Err("ambiguous_or_consumed_frame")}
    let a=r.cam.as_ref().ok_or("no_camera_binding")?;
    if a.key.is_some()||a.list!=l.list{return Err("not_this_original_recording")}
    let lens=a.handle.as_ref().ok_or("native_handle_already_consumed")?.stage_filled_lens(ids,index)?;
    Ok((st,lens))
}
#[expect(dead_code, reason = "The optional filled-scene provider is not registered by the shipped renderer")]
pub(crate) struct FilledScene<'a>{
 #[cfg(feature="diagnostics")] pub measured_path:cam::calibration::Path,
 pub stamp:cam::Stamp,pub previous:cam::Stamp,pub camera:&'a cam::FilledLens,
 pub key:Key,pub queue:&'a ID3D12CommandQueue,pub inputs:&'a crate::descriptor::host::sr_provenance::Inputs}
pub(crate) trait FilledSceneOwner:Send+Sync{fn capture(&self,current:FilledScene<'_>)->Option<bootstrap::collector::Published>;}
static FILLED_SCENE:OnceLock<&'static dyn FilledSceneOwner>=OnceLock::new();
#[expect(dead_code, reason = "Reserved for an alternate filled-scene provider; the shipped route uses the live source")]
pub(crate) fn install_filled_scene(owner:&'static dyn FilledSceneOwner)->Result<(),&'static str>{
 FILLED_SCENE.set(owner).map_err(|_|"deferred scene owner already installed")
}
fn restore_staged_native_sample(k:Key,s:cam::Sample,st:cam::Stamp){
 let mut rows=BOOK.lock().unwrap();
 if let Some(r)=rows.iter_mut().find(|r|r.frame==k.frame&&!r.bad&&r.taken.is_none()&&r.cam.as_ref().is_some_and(|b|b.key==Some(k))){
   r.taken=Some((s,st,None));
 }
}
pub(crate) fn native_after_deferred(k:Key,l:&HostList,ids:&[Option<ID3D12CommandList>],idx:usize){
 // A conditional original owns the exact prepared camera even when its SDK
 // sidecar was never opened. Do not discard that camera on a native choice.
 if let Ok((s,st))=take(k.frame,Some(k),l,ids,idx).or_else(|_|take(k.frame,None,l,ids,idx)){
   let mut rows=BOOK.lock().unwrap();if let Some(r)=rows.iter_mut().find(|r|r.frame==k.frame&&!r.bad&&r.taken.is_none()){r.taken=Some((s,st,None))}
 }
}
pub(crate) fn commit_deferred(t:&staged::Ticket)->Result<(),String>{
 let mut rows=BOOK.lock().map_err(|_|"deferred director lock")?;
 let r=rows.iter_mut().find(|r|r.frame==t.primary.frame&&!r.bad&&r.originals.is_empty()&&r.decision.is_none()).ok_or("route no longer uncommitted")?;
 t.select(staged::Way::Strict)?;r.decision=Some(Decision::Strict(t.primary.clone()));sr::latch(r.frame);Ok(())
}
pub(crate) fn deferred_camera_check(k:Key,l:&HostList,ids:&[Option<ID3D12CommandList>],idx:usize,q:&ID3D12CommandQueue,g:&crate::draw::native_sr_direct::late::Gap,_finish:&ID3D12Resource)->Result<(),&'static str>{
 let Some(st)=stamp(k.frame) else{return Err("missing_viewport")};
 let info={let Ok(rows)=BOOK.lock()else{return Err("director_lock")};let Some(r)=rows.iter().find(|r|r.frame==k.frame && !r.bad && r.taken.is_none() && r.originals.is_empty())else{return Err("ineligible_camera_row")};
    let Some(c)=&r.cam else{return Err("no_camera")};if c.key!=Some(k)||c.list!=l.list{return Err("wrong_prefix")}
    let Some(handle)=&c.handle else{return Err("handle_consumed")};let Ok(x)=handle.stage_filled_lens(ids,idx)else{return Err("current_original_fill_unavailable")};
    if !x.open()||x.recording!=k.recording{return Err("stale_fill_or_recording")} (x,handle.collector_identity(),c.path)};
 // This path would use the previous frame. Respect the title's actual source
 // selection even if view, queue and resources otherwise appear continuous.
 match info.0.title_history().map(|v|v.1){
  Some(cam::effective_history::Choice::Parity)=>{},
  Some(cam::effective_history::Choice::Current)=>return Err("title_selected_current_instead_of_history"),
  None=>return Err("missing_effective_title_history_choice"),
 }
 #[cfg(feature="diagnostics")] crate::draw::native_trace::history::s3::check(q,ids,idx,l,k.frame)?;
 // Do not stamp a new frame with a renderer/profile remembered from a previous run.
 // The finish texture is retained by the exact live same-lane consumer and HUD.
 // This is the intended output resource, not proof that DXGI accepted it.
 let source=native_source::enabled();
 let measured_path=if source || cfg!(feature="diagnostics"){
    let swap={let v=VIEW.lock().map_err(|_|"viewport_lock")?;let view=v.as_ref().filter(|v|v.id==st.viewport && v.epoch==st.history_epoch)
         .ok_or("viewport_changed_before_submit")?;view.swap.clone()};
    Some(info.2.ok_or("current_pipeline_path_missing")?.path_for_target(st,&swap,_finish,q).ok_or("current_finish_path_unmeasured")?)
 }else{None};
 if !source{
 if let Some(owner)=FILLED_SCENE.get(){
   let Some(previous)=CHAIN.lock().ok().and_then(|c|c.as_ref().map(|v|v.1))else{return Err("no_previous_acknowledgement")};
   let Some(p)=owner.capture(FilledScene{#[cfg(feature="diagnostics")] measured_path:measured_path.ok_or("current_pipeline_path_missing")?,stamp:st,previous,camera:&info.0,key:k,queue:q,inputs:g.deferred_inputs()})else{return Err("no_title_scene_receipt")};
   #[cfg(feature="diagnostics")] if Some(p.path)!=measured_path{return Err("scene_receipt_not_for_bound_pipeline_and_finish")}
   if p.stamp!=st || p.previous!=previous || p.lens!=info.0.lens_bits || p.path.site!=info.0.site || !info.0.open() || bootstrap::collector::publish(p).is_err(){return Err("invalid_scene_receipt")}
 }
 if g.attach_deferred_input(st,info.1).is_err(){return Err("physical_motion_bind_declined")}
 let Some(v)=bootstrap::view(st)else{return Err("no_published_scene_and_lens")};
 #[cfg(feature="diagnostics")] if Some(v.path)!=measured_path{return Err("qualified_reference_differs_from_current_bound_path")}
 if v.lens!=info.0.lens_bits||!info.0.open()||!bootstrap::admitted_site(st,Some(info.0.site.taa))||
 !INPUT.get().is_some_and(|i|i.convention.calibrated_for(st)&&{
   if crate::draw::native_sr_encoder::runtime_on(){return g.native_scene.as_ref().is_some_and(|x|x.current())}
   i.lighting.calibrated_for(st)
 }){return Err("camera_motion_or_exposure_not_calibrated")}
 }else{
  let measured_path=measured_path.ok_or("current_pipeline_path_missing")?;
  if !native_source::submitted(st,measured_path,q)||measured_path.site!=info.0.site||
      !native_source::motion(measured_path,k,g,info.1.0)||!g.native_scene.as_ref().is_some_and(|x|x.current()){
      return Err("native_source_path_motion_or_scene_declined")
  }
 }
 let Ok(chain)=CHAIN.lock()else{return Err("previous_camera_lock")};
 if let Some(t)=staged::get(k.frame) && let Some(e)=&t.lookahead{
   // Never advance from the issue-time F-2 anchor. The expected F-1 must have
   // actually reached Present on this DIRECT queue with the same list/bind/fill.
   let ack=chain.as_ref().and_then(|x|x.2.as_ref().map(|a|(x.1,a)));
   let route=if source{PredecessorRoute::Live(measured_path.ok_or("current_pipeline_path_missing")?)}else{PredecessorRoute::Legacy};
   verified_predecessor(e,Some(st),ack,q,route).map_err(|_|"pending_predecessor_not_exactly_acknowledged")?;
 }
 chain.as_ref().is_some_and(|(_,p,ack)|p.viewport==st.viewport && p.history_epoch==st.history_epoch&&p.sequence.checked_add(1)==Some(st.sequence)&&ack.as_ref().is_none_or(|a|a.queue==*q)).then_some(()).ok_or("prior_stamp_or_queue_mismatch")
}
pub(crate) fn warm_after_fills(l:&HostList,runs:&[&HostList],i:usize){
 if !sr::observes_native(){return}
 let frame={let rows=BOOK.lock().unwrap();
  let matching=||rows.iter().filter(|r|!r.bad && r.cam.as_ref().is_some_and(|a|a.key.is_none() && a.handle.is_some() && a.list==l.list));
  match unique_live(matching().filter(|r|r.cam.as_ref().and_then(|a|a.handle.as_ref()).is_some_and(cam::Handle::live_reference_generation)).map(|r|r.frame)){
   Ok(f)=>f,Err(reason)=>{for r in matching(){ref_gate(r.frame,"after_fill",reason)}return}
  }
 };
 let ids:Option<Vec<_>>=runs.iter().map(|l|l.list.cast().ok().map(Some)).collect();
 let Some(ids)=ids else{ref_gate(frame,"after_fill","untyped_submission_list");return};
 // Source-only integration probe: the normal take still happens exactly once below.
 #[cfg(feature="diagnostics")]
 if {
    static ON:std::sync::OnceLock<bool>=std::sync::OnceLock::new();
    *ON.get_or_init(||std::env::var("VICTORY_NATIVE_SR_STAGE_FILLED_LENS").as_deref()==Ok("1"))
 } && crate::draw::native_trace::admission_sample(frame).is_some(){
    match current_filled_lens(frame,l,&ids,i){
      Ok((st,x))=>tracing::info!(target:"victory_gpu::streamline",frame=st.sequence,epoch=st.history_epoch,
        recording=x.recording,bind=x.bind,fill=x.fill,title_history=?x.title_history(),motion_generation=x.motion.generation,lens_open=x.open(),
        extent=?x.site.extent,finite_lens=x.lens_bits.iter().all(|v|f64::from_bits(*v).is_finite()),
        "NTS_FILLED_LENS exact current native fill; not scene authority"),
      Err(reason)=>tracing::info!(target:"victory_gpu::streamline",frame,reason,"NTS_FILLED_LENS rejected"),
    }
 }
 match take(frame,None,l,&ids,i){
  Ok((s,st))=>{let mut b=BOOK.lock().unwrap();if let Some(r)=b.iter_mut().find(|r|r.frame==frame && !r.bad && r.taken.is_none()){
     r.taken=Some((s,st,None));ref_gate(frame,"after_fill","exact_camera_sample");
  }else{ref_gate(frame,"after_fill","director_row_changed")}}
  Err(e)=>ref_gate(frame,"after_fill",e)
 }
}
#[cfg(test)]
mod reference_routing_tests{
 use super::unique_live;
 #[test]fn expired_recording_does_not_mask_reused_list(){
  let refs=[(31,false),(32,true)];assert_eq!(unique_live(refs.into_iter().filter_map(|(f,live)|live.then_some(f))),Ok(32));
 }
 #[test]fn ambiguous_and_revoked_recordings_fail_closed(){
  assert_eq!(unique_live([31,32].into_iter()),Err("multiple_live_generations"));
  assert_eq!(unique_live(std::iter::empty()),Err("no_live_generation"));
 }
}
pub(crate) fn graphic(frame:u64,hud:bool,l:&HostList,target:ID3D12Resource){
 let mut b=BOOK.lock().unwrap();let Some(r)=entry(frame,&mut b)else{return};let slot=if hud{&mut r.hud}else{&mut r.spatial};
 if slot.is_some(){r.bad=true;return}
 *slot=Some(Graphic{list:l.list.clone(),generation:if staged::enabled(){l.sr_choice_id()}else{0},target,send:None,
    hudless:if hud {l.hudless()} else {0}});
}
pub(crate) fn sent(q:&ID3D12CommandQueue,fence:u64,lists:&[Option<ID3D12CommandList>],from:usize){
 #[cfg(feature="diagnostics")] crate::draw::native_trace::history::s3::sent(q,lists);
 if !sr::observes_native(){return}let mut b=BOOK.lock().unwrap();
 for r in b.iter_mut(){for (idx,l) in lists.iter().enumerate(){let Some(l)=l else{continue};
  for orig in &mut r.originals{if orig.list==*l{orig.sent=orig.sent.saturating_add(orig.recorded);}}
  let matched=|g:&ID3D12GraphicsCommandList|g.cast::<ID3D12CommandList>().ok().as_ref()==Some(l);
  if r.cam.as_ref().is_some_and(|c|matched(&c.list)) {
    if r.camera_send.replace((q.clone(),fence,from+idx)).is_some(){r.bad=true}
    // Resolve the descriptor guard at the submission of its owning list.
    // Present consumes the private outputs and can follow descriptor recycling.
    if let Some((motion, _)) = &r.native_fg {
      r.native_fg_sent = motion.valid.load(std::sync::atomic::Ordering::Acquire);
    }
  }
  for s in [&mut r.spatial,&mut r.hud].into_iter().flatten(){if matched(&s.list) && s.send.replace((q.clone(),fence,from+idx)).is_some(){r.bad=true}}
 }}
}

pub(crate) fn native_fg_declined(reason: &str) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static DECLINES: AtomicU64 = AtomicU64::new(0);
    let n = DECLINES.fetch_add(1, Relaxed);
    if n < 24 || n.is_power_of_two() {
        tracing::info!(target: "victory_gpu::streamline", reason, count=n+1, "Series X native FG input declined");
    }
}

pub(super) fn framegen_hudless(frame: u64, queue: &ID3D12CommandQueue, base: &ID3D12Resource, copy: u64) -> Option<u64> {
    let rows = BOOK.lock().ok()?;
    let hud = rows.iter().find(|row| row.frame == frame && !row.bad)?.hud.as_ref()?;
    let (sent, signal, _) = hud.send.as_ref()?;
    (hud.target == *base && sent == queue && *signal > 0 && *signal <= copy && hud.hudless != 0).then_some(hud.hudless)
}

pub(crate) fn native_fg_record_depth(
    state: &mut State,
    list: &HostList,
    motion: crate::draw::native_sr_aux_issue::NativeFgMotion,
) -> Result<(), String> {
    let host = crate::host::host().ok_or("missing host for native depth")?;
    if DEPTH.get().is_none() {
        let pass = DepthPass::new(&host.device).map_err(|e| e.to_string())?;
        let _ = DEPTH.set(Arc::new(pass));
    }
    let bound = &motion.depth_source;
    let depth = DEPTH.get().ok_or("missing native depth pass")?.record(list,
        crate::host::native_sr_depth::BoundDepth { list, epoch: list.epoch(), shader: "df11dcd012cd7382",
            table_and_dword: (1, 32), serial: bound.copy.serial, actual_resource: &bound.copy.texture,
            actual_srv: &bound.srv }, [2560, 1440], |list| state.replay(list))?;
    let mut rows = BOOK.lock().unwrap();
    let row = rows.iter_mut().find(|row| row.frame == motion.key.frame && !row.bad &&
        row.cam.as_ref().is_some_and(|cam| cam.key.is_none() && cam.list == list.list))
        .ok_or("no unique native temporal camera binding for FG")?;
    if row.native_fg.replace((motion, depth)).is_some() {
        row.bad = true;
        return Err("duplicate native temporal inputs".into());
    }
    Ok(())
}

fn native_originals_ordered(row: &Evidence, queue: &ID3D12CommandQueue, base: &ID3D12Resource, copy: u64) -> bool {
    let (Some(camera), Some(spatial), Some(hud)) = (&row.cam, &row.spatial, &row.hud) else { return false };
    let (Some(a), Some(b), Some(c)) = (&row.camera_send, &spatial.send, &hud.send) else { return false };
    let original_once = |spatial, list: &ID3D12GraphicsCommandList| {
        let Ok(list) = list.cast::<ID3D12CommandList>() else { return false };
        row.originals.iter().any(|o| o.spatial == spatial && o.list == list && o.recorded == 1 && o.sent == 1)
    };
    spatial.target == *base && hud.target == *base && a.0 == *queue && b.0 == *queue && c.0 == *queue
        && (a.1, a.2) < (b.1, b.2) && (b.1, b.2) < (c.1, c.2) && c.1 <= copy
        && row.originals.len() == 2 && original_once(false, &camera.list) && original_once(true, &spatial.list)
}

pub(super) fn native_fg_inputs(frame: u64, queue: &ID3D12CommandQueue, base: &ID3D12Resource, copy: u64)
    -> Option<crate::streamline::SeriesXFrame> {
    let result = (|| {
        let mut rows = BOOK.lock().unwrap();
        let row = rows.iter_mut().find(|r| r.frame == frame && !r.bad).ok_or("missing frame observations")?;
        if !native_originals_ordered(row, queue, base, copy) { return Err("original temporal, spatial and HUD order unproved"); }
        let (sample, stamp, None) = row.taken.as_ref().ok_or("missing native camera sample")? else {
            return Err("not an original native temporal frame");
        };
        let (motion, depth) = row.native_fg.take().ok_or("missing frame-owned native depth or motion")?;
        let (source, bind, _, _) = sample.original_image_identity();
        if motion.bind != bind { return Err("native temporal bind differs from camera sample"); }
        if motion.motion != source { return Err("native motion source differs from camera sample"); }
        if !row.native_fg_sent { return Err("native motion descriptors changed before submission"); }
        let view = CHAIN.lock().unwrap();
        let (chain, _, _) = view.as_ref().ok_or("no prior presented native camera")?;
        let ready = chain.prepare_native_fg(sample, *stamp, queue, motion.key)?;
        row.fg_camera = Some(ready.commit_proof());
        Ok(crate::streamline::SeriesXFrame::from_native(depth, motion.image, ready.constants))
    })();
    result.inspect_err(|why| native_fg_declined(why)).ok()
}
/// A one-use acknowledgement from the camera/history owner, not a GPU completion
/// or scanout claim. Native warmup and missing camera records cannot mint it.
pub(super) struct PresentedPrimary{key:Key,queue:ID3D12CommandQueue,base:ID3D12Resource}
impl PresentedPrimary{
    pub(super) fn matches(self,key:Key,queue:&ID3D12CommandQueue,base:&ID3D12Resource)->bool{
        self.key==key && &self.queue==queue && &self.base==base
    }
}
pub(super) fn actual_present(frame:u64,q:&ID3D12CommandQueue,base:&ID3D12Resource,swap:&IDXGISwapChain3,ok:bool,fence:u64,requested:Option<&ID3D12Resource>)->Option<PresentedPrimary>{
 #[cfg(feature="diagnostics")] crate::ac_pose::begin(frame);
 if sr::requested(){sr::must(lighting::poll());}
 if !sr::observes_native(){return None}
 let row={let mut b=BOOK.lock().unwrap();LAST_DISPLAY.fetch_max(frame,std::sync::atomic::Ordering::Relaxed);
     let i=b.iter().position(|r|r.frame==frame);i.map(|i|b.remove(i))};
 staged::retire(frame);
 let _retire=bootstrap::collector::Retire(frame);
 // Make/refresh the actual viewport identity, even before there is a warmup camera.
 let view={let mut v=VIEW.lock().unwrap();if !ok || requested!=Some(base){ref_gate(frame,"present",if !ok{"dxgi_base_not_accepted"}else if requested.is_none(){"no_queued_base_escrow"}else{"queued_base_differs"});if let Some(o)=v.as_mut(){o.epoch=o.epoch.saturating_add(1)};return None}
  if v.as_ref().is_none_or(|x|x.swap!=*swap){let next=v.as_ref().map_or(1,|x|x.epoch.saturating_add(1));*v=Some(Viewport{swap:swap.clone(),id:swap.as_raw() as usize as u64,epoch:next});}
  let v=v.as_ref().unwrap();(v.id,v.epoch)};
 let Some(mut r)=row else{ref_gate(frame,"present","no_recorded_row");return None};let Some((s,st,p))=r.taken.take()else{ref_gate(frame,"present",if r.cam.is_some(){"bound_but_no_sample"}else{"no_bound_camera"});return None};
 let valid_order=|a:&(ID3D12CommandQueue,u64,usize),b:&(ID3D12CommandQueue,u64,usize)|a.0==*q && b.0==*q && (a.1,a.2)<(b.1,b.2) && b.1<=fence;
 let hud=r.hud.as_ref();let valid=!r.bad && st.viewport==view.0 && st.history_epoch==view.1 && st.sequence==frame
  && hud.is_some_and(|x|x.target==*base) && r.camera_send.as_ref().zip(hud.and_then(|x|x.send.as_ref())).is_some_and(|(a,b)|valid_order(a,b));
 let primary_key=if p.is_some(){
   let k=r.cam.as_ref().and_then(|c|c.key).unwrap_or_else(||sr::fatal("SDK camera lost its primary identity"));
   if k.frame!=frame || !matches!(r.decision.as_ref(),Some(Decision::Strict(primary)) if primary.frame==frame){
       sr::fatal("SDK camera was not admitted for this primary frame")
   }
   if !r.aux.as_ref().is_some_and(|a|a.rec.key==k && a.signal.as_ref().is_some_and(|(sq,sf)|sq==q && *sf<=fence)) {sr::fatal("aux: no matching signalled producer at Present")}
   let tally=|spatial:bool| r.originals.iter().filter(|a|a.spatial==spatial).fold((0u32,0u32),|(a,b),x|(a.saturating_add(x.recorded),b.saturating_add(x.sent)));
   let (ta,tr)=tally(false);let (sa,sr_issued)=tally(true);
   if ta!=0 || tr!=0 || sa!=0 || sr_issued!=0{sr::fatal("original main-image work appeared after protected recording")}
   tracing::info!(target:"victory_gpu::streamline",frame,original_taa_recorded=ta,original_taa_submitted=tr,
      original_spatial_recorded=sa,original_spatial_submitted=sr_issued,"known original direct primary stages on this displayed strict frame");
   Some(k)
 }else{None};
 let native_one=|spatial:bool, l:Option<&ID3D12GraphicsCommandList>|{
   let Some(id)=l.and_then(|v|v.cast::<ID3D12CommandList>().ok()) else{return false};
   let mut xs=r.originals.iter().filter(|x|x.spatial==spatial);
   xs.next().is_some_and(|x|x.list==id && x.recorded==1 && x.sent==1) && xs.next().is_none()
 };
 let original_pair=r.originals.len()==2 && native_one(false,r.cam.as_ref().map(|a|&a.list))
   && native_one(true,r.spatial.as_ref().map(|a|&a.list));
 let chain_ok=if p.is_some(){valid}else{valid && original_pair && r.spatial.as_ref().is_some_and(|x|x.target==*base && x.send.as_ref().is_some_and(|m|
    r.camera_send.as_ref().zip(hud.and_then(|h|h.send.as_ref())).is_some_and(|(a,b)|valid_order(a,m)&&valid_order(m,b))))};
 let mut chain=CHAIN.lock().unwrap();if !chain_ok{
  ref_gate(frame,"present",if r.bad{"invalid_or_duplicate_frame_row"}else if st.viewport!=view.0 || st.history_epoch!=view.1 || st.sequence!=frame{"viewport_or_sequence_changed"}else if hud.is_none(){"no_qualified_hud"}else if !hud.is_some_and(|h|h.target==*base){"hud_base_differs"}else if !valid{"camera_hud_submission_order"}else if r.spatial.is_none(){"no_qualified_spatial"}else if !original_pair{"not_once_each_original_submit"}else{"spatial_base_or_order"});
  *chain=None;if p.is_some(){sr::fatal("submitted SR camera lacks its actual base/HUD association")}return None}
 let ack=splice::acknowledge(&r,st,q);let (c,last,source)=chain.get_or_insert_with(||(cam::Chain::default(),st,None));
 let pair=if p.is_none(){c.original_pair(&s,st,q)}else{None};
 let render_extent=s.original_image_identity().3.extent;
 #[cfg(feature="diagnostics")]
 let anchor=(p.is_none() && crate::draw::native_trace::admission_sample(frame).is_some()).then(||
    (s.original_image_identity(),c.origin_trial(&s,st,q)));
 let committed=c.commit_proof(s,st,q,p.as_ref().or(r.fg_camera.as_ref()));
 let observed=if !committed{ref_gate(frame,"commit","sample_not_sent_on_this_queue_or_stamp_revoked");*chain=None;if p.is_some(){sr::fatal("cannot commit submitted camera")}None}else{if p.is_none(){ref_gate(frame,"commit",if pair.is_some(){"same_queue_contiguous_camera_pair"}else{"seeded_no_contiguous_prior_camera_pair"})}*last=st;*source=ack;pair};
 drop(chain);
 if committed && p.is_none() && crate::streamline::series_x_fg_ready() {
   use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
   static LAST_MODE: AtomicU32 = AtomicU32::new(u32::MAX);
   let fg = crate::streamline::framegen_wanted();
   if LAST_MODE.swap(fg, Relaxed) != fg || frame.is_multiple_of(120) {
     tracing::info!(target:"victory_gpu::streamline", frame, fg, ?render_extent, present_fence=fence,
       dxgi_hr=0, "Series X original temporal and spatial submissions accepted by matching Present");
   }
 }
 // A real original primary present only. Reuse the existing continuous *unjittered* matrix test;
 // include the original native camera fence and base-present fence. No new input or SDK authority.
 #[cfg(feature="diagnostics")] if crate::ac_pose::enabled() && let Some(pair)=observed
  && let Some((sq,sf,_))=r.camera_send.as_ref() && sq==q && pair.scope().0.extent==[2560,1440]
  && pair.scope().3!=0 && pair.scope().1!=0 && pair.scope().2!=0 {
     crate::ac_pose::accept(frame,pair.stamps().0.sequence,pair.scope().3,view.0,view.1,*sf,fence,pair.fixed_pose);
 }
 let v=committed.then(||r.cam.as_ref().and_then(|c|c.path).and_then(|x|x.path_for_target(st,swap,base,q))).flatten();
 native_source::presented(st,v,q,p.is_none());
 #[cfg(feature="diagnostics")] let path=if committed && p.is_none(){
   let joined=observed_path::advance(st,v,q);
   ref_gate(frame,"path",if joined.is_some(){"measured_native_path_across_two_presents"}else if v.is_some(){"path_has_no_matching_predecessor"}
      else if r.cam.as_ref().and_then(|c|c.path).is_some(){"display_device_extent_or_settings_mismatch"}else{"native_program_adapter_or_settings_unavailable"});
   joined
 }else{None};
 #[cfg(feature="diagnostics")]
 if committed && let (Some((identity,trial)),Some(c),Some((sq,sf,idx)))=(anchor,r.cam.as_ref(),r.camera_send.as_ref()) && sq==q{
    bootstrap::collector::original_image(st,identity,trial,q,*sf,*idx,&c.list);
 }
 if let (Some(pair),Some(i))=(observed,INPUT.get()){
   if let (Some(c),Some((sq,sf,idx)))=(r.cam.as_ref(),r.camera_send.as_ref()) && sq==q{
       bootstrap::collector::reference(pair,q,*sf,*idx,&c.list,#[cfg(feature="diagnostics")] path);
   }
   i.convention.original_pair(pair);
 }
 primary_key.map(|key|PresentedPrimary{key,queue:q.clone(),base:base.clone()})
}
