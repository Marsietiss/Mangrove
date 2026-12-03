use super::*;
use crate::streamline::strict_router::director::bootstrap::collector::subgrid;
pub(crate) fn on()->bool{static ON:std::sync::OnceLock<bool>=std::sync::OnceLock::new();*ON.get_or_init(||std::env::var("VICTORY_NATIVE_SELECTED_TAP").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_NATIVE_SELECTED_TAP", "0", "The selected output tapped into a private readback (1; off: none)");
const LEN:usize=subgrid::STRIDE*subgrid::TILES;
#[derive(Default)]struct Life{signal:Option<(ID3D12Fence,u64)>,first:Option<bool>,invalid:bool}
type Watched=(Weak<AtomicBool>,Weak<Mutex<Life>>);
static WATCHED:LazyLock<Mutex<Vec<Watched>>>=LazyLock::new(Default::default);
static ENABLED:AtomicBool=AtomicBool::new(false);
pub(crate)fn before_revoke(f:&Arc<AtomicBool>){
 if !ENABLED.load(Acquire){return}
 let Ok(mut w)=WATCHED.lock()else{return};w.retain(|(flag,row)|{
 let(Some(k),Some(s))=(flag.upgrade(),row.upgrade())else{return false};
 if Arc::ptr_eq(&k,f){if let Ok(mut l)=s.lock()&& l.first.is_none(){
  l.first=Some(!l.invalid && f.load(Acquire) && l.signal.as_ref().is_some_and(|(q,goal)|{
    let done=unsafe{q.GetCompletedValue()};done!=u64::MAX&&*goal!=0&&done>=*goal
  }));
 }false}else{true}});ENABLED.store(!w.is_empty(),Release)
}
#[derive(Clone)]pub(crate) struct Capture{life:Arc<Mutex<Life>>,back:ID3D12Resource,guard:Arc<AtomicBool>,centers:[[u32;2];48],pub frame:u64,pub bind:u64}
fn buf(d:&ID3D12Device,len:usize,ty:D3D12_HEAP_TYPE,state:D3D12_RESOURCE_STATES)->Result<ID3D12Resource,String>{
 let desc=D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_BUFFER,Width:len as u64,Height:1,DepthOrArraySize:1,MipLevels:1,SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Layout:D3D12_TEXTURE_LAYOUT_ROW_MAJOR,..Default::default()};
 let heap=D3D12_HEAP_PROPERTIES{Type:ty,CreationNodeMask:1,VisibleNodeMask:1,..Default::default()};let mut r=None;
 unsafe{d.CreateCommittedResource(&heap,D3D12_HEAP_FLAG_NONE,&desc,state,None,&mut r)}.map_err(|e|e.to_string())?;r.ok_or("missing new buffer".into())
}
fn footprint(r:&ID3D12Resource,off:usize)->D3D12_TEXTURE_COPY_LOCATION{
 D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::ManuallyDrop::new(Some(r.clone())),Type:D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{PlacedFootprint:D3D12_PLACED_SUBRESOURCE_FOOTPRINT{Offset:off as u64,Footprint:D3D12_SUBRESOURCE_FOOTPRINT{Format:DXGI_FORMAT_R32G32_FLOAT,Width:11,Height:11,Depth:1,RowPitch:256}}}}
}
fn texture(r:&ID3D12Resource)->D3D12_TEXTURE_COPY_LOCATION{D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::ManuallyDrop::new(Some(r.clone())),Type:D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{SubresourceIndex:0}}}
#[cfg(test)]
#[test]fn r14v_tap_source_requires_integral_local_address_from_actual_store(){
 let p=[16,25];for q in [[16.,25.],[15.,26.],[17.,24.]]{assert!(decode(p,q.map(f32::to_bits)).is_some())}
 for q in [[18.,25.],[16.5,25.],[f32::NAN,25.],[-1.,-1.],[16.,f32::INFINITY]]{assert!(decode(p,q.map(f32::to_bits)).is_none())}
}
fn decode(xy:[u32;2],words:[u32;2])->Option<[u32;2]>{let a=words.map(f32::from_bits);
 if a.iter().zip([2560.,1440.]).any(|(x,max)|!x.is_finite()||*x<0.||*x>=max||x.fract()!=0.){return None}
 let p=a.map(|x|x as u32);(p[0].abs_diff(xy[0])<=1&&p[1].abs_diff(xy[1])<=1).then_some(p)
}
impl Capture{
 pub(crate) fn sent(&self,q:&ID3D12Fence,value:u64){
  if let Ok(mut l)=self.life.lock(){if l.signal.is_some()||!self.guard.load(Acquire)||l.first.is_some()||value==0||value==u64::MAX{l.invalid=true}
  else{l.signal=Some((q.clone(),value))}}
 }
 fn valid(&self)->bool{
 let Ok(l)=self.life.lock()else{return false};
 !l.invalid && l.signal.as_ref().is_some_and(|(f,v)|{let d=unsafe{f.GetCompletedValue()};d>=*v&&d!=u64::MAX})
  && match l.first{Some(v)=>v,None=>self.guard.load(Acquire)}
 }
 // Caller reaches here only from the actual observer's accepted same-list queue fence.
 pub(crate)fn read(&self,frame:u64,bind:u64)->Option<Vec<([u32;2],[u32;2])>>{
  if self.frame!=frame||self.bind!=bind||!self.valid(){return None}
  let mut ptr=std::ptr::null_mut();unsafe{self.back.Map(0,Some(&D3D12_RANGE{Begin:0,End:LEN}),Some(&mut ptr))}.ok()?;
  let result=(||{if ptr.is_null(){return None}let b=unsafe{std::slice::from_raw_parts(ptr.cast::<u8>(),LEN)};
  let mut rows=Vec::new();for (t,&c) in self.centers.iter().enumerate(){for k in 0..9{let xy=subgrid::texel(c,k)?;if let Some(v)=decode(xy,subgrid::read_bits(b,t,k)?){rows.push((xy,v));}}}Some(rows)})();
  unsafe{self.back.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}))};if !self.valid(){return None}result
 }
}
// The selected-value plan already owns the single-use typed source publications.
// A companion reserves ONLY a new destination, never rebuilds or consumes that capture again.
fn occupied(inputs:&[(u32,usize)],primary:u32,twin:u32)->Option<std::collections::BTreeSet<u32>>{
 let mut ids=std::collections::BTreeSet::new();for &i in inputs.iter().map(|p|&p.0).chain(std::iter::once(&primary)){
  if !ids.insert(i){return None}
  if twin!=0&&!ids.insert(i.checked_add(twin)?){return None}
 }Some(ids)
}
fn guarded_slots(used:&std::collections::BTreeSet<u32>,dst:u32,twin:u32)->Option<Vec<u32>>{
 let mut out=used.clone();if !out.insert(dst){return None}
 if twin!=0&&!out.insert(dst.checked_add(twin)?){return None}Some(out.into_iter().collect())
}
pub(super)struct Destination{image:ID3D12Resource,slot:u32,guard:Arc<AtomicBool>}
fn spare(slab:&mut Option<(usize,u32,u32)>,heap:usize)->Option<u32>{
 let (hp,next,remaining)=slab.as_mut()?;
 if *hp!=heap||*remaining==0{return None}let slot=*next;*next=slot.checked_add(1)?;*remaining-=1;Some(slot)
}
pub(super)fn reserve(s:&mut State,l:&HostList,k:Key,main:&PreparedAux)->Result<Destination,String>{
 s.validate_aux_plan(l,k,main)?;
 let host=crate::host::host().ok_or("tap: no device")?;
 let desc=unsafe{main.selected_image.GetDesc()};
 if desc.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D||desc.Width!=2560||desc.Height!=1440||desc.Format!=DXGI_FORMAT_R32G32_FLOAT||desc.MipLevels!=1||desc.SampleDesc.Count!=1||!desc.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS){return Err("tap: main output contract changed".into())}
 let heap=D3D12_HEAP_PROPERTIES{Type:D3D12_HEAP_TYPE_DEFAULT,CreationNodeMask:1,VisibleNodeMask:1,..Default::default()};
 let mut im=None;unsafe{host.device.CreateCommittedResource(&heap,D3D12_HEAP_FLAG_NONE,&desc,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,None,&mut im)}.map_err(|e|format!("tap: private texture {e}"))?;
 let image:ID3D12Resource=im.ok_or("tap: null private allocation")?;
 if image==main.selected_image||image==main.main||main.resources.contains(&image){return Err("tap: destination aliases a source".into())}
 let Some(Root::Table(base))=s.roots_ref(true).get(1)else{return Err("tap: root table missing".into())};
 let g=s.heap_of(*base).ok_or("tap: heap missing")?;let h=g.native_trace_host_if_made().ok_or("tap: no physical heap")?;
 if std::ptr::from_ref(g) as usize!=main.registered||h.heap!=main.heap||g.samplers(){return Err("tap: different bound heap".into())}
 let twin=victory_shader::emit::raw_views();let used=occupied(&main.sites,main.selected_slot,twin).ok_or("tap: conflicting input slots")?;
 let slot=if let Some(slot)=spare(&mut s.dynamic_slab,main.registered){slot}else{
  let slot=h.dynamic(1).ok_or("tap: no independent owned slot")?;s.dynamic.push((main.registered,slot,1));slot
 };
 let ids=guarded_slots(&used,slot,twin).ok_or("tap: overlapping private output")?;
 if !s.dynamic.iter().any(|&(hp,b,n)|hp==main.registered&&slot.checked_sub(b).is_some_and(|j|j<n))||!h.publish_selected_motion(host,slot,&image){return Err("tap: dedicated output not published".into())}
 let guard=Arc::new(AtomicBool::new(true));{
 let mut w=WATCH.lock().map_err(|_|"tap: poisoned descriptor watch")?;w.retain(|r|r.2.strong_count()>0);
 if w.len().checked_add(ids.len()).is_none_or(|v|v>4096){return Err("tap: descriptor watch full".into())}
 for i in ids{w.push((main.heap.as_raw() as usize,i,Arc::downgrade(&guard)))}ACTIVE.store(true,Release);
 }
 s.validate_aux_plan(l,k,main)?;
 Ok(Destination{image,slot,guard})
}
#[test]#[cfg(test)]fn r14z_borrowed_plan_companion_must_not_republish_over_ordinary_raw_or_primary_slots(){
 let mut slab=Some((7,8,2));assert_eq!(spare(&mut slab,8),None);assert_eq!(spare(&mut slab,7),Some(8));assert_eq!(spare(&mut slab,7),Some(9));assert_eq!(spare(&mut slab,7),None);
 let mut exhausted=Some((7,u32::MAX,1));assert_eq!(spare(&mut exhausted,7),None);assert_eq!(exhausted,Some((7,u32::MAX,1)));
 let s=occupied(&[(10,0),(11,1)],12,100).unwrap();assert_eq!(guarded_slots(&s,13,100).unwrap(),vec![10,11,12,13,110,111,112,113]);
 for i in [10,11,12,110,111,112,u32::MAX]{assert!(guarded_slots(&s,i,100).is_none());}
 assert!(occupied(&[(0,0),(100,1)],42,100).is_none());assert!(occupied(&[(3,0)],3,0).is_none());
}
pub(super) fn record(s:&State,l:&HostList,p:&HostPipeline,k:Key,groups:[u32;3],main:&PreparedAux,dest:Destination)->Result<Capture,String>{
 let gp=subgrid::grid::active([2560,1440]).ok_or("bad grid")?;
 let centers=std::array::from_fn(|i|gp.at(i).unwrap_or([0,0]));if centers.iter().any(|v|v[0]<5||v[0]>=2555||v[1]<5||v[1]>=1435){return Err("invalid centers".into())}
 // A second, separately guarded list-owned output. Never alter original motion output or bind as SDK motion.
 if groups!=main.groups||p.pso!=main.native||p.root!=main.root{return Err("tap: wrong primary plan".into())}

 let (pso,digest)=crate::streamline::strict_router::director::bootstrap::tap_for_issue(p)?;
 let dev=&crate::host::host().ok_or("no host")?.device;let seed=buf(dev,subgrid::STRIDE,D3D12_HEAP_TYPE_UPLOAD,D3D12_RESOURCE_STATE_GENERIC_READ)?;
 let back=buf(dev,LEN,D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_STATE_COPY_DEST)?;
 let mut ptr=std::ptr::null_mut();unsafe{seed.Map(0,Some(&D3D12_RANGE{Begin:0,End:0}),Some(&mut ptr))}.map_err(|e|e.to_string())?;
 if ptr.is_null(){unsafe{seed.Unmap(0,None)};return Err("null poison upload".into())}
 unsafe{std::ptr::write_bytes(ptr.cast::<u8>(),0xff,subgrid::STRIDE);seed.Unmap(0,None)}
 s.validate_aux_plan(l,k,main)?;
 let current=crate::descriptor::with_heap(main.registered,|g|g.native_trace_host_if_made().is_some_and(|h|h.heap==main.heap&&h.finish_retained(dest.slot,true).as_ref()==Some(&dest.image))).unwrap_or(false);
 if !current||!dest.guard.load(Acquire){return Err("tap: own publication changed".into())}
 for r in &main.resources{l.keep(r)}l.keep(&main.root);l.keep(&main.native);l.keep(&main.heap);l.keep(&dest.image);l.keep(&pso);l.keep(&back);l.keep(&seed);
 let life=Arc::new(Mutex::new(Life::default()));{
 let mut w=WATCHED.lock().map_err(|_|"tap: watch poisoned")?;w.retain(|(f,r)|f.strong_count()!=0&&r.strong_count()!=0);
 if w.len()>=16 || !dest.guard.load(Acquire){return Err("tap: no descriptor guard slot".into())}
 w.push((Arc::downgrade(&dest.guard),Arc::downgrade(&life)));ENABLED.store(true,Release);
 }
 let tr=crate::host::transition;let sr=&dest.image;
 unsafe{let mut tx=texture(sr);let mut all=footprint(&seed,0);
 l.list.ResourceBarrier(&[tr(sr,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_DEST)]);
 // Positive writes only: NaN poison every measured footprint before this draw, not merely on heap creation.
 for &[x,y] in &centers{l.list.CopyTextureRegion(&tx,x-5,y-5,0,&all,None)}
 l.list.ResourceBarrier(&[tr(sr,D3D12_RESOURCE_STATE_COPY_DEST,D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
 l.list.SetPipelineState(&pso);l.list.SetComputeRoot32BitConstant(0,dest.slot,6);l.list.Dispatch(groups[0],groups[1],1);
 l.list.SetComputeRoot32BitConstant(0,main.restore_word,6);l.list.SetPipelineState(&main.native);
 l.list.ResourceBarrier(&[tr(sr,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
 for (i,&[x,y])in centers.iter().enumerate(){let mut dst=footprint(&back,i*subgrid::STRIDE);let area=D3D12_BOX{left:x-5,top:y-5,front:0,right:x+6,bottom:y+6,back:1};l.list.CopyTextureRegion(&dst,0,0,0,&tx,Some(&area));std::mem::ManuallyDrop::drop(&mut dst.pResource)}
 std::mem::ManuallyDrop::drop(&mut tx.pResource);std::mem::ManuallyDrop::drop(&mut all.pResource);}
 tracing::info!(target:"victory_gpu::native_taa",frame=k.frame,bind=main.bind_id,?digest,"NTTAP_RECORD submitted status unknown; private companion only");
 Ok(Capture{life,frame:k.frame,bind:main.bind_id,back,guard:dest.guard,centers})
}
#[cfg(test)]
#[test]fn r14v_tap_real_warp_poison_and_neighbor_at_nonuniform_site(){
 use windows::Win32::Graphics::{Direct3D::D3D_FEATURE_LEVEL_12_0,Dxgi::{IDXGIAdapter1,DXGI_ADAPTER_FLAG_SOFTWARE}};
 unsafe{
 let a=crate::host::warp_adapter().expect("software only");assert_ne!(a.cast::<IDXGIAdapter1>().unwrap().GetDesc1().unwrap().Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32,0);
 let mut d=None;D3D12CreateDevice(&a,D3D_FEATURE_LEVEL_12_0,&mut d).unwrap();let d:ID3D12Device=d.unwrap();
 let q:ID3D12CommandQueue=d.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC{Type:D3D12_COMMAND_LIST_TYPE_DIRECT,..Default::default()}).unwrap();
 let alloc:ID3D12CommandAllocator=d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
 let l:ID3D12GraphicsCommandList=d.CreateCommandList(0,D3D12_COMMAND_LIST_TYPE_DIRECT,&alloc,None).unwrap();
 let f:ID3D12Fence=d.CreateFence(0,D3D12_FENCE_FLAG_NONE).unwrap();
 let gp=subgrid::grid::Grid::new([2560,1440],Some("576,240,1184,832")).unwrap();let centers=std::array::from_fn(|i|gp.at(i).unwrap());
 let poison=buf(&d,subgrid::STRIDE,D3D12_HEAP_TYPE_UPLOAD,D3D12_RESOURCE_STATE_GENERIC_READ).unwrap();
 let one=buf(&d,subgrid::STRIDE,D3D12_HEAP_TYPE_UPLOAD,D3D12_RESOURCE_STATE_GENERIC_READ).unwrap();
 let back=buf(&d,LEN,D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_STATE_COPY_DEST).unwrap();let p=centers[11];let want=[p[0]-1,p[1]+1];
 for (r,w) in [(&poison,None),(&one,Some(want))]{let mut v=std::ptr::null_mut();r.Map(0,None,Some(&mut v)).unwrap();assert!(!v.is_null());std::ptr::write_bytes(v.cast::<u8>(),0xff,subgrid::STRIDE);if let Some(w)=w{let offset=5*256+5*8;for i in 0..2{v.cast::<u8>().add(offset+i*4).cast::<f32>().write_unaligned(w[i]as f32);}}r.Unmap(0,None);}
 let desc=D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_TEXTURE2D,Width:2560,Height:1440,DepthOrArraySize:1,MipLevels:1,Format:DXGI_FORMAT_R32G32_FLOAT,SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},..Default::default()};
 let mut im=None;d.CreateCommittedResource(&D3D12_HEAP_PROPERTIES{Type:D3D12_HEAP_TYPE_DEFAULT,CreationNodeMask:1,VisibleNodeMask:1,..Default::default()},D3D12_HEAP_FLAG_NONE,&desc,D3D12_RESOURCE_STATE_COPY_DEST,None,&mut im).unwrap();let im:ID3D12Resource=im.unwrap();let mut tx=texture(&im);
 for (i,&[x,y]) in centers.iter().enumerate(){let mut fp=footprint(if i==11{&one}else{&poison},0);l.CopyTextureRegion(&tx,x-5,y-5,0,&fp,None);std::mem::ManuallyDrop::drop(&mut fp.pResource)}
 l.ResourceBarrier(&[crate::host::transition(&im,D3D12_RESOURCE_STATE_COPY_DEST,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
 for (i,&[x,y])in centers.iter().enumerate(){let mut fp=footprint(&back,i*subgrid::STRIDE);l.CopyTextureRegion(&fp,0,0,0,&tx,Some(&D3D12_BOX{left:x-5,top:y-5,front:0,right:x+6,bottom:y+6,back:1}));std::mem::ManuallyDrop::drop(&mut fp.pResource)}std::mem::ManuallyDrop::drop(&mut tx.pResource);
 l.Close().unwrap();q.ExecuteCommandLists(&[Some(l.cast().unwrap())]);q.Signal(&f,1).unwrap();f.SetEventOnCompletion(1,windows::Win32::Foundation::HANDLE::default()).unwrap();assert_eq!(f.GetCompletedValue(),1);
 let c=Capture{life:Default::default(),back,guard:Arc::new(AtomicBool::new(true)),centers,frame:12,bind:55};assert!(c.read(12,55).is_none());c.sent(&f,1);assert_eq!(c.read(12,55),Some(vec![(p,want)]));assert!(c.read(13,55).is_none());c.guard.store(false,Release);assert!(c.read(12,55).is_none());
 // Exercise first retirement, both before and after the actual signal. A later completing fence may not rescue early recycling.
 for (goal,ok) in [(1,true),(2,false)]{let v=Capture{back:c.back.clone(),life:Default::default(),guard:Arc::new(AtomicBool::new(true)),centers,frame:12,bind:55};
 v.sent(&f,goal);WATCHED.lock().unwrap().push((Arc::downgrade(&v.guard),Arc::downgrade(&v.life)));ENABLED.store(true,Release);
 before_revoke(&v.guard);v.guard.store(false,Release);if !ok{q.Signal(&f,goal).unwrap();f.SetEventOnCompletion(goal,windows::Win32::Foundation::HANDLE::default()).unwrap();}
 assert_eq!(v.read(12,55).is_some(),ok);v.sent(&f,goal);assert!(v.read(12,55).is_none());}
 println!("WARP: all 432 sites read, 431 poisoned and exactly one correctly located neighbor; wrong frame or revoked binding refused");
 }
}
