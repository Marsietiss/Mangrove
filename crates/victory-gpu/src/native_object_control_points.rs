//! Convert independent raster-space geometry tracks to the same input-pixel
//! coordinate system as calibration. Never derive the track from SDK motion.
pub(super) fn positions(xy:[u32;2],delta:[f64;2],raster:[[f64;2];2],size:[u32;2])->Option<([f32;2],[f32;2])>{
    let mut now=[0.;2];let mut old=[0.;2];
    for i in 0..2{
        if xy[i]>=size[i]{return None}
        let center=f64::from(xy[i])+0.5;
        now[i]=(center-raster[1][i])as f32;
        old[i]=(center+delta[i]-raster[0][i])as f32;
        let domain=0.0..size[i] as f32;
        if !domain.contains(&now[i]) || !domain.contains(&old[i]){return None}
    }
    Some((now,old))
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn r14p_object_geometry_does_not_double_subtract_jitter(){
        let p=[[0.25,-0.5],[-0.25,0.0]];
        let (now,old)=positions([9,11],[1.5,2.5],p,[2560,1440]).unwrap();
        assert_eq!(now,[9.75,11.5]); assert_eq!(old,[10.75,14.5]);
        assert!(positions([0,11],[-2.,0.],p,[2560,1440]).is_none());
        assert!(positions([9,11],[f64::NAN,0.],p,[2560,1440]).is_none());
    }
}
