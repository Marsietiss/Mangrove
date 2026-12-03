use super::geom;
use std::sync::OnceLock;
pub(super) fn on()->bool{static O:OnceLock<bool>=OnceLock::new();*O.get_or_init(||std::env::var("VICTORY_NATIVE_OBJECT_SOURCE").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_NATIVE_OBJECT_SOURCE", "0", "Per-vertex source records kept with the object geometry (1; off: none)");
pub(super) fn header()->usize{if on(){256}else{0}}
pub(super) fn stride()->usize{if on(){116}else{64}}
#[derive(Debug,Clone,PartialEq,Eq)]pub(super) struct Read{pub owner:usize,pub at:u64,pub bytes:u32}
fn read(r:geom::Range,at:u64,n:u32)->Option<Read>{
 if r.0==0||r.1.checked_add(r.2).is_none()||at.checked_add(n.into())?>r.2{return None}
 Some(Read{owner:r.0,at:r.1.checked_add(at)?,bytes:n})
}
/// Per-vertex records and packed index data are private. Never use them as a
/// free-standing draw or entity identity, even if every captured byte is equal.
#[derive(Debug,Clone)]pub(super) struct Vertex{pub src:Read,pub bits:[u32;3],pub index_src:Read,pub selected_index:u16}
#[derive(Debug,Clone)]pub(super) struct Footprint{pub key:geom::Key,pub vertices:[Vertex;3],pub tri_word:Read,pub packed:u32}
fn word(row:&[u8],o:usize)->u32{u32::from_le_bytes(row[o..o+4].try_into().unwrap())}
fn decode(g:&[u8],lane:usize,r:[geom::Range;3])->Option<Footprint>{
 let at=|i:usize|&g[i*116..i*116+116];let row=at(lane);
 if word(row,44)!=1||word(row,92)!=2{return None}
 let tri=word(row,84).checked_sub(1)?;if tri%4!=0{return None}let packed=word(row,88);
 // Packed 7-bit vertex lanes tightly adjacent; native shifts to 10-bit fields.
 let decoded=[packed&127,(packed>>7)&127,(packed>>14)&127];let ids=[word(row,32),word(row,36),word(row,40)];
 if ids!=decoded||ids[0]==ids[1]||ids[1]==ids[2]||ids[2]==ids[0]{return None}
 let selector=word(at(ids[0]as usize),56);
 let vertex=|id:u32|->Option<Vertex>{let v=at(id as usize);let i=word(v,76);
 if word(v,112)!=1396919346||word(v,60)!=2||word(v,56)!=selector||!i.is_multiple_of(2){return None}
 let data=word(v,80);let index=((data>>(8*(i%4)))&0xffff)as u16;
 if word(v,48)!=u32::from(index){return None}let dst=word(v,52);if !dst.is_multiple_of(4){return None}
 let _=read(r[2],u64::from(i&!3),4)?; // the shader actually loaded an entire aligned word.
 Some(Vertex{src:read(r[0],dst.into(),12)?,bits:[word(v,64),word(v,68),word(v,72)],index_src:read(r[2],i.into(),2)?,selected_index:index})};
 let vv=[vertex(ids[0])?,vertex(ids[1])?,vertex(ids[2])?];
 let key=geom::Key{root:r[0],instance:r[1],index:r[2],vertices:ids.map(|i|{let v=at(i as usize);(word(v,48),word(v,52))}),selector};
 if !key.valid(){return None}
 Some(Footprint{key,vertices:vv,tri_word:read(r[2],tri.into(),4)?,packed})
}
pub(super) fn geometry(b:&[u8],x:u32,r:[geom::Range;3])->Option<Vec<geom::Triangle>>{
 if !(1..=64).contains(&x)||b.len()!=x as usize*128*116{return None}
 // Preserve the original geometry path/visibility controls. New source records are parallel evidence only.
 let mut orig=Vec::with_capacity(x as usize*8192);for row in b.chunks_exact(116){
   let mut data:[u8;64]=row[..64].try_into().ok()?;
   // Copy actual productive native prior clip before its per-axis post-scale. Never divide
   // by an observed/assumed gain; legacy TEXCOORD7 in words 4..7 is NOT a clip witness.
   if word(row,112)==1396919346{data[16..32].copy_from_slice(&row[96..112]);}
   else{data[60..64].fill(0)}
   orig.extend_from_slice(&data);
 }
 geom::parse(&orig,x,r)
}
/// Every lane of every group is scanned. A missing source for a nondegenerate native
/// export makes this draw incomplete; a known degenerate export is not a triangle.
#[derive(Default,Clone,Copy,Debug,Eq,PartialEq)]pub(super)struct Count{pub lanes:usize,pub nondeg:usize,pub supported:usize,pub unsupported:usize}
pub(super)fn scan(b:&[u8],x:u32,r:[geom::Range;3],mut record:impl FnMut(Footprint))->Option<Count>{
 if !(1..=64).contains(&x)||b.len()!=x as usize*128*116{return None}
 let mut c=Count::default();
 for g in b.chunks_exact(128*116){for (i,row)in g.chunks_exact(116).enumerate(){c.lanes+=1;
  if word(row,44)!=1{continue}let p=[word(row,32),word(row,36),word(row,40)];if p[0]==p[1]||p[0]==p[2]||p[1]==p[2]{continue}
  c.nondeg+=1;if let Some(f)=decode(g,i,r){c.supported+=1;record(f)}else{c.unsupported+=1}
 }}
 Some(c)
}
#[cfg(test)]pub(super)fn packet(b:&[u8],x:u32,r:[geom::Range;3])->Option<(Vec<geom::Triangle>,Vec<Footprint>)>{
 let p=geometry(b,x,r)?;let mut f=vec![];scan(b,x,r,|v|f.push(v))?;Some((p,f))
}
impl Footprint{
 pub(super)fn hulls(&self)->[geom::Range;2]{
  let va=self.vertices.iter().map(|v|v.src.at).min().unwrap();
  let vb=self.vertices.iter().map(|v|v.src.at+12).max().unwrap();
  let ta=self.vertices.iter().map(|v|self.key.index.1+((v.index_src.at-self.key.index.1)&!3)).fold(self.tri_word.at,u64::min);
  let tb=self.vertices.iter().map(|v|(self.key.index.1+((v.index_src.at-self.key.index.1)&!3))+4).fold(self.tri_word.at+4,u64::max);
  [(self.key.root.0,va,vb-va),(self.key.index.0,ta,tb-ta)]
 }
}
#[cfg(test)]mod tests{
 use super::*;pub(super) fn words(b:&mut[u8],i:usize,j:usize,x:u32){b[i*116+j..i*116+j+4].copy_from_slice(&x.to_le_bytes())}
 pub(super) fn fixture()->(Vec<u8>,[geom::Range;3]){let mut b=vec![0;116*128];
 for i in 0..3{for(j,x)in[(48,(i+1)as u32),(52,i as u32*12),(56,0),(60,2),(64,123),(68,456),(72,789),(76,i as u32*2),(112,1396919346),(80,if i==1{2<<16}else{i as u32+1})]{words(&mut b,i,j,x)}}
 for (j,x) in [(32,0),(36,1),(40,2),(44,1),(84,17),(88,1<<7|2<<14),(92,2)]{words(&mut b,4,j,x)}
 (b,[(1,200,36),(2,500,124),(3,100,32)])}
 #[test]fn r14t_source_words_are_authenticated_exact_slices(){let(b,r)=fixture();let q=packet(&b,1,r).unwrap().1;assert_eq!(q.len(),1);let f=&q[0];assert_eq!(f.tri_word,Read{owner:3,at:116,bytes:4});assert_eq!(f.vertices[1].index_src.at,102);assert_eq!(f.vertices[2].src.at,224);assert_eq!(f.vertices[2].bits,[123,456,789]);}
 #[test]fn r14t_source_declines_unknown_path_missing_vertex_or_off_end(){for i in 0..7{let(mut b,mut r)=fixture();match i{0=>words(&mut b,4,92,0),1=>words(&mut b,4,84,0),2=>words(&mut b,1,80,3<<16),3=>words(&mut b,4,88,0),4=>r[2].2=19,5=>r[0].2=35,_=>words(&mut b,1,60,0)}assert!(packet(&b,1,r).unwrap().1.is_empty());}}
}
/// Stronger than matching positions: same live COM byte intervals, same ordered
/// title topology, and bit-for-bit local vertex input. The Ticket retains all
/// physical owners. Still only a diagnostic candidate, not a durable entity.
#[derive(Hash,Clone,Copy,Eq,PartialEq)]
pub(super) struct Primitive{vertices:[(usize,u64,[u32;3],usize,u64,u16);3],tri:(usize,u64,u32)}
impl Footprint{pub(super) fn physical(&self)->Primitive{Primitive{vertices:std::array::from_fn(|i|{let v=&self.vertices[i];(v.src.owner,v.src.at,v.bits,v.index_src.owner,v.index_src.at,v.selected_index)}),tri:(self.tri_word.owner,self.tri_word.at,self.packed)}}}


#[cfg(test)] mod clip_tests {
 use super::*;
 #[test] fn r14t_source_pre_scale_clip_is_not_tex7_and_keeps_old_sv_check(){
 let(mut b,r)=super::tests::fixture();
 let prior=[[-0.5f32,0.5,0.4,1.],[0.5,0.5,0.6,1.],[-1.,-1.,1.,2.]];
 for i in 0..3{
  let cur=[prior[i][0]+0.2*prior[i][3],prior[i][1],prior[i][2],prior[i][3]];
  for j in 0..4{let old=prior[i][j];for(at,x)in [(j*4,cur[j]),(16+4*j,if j==0{old*17.0}else if j==1{old*(-9.0)}else{old}),(96+4*j,old)]{
    super::tests::words(&mut b,i,at,x.to_bits());
  }}
 }
 let (t,_)=packet(&b,1,r).unwrap();let t=&t[0];let old=prior.map(|p|p.map(f64::from));
 assert_eq!(t.other,old);
 assert!(geom::delta(t.cur,t.other,old,[24,22],[64,64]).is_some());
 let mut wrong=old;wrong[1][0]+=0.2;assert!(geom::delta(t.cur,t.other,wrong,[24,22],[64,64]).is_none());
 let mut legacy=vec![];for row in b.chunks_exact(116){legacy.extend_from_slice(&row[..64]);}
 assert!(packet(&legacy,1,r).is_none());
 super::tests::words(&mut b,0,112,0);assert!(packet(&b,1,r).unwrap().0.is_empty());
 }
}

#[derive(Clone,Default)]pub(super) struct Transform{pub current:Option<[u32;12]>,pub previous:Option<[u32;12]>,pub camera_lattice:Option<([u8;32],[u8;32],[u32;2])>}
pub(super) fn transform(b:&[u8])->Transform{
 if b.len()!=256{return Default::default()}
 let camera_lattice=(||{
 if word(b,104)!=1297502257{return None}
 let e=[108,112].map(|i|f32::from_bits(word(b,i)));
 if e.iter().any(|v|!(1.0..=16384.).contains(v)||v.fract()!=0.){return None}
 Some((*blake3::hash(&b[128..192]).as_bytes(),*blake3::hash(&b[192..256]).as_bytes(),e.map(|v|v as u32)))
 })();Transform{camera_lattice,current:(word(b,0)==1396919347).then(||std::array::from_fn(|i|word(b,8+4*i))),
 previous:(word(b,4)==1396919348).then(||std::array::from_fn(|i|word(b,56+4*i)))}
}
#[cfg(test)]mod transforms{use super::*;
 #[test]fn r14t_source_transform_coverage_requires_the_actual_branch_tag(){
 let mut b=[0u8;256];let r=transform(&b);assert!(r.current.is_none()&&r.previous.is_none());
 b[0..4].copy_from_slice(&1396919347u32.to_le_bytes());b[8..12].copy_from_slice(&123u32.to_le_bytes());let a=transform(&b);assert_eq!(a.current.unwrap()[0],123);assert!(a.previous.is_none());
 b[4..8].copy_from_slice(&1396919348u32.to_le_bytes());b[56..60].copy_from_slice(&124u32.to_le_bytes());let ab=transform(&b);assert_ne!(ab.current,ab.previous);
 }}

pub(super)fn complete_map(b:&[u8],x:u32,r:[geom::Range;3],expected:Count)->Option<std::collections::HashMap<Primitive,Option<Footprint>>>{
 if expected.unsupported!=0||expected.nondeg!=expected.supported{return None}
 let mut m=std::collections::HashMap::new();let found=scan(b,x,r,|v|{m.entry(v.physical()).and_modify(|p|*p=None).or_insert(Some(v));})?;
 (found==expected).then_some(m)
}
#[cfg(test)]mod scope_test{
 use super::*;
 // Real G1 and G2's largest draw had 44 native groups and 5,426 emitted triangles.
 // The counts are retained observations; word contents here are intentionally synthetic.
 const G:usize=44;const N:usize=5426;
 fn fixture(groups:usize,n:usize)->(Vec<u8>,[geom::Range;3]){
  let mut b=vec![0;128*116*groups];for i in 0..128*groups{
   let lane=i%128;let group=i/128;let w=|b:&mut[u8],j:usize,v:u32|b[i*116+j..i*116+j+4].copy_from_slice(&v.to_le_bytes());
   for(j,v)in [(48,lane as u32+1),(52,i as u32*12),(56,17),(60,2),(64,13),(68,27),(72,39),(76,i as u32*4),(80,lane as u32+1),(112,1396919346)]{w(&mut b,j,v)}
   if i<n{let a=lane as u32;let z=(a+1)%128;let c=(a+2)%128;for(j,v)in [(32,a),(36,z),(40,c),(44,1),(84,1+4*(8192+(group*128+lane)as u32)),(88,a+(z<<7)+(c<<14)),(92,2)]{w(&mut b,j,v)}}
  }
  (b,[(1,64,100000),(2,0,128),(3,400,100000)])
 }
 #[test]fn r14u_scope_complete_measured_5426_not_2048_plus_sentinel(){let(b,r)=fixture(G,N);let c=scan(&b,G as u32,r,|_|{}).unwrap();assert_eq!((c.nondeg,c.supported,c.unsupported),(N,N,0));let m=complete_map(&b,G as u32,r,c).unwrap();assert_eq!((m.len(),m.values().filter(|f|f.is_some()).count()),(N,N));}
 #[test]fn r14u_scope_late_duplicate_or_unsupported_refuses_not_sampled_away(){let(mut b,r)=fixture(G,N);let start=116*128*42;
  let copy=b[..116*128].to_vec();b[start..start+116*128].copy_from_slice(&copy);
  let c=scan(&b,G as u32,r,|_|{}).unwrap();let m=complete_map(&b,G as u32,r,c).unwrap();assert_eq!(m.values().filter(|v|v.is_none()).count(),128);
  b[92..96].fill(0);let c=scan(&b,G as u32,r,|_|{}).unwrap();assert_eq!(c.unsupported,1);assert!(complete_map(&b,G as u32,r,c).is_none());
  assert!(complete_map(&b[..b.len()-116],G as u32,r,c).is_none());
 }

 #[test]fn r14u_scope_real_g1_g2_draw_sizes_each_searched_exhaustively(){
  let banks:[&[(usize,usize)];2]=[&[(2,144),(5,504),(18,2100),(9,1008),(3,252),(44,5426),(2,180),(1,72),(1,36),(2,216),(3,288),(2,180),(3,252),(1,36),(1,36),(5,504),(4,396),(3,252)],&[(2,144),(5,504),(18,2100),(9,1008),(3,252),(44,5426),(2,180),(1,72),(1,36),(2,216),(3,288),(2,180),(3,252),(1,36),(1,36),(5,504),(4,396),(3,252),(3,252),(7,792),(7,828),(5,504),(3,288),(4,468)]];
  let mut totals=[0usize;2];
  for(k,bank)in banks.into_iter().enumerate(){for(j,&(g,n))in bank.iter().enumerate(){
   let(b,mut r)=fixture(g,n);r[0].0+=j*32;r[2].0+=j*32;
   let c=scan(&b,g as u32,r,|_|{}).unwrap();let m=complete_map(&b,g as u32,r,c).unwrap();assert_eq!((c.nondeg,c.supported,m.len()),(n,n,n));totals[k]+=n;
  }}assert_eq!(totals,[11882,15014]);
 }
}

#[cfg(test)]mod mesh_view_tests{
 use super::*;
 #[test]fn r14ai_mesh_header_requires_actual_lane_and_viewport(){
 let mut b=[0u8;256];for(pos,w)in [(104,1297502257u32),(108,2560f32.to_bits()),(112,1440f32.to_bits()),(128,313),(192,917)]{b[pos..pos+4].copy_from_slice(&w.to_le_bytes())}
 let(a,z,size)=transform(&b).camera_lattice.unwrap();assert_eq!(size,[2560,1440]);assert_ne!(a,z);
 assert_eq!(a,*blake3::hash(&b[128..192]).as_bytes());assert_eq!(z,*blake3::hash(&b[192..256]).as_bytes());
 b[109]^=1;assert!(transform(&b).camera_lattice.is_none());
 b[104]=0;assert!(transform(&b).camera_lattice.is_none());assert!(transform(&b[..128]).camera_lattice.is_none());
 }
}
