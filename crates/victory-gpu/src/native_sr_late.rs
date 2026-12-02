//! Prepared, split native TAA: no GPU dispatch at the old TAA site.
//! The prefix still makes the REAL native table/CPU SlotFill and private depth.
//! The only SDK call is on the fresh sidecar, after the prefix's ordinary CPU fill.
use super::*;
use crate::host::native_sr_depth::PrivateDepth;
use crate::streamline::native_sr::surfaces::PrimarySurfaces as Surfaces;
use std::sync::Arc;
use windows::core::IUnknown;
#[path="native_sr_motion_input.rs"] mod motion_input;

/// Read the original title T133 at the exact recorded df11 site, before
/// rebuilding its dynamic table. No heap allocation or descriptor rewrite.
/// Reading it is not evidence that an SDK motion field already exists.
#[derive(Clone)]
pub(crate) struct AuthoredMotion(Arc<crate::resource::HostTexture>,u64,[u8;32]);
impl AuthoredMotion {
    fn from_state(s:&State,hash:[u8;32])->Option<Self>{
        let frame=crate::passframe::list_frame();if frame==0{return None}
        let crate::descriptor::View::Shader(id,Some(d))=s.bound_table_view(true,(1,80))? else{return None};
        if d[0]!=34 || d[1]!=4{return None}
        let c=crate::resource::made_copy(id as crate::object::This)?;
        let desc=unsafe{c.texture.GetDesc()};
        (c.serial!=0 && c.sr_dedicated() && c.base==0 && c.tiled.is_none() &&
         desc.Dimension==D3D12_RESOURCE_DIMENSION_TEXTURE2D && desc.Format==DXGI_FORMAT_R16G16_FLOAT &&
         desc.Width==2560 && desc.Height==1440 && desc.DepthOrArraySize==1 && desc.MipLevels==1 &&
         desc.SampleDesc.Count==1 && desc.SampleDesc.Quality==0).then_some(Self(c,frame,hash))
    }
    pub(crate) fn matches(&self,i:&Inputs)->bool{
        let id=|t:&crate::resource::HostTexture|motion_input::SourceId{owner:t.texture.as_raw() as usize,serial:t.serial};
        Arc::ptr_eq(&self.0,&i.motion.copy) && id(&self.0).matches_issue(id(&i.motion.copy),i.recording,
            i.motion.generation,i.base_index,i.motion.slot)
    }
    pub(crate) fn owner(&self)->&ID3D12Resource{&self.0.texture}
    pub(crate) fn scoped(&self,frame:u64,native:[u8;32])->bool{self.1==frame && self.2==native}
    pub(crate) fn same(&self,other:&Self)->bool{self.scoped(other.1,other.2) && Arc::ptr_eq(&self.0,&other.0)}
}

/// Opaque, single-reservation identity sampled before primary_at releases recording
/// control. It owns only the observed COM objects; it grants no admission or right
/// to append commands after close. No native dispatch or auxiliary write is recorded.
pub(crate) struct TemporalSite {
    prefix:ID3D12GraphicsCommandList, canonical:IUnknown, pso:ID3D12PipelineState,
    root:ID3D12RootSignature, hash:[u8;32], title_pipeline:usize, recording:u64, epoch:u64,
    authored_motion:AuthoredMotion,
}
impl TemporalSite {
    pub(crate) fn capture(s:&State,l:&HostList,p:&HostPipeline)->Option<Self>{
        let hash=crate::streamline::strict_router::director::bootstrap::known_aux(p)?;
        let [cs]=p.stages.as_slice() else{return None};
        if !p.compute || cs.shader.full_hash!=hash || cs.shader.hash!=TAA ||
            unsafe{l.list.GetType()}!=D3D12_COMMAND_LIST_TYPE_DIRECT{return None}
        Some(Self{prefix:l.list.clone(),canonical:l.list.cast().ok()?,pso:p.pso.clone(),root:p.root.clone(),
            hash,title_pipeline:s.pipeline,recording:s.recording,epoch:l.epoch(),authored_motion:AuthoredMotion::from_state(s,hash)?})
    }
    pub(crate) fn hash(&self)->[u8;32]{self.hash}
    pub(crate) fn authored_motion(&self)->&AuthoredMotion{&self.authored_motion}
    fn before_bind(&self,s:&State,l:&HostList)->bool{
        l.list==self.prefix && l.epoch()==self.epoch && s.recording==self.recording &&
        s.pipeline==self.title_pipeline &&
        l.list.cast::<IUnknown>().is_ok_and(|id|id==self.canonical)
    }
    fn after_bind(&self,s:&State,l:&HostList,p:&HostPipeline,k:Key)->bool{
        // A first real bind may allocate a previously absent recording generation,
        // and resource preparation may legitimately advance HostList::epoch.
        k.recording!=0 && k.recording==s.recording &&
        (self.recording==0 || self.recording==k.recording) &&
        s.pipeline==self.title_pipeline && k.parent==self.canonical.as_raw() as usize &&
        l.list==self.prefix && p.pso==self.pso && p.root==self.root &&
        s.host_pipeline==self.pso.as_raw() as usize && s.host_roots[1]==self.root.as_raw() as usize &&
        matches!(p.stages.as_slice(), [cs] if cs.shader.full_hash==self.hash)
    }
}

pub(crate) struct Reservation<'a> {
    pub frame:u64, pub issue:u64, pub surfaces:Arc<Surfaces>, pub depth:&'a DepthPass, pub site:TemporalSite,
}
pub(crate) struct Gap {
    pub key:Key, pub surfaces:Arc<Surfaces>, inputs:Inputs, depth:PrivateDepth,
    authored:AuthoredMotion, aux:Arc<crate::draw::native_sr_aux_issue::Receipt>,
    registered:usize, parent:ID3D12GraphicsCommandList,
    pub(crate) native_scene:Option<Arc<NativeScene>>,
}
/// Source-domain authority from the actual prepared temporal command. The exact
/// host shader selected by `bound_scale` decodes T129 with T90[0] and uses T90[1]
/// to encode both main RGB outputs. This is not the title's eye-adaptation texture.
pub(crate) struct NativeScene {
    pub(crate) key:Key,
    pub(crate) binding:crate::draw::native_sr_encoder::NativeReadBinding,
    inputs:Inputs,
    registered:usize,
}
impl NativeScene {
    pub(crate) fn color(&self)->&BoundSrv{&self.inputs.color}
    pub(crate) fn current(&self)->bool{lease(self.registered,&self.inputs)}
}
/// frame=logical present/queue entry; recording=draw::State generation. HostList::epoch
/// tracks mutations to resources and is NOT a persistent recording ID.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) struct Key {pub frame:u64, pub recording:u64, pub issue:u64, pub parent:usize}
#[expect(clippy::large_enum_variant, reason = "Calls borrow and carry admission records on the dispatch stack rather than allocating")]
pub(crate) enum Call<'a,'b> {
    #[expect(dead_code, reason = "Only the live selected-source route constructs calls now; the direct probe remains available internally")]
    Direct(Admitted<'b>, &'a mut Result<Produced,String>),
    Late(Reservation<'b>, &'a mut Result<Gap,String>),
}
impl State {
    pub(crate) fn dispatch_to_native_gap(&mut self, list:&HostList, groups:[u32;3], flags:u32,
        r:Reservation<'_>)->Result<Gap,String>{
        let mut out=Err("TAA preparation did not reach the issue; abandon unsent frame".into());
        if self.aux_capture.is_some(){return Err("aux: reentered original dispatch".into())}
        if !r.site.before_bind(self,list){return Err("strict temporal site changed before native bind".into())}
        self.aux_capture=Some(if crate::streamline::strict_router::director::staged::get(r.frame).is_some(){super::super::native_sr_aux_issue::Capture::reference()}else{Default::default()});
        self.dispatch_inner(list,groups[0],groups[1],groups[2],flags,Some(Call::Late(r,&mut out)));
        self.aux_capture=None;
        out
    }
    pub(crate) fn prepared_gap(&mut self, list:&HostList, p:&HostPipeline, groups:[u32;3],
        flags:u32,r:Reservation<'_>)->Result<Gap,String>{
        let [stage]=p.stages.as_slice() else{return Err("not a single compute stage".into())};
        if r.frame==0 || r.issue==0 || r.frame!=crate::passframe::list_frame()
            || !r.surfaces.belongs_to(r.frame) || !p.compute || stage.shader.hash!=TAA || flags!=0
            || groups!=[320,180,1] || stage.translated().threads!=Some([8,8,1])
            || stage.translated().host.split_console_group || unsafe{list.list.GetType()}!=D3D12_COMMAND_LIST_TYPE_DIRECT {
            return Err("wrong primary TAA or frame".into())
        }
        let inputs=self.native_taa_inputs(list,p).ok_or("no sealed physical table")?;
        if !r.site.authored_motion.scoped(r.frame,r.site.hash) || !r.site.authored_motion.matches(&inputs){return Err("native T133 changed between reservation and sealed bind".into())}
        let (registered,heap)=self.sr_heap.ok_or("native table unavailable")?;
        if inputs.recording==0 || self.recording!=inputs.recording || heap!=inputs.heap_id
          || !lease(registered,&inputs) || !inputs.depth.copy.sr_dedicated(){return Err("changed table/recording".into())}
        direct_input(list,&inputs.color,DXGI_FORMAT_R16G16B16A16_FLOAT)?;
        direct_input(list,&inputs.motion,DXGI_FORMAT_R16G16_FLOAT)?;
        let parent:IUnknown=list.list.cast().map_err(|_|"no canonical prefix identity")?;
        let key=Key{frame:r.frame,recording:inputs.recording,issue:r.issue,parent:parent.as_raw() as usize};
        if !r.site.after_bind(self,list,p,key){return Err("strict temporal issue is not the reserved native site".into())}
        // Registers only the same physically issued reservation. No previous camera
        // sample is invented: the owner must revalidate actual F-1 after CPU fills.
        crate::streamline::strict_router::director::provisional_site(key,r.site.hash())?;
        crate::streamline::strict_router::owner()?.capture_camera_binding(self,list,p,groups,key)?;
        let native_scene=if crate::draw::native_sr_encoder::runtime_on(){
            crate::draw::native_sr_encoder::bound_scale(self,list,key.frame,key.recording)
                .map(|binding|Arc::new(NativeScene{key,binding,inputs:inputs.clone(),registered}))
        }else{None};
        let aux=self.auxiliary_at_issue(list,p,key,groups)?;
        let b=&inputs.depth;
        let depth=r.depth.record(list,BoundDepth{list,epoch:list.epoch(),shader:TAA,table_and_dword:(1,32),
            serial:b.copy.serial,actual_resource:&b.copy.texture,actual_srv:&b.srv},INPUT,|l| self.replay(l)).map_err(str::to_string)?;
        if !lease(registered,&inputs){return Err("table invalidated at prefix".into())}
        Ok(Gap{key,authored:r.site.authored_motion.clone(),aux,parent:list.list.clone(),surfaces:r.surfaces,inputs,depth,registered,
            native_scene})
    }
}
impl Gap {
 pub(crate) fn deferred_inputs(&self)->&Inputs{&self.inputs}
 pub(crate) fn attach_deferred_input(&self,st:crate::draw::native_camera_frame::Stamp,id:(crate::draw::native_camera_frame::MotionId,u64,u64,crate::draw::native_camera_frame::calibration::Site))->Result<(),String>{
   use crate::streamline::strict_router::director::bootstrap::collector;
   collector::observe_authored(st,&self.authored);collector::binding(st,id.0,id.1,id.2,id.3,&self.inputs)
 }
}
impl Gap {
    /// Recorded identity, NOT a sample or evidence of submission/completion. Each
    /// Key is a single-use reservation; the output is newly allocated per Key.
    pub(crate) fn selected_motion_binding(&self)->Option<(Key,crate::draw::native_camera_frame::MotionId,&ID3D12Resource,&ID3D12Resource,[u8;32])>{
        (self.current() && self.aux.key==self.key && self.aux.list==self.parent).then(|| (self.key,crate::draw::native_camera_frame::MotionId{
            copy:self.inputs.motion.copy.serial,generation:self.inputs.motion.generation,slot:self.inputs.motion.slot},
            &self.inputs.motion.copy.texture,&self.aux.selected,self.aux.selected_digest))
    }
    pub(crate) fn prefix_is(&self,prefix:&HostList)->bool{
        prefix.list==self.parent && prefix.list.cast::<IUnknown>().is_ok_and(|id|id.as_raw() as usize==self.key.parent)
    }
    /// Precondition: original queued prefix, then this fresh open DIRECT list, then
    /// its suffix; no other list may interpose. Ran original SlotFill, no Execute yet.
    /// No mutation of the prefix or late use of its Rust State.
    pub(crate) fn record_after_fill(&self,side:&HostList,photo:Calibrated<'_>)->Result<RecordedOutput,String>{
        if photo.sequence!=self.key.frame || !photo.linear_hdr || !photo.pre_exposure.is_finite() || photo.pre_exposure<=0.
            || !native_sr::camera_ok(&photo.constants,INPUT) || self.prefix_is(side)
            || unsafe{side.list.GetType()}!=D3D12_COMMAND_LIST_TYPE_DIRECT
            || !lease(self.registered,&self.inputs){return Err("bad sidecar admission, camera or descriptor lease".into())}
        // Prefix::close may restore tracked textures. Register the exact retained copies
        // on the sidecar's OWN tracker before host computes its normal prelude; do not
        // reuse prefix end state or a guessed resource barrier. No guest lookup.
        side.settle(&self.inputs.color.copy,D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 as u32);
        if !self.aux.current() || self.aux.key!=self.key || self.aux.selected==self.inputs.motion.copy.texture
            || photo.constants.mvec_scale!=[1.0/INPUT[0] as f32,1.0/INPUT[1] as f32] {
            return Err("motion: selected resource lease, identity or pixel units changed".into())
        }
        let f=Frame{sequence:photo.sequence,scene:direct_input(side,&self.inputs.color,DXGI_FORMAT_R16G16B16A16_FLOAT)?,
          motion:View{resource:&self.aux.selected,backing:Backing::DedicatedCommitted,extent:INPUT,origin:[0,0],
              subresource:0,format:DXGI_FORMAT_R32G32_FLOAT,state:D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE},
          depth:View{resource:&self.depth.image,backing:Backing::DedicatedCommitted,extent:self.depth.extent,origin:[0,0],
              subresource:0,format:DXGI_FORMAT_R32_FLOAT,state:self.depth.state},
          output:self.surfaces.output_view(),exposure:photo.exposure,constants:photo.constants,
          hdr:photo.linear_hdr,pre_exposure:photo.pre_exposure};
        // No title commands are recorded on this sidecar. There is no title state to replay.
        let sdk=self.surfaces.record_evaluation(side,&f,|_|{})?;
        if !lease(self.registered,&self.inputs){return Err("table lost during SDK recording".into())}
        Ok(sdk)
    }
    pub(crate) fn plan_terminal_side(&self,side:&HostList)->bool{
        !self.prefix_is(side) && self.current() && side.plan_unsent_sr_scene(&self.inputs.color.copy)
    }
    pub(crate) fn terminal_side_unchanged(&self,side:&HostList)->bool{side.planned_sr_scene(&self.inputs.color.copy)}
    pub(crate) fn reopen_terminal_side(&self,side:&HostList)->Result<(),String>{side.reopen_planned_sr_side(&self.inputs.color.copy)}
    pub(crate) fn lighting_scene_is(&self,actual:&ID3D12Resource,generation:u64)->bool{
        generation!=0 && self.inputs.color.generation==generation && &self.inputs.color.copy.texture==actual && self.current()
    }
    pub(crate) fn current(&self)->bool{self.aux.current() && lease(self.registered,&self.inputs)}
}
