pub fn compare(pre:[f32;4],post:[f32;4])->(bool,Option<bool>){
 let changed=(0..2).all(|i|pre[i].is_finite()&&post[i].is_finite())&&(0..2).any(|i|pre[i]!=post[i]);
 // Near underflow/overflow or a non-finite color tells us nothing about the
 // adaptation invariant; do not manufacture a negative.
 let valid=post[0].is_normal()&&post[0]>0.&&post[1].is_finite();
 (changed,valid.then(||(f64::from(post[0]).log2()-f64::from(post[1])).abs()<=0.001))
}
#[derive(Debug,Clone,Copy,Default)]pub struct Submission{pub pos:Option<(usize,u64,usize)>,retired:bool,pub invalid:bool}
impl Submission{
 pub fn reset(&mut self){self.retired=true}
 pub fn mark(&mut self,q:usize,f:u64,idx:usize){if self.retired{return}
 if self.pos.is_some()||q==0||f==0||f==u64::MAX{self.invalid=true}else{self.pos=Some((q,f,idx))}}
 pub fn complete(&self,q:usize,done:u64)->bool{!self.invalid&&done!=u64::MAX&&self.pos.is_some_and(|(x,f,_)|x==q&&f<=done)}
 pub fn abandoned(&self)->bool{self.retired&&self.pos.is_none()}
}

#[cfg(test)]mod tests{use super::*;
#[test]fn s_history_measure_confirms_only_real_rg_change_and_compatible_gain(){let p=compare([1.,0.,7.,9.],[4.,2.,7.,9.]);assert_eq!((p.0,p.1),(true,Some(true)));}
#[test]fn s_history_measure_no_write_or_nan_is_never_exposure(){assert_eq!(compare([2.,1.,0.,0.],[2.,1.,1.,0.]),(false,Some(true)));assert_eq!(compare([1.,0.,0.,0.],[103.,530.,0.,0.]).1,Some(false));assert_eq!(compare([0.;4],[f32::NAN;4]).1,None);}
#[test]fn s_history_distinguish_queue_reset_from_duplicate_submission(){let mut a=Submission::default();a.mark(5,9,4);assert!(!a.complete(5,8));a.reset();a.mark(5,10,0);assert!(a.complete(5,9));let mut b=Submission::default();b.mark(5,9,4);b.mark(5,10,4);assert!(!b.complete(5,11));}
#[test]fn s_history_refuse_missing_foreign_removed_or_abandoned(){let mut a=Submission::default();a.reset();a.mark(5,9,0);assert!(!a.complete(5,11));let mut b=Submission::default();b.mark(5,9,0);assert!(!b.complete(7,11));assert!(!b.complete(5,u64::MAX));}

#[test]fn s_history_signed_zero_and_nonfinite_pre_are_not_a_change(){assert!(!compare([1.,-0.,0.,0.],[1.,0.,0.,0.]).0);assert!(!compare([f32::NAN;4],[1.,0.,0.,0.]).0);}
}
