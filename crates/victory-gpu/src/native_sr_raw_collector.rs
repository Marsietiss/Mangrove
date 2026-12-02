//! Renderer-owned native reference collector. No ETW/log importer, external ids,
//! env calibration, readback dispatch, synthetic vectors, or implicit exposure.
use super::{cal,cam,Reference,LiveView,SceneWitness};
#[cfg(feature="diagnostics")]
use super::lighting;
use std::{collections::VecDeque,sync::{Arc,Mutex,atomic::{AtomicBool,Ordering}}};
use windows::{core::{Interface,IUnknown},Win32::Graphics::Direct3D12::*};
#[cfg(any(feature="diagnostics",test))]
#[path="native_df11_field_layout.rs"] pub(crate) mod field_layout;
#[path="native_motion_subgrid.rs"] pub(crate) mod subgrid;
#[path="native_image_anchor.rs"] mod image_anchor;
#[cfg(any(feature="diagnostics",test))]
#[path="native_static_landmarks.rs"] mod static_landmarks;
#[cfg(feature="diagnostics")]
#[path="native_object_control_points.rs"] mod object_points;
#[derive(Clone,Copy,PartialEq,Eq)] pub(crate) struct SitePos{pub queue:usize,pub fence:u64,pub index:usize,pub list:usize,pub seq:u64}
impl SitePos{
    fn earlier(self,b:Self)->bool{self.queue==b.queue && ((self.fence,self.index)<(b.fence,b.index)
        || (self.fence,self.index,self.list)==(b.fence,b.index,b.list) && self.seq<b.seq)}
}
#[derive(Clone)]struct Draw{pos:SitePos,rt:ID3D12Resource,serial:u64,id:[u8;32],ps:[u8;32]}
#[derive(Clone)]struct Read{pos:SitePos,rt:ID3D12Resource,slot:u32}
struct Ack{#[cfg(feature="diagnostics")] path:Option<cal::Path>,r:Reference,q:ID3D12CommandQueue,pos:SitePos,list:ID3D12CommandList}
/// Acknowledges one submitted native camera and displayed base only.
/// Not a calibration Pair, permission for an SDK call, or evidence for N-2.
struct ImageAck{stamp:cam::Stamp,identity:(cam::MotionId,u64,u64,cal::Site),pos:SitePos,list:ID3D12CommandList,
    #[cfg(feature="diagnostics")] trial:Option<cam::OriginTrial>}
#[cfg(any(feature="diagnostics",test))]
pub(crate) struct Pixel{pub xy:[u32;2],pub bits:[u16;2]}
/// Never reinterpret raw half floats as the selected field. These bits come from
/// a separate CopyTextureRegion of the sidecar's dedicated RG32F output.
pub(crate) struct SelectedPixels{
    #[cfg(feature="diagnostics")] pub tap_expected:bool,
    pub taps:Vec<([u32;2],[u32;2])>,
    #[cfg(feature="diagnostics")] pub resource:ID3D12Resource,
    pub bind:u64,pub motion:cam::MotionId,
    #[cfg(feature="diagnostics")] pub grid:Option<field_layout::Grid>,
    pub digest:[u8;32],pub samples:Vec<([u32;2],[u32;2])>,
}
impl SelectedPixels {
    fn at(&self,xy:[u32;2])->Option<[f32;2]>{
        selected_at(&self.samples,xy)
    }
}
fn selected_at(samples:&[([u32;2],[u32;2])],xy:[u32;2])->Option<[f32;2]>{
    let mut rows=samples.iter().filter(|(p,_)|*p==xy);
    let value=rows.next()?.1.map(f32::from_bits);
    (rows.next().is_none() && value.iter().all(|v|v.is_finite())).then_some(value)
}
/// Compare against independently tracked depth in input pixels. This is not a
/// fit and does not authorize Streamline: neither sign nor scale is tuned here.
fn selected_errors(mv:[f32;2],depth:[f64;2],raster:[[f64;2];2])->Option<[f64;2]>{
    if !mv.iter().all(|v|v.is_finite()) || !depth.iter().chain(raster.iter().flatten()).all(|v|v.is_finite()){return None}
    let e=std::array::from_fn::<_,2,_>(|a|f64::from(mv[a])-depth[a]);
    Some([e[0].hypot(e[1]),(e[0]+raster[0][0]-raster[1][0]).hypot(e[1]+raster[0][1]-raster[1][1])])
}
/// Identity of one actual mapped, GPU-completed observer copy. Only scalar identities,
/// not live COM resources or bitmaps, cross to the registration worker.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) struct ImageSite{pub frame:u64,pub token:u64,pub seq:u64,pub list:usize,pub queue:usize,
    pub fence:u64,pub color:usize,pub velocity:usize,pub slot:u32,pub extent:[u32;2]}
impl ImageSite{
    fn valid(self)->bool{self.frame!=0 && self.token!=0 && self.seq!=0 && self.list!=0 &&
        self.queue!=0 && self.fence!=0 && self.color!=0 && self.velocity!=0 && self.color!=self.velocity &&
        !self.extent.contains(&0)}
    fn follows(self,previous:Self)->bool{previous.valid() && self.valid() &&
        previous.frame.checked_add(1)==Some(self.frame) && previous.extent==self.extent &&
        previous.queue==self.queue && previous.fence<self.fence}
}
#[derive(Clone,Copy)]
pub(crate) struct ImageTrack{pub texel:[u32;2],pub previous_minus_current:[f64;2],
    #[cfg(feature="diagnostics")] pub ncc:[f64;2]}
#[cfg(feature="diagnostics")]
#[derive(Clone,Copy)]
pub(crate) struct DepthTrack{pub texel:[u32;2],pub color_delta:[f64;2],pub current_depth:f32,
    pub previous_depth_2x2:[f32;4],pub previous_fraction:[f64;2],pub holdout:bool}
#[cfg(feature="diagnostics")]
pub(crate) struct Donor{pub parent:usize,pub sub:usize,pub holdout:bool,pub dest:[u32;2],pub source:[u32;2],
 pub color:ImageTrack,pub depth:Option<ImageTrack>,pub selected:[f32;2],pub cur:f32,pub prior:[f32;4],pub fraction:[f64;2]}
struct Optical{
    #[cfg(feature="diagnostics")] donors:Vec<Donor>,
    previous:ImageSite,current:ImageSite,points:Vec<ImageTrack>,geometry:Vec<ImageTrack>,
    sub_color:Vec<ImageTrack>,sub_depth:Vec<ImageTrack>,
    #[cfg(feature="diagnostics")] depth_inputs:Vec<DepthTrack>,
    #[cfg(feature="diagnostics")] static_seed:Option<StaticSeed>}
#[cfg(feature="diagnostics")]
struct StaticSeed{trace:[u8;32],points:Vec<([u32;2],[f32;2],[f32;2])>}
// Keep only scalar calibration rows once the completed textures were sampled.
// Holding a queue prevents COM pointer reuse without pinning any frame textures.
#[cfg(feature="diagnostics")]
struct SavedFieldControl {
    path:Option<cal::Path>,
    r:Reference,queue:ID3D12CommandQueue,writer:[u8;32],goal:u64,done:u64,
    sampling:[[f32;2];2],trace:[u8;32],split:cal::Clip,points:Vec<cal::Point>,kind:cal::Control,layout:Option<[u8;32]>,
}
#[cfg(feature="diagnostics")]
#[path="native_pending_motion.rs"] mod pending_motion;
#[cfg(feature="diagnostics")] static FIELD_CONTROLS:pending_motion::MotionBank=pending_motion::MotionBank::new();
#[cfg(feature="diagnostics")]
static ORIGIN_CHECKS:Mutex<Vec<(ID3D12CommandQueue,cal::Path,cal::OriginRow)>>=Mutex::new(Vec::new());
pub(super) fn origin_checks(_path:cal::Path)->Vec<cal::OriginRow>{
    #[cfg(feature="diagnostics")]
    if let Ok(rows)=ORIGIN_CHECKS.lock(){return rows.iter().filter(|(_,p,_)|*p==_path).map(|(_,_,row)|*row).collect()}
    Vec::new()
}
#[cfg(feature="diagnostics")]
fn save_camera_control(f:&Frame,seed:&StaticSeed)->Option<()>{
    let a=f.ack.as_ref()?;let pair=a.r.pair();let (old,now)=pair.stamps();let px=f.pixels.as_ref()?;
    if pair.fixed_pose || seed.trace==[0;32] || !(3..=64).contains(&seed.points.len()){return None}
    let writer=selected_writer(f)?;
    let held=crate::draw::native_trace::control_holdout(old.sequence,now.sequence)?;
    let sampling=pair.projected_sample_px?;let s=px.selected.as_ref()?;
    let points:Vec<_>=seed.points.iter().map(|&(texel,current_unjittered,previous_unjittered)|
        Some(cal::Point{raw_rg:s.at(texel)?,current_unjittered,previous_unjittered})).collect::<Option<_>>()?;
    let count=points.len();
    FIELD_CONTROLS.retain(SavedFieldControl{path:a.path,layout:layout_sample(px,s),kind:cal::Control::StaticSceneMovingCamera,r:a.r,queue:a.q.clone(),writer,goal:px.goal,done:px.done,sampling,trace:seed.trace,
        split:if held{cal::Clip::Holdout}else{cal::Clip::Train},points})?;
    tracing::info!(target:"victory_gpu::native_taa",frame=now.sequence,clip=old.sequence,held,points=count,
        signal=px.goal,completed=px.done,"NTSELECT_CAMERA_ROW retaining fenced scalar camera-control row for the fitter");
    Some(())
}
/// Only the geometry join calls this, after visible surface / independently
/// moving triangle checks. Keep all eligible selected samples including bad fits.
/// Releases all textures after collection, retaining only scalar rows and queue.
#[cfg(feature="diagnostics")]
fn save_object_control(f:&Frame,trace:[u8;32],rows:&[([u32;2],[f64;2])])->Option<()>{
    if !(3..=64).contains(&rows.len()) || trace==[0;32] || f.bad{return None}
    let a=f.ack.as_ref()?;let pair=a.r.pair();let (old,now)=pair.stamps();
    let o=f.optical.as_ref()?;let px=f.pixels.as_ref()?;let s=px.selected.as_ref()?;
    if !pair.fixed_pose || now.sequence!=o.current.frame || old.sequence!=o.previous.frame ||
       !o.current.follows(o.previous) || px.site!=o.current{return None}
    let writer=selected_writer(f)?;
    let held=crate::draw::native_trace::control_holdout(old.sequence,now.sequence)?;
    let sampling=pair.projected_sample_px?;let mut seen=std::collections::HashSet::new();
    let points:Vec<_>=rows.iter().map(|&(xy,delta)|{
        if !seen.insert(xy)||(s.tap_expected && pan::unique_source(&s.taps,xy)!=Some(xy)){return None}
        let (current_unjittered,previous_unjittered)=object_points::positions(xy,delta,pair.raster_displacements(),o.current.extent)?;
        Some(cal::Point{raw_rg:s.at(xy)?,current_unjittered,previous_unjittered})
    }).collect::<Option<_>>()?;
    let count=points.len();
    FIELD_CONTROLS.retain(SavedFieldControl{path:a.path,layout:layout_sample(px,s),r:a.r,queue:a.q.clone(),writer,goal:px.goal,done:px.done,sampling,trace,points,
        kind:cal::Control::MovingObjectFixedCamera,split:if held{cal::Clip::Holdout}else{cal::Clip::Train}})?;
    tracing::info!(target:"victory_gpu::native_taa",frame=now.sequence,clip=old.sequence,held,points=count,signal=px.goal,completed=px.done,
        "NTSELECT_OBJECT_ROW retaining fenced independently tracked mesh control; not an SDK evaluation");
    Some(())
}
struct Pixels{site:ImageSite,list:ID3D12CommandList,rt:ID3D12Resource,q:usize,goal:u64,done:u64,slot:u32,
    #[cfg(feature="diagnostics")] v:Vec<Pixel>,selected:Option<SelectedPixels>}
#[cfg(feature="diagnostics")]
#[path="native_pan_search.rs"]pub(crate) mod pan;
struct Frame{#[cfg(feature="diagnostics")] pan:pan::Pending,f:u64,w:Vec<Draw>,src:[Option<Read>;2],ack:Option<Ack>,image_ack:Option<ImageAck>,pixels:Option<Pixels>,optical:Option<Optical>,announced:bool,bad:bool,
    #[cfg(feature="diagnostics")] origin_reported:bool}
/// Diagnostic only. Projection is from the physically joined camera pair and copied depth,
/// not the selected vector; color is an independent correspondence/occlusion guard.
#[cfg(feature="diagnostics")]
fn donor_bound(d:&Donor,s:&SelectedPixels,extent:[u32;2])->bool{
 if d.parent>=subgrid::TILES||d.sub>=subgrid::OFFSETS.len()||!s.tap_expected{return false}
 let ix=d.parent*subgrid::OFFSETS.len()+d.sub;
 let prev=d.color.previous_minus_current;
 subgrid::holdout(ix)==d.holdout && s.samples.get(ix).is_some_and(|x|x.0==d.dest) &&
 (0..2).all(|i|d.source[i]<extent[i] && d.dest[i]<extent[i] && d.dest[i].abs_diff(d.source[i])<=1 &&
     d.fraction[i].is_finite() && (0.0..1.).contains(&d.fraction[i]) &&
     (d.fraction[i]-(prev[i]-prev[i].floor())).abs()<1e-7) &&
 pan::unique_source(&s.taps,d.dest)==Some(d.source) && s.at(d.dest).map(|v|v.map(f32::to_bits))==Some(d.selected.map(f32::to_bits)) &&
 d.color.texel==d.source &&
 d.color.ncc.into_iter().all(|v|v.is_finite()&&v>=0.93) &&
 prev.into_iter().all(|v|v.is_finite()&&v.abs()<8.) &&
 d.depth.is_none_or(|z|z.texel==d.source && z.ncc.iter().all(|x|x.is_finite() && *x>=0.93) &&
      z.previous_minus_current.iter().all(|x|x.is_finite() && x.abs()<8.) &&
      (prev[0]-z.previous_minus_current[0]).hypot(prev[1]-z.previous_minus_current[1])<=0.55) &&
 [d.cur].into_iter().chain(d.prior).all(|v|v.is_finite()&&v>0.&&v<1.)
}
#[cfg(any(feature="diagnostics",test))]
fn donor_landmarks(fixed:bool,phase:[[f64;2];2],v:&mut [(usize,[u32;2],[u32;2],[f64;2])])
 ->Option<(Vec<([u32;2],[f32;2],[f32;2])>,Vec<[u32;2]>)>{
 // Collapse duplicate coverage deterministically, never by error against the vector.
 v.sort_by_key(|r|(r.0,r.1,r.2));
 let grid=static_landmarks::landmarks(fixed,phase,v.iter().map(|r|(r.0,r.1,r.3)).collect())?;
 let mut result=Vec::new();let mut src=Vec::new();
 for (xy,now,old) in grid{
   let mut it=v.iter().filter(|r|r.1==xy);let first=it.next()?;
   if it.any(|r|r.0!=first.0||r.3!=first.3){return None}
   if result.iter().any(|r:&([u32;2],[f32;2],[f32;2])|r.0==first.2){return None}
   result.push((first.2,now,old));src.push(xy);
 }
 Some((result,src))
}
#[cfg(any(feature="diagnostics",test))]
fn static_site(src:Option<[u32;2]>,xy:[u32;2],prediction:[f64;2],optical:[f64;2])->Result<(),usize>{
    if src!=Some(xy){return Err(0)}
    if !(0..2).all(|i|prediction[i].is_finite() && optical[i].is_finite() &&
           prediction[i].floor()==optical[i].floor()){return Err(1)}
    Ok(())
}
#[cfg(test)]mod r14aj_tests{
    use super::*;
    #[test]fn r14aj_sampled_coordinate_is_destination_but_camera_geometry_is_donor(){
 let mut rows=[(0,[19,20],[20,20],[2.,0.]),(1,[39,20],[40,20],[2.,0.]),(2,[19,60],[20,60],[2.,0.])];
 let (p,s)=donor_landmarks(false,[[0.;2];2],&mut rows).unwrap();
 assert_eq!(s[0],[19,20]);assert_eq!(p[0],([20,20],[19.5,20.5],[21.5,20.5]));
 assert!(donor_landmarks(true,[[0.;2];2],&mut rows).is_none());
 }
 #[test]fn r14aj_other_pixel_or_wrong_previous_depth_cell_never_votes(){
        let xy=[12,25];let p=[-0.01,0.8];let o=[-0.6,0.3];
        assert_eq!(static_site(Some(xy),xy,p,o),Ok(()));
        assert_eq!(static_site(None,xy,p,o),Err(0));
        assert_eq!(static_site(Some([13,25]),xy,p,o),Err(0));
        assert_eq!(static_site(Some(xy),xy,[0.01,0.8],o),Err(1));
        assert_eq!(static_site(Some(xy),xy,[f64::NAN,0.8],o),Err(1));
    }
}
#[cfg(feature="diagnostics")]
fn static_report(frame:u64,pair:&cal::Pair,selected:&SelectedPixels,o:&Optical,shift:[[f64;2];2])->Option<StaticSeed>{
    let mut rows=Vec::new();
    for holdout in [false,true]{
        let (mut candidates,mut points,mut parents,mut axis)=(0,0,0u64,[0usize;2]);let mut sum=[0.;2];let mut excluded=[0usize;4];
        for d in o.depth_inputs.iter().filter(|d|d.holdout==holdout){
            candidates+=1;
            let Some(predicted)=pair.static_surface_delta(d.texel,d.current_depth,d.color_delta,d.previous_depth_2x2)else{continue};
            // The four copied previous depths bracket the optical coordinate.
            // Never use them as occlusion evidence for a different projected cell.
            // Establish identity without consulting the value under test. A dilated
            // neighbour is legitimate DLSS input, but not independent evidence about this surface.
            let src=selected.tap_expected.then(||pan::unique_source(&selected.taps,d.texel)).flatten();
            if let Err(reason)=static_site(src,d.texel,predicted,d.color_delta){excluded[reason]+=1;continue}
            let mut lookup=selected.samples.iter().enumerate().filter(|(_,r)|r.0==d.texel);
            let Some((i,(_,bits)))=lookup.next()else{excluded[2]+=1;continue};
            if lookup.next().is_some(){excluded[2]+=1;continue}
            rows.push((i/subgrid::OFFSETS.len(),d.texel,predicted));
            let Some(err)=selected_errors(bits.map(f32::from_bits),predicted,shift)else{excluded[3]+=1;continue};
            parents|=1u64<<(i/subgrid::OFFSETS.len());points+=1;
            for a in 0..2{sum[a]+=err[a]*err[a];axis[a]+=usize::from((predicted[a]-shift[0][a]+shift[1][a]).abs()>=0.8)}
        }
        let rms=|v:f64|(points>0).then(||(v/points as f64).sqrt());
        tracing::info!(target:"victory_gpu::native_taa",frame,holdout,candidates,points,parent_tiles=parents.count_ones(),axis_motion=?axis,
            jitter_included_rmse_px=?rms(sum[0]),jitter_removed_rmse_px=?rms(sum[1]),
            source_or_tap_missing=excluded[0],wrong_prior_depth_cell=excluded[1],unavailable_or_duplicate=excluded[2],nonfinite=excluded[3],
            same_pixel_contract=2,"NTSELECT_STATIC_ERROR matched selected source and independently covered prior depth cell; not object identity or SDK evaluation");
    }
    // Retain independent points, not a fitted model or an SDK admission decision.
    let mut verified:Vec<_>=rows.into_iter().map(|(tile,xy,v)|(tile,xy,xy,v)).collect();
    let mut rms=[[0f64;2];2];let mut n=[0usize;2];let mut parents=std::collections::HashSet::new();
    for d in &o.donors{
        if !donor_bound(d,selected,o.current.extent) || !parents.insert(d.parent){continue}
        let projection=pair.static_surface_delta(d.source,d.cur,d.color.previous_minus_current,d.prior);
        let eligible=projection.is_some_and(|v|static_site(Some(d.source),d.source,v,d.color.previous_minus_current).is_ok());
        tracing::info!(target:"victory_gpu::native_taa",frame,previous=o.previous.frame,signals=?[o.previous.fence,o.current.fence],
            parent=d.parent,holdout=d.holdout,dest=?d.dest,source=?d.source,independent_depth_track=d.depth.is_some(),
            fixed_pose=pair.fixed_pose,projected= ?projection,accepted=eligible,selected=?d.selected,raster=?shift,
            "NTSELECT_DONOR_DEPTH original camera vs donor color and all four raw prior depths; not moving-object evidence");
        let Some(v)=projection.filter(|_|eligible)else{continue};
        let Some(errors)=selected_errors(d.selected,v,shift)else{continue};
        let k=usize::from(d.holdout);n[k]+=1;for i in 0..2{rms[k][i]+=errors[i]*errors[i];}
        verified.push((d.parent,d.source,d.dest,v));
    }
    if !o.donors.is_empty(){tracing::info!(target:"victory_gpu::native_taa",frame,matched=?n,
        squared_error_included_removed=?rms,"NTSELECT_DONOR_CONTROL exact donor and prior-depth footprint; not SDK admission");}
    let (points,sources)=donor_landmarks(pair.fixed_pose,shift,&mut verified)?;

    let mut proof=blake3::Hasher::new();proof.update(b"mangrove/physical-static-projection/v1");
    for s in [o.previous,o.current] {
        for n in [s.frame,s.token,s.seq,s.fence,s.color as u64,s.queue as u64,s.list as u64]{proof.update(&n.to_le_bytes());}
    }
    for (p,source) in points.iter().zip(sources) {for x in source{proof.update(&x.to_le_bytes());}for x in p.0{proof.update(&x.to_le_bytes());}
        for x in p.1.into_iter().chain(p.2){proof.update(&x.to_bits().to_le_bytes());}}
    Some(StaticSeed{trace:*proof.finalize().as_bytes(),points})
}
static FRAMES:Mutex<VecDeque<Frame>>=Mutex::new(VecDeque::new());
#[cfg(feature="diagnostics")]
fn object_controls(g:&VecDeque<Frame>,k:usize){
 use crate::draw::object_motion;
 if !object_motion::on()||!optically_joined(g,k,true){return}
 let f=&g[k];let Some(o)=f.optical.as_ref()else{return};let Some(ack)=f.ack.as_ref()else{return};
 let pair=ack.r.pair();if !pair.fixed_pose{return}let phase=pair.raster_displacements();
 let mut rows=Vec::new();let mut trace=blake3::Hasher::new();trace.update(b"mangrove/visible-moving-primitives/v1");
 for d in &o.depth_inputs{let strict=object_motion::joined(o.previous,o.current,d.texel,(d.current_depth,&d.previous_depth_2x2),pair.mesh_basis());
  if object_motion::precopy_on(){
   // depth_inputs are derived directly from the unique bidirectional color match, never velocity.
   object_motion::precopy_compare(o.previous,o.current,d.texel,(d.current_depth,d.previous_depth_2x2),
    d.color_delta,d.holdout,phase,o.depth_inputs.len(),||{
      let Some(px)=f.pixels.as_ref()else{return(0,None)};
      if px.site!=o.current||px.goal==0||px.done<px.goal||px.done==u64::MAX{return(0,None)}
      let Some(s)=px.selected.as_ref()else{return(0,None)};
      let mut at=s.samples.iter().filter(|p|p.0==d.texel);
      let Some((_,bits))=at.next()else{return(0,None)};
      if at.next().is_some(){return(2,None)}(1,Some(bits.map(f32::from_bits)))
    });
  }
  let Some(w)=strict else{continue};
  let z_ok=|a:f64,b:f32|b.is_finite()&&a.is_finite()&&a>0.&&a<1.&&b>0.&&b<1. && (a-f64::from(b)).abs()<=a.abs().min(f64::from(b).abs())*0.005;
  if !z_ok(w.depth[0],d.current_depth)||!d.previous_depth_2x2.iter().all(|v|z_ok(w.depth[1],*v))||
    !(0..2).all(|i|w.delta[i].floor()==d.color_delta[i].floor())||
    (w.delta[0]-d.color_delta[0]).hypot(w.delta[1]-d.color_delta[1])>0.55||
    (w.delta[0]-phase[0][0]+phase[1][0]).hypot(w.delta[1]-phase[0][1]+phase[1][1])<1.5{continue}
  if rows.iter().any(|(xy,_)|*xy==d.texel){continue}rows.push((d.texel,w.delta));trace.update(&w.trace);
 }
 if !rows.is_empty(){let digest=*trace.finalize().as_bytes();let _=save_object_control(f,digest,&rows);}
}
#[cfg(feature="diagnostics")]
pub(crate) fn object_refresh(){if !crate::draw::object_motion::on(){return}
if let Ok(g)=FRAMES.lock(){for k in 0..g.len(){object_controls(&g,k)}} FIELD_CONTROLS.after_frame_unlock();}
fn access(f:u64,create:bool,fun:impl FnOnce(&mut Frame)){
    if f==0{return} let Ok(mut g)=FRAMES.lock()else{return};
    let i=match g.iter().position(|r|r.f==f){Some(i)=>i,None if create && g.len()<16=>{
        g.push_back(Frame{#[cfg(feature="diagnostics")] pan:Default::default(),f,w:Vec::new(),src:[None,None],ack:None,image_ack:None,pixels:None,optical:None,announced:false,bad:false,
             #[cfg(feature="diagnostics")] origin_reported:false});g.len()-1},_=>return};
    fun(&mut g[i]);
    #[cfg(feature="diagnostics")] if pan::on(){pan::refresh(&mut g);}
    #[cfg(feature="diagnostics")]
    for k in 0..g.len(){if !g[k].origin_reported && origin_report(&g,k).is_some(){g[k].origin_reported=true;}}
    // Either the earlier camera acknowledgement or the optical worker may arrive last.
    for k in 0..g.len(){if g[k].announced{continue}let selected_pair=optically_joined(&g,k,true);
      if selected_pair || optically_joined(&g,k,false) {
        let frame=&g[k];let pair=frame.ack.as_ref().unwrap().r.pair();let o=frame.optical.as_ref().unwrap();
        let shift=pair.raster_displacements();
        // Off-center samples are diagnostic observations of this selected publication only.
        let sc=if selected_pair{o.sub_color.as_slice()}else{&[]};let sz=if selected_pair{o.sub_depth.as_slice()}else{&[]};
        let max_relative_px=o.points.iter().chain(sc).map(|t|{
            let [dx,dy]=std::array::from_fn(|a|t.previous_minus_current[a]-(shift[0][a]-shift[1][a]));
            dx.hypot(dy)
        }).fold(0.0f64,f64::max);
        tracing::info!(target:"victory_gpu::native_taa",frame=frame.f,previous=o.previous.frame,
          previous_signal=o.previous.fence,current_signal=o.current.fence,points=o.points.len()+sc.len(),center_points=o.points.len(),
          selected_pair,fixed_pose=pair.fixed_pose,max_unjittered_image_displacement_px=max_relative_px,
          "NTRAW_IMAGE_JOIN acknowledged camera + completed pair; tracks are image displacements, not object IDs");
        #[cfg(feature="diagnostics")]
        let static_seed=if selected_pair{frame.pixels.as_ref().and_then(|p|p.selected.as_ref())
            .and_then(|s|static_report(frame.f,&pair,s,o,shift))}else{None};
        if !o.geometry.is_empty() || !sz.is_empty(){
          let mut joint=0usize;let mut displaced=0usize;
          let mut counts=[0usize;2];let mut sum=[[0.;2];2];let mut axis_motion=[[0usize;2];2];
          for (z,img) in agreeing_geometry(o).chain(agreeing_tracks(sz,sc)){
            if let Some(s)=frame.pixels.as_ref().and_then(|p|p.selected.as_ref())
              && let Some((_,q))=s.taps.iter().find(|(xy,_)|*xy==z.texel) {
                // Locate the comparison independently. We never choose the best-fitting neighbor, or use
                // the numeric selected vector to determine where the native shader sampled.
                let mut physical=agreeing_geometry(o).chain(agreeing_tracks(sz,sc)).filter(|(d,_)|d.texel==*q);
                let a=physical.next();let unique=physical.next().is_none();let field=s.at(z.texel);
                let at_source=a.filter(|_|unique).and_then(|(zz,_)|selected_errors(field?,zz.previous_minus_current,shift));
                tracing::info!(target:"victory_gpu::native_taa",frame=frame.f,texel=?z.texel,actual_tap=?q,center=q==&z.texel,?at_source,"NTTAP_MATCH independent reference at actual source if present; no calibration");
            }
            joint+=1;let v=std::array::from_fn::<_,2,_>(|a|z.previous_minus_current[a]-(shift[0][a]-shift[1][a]));
            let travel=v[0].hypot(v[1]); if travel>=0.8{displaced+=1;}
            if selected_pair && let Some(s)=frame.pixels.as_ref().and_then(|p|p.selected.as_ref())
              && let Some(mv)=s.at(z.texel) && let Some(index)=s.samples.iter().position(|p|p.0==z.texel)
              && let Some(err)=selected_errors(mv,z.previous_minus_current,shift){
                // Same predeclared split as the observer; never split by match quality.
                let set=usize::from(subgrid::holdout(index));counts[set]+=1;
                for a in 0..2{sum[set][a]+=err[a]*err[a];axis_motion[set][a]+=usize::from(v[a].abs()>=0.8);}
            }
            tracing::info!(target:"victory_gpu::native_taa",frame=frame.f,previous=o.previous.frame,
                texel=?z.texel,color_delta=?img.previous_minus_current,depth_delta=?z.previous_minus_current,
                unjittered_depth_travel_px=travel,"NTGEOM_POINT same submitted color+depth correspondence (not object ID)");
          }
          tracing::info!(target:"victory_gpu::native_taa",frame=frame.f,previous=o.previous.frame,
              prior_signal=o.previous.fence,signal=o.current.fence,fixed_pose=pair.fixed_pose,
              depth_matches=o.geometry.len()+sz.len(),center_depth_matches=o.geometry.len(),color_depth_joint=joint,nontrivial=displaced,
              "NTGEOM_JOIN physical depth + image + acknowledged camera; no calibration issued");
          for (set,&n) in counts.iter().enumerate().filter(|(_,n)|**n>0){
            tracing::info!(target:"victory_gpu::native_taa",frame=frame.f,holdout=set==1,points=n,axis_motion=?axis_motion[set],
              jitter_included_rmse_px=(sum[set][0]/n as f64).sqrt(),jitter_removed_rmse_px=(sum[set][1]/n as f64).sqrt(),
              "NTSELECT_GEOM_ERROR fenced selected motion versus independent color/depth tracks; not an SDK evaluation");
          }
        }
        #[cfg(feature="diagnostics")]
        if let Some(seed)=static_seed{
            let _=save_camera_control(&g[k],&seed);
            tracing::info!(target:"victory_gpu::native_taa",frame=g[k].f,parents=seed.points.len(),
                "NTSELECT_STATIC_CONTROL retained independent moving-camera landmarks; not SDK admission");
            g[k].optical.as_mut().unwrap().static_seed=Some(seed);
        }
        #[cfg(feature="diagnostics")]
        if selected_pair{object_controls(&g,k);}
        g[k].announced=true;
    }}
    if joined(&g[i]).is_some(){tracing::info!(target:"victory_gpu::native_taa",frame=f,"NTRAW_COLLECT joined actual readback, submitted writer/bind and acknowledged original; independent control still required");}
    drop(g);
    #[cfg(feature="diagnostics")] FIELD_CONTROLS.after_frame_unlock();
}
#[cfg(feature="diagnostics")]
pub(crate) fn draw(f:u64,pos:SitePos,rt:&ID3D12Resource,serial:u64,id:[u8;32],ps:[u8;32]){
    access(f,true,|r|{if r.w.len()>=64 || serial==0{r.bad=true}else{r.w.push(Draw{pos,rt:rt.clone(),serial,id,ps})}});
}
#[cfg(feature="diagnostics")]
pub(crate) fn source(f:u64,idx:usize,pos:SitePos,rt:&ID3D12Resource,slot:u32){
    if idx>1{return}access(f,true,|r|{if r.src[idx].replace(Read{pos,rt:rt.clone(),slot}).is_some(){r.bad=true}});
}
#[cfg(feature="diagnostics")]
pub(crate) fn original_image(stamp:cam::Stamp,identity:(cam::MotionId,u64,u64,cal::Site),trial:Option<cam::OriginTrial>,q:&ID3D12CommandQueue,
    fence:u64,index:usize,l:&ID3D12GraphicsCommandList){
    let Ok(list)=l.cast::<ID3D12CommandList>()else{return};
    if fence==0 || identity.0.copy==0 || identity.0.generation==0 || identity.1==0 || identity.2==0{return}
    let pos=SitePos{queue:q.as_raw() as usize,fence,index,list:list.as_raw() as usize,seq:0};
    access(stamp.sequence,true,|r|{if r.image_ack.replace(ImageAck{stamp,identity,pos,list,trial}).is_some(){r.bad=true}});
}
#[cfg(feature="diagnostics")]
fn origin_report(frames:&VecDeque<Frame>,k:usize)->Option<()>{
    let f=&frames[k];let o=f.optical.as_ref()?;let a=image_ack_at(f,o.current)?;let trial=a.trial.as_ref()?;
    let old=frames.iter().find(|v|v.f==o.previous.frame)?;let b=image_ack_at(old,o.previous)?;
    let stamp=|v:cam::Stamp|(v.viewport,v.history_epoch,v.sequence);
    if !o.current.follows(o.previous) || !image_anchor::contiguous(stamp(b.stamp),stamp(trial.previous),stamp(a.stamp),o.previous.frame,o.current.frame)
        || a.identity.3!=b.identity.3{return None}
    // Both original snapshots must also refer to the actual, fenced selected
    // publications. The selected *values* are never used to choose or score a model.
    for (frame,anchor) in [(f,a),(old,b)]{
        let s=frame.pixels.as_ref()?.selected.as_ref()?;
        if !same_selected_publication((anchor.identity.1,anchor.identity.0),(s.bind,s.motion),s.digest){return None}
    }
    // Preselect one site per parent by texel coordinate, not error, velocity,
    // or which model wins. Keep contradictory comparisons even if no static
    // seed is found later. Both models must see exactly the same footprint.
    let p=physical_image_reference(f,o.current)?;let ack=f.ack.as_ref()?;
    let samples=&f.pixels.as_ref()?.selected.as_ref()?.samples;
    let mut sites=std::collections::BTreeMap::new();
    for d in &o.depth_inputs{
        let idx=samples.iter().position(|s|s.0==d.texel)?;
        let old=sites.entry(idx/subgrid::OFFSETS.len()).or_insert(d);
        if d.texel<old.texel{*old=d}
    }
    let mut check=cal::OriginCheck{anchor:trial.anchor,direction:trial.direction,parents:0,spatial_holdout:0,separated:0,err2:[0.;2],spread2:0.};
    for (_,d) in sites{
        let Some(v)=trial.models.predictions(o.current.extent,d.texel,d.current_depth,d.previous_depth_2x2)else{continue};
        check.parents+=1;check.spatial_holdout+=usize::from(d.holdout);
        for i in 0..2{check.err2[i]+=(v[i][0]-d.color_delta[0]).powi(2)+(v[i][1]-d.color_delta[1]).powi(2);}
        let s=(v[0][0]-v[1][0]).hypot(v[0][1]-v[1][1]);
        check.spread2+=s*s;check.separated+=usize::from(s>=0.8);
    }
    if let Some(held)=crate::draw::native_trace::control_holdout(old.f,f.f) && let Ok(mut rows)=ORIGIN_CHECKS.lock() && let Some(path)=ack.path && rows.len()<64{
        rows.push((ack.q.clone(),path,cal::OriginRow{pair:p,split:if held{cal::Clip::Holdout}else{cal::Clip::Train},check}));
    }
    for held in [false,true]{
        let mut n=0u32;let mut sum=[0.;2];let mut separation=0.;let mut separated=0;
        for d in o.depth_inputs.iter().filter(|d|d.holdout==held){
            let Some(v)=trial.models.predictions(o.current.extent,d.texel,d.current_depth,d.previous_depth_2x2)else{continue};
            n+=1;for i in 0..2{sum[i]+=(v[i][0]-d.color_delta[0]).powi(2)+(v[i][1]-d.color_delta[1]).powi(2);}
            let s=(v[0][0]-v[1][0]).hypot(v[0][1]-v[1][1]);separation+=s*s;separated+=usize::from(s>=0.8);
        }
        let rms=|s:f64|(n!=0).then(||(s/f64::from(n)).sqrt());
        tracing::info!(target:"victory_gpu::native_taa",frame=f.f,previous=old.f,holdout=held,points=n,separated,
          embedded_rmse_px=?rms(sum[0]),rebased_rmse_px=?rms(sum[1]),prediction_separation_px=?rms(separation),
          "NTAA_ORIGIN_GEOMETRY competing camera models vs same fenced color/depth sites; no camera pair or SDK authorization");
    }Some(())
}
fn image_ack_at(f:&Frame,site:ImageSite)->Option<&ImageAck>{
    let a=f.image_ack.as_ref()?;let p=f.pixels.as_ref()?;let src=f.src[0].as_ref()?;
    let (m,_,_,s)=a.identity;
    (!f.bad && f.f==site.frame && a.stamp.sequence==site.frame && p.site==site && p.list==a.list &&
        p.rt==src.rt && src.slot==m.slot && p.slot==m.slot && site.extent==s.extent &&
        (a.pos.queue,a.pos.fence,a.pos.list)==(site.queue,site.fence,site.list) &&
        (src.pos.queue,src.pos.fence,src.pos.index,src.pos.list)==(a.pos.queue,a.pos.fence,a.pos.index,a.pos.list) &&
        p.q==site.queue && p.goal==site.fence && p.done>=p.goal && p.done!=u64::MAX).then_some(a)
}
pub(crate) fn reference(p:cal::Pair,q:&ID3D12CommandQueue,f:u64,i:usize,l:&ID3D12GraphicsCommandList,#[cfg(feature="diagnostics")] observed:Option<cal::Path>){
    let Ok(list)=l.cast::<ID3D12CommandList>()else{return};
    if q.cast::<IUnknown>().ok().map(|x|x.as_raw() as usize)!=Some(p.scope().3){return}
    access(p.stamps().1.sequence,false,|r|{
        let pos=SitePos{queue:q.as_raw() as usize,fence:f,index:i,list:list.as_raw() as usize,seq:0};
        if r.ack.replace(Ack{#[cfg(feature="diagnostics")] path:observed.filter(|x|x.site==p.scope().0 && x.viewport==p.stamps().1.viewport),r:Reference(p),q:q.clone(),pos,list}).is_some(){r.bad=true}
        tracing::info!(target:"victory_gpu::native_taa",frame=r.f,submitted_rtv=r.w.len(),
          rg16_read=r.src[0].is_some(),rg32_read=r.src[1].is_some(),completed_texels=r.pixels.is_some(),
          bad=r.bad,"NTRAW_COLLECT_REF acknowledged original; pending inputs are not calibration");
    });
}
/// Called after the existing sparse observer's private readback was mapped at a real fence.
/// This copies only the completed raw RG16F texels, never relies on luma matching or a previous run's id.
#[cfg(feature="diagnostics")]
#[expect(clippy::too_many_arguments, reason="checks the fence receipt against the physical list, queue and resource separately")]
pub(crate) fn completed(site:ImageSite,list:&ID3D12CommandList,rt:&ID3D12Resource,q:usize,slot:u32,goal:u64,
    fence:&ID3D12Fence,v:Vec<Pixel>,selected:Option<SelectedPixels>){
    let done=unsafe{fence.GetCompletedValue()};
    if !crate::host::raw_calibration_fence(q,fence) || goal==0 || done==u64::MAX || done<goal || v.is_empty() || v.len()>64{return}
    if !site.valid() || (site.list,site.velocity,site.queue,site.slot,site.fence)!=(list.as_raw() as usize,rt.as_raw() as usize,q,slot,goal){return}
    let selected=selected.filter(|s|{
        let d=unsafe{s.resource.GetDesc()}; let id=s.resource.as_raw() as usize;
        s.digest==crate::pipeline::host::SELECTED_MOTION_BLAKE3 && s.bind!=0 && s.motion.copy!=0 &&
        s.motion.generation!=0 && s.motion.slot==site.slot && id!=site.color && id!=site.velocity &&
        d.Dimension==D3D12_RESOURCE_DIMENSION_TEXTURE2D && d.Format==windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32G32_FLOAT &&
        d.Width==u64::from(site.extent[0]) && d.Height==site.extent[1] && d.DepthOrArraySize==1 && d.MipLevels==1 &&
        d.SampleDesc.Count==1 && d.SampleDesc.Quality==0 &&
        subgrid::valid_layout(&v.iter().map(|p|p.xy).collect::<Vec<_>>(),&s.samples,site.extent)
    });
    access(site.frame,true,|r|{if r.pixels.replace(Pixels{site,list:list.clone(),rt:rt.clone(),q,goal,done,slot,v,selected}).is_some(){r.bad=true}});
}
fn family(ps:[u8;32],prefix:[u8;8])->bool{ps[..8]==prefix}
const FILL:[u8;8]=[0x9a,0xb9,0x6b,0x7a,0x00,0x2d,0x6a,0xc8];
const MERGE:[u8;8]=[0x00,0xae,0x3e,0x9b,0x98,0xa0,0xae,0x26];
fn joined(r:&Frame)->Option<[u8;32]>{
    let (ack,px,a,b)=(r.ack.as_ref()?,r.pixels.as_ref()?,r.src[0].as_ref()?,r.src[1].as_ref()?);
    let pair=ack.r.pair();let mid=pair.motion();
    if r.bad || (a.pos.queue,a.pos.fence,a.pos.index,a.pos.list)!=(ack.pos.queue,ack.pos.fence,ack.pos.index,ack.pos.list)
       || px.list!=ack.list || px.q!=ack.q.as_raw() as usize || px.goal!=a.pos.fence
       || px.rt!=a.rt || px.slot!=mid.slot || a.slot!=mid.slot || a.rt==b.rt{return None}
    let one=|prefix|{
        let mut x=r.w.iter().filter(|d|d.rt==a.rt && d.serial==mid.copy && family(d.ps,prefix) && d.pos.earlier(a.pos));
        let d=x.next()?;x.next().is_none().then_some(d)
    };
    let (fill,merge)=(one(FILL)?,one(MERGE)?);
    if !fill.pos.earlier(merge.pos)||merge.pos!=b.pos{return None}
    // These are positive issued bindings. Keep observed writer families in the key;
    // no negative inference from the bounded observer, unseen copies, clears or predication.
    if r.w.iter().any(|d|d.rt==a.rt && merge.pos.earlier(d.pos) && d.pos.earlier(a.pos)){return None}
    let mut upstream:Vec<_>=r.w.iter().filter(|d|d.rt==b.rt && d.pos.earlier(merge.pos)).map(|d|d.id).collect();
    if upstream.is_empty(){return None} upstream.sort_unstable();upstream.dedup();
    let mut h=blake3::Hasher::new();h.update(b"actual-rg32-to-rg16-observed-family-v1");
    for x in upstream{h.update(&x);}h.update(&fill.id);h.update(&merge.id);
    Some(*h.finalize().as_bytes())
}
// Attach to the previously completed frame without creating a row from late or duplicate results.
#[cfg(feature="diagnostics")]
#[expect(clippy::too_many_arguments, reason="keeps independent optical, geometry, and depth observations distinct")]
pub(crate) fn optical(previous:ImageSite,current:ImageSite,points:Vec<ImageTrack>,geometry:Vec<ImageTrack>,
    mut sub_color:Vec<ImageTrack>,mut sub_depth:Vec<ImageTrack>,mut depth_inputs:Vec<DepthTrack>,mut donors:Vec<Donor>){
    if !current.follows(previous) || points.len()>64{return}
    access(current.frame,false,|r|{
        let Some(px)=r.pixels.as_ref()else{return};if px.site!=current || r.bad{return}
        let mut seen=std::collections::HashSet::new();
        for t in &points{
            if !seen.insert(t.texel) || !t.ncc.iter().all(|v|v.is_finite() && *v>=0.93) ||
              !t.previous_minus_current.iter().all(|v|v.is_finite() && v.abs()<8.) ||
              px.v.iter().filter(|p|p.xy==t.texel).take(2).count()!=1{return}
        }
        let mut ids=std::collections::HashSet::new();
        if geometry.len()>64 || geometry.iter().any(|t|!ids.insert(t.texel) ||
          !t.ncc.iter().all(|v|v.is_finite() && *v>=0.93) ||
          !t.previous_minus_current.iter().all(|v|v.is_finite() && v.abs()<8.) ||
          px.v.iter().filter(|p|p.xy==t.texel).take(2).count()!=1){return}
        if let Some(s)=px.selected.as_ref(){
            let valid=|xs:&[ImageTrack]|{
                let mut seen=std::collections::HashSet::new();
                xs.len()<=subgrid::SITES-subgrid::TILES && xs.iter().all(|t|
                    seen.insert(t.texel) && t.ncc.iter().all(|v|v.is_finite() && *v>=0.93) &&
                    t.previous_minus_current.iter().all(|v|v.is_finite() && v.abs()<8.) &&
                    s.samples.iter().enumerate().any(|(i,p)|i%subgrid::OFFSETS.len()!=0 && p.0==t.texel))
            };
            if !valid(&sub_color) || !valid(&sub_depth){sub_color.clear();sub_depth.clear();depth_inputs.clear()}
            let mut ids=std::collections::HashSet::new();
            if depth_inputs.len()>subgrid::SITES || !depth_inputs.iter().all(|d|
                ids.insert(d.texel) && points.iter().chain(&sub_color).any(|t|t.texel==d.texel && t.previous_minus_current==d.color_delta) &&
                s.samples.iter().enumerate().any(|(i,p)|p.0==d.texel && subgrid::holdout(i)==d.holdout) &&
                d.previous_fraction.iter().all(|v|(0.0..1.).contains(v))){depth_inputs.clear()}
        }else{sub_color.clear();sub_depth.clear();depth_inputs.clear()}
        if donors.len()>subgrid::TILES||px.selected.is_none(){donors.clear()}
        if points.is_empty() && sub_color.is_empty() && donors.is_empty(){return}
        if r.optical.replace(Optical{donors,previous,current,points,geometry,sub_color,sub_depth,depth_inputs,
            #[cfg(feature="diagnostics")] static_seed:None}).is_some(){r.bad=true}
    });
}
fn physical_image_reference(frame:&Frame,site:ImageSite)->Option<cal::Pair>{
    if frame.bad || frame.f!=site.frame{return None}
    let px=frame.pixels.as_ref()?;let ack=frame.ack.as_ref()?;let src=frame.src[0].as_ref()?;
    let pair=ack.r.pair();
    (px.site==site && px.list==ack.list && px.rt==src.rt && px.slot==pair.motion().slot &&
        src.slot==px.slot && pair.scope().0.extent==site.extent &&
        (src.pos.queue,src.pos.fence,src.pos.index,src.pos.list)==
        (ack.pos.queue,ack.pos.fence,ack.pos.index,ack.pos.list) &&
        (src.pos.queue,src.pos.fence,src.pos.list)==(site.queue,site.fence,site.list)).then_some(pair)
}
// The private helper actually writes the selected RG32F output. The optional
// upstream RG32->RG16 writer history is only provenance for the raw field.
fn same_selected_publication(expected:(u64,cam::MotionId),actual:(u64,cam::MotionId),digest:[u8;32])->bool{
    expected==actual && expected.0!=0 && expected.1.copy!=0 && expected.1.generation!=0
        && digest==crate::pipeline::host::SELECTED_MOTION_BLAKE3
}
fn selected_writer(f:&Frame)->Option<[u8;32]>{
    let px=f.pixels.as_ref()?;let pair=physical_image_reference(f,px.site)?;
    let s=px.selected.as_ref()?;
    (px.goal!=0 && px.done>=px.goal && px.done!=u64::MAX
     && same_selected_publication((pair.scope().1,pair.motion()),(s.bind,s.motion),s.digest)).then_some(s.digest)
}
fn optically_joined(frames:&VecDeque<Frame>,index:usize,selected:bool)->bool{
    let f=&frames[index];let Some(o)=f.optical.as_ref()else{return false};
    let Some(pair)=physical_image_reference(f,o.current)else{return false};
    let Some(prior)=frames.iter().find(|p|p.f==o.previous.frame)else{return false};
    // An already accepted pair proves the single-image anchor as well (e.g.
    // when running a collector configuration without the diagnostic anchor).
    let Some((stamp,identity))=image_ack_at(prior,o.previous).map(|a|(a.stamp,a.identity)).or_else(||{
        let p=physical_image_reference(prior,o.previous)?;let (site,bind,fill,_)=p.scope();
        Some((p.stamps().1,(p.motion(),bind,fill,site)))
    })else{return false};
    if selected {if selected_writer(f).is_none() || !prior.pixels.as_ref().and_then(|p|p.selected.as_ref()).is_some_and(|s|
        same_selected_publication((identity.1,identity.0),(s.bind,s.motion),s.digest)){return false}}
    else if o.points.is_empty() || joined(f).is_none(){return false}
    let (p,c)=pair.stamps();
    let id=|v:cam::Stamp|(v.viewport,v.history_epoch,v.sequence);
    identity.3==pair.scope().0 && image_anchor::contiguous(id(stamp),id(p),id(c),o.previous.frame,o.current.frame) &&
        o.current.follows(o.previous) && o.current.extent==pair.scope().0.extent &&
        f.pixels.as_ref().is_some_and(|px|px.site==o.current)
}
/// Off-thread: remove only a complete non-replayed row and mint an opaque control input.
#[cfg(feature="diagnostics")]
pub(crate) struct Joined{optical:Option<Optical>,r:Reference,px:Pixels,writer:[u8;32],selected_pair:bool}
#[cfg(feature="diagnostics")]
#[expect(dead_code, reason="reserved for a compiled independent reference consumer")]
pub(crate) fn take_ready()->Vec<Joined>{drain(false,false)}
/// For an imagery-controlled campaign, don't drain the first frame or beat the match worker.
#[cfg(feature="diagnostics")]
#[expect(dead_code, reason="reserved for a compiled independent image control consumer")]
pub(crate) fn take_tracked()->Vec<Joined>{drain(true,false)}
#[cfg(feature="diagnostics")]
#[expect(dead_code, reason="reserved for a compiled independent selected-field control consumer")]
pub(crate) fn take_selected_tracked()->Vec<Joined>{drain(true,true)}
#[cfg(feature="diagnostics")]
fn drain(require_tracks:bool,selected:bool)->Vec<Joined>{
    let Ok(mut g)=FRAMES.lock()else{return vec![]};let mut out=Vec::new();let mut i=0;
    while i<g.len(){let tracked=optically_joined(&g,i,selected);let writer=if selected{selected_writer(&g[i])}else{joined(&g[i])};if let Some(writer)=writer && (!require_tracks || tracked){
        let Some(mut f)=g.remove(i)else{break};let optical=if tracked{f.optical.take()}else{None};out.push(Joined{optical,r:f.ack.take().unwrap().r,px:f.pixels.take().unwrap(),writer,selected_pair:selected&&tracked});
    }else{i+=1}}out
}
#[cfg(feature="diagnostics")]
pub(crate) fn close_window(first:u64){
    let Ok(mut g)=FRAMES.lock()else{return};let prior=g.len();
    g.retain(|f| f.f<first || f.f>first.saturating_add(4) || joined(f).is_some() || selected_writer(f).is_some() || (f.f==first && f.pixels.as_ref().is_some_and(|px|physical_image_reference(f,px.site).is_some())));
    tracing::info!(target:"victory_gpu::native_taa",first,dropped_incomplete=prior-g.len(),"NTRAW_COLLECT closed observation window; no incomplete row promoted");
}
fn agreeing_geometry(o:&Optical)->impl Iterator<Item=(&ImageTrack,&ImageTrack)>{
 agreeing_tracks(&o.geometry,&o.points)
}
fn agreeing_tracks<'a>(z:&'a [ImageTrack],c:&'a [ImageTrack])->impl Iterator<Item=(&'a ImageTrack,&'a ImageTrack)>{
 z.iter().filter_map(|z|{let img=c.iter().find(|i|i.texel==z.texel)?;
   let e=(z.previous_minus_current[0]-img.previous_minus_current[0]).hypot(z.previous_minus_current[1]-img.previous_minus_current[1]);
   (e<=0.55).then_some((z,img))
 })
}
#[cfg(feature="diagnostics")]
#[expect(dead_code, reason="landmark/control accessors require a compiled independent producer")]
impl Joined{
    /// Use the actual frame pair's projection translation, not an externally
    /// supplied jitter phase or a sign inferred from the velocity residual.
    #[cfg(feature="diagnostics")]
    pub(crate) fn static_camera_control(&self)->Option<Control>{
        if !self.selected_pair{return None}
        let o=self.optical.as_ref()?;let clip=o.previous.frame;
        let split=if crate::draw::native_trace::control_holdout(clip,o.current.frame)?{cal::Clip::Holdout}else{cal::Clip::Train};
        let seed=o.static_seed.as_ref()?;let sampling=self.r.pair().projected_sample_px?;
        Some(Control{clip,split,control:cal::Control::StaticSceneMovingCamera,trace:seed.trace,sampling,
            points:seed.points.iter().map(|&(texel,now,before)|Track{texel,now,before}).collect()})
    }
    pub(crate) fn static_depth_inputs(&self)->&[DepthTrack]{
        self.optical.as_ref().map_or(&[],|o|o.depth_inputs.as_slice())
    }
    /// Only after the exact physically bound, two-fence pair and predecessor camera
    /// acknowledgements were joined. No claim that two tracks name one object.
    pub(crate) fn depth_image_landmarks(&self)->Vec<([u32;2],[f64;2],[f64;2])>{
        self.optical.as_ref().map(|o|agreeing_geometry(o).map(|(d,i)|(d.texel,d.previous_minus_current,i.previous_minus_current)).collect()).unwrap_or_default()
    }
    pub(crate) fn image_tracks(&self)->Option<&[ImageTrack]>{Some(&self.optical.as_ref()?.points)}
    /// A compiled independent landmark authority selects the texels belonging to the
    /// controlled surface and supplies sampling/clip evidence. It cannot inject a measured
    /// displacement: those come only from the joined HDR pair. No ROI implies object identity.
    pub(crate) fn image_control(&self,clip:u64,split:cal::Clip,control:cal::Control,trace:[u8;32],
        sampling:[[f32;2];2],texels:&[[u32;2]])->Option<Control>{
        let pair=self.r.pair();let optical=self.optical.as_ref()?;
        if clip==0 || trace==[0;32] || !(3..=64).contains(&texels.len()) ||
           (control==cal::Control::MovingObjectFixedCamera && !pair.fixed_pose) ||
           !sampling.iter().flatten().all(|v|v.is_finite() && v.abs()<=2.){return None}
        let mut used=std::collections::HashSet::new();let mut points=Vec::new();
        for &texel in texels {
            if !used.insert(texel){return None}
            let mut tracks=optical.points.iter().chain(optical.sub_color.iter().filter(|_|self.selected_pair))
                .filter(|t|t.texel==texel);
            let t=tracks.next()?;if tracks.next().is_some(){return None}
            // Our center is the center of an actual input texel. Raster shift is the measured
            // geometric projection shift on each native filled b0, not the SDK sampling sign.
            let center=texel.map(|v|f64::from(v)+0.5);
            let shift=pair.raster_displacements();
            let now=std::array::from_fn(|a|(center[a]-shift[1][a])as f32);
            let before=std::array::from_fn(|a|(center[a]+t.previous_minus_current[a]-shift[0][a])as f32);
            points.push(Track{texel,now,before});
        }
        Some(Control{clip,split,control,trace,sampling,points})
    }
    pub(crate) fn measured(&self)->(cal::Pair,[u8;32],&[Pixel]){(self.r.pair(),self.writer,&self.px.v)}
}
/// Independent geometry, expressed in unjittered top-left input pixels. A tracked
/// object/landmark or an actual independent transform, not an NCC confidence bit.
#[cfg(feature="diagnostics")]
pub(crate) struct Track{pub texel:[u32;2],pub now:[f32;2],pub before:[f32;2]}
#[cfg(feature="diagnostics")]
pub(crate) struct Control{pub clip:u64,pub split:cal::Clip,pub control:cal::Control,pub trace:[u8;32],
    pub sampling:[[f32;2];2],pub points:Vec<Track>}
#[cfg(any(feature="diagnostics",test))]
fn half(v:u16)->f32{
    let sign=if v&0x8000==0{1.0}else{-1.0};let e=(v>>10)&31;let m=u32::from(v&1023);
    match e{0=>sign*(m as f32)*2f32.powi(-24),31=>if m==0{sign*f32::INFINITY}else{f32::NAN},
        _=>sign*(1024+m)as f32*2f32.powi(i32::from(e)-25)}
}
// Use the representation actually sampled at this landmark. The off-center
// selected sites do not have (and must not synthesize) a raw half-float sample.
#[cfg(any(feature="diagnostics",test))]
fn field_at(raw:&[Pixel],selected:Option<&[([u32;2],[u32;2])]>,xy:[u32;2])->Option<[f32;2]>{
    if let Some(samples)=selected{return selected_at(samples,xy)}
    let mut found=raw.iter().filter(|p|p.xy==xy);let result=found.next()?.bits.map(half);
    (found.next().is_none() && result.iter().all(|c|c.is_finite())).then_some(result)
}
#[cfg(feature="diagnostics")]
#[expect(dead_code, reason="no compiled independent raw-field coverage authority yet")]
pub(crate) fn qualify_controls(sem:cal::Semantics,inputs:Vec<(Joined,Control,SurfaceProof)>,light:&'static dyn lighting::Provider)
    ->Result<cal::FitReport,&'static str>{
    if !matches!(sem.path.field,cal::FieldContract::ApplicationRaw{..}){return Err("not a raw application field")}
    qualify_field(sem,inputs.into_iter().map(|(j,c,p)|(j,c,Some(p))).collect(),light)
}
#[cfg(feature="diagnostics")]
#[expect(dead_code, reason="no compiled independent selected-field control authority yet")]
pub(crate) fn qualify_selected_controls(sem:cal::Semantics,inputs:Vec<(Joined,Control)>,light:&'static dyn lighting::Provider)
    ->Result<cal::FitReport,&'static str>{
    if !matches!(sem.path.field,cal::FieldContract::NativeSelectedPixels{..}){return Err("not a selected field")}
    #[cfg(feature="diagnostics")]
    for (j,c) in &inputs {
        let (prev,cur)=j.r.pair().stamps();
        if c.clip!=prev.sequence || crate::draw::native_trace::control_holdout(prev.sequence,cur.sequence)!=Some(c.split==cal::Clip::Holdout){
            return Err("selected control does not match its preassigned capture window")
        }
    }
    qualify_field(sem,inputs.into_iter().map(|(j,c)|(j,c,None)).collect(),light)
}
#[cfg(feature="diagnostics")]
fn qualify_field(sem:cal::Semantics,inputs:Vec<(Joined,Control,Option<SurfaceProof>)>,light:&'static dyn lighting::Provider)
    ->Result<cal::FitReport,&'static str>{
    let path=sem.path;
    let mut rows=Vec::new();
    for (j,c,proof) in inputs{
        let pair=j.r.pair();let (site,bind,fill,queue)=pair.scope();
        if c.control==cal::Control::MovingObjectFixedCamera && !pair.fixed_pose{return Err("camera moved in fixed-camera control")}
        if site!=path.site || pair.stamps().1.viewport!=path.viewport || j.writer!=path.writer || c.trace==[0;32]{return Err("wrong writer reference")}
        let selected=match path.field{
            cal::FieldContract::ApplicationRaw{writer,..} if !j.selected_pair && writer==j.writer && proof.is_some_and(|p|p.matches(path,pair.stamps().1,pair.motion().copy,&j.px.rt))=>None,
            cal::FieldContract::NativeSelectedPixels{selection_proof} if j.selected_pair=>{
                let s=j.px.selected.as_ref().ok_or("no fenced private selected image")?;
                if s.digest!=selection_proof || s.bind!=bind || s.motion!=pair.motion(){return Err("wrong selected dispatch or source generation")}
                Some(s)
            }
            _=>return Err("no independently scoped whole-field proof"),
        };
        let mut points=Vec::new();let mut used=std::collections::HashSet::new();
        for t in c.points{
            if !used.insert(t.texel){return Err("reused landmark")}
            let raw_rg=field_at(&j.px.v,selected.map(|s|s.samples.as_slice()),t.texel)
                .ok_or("no finite unique value in the calibrated field at this landmark")?;
            points.push(cal::Point{raw_rg,current_unjittered:t.now,previous_unjittered:t.before});
        }
        // Full-grid semantics come from the independently supplied, fitted path contract,
        // not from inspecting sparse texels. Do not call without the actual coverage proof.
        let o=cal::Observation{pair,path:Some(path),clip_id:c.clip,split:c.split,control:c.control,independent_trace:c.trace,
            sampling_px:c.sampling,points,readback_queue:queue,readback_fence:j.px.goal,completed_fence:j.px.done,
            field:path.field,complete_field:true,sampled_motion:pair.motion(),sampled_stamp:pair.stamps().1,sampled_bind:bind,sampled_fill:fill};
        rows.push((j.r,o));
    }
    // Supplement independently supplied controls with completed scalar rows.
    #[cfg(feature="diagnostics")]
    if let cal::FieldContract::NativeSelectedPixels{selection_proof}=path.field
        && let Some((anchor,_))=rows.first(){
        append_banked(*anchor,path,selection_proof,&mut rows)?;
    }
    super::qualify(sem,rows,&LIVE,light)
}
#[cfg(feature="diagnostics")]
fn append_banked(anchor:Reference,path:cal::Path,selection_proof:[u8;32],rows:&mut Vec<(Reference,cal::Observation)>)->Result<(),&'static str>{
    let p=anchor.pair();let (site,_,_,_)=p.scope();let (_,stamp)=p.stamps();
    if path.viewport!=stamp.viewport || path.site!=site || selection_proof!=crate::pipeline::host::SELECTED_MOTION_BLAKE3 ||
        selection_proof!=path.writer{return Err("wrong calibration site or selected writer")}
    let bank=FIELD_CONTROLS.rows.lock().map_err(|_|"field controls unavailable")?;
    gather_banked(&bank,anchor,Some(path),selection_proof,rows)
}
#[cfg(feature="diagnostics")]
fn field_profile<T:Copy+Eq>(requested:Option<T>,observed:Option<T>)->Option<Option<T>>{
    match requested {
        None=>Some(None), // geometry-only report has no profile authority
        Some(key)=>observed.filter(|v|*v==key).map(Some),
    }
}
#[cfg(all(test,feature="diagnostics"))]
#[test]fn r14t_path_field_cannot_give_old_samples_a_new_profile(){
    assert_eq!(field_profile(Some(2),None),None);
    assert_eq!(field_profile(Some(2),Some(1)),None);
    assert_eq!(field_profile(Some(2),Some(2)),Some(Some(2)));
    assert_eq!(field_profile(None,Some(2)),Some(None));
}
#[cfg(feature="diagnostics")]
fn gather_banked(bank:&[SavedFieldControl],anchor:Reference,path:Option<cal::Path>,selection_proof:[u8;32],rows:&mut Vec<(Reference,cal::Observation)>)->Result<(),&'static str>{
    let anchor=anchor.pair();let (site,_,_,queue)=anchor.scope();let (_,stamp)=anchor.stamps();
    let field=cal::FieldContract::NativeSelectedPixels{selection_proof};
    for data in bank.iter(){
        let p=data.r.pair();let (prev,cur)=p.stamps();let (psite,bind,fill,pq)=p.scope();
        let Some(measured)=field_profile(path,data.path)else{continue};
        if psite!=site || pq!=queue || cur.viewport!=stamp.viewport || cur.history_epoch!=stamp.history_epoch ||
            p.lenses!=anchor.lenses || data.writer!=selection_proof ||
            data.queue.cast::<IUnknown>().ok().map(|q|q.as_raw() as usize)!=Some(queue) ||
            rows.iter().any(|(r,_)|r.pair().stamps().1==cur){continue}
        rows.push((data.r,cal::Observation{pair:p,path:measured,clip_id:prev.sequence,split:data.split,control:data.kind,
            independent_trace:data.trace,sampling_px:data.sampling,points:data.points.clone(),readback_queue:queue,readback_fence:data.goal,
            completed_fence:data.done,field,complete_field:true,sampled_motion:p.motion(),sampled_stamp:cur,sampled_bind:bind,sampled_fill:fill}));
    }
    Ok(())
}
/// Uses the already queued, physically paired selected and center copies. No readback
/// or dispatch is issued here. A zero/equal pair cannot distinguish the arms.
#[cfg(feature="diagnostics")]
fn layout_sample(px:&Pixels,s:&SelectedPixels)->Option<[u8;32]>{
    let grid=s.grid?;
    if s.digest!=crate::pipeline::host::SELECTED_MOTION_BLAKE3 || px.goal==0 || px.done==u64::MAX || px.done<px.goal{return None}
    let mut h=blake3::Hasher::new();h.update(b"df11/physical-adaptive-dilation/v1");h.update(&s.digest);
    for v in [px.site.frame,px.site.seq,px.goal,s.bind,s.motion.copy,s.motion.generation]{h.update(&v.to_le_bytes());}
    let mut mismatches=0;let mut finite=0;
    for raw in &px.v{
        let Some(sel)=s.at(raw.xy)else{continue};
        let Some(different)=grid.non_center(raw.xy,raw.bits.map(half),sel)else{continue};
        let addr=pan::unique_source(&s.taps,raw.xy);
        if s.tap_expected && different{
            let Some(src)=addr else{continue};
            if src==raw.xy{tracing::info!(target:"victory_gpu::native_taa",frame=px.site.frame,xy=?raw.xy,"NTSELECT_LAYOUT rejected: actual center address contradicts native center value");return None}
            for v in src{h.update(&v.to_le_bytes());}
        }
        finite+=1;if !different{continue}
        mismatches+=1;for v in raw.xy{h.update(&v.to_le_bytes());}
        for v in raw.bits{h.update(&v.to_le_bytes());}for v in sel{h.update(&v.to_bits().to_le_bytes());}
    }
    tracing::info!(target:"victory_gpu::native_taa",frame=px.site.frame,finite,necessarily_noncenter=mismatches,
        "NTSELECT_LAYOUT measured adaptive dilation; center-equal samples inconclusive");
    (mismatches>0).then(||*h.finalize().as_bytes())
}
#[cfg(feature="diagnostics")]
fn measured_selected_semantics(bank:&[SavedFieldControl],path:cal::Path,lens_proof:[u8;32],rows:&[(Reference,cal::Observation)])->Result<cal::Semantics,&'static str>{
    let mut witnesses=Vec::new();
    // Only rows already matched to this lens, site, queue, viewport, history and full field by append_banked.
    for (r,o) in rows{
        if o.path!=Some(path) || o.field!=path.field {return Err("wrong field for semantics")}
        let Some(b)=bank.iter().find(|b|b.r.pair()==r.pair() && b.trace==o.independent_trace && b.writer==path.writer)else{continue};
        if let Some(h)=b.layout{let (p,c)=r.pair().stamps();witnesses.push((p.sequence,c.sequence,h));}
    }
    let [a,b]=field_layout::disjoint(witnesses).ok_or("need disjoint physically witnessed non-center selected motion")?;
    let mut dilation=blake3::Hasher::new();dilation.update(b"df11/observed-nearest-depth-arm/v1");
    dilation.update(&a);dilation.update(&b);
    let mut rg=blake3::Hasher::new();rg.update(b"df11/typed-rg32/same-selection/separate-xy/v1");rg.update(&path.writer);
    // Already adaptively dilated, NOT a claim that the center fallback is never taken.
    Ok(cal::Semantics{path,lens_proof,validity:cal::MotionValidity::CompleteSelected,dilated:true,
        dilation_proof:*dilation.finalize().as_bytes(),channels_proof:*rg.finalize().as_bytes()})
}
/// Does not require the optical worker to remove and re-hydrate a frame in
/// order to seed qualification. The anchor is an acknowledged original, not
/// an env/profile override. Both kinds of control and both splits still pass fit.
#[cfg(feature="diagnostics")]
#[expect(dead_code, reason="historical observations cannot supply independent lens and lighting authority")]
pub(crate) fn qualify_banked_selected(lens_proof:[u8;32],anchor:Reference,light:&'static dyn lighting::Provider)->Result<cal::FitReport,&'static str>{
    if lens_proof==[0;32]{return Err("missing independent lens evidence")}
    // Historical motion is not a lens or light permit. Only the full qualifier
    // may publish services, with an actual owner and independent origin controls.
    FIELD_CONTROLS.with_current(anchor,|motion,bank|{
        let sem=measured_selected_semantics(bank,motion.path,lens_proof,&motion.rows)?;
        super::qualify(sem,motion.rows.clone(),&LIVE,light)
    })
}

#[cfg(feature="diagnostics")]
pub(crate) struct SurfaceProof{
    /// A verified geometry/raster coverage authority constructs this physical receipt; the
    /// collector cannot infer it from sparse pixels. Content token is issued at a real writer.
    pub stamp:cam::Stamp,pub owner:ID3D12Resource,pub serial:u64,pub generation:u64,
    pub writer:[u8;32],pub coverage:[u8;32],pub independent_reprojection:[u8;32],
}
#[cfg(feature="diagnostics")]
impl SurfaceProof{
    fn matches(&self,path:cal::Path,stamp:cam::Stamp,serial:u64,resource:&ID3D12Resource)->bool{
        if self.stamp!=stamp || self.owner!=*resource || self.serial!=serial || serial==0 || self.generation==0{return false}
        let d=unsafe{self.owner.GetDesc()};
        let contract=match path.field {
            cal::FieldContract::ApplicationRaw{writer,coverage,reprojection}=>
                writer==self.writer && self.coverage==coverage && coverage!=[0;32]
                && self.independent_reprojection==reprojection && reprojection!=[0;32] && coverage!=reprojection,
            // A raw writer's coverage certificate cannot attest to a different field.
            cal::FieldContract::NativeSelectedPixels{..}=>false,
        };
        contract && self.writer!=[0;32] && self.writer==path.writer
         && d.Dimension==D3D12_RESOURCE_DIMENSION_TEXTURE2D && d.Format.0==34
         && d.Width==u64::from(path.site.extent[0]) && d.Height==path.site.extent[1]
         && d.DepthOrArraySize==1 && d.MipLevels==1 && d.SampleDesc.Count==1 && d.SampleDesc.Quality==0
    }
}
// Implementation of the live storage; a completed reference is not a prospective producer.
pub(crate) struct Published{
    pub stamp:cam::Stamp,
    pub previous:cam::Stamp,pub path:cal::Path,pub lens:[u64;4],
    pub scene:u64,pub previous_scene:u64,pub world:u64,pub origin:[f64;3],pub live:Arc<AtomicBool>,
}
struct Active{p:Published,input:Option<crate::draw::native_sr_direct::late::AuthoredMotion>,
    b:Option<(cam::MotionId,u64,u64)>,selected:Option<(ID3D12Resource,u64)>}
struct Scene{_identity:AtomicBool}
static LIVE:Scene=Scene{_identity:AtomicBool::new(false)};
static ACTIVE:Mutex<Vec<Active>>=Mutex::new(Vec::new());
/// Compile-time producer handover *before suppressing native TAA*. Renderer owner must revoke
/// the supplied guard on cut, mutating the scene/origin, aliasing the output or losing ordering.
pub(crate) fn publish(p:Published)->Result<(),&'static str>{
    let st=p.stamp;
    if p.path.viewport!=st.viewport ||
     !matches!(p.path.field,cal::FieldContract::NativeSelectedPixels{selection_proof} if selection_proof==p.path.writer && selection_proof==crate::pipeline::host::SELECTED_MOTION_BLAKE3)
     || st.viewport==0 || st.history_epoch==0 || p.previous.viewport!=st.viewport || p.previous.history_epoch!=st.history_epoch
     || p.previous.sequence.checked_add(1)!=Some(st.sequence) || p.scene==0 || p.previous_scene!=p.scene
     || p.world==0 || !p.origin.iter().all(|x|x.is_finite()) || !p.live.load(Ordering::Acquire){return Err("incomplete live authority")}
    let mut a=ACTIVE.lock().map_err(|_|"live book poisoned")?;a.retain(|v|v.p.live.load(Ordering::Acquire));
    if a.iter().any(|v|v.p.stamp==st)
        || a.len()>=12{return Err("replayed or full live book")}
    a.push(Active{p,input:None,b:None,selected:None});Ok(())
}
/// Called *before* the immutable native/strict decision, using the actual
/// df11 title binding. Metadata alone cannot authorize suppression. Never
/// attach to a later/earlier frame, or revive an earlier failed decision.
pub(crate) fn observe_authored(st:cam::Stamp,src:&crate::draw::native_sr_direct::late::AuthoredMotion){
    let Ok(mut a)=ACTIVE.lock() else{return};
    let Some(v)=a.iter_mut().find(|v|v.p.stamp==st) else{return};
    if !v.p.live.load(Ordering::Acquire){return}
    if !src.scoped(st.sequence,v.p.path.site.taa) || v.input.as_ref().is_some_and(|old|!old.same(src)){
        v.p.live.store(false,Ordering::Release);return
    }
    if v.input.is_none(){v.input=Some(src.clone())}
}
pub(crate) fn binding(st:cam::Stamp,m:cam::MotionId,bind:u64,fill:u64,site:cal::Site,inputs:&crate::descriptor::host::sr_provenance::Inputs)->Result<(),String>{
    // Compatible with other compiled SceneWitness implementations: do not intercept theirs.
    if !super::SERVICES.get().is_some_and(|s|std::ptr::addr_eq(s.scene,&LIVE as &dyn SceneWitness)){return Ok(())}
    let mut a=ACTIVE.lock().map_err(|_|"live book poisoned")?;
    let v=a.iter_mut().find(|v|v.p.stamp==st).ok_or("no same-frame authored motion source")?;
    if bind==0 || fill==0 || m.generation==0 || v.b.is_some() || site!=v.p.path.site
     || (m.copy,m.generation,m.slot)!=(inputs.motion.copy.serial,inputs.motion.generation,inputs.motion.slot)
     || !v.p.live.load(Ordering::Acquire) || !v.input.as_ref().is_some_and(|s|s.matches(inputs)){return Err("wrong concrete motion input/bind/fill".into())}
    v.b=Some((m,bind,fill));Ok(())
}
fn selected_identity(st:cam::Stamp,key:crate::draw::native_sr_direct::late::Key,
    recorded:crate::draw::native_sr_direct::late::Key,bound:cam::MotionId,actual:cam::MotionId,
    digest:[u8;32],expected:[u8;32])->bool{
    key==recorded && key.frame==st.sequence && key.issue!=0 && key.recording!=0 && key.parent!=0 &&
    actual==bound && actual.copy!=0 && actual.generation!=0 &&
    digest==expected && digest==crate::pipeline::host::SELECTED_MOTION_BLAKE3
}
/// The calibration samples and GPU tag must refer to the same representation.
/// Resolve only after the actual prefix recorded the helper, before preparing
/// SDK camera constants. Both submission layouts go through this path.
pub(crate) fn selected_after_fill(st:cam::Stamp,key:crate::draw::native_sr_direct::late::Key,
    g:&crate::draw::native_sr_direct::late::Gap)->Result<(),String>{
    if !super::SERVICES.get().is_some_and(|s|std::ptr::addr_eq(s.scene,&LIVE as &dyn SceneWitness)){return Ok(())}
    let (rec,m,raw,out,digest)=g.selected_motion_binding().ok_or("selected motion lease expired")?;
    let mut a=ACTIVE.lock().map_err(|_|"live book poisoned")?;
    let v=a.iter_mut().find(|v|v.p.stamp==st).ok_or("no selected motion producer for frame")?;
    let (bound,_,_)=v.b.ok_or("no corresponding physical input")?;
    let cal::FieldContract::NativeSelectedPixels{selection_proof}=v.p.path.field else{return Err("raw calibration cannot authorize selected SDK motion".into())};
    let d=unsafe{out.GetDesc()};let extent=v.p.path.site.extent;
    if v.selected.is_some() || !v.input.as_ref().is_some_and(|i|raw==i.owner()) || raw==out || !v.p.live.load(Ordering::Acquire) ||
        !selected_identity(st,key,rec,bound,m,digest,selection_proof) ||
        d.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D || d.Format!=windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32G32_FLOAT ||
        d.Width!=u64::from(extent[0]) || d.Height!=extent[1] || d.DepthOrArraySize!=1 || d.MipLevels!=1 ||
        d.SampleDesc.Count!=1 || d.SampleDesc.Quality!=0{return Err("selected motion source, output, generation or dispatch mismatch".into())}
    // The content being tagged was written by this unique private dispatch,
    // not by the unrelated writer of its RG16F input.
    v.selected=Some((out.clone(),rec.issue));Ok(())
}
pub(crate) struct Retire(pub(crate) u64);
impl Drop for Retire{fn drop(&mut self){retired(self.0)}}
fn retired(frame:u64){if let Ok(mut a)=ACTIVE.lock(){a.retain(|v|v.p.stamp.sequence!=frame)}}
impl SceneWitness for Scene{
    fn prospective(&self,st:cam::Stamp)->Option<LiveView>{
        let a=ACTIVE.lock().ok()?;let p=&a.iter().find(|v|v.p.stamp==st && v.input.is_some())?.p;
        p.live.load(Ordering::Acquire).then(||LiveView{stamp:st,path:p.path,lens:p.lens,valid:p.live.clone()})
    }
    fn after_fill(&self,pair:cal::Pair)->Option<cal::FrameFacts>{
        let (pr,st)=pair.stamps();let (site,bind,fill,_)=pair.scope();let m=pair.motion();
        let a=ACTIVE.lock().ok()?;let v=a.iter().find(|v|v.p.stamp==st)?;let p=&v.p;
        if v.b!=Some((m,bind,fill)) || (matches!(p.path.field,cal::FieldContract::NativeSelectedPixels{..}) && v.selected.is_none()) ||
            p.previous!=pr || p.path.site!=site || pair.lenses!=[p.lens;2] || !p.live.load(Ordering::Acquire){return None}
        Some(cal::FrameFacts{path:p.path,previous:pr,current:st,motion:m,bind,fill,field:p.path.field,complete_field:true,
            content_generation:v.selected.as_ref()?.1,previous_scene:p.previous_scene,scene:p.scene,cut:false,world:p.world,origin:p.origin,live:p.live.clone()})
    }
}

#[cfg(test)]
mod image_site_tests{
 use super::*;
 #[test]fn strict_route_selected_subsites_never_require_or_fall_back_to_raw_centers(){
    let raw=[Pixel{xy:[160,120],bits:[0x3c00,0x4000]}];let xy=[165,120];
    let sample=(xy,[13.0f32.to_bits(),(-0.0f32).to_bits()]);
    assert_eq!(field_at(&raw,Some(&[sample]),xy).unwrap().map(f32::to_bits),sample.1);
    assert!(field_at(&raw,None,xy).is_none());
    assert_eq!(field_at(&raw,None,[160,120]),Some([1.,2.]));
    assert!(field_at(&raw,Some(&[sample]),[160,120]).is_none());
    assert!(field_at(&raw,Some(&[sample,sample]),xy).is_none());
 }
 #[test]fn selected_live_tag_is_tied_to_this_recording_and_native_source(){
    use crate::draw::native_sr_direct::late::Key;
    let k=Key{frame:55,recording:7,issue:11,parent:123};
    let s=cam::Stamp{sequence:55,viewport:31,history_epoch:5};
    let m=cam::MotionId{copy:1,generation:17,slot:40};
    let h=crate::pipeline::host::SELECTED_MOTION_BLAKE3;
    assert!(selected_identity(s,k,k,m,m,h,h));
    for wrong in [Key{frame:54,..k},Key{recording:8,..k},Key{issue:12,..k},Key{parent:321,..k}]{
        assert!(!selected_identity(s,k,wrong,m,m,h,h));
    }
    for wrong in [cam::MotionId{copy:11,..m},cam::MotionId{generation:18,..m},cam::MotionId{slot:41,..m}]{
        assert!(!selected_identity(s,k,k,m,wrong,h,h));
    }
    assert!(!selected_identity(s,k,k,m,m,[1;32],[1;32]));
    assert!(!selected_identity(cam::Stamp{sequence:56,..s},k,k,m,m,h,h));
 }
 #[test]fn selected_publication_must_match_the_acknowledged_motion_input(){
    let m=cam::MotionId{copy:42,generation:9,slot:881};let h=crate::pipeline::host::SELECTED_MOTION_BLAKE3;
    assert!(same_selected_publication((11,m),(11,m),h));
    for (b,n) in [(10,m),(11,cam::MotionId{generation:10,..m}),(11,cam::MotionId{slot:882,..m}),(11,cam::MotionId{copy:43,..m})]{
        assert!(!same_selected_publication((11,m),(b,n),h))
    }
    assert!(!same_selected_publication((0,m),(0,m),h));
    assert!(!same_selected_publication((11,m),(11,m),[0;32]));
 }
 #[test]fn r14k_selected_errors_keep_jitter_and_motion_in_input_pixels(){
    let raster=[[0.25,-0.25],[-0.25,0.25]];
    let e=selected_errors([2.,-1.],[2.5,-1.5],raster).unwrap();assert_eq!(e[1],0.);assert!(e[0]>0.70);
    assert_eq!(selected_errors([2.5,-1.5],[2.5,-1.5],raster).unwrap()[0],0.);
    assert!(selected_errors([f32::NAN,1.],[0.,0.],raster).is_none());
 }
 #[test]fn selected_private_texel_is_full_precision_unique_and_finite(){
    let xy=[80,45];let bits=[(-1.031_257_f32).to_bits(),0.000_049_1_f32.to_bits()];
    let a=(xy,bits);assert_eq!(selected_at(&[a],xy).unwrap().map(f32::to_bits),bits);
    assert_eq!(selected_at(&[a],[80,46]),None);assert_eq!(selected_at(&[a,a],xy),None);
    assert_eq!(selected_at(&[(xy,[f32::NAN.to_bits(),0])],xy),None);
 }
 #[test]fn consecutive_completed_capture_identity(){
   let a=ImageSite{frame:10,token:4,seq:11,list:42,queue:3,fence:88,color:21,velocity:22,slot:64,extent:[2560,1440]};
   let b=ImageSite{frame:11,token:5,seq:12,list:55,fence:90,..a};
   assert!(b.follows(a));assert!(!a.follows(b));
   for wrong in [ImageSite{queue:19,..b},ImageSite{frame:12,..b},ImageSite{fence:88,..b},
       ImageSite{extent:[1920,1080],..b},ImageSite{token:0,..b},ImageSite{color:22,..b}]{assert!(!wrong.follows(a));}
 }
}
