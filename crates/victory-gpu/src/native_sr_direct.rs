//! Strict direct native Series X TAA producer. This is not a launch-mode switch.
//! The frame scheduler must exclude replays, predication, competing views, and
//! other main-image upscalers and quarantine ALL lists on Err before using this.
use super::{HostList, HostPipeline, State};
use crate::descriptor::host::sr_provenance::{BoundSrv, Inputs, TAA};
use crate::host::native_sr_depth::{BoundDepth, DepthPass};
use crate::streamline::{abi, native_sr::{self, Backing, Exposure, Frame, RecordedOutput, View, surfaces::PrimarySurfaces}};
use windows::Win32::Graphics::{Direct3D12::*, Dxgi::Common::*};
use windows::core::Interface;

#[path = "native_sr_late.rs"]
pub(crate) mod late;

const INPUT: [u32; 2] = [2560, 1440];

/// Provided by a calibrated primary camera/photometry source, not made up from
/// dimensions or a shader label. No Default, environment gate, or guessed exposure.
pub(crate) struct Calibrated<'a> {
    pub sequence: u64,
    pub constants: abi::Constants,
    pub exposure: Exposure<'a>,
    pub linear_hdr: bool,
    pub pre_exposure: f32,
}

/// Supplied ONLY by the strict frame owner. Besides this producer the owner must
/// have reserved the secondary history/mask effects, final color path, and spatial
/// pass suppression for precisely this frame, all before any partial submission.
#[expect(dead_code, reason = "the direct probe is deliberately fail-closed; the shipped renderer uses the owned late gap")]
pub(crate) struct Admitted<'a> {
    pub sequence: u64,
    pub list: &'a HostList,
    pub recording: u64,
    pub surfaces: &'a PrimarySurfaces,
    pub depth_pass: &'a DepthPass,
    pub photo: Calibrated<'a>,
}

#[must_use]
#[expect(dead_code, reason = "a direct SDK output is never minted without a selected-motion producer")]
pub(crate) struct Produced {
    pub sdk: RecordedOutput,
    pub inputs: Inputs,
    pub list_id: usize,
    registered_heap: usize,
}
impl Produced {
    /// Check under the submission owner's lock while the original table lease
    /// is held. Distinct from actual ordered submission, completion and Present.
    #[expect(dead_code, reason = "reserved for a direct SDK output; the late gap owns its separate input lease")]
    pub(crate) fn input_lease_current(&self, list: &HostList) -> bool {
        list.list.as_raw() as usize == self.list_id && lease(self.registered_heap, &self.inputs)
    }
}
fn lease(registered: usize, inputs: &Inputs) -> bool {
    crate::descriptor::with_heap(registered, |g| {
        g.native_trace_host_if_made().is_some_and(|h| inputs.still_current(h))
    }) == Some(true)
}
fn direct_input<'a>(list: &HostList, b: &'a BoundSrv, format: DXGI_FORMAT) -> Result<View<'a>, String> {
    let r = &b.copy.texture;
    let d = unsafe { r.GetDesc() };
    let s = &b.srv;
    if !b.copy.sr_dedicated() || b.copy.base != 0 || b.copy.tiled.is_some() || d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || d.Format != format || s.Format != format || s.ViewDimension != D3D12_SRV_DIMENSION_TEXTURE2D
        || s.Shader4ComponentMapping != D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING || d.Width != u64::from(INPUT[0]) || d.Height != INPUT[1]
        || d.DepthOrArraySize != 1 || d.MipLevels != 1 || d.SampleDesc.Count != 1 || d.SampleDesc.Quality != 0 {
        return Err("native SR input is not a dedicated full-size typed primary view".into());
    }
    // SAFETY: discriminator and allocation are verified above.
    let plane = unsafe { s.Anonymous.Texture2D };
    if plane.PlaneSlice != 0 || plane.MostDetailedMip != 0 || !matches!(plane.MipLevels,1 | u32::MAX) || plane.ResourceMinLODClamp != 0.0 {
        return Err("native SR input is a subview or its LOD is clipped".into());
    }
    let state = list.native_sr_copy_state(&b.copy).ok_or("no current state for this exact copy on the list")?;
    let nonpixel = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0;
    let allowed = nonpixel | D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0;
    if state.0 & nonpixel == 0 || state.0 & !allowed != 0 { return Err("native SR input not readable by compute".into()); }
    Ok(View { resource:r, backing:Backing::DedicatedCommitted, origin:[0,0], extent:INPUT,
        subresource:0, format, state })
}
impl State {
    pub(crate) fn record_prepared_native_taa(
        &mut self, list: &HostList, pipeline: &HostPipeline, groups: [u32;3], flags: u32, admit: Admitted<'_>,
    ) -> Result<Produced, String> {
        let _=(list,pipeline,groups,flags,admit);
        Err("direct SR has no selected-motion producer; use the owned late gap".into())
    }
}
