//! Owned base-plane escrow. Read at actual title Present enqueue, check at actual
//! DIRECT submission, then independently acknowledge DXGI's accepted source.
//! Never trust previous back-buffer parity, frame numerology, or a log value.
use crate::streamline::strict_router::{self as sr,Key};
use crate::resource::HostTexture;
use std::sync::{Arc,Mutex};
use std::sync::atomic::{AtomicU64,Ordering};
use std::cell::Cell;
use windows::core::Interface;
use windows::Win32::Graphics::{Direct3D12::*,Dxgi::Common::*};
const N:usize=12;
struct Row{frame:u64, guest_queue:usize, base:Arc<HostTexture>, sent:Option<(Key,ID3D12CommandQueue,sr::live::Signal)>}
static ROWS:Mutex<Vec<Row>>=Mutex::new(Vec::new());
static ACCEPTED:AtomicU64=AtomicU64::new(0);
thread_local!{static ACTUAL_LANE:Cell<usize>=const{Cell::new(0)};}
pub(crate) struct Lane(usize);
pub(crate) fn current_lane()->usize{ACTUAL_LANE.with(Cell::get)}
pub(crate) fn enter(q:usize)->Lane{Lane(ACTUAL_LANE.with(|k|k.replace(q)))}
impl Drop for Lane{fn drop(&mut self){ACTUAL_LANE.with(|k|k.set(self.0));}}
pub(crate) fn queued(frame:u64,q:usize,texture:Option<&Arc<HostTexture>>,overlay:bool){
    if !sr::observes_native(){return}
    let Some(base)=texture else{return};let d=unsafe{base.texture.GetDesc()};
    if frame==0 || q==0 || overlay || d.Format!=DXGI_FORMAT_R8G8B8A8_UNORM
        || d.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D || d.Width!=3840 || d.Height!=2160
        || d.DepthOrArraySize!=1 || d.MipLevels!=1 || d.SampleDesc.Count!=1 || base.base!=0 {return}
    let mut r=ROWS.lock().unwrap();
    if let Some(previous)=r.iter_mut().find(|x|x.frame==frame){
        if sr::requested(){sr::fatal("duplicate logical base present")}
        previous.guest_queue=0;
        return;
    }
    if r.len()>=N{
        if sr::requested(){sr::fatal("base present backlog at capacity; never evict an active frame")}
        return;
    }
    r.push(Row{frame,guest_queue:q,base:base.clone(),sent:None});
}
pub(crate) fn bind(frame:u64,target:&ID3D12Resource)->Result<(),String>{
    let q=ACTUAL_LANE.get();if q==0{return Err("not the original behind::Job's queue lane".into())}
    let r=ROWS.lock().unwrap();let b=r.iter().find(|b|b.frame==frame && b.guest_queue==q && b.sent.is_none()).ok_or("no matching already-enqueued base at queue admission")?;
    if b.base.texture!=*target{return Err("finish did not target the true same-frame base".into())}Ok(())
}
pub(crate) fn before_display(frame:u64,texture:Option<&Arc<HostTexture>>,overlay:bool){
    if !sr::active_frame(frame){return}
    if sr::director::lock_native_for_present(frame){
        if ROWS.lock().unwrap().iter().any(|r|r.frame==frame && r.sent.is_some()){sr::fatal("native frame owns a strict submission")}
        return
    }
    let b=ROWS.lock().unwrap();let r=b.iter().find(|b|b.frame==frame).unwrap_or_else(||sr::fatal("active frame has no announced base; do not claim SR"));
    if overlay || texture.is_none_or(|b|b.texture!=r.base.texture) || r.sent.is_none(){
       sr::fatal("active frame reached Present without an accepted complete protected submit; no mixed/native fallback")
    }
}
pub(super) fn committed(k:Key,queue:&ID3D12CommandQueue,signal:sr::live::Signal){
    let lane=ACTUAL_LANE.get();let mut r=ROWS.lock().unwrap();let b=r.iter_mut().find(|b|b.frame==k.frame && b.guest_queue==lane)
       .unwrap_or_else(||sr::fatal("lost sealed base at host signal"));
    if b.sent.is_some() || signal.value==0 || signal.sequence!=k.frame{sr::fatal("duplicate/invalid signal for primary base")}
    b.sent=Some((k,queue.clone(),signal));
}

/// The rendered frame's protected consumer and backbuffer copy have both
/// been queued. Give FG the inputs only on that same queue and timeline.
pub(crate) fn framegen_inputs(
    frame: u64,
    queue: &ID3D12CommandQueue,
    src: &ID3D12Resource,
    timeline: &ID3D12Fence,
    copy_signal: u64,
) -> Option<(crate::streamline::SeriesXFrame, u64)> {
    if !crate::streamline::series_x_fg_ready() || crate::streamline::framegen_wanted() == 0
        || copy_signal == 0 || copy_signal == u64::MAX {
        return None;
    }
    let hudless = sr::director::framegen_hudless(frame, queue, src, copy_signal)?;
    let mut rows = ROWS.lock().ok()?;
    let row = rows.iter_mut().find(|r| r.frame == frame && r.guest_queue != 0 && r.base.texture == *src)?;
    if let Some((key, submitted_queue, submitted)) = &mut row.sent {
        if key.frame != frame || submitted.sequence != frame || submitted_queue != queue
            || submitted.timeline != *timeline || submitted.value == 0 || submitted.value >= copy_signal
        {
            return None;
        }
        return submitted.framegen.take().map(|inputs| (inputs, hudless));
    }
    drop(rows);
    sr::director::native_fg_inputs(frame, queue, src, copy_signal).map(|inputs| (inputs, hudless))
}
/// Actual back-buffer, source, and ordering evidence after DXGI returned.
pub(crate) struct Returned<'a> {
    pub(crate) frame: u64,
    pub(crate) queue: &'a ID3D12CommandQueue,
    pub(crate) src: &'a ID3D12Resource,
    pub(crate) size: [u32; 2],
    pub(crate) composed: bool,
    pub(crate) back: &'a ID3D12Resource,
    pub(crate) swap: &'a windows::Win32::Graphics::Dxgi::IDXGISwapChain3,
    pub(crate) timeline: &'a ID3D12Fence,
    pub(crate) ahead_fence: u64,
    pub(crate) hr: i32,
}
/// On an unadmitted regular frame remove its escrow too. This is post-DXGI,
/// not a test used to guess admission or re-render a frame after submission.
pub(crate) fn returned(Returned { frame, queue, src, size, composed, back, swap, timeline, ahead_fence, hr }: Returned<'_>) {
    if !sr::observes_native(){return}
    let row={let mut g=ROWS.lock().unwrap();g.iter().position(|b|b.frame==frame).map(|i|g.remove(i))};let bd=unsafe{back.GetDesc()};
    let ok=hr==0 && !composed && size==[3840,2160] && bd.Width==3840 && bd.Height==2160 && src!=back;
    // Diagnose bad strict association before consuming a valid camera proof.
    if let Some(r)=row.as_ref() && let Some((_,q,mark))=r.sent.as_ref()
        && (!ok || !crate::host::present_sync::protected(hr,ahead_fence,mark.value,queue,src,timeline,q,&r.base.texture,&mark.timeline)){sr::fatal("actual base/signal mismatch; do not advance camera history")}
    let proof=sr::director::actual_present(frame,queue,src,swap,ok,ahead_fence,row.as_ref().filter(|r|r.guest_queue!=0).map(|r|&r.base.texture));
    let Some((row,(key,q,signal)))=row.and_then(|mut r|r.sent.take().map(|sent|(r,sent))) else{
        if proof.is_some(){sr::fatal("strict presentation acknowledgement without the matching protected submission")}
        return
    };
    if !proof.is_some_and(|receipt|receipt.matches(key,queue,src)){
        sr::fatal("no positive same-frame camera/HUD acknowledgement; displayed count unchanged")
    }
    let fence=signal.value;
    if src==back || composed || size!=[3840,2160]
       || bd.Width!=3840 || bd.Height!=2160 || !crate::host::present_sync::protected(hr,ahead_fence,fence,queue,src,timeline,&q,&row.base.texture,&signal.timeline){sr::fatal("submitted SR base not accepted by this actual uncomposed DXGI present; displayed count unchanged")}
    sr::live::accepted(frame,queue,&signal,timeline,ahead_fence);
    crate::draw::native_sr_graphics::first::accepted(frame);
    let count=ACCEPTED.fetch_add(1,Ordering::Relaxed)+1;
    tracing::info!(target:"victory_gpu::streamline",frame,fence,ahead_fence,dxgi_hr=hr,count,
        queue=q.as_raw() as usize,source=src.as_raw() as usize,back=back.as_raw() as usize,
        "strict SR base accepted by matching DXGI Present; not physical scanout");
}
