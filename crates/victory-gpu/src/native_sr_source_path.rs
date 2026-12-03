//! Exact Series X route, built on accepted stock-camera presents and the actual
//! prepared stock motion shader. This creates no static or persisted profile.
use super::{cam, sr, staged};
use cam::calibration::{FieldContract,Path};
use std::sync::{Mutex,OnceLock};
use windows::Win32::Graphics::Direct3D12::*;
#[path="native_source_scope.rs"] mod scope;
static PATH:Mutex<scope::Scope<Path,ID3D12CommandQueue>>=Mutex::new(scope::Scope::new());
pub(super) fn enabled()->bool{
    static E:OnceLock<bool>=OnceLock::new();
    *E.get_or_init(||sr::provisional()&&staged::enabled()&&crate::draw::native_sr_encoder::runtime_on()
        && crate::switch::on("VICTORY_NATIVE_SR_SOURCE_ADAPTER"))
}
victory_core::launch_var!("VICTORY_NATIVE_SR_SOURCE_ADAPTER", "0", "The exact Series X source adapter path (1; off: none; with provisional SR and the encoder)");
fn stamp(s:cam::Stamp)->scope::Stamp{scope::Stamp{seq:s.sequence,viewport:s.viewport,epoch:s.history_epoch}}
pub(super) fn presented(s:cam::Stamp,p:Option<Path>,q:&ID3D12CommandQueue,native:bool){
    if enabled()&&let Ok(mut book)=PATH.lock(){book.present(stamp(s),p.map(|p|(p,q.clone())),native)}
}
pub(super) fn prospective(s:cam::Stamp)->Option<Path>{
    if !enabled(){return None}
    PATH.lock().ok()?.prospect(stamp(s))
}
pub(super) fn submitted(s:cam::Stamp,p:Path,q:&ID3D12CommandQueue)->bool{
    enabled()&&PATH.lock().is_ok_and(|b|b.submit(stamp(s),p,q))
}
pub(super) fn declined(frame:u64,reason:&str){
    static N:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
    let n=N.fetch_add(1,std::sync::atomic::Ordering::Relaxed);
    if n<40||n.is_multiple_of(256){tracing::info!(target:"victory_gpu::streamline",frame,reason,"NTS_SOURCE_DECLINED before SDK")}
}
pub(super) fn motion(p:Path,k:super::Key,g:&crate::draw::native_sr_direct::late::Gap,bound:cam::MotionId)->bool{
    let Some((issued,m,raw,out,digest))=g.selected_motion_binding()else{return false};
    let FieldContract::NativeSelectedPixels{selection_proof}=p.field else{return false};
    let d=unsafe{out.GetDesc()};
    issued==k&&m==bound&&m.copy!=0&&m.generation!=0&&raw!=out&&
        digest==selection_proof&&digest==crate::pipeline::host::SELECTED_MOTION_BLAKE3&&
        d.Dimension==D3D12_RESOURCE_DIMENSION_TEXTURE2D&&d.Format.0==16&&d.Width==2560&&d.Height==1440&&
        d.MipLevels==1&&d.DepthOrArraySize==1&&d.SampleDesc.Count==1&&d.SampleDesc.Quality==0
}
