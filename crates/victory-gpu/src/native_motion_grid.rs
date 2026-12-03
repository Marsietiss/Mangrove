#[cfg(test)]
mod tests{
 use super::*;
 #[test]fn r14u_shared_grid_uniform_and_roi(){
 let e=[2560,1440];let a=Grid::new(e,None).unwrap();let b=Grid::new(e,Some("576,240,1184,832")).unwrap();
 assert_eq!((a.at(0),a.at(47)),(Some([160,120]),Some([2400,1320])));
 let count=|g:&Grid|(0..48).filter(|&i|{let [x,y]=g.at(i).unwrap();(576..1184).contains(&x)&&(240..832).contains(&y)}).count();
 assert_eq!(count(&a),4);assert_eq!(count(&b),16);assert_eq!(b.at(48),None);
 for i in 0..48{let [x,y]=b.at(i).unwrap();assert!(x>=12&&x+12<e[0]&&y>=12&&y+12<e[1]);for j in 0..i{let [u,v]=b.at(j).unwrap();assert!(x.abs_diff(u)>=25||y.abs_diff(v)>=25)}}
 }
 #[test]fn r14u_shared_grid_refuses_malformed_or_overlapping_windows(){
  for v in ["","0,0,1,1","576,240,600,832","576,400,400,240","1,2,4294967295,50","1,2,3","2,4,8,-1","128,40,2488,1439"]{assert!(Grid::new([2560,1440],Some(v)).is_none(),"{v}");}
  assert!(Grid::new([128,128],None).is_none());
 }
 #[test]fn r14u_shared_grid_checks_every_gpu_tile_not_just_dispatch_cookie(){
 let a=Grid::new([2560,1440],None).unwrap();let b=Grid::new([2560,1440],Some("576,240,1184,832")).unwrap();
 let mut echo=Vec::new();for i in 0..48{for w in b.at(i).unwrap(){echo.extend_from_slice(&w.to_le_bytes());}}
 assert!(b.matches_echo(&echo));assert!(!a.matches_echo(&echo));echo[8*47+4]^=1;assert!(!b.matches_echo(&echo));assert!(!b.matches_echo(&echo[..382]));
 }
}
/// One predeclared spatial layout shared by the color, depth and selected-motion
/// observers. Only the sample *locations* vary; no estimator uses a motion vector to choose them.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) struct Grid { xs:[u32;8], ys:[u32;6] }
fn at_cell(a:u32,b:u32,n:usize,i:usize)->Option<u32>{
 if a>=b||i>=n{return None}
 u32::try_from(u64::from(a)+u64::from(b-a)*(2*i+1) as u64/(2*n) as u64).ok()
}
fn axis<const N:usize>(size:u32,span:Option<(u32,u32)>,flank:usize)->Option<[u32;N]>{
 let mut out=[0;N];for(i,v)in out.iter_mut().enumerate(){
  *v=match span{
    None=>at_cell(0,size,N,i)?,
    Some((a,b)) if a<b && b<size && a>0=>{
      if i<flank{at_cell(0,a,flank,i)?}
      else if i<N-flank{at_cell(a,b,N-2*flank,i-flank)?}
      else{at_cell(b,size,flank,i-(N-flank))?}
    },_=>return None,
  }
 }
 (out[0]>=12&&out[N-1].checked_add(12)?<size&&out.windows(2).all(|w|w[1].checked_sub(w[0]).is_some_and(|n|n>=25))).then_some(out)
}
impl Grid{
 pub(crate) fn new(e:[u32;2],roi:Option<&str>)->Option<Self>{
  let r=if let Some(v)=roi{
    let mut it=v.split(',');let mut a=[0;4];for x in &mut a{*x=it.next()?.parse::<u32>().ok()?}if it.next().is_some(){return None}
    if e!=[2560,1440]{return None}Some(a)
  }else{None};
  Some(Self{xs:axis(e[0],r.map(|p|(p[0],p[2])),2)?,ys:axis(e[1],r.map(|p|(p[1],p[3])),1)?})
 }
 pub(crate) fn at(&self,i:usize)->Option<[u32;2]>{(i<48).then(||[self.xs[i%8],self.ys[i/8]])}
 #[cfg(feature="diagnostics")]
 pub(crate) fn constants(&self,ticket:[u32;2])->[u32;16]{
   let mut w=[0;16];w[..8].copy_from_slice(&self.xs);w[8..14].copy_from_slice(&self.ys);w[14..].copy_from_slice(&ticket);w
 }
 pub(crate) fn matches_echo(&self,data:&[u8])->bool{
   data.len()==48*8 && data.chunks_exact(8).enumerate().all(|(i,b)|self.at(i)==Some([
     u32::from_le_bytes(b[..4].try_into().unwrap()),u32::from_le_bytes(b[4..].try_into().unwrap())]))
 }
}
pub(crate) fn active(e:[u32;2])->Option<Grid>{
 static ROI:std::sync::OnceLock<Result<Option<String>,()>>=std::sync::OnceLock::new();
 let roi=ROI.get_or_init(||match std::env::var("VICTORY_NATIVE_MOTION_SAMPLE_RECT"){
   Ok(s)=>Ok(Some(s)),Err(std::env::VarError::NotPresent)=>Ok(None),Err(_)=>Err(())});
 Grid::new(e,roi.as_ref().ok()?.as_deref())
}
victory_core::launch_var!("VICTORY_NATIVE_MOTION_SAMPLE_RECT", "", "The 48 motion sample windows' rectangle x0,y0,x1,y1 at 2560x1440 (unset: the default grid)");
