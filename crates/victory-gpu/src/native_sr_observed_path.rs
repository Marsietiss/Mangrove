//! A path key observed at the real native bind AND its accepted present.
//! Not evidence of no cut, world identity, lens, exposure, or an SDK call.
use super::{cam,HostPipeline};
use cam::calibration::{FieldContract,Path,Site};
use std::sync::{OnceLock,Mutex};
use windows::{core::{Interface,IUnknown},Win32::Graphics::{Direct3D12::*,Dxgi::*}};
type Digest=[u8;32];
fn hash(domain:&str,fields:&[&[u8]])->Digest {
    let mut h=blake3::Hasher::new_derive_key(domain);
    for b in fields{h.update(&(b.len() as u64).to_le_bytes());h.update(b);}
    *h.finalize().as_bytes()
}
fn settings()->Option<[u8;2]>{
    let m=crate::streamline::dlss_live();
    let proxy=crate::streamline::framegen_live();
    if (proxy && !crate::streamline::series_x_fg_ready()) || m==crate::streamline::plan::LiveMode::Off{return None}
    // Interpolation mode changes occur at Present. The stable proxy, not
    // its live frame multiplication, is part of this SR rendering path.
    Some([m.encode(),u8::from(proxy)])
}
struct Machine{device:ID3D12Device,adapter:Digest,binary:Digest}
fn machine()->Option<&'static Machine>{
    static M:OnceLock<Machine>=OnceLock::new();
    if let Some(m)=M.get(){return Some(m)}
    let h=crate::host::host()?;let driver=h.driver();if driver==0{return None}
    let luid=unsafe{h.device.GetAdapterLuid()};
    let a=unsafe{CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?
        .EnumAdapterByLuid::<IDXGIAdapter1>(luid).ok()?.GetDesc1().ok()?};
    if a.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 !=0 || a.VendorId!=0x10de || a.DeviceId==0{return None}
    let adapter=hash("Mangrove physical GPU and driver v1",&[&a.VendorId.to_le_bytes(),&a.DeviceId.to_le_bytes(),
        &a.SubSysId.to_le_bytes(),&a.Revision.to_le_bytes(),&luid.LowPart.to_le_bytes(),
        &luid.HighPart.to_le_bytes(),&driver.to_le_bytes()]);
    let binary=*blake3::hash(&std::fs::read(std::env::current_exe().ok()?).ok()?).as_bytes();
    let _=M.set(Machine{device:h.device.clone(),adapter,binary});M.get()
}
#[derive(Clone,Copy)]pub(super) struct Recorded{site:Site,adapter:Digest,renderer:Digest,variant:Digest,modes:[u8;2]}
pub(super) fn record(p:&HostPipeline,site:Site)->Option<Recorded>{
    if super::bootstrap::known_aux(p)?!=site.taa || site.extent!=[2560,1440] || site.view_fmt!=34 || site.storage_fmt!=34{return None}
    let m=machine()?;let modes=settings()?;
    let mut dev:Option<ID3D12Device>=None;unsafe{p.pso.GetDevice(&mut dev).ok()?};
    if dev.as_ref()?.cast::<IUnknown>().ok()?!=m.device.cast::<IUnknown>().ok()?{return None}
    // Reuse only while both genuine pipeline interfaces are retained. The helper
    // factory also verifies the signed field writer, full native image and root ABI.
    static VARIANT:Mutex<Option<(ID3D12PipelineState,ID3D12RootSignature,Digest)>>=Mutex::new(None);
    let mut g=VARIANT.lock().ok()?;
    let v=if let Some((_,_,v))=g.as_ref().filter(|(s,r,_)|s==&p.pso && r==&p.root){*v}else{
        let [s]=p.stages.as_slice()else{return None};let native=&s.translated().host;
        let aux=s.translated().native_sr_aux.as_ref()?.as_ref().ok()?;
        if aux.container_blake3!=site.taa{return None}
        static NEXT:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(1);
        let generation=NEXT.fetch_update(std::sync::atomic::Ordering::Relaxed,std::sync::atomic::Ordering::Relaxed,
            |n|n.checked_add(1)).ok()?;
        let v=hash("Mangrove df11 calibrated programs v1",&[&generation.to_le_bytes(),&site.taa,&native.dxil,&aux.shader.dxil,
           &crate::pipeline::host::SELECTED_MOTION_BLAKE3]);
        *g=Some((p.pso.clone(),p.root.clone(),v));v
    };
    Some(Recorded{site,adapter:m.adapter,renderer:hash("Mangrove native reference rendering v1",&[&m.binary,&modes]),variant:v,modes})
}
impl Recorded{
    pub(super) fn path_for_target(self,st:cam::Stamp,swap:&IDXGISwapChain3,base:&ID3D12Resource,q:&ID3D12CommandQueue)->Option<Path>{
        if settings()?!=self.modes || swap.as_raw() as usize as u64!=st.viewport || st.history_epoch==0 || st.sequence==0{return None}
        let m=machine()?;let mut bd:Option<ID3D12Device>=None;let mut qd:Option<ID3D12Device>=None;
        let (b,s)=unsafe{base.GetDevice(&mut bd).ok()?;q.GetDevice(&mut qd).ok()?;(base.GetDesc(),swap.GetDesc1().ok()?)};
        let id=m.device.cast::<IUnknown>().ok()?;
        if bd?.cast::<IUnknown>().ok()?!=id || qd?.cast::<IUnknown>().ok()?!=id || b.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D
            || b.Width!=3840 || b.Height!=2160 || b.DepthOrArraySize!=1 || b.SampleDesc.Count!=1
            || [s.Width,s.Height]!=[3840,2160] || s.SampleDesc.Count!=1{return None}
        let writer=crate::pipeline::host::SELECTED_MOTION_BLAKE3;
        Some(Path{site:self.site,viewport:st.viewport,output:[s.Width,s.Height],renderer:self.renderer,adapter:self.adapter,
            writer,variant:self.variant,field:FieldContract::NativeSelectedPixels{selection_proof:writer},
            semantic:hash("Mangrove selected field and physical presentation formats v1",&[&writer,
                &self.site.view_fmt.to_le_bytes(),&self.site.storage_fmt.to_le_bytes(),&b.Format.0.to_le_bytes(),&s.Format.0.to_le_bytes()])})
    }
}
#[cfg(any(feature="diagnostics",test))]
type Sample=(cam::Stamp,Path,usize);
#[cfg(any(feature="diagnostics",test))]
fn join(old:Option<Sample>,new:Option<Sample>)->Option<Path>{
    let (a,p,q)=old?;let (b,c,k)=new?;
    (q!=0 && q==k && p==c && a.viewport==p.viewport && b.viewport==p.viewport && a.history_epoch!=0 &&
        a.history_epoch==b.history_epoch && a.sequence.checked_add(1)==Some(b.sequence)).then_some(c)
}
#[cfg(any(feature="diagnostics",test))]
fn forward(f:&mut u64,next:u64)->bool{
    if next<=*f{return false}*f=next;true
}
#[cfg(feature="diagnostics")]
pub(super) fn advance(st:cam::Stamp,p:Option<Path>,q:&ID3D12CommandQueue)->Option<Path>{
    // Only called after a real native commit and accepted base. No unbounded
    // history, no backfill. Missing or out-of-order submission cannot join.
    // passframe sequence is process-wide. An old callback must not replace a
    // newer sample and make a subsequent replay look like a fresh pair.
    static LAST:Mutex<(u64,Option<(cam::Stamp,Path,ID3D12CommandQueue)>)>=Mutex::new((0,None));
    let mut state=LAST.lock().ok()?;
    let old=state.1.take();
    if !forward(&mut state.0,st.sequence){return None}
    let new=p.map(|p|(st,p,q.clone()));
    let key=|v:&(cam::Stamp,Path,ID3D12CommandQueue)|Some((v.0,v.1,v.2.cast::<IUnknown>().ok()?.as_raw() as usize));
    let result=join(old.as_ref().and_then(key),new.as_ref().and_then(key));state.1=new;result
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn r14t_path_never_relabels_other_settings_epoch_extent_or_queue(){
        let writer=crate::pipeline::host::SELECTED_MOTION_BLAKE3;
        let p=Path{site:Site{taa:[8;32],view_fmt:34,storage_fmt:34,extent:[2560,1440]},viewport:5,output:[3840,2160],
            renderer:[1;32],adapter:[2;32],writer,variant:[3;32],semantic:[4;32],field:FieldContract::NativeSelectedPixels{selection_proof:writer}};
        let st=cam::Stamp{viewport:5,sequence:100,history_epoch:9};let next=cam::Stamp{sequence:101,..st};
        let a=Some((st,p,7));let b=Some((next,p,7));
        assert_eq!(join(a,b),Some(p));assert_eq!(join(None,b),None);assert_eq!(join(b,a),None);
        for wrong in [Path{adapter:[15;32],..p},Path{renderer:[9;32],..p},Path{variant:[5;32],..p},
            Path{semantic:[6;32],..p},Path{output:[2560,1440],..p}]{
            assert_eq!(join(a,Some((next,wrong,7))),None);
        }
        for s in [cam::Stamp{history_epoch:10,..next},cam::Stamp{viewport:6,..next},cam::Stamp{sequence:102,..next}]{
            assert_eq!(join(a,Some((s,p,7))),None);
        }
        assert_eq!(join(a,Some((next,p,8))),None);
        let mut high=0;
        for (f,ok) in [(100,true),(101,true),(100,false),(101,false),(102,true)]{assert_eq!(forward(&mut high,f),ok)}
    }
}
