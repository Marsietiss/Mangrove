#[cfg(test)]
mod tests {
    use super::*;
    fn words()->[u32;52] {
        let mut w=[0;52];w[0]=2560f32.to_bits();w[1]=1440f32.to_bits();
        w[10]=(1f32/2560.).to_bits();w[11]=(1f32/1440.).to_bits();w
    }
    #[test]fn r14s_layout_requires_the_actual_matched_resolution_and_reciprocals(){
        let mut w=words();let g=Grid::from_filled_words(&w,[2560,1440]).unwrap();
        assert!(!g.non_center([160,120],[0.25,-0.25],[0.25,-0.25]).unwrap());
        assert!(g.non_center([2560,120],[1.,2.],[2.,3.]).is_none());
        w[10]+=1;assert!(Grid::from_filled_words(&w,[2560,1440]).is_none());
        assert!(Grid::from_filled_words(&words(),[1440,2560]).is_none());
    }
    #[test]fn r14s_layout_center_gate_is_vector_wide_and_does_not_prove_center_was_selected(){
        let g=Grid::from_filled_words(&words(),[2560,1440]).unwrap();
        assert_eq!(g.non_center([2400,1320],[0.001,-0.002],[0.,-0.]),Some(false));
        assert_eq!(g.non_center([2400,1320],[0.001,-0.5],[0.001,-0.5]),Some(false));
        assert_eq!(g.non_center([2400,1320],[0.001,-0.5],[0.,-0.5]),Some(true));
        assert_eq!(g.non_center([2400,1320],[f32::NAN,2.],[0.,0.]),None);
        assert_eq!(g.non_center([2400,1320],[1.,2.],[f32::INFINITY,1.]),None);
    }
}
/// Only the pinned df11's center candidate. Not a generic MV decoder.
/// Paired GPU raw and selected observations remain separate throughout.
#[derive(Copy,Clone)]
pub(crate) struct Grid{extent:[u32;2],inverse:[f32;2]}
impl Grid{
    pub(crate) fn from_filled_words(w:&[u32;52],extent:[u32;2])->Option<Self>{
        if extent!=[2560,1440]{return None}
        let inverse=[f32::from_bits(w[10]),f32::from_bits(w[11])];
        (0..2).all(|a|w[a]==(extent[a] as f32).to_bits() &&
            inverse[a].to_bits()==(1f32/extent[a] as f32).to_bits())
            .then_some(Self{extent,inverse})
    }
    /// True excludes the center arm. False is inconclusive (identical neighboring values).
    pub(crate) fn non_center(self,xy:[u32;2],raw:[f32;2],selected:[f32;2])->Option<bool>{
        if !(0..2).all(|a|xy[a]<self.extent[a] &&
            (((xy[a] as f32+0.5)*self.inverse[a])*self.extent[a] as f32).floor()==xy[a] as f32)
            || !raw.iter().chain(selected.iter()).all(|v|v.is_finite()){return None}
        let center=if raw.iter().any(|v|v.abs()>f32::from_bits(0x3c23d70a)){raw}else{[0.;2]};
        Some(center!=selected)
    }
}

#[cfg(test)]
#[test]
fn r14s_layout_refuses_same_or_touching_frame_pairs_and_empty_proof(){
    let a=[1;32];let b=[2;32];
    assert!(disjoint(vec![]).is_none());
    assert!(disjoint(vec![(7,8,a),(7,8,b),(8,9,b)]).is_none());
    assert!(disjoint(vec![(7,8,a),(11,12,[0;32])]).is_none());
    assert!(disjoint(vec![(7,8,a),(11,13,b)]).is_none());
    assert!(disjoint(vec![(7,8,a),(11,12,a)]).is_none());
    assert_eq!(disjoint(vec![(11,12,b),(7,8,a)]),Some([a,b]));
}
pub(crate) fn disjoint(mut rows:Vec<(u64,u64,[u8;32])>)->Option<[[u8;32];2]>{
    if rows.len()>32{return None}
    rows.retain(|(p,c,h)|*p!=0 && p.checked_add(1)==Some(*c) && *h!=[0;32]);
    rows.sort_unstable();
    for (i,a) in rows.iter().enumerate(){
        if let Some(b)=rows[i+1..].iter().find(|b|b.0>a.1 && a.2!=b.2){return Some([a.2,b.2]);}
    }
    None
}
