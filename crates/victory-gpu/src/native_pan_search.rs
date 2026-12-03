//! CPU-only diagnostic. A camera prediction chooses a *captured* old tile, not an optical answer.
//! No velocity samples, mutable GPU resources, SDK output enter the search. Only fully corroborated rows can be handed to the existing fitter.
use super::{ImageSite,Frame,cal,cam,subgrid,image_ack_at,physical_image_reference,image_anchor,access};
use std::{collections::VecDeque,sync::{OnceLock,atomic::{AtomicUsize,Ordering}}};
const N:usize=48;const P:usize=625;const W:i32=25;
pub(crate) fn on()->bool{static ON:OnceLock<bool>=OnceLock::new();*ON.get_or_init(||std::env::var("VICTORY_NATIVE_PAN_SEARCH").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_NATIVE_PAN_SEARCH", "0", "The CPU-only pan search over captured old tiles (1; off: none)");
static HELD:AtomicUsize=AtomicUsize::new(0);
pub(crate)struct Frozen{xy:[[u32;2];N],l:[Vec<f32>;2],z:[Vec<f32>;2]}
impl Drop for Frozen{fn drop(&mut self){HELD.fetch_sub(1,Ordering::Relaxed);}}
impl Frozen{
 pub(crate)fn new<'a>(a:impl Iterator<Item=([u32;2],&'a[f32])>,b:impl Iterator<Item=([u32;2],&'a[f32])>,za:&[f32],zb:&[f32])->Option<Self>{
  if za.len()!=N*P||zb.len()!=N*P{return None}
  HELD.fetch_update(Ordering::Relaxed,Ordering::Relaxed,|n|(n<2).then_some(n+1)).ok()?;
  let mut f=Self{xy:[[0;2];N],l:[Vec::with_capacity(N*P),Vec::with_capacity(N*P)],z:[za.to_vec(),zb.to_vec()]};
  let(mut a,mut b)=(a,b);for i in 0..N{let(x,ra)=a.next()?;let(y,rb)=b.next()?;
   if x!=y||ra.len()!=P||rb.len()!=P{return None}f.xy[i]=x;f.l[0].extend(ra);f.l[1].extend(rb);}
  (a.next().is_none()&&b.next().is_none()).then_some(f)
 }
}
type XY=[u32;2];type Row=(usize,XY,[f64;2]);
type Measured=(usize,XY,XY,[f64;2]); // tile, selected-output address, true image/depth address, independent delta
pub(super)fn unique_source(taps:&[(XY,XY)],dst:XY)->Option<XY>{
 let mut q=taps.iter().filter(|a|a.0==dst);let src=q.next()?.1;
 (q.next().is_none()&&(0..2).all(|i|src[i].abs_diff(dst[i])<=1)).then_some(src)
}
// All optical positions are at the selected source; the two stored components are read at the destination.
// Multiple destinations selecting the same source do not gain extra votes.
fn source_landmarks(fixed:bool,shift:[[f64;2];2],rows:&[Measured],taps:&[(XY,XY)]) -> Option<Vec<(XY,[f32;2],[f32;2])>>{
 let mut refs=std::collections::BTreeMap::new();
 for &(tile,dst,src,delta) in rows{
  if unique_source(taps,dst)!=Some(src){continue}
  if let Some((t,d,v))=refs.get_mut(&src){
    if *t!=tile||*v!=delta{return None}*d=std::cmp::min(*d,dst);
  }else{refs.insert(src,(tile,dst,delta));}
 }
 let input:Vec<Row>=refs.iter().map(|(&src,&(tile,_,delta))|(tile,src,delta)).collect();
 super::static_landmarks::landmarks(fixed,shift,input)?.into_iter().map(|(src,now,old)|
    Some((refs.get(&src)?.1,now,old))).collect()
}
#[derive(Default)]pub(super)struct Pending{seen:bool,duplicate:bool,bank:Option<(ImageSite,ImageSite,cal::Pair,Vec<Measured>)>,last:Option<&'static str>,data:Option<(ImageSite,ImageSite,Frozen)>}
pub(crate)fn submit(o:ImageSite,n:ImageSite,f:Frozen){if !n.follows(o){return}
 tracing::info!(target:"victory_gpu::native_taa",previous=o.frame,frame=n.frame,queue=n.queue,signals=?[o.fence,n.fence],frozen_plane_bytes=480000,"NTMOTION_PAN_INPUT fenced color and authored depth on both frames; no selected field");
 access(n.frame,true,move|x|{if x.pan.seen{x.pan.duplicate=true;x.pan.bank=None;x.pan.data=None;return}x.pan.seen=true;x.pan.data=Some((o,n,f))});}
fn joined(g:&VecDeque<Frame>,i:usize,o:ImageSite,n:ImageSite)->Result<cal::Pair,&'static str>{
 let now=&g[i];let p=physical_image_reference(now,n).ok_or("current_image_camera_join")?;let old=g.iter().find(|s|s.f==o.frame).ok_or("previous_frame_not_retained")?;
 let (stamp,site)=image_ack_at(old,o).map(|a|(a.stamp,a.identity.3)).or_else(||{let q=physical_image_reference(old,o)?;Some((q.stamps().1,q.scope().0))}).ok_or("previous_image_camera_join")?;
 let complete=|f:&Frame,s:ImageSite| f.pixels.as_ref().is_some_and(|x|x.site==s&&x.q==s.queue&&x.goal==s.fence&&x.goal>0&&x.done>=x.goal&&x.done!=u64::MAX);
 let (a,b)=p.stamps();let id=|s:cam::Stamp|(s.viewport,s.history_epoch,s.sequence);
 (n.follows(o)&&complete(old,o)&&complete(now,n)&&site==p.scope().0&&p.scope().0.extent==n.extent&&
 image_anchor::contiguous(id(stamp),id(a),id(b),o.frame,n.frame)).then_some(p).ok_or("cut_scope_or_retirement_mismatch")
}
// Select by the address actually chosen by the shader, never by closeness of its vector.
#[cfg(test)]fn exact_centers(rows:Vec<Row>, taps:&[([u32;2],[u32;2])])->Vec<Row>{
 rows.into_iter().filter(|(_,xy,_)|{let mut t=taps.iter().filter(|(dst,_)|dst==xy);
  t.next().is_some_and(|(_,src)|src==xy)&&t.next().is_none()}).collect()
}
fn bank(g:&mut VecDeque<Frame>,i:usize){
 let Some((o,n,p,_))=g[i].pan.bank.as_ref() else{return};let(o,n,p)=(*o,*n,*p);
 if g[i].bad||g[i].pan.duplicate{g[i].pan.bank=None;return}
 if !g[i].optical.as_ref().is_some_and(|v|v.previous==o&&v.current==n)
 || !super::optically_joined(g,i,true)||joined(g,i,o,n)!=Ok(p)
 || !g[i].ack.as_ref().is_some_and(|a|a.r.pair()==p){return}
 let Some((_,_,_,rows))=g[i].pan.bank.take()else{return};
 let Some(s)=g[i].pixels.as_ref().and_then(|x|x.selected.as_ref())else{return};
 let count=rows.len();let Some(points)=source_landmarks(p.fixed_pose,p.raster_displacements(),&rows,&s.taps)
 else {tracing::info!(target:"victory_gpu::native_taa",frame=n.frame,count,"NTVPAN_CAMERA_BANK no eligible moving noncollinear physically selected sources");return};
 let mut h=blake3::Hasher::new();h.update(b"mangrove/optical-pan-source-and-destination/v2");h.update(&s.digest);
 for site in [o,n]{for v in [site.frame,site.token,site.seq,site.list as u64,site.queue as u64,site.fence,site.color as u64,site.velocity as u64]{h.update(&v.to_le_bytes());}}
 for (xy,now,old) in &points{for x in xy{h.update(&x.to_le_bytes());}
  for x in now.iter().chain(old){h.update(&x.to_bits().to_le_bytes());}
  for (_,_,src,d) in rows.iter().filter(|(_,k,src,_)|k==xy&&unique_source(&s.taps,*k)==Some(*src)){for x in src{h.update(&x.to_le_bytes());}for x in d{h.update(&x.to_bits().to_le_bytes());}}}
 let pts=points.len();let seed=super::StaticSeed{trace:*h.finalize().as_bytes(),points};
 let saved=super::save_camera_control(&g[i],&seed).is_some();
 tracing::info!(target:"victory_gpu::native_taa",frame=n.frame,count,pts,saved,"NTVPAN_CAMERA_BANK handed to original split-aware fitter; no duplicate or SDK admission");
}
pub(super)fn refresh(g:&mut VecDeque<Frame>){
 for i in 0..g.len(){bank(g,i);}

 for i in 0..g.len(){let Some((o,n,_))=&g[i].pan.data else{continue};let(o,n)=(*o,*n);
  let pair=match joined(g,i,o,n){Ok(p)=>p,Err(why)=>{if g[i].pan.last!=Some(why){tracing::info!(target:"victory_gpu::native_taa",frame=n.frame,why,"NTMOTION_PAN_WAIT no held camera and image join yet");g[i].pan.last=Some(why)}continue}};let Some((_,_,f))=g[i].pan.data.take()else{continue};
  if !subgrid::grid::active(n.extent).is_some_and(|grid|(0..N).all(|i|grid.at(i)==Some(f.xy[i]))){tracing::info!(target:"victory_gpu::native_taa",frame=n.frame,"NTMOTION_PAN_SKIP captured centers do not match declared grid");continue}
  let chosen=g[i].pixels.as_ref().and_then(|px|px.selected.as_ref()).filter(|s|s.taps.len()<=N*9&&super::selected_writer(&g[i]).is_some()).map(|s|s.taps.clone()).unwrap_or_default();
  if std::thread::Builder::new().name("native-pan-footprint".into()).spawn(move||report(o,n,pair,f,&chosen)).is_err(){
    tracing::info!(target:"victory_gpu::native_taa",frame=n.frame,"NTMOTION_PAN_SKIP worker unavailable");}
 }}
fn at(a:&[f32],xy:[i32;2])->Option<f64>{let[x,y]=xy;if a.len()!=P||x.abs()>12||y.abs()>12{return None}
 let v=f64::from(a[((12+y)*W+12+x)as usize]);v.is_finite().then_some(v)}
fn ncc(a:&[f32],b:&[f32],c:[i32;2],p:[i32;2])->Option<f64>{
 if c.into_iter().chain(p).any(|x|x.abs()>9){return None}let(mut x,mut y,mut xx,mut yy,mut xy)=(0.,0.,0.,0.,0.);
 for j in -3..=3{for i in -3..=3{let(l,r)=(at(a,[c[0]+i,c[1]+j])?,at(b,[p[0]+i,p[1]+j])?);x+=l;y+=r;xx+=l*l;yy+=r*r;xy+=l*r;}}
 let (vx,vy)=(xx-x*x/49.,yy-y*y/49.);if vx<=1e-7*(1.+xx)||vy<=1e-7*(1.+yy){return None}
 Some((xy-x*y/49.)/(vx*vy).sqrt())}
fn ctx_ncc(a:&[f32],b:&[f32],c:[i32;2],p:[i32;2])->Option<f64>{
 if c.into_iter().chain(p).any(|x|x.abs()>7){return None}let(mut x,mut y,mut xx,mut yy,mut xy)=(0.,0.,0.,0.,0.);
 for j in -5..=5{for i in -5..=5{let(l,r)=(at(a,[c[0]+i,c[1]+j])?,at(b,[p[0]+i,p[1]+j])?);x+=l;y+=r;xx+=l*l;yy+=r*r;xy+=l*r;}}
 let (vx,vy)=(xx-x*x/121.,yy-y*y/121.);if vx<=1e-7*(1.+xx)||vy<=1e-7*(1.+yy){return None}
 Some((xy-x*y/121.)/(vx*vy).sqrt())}
#[derive(Clone,Copy,Debug,PartialEq)]enum No{FlatOrWeak,Repeated,Boundary,Reverse}
fn locate(a:&[f32],b:&[f32],c:[i32;2])->Result<([i32;2],[f64;2]),No>{
 let mut scores=[-2.;361];let mut best=(-2.,[0,0]);let ix=|x:i32,y:i32|((y+9)*19+x+9)as usize;
 for y in -9..=9{for x in -9..=9{let s=ncc(a,b,c,[x,y]).unwrap_or(-2.);scores[ix(x,y)]=s;if s>best.0{best=(s,[x,y])}}}
 if best.0<0.93{return Err(No::FlatOrWeak)}let [x,y]=best.1;
 let second=(-9..=9).flat_map(|j|(-9..=9).map(move|i|(i,j))).filter(|(i,j)|(x-i).abs()>1||(y-j).abs()>1)
 .map(|(i,j)|scores[ix(i,j)]).fold(-2.,f64::max);if best.0-second<0.035{return Err(No::Repeated)}
 if x.abs()==9||y.abs()==9{return Err(No::Boundary)}
 let sub=|l:f64,r:f64|{let d=l-2.*best.0+r;let v=0.5*(l-r)/d;(l> -1.1&&r> -1.1&&d< -0.001&&v.abs()<=0.55).then_some(v).ok_or(No::Boundary)};
 Ok(([x,y],[f64::from(x)+sub(scores[ix(x-1,y)],scores[ix(x+1,y)])?,f64::from(y)+sub(scores[ix(x,y-1)],scores[ix(x,y+1)])?]))
}
// Recover only an ambiguous *depth* correspondence. Require both the original inner
// response and the larger 11x11 context, in both directions. Outer candidates still
// compete: an out-of-footprint strong inner response is UNKNOWN, not a free winner.
fn context_locate(a:&[f32],b:&[f32],c:[i32;2])->Result<([i32;2],[f64;2]),No>{
 if c.into_iter().any(|x|x.abs()>7){return Err(No::Boundary)}
 let mut scores=[-2.;225];let mut inner=[-2.;225];
 let ix=|x:i32,y:i32|((y+7)*15+x+7) as usize;
 let mut best=(-2.,[0i32;2]);let mut edge=-2.0f64;
 for y in -9i32..=9{for x in -9i32..=9{
   let t=ncc(a,b,c,[x,y]).unwrap_or(-2.);
   if x.abs()>7||y.abs()>7{edge=f64::max(edge,t);continue}
   let u=ctx_ncc(a,b,c,[x,y]).unwrap_or(-2.);
   let i=ix(x,y);scores[i]=u;inner[i]=t;
   let joint=t.min(u);if joint>best.0{best=(joint,[x,y]);}
 }}
 let (score,[x,y])=best;if score<0.93{return Err(No::FlatOrWeak)}
 if x.abs()>=7||y.abs()>=7 || score-edge<0.035{return Err(No::Boundary)}
 let second=(-7..=7).flat_map(|j|(-7..=7).map(move|i|(i,j))).filter(|(i,j)|(x-i).abs()>1||(y-j).abs()>1)
  .map(|(i,j)|{let k=ix(i,j);inner[k].min(scores[k])}).fold(-2.,f64::max);
 if score-second<0.035{return Err(No::Repeated)}
 let center=scores[ix(x,y)];
 let sub=|l:f64,r:f64|{let den=l-2.*center+r;let v=(l-r)*0.5/den;(l> -1.1&&r> -1.1&&den< -0.001&&v.abs()<=0.55).then_some(v).ok_or(No::Boundary)};
 Ok(([x,y],[f64::from(x)+sub(scores[ix(x-1,y)],scores[ix(x+1,y)])?,f64::from(y)+sub(scores[ix(x,y-1)],scores[ix(x,y+1)])?]))
}
fn depth_context(a:&[f32],b:&[f32],c:[i32;2])->Result<[f64;2],No>{
 let(i,v)=context_locate(a,b,c)?;let(back,rev)=context_locate(b,a,i)?;
 if back!=c||(0..2).any(|k|(rev[k]-f64::from(c[k])).abs()>0.8){return Err(No::Reverse)}Ok(v)
}
fn two_way(cur:&[f32],old:&[f32],c:[i32;2])->Result<[f64;2],No>{
 let (i,v)=locate(cur,old,c)?;let (back,sub)=locate(old,cur,i)?;
 if back!=c||(0..2).any(|a|(sub[a]-f64::from(c[a])).abs()>0.8){return Err(No::Reverse)}Ok(v)}
// Conservative hard upper bound for *any* legacy accepted optical shift within tolerance of the hint.
fn legacy_possible(off:[i32;2],delta:[f64;2])->bool{(0..2).all(|i|delta[i].abs()<=7.+0.55+0.55&&
 (delta[i]+f64::from(off[i])).abs()<=8.+0.55+0.55)}
fn taps(z:&[f32],pt:[f64;2])->Option<[f32;4]>{if !pt.iter().all(|p|p.is_finite()&&(-12.0..12.0).contains(p)){return None}
 let [x,y]=pt.map(|v|v.floor()as i32);Some([at(z,[x,y])?as f32,at(z,[x+1,y])?as f32,at(z,[x,y+1])?as f32,at(z,[x+1,y+1])?as f32])}
fn vis(delta:[f64;2],rgb:[f64;2],z:[f64;2])->bool{
 (0..2).all(|i|delta[i].floor()==rgb[i].floor())&&(delta[0]-rgb[0]).hypot(delta[1]-rgb[1])<=0.55&&
 (z[0]-rgb[0]).hypot(z[1]-rgb[1])<=0.55}
// If the projected and measured points straddle a texel boundary, the four
// values at the optical cell alone must NOT be used for the projected point.
// Check all three true previous-frame bilinear footprints, with their own
// coordinates, against the original projective view-distance validator.
fn crossing_visibility(raw:&[f32], local:[[f64;2];3], mut check:impl FnMut([f32;4])->bool)->bool{
 if local.iter().flatten().any(|v|!v.is_finite()){return false}
 let dist=|a:[f64;2],b:[f64;2]|(a[0]-b[0]).hypot(a[1]-b[1]);
 if dist(local[0],local[1])>0.55||dist(local[0],local[2])>0.55||dist(local[1],local[2])>0.55{return false}
 let cells=local.map(|pt|pt.map(f64::floor));
 if cells[0]==cells[1]{return false}
 for i in 0..3{if cells[..i].contains(&cells[i]){continue}
  let Some(z)=taps(raw,local[i])else{return false};
  if !check(z){return false}
 }true
}
// Match native depth-track conditioning. A flat or invalid depth tile is not independent registration.
fn depth_feature(v:&[f32])->Option<Vec<f32>>{
 if v.len()!=P||v.iter().any(|x|!x.is_finite()||!(0.0..=1.0).contains(x)){return None}
 let lo=v.iter().copied().fold(f32::INFINITY,f32::min);let hi=v.iter().copied().fold(f32::NEG_INFINITY,f32::max);
 let range=hi-lo;if range<=4e-5_f32.max(hi.abs()*1e-3){return None}Some(v.iter().map(|x|(x-lo)/range).collect())
}
fn scan(o:ImageSite,n:ImageSite,p:cal::Pair,f:&Frozen,chosen:Option<&[(XY,XY)]>)->Vec<Measured>{
 let mut banked=Vec::new();let normalized:[Vec<_>;2]=std::array::from_fn(|i|f.z[i].chunks_exact(P).map(depth_feature).collect());
 let mut bins=[[0usize;15];2];let mut losses=[[[0usize;4];2];2];let mut span=[[0.;2];2];let mut parents=[0u64;2];let mut outside_raw=[0usize;2];let mut magnitudes=[[0usize;7];2];let mut squared=[[0.;2];2];let mut examples=[0;2];let mut cross=[[0usize;3];2];let mut repeat_ctx=[[0usize;3];2];
 for i in 0..N{
 let c=&f.l[1][i*P..(i+1)*P];let z=&f.z[1][i*P..(i+1)*P];
 for(j,&off)in subgrid::OFFSETS.iter().enumerate(){let k=usize::from(subgrid::holdout(i*9+j));let s=&mut bins[k];s[0]+=1;
  let dst=subgrid::texel(f.xy[i],j).unwrap();
  let xy=if let Some(t)=chosen{let Some(v)=unique_source(t,dst)else{continue};if v==dst{continue}v}else{dst};
  let off=if chosen.is_some(){std::array::from_fn(|a|xy[a] as i32-f.xy[i][a] as i32)}else{off};
  let d=at(z,off).unwrap_or(f64::NAN)as f32;if !(d>0.&&d<1.){continue}s[1]+=1;
  let Some((delta,inside))=p.pan_search_hint(xy,d)else{continue};s[2]+=1;if !inside{s[3]+=1;continue}
  for a in 0..2{span[k][a]=f64::max(span[k][a],delta[a].abs());}
  let mag=delta[0].abs().max(delta[1].abs());magnitudes[k][[1.,4.,8.,16.,32.,64.].iter().take_while(|v|mag>=**v).count()]+=1;
  if !legacy_possible(off,delta){s[4]+=1}
  let old_image_xy=[f64::from(xy[0])+delta[0],f64::from(xy[1])+delta[1]];
  // The tiles are disjoint, verified by the actual atlas grid. Never invent missing previous texels.
  outside_raw[k]+=usize::from(!f.xy.iter().any(|v|(0..2).all(|a|(old_image_xy[a]-f64::from(v[a])).abs()<=12.)));
  let mut owners=f.xy.iter().enumerate().filter(|(_,v)|(0..2).all(|a|(old_image_xy[a]-f64::from(v[a])).abs()<=9.10));
  let Some((oi,ctr))=owners.next()else{s[5]+=1;continue};if owners.next().is_some(){s[6]+=1;continue}s[7]+=1;s[8]+=usize::from(i!=oi);
  let ol=&f.l[0][oi*P..(oi+1)*P];let oz=&f.z[0][oi*P..(oi+1)*P];
  let rgb=match two_way(c,ol,off){Ok(v)=>v,Err(no)=>{losses[k][0][no as usize]+=1;continue}};s[9]+=1;
  let(Some(nz),Some(noz))=(&normalized[1][i],&normalized[0][oi])else{losses[k][1][No::FlatOrWeak as usize]+=1;continue};
  let zz=match two_way(nz,noz,off){
   Ok(v)=>v,Err(No::Repeated)=>{repeat_ctx[k][0]+=1;match depth_context(nz,noz,off){
    Ok(v)=>{repeat_ctx[k][1]+=1;v},Err(no)=>{repeat_ctx[k][2]+=1;losses[k][1][no as usize]+=1;continue}}}
   Err(no)=>{losses[k][1][no as usize]+=1;continue}};s[10]+=1;
  let Some(ds)=taps(oz,rgb)else{continue};let delta_at=|t:[f64;2]|std::array::from_fn(|a|f64::from(ctr[a])-f64::from(xy[a])+t[a]);
  let local=[std::array::from_fn(|a|f64::from(xy[a])-f64::from(ctr[a])+delta[a]),rgb,zz];
  let(rgb,dep)=(delta_at(rgb),delta_at(zz));if (rgb[0]-dep[0]).hypot(rgb[1]-dep[1])>0.55{continue}s[11]+=1;
  if !(0..2).all(|a|delta[a].floor()==rgb[a].floor()){
   cross[k][0]+=1;
   if (delta[0]-rgb[0]).hypot(delta[1]-rgb[1])<=0.55&&(delta[0]-dep[0]).hypot(delta[1]-dep[1])<=0.55{cross[k][1]+=1}
   if crossing_visibility(oz,local,|depth4|p.static_surface_delta(xy,d,rgb,depth4)==Some(delta)){
    cross[k][2]+=1;banked.push((i,dst,xy,delta));
    if cross[k][2]<=2{tracing::info!(target:"victory_gpu::native_taa",frame=n.frame,holdout=k==1,xy=?xy,tile=oi,delta=?delta,rgb=?rgb,dep=?dep,three_positions=?local,"NTXPAN_CROSS independent color and depth plus all projected/optical cells visible");}
   }
   continue
  }s[12]+=1;
  if !vis(delta,rgb,dep){continue}s[13]+=1;
  let Some(checked)=p.static_surface_delta(xy,d,rgb,ds)else{continue};banked.push((i,dst,xy,checked));s[14]+=1;parents[k]|=1u64<<i;
  squared[k][0]+=(rgb[0]-delta[0]).powi(2)+(rgb[1]-delta[1]).powi(2);squared[k][1]+=(dep[0]-rgb[0]).powi(2)+(dep[1]-rgb[1]).powi(2);
  if examples[k]<2{examples[k]+=1;tracing::info!(target:"victory_gpu::native_taa",frame=n.frame,holdout=k==1,xy=?xy,old_tile=oi,new_tile=i,
   camera_hint_px=?delta,color_measured_px=?rgb,depth_measured_px=?dep,"NTMOTION_PAN_MATCH previous-minus-current; independent color, depth and visibility; diagnostic only");}
 }}for k in 0..2{tracing::info!(target:"victory_gpu::native_taa",previous=o.frame,frame=n.frame,queue=n.queue,signals=?[o.fence,n.fence],
  source_address_probe=chosen.is_some(),camera_map=p.has_pan_map(),fixed_pose=p.fixed_pose,holdout=k==1,stages=?bins[k],cross_attempt_close_visible=?cross[k],depth_repeat_context_attempt_found_refuse=?repeat_ctx[k],on_screen_predicted_center_outside_any_old_raw_patch=outside_raw[k],predicted_linf_bins=?magnitudes[k],color_vs_hint_and_depth_vs_color_sse_px2=?squared[k],color_depth_rejections=?losses[k],max_predicted_inside_px=?span[k],parents=parents[k].count_ones(),
  "NTMOTION_PAN_WINDOW actual paired matrices/depth vs frozen previous ROI; directions measured on color and depth; no selected vectors or SDK publication");}
 banked
}
fn report(o:ImageSite,n:ImageSite,p:cal::Pair,f:Frozen,chosen:&[(XY,XY)]){
 let mut banked=scan(o,n,p,&f,None);
 if chosen.iter().any(|(a,b)|a!=b){banked.extend(scan(o,n,p,&f,Some(chosen)));}
 if !banked.is_empty(){access(n.frame,false,move|x|{
  if x.pan.seen&&!x.bad&&!x.pan.duplicate&&x.pan.bank.is_none(){x.pan.bank=Some((o,n,p,banked));}
 });}
}

#[cfg(test)]mod tests{
 use super::*;
 #[test]fn r14y_tap_source_geometry_and_destination_velocity_never_swap(){
 let src=[[19,20],[79,21],[20,81]];let dst=[[20,20],[80,20],[20,80]];
 let rows:Vec<Measured>=(0..3).map(|i|(i,dst[i],src[i],[2.,1.])).collect();
 let taps:Vec<_>=dst.into_iter().zip(src).collect();let zero=[[0.,0.];2];
 let out=source_landmarks(false,zero,&rows,&taps).unwrap();
 for i in 0..3{assert_eq!(out[i].0,dst[i]);assert_eq!(out[i].1,src[i].map(|x|x as f32+0.5));assert_eq!(out[i].2,[out[i].1[0]+2.,out[i].1[1]+1.])}
 let mut false_center=rows.clone();false_center[0].2=dst[0];assert!(source_landmarks(false,zero,&false_center,&taps).is_none());
 let mut twice=taps.clone();twice.push(taps[0]);assert!(source_landmarks(false,zero,&rows,&twice).is_none());assert!(source_landmarks(true,zero,&rows,&taps).is_none());
 assert!(unique_source(&[(dst[0],[500,20])],dst[0]).is_none());
 }
 #[test]fn r14x_context_replica_disambiguates_but_outer_unknown_or_flat_must_refuse(){
   let a=patch(0,0,202);let mut b=a.clone();let c=[-4,0];
   let idx=|x:i32,y:i32|((y+12)*25+x+12)as usize;
   // Exact duplicate 7x7 at +4; outer ring is from an unrelated patch.
   for j in -3..=3{for i in -3..=3{b[idx(4+i,j)]=a[idx(-4+i,j)];}}
   assert_eq!(two_way(&a,&b,c),Err(No::Repeated));
   let v=depth_context(&a,&b,c).unwrap();assert!((v[0]+4.).hypot(v[1])<0.16);
   // Competing identical inner response at an unmeasured large-context boundary.
   for j in -3..=3{for i in -3..=3{b[idx(9+i,j)]=a[idx(-4+i,j)];}}
   assert!(depth_context(&a,&b,c).is_err());
   assert!(depth_context(&[0.6;625],&[0.6;625],c).is_err());
   let e:Vec<_>=(0..625).map(|i|if i%25<12{0.6}else{0.1}).collect();
   assert!(depth_context(&e,&e,[0,0]).is_err());
 }
 #[test]fn r14x_cross_refuses_bad_depth_outside_color_footprint(){
  let mut z=vec![0.5;625];
  let loc=[[0.98,0.93],[1.04,1.02],[1.02,0.98]];
  let mut seen=0;assert!(crossing_visibility(&z,loc,|v|{seen+=1;v==[0.5;4]}));assert_eq!(seen,3);
  // The projected corner (0,0) is absent from the optical footprint (1,1).
  z[12*25+12]=0.75;assert!(!crossing_visibility(&z,loc,|v|v==[0.5;4]));
  z.fill(0.5);z[12*25+14]=0.75;assert!(!crossing_visibility(&z,loc,|v|v==[0.5;4])); // only independent depth's footprint
  z.fill(0.5);assert!(!crossing_visibility(&z,[[0.1,0.1],[0.1,0.1],[0.1,0.1]],|_|true));
  assert!(!crossing_visibility(&z,[[0.1,0.1],[1.1,0.1],[1.1,0.1]],|_|true));
  assert!(!crossing_visibility(&z,[[-12.1,0.1],[-12.0,0.1],[-11.99,0.1]],|_|true));
  assert!(!crossing_visibility(&z,[[f64::NAN,0.1],[0.0,0.1],[0.1,0.1]],|_|true));
 }
 #[test]fn r14v_pan_bank_exact_independently_selected_address_only(){
  let q=[22,19];let r=[21,19];let z=[88,92];let rows=vec![(0,q,[1.,2.]),(1,r,[2.,3.]),(2,z,[5.,2.])];
  assert_eq!(exact_centers(rows.clone(),&[(q,q),(r,q)]),vec![rows[0]]);
  assert!(exact_centers(rows.clone(),&[(q,q),(q,q)]).is_empty());
  assert!(exact_centers(rows,&[]).is_empty());
 }
 fn patch(dx:i32,dy:i32,seed:i32)->Vec<f32>{let mut v=vec![];for y in -12i32..=12{for x in -12i32..=12{
  let mut a=((x-dx+123)as u32).wrapping_mul(33177)^((y-dy+240)as u32).wrapping_mul(604999)^seed as u32;
  a^=a>>15;a=a.wrapping_mul(0xa5c52d91);a^=a>>13;v.push((a&65535)as f32/65535.)}}v}
 #[test]fn r14v_pan_independent_cross_tile_translation_and_wrong_prior(){let c=patch(0,0,9);let o=patch(3,-2,9);
  let v=two_way(&c,&o,[0,0]).unwrap();let measured=[320.+v[0],v[1]];
  assert!((measured[0]-323.).hypot(measured[1]+2.)<0.18);assert!(!legacy_possible([0,0],measured));
  assert!(two_way(&c,&patch(3,-2,225),[0,0]).is_err());assert!(two_way(&c,&o,[9,9]).is_err());
  // A camera guess in the right tile does not alter the independently measured shift.
  let wrong=[322.,0.];assert!(!vis(wrong,measured,measured));}
 #[test]fn r14v_pan_true_ten_pixel_shift_inside_same_frozen_patch_not_old_search(){
  let c=patch(0,0,33);let o=patch(10,0,33);let off=[-5,0];
  let v=two_way(&c,&o,off).unwrap();let dx=v[0]-f64::from(off[0]);assert!((dx-10.).abs()<0.15);
  assert!(!legacy_possible(off,[dx,v[1]]));
  assert!(depth_feature(&[0.5;625]).is_none());
  let mut bad=patch(0,0,4);bad[0]=1.01;assert!(depth_feature(&bad).is_none());
 }
 #[test]fn r14v_pan_flat_periodic_and_disagreeing_depth_refuse(){
  assert_eq!(two_way(&[0.01;625],&[0.01;625],[0,0]),Err(No::FlatOrWeak));
  let repeat:Vec<_>=(0..P).map(|i|((i%25+i/25)%3)as f32).collect();assert_eq!(two_way(&repeat,&repeat,[0,0]),Err(No::Repeated));
  let d=two_way(&patch(0,0,5),&patch(-3,4,5),[0,0]).unwrap();assert!(!vis([1.11,1.23],[1.13,1.21],d));
  assert!(!vis([0.99,2.],[1.01,2.],[1.01,2.]));assert!(vis([1.1,2.3],[1.11,2.27],[1.15,2.25]));
  assert!(taps(&patch(0,0,6),[12.,-2.]).is_none());}
 #[test]fn r14v_pan_legacy_support_has_asymmetric_neighbour_edges(){
  assert!(legacy_possible([0,0],[7.9,0.]));assert!(!legacy_possible([0,0],[8.2,0.]));
  assert!(!legacy_possible([5,0],[4.2,0.]));assert!(legacy_possible([5,0],[-7.9,0.]));}
}
