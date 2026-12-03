//! Two-frame, diagnostic-only writer binding to real consumer joins. Metadata only.
//! No new GPU commands, mapped/source reads, title writes or SDK option changes.
use super::*;
#[path="native_t146_read.rs"]pub(crate) mod sampled;
#[path="native_photo_path_order.rs"] mod order;
use order::{Pos,Site,Table,uploaded_table};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicU32;
static ENABLED:OnceLock<bool>=OnceLock::new();
fn on()->bool{*ENABLED.get_or_init(||super::on() && super::super::photo::on() &&
  std::env::var("VICTORY_NATIVE_TAA_PHOTO_PATH").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_NATIVE_TAA_PHOTO_PATH", "0", "Writer bindings to real consumer joins on the photo path (1; off: none; with the photometry)");
static DONE_PATH:AtomicBool=AtomicBool::new(false);
fn in_frame()->Option<u64>{
 if !on() || DONE_PATH.load(Relaxed){return None}
 let first=super::super::FIRST.load(Acquire);if first==0{return None}
 let f=crate::passframe::list_frame();(f>=first && f-first<2).then_some(f)
}
// Weak warm hints for the 64KiB shape: only a real authored raw 16-byte SRV at offset zero
// can add one. A hint is NEVER itself a consumer, writer, byte-range or generation proof.
static RAWS:LazyLock<Mutex<BTreeMap<usize,Weak<crate::shadow::Shadow>>>>=LazyLock::new(Default::default);
static RAW_OMIT:AtomicU32=AtomicU32::new(0);
pub(crate) fn authored(s:&Arc<crate::shadow::Shadow>){
 if !on() || DONE_PATH.load(Relaxed){return}
 let id=s.buffer.as_raw() as usize;let Ok(mut b)=RAWS.lock()else{return};
 if b.len()>=512 && !b.contains_key(&id){b.retain(|_,w|w.strong_count()!=0);if b.len()>=512{RAW_OMIT.fetch_add(1,Relaxed);return}}
 b.insert(id,Arc::downgrade(s));
}
fn known_raw(r:&ID3D12Resource)->bool{
 RAWS.lock().ok().and_then(|m|m.get(&(r.as_raw() as usize))?.upgrade()).is_some_and(|s|s.buffer==*r)
}
fn tiny(r:&ID3D12Resource)->Option<u64>{
 let d=unsafe{r.GetDesc()};(d.Dimension==D3D12_RESOURCE_DIMENSION_TEXTURE2D && d.Format.0==2 &&
   matches!(d.Width,1|5) && d.Height==1 && d.DepthOrArraySize==1 && d.MipLevels==1 &&
   d.SampleDesc.Count==1 && d.SampleDesc.Quality==0).then_some(d.Width)
}
#[derive(Clone)]
pub(super) struct Bind{param:u32,role:u8,access:&'static str,reg:u32,slot:u32,word:u32,dw:u32,table:u8,width:u64,generation:u64,
 owner:ID3D12Resource,lease:Option<Guard>,stage:String,host:[u8;32],bytes:usize}
struct Recorded{b:Bind,site:Site,epoch:u64,kind:&'static str,shape:[u32;3],key:usize,seq:u64}
#[derive(Default)]struct Log{rows:Vec<Recorded>,open:HashMap<usize,Vec<usize>>,pins:HashMap<usize,ID3D12CommandList>,counts:[[usize;4];2],omitted:[[usize;4];2],call:u64,seq:u64}
static LOG:LazyLock<Mutex<Log>>=LazyLock::new(Default::default);
static SCANS:[AtomicU32;2]=[const{AtomicU32::new(0)};2];
static TRUNC:[AtomicU32;2]=[const{AtomicU32::new(0)};2];
const DF:&str="df11dcd012cd7382";
const TONE:&str="6318f669e4f17d65";
const PREV:&str="b2b1ea29bc3987db";
const REDUCER:&str="92298455bb30ed0e";
const REDUCER_HOST:&str="7d678d5f70424df3a21d55427e8596f529744f90be4b1f2c859e54348cb6280d";
// For x4.G/B the actual entry seeds the reduced lanes from just table1 +8, mip0.
// Keep at MOST that source's two physical first/second-frame candidates. Send is validated separately.
static INPUT_IDS:[AtomicUsize;2]=[const{AtomicUsize::new(0)};2];
static INPUT_OWNERS:Mutex<Vec<ID3D12Resource>>=Mutex::new(Vec::new());
fn seeded(id:usize)->bool{id!=0 && INPUT_IDS.iter().any(|s|s.load(Acquire)==id)}
fn seed(r:&ID3D12Resource){
 let id=r.as_raw() as usize;if seeded(id){return}
 if let Ok(mut m)=INPUT_OWNERS.lock() && !m.contains(r) && m.len()<2 {
  let i=m.len();m.push(r.clone());INPUT_IDS[i].store(id,Release);
 }
}
fn ordinary_tex(r:&ID3D12Resource)->Option<(u64,u32,i32)>{
 let d=unsafe{r.GetDesc()};(d.Dimension==D3D12_RESOURCE_DIMENSION_TEXTURE2D && d.Width!=0 && d.Height!=0 && d.DepthOrArraySize==1 &&
 d.MipLevels==1 && d.SampleDesc.Count==1 && d.SampleDesc.Quality==0).then_some((d.Width,d.Height,d.Format.0))
}
fn extra_dest(r:&ID3D12Resource)->Option<u64>{
 let(w,h,_)=ordinary_tex(r)?;((w==16 && h==16)||seeded(r.as_raw() as usize)).then_some(w)
}
pub(super) fn bound(s:&mut State,p:&HostPipeline,stage:&crate::pipeline::host::Stage,values:&[u32],made:&[(u8,u32)]){
 let Some(f)=in_frame()else{return};let fi=(f-super::super::FIRST.load(Acquire)) as usize;
 if s.recording==0 || s.tables_gone || !s.host_heaps_set || s.heaps!=s.host_heaps{return}
 let Some((param,_))=stage.user_data else{return};
 s.history.photo.retain(|v|v.param!=param);
 let name=stage.shader.hash.as_str();if !p.compute && !(name==TONE && stage.shader.stage=="pixel"){return}
 let t=stage.translated();let Some((registered,native))=s.native_slot_heap else{return};
 let reducer=name==REDUCER && p.compute && p.stages.len()==1 && t.threads==Some([16,16,1]) &&
    t.host.dxil.len()==11820 && blake3::hash(&t.host.dxil).to_hex().as_str()==REDUCER_HOST;
 crate::descriptor::with_heap(registered,|g|{
 let Some(heap)=g.native_trace_host_if_made()else{return};if g.samplers() || heap.heap.as_raw() as usize!=native{return}
 for u in &t.used{
   if u.root!=RootType::Table || u.table_offset_dwords%8!=0{continue}
   let role=match (name,u.kind,u.slot,u.table_offset_dwords,u.lower_bound){
     (DF,ResourceType::Srv,0,32,90)=>1,(DF,ResourceType::Srv,1,72,146)=>2,
     (TONE,ResourceType::Srv,1,32,71)=>3,(PREV,ResourceType::Srv,0,144,65)=>4,
     (REDUCER,ResourceType::Srv,1,8,_) if reducer=>6,
     (DF,ResourceType::Srv,1,56,129)=>8,
     (_,ResourceType::Uav,_,_,_) if p.compute=>0,_=>continue,
   };
   if role==0 && SCANS[fi].fetch_add(1,Relaxed)>=16384{continue}
   let one=||->Option<Bind>{
     let mut words=t.host.user_data.iter().filter(|w|w.root==RootType::Table && w.slot==u.slot);
     let word=words.next()?;if words.next().is_some() || word.dword!=0{return None}
     let base=*values.get(word.index as usize)?;let origin=uploaded_table(base,made,u.slot)?;
     // The actual uploaded existing root is NOT listed among fresh rebuilt tables.
     // Preserve the direct handle/heap proof below; a missing table never legitimizes a dynamic index.
     let i=base.checked_add(u.table_offset_dwords.checked_mul(4)?)?/32;let dynamic=i>=heap.count();
     if dynamic{
        if !matches!(origin,Table::Rebuilt(_)){return None}
        let key=std::ptr::from_ref(g) as usize;
        if !s.dynamic.iter().any(|&(h,lo,n)|h==key && i.checked_sub(lo).is_some_and(|v|v<n)){return None}
     }else{
        if !matches!(origin,Table::Direct(_)){return None}
        let crate::draw::Root::Table(handle)=s.roots_ref(p.compute).get(usize::from(u.slot))? else{return None};
        if handle.checked_sub(g.start)?!=u64::from(base) || g.index(*handle)!=Some(base/32) ||
          g.index(handle.checked_add(u64::from(u.table_offset_dwords)*4)?)!=Some(i){return None}
     }
     // Cheap shape/role prefilter, then reacquire the actual retained object under an invalidation guard.
     let (r,w,generation)=if role==1 {
        if dynamic{return None}let v=heap.photo_source_checked(i).ok()?;
        if v.offset!=0 || v.bytes!=16 || !v.current(){return None}
        (v.resource,65536,v.generation)
     }else{
        let r=heap.finish_retained(i,dynamic)?;let w=if role==6{ordinary_tex(&r)?.0}
        else if role==8{let z=ordinary_tex(&r)?;if z!=(2560,1440,10){return None}z.0}
        else if let Some(w)=tiny(&r){w}
        else if role==0 && let Some(w)=extra_dest(&r){w}
        else if role==0 && unsafe{r.GetDesc()}.Dimension==D3D12_RESOURCE_DIMENSION_BUFFER && known_raw(&r){65536}else{return None};
        if (role==2 || role==4) && w!=1 || role==3 && w!=5{return None}(r,w,0)
     };
     // Negative filters above deliberately don't allocate guards for general UAVs. Reacquire
     // under the guard, including the authored small source's generation, not only its COM.
     let lease=super::guard(native,i)?;if heap.finish_retained(i,dynamic).as_ref()!=Some(&r){return None}
     if role==1 && !heap.photo_source_checked(i).ok().is_some_and(|v|v.current() && v.generation==generation && v.resource==r){return None}
     if !lease.load(Acquire){return None}
     Some(Bind{param,role,access:if role==0{"cs_uav_owner"}else{"srv_owner"},reg:u.lower_bound,slot:i,word:word.index,dw:u.table_offset_dwords,
       table:u.slot,width:w,generation,owner:r,lease:Some(lease),stage:name.into(),host:*blake3::hash(&t.host.dxil).as_bytes(),bytes:t.host.dxil.len()})
   };
   if let Some(r)=one(){if s.history.photo.len()<12{s.history.photo.push(r)}else{TRUNC[fi].fetch_add(1,Relaxed);}}
 }
 });
}
fn target_view(s:&State)->bool{
 s.viewports.iter().any(|v|(v.Width>0. && v.Width<=5. && v.Height>0. && v.Height<=1.) || (v.Width==16. && v.Height==16.)) ||
 s.host_targets.as_ref().is_some_and(|(b,_)|b.iter().any(|(id,_)|seeded(*id)))
}
fn rtv(s:&State,p:&HostPipeline)->Option<Vec<Bind>>{
 if p.compute || !s.targets_set || !target_view(s){return None}
 let ps=p.stages.iter().find(|x|x.shader.stage=="pixel")?;let (buf,_)=s.host_targets.as_ref()?;
 if buf.len()!=s.target_handles.len(){return None}
 let mut out=Vec::new();
 for (ix,((id,tag),handle)) in buf.iter().zip(&s.target_handles).enumerate(){
  if *id==0 || p.scene_rt_flags.get(ix).copied().unwrap_or(0)&7==0{continue}
  let Some(v)=crate::descriptor::rtv_record(*handle)else{continue};let Some(d)=v.desc()else{continue};
  if d.ViewDimension!=D3D12_RTV_DIMENSION_TEXTURE2D || unsafe{d.Anonymous.Texture2D.PlaneSlice!=0 || d.Anonymous.Texture2D.MipSlice!=0}{continue}
  let Some(c)=crate::resource::made_copy(v.resource)else{continue};if c.base!=0 || c.tiled.is_some() || c.texture.as_raw() as usize!=*id || v.key()!=*tag{continue}
  let Some(w)=tiny(&c.texture).or_else(||extra_dest(&c.texture))else{continue};
  if ordinary_tex(&c.texture)?.2!=d.Format.0{continue} let t=ps.translated();
  out.push(Bind{param:0,role:0,access:"direct_rtv",reg:ix as u32,slot:ix as u32,word:0,dw:0,table:0,width:w,generation:c.serial,owner:c.texture.clone(),lease:None,
     stage:ps.shader.hash.clone(),host:*blake3::hash(&t.host.dxil).as_bytes(),bytes:t.host.dxil.len()});
 }
 Some(out)
}
pub(super) fn issue(s:&State,list:&HostList,kind:&'static str,shape:[u32;3]){
 let Some(f)=in_frame()else{return};if s.history.frame!=f || s.recording==0 || s.history.pso!=s.host_pipeline || shape[0]==0 || shape[1]==0
     || !matches!(kind,"dispatch"|"draw"|"indexed"){return}
 let viewport=kind!="dispatch" && target_view(s);
 if s.history.photo.is_empty() && (kind=="dispatch" || !viewport){return}
 let mut v=s.history.photo.clone();if kind!="dispatch" && viewport
    && let Some(p)=crate::pipeline::host_pipeline(s.pipeline as crate::object::This) && p.pso.as_raw() as usize==s.host_pipeline {v.extend(rtv(s,p).unwrap_or_default())}
 if v.is_empty(){return}
 if v.iter().any(|r|r.role==6){
    // Inputs are only meaningful for the original single-group u12 writer bound to a 5x1 target.
    let ok=kind=="dispatch" && shape==[1,1,1] && v.iter().filter(|r|r.role==0 && r.stage==REDUCER && r.width==5 &&
        r.table==1 && r.dw==64 && r.word==5 && r.reg==12 && r.lease.as_ref().is_some_and(|g|g.load(Acquire))).count()==1;
    if !ok || v.iter().filter(|r|r.role==6).count()!=1{v.retain(|r|r.role!=6)}
    else{for r in v.iter().filter(|r|r.role==6){seed(&r.owner)}}
 }
 let Ok(l)=list.list.cast::<ID3D12CommandList>()else{return};let key=l.as_raw() as usize;
 let fi=(f-super::super::FIRST.load(Acquire)) as usize;let Ok(mut b)=LOG.lock()else{return};
 if DONE_PATH.load(Acquire){return} b.seq+=1;let seq=b.seq;
 for row in v{
    if row.lease.as_ref().is_some_and(|a|!a.load(Acquire)){continue}
    let bucket=if row.role!=0{0}else if tiny(&row.owner).is_some(){1}else if ordinary_tex(&row.owner).is_some(){3}else{2};
    if b.counts[fi][bucket]>=[32,96,96,96][bucket]{b.omitted[fi][bucket]+=1;continue}
    b.counts[fi][bucket]+=1;let ix=b.rows.len();
    let site=Site{frame:f,owner:row.owner.as_raw() as usize,kind:row.role,pos:None,bad:false};
    b.rows.push(Recorded{b:row,site,epoch:s.recording,kind,shape,key,seq});
    b.open.entry(key).or_default().push(ix);b.pins.entry(key).or_insert_with(||l.clone());
 }
}
pub(super) fn reset(list:&HostList){sampled::reset(list);
 if on() && !DONE_PATH.load(Relaxed) && super::super::FIRST.load(Acquire)!=0 && let Some(k)=super::super::list_key(list) && let Ok(mut b)=LOG.lock(){
   b.open.remove(&k); // unsent has no position; previously sent rows retain their captured order.
 }
}
pub(super) fn send(q:usize,fence:u64,lists:&[Option<ID3D12CommandList>],from:usize){sampled::send(q,fence,lists,from);
 if !on() || DONE_PATH.load(Relaxed){return}let first=super::super::FIRST.load(Acquire);if first==0{return}
 let Ok(mut b)=LOG.lock()else{return};if DONE_PATH.load(Acquire){return}
 b.call+=1;let call=b.call;
 for (i,l) in lists.iter().enumerate(){let Some(l)=l else{continue};let key=l.as_raw() as usize;
    if let Some(ix)=b.open.get(&key).cloned(){for j in ix{let r=&mut b.rows[j];
      if r.site.pos.is_some() || q==0 || fence==0 || r.b.lease.as_ref().is_some_and(|g|!g.load(Acquire)){r.site.bad=true}
      r.site.pos=Some(Pos{queue:q,fence,call,index:from+i,sequence:r.seq});
    }}
 }
 // Only report after the fixed two recording frames, allowing the normal submit backlog to drain.
 // Never infer absence from log silence, indirect work, copies, unobserved other queues or overwrites.
 if crate::passframe::issued_frame()<=first.saturating_add(6){return}
 DONE_PATH.store(true,Release);
 for r in b.rows.iter().filter(|v|v.site.kind!=0){
   let p=r.site.pos;let good=!r.site.bad && p.is_some();let role=r.site.kind;
   let readers=b.rows.iter().filter(|v|v.site.frame==r.site.frame && v.site.kind==role && v.site.pos.is_some()).count();
   let mut joins:Vec<_>=b.rows.iter().filter(|v|order::earlier(v.site,r.site)).collect();
   let tex=ordinary_tex(&r.b.owner);
   joins.sort_unstable_by_key(|v|{let a=v.site.pos.unwrap();std::cmp::Reverse((a.call,a.index,a.sequence))});
   tracing::info!(target:"victory_gpu::native_taa",frame=r.site.frame,role,owner=r.site.owner,width=r.b.width,reg=r.b.reg,generation=r.b.generation,
    valid_send=good,queue=p.map_or(0,|v|v.queue),fence=p.map_or(0,|v|v.fence),call=p.map_or(0,|v|v.call),idx=p.map_or(0,|v|v.index),
    epoch=r.epoch,seq=r.seq,height=tex.map_or(0,|v|v.1),format=tex.map_or(0,|v|v.2),host=%blake3::Hash::from_bytes(r.b.host),bytes=r.b.bytes,
    table=r.b.table,word=r.b.word,dwords=r.b.dw,slot=r.b.slot,submitted_consumers=readers,bindings=joins.len(),writer_limit=8u32,"NTPHOTO_PATH_CONSUMER no exposure inferred");
   if role==6 && good && readers==1{
      let tone=order::unique_submitted(b.rows.iter().map(|a|a.site),r.site.frame,3);
      let scene=order::unique_submitted(b.rows.iter().map(|a|a.site),r.site.frame,8);
      let matched=b.rows.iter().any(|w|w.key==r.key && w.epoch==r.epoch && w.seq==r.seq && w.b.stage==REDUCER && w.b.reg==12 && w.b.dw==64 && w.b.word==5 &&
        w.b.role==0 && w.b.width==5 && tone.is_some_and(|c|order::earlier(w.site,c)));
      let scene_owner=match scene{Some(c) if c.owner==r.site.owner=>"same",Some(_)=>"different",None=>"unavailable"};
      tracing::info!(target:"victory_gpu::native_taa",frame=r.site.frame,role,owner=r.site.owner,matched_tone_t71=matched,scene_owner_comparison=scene_owner,
        "NTPHOTO_REDUCER_INPUT issued owner identity only; sampled region is top-left 16x16 per static shader; no scene units");
   }
   if readers!=1{continue} // A repeated/ambiguous role is not a uniquely identified consumer for the frame.
   if matches!(role,2|4) && good{
     let mut preceding=b.rows.iter().filter(|w|order::previous(w.site,r.site)).collect::<Vec<_>>();
     preceding.sort_unstable_by_key(|v|{let a=v.site.pos.unwrap();std::cmp::Reverse((a.call,a.index,a.sequence))});
     for w in preceding.into_iter().take(4){let a=w.site.pos.unwrap();tracing::info!(target:"victory_gpu::native_taa",read_frame=r.site.frame,
       writer_frame=w.site.frame,role,owner=w.site.owner,access=w.b.access,stage=%w.b.stage,host=%blake3::Hash::from_bytes(w.b.host),bytes=w.b.bytes,
       table=w.b.table,word=w.b.word,dwords=w.b.dw,reg=w.b.reg,slot=w.b.slot,queue=a.queue,fence=a.fence,call=a.call,idx=a.index,
       "NTPHOTO_PREVIOUS_WRITER preceding recording frame only; not current-frame authority");}
   }
   for w in joins.into_iter().take(8){let a=w.site.pos.unwrap();tracing::info!(target:"victory_gpu::native_taa",frame=w.site.frame,role,owner=w.site.owner,
      kind=w.kind,access=w.b.access,stage=%w.b.stage,host=%blake3::Hash::from_bytes(w.b.host),bytes=w.b.bytes,
      table=w.b.table,word=w.b.word,reg=w.b.reg,dwords=w.b.dw,slot=w.b.slot,shape=?w.shape,queue=a.queue,fence=a.fence,call=a.call,idx=a.index,
      list=w.key,epoch=w.epoch,seq=w.seq,consumer_seq=r.seq,"NTPHOTO_PATH_WRITER submitted physical owner binding only; not a pixel or buffer-byte store proof");}
 }
 tracing::info!(target:"victory_gpu::native_taa",first,counts=?b.counts,omitted=?b.omitted,scanned=?SCANS.iter().map(|n|n.load(Relaxed)).collect::<Vec<_>>(),
   cap=16384u32,prepared_omitted=?TRUNC.iter().map(|n|n.load(Relaxed)).collect::<Vec<_>>(),raw_hints_omitted=RAW_OMIT.load(Relaxed),"NTPHOTO_PATH_END direct-only; no negative proof");
 *b=Log::default();if let Ok(mut h)=RAWS.lock(){h.clear();}
 if let Ok(mut m)=INPUT_OWNERS.lock(){for i in &INPUT_IDS{i.store(0,Release)}m.clear()}
}
