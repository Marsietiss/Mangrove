//! Two-frame controls are split by their arm order, never by match quality.
pub(crate) struct Windows { starts:[u64;8], count:usize }
impl Windows {
    pub(crate) const fn new()->Self {Self{starts:[0;8],count:0}}
    pub(crate) fn arm(&mut self,ordinal:u8,first:u64)->bool {
        if self.count==self.starts.len() || usize::from(ordinal)!=self.count+1 ||
            first==0 || first==u64::MAX || (self.count>0 && first<=self.starts[self.count-1]+1) {return false}
        self.starts[self.count]=first;self.count+=1;true
    }
    pub(crate) fn held(&self,previous:u64,current:u64)->Option<bool>{
        if previous.checked_add(1)!=Some(current){return None}
        self.starts[..self.count].iter().position(|s|*s==previous).map(|idx|idx>=4)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn r14o_clip_assignment_cannot_relabel_a_bad_clip_or_share_a_frame() {
        let mut w=Windows::new();
        assert!(!w.arm(2,50)); assert!(!w.arm(1,0));
        assert!(w.arm(1,50));assert_eq!(w.held(50,51),Some(false));
        assert!(!w.arm(1,60));assert!(!w.arm(2,51));assert!(w.held(51,52).is_none());
        for n in 2..=8 {let f=50+u64::from(n)*10;assert!(w.arm(n,f));
            assert_eq!(w.held(f,f+1),Some(n>4));}
        assert!(!w.arm(9,200));assert_eq!(w.held(50,51),Some(false));
        assert!(w.held(50,52).is_none());assert!(w.held(u64::MAX,0).is_none());
    }
}
