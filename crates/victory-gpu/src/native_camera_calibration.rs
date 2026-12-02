//! Real preflight only. Fit normalized Streamline scale from independently identified,
//! unjittered previous/current top-left render-pixel correspondences. Keep empirical
//! conventions separate from each frame's camera, bound MV, held-out data and exposure.
use super::{MotionId, Stamp};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
type R<T> = Result<T, &'static str>;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Site {
    pub taa: [u8; 32],
    pub view_fmt: i32,
    pub storage_fmt: i32,
    pub extent: [u32; 2],
}
/// Semantics of the image actually tagged as SDK motion, not an assertion that
/// DLSS must reproduce the title TAA's filter/select/dilation footprint.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FieldContract {
    /// The private RG field contains the exact two values added to current
    /// pixel coordinates by the native resolve, before history filtering.
    /// This is not the original raw motion SRV.
    NativeSelectedPixels { selection_proof:[u8;32] },
    #[cfg_attr(not(test), expect(dead_code, reason = "the raw application field has no compiled independent coverage authority"))]
    ApplicationRaw { writer:[u8;32], coverage:[u8;32], reprojection:[u8;32] },
}
impl FieldContract {
    fn supported(&self,path_writer:[u8;32])->bool{
        match *self {
            Self::NativeSelectedPixels{selection_proof}=>
                selection_proof == crate::pipeline::host::SELECTED_MOTION_BLAKE3,
            Self::ApplicationRaw{writer,coverage,reprojection}=>writer==path_writer
              && [writer,coverage,reprojection].iter().all(|x|*x!=[0;32])
              && writer!=coverage && writer!=reprojection && coverage!=reprojection,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Path {
    pub site: Site,
    pub viewport: u64,
    pub output: [u32; 2],
    /// Renderer binary/settings and adapter+driver fingerprint; writer and upstream decode/ABI signature.
    pub renderer: [u8; 32],
    pub adapter: [u8; 32],
    pub writer: [u8; 32],
    pub variant: [u8; 32],
    /// Fingerprint for SR sampling/lens, dilation/invalid-vector and 2D channel contract.
    pub semantic: [u8; 32],
    pub field: FieldContract,
}
impl Path {
    pub(crate) fn valid(&self) -> bool {
        self.viewport != 0
            && !self.output.contains(&0)
            && !self.site.extent.contains(&0)
            && self.site.view_fmt == 34
            && self.site.storage_fmt == 34
            && self.field.supported(self.writer)
            && [
                self.site.taa,
                self.renderer,
                self.adapter,
                self.writer,
                self.variant,
                self.semantic,
            ]
            .iter()
            .all(|v| *v != [0; 32])
    }
}
/// A *filled and paired* camera record, not caller-provided camera constants. Created only in cam::Chain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pair {
    #[cfg(feature="diagnostics")]
    pub(super) static_map:Option<super::math::RasterMap>,
    #[cfg(feature="diagnostics")]
    pub(crate) projected_sample_px:Option<[[f32;2];2]>,
    pub(crate) lenses:[[u64;4];2],
    pub(crate) fixed_pose:bool,
    pub(super) previous: Stamp,
    pub(super) current: Stamp,
    pub(super) motion: MotionId,
    pub(super) site: Site,
    pub(super) bind: u64,
    pub(super) fill: u64,
    pub(super) queue: usize,
    pub(super) raster: [[f64; 2]; 2],
}
impl Pair {
    /// Candidate static-surface match only, not object identity, motion sign or SDK admission.
    #[cfg(feature="diagnostics")]
    pub(crate) fn static_surface_delta(&self,xy:[u32;2],depth:f32,optical:[f64;2],previous:[f32;4])->Option<[f64;2]>{
        self.static_map.as_ref()?.corroborate(self.site.extent,xy,depth,optical,previous)
    }
    #[cfg(feature="diagnostics")]
    pub(crate)fn has_pan_map(&self)->bool{self.static_map.is_some()}
    #[cfg(feature="diagnostics")]
    pub(crate) fn pan_search_hint(&self,xy:[u32;2],d:f32)->Option<([f64;2],bool)>{
        self.static_map.as_ref()?.screen_prediction(self.site.extent,xy,d).map(|x|(x.0,x.2))
    }
    #[cfg(feature="diagnostics")]
    pub(crate) fn mesh_basis(&self)->Option<([u8;32],[u8;32],[f64;2])>{
        let [a,b]=self.static_map?.mesh_vp?;
        let r=self.raster_displacements();let d=std::array::from_fn(|i|r[1][i]-r[0][i]);
        (self.fixed_pose && d.iter().all(|x|x.is_finite() && x.abs()<=1.0)).then_some((a,b,d))
    }
    pub(crate) fn raster_displacements(&self)->[[f64;2];2]{self.raster}
    pub(crate) fn stamps(&self) -> (Stamp, Stamp) {
        (self.previous, self.current)
    }
    pub(crate) fn motion(&self) -> MotionId {
        self.motion
    }
    pub(crate) fn scope(&self) -> (Site, u64, u64, usize) {
        (self.site, self.bind, self.fill, self.queue)
    }
    fn valid(self) -> bool {
        self.previous.viewport != 0
            && self.previous.viewport == self.current.viewport
            && self.previous.history_epoch != 0
            && self.previous.history_epoch == self.current.history_epoch
            && self.previous.sequence.checked_add(1) == Some(self.current.sequence)
            && self.bind != 0
            && self.fill != 0
            && self.queue != 0
            && self.motion.copy != 0
            && self.motion.generation != 0
            && self
                .raster
                .iter()
                .flatten()
                .all(|r| r.is_finite() && r.abs() <= 2.)
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Clip {
    Train,
    Holdout,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Control {
    StaticSceneMovingCamera,
    MovingObjectFixedCamera,
}
#[derive(Clone, Copy)]
pub(crate) struct Point {
    pub raw_rg: [f32; 2],
    pub current_unjittered: [f32; 2],
    pub previous_unjittered: [f32; 2],
}
#[derive(Clone)]
pub(crate) struct Observation {
    pub pair: Pair,
    /// Geometry may be measured before the SDK field/domain is authorized.
    /// Unbound rows can produce a numeric report, never an installable profile.
    pub path: Option<Path>,
    pub clip_id: u64,
    pub split: Clip,
    pub control: Control,
    /// Receipt of independent observations (unconfounded geometries/landmarks), not raw NCC alone.
    pub independent_trace: [u8; 32],
    pub sampling_px: [[f32; 2]; 2],
    pub points: Vec<Point>,
    /// Same submitted readback, matching these exact bound texture + camera identifiers.
    pub readback_queue: usize,
    pub readback_fence: u64,
    pub completed_fence: u64,
    pub field: FieldContract,
    /// Actual tagged image spans the complete admitted application grid. This is not
    /// agreement with native TAA taps; disocclusion/invalid vectors follow the measured semantics.
    pub complete_field: bool,
    pub sampled_motion: MotionId,
    pub sampled_stamp: Stamp,
    pub sampled_bind: u64,
    pub sampled_fill: u64,
}
/// Whole-clip comparison of the two maps against independent sites. One
/// preselected landmark per parent; squared errors have identical denominators.
#[derive(Clone,Copy)]
pub(crate) struct OriginCheck{
    pub anchor:[f64;3],pub direction:[f64;3],pub parents:usize,pub spatial_holdout:usize,
    pub separated:usize,pub err2:[f64;2],pub spread2:f64,
}
fn decisive(g:&OriginCheck)->bool{
    if !(6..=48).contains(&g.parents) || g.spatial_holdout<2 || g.spatial_holdout>=g.parents ||
        g.separated<3 || g.separated>g.parents || !g.anchor.iter().all(|p|p.is_finite()) ||
        (g.direction.iter().map(|x|x*x).sum::<f64>()-1.).abs()>0.001 || !g.direction.iter().all(|x|x.is_finite()) ||
        !g.err2.iter().chain([&g.spread2]).all(|x|x.is_finite() && *x>=0.) {return false}
    let rms=|x:f64|(x/g.parents as f64).sqrt();
    rms(g.spread2)>=1. && rms(g.err2[0])<=0.8 && rms(g.err2[1])-rms(g.err2[0])>=0.8
}
#[derive(Clone,Copy)]
struct OriginScope{anchor:[f64;3],stamp:Stamp,queue:usize}
#[derive(Clone,Copy)]
pub(crate) struct OriginRow{pub pair:Pair,pub split:Clip,pub check:OriginCheck}
#[cfg(all(test,feature="diagnostics"))]
#[test]
fn r14o_independent_origin_certificate_refuses_repeat_direction_and_cherrypicked_rows(){
    let h=crate::pipeline::host::SELECTED_MOTION_BLAKE3;let field=FieldContract::NativeSelectedPixels{selection_proof:h};
    let site=Site{taa:[7;32],view_fmt:34,storage_fmt:34,extent:[2560,1440]};
    let path=Path{site,viewport:9,output:[3840,2160],renderer:[1;32],adapter:[2;32],writer:h,variant:[3;32],semantic:[4;32],field};
    let stamp=|sequence|Stamp{sequence,viewport:9,history_epoch:1};let m=MotionId{copy:5,generation:3,slot:1};
    let row=|n,split|{
        let pair=Pair{static_map:None,projected_sample_px:None,lenses:[[2;4];2],fixed_pose:false,current:stamp(n+1),previous:stamp(n),motion:m,
            site,bind:3,fill:7,queue:7,raster:[[0.;2];2]};
        Observation{pair,path:Some(path),clip_id:n,split,control:Control::StaticSceneMovingCamera,independent_trace:[8;32],sampling_px:[[0.;2];2],points:vec![],
        readback_queue:7,readback_fence:10,completed_fence:10,field,complete_field:true,sampled_motion:m,sampled_stamp:stamp(n+1),sampled_bind:3,sampled_fill:7}
    };
    let obs=[row(10,Clip::Train),row(90,Clip::Holdout)];let good=OriginCheck{anchor:[1.,2.,3.],direction:[1.,0.,0.],
      parents:8,spatial_holdout:3,separated:5,err2:[0.5,40.],spread2:60.};
    let a=OriginRow{pair:obs[0].pair,split:Clip::Train,check:good};
    let b=OriginRow{pair:obs[1].pair,split:Clip::Holdout,check:OriginCheck{direction:[-1.,0.,0.],..good}};
    assert_eq!(origin_scope(&obs,&[a,b]).unwrap().anchor,good.anchor);
    assert!(origin_scope(&obs,&[a,OriginRow{check:good,..b}]).is_none());
    assert!(origin_scope(&obs,&[a,OriginRow{split:Clip::Train,..b}]).is_none());
    let rogue=row(100,Clip::Holdout); // independently captured, not selected as a static seed
    let bad=OriginRow{pair:rogue.pair,split:Clip::Holdout,check:OriginCheck{err2:[40.,0.5],..good}};
    assert!(origin_scope(&obs,&[a,b,bad]).is_none());
    assert!(!decisive(&OriginCheck{direction:[f64::NAN;3],..good}));
}
fn origin_scope(obs:&[Observation],checks:&[OriginRow])->Option<OriginScope>{
    let expected=obs.first()?.pair;
    let mut rows=Vec::new();
    for row in checks {
        let p=row.pair;let g=row.check;
        if p.site!=expected.site || p.queue!=expected.queue || p.current.viewport!=expected.current.viewport ||
            p.current.history_epoch!=expected.current.history_epoch || p.lenses!=expected.lenses{continue}
        // Never cherry-pick a strong reference when another informative clip
        // contradicted it. No-separation / no-coverage clips carry no vote.
        if g.parents<6 || g.separated<3{continue}
        if p.fixed_pose || !decisive(&g){return None}
        if let Some(o)=obs.iter().find(|o|o.control==Control::StaticSceneMovingCamera && o.pair==p && o.split==row.split){
            rows.push((o,g));
        }
    }
    for &(a,u) in &rows{for &(b,v) in &rows{
        let s=a.pair.previous;let t=b.pair.previous;
        if a.split==Clip::Train && b.split==Clip::Holdout && s.viewport==t.viewport && s.history_epoch==t.history_epoch &&
            a.pair.queue==b.pair.queue && a.pair.site==b.pair.site && a.pair.lenses==b.pair.lenses &&
            a.clip_id!=b.clip_id && (0..3).map(|i|u.direction[i]*v.direction[i]).sum::<f64>()<0.5 {
            return Some(OriginScope{anchor:u.anchor,stamp:s,queue:a.pair.queue})
        }
    }}None
}
pub(crate) enum MotionValidity {
    #[cfg_attr(not(test), expect(dead_code, reason = "only selected-field validity is supplied by the compiled collector"))]
    Explicit { value:f32, proof:[u8;32] },
    /// Only the pinned full-grid selected writer can use the optional SDK
    /// value here. Individual physical joins and both camera/object controls
    /// still have to succeed in fit(); a digest alone is never admission.
    #[cfg_attr(not(any(test, feature = "diagnostics")), expect(dead_code, reason = "selected-field calibration is supplied only by the diagnostics collector"))]
    CompleteSelected,
}
impl MotionValidity {
    fn sdk_value(&self,field:FieldContract,writer:[u8;32],extent:[u32;2])->Option<f32>{
        match (self,field) {
            (Self::Explicit{value,proof},_) if *proof!=[0;32] &&
                crate::streamline::abi::motion_invalid_ok(*value,false)=>Some(*value),
            (Self::CompleteSelected,FieldContract::NativeSelectedPixels{selection_proof})
                if selection_proof==crate::pipeline::host::SELECTED_MOTION_BLAKE3 &&
                writer==selection_proof && extent==[2560,1440]=>Some(f32::MAX),
            _=>None,
        }
    }
}
#[cfg(test)]
#[test]
fn r14o_missing_motion_marker_is_only_for_pinned_full_selected_field(){
    let h=crate::pipeline::host::SELECTED_MOTION_BLAKE3;
    let f=FieldContract::NativeSelectedPixels{selection_proof:h};let size=[2560,1440];
    let x=MotionValidity::CompleteSelected;
    assert_eq!(x.sdk_value(f,h,size),Some(f32::MAX));
    assert!(x.sdk_value(f,h,[1280,720]).is_none() && x.sdk_value(f,[0;32],size).is_none());
    assert!(x.sdk_value(FieldContract::ApplicationRaw{writer:h,coverage:[1;32],reprojection:[2;32]},h,size).is_none());
    for (value,proof,ok) in [(0.,[0;32],false),(0.,[1;32],true),(f32::MAX,[1;32],false)] {
        assert_eq!(MotionValidity::Explicit{value,proof}.sdk_value(f,h,size).is_some(),ok);
    }
}
pub(crate) struct Semantics {
    pub path: Path,
    pub validity: MotionValidity,
    pub dilated: bool,
    /// Independent evidence of dilation, symmetric lens/no warp and 2D RG
    /// without packed axes. These are not inferred from full-grid coverage.
    pub dilation_proof: [u8; 32],
    pub lens_proof: [u8; 32],
    pub channels_proof: [u8; 32],
}
#[derive(Clone, Copy)]
pub(crate) struct FitReport {
    pub frames: [usize; 2],
    pub points: [usize; 2],
    pub holdout_rms_px: f64,
    #[cfg(feature = "diagnostics")]
    pub runner_up_rms_px: f64,
    pub scale: [f32; 2],
    pub jittered: bool,
    pub sampling_sign: [i8; 2],
}
pub(crate) struct Profile {
    embedded: Option<OriginScope>,
    path: Path,
    report: FitReport,
    invalid: f32,
    dilated: bool,
}
impl Profile {
    pub(crate) fn report(&self) -> FitReport {
        self.report
    }
}
#[derive(Clone, Copy)]
struct Model {
    swap: bool,
    bias: f64,
    jit: bool,
    px: [f64; 2],
    train_rms: f64,
    rms: f64,
    max: f64,
}
fn displacement(o: &Observation, p: &Point, a: usize, j: bool) -> f64 {
    f64::from(p.previous_unjittered[a]) - f64::from(p.current_unjittered[a])
        + if j {
            o.pair.raster[0][a] - o.pair.raster[1][a]
        } else {
            0.
        }
}
fn axis_units(field: FieldContract, swap: bool, bias: f64, xx: [f64; 2], xy: [f64; 2]) -> Option<[f64; 2]> {
    if xx.iter().any(|&v| !v.is_finite() || v <= 1e-12) || xy.iter().any(|v| !v.is_finite()) {
        return None;
    }
    // The verified shader, not the calibration clip, defines this candidate's units.
    // Competing channel/bias hypotheses can still fit freely and reject a bad match.
    if matches!(field, FieldContract::NativeSelectedPixels { .. }) && !swap && bias == 0. {
        return Some([1., 1.]);
    }
    let px = [xy[0] / xx[0], xy[1] / xx[1]];
    px.iter().all(|v| v.is_finite() && *v != 0.).then_some(px)
}
fn model(obs: &[Observation], field: FieldContract, swap: bool, bias: f64, jit: bool) -> Option<Model> {
    let mut xx = [0.; 2];
    let mut xy = [0.; 2];
    for o in obs.iter().filter(|o| o.split == Clip::Train) {
        for p in &o.points {
            for a in 0..2 {
                let raw = f64::from(p.raw_rg[if swap { 1 - a } else { a }]) - bias;
                xx[a] += raw * raw;
                xy[a] += raw * displacement(o, p, a, jit);
            }
        }
    }
    let px = axis_units(field, swap, bias, xx, xy)?;
    let mut train = 0.;
    let mut nt = 0;
    for o in obs.iter().filter(|o| o.split == Clip::Train) {
        for p in &o.points {
            for a in 0..2 {
                let raw = f64::from(p.raw_rg[if swap { 1 - a } else { a }]) - bias;
                train += (raw * px[a] - displacement(o, p, a, jit)).powi(2);
                nt += 1;
            }
        }
    }
    let mut err = 0.;
    let mut max = 0f64;
    let mut n = 0;
    for o in obs.iter().filter(|o| o.split == Clip::Holdout) {
        for p in &o.points {
            for a in 0..2 {
                let e = (f64::from(p.raw_rg[if swap { 1 - a } else { a }]) - bias) * px[a]
                    - displacement(o, p, a, jit);
                err += e * e;
                max = max.max(e.abs());
                n += 1;
            }
        }
    }
    Some(Model {
        swap,
        bias,
        jit,
        px,
        train_rms: (train / nt as f64).sqrt(),
        rms: (err / n as f64).sqrt(),
        max,
    })
}
#[cfg(test)]
mod selected_units_tests {
    use super::*;
    #[test]
    fn selected_units_do_not_learn_a_wrong_gain_or_sign() {
        let selected = FieldContract::NativeSelectedPixels { selection_proof: [1;32] };
        let raw = FieldContract::ApplicationRaw {writer:[1;32],coverage:[2;32],reprojection:[3;32]};
        let xx = [4., 2.]; let xy = [-8., 1.];
        assert_eq!(axis_units(selected, false, 0., xx, xy), Some([1., 1.]));
        assert_eq!(axis_units(selected, true, 0., xx, xy), Some([-2., 0.5]));
        assert_eq!(axis_units(raw, false, 0., xx, xy), Some([-2., 0.5]));
        assert_eq!(axis_units(selected, false, 0., [3., 0.], xy), None);
    }
}
#[cfg(all(test, feature="diagnostics"))]
#[test]
fn r14r_geometry_and_sdk_authority_are_different_results(){
    let (path,mut rows)=r14ad_test_motion_observations(6);let (field,site)=(path.field,path.site);
    let report=fit_geometry(site,3,field,&rows).unwrap();
    assert_eq!(report.frames,[2,2]);assert_eq!(report.points,[8,8]);assert_eq!(report.holdout_rms_px,0.);
    let sem=Semantics{path,validity:MotionValidity::CompleteSelected,dilated:false,dilation_proof:[1;32],lens_proof:[2;32],channels_proof:[3;32]};
    assert_eq!(fit(sem,&rows,&[]).err(),Some("observations lack the measured runtime path"));
    rows[3].readback_queue=7;assert!(fit_geometry(site,3,field,&rows).is_err());
}
/// Quality thresholds are rejection bounds in pixels, not guessed values for SDK constants.
/// Pre-plan disjoint independent train & holdout clips; holdout never estimates units or jitter sign.
pub(crate) fn fit(s: Semantics, obs: &[Observation], origins:&[OriginRow]) -> R<Profile> {
    let invalid=s.validity.sdk_value(s.path.field,s.path.writer,s.path.site.extent)
        .ok_or("missing or mismatched motion validity evidence")?;
    if !s.path.valid()
        || [
            s.dilation_proof,
            s.lens_proof,
            s.channels_proof,
        ]
        .contains(&[0; 32])
    {
        return Err("independent convention evidence missing");
    }
    if obs.iter().any(|o|o.path!=Some(s.path)){return Err("observations lack the measured runtime path")}
    let report=fit_geometry(s.path.site,s.path.viewport,s.path.field,obs)?;
    let embedded=if matches!(s.path.field,FieldContract::NativeSelectedPixels{..}){
        Some(origin_scope(obs,origins).ok_or("df11 camera transform lacks disjoint moving-scene geometry")?)
    }else{None};
    Ok(Profile{embedded,path:s.path,invalid,dilated:s.dilated,report})
}

/// Numeric part of qualification. A FitReport carries no frame, profile,
/// lighting service or ability to suppress the native dispatch.
pub(crate) fn fit_geometry(site:Site,viewport:u64,field:FieldContract,obs:&[Observation])->R<FitReport>{
    if obs.len() < 4 || obs.len() > 256 {
        return Err("need bounded independent clips");
    }
    let mut frames = [0; 2];
    let mut pts = [0; 2];
    let mut kinds = [[false; 2]; 2];
    let mut control_motion = [[0f64; 2]; 2];
    let mut clips = std::collections::BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut parts: [std::collections::BTreeSet<(u64, u64)>; 2] = Default::default();
    let mut signs = [[0f64; 2]; 2];
    let mut jitter_energy = [[0f64; 2]; 2];
    let mut span = [[[0f64; 2]; 2]; 2];
    for o in obs {
        let p = o.pair;
        let ix = usize::from(o.split == Clip::Holdout);
        if !p.valid()
            || p.site != site
            || p.current.viewport != viewport
            || p.current.history_epoch != obs[0].pair.current.history_epoch
            || p.queue != obs[0].pair.queue || p.lenses!=obs[0].pair.lenses
            || o.clip_id == 0
            || !seen.insert((p.current.history_epoch, p.current.sequence))
            || o.independent_trace == [0; 32]
            || o.field != field
            || !o.complete_field
            || o.readback_queue != p.queue
            || o.readback_fence == 0
            || o.completed_fence == u64::MAX
            || o.completed_fence < o.readback_fence
            || o.sampled_motion != p.motion
            || o.sampled_stamp != p.current
            || o.sampled_bind != p.bind
            || o.sampled_fill != p.fill
            || !(3..=64).contains(&o.points.len())
            || clips.insert(o.clip_id, ix).is_some_and(|v| v != ix)
        {
            return Err("unmatched, duplicate or leaking observation");
        }
        for f in [p.previous, p.current] {
            parts[ix].insert((f.history_epoch, f.sequence));
        }
        frames[ix] += 1;
        pts[ix] += o.points.len();
        kinds[ix][usize::from(o.control == Control::MovingObjectFixedCamera)] = true;
        for a in 0..2 {
            for f in 0..2 {
                let v = f64::from(o.sampling_px[f][a]);
                let r = p.raster[f][a];
                if !v.is_finite() || v.abs() > 2. {
                    return Err("bad sampling reference");
                }
                if ix == 0 {
                    signs[a][0] += (r - v).powi(2);
                    signs[a][1] += (-r - v).powi(2);
                }
                jitter_energy[ix][a] =
                    jitter_energy[ix][a].max((p.raster[0][a] - p.raster[1][a]).abs());
            }
        }
        for v in &o.points {
            for a in 0..2 {
                let e = p.site.extent[a] as f32;
                if !v.raw_rg[a].is_finite()
                    || ![v.current_unjittered[a], v.previous_unjittered[a]]
                        .iter()
                        .all(|x| (0.0..e).contains(x))
                {
                    return Err("invalid point");
                }
                let d = displacement(o, v, a, false);
                let k = usize::from(o.control == Control::MovingObjectFixedCamera);
                control_motion[ix][k] = control_motion[ix][k].max(d.abs());
                span[ix][a][0] = span[ix][a][0].min(d);
                span[ix][a][1] = span[ix][a][1].max(d);
            }
        }
        let mut area = 0f64;
        for i in 1..o.points.len() {
            for j in i + 1..o.points.len() {
                let a = o.points[0].current_unjittered;
                let b = o.points[i].current_unjittered;
                let c = o.points[j].current_unjittered;
                area = area.max(
                    f64::from((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs(),
                );
            }
        }
        if area < 4. {
            return Err("collinear points");
        }
    }
    if !parts[0].is_disjoint(&parts[1])
        || (0..2).any(|i| {
            clips.values().filter(|&&k| k == i).count() < 2
                || frames[i] < 2
                || pts[i] < 8
                || !kinds[i].into_iter().all(|x| x)
                || control_motion[i].iter().any(|v| *v < 0.8)
                || (0..2).any(|a| {
                    jitter_energy[i][a] < 0.12 || span[i][a][0] > -0.5 || span[i][a][1] < 0.5
                })
        })
    {
        return Err("insufficient varied, independent camera/object/phase evidence");
    }
    let sampling_sign = std::array::from_fn(|a| if signs[a][0] < signs[a][1] { 1 } else { -1 });
    if obs.iter().any(|o| {
        (0..2).any(|a| {
            (0..2).any(|f| {
                (o.pair.raster[f][a] * f64::from(sampling_sign[a]) - f64::from(o.sampling_px[f][a]))
                    .abs()
                    > 0.02
            })
        })
    }) {
        return Err("unproved sampling-axis sign");
    }
    let mut models = Vec::new();
    for swap in [false, true] {
        for b in [0., 0.5] {
            for j in [false, true] {
                if let Some(m) = model(obs, field, swap, b, j) {
                    models.push(m)
                }
            }
        }
    }
    models.sort_by(|a, b| a.train_rms.total_cmp(&b.train_rms));
    let m = models.first().ok_or("insufficient raw motion")?;
    let runner = models.get(1).ok_or("no competing convention")?;
    let other = models[1..]
        .iter()
        .map(|v| v.rms)
        .fold(f64::INFINITY, f64::min);
    if models.len() != 8
        || m.swap
        || m.bias != 0.
        || m.train_rms > 0.20
        || runner.train_rms - m.train_rms < 0.08
        || m.rms > 0.20
        || m.max > 0.55
        || other - m.rms < 0.10
    {
        return Err("unrepresentable, inaccurate or ambiguous MV/jitter convention");
    }
    let scale = std::array::from_fn(|a| (m.px[a] / site.extent[a] as f64) as f32);
    if scale.iter().any(|v| !v.is_finite() || *v == 0.) {
        return Err("invalid normalized scale");
    }
    Ok(FitReport {
            frames,
            points: pts,
            scale,
            jittered: m.jit,
            sampling_sign,
            holdout_rms_px: m.rms,
            #[cfg(feature = "diagnostics")]
            runner_up_rms_px: other,
    })
}

/// Exact per-frame producer facts, supplied by the renderer before replacing the
/// original pass. An unchanged descriptor is fine: the content writer still must
/// attest this exact current frame. The guard must be revoked on rebind/cut/reuse.
pub(crate) struct FrameFacts {
    pub path: Path,
    pub previous: Stamp,
    pub current: Stamp,
    pub motion: MotionId,
    pub bind: u64,
    pub fill: u64,
    pub field: FieldContract,
    /// Actual tagged image spans the complete admitted application grid. This is not
    /// agreement with native TAA taps; disocclusion/invalid vectors follow the measured semantics.
    pub complete_field: bool,
    pub content_generation: u64,
    pub previous_scene: u64,
    pub scene: u64,
    pub cut: bool,
    pub world: u64,
    pub origin: [f64; 3],
    pub live: Arc<AtomicBool>,
}
pub(crate) trait Source: Send + Sync {
    /// May return None on cut, unknown scene, not armed, changed view or mode.
    fn current_path(&self, s: Stamp) -> Option<Path>;
    fn current(&self, p: Pair) -> Option<FrameFacts>;
    /// After real native submission + base acknowledgement; archive keyed pair for hardware preflight.
    fn original(&self, p: Pair);
}
#[derive(Clone)]
pub(crate) struct Lease {
    profile: Arc<AtomicBool>,
    frame: Arc<AtomicBool>,
}
impl Lease {
    pub(crate) fn live(&self) -> bool {
        self.profile.load(Ordering::Acquire) && self.frame.load(Ordering::Acquire)
    }
}
pub(crate) struct Receipt {
    pub(super) selected_field:bool,
    pub(super) embedded_anchor:Option<[f64;3]>,
    pub(super) values: super::math::ConventionValues,
    pub(super) jitter: [f32; 2],
    pub(super) content: (u64, u64),
    pub(super) world: u64,
    pub(super) id: u64,
    pub(super) lease: Lease,
}
struct Entry {
    profile: Profile,
    alive: Arc<AtomicBool>,
    id: u64,
}
struct State {
    active: Option<Entry>,
    next: u64,
}
pub(crate) struct Store {
    source: &'static dyn Source,
    state: Mutex<State>,
}
impl Store {
    pub(crate) const fn new(source: &'static dyn Source) -> Self {
        Self {
            source,
            state: Mutex::new(State {
                active: None,
                next: 0,
            }),
        }
    }
    pub(crate) fn replace(&self, p: Profile) -> R<u64> {
        let mut s = self.state.lock().map_err(|_| "profile lock")?;
        if let Some(old) = s.active.take() {
            old.alive.store(false, Ordering::Release)
        }
        let id = s
            .next
            .checked_add(1)
            .ok_or("calibration sequence exhausted")?;
        s.next = id;
        s.active = Some(Entry {
            profile: p,
            alive: Arc::new(AtomicBool::new(true)),
            id,
        });
        Ok(id)
    }
    fn matching(s: &mut State, k: Path) -> Option<&Entry> {
        if s.active.as_ref().is_some_and(|e| e.profile.path != k)
            && let Some(old) = s.active.take()
        {
            old.alive.store(false, Ordering::Release);
        }
        s.active.as_ref()
    }
}
impl super::ConventionProvider for Store {
    fn evidence(
        &self,
        _: Stamp,
        _: Stamp,
        _: MotionId,
        _: [u32; 2],
    ) -> Option<super::ConventionEvidence> {
        None
    }
    fn calibrated_for(&self, stamp: Stamp) -> bool {
        let Some(k) = self.source.current_path(stamp) else {
            return false;
        };
        k.viewport == stamp.viewport
            && self
                .state
                .lock()
                .ok()
                .is_some_and(|mut s| Self::matching(&mut s,k).is_some_and(|v|v.profile.embedded.is_none_or(|o|
                    o.stamp.viewport==stamp.viewport && o.stamp.history_epoch==stamp.history_epoch)))
    }
    fn original_pair(&self, p: Pair) {
        self.source.original(p)
    }
    fn receipt(&self, p: Pair) -> Option<Receipt> {
        if !p.valid() {
            return None;
        }
        let f = self.source.current(p)?;
        let mut s = self.state.lock().ok()?;
        let entry = Self::matching(&mut s, f.path)?;
        let c = &entry.profile;
        if f.path.site != p.site
            || f.path.viewport != p.current.viewport
            || f.current != p.current
            || f.previous != p.previous
            || f.motion != p.motion
            || f.bind != p.bind
            || f.fill != p.fill
            || f.content_generation == 0
            || f.world == 0
            || !f.complete_field
            || f.field != c.path.field
            || f.cut
            || f.scene == 0
            || f.previous_scene != f.scene
            || !f.origin.iter().all(|x| x.is_finite())
            || !f.live.load(Ordering::Acquire)
        {
            return None;
        }
        let jitter =
            std::array::from_fn(|a| (p.raster[1][a] * f64::from(c.report.sampling_sign[a])) as f32);
        if c.embedded.is_some_and(|v|v.stamp.viewport!=p.current.viewport ||
            v.stamp.history_epoch!=p.current.history_epoch || v.queue!=p.queue){return None}
        Some(Receipt {
            selected_field:matches!(f.field,FieldContract::NativeSelectedPixels{..}),
            embedded_anchor:c.embedded.map(|v|v.anchor),
            values: super::math::ConventionValues {
                world_origin: f.origin,
                mvec_scale: c.report.scale,
                invalid_mv: c.invalid,
                dilated: c.dilated,
                jittered: c.report.jittered,
            },
            jitter,
            content: (f.motion.copy, f.content_generation),
            world: f.world,
            id: entry.id,
            lease: Lease {
                profile: entry.alive.clone(),
                frame: f.live,
            },
        })
    }
}

#[cfg(all(test,feature="diagnostics"))]
pub(crate) fn r14ad_test_motion_observations(queue:usize)->(Path,Vec<Observation>){
    let field=FieldContract::NativeSelectedPixels{selection_proof:crate::pipeline::host::SELECTED_MOTION_BLAKE3};
    let site=Site{taa:[6;32],view_fmt:34,storage_fmt:34,extent:[2560,1440]};
    let st=|sequence|Stamp{viewport:3,history_epoch:2,sequence};
    let motion=MotionId{copy:31,slot:19,generation:17};
    let mut rows=Vec::new();
    for i in 0..4{
        let f=10*i+1;let pose=i%2==1;
        let pair=Pair{current:st(f+1),previous:st(f),lenses:[[7;4];2],fixed_pose:pose,site,bind:2,fill:4,queue,motion,
            static_map:None,projected_sample_px:None,raster:[[0.375,-0.25],[-0.375,0.25]]};
        let points=[([20.,20.],[2.,-3.]),([60.,20.],[-2.,1.]),([20.,60.],[1.,2.]),([60.,60.],[-1.,-2.])].map(|(at,d):([f32;2],[f32;2])|
            Point{raw_rg:d,current_unjittered:at,previous_unjittered:[at[0]+d[0],at[1]+d[1]]}).to_vec();
        rows.push(Observation{pair,path:None,clip_id:f,split:if i<2{Clip::Train}else{Clip::Holdout},
            control:if pose{Control::MovingObjectFixedCamera}else{Control::StaticSceneMovingCamera},
            independent_trace:[9;32],sampling_px:[[0.375,-0.25],[-0.375,0.25]],points,readback_queue:queue,readback_fence:17,
            completed_fence:18,field,complete_field:true,sampled_motion:motion,sampled_stamp:st(f+1),sampled_bind:2,sampled_fill:4});
    }
    let path=Path{site,viewport:3,output:[3840,2160],renderer:[1;32],adapter:[2;32],
        writer:crate::pipeline::host::SELECTED_MOTION_BLAKE3,variant:[3;32],semantic:[4;32],field};
    (path,rows)
}
