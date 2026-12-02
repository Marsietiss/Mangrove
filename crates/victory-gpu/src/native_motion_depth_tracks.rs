//! Raw hardware-depth samples at independent color-track endpoints; no depth interpolation.
use super::{evidence::{DepthTrack, ImageTrack, subgrid}, track};

pub(super) fn collect(
    tiles: &[track::Tile], previous: &[f32], current: &[f32],
    tracks: impl Iterator<Item=ImageTrack>,
) -> Vec<DepthTrack> {
    if tiles.len()!=track::COUNT || previous.len()!=tiles.len()*track::PATCH || current.len()!=previous.len(){
        return Vec::new();
    }
    let tracks:Vec<_>=tracks.take(subgrid::SITES+1).collect();
    if tracks.len()>subgrid::SITES{return Vec::new()}
    let mut seen=std::collections::BTreeSet::new();let mut ambiguous=std::collections::BTreeSet::new();
    for t in &tracks {if !seen.insert(t.texel){ambiguous.insert(t.texel);}}
    tracks.into_iter().filter_map(|t|{
        let xy=t.texel;let delta=t.previous_minus_current;
        if ambiguous.contains(&xy) || !delta.iter().all(|v|v.is_finite() && v.abs()<8.) ||
            !t.ncc.iter().all(|v|v.is_finite() && *v>=0.93){return None}
        let radius=(track::SIDE/2) as i64;
        let mut owners=tiles.iter().enumerate().filter_map(|(i,tile)|{
            let dx=i64::from(xy[0])-i64::from(tile.xy[0]);let dy=i64::from(xy[1])-i64::from(tile.xy[1]);
            (dx.abs()<=radius && dy.abs()<=radius).then_some((i,[dx as i32,dy as i32]))
        });
        let (tile,offset)=owners.next()?;if owners.next().is_some(){return None}
        let sub=subgrid::OFFSETS.iter().position(|p|p==&offset)?;
        let local=offset.map(|x|(x+radius as i32) as usize);
        // Texel indices in the same patch; no +/- 0.5 UV conversion. Do not
        // clamp an edge tap into the tile, even when its bilinear weight is zero.
        let prev=std::array::from_fn::<_,2,_>(|a|local[a] as f64+delta[a]);
        if prev.iter().any(|v| !(0.0..(track::SIDE-1) as f64).contains(v)){return None}
        let [x,y]=prev.map(|v|v.floor() as usize);
        let base=tile*track::PATCH;let tl=base+y*track::SIDE+x;
        let current_depth=current[base+local[1]*track::SIDE+local[0]];
        let previous_depth_2x2=[previous[tl],previous[tl+1],previous[tl+track::SIDE],previous[tl+track::SIDE+1]];
        if !previous_depth_2x2.iter().chain(std::iter::once(&current_depth)).all(|v|(0.0..=1.0).contains(v)){return None}
        Some(DepthTrack{texel:xy,color_delta:delta,current_depth,previous_depth_2x2,
            previous_fraction:prev.map(|v|v-v.floor()),holdout:subgrid::holdout(tile*subgrid::OFFSETS.len()+sub)})
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tiles() -> Vec<track::Tile> {
        (0..track::COUNT).map(|i| track::Tile {
            xy: [160+(i%8) as u32*320,120+(i/8) as u32*240],
            luma:vec![],mv:[f32::NAN;2],bits:[0;2],
        }).collect()
    }
    fn observation(xy:[u32;2],delta:[f64;2])->ImageTrack {
        ImageTrack{texel:xy,previous_minus_current:delta,ncc:[0.99;2]}
    }
    #[test]
    fn r14l_depth_footprint_is_raw_at_exact_color_track_and_parent() {
        let t=tiles(); let depths:Vec<_>=(0..track::COUNT*track::PATCH)
            .map(|i|i as f32/32768.).collect();
        let cur=vec![0.75;depths.len()];
        let rows=collect(&t,&depths,&cur,[
            observation([155,125],[-1.25,2.5]),observation(t[1].xy,[0.0,0.0])
        ].into_iter());
        assert_eq!(rows.len(),2);
        let a=&rows[0];assert_eq!(a.texel,[155,125]);assert_eq!(a.color_delta,[-1.25,2.5]);
        assert_eq!(a.current_depth,0.75);assert_eq!(a.previous_fraction,[0.75,0.5]);
        // Local (7,17) => (5.75,19.5); raw slots must not be mixed.
        let i=19*25+5;assert_eq!(a.previous_depth_2x2,[depths[i],depths[i+1],depths[i+25],depths[i+26]]);
        assert!(a.holdout);assert!(!rows[1].holdout);
        assert_eq!(rows[1].previous_depth_2x2[0],depths[track::PATCH+12*25+12]);
    }
    #[test]
    fn r14l_depth_footprint_rejects_boundary_alias_and_invalid_samples() {
        let mut t=tiles();let mut p=vec![0.5;track::COUNT*track::PATCH];let c=p.clone();
        let row=|xy,d|observation(xy,d);
        assert!(collect(&t,&p,&c,[
            row([165,120],[7.1,0.]),row([159,121],[0.;2]),row(t[2].xy,[f64::NAN,0.]),
            row(t[1].xy,[0.;2]),row(t[1].xy,[0.;2]),
        ].into_iter()).is_empty()); // East RGB track's +1 X tap would wrap to next scanline.
        p[13*25+13]=f32::NAN;assert!(collect(&t,&p,&c,[row(t[0].xy,[0.;2])].into_iter()).is_empty());
        let other=t[5].xy;t[4].xy=other;
        assert!(collect(&t,&p,&c,[row(other,[0.;2])].into_iter()).is_empty());
    }
}
