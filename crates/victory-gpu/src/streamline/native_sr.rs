//! Unwired host-native SR entry. This is NOT an attribution/selection mechanism.
//! Call only once for a verified primary frame, at a point guaranteed to execute in frame order.
//! A recorder which can discard, reorder or reset the list must not opt in without a reset
//! protocol. A successful SDK call records commands; it does not certify submission or display.
//! The output is private, including if the SDK records commands before returning an
//! error. The strict router must not submit either original main-image pass on an
//! admitted frame, and must not submit consumer lists of a failed SR recording.
use super::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::IUnknown;

pub(crate) mod surfaces;
#[cfg(feature="diagnostics")] pub(crate) mod collector;
static NATIVE_RECORDED: AtomicU64 = AtomicU64::new(0);

/// Supplied by the host resource creator, not inferred from a guest pointer or a shader hash.
/// Extents come from the exact bound view. No sparse/tiled mappings or pooled unknown aliases.
pub(crate) enum Backing<'a> {
    DedicatedCommitted,
    #[expect(dead_code, reason = "the compiled renderer supplies committed views; retain placed-range validation for future producers")]
    Placed {
        heap: &'a ID3D12Heap,
        offset: u64,
        bytes: u64,
    },
    #[expect(dead_code, reason = "reserved for explicit rejection if a future producer cannot prove provenance")]
    Unknown,
}

pub(crate) struct View<'a> {
    pub resource: &'a ID3D12Resource,
    pub backing: Backing<'a>,
    pub origin: [u32; 2],
    pub extent: [u32; 2],
    pub subresource: u32,
    pub format: DXGI_FORMAT,
    /// Actual tracked state at this point of the open list, after caller's barriers.
    pub state: D3D12_RESOURCE_STATES,
}

pub(crate) enum Exposure<'a> {
    /// Opt in only after the scene's linear/exposure convention has been established.
    VerifiedAuto,
    Texture(View<'a>),
}

pub(crate) struct Frame<'a> {
    /// One primary view/stream per session. Real monotonic frame identity (not an estimate).
    pub sequence: u64,
    pub scene: View<'a>,
    pub depth: View<'a>,
    pub motion: View<'a>,
    pub output: View<'a>,
    pub exposure: Exposure<'a>,
    /// Actual frame metadata; Streamline conventions, not FidelityFX assumptions.
    /// Unjittered row-major transforms, pixel jitter, signed unit conversion for vectors,
    /// near/far/FOV, projection direction, reset, and MV flags must be externally verified.
    /// This adapter rebuilds the ABI header, never forwards an extension pointer.
    pub constants: abi::Constants,
    pub hdr: bool,
    pub pre_exposure: f32,
}

/// Receipt of recording, NOT a claim of consumption. Preserve it with the actual
/// host submission; only the downstream producer/consumerÃ¢â€ â€™present join can attest display.
#[must_use]
pub(crate) struct RecordedOutput {
    pub sequence: u64,
    pub evaluation_id: u64,
    pub render_extent: [u32; 2],
    pub output_extent: [u32; 2],
    pub output: ID3D12Resource,
    pub actual_mode: u32,
    pub over_budget: bool,
    pub(super) framegen: Option<SeriesXFrame>,
}

fn full_rect(origin: [u32; 2], extent: [u32; 2], w: u64, h: u32) -> bool {
    origin == [0, 0] && !extent.contains(&0) && u64::from(extent[0]) == w && extent[1] == h
}
fn checked_range(at: u64, bytes: u64, heap_bytes: u64) -> Option<(u64, u64)> {
    let end = at.checked_add(bytes)?;
    (bytes != 0 && end <= heap_bytes).then_some((at, end))
}
fn overlaps(x0: u64, x1: u64, y0: u64, y1: u64) -> bool {
    x0 < y1 && y0 < x1
}

/// Tracks only the one DLSS viewport already managed by the parent. Never steal its
/// history if a title upscaler already used it. Returning to a title route resets it.
pub(super) fn history_decision(
    previous: SrHistory,
    sequence: Option<u64>,
) -> Result<bool, &'static str> {
    use SrHistory::*;
    match (previous, sequence) {
        (_, Some(0)) => Err("zero native frame ID"),
        (Title, Some(_)) => Err("viewport already used by the title path"),
        (Native(last, _), Some(now)) if now <= last => Err("duplicate or late native frame"),
        (Native(last, complete), Some(now)) => Ok(!complete || last.checked_add(1) != Some(now)),
        (Fresh, Some(_)) | (Native(_, _), None) => Ok(true),
        (_, None) => Ok(false),
    }
}

struct Validated {
    resource: IUnknown,
    // Identity and full physical allocation range, NOT the subresource byte size.
    heap: Option<(IUnknown, u64, u64)>,
}

fn validate_view(
    device: &ID3D12Device,
    view: &View<'_>,
    slot: usize,
    size: [u32; 2],
) -> Result<Validated, &'static str> {
    let resource = view.resource;
    let mut owner: Option<ID3D12Device> = None;
    // SAFETY: querying live COM interfaces/resources; no guest addresses or fabricated handles.
    unsafe { resource.GetDevice(&mut owner) }.map_err(|_| "could not get resource device")?;
    let owner = owner
        .ok_or("no resource device")?
        .cast::<IUnknown>()
        .map_err(|_| "no resource device identity")?;
    if owner
        != device
            .cast::<IUnknown>()
            .map_err(|_| "no list device identity")?
    {
        return Err("cross-device resource");
    }
    let mut props = D3D12_HEAP_PROPERTIES::default();
    let mut flags = D3D12_HEAP_FLAGS::default();
    // Reject reserved/unqueryable and shareable resources; two opened shared objects may
    // point to the same storage even when their COM identities are different.
    unsafe { resource.GetHeapProperties(Some(&mut props), Some(&mut flags)) }
        .map_err(|_| "unproved resource heap properties")?;
    if flags.0 & (D3D12_HEAP_FLAG_SHARED.0 | D3D12_HEAP_FLAG_SHARED_CROSS_ADAPTER.0) != 0
        || props.CreationNodeMask > 1
        || props.VisibleNodeMask > 1
    {
        return Err("shared or multi-node backing unsupported");
    }
    let d = unsafe { resource.GetDesc() };
    if d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || d.DepthOrArraySize != 1
        || d.MipLevels != 1
        || d.SampleDesc.Count != 1
        || d.SampleDesc.Quality != 0
        || view.subresource != 0
        || view.extent != size
        || !full_rect(view.origin, size, d.Width, d.Height)
        || view.format != d.Format
    {
        return Err("unsupported rect, subresource, samples, or view reinterpretation");
    }
    let format_ok = match slot {
        COLOUR | OUTPUT => d.Format == DXGI_FORMAT_R16G16B16A16_FLOAT,
        DEPTH => matches!(d.Format, DXGI_FORMAT_R32_FLOAT | DXGI_FORMAT_D32_FLOAT),
        MOTION => matches!(
            d.Format,
            DXGI_FORMAT_R16G16_FLOAT | DXGI_FORMAT_R32G32_FLOAT
        ),
        EXPOSURE => d.Format == DXGI_FORMAT_R32_FLOAT,
        _ => false,
    };
    if !format_ok {
        return Err("unsupported typed native SR format");
    }
    let state = view.state.0 as u32;
    let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 as u32;
    let mut allowed = SHADER_READ;
    if slot == DEPTH {
        allowed |= D3D12_RESOURCE_STATE_DEPTH_READ.0 as u32
    }
    if slot == OUTPUT {
        if state != UNORDERED || d.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 == 0 {
            return Err("output not a UAV");
        }
    } else if state & read == 0
        || state & !allowed != 0
        || d.Flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 != 0
    {
        return Err("input is not a compute-readable view");
    }
    if crate::host::legal_state(resource, state) != state {
        return Err("state incompatible with texture");
    }
    let heap = match &view.backing {
        Backing::DedicatedCommitted => None,
        Backing::Unknown => return Err("unproved allocation provenance"),
        Backing::Placed {
            heap,
            offset,
            bytes,
        } => {
            let mut heap_owner: Option<ID3D12Device> = None;
            unsafe { heap.GetDevice(&mut heap_owner) }.map_err(|_| "could not get heap device")?;
            if heap_owner
                .ok_or("missing heap device")?
                .cast::<IUnknown>()
                .map_err(|_| "no heap device identity")?
                != owner
            {
                return Err("cross-device heap");
            }
            let desc = unsafe { heap.GetDesc() };
            // Reject cross-node allocations until the caller has node-specific evidence.
            if desc.Properties.CreationNodeMask > 1 || desc.Properties.VisibleNodeMask > 1 {
                return Err("multi-node allocation");
            }
            let info = unsafe { device.GetResourceAllocationInfo(0, &[d]) };
            if info.SizeInBytes == u64::MAX
                || info.SizeInBytes == 0
                || *bytes < info.SizeInBytes
                || info.Alignment == 0
                || offset % info.Alignment != 0
            {
                return Err("unproved placed range");
            }
            let (start, end) =
                checked_range(*offset, *bytes, desc.SizeInBytes).ok_or("bad heap range")?;
            Some((
                heap.cast::<IUnknown>().map_err(|_| "no heap identity")?,
                start,
                end,
            ))
        }
    };
    Ok(Validated {
        resource: resource
            .cast::<IUnknown>()
            .map_err(|_| "no resource identity")?,
        heap,
    })
}

pub(crate) fn camera_ok(c: &abi::Constants, render: [u32; 2]) -> bool {
    let aspect = render[0] as f32 / render[1] as f32;
    let bools = [
        c.depth_inverted,
        c.camera_motion_included,
        c.motion_vectors_3d,
        c.reset,
        c.orthographic_projection,
        c.motion_vectors_dilated,
        c.motion_vectors_jittered,
    ];
    let matrices = [
        &c.camera_view_to_clip,
        &c.clip_to_camera_view,
        &c.clip_to_lens_clip,
        &c.clip_to_prev_clip,
        &c.prev_clip_to_clip,
    ];
    // Decline absent/NaN/sentinel observations; the future caller still must prove their meaning.
    let valid_float = |x: &f32| x.is_finite() && x.abs() != f32::MAX;
    let finite = |v: &[f32]| v.iter().all(valid_float);
    bools.iter().all(|b| *b == abi::TRUE || *b == abi::FALSE)
        && c.motion_vectors_3d == abi::FALSE
        && c.orthographic_projection == abi::FALSE
        && matrices
            .iter()
            .all(|m| m.iter().all(|row| finite(row)) && m.iter().flatten().any(|x| *x != 0.0))
        && finite(&c.camera_pos)
        && finite(&c.camera_up)
        && finite(&c.camera_right)
        && finite(&c.camera_fwd)
        && [&c.camera_up, &c.camera_right, &c.camera_fwd]
            .iter()
            .all(|v| v.iter().any(|x| *x != 0.0))
        && finite(&c.jitter_offset)
        && finite(&c.mvec_scale)
        && c.mvec_scale.iter().all(|v| *v != 0.0)
        // Streamline marks these two coordinates optional. Either both are
        // present or both remain unset. The full projection carries the lens.
        && (finite(&c.camera_pinhole_offset) || c.camera_pinhole_offset == [f32::MAX; 2])
        && abi::motion_invalid_ok(c.motion_vectors_invalid_value,c.camera_motion_included==abi::TRUE)
        && valid_float(&c.min_relative_linear_depth_object_separation)
        && c.camera_near.is_finite()
        && c.camera_near > 0.0
        && c.camera_far.is_finite()
        && c.camera_far > c.camera_near
        && c.camera_fov > 0.0
        && c.camera_fov < std::f32::consts::PI
        && c.camera_aspect_ratio.is_finite()
        && (c.camera_aspect_ratio - aspect).abs() < 0.01
}

/// The caller must have validated this exact frame, allocations, input semantics and
/// domain (linear pre-HUD radiance/exposure), fulfilled any copy/alias/UAV dependencies,
/// and transitioned the tracked subresources before calling. No implicit upload and no
/// recursive title-list dispatch. A full native scene of a different format or subrect is
/// refused instead of guessing. Hold the output separately through its *consumer's* fence.
/// `restore` must restore the host list's real descriptor heaps/root signatures/tables/PSO
/// and replay the native draw state (see draw::State::replay), even if the SDK fails.
/// Follow with output UAV ordering and a tracked read transition before consumer substitution.
/// On Err never expose the private (possibly partial) UAV or submit its consumers.
pub(crate) fn record_native(
    host: &crate::host::HostList,
    f: &Frame<'_>,
    restore: impl FnOnce(&crate::host::HostList),
) -> Result<RecordedOutput, String> {
    let p = PLAN.get().ok_or("Streamline is not initialized")?;
    if !p.dlss
        || !DLSS_READY.load(Acquire)
        || (!series_x_fg_opt_in() && (p.framegen || p.asked.framegen_ask != plan::FramegenAsk::ForcedOff))
        || dlss_live() == plan::LiveMode::Off
    {
        return Err("native adapter requires enabled SR and either FG off or the Series X FG opt-in".into());
    }
    let r = f.scene.extent;
    let o = f.output.extent;
    if f.sequence == 0
        || r.contains(&0)
        || o.contains(&0)
        || r[0] >= o[0]
        || r[1] >= o[1]
        || !camera_ok(&f.constants, r)
        || !f.pre_exposure.is_finite()
        || f.pre_exposure <= 0.0
    {
        return Err("not a verified perspective upscale with valid exposure/camera".into());
    }
    if f.motion.extent != r && f.motion.extent != o {
        return Err("unsupported motion extent".into());
    }
    if unsafe { host.list.GetType() } != D3D12_COMMAND_LIST_TYPE_DIRECT {
        return Err("expected an open direct list".into());
    }
    let mut dev: Option<ID3D12Device> = None;
    unsafe { host.list.GetDevice(&mut dev) }.map_err(|_| "no list device")?;
    let device = dev.ok_or("no list device")?;
    let mut views = vec![
        (COLOUR, &f.scene, r),
        (DEPTH, &f.depth, r),
        (MOTION, &f.motion, f.motion.extent),
        (OUTPUT, &f.output, o),
    ];
    if let Exposure::Texture(v) = &f.exposure {
        views.push((EXPOSURE, v, [1, 1]))
    }
    let mut ids: Vec<Validated> = Vec::with_capacity(views.len());
    let mut textures: Textures = Default::default();
    for &(slot, v, size) in &views {
        let id = validate_view(&device, v, slot, size)?;
        if ids.iter().any(|prev| {
            prev.resource == id.resource
                || matches!((&prev.heap,&id.heap),
            (Some((p,a,b)),Some((q,c,d))) if p==q && overlaps(*a,*b,*c,*d))
        }) {
            return Err("native SR views alias".into());
        }
        ids.push(id);
        textures[slot] = Some((v.resource.clone(), v.state.0 as u32));
    }
    for (_, v, _) in views {
        host.keep(v.resource);
        if let Backing::Placed { heap, .. } = &v.backing {
            host.keep(*heap)
        }
    }
    let mut constants = f.constants;
    constants.base = abi::BaseStructure::new(abi::CONSTANTS, 2);
    let cam = RecordingCamera {
        render: r,
        output: o,
        motion: f.motion.extent,
        hdr: f.hdr,
        constants,
    };
    UPSCALES.fetch_add(1, Relaxed);
    let id = NEXT_ID.fetch_add(1, Relaxed) + 1;
    let result = record_frame(
        host.list.as_raw(),
        &textures,
        &cam,
        f.pre_exposure,
        id,
        Some(f.sequence),
    );
    restore(host); // The SDK can modify list state even on an error.
    let done = result.inspect_err(|_| {
        FAILED.fetch_add(1, Relaxed);
    })?;
    let all = count_recorded(id, &done);
    let native_recorded = NATIVE_RECORDED.fetch_add(1, Relaxed) + 1;
    tracing::debug!(
        frame = f.sequence,
        id,
        evaluations_all_routes = all,
        native_recorded,
        mode = done.mode,
        "native DLSS SR recorded (not submitted or presented)"
    );
    Ok(RecordedOutput {
        sequence: f.sequence,
        evaluation_id: id,
        render_extent: r,
        output_extent: o,
        output: f.output.resource.clone(),
        actual_mode: done.mode,
        over_budget: done.over_budget,
        framegen: (series_x_fg_ready() && !done.over_budget).then(|| SeriesXFrame::new(
            Source::Fixed(f.depth.resource.clone(), f.depth.state.0 as u32),
            Source::Fixed(f.motion.resource.clone(), f.motion.state.0 as u32),
            cam,
        )),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_subrect_or_unknown_overlap_is_never_a_full_view() {
        assert!(full_rect([0, 0], [2560, 1440], 2560, 1440));
        assert!(!full_rect([1, 0], [2560, 1440], 2561, 1440));
        assert!(!full_rect([0, 0], [1280, 720], 2560, 1440));
        assert!(!full_rect([0, 0], [0, 0], 0, 0));
        assert!(overlaps(0, 64, 63, 128));
        assert!(!overlaps(0, 64, 64, 128));
        assert!(!overlaps(512, 640, 32, 48));
        assert_eq!(checked_range(u64::MAX, 2, u64::MAX), None);
        assert_eq!(checked_range(64, 64, 127), None);
    }
    #[test]
    fn route_history_rejects_replay_and_never_inherits_guest_history() {
        let decision = history_decision;
        assert_eq!(decision(SrHistory::Fresh, Some(4)), Ok(true));
        assert_eq!(
            decision(SrHistory::Title, Some(4)),
            Err("viewport already used by the title path")
        );
        assert_eq!(
            decision(SrHistory::Native(5, true), Some(5)),
            Err("duplicate or late native frame")
        );
        assert_eq!(decision(SrHistory::Native(5, true), Some(6)), Ok(false));
        assert_eq!(decision(SrHistory::Native(5, false), Some(6)), Ok(true));
        assert_eq!(decision(SrHistory::Native(5, true), Some(9)), Ok(true));
        assert_eq!(decision(SrHistory::Native(5, true), None), Ok(true));
        assert_eq!(decision(SrHistory::Title, None), Ok(false));
    }
}
