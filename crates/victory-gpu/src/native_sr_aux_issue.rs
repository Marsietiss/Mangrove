//! Auxiliary planning is command-neutral. Only the consumed plan may issue a dispatch,
//! on the same uninterrupted, already-bound DIRECT temporal prefix.
use super::*;
#[cfg(feature="diagnostics")] #[path="v_selected_tap.rs"]pub(crate) mod taps;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R32G32_FLOAT,DXGI_SAMPLE_DESC};
use crate::descriptor::host::aux_views::{Live,Facts};
use crate::streamline::strict_router::director;
use crate::draw::native_sr_direct::late::Key;
use std::sync::{Arc,Mutex,Weak,LazyLock,atomic::{AtomicBool,Ordering::{Acquire,Release}}};
use victory_shader::emit::native_sr_aux::{ExactView,Storage};
#[derive(Default)]
pub(super) struct Capture{pub(super) rows:Vec<(u32,UsedResource,Live)>,misses:Vec<(u32,&'static str,Option<(u32,u32)>)>,bases:Vec<(u8,u32)>,motion_restore_word:Option<u32>,bad:bool,also_dispatches_original:bool}
impl Capture{
    pub(super) fn reference()->Self{Self{also_dispatches_original:true,..Default::default()}}
    pub(super) fn elides_native_write(&self,slot:u8,entry:u32,kind:ResourceType)->bool{
        !self.also_dispatches_original && slot==1 && entry==20 && kind==ResourceType::Uav
    }
    pub(super) fn add(&mut self,index:u32,u:&UsedResource,row:Option<Live>){
        if let Some(row)=row {self.rows.push((index,*u,row));}
        // Missing is not a null. Reject only if the translator actually uses this site.
    }
    pub(super) fn add_view(&mut self,index:u32,u:&UsedResource,row:Option<Live>,view:&View){
        if row.is_none(){
            let (kind,shape)=match view{
                View::Shader(r,d)=>(if *r==0{"null SRV"}else{"SRV"},d.map(|w|(w[0],w[1]))),
                View::Unordered(r,_,d)=>(if *r==0{"null UAV"}else{"UAV"},d.map(|w|(w[0],w[1]))),
                View::Placed(_,_,w)=>("placed",Some((w[0],w[1]))),
                _=>("other",None),
            };
            self.misses.push((index,kind,shape));
        }
        self.add(index,u,row);
    }
    pub(super) fn uploaded(&mut self,t:&crate::pipeline::Translated,values:&[u32],made:&[(u8,u32)]){
        self.bases.clear();
        if self.motion_restore_word.is_some() || values.len()!=8 {self.bad=true;return}
        self.motion_restore_word=Some(values[6]);
        for u in t.host.user_data.iter().filter(|x|x.root==RootType::Table){
            let Some(&v)=values.get(u.index as usize)else{self.bad=true;return};
            if u.dword!=0 || v%32!=0 || made.iter().filter(|&&(s,_)|s==u.slot).count()!=1 ||
                !made.contains(&(u.slot,v)) || self.bases.iter().any(|&(s,_)|s==u.slot){self.bad=true;return}
            self.bases.push((u.slot,v/32));
        }
    }
}

type Watch=(usize,u32,Weak<AtomicBool>);
static WATCH:LazyLock<Mutex<Vec<Watch>>>=LazyLock::new(||Mutex::new(vec![]));
static ACTIVE:AtomicBool=AtomicBool::new(false);
pub(crate) fn touch(heap:usize,first:u32,count:u32){
    if !ACTIVE.load(Acquire){return}
    let mut w=WATCH.lock().unwrap();
    w.retain(|(h,i,flag)|{let Some(f)=flag.upgrade()else{return false};
        if *h==heap && i.checked_sub(first).is_some_and(|x|x<count){#[cfg(feature="diagnostics")] taps::before_revoke(&f);f.store(false,Release);false}else{true}});
    ACTIVE.store(!w.is_empty(),Release)
}
pub(crate) struct Receipt{pub(crate) key:Key,pub(crate) list:ID3D12GraphicsCommandList,valid:Arc<AtomicBool>,
    pub(crate) main:ID3D12Resource,
    pub(crate) selected:ID3D12Resource,pub(crate) selected_digest:[u8;32],
    pub(crate) writes:Vec<(usize,u32)>,pub(crate) digest:[u8;32],pub(crate) erased:usize}
impl Receipt{pub(crate) fn current(&self)->bool{self.valid.load(Acquire)}}

/// Single-use materialization. No reservation, receipt or GPU command exists at this point.
/// Pins both pipelines, root signature, exact materialized views and their invalidation
/// watch. An owned COM list alone is NOT permission to mutate it from another thread.
#[must_use]
pub(super) struct PreparedAux {
    key: Key, prefix: ID3D12GraphicsCommandList, list_epoch: u64, bind_id: u64,
    table_base: Option<(usize,u64,u32)>, heaps: [usize;2], registered: usize,
    heap: ID3D12DescriptorHeap, aux: ID3D12PipelineState, native: ID3D12PipelineState,
    root: ID3D12RootSignature, groups: [u32;3], guard: Arc<AtomicBool>,
    selected_pso:ID3D12PipelineState, selected_image:ID3D12Resource, selected_slot:u32,
    selected_digest:[u8;32], restore_word:u32,
    main: ID3D12Resource, resources: Vec<ID3D12Resource>, capture: Capture,
    // Each tuple is (physical descriptor index, typed publication inside capture.rows).
    sites: Vec<(u32,usize)>, possible_writes: Vec<(usize,u32)>, erased: usize, digest: [u8;32],
}

#[cfg(feature="diagnostics")]
pub(crate) struct WarmSelected{pub tap:Option<taps::Capture>,pub frame:u64,pub bind:u64,pub motion:crate::draw::native_camera_frame::MotionId,pub raw:ID3D12Resource,
 pub list:ID3D12GraphicsCommandList,pub image:ID3D12Resource,pub digest:[u8;32],pub valid:Arc<AtomicBool>}

pub(crate) struct NativeFgMotion {
    pub(crate) key: Key,
    pub(crate) motion: crate::draw::native_camera_frame::MotionId,
    pub(crate) bind: u64,
    pub(crate) image: ID3D12Resource,
    pub(crate) depth_source: crate::descriptor::host::sr_provenance::BoundSrv,
    pub(crate) valid: Arc<AtomicBool>,
}

impl State{
    /// Record the same read-only selected-motion variant used by SR, before
    /// the original native dispatch. Restore its original PSO and root word.
    pub(super) fn native_fg_motion(&mut self, l: &HostList, p: &HostPipeline, groups: [u32; 3]) -> Result<NativeFgMotion, String> {
        let bind = self.native_taa_prepared(l, p, groups).ok_or("FG: missing actual native temporal binding")?;
        let key = Key { frame: crate::passframe::list_frame(), recording: self.recording,
            issue: crate::streamline::strict_router::issue(),
            parent: l.list.cast::<windows::core::IUnknown>().map_err(|_| "FG: no real temporal list")?.as_raw() as usize };
        let plan = self.prepare_auxiliary_at_issue(l, p, key, groups)?;
        self.validate_aux_plan(l, key, &plan)?;
        for resource in &plan.resources { l.keep(resource); }
        l.keep(&plan.heap);
        l.keep(&plan.root);
        l.keep(&plan.selected_pso);
        l.keep(&plan.selected_image);
        l.keep(&plan.native);
        // SAFETY: This is the prepared DIRECT recording whose live binding
        // was just checked. Only the selected variant consumes root word 6.
        unsafe {
            l.list.SetPipelineState(&plan.selected_pso);
            l.list.SetComputeRoot32BitConstant(0, plan.selected_slot, 6);
            l.list.Dispatch(groups[0], groups[1], groups[2]);
            l.list.SetComputeRoot32BitConstant(0, plan.restore_word, 6);
            l.list.SetPipelineState(&plan.native);
            l.list.ResourceBarrier(&[crate::host::transition(&plan.selected_image,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)]);
        }
        let m = &bind.inputs.motion;
        Ok(NativeFgMotion { key, motion: crate::draw::native_camera_frame::MotionId {
            copy: m.copy.serial, generation: m.generation, slot: m.slot }, bind: bind.bind_id,
            image: plan.selected_image, depth_source: bind.inputs.depth, valid: plan.guard })
    }
    pub(super) fn auxiliary_at_issue(&mut self,l:&HostList,p:&HostPipeline,k:Key,groups:[u32;3])->Result<Arc<Receipt>,String>{
        let plan=self.prepare_auxiliary_at_issue(l,p,k,groups)?;
        self.issue_prepared_auxiliary(l,k,plan)
    }

    /// Consumes the one-use publication capture. Dropping the resulting plan records
    /// nothing; the watcher table holds only weak references. This does not restore the
    /// original capture, submit anything, or implement the native fallback.
    pub(super) fn prepare_auxiliary_at_issue(&mut self,l:&HostList,p:&HostPipeline,k:Key,groups:[u32;3])->Result<PreparedAux,String>{
        let c=self.aux_capture.take().ok_or("aux: no single-use bind capture")?;
        let (registered,raw_heap)=self.sr_heap.ok_or("aux: missing bound heap")?;
        if unsafe{l.list.GetType()}!=D3D12_COMMAND_LIST_TYPE_DIRECT || c.bad || c.bases.len()!=2 || self.sr_bind_id==0 || self.recording!=k.recording ||
            self.host_pipeline!=p.pso.as_raw() as usize || self.host_roots[1]!=p.root.as_raw() as usize ||
            !self.host_heaps_set || self.host_heaps!=self.heaps || self.tables_gone ||
            l.list.cast::<windows::core::IUnknown>().ok().map(|x|x.as_raw() as usize)!=Some(k.parent){
            return Err("aux: actual roots, list, or table changed".into())
        }
        let (aux,v)=director::bootstrap::aux_for_issue(p)?;
        if v.bindings.iter().any(|u|!matches!(u.slot,0|1)||u.table_offset_dwords%8!=0){return Err("aux: unsupported binding".into())}
        let expected=match self.bound_table_view(true,(1,160)){
            Some(View::Unordered(id,0,_))=>crate::resource::made_copy(id as This), _=>None
        }.ok_or("aux: no exact title main view at +160")?;
        if !expected.sr_dedicated(){return Err("aux: main lacks exclusive committed backing".into())}
        let guard=Arc::new(AtomicBool::new(true));
        let mut rows=Vec::new();let mut keep=Vec::new();let mut indices=Vec::new();let mut sites=Vec::new();
        let heap=crate::descriptor::with_heap(registered, |g| ->Result<ID3D12DescriptorHeap,String>{
            let h=g.native_trace_host_if_made().ok_or("aux: no native heap")?;
            if h.heap.as_raw() as usize!=raw_heap || g.samplers(){return Err("aux: wrong view heap".into())}
            for u in &v.bindings{
                let base=c.bases.iter().find(|t|t.0==u.slot).ok_or("aux: no uploaded root word")?.1;
                let i=base.checked_add(u.table_offset_dwords/8).ok_or("aux: index overflow")?;
                if !self.dynamic.iter().any(|&(hp,b,n)|hp==std::ptr::from_ref(g) as usize && i.checked_sub(b).is_some_and(|x|x<n))
                    || i<h.count() || indices.contains(&i){return Err("aux: unowned/aliased descriptor index".into())}
                let mut it=c.rows.iter().enumerate().filter(|(_, (idx,used,_))|*idx==i && used==u);
                let (publication,(_,_,row))=it.next().ok_or_else(||{
                    // Explain the actual failed lookup; inspecting a guest table alone
                    // is not evidence that a descriptor was successfully published.
                    let detail=c.misses.iter().find(|r|r.0==i);
                    format!("aux: no typed descriptor publication s{}+{} reg={} kind={:?} publication={:?} physical={} other_publications={}",
                        u.slot,u.table_offset_dwords,u.lower_bound,u.kind,detail,i,c.rows.iter().filter(|r|r.0==i).count())
                })?;
                if it.next().is_some() || !row.current(h,i){return Err("aux: stale/duplicate published view".into())}
                let (storage,tex2d)=match &row.facts{
                    Facts::Null=>(Storage::ExplicitNull,None),
                    Facts::Read(r)=>{keep.push(r.clone());(Storage::Object{object:r.as_raw() as usize},None)},
                    Facts::Uav(copy,fmt)=>{
                        if u.kind!=ResourceType::Uav || !copy.sr_dedicated() ||
                           (u.lower_bound!=12 && l.native_sr_copy_state(copy)!=Some(D3D12_RESOURCE_STATE_UNORDERED_ACCESS)){return Err("aux: missing exact UAV state/backing".into())}
                        let d=unsafe{copy.texture.GetDesc()};let w=u32::try_from(d.Width).map_err(|_|"aux: invalid extent")?;
                        keep.push(copy.texture.clone());(Storage::Committed{object:copy.texture.as_raw() as usize},Some(([w,d.Height],*fmt)))
                    }
                };
                rows.push(ExactView{table:u.slot,dword:u.table_offset_dwords,kind:u.kind,reg:u.lower_bound,storage,tex2d});indices.push(i);sites.push((i,publication));
            }
            // Exclusively list-owned dynamic slots, never put in the table cache.
            let mut w=WATCH.lock().unwrap();w.retain(|x|x.2.strong_count()!=0);
            if w.len()+indices.len()>4096{return Err("aux: active slot budget exceeded".into())}
            for &i in &indices{w.push((raw_heap,i,Arc::downgrade(&guard)));let raw=victory_shader::emit::raw_views();if raw!=0 && let Some(j)=raw.checked_add(i){w.push((raw_heap,j,Arc::downgrade(&guard)))}}
            ACTIVE.store(true,Release);Ok(h.heap.clone())
        }).ok_or("aux: heap registry gone")??;
        if v.admit_views(groups,expected.texture.as_raw() as usize,&rows).is_none() || !guard.load(Acquire){
            return Err("aux: main alias or missing required outputs".into())}
        let (selected_pso, selected_digest)=director::bootstrap::selected_for_issue(p)?;
        let restore_word=c.motion_restore_word.ok_or("motion: missing root-constant publication")?;
        let host=crate::host::host().ok_or("motion: missing host")?;
        let mut support=D3D12_FEATURE_DATA_FORMAT_SUPPORT{Format:DXGI_FORMAT_R32G32_FLOAT,..Default::default()};
        unsafe{host.device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT,(&raw mut support).cast(),std::mem::size_of_val(&support) as u32)}
            .map_err(|e|format!("motion: RG32F format support {e}"))?;
        if !support.Support1.contains(D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW)
            || !support.Support2.contains(D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE){return Err("motion: RG32F UAV writes unsupported".into())}
        let desc=D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_TEXTURE2D,Width:2560,Height:1440,
            DepthOrArraySize:1,MipLevels:1,Format:DXGI_FORMAT_R32G32_FLOAT,
            SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Flags:D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,..Default::default()};
        let props=D3D12_HEAP_PROPERTIES{Type:D3D12_HEAP_TYPE_DEFAULT,CreationNodeMask:1,VisibleNodeMask:1,..Default::default()};
        let mut image:Option<ID3D12Resource>=None;
        unsafe{host.device.CreateCommittedResource(&props,D3D12_HEAP_FLAG_NONE,&desc,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,None,&mut image)}
            .map_err(|e|format!("motion: dedicated RG32F {e}"))?;
        let selected_image=image.ok_or("motion: null allocation")?;
        if keep.contains(&selected_image){return Err("motion: private/native alias".into())}
        let Some(Root::Table(title_base))=self.roots_ref(true).get(1)else{return Err("motion: missing table".into())};
        let g=self.heap_of(*title_base).ok_or("motion: missing heap owner")?;
        let h=g.native_trace_host_if_made().ok_or("motion: missing physical heap")?;
        if std::ptr::from_ref(g) as usize!=registered || h.heap!=heap {return Err("motion: heap mismatch".into())}
        let selected_slot=self.alloc_dynamic(registered,h,1).ok_or("motion: no private slot")?;
        if sites.iter().any(|&(i,_)|i==selected_slot) || !h.publish_selected_motion(host,selected_slot,&selected_image){
            return Err("motion: unowned or conflicting slot".into())
        }
        // A raw invalidation makes this entire reservation unusable.
        {let mut w=WATCH.lock().unwrap();w.push((raw_heap,selected_slot,Arc::downgrade(&guard)));ACTIVE.store(true,Release);}
        let erased=v.writes.iter().filter(|s|s.register==12 && s.table_dword==160).count();
        Ok(PreparedAux{key:k,prefix:l.list.clone(),list_epoch:l.epoch(),bind_id:self.sr_bind_id,
            selected_pso,selected_image,selected_slot,selected_digest,restore_word,
            table_base:self.sr_base,heaps:self.heaps,registered,heap,aux,native:p.pso.clone(),
            root:p.root.clone(),groups,guard,main:expected.texture.clone(),resources:keep,capture:c,sites,erased,
            possible_writes:v.writes.iter().filter(|s|s.register!=12).map(|s|(s.guest_byte_offset,s.register)).collect(),
            digest:*blake3::hash(&v.shader.dxil).as_bytes()})
    }

    fn validate_aux_plan(&self,l:&HostList,k:Key,plan:&PreparedAux)->Result<(),String>{
        let raw=plan.heap.as_raw() as usize;
        if k!=plan.key || l.list!=plan.prefix || l.epoch()!=plan.list_epoch ||
            unsafe{l.list.GetType()}!=D3D12_COMMAND_LIST_TYPE_DIRECT ||
            l.list.cast::<windows::core::IUnknown>().ok().map(|x|x.as_raw() as usize)!=Some(k.parent) ||
            self.recording!=k.recording || self.sr_bind_id!=plan.bind_id || self.sr_base!=plan.table_base ||
            self.sr_heap!=Some((plan.registered,raw)) || self.heaps!=plan.heaps ||
            self.host_pipeline!=plan.native.as_raw() as usize || self.host_roots[1]!=plan.root.as_raw() as usize ||
            !self.host_heaps_set || self.host_heaps!=plan.heaps || self.tables_gone || !plan.guard.load(Acquire){
            return Err("aux: prepared prefix, generation or bindings changed".into())
        }
        let main_current=match self.bound_table_view(true,(1,160)){
            Some(View::Unordered(id,0,_))=>crate::resource::made_copy(id as This)
                .is_some_and(|x|x.sr_dedicated() && x.texture==plan.main),
            _=>false,
        };
        if !main_current || !crate::descriptor::with_heap(plan.registered,|g|{
            let Some(h)=g.native_trace_host_if_made()else{return false};
            h.heap==plan.heap && !g.samplers() && h.finish_retained(plan.selected_slot,true).as_ref()==Some(&plan.selected_image) &&
            plan.sites.iter().all(|&(i,n)|{
                let (prior,u,row)=&plan.capture.rows[n];
                *prior==i && self.dynamic.iter().any(|&(hp,b,count)|hp==std::ptr::from_ref(g) as usize &&
                    i.checked_sub(b).is_some_and(|x|x<count)) && row.current(h,i) &&
                    match &row.facts{
                        Facts::Uav(copy,_) if u.lower_bound!=12 =>
                            l.native_sr_copy_state(copy)==Some(D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                        _=>true,
                    }
            })
        }).unwrap_or(false) || !plan.guard.load(Acquire){
            return Err("aux: prepared descriptor lease or resource state expired".into())
        }
        Ok(())
    }
    // Exact same bound inputs/descriptor guards as the live sidecar. Preserve every native output:
    // this dispatch writes ONLY the private RG32F target; the original dispatch still follows.
    #[cfg(feature="diagnostics")]
    pub(super) fn warm_selected(&mut self,l:&HostList,p:&HostPipeline,groups:[u32;3])->Result<WarmSelected,String>{
        if groups!=[320,180,1]{return Err("wrong projection grid".into())}
        let bind=self.native_taa_prepared(l,p,groups).ok_or("missing actual TAA bind")?;
        let k=Key{frame:crate::passframe::list_frame(),recording:self.recording,issue:crate::streamline::strict_router::issue(),
            parent:l.list.cast::<windows::core::IUnknown>().map_err(|_|"no real prefix")?.as_raw() as usize};
        let raw=bind.inputs.motion.copy.texture.clone();let bind_id=bind.bind_id;
        let plan=self.prepare_auxiliary_at_issue(l,p,k,groups)?;
        let tap=if taps::on(){match taps::reserve(self,l,k,&plan).and_then(|dst|taps::record(self,l,p,k,groups,&plan,dst)){Ok(v)=>Some(v),Err(reason)=>{tracing::info!(target:"victory_gpu::native_taa",%reason,"NTTAP_DECLINE");None}}}else{None};
        self.validate_aux_plan(l,k,&plan)?;
        for r in &plan.resources{l.keep(r)} l.keep(&plan.heap);l.keep(&plan.root);l.keep(&plan.selected_image);l.keep(&plan.selected_pso);l.keep(&plan.native);
        unsafe{
            l.list.SetPipelineState(&plan.selected_pso);
            l.list.SetComputeRoot32BitConstant(0,plan.selected_slot,6);
            l.list.Dispatch(groups[0],groups[1],1);
            l.list.SetComputeRoot32BitConstant(0,plan.restore_word,6);
            l.list.SetPipelineState(&plan.native);
            l.list.ResourceBarrier(&[crate::host::transition(&plan.selected_image,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        }
        let m=&bind.inputs.motion;
        Ok(WarmSelected{tap,frame:k.frame,bind:bind_id,motion:crate::draw::native_camera_frame::MotionId{copy:m.copy.serial,generation:m.generation,slot:m.slot},raw,
            list:l.list.clone(),image:plan.selected_image,digest:plan.selected_digest,valid:plan.guard})
    }
    /// Caller exclusively owns the still-open DIRECT recording and its original native
    /// binding throughout. These stamps do not detect every raw D3D root constant
    /// setter. Do not call after releasing the recording, closing the list or changing
    /// any root argument. The current adapter never yields the recording between phases.
    pub(super) fn issue_prepared_auxiliary(&mut self,l:&HostList,k:Key,plan:PreparedAux)->Result<Arc<Receipt>,String>{
        self.validate_aux_plan(l,k,&plan)?;
        let rec=Arc::new(Receipt{key:k,list:l.list.clone(),valid:plan.guard,main:plan.main,erased:plan.erased,
            selected:plan.selected_image.clone(),selected_digest:plan.selected_digest,
            writes:plan.possible_writes,digest:plan.digest});
        l.keep(&plan.heap);for r in &plan.resources{l.keep(r)}
        l.keep(&plan.aux);l.keep(&plan.native);l.keep(&plan.root);
        l.keep(&plan.selected_pso);l.keep(&plan.selected_image);
        director::reserve_aux(rec.clone())?;
        // Same root and heaps. Only word 6 changes, which the native PSO does
        // not use. The separate list-owned index is a fresh typed private UAV.
        // Execute the read-only title projection BEFORE the normal aux mutates history.
        unsafe{
            l.list.SetPipelineState(&plan.selected_pso);
            l.list.SetComputeRoot32BitConstant(0,plan.selected_slot,6);
            if let Some(t)=director::staged::get(k.frame){t.helper(l)}else{l.list.Dispatch(plan.groups[0],plan.groups[1],plan.groups[2]);}
            l.list.SetComputeRoot32BitConstant(0,plan.restore_word,6);
            l.list.ResourceBarrier(&[crate::host::transition(&plan.selected_image,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)]);

            l.list.SetPipelineState(&plan.aux);if !director::staged::write(k.frame,l,director::staged::Way::Strict,director::staged::Op::Temporal){l.list.Dispatch(plan.groups[0],plan.groups[1],plan.groups[2]);}
            let barrier=D3D12_RESOURCE_BARRIER{Type:D3D12_RESOURCE_BARRIER_TYPE_UAV,Flags:D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous:D3D12_RESOURCE_BARRIER_0{UAV:std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER{
                    pResource:std::mem::ManuallyDrop::new(None)})}};
            l.list.ResourceBarrier(&[barrier]);l.list.SetPipelineState(&plan.native);
        }
        self.buffers_written();director::recorded_aux(k)?;Ok(rec)
    }
}

#[cfg(test)]
mod reference_write_tests{
    use super::*;
    #[test] fn preserve_native_write_when_the_reference_dispatch_still_runs(){
        let warm=Capture::reference();let replacement=Capture::default();
        assert!(!warm.elides_native_write(1,20,ResourceType::Uav));
        assert!(replacement.elides_native_write(1,20,ResourceType::Uav));
        for (s,i,k) in [(0,20,ResourceType::Uav),(1,19,ResourceType::Uav),(1,20,ResourceType::Srv)]{
            assert!(!replacement.elides_native_write(s,i,k));assert!(!warm.elides_native_write(s,i,k))
        }
    }
}
