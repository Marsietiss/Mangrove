//! CPU-only perspective-correct independent geometry. No raw or selected velocity enters delta().
pub type Range=(usize,u64,u64);
#[derive(Clone,Copy,Eq,PartialEq,Hash,Debug)]pub struct Key{pub root:Range,pub instance:Range,pub index:Range,pub vertices:[(u32,u32);3],pub selector:u32}
impl Key{pub fn valid(&self)->bool{[self.root,self.instance,self.index].iter().all(|r|r.0!=0 && r.2!=0 && r.1.checked_add(r.2).is_some()) &&
 self.instance.2>=124 && (0..3).all(|i|self.vertices[i].0<=65535 && self.vertices[i].1.is_multiple_of(4) &&
   u64::from(self.vertices[i].1)+12<=self.root.2 && self.vertices[i]!=self.vertices[(i+1)%3])}}
pub type Tri=[[f64;4];3];
fn project(v:[f64;4],size:[u32;2])->Option<[f64;3]>{let [x,y,z,w]=v;if !v.into_iter().all(f64::is_finite)||w<=1e-8||z<0.||z>w||x.abs()>w||y.abs()>w{return None}
 Some([(1.+x/w)*f64::from(size[0])*0.5,(1.-y/w)*f64::from(size[1])*0.5,z/w])}
fn area(a:[f64;3],b:[f64;3],c:[f64;3])->f64{(b[0]-a[0])*(c[1]-a[1])-(b[1]-a[1])*(c[0]-a[0])}
/// (Current VP digest, embedded previous VP digest, authored viewport), read on that mesh ticket.
pub type CameraLattice=([u8;32],[u8;32],[u32;2]);
/// Digests name, respectively, the old raster VP and the new draw's embedded previous VP.
/// Shift is the latter's raster origin minus the former's, in signed top-left pixels.
pub type MeshBasis=([u8;32],[u8;32],[f64;2]);
pub fn phase_for_tickets(source_mode:bool,old:Option<CameraLattice>,new:Option<CameraLattice>,
 size:[u32;2],basis:Option<MeshBasis>)->Option<[f64;2]>{
 let Some((old_hash,embedded_hash,shift))=basis else{return Some([0.,0.])};
 if !source_mode || size.contains(&0) || !shift.into_iter().all(f64::is_finite)
    || old_hash==[0;32] || embedded_hash==[0;32]{return None}
 let (current,_,a)=old?;let (_,previous,b)=new?;
 (a==size && b==size && current==old_hash && previous==embedded_hash).then_some(shift)
}
pub fn delta(cur:Tri,sibling:Tri,prev:Tri,xy:[u32;2],size:[u32;2])->Option<([f64;2],[f64;2])>{
 delta_in_basis(cur,sibling,prev,xy,size,[0.,0.])
}
pub fn delta_in_basis(cur:Tri,sibling:Tri,prev:Tri,xy:[u32;2],size:[u32;2],shift:[f64;2])->Option<([f64;2],[f64;2])>{
 if !shift.into_iter().all(f64::is_finite){return None}
 if (0..2).any(|i|size[i]==0||size[i]>16384||xy[i]>=size[i]){return None}
 let [Some(a),Some(b),Some(c)]=cur.map(|v|project(v,size))else{return None};let new=[a,b,c];
 for i in 0..3{let q=project(sibling[i],size)?;let o=project(prev[i],size)?;
 // Only the validating companion is in the other raster basis. The independent measured movement
 // and both depths below come from the original submissions, never from this correction.
 if (q[0]-o[0]-shift[0]).hypot(q[1]-o[1]-shift[1])>0.5||(q[2]-o[2]).abs()>1e-4{return None}}
 let p=[f64::from(xy[0])+0.5,f64::from(xy[1])+0.5,0.];let den=area(a,b,c);if den.abs()<1e-5{return None}
 let l=[area(b,c,p)/den,area(c,a,p)/den,area(a,b,p)/den];if l.into_iter().any(|x|x<0.015){return None}
 let weight:[f64;3]=std::array::from_fn(|i|l[i]/cur[i][3]);let sum:f64=weight.iter().sum();
 let before=project(std::array::from_fn(|j|(0..3).map(|i|weight[i]/sum*prev[i][j]).sum()),size)?;
 Some(([before[0]-p[0],before[1]-p[1]],[(0..3).map(|i|l[i]*new[i][2]).sum(),before[2]]))
}
#[derive(Clone)]pub struct Triangle{pub k:Key,pub cur:Tri,pub other:Tri}
pub fn parse(bytes:&[u8],x:u32,identity:[Range;3])->Option<Vec<Triangle>>{
 if !(1..=64).contains(&x)||bytes.len()!=x as usize*8192{return None}
 let mut r=Vec::new();
 for g in bytes.chunks_exact(8192){let word=|j:usize|u32::from_le_bytes(g[j..j+4].try_into().unwrap());
  for lane in 0..128{let j=lane*64;let ids:[usize;3]=std::array::from_fn(|i|word(j+32+4*i)as usize);
   if word(j+44)!=1||(0..3).any(|i|ids[i]>=128||ids[i]==ids[(i+1)%3]){continue}
   let mut k=Key{root:identity[0],instance:identity[1],index:identity[2],vertices:[(0,0);3],selector:word(ids[0]*64+56)};
   if (0..3).any(|i|{let p=ids[i]*64;k.vertices[i]=(word(p+48),word(p+52));word(p+60)!=2||word(p+56)!=k.selector})||!k.valid(){continue}
   let at=|d|ids.map(|id|std::array::from_fn(|i|f64::from(f32::from_bits(word(id*64+d+4*i)))));
   r.push(Triangle{k,cur:at(0),other:at(16)});
  }
 }
 Some(r)
}
#[cfg(test)]mod tests{use super::*;
 #[test]fn r14p_object_mesh_keys_are_exact_ranges_not_draw_ordinals(){let k=Key{root:(1,256,4096),instance:(2,512,128),index:(3,256,120),vertices:[(1,12),(2,24),(3,100)],selector:3};
  assert!(k.valid());assert!(!Key{instance:(0,512,128),..k}.valid());assert!(!Key{vertices:[(1,12),(1,12),(3,100)],..k}.valid());
  assert_ne!(k,Key{instance:(2,1024,128),..k});assert_ne!(k,Key{root:(9,256,4096),..k});
 }
 #[test]fn r14p_object_true_old_clip_not_raw_motion(){let old=[[-0.5,0.5,0.4,1.],[0.5,0.5,0.6,1.],[-1.,-1.,1.,2.]];let new=old.map(|[x,y,z,w]|[x+0.2*w,y,z,w]);
  assert!((delta(new,old,old,[24,22],[64,64]).unwrap().0[0]+6.4).abs()<1e-5);assert!(delta(new,new,old,[24,22],[64,64]).is_none());
  assert!(delta(new,old,old,[61,55],[64,64]).is_none());assert!(parse(&[0;63],1,[(1,0,500);3]).is_none());
 }}

#[cfg(test)] mod r14ai_tests {
 use super::*;
 const SIZE:[u32;2]=[2560,1440];
 fn shifted(t:Tri,px:[f64;2])->Tri{t.map(|[x,y,z,w]|[x+2.*px[0]*w/2560.,y-2.*px[1]*w/1440.,z,w])}
 fn tri()->Tri{[[-0.5,0.5,0.3,1.],[0.5,0.5,0.5,1.],[-1.,-1.,1.2,2.]]}
 #[test]fn r14ai_compare_companion_in_same_raster_only(){
  let prev=tri();let cur=shifted(prev,[7.,3.]);let sample=[900,540];
  // Magnitude from the recorded Z03 native-camera pair, not a recorded object observation.
  let shift=[0.7548778112,-0.4301596944];
  let expected=delta(cur,prev,prev,sample,SIZE).unwrap();
  let companion=shifted(prev,shift);
  assert!(delta(cur,companion,prev,sample,SIZE).is_none());
  assert_eq!(delta_in_basis(cur,companion,prev,sample,SIZE,shift),Some(expected));
  assert!(delta_in_basis(cur,companion,prev,sample,SIZE,[-shift[0],-shift[1]]).is_none());
  assert!((expected.0[0]+7.).abs()<1e-9 && (expected.0[1]+3.).abs()<1e-9);
 }
 #[test]fn r14ai_depth_coverage_and_object_correspondence_still_required(){
  let p=tri();let sh=[0.76,-0.43];let mut q=shifted(p,sh);q[0][2]+=0.01;
  assert!(delta_in_basis(p,q,p,[900,540],SIZE,sh).is_none());
  let q=shifted(p,sh);assert!(delta_in_basis(p,q,p,[0,0],SIZE,sh).is_none());
  assert!(delta_in_basis(p,q,p,[900,540],SIZE,[f64::NAN,0.]).is_none());
  let forged=shifted(p,[sh[0]+0.51,sh[1]]);
  assert!(delta_in_basis(p,forged,p,[900,540],SIZE,sh).is_none());
 }
 #[test]fn r14ai_phase_basis_tied_to_both_ticket_cameras_and_viewports(){
  let old=Some(([1;32],[4;32],SIZE));let new=Some(([3;32],[2;32],SIZE));let w=Some(([1;32],[2;32],[0.75,-0.43]));
  assert_eq!(phase_for_tickets(true,old,new,SIZE,w),Some([0.75,-0.43]));
  assert_eq!(phase_for_tickets(false,None,None,SIZE,None),Some([0.,0.]));
  assert_eq!(phase_for_tickets(true,old,new,SIZE,None),Some([0.,0.]));
  assert!(phase_for_tickets(false,old,new,SIZE,w).is_none());
  assert!(phase_for_tickets(true,None,new,SIZE,w).is_none());
  assert!(phase_for_tickets(true,old,None,SIZE,w).is_none());
  assert!(phase_for_tickets(true,new,old,SIZE,w).is_none());
  for (a,b) in [(Some(([1;32],[4;32],[3,3])),new),(old,Some(([3;32],[2;32],[3,3]))) ]{
   assert!(phase_for_tickets(true,a,b,SIZE,w).is_none());
  }
  assert!(phase_for_tickets(true,old,new,SIZE,Some(([1;32],[2;32],[f64::INFINITY,0.]))).is_none());
 }
}
