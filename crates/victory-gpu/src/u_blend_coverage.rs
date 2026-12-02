//! Host occlusion counts, never the emulated guest query heap. No shader or native RTV writes.
use super::*;
const OFF:u64=PLANE as u64;const COOKIE:u64=0x6272_6163_6b65_7475;
struct Raw{heap:ID3D12QueryHeap,read:ID3D12Resource,off:u64,list:usize,phase:std::cell::Cell<u8>}
impl Raw{
 fn new(dev:&ID3D12Device,read:ID3D12Resource,off:u64,list:&ID3D12GraphicsCommandList)->Result<Self,&'static str>{
  if unsafe{list.GetType()}!=D3D12_COMMAND_LIST_TYPE_DIRECT||!off.is_multiple_of(8)||off.checked_add(16).is_none_or(|n|n>unsafe{read.GetDesc()}.Width){return Err("invalid_query_destination")}
  let mut heap=None;unsafe{dev.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC{Type:D3D12_QUERY_HEAP_TYPE_OCCLUSION,Count:1,NodeMask:0},&mut heap)}.map_err(|_|"occlusion_query_heap")?;
  Ok(Self{heap:heap.ok_or("null_query_heap")?,read,off,list:list.as_raw()as usize,phase:0.into()})
 }
 fn start(&self,l:&ID3D12GraphicsCommandList){if l.as_raw()as usize!=self.list||self.phase.get()!=0{self.phase.set(3);return}
  unsafe{l.BeginQuery(&self.heap,D3D12_QUERY_TYPE_OCCLUSION,0)}self.phase.set(1);}
 fn finish(&self,l:&ID3D12GraphicsCommandList){if l.as_raw()as usize!=self.list||self.phase.get()!=1{self.phase.set(3);return}
  unsafe{l.EndQuery(&self.heap,D3D12_QUERY_TYPE_OCCLUSION,0);l.ResolveQueryData(&self.heap,D3D12_QUERY_TYPE_OCCLUSION,0,1,&self.read,self.off)}
  self.phase.set(2);}
 fn count(&self)->Option<u64>{if self.phase.get()!=2{return None}map(&self.read,self.off as usize,16,|v|{
  let n=u64::from_le_bytes(v[..8].try_into().ok()?);(n!=u64::MAX&&v[8..]==COOKIE.to_le_bytes()).then_some(n)})?}
}
fn map<T>(r:&ID3D12Resource,off:usize,n:usize,f:impl FnOnce(&[u8])->T)->Option<T>{
 let end=off.checked_add(n)?;if end as u64>unsafe{r.GetDesc()}.Width{return None}
 let mut p=std::ptr::null_mut();unsafe{r.Map(0,Some(&D3D12_RANGE{Begin:off,End:end}),Some(&mut p)).ok()?}
 let result=(!p.is_null()).then(||f(unsafe{std::slice::from_raw_parts(p.cast::<u8>().add(off),n)}));
 unsafe{r.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}))};result
}
pub(super)struct Ticket{raw:Option<Raw>,read:ID3D12Resource,seed:ID3D12Resource,tag:bool,list:usize,phase:std::cell::Cell<u8>,mode:crate::list::coverage::Mode}
/// Pair 4's pinned DXIL stores literal float +1 to alpha (also to Target2 in T).
/// The measured FP16 additive RGB ignores destination alpha. Never alter the native/reference descriptors.
pub(super)fn taggable(ix:usize,b:&D3D12_RENDER_TARGET_BLEND_DESC)->bool{
 ix==4&&b.BlendEnable.as_bool()&&!b.LogicOpEnable.as_bool()&&b.RenderTargetWriteMask==7
 &&b.SrcBlend==D3D12_BLEND_ONE&&b.DestBlend==D3D12_BLEND_ONE&&b.BlendOp==D3D12_BLEND_OP_ADD
}
pub(super)fn enable_tag(b:&mut D3D12_RENDER_TARGET_BLEND_DESC){
 b.RenderTargetWriteMask|=8;b.SrcBlendAlpha=D3D12_BLEND_ONE;b.DestBlendAlpha=D3D12_BLEND_ONE;b.BlendOpAlpha=D3D12_BLEND_OP_ADD;
}
pub(in super::super)struct Reading{pub lower:usize,pub upper:usize,pub covered:[u32;32],pub unknown:[u32;32],pub tagged:bool}

pub(super)fn allocate(s:&State,l:&HostList,h:&crate::host::Host,tag:bool)->Result<Ticket,&'static str>{
 use crate::list::coverage::{scope,Mode};
 let mode=scope(l,s.coverage_taint)?;
 if mode==Mode::TaggedRowsGuestQuery && !tag{return Err("open_guest_query_no_private_alpha_tag")}
 let read=h.read_back_buffer(OFF+16).ok_or("coverage_readback")?;let raw=if mode!=Mode::TaggedRowsGuestQuery{Some(Raw::new(&h.device,read.clone(),OFF,&l.list)?)}else{None};
 let(seed,p)=h.upload_buffer(16).ok_or("coverage_sentinel_upload")?;if p.is_null(){return Err("null_mapping")}
 unsafe{std::ptr::copy_nonoverlapping(u64::MAX.to_le_bytes().as_ptr(),p,8);std::ptr::copy_nonoverlapping(COOKIE.to_le_bytes().as_ptr(),p.add(8),8)}
 l.keep(&seed);if let Some(q)=&raw{l.keep(&q.heap)}l.keep(&read);
 tracing::info!(target:"victory_gpu::native_taa",?mode,"NTVCOVER_SCOPE verified original recording");
 Ok(Ticket{raw,read,seed,tag,list:l.list.as_raw()as usize,phase:0.into(),mode})
}
impl Ticket{
 pub(super)fn seed(&self,l:&HostList,r:&ID3D12Resource){unsafe{
  if self.list!=l.list.as_raw()as usize||self.phase.replace(1)!=0{self.phase.set(9);return}
  l.list.CopyBufferRegion(&self.read,OFF,&self.seed,0,16);
  let src=D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::transmute_copy(r),Type:D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{SubresourceIndex:0}};
  for j in 0..LINES{let y=((2*j+1)*H as usize/(2*LINES))as u32;
   let dst=D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::transmute_copy(&self.read),Type:D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
    Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{PlacedFootprint:D3D12_PLACED_SUBRESOURCE_FOOTPRINT{Offset:(j*W as usize*8)as u64,
     Footprint:D3D12_SUBRESOURCE_FOOTPRINT{Format:FMT,Width:W,Height:1,Depth:1,RowPitch:W*8}}}};
   l.list.CopyTextureRegion(&dst,0,0,0,&src,Some(&D3D12_BOX{left:0,top:y,front:0,right:W,bottom:y+1,back:1}));}
 }}
 pub(super)fn start(&self,l:&ID3D12GraphicsCommandList){if self.list!=l.as_raw()as usize||self.phase.replace(2)!=1{self.phase.set(9);return}
 if let Some(q)=&self.raw{q.start(l)}}
 pub(super)fn finish(&self,l:&ID3D12GraphicsCommandList){if self.list!=l.as_raw()as usize||self.phase.replace(3)!=2{self.phase.set(9);return}
 if let Some(q)=&self.raw{q.finish(l)}}
 // Called only from the original uniquely-submitted, completed, nonremoved fence path.
 pub(super)fn samples(&self)->Option<u64>{if self.phase.get()!=3{return None}self.raw.as_ref()?.count()}
 pub(super)fn result(&self,post:&ID3D12Resource,reference:[usize;4],n:Option<u64>)->Option<Reading>{
  if self.phase.get()!=3||reference[3]!=PLANE/8{return None}
  let seed_cookie=self.raw.is_none() &&
       map(&self.read,OFF as usize,16,|v|v[..8]==u64::MAX.to_le_bytes() && v[8..]==COOKIE.to_le_bytes())==Some(true);
  if !readable(self.mode,self.raw.is_some(),self.tag,seed_cookie,n){return None}
  map(&self.read,0,PLANE,|seed|map(post,0,PLANE*3,|b|bounds_opt(n,seed,&b[..PLANE],&b[2*PLANE..],W as usize,self.tag)))??
 }
}
fn readable(mode:crate::list::coverage::Mode,has_query:bool,tag:bool,cookie:bool,n:Option<u64>)->bool{
 use crate::list::coverage::Mode::*;
 match mode { WholeThin|WholeEager=>has_query && n.is_some(), // never downgrade failed resolve
              TaggedRowsGuestQuery=>!has_query && tag && cookie && n.is_none() }
}
fn half(h:u16)->f64{let e=i32::from((h>>10)&31);let frac=f64::from(h&1023);
 let x=if e==31{f64::NAN}else if e==0{frac*2f64.powi(-24)}else{(1.+frac/1024.)*2f64.powi(e-15)};
 if h&32768!=0{-x}else{x}}
#[cfg(test)]fn bounds(n:u64,a:&[u8],b:&[u8],alt:&[u8],width:usize,tag:bool)->Option<Reading>{bounds_opt(Some(n),a,b,alt,width,tag)}
fn bounds_opt(n:Option<u64>,a:&[u8],b:&[u8],alt:&[u8],width:usize,tag:bool)->Option<Reading>{
 if width==0||a.len()!=width.checked_mul(8*LINES)?||b.len()!=a.len()||alt.len()!=a.len(){return None}
 let mut covered=[0;LINES];let mut unknown=[0;LINES];
 for(i,((seed,native),counter))in a.chunks_exact(8).zip(b.chunks_exact(8)).zip(alt.chunks_exact(8)).enumerate(){
  let j=i/width;let sb=u16::from_le_bytes(seed[6..8].try_into().ok()?);let mb=u16::from_le_bytes(counter[6..8].try_into().ok()?);
  let (v,m)=(half(sb),half(mb));let ink=seed!=native;
  if tag && (0.0..=1.0).contains(&v){
   // A first +1 strictly advances a normalized FP16 seed by >0.99. Any overdraw
   // stays above it (ties/saturation at high values cannot return to the original).
   if sb==mb{if ink || counter[..6]!=seed[..6]{return None}} // sample not written: both destinations must equal seed
   else if m.is_finite() && m-v>0.99 {covered[j]+=1}else{return None}
  }else if ink||counter!=seed{covered[j]+=1}else{unknown[j]+=1}
 }
 let lo=covered.iter().map(|&v|v as usize).sum::<usize>();if n.is_some_and(|n|lo as u64>n){return None}
 let u=unknown.iter().map(|&v|v as usize).sum::<usize>();
 Some(Reading{lower:lo,upper:(lo+u).min(n.and_then(|x|usize::try_from(x).ok()).unwrap_or(usize::MAX)),covered,unknown,tagged:tag})
}
#[cfg(test)]mod tests{
 use super::*;
 #[test]fn r14u_blend_cover_invariant_bounds_not_unity(){let a=[0;8*32];let mut b=a;b[16]=5;
  assert!(bounds(0,&a,&b,&a,1,false).is_none());assert_eq!(bounds(0,&a,&a,&a,1,false).unwrap().upper,0);
  assert_eq!(bounds(91,&a,&a,&a,1,false).unwrap().upper,32);let v=bounds(1,&a,&b,&a,1,false).unwrap();assert_eq!((v.lower,v.upper,v.covered[2]),(1,1,1));}
 #[test]fn r14u_blend_cover_private_alpha_detects_identity_rgb_and_rejects_contradiction(){
  let mut seed=[0;8*32];seed[7]=0x3c;let mut alt=seed;alt[7]=0x40;let v=bounds(4,&seed,&seed,&alt,1,true).unwrap();
  assert_eq!((v.lower,v.upper,v.covered[0]),(1,1,1));assert!(bounds(0,&seed,&seed,&alt,1,true).is_none());
  let mut orig=seed;orig[3]=1;assert!(bounds(1,&seed,&orig,&seed,1,true).is_none());
  seed[7]=0x7e;let v=bounds(4,&seed,&seed,&seed,1,true).unwrap();assert_eq!((v.lower,v.upper,v.unknown[0]),(0,1,1));
 }
 #[test]fn r14u_blend_cover_taint_or_untracked_refuses(){use crate::list::coverage::Mode::*;
  assert_ne!(WholeThin,TaggedRowsGuestQuery);let mut a=[0;8*32];a[7]=0x3c;let mut b=a;b[7]=0x40;
  assert_eq!(bounds_opt(None,&a,&a,&b,1,true).map(|r|(r.lower,r.upper)),Some((1,1)));
 }
 #[test]fn r14v_cover_row_only_refuses_missing_cookie_failed_resolve_or_wrong_mode(){
  use crate::list::coverage::Mode::*;
  assert!(readable(TaggedRowsGuestQuery,false,true,true,None));
  for (m,has,tag,ck,n) in [(WholeThin,true,true,true,None),(WholeEager,false,true,true,None),
      (TaggedRowsGuestQuery,true,true,true,None),(TaggedRowsGuestQuery,false,true,false,None),
      (TaggedRowsGuestQuery,false,false,true,None),(TaggedRowsGuestQuery,false,true,true,Some(0))]{
      assert!(!readable(m,has,tag,ck,n));
  }
 }
 include!("u_blend_warp.rs");
}
