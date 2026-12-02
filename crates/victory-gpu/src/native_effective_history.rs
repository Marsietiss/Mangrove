#[cfg(test)]
mod tests{
 use super::*;
 #[test]fn r14aa_title_reset_not_derived_from_constant_history_address(){
  let mut w=[0u8;208];for (i,x) in [2560f32,1440.].iter().enumerate(){w[4*i..4*i+4].copy_from_slice(&x.to_le_bytes())}
  assert_eq!(decode(&w),Some(Choice::Parity)); w[100]=1; assert_eq!(decode(&w),Some(Choice::Current));
  w[100]=2;assert_eq!(decode(&w),None);w[100]=0;w[101]=1;assert_eq!(decode(&w),None);w[101]=0;
  assert_eq!(decode(&w[..207]),None);w[0]=1;assert_eq!(decode(&w),None);
 }
}

// Only the actual df11 issue of the authenticated title can arm a slot. This
// is a requested history source, not a world ID, optical proof or GPU receipt.
#[derive(Debug,Copy,Clone,Eq,PartialEq)]
pub(crate) enum Choice{Parity,Current}
pub(super) fn decode(b:&[u8])->Option<Choice>{
 if b.len()!=208{return None}
 let w=|i:usize|u32::from_le_bytes(b[i..i+4].try_into().expect("bounded CB"));
 if w(0)!=2560f32.to_bits()||w(4)!=1440f32.to_bits(){return None}
 match w(100){0=>Some(Choice::Parity),1=>Some(Choice::Current),_=>None}
}
