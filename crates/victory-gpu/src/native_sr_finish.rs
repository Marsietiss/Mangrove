//! Strict native SR display finish. Replaces (does not execute) the native
//! spatial draw. Source and destination must already be the same extent.
use super::*;
use crate::streamline::native_sr::surfaces::PrimarySurfaces;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCSTR;
use victory_shader::dxbc::{Container,FourCC};
use std::{ffi::{CStr,CString},sync::{Mutex,OnceLock}};
const PS: &str = "4f4ec7b16673362f";
const VS: &str = "0309a446e1a48352";
struct Shader { pixel:Vec<u8>, root:Vec<u8> }
fn shader()->Result<&'static Shader,String>{
    static SHADER:OnceLock<Result<Shader,String>>=OnceLock::new();
    SHADER.get_or_init(||{
        let (pixel,root)=crate::native_dxc_runtime::compile_finish(include_bytes!("native_sr_finish.hlsl"))?;
        if !is_dxil(&pixel)||root.len()<32{return Err("DXC did not produce the authored finish shader and paired root".into())}
        Ok(Shader{pixel,root})
    }).as_ref().map_err(Clone::clone)
}
pub(crate) fn preflight()->Result<(),String>{
    shader().map(|_|()).map_err(|e|format!("native SR finish needs the verified runtime DXC compiler and validator: {e}"))
}
fn is_dxil(data:&[u8])->bool{
    Container::parse(data).ok().is_some_and(|c|c.part(FourCC::DXIL).is_some())
}
/// Descriptor captured at creation of the actual stock PSO. No changes to
/// primitive, culling/winding, depth/stencil, sample mask or IA layout. Its
/// null DSV is verified at the actual draw, not inferred from these flags.
pub(crate) struct FinishRaster {
    raster:D3D12_RASTERIZER_DESC, depth:D3D12_DEPTH_STENCIL_DESC,
    dsv:DXGI_FORMAT, sample_mask:u32, input:Vec<FinishInput>, strip_cut:D3D12_INDEX_BUFFER_STRIP_CUT_VALUE,
}
struct FinishInput { name:CString, index:u32, format:DXGI_FORMAT, slot:u32, offset:u32,
                     class:D3D12_INPUT_CLASSIFICATION, step:u32 }
impl FinishRaster {
    pub(crate) fn is_stock_output(d:&D3D12_GRAPHICS_PIPELINE_STATE_DESC,depth_bounds:bool)->bool{
        let b=&d.BlendState.RenderTarget[0];
        d.NumRenderTargets==1 && d.RTVFormats[0]==DXGI_FORMAT_R8G8B8A8_UNORM &&
        !d.BlendState.AlphaToCoverageEnable.as_bool() && !b.BlendEnable.as_bool() &&
        !b.LogicOpEnable.as_bool() && b.RenderTargetWriteMask==D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8 &&
        !d.DepthStencilState.StencilEnable.as_bool() && !depth_bounds &&
        d.SampleDesc.Count==1 && d.SampleDesc.Quality==0 && (d.SampleMask&1)!=0 &&
        d.RasterizerState.ForcedSampleCount==0 && d.RasterizerState.FillMode==D3D12_FILL_MODE_SOLID &&
        d.RasterizerState.ConservativeRaster==D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF &&
        d.PrimitiveTopologyType==D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE &&
        d.GS.BytecodeLength==0 && d.HS.BytecodeLength==0 && d.DS.BytecodeLength==0
    }
    /// Caller supplies the graphics creator's live owned semantic strings and
    /// input array; clone them before that PSO construction scope goes away.
    pub(crate) unsafe fn capture(d:&D3D12_GRAPHICS_PIPELINE_STATE_DESC,depth_bounds:bool)->Option<Self>{
        if !Self::is_stock_output(d,depth_bounds) || d.InputLayout.NumElements>16{return None}
        let n=d.InputLayout.NumElements as usize;
        let mut input=Vec::with_capacity(n);
        if n>0{
            if d.InputLayout.pInputElementDescs.is_null(){return None}
            for e in unsafe{std::slice::from_raw_parts(d.InputLayout.pInputElementDescs,n)}{
                if e.SemanticName.0.is_null() || e.InputSlot>=32 ||
                   e.InputSlotClass!=D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA || e.InstanceDataStepRate!=0{return None}
                input.push(FinishInput{name:unsafe{CStr::from_ptr(e.SemanticName.0.cast())}.to_owned(),index:e.SemanticIndex,
                     format:e.Format,slot:e.InputSlot,offset:e.AlignedByteOffset,class:e.InputSlotClass,step:e.InstanceDataStepRate});
            }
        }
        Some(Self{raster:d.RasterizerState,depth:d.DepthStencilState,dsv:d.DSVFormat,
                  sample_mask:d.SampleMask,input,strip_cut:d.IBStripCutValue})
    }
}
pub(crate) struct FinishPass {
    root:ID3D12RootSignature, device:ID3D12Device,
    pixel:&'static [u8],
    cache:Mutex<Vec<(ID3D12PipelineState,Result<ID3D12PipelineState,String>)>>,
}
struct FinishBuilder<'a>{pass:&'a FinishPass,raster:&'a FinishRaster}
impl FinishBuilder<'_>{
    fn make(&self,native_vs:&[u8])->windows::core::Result<ID3D12PipelineState>{
        let p=self.pass;
        let input:Vec<_>=self.raster.input.iter().map(|i|D3D12_INPUT_ELEMENT_DESC{
            SemanticName:PCSTR(i.name.as_ptr().cast()),SemanticIndex:i.index,Format:i.format,InputSlot:i.slot,
            AlignedByteOffset:i.offset,InputSlotClass:i.class,InstanceDataStepRate:i.step,
        }).collect();
        let mut d=D3D12_GRAPHICS_PIPELINE_STATE_DESC{
            pRootSignature:std::mem::ManuallyDrop::new(Some(p.root.clone())),
            VS:D3D12_SHADER_BYTECODE{pShaderBytecode:native_vs.as_ptr().cast(),BytecodeLength:native_vs.len()},
            PS:D3D12_SHADER_BYTECODE{pShaderBytecode:p.pixel.as_ptr().cast(),BytecodeLength:p.pixel.len()},
            RasterizerState:self.raster.raster,DepthStencilState:self.raster.depth,DSVFormat:self.raster.dsv,
            SampleMask:self.raster.sample_mask,PrimitiveTopologyType:D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            InputLayout:D3D12_INPUT_LAYOUT_DESC{pInputElementDescs:input.as_ptr(),NumElements:input.len() as u32},
            IBStripCutValue:self.raster.strip_cut,NumRenderTargets:1,
            SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},..Default::default()
        };
        d.RTVFormats[0]=DXGI_FORMAT_R8G8B8A8_UNORM;
        d.BlendState.RenderTarget[0].RenderTargetWriteMask=D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
        let result=unsafe{p.device.CreateGraphicsPipelineState(&d)};
        unsafe{std::mem::ManuallyDrop::drop(&mut d.pRootSignature)};
        result
    }
}
impl FinishPass {
    pub(crate) fn new(host: &crate::host::Host) -> windows::core::Result<Self> {
        Self::for_device(&host.device)
    }
    fn for_device(device:&ID3D12Device)->windows::core::Result<Self>{
        let shader=shader().map_err(|e|windows::core::Error::new(windows::Win32::Foundation::E_FAIL,e))?;
        // DXC produced this serialized root from the same authored PS.
        let root=unsafe{crate::pipeline::create_root_signature(device,&shader.root,"native_sr_finish")?};
        Ok(Self{root,device:device.clone(),pixel:&shader.pixel,cache:Mutex::new(Vec::new())})
    }
    fn pso_for(&self,p:&crate::pipeline::host::HostPipeline)->Result<ID3D12PipelineState,String>{
        let raster=p.native_finish_raster.as_ref().ok_or("finish PSO semantics: stock raster not captured")?;
        let [vs,_]=p.stages.as_slice()else{return Err("finish vertex: not sole vertex/pixel pair".into())};
        let vt=vs.translated();
        if vs.shader.hash!=VS || vs.user_data.is_some() || !vt.used.is_empty() ||
           !vs.root_cbvs.is_empty() || !vs.root_srvs.is_empty() || !vs.root_uavs.is_empty() {
            return Err("finish vertex: needs original VS root bindings".into())
        }
        let mut cache=self.cache.lock().map_err(|_|"finish PSO cache poisoned")?;
        if let Some((_,new))=cache.iter().find(|(old,_)|old==&p.pso){return new.clone()}
        if cache.len()>=4{return Err("finish PSO: too many live stock variants".into())}
        let native_vs=&vt.host.dxil;
        if !is_dxil(native_vs){return Err("finish vertex: cannot link a non-DXIL shader to the authored PS".into())}
        let layer_on=crate::switch::on("VICTORY_D3D12_DEBUG");
        let dbg_before=if layer_on {crate::host::host().and_then(|h|h.log_messages())} else {None};
        let new=FinishBuilder{pass:self,raster}.make(native_vs).map_err(|e|{
            let driver=if layer_on {crate::host::host().and_then(|h|h.log_messages())} else {None};
            tracing::warn!(target:"victory_gpu::streamline",error=%e,debug_layer=layer_on,
                 unrelated_earlier_error=dbg_before.is_some(),text=?driver,dsv=raster.dsv.0,
                 depth=raster.depth.DepthEnable.as_bool(),input_elements=raster.input.len(),
                 samples=1,mask=raster.sample_mask,vertex_bytes=native_vs.len(),
                 "NTS_FINISH_PSO_REJECT exact native raster pair");
            format!("finish PSO: retained-stock raster creation failed: {e}{}",driver.map_or_else(String::new,|m|format!("; {m}")))
        });
        // An exact PSO descriptor is immutable; a failed creation remains
        // a native fallback, not a per-frame call into the driver.
        cache.push((p.pso.clone(),new.clone()));
        new
    }
}

impl State {
    fn bounded_finish_ia(&self,p:&crate::pipeline::host::HostPipeline,args:[u32;4])->bool{
        if p.slots==0{return p.inputs.is_empty()}
        if args!=[3,1,0,0] || p.inputs.is_empty(){return false}
        p.inputs.iter().all(|i|{
            let Some(v)=self.vertex.get(i.slot as usize)else{return false};
            if i.per_instance || v.address==0 || v.stride==0 || v.size==0{return false}
            let Some((n,_))=crate::resource::element(i.format)else{return false};
            let Some(end)=i.offset.checked_add(n as u32)else{return false};
            let Some(tail)=v.stride.checked_mul(2).and_then(|x|x.checked_add(end))else{return false};
            end!=i.offset && end<=v.stride && tail<=v.size &&
              crate::shadow::find_any(v.address,u64::from(v.size)).is_some_and(|shadow|
                shadow.left(v.address)>=u64::from(v.size)&&shadow.gpu(v.address)!=0)
        })
    }

    /// One admitted direct primary draw, BEFORE normal State::draw issues
    /// DrawInstanced. Caller must return instead of forwarding even on error.
    /// expected_dst is the independently identified pre-HUD target of this
    /// sequence; no lookup by the last frame or by format alone.
    pub(crate) fn record_sr_finish(&mut self,list:&HostList,sequence:u64,
        surfaces:&PrimarySurfaces,expected_dst:&ID3D12Resource,pass:&FinishPass,args:[u32;4]
    )->Result<(),String>{
        let fail="strict SR: incompatible spatial finish";
        let host=crate::host::host().ok_or(fail)?;
        if host.device!=pass.device || args!=[3,1,0,0] || self.depth!=0 || !matches!(self.topology,4|5)
            || self.sample_mask.is_some() || self.finish_capture {
            return Err(format!("finish geometry: device={} args={args:?} DSV={} topology={} guest_sample_mask={:?} nested={}",
                host.device==pass.device,self.depth!=0,self.topology,self.sample_mask,self.finish_capture))
        }
        let p=crate::pipeline::host_pipeline(self.pipeline as This).ok_or(fail)?;
        let [vs,ps]=p.stages.as_slice() else{return Err(fail.into())};
        if vs.shader.hash!=VS || ps.shader.hash!=PS || p.native_finish_raster.is_none() || p.rects || p.mesh || p.compute || !self.bounded_finish_ia(p,args) {
            return Err(format!("finish PSO semantics: shaders={}/{} retained_raster={} rects={} mesh={} compute={} state={}",
               vs.shader.hash,ps.shader.hash,p.native_finish_raster.is_some(),p.rects,p.mesh,p.compute,p.state))
        }
        let [vp]=self.viewports.as_slice() else{return Err(format!("finish coverage: viewport_count={}",self.viewports.len()))};
        let [sc]=self.scissors.as_slice() else{return Err(format!("finish coverage: scissor_count={}",self.scissors.len()))};
        if (vp.TopLeftX,vp.TopLeftY,vp.Width,vp.Height)!=(0.,0.,3840.,2160.) || (sc.left,sc.top,sc.right,sc.bottom)!=(0,0,3840,2160){
            return Err(format!("finish coverage: viewport={:?} scissor={:?}",
                 (vp.TopLeftX,vp.TopLeftY,vp.Width,vp.Height,vp.MinDepth,vp.MaxDepth),(sc.left,sc.top,sc.right,sc.bottom)))
        }
        let [h]=self.target_handles.as_slice() else{return Err(format!("finish view: rtv_count={}",self.target_handles.len()))};
        let rtv=crate::descriptor::rtv_record(*h).ok_or("finish view: no live RTV record")?;
        let rv=rtv.desc().ok_or("finish view: RTV record has no descriptor")?;
        if rv.Format!=DXGI_FORMAT_R8G8B8A8_UNORM || rv.ViewDimension!=D3D12_RTV_DIMENSION_TEXTURE2D
            || unsafe {rv.Anonymous.Texture2D.MipSlice!=0 || rv.Anonymous.Texture2D.PlaneSlice!=0}{
            let sub=if rv.ViewDimension==D3D12_RTV_DIMENSION_TEXTURE2D{
                 Some(unsafe{(rv.Anonymous.Texture2D.MipSlice,rv.Anonymous.Texture2D.PlaneSlice)})
            }else{None};
            return Err(format!("finish view: format={} dimension={} subresource={sub:?}",rv.Format.0,rv.ViewDimension.0))
        }
        let target=crate::resource::made_copy(rtv.resource).ok_or("finish allocation: no live RTV resource")?;
        if &target.texture!=expected_dst || target.texture==surfaces.packed {
            return Err(format!("finish allocation: same_destination={} aliases_private_input={}",
                 &target.texture==expected_dst,target.texture==surfaces.packed))
        }
        let td=unsafe {target.texture.GetDesc()};
        if td.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D || td.Format!=rv.Format || td.Width!=3840 || td.Height!=2160
            || td.DepthOrArraySize!=1 || td.MipLevels!=1 || td.SampleDesc.Count!=1 || td.SampleDesc.Quality!=0 {
            return Err(format!("finish allocation: {}x{} fmt={} rtv_fmt={} dim={} array={} mips={} samples={} quality={}",
               td.Width,td.Height,td.Format.0,rv.Format.0,td.Dimension.0,td.DepthOrArraySize,td.MipLevels,td.SampleDesc.Count,td.SampleDesc.Quality))
        }
        let pso=pass.pso_for(p)?;
        if !surfaces.reserve_finish(sequence){return Err("strict SR: wrong or duplicate frame finish".into())}

        // Prepare the original resource states and materialize the ORIGINAL
        // late-bound constants, but never issue the original spatial PS.
        let before_bind=self.recording;
        self.finish_cb=None; self.finish_capture=true;
        let ok=self.prepare(list,false);
        self.finish_capture=false;
        let cb=self.finish_cb.take().ok_or("strict SR: no fresh original finish CBV")?;
        if !ok || self.recording==0 || (before_bind!=0 && self.recording!=before_bind) || self.host_pipeline!=p.pso.as_raw() as usize || self.host_roots[0]!=p.root.as_raw() as usize {
            return Err(format!("finish prepared PSO: prepared={ok} recording_after={} before={before_bind} pso_equal={} root_equal={}",
                  self.recording,self.host_pipeline==p.pso.as_raw() as usize,self.host_roots[0]==p.root.as_raw() as usize))
        }
        // host_targets represents what was actually set on this list, not
        // necessarily the RTV the game requested before ordinary preparation.
        let [target_key]=self.host_targets.as_ref().filter(|(_,z)|z.is_none()).ok_or("finish bound target: none or includes DSV")?.0.as_slice() else{
            return Err("finish bound target: not a single host RTV".into())
        };
        if target_key.0!=target.texture.as_raw() as usize || target_key.1!=rtv.key(){
            return Err(format!("finish bound target: same_texture={} same_descriptor={}",
                  target_key.0==target.texture.as_raw() as usize,target_key.1==rtv.key()))
        }
        use crate::streamline::strict_router::director::staged as ds;
        ds::write(sequence,list,ds::Way::Native,ds::Op::Finish);
        let (Some(Root::Table(t0)),Some(Root::Table(t1)))=(self.roots_ref(false).first(),self.roots_ref(false).get(1)) else{return Err(fail.into())};
        let t0=*t0;let t1=*t1;
        let heap=self.heap_of(t0).ok_or(fail)?;
        if heap.samplers() || !std::ptr::eq(heap,self.heap_of(t1).ok_or(fail)?) {return Err(fail.into())}
        let h=heap.host().ok_or(fail)?;
        let noise_slot=t0.checked_add(168*4).and_then(|addr|heap.index(addr)).ok_or(fail)?;
        if heap.handle(noise_slot)!=t0.checked_add(168*4) || noise_slot>=h.count(){return Err(fail.into())}
        let Some(View::Constant(addr,208))=t1.checked_add(8*4).and_then(crate::descriptor::view) else{return Err(fail.into())};
        if addr==0{return Err(fail.into())}
        let cb_resource=h.finish_retained(cb,true).ok_or("strict SR: no retained materialized CBV")?;
        if unsafe{cb_resource.GetDesc()}.Dimension!=D3D12_RESOURCE_DIMENSION_BUFFER{return Err(fail.into())}
        let view=crate::descriptor::view(t0+168*4).ok_or(fail)?;
        let resolved=match view {View::Shader(_,_)=>view,ref x=>crate::descriptor::host::placed_texture(x).ok_or(fail)?};
        let View::Shader(resource,Some(words))=resolved else{return Err(fail.into())};
        if words!=[56,5,5768,0,0,1,0,32,0,0]{return Err("strict SR: unexpected noise SRV".into())}
        let native=crate::resource::made_copy(resource as This).ok_or(fail)?;
        let noise=h.finish_retained(noise_slot,false).ok_or("strict SR: missing noise resource")?;
        if native.texture!=noise{return Err("strict SR: noise heap/resource disagreement".into())}
        let nd=unsafe {noise.GetDesc()};
        if nd.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D || nd.Format!=DXGI_FORMAT_R16_UNORM || nd.Width!=64 || nd.Height!=64
            || nd.DepthOrArraySize!=32 || nd.MipLevels!=1 || nd.SampleDesc.Count!=1 || nd.SampleDesc.Quality!=0 {
            return Err(format!("finish noise allocation: {}x{} fmt={} dim={} array={} mips={} samples={} quality={}",
                nd.Width,nd.Height,nd.Format.0,nd.Dimension.0,nd.DepthOrArraySize,nd.MipLevels,nd.SampleDesc.Count,nd.SampleDesc.Quality))
        }
        // Slots are list-private through fence completion; the separate CBV is
        // the exact original fresh slot, including any submit-time redirection.
        if list.tracked_state(rtv.resource) != Some(D3D12_RESOURCE_STATE_RENDER_TARGET.0 as u32) {
            return Err("strict SR: pre-HUD target not in RT state".into())
        }
        let base=self.alloc_dynamic(std::ptr::from_ref(heap) as usize,h,2).ok_or("strict SR: no private finish slots")?;
        h.make_finish_inputs(host,base,&surfaces.packed,&noise);
        list.keep(&surfaces.packed); list.keep(&noise); list.keep(&target.texture);
        list.keep(&cb_resource); list.keep(&h.heap); list.keep(&pso); list.keep(&pass.root);
        // Target already bound by ordinary prepare. Packed tone's producer has
        // transitioned it to PS-SRV; queue owner proves submit ordering.
        unsafe {
            list.list.SetDescriptorHeaps(&[Some(h.heap.clone())]);
            list.list.SetGraphicsRootSignature(&pass.root);
            list.list.SetPipelineState(&pso);
            list.list.SetGraphicsRootDescriptorTable(0,h.gpu_handle(base));
            list.list.SetGraphicsRootDescriptorTable(1,h.gpu_handle(cb));
            // Ordinary prepare kept the exact stock vertex bindings and topology.
            {use crate::streamline::strict_router::director::staged as ds; if !ds::write(sequence,list,ds::Way::Strict,ds::Op::Finish){list.list.DrawInstanced(3,1,0,0);}}
        }
        self.window=None;
        self.replay(list);
        Ok(()) // recorded only; never a claim that HUD/present submitted
    }
}

#[cfg(test)]
mod native_raster_tests {
    use super::*;
    #[test] fn authored_finish_translates_to_dxil_without_build_time_dxc(){
        use windows::Win32::Graphics::{Direct3D::D3D_FEATURE_LEVEL_12_0,Dxgi::*};
        // Normal unit tests need no SDK install. The integration run supplies the pinned pair
        // beside this test executable, the same lookup exercised by a launcher build.
        let exe=std::env::current_exe().unwrap();
        if !exe.parent().unwrap().join("dxc-runtime").try_exists().unwrap(){return}
        let factory=unsafe{CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))}.unwrap();
        let warp=unsafe{factory.EnumWarpAdapter::<IDXGIAdapter>()}.unwrap();
        let mut device=None::<ID3D12Device>;
        unsafe{D3D12CreateDevice(&warp,D3D_FEATURE_LEVEL_12_0,&mut device)}.unwrap();
        let finish=FinishPass::for_device(&device.unwrap()).expect("authored DXIL and paired root on WARP");
        assert!(is_dxil(finish.pixel));
        println!("authored DXIL compiled and root created on WARP");
    }
    #[test] fn stock_colour_only_finish_retains_native_depth_state_and_culling(){
        let mut d=D3D12_GRAPHICS_PIPELINE_STATE_DESC{
            NumRenderTargets:1,
            SampleMask:u32::MAX,
            PrimitiveTopologyType:D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            ..Default::default()
        };
        d.RTVFormats[0]=DXGI_FORMAT_R8G8B8A8_UNORM;
        d.BlendState.RenderTarget[0].RenderTargetWriteMask=15;
        d.SampleDesc.Count=1;
        d.RasterizerState.FillMode=D3D12_FILL_MODE_SOLID;
        d.RasterizerState.CullMode=D3D12_CULL_MODE_BACK;
        d.RasterizerState.FrontCounterClockwise=true.into();
        d.DepthStencilState.DepthEnable=true.into();
        d.DepthStencilState.DepthWriteMask=D3D12_DEPTH_WRITE_MASK_ALL;
        d.DepthStencilState.DepthFunc=D3D12_COMPARISON_FUNC_LESS;
        let k=unsafe{FinishRaster::capture(&d,false)}.unwrap();
        assert_eq!(k.raster.CullMode,D3D12_CULL_MODE_BACK);
        assert!(k.raster.FrontCounterClockwise.as_bool()&&k.depth.DepthEnable.as_bool());
        assert_eq!(k.depth.DepthFunc,D3D12_COMPARISON_FUNC_LESS);
        assert!(!FinishRaster::is_stock_output(&d,true));
        d.BlendState.RenderTarget[0].BlendEnable=true.into();
        assert!(!FinishRaster::is_stock_output(&d,false));
    }
}
