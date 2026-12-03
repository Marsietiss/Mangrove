//! Strict Series X mode: no implied calibrated camera or implicit fallback.
//! A renderer which offers no verified frame owner MUST refuse strict launch.
use std::sync::{Arc,Mutex,OnceLock};
use std::sync::atomic::{AtomicBool,AtomicU64,Ordering};
use crate::draw::{State,native_sr_direct::late::{Gap,Key},native_sr_graphics::{GraphicsReceipt,Issued},native_sr_finish::FinishPass};
use crate::host::{HostList,native_sr_depth::DepthPass};
use crate::pipeline::host::HostPipeline;
use super::native_sr::{RecordedOutput,surfaces::PrimarySurfaces};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;
#[path="strict_base.rs"] pub(crate) mod base;
#[path="strict_live.rs"] pub(crate) mod live;
#[path="native_sr_two_batches.rs"] pub(crate) mod two;

#[path="strict_owner.rs"] pub(crate) mod director;
pub fn requested()->bool {
    static ASK:OnceLock<bool>=OnceLock::new();
    *ASK.get_or_init(||std::env::var_os("VICTORY_NATIVE_SR_STRICT").is_some_and(|v|v=="1"))
}
victory_core::launch_var!("VICTORY_NATIVE_SR_STRICT", "0", "Strict Series X SR: launch refused without a verified frame owner (1; off: the ordinary route)");
/// Integration is a single COMPILED backend, not a shell flag that asserts ownership.
/// Only after its scene/route controls and downstream history+HUD are supported.
#[derive(Clone,Copy,PartialEq,Eq,Debug)]
pub(crate) enum RecordOrigin{TaaOrProbe,VerifiedGraphics}
pub(crate) fn provisional()->bool{
    static ON:OnceLock<bool>=OnceLock::new();
    *ON.get_or_init(||std::env::var("VICTORY_NATIVE_SR_PROVISIONAL").as_deref()==Ok("1")) && requested()
}
victory_core::launch_var!("VICTORY_NATIVE_SR_PROVISIONAL", "0", "Provisional strict SR: graphics recorded before the temporal worker on protected frames (1; off: none; with strict)");
/// Snapshot of the director's locked decision. A native result cannot be
/// revalidated by looking in the book a second time after Present retires it.
pub(crate) enum Recording {
    Native,
    Staged(Arc<Primary>),
    Strict(Arc<Primary>),
}
pub(crate) trait Owner:Send+Sync {
    fn primary(&self, list_frame:u64, site:Option<[u8;32]>, origin:RecordOrigin)->Result<Recording,String>;
    fn capture_camera_binding(&self,s:&State,prefix:&HostList,p:&HostPipeline,groups:[u32;3],key:Key)->Result<(),String>;
    fn camera_after_original_fill(&self,prefix:&HostList,key:Key,originals:&[Option<ID3D12CommandList>],prefix_index:usize,queue:&ID3D12CommandQueue,gap:&Gap)->Result<director::Prepared,String>;
    /// Prove the *complete* admitted frame (including any adjacent batches), using
    /// its actual issued/lane identities, owned main-image stages, nonpredicated
    /// direct-only use, preserved secondary/history writes and final same-image
    /// HUD/plane. No inferred roles from hashes or queue indices alone.
    fn seal_frame(&self,key:Key, runs:&[&HostList],tone:&GraphicsReceipt,finish:&GraphicsReceipt)->Result<(),String>;
}
pub(crate) struct Primary {pub frame:u64,pub surfaces:Arc<PrimarySurfaces>,pub depth:Arc<DepthPass>,
    pub finish:Arc<FinishPass>}
static OWNER:OnceLock<&'static dyn Owner>=OnceLock::new();
pub(crate) fn install(owner:&'static dyn Owner)->Result<(),&'static str>{OWNER.set(owner).map_err(|_|"strict provider already installed")}
pub(crate) fn owner()->Result<&'static dyn Owner,String>{OWNER.get().copied().ok_or_else(||"strict route unavailable: no verified frame, history, camera/photometry and HUD owner installed".into())}
pub fn preflight(x:bool, asked:&super::Asked)->Result<(),String>{
    if let Some(v)=std::env::var_os("VICTORY_NATIVE_SR_STRICT")&& v!="0" && v!="1"{return Err("VICTORY_NATIVE_SR_STRICT must be 0 or 1".into())}
    if !requested(){return Ok(())}
    if !x || !asked.dlss || asked.mode!=super::Mode::Quality || asked.framegen_ask!=super::plan::FramegenAsk::ForcedOff
        || std::env::var_os("VICTORY_SERIES_X_DLSS_ROUTE").is_some_and(|v|!v.is_empty()) {return Err("strict SR requires stock X route, explicit Quality SR and FG off".into())}
    if !crate::draw::native_camera_frame::on() || !crate::list::thin::wanted() {
        return Err("strict mode needs the checked native camera+bound-views and normal thin-list queue; no automatic native fallback".into())
    }
    director::bootstrap::start()?;
    owner().map(|_|())
}
victory_core::launch_var!("VICTORY_SERIES_X_DLSS_ROUTE", "", "The Series X DLSS route override; a non-empty value refuses strict SR (unset: the stock X route)");
/// May load DXC. Only call after the Series X startup address space is reserved.
pub fn preflight_runtime()->Result<(),String>{
    director::preflight_source()
}
pub(crate) fn fatal(e:impl std::fmt::Display)->!{REJECT.fetch_add(1,Ordering::Relaxed);crate::host::fail(format_args!("strict SR refused before main-image send; no native retry: {e}"))}
pub(crate) fn must<T>(r:Result<T,String>)->T{r.unwrap_or_else(|e|fatal(e))}
static ACTIVE_FROM:AtomicU64=AtomicU64::new(u64::MAX);
static ISSUE:AtomicU64=AtomicU64::new(1);
static REC:AtomicU64=AtomicU64::new(0);
static SENT:AtomicU64=AtomicU64::new(0);
static REJECT:AtomicU64=AtomicU64::new(0);
pub(crate) fn active_frame(f:u64)->bool{requested() && f>=ACTIVE_FROM.load(Ordering::Acquire)}
pub(super) fn latch(frame:u64){ACTIVE_FROM.fetch_min(frame,Ordering::AcqRel);}
pub(crate) fn issue()->u64{ISSUE.fetch_add(1,Ordering::Relaxed)}
pub(crate) fn unqualified_original_is_protected()->bool{
   if let Some(t)=director::staged::get(crate::passframe::list_frame())
      && t.choice()!=Some(director::staged::Way::Strict){
          if t.choice().is_none(){
              t.edge(director::staged::Edge::unqualified_original,"native path needed before protected command selection");
          }
          t.poison();t.native();return false
      }
   primary().is_some()
}
pub(crate) fn primary()->Option<Arc<Primary>>{primary_at(None)}
pub(crate) fn primary_at(site:Option<[u8;32]>)->Option<Arc<Primary>>{primary_origin(site,RecordOrigin::TaaOrProbe)}
/// Expected TAA identity supplied by an independently validated direct graphics candidate;
/// never proof that the physical TAA was recorded. Cannot activate an unprotected frame.
pub(crate) fn primary_from_verified_graphics(expected_site:[u8;32])->Option<Arc<Primary>>{
    let f=crate::passframe::list_frame();
    if !provisional() || f==0 || !(active_frame(f) || director::staged::get(f).is_some()) {return None}
    primary_origin(Some(expected_site),RecordOrigin::VerifiedGraphics)
}
fn primary_origin(site:Option<[u8;32]>,origin:RecordOrigin)->Option<Arc<Primary>>{
    if !requested(){return None}
    let frame=crate::passframe::list_frame();
    if frame==0 {if ACTIVE_FROM.load(Ordering::Acquire)!=u64::MAX{fatal("unidentified frame after activation")}return None}
    // An offer only authorizes private recording. A second ticket lookup
    // racing retirement or a Native selection must not activate the session.
    // Only the Director's two strict commit sites can publish activation.
    let a=match must(must(owner()).primary(frame,site,origin)){
        Recording::Native=>return None,
        Recording::Staged(a)|Recording::Strict(a)=>a,
    };
    if a.frame!=frame || !a.surfaces.belongs_to(frame){fatal("wrong per-frame reservation")}
    Some(a)
}
#[derive(Default)]
pub(crate) struct Mark(Mutex<Option<Box<Role>>>,Mutex<Option<Arc<director::staged::Ticket>>>);
pub(crate) enum Role {Prefix(Key),Side(Gap),Tail(Key),Graphics(GraphicsReceipt)}
impl Mark {
    pub(crate) fn ticket(&self)->Option<Arc<director::staged::Ticket>>{self.1.lock().ok()?.clone()}
    pub(crate) fn peek_staged_kind(&self)->Option<Option<(u64,u8)>>{
       let m=self.0.try_lock().ok()?;Some(m.as_deref().map(|r|match r{
         Role::Graphics(g)=>(g.sequence,if g.issued==Issued::Tone{1}else{2}),
         Role::Prefix(k)|Role::Tail(k)=>(k.frame,0),Role::Side(g)=>(g.key.frame,0)}))
    }
    pub(crate) fn staged_frame(&self)->Option<u64>{let m=self.0.lock().ok()?;Some(match m.as_deref()?{
        Role::Prefix(k)|Role::Tail(k)=>k.frame,Role::Side(g)=>g.key.frame,Role::Graphics(g)=>g.sequence})}
    pub(crate) fn set(&self,r:Role){let mut g=self.0.lock().unwrap();if g.is_some(){fatal("duplicate role on list")};if director::staged::enabled(){
     let f=match &r{Role::Prefix(k)|Role::Tail(k)=>k.frame,Role::Side(v)=>v.key.frame,Role::Graphics(v)=>v.sequence};
     *self.1.lock().unwrap()=director::staged::get(f);
   } *g=Some(Box::new(r))}
    pub(crate) fn has(&self)->bool{self.0.lock().unwrap().is_some()}
    pub(crate) fn reset(&self){self.0.lock().unwrap().take();self.1.lock().unwrap().take();}
}
pub(crate) struct Span<'a>{prefix:&'a HostList,side:&'a HostList,tone:&'a HostList,finish:&'a HostList,key:Key,
    sdk:Option<RecordedOutput>,camera:Option<director::Prepared>,originals:Vec<Option<ID3D12CommandList>>,prefix_index:usize,sent:AtomicBool,q:ID3D12CommandQueue,f:ID3D12Fence}
impl<'a> Span<'a>{
    /// Real host execution order, not CPU epoch or recording timestamp.
    pub(crate) fn inspect(runs:&[&'a HostList],late:bool,publish:bool,q:&ID3D12CommandQueue,fence:&ID3D12Fence)->Result<Option<Self>,String>{
        if !requested() || !runs.iter().any(|l|l.sr_mark.has()){return Ok(None)}
        if !late || publish{return Err("strict requires one ordinary direct submission preparation".into())}
        let mut used=std::collections::HashSet::new(); if runs.iter().any(|l| !used.insert(l.list.as_raw() as usize)){return Err("replayed command list in strict queue span".into())}
        let mut head=None;let mut side=None;let mut tail=None;let mut tone=None;let mut fin=None;
        for (i,&l) in runs.iter().enumerate(){
            let g=l.sr_mark.0.lock().unwrap();let slot=match g.as_deref(){
                None=>continue,Some(Role::Prefix(_))=>&mut head,Some(Role::Side(_))=>&mut side,Some(Role::Tail(_))=>&mut tail,
                Some(Role::Graphics(r))=>if r.issued==Issued::Tone{&mut tone}else{&mut fin}
            };if slot.replace(i).is_some(){return Err("duplicate or replayed primary role".into())}
        }
        let (a,b,c,t,f)=(head.ok_or("missing prefix")?,side.ok_or("missing SDK slot")?,tail.ok_or("missing suffix")?,tone.ok_or("missing tone in this prepared span")?,fin.ok_or("missing finish in this prepared span")?);
        if b!=a+1 || c!=b+1 || !(c<t && t<f){return Err("split primary ordering or pending separate unowned batch".into())}
        let (h,g,u,m,n)=(runs[a].sr_mark.0.lock().unwrap(),runs[b].sr_mark.0.lock().unwrap(),runs[c].sr_mark.0.lock().unwrap(),runs[t].sr_mark.0.lock().unwrap(),runs[f].sr_mark.0.lock().unwrap());
        let (Some(Role::Prefix(k)),Some(Role::Side(gap)),Some(Role::Tail(end)),Some(Role::Graphics(tr)),Some(Role::Graphics(fr)))=(h.as_deref(),g.as_deref(),u.as_deref(),m.as_deref(),n.as_deref())else{return Err("roles changed".into())};
        if k!=end || k!=&gap.key || !gap.prefix_is(runs[a]) || !gap.current() || k.frame!=crate::passframe::line_frame() || tr.sequence!=k.frame || fr.sequence!=k.frame
          || tr.list!=runs[t].list || fr.list!=runs[f].list || tr.source!=gap.surfaces.hdr || tr.dest!=gap.surfaces.packed || tr.dest!=fr.source{return Err("real frame, list, lease, or surface chain mismatch".into())}
        base::bind(k.frame,&fr.dest)?;
        owner()?.seal_frame(*k,runs,tr,fr)?;
        Ok(Some(Self{prefix:runs[a],side:runs[b],tone:runs[t],finish:runs[f],key:*k,sdk:None,camera:None,originals:runs.iter().map(|l|l.list.cast().map(Some).map_err(|_|"failed command-list cast")).collect::<Result<Vec<_>,_>>()?,prefix_index:a,sent:AtomicBool::new(false),q:q.clone(),f:fence.clone()}))
    }
    pub(crate) fn after_deferred_before_prelude(&mut self,l:&HostList,q:&ID3D12CommandQueue)->Result<(),String>{
        if !std::ptr::eq(l,self.side){return Ok(())}
        if self.sdk.is_some(){return Err("SDK sidecar repeated".into())}
        let guard=self.side.sr_mark.0.lock().unwrap();let Some(Role::Side(g))=guard.as_deref()else{return Err("lost sidecar".into())};
        let mut photo=owner()?.camera_after_original_fill(self.prefix,self.key,&self.originals,self.prefix_index,q,g)?;
        let sdk=photo.record(g,l)?;l.close();self.sdk=Some(sdk);self.camera=Some(photo);REC.fetch_add(1,Ordering::Relaxed);Ok(())
    }
    pub(crate) fn before_first_execute(&self,actual:&[Option<ID3D12CommandList>],signal:u64)->Result<(),String>{
        // Additional preludes are legal; every title list must still appear exactly once, in order.
        let mut last=None;for item in self.originals.iter().flatten(){let mut pos=actual.iter().enumerate().filter(|(_,v)|v.as_ref()==Some(item)).map(|(i,_)|i);let i=pos.next().ok_or("missing true raw command list")?;if pos.next().is_some() || last.is_some_and(|n|i<=n){return Err("raw command list replay/reordering".into())}last=Some(i);}
        let (g,t,f)=(self.side.sr_mark.0.lock().unwrap(),self.tone.sr_mark.0.lock().unwrap(),self.finish.sr_mark.0.lock().unwrap());
        let (Some(Role::Side(g)),Some(Role::Graphics(t)),Some(Role::Graphics(f)),Some(s))=(g.as_deref(),t.as_deref(),f.as_deref(),self.sdk.as_ref())else{return Err("missing actual evaluation or consumer".into())};
        if !self.camera.as_ref().is_some_and(|p|p.current()) || !g.current() || !GraphicsReceipt::same_chain(t,f,s){return Err("late lease or color-chain lost".into())};self.camera.as_ref().ok_or("missing guarded lighting")?.arm(self.key,self.side,&self.q,&self.f,signal)
    }
    pub(crate) fn sent(&mut self,q:&ID3D12CommandQueue,fence:u64){
        if self.sent.swap(true,Ordering::AcqRel){fatal("duplicate commit")}
        must(self.camera.take().ok_or_else(||"camera lost before queue signal".to_string()).and_then(|p|p.accepted_for_send(self.key,q,&self.f,fence)));must(director::signal_aux(self.key,q,fence));SENT.fetch_add(1,Ordering::Relaxed);base::committed(self.key,q,live::Signal::new(&self.f,fence,self.sdk.as_ref().unwrap_or_else(||fatal("submitted without recorded output"))));
        tracing::info!(target:"victory_gpu::streamline", frame=self.key.frame, fence,
            eval_id=self.sdk.as_ref().unwrap().evaluation_id, recorded=REC.load(Ordering::Relaxed),
            submitted=SENT.load(Ordering::Relaxed), rejected=REJECT.load(Ordering::Relaxed),
            "strict SR protected span submitted (not completed/displayed)");
    }
}
