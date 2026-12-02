//! Facts produced by actual descriptor publication; no inference from an empty retention slot.
use super::{HostHeap,View};
use crate::resource::HostTexture;
use std::sync::Arc;
use victory_shader::ResourceType;
use windows::Win32::Graphics::Direct3D12::*;
// Called only for an explicitly authored, null, counterless texture UAV.
// Never infer a null from an empty retention slot or a failed resource lookup.
pub(super) fn null_uav_format(format:i32,site:(u8,u32,u32))->bool {
    // DXGI_FORMAT_R32_UINT at a positively identified optional store of this
    // native resolve. The main, mask and history must still be real textures.
    matches!(format,2|10|61) || (format==42 && matches!(site,(1,152,11)|(1,120,17)|(1,128,19)))
}
#[cfg(test)]
#[test]
fn keep_authored_r32uint_null_at_optional_outputs(){
    for optional in [(1,152,11),(1,120,17),(1,128,19)] {
        assert!(null_uav_format(42,optional));
    }
    for wrong in [(1,160,12),(1,136,10),(1,144,13),(0,152,11),(1,152,17),(1,128,17)] {
        assert!(!null_uav_format(42,wrong));
    }
    assert!(!null_uav_format(0,(1,152,11)));
    assert!(null_uav_format(10,(1,160,12)));
}
pub(crate) enum Facts{Null,Read(ID3D12Resource),Uav(Arc<HostTexture>,u32)}
pub(crate) struct Live{pub(crate) facts:Facts}
impl Live{
    pub(crate) fn current(&self,h:&HostHeap,i:u32)->bool{
        let kept=h.kept_in(i);
        match &self.facts{Facts::Null=>kept.is_none(),Facts::Read(r)=>kept.as_ref()==Some(r),
            Facts::Uav(copy,_)=>kept.as_ref()==Some(&copy.texture)}
    }
    pub(crate) fn null()->Self{Self{facts:Facts::Null}}
    pub(crate) fn cb(h:&HostHeap,i:u32)->Option<Self>{
        let r=h.kept_in(i)?;
        (unsafe{r.GetDesc()}.Dimension==D3D12_RESOURCE_DIMENSION_BUFFER).then_some(Self{facts:Facts::Read(r)})
    }
}
pub(super) fn typed_uav(guest:crate::object::This,actual:&ID3D12Resource,d:Option<&D3D12_UNORDERED_ACCESS_VIEW_DESC>)->Option<Facts>{
    let copy=crate::resource::made_copy(guest)?;let d=d?;
    if &copy.texture!=actual || !copy.sr_dedicated() || copy.base!=0 || copy.tiled.is_some() ||
        d.ViewDimension!=D3D12_UAV_DIMENSION_TEXTURE2D{return None}
    let r=unsafe{actual.GetDesc()};let u=unsafe{d.Anonymous.Texture2D};
    if r.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D || r.MipLevels!=1 || r.DepthOrArraySize!=1 ||
        r.SampleDesc.Count!=1 || r.SampleDesc.Quality!=0 || r.Format!=d.Format || u.PlaneSlice!=0 || u.MipSlice!=0{return None}
    Some(Facts::Uav(copy,u32::try_from(d.Format.0).ok()?))
}
pub(super) fn published(kind:ResourceType,view:&View,live:Option<ID3D12Resource>,actual_null:bool,uav:Option<Facts>)->Option<Live>{
    if crate::draw::view_kind(view)!=Some(kind) || matches!(view,View::Unordered(_,counter,_) if *counter!=0){return None}
    let facts=match (kind,live,uav) {
        (ResourceType::Uav,Some(r),Some(Facts::Uav(copy,fmt))) if r==copy.texture=>Facts::Uav(copy,fmt),
        (ResourceType::Srv,Some(r),_)=>Facts::Read(r),
        // Original input specifically names a null resource, and the typed null
        // path actually ran. Untracked guest records and failed non-null views do not qualify.
        (_,None,_) if actual_null && matches!(view,View::Shader(0,Some(d)) if d[1]==4)=>Facts::Null,
        _=>return None};
    Some(Live{facts})
}
