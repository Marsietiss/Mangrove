//! An already-protected frame can record graphics before its temporal worker.
//! Reuse only the *identity of the pipeline* from a proved prior frame, never
//! that frame's scene, motion, output, bindings or camera.
use super::*;
use crate::draw::native_camera_frame::Stamp;
use crate::pipeline::host::HostPipeline;
use crate::streamline::strict_router as sr;
use std::sync::{Mutex,OnceLock};
use windows::Win32::Graphics::Direct3D12::{ID3D12PipelineState,ID3D12RootSignature,
    D3D12_RESOURCE_DIMENSION_TEXTURE2D,D3D12_RTV_DIMENSION_TEXTURE2D};

fn enabled()->bool {
    static ON:OnceLock<bool>=OnceLock::new();
    *ON.get_or_init(||std::env::var("VICTORY_NATIVE_SR_PROVISIONAL").as_deref()==Ok("1"))
}
#[derive(Clone,PartialEq,Eq)]
pub(super) struct Pipeline { pso:ID3D12PipelineState, root:ID3D12RootSignature, hashes:[[u8;32];2] }
fn pipeline(p:&HostPipeline)->Option<Pipeline>{
    let [vs,ps]=p.stages.as_slice() else{return None};
    if p.compute||p.mesh||p.rects||vs.shader.stage!="vertex"||ps.shader.stage!="pixel"{return None}
    Some(Pipeline{pso:p.pso.clone(),root:p.root.clone(),hashes:[vs.shader.full_hash,ps.shader.full_hash]})
}
#[derive(Clone,PartialEq,Eq)]
pub(super) struct Site{stamp:Stamp,taa:[u8;32],pipeline:Pipeline}
pub(super) fn capture(frame:u64,p:&HostPipeline)->Option<Site>{
    if !enabled(){return None}
    let (stamp,taa)=sr::director::bootstrap::graphics_expectation(frame)?;
    Some(Site{stamp,taa,pipeline:pipeline(p)?})
}
#[derive(Clone,PartialEq,Eq)]
struct Pair{tone:Site,finish:Site}
// Keep a small set of outstanding, physically matched GPU command chains.
// Conflicting duplicates poison the frame; a late confirmation cannot roll the
// selection witness backwards. Loss of evidence disables this optimization.
struct Book<T>{pending:Vec<(u64,Option<T>)>,last:Option<(u64,T)>,watermark:u64}
impl<T:PartialEq> Book<T>{
    const fn new()->Self{Self{pending:Vec::new(),last:None,watermark:0}}
    fn match_pair(&mut self,f:u64,pair:T){
        if f<=self.watermark{return}
        if let Some((_,old))=self.pending.iter_mut().find(|(n,_)|*n==f){
            if old.as_ref()!=Some(&pair){*old=None}
        }else if self.pending.len()<8{self.pending.push((f,Some(pair)))}
    }
    fn accepted(&mut self,f:u64){
        if f<=self.watermark{return}
        self.watermark=f;
        let entry=self.pending.iter().position(|(n,_)|*n==f).and_then(|i|self.pending.swap_remove(i).1);
        self.pending.retain(|(n,_)|*n>f);
        self.last=entry.map(|e|(f,e));
    }
}
static BOOK:Mutex<Book<Pair>>=Mutex::new(Book::new());
pub(super) fn joined(t:&GraphicsReceipt,f:&GraphicsReceipt){
    if !enabled(){return}
    let (Some(t),Some(f))=(&t.prospect,&f.prospect) else{return};
    if t.stamp!=f.stamp || t.taa!=f.taa{return}
    if let Ok(mut b)=BOOK.lock(){b.match_pair(t.stamp.sequence,Pair{tone:t.clone(),finish:f.clone()})}
}
/// Only called after the full matching, noncomposed protected Present/owner
/// proof. This updates no SDK/Present/GPU-completion counter.
pub(crate) fn accepted(frame:u64){if enabled()&&let Ok(mut b)=BOOK.lock(){b.accepted(frame)}}

impl State{
    pub(crate) fn sr_graphics_first_site(&self,list:&HostList,args:[u32;4])->Option<[u8;32]>{
        let frame=crate::passframe::list_frame();
        if !enabled()||frame==0||!sr::active_frame(frame)||list.sr_mark.has()
            || unsafe{list.list.GetType()}!=D3D12_COMMAND_LIST_TYPE_DIRECT
            || self.depth!=0||!matches!(self.topology,4|5)||self.sample_mask.is_some(){return None}
        let p=crate::pipeline::host_pipeline(self.pipeline as crate::object::This)?;
        let [vs,ps]=p.stages.as_slice() else{return None};
        let (tone,w,h,format)=match (vs.shader.hash.as_str(),ps.shader.hash.as_str(),args){
            ("7affbd5bbaa830f3","6318f669e4f17d65",[3,1,3,0]) if self.bounded_tone_ia(p,args)=>(true,2560u32,1440u32,24),
            ("0309a446e1a48352","4f4ec7b16673362f",[3,1,0,0]) if p.native_finish_raster.is_some()=>(false,3840,2160,28),
            _=>return None
        };
        let ([vp],[sc],[handle])=(self.viewports.as_slice(),self.scissors.as_slice(),self.target_handles.as_slice()) else{return None};
        if (vp.TopLeftX,vp.TopLeftY,vp.Width,vp.Height)!=(0.,0.,w as f32,h as f32)||
            (sc.left,sc.top,sc.right,sc.bottom)!=(0,0,w as i32,h as i32){return None}
        let rv=crate::descriptor::rtv_record(*handle)?;let view=rv.desc()?;
        if view.Format.0!=format||view.ViewDimension!=D3D12_RTV_DIMENSION_TEXTURE2D||
            unsafe{view.Anonymous.Texture2D.MipSlice!=0||view.Anonymous.Texture2D.PlaneSlice!=0}{return None}
        let owner=crate::resource::made_copy(rv.resource)?;let d=unsafe{owner.texture.GetDesc()};
        if owner.base!=0||owner.tiled.is_some()||d.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D||
            d.Format.0!=format||d.Width!=u64::from(w)||d.Height!=h||d.MipLevels!=1||
            d.DepthOrArraySize!=1||d.SampleDesc.Count!=1||d.SampleDesc.Quality!=0{return None}
        // The actual stage recorder must still prepare/match the actual bound
        // RTV/SRV/dither; this is only a recording-order selector.
        let now=capture(frame,p)?;
        let book=BOOK.lock().ok()?;let (prev,pair)=book.last.as_ref()?;
        let site=if tone{&pair.tone}else{&pair.finish};
        if !matches!(frame.checked_sub(*prev),Some(1..=3))||site.stamp.viewport!=now.stamp.viewport||
            site.stamp.history_epoch!=now.stamp.history_epoch||site.taa!=now.taa||
            site.pipeline!=now.pipeline{return None}
        Some(now.taa)
    }
}

#[cfg(test)]
mod graphics_first_tests{
    use super::Book;
    #[test]fn record_before_present_is_not_acceptance(){let mut b=Book::new();b.match_pair(9,1);assert!(b.last.is_none());b.accepted(9);assert_eq!(b.last,Some((9,1)))}
    #[test]fn contradictory_or_missing_pair_cannot_certify(){let mut b=Book::new();b.match_pair(2,3);b.match_pair(2,4);b.match_pair(2,3);b.accepted(2);assert!(b.last.is_none());b.match_pair(3,5);b.accepted(4);assert!(b.last.is_none())}
    #[test]fn repeated_checks_and_out_of_order_arrivals(){let mut b=Book::new();b.match_pair(7,3);b.match_pair(7,3);b.match_pair(8,4);b.accepted(8);b.accepted(7);assert_eq!(b.last,Some((8,4)))}
    #[test]fn late_pair_after_missing_ack_is_not_resurrected(){let mut b=Book::new();b.accepted(8);b.match_pair(7,3);b.accepted(7);assert!(b.last.is_none());assert!(b.pending.is_empty())}
}
