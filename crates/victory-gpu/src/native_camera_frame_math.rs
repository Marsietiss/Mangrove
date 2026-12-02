//! Row-vector RH camera reconstruction. All inputs are from the same proved b0 fill;
//! no scanning or static addresses. No matrix or camera position is written to logs.
use crate::streamline::abi;
#[path="native_camera_phase.rs"] mod camera_phase;
pub type M=[[f64;4];4];
const I:M=[[1.,0.,0.,0.],[0.,1.,0.,0.],[0.,0.,1.,0.],[0.,0.,0.,1.]];
fn mul(a:M,b:M)->M{std::array::from_fn(|i|std::array::from_fn(|j|(0..4).map(|k|a[i][k]*b[k][j]).sum()))}
fn inv(mut a:M)->Option<M>{let mut b=I;for i in 0..4{
    let mut k=i;for r in i+1..4{if a[r][i].abs()>a[k][i].abs(){k=r}}
    if !a[k][i].is_finite() || a[k][i].abs()<1e-12{return None}a.swap(i,k);b.swap(i,k);
    let d=a[i][i];for j in 0..4{a[i][j]/=d;b[i][j]/=d}
    let aa=a[i];let bb=b[i];for r in 0..4{if r!=i{let c=a[r][i];for j in 0..4{a[r][j]-=c*aa[j];b[r][j]-=c*bb[j];}}}
} b.iter().flatten().all(|x|x.is_finite()).then_some(b)}
fn small(a:f64,b:f64)->bool{(a-b).abs()<=0.00008+0.000035*a.abs().max(b.abs())}
fn same(a:M,b:M)->bool{(0..4).all(|i|(0..4).all(|j|small(a[i][j],b[i][j])))}
fn rotation(a:M)->bool{
 if !(0..3).all(|i|a[i][3].abs()<0.001) || !small(a[3][3],1.){return false}
 let det=(0..3).map(|i|a[0][i]*(a[1][(i+1)%3]*a[2][(i+2)%3]-a[1][(i+2)%3]*a[2][(i+1)%3])).sum::<f64>();
 det>0. && (0..3).all(|i|(0..3).all(|j|((0..3).map(|k|a[i][k]*a[j][k]).sum::<f64>()-if i==j{1.}else{0.}).abs()<0.001))
}
#[derive(Clone)]
pub(crate) struct Lens{pub near:f64,pub far:f64,pub vertical_fov:f64,pub aspect:f64,zero:M,j:[f64;2]}
fn lens(p:M)->Option<Lens>{
 if !p.iter().flatten().all(|v|v.is_finite()) || !small(p[2][3],-1.) || [(0,1),(0,2),(0,3),(1,0),(1,2),(1,3),(3,0),(3,1),(3,3)].iter().any(|&(r,c)|p[r][c].abs()>0.0001){return None}
 if !(0.087489..114.589).contains(&p[0][0]) || !(0.087489..114.589).contains(&p[1][1]) || p[2][0].abs()>=0.05 || p[2][1].abs()>=0.05 || p[2][2]<=0. || p[3][2]<=0.{return None}
 // z_ndc = -P22 + P32/z_distance; finite reversed-Z planes at 1 and 0.
 let (near,far)=(p[3][2]/(1.+p[2][2]),p[3][2]/p[2][2]);if !(far>near && near>0. && far.is_finite() && far < f32::MAX as f64){return None}
 let mut zero=p;zero[2][0]=0.;zero[2][1]=0.;
 Some(Lens{near,far,vertical_fov:2.*(1./p[1][1]).atan(),aspect:p[1][1]/p[0][0],zero,j:[p[2][0],p[2][1]]})
}
#[derive(Clone)]
pub(crate) struct Pose{
 #[cfg(any(test, feature = "diagnostics"))]
 vp_digest:[[u8;32];2],
 v:M,p:M,prev_v:M,prev_p:M,position:[f64;3],pub lens:Lens,
}
pub(crate) fn decode(b:&[u8])->Option<Pose>{
 if b.len()!=480{return None} let word=|o:usize|f32::from_le_bytes(b[o..o+4].try_into().unwrap())as f64;
 let mat=|o|std::array::from_fn(|i:usize|std::array::from_fn(|j:usize|word(o+16*i+4*j)));
 let (v,p,cw,prev_v,vp,pvp)=(mat(0usize),mat(64usize),mat(128usize),mat(224usize),mat(352usize),mat(416usize));
 let pos=[word(192),word(196),word(200)];
 if ![v,p,cw,prev_v,vp,pvp].iter().flatten().flatten().chain(pos.iter()).all(|x|x.is_finite())
    || !rotation(v) || !rotation(cw) || !rotation(prev_v) || !(0..3).all(|i|v[3][i].abs()<0.001 && cw[3][i].abs()<0.001)
    || !(0..3).all(|i|(0..3).all(|j|(v[i][j]-cw[j][i]).abs()<0.0001)) || !same(mul(v,p),vp){return None}
 // The original 480-byte fill contains the previous projection itself. Using
 // inv(previous view) * rounded VP unnecessarily contaminates the principal
 // with cancellation. Reject incoherent fills instead of synthesizing a matrix.
 let prev_p=mat(288usize);lens(prev_p)?;if !same(mul(prev_v,prev_p),pvp){return None}let lens=lens(p)?;
 Some(Pose{
  #[cfg(any(test, feature = "diagnostics"))]
  vp_digest:[*blake3::hash(&b[352..416]).as_bytes(),*blake3::hash(&b[416..480]).as_bytes()],
  v,p,prev_v,prev_p,position:pos,lens,
 })
}
/// Conservative: exact equality of observed unjittered projection, view and camera location.
/// Changing raster phase is allowed; a held input or equal reported yaw isn't a pose witness.
pub(super) fn fixed_pose(a:&Pose,b:&Pose)->bool{
    // Require both submitted projections in the current fill to match. For
    // the native same-phase encoding this compares the two original optical
    // centers under one applied shift. Other encodings may abstain; a false
    // fixed-pose witness is worse than omitting an optical calibration point.
    a.position==b.position && a.v==b.v && a.lens.zero==b.lens.zero && b.p==b.prev_p
}
#[cfg(test)]
fn continuous(prev:&Pose,cur:&Pose)->bool{
 continuity(prev,cur).is_ok()
}
#[cfg(any(test,feature="diagnostics"))]
#[derive(Debug)]
pub(super) struct OriginResiduals{
    pub world_travel:f64,pub embedded_length:f64,pub previous_basis:f64,
    pub reversed_previous_basis:f64,
    #[cfg(feature = "diagnostics")]
    pub current_basis:f64,
    #[cfg(feature = "diagnostics")]
    pub previous_transpose:f64,
    #[cfg(feature = "diagnostics")]
    pub tolerance_per_axis:f64,
}
/// Compare origin conventions without accepting any alternate one. The armed
/// trace reports lengths/errors only, never a camera position or matrix.
#[cfg(any(test,feature="diagnostics"))]
pub(super) fn origin_residuals(prev:&Pose,cur:&Pose)->OriginResiduals{
    let d=std::array::from_fn::<_,3,_>(|i|cur.position[i]-prev.position[i]);
    let v=std::array::from_fn::<_,3,_>(|i|cur.prev_v[3][i]);
    let norm=|x:[f64;3]|x[0].hypot(x[1]).hypot(x[2]);
    let error=|m:M,sign:f64,transpose:bool|norm(std::array::from_fn(|j|v[j]-sign*
        (0..3).map(|i|d[i]*if transpose{m[j][i]}else{m[i][j]}).sum::<f64>()));
    OriginResiduals{world_travel:norm(d),embedded_length:norm(v),previous_basis:error(prev.v,1.,false),
        reversed_previous_basis:error(prev.v,-1.,false),
        #[cfg(feature = "diagnostics")]
        current_basis:error(cur.v,1.,false),
        #[cfg(feature = "diagnostics")]
        previous_transpose:error(prev.v,1.,true),
        #[cfg(feature = "diagnostics")]
        tolerance_per_axis:origin_tolerance(prev,cur),
    }
}
fn origin_tolerance(prev:&Pose,cur:&Pose)->f64{
    0.0005+(0..3).map(|i|cur.position[i].abs().max(prev.position[i].abs())*f32::EPSILON as f64).sum::<f64>()*2.
}
#[cfg(any(test, feature = "diagnostics"))]
pub(super) fn continuity(prev:&Pose,cur:&Pose)->Result<(),&'static str>{
 encoded_continuity(prev,cur,false)
}
pub(super) fn encoded_continuity(prev:&Pose,cur:&Pose,df11_reverse:bool)->Result<(),&'static str>{
 if !same(prev.p,cur.prev_p){
  // Key Lento: the previous *view* can be reprojected with this frame's
  // raster phase. Permit only that observed convention and an unchanged
  // physical lens. Pair.raster still comes from the two actual frame fills.
  let current_phase=same(cur.p,cur.prev_p);
  let same_optics=prev.lens.zero==cur.lens.zero &&
      lens(cur.prev_p).is_some_and(|p|same(prev.lens.zero,p.zero));
  if !(current_phase && same_optics){
   return Err(if current_phase{"previous_projection_lens_differs"}
       else if same(prev.lens.zero,cur.prev_p){"previous_projection_unjittered"}
       else if lens(cur.prev_p).is_some_and(|p|same(prev.lens.zero,p.zero)){"previous_projection_other_phase"}
       else{"previous_projection_lens_differs"})
  }
 }
 if !(0..3).all(|i|(0..3).all(|j|small(prev.v[i][j],cur.prev_v[i][j]))){return Err("previous_view_rotation_differs")}
 // The pinned df11 native buffer encodes the signed difference in its previous
 // view as (old - new) in the old basis. Never choose a sign by whichever fits.
 (0..3).all(|j|{
  let expected=(0..3).map(|i|(cur.position[i]-prev.position[i])*prev.v[i][j]).sum::<f64>();
  let err=origin_tolerance(prev,cur);
  (cur.prev_v[3][j]-(if df11_reverse{-expected}else{expected})).abs()<=err
 }).then_some(()).ok_or("previous_world_origin_translation_differs")
}
#[derive(Clone,Copy,PartialEq,Eq,Debug)]
pub(crate) struct Stamp{pub viewport:u64,pub sequence:u64,pub history_epoch:u64}
#[derive(Clone,Copy,PartialEq,Eq,Debug)]
pub(crate) struct MotionId{pub copy:u64,pub generation:u64,pub slot:u32}
#[derive(Clone,Copy)]
pub(crate) struct Correspondence{pub raw:[f32;2],pub previous_px:[f32;2],pub current_px:[f32;2]}
/// Returned by an independent renderer convention provider (not a switch or inferred from 6 numbers).
/// SDK jitter reference must be measured in *sampling* pixels, motion correspondences in
/// top-left render pixels for the declared jittered/unjittered convention and actual RG texture.
/// World origin puts +192 in the engine world frame. No photometry is supplied by this type.
pub(crate) struct ConventionEvidence{
 pub current:Stamp,pub previous:Stamp,pub motion:MotionId,pub extent:[u32;2],
 pub evidence_id:u64,pub world_space_id:u64,pub world_origin:[f64;3],
 pub sampling_from_raster_sign:[i8;2],pub sdk_jitter_pixels:[[f32;2];2],
 pub mvec_scale:[f32;2],pub samples:[Correspondence;3],
 pub camera_motion_included:bool,pub dilated:bool,pub jittered:bool,pub invalid_mv:f32,
 pub symmetric_pinhole:bool,pub no_lens_warp:bool,
}
pub(crate) trait ConventionProvider{fn evidence(&self,previous:Stamp,current:Stamp,motion:MotionId,extent:[u32;2])->Option<ConventionEvidence>;
 /// Original per-frame evidence providers keep their existing behavior.
 fn calibrated_for(&self,_:Stamp)->bool{true}
 fn receipt(&self,_:super::calibration::Pair)->Option<super::calibration::Receipt>{None}
 fn original_pair(&self,_:super::calibration::Pair){}
}
pub(super) fn raster(p:&Pose,e:[u32;2])->[f64;2]{[-0.5*p.lens.j[0]*e[0]as f64,0.5*p.lens.j[1]*e[1]as f64]}
/// NVIDIA Streamline_Sample passes PlanarView::GetPixelOffset to jitterOffset.
/// Donut View.cpp constructs P_j = P_0 * post_project_translation(+2*x/w,-2*y/h).
/// Recover that operation from the filled title matrix; never look at motion
/// samples or fit these sampling positions to the velocity convention being tested.
/// Conditional on the separately required symmetric/unwarped lens contract.
#[cfg(any(test, feature = "diagnostics"))]
pub(super) fn projected_phase(p:&Pose,e:[u32;2])->Option<[f32;2]> {
    if e.contains(&0){return None}
    let z=p.lens.zero;
    let point=[0.19,-0.37,-2.,1.];
    let ndc=|m:M|->Option<[f64;2]>{
        let v=std::array::from_fn::<_,4,_>(|j|(0..4).map(|i|point[i]*m[i][j]).sum::<f64>());
        (v.iter().all(|x|x.is_finite()) && v[3]>0.).then(||[v[0]/v[3],v[1]/v[3]])
    };
    let a=ndc(z)?;let b=ndc(p.p)?;let (x,y)=(b[0]-a[0],b[1]-a[1]);
    let mut t=I;t[3][0]=x;t[3][1]=y;
    let reconstructed=mul(z,t);
    if !(0..4).all(|i|(0..4).all(|j|(reconstructed[i][j]-p.p[i][j]).abs()<1e-10)){return None}
    let phase=[0.5*x*f64::from(e[0]),-0.5*y*f64::from(e[1])];
    phase.iter().all(|v|v.is_finite() && v.abs()<=2.).then(||phase.map(|v|v as f32))
}
// A geometric reference independent of the temporal shader and of the motion image.
// Frame N's previous view contains translation relative to N's origin; the actual
// previous projection/jitter is from frame N-1, not N's embedded previous VP.
#[cfg(any(test, feature = "diagnostics"))]
#[derive(Clone,Copy,PartialEq,Debug)]
pub(super) struct RasterMap { pub(super) mesh_vp:Option<[[u8;32];2]>,clip:M, prev_z:[f64;2] }
#[cfg(any(feature="diagnostics",test))]
#[derive(Clone,Copy)]
pub(crate) struct OriginModels([RasterMap;2]);
#[cfg(feature="diagnostics")]
pub(super) fn origin_motion(a:&Pose,b:&Pose)->Option<([f64;3],[f64;3])>{
    let delta=std::array::from_fn::<_,3,_>(|i|b.position[i]-a.position[i]);
    let len=delta[0].hypot(delta[1]).hypot(delta[2]);
    (len.is_finite() && len>origin_tolerance(a,b)).then(||(a.position,delta.map(|v|v/len)))
}
#[cfg(any(feature="diagnostics",test))]
pub(super) fn diagnostic_origins(a:&Pose,b:&Pose)->Option<OriginModels>{
    // Do not generate competing maps across a sequence/lens/rotation error.
    // Caller must also have checked the actual queue, frame, site and generation.
    if continuity(a,b)!=Err("previous_world_origin_translation_differs"){return None}
    let to_world=inv(mul(b.v,b.p))?;let mut rebased=a.v;
    for j in 0..3{rebased[3][j]=(0..3).map(|i|(b.position[i]-a.position[i])*a.v[i][j]).sum()}
    Some(OriginModels([b.prev_v,rebased].map(|v| RasterMap{
        mesh_vp:None,clip:mul(to_world,mul(v,a.p)),prev_z:[a.p[2][2],a.p[3][2]]})))
}
#[cfg(any(feature="diagnostics",test))]
impl OriginModels{
    /// Both candidates must project on screen and agree in depth with the four
    /// taps at the independent optical correspondence. No candidate can discard
    /// a high pixel residual from its own score.
    pub(crate) fn predictions(&self,e:[u32;2],xy:[u32;2],d:f32,prior:[f32;4])->Option<[[f64;2];2]>{
        Some([self.0[0].project_depth(e,xy,d,prior)?,self.0[1].project_depth(e,xy,d,prior)?])
    }
}
#[cfg(test)]
fn paired_raster_map(a:&Pose,b:&Pose)->Option<RasterMap>{
    reference_raster_map(a,b,false)
}
#[cfg(any(test, feature = "diagnostics"))]
pub(super) fn reference_raster_map(a:&Pose,b:&Pose,df11_reverse:bool)->Option<RasterMap>{
    if encoded_continuity(a,b,df11_reverse).is_err(){return None}
    let clip=mul(inv(mul(b.v,b.p))?,mul(b.prev_v,a.p));
    clip.iter().flatten().all(|x|x.is_finite()).then_some(RasterMap{mesh_vp:
        // Relative raster correction only. No absolute optical-center or jitter convention.
        (df11_reverse && fixed_pose(a,b) && a.v==b.prev_v && b.vp_digest[0]==b.vp_digest[1])
          .then_some([a.vp_digest[0],b.vp_digest[1]]),clip,prev_z:[a.p[2][2],a.p[3][2]]})
}
#[cfg(any(test, feature = "diagnostics"))]
impl RasterMap {
    pub(super) fn corroborate(&self,e:[u32;2],xy:[u32;2],d:f32,optical:[f64;2],prior:[f32;4])->Option<[f64;2]>{
        let delta=self.project_depth(e,xy,d,prior)?;
        (optical.iter().all(|x|x.is_finite()) && (delta[0]-optical[0]).hypot(delta[1]-optical[1])<=0.55).then_some(delta)
    }
    pub(super) fn screen_prediction(&self,e:[u32;2],xy:[u32;2],d:f32)->Option<([f64;2],f64,bool)>{
        if e.contains(&0) || xy[0]>=e[0] || xy[1]>=e[1] ||
            !(d>0. && d<1.){return None}
        let [w,h]=e.map(f64::from);
        let [x,y]=xy.map(|k|f64::from(k)+0.5);
        let v=[2.*x/w-1.,1.-2.*y/h,f64::from(d),1.];
        let t:[f64;4]=std::array::from_fn(|j|(0..4).map(|i|v[i]*self.clip[i][j]).sum());
        if !t.iter().all(|a|a.is_finite()) || t[3]<=1e-12{return None}
        let z=t[2]/t[3];if !(z>0. && z<1.){return None}
        let px=0.5*(1.+t[0]/t[3])*w;let py=0.5*(1.-t[1]/t[3])*h;
        let delta=[px-x,py-y];
        let inside=(0.5..w-0.5).contains(&px)&&(0.5..h-0.5).contains(&py);
        Some((delta,z,inside))
    }
    fn project_depth(&self,e:[u32;2],xy:[u32;2],d:f32,prior:[f32;4])->Option<[f64;2]>{
        if !prior.iter().all(|&z|z>0.&&z<1.){return None}
        let (delta,z,inside)=self.screen_prediction(e,xy,d)?;if !inside{return None}
        // Require the entire previous bilinear footprint at the independently
        // tracked location to agree within 1% of the predicted view distance.
        // Reject foreground/background edges instead of interpolating across them.
        let [a,b]=self.prev_z;let distance=b/(z+a);
        if !(distance.is_finite() && distance>0.) || !prior.iter().all(|&p|{
            let prev=b/(f64::from(p)+a);prev.is_finite() && (prev-distance).abs()<=0.01*distance
        }){return None}
        Some(delta)
    }
}
fn validate(c:&ConventionEvidence,prev:&Pose,cur:&Pose,e:[u32;2])->Option<[f32;2]>{
 if c.extent!=e || e.contains(&0) || c.evidence_id==0 || c.world_space_id==0 || !c.symmetric_pinhole || !c.no_lens_warp || !c.world_origin.iter().all(|v|v.is_finite())
 || !c.camera_motion_included || !abi::motion_invalid_ok(c.invalid_mv,c.camera_motion_included){return None}
 let observed=[raster(prev,e),raster(cur,e)];let mut jitter=[0.;2];
 for axis in 0..2{
  let sign=c.sampling_from_raster_sign[axis];if !matches!(sign,-1|1) || !c.mvec_scale[axis].is_finite() || c.mvec_scale[axis]==0.{return None}
  for f in 0..2{let refpx=c.sdk_jitter_pixels[f][axis]as f64;let actual=observed[f][axis]*(sign as f64);
    if !refpx.is_finite() || (actual-refpx).abs()>0.001 || actual.abs()>2.{return None}
    if f==1{jitter[axis]=actual as f32;}}
  // A zero-to-zero axis alone cannot establish either sign.
  if (observed[0][axis]-observed[1][axis]).abs()<0.004{return None}
  if !c.samples.iter().any(|s|(s.previous_px[axis]-s.current_px[axis]).abs()>=0.25){return None}
  for s in &c.samples{
    let (h,t,raw)=(s.previous_px[axis],s.current_px[axis],s.raw[axis]);
    if ![h,t,raw].iter().all(|v|v.is_finite()) || !(0.0..e[axis]as f32).contains(&h) || !(0.0..e[axis]as f32).contains(&t){return None}
    let predicted=(raw as f64)*(c.mvec_scale[axis]as f64)*(e[axis]as f64);
    if (predicted-(h as f64-t as f64)).abs()>0.05{return None}
  }
 }
 let a=c.samples[0].current_px;let b=c.samples[1].current_px;let d=c.samples[2].current_px;
 if ((b[0]-a[0])*(d[1]-a[1])-(b[1]-a[1])*(d[0]-a[0])).abs()<1.{return None}
 Some(jitter)
}
pub(super) struct ConventionValues {pub world_origin:[f64;3],pub mvec_scale:[f32;2],pub invalid_mv:f32,pub dilated:bool,pub jittered:bool}
pub(crate) fn constants(prev:&Pose,cur:&Pose,e:[u32;2],c:&ConventionEvidence,reset:bool)->Option<abi::Constants>{
 let jitter=validate(c,prev,cur,e)?;
 constants_from_values(prev,cur,e,&ConventionValues{world_origin:c.world_origin,mvec_scale:c.mvec_scale,invalid_mv:c.invalid_mv,dilated:c.dilated,jittered:c.jittered},jitter,reset)
}
pub(super) fn constants_from_values(prev:&Pose,cur:&Pose,e:[u32;2],c:&ConventionValues,jitter:[f32;2],reset:bool)->Option<abi::Constants>{
 make_constants([prev,cur],e,c,jitter,reset,None,None)
}
/// Camera-relative world, not an assertion about title map coordinates. The fixed
/// anchor is the encoded location of a real, scoped reference camera; it does not
/// follow the current camera. Embedded old view is independently checked against
/// previous raster geometry before this convention may reach an SDK evaluation.
pub(super) fn embedded_constants(prev:&Pose,cur:&Pose,e:[u32;2],c:&ConventionValues,jitter:[f32;2],reset:bool,anchor:[f64;3])->Option<abi::Constants>{
 make_constants([prev,cur],e,c,jitter,reset,Some(anchor),None)
}
/// The input phases are the two physical authored b18 fills, not numbers derived
/// by assuming a centered lens. The current camera always uses the real prior
/// projection, even if the old view embedded in b0 uses today's phase.
pub(super) fn selected_constants(prev:&Pose,cur:&Pose,e:[u32;2],c:&ConventionValues,phase:[[f32;2];2],reset:bool,anchor:Option<[f64;3]>)->Option<abi::Constants>{
 let projections=camera_phase::split([prev.p,cur.p],cur.prev_p,phase,e)?;
 make_constants([prev,cur],e,c,phase[1],reset,anchor,Some(projections))
}
pub(super) fn native_anchor(p:&Pose)->[f64;3]{p.position}
/// This is the narrower source-driven variant, not the fitted-profile path.
/// Native geometry writes its current/previous projected endpoints using the
/// two b0 matrices from one fill. Equal full projection here makes that common
/// clip translation cancel after division by w. The previous rendered image
/// still used the previous b18; use *its* de-jittered projection for SDK reprojection.
pub(super) fn native_common_phase_constants(prev:&Pose,cur:&Pose,e:[u32;2],c:&ConventionValues,phase:[[f32;2];2],reset:bool,anchor:[f64;3])->Option<abi::Constants>{
 if cur.p!=cur.prev_p||c.jittered{return None}
 selected_constants(prev,cur,e,c,phase,reset,Some(anchor))
}
fn make_constants([prev,cur]:[&Pose;2],e:[u32;2],c:&ConventionValues,jitter:[f32;2],reset:bool,anchor:Option<[f64;3]>,projections:Option<[M;2]>)->Option<abi::Constants>{
 if encoded_continuity(prev,cur,anchor.is_some()).is_err() || e.contains(&0) || (cur.lens.aspect-e[0]as f64/e[1]as f64).abs()>0.001 ||
  !c.world_origin.iter().all(|x|x.is_finite()) || !c.mvec_scale.iter().all(|x|x.is_finite()&&*x!=0.) ||
  !abi::motion_invalid_ok(c.invalid_mv,true) || !jitter.iter().all(|j|j.is_finite()&&j.abs()<=2.){return None}
 let l=&cur.lens;let pj=lens(cur.prev_p)?;
 let [old,current]=projections.unwrap_or([if anchor.is_some(){prev.lens.zero}else{pj.zero},l.zero]);
 let to_prev=mul(inv(mul(cur.v,current))?,mul(cur.prev_v,old));let to_now=inv(to_prev)?;
 let m=|m:M|m.map(|r|r.map(|v|v as f32));let pos=std::array::from_fn(|i|
    anchor.map_or(c.world_origin[i]+cur.position[i],|a|a[i]-cur.position[i]) as f32);
 if !pos.iter().all(|v|v.is_finite()) || !(0..4).all(|i|(0..4).all(|j|(to_now[i][j]as f32).is_finite()&&(to_prev[i][j]as f32).is_finite())){return None}
 let axis=|j:usize,sign:f64|std::array::from_fn(|i|(sign*cur.v[i][j])as f32);
 let pinhole=if current[2][0].abs()+current[2][1].abs()>1e-10{
     // Optional for SR. The principal is already in both projection matrices;
     // don't describe a false centered lens or guess units for the optional hint.
     [f32::MAX;2]
 }else{[0.;2]};
 Some(abi::Constants{base:abi::BaseStructure::new(abi::CONSTANTS,2),camera_view_to_clip:m(current),clip_to_camera_view:m(inv(current)?),
  clip_to_lens_clip:m(I),clip_to_prev_clip:m(to_prev),prev_clip_to_clip:m(to_now),jitter_offset:jitter,mvec_scale:c.mvec_scale,
  camera_pinhole_offset:pinhole,camera_pos:pos,camera_up:axis(1,1.),camera_right:axis(0,1.),camera_fwd:axis(2,-1.),
  camera_near:l.near as f32,camera_far:l.far as f32,camera_fov:l.vertical_fov as f32,camera_aspect_ratio:l.aspect as f32,
  motion_vectors_invalid_value:c.invalid_mv,depth_inverted:abi::TRUE,camera_motion_included:abi::TRUE,motion_vectors_3d:abi::FALSE,
  reset:abi::boolean(reset),orthographic_projection:abi::FALSE,motion_vectors_dilated:abi::boolean(c.dilated),
  motion_vectors_jittered:abi::boolean(c.jittered),min_relative_linear_depth_object_separation:40.})
}

#[cfg(test)]
mod tests {
 use super::*;
 fn projection(j:[f64;2])->M{let (n,f)=(0.05,10000.);[[1.6620356,0.,0.,0.],[0.,2.95473,0.,0.],[j[0],j[1],n/(f-n),-1.],[0.,0.,n*f/(f-n),0.]]}
 #[test]
 fn selected_constants_preserve_the_off_axis_projection_and_optional_hint(){
    let e=[2560,1440];
    let phases=[[0.25,0.3],[-0.125,-0.35]];
    let center=[0.012,-0.003];
    let shifted=|j:[f32;2]|[center[0]-2.*f64::from(j[0])/2560.,center[1]+2.*f64::from(j[1])/1440.];
    let old=shifted(phases[0]);let now=shifted(phases[1]);
    let prev=decode(&block([0.;3],[0.;3],old,old)).unwrap();
    let cur=decode(&block([0.;3],[0.;3],now,now)).unwrap();
    let args=ConventionValues{world_origin:[0.;3],mvec_scale:[1./2560.,1./1440.],invalid_mv:f32::MAX,dilated:true,jittered:false};
    let result=selected_constants(&prev,&cur,e,&args,phases,true,Some([0.;3])).unwrap();
    assert!((f64::from(result.camera_view_to_clip[2][0])-center[0]).abs()<1e-9);
    assert!((f64::from(result.camera_view_to_clip[2][1])-center[1]).abs()<1e-9);
    assert_eq!(result.jitter_offset,phases[1]);
    assert!(crate::streamline::native_sr::camera_ok(&result,e));
    assert_eq!(result.camera_pinhole_offset,[f32::MAX;2]);
    let mut bad=result;bad.camera_pinhole_offset[1]=0.;
    assert!(!crate::streamline::native_sr::camera_ok(&bad,e));
    for r in 0..4{for c in 0..4{
        assert!((f64::from(result.clip_to_prev_clip[r][c])-I[r][c]).abs()<2e-8);
    }}
    assert!(selected_constants(&prev,&cur,e,&args,[phases[1],phases[0]],true,Some([0.;3])).is_none());
 }
 #[cfg(feature="diagnostics")]
 #[test]
 fn source_motion_requires_common_projected_phase_for_both_endpoints(){
    let e=[2560,1440];let phases=[[0.25,-0.125],[-0.125,0.375]];
    let project=|s:[f32;2]|[-2.*f64::from(s[0])/2560.,2.*f64::from(s[1])/1440.];
    let a=project(phases[0]);let b=project(phases[1]);
    let previous=decode(&block([0.;3],[0.;3],a,a)).unwrap();
    let good=decode(&block([0.;3],[0.;3],b,b)).unwrap();
    let other=decode(&block([0.;3],[0.;3],b,a)).unwrap();
    let mut args=ConventionValues{world_origin:[0.;3],mvec_scale:[1./2560.,1./1440.],invalid_mv:f32::MAX,dilated:false,jittered:false};
    assert!(native_common_phase_constants(&previous,&good,e,&args,phases,true,[0.;3]).is_some());
    assert!(native_common_phase_constants(&previous,&other,e,&args,phases,true,[0.;3]).is_none());
    args.jittered=true;assert!(native_common_phase_constants(&previous,&good,e,&args,phases,true,[0.;3]).is_none());
 }
 fn block(position:[f64;3],old:[f64;3],j:[f64;2],prior_j:[f64;2])->[u8;480]{
  let mut b=[0u8;480];let p=projection(j);
  let mut prev=I;for i in 0..3{prev[3][i]=position[i]-old[i]}
  for (o,v) in [(0,I),(64,p),(128,I),(224,prev),(288,projection(prior_j)),(352,p),(416,mul(prev,projection(prior_j)))]{
   for r in 0..4{for c in 0..4{let i=o+16*r+4*c;b[i..i+4].copy_from_slice(&(v[r][c]as f32).to_le_bytes());}}
  }
  for k in 0..3{b[192+4*k..196+4*k].copy_from_slice(&(position[k]as f32).to_le_bytes())} b
 }
 #[test] fn r14al_previous_projection_is_the_submitted_one_even_for_rotated_prior_view(){
  let mut b=block([0.;3],[0.;3],[0.0003,-0.0007],[-0.0008,0.0002]);
  let mut basis=I;let (c,s)=(0.6,0.8); basis[0]=[c,0.,-s,0.];basis[2]=[s,0.,c,0.];
  let mut old=projection([-0.0008,0.0002]);old=old.map(|r|r.map(|v|v as f32 as f64));
  for (o,v) in [(224usize,basis),(416,mul(basis,old))]{for i in 0..4{for j in 0..4{
    let n=o+16*i+4*j;b[n..n+4].copy_from_slice(&(v[i][j] as f32).to_le_bytes());}}}
  assert_eq!(decode(&b).unwrap().prev_p,old);
  // Keep submitted VP untouched and mutate only a valid principal, then remove
  // the block entirely. Neither case can authorize a reconstructed replacement.
  b[320..324].copy_from_slice(&0.005f32.to_le_bytes());assert!(decode(&b).is_none());
  b[288..352].fill(0);assert!(decode(&b).is_none());
 }
 #[test] fn r14al_different_principal_with_same_raster_phase_is_not_fixed(){
  let pos=[0.;3];let a=decode(&block(pos,pos,[0.;2],[0.;2])).unwrap();
  let phase=[0.0003,-0.0002];let b=decode(&block(pos,pos,phase,phase)).unwrap();
  assert!(fixed_pose(&a,&b));
  // Both history and current camera in this fill used the same applied shift;
  // only the current original optical center changed. Zeroing P20/21 masked it.
  let different=decode(&block(pos,pos,[phase[0]+0.0007,phase[1]],phase)).unwrap();
  assert!(!fixed_pose(&a,&different));
 }
 fn stamp(n:u64)->Stamp{Stamp{viewport:1,sequence:n,history_epoch:3}}
 #[test] fn r14n_df11_reference_uses_one_pinned_sign_in_both_pan_directions(){
    for dx in [-0.456,0.456]{
       let a=decode(&block([7.,9.,11.],[7.,9.,11.],[0.;2],[0.;2])).unwrap();
       let mut b=decode(&block([7.+dx,9.,11.],[7.,9.,11.],[0.;2],[0.;2])).unwrap();
       assert!(encoded_continuity(&a,&b,true).is_err());
       b.prev_v[3][0]= -dx;
       assert!(encoded_continuity(&a,&b,true).is_ok());
       assert!(continuity(&a,&b).is_err()); // no generic sign fallback
       b.prev_v[3][0]+=0.02;assert!(encoded_continuity(&a,&b,true).is_err());
    }
 }
 #[test] fn r14n_origin_models_use_the_same_visible_pixel_without_authorizing_a_pair(){
    let a=decode(&block([0.;3],[0.;3],[0.;2],[0.;2])).unwrap();
    let mut b=decode(&block([0.01,0.015,0.],[0.;3],[0.;2],[0.;2])).unwrap();
    b.prev_v[3]=[0.,0.,0.,1.];let map=diagnostic_origins(&a,&b).unwrap();
    let d=(a.p[3][2]/10.-a.p[2][2]) as f32;
    let rows=map.predictions([2560,1440],[1200,700],d,[d;4]).unwrap();
    assert!(rows[0][0].abs()<1e-8 && rows[0][1].abs()<1e-8);
    assert!((rows[1][0]-1280.*0.01*a.p[0][0]/10.).abs()<1e-5);
    assert!((rows[1][1]+720.*0.015*a.p[1][1]/10.).abs()<1e-5);
    assert!(map.predictions([2560,1440],[1200,700],d,[d,d,d*1.2,d]).is_none());
    assert!(paired_raster_map(&a,&b).is_none());
 }
 #[test] fn r14m_moving_origin_residuals_distinguish_wrong_sign_and_previous_origin_without_admission(){
    let a=decode(&block([10.,20.,30.],[10.,20.,30.],[0.;2],[0.;2])).unwrap();
    let mut b=decode(&block([10.625,20.5,30.],[10.,20.,30.],[0.;2],[0.;2])).unwrap();
    assert_eq!(origin_residuals(&a,&b).previous_basis,0.);
    b.prev_v[3]=[-0.625,-0.5,0.,1.];
    let h=origin_residuals(&a,&b);
    assert!(h.previous_basis>1. && h.reversed_previous_basis==0. && h.embedded_length>0.6);
    assert_eq!(continuity(&a,&b),Err("previous_world_origin_translation_differs"));
    b.prev_v[3]=[0.,0.,0.,1.];let h=origin_residuals(&a,&b);
    assert!(h.embedded_length==0. && h.world_travel>0.6);
    assert_eq!(continuity(&a,&b),Err("previous_world_origin_translation_differs"));
 }
 #[test] fn r14m_sdk_pixel_offset_is_the_projected_geometry_translation_in_top_left_pixels(){
    let mut p=decode(&block([0.;3],[0.;3],[0.00025,-0.0005],[0.00025,-0.0005])).unwrap();
    let s=projected_phase(&p,[2560,1440]).unwrap();
    assert!((s[0]+0.32).abs()<1e-5 && (s[1]+0.36).abs()<1e-5);
    let half=projected_phase(&p,[1280,720]).unwrap();assert_eq!(half,s.map(|x|x*0.5));
    p.p[1][0]+=0.01;assert!(projected_phase(&p,[2560,1440]).is_none());
 }
 #[test] fn r14l_flat_depth_reprojection_uses_real_previous_phase_and_rejects_occluders(){
  let extent=[2560,1440];let pt=[1200,710];let old=[0.00021,-0.00023];let now=[-0.00031,0.00045];
  let a=decode(&block([0.;3],[0.;3],old,old)).unwrap();
  // Previous VP embedded in this frame uses *current* phase; the previous image does not.
  let b=decode(&block([0.01,0.015,0.],[0.;3],now,now)).unwrap();
  let z=10.;let d=(b.p[3][2]/z-b.p[2][2]) as f32;
  let expected=[1280.*(0.01*a.p[0][0]/z+now[0]-old[0]),
                -720.*(0.015*a.p[1][1]/z+now[1]-old[1])];
  let x=paired_raster_map(&a,&b).unwrap();
  let p=x.corroborate(extent,pt,d,expected,[d;4]).unwrap();
  assert!((p[0]-expected[0]).abs()<1e-5 && (p[1]-expected[1]).abs()<1e-5);
  for wrong in [[d,d,d,d*1.2],[0.;4],[f32::NAN;4]]{assert!(x.corroborate(extent,pt,d,expected,wrong).is_none())}
  assert!(x.corroborate(extent,pt,d,[expected[0]+1.,expected[1]],[d;4]).is_none());
  assert!(x.corroborate(extent,pt,0.,expected,[d;4]).is_none());
  assert!(x.corroborate(extent,[2560,0],d,expected,[d;4]).is_none());
 }
 #[test]fn r14v_pan_filled_matrix_wide_projection_is_not_a_correspondence(){
     let e=[2560,1440];let xy=[1000,600];let a=decode(&block([0.;3],[0.;3],[0.;2],[0.;2])).unwrap();
     let b=decode(&block([1.,0.,0.],[0.;3],[0.;2],[0.;2])).unwrap();let z=10.;let d=(b.p[3][2]/z-b.p[2][2])as f32;
     let m=paired_raster_map(&a,&b).unwrap();let (v,_,on)=m.screen_prediction(e,xy,d).unwrap();assert!(v[0].abs()>8.1&&on);
     assert!(m.corroborate(e,xy,d,v,[d;4]).is_some());assert!(m.corroborate(e,xy,d,v,[d,d,d*1.1,d]).is_none());
     assert!(m.corroborate(e,xy,d,[v[0]+2.,v[1]],[d;4]).is_none());assert!(m.screen_prediction(e,xy,0.).is_none());
 }
 fn evidence()->ConventionEvidence{
  let sample=|x:f32,y:f32,d:[f32;2]|Correspondence{raw:d,current_px:[x,y],previous_px:[x+d[0],y+d[1]]};
  ConventionEvidence{current:stamp(2),previous:stamp(1),motion:MotionId{copy:8,generation:1,slot:10},extent:[2560,1440],evidence_id:17,world_space_id:3,world_origin:[0.;3],
   sampling_from_raster_sign:[1,1],sdk_jitter_pixels:[[-0.28414345,0.011118413],[0.,0.]],mvec_scale:[1./2560.,1./1440.],
   samples:[sample(400.,400.,[2.,3.]),sample(600.,409.,[-4.,5.]),sample(490.,200.,[4.,-2.])],
   camera_motion_included:true,dilated:false,jittered:false,invalid_mv:0.,symmetric_pinhole:true,no_lens_warp:true}
 }
 #[test] fn r14o_streamline_optional_invalid_motion_is_not_stationary_zero(){
  let j=[0.00022198707,0.00001544224];
  let a=decode(&block([2.,3.,4.],[1.,3.,4.],j,[0.;2])).unwrap();
  let b=decode(&block([3.,3.,4.],[2.,3.,4.],[0.;2],j)).unwrap();
  let mut e=evidence();e.invalid_mv=f32::MAX;
  let mut c=constants(&a,&b,e.extent,&e,false).expect("fully supplied camera motion can omit the SDK invalid-vector value");
  assert_eq!(c.motion_vectors_invalid_value,f32::MAX);
  assert!(crate::streamline::native_sr::camera_ok(&c,e.extent));
  c.camera_motion_included=abi::FALSE;
  assert!(!crate::streamline::native_sr::camera_ok(&c,e.extent));
  for bad in [-f32::MAX,f32::NAN,f32::INFINITY] {
   e.invalid_mv=bad;assert!(constants(&a,&b,e.extent,&e,false).is_none());
  }
 }
 #[test] fn paired_camera_conventions_and_no_stale_translation(){
  let j=[0.00022198707,0.00001544224];let a=decode(&block([2.,3.,4.],[1.,3.,4.],j,[0.;2])).unwrap();
  let now=block([3.,3.,4.],[2.,3.,4.],[0.;2],j);let b=decode(&now).unwrap();
  let mut e=evidence();let c=constants(&a,&b,e.extent,&e,true).unwrap();
  assert!((c.camera_near-0.05).abs()<1e-6 && (c.camera_far-10000.).abs()<0.02);
  assert_eq!(c.jitter_offset,[0.,0.]);assert_eq!(c.camera_pos,[3.,3.,4.]);assert_eq!(c.camera_fwd,[0.,0.,-1.]);
  assert_eq!(c.camera_view_to_clip[2][0],0.);assert!(c.clip_to_prev_clip[3][0].abs()>0.01 || c.clip_to_prev_clip[2][0].abs()>0.01);
  e.sampling_from_raster_sign[1]= -1;assert!(constants(&a,&b,e.extent,&e,false).is_none());e.sampling_from_raster_sign[1]=1;
  e.mvec_scale[0]= -e.mvec_scale[0];assert!(constants(&a,&b,e.extent,&e,false).is_none());
  let wrong=decode(&block([4.,3.,4.],[2.,3.,4.],[0.;2],j)).unwrap();
  assert!(!continuous(&b,&wrong));let mut corrupt=now;corrupt[352..356].copy_from_slice(&12f32.to_le_bytes());
  assert!(decode(&corrupt).is_none());assert!(decode(&now[..479]).is_none());
 }
 #[test] fn r14o_certified_embedded_pose_uses_one_fixed_world_frame_and_unjittered_previous_view(){
  let anchor=[8.,-5.,12.];let j=[0.0001,-0.0004];
  for dx in [-0.25,0.25]{
   let a=decode(&block(anchor,anchor,j,[0.;2])).unwrap();
   let mut b=decode(&block([anchor[0]+dx,anchor[1],anchor[2]],anchor,[0.;2],[0.;2])).unwrap();
   b.prev_v[3][0]= -dx;
   let values=ConventionValues{world_origin:anchor,mvec_scale:[1./2560.,1./1440.],invalid_mv:f32::MAX,dilated:false,jittered:false};
   assert!(constants_from_values(&a,&b,[2560,1440],&values,[0.;2],false).is_none());
   let c=embedded_constants(&a,&b,[2560,1440],&values,[0.;2],false,anchor).unwrap();
   assert_eq!(c.camera_pos,[(-dx) as f32,0.,0.]);
   let z=b.lens.zero;let expected=mul(inv(mul(b.v,z)).unwrap(),mul(b.prev_v,a.lens.zero));
   for i in 0..4{for k in 0..4{assert!((f64::from(c.clip_to_prev_clip[i][k])-expected[i][k]).abs()<1e-5)}}
   b.prev_v[3][0]=dx;assert!(embedded_constants(&a,&b,[2560,1440],&values,[0.;2],false,anchor).is_none());
  }
 }
 #[test]fn r14ak_static_projection_accepts_flat_surface_not_foreground_or_wrong_optical(){
    let p=[2.,3.,4.];let a=decode(&block(p,p,[0.;2],[0.;2])).unwrap();
    let m=reference_raster_map(&a,&a,true).unwrap();let xy=[400,301];let e=[2560,1440];
    assert!(m.corroborate(e,xy,0.4,[0.,0.],[0.4;4]).is_some());
    assert!(m.corroborate(e,xy,0.4,[0.,0.],[0.4,0.4,0.8,0.4]).is_none());
    assert!(m.corroborate(e,xy,0.4,[1.,0.],[0.4;4]).is_none());
    assert!(m.corroborate(e,xy,0.4,[0.,0.],[0.;4]).is_none());
 }
 #[test]fn r14ai_fixed_draw_phase_requires_actual_previous_vp_not_numeric_guess(){
    let pos=[2.,3.,4.];let phase=[0.0003,-0.0004];
    let raw_old=block(pos,pos,[0.0001,0.0004],[0.;2]);let a=decode(&raw_old).unwrap();
    let raw_now=block(pos,pos,phase,phase);let b=decode(&raw_now).unwrap();
    assert_eq!(reference_raster_map(&a,&b,true).unwrap().mesh_vp,Some([*blake3::hash(&raw_old[352..416]).as_bytes(),*blake3::hash(&raw_now[416..480]).as_bytes()]));
    assert!(reference_raster_map(&a,&b,false).unwrap().mesh_vp.is_none());
    let folded=decode(&block(pos,pos,phase,[0.0001,0.0004])).unwrap();
    assert!(reference_raster_map(&a,&folded,true).unwrap().mesh_vp.is_none());
 }
 #[test] fn previous_view_with_current_raster_phase_at_key_lento(){
  let old=[0.00022198707,0.00021544224];let now=[-0.000391,0.000490];
  let a=decode(&block([2.,3.,4.],[1.,3.,4.],old,[0.;2])).unwrap();
  let b=decode(&block([3.,3.,4.],[2.,3.,4.],now,now)).unwrap();
  assert_eq!(continuity(&a,&b),Ok(()));
  // The previous sampling phase still comes from the actual previous image, not b.prev_p.
  assert_ne!(raster(&a,[2560,1440]),raster(&b,[2560,1440]));
  let v=ConventionValues{world_origin:[0.;3],mvec_scale:[1./2560.,1./1440.],invalid_mv:0.,dilated:false,jittered:false};
  let c=constants_from_values(&a,&b,[2560,1440],&v,raster(&b,[2560,1440]).map(|x|x as f32),false).unwrap();
  assert_eq!(c.camera_view_to_clip[2][0],0.);assert_eq!(c.camera_view_to_clip[2][1],0.);
  let mut wrong=b.clone();wrong.p[0][0]*=1.1;wrong.prev_p=wrong.p;wrong.lens=lens(wrong.p).unwrap();
  assert!(continuity(&a,&wrong).is_err(),"a changed lens is not a phase convention");
  let mut wrong=b.clone();wrong.prev_v[0][0]= -1.;assert!(continuity(&a,&wrong).is_err());
  let mut wrong=b.clone();wrong.prev_v[3][0]+=1.;assert!(continuity(&a,&wrong).is_err());
  let mut wrong=b.clone();wrong.prev_p=projection([-0.001,0.001]);assert!(continuity(&a,&wrong).is_err());
 }
}
