//! Predeclared parent-tile strata. Coordinates are top-left texel indices, not UVs.
pub(crate) const OFFSETS:[[i32;2];9]=[[0,0],[-5,-5],[0,-5],[5,-5],[-5,0],[5,0],[-5,5],[0,5],[5,5]];
#[cfg(any(feature="diagnostics",test))]
#[path="native_motion_grid.rs"]pub(crate) mod grid;
#[cfg(any(feature="diagnostics",test))]
pub(crate) const TILES:usize=48;
#[cfg(any(feature="diagnostics",test))]
pub(crate) const SITES:usize=TILES*OFFSETS.len();
#[cfg(feature="diagnostics")]
pub(crate) const SIDE:u32=11;
// 11 rows at 256-byte row pitch, rounded up to a 512-byte copy-placement boundary.
#[cfg(any(feature="diagnostics",test))]
pub(crate) const STRIDE:usize=3072;
#[cfg(any(feature="diagnostics",test))]
pub(crate) fn texel(center:[u32;2],sub:usize)->Option<[u32;2]>{
    let [dx,dy]=*OFFSETS.get(sub)?;
    Some([center[0].checked_add_signed(dx)?,center[1].checked_add_signed(dy)?])
}
pub(crate) fn holdout(index:usize)->bool{(index / OFFSETS.len()).is_multiple_of(3)}
#[cfg(any(feature="diagnostics",test))]
pub(crate) fn read_bits(data:&[u8],tile:usize,sub:usize)->Option<[u32;2]>{
    if tile>=TILES{return None}
    let [x,y]=*OFFSETS.get(sub)?;
    let off=tile*STRIDE+(5+y)as usize*256+(5+x)as usize*8;
    let b=data.get(off..off+8)?;
    Some([u32::from_le_bytes(b[..4].try_into().ok()?),u32::from_le_bytes(b[4..].try_into().ok()?)])
}
#[cfg(any(feature="diagnostics",test))]
pub(crate) fn valid_layout(centers:&[[u32;2]],samples:&[([u32;2],[u32;2])],extent:[u32;2])->bool{
    // The previously proven raw center must name the same fixed 8x6 parent.
    let Some(grid)=grid::active(extent) else{return false};
    centers.len()==TILES && samples.len()==SITES && centers.iter().enumerate().all(|(i,&c)|{
        grid.at(i)==Some(c) && OFFSETS.iter().enumerate().all(|(k,_)|texel(c,k).is_some_and(|xy|
            xy[0]<extent[0] && xy[1]<extent[1] && samples[i*OFFSETS.len()+k].0==xy))
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn r14l_selected_copy_matches_each_texel_and_parent_holdout() {
        let mut words = vec![0u8; STRIDE * 48];
        let mut samples = Vec::new();
        let centers: Vec<_> = (0..48).map(|t| [160 + (t%8)*320, 120+(t/8)*240]).collect();
        for (t,&c) in centers.iter().enumerate() {
            for (k,d) in OFFSETS.iter().enumerate() {
                let pt=texel(c,k).unwrap();
                let p=t*STRIDE+(d[1]+5) as usize*256+(d[0]+5) as usize*8;
                for (j,word) in pt.into_iter().enumerate() {
                    words[p+4*j..p+4*j+4].copy_from_slice(&word.to_le_bytes());
                }
                samples.push((pt,pt));
            }
        }
        assert!(valid_layout(&centers,&samples,[2560,1440]));
        for (i,&(xy,_)) in samples.iter().enumerate() {
            assert_eq!(read_bits(&words,i/9,i%9),Some(xy));
            assert_eq!(holdout(i),(i/9)%3==0);
        }
        assert_eq!(samples.iter().enumerate().filter(|(i,_)|holdout(*i)).count(),16*9);
        assert_eq!(STRIDE%512,0);
        samples.swap(6,7); assert!(!valid_layout(&centers,&samples,[2560,1440]));
        assert_eq!(read_bits(&words,48,0),None);
    }
}
