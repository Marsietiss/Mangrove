//! The selected XY terms in the pinned df11 history sampler are multiplied by
//! b18+8/+12 before the previous image is sampled. These are UV per unit, the
//! convention expected by Streamline, not a pixel displacement from the picture.
#[derive(Clone, Copy)]
pub(super) struct Units([f32;2], [f32;2]);
impl Units {
    pub(super) fn filled(b:&[u8])->Option<Self>{
        if b.len()!=208{return None}
        let w=|i:usize| f32::from_le_bytes(b[i..i+4].try_into().unwrap());
        let dst=[w(32),w(36)]; let inc=[w(8),w(12)];let inv=[w(40),w(44)];
        if [w(0),w(4)]!=[2560.,1440.] || dst!=[w(0),w(4)] ||
           (0..2).any(|a|inv[a].to_bits()!=(1.0f32/dst[a]).to_bits() || !inc[a].is_finite() || inc[a]==0.) {return None}
        Some(Self(inc, [w(64),w(68)]))
    }
    /// The pinned temporal author uses a sample opposite the geometry shift.
    /// Returning it does not establish that the active camera applied it.
    pub(super) fn raster_phase(self)->Option<[f32;2]>{
        let q=self.1.map(|x| -x);
        q.iter().all(|x|x.is_finite() && x.abs()<=0.5).then_some(q)
    }
    #[cfg(test)]
    pub(super) fn raster_sample(self, projected:[f64;2])->Option<[f32;2]>{
        let q=self.raster_phase()?;
        (0..2).all(|i|projected[i].is_finite() &&
            (f64::from(q[i])-projected[i]).abs()<=0.001).then_some(q)
    }
    pub(super) fn normalized(self,fit:[f32;2])->Option<[f32;2]>{
        (self.0.map(f32::to_bits)==fit.map(f32::to_bits)).then_some(self.0)
    }
}
#[cfg(test)]mod shader_units_tests{
 use super::*;
 fn pair()->[u8;208]{let mut b=[0;208];for (off,word) in [(0,0x45200000u32),(4,0x44b40000),(8,0x39cccccd),(12,0x3a360b61),(32,0x45200000),(36,0x44b40000),(40,0x39cccccd),(44,0x3a360b61)]{b[off..off+4].copy_from_slice(&word.to_le_bytes())}b}
 #[test]fn live_units_from_pinned_history_lattice(){let fit=[1./2560.,1./1440.];assert_eq!(Units::filled(&pair()).unwrap().normalized(fit),Some(fit));}
 #[test]fn r14al_bound_phase_is_not_reconstructed_from_matrix_or_frame_id(){
  let mut b=pair(); b[64..68].copy_from_slice(&0.25f32.to_le_bytes());b[68..72].copy_from_slice(&(-0.375f32).to_le_bytes());
  let u=Units::filled(&b).unwrap();assert_eq!(u.raster_sample([-0.25,0.375]),Some([-0.25,0.375]));
  assert!(u.raster_sample([0.25,-0.375]).is_none()); assert!(u.raster_sample([-0.2,0.375]).is_none());
  b[64..68].copy_from_slice(&f32::NAN.to_le_bytes());assert!(Units::filled(&b).unwrap().raster_sample([-0.25,0.375]).is_none());
 }
 #[test]fn mismatch_cannot_stamp_old_scale(){let mut b=pair();b[8..12].copy_from_slice(&(-1f32/2560.).to_le_bytes());let u=Units::filled(&b).unwrap();assert!(u.normalized([1./2560.,1./1440.]).is_none());assert!(u.normalized([-1./2560.,1./1440.]).is_some());}
 #[test]fn rejects_crop_nonfinite_or_truncated(){for(pos,val)in [(32,1280.),(40,1./1280.),(12,f32::NAN),(8,0.)]{let mut b=pair();b[pos..pos+4].copy_from_slice(&val.to_le_bytes());assert!(Units::filled(&b).is_none());}assert!(Units::filled(&pair()[..44]).is_none());}
}
