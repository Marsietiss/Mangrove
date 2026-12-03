//! Physical resource binding witness, not a shader read/write counter. No guest-memory access.
use super::{HostList,HostPipeline,State,RootType,ResourceType};
#[path="native_raw_velocity.rs"] mod raw_velocity;
#[path="native_r_buffer.rs"] pub(crate) mod r_buffer;
#[path="native_photo_path.rs"] pub(crate) mod photo_path;
use std::collections::HashMap;
use std::sync::{Arc,Weak,OnceLock,Mutex,LazyLock};
use std::sync::atomic::{AtomicBool,AtomicU64,AtomicUsize,Ordering::{Relaxed,Acquire,Release}};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::*;
#[path="native_scene_history_veto.rs"] pub(crate) mod s3;
const CS:&str="df11dcd012cd7382";
const FR:u64=4;
const MAX_SLOTS:usize=512;
const MAX_EVENTS:usize=512;
const SCAN:u64=65_536;
static ON:OnceLock<bool>=OnceLock::new();
pub(crate) fn on()->bool{*ON.get_or_init(||super::on() && std::env::var("VICTORY_NATIVE_TAA_LINEAGE").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_NATIVE_TAA_LINEAGE", "0", "Physical resource binding lineage of the native temporal chain (1; off: none; with the TAA trace)");
fn frame()->Option<(u64,usize)>{
    if !on() || super::RAW_REARMING.load(Acquire){return None} let first=super::FIRST.load(Acquire); if first==0{return None}
    let f=crate::passframe::list_frame();let i=f.checked_sub(first)?; (i<FR && crate::passframe::issued_frame()<=first.saturating_add(FR+2)).then_some((f,i as usize))
}
static RAW:[AtomicUsize;2]=[const{AtomicUsize::new(0)};2]; // format 34 then 16; pin both in Book
// Optional third *role*, one held COM owner per armed epoch, never a hard-coded address.
static SCENE:AtomicUsize=AtomicUsize::new(0);
static SCENE_FULL:AtomicBool=AtomicBool::new(false);
const SCENE_BUDGET:usize=64;
pub(crate) fn scene_requested()->bool{static O:OnceLock<bool>=OnceLock::new();
    *O.get_or_init(||on() && std::env::var("VICTORY_NATIVE_TAA_SCENE_WRITERS").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_NATIVE_TAA_SCENE_WRITERS", "0", "A third scene-writer role observed per armed epoch (1; off: none; with the lineage)");
fn scene_active(id:usize)->bool{id!=0 && SCENE.load(Acquire)==id}
fn scene_room()->bool{SCENE.load(Acquire)!=0 && !SCENE_FULL.load(Acquire)}
static RTV_FULL:AtomicBool=AtomicBool::new(false);
static RAW_DROPS:AtomicU64=AtomicU64::new(0);
static TRACK:[AtomicUsize;4]=[const{AtomicUsize::new(0)};4];
static N:[AtomicU64;4]=[const{AtomicU64::new(0)};4]; // reserved lookup budget by recording frame
static SOURCE:[AtomicU64;4]=[const{AtomicU64::new(0)};4];
static SEEN:AtomicU64=AtomicU64::new(0);
static LOOK:AtomicU64=AtomicU64::new(0);
static UNKNOWN:AtomicU64=AtomicU64::new(0);
static OMIT:AtomicU64=AtomicU64::new(0);
static ROWCAP:AtomicU64=AtomicU64::new(0);
static ISS:AtomicU64=AtomicU64::new(1);
static SUB:AtomicU64=AtomicU64::new(1);
static DONE:AtomicBool=AtomicBool::new(false);
static MON:AtomicBool=AtomicBool::new(false);
pub(super) fn closed()->bool{
    if !DONE.load(Acquire) || MON.load(Acquire){return false}
    BOOK.lock().is_ok_and(|b|b.pending.is_empty() && b.keepers.is_empty() && b.raw.iter().all(Option::is_none)
        && b.scene.is_none() && SCENE.load(Acquire)==0)
}
pub(super) fn rearm(){
    let mut b=BOOK.lock().unwrap();b.raw_count=0;b.count=0;
    for a in N.iter().chain(SOURCE.iter()){a.store(0,Release)}
    RAW_DROPS.store(0,Release);RTV_FULL.store(false,Release);DONE.store(false,Release);
}
type Guard=Arc<AtomicBool>;
// Append-only for this one shot: races can only add work, never hide an existing guard.
static HINT:[AtomicU64;64]=[const{AtomicU64::new(0)};64];
fn hint(h:usize,i:u32)->(usize,u64){let v=((h>>5)^(i as usize).wrapping_mul(0x9e3779b1))&4095;(v>>6,1u64<<(v&63))}
static GUARDS:LazyLock<Mutex<HashMap<(usize,u32),Weak<AtomicBool>>>>=LazyLock::new(||Mutex::new(HashMap::new()));
fn guard(h:usize,i:u32)->Option<Guard>{
    let mut g=GUARDS.lock().unwrap_or_else(|p|p.into_inner());
    if let Some(x)=g.get(&(h,i)).and_then(Weak::upgrade){return Some(x)}
    if g.len()>=MAX_SLOTS{g.retain(|_,v|v.strong_count()>0);if g.len()>=MAX_SLOTS{return None}}
    let x=Arc::new(AtomicBool::new(true));g.insert((h,i),Arc::downgrade(&x));
    let (word,bit)=hint(h,i);HINT[word].fetch_or(bit,Release);MON.store(true,Release);Some(x)
}
pub(crate) fn monitor()->bool{photo_path::sampled::monitor() || r_buffer::monitor() || (MON.load(Acquire) && !DONE.load(Relaxed))}
pub(crate) fn invalidate(h:usize,first:u32,n:u32){
    r_buffer::invalidate(h,first,n);
    if !monitor(){return}
    if n==1{let (word,bit)=hint(h,first);if HINT[word].load(Acquire)&bit==0{return}}
    let mut g=GUARDS.lock().unwrap_or_else(|p|p.into_inner());
    if n==1{if let Some(v)=g.remove(&(h,first)).and_then(|w|w.upgrade()){v.store(false,Release)}}else{
        g.retain(|&(k,i),w|{if k==h && i.checked_sub(first).is_some_and(|d|d<n){if let Some(v)=w.upgrade(){v.store(false,Release)} false}else{w.strong_count()>0}});
    }
     if g.is_empty(){MON.store(false,Release)}
}
#[derive(Clone)]
pub(crate) struct Row{hash:String,scene_code:Option<(blake3::Hash,usize)>,stage:&'static str,role:&'static str,access:&'static str,root:u8,offset:u32,reg:u32,
    index:u32,epoch:u64,param:u32,word:u32,owner:ID3D12Resource,heap:ID3D12DescriptorHeap,guard:Guard,w:u64,h:u32,fmt:i32}
#[derive(Default)]
pub(crate) struct Prepared{frame:u64,pso:usize,rows:Vec<Row>,photo:Vec<photo_path::Bind>,rbuf:Vec<r_buffer::Binding>}
pub(crate) fn begin(s:&mut State,p:&HostPipeline){
    s.history.rbuf.clear();s.history.photo.clear();s.history.rows.clear();s.history.pso=p.pso.as_raw() as usize;s.history.frame=frame().map_or(0,|x|x.0);
}
fn watched(p:usize)->bool{p!=0 && (TRACK.iter().chain(RAW.iter()).any(|a|a.load(Acquire)==p) || scene_active(p))}
pub(crate) fn is_target(r:&ID3D12Resource)->bool{watched(r.as_raw() as usize)}
#[allow(clippy::too_many_arguments)]
pub(crate) fn bound(s:&mut State,p:&HostPipeline,stage:&crate::pipeline::host::Stage,values:&[u32],made:&[(u8,u32)]){
    photo_path::bound(s,p,stage,values,made);r_buffer::bound(s,p,stage,values,made);
    let Some((f,fi))=frame()else{return};if s.history.frame!=f || s.history.pso!=p.pso.as_raw() as usize
      || s.tables_gone || !s.host_heaps_set || s.heaps!=s.host_heaps || s.heaps[0]==0{return}
    let Some((param,_))=stage.user_data else{return};
    // A subsequent stage can replace the same physical host root parameter, even with
    // no qualifying rows of its own. Earlier bindings then cannot be attributed.
    s.history.rows.retain(|r|r.param!=param);
    let source=p.compute && p.stages.len()==1 && stage.shader.hash==CS;
    let raw_input=!p.compute && matches!(stage.shader.hash.as_str(),"00ae3e9b98a0ae26") && stage.shader.stage=="pixel";
    if !source && !raw_input && SCENE.load(Acquire)==0 && !TRACK.iter().chain(RAW.iter()).any(|v|v.load(Acquire)!=0){return}
    if source && SOURCE[fi].fetch_add(1,Relaxed)>=16{OMIT.fetch_add(1,Relaxed);return}
    let t=stage.translated();if source && t.threads!=Some([8,8,1]){return}
    let Some((registered,native))=s.native_slot_heap else{return};
    crate::descriptor::with_heap(registered, |g| {
    let Some(heap)=g.native_trace_host_if_made() else{return};
    if g.samplers() || heap.heap.as_raw() as usize!=native{return}
    let data_key=std::ptr::from_ref(g) as usize;
    let mask=t.used.len().min(64);
    if !source && !raw_input && N[fi].fetch_add(mask as u64,Relaxed)+mask as u64>SCAN {OMIT.fetch_add(mask as u64,Relaxed);return}
    if t.used.len()>mask{OMIT.fetch_add((t.used.len()-mask)as u64,Relaxed);}
    for u in t.used.iter().take(mask){
        let access=match u.kind{ResourceType::Srv=>"srv",ResourceType::Uav=>"uav",_=>continue};
        let role=if raw_input && u.root==RootType::Table && u.slot==1 && u.kind==ResourceType::Srv && u.table_offset_dwords==0 && u.lower_bound==246 {
            "raw_rg32_source"
        }else if source && u.root==RootType::Table && u.slot==1{
            match(u.kind,u.table_offset_dwords,u.lower_bound){
                (ResourceType::Srv,80,133)=>"raw_rg16_source",(ResourceType::Uav,136,10) if fi<2=>"history_output",
                (ResourceType::Uav,144,13) if fi<2=>"r8_output",
                (ResourceType::Srv,24,135)=>"prior_r8_input",(ResourceType::Srv,56,129)=>"current_input",(ResourceType::Srv,112,131)=>"prior_input",_=>"match"}
        }else{"match"};
        if role=="match" && SCENE.load(Acquire)==0 && !TRACK.iter().chain(RAW.iter()).any(|v|v.load(Acquire)!=0){continue}
        let read=||->Option<Row>{
            if u.root!=RootType::Table || u.table_offset_dwords%8!=0{return None}
            let mut tab=made.iter().filter(|v|v.0==u.slot);
            let base=tab.next()?.1;if tab.next().is_some() || base%32!=0{return None}
            let mut words=t.host.user_data.iter().filter(|w|w.root==RootType::Table && w.slot==u.slot);
            let word=words.next()?;if words.next().is_some() || word.dword!=0 || values.get(word.index as usize)!=Some(&base){return None}
            let index=base.checked_add(u.table_offset_dwords.checked_mul(4)?)?/32;
            if s.recording==0{return None}
            let dynamic=index>=heap.count();
            if dynamic {
                if !s.dynamic.iter().any(|&(h,lo,n)|h==data_key && index.checked_sub(lo).is_some_and(|v|v<n)){return None}
            }else{
                // Accept a direct source slot only if the actual uploaded base and the current root agree.
                if !matches!(role,"raw_rg16_source"|"raw_rg32_source"|"match"){return None}
                let crate::draw::Root::Table(handle)=s.roots_ref(p.compute).get(usize::from(u.slot))? else{return None};
                if g.index(*handle)!=Some(base/32) || handle.checked_sub(g.start)?!=u64::from(base)
                    || g.index(handle.checked_add(u64::from(u.table_offset_dwords)*4)?)!=Some(index){return None}
            }
            LOOK.fetch_add(1,Relaxed);
            // Read the EXISTING native descriptor's retained actual backing, not a resource
            // looked up from guest address/view/shader book. No native descriptor byte reads.
            let r=if dynamic{heap.history_owner(index,role!="match")?}else{
                let r=heap.finish_retained(index,false)?;
                if role=="match" && !RAW.iter().any(|a|a.load(Acquire)==r.as_raw() as usize)
                    && !(access=="uav" && scene_active(r.as_raw() as usize)){return None}r
            };
            if role=="match" && access!="uav" && scene_active(r.as_raw() as usize){return None}
            let d=unsafe{r.GetDesc()};if d.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D || d.DepthOrArraySize!=1
                || d.SampleDesc.Count!=1 || d.MipLevels!=1{return None}
            if matches!(role,"raw_rg16_source"|"raw_rg32_source") &&
              (d.Format.0!=if role=="raw_rg16_source"{34}else{16} || d.Width!=2560 || d.Height!=1440 || d.SampleDesc.Quality!=0){return None}
            if role=="r8_output" && d.Format.0!=61 || role=="history_output" && d.Format.0!=10{return None}
            let scene_code=(role=="match" && access=="uav" && scene_active(r.as_raw() as usize))
                .then(||(blake3::hash(&t.host.dxil),t.host.dxil.len()));
            Some(Row{hash:stage.shader.hash.clone(),scene_code,stage:stage.shader.stage,role,access,root:u.slot,offset:u.table_offset_dwords,
                reg:u.lower_bound,index,epoch:s.recording,param,word:word.index,owner:r,heap:heap.heap.clone(),guard:guard(native,index)?,w:d.Width,h:d.Height,fmt:d.Format.0})
        };
        if let Some(row)=read(){if s.history.rows.len()<16{s.history.rows.push(row)}else{ROWCAP.fetch_add(1,Relaxed);}}
        else{UNKNOWN.fetch_add(1,Relaxed);}
    }
    });
}
struct Event{frame:u64,seq:u64,kind:&'static str,rows:Vec<Row>,rt:Option<raw_velocity::Rtv>,xfer:Option<(usize,usize)>}
#[derive(Default)]
struct Book{scene:Option<ID3D12Resource>,scene_count:usize,scene_changed:bool,raw:[Option<ID3D12Resource>;2],raw_count:usize,keepers:Vec<ID3D12Resource>, pending:HashMap<usize,Vec<Event>>,count:usize}
static BOOK:LazyLock<Mutex<Book>>=LazyLock::new(||Mutex::new(Book::default()));
// Called after a real native copy/clear/resolve, never emits or changes a GPU command.
pub(crate) fn scene_transfer(list:&HostList,to:&ID3D12Resource,kind:&'static str,from:usize){
    let owner=to.as_raw() as usize;if !scene_active(owner)||!scene_room(){return}
    let (Some((f,_)),Some(k))=(frame(),super::list_key(list))else{return};
    let mut b=BOOK.lock().unwrap_or_else(|p|p.into_inner());
    if frame().map(|v|v.0)!=Some(f)||!scene_active(owner)||b.count>=MAX_EVENTS||b.scene_count>=SCENE_BUDGET{return}
    b.pending.entry(k).or_default().push(Event{frame:f,seq:ISS.fetch_add(1,Relaxed),kind,rows:Vec::new(),rt:None,xfer:Some((owner,from))});
    b.count+=1;b.scene_count+=1;if b.scene_count==SCENE_BUDGET{SCENE_FULL.store(true,Release)}
}
pub(crate) fn issue(s:&State,list:&HostList,kind:&'static str,shape:[u32;3]){
    photo_path::issue(s,list,kind,shape);r_buffer::dispatched(s,list,kind,shape);
    let Some((f,_))=frame()else{return};SEEN.fetch_add(1,Relaxed);
    if s.history.frame!=f || s.history.pso!=s.host_pipeline || shape[0]==0 || (kind!="indirect_arguments_unknown" && shape[1]==0){return}
    if s.history.rows.is_empty() && (kind=="dispatch" || !s.host_targets.as_ref().is_some_and(|(r,_)|r.iter().any(|(id,_)|*id!=0 && (RAW.iter().any(|a|a.load(Acquire)==*id) || scene_active(*id))))){return}
    let candidate_rt=if !RTV_FULL.load(Acquire) || scene_room(){raw_velocity::capture(s,kind,shape)}else{None};
    if s.history.rows.is_empty() && candidate_rt.is_none(){return}
    let Some(k)=super::list_key(list)else{return};
    let mut b=BOOK.lock().unwrap_or_else(|p|p.into_inner());
    if frame().map(|v|v.0)!=Some(f){return}
    if b.count>=MAX_EVENTS{ROWCAP.fetch_add(1,Relaxed);return}
    let rt=candidate_rt.and_then(|mut rt|{
        let (raw,scene)=rt.limit(b.raw_count<48,b.scene_count<SCENE_BUDGET);
        if raw{b.raw_count+=1;if b.raw_count==48{RTV_FULL.store(true,Release);}}
        if scene{b.scene_count+=1;if b.scene_count==SCENE_BUDGET{SCENE_FULL.store(true,Release);}}
        (raw||scene).then_some(rt)
    });
    let rows=&s.history.rows;
    if scene_requested() && !b.scene_changed && kind=="dispatch" && shape==[320,180,1]{
        let mut seed=rows.iter().filter(|r|r.hash==CS && r.role=="current_input" && r.access=="srv" && r.root==1
          && r.offset==56 && r.reg==129 && (r.w,r.h,r.fmt)==(2560,1440,10) && r.guard.load(Acquire));
        if let Some(r)=seed.next() && seed.next().is_none(){
            if b.scene.is_none(){b.scene=Some(r.owner.clone());SCENE.store(r.owner.as_raw() as usize,Release);}
            else if b.scene.as_ref()!=Some(&r.owner){b.scene_changed=true;SCENE.store(0,Release);}
        }
    }
    // Only a uniquely resolved physical source seeds the watcher. Slots can be reused; a later
    // surviving same-queue NTLH_SEND source row is needed to join any discovered writer.
    for (slot,role) in ["raw_rg16_source","raw_rg32_source"].into_iter().enumerate(){
        if (slot==0 && (kind!="dispatch" || shape!=[320,180,1])) || (slot==1 && (kind!="draw" || shape!=[3,1,0])){continue}
        let mut rows=rows.iter().filter(|r|r.role==role && r.guard.load(Acquire));
        if let Some(r)=rows.next() && rows.next().is_none(){
            if b.raw[slot].is_none(){b.raw[slot]=Some(r.owner.clone());RAW[slot].store(r.owner.as_raw() as usize,Release);}
            else if b.raw[slot].as_ref()!=Some(&r.owner){RAW_DROPS.fetch_add(1,Relaxed);}
        }
    }
    let out=|role:&'static str|rows.iter().filter(move |r|r.role==role && r.guard.load(Acquire));
    let mut a=out("history_output");let mut m=out("r8_output");
    let pair=match(a.next(),m.next()){
        (Some(a0),Some(m0))=>kind=="dispatch" && a.next().is_none() && m.next().is_none() && shape[2]==1 && shape[0]!=0 && shape[1]!=0
          && a0.w==m0.w && a0.h==m0.h && a0.w==u64::from(shape[0])*8 && u64::from(a0.h)==u64::from(shape[1])*8 && a0.owner.as_raw()!=m0.owner.as_raw(),
        _=>false,
    };
    // Arm possible identities at RECORD time. Only a later qualifying submitted producer
    // row establishes a writer binding (its commands may never be submitted).
    if pair{for r in rows.iter().filter(|r|r.role.ends_with("_output")){
        if !watched(r.owner.as_raw() as usize) && b.keepers.len()<4{let i=b.keepers.len();b.keepers.push(r.owner.clone());TRACK[i].store(r.owner.as_raw() as usize,Release);}
    }}
    let mut picked:Vec<_>=rows.iter().filter(|r|r.guard.load(Acquire) &&
        (pair && r.role!="match" || watched(r.owner.as_raw() as usize))).cloned().collect();
    if !pair{for r in &mut picked{if r.role.ends_with("_output"){r.role="matched_uav_not_qualified_writer";}}}
    if picked.is_empty() && rt.is_none(){return}
    b.pending.entry(k).or_default().push(Event{frame:f,seq:ISS.fetch_add(1,Relaxed),kind,rows:picked,rt,xfer:None});b.count+=1;
}
pub(crate) fn reset(list:&HostList){s3::reset(list);r_buffer::reset(list);photo_path::reset(list);if on() && super::FIRST.load(Acquire)!=0 && !DONE.load(Relaxed) && let Some(k)=super::list_key(list){BOOK.lock().unwrap_or_else(|p|p.into_inner()).pending.remove(&k);}}
pub(crate) fn send(queue:usize,fence:u64,lists:&[Option<ID3D12CommandList>],from:usize){
    r_buffer::send(queue,fence,lists,from);photo_path::send(queue,fence,lists,from);
    if !on() || DONE.load(Relaxed){return}let first=super::FIRST.load(Acquire);if first==0{return}
    let mut b=BOOK.lock().unwrap_or_else(|p|p.into_inner());
    if crate::passframe::issued_frame()>first.saturating_add(FR+2){
        if !DONE.swap(true,Relaxed){
            s3::finish();
            tracing::info!(target:"victory_gpu::native_taa","NTLH_END issued={} native_slot_queries={} unsupported_or_nonmatch={} omitted_budget={} capped={} pending_lists={} result=no_negative_proof",SEEN.load(Relaxed),LOOK.load(Relaxed),UNKNOWN.load(Relaxed),OMIT.load(Relaxed),ROWCAP.load(Relaxed),b.pending.len());
            tracing::info!(target:"victory_gpu::native_taa",rtv_events=b.raw_count,changed_raw_owners=RAW_DROPS.load(Relaxed),budget=48,"NTRAW_END positive observations only; missing writers not excluded");
            for v in &RAW{v.store(0,Release)} b.raw=[None,None];
            if b.scene.is_some(){tracing::info!(target:"victory_gpu::native_taa",events=b.scene_count,changed=b.scene_changed,budget=SCENE_BUDGET,"NTSRAD_END candidates only");}
            SCENE.store(0,Release);SCENE_FULL.store(false,Release);b.scene=None;b.scene_changed=false;b.scene_count=0;
            b.pending.clear();b.keepers.clear();for k in &TRACK{k.store(0,Release)} MON.store(false,Release);
            GUARDS.lock().unwrap_or_else(|p|p.into_inner()).clear();
        }return
    }
    if b.pending.is_empty(){return}
    let order=SUB.fetch_add(1,Relaxed);
    for (i,l) in lists.iter().enumerate(){let Some(l)=l else{continue};
        let k=l.as_raw() as usize;let Some(events)=b.pending.remove(&k)else{continue};
        if lists.iter().flatten().filter(|x|x.as_raw()==l.as_raw()).take(2).count()!=1{OMIT.fetch_add(events.len()as u64,Relaxed);continue}
        for e in events{
          if let Some((owner,source))=e.xfer && scene_active(owner){tracing::info!(target:"victory_gpu::native_taa",
            frame=e.frame,seq=e.seq,kind=e.kind,queue,fence,submit_call=order,list_index=from+i,list=k,owner,source,
            "NTSRAD_XFER submitted destination; extent and completion not proven");}
          if let Some(rt)=e.rt{rt.sent(e.frame,e.seq,e.kind,queue,fence,from+i,order,k);}
          // Both descriptors must survive to the very same native send; a surviving half
          // alone is merely a matched binding, not a qualified pair of writer bindings.
          let pair_sent=["history_output","r8_output"].iter().all(|role|e.rows.iter().any(|r|r.role==*role && r.guard.load(Acquire)));
          for r in e.rows{
            if !r.guard.load(Acquire){OMIT.fetch_add(1,Relaxed);continue}
            if let Some(which)=match r.role{"raw_rg16_source"=>Some(0),"raw_rg32_source"=>Some(1),_=>None}{
                use crate::streamline::strict_router::director::bootstrap::collector as c;
                c::source(e.frame,which,c::SitePos{queue,fence,index:from+i,list:k,seq:e.seq},&r.owner,r.index);
            }
            let id=r.owner.as_raw() as usize;let tracked=watched(id);let certainty=if e.kind=="indirect_arguments_unknown"{"pre_indirect_only"}else{"issued_binding"};
            if let Some((code,n))=r.scene_code{
                if scene_active(id){tracing::info!(target:"victory_gpu::native_taa",frame=e.frame,seq=e.seq,kind=e.kind,queue,fence,list_index=from+i,
                    submit_call=order,list=k,owner=id,stage=%r.hash,host_blake3=%code,host_bytes=n,reg=r.reg,table=r.root,dwords=r.offset,
                    slot=r.index,lease=r.epoch,scope=certainty,"NTSRAD_UAV submitted binding; actual shader write not proven");}
                continue // one row per candidate, not a second copy of the generic NTLH row
            }
            tracing::info!(target:"victory_gpu::native_taa","NTLH_SEND frame={} rec_seq={} queue={queue:x} submit_call={order} fence={fence} list_index={} list={k:x} command={} stage={} hash={} role={} pair_sent={pair_sent} tracked={} shader_access={} table={}:{} reg={} native_root={} word={} scope={certainty} heap={:x} slot={} lease={} native={id:x} alloc={}x{} fmt={} mips=1 array=1 sample=1 binding=retained_native data_access=unproven",e.frame,e.seq,from+i,e.kind,r.stage,r.hash,r.role,tracked,r.access,r.root,r.offset,r.reg,r.param,r.word,r.heap.as_raw() as usize,r.index,r.epoch,r.w,r.h,r.fmt);
        }}
    }
}
