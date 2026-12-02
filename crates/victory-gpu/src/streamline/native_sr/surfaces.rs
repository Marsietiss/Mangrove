//! A primary view's two private outputs. The spatial list can be recorded
//! *before* the tone list on the CPU. Consequently the tone draw must not
//! choose its destination at record time: all three lists use one reservation.
//! No global 'latest image', pooling, or implicit fallback. The queue owner
//! must admit its frame and enforce GPU order SR -> tone -> finish -> HUD.
use super::{Backing, Frame, RecordedOutput, View, record_native};
use crate::host::{HostList, transition};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Graphics::{Direct3D12::*, Dxgi::Common::*};

pub(crate) struct PrimarySurfaces {
    sequence: u64,
    pub(crate) hdr: ID3D12Resource,
    pub(crate) packed: ID3D12Resource,
    pub(crate) rtv: ID3D12DescriptorHeap,
    staged:bool,
    evaluated: AtomicBool,
    tone_reserved: AtomicBool,
    finish_reserved: AtomicBool,
}
pub(crate) const OUT: [u32; 2] = [3840, 2160];
const IN: [u32; 2] = [2560, 1440];

impl PrimarySurfaces {
    pub(crate) fn belongs_to(&self, sequence: u64) -> bool { sequence != 0 && sequence == self.sequence }
    /// Create once for an admitted frame, not independently at each stage.
    pub(crate) fn new(device: &ID3D12Device, sequence: u64) -> Result<Self, &'static str> {
        Self::allocate(device,sequence,false)
    }
    pub(crate) fn staged(device:&ID3D12Device,sequence:u64)->Result<Self,&'static str>{Self::allocate(device,sequence,true)}
    pub(crate) fn is_staged(&self)->bool{self.staged}
    fn allocate(device:&ID3D12Device,sequence:u64,staged:bool)->Result<Self,&'static str>{
        if sequence == 0 { return Err("missing primary frame"); }
        let make = |format, flags, initial| {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D, Width: u64::from(OUT[0]),
                Height: OUT[1], DepthOrArraySize: 1, MipLevels: 1, Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Flags: flags, ..Default::default()
            };
            let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT,
                CreationNodeMask: 1, VisibleNodeMask: 1, ..Default::default() };
            let mut result: Option<ID3D12Resource> = None;
            // A new dedicated texture; cannot be an aliased view of game storage.
            unsafe { device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc,
                initial, None, &mut result) }.map_err(|_| "could not allocate SR frame")?;
            result.ok_or("missing dedicated SR texture")
        };
        let hdr = make(DXGI_FORMAT_R16G16B16A16_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            if staged{D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE}else{D3D12_RESOURCE_STATE_UNORDERED_ACCESS})?;
        let packed = make(DXGI_FORMAT_R10G10B10A2_UNORM, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            if staged{D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE}else{D3D12_RESOURCE_STATE_RENDER_TARGET})?;
        let rtv: ID3D12DescriptorHeap = unsafe { device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default()
        }) }.map_err(|_| "could not allocate packed-tone descriptor")?;
        unsafe { device.CreateRenderTargetView(&packed, None, rtv.GetCPUDescriptorHandleForHeapStart()); }
        Ok(Self { staged, sequence, hdr, packed, rtv, evaluated: AtomicBool::new(false), tone_reserved: AtomicBool::new(false), finish_reserved: AtomicBool::new(false) })
    }

    pub(crate) fn reserve_finish(&self, sequence:u64)->bool {
        sequence==self.sequence && !self.finish_reserved.swap(true,Ordering::AcqRel)
    }
    pub(crate) fn reserve_tone(&self, sequence: u64) -> bool {
        sequence == self.sequence && !self.tone_reserved.swap(true, Ordering::AcqRel)
    }
    pub(crate) fn output_view(&self) -> View<'_> {
        View { resource: &self.hdr, backing: Backing::DedicatedCommitted, extent: OUT,
            origin: [0, 0], subresource: 0, format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            state: D3D12_RESOURCE_STATE_UNORDERED_ACCESS }
    }
    /// Leaves the guaranteed same-resource output readable by the tone pixel shader.
    /// A failed attempt poisons this reservation. Never submit its consumer lists.
    pub(crate) fn record_evaluation(&self, list: &HostList, f: &Frame<'_>,
        restore: impl FnOnce(&HostList)) -> Result<RecordedOutput, String> {
        if f.sequence != self.sequence || f.scene.extent != IN || f.output.extent != OUT
            || *f.output.resource != self.hdr || self.evaluated.swap(true, Ordering::AcqRel) {
            return Err("duplicate or mismatched native SR producer".into());
        }
        if self.staged{unsafe{list.list.ResourceBarrier(&[transition(&self.hdr,D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,D3D12_RESOURCE_STATE_UNORDERED_ACCESS)])}}

        let ticket = record_native(list, f, restore)?;
        // SDK contract: resource state is restored after evaluation. A full
        // transition out of UAV orders those writes before subsequent PS reads.
        unsafe { list.list.ResourceBarrier(&[transition(&self.hdr, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE)]); }
        list.keep(&self.hdr);
        Ok(ticket)
    }
}
