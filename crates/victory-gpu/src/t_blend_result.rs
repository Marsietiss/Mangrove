/// A reference mismatching even one sampled component makes the entire observation unknown.
pub(crate) fn compare(actual:&[u8],reference:&[u8],alternate:&[u8])->Option<[usize;4]>{
 if actual.is_empty()||actual!=reference||actual.len()!=alternate.len()||!actual.len().is_multiple_of(8){return None}
 let mut n=[0;4];for (a,b) in actual.chunks_exact(8).zip(alternate.chunks_exact(8)){for i in 0..3{
  let get=|v:&[u8]|u16::from_le_bytes([v[2*i],v[2*i+1]]);let (x,y)=(get(a),get(b));let(xm,ym)=(x&0x7fff,y&0x7fff);
  if xm<0x7c00&&ym<0x7c00&&(xm|ym)!=0&&x!=y{n[i]+=1}
 }n[3]+=1}Some(n)
}

#[cfg(test)]mod tests{
#[test]fn r14t_blend_equal_original_and_reference_mandatory(){let mut a=[0u8;8];a[1]=60;let mut b=a;b[0]=1;assert_eq!(super::compare(&a,&b,&a),None);}
#[test]fn r14t_blend_detects_real_finite_difference(){let mut b=[0u8;8];b[1]=60;assert_eq!(super::compare(&b,&b,&[0;8]),Some([1,0,0,1]));}
#[test]fn r14t_blend_ignores_signed_zero_nonfinite_and_alpha_only_difference(){let a=[0;8];let b=[0,128,0,124,0,0,0,60];assert_eq!(super::compare(&a,&a,&b),Some([0,0,0,1]));assert_eq!(super::compare(&[],&[],&[]),None);}
}
