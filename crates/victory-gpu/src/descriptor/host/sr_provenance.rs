//! Opt-in observer of *actual* native TAA dynamic descriptor writes, never a source of descriptors.
use super::HostHeap;
use crate::resource::HostTexture;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};
#[cfg(any(test, feature = "diagnostics"))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

pub(crate) const TAA: &str = "df11dcd012cd7382";

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_SR_BOUND_VIEWS").is_ok_and(|s| s == "1"))
}
victory_core::launch_var!("VICTORY_SR_BOUND_VIEWS", "0", "Native TAA dynamic descriptor writes observed on bound views (1; off: none)");

/// Independent opt-in; does not make a fourth SR view globally eligible.
pub(crate) fn t146_on()->bool{static FLAG:OnceLock<bool>=OnceLock::new();*FLAG.get_or_init(||cfg!(feature="diagnostics") && on() && std::env::var("VICTORY_NATIVE_TAA_T146_READ").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_NATIVE_TAA_T146_READ", "0", "The authored T146 history value read at the exact temporal dispatch (1; off: none; diagnostics builds, with bound views)");
// VICTORY_SR_CACHE_KEYS is read in shader_cache.rs (note_sr_cache_entry). That
// file's bytes are the translator fingerprint (build.rs), so a declaration line
// there would start every user's shader cache again; it is declared here instead.
victory_core::launch_var!("VICTORY_SR_CACHE_KEYS", "0", "Existing native SR host cache entries identified by their input hash (1; off: none; diagnostics builds)");
#[cfg(any(test, feature = "diagnostics"))]
fn mapping_red(v:u32)->bool{v&7==0 && v&(1<<12)!=0 && v&!0x1fff==0 && (0..4).all(|k|((v>>(3*k))&7)<=5)}
#[derive(Clone)]
pub(super) struct Source {
    copy: Weak<HostTexture>,
    srv: D3D12_SHADER_RESOURCE_VIEW_DESC,
}

impl Source {
    pub(super) fn new(copy: &Arc<HostTexture>, d: &D3D12_SHADER_RESOURCE_VIEW_DESC) -> Option<Self> {
        if !on() || d.ViewDimension != D3D12_SRV_DIMENSION_TEXTURE2D || !(matches!(d.Format.0, 10 | 21 | 34) || (t146_on()&&d.Format.0==2)) { return None; }
        Some(Self { copy: Arc::downgrade(copy), srv: *d })
    }
}

#[derive(Default)]
pub(super) struct Book {
    next: AtomicU64,
    // Only the three specified slots of an observed fresh TAA table can be inserted.
    slots: Mutex<HashMap<u32, Stamp>>,
}
struct Stamp {
    owner: u64,
    dword: u32,
    write_gen: u64,
    view: Option<Source>,
    sealed: bool,
    #[cfg(any(test, feature = "diagnostics"))]
    red_cert: Option<Arc<AtomicBool>>,
}

#[cfg(any(test, feature = "diagnostics"))]
impl Stamp{
 fn revoke_red(&mut self){if let Some(c)=self.red_cert.take(){c.store(false,Ordering::Release)}}
}
#[cfg(any(test, feature = "diagnostics"))]
impl Drop for Stamp{fn drop(&mut self){self.revoke_red();}}
// Only the recording thread inside the original table-entry materializer can
// originate a proof. Other writers may invalidate it, never republish it.
thread_local! { static WRITER: std::cell::Cell<Option<(usize,u32,u64)>> = const { std::cell::Cell::new(None) }; }
pub(crate) struct Writer(Option<(usize,u32,u64)>);
impl Drop for Writer { fn drop(&mut self) { WRITER.set(self.0); } }

#[derive(Clone, Copy)]
pub(super) struct Ticket { index: u32, write_gen: u64 }

#[derive(Clone)]
pub(crate) struct BoundSrv {
    pub copy: Arc<HostTexture>,
    pub srv: D3D12_SHADER_RESOURCE_VIEW_DESC,
    pub generation: u64,
    pub slot: u32,
}
#[derive(Clone)]
pub(crate) struct Inputs {
    pub recording: u64,
    pub heap_id: usize,
    pub base_index: u32,
    pub color: BoundSrv,
    pub depth: BoundSrv,
    pub motion: BoundSrv,
}
impl HostHeap {
    pub(crate) fn sr_watch(&self, idx: u32, owner: u64, dword: u32) -> Option<Writer> {
        if !on() || self.sampler || owner == 0 || idx < self.count || idx - self.count >= self.dynamic
            || !(matches!(dword, 32 | 56 | 80) || (dword==72&&t146_on())) { return None; }
        let mut slots = self.sr.slots.lock().unwrap_or_else(|e| e.into_inner());
        if slots.len() >= 8192 && !slots.contains_key(&idx) { return None; }
        let write_gen = self.sr.next.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        slots.insert(idx, Stamp {
            owner, dword, write_gen, view: None, sealed: false,
            #[cfg(any(test, feature = "diagnostics"))]
            red_cert: None,
        });
        Some(Writer(WRITER.replace(Some((std::ptr::from_ref(self) as usize,idx,owner)))))
    }
    pub(crate) fn sr_seal(&self, base: u32, owner: u64) {
        let mut slots = self.sr.slots.lock().unwrap_or_else(|e| e.into_inner());
        for off in [4,7,10,9] {
            if off==9&&!t146_on(){continue}
            if let Some(s) = base.checked_add(off).and_then(|i| slots.get_mut(&i)) && s.owner == owner { s.sealed = true; }
        }
    }
    pub(super) fn sr_invalidate(&self, idx: u32) {
        #[cfg(feature="diagnostics")]
        if idx<self.count && crate::draw::native_trace::photo::on(){self.photo.forget(idx);}
        crate::draw::native_sr_aux_issue::touch(self.heap.as_raw() as usize,idx,1);
        if !on() || idx < self.count || idx - self.count >= self.dynamic { return; }
        if let Some(s) = self.sr.slots.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&idx) {
            #[cfg(any(test, feature = "diagnostics"))]
            s.revoke_red();
            s.view = None;
            s.write_gen = self.sr.next.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        }
    }
    pub(super) fn sr_forget(&self, first: u32, n: u32) {
        #[cfg(feature="diagnostics")]
        if t146_on(){crate::draw::native_trace::history::photo_path::sampled::retiring(self.heap.as_raw() as usize,first,n);}
        #[cfg(feature="diagnostics")]
        crate::streamline::native_sr::collector::before_release(self,first,n);
        crate::draw::native_sr_aux_issue::touch(self.heap.as_raw() as usize,first,n);
        if !on() { return; }
        self.sr.slots.lock().unwrap_or_else(|e| e.into_inner())
            .retain(|&k,_| !(k>=first&&k-first<n));
    }
    pub(super) fn sr_ticket(&self, index: u32) -> Option<Ticket> {
        if !on() || index < self.count || index - self.count >= self.dynamic { return None; }
        let g = self.sr.slots.lock().unwrap_or_else(|e| e.into_inner());
        let t = g.get(&index)?;
        if t.sealed || WRITER.get() != Some((std::ptr::from_ref(self) as usize,index,t.owner)) { return None; }
        Some(Ticket { index, write_gen: t.write_gen })
    }
    pub(super) fn sr_publish(&self, t: Ticket, actual: Source) {
        let mut slots = self.sr.slots.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = slots.get_mut(&t.index) && s.write_gen == t.write_gen && t.write_gen != 0 && !s.sealed {
            #[cfg(any(test, feature = "diagnostics"))]
            s.revoke_red();
            #[cfg(feature = "diagnostics")]
            if s.dword==72&&t146_on(){s.red_cert=Some(Arc::new(AtomicBool::new(true)))}
            s.view = Some(actual);
        }
    }
    #[cfg(feature = "diagnostics")]
    pub(crate) fn sr_t146(&self, owner:u64, base:u32)->Option<(BoundSrv,Arc<AtomicBool>)>{
        if !t146_on()||self.sampler||owner==0||base<self.count{return None}
        let idx=base.checked_add(9)?;if idx-self.count>=self.dynamic{return None}
        let slots=self.sr.slots.lock().ok()?;let s=slots.get(&idx)?;if s.owner!=owner||s.dword!=72||!s.sealed||s.write_gen==0{return None}
        let src=s.view.as_ref()?;let c=src.copy.upgrade()?;let guard=s.red_cert.as_ref()?.clone();
        let v=BoundSrv{copy:c,srv:src.srv,generation:s.write_gen,slot:idx};
        if !guard.load(Ordering::Acquire)||v.srv.Format.0!=2||!mapping_red(v.srv.Shader4ComponentMapping)||v.exact_extent()!=Some([1,1])||v.copy.serial==0||v.copy.tiled.is_some()||self.kept_in(idx)?.as_raw()!=v.copy.texture.as_raw(){return None}
        let rd=unsafe{v.copy.texture.GetDesc()};if rd.Format.0!=2||rd.SampleDesc.Quality!=0{return None}Some((v,guard))
    }
    pub(crate) fn sr_triplet(&self, owner: u64, base: u32) -> Option<Inputs> {
        if !on() || base < self.count || self.sampler || owner == 0 { return None; }
        let slots = self.sr.slots.lock().unwrap_or_else(|e| e.into_inner());
        let get = |dw: u32, format: i32| -> Option<BoundSrv> {
            let idx = base.checked_add(dw / 8)?;
            let s = slots.get(&idx)?;
            if s.owner != owner || s.dword != dw || s.write_gen == 0 || !s.sealed { return None; }
            let source = s.view.as_ref()?;
            if source.srv.Format.0 != format { return None; }
            let copy = source.copy.upgrade()?;
            if self.kept_in(idx)?.as_raw() != copy.texture.as_raw() { return None; }
            Some(BoundSrv { copy, srv: source.srv, generation: s.write_gen, slot: idx })
        };
        Some(Inputs { recording: owner, heap_id: self.heap.as_raw() as usize, base_index: base,
            color: get(56, 10)?, depth: get(32, 21)?, motion: get(80, 34)? })
    }
}

/// Immutable CPU-side binding evidence captured on a prepared native dispatch. Strong
/// owners don't prevent GPU writes, establish depth/jitter conventions, or retire lists.
pub(crate) struct PreparedNativeTaa {
    pub(crate) inputs: Inputs,
    #[cfg(feature = "diagnostics")]
    pub(crate) group_count: [u32;3],
    /// Dispatch grid, verified equal to all three *authored* single-mip mip-0 extents.
    /// No assertion about the required output resolution or actual shader coverage.
    pub(crate) grid_extent: [u32;2],
    #[cfg(feature = "diagnostics")]
    pub(crate) list_id: usize,
    #[cfg(feature = "diagnostics")]
    pub(crate) pipeline_id: usize,
    #[cfg(feature = "diagnostics")]
    pub(crate) root_id: usize,
    pub(crate) bind_id: u64,
}

impl BoundSrv {
    pub(crate) fn exact_extent(&self)->Option<[u32;2]> {
        // Source::new requires TEXTURE2D. Fail closed on unexpected mutable or padded metadata.
        if self.srv.ViewDimension != D3D12_SRV_DIMENSION_TEXTURE2D {return None}
        let view=unsafe{self.srv.Anonymous.Texture2D};
        let alloc=unsafe{self.copy.texture.GetDesc()};
        if alloc.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D || alloc.MipLevels!=1 || alloc.DepthOrArraySize!=1
            || alloc.SampleDesc.Count!=1 || view.MostDetailedMip!=0 || !matches!(view.MipLevels,1|u32::MAX)
            || view.PlaneSlice!=0 || view.ResourceMinLODClamp!=0.0 || alloc.Width==0 || alloc.Height==0{return None}
        Some([u32::try_from(alloc.Width).ok()?,alloc.Height])
    }
}

impl Inputs {
    /// Under the renderer's submission/ownership protocol, before a list is
    /// released or replayed: a later write to even the *same* object is a miss.
    pub(crate) fn still_current(&self, heap: &HostHeap) -> bool {
        if self.heap_id != heap.heap.as_raw() as usize { return false; }
        let Some(now) = heap.sr_triplet(self.recording, self.base_index) else { return false };
        [(&self.color,&now.color),(&self.depth,&now.depth),(&self.motion,&now.motion)].iter()
            .all(|(a,b)| a.generation == b.generation && a.slot == b.slot && Arc::ptr_eq(&a.copy,&b.copy))
    }
}

#[test]fn r14t_t146_component_mapping_validates_shader_red(){assert!(mapping_red(D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING));assert!(mapping_red((1<<12)|(4<<3)|(5<<6)|(2<<9)));for bad in [0,1|(1<<12),4|(1<<12),5|(1<<12),(6<<3)|(1<<12),(1<<22)|(1<<12)]{assert!(!mapping_red(bad))}}
#[test]fn r14t_t146_token_expires_on_rewrite_replacement_range_release_and_heap_drop(){
 let mk=||{let a=Arc::new(AtomicBool::new(true));(Stamp{owner:4,dword:72,write_gen:2,view:None,sealed:true,red_cert:Some(a.clone())},a)};
 let (mut s,x)=mk();s.revoke_red();assert!(!x.load(Ordering::Acquire));let mut m=HashMap::new();
 let(a,x)=mk();m.insert(9u32,a);let(b,y)=mk();m.insert(9,b);assert!(!x.load(Ordering::Acquire));m.retain(|&i,_|i!=9);assert!(!y.load(Ordering::Acquire));
 let(c,z)=mk();m.insert(9,c);drop(m);assert!(!z.load(Ordering::Acquire));}
