//! Observation only: the title's existing typed 1x1/5x1 read-backs in a bounded
//! native photo window. No standalone map, source-value lookup, wait, or SDK input.
use super::{identity, list_key, on, window, HostList};
use std::sync::{LazyLock, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::{
    ID3D12CommandList, ID3D12Resource, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32G32B32A32_FLOAT;

struct Row {
    ticket: u64,
    list: ID3D12CommandList, // pins the identity; no pointer reuse before reset
    buffer: ID3D12Resource, // exact NORMAL read-back allocation
    source: u64,            // opaque shared native-trace texture serial
    frame: u64, width: u32, pitch: usize,
    send: Option<(usize,u64,usize)>, // queue / intended signal value / index in send
    observed: bool, invalid: bool,
}
static ROWS: Mutex<Vec<Row>> = Mutex::new(Vec::new());
static ACTIVE: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicU64 = AtomicU64::new(1);
static PHOTO: LazyLock<bool> = LazyLock::new(||
    std::env::var("VICTORY_NATIVE_TAA_PHOTOMETRY").as_deref()==Ok("1"));
const LIMIT: usize = 32;

/// Do not open the parent window; only sample after its own approved arm has opened.
pub(crate) fn window_for_copy() -> Option<u64> {
    if !on() || !*PHOTO || super::FIRST.load(Ordering::Acquire)==0 {return None}
    let f=crate::passframe::list_frame();
    (f!=0 && window(f)).then_some(f)
}

pub(crate) fn record(list:&HostList, frame:u64, src:crate::object::This,
    texture:&ID3D12Resource, buffer:&ID3D12Resource, width:u32, pitch:usize) {
    let d=unsafe { texture.GetDesc() }; // metadata of the existing resource
    if d.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D || d.Format!=DXGI_FORMAT_R32G32B32A32_FLOAT
      || d.Width!=u64::from(width) || !matches!(width,1|5) || d.Height!=1
      || d.DepthOrArraySize!=1 || d.MipLevels!=1 || d.SampleDesc.Count!=1 || d.SampleDesc.Quality!=0 {return}
    let Some(host)=crate::resource::made_copy(src) else{return};
    if host.texture!=*texture {return}
    let source=identity(&host);
    let Ok(list)=list.list.cast::<ID3D12CommandList>() else{return};
    if source==0 {return}
    let Ok(mut book)=ROWS.lock() else{return};
    if book.len()>=LIMIT {return}
    // One observed source per width/recording frame. A second ambiguous
    // candidate invalidates even an earlier reported value, never replaces it.
    if let Some(r)=book.iter_mut().find(|r|r.frame==frame && r.width==width){
        invalidate(r,"nonunique-meter-shape-in-this-recording-frame");return
    }
    let ticket=NEXT.fetch_add(1,Ordering::Relaxed);
    book.push(Row{ticket,list,buffer:buffer.clone(),source,frame,width,pitch,send:None,observed:false,invalid:false});
    ACTIVE.store(true,Ordering::Release);
}

fn invalidate(r:&mut Row, reason:&'static str) {
    if !r.invalid {
        tracing::info!(target:"victory_gpu::native_taa",ticket=r.ticket,record_frame=r.frame,reason,
            "NTMETER_INVALID discard this ticket including any prior sample");
    }
    r.invalid=true;
}
pub(super) fn sent(q:usize,n:u64,lists:&[Option<ID3D12CommandList>],from:usize){
    if !ACTIVE.load(Ordering::Acquire) {return}
    let Ok(mut book)=ROWS.lock() else{return};
    for (i,l) in lists.iter().enumerate() {
        let Some(l)=l else{continue};
        for r in book.iter_mut().filter(|r|r.list==*l) {
            if q==0 || n==0 || r.send.is_some() {invalidate(r,"ambiguous-or-replayed-send");continue}
            let Some(index)=from.checked_add(i) else{invalidate(r,"index-overflow");continue};
            r.send=Some((q,n,index));
        }
    }
}
pub(super) fn reset(list:&HostList) {
    if !ACTIVE.load(Ordering::Acquire){return}
    let Some(key)=list_key(list) else{return};
    let Ok(mut rows)=ROWS.lock() else{return};
    rows.retain(|r|r.list.as_raw() as usize!=key);
    ACTIVE.store(!rows.is_empty(),Ordering::Release);
}

/// SAFETY: only called inside read_backs_but, after the normal successful Map
/// and copy, before Unmap. Caller supplies the actual mapped row size.
pub(crate) unsafe fn landed(buffer:&ID3D12Resource, row:usize, rows:usize, pitch:usize, mapped:*const u8){
    if !ACTIVE.load(Ordering::Acquire) || rows!=1 || !matches!(row,16|80) || mapped.is_null(){return}
    let Ok(mut book)=ROWS.lock() else{return};
    if book.iter().filter(|r|r.buffer==*buffer).count()!=1{return}
    let Some(r)=book.iter_mut().find(|r|r.buffer==*buffer) else{return};
    if r.invalid {return}
    if r.observed {invalidate(r,"duplicate-landing");return}
    if row!=r.width as usize*16 || r.pitch!=pitch {invalidate(r,"layout-changed");return}
    // Fail closed if the actual execution path didn't invoke the real submit observer.
    let Some((queue,signal_requested,index))=r.send else{invalidate(r,"no-observed-send");return};
    r.observed=true;
    let mut vals=[0f32;20];
    // No destination/title memory read. Exactly one already-mapped and copied
    // row of R32G32B32A32_FLOAT, 16 or 80 B, no padding.
    unsafe { std::ptr::copy_nonoverlapping(mapped,vals.as_mut_ptr().cast::<u8>(),row); }
    let vals=&vals[..row/4];
    if !vals.iter().all(|v|v.is_finite()){invalidate(r,"nonfinite");return}
    tracing::info!(target:"victory_gpu::native_taa",ticket=r.ticket,record_frame=r.frame,
        source_id=r.source,source_subresource=0u32,typed_format=2u32,width=r.width,height=1u32,
        footprint_offset=0u64,footprint_row_pitch=pitch,host_footprint_row_pitch=256u32,
        queue=format_args!("{queue:x}"),signal_requested,list_index=index,values=?vals,
        "NTMETER_LAND actual typed read-back; not an exposure or frame-completion proof");
}
