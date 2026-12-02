//! Independent camera-control landmarks; selected velocity never selects a landmark.
/// Rows come from the camera projection of fenced depth, after a separate image
/// correspondence and a visibility check. Limit siblings to one vote per tile.
pub(super) fn landmarks(fixed_pose:bool,shifts:[[f64;2];2],rows:Vec<(usize,[u32;2],[f64;2])>)
    ->Option<Vec<([u32;2],[f32;2],[f32;2])>> {
    if fixed_pose || !shifts.iter().flatten().all(|x|x.is_finite() && x.abs()<=2.) {return None}
    let mut slots=[None;48];
    for (tile,xy,delta) in rows {
        if !delta.iter().all(|v|v.is_finite()){return None}
        let slot=slots.get_mut(tile)?;
        if slot.as_ref().is_none_or(|(old,_)|xy<*old){*slot=Some((xy,delta))}
    }
    let mut moved=false;
    let points:Vec<_>=slots.into_iter().flatten().map(|(xy,delta)|{
        let center=xy.map(|v|f64::from(v)+0.5);
        let now=std::array::from_fn::<_,2,_>(|a|center[a]-shifts[1][a]);
        let was=std::array::from_fn::<_,2,_>(|a|center[a]+delta[a]-shifts[0][a]);
        moved|=(0..2).any(|a|(was[a]-now[a]).abs()>=0.8);
        (xy,now.map(|x|x as f32),was.map(|x|x as f32))
    }).collect();
    let (p,_,_)=*points.first()?;
    let spread=points.iter().enumerate().any(|(i,(q,_,_))|points[i+1..].iter().any(|(r,_,_)|{
        let d=|a:u32,b:u32|i128::from(a)-i128::from(b);
        (d(q[0],p[0])*d(r[1],p[1])-d(q[1],p[1])*d(r[0],p[0])).abs()>=4
    }));
    (moved && spread).then_some(points)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn r14m_static_projection_uses_distinct_tiles_and_not_raster_motion() {
        let shift=[[0.4,-0.25],[-0.2,0.25]];
        let set=|motion:f64| vec![(0,[20,20],[0.6+motion,-0.5]), (0,[25,25],[0.6+motion,-0.5]),
            (1,[80,20],[0.6+motion,-0.5]),(8,[20,80],[0.6+motion,-0.5])];
        assert!(landmarks(false,shift,set(0.)).is_none());
        assert!(landmarks(true,shift,set(2.)).is_none());
        let p=landmarks(false,shift,set(2.)).unwrap();assert_eq!(p.len(),3);
        assert_eq!(p[0].0,[20,20]);assert!((p[0].2[0]-p[0].1[0]-2.).abs()<1e-5);
        assert!((p[0].2[1]-p[0].1[1]).abs()<1e-5);
        assert!(landmarks(false,shift,vec![(0,[10,10],[2.,0.]),(1,[20,20],[2.,0.]),(2,[30,30],[2.,0.])]).is_none());
    }
}
