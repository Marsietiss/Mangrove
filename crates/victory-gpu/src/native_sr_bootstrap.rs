//! Compiled, in-memory renderer reference owner. There is no external profile/override loader.
use super::{cam, lighting, HostPipeline, Inputs};
use cam::calibration::{self as cal, FrameFacts, Observation, Pair, Path, Semantics};
use std::{collections::VecDeque,sync::{Arc,Mutex,OnceLock,atomic::{AtomicBool,Ordering}}};
use windows::Win32::Graphics::Direct3D12::{ID3D12PipelineState,ID3D12RootSignature};
#[path="native_sr_raw_collector.rs"] pub(crate) mod collector;
struct Source;
static SOURCE:Source=Source;
static STORE:cal::Store=cal::Store::new(&SOURCE);
static START:OnceLock<Result<(),&'static str>>=OnceLock::new();
pub(crate) fn start()->Result<(),String>{
    (*START.get_or_init(||super::install(Inputs{convention:&STORE,lighting:&SOURCE}))).map_err(str::to_owned)
}

/// Minted only after ordered original submission and actual base/HUD acknowledgement.
#[derive(Clone,Copy)]
pub(crate) struct Reference(Pair);
impl Reference{pub(crate) fn pair(self)->Pair{self.0}}
static REFS:Mutex<VecDeque<Reference>>=Mutex::new(VecDeque::new());
#[cfg(feature="diagnostics")]
#[expect(dead_code, reason="reserved for a compiled independent reference consumer")]
pub(crate) fn drain_references()->Vec<Reference>{REFS.lock().unwrap().drain(..).collect()}
pub(crate) struct LiveView{
    pub stamp:cam::Stamp,pub path:Path,pub lens:[u64;4],pub valid:Arc<AtomicBool>,
}
/// Concrete producer must establish the current scene/selected motion/lens before
/// suppression and revoke its guard before changes. No fallback to a preceding frame.
pub(crate) trait SceneWitness:Send+Sync{
    fn prospective(&self,stamp:cam::Stamp)->Option<LiveView>;
    fn after_fill(&self,p:Pair)->Option<FrameFacts>;
}
struct Services{path:Path,lens:[u64;4],scene:&'static dyn SceneWitness,light:&'static dyn lighting::Provider}
static SERVICES:OnceLock<Services>=OnceLock::new();
static QUALIFY:Mutex<()>=Mutex::new(());
/// Only a compiled authoritative renderer service can qualify from independent
/// observations joined to our physical references; a new key requires fresh startup.
#[cfg_attr(not(feature="diagnostics"), expect(dead_code, reason="standard builds have no compiled independent calibration authority"))]
pub(crate) fn qualify(sem:Semantics,rows:Vec<(Reference,Observation)>,
    scene:&'static dyn SceneWitness,light:&'static dyn lighting::Provider)->Result<cal::FitReport,&'static str>{
    let _g=QUALIFY.lock().map_err(|_|"calibration lock poisoned")?;
    if SERVICES.get().is_some(){return Err("profile already installed")}
    let lens=rows.first().ok_or("no acknowledged reference")?.0.0.lenses[1];
    if rows.iter().any(|(r,o)|r.0!=o.pair || r.0.lenses!=[lens;2]){return Err("wrong reference/lens")}
    let path=sem.path;
    let obs:Vec<_>=rows.into_iter().map(|(_,o)|o).collect();
    let profile=cal::fit(sem,&obs,&collector::origin_checks(path))?;
    let report=profile.report();
    STORE.replace(profile)?;
    SERVICES.set(Services{path,lens,scene,light}).map_err(|_|"services already set")?;
    tracing::info!(target:"victory_gpu::streamline",frames=?report.frames,points=?report.points,
        holdout_rms_px=report.holdout_rms_px,"qualified native reference profile; not an SDK evaluation");
    Ok(report)
}
/// Passive preparation only. Never assert this frame uses the qualified scene/lens.
pub(super) fn stage_path(st:cam::Stamp,site:Option<[u8;32]>)->bool{
 SERVICES.get().is_some_and(|v|v.path.viewport==st.viewport && v.path.site.extent==[2560,1440] &&
 v.path.output==[3840,2160] && site.is_none_or(|h|h==v.path.site.taa) &&
 matches!(v.path.field,cal::FieldContract::NativeSelectedPixels{selection_proof} if selection_proof==crate::pipeline::host::SELECTED_MOTION_BLAKE3))
}
pub(super) fn view(st:cam::Stamp)->Option<LiveView>{
    let svc=SERVICES.get()?;
    let v=svc.scene.prospective(st)?;
    // This graphics route tags the selected RG32F sidecar, not the application's
    // RG16F source. A calibrated raw-vector profile must never authorize it.
    (v.stamp==st && v.path==svc.path && v.path.viewport==st.viewport && v.lens==svc.lens
     && matches!(v.path.field, cal::FieldContract::NativeSelectedPixels{selection_proof} if selection_proof==crate::pipeline::host::SELECTED_MOTION_BLAKE3)
     && v.valid.load(Ordering::Acquire)).then_some(v)
}
pub(super) fn admitted_site(st:cam::Stamp,site:Option<[u8;32]>)->bool{
    site.zip(view(st)).is_some_and(|(hash,v)|hash==v.path.site.taa)
}
/// This is an EXPECTED site from the current qualified view, not an observation
/// of the still-unrecorded TAA issue. The real dispatch must match it at issue.
pub(crate) fn graphics_expectation(frame:u64)->Option<(cam::Stamp,[u8;32])>{
    let st=super::stamp(frame)?;
    let path=if super::native_source::enabled(){super::native_source::prospective(st)?}else{view(st)?.path};
    if path.site.extent!=[2560,1440]||path.output!=[3840,2160]{return None}
    let g=AUX.lock().ok()?;let a=g.as_ref()?;
    (a.hash==path.site.taa && a.result.is_ok() && a.selected.is_ok()).then_some((st,path.site.taa))
}
impl cal::Source for Source{
    fn current_path(&self,st:cam::Stamp)->Option<Path>{Some(view(st)?.path)}
    fn current(&self,p:Pair)->Option<FrameFacts>{
        let st=p.stamps().1;let v=view(st)?;let f=SERVICES.get()?.scene.after_fill(p)?;
        (p.lenses==[v.lens;2] && f.current==st && f.path==v.path
         && Arc::ptr_eq(&v.valid,&f.live) && f.live.load(Ordering::Acquire)).then_some(f)
    }
    fn original(&self,p:Pair){
        let mut refs=REFS.lock().unwrap();if refs.len()>=256{refs.pop_front();}
        refs.push_back(Reference(p));
        drop(refs);
        static N:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
        let count=N.fetch_add(1,Ordering::Relaxed)+1;
        if count<=8 || count.is_multiple_of(256){
            let (prev,cur)=p.stamps();let (site,bind,fill,queue)=p.scope();
            tracing::info!(target:"victory_gpu::streamline",count,frame=cur.sequence,previous=prev.sequence,
                viewport=cur.viewport,epoch=cur.history_epoch,?site,bind,fill,queue,motion=?p.motion(),
                lens_bits=?p.lenses[1],profile=SERVICES.get().is_some(),
                "NTAA_BOOT_REFERENCE actual native pair acknowledged; not SDK evaluation");
        }
    }
}
impl lighting::Provider for Source{
    fn calibrated_for(&self,st:cam::Stamp)->bool{SERVICES.get().is_some_and(|v|v.light.calibrated_for(st))}
    fn prefix(&self,p:lighting::Prefix<'_>)->Result<(),String>{SERVICES.get().ok_or("no verified lighting authority")?.light.prefix(p)}
    fn measure(&self,r:lighting::Request<'_>)->Result<lighting::Measurement,String>{SERVICES.get().ok_or("no verified lighting authority")?.light.measure(r)}
}
// Hold COM references; identical addresses of recycled objects can never match.
struct Aux{#[cfg(feature="diagnostics")] tap:Option<Result<(ID3D12PipelineState,[u8;32]),String>>,native:ID3D12PipelineState,root:ID3D12RootSignature,hash:[u8;32],result:Result<ID3D12PipelineState,String>, selected:Result<(ID3D12PipelineState,[u8;32]),String>}
static AUX:Mutex<Option<Aux>>=Mutex::new(None);
fn same(a:&Aux,p:&HostPipeline)->bool{
    a.native==p.pso && a.root==p.root && matches!(p.stages.as_slice(),[s] if s.shader.full_hash==a.hash)
}
pub(super) fn warm_aux(p:&HostPipeline){
    let [s]=p.stages.as_slice() else{return};
    let mut guard=AUX.lock().unwrap();
    if guard.as_ref().is_some_and(|a|same(a,p)){return}
    let result=p.make_native_sr_aux_pso().map(|(pso,_)|pso);
    tracing::info!(target:"victory_gpu::streamline",available=result.is_ok(),reason=?result.as_ref().err(),
        "native reference auxiliary PSO capability; not a dispatch");
    let selected=p.make_selected_motion_pso();
    tracing::info!(target:"victory_gpu::streamline",available=selected.is_ok(),reason=?selected.as_ref().err(),
        "native selected-motion PSO capability; not recorded or submitted");
    #[cfg(feature="diagnostics")]
    let tap=(std::env::var("VICTORY_NATIVE_SELECTED_TAP").as_deref()==Ok("1")).then(||p.make_selected_tap_pso());
    *guard=Some(Aux{#[cfg(feature="diagnostics")] tap,selected,native:p.pso.clone(),root:p.root.clone(),hash:s.shader.full_hash,result});
}
pub(crate) fn known_aux(p:&HostPipeline)->Option<[u8;32]>{
    let guard=AUX.lock().ok()?;let a=guard.as_ref()?;
    (same(a,p) && a.result.is_ok() && a.selected.is_ok()).then_some(a.hash)
}
#[cfg(feature="diagnostics")]
pub(crate) fn tap_for_issue(p:&HostPipeline)->Result<(ID3D12PipelineState,[u8;32]),String>{
 let g=AUX.lock().map_err(|_|"tap: cache poisoned")?;
 g.as_ref().filter(|a|same(a,p)).and_then(|a|a.tap.as_ref()).ok_or("tap: missing exact native pipeline")?.clone()
}
pub(crate) fn selected_for_issue(p:&HostPipeline)->Result<(ID3D12PipelineState,[u8;32]),String>{
    AUX.lock().map_err(|_|"motion: cache poisoned")?.as_ref().filter(|a|same(a,p))
        .ok_or("motion: missing exact native PSO")?.selected.clone()
}
pub(crate) fn aux_for_issue(p:&HostPipeline)->Result<(ID3D12PipelineState,&victory_shader::emit::native_sr_aux::Variant),String>{
    let guard=AUX.lock().map_err(|_|"aux cache poisoned")?;
    let a=guard.as_ref().filter(|a|same(a,p)).ok_or("aux: current root/PSO not witnessed in reference mode")?;
    let [s]=p.stages.as_slice() else{return Err("aux: not compute".into())};
    let v=s.translated().native_sr_aux.as_ref().ok_or("aux: no variant")?.as_ref().map_err(Clone::clone)?;
    if v.container_blake3!=a.hash{return Err("aux: container changed".into())}
    Ok((a.result.clone()?,v))
}
