use std::sync::{Arc,Weak,Mutex,LazyLock,OnceLock,atomic::{AtomicBool,AtomicU64,Ordering::*}};
use std::time::{Duration,Instant};
use crate::shadow::Shadow;
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
#[path="instance_transfer.rs"]pub(crate) mod transfer;
#[path="instance_bounds.rs"]pub(crate) mod bounds;
static ACTIVE:AtomicBool=AtomicBool::new(false);static ORDER:AtomicU64=AtomicU64::new(1);
pub(crate) fn on()->bool{static E:OnceLock<bool>=OnceLock::new();*E.get_or_init(||std::env::var("VICTORY_NATIVE_INSTANCE_WRITER").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_NATIVE_INSTANCE_WRITER", "0", "The instance upload writer watched on its authenticated draw view (1; off: none)");
struct Watch{since:u64,side:usize,off:usize,native:usize,title:usize,mapped:usize,shadow:Weak<Shadow>,id:u64,kind:&'static str}
#[derive(Default)]struct Book{arm:u64,deadline:Option<Instant>,w:Vec<Watch>,events:usize,omitted:u64}
static BOOK:LazyLock<Mutex<Book>>=LazyLock::new(Default::default);
#[expect(clippy::too_many_arguments, reason="the transfer watcher authenticates the draw slot, recording and tracked byte range separately")]
pub(crate) fn watch(arm:u64,frame:u64,epoch:u64,list:usize,slot:u32,sh:&Arc<Shadow>,off:u64,n:u64)->bool{
 if !on()||n<124||frame.checked_sub(arm).is_none_or(|x|x>1){return false}
 let Some((title,mapped,kind))=sh.instance_addresses(off)else{return false};let Ok(off)=usize::try_from(off)else{return false};
 let side=(frame-arm)as usize;let Ok(mut b)=BOOK.lock()else{return false};
 if arm<b.arm{return false}
 if arm>b.arm{if b.arm!=0{tracing::info!(target:"victory_gpu::native_taa",arm=b.arm,watches=b.w.len(),observed=b.events,omitted=b.omitted,"NTINST_END bounded observer, not complete")};*b=Book{arm,deadline:Some(Instant::now()+Duration::from_secs(18)),..Book::default()};ACTIVE.store(true,Release)}
 if b.w.iter().any(|w|w.side==side&&w.id==sh.id()&&w.off==off)||b.w.iter().filter(|w|w.side==side).count()>=8{return false}
 let native=sh.buffer.as_raw()as usize;let id=sh.id();let obs=ORDER.fetch_add(1,AcqRel);
 tracing::info!(target:"victory_gpu::native_taa",arm,frame,epoch,list,slot,native,shadow=id,off,n,kind,obs,"NTINST_ARM authenticated instance view; no write history before registration");
 transfer::register(arm,frame,epoch,list,sh,off,(title,mapped,kind));
 b.w.push(Watch{since:obs,side,off,native,title,mapped,kind,shadow:Arc::downgrade(sh),id});true
}
pub(crate) fn begin()->u64{if !ACTIVE.load(Acquire){return 0}ORDER.fetch_add(1,AcqRel)}
#[derive(Clone,Copy)]enum Address{Cpu(usize),Card(usize,usize)}
fn matched(w:&Watch,a:Address,n:usize)->(u128,u128){
 match a{Address::Cpu(x)=>(bounds::lanes(w.title,x,n),bounds::lanes(w.mapped,x,n)),Address::Card(r,x)if w.native==r=>(bounds::lanes(w.off,x,n),0),_=>(0,0)}
}
fn event(start:u64,[dst,src]:[Address;2],n:usize,ok:bool,site:&'static str,line:u32,list:usize){
 if start==0||n==0{return}let Ok(mut b)=BOOK.lock()else{return};
 if b.deadline.is_none_or(|t|Instant::now()>t){if ACTIVE.swap(false,AcqRel){tracing::info!(target:"victory_gpu::native_taa",arm=b.arm,watches=b.w.len(),observed=b.events,omitted=b.omitted,"NTINST_END expired bounded observer")};return}
 let done=ORDER.fetch_add(1,AcqRel);let mut ids=[0u64;16];let mut src_range=[0usize;16];let mut src_side=[0usize;16];let mut src_masks=[(0u128,0u128);16];let mut inputs=0;
 for w in &b.w{if w.since>=start||w.shadow.upgrade().is_none(){continue}let m=matched(w,src,n);if m!=(0,0){ids[inputs]=w.id;src_range[inputs]=w.off;src_side[inputs]=w.side;src_masks[inputs]=m;inputs+=1;}}
 for j in 0..b.w.len(){let w=&b.w[j];if w.since>=start{continue}let Some(_hold)=w.shadow.upgrade()else{continue};let(a,c)=matched(w,dst,n);if a==0&&c==0{continue}
 if b.events>=128{b.omitted+=1;continue}
 // Every physical byte mask is relative to the authenticated draw view. Source matches are observational
 // intersections within the *same transfer*, not a claim that all copied bytes came from the same object.
 let primary=format!("{a:032x}");let map=format!("{c:032x}");let matches:Vec<_>=(0..inputs).map(|i|(ids[i],src_range[i],src_side[i],format!("{:032x}",src_masks[i].0),format!("{:032x}",src_masks[i].1))).collect();
 let (dst_origin,src_origin,source_resource)=match (dst,src){(Address::Cpu(dx),Address::Cpu(sx))=>(dx,sx,0),(Address::Card(_,dx),Address::Card(sr,sx))=>(dx,sx,sr),_=>continue};
 // Relative location of the actual op start; only these intersecting operations are ever logged.
 let (dprimary,dmapped)=match dst{Address::Cpu(_)=>(dst_origin as i128-w.title as i128,dst_origin as i128-w.mapped as i128),Address::Card(_,_)=>((dst_origin as i128)-(w.off as i128),0)};
 tracing::info!(target:"victory_gpu::native_taa",source_resource,src_origin,op_dst_delta_primary=%dprimary,op_dst_delta_mapped=%dmapped,arm=b.arm,side=w.side,shadow=w.id,native=w.native,off=w.off,kind=w.kind,start,done,n,ok,site,line,list,primary=%primary,mapped=%map,overlapping_source_watches=?matches,"NTINST_WRITE bounded event; CPU completion or GPU recording only");
 b.events+=1;}
}
pub(crate) fn cpu(start:u64,dst:usize,src:usize,n:usize,ok:bool,site:&'static str,line:u32){event(start,[Address::Cpu(dst),Address::Cpu(src)],n,ok,site,line,0)}
pub(crate) fn gpu(dst:&ID3D12Resource,da:u64,src:&ID3D12Resource,sa:u64,n:u64,list:usize,site:&'static str){
 let start=begin();if start==0{return}let(Ok(da),Ok(sa),Ok(n))=(da.try_into(),sa.try_into(),n.try_into())else{return};
 event(start,[Address::Card(dst.as_raw()as usize,da),Address::Card(src.as_raw()as usize,sa)],n,true,site,0,list)
}
