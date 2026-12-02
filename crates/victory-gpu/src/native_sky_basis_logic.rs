#[cfg(test)]
pub(super) const OFFSETS:[u32;11]=[16,20,24,28,32,36,40,44,48,76,80];
pub(super) fn visible<const NEED:u64>(base:u64,off:u64,len:u64,width:u64)->Option<u64>{
    let addr=base.checked_add(off)?;
    (base>0 && addr%16==0 && len>=NEED && off.checked_add(len)?<=width).then_some(addr)
}
pub(super) fn packet(words:[u32;11])->Option<[f32;11]>{
    let v=words.map(f32::from_bits);
    (v.iter().all(|a|a.is_finite()) && (f64::from(v[9])*2560.-1.).abs()<1e-6 && (f64::from(v[10])*1440.-1.).abs()<1e-6 &&
     v[..9].iter().any(|x|x.abs()>1e-6)).then_some(v)
}
pub(super) fn lux(v:[u32;4])->Option<[f32;4]>{
 let a=v.map(f32::from_bits);(a.iter().all(|v|v.is_finite()&&*v>0.) &&
 ((a[0] as f64)*(a[1] as f64)-1.).abs()<1e-4 && ((a[2] as f64)*(a[3] as f64)-1.).abs()<1e-4).then_some(a)
}
#[cfg(test)]mod tests{
 use super::*;
 #[test]fn r14ao_only_accepts_actual_finite_reciprocal_pairs(){
   let a=[256f32,1./256.,8.,1./8.];assert_eq!(lux(a.map(f32::to_bits)),Some(a));
   let a=[256f32,1./256.,8.,1./16.];assert!(lux(a.map(f32::to_bits)).is_none());
   let a=[f32::INFINITY,0.,8.,1./8.];assert!(lux(a.map(f32::to_bits)).is_none());
   assert!(visible::<16>(0x1000,16,16,32).is_some());assert!(visible::<16>(0x1000,16,15,32).is_none());
 }
 #[test]fn r14an_never_reads_beyond_the_exact_descriptor_or_misaligned_root(){
  assert_eq!(OFFSETS,[16,20,24,28,32,36,40,44,48,76,80]);
  assert_eq!(visible::<84>(0x1000,0x40,84,0x40+84),Some(0x1040));
  assert_eq!(visible::<84>(0x1000,0x40,80,1024),None);
  assert_eq!(visible::<84>(0x1000,0x44,84,1024),None);
  assert_eq!(visible::<84>(0x1000,0x40,84,0x40+83),None);
  assert_eq!(visible::<84>(u64::MAX-15,16,84,1024),None);
 }
 #[test]fn r14an_filter_wrong_grid_or_non_finite_ray_payload(){
  let mut a=[0.1f32;11];a[9]=1./2560.;a[10]=1./1440.;assert!(packet(a.map(f32::to_bits)).is_some());
  a[2]=f32::INFINITY;assert!(packet(a.map(f32::to_bits)).is_none());
  a[2]=0.1;a[9]=1./1280.;assert!(packet(a.map(f32::to_bits)).is_none());
 }
}
