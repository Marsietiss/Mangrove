//! Extract only the physical depth SRV used by a prepared native TAA dispatch.
//! No title address, stencil guess, filtering, normalization or camera transform.

use crate::host::{HostList, compile, transition};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Interface, IUnknown, s};

const COPY: &str = r#"
#define RS "RootConstants(num32BitConstants=2,b0),DescriptorTable(SRV(t0),UAV(u0))"
cbuffer Rect : register(b0) { uint2 size; };
Texture2D<float> depth_plane : register(t0);
RWTexture2D<float> depth_out : register(u0);
[RootSignature(RS)]
[numthreads(8,8,1)]
void main(uint3 tid : SV_DispatchThreadID) {
    if (all(tid.xy < size)) depth_out[tid.xy] = depth_plane.Load(int3(tid.xy, 0));
}
"#;

/// The descriptor materializer must supply this for the *same* host slot write and
/// list recording. A description reconstructed from a guest descriptor is not evidence.
/// Call only while holding the recording/descriptor lease: no retargets or pending fills.
pub(crate) struct BoundDepth<'a> {
    pub list: &'a HostList,
    pub epoch: u64,
    pub shader: &'a str,
    pub table_and_dword: (u8, u32),
    pub serial: u64,
    pub actual_resource: &'a ID3D12Resource,
    pub actual_srv: &'a D3D12_SHADER_RESOURCE_VIEW_DESC,
}

/// One fresh dedicated output; its last consumer, not just its producer, must retain it.
#[must_use]
pub(crate) struct PrivateDepth {
    pub image: ID3D12Resource,
    pub extent: [u32; 2],
    pub state: D3D12_RESOURCE_STATES,
}

pub(crate) struct DepthPass {
    device: ID3D12Device,
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

impl DepthPass {
    pub(crate) fn new(device: &ID3D12Device) -> windows::core::Result<Self> {
        let code = compile(COPY, s!("main"), s!("cs_5_1"))?;
        // SAFETY: embedded signature and code outlive their synchronous creation calls.
        let (root, pso) = unsafe {
            let root = crate::pipeline::create_root_signature(device, &code, "native SR depth plane")?;
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            let pso = device.CreateComputePipelineState(&desc)?;
            (root, pso)
        };
        Ok(Self { device: device.clone(), root, pso })
    }

    // Existing host tracker, not the guest state or global last submission's state.
    fn bound_is_readable(list: &HostList, input: &BoundDepth<'_>) -> bool {
        let states = list.states.lock().unwrap_or_else(|e| e.into_inner());
        let Some((_, state, copy)) = states.values().find(|(_, _, c)| c.serial == input.serial) else { return false };
        let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 as u32;
        let allowed = read | (D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0 | D3D12_RESOURCE_STATE_DEPTH_READ.0) as u32;
        copy.texture.as_raw() == input.actual_resource.as_raw() && copy.base == 0 && copy.tiled.is_none()
            && state & read != 0 && state & !allowed == 0
    }

    /// Record immediately after normal input preparation and before any pass changes the bindings.
    /// Returns Err without recording any GPU command. Every successful record restores the
    /// title bindings even though its source resource state was already valid and never changed.
    pub(crate) fn record(
        &self,
        list: &HostList,
        input: BoundDepth<'_>,
        size: [u32; 2],
        restore: impl FnOnce(&HostList),
    ) -> Result<PrivateDepth, &'static str> {
        if size.contains(&0) || size.iter().any(|n| *n > 16384)
            || !std::ptr::eq(list, input.list) || list.epoch() != input.epoch
            || input.shader != "df11dcd012cd7382" || input.table_and_dword != (1, 32)
            || !Self::bound_is_readable(list, &input) {
            return Err("native SR depth: not the acquired native-TAA plane on this prepared list");
        }
        let srv = input.actual_srv;
        if srv.ViewDimension != D3D12_SRV_DIMENSION_TEXTURE2D || srv.Format != DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS
            || srv.Shader4ComponentMapping != D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING {
            return Err("native SR depth: not an identity plane-0 SRV");
        }
        // SAFETY: the discriminator above names this union field.
        let plane = unsafe { srv.Anonymous.Texture2D };
        if plane.PlaneSlice != 0 || plane.MostDetailedMip != 0 || !matches!(plane.MipLevels, 1 | u32::MAX)
            || plane.ResourceMinLODClamp != 0.0 {
            return Err("native SR depth: unsupported plane or mip view");
        }
        let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        // SAFETY: live COM interfaces and descriptor snapshots; size and view bounds checked
        // before resource creation; no fallible driver call after GPU recording begins.
        unsafe {
            if list.list.GetType() != D3D12_COMMAND_LIST_TYPE_DIRECT {
                return Err("native SR depth: not a direct list");
            }
            let mut list_device: Option<ID3D12Device> = None;
            let mut src_device: Option<ID3D12Device> = None;
            list.list.GetDevice(&mut list_device).map_err(|_| "depth: missing list device")?;
            input.actual_resource.GetDevice(&mut src_device).map_err(|_| "depth: missing source device")?;
            let device = self.device.cast::<IUnknown>().map_err(|_| "depth: missing device identity")?;
            if ![list_device, src_device].iter().all(|d| d.as_ref().and_then(|d| d.cast::<IUnknown>().ok()).as_ref() == Some(&device)) {
                return Err("native SR depth: wrong device");
            }
            let mut props = D3D12_HEAP_PROPERTIES::default();
            let mut flags = D3D12_HEAP_FLAGS::default();
            input.actual_resource.GetHeapProperties(Some(&mut props), Some(&mut flags)).map_err(|_| "depth: unknown backing")?;
            if props.Type != D3D12_HEAP_TYPE_DEFAULT || props.VisibleNodeMask > 1 || props.CreationNodeMask > 1
                || flags.0 & (D3D12_HEAP_FLAG_SHARED.0 | D3D12_HEAP_FLAG_SHARED_CROSS_ADAPTER.0) != 0 {
                return Err("native SR depth: unsupported source allocation");
            }
            let desc = input.actual_resource.GetDesc();
            if desc.Format != DXGI_FORMAT_R32G8X24_TYPELESS || desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
                || desc.MipLevels != 1 || desc.DepthOrArraySize != 1 || desc.SampleDesc.Count != 1 || desc.SampleDesc.Quality != 0
                || desc.Width != u64::from(size[0]) || desc.Height != size[1]
                || desc.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0 == 0
                || desc.Flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 != 0 {
                return Err("native SR depth: mismatched backing, extent or multisampling");
            }
            // Never reuse a ring slot or allocate from an aliasable title heap. A fresh committed
            // resource and a fresh descriptor pair cannot collide with a prior in-flight list.
            let private = D3D12_RESOURCE_DESC {
                Format: DXGI_FORMAT_R32_FLOAT, Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                Alignment: 0, Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN, ..desc
            };
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, CreationNodeMask: 1, VisibleNodeMask: 1, ..Default::default() };
            let mut output: Option<ID3D12Resource> = None;
            self.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &private, uav, None, &mut output)
                .map_err(|_| "depth: private output allocation failed")?;
            let output = output.ok_or("depth: null output")?;
            let views: ID3D12DescriptorHeap = self.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: 2,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, NodeMask: 0,
            }).map_err(|_| "depth: descriptor allocation failed")?;
            let cpu = views.GetCPUDescriptorHandleForHeapStart();
            let step = self.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            self.device.CreateShaderResourceView(input.actual_resource, Some(srv), cpu);
            let uav_desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_FLOAT, ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV::default() },
            };
            self.device.CreateUnorderedAccessView(&output, None, Some(&uav_desc), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + step });
            list.keep(input.actual_resource);
            list.keep(&output); list.keep(&views); list.keep(&self.root); list.keep(&self.pso);
            list.list.SetDescriptorHeaps(&[Some(views.clone())]);
            list.list.SetComputeRootSignature(&self.root);
            list.list.SetPipelineState(&self.pso);
            list.list.SetComputeRoot32BitConstants(0, 2, size.as_ptr().cast(), 0);
            list.list.SetComputeRootDescriptorTable(1, views.GetGPUDescriptorHandleForHeapStart());
            list.list.Dispatch(size[0].div_ceil(8), size[1].div_ceil(8), 1);
            list.list.ResourceBarrier(&[transition(&output, uav, read)]);
            restore(list);
            Ok(PrivateDepth { image: output, extent: size, state: read })
        }
    }
}
