//! Narrow metadata trace of the native temporal chain. No GPU reads, texture creation,
//! barriers, title-memory dereferences or executable/image changes. Candidate names
//! are public host shader-book correlations; only a matched container stem is marked verified.
#[path = "native_camera.rs"]
pub(crate) mod camera;
#[path="native_photo_observer.rs"] pub(crate) mod photo;
#[path="native_meter_landing.rs"] pub(crate) mod meter;
use super::*;
use std::collections::HashMap;
use std::fmt::Write as _;
#[path="native_history.rs"]
pub(crate) mod history;
#[path="native_motion_observer.rs"] pub(crate) mod motion;
use std::sync::{LazyLock, Mutex, Weak};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const HASHES: &[(&str, &str)] = &[
    ("df11dcd012cd7382","CS_TAA2_Resolve"), ("22f4971293b8fdcc","CS_TAA2_Resolve"),
    ("4f4ec7b16673362f","PS_TAA2_SpatialUpscaleWithDithering"),
    ("e535cfd7baac93b8","CS_TAA2_PrepareFrameStats"), ("838fb79614179d81","CS_TAA2_UnpackEntityMask"),
    ("6529806404cec985","CS_SceneColorTemporalResolveDualOutput"), ("c89f7bd38af4f529","CS_SceneColorTemporalResolveDualOutput"),
    ("fecab3f50f335172","CS_SceneColorTemporalResolve"), ("b2b1ea29bc3987db","CS_SceneColorTemporalResolve"),
    ("57618bcd8cc9101e","CS_CombineVelocityTextures"), ("540f95f82b88cc7c","CS_CachePrevVelocity"),
    ("dfba1b3a39e9a19d","CS_CachePrevVelocity"), ("691c456b95e4519f","CS_UpscaleForRendering"),
    ("9ab96b7a002d6ac8","PS_VelocityFill"), ("00ae3e9b98a0ae26","depth_velocity_candidate"),
    ("6318f669e4f17d65","tonemap_candidate"), ("b7a81f5b96f4ca93","camera_mesh_candidate"),
    ("a78d088fa55aa495","hud_composite_candidate")
];
pub(crate) fn on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var("VICTORY_NATIVE_TAA_TRACE").as_deref()==Ok("1"));
    *ON
}
victory_core::launch_var!("VICTORY_NATIVE_TAA_TRACE", "0", "The native temporal chain's metadata trace (1; off: none)");
fn which(hash: &str) -> Option<usize> {
    let h = hash.strip_suffix("-mask").unwrap_or(hash);
    HASHES.iter().position(|p| p.0 == h)
}
pub(crate) fn label(stem:&str, bytes:&[u8])->Option<String> {
    if !(stem.starts_with("CS_") || stem.starts_with("PS_")) { return None; }
    let at=bytes.windows(stem.len()).position(|w|w==stem.as_bytes())?;
    let s=&bytes[at..];
    let n=s.iter().take(140).take_while(|&&v|v.is_ascii_alphanumeric()||v==b'_').count();
    Some(String::from_utf8_lossy(&s[..n]).into_owned())
}
const FRAME_LIMIT: usize=4;
const EVENTS: u64=2400;
const PER_ROLE: u8=4;
#[derive(Default)]
struct Book {
    frames: Vec<(u64,[u8;HASHES.len()])>, lists: HashMap<usize,u64>,
    ids: HashMap<usize,(Weak<crate::resource::HostTexture>,u64)>,
}
static BOOK:LazyLock<Mutex<Book>>=LazyLock::new(||Mutex::new(Book::default()));
static SERIAL:AtomicU64=AtomicU64::new(1);
pub(super) static FIRST:AtomicU64=AtomicU64::new(0);
#[path="native_clip_assignment.rs"] mod assignment;
static WINDOWS:Mutex<assignment::Windows>=Mutex::new(assignment::Windows::new());
pub(crate) fn control_holdout(previous:u64,current:u64)->Option<bool>{
    WINDOWS.lock().ok()?.held(previous,current)
}
static COUNT:AtomicU64=AtomicU64::new(0);
fn frame_ok(f:u64, first:u64)->bool {first!=0 && (f==first || first.checked_add(1)==Some(f))}
/// Read the already-open two-frame window; never arms/rearms or polls a file.
pub(crate) fn admission_sample(frame:u64)->Option<u64>{
    use std::sync::atomic::Ordering::Acquire;
    let first=FIRST.load(Acquire);
    (!RAW_REARMING.load(Acquire) && frame_ok(frame,first)).then_some(first)
}
static ARM: LazyLock<Option<std::path::PathBuf>> = LazyLock::new(|| {
    let p=std::path::PathBuf::from(std::env::var_os("VICTORY_NATIVE_TAA_ARM_FILE")?);
    if !p.is_absolute() || p.file_name()? != "NATIVE-TAA-ARM" {return None;}
    match std::fs::symlink_metadata(&p) {
        Err(e) if e.kind()==std::io::ErrorKind::NotFound => {
            tracing::info!(target:"victory_gpu::native_taa","NTAAARM waiting for a new marker in the approved run directory");
            Some(p)
        }
        _ => {
            tracing::warn!(target:"victory_gpu::native_taa","NTAAARM refused: marker present or cannot check initial state");
            None
        }
    }
});
victory_core::launch_var!("VICTORY_NATIVE_TAA_ARM_FILE", "", "Absolute path of the NATIVE-TAA-ARM marker that re-arms the raw clip window (unset: none)");
pub(crate) fn init_wait(){
    if on(){let _=LazyLock::force(&ARM);}
}
/// Bounded sample of real presenter calls *after* the trace opens. The list
/// recording epoch can differ from the present serial: never equate them.
pub(crate) fn note_present() -> bool {
    static TAKEN: AtomicU64 = AtomicU64::new(0);
    on() && FIRST.load(Relaxed) != 0 && TAKEN.load(Relaxed) < 48
        && TAKEN.fetch_add(1, Relaxed) < 48
}
static NEXT_POLL:AtomicU64=AtomicU64::new(0);
static CLOCK:LazyLock<std::time::Instant>=LazyLock::new(std::time::Instant::now);
static RAW_REARMING:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
fn raw_clip_arm(){
    use std::sync::atomic::Ordering::{Acquire,Release};
    if !crate::streamline::strict_router::requested() || !history::on() || !motion::on(){return}
    // This packet is for the motion-only diagnostic overlay. Don't reset any unrelated photo observer.
    static ALLOW:std::sync::OnceLock<bool>=std::sync::OnceLock::new();
    if !*ALLOW.get_or_init(||std::env::var("VICTORY_NATIVE_TAA_PHOTOMETRY").as_deref()!=Ok("1")){return}
    let first=FIRST.load(Acquire);let issued=crate::passframe::issued_frame();
    if first==0 || issued<=first.saturating_add(8) || !history::closed() || !motion::closed(){return}
    static CLIPS:Mutex<(u64,bool,u8)>=Mutex::new((0,false,1));
    static POLL:AtomicU64=AtomicU64::new(0);let now=CLOCK.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    let due=POLL.load(Relaxed);if now<due || POLL.compare_exchange(due,now.saturating_add(250),Relaxed,Relaxed).is_err(){return}
    let Some(path)=ARM.as_ref()else{return};let Ok(mut count)=CLIPS.lock()else{return};
    if count.2>=8{return}
    if count.0!=first{count.0=first;count.1=false}
    match std::fs::symlink_metadata(path){
      Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{count.1=true;return},
      Ok(m) if count.1 && m.file_type().is_file() && m.len()==0=>{}, _=>return,
    }
    let Some(next)=issued.checked_add(2)else{return};
    RAW_REARMING.store(true,Release);
    if FIRST.load(Acquire)==first && history::closed() && motion::closed(){
        // All prior CPU receipts have finished, no old GPU readback remains, old frame bound exhausted.
        // Keep monotonic frame, source/sequence and list IDs; never clear the strict camera history.
        crate::streamline::strict_router::director::bootstrap::collector::close_window(first);
        history::rearm();motion::rearm(); // keep COUNT/SERIAL/ISS/SUB monotonic
        // Once chosen, a missing or bad clip retains its ordinal. The SDK fitter
        // cannot relabel an easy training observation as an independent holdout.
        if let Ok(mut w)=WINDOWS.lock(){w.arm(count.2+1,next);}
        FIRST.store(next,Release);count.0=next;count.1=false;count.2+=1;
        tracing::info!(target:"victory_gpu::native_taa",clip=count.2,first_rec_frame=next,
            "NTRAW_REARM new bounded reference capture; this marker identifies timing only");
    }
    RAW_REARMING.store(false,Release);
}
fn window(frame:u64)->bool {
    if RAW_REARMING.load(std::sync::atomic::Ordering::Acquire){return false}
    let first=FIRST.load(Relaxed);
    if first!=0{return frame_ok(frame,first) && COUNT.load(Relaxed)<EVENTS;}
    let Some(path)=ARM.as_ref() else{return false};
    let now=CLOCK.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    let due=NEXT_POLL.load(Relaxed);
    if now>=due && NEXT_POLL.compare_exchange(due,now.saturating_add(250),Relaxed,Relaxed).is_ok()
        && std::fs::symlink_metadata(path).is_ok_and(|m|m.file_type().is_file() && m.len()==0)
    {
        // Sample the *next* two recording frames, not an arbitrary tail of
        // the current frame. No payload or shader labels captured before these.
        let start=crate::passframe::issued_frame().max(frame).saturating_add(1);
        if FIRST.compare_exchange(0,start,Relaxed,Relaxed).is_ok(){
            if let Ok(mut w)=WINDOWS.lock(){w.arm(1,start);}
            tracing::info!(target:"victory_gpu::native_taa","NTAAARM open first_rec_frame={start} count=2; record/proxy only until queue-send record");
        }
    }
    false
}
pub(crate) fn table_sample(hash:&str)->bool {
    on() && which(hash).is_some() && window(crate::passframe::list_frame())
}
fn list_key(list:&HostList)->Option<usize>{
    list.list.cast::<ID3D12CommandList>().ok().map(|l|l.as_raw() as usize)
}
fn ticket(f:u64,role:usize,k:usize)->Option<(u64,u64)> {
    let mut b=BOOK.lock().unwrap_or_else(|e|e.into_inner());
    if COUNT.load(Relaxed)>=EVENTS {return None;}
    if !b.frames.iter().any(|r|r.0==f) {
        if b.frames.len()>=FRAME_LIMIT {
            let first=b.frames.iter().map(|r|r.0).min()?;
            if first>=f {return None;}
            b.frames.retain(|r|r.0!=first);
        }
        b.frames.push((f,[0;HASHES.len()]));
    }
    let count=&mut b.frames.iter_mut().find(|p|p.0==f)?.1[role];
    if *count>=PER_ROLE{return None} *count+=1;
    if b.lists.len()>=512 && !b.lists.contains_key(&k) {return None;}
    let token=*b.lists.entry(k).or_insert_with(||SERIAL.fetch_add(1,Relaxed));
    let n=COUNT.fetch_add(1,Relaxed)+1; Some((token,n))
}
pub(crate) fn reset(list:&HostList){
    meter::reset(list);
    photo::reset(list);
    camera::reset(list);
    history::reset(list);
    motion::reset(list);
    if on() && COUNT.load(Relaxed)>0 && let Some(k)=list_key(list){
        BOOK.lock().unwrap_or_else(|e|e.into_inner()).lists.remove(&k);
    }
}
pub(crate) fn sent(queue:usize,fence:u64,lists:&[Option<ID3D12CommandList>],from:usize){
    meter::sent(queue,fence,lists,from);
    history::send(queue,fence,lists,from);
    raw_clip_arm(); // ordinary serialized host send; never enables an SDK feature
    if !on()||COUNT.load(Relaxed)==0{return;}
    let b=BOOK.lock().unwrap_or_else(|e|e.into_inner());
    for (i,l) in lists.iter().enumerate(){
        if let Some(token)=l.as_ref().and_then(|v|b.lists.get(&(v.as_raw() as usize))){
            if camera::active() {
                let ptr=l.as_ref().unwrap().as_raw();
                let unique=lists.iter().flatten().filter(|v|v.as_raw()==ptr).take(2).count()==1;
                camera::send(*token,queue,fence,unique);
            }
            tracing::info!(target:"victory_gpu::native_taa","NTAASEND queue={queue:x} fence={fence} index={} list={token} completion=unproven",from+i);
        }
    }
}
fn identity(h:&std::sync::Arc<crate::resource::HostTexture>)->u64{
    let k=std::sync::Arc::as_ptr(h) as usize;
    let mut b=BOOK.lock().unwrap_or_else(|e|e.into_inner());
    if let Some((w,id))=b.ids.get(&k) && w.ptr_eq(&std::sync::Arc::downgrade(h)){return *id;}
    if b.ids.len()>=1024 {b.ids.retain(|_,(w,_)|w.strong_count()!=0);}
    if b.ids.len()>=1024{return 0;}
    let id=SERIAL.fetch_add(1,Relaxed);
    b.ids.insert(k,(std::sync::Arc::downgrade(h),id)); id
}
fn tex(key:usize,desc:Option<&[u32;10]>,uav:bool)->String {
    if key==0 {return "null".into()}
    let Some(h)=crate::resource::made_copy(key as This) else{return format!("guest={key:x}:host_unknown")};
    // SAFETY: a strong copy of an already-created native texture. No GPU read.
    let d=unsafe{h.texture.GetDesc()};
    let mut v=format!("guest={key:x}:copy={}:native={:x}:alloc={}x{}x{}:fmt={}:mips={}",
        identity(&h),h.texture.as_raw() as usize,d.Width,d.Height,d.DepthOrArraySize,d.Format.0,d.MipLevels);
    // Exact explicit Texture2D views only. Other dimensions, default views
    // and aliasing retain their raw record; do not invent an active rectangle.
    if let Some(words)=desc {
        let _=write!(v,":view={words:?}");
        let mip=if uav{words[2]}else{words[4]};
        let dim=if uav{D3D12_UAV_DIMENSION_TEXTURE2D.0}else{D3D12_SRV_DIMENSION_TEXTURE2D.0};
        if words[1]==dim as u32 && mip<u32::from(d.MipLevels) && mip<32 {
            let plane=if uav{words[3]}else{words[6]};
            let _=write!(v,":view_fmt={}:mip={mip}:plane={plane}:mip_extent={}x{}",
                crate::resource::pc_format(words[0]),(d.Width>>mip).max(1),(d.Height>>mip).max(1));
        }
    }
    v
}
fn texture(k:usize)->String { tex(k,None,false) }
fn view(v:Option<View>)->String {
    match v {
        Some(View::Shader(r,d))=>tex(r,d.as_ref(),false),
        Some(View::Unordered(r,_,d))=>tex(r,d.as_ref(),true),
        Some(View::Constant(a,n))=>format!("cb={a:x}+{n}"),
        Some(View::Placed(u,r,d))=>{
            let a=u64::from(d[10])|(u64::from(d[11])<<32);
            let k=if r[0]!=1 {crate::resource::texture_at_made(a,&r)} else {None};
            format!("placed={a:x}:{}",k.map_or_else(||format!("host_unknown:view={:?}",&d[..10]),|t|tex(t as usize,d[..10].try_into().ok(),u)))
        }
        Some(_)=>"other".into(), None=>"unknown".into(),
    }
}
pub(crate) fn selected_window(f:u64)->bool{on() && window(f)}
pub(crate) fn issue(s:&State,list:&HostList,p:&HostPipeline,kind:&str,shape:[u32;3])->bool{issue_projected(s,list,p,kind,shape,None)}
pub(crate) fn issue_projected(s:&State,list:&HostList,p:&HostPipeline,kind:&str,shape:[u32;3],projected:Option<&super::native_sr_aux_issue::WarmSelected>)->bool{
    if !on(){return false;}
    let Some((stage,role))=p.stages.iter().find_map(|st|which(&st.shader.hash).map(|r|(st,r)))else{return false};
    let f=crate::passframe::list_frame();
    if !window(f){return false;}
    let Some((token,n))=list_key(list).and_then(|k|ticket(f,role,k))else{return false};
    if role==0 && kind=="dispatch" && camera::on(){camera::issued(s,list,p,f,token,n,shape);}
    if stage.shader.hash == crate::descriptor::host::sr_provenance::TAA && crate::descriptor::host::sr_provenance::on() {
        let prepared=if kind=="dispatch"{s.native_taa_prepared(list,p,shape)}else{None};
        if let Some(t)=prepared.as_ref(){
            let current=s.native_taa_prepared_current(list,p,shape,t);
            tracing::info!(target:"victory_gpu::native_taa","NTAAPREPARED frame={f} list={token} seq={n} bind={} grid={:?} same_bind={current} scope=typed_inputs_only",t.bind_id,t.grid_extent);
        }else{tracing::info!(target:"victory_gpu::native_taa","NTAAPREPARED frame={f} list={token} seq={n} status=unavailable");}
        if let Some(i) = prepared.map(|t|t.inputs).or_else(||s.native_taa_inputs(list,p)) {
            for (dw,b) in [(56,&i.color),(32,&i.depth),(80,&i.motion)] {
                // Captured only for typed TEXTURE2D descriptors.
                let plane = unsafe { b.srv.Anonymous.Texture2D };
                tracing::info!(frame=f, recording=i.recording, heap=i.heap_id, base=i.base_index, slot=b.slot,
                    dw, gen=b.generation, copy=b.copy.serial, format=b.srv.Format.0, plane=plane.PlaneSlice,
                    mip=plane.MostDetailedMip, levels=plane.MipLevels, component_map=b.srv.Shader4ComponentMapping,
                    min_lod=plane.ResourceMinLODClamp, "native TAA authored SRV");
            }
        } else { tracing::info!(frame=f, "native TAA authored SRV triple unavailable"); }
    }
    if history::on() && kind=="draw" && matches!(stage.shader.hash.as_str(),"9ab96b7a002d6ac8"|"00ae3e9b98a0ae26"){
        let stages:Vec<_>=p.stages.iter().map(|st|(st.shader.stage,st.shader.full_hash,*blake3::hash(&st.translated().host.dxil).as_bytes())).collect();
        tracing::info!(target:"victory_gpu::native_taa",frame=f,record_seq=n,list=token,?stages,
            actual_pso=s.host_pipeline==p.pso.as_raw() as usize,state=%p.state,stencil_ref=?s.stencil,
            sample_override=?s.sample_mask,depth_bounds=?s.depth_bounds,shape=?shape,
            "NTRAW_FINAL known raw-field candidate; PSO metadata, not proof of color export or coverage");
    }
    let depth_rebound=role==0 && kind=="dispatch" && motion::on() && motion::issued(s,list,p,f,(token,n),shape,projected);
    let stem=HASHES[role].1;
    let name=stage.shader.native_trace_label(stem);
    let mut row=format!("observed={} ",name.as_deref().unwrap_or("not_resident_or_unnamed"));
    // Current, actually bound PSO, in the already sampled native issue window.
    // Compare with the retained PrepareFrameStats candidate. A match identifies code only.
    if p.compute && kind=="dispatch" && stage.shader.hash=="e535cfd7baac93b8"
        && s.host_pipeline==p.pso.as_raw() as usize && p.stages.len()==1 {
        let dx=&stage.translated().host.dxil;
        let _=write!(row," prepare_issued_dxil_blake3={} prepare_issued_dxil_bytes={} ",blake3::hash(dx),dx.len());
    }
    if let Some(v)=s.viewports.first(){let _=write!(row," vp={},{},{},{}",v.TopLeftX,v.TopLeftY,v.Width,v.Height);}
    if let Some(v)=s.scissors.first(){let _=write!(row," sc={},{},{},{}",v.left,v.top,v.right,v.bottom);}
    if !p.compute && let Some((rt,ds))=&s.host_targets {
        for (i,(native,(r,d))) in rt.iter().take(8).enumerate(){let _=write!(row," rt{i}={native:x}:{}:view={d:?}",texture(*r));}
        if let Some((native,(r,d)))=ds{let _=write!(row," ds={native:x}:{}:view={d:?}",texture(*r));}
    }
    let t=stage.translated(); let _=write!(row," threads={:?} used={} dynamic_indexing=unresolved ",t.threads,t.used.len());
    // Inspect only the already-bound, registered host heap.
    for u in t.used.iter().take(48){
        let (slot,d)=(u.slot,u.table_offset_dwords);
        let _=write!(row," | {:?}@{:?}/{slot}+{d} reg={} stride={}",u.kind,u.root,u.lower_bound,u.stride);
        if u.root==RootType::Table {
            let guest=s.bound_table_view(p.compute,(slot,d));
            let witnessed = s.native_tables.iter().find(|v| v.0 == role && v.1 == slot)
                .and_then(|&(_, _, base, synthesized)| {
                    if !s.host_heaps_set || s.host_heaps != s.heaps || d % 8 != 0 || base % 32 != 0 {
                        return None;
                    }
                    let (registered, native) = s.native_slot_heap?;
                    let Some(&Root::Table(handle))=s.roots_ref(p.compute).get(usize::from(slot)) else {return None};
                    let src = handle.checked_add(u64::from(d) * 4)?;
                    let idx = base.checked_add(d.checked_mul(4)?)? / 32;
                    let physical = matches!(HASHES[role].0, "df11dcd012cd7382" | "22f4971293b8fdcc" |
                        "4f4ec7b16673362f" | "6318f669e4f17d65")
                        && matches!(u.kind, ResourceType::Srv | ResourceType::Uav);
                    // with_heap pins the registered Heap while looking up the slot.
                    // A missing public handle isn't a pointer, and fallback isn't the title heap.
                    crate::descriptor::with_heap(registered, |g| {
                        let h = g.native_trace_host_if_made()?;
                        let src_index = g.index(src)?;
                        if g.samplers() || h.heap.as_raw() as usize != native
                            || g.index(handle).is_none() || (handle - g.start) % 32 != 0
                            || (!synthesized && (handle - g.start != u64::from(base) || idx != src_index || idx >= h.count()))
                            || (synthesized && idx < h.count()) { return None; }
                        let logical = (!synthesized).then(|| h.native_trace_view(idx)).flatten();
                        let backing = physical.then(|| h.native_slot_backing(idx));
                        Some((idx, logical, backing, synthesized, native))
                    }).flatten()
                });
            let _=write!(row," guest[{}]",view(guest));
            if let Some((idx, logical, backing, synthesized, native)) = witnessed {
                let _=write!(row," heapSome({idx})[{}]",view(logical));
                if let Some(backing) = backing {
                    let provenance = if synthesized { "rebuilt" } else { "direct" };
                    let _=write!(row," issue_static_slot[heap={native:x}:slot={idx}:base={provenance}:{backing}]");
                }
            } else {
                row.push_str(" heapNone[unknown] issue_static_slot[unresolved]");
            }
        } else if let Some(Root::View(addr))=s.roots_ref(p.compute).get(usize::from(slot)){
            let _=write!(row," root_va={addr:x}:extent_unknown");
        }
    }
    tracing::info!(target:"victory_gpu::native_taa","NTAAISSUE rec_frame={f} record_seq={n} list={token} kind={kind} hash={} role={} shape={shape:?} {row}",stage.shader.hash,HASHES[role].1);
    let photo_rebound=role==0 && kind=="dispatch" && photo::on() && photo::issued(s,list,p,f,token,n);
    depth_rebound || photo_rebound
}
pub(crate) fn uploaded_base(s:&mut State,hash:&str,slot:u8,value:u32,synthesized:bool) {
    let Some(role) = which(hash) else { return };
    if s.native_tables.len() < 64 { s.native_tables.push((role,slot,value,synthesized)); }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn distinguishes_temporal_spatial_and_parallel_work(){
        assert_eq!(which("df11dcd012cd7382"),Some(0));assert_eq!(which("4f4ec7b16673362f-mask"),Some(2));
        assert_eq!(which("CS_ScreenProbes_TemporalResolve"),None);
        assert!(frame_ok(60370,60370));assert!(frame_ok(60371,60370));assert!(!frame_ok(60372,60370));
        assert!(!frame_ok(60490,60370));
        let hud=which("a78d088fa55aa495").unwrap(); assert_eq!(hud,HASHES.len()-1);
        let mut b=Book::default();b.frames.push((60370,[0;HASHES.len()]));b.frames[0].1[hud]+=1;
        assert_eq!(b.frames[0].1[hud],1);
        assert!(!frame_ok(60369,60370));assert!(!frame_ok(0,0));
    }
}
