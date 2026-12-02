use super::*;
type P=[u32;2];type V=[f64;2];
/// All nine alternatives are examined before inspecting which local reference won.
fn nine<T>(center:P,off:[i32;2],mut reference:impl FnMut(P,[i32;2])->T)->Option<[(P,T);9]>{
 if center.iter().any(|v|*v==0||*v==u32::MAX)||off.iter().any(|v|!(-5..=5).contains(v)){return None}
 Some(std::array::from_fn(|i|{let x=i as i32%3-1;let y=i as i32/3-1;let p=[center[0].checked_add_signed(x).unwrap(),center[1].checked_add_signed(y).unwrap()];
 (p,reference(p,[off[0]+x,off[1]+y]))}))
}
#[cfg(test)]#[test]fn r14v_tap_all_nine_are_examined_before_using_selector_and_failed_source_never_substituted(){
 let mut visited=Vec::new();let p=[211,320];let z=nine(p,[0,5],|k,_|{visited.push(k);(k==p).then_some([3.,0.])}).unwrap();
 assert_eq!(visited.len(),9);assert_eq!(z.iter().find(|(k,_)|k==&p).unwrap().1,Some([3.,0.]));assert_eq!(z.iter().find(|(k,_)|k==&[212,320]).unwrap().1,None);
}
/// One fixed subgrid site per original tile. All 9 offsets in each spatial split, independent of the images and vectors.
fn stratum(i:usize)->usize{(i/3+(i%3)*3)%9}
#[derive(Clone,Copy)]
pub(crate) struct DonorRow{pub parent:usize,pub sub:usize,pub holdout:bool,pub dest:P,pub source:P,pub color:ImageTrack,pub depth:Option<ImageTrack>,pub selected:[f32;2],pub current_depth:f32,pub previous_depth_2x2:[f32;4],pub previous_fraction:V}
fn classify(c:Option<ImageTrack>,z:Option<ImageTrack>)->usize{match(c,z){
 (None,None)=>1,(None,Some(_))=>2,(Some(_),None)=>3,(Some(c),Some(z))=>if (c.previous_minus_current[0]-z.previous_minus_current[0]).hypot(c.previous_minus_current[1]-z.previous_minus_current[1])<=0.55{0}else{4}}}
fn raw_at(old:&[f32],now:&[f32],tile:P,p:P,color:ImageTrack)->Option<(f32,[f32;4],V)>{
 if old.len()!=PATCH||now.len()!=PATCH||color.texel!=p||!color.previous_minus_current.iter().all(|v|v.is_finite()&&v.abs()<8.){return None}
 let q:[i64;2]=std::array::from_fn(|j|i64::from(p[j])-i64::from(tile[j])+(SIDE/2)as i64);
 if q.iter().any(|&v|!(0..SIDE as i64).contains(&v)){return None}
 let to:V=std::array::from_fn(|i|q[i]as f64+color.previous_minus_current[i]);
 if to.iter().any(|v|!(0.0..(SIDE-1)as f64).contains(v)){return None}
 let [x,y]=to.map(|v|v.floor()as usize);let j=y*SIDE+x;
 let current=now[q[1]as usize*SIDE+q[0]as usize];let prior=[old[j],old[j+1],old[j+SIDE],old[j+SIDE+1]];
 (prior.iter().chain([&current]).all(|v|(0.0..=1.0).contains(v))).then_some((current,prior,to.map(|v|v-v.floor())))
}
pub(in super::super)fn report(frame:u64,[a,b]:[&[Tile];2],[da,db]:[&[f32];2],points:&[ImageTrack],z:&[ImageTrack],
 samples:&[(P,[u32;2])],taps:&[(P,P)])->Vec<DonorRow>{
 let mut rows=Vec::with_capacity(COUNT);
 if a.len()!=COUNT||b.len()!=COUNT||da.len()!=COUNT*PATCH||db.len()!=COUNT*PATCH||samples.len()!=COUNT*9||taps.len()>COUNT*9{return rows}
 // Rejection buckets: tile/geometry, sample metadata, no address, duplicate, outside nine, overlapping patch,
 // non-finite selected, no raw depth footprint. Track outcome 0=agree,1=both absent,2=color absent,3=depth absent,4=disagree.
 let(mut rejected,mut outcomes,mut alternatives,mut scheduled,mut known,mut got)=([[0usize;8];2],[[0usize;5];2],[[0usize;5];2],[0usize;2],[0usize;2],[0usize;2]);
 for (i,(old,cur))in a.iter().zip(b).enumerate(){let sub=stratum(i);let holdout=super::super::evidence::subgrid::holdout(i*9+sub);let k=usize::from(holdout);scheduled[k]+=1;
  let off=SUB_OFFSETS[sub];let Some(xy)=super::super::evidence::subgrid::texel(cur.xy,sub)else{rejected[k][0]+=1;continue};
  if old.xy!=cur.xy||old.luma.len()!=PATCH||cur.luma.len()!=PATCH{rejected[k][0]+=1;continue}
  let (sxy,bits)=samples[i*9+sub];if sxy!=xy{rejected[k][1]+=1;continue}
  let mut it=taps.iter().filter(|t|t.0==xy);let Some(&(_,q))=it.next()else{rejected[k][2]+=1;continue};if it.next().is_some(){rejected[k][3]+=1;continue}
  if (0..2).any(|j|xy[j].abs_diff(q[j])>1)||xy.iter().any(|&v|v==0||v==u32::MAX){rejected[k][4]+=1;continue}
  if a.iter().zip(b).enumerate().any(|(n,(l,r))|n!=i&&[l.xy,r.xy].iter().any(|p|p[0].abs_diff(q[0])<=SIDE as u32/2 && p[1].abs_diff(q[1])<=SIDE as u32/2)){rejected[k][5]+=1;continue}
  known[k]+=1;
  let j=i*PATCH;let za=&da[j..j+PATCH];let zb=&db[j..j+PATCH];let depth_pair=normal_depth(za).zip(normal_depth(zb));
  let Some(refs)=nine(xy,off,|p,at|{
   let co=sub_track(&old.luma,&cur.luma,at,p);
   let de=depth_pair.as_ref().and_then(|(a,b)|sub_track(a,b,at,p));
   alternatives[k][classify(co,de)]+=1;(co,de)
  })else{rejected[k][0]+=1;continue};
  let Some((_,(co,de)))=refs.into_iter().find(|v|v.0==q)else{rejected[k][4]+=1;continue};
  let state=classify(co,de);outcomes[k][state]+=1;
  let sel=bits.map(f32::from_bits);
  let ctr=|r:&[ImageTrack]|r.iter().find(|t|t.texel==xy).map(|t|t.previous_minus_current);
  let report_track=|t:Option<ImageTrack>|t.map(|v|(v.previous_minus_current,v.ncc));
  tracing::info!(target:"victory_gpu::native_taa",frame,parent=i,sub,holdout,dest=?xy,source=?q,state,
    source_color=?report_track(co),source_depth=?report_track(de),center_color=?ctr(points),center_depth=?ctr(z),selected_bits=?bits,
    "NTTAP_DONOR measured alternatives independently of the selected vector; center is descriptive only");
  // No match in the depth texture does not imply zero motion or unusable raw depth.
  // Preserve these rows separately for the original camera projection & depth-visibility check.
  if !matches!(state,0|3){continue}
  let Some(color)=co else{continue};let depth=de;
  if !sel.iter().all(|v|v.is_finite()){rejected[k][6]+=1;continue}
  let Some((current_depth,previous_depth_2x2,previous_fraction))=raw_at(za,zb,cur.xy,q,color)else{rejected[k][7]+=1;continue};
  if depth.is_some(){got[k]+=1;}rows.push(DonorRow{parent:i,sub,holdout,dest:xy,source:q,color,depth,selected:sel,current_depth,previous_depth_2x2,previous_fraction});
  tracing::info!(target:"victory_gpu::native_taa",frame,parent=i,sub,holdout,dest=?xy,source=?q,source_flow_px=?depth.map(|z|z.previous_minus_current),independent_depth_track=depth.is_some(),
   source_color_px=?color.previous_minus_current,center_depth_flow_px=?ctr(z),selected_unscaled=?sel,current_depth,?previous_depth_2x2,?previous_fraction,
   "NTTAP_DONOR_FOOTPRINT actual sampled depths at color match; optional depth flow is never inferred");
 }
 tracing::info!(target:"victory_gpu::native_taa",frame,?scheduled,?known,?got,?rejected,?outcomes,?alternatives,
   "NTTAP_FLOW_END per spatial split: track states agree/both-missing/color-missing/depth-missing/disagree; rejects tile/sample/no-tap/duplicate/outside/overlap/value/footprint");
 rows
}
#[cfg(test)]mod donor_repairs{
 use super::*;
 fn pattern(x:i32,y:i32,s:u32)->f32{
  if y<15{return 0.3}
  let n=(x as u32).wrapping_mul(0x9e3779b1)^(y as u32).wrapping_mul(0x85ebca77)^s;
  let h=(n^(n>>16)).wrapping_mul(0xc2b2ae3d);
  0.05+0.9*((h^(h>>13))%1021)as f32/1021.
 }
 fn testpair(seed:u32)->(Vec<f32>,Vec<f32>){
  let f=|shift:i32|(0..PATCH).map(|j|pattern((j%SIDE)as i32+shift,(j/SIDE)as i32,seed)).collect();
  (f(0),f(2))
 }
 #[test]fn r14aj_donor_actual_patch_bad_center_real_neighbor_and_no_substitution(){
  let (pa,pb)=testpair(123);let (za,zb)=testpair(456);let base=[200,160];
  let mk=|i:usize,v:&[f32]|Tile{xy:[base[0]+100*i as u32,base[1]],mv:[0.;2],bits:[0;2],luma:v.to_vec()};
  let a=(0..COUNT).map(|i|mk(i,&pa)).collect::<Vec<_>>();
  let b=(0..COUNT).map(|i|mk(i,&pb)).collect::<Vec<_>>();
  let da=za.repeat(COUNT);let db=zb.repeat(COUNT);
  let samples=(0..COUNT).flat_map(|i|(0..9).map({let b=&b;move |sub|(super::super::super::evidence::subgrid::texel(b[i].xy,sub).unwrap(),[0x3f800000,0xc0000000])})).collect::<Vec<_>>();
  assert!(sub_track(&pa,&pb,[0,0],base).is_none(),"the center has no admissible two-way match");
  let donor=[200,161];
  assert!(sub_track(&pa,&pb,[0,1],donor).is_some(),"the extra row is trackable");
  let run=|t:&[(P,P)]|report(99,[&a,&b],[&da,&db],&[],&[],&samples,t);
  let good=run(&[(base,donor)]);assert_eq!(good.len(),1);let g=&good[0];
  assert_eq!((g.parent,g.sub,g.holdout,g.dest,g.source),(0,0,true,base,donor));assert_eq!(g.selected,[1.,-2.]);
  assert!(g.color.previous_minus_current[0]>1.5 && g.depth.unwrap().previous_minus_current[0]>1.5);
  assert_eq!(g.current_depth,zb[13*SIDE+12]);
  let prev=[12.+g.color.previous_minus_current[0],13.+g.color.previous_minus_current[1]];
  let tl=prev[1].floor()as usize*SIDE+prev[0].floor()as usize;
  assert_eq!(g.previous_depth_2x2,[za[tl],za[tl+1],za[tl+SIDE],za[tl+SIDE+1]]);
  assert_eq!(g.previous_fraction,prev.map(|z|z-z.floor()));
  assert!(run(&[(base,base)]).is_empty(),"untracked actual donor is never replaced by trackable neighbor");
  assert!(run(&[(base,donor),(base,donor)]).is_empty());
  assert!(run(&[(base,[200,162])]).is_empty());
 }
 #[test]fn r14ak_flat_depth_retains_raw_footprint_not_a_motion_measurement(){
  let (pa,pb)=testpair(123);let base=[200,160];let donor=[200,161];
  let mk=|i:usize,v:&[f32]|Tile{xy:[base[0]+100*i as u32,base[1]],mv:[0.;2],bits:[0;2],luma:v.to_vec()};
  let a=(0..COUNT).map(|i|mk(i,&pa)).collect::<Vec<_>>();let b=(0..COUNT).map(|i|mk(i,&pb)).collect::<Vec<_>>();
  let z=vec![0.375;COUNT*PATCH];let samples=(0..COUNT).flat_map(|i|(0..9).map({let b=&b;move |sub|(super::super::super::evidence::subgrid::texel(b[i].xy,sub).unwrap(),[0,0])})).collect::<Vec<_>>();
  let rows=report(49,[&a,&b],[&z,&z],&[],&[],&samples,&[(base,donor)]);assert_eq!(rows.len(),1);
  assert_eq!(rows[0].source,donor);assert!(rows[0].depth.is_none());assert_eq!(rows[0].previous_depth_2x2,[0.375;4]);assert!(rows[0].color.previous_minus_current[0]>1.5);
 }
 #[test]fn r14aj_donor_schedule_covers_grid_and_splits_before_values(){
  let mut seen=[[0usize;9];2];for i in 0..COUNT{seen[usize::from(i%3==0)][stratum(i)]+=1;}
  assert_eq!(seen[0].iter().sum::<usize>(),32);assert_eq!(seen[1].iter().sum::<usize>(),16);
  assert!(seen.iter().flatten().all(|&v|v>=1));assert_eq!(COUNT*9,432);
 }
}
#[cfg(test)]mod donor_limits{
 use super::*;
 #[test]fn r14aj_donor_rejects_wrong_or_incomplete_footprint_and_counts_disagreement(){
  let p=[100,100];let c=ImageTrack{texel:p,previous_minus_current:[1.2,-2.3],ncc:[1.;2]};
  let y=ImageTrack{previous_minus_current:[3.,4.],..c};
  assert_eq!([classify(Some(c),Some(c)),classify(None,None),classify(None,Some(c)),classify(Some(c),None),classify(Some(c),Some(y))],[0,1,2,3,4]);
  let old=vec![0.4;PATCH];let now=vec![0.8;PATCH];assert!(raw_at(&old,&now,p,p,c).is_some());
  assert!(raw_at(&old,&now,p,[101,100],c).is_none());
  let mut bad=old.clone();bad[9*SIDE+13]=f32::NAN;assert!(raw_at(&bad,&now,p,p,c).is_none());
  let e=[112,100];assert!(raw_at(&old,&now,p,e,ImageTrack{texel:e,..c}).is_none());
 }
 #[test]fn r14aj_donor_full_grid_is_bounded_one_unique_row_per_tile(){
  use std::time::Instant;let (mut a,mut b,mut da,mut db,mut samples,mut taps)=(vec![],vec![],vec![],vec![],vec![],vec![]);
  let tex=|j:usize,s:u32|{let h=(j as u32+s).wrapping_mul(0x9e3779b1);let h=(h^(h>>13)).wrapping_mul(0x85ebca77);((h^(h>>16))%1021)as f32/1021.};
  for i in 0..COUNT{let xy=[100+100*(i%COLS)as u32,100+100*(i/COLS)as u32];
   let v=|delta:usize,s:u32|(0..PATCH).map(|j|tex(j+if j%SIDE<SIDE-1{delta}else{0},s)).collect::<Vec<_>>();
   a.push(Tile{xy,luma:v(0,12),bits:[0;2],mv:[0.;2]});b.push(Tile{xy,luma:v(1,12),bits:[0;2],mv:[0.;2]});
   da.extend(v(0,100));db.extend(v(1,100));for sub in 0..9{let p=super::super::super::evidence::subgrid::texel(xy,sub).unwrap();samples.push((p,[0,0]));taps.push((p,[p[0]+1,p[1]]));}
  }
  let timer=Instant::now();let rows=report(101,[&a,&b],[&da,&db],&[],&[],&samples,&taps);
  eprintln!("48-tile full budget (all 432 original taps valid): {:?}, accepted {}",timer.elapsed(),rows.len());
  assert_eq!(rows.len(),48);assert_eq!(rows.iter().filter(|r|r.holdout).count(),16);
  assert_eq!(rows.iter().map(|r|r.parent).collect::<std::collections::HashSet<_>>().len(),48);
 }
}
