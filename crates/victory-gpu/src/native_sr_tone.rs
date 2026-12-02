//! Offline review component. Not an active renderer route. See PREREQUISITES.md.
//! Call *instead of* the original tone draw, immediately after normal prepare, only
//! once strict frame admission has independently proved every shader/side-effect gate.
use super::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
};
use windows::core::IUnknown;

const SIZE: [u32; 2] = [3840, 2160];
const SOURCE_SLOT: u8 = 1;
const HDR_DWORD: u32 = 304;
const STAGE: &str = "6318f669e4f17d65";
const VS: &str = "7affbd5bbaa830f3";

fn same_device(host: &crate::host::Host, texture: &ID3D12Resource) -> bool {
    let mut device: Option<ID3D12Device> = None;
    // Query the device of this retained COM resource; no raw title handles.
    if unsafe { texture.GetDevice(&mut device) }.is_err() { return false; }
    match (device.and_then(|x| x.cast::<IUnknown>().ok()), host.device.cast::<IUnknown>().ok()) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// The actual packed frame produced by the original tone shader on this list.
/// It is a private committed 4K texture, in PIXEL_SHADER_RESOURCE state. It is
/// not the 8-bit HUD input, not dithered by the spatial pass, and not presented.
pub(crate) struct PackedTone(pub(crate) ID3D12Resource);

fn last_vertex_end(first:u32,count:u32,stride:u32,offset:u32,bytes:u32)->Option<u32>{
    if count==0 || bytes==0 || stride==0 || offset.checked_add(bytes)?>stride{return None}
    first.checked_add(count-1)?.checked_mul(stride)?.checked_add(offset)?.checked_add(bytes)
}
impl State {
    /// Prepare still binds the stock vertex views and stock shader; both
    /// alternatives see these exact inputs. Reject unsupported or short views.
    pub(super) fn bounded_tone_ia(&self,p:&crate::pipeline::host::HostPipeline,args:[u32;4])->bool{
        if args!=[3,1,3,0] || !matches!(self.topology,4|5) || self.sample_mask.is_some(){return false}
        if p.slots==0{return p.inputs.is_empty()}
        if p.slots!=1 || p.inputs.is_empty(){return false}
        let v=self.vertex[0];
        if v.address==0 || v.size==0{return false}
        let Some(shadow)=crate::shadow::find_any(v.address,u64::from(v.size))else{return false};
        shadow.left(v.address)>=u64::from(v.size) && shadow.gpu(v.address)!=0 &&
          p.inputs.iter().all(|i|{
            i.slot==0 && !i.per_instance && crate::resource::element(i.format).is_some_and(|(bytes,_)|
                last_vertex_end(args[2],args[0],v.stride,i.offset,bytes as u32).is_some_and(|end|end<=v.size))
          })
    }
    /// Synchronous list recording. The caller owns the freshly evaluated host SR
    /// texture and the prior UAV->PS-SRV transition and cross-list dependencies.
    /// No title compute/graphics pass is issued on an error. Strict callers must
    /// abandon the frame (never fall through to a native upscaler).
    pub(crate) fn record_prepared_sr_tone(
        &mut self, list: &HostList, sequence: u64,
        outputs: &crate::streamline::native_sr::surfaces::PrimarySurfaces, args: [u32; 4],
    ) -> Result<PackedTone, String> {
        let scene = &outputs.hdr;
        let fail = "strict SR: unverified tone draw";
        let host = crate::host::host().ok_or(fail)?;
        let p = crate::pipeline::host_pipeline(self.pipeline as This).ok_or(fail)?;
        let [vs, ps] = p.stages.as_slice() else { return Err(fail.into()); };
        let [vp] = self.viewports.as_slice() else { return Err(format!("tone coverage: viewport_count={}",self.viewports.len())); };
        let [sc] = self.scissors.as_slice() else { return Err(format!("tone coverage: scissor_count={}",self.scissors.len())); };
        let [old] = self.targets.as_slice() else { return Err(format!("tone target allocation: color_count={}",self.targets.len())); };
        let old = crate::resource::made_copy(*old as This).ok_or("tone target allocation: no live owned RTV resource")?;
        let old_desc = unsafe { old.texture.GetDesc() };
        if p.compute || p.mesh || p.rects || self.depth != 0 || !self.bounded_tone_ia(p,args)
            || vs.shader.hash != VS || ps.shader.hash != STAGE {
            return Err(format!("tone geometry: compute={} mesh={} rects={} DSV={} topology={} inputs={} args={args:?} shaders={}/{}",
                p.compute,p.mesh,p.rects,self.depth!=0,self.topology,p.slots,vs.shader.hash,ps.shader.hash));
        }
        if self.host_pipeline != p.pso.as_raw() as usize || self.host_roots[0] != p.root.as_raw() as usize
            || !self.host_heaps_set || self.host_heaps != self.heaps {
            return Err(format!("tone prepared state: pso_equal={} root_equal={} heaps_set={} heaps_equal={}",
                 self.host_pipeline==p.pso.as_raw() as usize,self.host_roots[0]==p.root.as_raw() as usize,
                 self.host_heaps_set,self.host_heaps==self.heaps));
        }
        if (vp.TopLeftX, vp.TopLeftY, vp.Width, vp.Height) != (0., 0., 2560., 1440.)
            || (sc.left, sc.top, sc.right, sc.bottom) != (0, 0, 2560, 1440) {
            return Err(format!("tone coverage: viewport={:?} scissor={:?}",
                 (vp.TopLeftX,vp.TopLeftY,vp.Width,vp.Height,vp.MinDepth,vp.MaxDepth),(sc.left,sc.top,sc.right,sc.bottom)));
        }
        if old_desc.Format != DXGI_FORMAT_R10G10B10A2_UNORM || (old_desc.Width, old_desc.Height) != (2560, 1440) {
            return Err(format!("tone target allocation: {}x{} fmt={}",old_desc.Width,old_desc.Height,old_desc.Format.0))
        }
        let vp = *vp;
        let sd = unsafe { scene.GetDesc() };
        if !same_device(host, scene) || sd.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
            || sd.Format != DXGI_FORMAT_R16G16B16A16_FLOAT
            || (sd.Width, sd.Height) != (u64::from(SIZE[0]), SIZE[1])
            || sd.DepthOrArraySize != 1 || sd.MipLevels != 1
            || sd.SampleDesc.Count != 1 || sd.SampleDesc.Quality != 0
            || sd.Flags.contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE) {
            return Err("strict SR: incompatible full-resolution scene".into());
        }
        let t = ps.translated();
        let bound: Vec<_> = t.used.iter().filter(|u| u.root == RootType::Table && u.slot == SOURCE_SLOT).copied().collect();
        // Accept only the recorded single SRV at +304 and bounded non-writable PS table.
        let valid: Vec<_> = bound.iter().filter(|u| u.table_offset_dwords == HDR_DWORD).collect();
        if t.stores || t.stores_by_address || valid.len() != 1 || valid[0].kind != ResourceType::Srv || valid[0].lower_bound != 85
            || bound.iter().any(|u| u.kind == ResourceType::Uav || u.table_offset_dwords % 8 != 0)
            || !bound.iter().any(|u| u.kind == ResourceType::Cbv)
            || !t.host.root_indexed_views.is_empty()
            || !matches!(self.roots_ref(false).get(1), Some(Root::Table(_))) {
            return Err("strict SR: ambiguous/dynamic scene table".into());
        }
        let (param, dwords) = ps.user_data.ok_or("tone dynamic table root: no reflected parameter")?;
        let mut words = t.host.user_data.iter().filter(|u| u.slot == SOURCE_SLOT && u.root == RootType::Table);
        let word = words.next().ok_or("tone dynamic table root: no reflected table bind")?;
        if words.next().is_some() || word.index >= dwords || word.dword != 0 {
            return Err(format!("tone dynamic table root: unexpected parameter word index={} dwords={dwords} offset={}",word.index,word.dword))
        }
        // Output chosen when the frame was reserved, so the spatial list may
        // already reference it even though the CPU records this draw later.
        if !outputs.reserve_tone(sequence) { return Err("strict SR: duplicate or mismatched tone producer".into()); }
        let target = outputs.packed.clone();
        let heap = &outputs.rtv;
        let rtv = unsafe { heap.GetCPUDescriptorHandleForHeapStart() };
        let plan = TablePlan::new(&bound, &[]);
        let made = self.tables_core(list, &plan, false, &[], Some(scene));
        let [(SOURCE_SLOT, first)] = &made[..] else { return Err("strict SR: no isolated tone table".into()); };
        if *first == u32::MAX { return Err("strict SR: tone table allocation failed".into()); }
        let dstvp = D3D12_VIEWPORT { Width: SIZE[0] as f32, Height: SIZE[1] as f32, ..vp };
        let rect = RECT { left: 0, top: 0, right: SIZE[0] as i32, bottom: SIZE[1] as i32 };
        list.keep(scene);
        list.keep(&target);
        list.keep(heap);
        unsafe {
            list.list.SetGraphicsRoot32BitConstant(param, *first, word.index);
            if outputs.is_staged(){list.list.ResourceBarrier(&[crate::host::transition(&target,D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,D3D12_RESOURCE_STATE_RENDER_TARGET)])}

            list.list.OMSetRenderTargets(1, Some(&rtv), false, None);
            list.list.RSSetViewports(&[dstvp]);
            list.list.RSSetScissorRects(&[rect]);
            {use crate::streamline::strict_router::director::staged as ds; if !ds::write(sequence,list,ds::Way::Strict,ds::Op::Tone){list.list.DrawInstanced(args[0], args[1], args[2], args[3]);}}
            list.list.ResourceBarrier(&[crate::host::transition(&target,
                D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE)]);
        }
        self.replay(list); // invalidates cached root/PSO/heaps and restores normal RTV/scissor
        Ok(PackedTone(target))
    }
}

#[cfg(test)]
mod native_raster_tests {
    use super::*;
    #[test] fn three_stock_strip_vertices_use_first_three_offset(){
        assert_eq!(last_vertex_end(3,3,16,0,16),Some(96));
        assert_eq!(last_vertex_end(3,3,16,4,4),Some(88));
    }
    #[test] fn stock_strip_ia_fails_closed_on_straddled_missing_and_overflowing_views(){
        for (a,b,c,d,e) in [(3,0,16,0,16),(3,3,0,0,16),(3,3,16,14,4),(u32::MAX,3,16,0,4),(3,3,u32::MAX,0,4)]{
            assert_eq!(last_vertex_end(a,b,c,d,e),None)
        }
    }
}
