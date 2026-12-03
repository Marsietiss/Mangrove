//! Opt-in numerical comparisons only. No authority, geometry result, or bankable control is exported.
use super::{Book,ImageSite,Ix,geom};
use std::collections::{HashMap,HashSet};
const MAX_PAIRS:usize=32768;
const MAX_TILE:usize=8192;
const MAX_XY:usize=432; // predeclared 48 parent tiles x 9 samples, not adaptive
pub(crate) fn precopy_on()->bool{static ON:std::sync::OnceLock<bool>=std::sync::OnceLock::new();
 *ON.get_or_init(||std::env::var("VICTORY_NATIVE_OBJECT_PRECOPY").as_deref()==Ok("1")) && super::source::on()}
victory_core::launch_var!("VICTORY_NATIVE_OBJECT_PRECOPY", "0", "Numerical pre-copy comparisons of the object geometry (1; off: none; with the object source)");
type Tiny=(u16,u16);
#[derive(Default)]pub(super)struct Audit{pairs:HashMap<Tiny,Tiny>,invalid:bool,seen:HashSet<[u32;2]>,
 hist:[[[u32;3];8];2],examples:[[usize;2];2],compared:[[u32;2];2],sse:[[[f64;2];2];2],tile_refusals:usize}
fn tiny((a,b):Ix)->Option<Tiny>{Some((a.try_into().ok()?,b.try_into().ok()?))}
impl Audit {
 pub(super)fn inventory(&self,arm:u64){tracing::info!(target:"victory_gpu::native_taa",frame=arm,
  retained_pairs=self.pairs.len(),index_budget_or_collision=self.invalid,max_pairs=MAX_PAIRS,max_tile=MAX_TILE,max_sites=MAX_XY,
  "NTOBJECT_PRECOPY_SCOPE bounded diagnostic index; missing instance copy not excused");}
 fn refuse(&mut self){self.pairs.clear();self.invalid=true}
 pub(super)fn add(&mut self,old:Ix,new:Ix){
  if self.invalid{return}
  let (Some(a),Some(b))=(tiny(old),tiny(new))else{self.refuse();return};
  if self.pairs.len()==MAX_PAIRS||self.pairs.insert(b,a).is_some(){self.refuse()}
 }
 fn begin(&mut self,xy:[u32;2],n:usize)->bool{
  if self.invalid||n>MAX_XY||n==0{return false}
  if self.seen.contains(&xy){return false}
  if self.seen.len()>=n||self.seen.len()==MAX_XY{return false}
  self.seen.insert(xy)
 }
}
#[derive(Clone,Copy)]struct Row{current_z:f64,prior:Option<([f64;2],[f64;2])>}
fn inside(z:f64,v:f32)->bool{let v=f64::from(v);z>0.&&z<1.&&v>0.&&v<1.&&(z-v).abs()<=z.min(v)*0.005}
#[derive(Default)]struct Pixel{n:[usize;8],selected_attempted:bool,example:Option<([f64;2],[f32;2],[f64;2])>}
fn compare(rows:impl Iterator<Item=Row>,sample:(f32,[f32;4]),color:[f64;2],phase:[[f64;2];2],
 selected:impl FnOnce()->(usize,Option<[f32;2]>))->Pixel{
 let mut r=Pixel::default();let mut witness=None;
 for row in rows{r.n[0]+=1;
  if !inside(row.current_z,sample.0){continue}r.n[1]+=1;
  let Some((v,depth))=row.prior else{continue};r.n[2]+=1;
  if !(0..2).all(|i|v[i].is_finite()&&color[i].is_finite()&&v[i].floor()==color[i].floor()){continue}r.n[3]+=1;
  if !sample.1.iter().all(|z|inside(depth[1],*z)){continue}r.n[4]+=1;
  if (v[0]-color[0]).hypot(v[1]-color[1])>0.55{continue}r.n[5]+=1; witness=Some(v);
 }
 // Do not use the optical match, prior depth or selected vector to untangle double surfaces.
 if r.n[1]!=1||r.n[5]!=1||!phase.iter().flatten().all(|v|v.is_finite()){return r}
 let Some(v)=witness else{return r};r.selected_attempted=true;let (n,sel)=selected();r.n[6]=n;
 if let Some(s)=sel && n==1 && s.iter().all(|v|v.is_finite()){
  let e=[f64::from(s[0])-v[0],f64::from(s[1])-v[1]];
  r.n[7]=1;r.example=Some((v,s,[e[0].hypot(e[1]),(e[0]+phase[0][0]-phase[1][0]).hypot(e[1]+phase[0][1]-phase[1][1])]));
 }r
}
pub(super) struct Observation{
 pub frames:[ImageSite;2],pub xy:[u32;2],pub sample:(f32,[f32;4]),pub color:[f64;2],
 pub holdout:bool,pub phase:[[f64;2];2],pub n:usize,
}
pub(super)fn report(b:&mut Book,Observation{frames:[old,new],xy,sample,color,holdout,phase,n}:Observation,
 selected:impl FnOnce()->(usize,Option<[f32;2]>)){
 if !b.seal.as_ref().is_some_and(|(o,v,c)|*o==old&&*v==new&&!c.blocked)||b.bad!=[false;2]||!b.source_join.built(){return}
 let audit=&mut b.precopy;
 if !audit.begin(xy,n){return}let k=usize::from(holdout);
 let tile=b.index[1].area.get(&(xy[0]/64,xy[1]/64)).map(Vec::as_slice).unwrap_or(&[]);
 if tile.len()>MAX_TILE{audit.tile_refusals+=1;}else{
 let rows=tile.iter().filter_map(|&(ti,ri)|{
  let t=&b.tickets[ti];if !super::srcjoin::valid(t,new){return None}
  let c=&t.rows[ri];
  // Use exact same projected triangle/interior convention for rejecting foreground impostors.
  let (_,z)=geom::delta(c.cur,c.cur,c.cur,xy,new.extent)?;
  // Also census available same-cut current-only surfaces as vetoes; they cannot nominate an old row.
  let prior=audit.pairs.get(&tiny((ti,ri))?).and_then(|&(oi,oj)|{
   let p=&b.tickets[usize::from(oi)].rows[usize::from(oj)];geom::delta(c.cur,c.other,p.cur,xy,new.extent)});
  Some(Row{current_z:z[0],prior})
 });
 let r=compare(rows,sample,color,phase,selected);
 for(i,n) in r.n.into_iter().enumerate(){if i<6||r.selected_attempted{audit.hist[k][i][n.min(2)]+=1}}
 if let Some((geometry,s,error))=r.example {
  let moving=usize::from((geometry[0]-phase[0][0]+phase[1][0]).hypot(geometry[1]-phase[0][1]+phase[1][1])>=1.5);
  audit.compared[k][moving]+=1;for i in 0..2{audit.sse[k][moving][i]+=error[i]*error[i]}
  if audit.examples[k][moving]<2{audit.examples[k][moving]+=1;
  tracing::info!(target:"victory_gpu::native_taa",frame=old.frame,texel=?xy,holdout,geometry_px=?geometry,optical_px=?color,phase_px=?phase,
    selected_unscaled=?s,error_if_input_px=?error,accepted=0,"NTOBJECT_PRECOPY_EXAMPLE compare only; selected read last; no identity or SDK");}}
 }
 let queries=audit.seen.len();
 if queries.is_power_of_two()||queries==n{tracing::info!(target:"victory_gpu::native_taa",frame=old.frame,queries,inputs=n,scope_pairs=audit.pairs.len(),
  counts_train_holdout_still_moving=?audit.compared,squared_error_input_px_hypotheses=?audit.sse,hist_train=?audit.hist[0],hist_holdout=?audit.hist[1],tile_budget_refused=audit.tile_refusals,accepted=0,
  "NTOBJECT_PRECOPY_PIXEL [zero,once,multiple] rows: center,current_depth,prior_clip,same_floor,prior_2x2,optical,selected_lookup,finite_selected; last two rows only when attempted; within captured scopes only");}
}
#[cfg(test)]mod tests{use super::*;
 fn row()->Row{Row{current_z:0.25,prior:Some(([2.15,-1.75],[0.25,0.4]))}}
 fn run(rows:Vec<Row>,d:[f32;4],color:[f64;2],sel:impl FnOnce()->(usize,Option<[f32;2]>))->Pixel{
  compare(rows.into_iter(),(0.25,d),color,[[0.;2];2],sel)}
 fn no()->(usize,Option<[f32;2]>){panic!("selected vector read before independent uniqueness")}
 #[test]fn r14u_precopy_unscaled_prior_must_match_old_raster(){let cur=[[-0.9,-0.8,0.25,1.],[0.9,-0.8,0.25,1.],[0.,0.9,0.25,1.]];
  let old=cur.map(|mut v|{v[0]+=0.02;v});let wrong=old.map(|mut v|{v[0]*=0.45;v});
  assert!(geom::delta(cur,old,old,[49,49],[100,100]).is_some());
  assert!(geom::delta(cur,wrong,old,[49,49],[100,100]).is_none());
  let mut r=row();r.prior=None;assert_eq!(run(vec![r],[0.4;4],[2.1,-1.7],no).n,[1,1,0,0,0,0,0,0]);}
 #[test]fn r14u_precopy_occluder_depth_and_double_surfaces_refuse(){let mut bad=row();bad.current_z=0.8;
  assert_eq!(run(vec![bad],[0.4;4],[2.1,-1.7],no).n[1],0);
  assert_eq!(run(vec![row()],[0.4,0.4,0.2,0.4],[2.1,-1.7],no).n[4],0);
  let mut other=row();other.prior=None;assert!(!run(vec![other,row()],[0.4;4],[2.1,-1.7],no).selected_attempted);
  assert_eq!(run(vec![row(),row()],[0.4;4],[2.1,-1.7],no).n,[2,2,2,2,2,2,0,0]);}
 #[test]fn r14u_precopy_wrong_footprint_and_optical_refuse(){assert_eq!(run(vec![row()],[0.4;4],[1.99,-1.7],no).n[3],0);
  assert_eq!(run(vec![row()],[0.4;4],[2.97,-1.7],no).n[5],0);}
 #[test]fn r14u_precopy_selected_last_no_publication(){let p=run(vec![row()],[0.4;4],[2.1,-1.7],||(1,Some([90.,-77.])));
  assert_eq!(p.n,[1;8]);assert_eq!(p.example.unwrap().0,[2.15,-1.75]);
  for (n,v) in [(0,None),(2,None),(1,Some([f32::NAN,0.]))]{assert!(run(vec![row()],[0.4;4],[2.1,-1.7],||(n,v)).example.is_none())}}
 #[test]fn r14u_precopy_budget_duplicate_and_cut_dedup(){let mut a=Audit::default();
  assert!(!a.begin([0,0],MAX_XY+1));assert!(a.begin([0,0],2));assert!(!a.begin([0,0],2));assert!(a.begin([1,0],2));
  for i in 0..MAX_PAIRS{a.add((0,i),(1,i))}assert!(!a.invalid);a.add((0,MAX_PAIRS),(1,MAX_PAIRS));assert!(a.invalid&&a.pairs.is_empty());
  let mut b=Audit::default();b.add((1,3),(2,5));b.add((1,4),(2,5));assert!(b.invalid&&b.pairs.is_empty());}
}
