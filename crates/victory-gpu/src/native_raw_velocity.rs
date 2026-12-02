//! Positive RTV lineage to the exact two native resources seeded from real shader bindings.
//! No dispatch, image access or patch to game shaders. A binding is NOT a pixel-level write proof.
use super::*;
pub(super) struct Target {
    owner:ID3D12Resource, serial:u64, slot:usize, source:&'static str, rt_flags:u8,
}
pub(super) struct Rtv {
    targets:Vec<Target>, stages:Vec<(&'static str,[u8;32],[u8;32])>,
    state:String,stencil:Option<u32>,sample:Option<u64>,bounds:Option<[f32;2]>,
    topology:u32,views:usize,scissors:usize,shape:[u32;3],pso:ID3D12PipelineState,
}
pub(super) fn capture(s:&State,kind:&str,shape:[u32;3])->Option<Rtv>{
    if kind=="dispatch" || !s.targets_set || s.target_handles.is_empty(){return None}
    let (colors,_)=s.host_targets.as_ref()?;
    if !colors.iter().any(|(raw,_)|*raw!=0 && (RAW.iter().any(|x|x.load(Acquire)==*raw)||scene_active(*raw))){return None}
    let p=crate::pipeline::host_pipeline(s.pipeline as crate::object::This)?;
    if p.compute || s.host_pipeline!=p.pso.as_raw() as usize || colors.len()!=s.target_handles.len(){return None}
    let mut targets=Vec::new();
    for (slot,(binding,&handle)) in colors.iter().zip(&s.target_handles).enumerate(){
        if binding.0==0{continue}
        let index=if scene_active(binding.0) && scene_room(){2}
            else if !RTV_FULL.load(Acquire) && let Some(i)=RAW.iter().position(|x|x.load(Acquire)==binding.0){i}
            else{continue};
        let rt_flags=p.scene_rt_flags.get(slot).copied().unwrap_or(0);
        if index==2 && (!matches!(kind,"draw"|"indexed"|"mesh"|"indirect_arguments_unknown") || rt_flags&7==0){continue}
        let Some(r)=crate::descriptor::rtv_record(handle) else{continue};
        let Some(d)=r.desc() else{continue};
        if d.ViewDimension!=D3D12_RTV_DIMENSION_TEXTURE2D || d.Format.0!=[34,16,10][index]
           || unsafe{d.Anonymous.Texture2D.MipSlice!=0 || d.Anonymous.Texture2D.PlaneSlice!=0} {continue}
        let Some(c)=crate::resource::made_copy(r.resource) else{continue};
        let a=unsafe{c.texture.GetDesc()};
        if binding.1!=r.key() || binding.0!=c.texture.as_raw() as usize || c.base!=0 || c.tiled.is_some()
          || a.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D || a.Format!=d.Format || a.Width!=2560 || a.Height!=1440
          || a.DepthOrArraySize!=1 || a.MipLevels!=1 || a.SampleDesc.Count!=1 || a.SampleDesc.Quality!=0{continue}
        targets.push(Target{owner:c.texture.clone(),serial:c.serial,slot,source:["sdk_rg16","upstream_rg32","df11_scene"][index],rt_flags});
    }
    if targets.is_empty(){return None}
    let stages=p.stages.iter().map(|v|(v.shader.stage,v.shader.full_hash,
        *blake3::hash(&v.translated().host.dxil).as_bytes())).collect();
    Some(Rtv{targets,stages,state:p.state.clone(),stencil:s.stencil,sample:s.sample_mask,bounds:s.depth_bounds,
       topology:s.topology,views:s.viewports.len(),scissors:s.scissors.len(),shape,pso:p.pso.clone()})
}
impl Rtv{
    pub(super) fn limit(&mut self,raw:bool,scene:bool)->(bool,bool){
        self.targets.retain(|t|if t.source=="df11_scene"{scene && scene_active(t.owner.as_raw() as usize)}else{raw});
        (self.targets.iter().any(|t|t.source!="df11_scene"),self.targets.iter().any(|t|t.source=="df11_scene"))
    }
    #[expect(clippy::too_many_arguments, reason="records draw identity and exact queue submission coordinates without conflating them")]
    pub(super) fn sent(self,f:u64,seq:u64,kind:&str,queue:usize,fence:u64,idx:usize,order:u64,list:usize){
        for t in &self.targets{
            let raw=t.owner.as_raw() as usize;
            if t.source=="df11_scene"{
                if scene_active(raw) && let Some((_,ps,hs))=self.stages.iter().find(|(s,_,_)|*s=="pixel"){
                    tracing::info!(target:"victory_gpu::native_taa",frame=f,seq,kind,queue,fence,list_index=idx,submit_call=order,list,
                    owner=raw,copy_serial=t.serial,mrt=t.slot,rtv_flags=t.rt_flags,stage_full=%blake3::Hash::from_bytes(*ps),host_blake3=%blake3::Hash::from_bytes(*hs),
                    "NTSRAD_RTV submitted RGB-enabled target; no pixel coverage or completion proof");}
                continue; // never publish a scene target as a raw-velocity collector observation
            }
            if matches!(kind,"draw"|"indexed"|"mesh") && let Some((_,ps,_))=self.stages.iter().find(|(name,_,_)|*name=="pixel"){
                use crate::streamline::strict_router::director::bootstrap::collector as c;
                let mut h=blake3::Hasher::new();h.update(b"issued-raw-stage-kind-v1");
                for (name,a,b) in &self.stages{h.update(&(name.len() as u64).to_le_bytes());h.update(name.as_bytes());h.update(a);h.update(b);}
                h.update(self.state.as_bytes());h.update(kind.as_bytes());h.update(&(t.slot as u64).to_le_bytes());h.update(&self.topology.to_le_bytes());
                h.update(format!("{:?}/{:?}/{:?}",self.stencil,self.sample,self.bounds).as_bytes());
                c::draw(f,c::SitePos{queue,fence,index:idx,list,seq},&t.owner,t.serial,*h.finalize().as_bytes(),*ps);
            }
            tracing::info!(target:"victory_gpu::native_taa",frame=f,seq,kind,queue,fence,list_index=idx,submit_call=order,list,
              resource=raw,copy_serial=t.serial,slot=t.slot,field=t.source,
              pso=self.pso.as_raw() as usize,stages=?self.stages,state=%self.state,stencil_ref=?self.stencil,
              sample_override=?self.sample,depth_bounds=?self.bounds,topology=self.topology,
              viewport_count=self.views,scissor_count=self.scissors,shape=?self.shape,
              "NTRAW_RTV physical candidate submitted; no shader-write, coverage, or GPU completion proof");
        }
    }
}
