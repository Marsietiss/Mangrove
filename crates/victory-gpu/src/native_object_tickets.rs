#[path="native_object_precopy.rs"]mod precopy;
pub(crate)use precopy::precopy_on;
#[path="native_object_source_join.rs"]mod srcjoin;
use super::*;
#[path="native_object_cohort.rs"]mod cohort;
#[path="native_object_cut.rs"]mod cut;
#[path="native_object_sampling.rs"]mod sampling;
use crate::streamline::strict_router::director::bootstrap::collector::ImageSite;
type Ix=(usize,usize);
#[derive(Default)]struct Index{key:std::collections::HashMap<geom::Key,Option<Ix>>,area:std::collections::HashMap<(u32,u32),Vec<Ix>>,refs:usize}
#[derive(Default)]struct Book{arm:u64,count:[usize;2],bad:[bool;2],cut:cut::Cut,seal:Option<(ImageSite,ImageSite,cut::Frozen)>,cohort:cohort::Cohort,abstain:std::collections::HashSet<Id>,
 reasons:std::collections::HashSet<(u64,u32,&'static str)>,tickets:Vec<Ticket>,index:[Index;2],indexed:usize, source_join:srcjoin::Audit,precopy:precopy::Audit}
static BOOK:LazyLock<Mutex<Book>>=LazyLock::new(Default::default);
static LIVE:AtomicBool=AtomicBool::new(false);
pub(crate) fn monitor()->bool{LIVE.load(Acquire)}
pub(super) struct Ticket{arm:u64,f:u64,x:u32,epoch:u64,list:ID3D12CommandList,back:ID3D12Resource,rt:ID3D12Resource,owners:Option<Owners>,submit:Option<(usize,u64,ID3D12Fence)>,
 bad:bool,reset:bool,done:bool,rows:Vec<geom::Triangle>, source_count:Option<source::Count>,transform:source::Transform,pub(super) edge:Option<(ID3D12Resource,u64,ID3D12Resource,u64)>}
fn open(b:&mut Book,arm:u64,f:u64)->Option<usize>{
 let k=usize::try_from(f.checked_sub(arm)?).ok()?;if k>1{return None}
 if b.arm!=arm{if b.tickets.iter().any(|p|!p.done&&!p.bad&&p.submit.is_some()){return None}let mask=b.seal.as_ref().map_or(7,|(_,_,s)|s.sample.next_mask);*b=Book{arm,cohort:cohort::Cohort::sampled(mask),..Default::default()}}
 LIVE.store(true,std::sync::atomic::Ordering::Release);Some(k)
}
pub(super) fn unknown(arm:u64,f:u64,list:usize,epoch:u64,e:Reject){if let Ok(mut b)=BOOK.lock()&&let Some(k)=open(&mut b,arm,f){
 if b.seal.is_some(){return}b.cut.note(k,list,epoch,cut::Seen::Unknown(e.root));
 if b.reasons.len()<64 && b.reasons.insert((f,e.slot,e.why)){
 tracing::info!(target:"victory_gpu::native_taa",frame=f,table_dword=e.slot,root_known=e.root.is_some(),reason=e.why,"NTOBJECT_OWNER rejected final bound view");}
}}
pub(super) fn reserve(arm:u64,f:u64,list:usize,epoch:u64,id:Id)->bool{let Ok(mut b)=BOOK.lock()else{return false};
 let Some(k)=open(&mut b,arm,f)else{return false};if b.seal.is_some(){return false}let yes=b.cohort.admit(k,id);b.cut.note(k,list,epoch,cut::Seen::Known(id,yes));if yes{b.count[k]+=1}yes
}
pub(super) fn failed(arm:u64,f:u64,id:Id){if let Ok(mut b)=BOOK.lock() && b.arm==arm && f.checked_sub(arm).is_some_and(|d|d<2){b.abstain.insert(id);}}
#[expect(clippy::too_many_arguments, reason="the GPU ticket binds distinct recording, readback and target witnesses")]
pub(super) fn new_ticket(arm:u64,f:u64,x:u32,epoch:u64,list:ID3D12CommandList,back:ID3D12Resource,rt:ID3D12Resource,owners:Option<Owners>)->Result<Ticket,String>{
 if epoch==0||x==0||x>64{return Err("bad_ticket".into())}
 Ok(Ticket{arm,f,x,epoch,list,back,rt,owners,submit:None,bad:false,reset:false,done:false,rows:Vec::new(),source_count:None,transform:Default::default(),edge:None})
}
pub(super) fn issued(mut t:Ticket){if let Ok(mut b)=BOOK.lock() && b.arm==t.arm{
 if t.owners.as_ref().is_none_or(|o|!o.current()){t.bad=true}
 tracing::info!(target:"victory_gpu::native_taa",frame=t.f,groups=t.x,epoch=t.epoch,identity=t.owners.is_some(),list=t.list.as_raw()as usize,"NTOBJECT_ISSUE private mesh recorded; not yet a completed object");
 b.tickets.push(t);LIVE.store(true,std::sync::atomic::Ordering::Release)}}
pub(crate) fn reset(list:&HostList){if !LIVE.load(Acquire){return}
if let Ok(mut b)=BOOK.lock(){if b.seal.is_none(){b.cut.reset(list.list.as_raw()as usize)}for t in b.tickets.iter_mut().filter(|t|t.list.as_raw()==list.list.as_raw()){
 if t.submit.is_none(){t.bad=true}t.reset=true;}}}
pub(crate) fn touch(heap:usize,start:u32,n:u32){if !LIVE.load(Acquire){return}
 if let Ok(mut b)=BOOK.lock(){for t in b.tickets.iter_mut().filter(|t|!t.bad&&!t.done){
 if t.owners.as_ref().is_some_and(|o|o.heap==heap && o.indices.iter().any(|&i|i.checked_sub(start).is_some_and(|z|z<n)))
   && t.submit.as_ref().is_none_or(|(_,v,h)|{let d=unsafe{h.GetCompletedValue()};d==u64::MAX||d<*v}){t.bad=true}}}}
pub(crate) fn queue(fence:&ID3D12Fence,q:usize,value:u64,lists:&[Option<ID3D12CommandList>]){
 if !LIVE.load(Acquire){return}let Ok(mut b)=BOOK.lock()else{return};let mut changed=false;
 if b.seal.is_none(){for list in lists.iter().flatten(){b.cut.sent(list.as_raw()as usize,q,value)}b.cut.front(q,value);}
 for t in &mut b.tickets{
  if !t.reset{let n=lists.iter().flatten().filter(|l|l.as_raw()==t.list.as_raw()).take(2).count();
   if n!=0{if n!=1||t.submit.is_some()||q==0||value==0||unsafe{fence.GetCompletedValue()}>=value
     || t.owners.as_ref().is_none_or(|o|!o.current()){t.bad=true}else{t.submit=Some((q,value,fence.clone()))}}}
  if t.done||t.bad{continue}let Some((queue,goal,h))=&t.submit else{continue};let complete=unsafe{h.GetCompletedValue()};
  if complete==u64::MAX{t.bad=true;continue}
  if complete<*goal{continue}
  let n=source::header()+t.x as usize*128*source::stride();let region=D3D12_RANGE{Begin:0,End:n};let mut ptr=std::ptr::null_mut();
  if unsafe{t.back.Map(0,Some(&region),Some(&mut ptr))}.is_err()||ptr.is_null(){t.bad=true;continue}
  let bytes=unsafe{std::slice::from_raw_parts(ptr.cast::<u8>(),n)};
  let (header,bytes)=bytes.split_at(source::header());if source::on(){t.transform=source::transform(header);}
  if let Some(o)=&t.owners && let Some(sh)=o.inst_writer.as_ref().and_then(std::sync::Weak::upgrade) && sh.buffer==o.ranges[1].r{
   crate::instance_writer::transfer::complete(t.f,t.epoch,t.list.as_raw()as usize,&sh,o.ranges[1].off,
       (*queue,*goal,complete),[t.transform.current.as_ref(),t.transform.previous.as_ref()]);
  }
  let raw_prims=bytes.chunks_exact(source::stride()).filter(|v|v[44..48]==1u32.to_le_bytes()&&v[32..36]!=v[36..40]&&v[36..40]!=v[40..44]&&v[32..36]!=v[40..44]).count();
  if let Some(s)=&t.owners{let ranges=std::array::from_fn(|i|s.ranges[i].key());if source::on(){if let Some(rows)=source::geometry(bytes,t.x,ranges){t.rows=rows;t.source_count=source::scan(bytes,t.x,ranges,|_|{});}}else{t.rows=geom::parse(bytes,t.x,ranges).unwrap_or_default()}}
  unsafe{t.back.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}))};t.done=true;changed=true;
  tracing::info!(target:"victory_gpu::native_taa",frame=t.f,groups=t.x,epoch=t.epoch,queue=*queue,fence=*goal,completed=complete,list=t.list.as_raw()as usize,identity=t.owners.is_some(),
   emitted_non_degenerate=raw_prims,triangles=t.rows.len(),source_scan=?t.source_count,"NTOBJECT_MAP fenced private geometry; no visibility claim");
 }
 // Only a verified, optically joined prefix can close the census. A CPU frame number cannot do so.
 if b.seal.is_some() && b.tickets.iter().all(|t|t.done||t.bad||t.submit.is_none()){LIVE.store(false,std::sync::atomic::Ordering::Release);}
 let completed=b.tickets.iter().filter(|t|t.done).count();

 if changed && b.indexed!=completed {
  let mut index:[Index;2]=Default::default();let mut failed=[false;2];for(ti,t)in b.tickets.iter().enumerate(){let k=(t.f-b.arm)as usize;let m=&mut index[k];
   for(i,tr)in t.rows.iter().enumerate(){let id=(ti,i);m.key.entry(tr.k).and_modify(|p|*p=None).or_insert(Some(id));if k==0{continue}
    let pts=tr.cur.map(|[x,y,z,w]|if w>1e-8 && [x,y,z,w].into_iter().all(f64::is_finite) && x.abs()<=w&&y.abs()<=w&&0.<=z&&z<=w{
     Some((((1.+x/w)*1280./64.)as u32,((1.-y/w)*720./64.)as u32))}else{None});
    let [Some(a),Some(c),Some(d)]=pts else{continue};
    let (x1,x2)=(a.0.min(c.0).min(d.0),a.0.max(c.0).max(d.0));let(y1,y2)=(a.1.min(c.1).min(d.1),a.1.max(c.1).max(d.1));
    if m.refs+(x2-x1+1)as usize*(y2-y1+1)as usize>300_000{failed[k]=true;break}
    for y in y1..=y2{for x in x1..=x2{m.area.entry((x,y)).or_default().push(id);m.refs+=1}}
   }}
  b.index=index;b.indexed=completed;for i in 0..2{b.bad[i]|=failed[i]}
   let matched=b.index[1].key.iter().filter(|(key,v)|v.is_some() && b.index[0].key.get(*key).is_some_and(Option::is_some) &&
      b.cohort.usable([key.root,key.instance,key.index])).count();
   tracing::info!(target:"victory_gpu::native_taa",arm=b.arm,old_unique=b.index[0].key.len(),new_unique=b.index[1].key.len(),matched_unique=matched,"NTOBJECT_PAIR indexed actual topology; not a visible texel");
 }drop(b);if changed{crate::streamline::strict_router::director::bootstrap::collector::object_refresh();}
}
/// This function returns unit; its observations are neither strict controls nor SDK inputs.
#[expect(clippy::too_many_arguments, reason="preserves the collector boundary between separately observed image, depth and camera inputs")]
pub(crate)fn precopy_compare(old:ImageSite,new:ImageSite,xy:[u32;2],sample:(f32,[f32;4]),color:[f64;2],
 holdout:bool,phase:[[f64;2];2],n:usize,selected:impl FnOnce()->(usize,Option<[f32;2]>)){
 if precopy_on()&&let Ok(mut b)=BOOK.lock(){
  precopy::report(&mut b,precopy::Observation{frames:[old,new],xy,sample,color,holdout,phase,n},selected)
 }
}
pub(crate) struct GeometryObservation{pub delta:[f64;2],pub depth:[f64;2],pub trace:[u8;32]}
pub(crate) fn joined(old:ImageSite,now:ImageSite,xy:[u32;2],sample:(f32,&[f32]),mesh_basis:Option<geom::MeshBasis>)->Option<GeometryObservation>{
 if !on()||old.frame.checked_add(1)!=Some(now.frame)||old.queue==0||now.queue!=old.queue||old.fence>=now.fence||old.extent!=now.extent{return None}
 // The legacy geometry ABI has no camera header; use precisely its original comparator.
 let mesh_basis=if source::on(){mesh_basis}else{None};
 let mut b=BOOK.lock().ok()?;if b.arm!=old.frame{return None}
 if b.seal.is_none(){
  let s=b.cut.seal(old.queue,[old.fence,now.fence])?;let recorded=b.cohort.metrics();
  tracing::info!(target:"victory_gpu::native_taa",arm=b.arm,queue=old.queue,old_signal=old.fence,new_signal=now.fence,old_image_list=old.list,new_image_list=now.list,
     submitted=?s.submitted,distinct=?s.known,unknown=?s.unknown,same_fence_ambiguous=?s.same_cut,common=s.overlap,
     usable=s.usable.len(),unscoped=s.blocked,recorded_census=?recorded,recorded_admitted=?b.count,"NTOBJECT_CUT sealed at both completed joined image sites");
  tracing::info!(target:"victory_gpu::native_taa",arm=b.arm,common=?s.sample.exact_common,one_to_one=?s.sample.exact_unique,
    backing=?s.sample.role_backing,start=?s.sample.role_start,range=?s.sample.role_range,next_sample_mask=s.sample.next_mask,
    "NTOBJECT_COMPONENTS physical census; partial matches select future readbacks, never a geometry identity");
  b.seal=Some((old,now,s));
 }
 if source::on(){srcjoin::observe(&mut b,old,now,xy,sample);}
 let (initial,final_,census)=b.seal.as_ref()?;
 if *initial!=old||*final_!=now||census.blocked||census.usable.is_empty()||b.bad!=[false;2]{return None}
 // Ignore unsubmitted/after-cut lists. Pending actual preceding fenced maps can still supply the pair on callback.
 if b.tickets.iter().any(|t|!t.done&&!t.bad&&t.submit.as_ref().is_some_and(|(q,v,_)|*q==old.queue&&*v<if t.f==old.frame{old.fence}else{now.fence})){return None}
 if b.indexed!=b.tickets.iter().filter(|t|t.done).count(){return None}
 let valid=|t:&Ticket,s:ImageSite|!t.bad&&t.done&&t.f==s.frame && t.rt.as_raw()as usize==s.velocity && t.submit.as_ref().is_some_and(|(q,v,_)|*q==s.queue && *v<s.fence);
 let mut hit=None;
 for &(ti,ri) in b.index[1].area.get(&(xy[0]/64,xy[1]/64))?{let t=&b.tickets[ti];let c=&t.rows[ri];
  let id=[c.k.root,c.k.instance,c.k.index];if !census.usable.contains(&id)||b.abstain.contains(&id){continue}
  if !valid(t,now)||b.index[1].key.get(&c.k)!=Some(&Some((ti,ri))){continue}
  let Some(Some((ui,pi)))=b.index[0].key.get(&c.k)else{continue};let u=&b.tickets[*ui];let p=&u.rows[*pi];if !valid(u,old){continue}
  // Both tickets are uniquely indexed, completed, in the sealed image pair and for this velocity RT.
  // A missing or contradictory camera for an asserted basis is not an invitation to use zero.
  let shift=geom::phase_for_tickets(source::on(),u.transform.camera_lattice,t.transform.camera_lattice,now.extent,mesh_basis)?;
  let Some((delta,depth))=geom::delta_in_basis(c.cur,c.other,p.cur,xy,now.extent,shift)else{continue};if hit.is_some(){return None}
  let mut h=blake3::Hasher::new();h.update(b"mangrove/independent-submitted-object/v1");
  if let Some((old_hash,embedded_hash,offset))=mesh_basis{
   h.update(b"/same-raster/v1");h.update(&old_hash);h.update(&embedded_hash);
   for v in now.extent{h.update(&v.to_le_bytes());}
   for v in offset.into_iter().chain(c.other.into_iter().flatten()){h.update(&v.to_bits().to_le_bytes());}
  }
  for (site,t) in [(old,u),(now,t)]{let(q,goal,_)=t.submit.as_ref()?;
   for x in [site.frame,site.token,site.seq,site.fence,site.queue as u64,site.list as u64,site.velocity as u64,t.epoch,t.list.as_raw()as u64,*q as u64,*goal]{h.update(&x.to_le_bytes());}}
  for (r,o,n)in[c.k.root,c.k.index,c.k.instance]{for w in [r as u64,o,n]{h.update(&w.to_le_bytes());}}
  for (s,a)in c.k.vertices{h.update(&s.to_le_bytes());h.update(&a.to_le_bytes());}h.update(&c.k.selector.to_le_bytes());
  for z in c.cur.into_iter().chain(p.cur).flatten(){h.update(&z.to_bits().to_le_bytes());}
  hit=Some(GeometryObservation{delta,depth,trace:*h.finalize().as_bytes()});
 }
 hit
}
