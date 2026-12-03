//! Diagnostic only: the selected CPU-filled, renderer-owned, list-private scratch CBV.
//! No guest address API. No synchronization or rendering changes. Never report a shader read.
use super::{list_key, window, HostList, State, This, HostPipeline, RootType, ResourceType};
use std::sync::{LazyLock,Mutex};
use std::sync::atomic::{AtomicBool,AtomicU64,Ordering};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::{ID3D12Resource,D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,D3D12_RESOURCE_DIMENSION_BUFFER};

const HASH:&str="df11dcd012cd7382";
const N:usize=480;
static ON:LazyLock<bool>=LazyLock::new(||std::env::var("VICTORY_NATIVE_TAA_CAMERA").as_deref()==Ok("1") && super::on());
victory_core::launch_var!("VICTORY_NATIVE_TAA_CAMERA", "0", "The selected CPU-filled TAA scratch CBV traced (1; off: none; with the TAA trace)");
static ACTIVE:AtomicBool=AtomicBool::new(false);
static CUT:AtomicU64=AtomicU64::new(u64::MAX);
static NEXT:AtomicU64=AtomicU64::new(1);
static WATCH:Mutex<Vec<Tag>>=Mutex::new(Vec::new());
pub(crate) fn on()->bool{*ON}
pub(crate) fn active()->bool{
    if !ACTIVE.load(Ordering::Acquire){return false}
    // A recorded list never sent/reset must not leave per-descriptor tracing on throughout play.
    if crate::passframe::issued_frame()>CUT.load(Ordering::Acquire){
        let mut g=book();
        if crate::passframe::issued_frame()>CUT.load(Ordering::Acquire){g.clear();ACTIVE.store(false,Ordering::Release);return false}
    }
    true
}
struct Tag {
    frame:u64,list:usize,epoch:u64,generation:u64,
    title_heap:usize,heap:usize,index:u32,slot_cpu:usize,backing:usize,gpu:u64,cpu:usize,
    // COM object held separately by the original SlotFill and the leased scratch chunk.
    issue:Option<(u64,u64)>, reads:u8, result:Option<[f32;6]>, rotation:Option<[[f32;3];3]>, invalid:bool,
}
fn book()->std::sync::MutexGuard<'static,Vec<Tag>>{WATCH.lock().unwrap_or_else(|p|p.into_inner())}
fn trim(g:&mut Vec<Tag>){g.retain(|x|!x.invalid || x.issue.is_some());ACTIVE.store(!g.is_empty(),Ordering::Release);}
pub(crate) fn touch(heap:usize,index:u32,count:u32){
    if !active(){return} let mut g=book();
    for x in g.iter_mut().filter(|x|x.heap==heap && x.index.checked_sub(index).is_some_and(|d|d<count)){
        x.invalid=true; x.result=None;
    } trim(&mut g);
}
pub(crate) fn touched_cpu(heap:usize,handle:usize){
    if !active(){return} let mut g=book();
    for x in g.iter_mut().filter(|x|x.heap==heap && x.slot_cpu==handle){x.invalid=true;x.result=None;}
    trim(&mut g);
}
pub(crate) fn reset(list:&HostList){if active() && let Some(k)=list_key(list){let mut g=book();g.retain(|x|x.list!=k);trim(&mut g);}}
#[allow(clippy::too_many_arguments)]
pub(crate) fn publication(s:&State,list:&HostList,heap_key:usize,heap:&crate::descriptor::host::HostHeap,
                          index:u32,slot_cpu:usize,buffer:&ID3D12Resource,gpu:u64,cpu:*mut u8){
    let frame=crate::passframe::list_frame();
    if !on() || !list.camera_cpu_lane() || cpu.is_null()
       || !s.host_heaps_set || s.host_heaps!=s.heaps || s.heaps[0]!=heap_key || s.tables_gone
       || s.recording==0 || !s.dynamic.iter().any(|&(h,a,n)| h==heap_key && index.checked_sub(a).is_some_and(|i|i<n)){return;}
    let Some(p)=crate::pipeline::host_pipeline(s.pipeline as This) else{return};
    if !p.compute || p.stages.len()!=1 || p.stages[0].shader.hash!=HASH || !window(frame){return}
    let Some(k)=list_key(list) else{return};
    // The actual D3D12 objects just used to create the native 512-byte CBV.
    let (h,d,base)=unsafe{(heap.heap.GetDesc(),buffer.GetDesc(),buffer.GetGPUVirtualAddress())};
    if h.Type!=D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV || (h.Flags.0 & D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE.0)==0
       || index>=h.NumDescriptors || index<heap.count() || d.Dimension!=D3D12_RESOURCE_DIMENSION_BUFFER
       || base==0 || !gpu.is_multiple_of(256) || !gpu.checked_sub(base).and_then(|a|a.checked_add(512)).is_some_and(|end|end<=d.Width){return}
    let mut g=book(); let cut=super::FIRST.load(Ordering::Relaxed).saturating_add(3);
    if g.len()>=8 || crate::passframe::issued_frame()>cut{return} CUT.store(cut,Ordering::Release);
    g.push(Tag{frame,list:k,epoch:s.recording,generation:NEXT.fetch_add(1,Ordering::Relaxed),title_heap:heap_key,
        heap:heap.heap.as_raw() as usize,index,slot_cpu,backing:buffer.as_raw() as usize,gpu,cpu:cpu as usize,
        issue:None,reads:0,result:None,rotation:None,invalid:false});ACTIVE.store(true,Ordering::Release);
}
pub(crate) fn issued(s:&State,list:&HostList,p:&HostPipeline,f:u64,token:u64,seq:u64,shape:[u32;3]) {
    if !on(){return} let selected=(||->Option<()>{
        if shape.contains(&0) || !p.compute || p.stages.len()!=1 || p.stages[0].shader.hash!=HASH
           || !s.host_heaps_set || s.host_heaps!=s.heaps || s.tables_gone || s.heaps[0]==0{return None}
        let stage=&p.stages[0]; let t=stage.translated();
        let mut b=t.used.iter().filter(|u|u.kind==ResourceType::Cbv && u.lower_bound==0);
        let u=b.next()?;
        if b.next().is_some() || u.root!=RootType::Table || u.stride!=0 || u.slot!=1 || u.table_offset_dwords!=168{return None}
        let (param,nwords)=stage.user_data?;
        let mut words=t.host.user_data.iter().filter(|w|w.root==RootType::Table && w.slot==1);
        let w=words.next()?;
        if words.next().is_some() || w.dword!=0 || w.index>=nwords{return None}
        let mut slots=s.native_tables.iter().filter(|v|v.0==0 && v.1==1);
        let base=slots.next()?.2;
        if slots.next().is_some() || base%32!=0 || s.user.get(w.index as usize).copied()!=Some(base){return None}
        let idx=base.checked_add(168*4)?/32;
        let k=list_key(list)?;let heap=crate::descriptor::heap(s.heaps[0] as This).host()?;
        let mut g=book();
        let mut tags=g.iter_mut().filter(|x|x.list==k && x.frame==f && x.epoch==s.recording && x.title_heap==s.heaps[0]
                && x.heap==heap.heap.as_raw() as usize && x.index==idx && !x.invalid);
        let tag=tags.next()?;if tags.next().is_some() || tag.issue.is_some(){tag.invalid=true;tag.result=None;return None}
        tag.issue=Some((token,seq));
        tracing::info!(target:"victory_gpu::native_taa","NTAACAMERA_ISSUE frame={f} list={token} seq={seq} binding=t1+168:b0 host_root={param} word={} slot={idx} epoch={} generation={} status=awaiting_fill",w.index,tag.epoch,tag.generation);
        Some(())
    })();if selected.is_none(){tracing::info!(target:"victory_gpu::native_taa","NTAACAMERA_ISSUE frame={f} list={token} seq={seq} status=no_exact_fresh_cpu_binding");}
}
// Caller supplies ONLY the already written destination of the matching actual SlotFill.
// No general mapped pointer is read: verify the original scratch binding AND the original fill.
#[allow(clippy::too_many_arguments)]
pub(crate) fn filled(list:&HostList,title_heap:usize,index:u32,buffer:&ID3D12Resource,gpu:u64,dst:usize,len:usize,whole:bool) {
    if !active() || len!=N{return}
    let Some(k)=list_key(list) else{return}; let mut g=book();
    for x in g.iter_mut().filter(|x|x.list==k && x.issue.is_some() && x.title_heap==title_heap && x.index==index){
        x.reads=x.reads.saturating_add(1);
        if x.invalid || x.reads!=1 || !whole || x.gpu!=gpu || x.cpu!=dst || x.backing!=buffer.as_raw() as usize {
            x.invalid=true;x.result=None;continue;
        }
        // SAFETY: the fresh scratch_held allocation is live in this run_deferred call,
        // the normal fill just fully copied 480 bytes to its exact start, and this unique
        // extent is never reused before list reset. No source/title pointer reaches here.
        let prefix=unsafe{std::slice::from_raw_parts(dst as *const u8,192)};
        x.result=decode(prefix);
        if crate::draw::native_sr_encoder::sky::enabled(){
            let mat=std::array::from_fn(|i|std::array::from_fn(|j|{let off=16*i+4*j;f32::from_le_bytes(prefix[off..off+4].try_into().unwrap())}));
            x.rotation=mat.iter().flatten().all(|v|v.is_finite()).then_some(mat);
        }
    }
}
pub(crate) fn send(token:u64,queue:usize,fence:u64,unique:bool){
    if !active(){return} let mut g=book();
    for x in g.iter().filter(|x|x.issue.is_some_and(|p|p.0==token)){
        let seq=x.issue.unwrap().1;
        if let Some([j0,j1,p0,p1,p2,p3])=x.result.filter(|_|unique && !x.invalid && x.reads==1) {
            tracing::info!(target:"victory_gpu::native_taa","NTAACAMERA_SEND list={token} seq={seq} queue={queue:x} fence={fence} epoch={} generation={} heap={:x} slot={} native_buffer={:x} gpu_va={:x} logical_bytes=480 source=host_scratch_full_fill gpu_read=unproven layout=candidate rotation={:?} P20={j0} P21={j1} P00={p0} P11={p1} P22={p2} P32={p3}",x.epoch,x.generation,x.heap,x.index,x.backing,x.gpu,x.rotation);
        }else{
            let why=if !unique{"duplicate_queue_entry"}else if x.invalid{"invalidated_or_incomplete"}else if x.reads==0{"no_full_cpu_fill"}else{"layout_rejected"};
            tracing::info!(target:"victory_gpu::native_taa","NTAACAMERA_SEND list={token} seq={seq} queue={queue:x} fence={fence} status={why} gpu_read=unproven");
        }
    }
    g.retain(|x|!x.issue.is_some_and(|p|p.0==token));trim(&mut g);
}
fn decode(bytes:&[u8])->Option<[f32;6]>{
    if bytes.len()!=192{return None}
    let at=|r:usize,c:usize|{let i=16*r+4*c;f32::from_le_bytes(bytes[i..i+4].try_into().unwrap())};
    let near=|a:f32,b:f32,e:f32|(a-b).abs()<=e;
    for i in 0..3 {
        if !near(at(8+i,3),0.,0.001){return None}
        for j in 0..3{
            let d=(0..3).map(|k|at(8+i,k)*at(8+j,k)).sum::<f32>();
            if !near(d,if i==j{1.}else{0.},0.001) || !near(at(j,i),at(8+i,j),0.0001){return None}
        }
    }
    if (0..4).any(|c|!near(at(11,c),if c==3{1.}else{0.},0.001)){return None}
    let det=(0..3).map(|i|at(8,i)*(at(9,(i+1)%3)*at(10,(i+2)%3)-at(9,(i+2)%3)*at(10,(i+1)%3))).sum::<f32>();
    if det.partial_cmp(&0.)!=Some(std::cmp::Ordering::Greater) || !near(at(6,3),-1.,0.0001){return None}
    if [(4,1),(4,2),(4,3),(5,0),(5,2),(5,3),(7,0),(7,1),(7,3)].iter().any(|&(r,c)|!near(at(r,c),0.,0.0001)){return None}
    let v=[at(6,0),at(6,1),at(4,0),at(5,1),at(6,2),at(7,2)];
    if v.iter().any(|x|!x.is_finite()) || v[0].abs()>=0.05 || v[1].abs()>=0.05
        || !(0.087489..114.589).contains(&v[2]) || !(0.087489..114.589).contains(&v[3]) || !(v[5].abs()>0. && v[5].abs()<1e4){return None}
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_projection_observation_rejects_wrong_layout() {
        let mut b=[0u8;192];
        let put=|b:&mut [u8],r:usize,c:usize,v:f32|b[r*16+c*4..r*16+c*4+4].copy_from_slice(&v.to_le_bytes());
        for i in 0..3 {put(&mut b,i,i,1.); put(&mut b,8+i,i,1.);}
        put(&mut b,11,3,1.);put(&mut b,4,0,1.5);put(&mut b,5,1,2.0);
        put(&mut b,6,0,0.001);put(&mut b,6,1,-0.002);put(&mut b,6,3,-1.);put(&mut b,7,2,0.1);
        assert_eq!(decode(&b),Some([0.001,-0.002,1.5,2.,0.,0.1]));
        assert_eq!(decode(&b[..128]),None);
        put(&mut b,8,1,0.3);assert_eq!(decode(&b),None);
        put(&mut b,8,1,0.);put(&mut b,6,0,f32::NAN);assert_eq!(decode(&b),None);
    }
}
