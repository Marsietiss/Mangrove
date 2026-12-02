//! Bounded numeric correspondence only: never log/dump image patches.
//! Search is independent of the motion values. Current-to-previous, top-left image pixels.
pub(super) const SIDE:usize=25; pub(super) const PATCH:usize=625; pub(super) const COLS:usize=8;
pub(super) const ROWS:usize=6;pub(super) const COUNT:usize=COLS*ROWS;
#[derive(Clone)] pub(super) struct Tile{pub luma:Vec<f32>,pub mv:[f32;2],pub bits:[u16;2],pub xy:[u32;2]}
pub(super) fn half(u:u16)->f32{let s=if u&0x8000!=0{-1.}else{1.};let e=(u>>10)&31;let m=u&1023;
 match e{0=>s*(m as f32)*2f32.powi(-24),31=>if m==0{s*f32::INFINITY}else{f32::NAN},_=>s*(1.+m as f32/1024.)*2f32.powi(i32::from(e)-15)}}
fn score(a:&[f32],b:&[f32],a0:[i32;2],b0:[i32;2])->Option<f64>{
 // A linear bounds check alone wraps left/right taps into the adjacent row.
 if a.len()!=PATCH || b.len()!=PATCH || a0.into_iter().chain(b0).any(|v|!(-9..=9).contains(&v)){return None}
 let (mut sx,mut sy,mut xx,mut yy,mut xy)=(0.,0.,0.,0.,0.);
 for y in -3..=3{for x in -3..=3{let at=|p:[i32;2]|((12+p[1]+y)*25+12+p[0]+x)as usize;
   let (v,w)=(f64::from(*a.get(at(a0))?),f64::from(*b.get(at(b0))?));if !v.is_finite() || !w.is_finite(){return None}
   sx+=v;sy+=w;xx+=v*v;yy+=w*w;xy+=v*w;}}
 let vx=xx-sx*sx/49.;let vy=yy-sy*sy/49.;
 if vx<=1e-7*(1.+xx.abs()) || vy<=1e-7*(1.+yy.abs()){return None}
 Some((xy-sx*sy/49.)/(vx*vy).sqrt())
}
fn locate(a:&[f32],b:&[f32],at:[i32;2])->Option<([i32;2],[f64;2],f64)>{
 locate_about(a,b,at,[0,0])
}
// Target and result are patch-relative centers; the search radius is relative
// to the declared observation site. Never interpolate at a clipped boundary.
fn locate_about(a:&[f32],b:&[f32],at:[i32;2],site:[i32;2])->Option<([i32;2],[f64;2],f64)>{
 let mut scores=[-2f64;289];let mut best=(-2.,[0,0]);
 let idx=|x:i32,y:i32|((y+8)*17+x+8)as usize;
 for y in -8..=8{for x in -8..=8{if let Some(v)=score(a,b,at,[site[0]+x,site[1]+y]){scores[idx(x,y)]=v;if v>best.0{best=(v,[x,y]);}}}}
 let [x,y]=best.1;if best.0<0.93 || x.abs()>=8 || y.abs()>=8{return None}
 let mut second=-2.0f64;for j in -8..=8{for i in -8..=8{if i32::abs(i-x)>1||i32::abs(j-y)>1{second=second.max(scores[idx(i,j)]);}}}
 if best.0-second<0.035{return None}
 let sub=|l:f64,r:f64|{let curv=l-2.*best.0+r;if l<=-1.1 || r<=-1.1 || curv>=-0.001{return None}let v=0.5*(l-r)/curv;(v.abs()<=0.55).then_some(v)};
 let absolute=[site[0]+x,site[1]+y];
 Some((absolute,[f64::from(absolute[0])+sub(scores[idx(x-1,y)],scores[idx(x+1,y)])?,f64::from(absolute[1])+sub(scores[idx(x,y-1)],scores[idx(x,y+1)])?],best.0))
}
#[path="v_tap_nine.rs"]pub(super)mod tap_nine;
use crate::streamline::strict_router::director::bootstrap::collector::ImageTrack;
pub(super) const SUB_OFFSETS:[[i32;2];9]=super::evidence::subgrid::OFFSETS;

fn sub_track(prev:&[f32],cur:&[f32],site:[i32;2],texel:[u32;2])->Option<ImageTrack>{
 let (prev_at,previous,ncc)=locate_about(cur,prev,site,site)?;
 let (returned,back,reverse_ncc)=locate_about(prev,cur,prev_at,site)?;
 if returned!=site || (0..2).any(|i|(back[i]-f64::from(site[i])).abs()>0.8){return None}
 Some(ImageTrack{texel,previous_minus_current:std::array::from_fn(|i|previous[i]-f64::from(site[i])),ncc:[ncc,reverse_ncc]})
}
fn normal_depth(p:&[f32])->Option<Vec<f32>>{
 if p.len()!=PATCH || p.iter().any(|v|!v.is_finite() || !(0.0..=1.0).contains(v)){return None}
 let lo=p.iter().copied().fold(f32::INFINITY,f32::min);let hi=p.iter().copied().fold(f32::NEG_INFINITY,f32::max);
 let span=hi-lo;if span<=4e-5_f32.max(hi.abs()*1e-3){return None}
 Some(p.iter().map(|x|(x-lo)/span).collect())
}
/// Eight prespecified neighbors per tile. Color and depth register separately:
/// neither track, nor a raw/selected velocity, can choose a site or seed the other search.
pub(super) fn sub_tracks(prev:&[Tile],cur:&[Tile],depth_a:&[f32],depth_b:&[f32])->(Vec<ImageTrack>,Vec<ImageTrack>){
 let (mut color,mut depth)=(Vec::new(),Vec::new());
 if prev.len()!=COUNT || cur.len()!=COUNT{return (color,depth)}
 let depth_ok=depth_a.len()==COUNT*PATCH && depth_b.len()==COUNT*PATCH;
 for (i,(a,b)) in prev.iter().zip(cur).enumerate(){
   if a.xy!=b.xy{continue}
   let pair=if depth_ok{
     let r=i*PATCH..(i+1)*PATCH;normal_depth(&depth_a[r.clone()]).zip(normal_depth(&depth_b[r]))
   }else{None};
   for &site in &SUB_OFFSETS[1..]{
     let (Some(x),Some(y))=(b.xy[0].checked_add_signed(site[0]),b.xy[1].checked_add_signed(site[1]))else{continue};
     if let Some(t)=sub_track(&a.luma,&b.luma,site,[x,y]){color.push(t)}
     if let Some((pa,pb))=&pair && let Some(t)=sub_track(pa,pb,site,[x,y]){depth.push(t)}
   }
 }
 (color,depth)
}
pub(super) fn image_tracks(prev:&[Tile],cur:&[Tile])->Vec<(usize,ImageTrack)>{
 if prev.len()!=COUNT || cur.len()!=COUNT{return Vec::new()}
 let mut found=Vec::new();
 for(i,(a,b))in prev.iter().zip(cur).enumerate(){
   if a.xy!=b.xy{continue}
   let Some((dx,px,conf))=locate(&b.luma,&a.luma,[0,0])else{continue};
   let Some((back,backsub,back_ncc))=locate(&a.luma,&b.luma,dx)else{continue};
   if back!=[0,0] || backsub.iter().any(|x|x.abs()>0.8){continue}
   found.push((i,ImageTrack{texel:b.xy,previous_minus_current:px,ncc:[conf,back_ncc]}));
 }
 found
}
// Match *only* shape in the verified depth plane; using the color/velocity vector here
// as a search hint would create exactly the circular motion proof this probe is for.
pub(super) fn geometry_tracks(before:&[f32],now:&[f32],tiles:&[Tile])->Vec<ImageTrack>{
 if before.len()!=COUNT*PATCH || now.len()!=COUNT*PATCH || tiles.len()!=COUNT{return Vec::new()}
 let mut rows=Vec::new();
 for(i,(a,b))in before.chunks_exact(PATCH).zip(now.chunks_exact(PATCH)).enumerate(){
   // Local normalization improves conditioning for reversed Z. Refuse flat/far/noisy
   // regions before rescaling; do not infer linear distance from depth-buffer codes.
   let(Some(a),Some(b))=(normal_depth(a),normal_depth(b))else{continue};
   let Some((forward,uv,confidence))=locate(&b,&a,[0,0])else{continue};
   let Some((back,sub,c2))=locate(&a,&b,forward)else{continue};
   if back==[0,0] && sub.iter().all(|v|v.abs()<=0.8){rows.push(ImageTrack{texel:tiles[i].xy,previous_minus_current:uv,ncc:[confidence,c2]})}
 }
 rows
}
pub(super) fn report(tracks:&[(usize,ImageTrack)],cur:&[Tile],extent:[u32;2],f:u64){
 let mut rows=Vec::new();
 for &(i, ref t) in tracks{
   let Some(b)=cur.get(i)else{continue};if b.xy!=t.texel || !b.mv.iter().all(|x|x.is_finite()){continue}
   let px=t.previous_minus_current;let conf=t.ncc[0];
   tracing::info!(target:"victory_gpu::native_taa","NTMV_POINT frame={f} tile={i} current={:?} previous_minus_current_px={px:?} current_raw_rg={:?} f16_bits={:?} ncc={conf:.5} forward_backward=true scope=image_track_not_object_identity",b.xy,b.mv,b.bits);
   rows.push((i,b.xy,b.mv,px));
 }
 // Fixed spatial holdout, never tune on the held-out centers. Through-origin raw-RG model only;
 // reject tiny, spatially degenerate or non-discriminating data rather than calibrate a zero field.
 let train:Vec<_>=rows.iter().filter(|r|r.0%3!=0).collect();let test:Vec<_>=rows.iter().filter(|r|r.0%3==0).collect();
 if train.len()<4 || test.len()<2{tracing::info!(target:"victory_gpu::native_taa","NTMV_FIT frame={f} status=insufficient actual={} train={} holdout={}",rows.len(),train.len(),test.len());return}
 let mut scale=[0.;2];let mut rms=[0.;2];let mut opposition=[0.;2];let mut bias_rms=[0.;2];
 for ax in 0..2{let n=extent[ax]as f64;let mut xy=0.;let mut xx=0.;for r in &train{let x=f64::from(r.2[ax]);xy+=x*r.3[ax];xx+=x*x;}
   if xx<=1e-14 || !train.iter().any(|r|r.3[ax].abs()>=0.8) || !test.iter().any(|r|r.3[ax].abs()>=0.8){tracing::info!(target:"victory_gpu::native_taa","NTMV_FIT frame={f} status=insufficient_axis axis={ax}");return}
   let px=xy/xx;scale[ax]=px/n;let mut err=0.;let mut neg=0.;
   for r in &test{let y=f64::from(r.2[ax])*px;err+=(y-r.3[ax]).powi(2);neg+=(-y-r.3[ax]).powi(2);}
   rms[ax]=(err/test.len()as f64).sqrt();opposition[ax]=(neg/test.len()as f64).sqrt();
   let (mut bx,mut bxx)=(0.,0.);for r in &train{let v=f64::from(r.2[ax])-0.5;bx+=v*r.3[ax];bxx+=v*v;}
   if bxx<=1e-14{return}let sb=bx/bxx;bias_rms[ax]=(test.iter().map(|r|((f64::from(r.2[ax])-0.5)*sb-r.3[ax]).powi(2)).sum::<f64>()/test.len()as f64).sqrt();
 }
 let pass=(0..2).all(|a|rms[a]<0.45 && opposition[a]>rms[a]+0.8 && bias_rms[a]>rms[a]+0.2);
 tracing::info!(target:"victory_gpu::native_taa","NTMV_FIT frame={f} status={} candidate_normalized_scale={scale:?} heldout_rms_px={rms:?} opposite_rms_px={opposition:?} centered_half_rms_px={bias_rms:?} n={} camera_object_jitter_exposure=unproven",if pass{"candidate_only"}else{"rejected"},rows.len());
}

#[cfg(test)]mod tests{use super::*;
 #[test]fn r14l_match_refuses_row_wrap_in_source_and_search_windows(){
   let texture:Vec<_>=(0..PATCH).map(|i|(i%61) as f32).collect();
   for bad in [[10,0],[-10,0],[0,10],[0,-10]]{
     assert!(score(&texture,&texture,bad,bad).is_none(),"wrapped outside tile: {bad:?}");
   }
   assert!(score(&texture,&texture,[9,9],[9,9]).is_some());
 }
 #[test]fn r14l_offcenter_color_and_depth_keep_distinct_shifts_at_exact_sites(){
   let patch=|dx:i32,dy:i32,seed:u32|->Vec<f32>{
     (0..PATCH as i32).map(|k|{
       let mut z=(k%25+dx) as u32;
       z=z.wrapping_mul(0x8da6b343)^((k/25+dy) as u32).wrapping_mul(0xd8163841)^seed;
       z^=z>>16;z=z.wrapping_mul(0x7feb352d);z^=z>>15;
       (z>>8) as f32/16777216.
     }).collect()
   };
   let base=Tile{xy:[200,300],luma:vec![],mv:[f32::NAN;2],bits:[0xffff;2]};
   let mut a=vec![base.clone();COUNT];let mut b=a.clone();
   // All test observations originate in tile zero, including its off-center sites.
   for tile in &mut b[1..]{tile.xy=[400,100]}
   a[0].luma=patch(0,0,17);b[0].luma=patch(2,-1,17);
   let mut z0=vec![0.;COUNT*PATCH];let mut z1=z0.clone();
   z0[..PATCH].copy_from_slice(&patch(0,0,91));z1[..PATCH].copy_from_slice(&patch(-1,2,91));
   let (c,z)=sub_tracks(&a,&b,&z0,&z1);
   assert_eq!((c.len(),z.len()),(8,8));
   for ((c,z),off) in c.iter().zip(&z).zip(&SUB_OFFSETS[1..]){
     let xy=[200u32.checked_add_signed(off[0]).unwrap(),300u32.checked_add_signed(off[1]).unwrap()];
     assert_eq!((c.texel,z.texel),(xy,xy));
     for (got,expected) in [(c,[2.,-1.]),(z,[-1.,2.])]{
       assert!((0..2).all(|i|(got.previous_minus_current[i]-expected[i]).abs()<=0.55))
     }
   }
   z1[0]=f32::NAN;let (c,z)=sub_tracks(&a,&b,&z0,&z1);
   assert_eq!(c.len(),8);assert!(z.is_empty(),"invalid depth must not inherit color");
 }
 #[test]fn registration_does_not_select_on_invalid_or_opposite_velocity(){
   let pixel=|x:i32,y:i32|{let z=(x*139+y*307+x*y*67)as u32;((z.wrapping_mul(2654435761)>>16)&255)as f32};
   let grid=|dx,dy,mv:[f32;2]|(0..COUNT).map(|i|Tile{xy:[(i%8)as u32*320+160,(i/8)as u32*240+120],
     luma:(0..625).map(|j|pixel(j%25+dx,j/25+dy)).collect(),mv,bits:[0;2]}).collect::<Vec<_>>();
   let a=grid(0,0,[0.;2]);let b=grid(2,-3,[f32::NAN;2]);let c=grid(2,-3,[-500.,900.]);
   let (ab,ac)=(image_tracks(&a,&b),image_tracks(&a,&c));assert_eq!(ab.len(),COUNT);assert_eq!(ac.len(),COUNT);
   for ((_,l),(_,r)) in ab.iter().zip(ac){assert_eq!(l.previous_minus_current,r.previous_minus_current);
     assert!((l.previous_minus_current[0]-2.).abs()<0.55 && (l.previous_minus_current[1]+3.).abs()<0.55)}
 }
 #[test]fn tracked_sign_independent_of_vector(){
  let pixel=|x:i32,y:i32|{let z=(x*139+y*307+x*y*67)as u32;((z.wrapping_mul(2654435761)>>16)&255)as f32};
  let a:Vec<_>=(0..625).map(|i|pixel(i%25,i/25)).collect();let b:Vec<_>=(0..625).map(|i|pixel(i%25+2,i/25-3)).collect();
  assert_eq!(locate(&a,&b,[0,0]).unwrap().0,[-2,3]);assert!(locate(&[1.;625],&[1.;625],[0,0]).is_none());
  assert_eq!(half(0xbc00),-1.);assert_eq!(half(0x3800),0.5);assert!(half(0x7e00).is_nan());
 }
}
