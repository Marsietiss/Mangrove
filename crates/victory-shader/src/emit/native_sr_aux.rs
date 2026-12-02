//! Sidecar DXIL for the observed native TAA resolve. No dispatch or replacement of the original.
use super::{Container, FourCC, HostShader, emit_program_aux};
use crate::{ShaderError, gfx10::Fields, ir, native::{HwStage, NativeProgram, ResourceType, RootType, StageIo, UsedResource}, resource::{Resources, Role, Site, Source}, structure};
use std::collections::{BTreeMap, BTreeSet};

const HASH: &str = "df11dcd012cd7382";
const UAV: [(u32,u32);6] = [(120,17),(128,19),(136,10),(144,13),(152,11),(160,12)];
fn no(what: &'static str) -> ShaderError { ShaderError::Unsupported {offset:0,what} }
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct WriteSite {
    pub guest_byte_offset: usize,
    pub table_dword: u32,
    pub register: u32,
}
#[derive(Clone,Debug)]
pub struct Variant {
    /// Identical host ABI; only dxil differs from the selected original.
    pub shader: HostShader,
    /// Includes u17/u19/u11 if the code stores to them.
    pub writes: Vec<WriteSite>,
    /// Issue owner must establish non-aliasing for these actual views.
    pub bindings: Vec<UsedResource>,
    pub container_blake3: [u8;32],
}
pub(super) struct Plan {
    sites: BTreeMap<Site,WriteSite>,
    bindings: Vec<UsedResource>,
}
impl Plan {
    fn new(n:&NativeProgram,p:&ir::Program,r:&Resources)->Result<Self,ShaderError>{
        if !matches!(n.io,StageIo::Cs(cs) if cs.threads == [8,8,1]) || n.stage != HwStage::Cs
          || !r.root_indexed_views.is_empty() || !r.bvh.is_empty() || !r.waterfall.loads.is_empty() {
            return Err(no("aux: not a fixed-table 8x8 compute form"));
        }
        let mut declared=Vec::new();
        for u in n.used.iter().filter(|u|u.kind==ResourceType::Uav){
            if u.root != RootType::Table || u.slot != 1 || u.dwords != 8 || u.stride != 4 {
                return Err(no("aux: unexpected UAV metadata"));
            }
            declared.push((u.table_offset_dwords,u.lower_bound));
        }
        declared.sort_unstable();
        if declared.as_slice()!=UAV {return Err(no("aux: ambiguous/missing native UAV ranges"))}
        let mut sites=BTreeMap::new();
        let mut bindings=Vec::new();
        let mut desc_sites=BTreeSet::new();
        for d in &r.descriptors {
            if d.role==Role::Sampler {
                if !matches!(d.source,Source::Constant(_)) {return Err(no("aux: non-immediate sampler"))}
                continue;
            }
            if !desc_sites.insert(d.site){return Err(no("aux: duplicate operand provenance"))}
            let Source::Loaded {load,first}=d.source else {return Err(no("aux: computed, merged, or raw descriptor"))};
            let mut addr=r.scalar.iter().filter(|(site,_)| *site==load).map(|x|x.1);
            let a=addr.next().ok_or_else(||no("aux: no scalar load origin"))?;
            let base=n.layout.get(a.param).ok_or_else(||no("aux: non-root descriptor origin"))?;
            if addr.next().is_some() || a.dynamic.is_some() || a.offset%4!=0 || base.root!=RootType::Table {
                return Err(no("aux: nonconstant or non-table descriptor index"));
            }
            let dw=(a.offset/4).checked_add(first.into()).ok_or_else(||no("aux: descriptor index overflow"))?;
            if dw%8!=0{return Err(no("aux: not at 32-byte entry start"))}
            let mut entries=n.used.iter().filter(|u|u.root==RootType::Table && u.slot==base.slot &&
                u.user_data==base.user_data && u.table_offset_dwords==dw);
            let u=*entries.next().ok_or_else(||no("aux: exact range missing"))?;
            if entries.next().is_some(){return Err(no("aux: overlapping used resources"))}
            if !bindings.contains(&u){bindings.push(u)}
            let inst=&p.blocks[d.site.0].insts[d.site.1];
            if u.kind==ResourceType::Uav {
                if inst.name()!="image_store" || !inst.writes.is_empty() ||
                    !matches!(inst.fields,Fields::Image{dim:1,dmask:15,tfe:false,lwe:false,sampler:None,..}) {
                    return Err(no("aux: unsupported access to TAA UAV"));
                }
                sites.insert(d.site,WriteSite {guest_byte_offset:inst.machine.offset,table_dword:dw,register:u.lower_bound});
            } else if !matches!(u.kind,ResourceType::Srv|ResourceType::Cbv) ||
                inst.name().contains("store") || inst.name().contains("atomic") {
                return Err(no("aux: non-UAV resource not read-only"));
            }
        }
        for (b,block) in p.blocks.iter().enumerate(){for (i,inst) in block.insts.iter().enumerate(){
            let tracked=desc_sites.contains(&(b,i));
            match inst.fields {
                Fields::Flat{..}|Fields::Exp{..}|Fields::Ds{gds:true,..} => return Err(no("aux: raw/global/unbound access")),
                Fields::Buffer{..}|Fields::Image{..} if !tracked => return Err(no("aux: missing resource provenance")),
                Fields::Smem{..} if !tracked => {
                    if !inst.name().starts_with("s_load_dword") ||
                        !r.scalar.iter().any(|(s,a)| *s==(b,i) && a.dynamic.is_none() &&
                            n.layout.get(a.param).is_some_and(|q|q.root==RootType::Table)){
                        return Err(no("aux: unclassified scalar memory access"));
                    }
                }
                _=>{}
            }
        }}
        for reg in [10,13,12] {if !sites.values().any(|s|s.register==reg){return Err(no("aux: missing required store candidate"))}}
        Ok(Self {sites,bindings})
    }
}

/// Fresh for every lowering attempt, including phi retries. Verify every
/// site's arrival at the real guarded DXIL float-store emitter.
pub(super) struct Attempt<'a> {plan:&'a Plan, omit:bool, seen:BTreeSet<Site>}
impl<'a> Attempt<'a> {
    pub(super) fn new(plan:&'a Plan,omit:bool)->Self {Self{plan,omit,seen:BTreeSet::new()}}
    pub(super) fn store(&mut self,site:Site)->Result<bool,&'static str>{
        let w=self.plan.sites.get(&site).ok_or("aux: unclassified DXIL float store")?;
        if !self.seen.insert(site){return Err("aux: duplicate lowering of a store")}
        Ok(self.omit && w.table_dword==160 && w.register==12)
    }
    pub(super) fn expected(&self)->usize {self.plan.sites.values().filter(|w|!self.omit || w.register!=12).count()}
    pub(super) fn done(&self)->bool {self.seen.len()==self.plan.sites.len()}
}

/// Never enters the ordinary on-disk cache. Refuse other lowering forms
/// unless the audited reference actually equals the selected host shader.
pub fn generate(container:&[u8],selected:&HostShader)->Result<Variant,ShaderError>{
    let digest=blake3::hash(container);
    if container.len()!=7228 || &digest.to_hex()[..16]!=HASH || selected.stage!=HwStage::Cs {
        return Err(no("aux: wrong native container"));
    }
    let c=Container::parse(container)?;
    let part=c.part(FourCC::DXIL).or(c.part(FourCC::ACCC)).ok_or_else(||no("aux: missing program payload"))?;
    let programs=crate::native_programs(part.data)?;
    let [native]=programs.as_slice() else{return Err(no("aux: multiple program records"))};
    super::with_program(HASH,||super::with_wave_pairs_of(super::wave_pairs_only(HASH),||
        super::with_wave_wide(super::wave_wide_only(HASH),||{
            let (shader,plan)=for_program(&c,native,selected)?;
            Ok(Variant {shader, writes:plan.sites.into_values().collect(), bindings:plan.bindings,container_blake3:*digest.as_bytes()})
        })))
}
fn for_program(c:&Container,n:&NativeProgram,chosen:&HostShader)->Result<(HostShader,Plan),ShaderError>{
    let p=crate::spill::build(n)?;
    let st=structure::structure(&p)?;
    let r=crate::resource::track(&p,&n.layout,n.stage,Some(&st))?;
    let io=crate::io::raise(&p,n)?;
    let plan=Plan::new(n,&p,&r)?;
    let (orig,_) = emit_program_aux(c,n,&p,&st,&io,&r,Some((&plan,false)))?;
    if orig!=*chosen{return Err(no("aux: canonical reference differs from selected pipeline shader"))}
    let (mut alt,_) = emit_program_aux(c,n,&p,&st,&io,&r,Some((&plan,true)))?;
    if alt.dxil==orig.dxil{return Err(no("aux: no change to DXIL"))}
    let dxil=std::mem::replace(&mut alt.dxil,orig.dxil.clone());
    if alt!=orig{return Err(no("aux: shader/root ABI changed"))}
    alt.dxil=dxil;
    Ok((alt,plan))
}

/// Owned evidence from the *actual* materialized native descriptors, never
/// inferred from the guest pointer or from a missing retained COM resource.
/// A committed allocation owns its backing exclusively. Placed ranges below
/// refer to one physical heap; tiled/reserved, overlapping or unknown
/// backing is not admissible. Object/heap ids must stay retained throughout.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Storage {
    /// Known COM object; its storage is not asserted committed. Disjoint only against a proved committed other.
    Object {object:usize},
    Committed { object:usize },
    Placed { object:usize, heap:usize, first:u64, bytes:u64 },
    ExplicitNull, Unknown,
}
impl Storage {
    fn object(self)->Option<usize>{match self{
        Self::Committed{object}|Self::Object{object} if object!=0 => Some(object),
        Self::Placed{object,heap,first,bytes} if object!=0 && heap!=0 && bytes!=0 && first.checked_add(bytes).is_some()=>Some(object),
        _=>None
    }}
    fn apart(self,r:Self)->bool{
        if self==Self::ExplicitNull || r==Self::ExplicitNull{return true}
        if !self.object().zip(r.object()).is_some_and(|(a,b)|a!=b){return false}
        match (self,r) {
            (Self::Placed{heap:a,first:x,bytes:n,..},Self::Placed{heap:b,first:y,bytes:m,..})=>
                a!=b || x+n<=y || y+m<=x,
            (Self::Object{..},b)|(b,Self::Object{..})=>matches!(b,Self::Committed{..}),
            _=>true,
        }
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct ExactView {
    pub table:u8,pub dword:u32,pub kind:ResourceType,pub reg:u32,
    pub storage:Storage,
    /// View extent for ordinary, single-plane, one-sample TEXTURE2D at mip 0;
    /// None for buffers and all other view types.
    pub tex2d:Option<([u32;2],u32)>,
}
#[derive(Debug,PartialEq,Eq)]
pub struct Admitted { main_object:usize, history_object:usize, mask_object:usize }
impl Variant {
    /// Call only with one sealed table set from the dispatch being routed.
    /// The expected main resource is independently identified by the issue
    /// owner; the certificate does not observe or retroactively prove a draw.
    pub fn admit_views(&self,groups:[u32;3],expected_main:usize,rows:&[ExactView])->Option<Admitted>{
        if groups!=[320,180,1] || expected_main==0 || rows.len()!=self.bindings.len(){return None}
        for u in &self.bindings{
            let mut it=rows.iter().filter(|r|r.table==u.slot && r.dword==u.table_offset_dwords &&
                r.kind==u.kind && r.reg==u.lower_bound);
            let r=it.next()?;
            if !(r.storage==Storage::ExplicitNull || r.storage.object().is_some()) || it.next().is_some(){return None}
        }
        let get=|dw,reg,fmt| ->Option<&ExactView>{rows.iter().find(|r|r.table==1 && r.dword==dw &&
            r.kind==ResourceType::Uav && r.reg==reg && r.tex2d==Some(([2560,1440],fmt)) && r.storage.object().is_some())};
        let m=get(160,12,10)?;let h=get(136,10,10)?;let k=get(144,13,61)?;
        if m.storage.object()!=Some(expected_main) || !h.storage.apart(k.storage) ||
            !rows.iter().filter(|r|!(r.table==1 && r.dword==160)).all(|r|m.storage.apart(r.storage)){return None}
        Some(Admitted{main_object:expected_main,history_object:h.storage.object()?,mask_object:k.storage.object()?})
    }
}

#[cfg(test)]
mod tests;
