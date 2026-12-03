//! Two armed frames only. Local b18 and sparse color/velocity observations; no shader export,
//! no data from a guest address, no full frame capture, no event wait or forced queue signal.
use super::{State,HostList,HostPipeline,RootType,ResourceType};
use windows::core::Interface;
use windows::Win32::Graphics::{Direct3D12::*,Dxgi::Common::*};
use std::sync::{Arc,Mutex,OnceLock};
use std::sync::atomic::{AtomicBool,Ordering::{Acquire,Release,Relaxed}};
#[path="native_motion_match.rs"]mod track;
#[path="native_motion_depth_tracks.rs"]mod depth_tracks;
use crate::streamline::native_sr::collector as geom;
const COLOR_STRIDE:u64=6656;const MV_BASE:u64=COLOR_STRIDE*track::COUNT as u64;const BYTES:u64=MV_BASE+512*track::COUNT as u64;
const _:()=assert!(BYTES==344064 && COLOR_STRIDE.is_multiple_of(512));
static ACTIVE:AtomicBool=AtomicBool::new(false);
static HINT:[std::sync::atomic::AtomicU64;16]=[const{std::sync::atomic::AtomicU64::new(0)};16];
fn hint(h:usize,i:u32)->(usize,u64){let v=((h>>5)^(i as usize).wrapping_mul(0x9e3779b1))&1023;(v>>6,1u64<<(v&63))}
fn mark(h:usize,i:u32){let(w,b)=hint(h,i);HINT[w].fetch_or(b,Release);}
static FIN:AtomicBool=AtomicBool::new(false);
static BOOK:Mutex<Vec<P>>=Mutex::new(Vec::new());
static ORIGIN:Mutex<Vec<Origin>>=Mutex::new(Vec::new());
use crate::streamline::strict_router::director::bootstrap::collector::{self as evidence,ImageSite};
use evidence::subgrid;
static PRIOR:Mutex<Option<(ImageSite,Vec<track::Tile>,Option<Vec<f32>>)>>=Mutex::new(None);
static USED:Mutex<[bool;2]>=Mutex::new([false;2]);
pub(crate) fn on()->bool{static O:OnceLock<bool>=OnceLock::new();*O.get_or_init(||super::on() && std::env::var("VICTORY_NATIVE_MOTION_OBSERVER").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_NATIVE_MOTION_OBSERVER", "0", "Two armed frames of local color and velocity observation (1; off: none; with the TAA trace)");
pub(super) fn closed()->bool{
    FIN.load(Acquire) && !ACTIVE.load(Acquire)
        && BOOK.lock().is_ok_and(|b|b.is_empty()) && ORIGIN.lock().is_ok_and(|b|b.is_empty())
        && CLEAN_END.load(Acquire)
}
static CLEAN_END:AtomicBool=AtomicBool::new(false);
pub(super) fn rearm(){
    *USED.lock().unwrap()=[false;2];PRIOR.lock().unwrap().take();
    CLEAN_END.store(false,Release);FIN.store(false,Release);
}
fn native_active()->bool{ACTIVE.load(Acquire) && !FIN.load(Relaxed)}
pub(crate) fn active()->bool{native_active() || crate::draw::object_motion::monitor()}
struct Origin{frame:u64,list:usize,epoch:u64,heap:usize,native:usize,idx:u32,cpu:usize,gpu:u64,backing:usize,data:Arc<Mutex<Aux>>}
#[derive(Default)]struct Aux{full:u8,joined:bool,issue:Option<(u64,u64)>,invalid:bool,words:Option<[u32;52]>}
pub(crate) fn selected_on()->bool{static ON:OnceLock<bool>=OnceLock::new();*ON.get_or_init(||on() && std::env::var("VICTORY_NATIVE_SELECTED_READBACK").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_NATIVE_SELECTED_READBACK", "0", "The selected-output readback added to the motion observer (1; off: none; with the observer)");
const SELECT_BYTES:u64=BYTES + (subgrid::STRIDE*track::COUNT) as u64;
const _:()=assert!(subgrid::TILES==track::COUNT && subgrid::SIDE as u64*8<=256 && subgrid::STRIDE.is_multiple_of(512));
struct Selected{tap:Option<crate::draw::native_sr_aux_issue::taps::Capture>,image:ID3D12Resource,bind:u64,motion:crate::draw::native_camera_frame::MotionId,guard:Arc<AtomicBool>,digest:[u8;32]}
struct P{#[cfg(feature="diagnostics")] pan_ticket:Option<crate::ab_pan_study::Tag>,selected:Option<Selected>,depth:Option<geom::Capture>,frame:u64,token:u64,seq:u64,list:ID3D12CommandList,back:ID3D12Resource,color:ID3D12Resource,velocity:ID3D12Resource,
 extent:[u32;2],heap:usize,slots:[u32;2],aux:Option<Arc<Mutex<Aux>>>,bad:bool,queue:Option<(usize,u64,ID3D12Fence)>}
pub(crate) fn touch(heap:usize,start:u32,n:u32){
 crate::draw::object_motion::touch(heap,start,n);if !native_active(){return}
 if !active(){return}
 if n==1{let(w,b)=hint(heap,start);if HINT[w].load(Acquire)&b==0{return}}let inside=|i:u32|i.checked_sub(start).is_some_and(|x|x<n);
 for o in ORIGIN.lock().unwrap_or_else(|e|e.into_inner()).iter().filter(|o|o.native==heap && inside(o.idx)){
    o.data.lock().unwrap_or_else(|e|e.into_inner()).invalid=true;
 }
 for p in BOOK.lock().unwrap_or_else(|e|e.into_inner()).iter_mut().filter(|p|p.queue.is_none()&&p.heap==heap && p.slots.iter().any(|i|inside(*i))){p.bad=true}
}
pub(crate) fn reset(list:&HostList){crate::draw::object_motion::reset(list);if !native_active(){return}let Some(k)=super::list_key(list)else{return};
 ORIGIN.lock().unwrap_or_else(|e|e.into_inner()).retain(|o|o.list!=k);
 BOOK.lock().unwrap_or_else(|e|e.into_inner()).retain(|p|p.queue.is_some() || p.list.as_raw()as usize!=k);
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn b18(s:&State,list:&HostList,h:&crate::descriptor::host::HostHeap,heap:usize,idx:u32,b:&ID3D12Resource,gpu:u64,cpu:*mut u8){
 if !on() || FIN.load(Relaxed) || !list.camera_cpu_lane() || s.tables_gone || s.recording==0 || cpu.is_null()
    || !s.host_heaps_set || s.host_heaps!=s.heaps || s.native_slot_heap!=Some((heap,h.heap.as_raw()as usize))
    || !s.dynamic.iter().any(|&(k,a,n)|k==heap && idx.checked_sub(a).is_some_and(|v|v<n)){return}
 let Some(p)=crate::pipeline::host_pipeline(s.pipeline as super::This)else{return};
 let f=crate::passframe::list_frame();if !p.compute || p.stages.len()!=1 || p.stages[0].shader.hash!="df11dcd012cd7382" || !super::window(f){return}
 let Some(k)=super::list_key(list)else{return};let (base,d)=unsafe{(b.GetGPUVirtualAddress(),b.GetDesc())};
 if d.Dimension!=D3D12_RESOURCE_DIMENSION_BUFFER || base==0 || !gpu.is_multiple_of(256) || !gpu.checked_sub(base).and_then(|v|v.checked_add(256)).is_some_and(|x|x<=d.Width){return}
 let mut v=ORIGIN.lock().unwrap_or_else(|e|e.into_inner());if v.len()>=8{return}
 mark(h.heap.as_raw()as usize,idx);v.push(Origin{frame:f,list:k,epoch:s.recording,heap,native:h.heap.as_raw()as usize,idx,cpu:cpu as usize,gpu,backing:b.as_raw()as usize,data:Arc::new(Mutex::new(Aux::default()))});ACTIVE.store(true,Release);
}
#[expect(clippy::too_many_arguments, reason="matches the physical slot fill's backing, addresses and completeness independently")]
pub(crate) fn fill(list:&HostList,heap:usize,idx:u32,b:&ID3D12Resource,gpu:u64,dst:usize,n:usize,full:bool){
 if !active() || n!=208{return}let Some(k)=super::list_key(list)else{return};
 for o in ORIGIN.lock().unwrap_or_else(|e|e.into_inner()).iter().filter(|o|o.list==k && o.heap==heap && o.idx==idx){
   let mut a=o.data.lock().unwrap_or_else(|e|e.into_inner());if !a.joined{continue}
   a.full=a.full.saturating_add(1);
   if !full||a.full!=1||o.gpu!=gpu||o.cpu!=dst||o.backing!=b.as_raw()as usize||a.invalid{a.invalid=true;a.words=None;continue}
   // SAFETY: the exact normal SlotFill has completed all 208 bytes into this fresh, list-owned mapped scratch.
   let d=unsafe{std::slice::from_raw_parts(dst as *const u8,208)};
   a.words=Some(std::array::from_fn(|j|u32::from_le_bytes(d[4*j..4*j+4].try_into().unwrap())));
 }
}
fn xy(e:[u32;2],i:usize)->[u32;2]{
 subgrid::grid::active(e).and_then(|g|g.at(i)).unwrap_or([0,0])
}
fn fits(e:[u32;2])->bool{(0..track::COUNT).all(|i|{
 let p=xy(e,i);(0..2).all(|a|p[a]>=12 && p[a].checked_add(12).is_some_and(|last|last<e[a]))
})}
fn readback(dev:&ID3D12Device,selected:bool)->Option<ID3D12Resource>{
 let d=D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_BUFFER,Width:if selected{SELECT_BYTES}else{BYTES},Height:1,DepthOrArraySize:1,MipLevels:1,
 SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Layout:D3D12_TEXTURE_LAYOUT_ROW_MAJOR,..Default::default()};
 let h=D3D12_HEAP_PROPERTIES{Type:D3D12_HEAP_TYPE_READBACK,..Default::default()};let mut b=None;
 unsafe{dev.CreateCommittedResource(&h,D3D12_HEAP_FLAG_NONE,&d,D3D12_RESOURCE_STATE_COPY_DEST,None,&mut b)}.ok()?;b
}
fn copy_rect(list:&ID3D12GraphicsCommandList,src:&ID3D12Resource,b:&ID3D12Resource,off:u64,fmt:DXGI_FORMAT,center:[u32;2],side:u32){
 let (x,y)=(center[0]-side/2,center[1]-side/2);
 let dest=D3D12_TEXTURE_COPY_LOCATION{pResource:unsafe{std::mem::transmute_copy(b)},Type:D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
 Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{PlacedFootprint:D3D12_PLACED_SUBRESOURCE_FOOTPRINT{Offset:off,Footprint:D3D12_SUBRESOURCE_FOOTPRINT{
 Format:fmt,Width:side,Height:side,Depth:1,RowPitch:256}}}};
 let from=D3D12_TEXTURE_COPY_LOCATION{pResource:unsafe{std::mem::transmute_copy(src)},Type:D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
 Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{SubresourceIndex:0}};
 let area=D3D12_BOX{left:x,top:y,front:0,right:x+side,bottom:y+side,back:1};
 unsafe{list.CopyTextureRegion(&dest,0,0,0,&from,Some(&area))}
}
fn qualify(list:&HostList,r:&ID3D12Resource,fmt:i32,e:[u32;2])->Option<D3D12_RESOURCE_STATES>{
 let d=unsafe{r.GetDesc()};
 if d.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D || d.Format.0!=fmt || d.Width!=u64::from(e[0]) || d.Height!=e[1] ||
 d.DepthOrArraySize!=1 || d.MipLevels!=1 || d.SampleDesc.Count!=1 || d.SampleDesc.Quality!=0 || d.Flags.0&D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0!=0{return None}
 let state=list.motion_observer_state(r)?;let allow=D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0|D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0;
 (state.0&D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0!=0 && state.0&!allow==0).then_some(state)
}
pub(crate) fn issued(s:&State,list:&HostList,p:&HostPipeline,f:u64,(token,seq):(u64,u64),shape:[u32;3],projection:Option<&crate::draw::native_sr_aux_issue::WarmSelected>)->bool{
 if !on() || FIN.load(Relaxed){return false}
 let mut rebound=false;
 let result=(||->Result<(),&'static str>{
   if !p.compute || p.stages.len()!=1 || p.stages[0].shader.hash!="df11dcd012cd7382" || shape[2]!=1 || !s.host_heaps_set || s.host_heaps!=s.heaps || s.tables_gone{return Err("not_exact_list")}
   let st=&p.stages[0];let t=st.translated();if t.threads!=Some([8,8,1]){return Err("grid_unknown")}
   let e=[shape[0].checked_mul(8).ok_or("grid")?,shape[1].checked_mul(8).ok_or("grid")?];if !(128..=8192).contains(&e[0])||!(128..=8192).contains(&e[1])||!fits(e){return Err("grid_or_patch_extent")}
   for (kind,off,reg) in [(ResourceType::Srv,56,129),(ResourceType::Srv,80,133),(ResourceType::Cbv,176,18)]{
    if t.used.iter().filter(|u|u.kind==kind&&u.root==RootType::Table&&u.slot==1&&u.table_offset_dwords==off&&u.lower_bound==reg).count()!=1{return Err("static_slots")}
   }
   let fi=f.checked_sub(super::FIRST.load(Relaxed)).filter(|i|*i<2).ok_or("outside_arm")?as usize;
   let mut u=s.native_tables.iter().filter(|v|v.0==0&&v.1==1 && v.3);let base=u.next().ok_or("not_rebuilt")?.2;
   if u.next().is_some()||base%32!=0{return Err("ambiguous_base")}
   let mut words=t.host.user_data.iter().filter(|w|w.root==RootType::Table&&w.slot==1);
   let word=words.next().ok_or("no_root_word")?;if words.next().is_some()||word.dword!=0||s.user.get(word.index as usize)!=Some(&base){return Err("root_word")}
   let idx=base/32;let slots=[idx.checked_add(7).ok_or("overflow")?,idx.checked_add(10).ok_or("overflow")?];
   let auxidx=idx.checked_add(22).ok_or("overflow")?;let (registered,native)=s.native_slot_heap.ok_or("missing_native_heap")?;
   let id=list.list.cast::<ID3D12CommandList>().map_err(|_|"list_id")?; let k=id.as_raw()as usize;
   let aux={let v=ORIGIN.lock().map_err(|_|"origin_poison")?;let mut os=v.iter().filter(|o|
    o.frame==f&&o.list==k&&o.epoch==s.recording&&o.native==native&&o.idx==auxidx);
    os.next().and_then(|a|if os.next().is_none(){let mut x=a.data.lock().ok()?;if x.joined{x.invalid=true;return None} x.joined=true;x.issue=Some((token,seq));Some(a.data.clone())}else{None})};
   let (color,mv)=crate::descriptor::with_heap(registered,|g|{
    let h=g.native_trace_host_if_made()?;let data=std::ptr::from_ref(g)as usize;
    if g.samplers() || h.heap.as_raw()as usize!=native || !s.dynamic.iter().any(|&(k,a,n)|k==data && idx>=a && auxidx.checked_sub(a).is_some_and(|x|x<n)){return None}
    Some((h.history_owner(slots[0],true)?,h.history_owner(slots[1],true)?))
   }).flatten().ok_or("no_retained_dynamic_pair")?;
   if color.as_raw()==mv.as_raw(){return Err("alias")}
   let cs=qualify(list,&color,10,e).ok_or("color_class_or_state")?;let ms=qualify(list,&mv,34,e).ok_or("motion_class_or_state")?;
   let dev=&crate::host::host().ok_or("host")?.device;let projection=projection.filter(|v| v.frame==f && v.raw==mv && v.list==list.list &&
       v.bind==s.sr_bind_id && v.motion.generation!=0 && v.motion.slot==slots[1] && v.digest==crate::pipeline::host::SELECTED_MOTION_BLAKE3 &&
       v.valid.load(Acquire));
   let back=readback(dev,projection.is_some()).ok_or("readback_allocation")?;
   let mut used=USED.lock().map_err(|_|"book_poison")?;if used[fi]{return Err("duplicate_issued_frame")}used[fi]=true;drop(used);
   list.keep(&back);list.keep(&color);list.keep(&mv);
   // Do not hold BOOK across descriptor access/PSO creation: slot writers also take BOOK.
   let depth=if geom::on(){
     match geom::record(s,list,p,shape,registered,&color,&mv){
       Ok(d)=>{rebound=true;Some(d)}
       Err(why)=>{tracing::info!(target:"victory_gpu::native_taa",frame=f,seq,reason=why,"NTGEOM_SKIP");None}
     }
   }else{None};
   let mut book=BOOK.lock().map_err(|_|"book_poison")?;
   for slot in slots{mark(native,slot)}
   let selected=projection.map(|v|Selected{tap:v.tap.clone(),image:v.image.clone(),bind:v.bind,motion:v.motion,guard:v.valid.clone(),digest:v.digest});
   book.push(P{#[cfg(feature="diagnostics")] pan_ticket:crate::ab_pan_study::tag(f),selected,depth,frame:f,token,seq,list:id,back:back.clone(),color:color.clone(),velocity:mv.clone(),extent:e,heap:native,slots,aux,bad:false,queue:None});
   ACTIVE.store(true,Release);drop(book);
   let from=D3D12_RESOURCE_STATE_COPY_SOURCE;let bar=crate::host::transition;
   unsafe{list.list.ResourceBarrier(&[bar(&color,cs,from),bar(&mv,ms,from)])}
   for i in 0..track::COUNT{let pt=xy(e,i);copy_rect(&list.list,&color,&back,i as u64*COLOR_STRIDE,DXGI_FORMAT_R16G16B16A16_FLOAT,pt,25);
    copy_rect(&list.list,&mv,&back,MV_BASE+i as u64*512,DXGI_FORMAT_R16G16_FLOAT,pt,1);
    if let Some(v)=projection{copy_rect(&list.list,&v.image,&back,BYTES+(i*subgrid::STRIDE) as u64,DXGI_FORMAT_R32G32_FLOAT,pt,subgrid::SIDE);}}
   unsafe{list.list.ResourceBarrier(&[bar(&color,from,cs),bar(&mv,from,ms)])}
   tracing::info!(target:"victory_gpu::native_taa","NTMV_ISSUE frame={f} list={token} seq={seq} extent={e:?} color={:x} mv={:x} physical=RGBA16F_RG16F single_mip_plane grid=8x6 slices=48 holdout=i_mod_3_eq_0 local_bytes={BYTES} shader_typed_view=not_attested",color.as_raw()as usize,mv.as_raw()as usize);
   Ok(())
 })();if let Err(why)=result{tracing::info!(target:"victory_gpu::native_taa","NTMV_SKIP frame={f} list={token} seq={seq} reason={why}");}
 rebound
}

#[cfg(test)]
#[test]fn strata_boundaries_and_holdout(){
 assert_eq!((track::COUNT,(0..track::COUNT).filter(|i|i%3==0).count()),(48,16));
 assert!(!fits([128,128]));assert!(fits([2560,1440]));
 assert_eq!(xy([2560,1440],0),[160,120]);assert_eq!(xy([2560,1440],47),[2400,1320]);
 for i in 0..track::COUNT{let last=i as u64*COLOR_STRIDE+24*256+25*8;assert!(last<=MV_BASE);assert!(MV_BASE+i as u64*512+4<=BYTES);}
}
fn map_done(p:&P)->Option<Vec<track::Tile>>{
 let mut ptr=std::ptr::null_mut();let range=D3D12_RANGE{Begin:0,End:BYTES as usize};
 unsafe{p.back.Map(0,Some(&range),Some(&mut ptr))}.ok()?;
 struct Mapped<'a>(&'a ID3D12Resource);impl Drop for Mapped<'_>{fn drop(&mut self){unsafe{self.0.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}));}}}
 let _map=Mapped(&p.back);if ptr.is_null(){return None}
 // SAFETY: completed real queue fence was checked by poll; resource is our dedicated bounded destination.
 let d=unsafe{std::slice::from_raw_parts(ptr as *const u8,BYTES as usize)};let word=|i:usize|u16::from_le_bytes([d[i],d[i+1]]);
 let mut v=Vec::with_capacity(track::COUNT);
 for i in 0..track::COUNT{let mut luma=Vec::with_capacity(625);for y in 0..25{for x in 0..25{
   let j=i*COLOR_STRIDE as usize+y*256+x*8;
   let c=[track::half(word(j)),track::half(word(j+2)),track::half(word(j+4))];luma.push(0.2126*c[0]+0.7152*c[1]+0.0722*c[2]);
 }}let m=MV_BASE as usize+i*512;let bits=[word(m),word(m+2)];v.push(track::Tile{luma,mv:bits.map(track::half),bits,xy:xy(p.extent,i)});}
 Some(v)
}
/// Only called after the recorded submission fence has completed. Never label these
/// as raw-t133 samples, and never use the values alone to claim camera/object coverage.
fn report_selected(p:&P,s:&Selected,q:usize,fence:u64)->Option<evidence::SelectedPixels>{
 let mut ptr=std::ptr::null_mut();
 unsafe{p.back.Map(0,Some(&D3D12_RANGE{Begin:BYTES as usize,End:SELECT_BYTES as usize}),Some(&mut ptr))}.ok()?;
 let selected=if !ptr.is_null(){
   let bytes=unsafe{std::slice::from_raw_parts(ptr.cast::<u8>(),SELECT_BYTES as usize)};
   let data=&bytes[BYTES as usize..];
   let mut samples=Vec::with_capacity(subgrid::SITES);
   let mut bits=Vec::with_capacity(track::COUNT);
   for i in 0..track::COUNT{for sub in 0..subgrid::OFFSETS.len(){
     // Allocation and copy layout are constant. fits() includes the entire (larger) 25x25 patch.
     let at=subgrid::texel(xy(p.extent,i),sub).expect("validated 25x25 copy");
     let word=subgrid::read_bits(data,i,sub).expect("validated selected readback layout");
     if sub==0{bits.push(word)}
     samples.push((at,word));
   }}
   tracing::info!(target:"victory_gpu::native_taa",frame=p.frame,seq=p.seq,queue=q,fence,bind=s.bind,
     raw_generation=s.motion.generation,raw=p.velocity.as_raw() as usize,selected=s.image.as_raw() as usize,
     selected_sites=samples.len(),parent_tiles=track::COUNT,helper=?s.digest,selected_rg32_bits=?bits,"NTSELECT_COMPLETE fenced private field; not SDK evaluation");
   let grid=p.aux.as_ref().and_then(|a|a.lock().ok()).and_then(|a|{
       if !a.joined || a.invalid || a.full!=1 || a.issue!=Some((p.token,p.seq)){return None}
       evidence::field_layout::Grid::from_filled_words(a.words.as_ref()?,p.extent)
   });
   let taps=s.tap.as_ref().and_then(|t|t.read(p.frame,s.bind)).unwrap_or_default();
   if s.tap.is_some(){let central=taps.iter().filter(|(xy,q)|xy==q).count();tracing::info!(target:"victory_gpu::native_taa",frame=p.frame,seq=p.seq,q,fence,center=central,neighbor=taps.len()-central,unknown=subgrid::SITES.saturating_sub(taps.len()),"NTTAP_COMPLETE fenced actual coordinates; not motion magnitude");}
   Some(evidence::SelectedPixels{tap_expected:crate::draw::native_sr_aux_issue::taps::on(),taps,grid,resource:s.image.clone(),bind:s.bind,motion:s.motion,digest:s.digest,
     samples})
 }else{None};
 unsafe{p.back.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}));}
 selected
}
fn poll(){
 let mut terminal=Vec::new();{
  let mut g=BOOK.lock().unwrap_or_else(|e|e.into_inner());let mut i=0;while i<g.len(){
   let Some((_,goal,fence))=&g[i].queue else{i+=1;continue};let done=unsafe{fence.GetCompletedValue()};
   if done==u64::MAX || done>=*goal{terminal.push((g.remove(i),done!=u64::MAX));}else{i+=1}
  }
 }
 terminal.sort_by_key(|p|p.0.frame);
 for(mut p,complete)in terminal{let Some((q,fence,_))=&p.queue else{continue};
  if !complete||p.bad{tracing::info!(target:"victory_gpu::native_taa","NTMV_DROP frame={} list={} seq={} reason=removed_or_invalidated",p.frame,p.token,p.seq);continue}
  let selected=p.selected.as_ref().and_then(|v|report_selected(&p,v,*q,*fence));
  let Some(tiles)=map_done(&p)else{tracing::info!(target:"victory_gpu::native_taa","NTMV_DROP frame={} reason=map_failed",p.frame);continue};
  let site=ImageSite{frame:p.frame,token:p.token,seq:p.seq,list:p.list.as_raw() as usize,
    queue:*q,fence:*fence,extent:p.extent,slot:p.slots[1],color:p.color.as_raw() as usize,
    velocity:p.velocity.as_raw() as usize};
  let mapped=p.depth.take().ok_or("not_recorded_or_replayed").and_then(|d|d.map(&p.queue.as_ref().unwrap().2,*fence));
  if geom::on(){tracing::info!(target:"victory_gpu::native_taa",frame=p.frame,seq=p.seq,queue=*q,signal=*fence,
    current_authored_depth=mapped.is_ok(),reason=match &mapped{Ok((_,proof))=>*proof,Err(why)=>*why},"NTGEOM_MAP bounded shader samples; not a geometry classification");}
  let depth=mapped.ok().map(|(samples,_)|samples);
  let tap_inputs=selected.as_ref().filter(|v|!v.taps.is_empty()).map(|s|(s.samples.clone(),s.taps.clone()));
  if let Some((native_queue,goal,real_fence))=&p.queue {
      use crate::streamline::strict_router::director::bootstrap::collector as c;
      let pixels=tiles.iter().map(|t|c::Pixel{xy:t.xy,bits:t.bits}).collect();
      c::completed(site,&p.list,&p.velocity,*native_queue,p.slots[1],*goal,real_fence,pixels,selected);
  }
  let words=p.aux.as_ref().and_then(|a|a.lock().ok()).and_then(|x|if !x.invalid && x.full==1{x.words}else{None});

  let mut neg=[0u32;2];let mut zero=[0u32;2];let mut pos=[0u32;2];let mut nonfinite=[0u32;2];let mut lo=[f32::INFINITY;2];let mut hi=[f32::NEG_INFINITY;2];
  for t in &tiles{for a in 0..2{let x=t.mv[a];if !x.is_finite(){nonfinite[a]+=1;continue}lo[a]=lo[a].min(x);hi[a]=hi[a].max(x);
   if x<0.{neg[a]+=1}else if x>0.{pos[a]+=1}else{zero[a]+=1}}}
  tracing::info!(target:"victory_gpu::native_taa","NTMV_COMPLETE frame={} list={} seq={} queue={q:x} fence={fence} color={:x} motion={:x} min={lo:?} max={hi:?} neg={neg:?} zero={zero:?} pos={pos:?} nonfinite={nonfinite:?} b18={}",p.frame,p.token,p.seq,p.color.as_raw()as usize,p.velocity.as_raw()as usize,words.is_some());
  let first=super::FIRST.load(Relaxed);let mut prev=PRIOR.lock().unwrap_or_else(|e|e.into_inner());
  if p.frame==first{*prev=Some((site,tiles,depth));}
  else if let Some((old,a,old_depth))=prev.take(){
   if old.frame.checked_add(1)==Some(p.frame) && old.queue==*q && old.fence<*fence && old.extent==p.extent{drop(prev);
    let f=p.frame;
    // Only the already mapped arrays cross threads; no list, device, fence or GPU resources.
    // The two-frame arm yields at most one match worker; no join on the render/submission thread.
    if std::thread::Builder::new().name("native-motion-fit".into()).spawn(move||{
      let matched=track::image_tracks(&a,&tiles);
      // The depth registration runs independently of RG motion and color correspondence.
      let (geometry,extra_color,extra_depth,static_inputs,donors)=match (old_depth,depth){
       (Some(da),Some(db))=>{
        // Both arrays and luminance patches come from these two retired copies; pass no motion or selected vectors.
        if evidence::pan::on()&&let Some(data)=evidence::pan::Frozen::new(
          a.iter().map(|t|(t.xy,t.luma.as_slice())),tiles.iter().map(|t|(t.xy,t.luma.as_slice())),&da,&db){
          evidence::pan::submit(old,site,data);
        }
        let z=track::geometry_tracks(&da,&db,&tiles);
        let (c,zz)=if selected_on(){track::sub_tracks(&a,&tiles,&da,&db)}else{(vec![],vec![])};
        let donors=if let Some((samples,taps))=&tap_inputs{
         let mut colors:Vec<_>=matched.iter().map(|v|v.1).collect();colors.extend_from_slice(&c);let mut depths=z.clone();depths.extend_from_slice(&zz);
         track::tap_nine::report(f,[&a,&tiles],[&da,&db],&colors,&depths,samples,taps).into_iter()
            .map(|r| evidence::Donor{parent:r.parent,sub:r.sub,holdout:r.holdout,dest:r.dest,source:r.source,
                color:r.color,depth:r.depth,selected:r.selected,cur:r.current_depth,prior:r.previous_depth_2x2,
                fraction:r.previous_fraction}).collect()
        }else{Vec::new()};
        let inputs=if selected_on(){depth_tracks::collect(&tiles,&da,&db,matched.iter().map(|v|v.1).chain(c.iter().copied()))}else{vec![]};
        (z,c,zz,inputs,donors)
       },_=>(vec![],vec![],vec![],vec![],vec![])};
      evidence::optical(old,site,matched.iter().map(|r|r.1).collect(),geometry,extra_color,extra_depth,static_inputs,donors);
      track::report(&matched,&tiles,site.extent,f);
    }).is_err(){
      tracing::info!(target:"victory_gpu::native_taa","NTMV_FIT frame={f} status=worker_unavailable");
    }}
   else{tracing::info!(target:"victory_gpu::native_taa","NTMV_FIT status=unpaired_order");}
  }else{tracing::info!(target:"victory_gpu::native_taa","NTMV_FIT status=missing_predecessor");}
 }
}
pub(crate) fn queue(fence:&ID3D12Fence,q:usize,value:u64,lists:&[Option<ID3D12CommandList>]){
 crate::draw::object_motion::queue(fence,q,value,lists);
 if !native_active(){return}
 // A second Execute can overwrite a private readback on the GPU. Reject that geometry
 // ticket before polling, even if its first fence is complete when we see the replay.
 {let mut g=BOOK.lock().unwrap_or_else(|e|e.into_inner());for p in g.iter_mut().filter(|p|p.queue.is_some()){
    if lists.iter().flatten().any(|l|l.as_raw()==p.list.as_raw()){
      if p.selected.is_some() {tracing::info!(target:"victory_gpu::native_taa",frame=p.frame,"NTSELECT_DROP list replay before readback collection");}
      p.depth=None;p.selected=None
    }
 }}
 poll();

 {let mut g=BOOK.lock().unwrap_or_else(|e|e.into_inner());
  for p in g.iter_mut().filter(|p|p.queue.is_none()){
   let n=lists.iter().flatten().filter(|l|l.as_raw()==p.list.as_raw()).take(2).count();
   if n==0{continue}let done=unsafe{fence.GetCompletedValue()};
   if p.selected.as_ref().is_some_and(|s|!s.guard.load(Acquire)){
     tracing::info!(target:"victory_gpu::native_taa",frame=p.frame,"NTSELECT_DROP descriptor changed before submission observation");
     p.selected=None
   }
   p.bad|=n!=1 || value==0 || done==u64::MAX || done>=value;
   if !p.bad && let Some(c)=&p.depth{c.submitted(fence,value);}
   if !p.bad && let Some(c)=p.selected.as_ref().and_then(|s|s.tap.as_ref()){
    c.sent(fence,value);
    #[cfg(feature="diagnostics")] if let Some(tag)=p.pan_ticket {
      let count=crate::ab_pan_study::sent(tag,q,value);
      tracing::info!(target:"victory_gpu::native_taa",ticket=tag.id,frame=p.frame,queue=q,signal=value,count,"NTABPAN_SUBMIT matched real selected-tap submission under ordinary-look lease; not GPU completion");
    }
   }
   // Snapshot auxiliary values at the actual matched queue send, not after its slots are recycled.
   p.aux=p.aux.as_ref().and_then(|a|a.lock().ok().map(|a|Arc::new(Mutex::new(Aux{full:a.full,joined:a.joined,issue:a.issue,invalid:a.invalid,words:a.words}))));
   p.queue=Some((q,value,fence.clone()));
  }
 }
 ORIGIN.lock().unwrap_or_else(|e|e.into_inner()).retain(|o|{
  let n=lists.iter().flatten().filter(|l|l.as_raw()as usize==o.list).take(2).count();if n==0{return true}
  let a=o.data.lock().unwrap_or_else(|e|e.into_inner());
  if let Some((token,seq))=a.issue{if n==1 && !a.invalid && a.full==1 && let Some(w)=a.words{
    tracing::info!(target:"victory_gpu::native_taa","NTMV_B18 frame={} list={token} seq={seq} queue={q:x} fence={value} epoch={} slot={} words_le={w:08x?} bytes=208 scope=full_cpu_slot_at_queue_send",o.frame,o.epoch,o.idx);
  }else{tracing::info!(target:"victory_gpu::native_taa","NTMV_B18 frame={} list={token} seq={seq} status=invalid_missing_or_duplicate",o.frame);}}false
 });
 let end=super::FIRST.load(Relaxed);let now=crate::passframe::issued_frame();
 let pending=BOOK.lock().unwrap_or_else(|e|e.into_inner()).len();
 if end!=0 && (now>end.saturating_add(120) || (now>end.saturating_add(4) && pending==0)) && !FIN.swap(true,Release){
  let n=BOOK.lock().unwrap_or_else(|e|e.into_inner()).len();
  CLEAN_END.store(n==0,Release);
  tracing::info!(target:"victory_gpu::native_taa","NTMV_END incomplete_packets={n} no_negative_conclusion=true");
  // Recorded list keeps all copy resources across its submission. Never map on this timeout.
  BOOK.lock().unwrap_or_else(|e|e.into_inner()).clear();ORIGIN.lock().unwrap_or_else(|e|e.into_inner()).clear();
  *PRIOR.lock().unwrap_or_else(|e|e.into_inner())=None;ACTIVE.store(false,Release);
 }
}
