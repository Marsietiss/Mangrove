//! The occupancy harness: a title's translated programs, each in its own named
//! pipeline (`ID3D12Object::SetName` = the job's label), run on the device in a loop
//! for a profiler to read registers per thread, occupancy and its limiter per program
//! (Nsight Graphics GPU Trace through `W\tools\ngfx-trace.ps1`), and its card time a
//! call from timestamps around every call. No output is compared: the inputs are a
//! heap of raw views of one buffer (every slot; zeros, or the pattern with
//! `LARP_OCC_FILL`), zero user data, root views of that buffer, and the programs do
//! what those make them do. A program reading an acceleration structure
//! (root SRV `t<SLOT_RTAS>`) is left out and said so.
//!
//! - `LARP_OCC_JOBS`: a file, a job a line: `<label> cs <container>`,
//!   `<label> ms <mesh container> <pixel container>` (mesh and pixel pipeline;
//!   zero positions: the pixel program rarely runs), `<label> vs <vertex container>
//!   <pixel container>`, or `<label> fs <pixel container>` (the pixel program under
//!   a full-target triangle from [`host::stub_vs_positioned`]), or `<label> fv <pixel
//!   container>` (the same, its float inputs fed from the position: they differ per pixel);
//! - `LARP_OCC_SECS` (default 6): how long the loop runs;
//! - `LARP_OCC_GROUPS` (default 2048): groups a dispatch, mesh groups a dispatch, or
//!   triangles a vertex draw;
//! - `LARP_OCC_SIZE` (default 1024): the targets' width and height;
//! - `LARP_OCC_REPS` (default 1): calls a job a round, inside one marker named by its label
//!   (the profiler's per-range table), timed together and divided;
//! - `LARP_OCC_DUMP`: a folder for each listed container's translation (see the test);
//! - `LARP_OCC_UD=pattern`: user data from the pattern too (the equivalence test's);
//! - `LARP_OCC_SEEDS` (equivalence check, default 1): seeds of the pattern a mesh job is
//!   tried on, in order, until its off form writes an output value other than zero;
//! - `LARP_OCC_MAGIC=<hex>[,..]` (equivalence check): from seed 16 on, one dword in four of the
//!   views' buffer holds one of these marker values (programs gated on a marker word);
//! - `LARP_OCC_FILL=pattern`: the views' buffer holds a fixed pseudo-random pattern
//!   ([`pattern`]: floats of magnitude 0.5 to 1 and packed vertex indices below 128)
//!   instead of zeros, so programs that zeros send home early do their work.
//!
//! [`occ_mesh_equivalence`] (`LARP_MESH_LOOP`, LARP-SHADER-2): each `ms` job of the list
//! drawn with the mesh program translated off, on and in the planted wrong form, on the
//! pattern; every output value each thread writes (a test-only copy, `Lower::tap`), the
//! pipeline statistics and the targets compared.
//!
//! The translator's switches (`LARP_F16_NATIVE`, ...) are read from the environment as
//! a launch reads them: one process per arm.
//!
//! `cargo test -p larp-shader --lib occ_programs -- --ignored --nocapture`.

use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{HSTRING, Interface};

use super::HostShader;
use super::host::{self, Host};

const HEAP: u32 = 1_000_000;
const TITLE_LIMIT: u32 = HEAP - 1 - 1 - (1 << 17) - (1 << 18);
const SAMPLERS: u32 = 2048;
const ZEROS: u64 = 1 << 24;
/// What the equivalence check's tap holds where no thread wrote.
const SENTINEL: u32 = 0xA5A5_5A5A;
/// The first seed on which `LARP_OCC_MAGIC` values are planted in the views' buffer.
const MAGIC_FROM: u32 = 16;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn translate_as_launched(container: &str) -> Result<HostShader, String> {
    super::shader::set_view_heap_limit(HEAP - 1);
    super::shader::set_view_title_limit(TITLE_LIMIT);
    let bytes = std::fs::read(container).map_err(|e| format!("{container}: {e}"))?;
    super::translate(&bytes).map_err(|e| format!("{container}: {e}"))
}

enum Call {
    Dispatch(u32),
    Mesh(u32),
    Draw { vertices: u32, stride: u32 },
}

struct Job {
    label: String,
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    compute: bool,
    /// Root parameters: user data (zeros) per stage, then (parameter, kind) of each root view.
    stages: Vec<u32>,
    views: Vec<(u32, u8, u8)>,
    targets: Vec<(u32, DXGI_FORMAT)>,
    dsv: DXGI_FORMAT,
    call: Call,
    ticks: Vec<u64>,
}

/// Root views of these stages, as `Host::root_signature_for` orders them: (parameter, slot, kind).
fn root_views(stages: &[&HostShader]) -> Vec<(u32, u8, u8)> {
    let mut v: Vec<(u8, u8)> = stages
        .iter()
        .flat_map(|s| {
            let c = s.root_cbvs.iter().map(|&r| (r, 0));
            c.chain(s.root_srvs.iter().map(|&r| (r, 1))).chain(s.root_uavs.iter().map(|&r| (r, 2)))
        })
        .collect();
    v.sort_unstable();
    v.dedup();
    v.into_iter().enumerate().map(|(k, (slot, kind))| (stages.len() as u32 + k as u32, slot, kind)).collect()
}

fn job(host: &Host, line: &str, groups: u32) -> Result<Job, String> {
    let f: Vec<&str> = line.split_whitespace().collect();
    let (label, kind) = (f[0].to_owned(), f[1]);
    let made = |stages: Vec<&HostShader>| -> Result<(), String> {
        for s in &stages {
            if s.root_srvs.contains(&super::sites::SLOT_RTAS) {
                return Err("reads an acceleration structure: not run here".into());
            }
        }
        Ok(())
    };
    let (root, pso, compute, stages, views, ps_dxil, call) = match (kind, &f[2..]) {
        ("cs", [c]) => {
            let cs = translate_as_launched(c)?;
            made(vec![&cs])?;
            let (root, pso) = host.compute_pipeline(&cs)?;
            let views = root_views(&[&cs]);
            (root, pso, true, vec![cs.user_data_dwords().max(1)], views, None, Call::Dispatch(groups))
        }
        ("ms", [m, p]) => {
            // `-`: a mesh program the ranking shows alone, with a pixel program that reads nothing.
            let ps = if *p == "-" { host::stub_ps() } else { translate_as_launched(p)? };
            let ms = translate_as_launched(m)?;
            made(vec![&ms, &ps])?;
            let (root, pso) = host.mesh_pipeline(&ms, &ps)?;
            let views = root_views(&[&ms, &ps]);
            let st = vec![ms.user_data_dwords().max(1), ps.user_data_dwords().max(1)];
            (root, pso, false, st, views, Some(ps.dxil.clone()), Call::Mesh(groups))
        }
        ("vs", [v, p]) => {
            let (vs, ps) = (translate_as_launched(v)?, translate_as_launched(p)?);
            made(vec![&vs, &ps])?;
            let (root, pso) = host.pipeline(&vs, &ps)?;
            let views = root_views(&[&vs, &ps]);
            let st = vec![vs.user_data_dwords().max(1), ps.user_data_dwords().max(1)];
            let stride = host::vertex_stride(&vs.dxil)?;
            (root, pso, false, st, views, Some(ps.dxil.clone()), Call::Draw { vertices: 3 * groups, stride })
        }
        ("fs" | "fv", [p]) => {
            let ps = translate_as_launched(p)?;
            made(vec![&ps])?;
            // fv: every float input of the pixel program varies across the target (x / y)
            let vs = if kind == "fv" { host::stub_vs_varying(&ps)? } else { host::stub_vs_positioned(&ps)? };
            let (root, pso) = host.pipeline(&vs, &ps)?;
            let views = root_views(&[&vs, &ps]);
            let st = vec![1, ps.user_data_dwords().max(1)];
            (root, pso, false, st, views, Some(ps.dxil.clone()), Call::Draw { vertices: 3, stride: 16 })
        }
        _ => return Err(format!("bad job line {line:?}")),
    };
    // SAFETY: naming a live object.
    unsafe { pso.SetName(&HSTRING::from(label.as_str())) }.map_err(|e| e.to_string())?;
    let (targets, dsv) = match &ps_dxil {
        Some(d) => host::targets(d)?,
        None => (Vec::new(), DXGI_FORMAT_UNKNOWN),
    };
    Ok(Job { label, root, pso, compute, stages, views, targets, dsv, call, ticks: Vec::new() })
}

/// A mesh job of the equivalence check: the mesh container translated as the current
/// `LARP_MESH_LOOP` override says, drawn with [`host::probe_ps`] of its own outputs.
fn mesh_probe_job(host: &Host, label: &str, m: &str, groups: u32) -> Result<Job, String> {
    let ms = translate_as_launched(m)?;
    if ms.root_srvs.contains(&super::sites::SLOT_RTAS) {
        return Err("reads an acceleration structure: not run here".into());
    }
    let ps = host::probe_ps(&ms.dxil)?;
    let (root, pso) = host.mesh_pipeline(&ms, &ps)?;
    let views = root_views(&[&ms, &ps]);
    let stages = vec![ms.user_data_dwords().max(1), ps.user_data_dwords().max(1)];
    let (targets, dsv) = host::targets(&ps.dxil)?;
    Ok(Job { label: label.to_owned(), root, pso, compute: false, stages, views, targets, dsv, call: Call::Mesh(groups), ticks: Vec::new() })
}

fn buffer(device: &ID3D12Device, bytes: u64, heap: D3D12_HEAP_TYPE, state: D3D12_RESOURCE_STATES, uav: bool) -> Result<ID3D12Resource, String> {
    let mut r: Option<ID3D12Resource> = None;
    // SAFETY: valid descriptions and out pointer.
    unsafe {
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: bytes,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    Flags: if uav { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE },
                    ..Default::default()
                },
                state,
                None,
                &mut r,
            )
            .map_err(|e| e.to_string())?;
    }
    r.ok_or_else(|| "no buffer".into())
}

fn target(device: &ID3D12Device, size: u32, format: DXGI_FORMAT, depth: bool) -> Result<ID3D12Resource, String> {
    let mut r: Option<ID3D12Resource> = None;
    let clear = D3D12_CLEAR_VALUE {
        Format: format,
        Anonymous: if depth {
            D3D12_CLEAR_VALUE_0 { DepthStencil: D3D12_DEPTH_STENCIL_VALUE { Depth: 1.0, Stencil: 0 } }
        } else {
            D3D12_CLEAR_VALUE_0 { Color: [0.0; 4] }
        },
    };
    // SAFETY: valid descriptions and out pointer.
    unsafe {
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: u64::from(size),
                    Height: size,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Flags: if depth { D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL } else { D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET },
                    ..Default::default()
                },
                if depth { D3D12_RESOURCE_STATE_DEPTH_WRITE } else { D3D12_RESOURCE_STATE_RENDER_TARGET },
                Some(&clear),
                &mut r,
            )
            .map_err(|e| e.to_string())?;
    }
    r.ok_or_else(|| "no target".into())
}


/// The views' buffer content with `LARP_OCC_FILL=pattern`: dword `i` from a hash of `i`,
/// half of them floats of magnitude 0.5 to 1 (positions and factors that land on the
/// target), half three packed 10-bit indices below 128 (a mesh lane's corner indices).
pub(super) fn pattern(i: u32) -> u32 {
    pattern_seeded(i, 0)
}

/// [`pattern`] from another seed (0: [`pattern`] itself): the equivalence check tries seeds
/// until a mesh program's off form writes values (`LARP_OCC_SEEDS`).
pub(super) fn pattern_seeded(i: u32, seed: u32) -> u32 {
    let mut h = i.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B ^ seed.wrapping_mul(0x7FEB_352D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    if h & 1 == 1 {
        let sign = (h >> 1 & 1) << 31;
        sign | 0x3F00_0000 | (h >> 9 & 0x7F_FFFF)
    } else {
        (h >> 2) % 128 | ((h >> 11) % 128) << 10 | ((h >> 20) % 128) << 20
    }
}

/// The device objects every job shares: queue, list, view heap (every slot a raw view of
/// the input buffer), sampler heap, the input buffer and a UAV buffer.
struct Bench {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    alloc: ID3D12CommandAllocator,
    cl: ID3D12GraphicsCommandList6,
    heap: ID3D12DescriptorHeap,
    samplers: ID3D12DescriptorHeap,
    input: ID3D12Resource,
    uav: ID3D12Resource,
    fence: ID3D12Fence,
    fenced: std::cell::Cell<u64>,
    /// User data from [`pattern`] (dword `k` of a stage: `pattern(0x4000_0000 + k)`), not zeros.
    ud_pattern: bool,
    /// The seed of the views' buffer and the user data ([`pattern_seeded`]; 0: [`pattern`]).
    seed: u32,
    /// User-data dwords of the first stage set to these values (dword, value) over the rest.
    ud_set: Vec<(u32, u32)>,
    /// Root views of these slots bound at this byte of the input buffer (slot, byte), not at 0.
    root_at: Vec<(u8, u64)>,
}

impl Bench {
    /// SAFETY (all methods): D3D12 calls on live objects with valid descriptions; every
    /// resource and heap outlives the lists that use them, each of which is waited for.
    unsafe fn new(host: &Host, fill: bool) -> Bench {
        unsafe {
            let device = host.device.clone();
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap();
            let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let cl: ID3D12GraphicsCommandList6 = device
                .CreateCommandList::<_, _, ID3D12GraphicsCommandList>(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                .unwrap()
                .cast()
                .unwrap();
            cl.Close().unwrap();
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: HEAP,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .unwrap();
            let input = buffer(&device, ZEROS, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON, false).unwrap();
            let uav = buffer(&device, ZEROS, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, true).unwrap();
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            let cpu = heap.GetCPUDescriptorHandleForHeapStart();
            let raw = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_SRV { FirstElement: 0, NumElements: (ZEROS / 4) as u32, StructureByteStride: 0, Flags: D3D12_BUFFER_SRV_FLAG_RAW },
                },
            };
            for slot in 0..HEAP as usize {
                device.CreateShaderResourceView(&input, Some(&raw), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + slot * step });
            }
            let samplers: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
                    NumDescriptors: SAMPLERS,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .unwrap();
            let sstep = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER) as usize;
            let scpu = samplers.GetCPUDescriptorHandleForHeapStart();
            for slot in 0..SAMPLERS as usize {
                device.CreateSampler(
                    &D3D12_SAMPLER_DESC {
                        Filter: D3D12_FILTER_MIN_MAG_MIP_POINT,
                        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                        MaxLOD: f32::MAX,
                        ..Default::default()
                    },
                    D3D12_CPU_DESCRIPTOR_HANDLE { ptr: scpu.ptr + slot * sstep },
                );
            }
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let mut b = Bench { device, queue, alloc, cl, heap, samplers, input, uav, fence, fenced: std::cell::Cell::new(0), ud_pattern: false, seed: 0, ud_set: Vec::new(), root_at: Vec::new() };
            if fill {
                b.fill(0);
            }
            b
        }
    }

    /// The views' buffer from [`pattern_seeded`] with `seed`, and user data from it too
    /// when [`Self::ud_pattern`].
    unsafe fn fill(&mut self, seed: u32) {
        unsafe {
            self.seed = seed;
            let up = buffer(&self.device, ZEROS, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, false).unwrap();
            let mut p = std::ptr::null_mut();
            up.Map(0, None, Some(&mut p)).unwrap();
            let words = std::slice::from_raw_parts_mut(p.cast::<u32>(), (ZEROS / 4) as usize);
            // `LARP_OCC_MAGIC=<hex>[,<hex>...]`: from seed MAGIC_FROM on (past the seeds the
            // other programs were counted on, so their inputs stay as they were), one dword in
            // four holds one of these values: a program that does its work only when a loaded
            // dword equals a marker (c89489af: 0x00CDFFFF) never meets it in the pattern.
            let magic: Vec<u32> = env("LARP_OCC_MAGIC")
                .map(|v| v.split(',').map(|x| u32::from_str_radix(x.trim().trim_start_matches("0x"), 16).expect("LARP_OCC_MAGIC hex")).collect())
                .unwrap_or_default();
            for (i, w) in words.iter_mut().enumerate() {
                *w = pattern_seeded(i as u32, seed);
                if seed >= MAGIC_FROM && !magic.is_empty() {
                    let h = pattern_seeded(i as u32 ^ 0x5A5A_0000, seed);
                    if h >> 3 & 3 == 0 {
                        *w = magic[(h >> 5) as usize % magic.len()];
                    }
                }
            }
            up.Unmap(0, None);
            self.begin();
            self.cl.CopyBufferRegion(&self.input, 0, &up, 0, ZEROS);
            self.submit();
            drop(up);
        }
    }

    /// `bytes` copied into the input buffer at byte `at` (over what is there).
    unsafe fn overlay(&self, at: u64, bytes: &[u8]) {
        unsafe {
            let n = (bytes.len() as u64).max(4);
            let up = buffer(&self.device, n, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, false).unwrap();
            let mut p = std::ptr::null_mut();
            up.Map(0, None, Some(&mut p)).unwrap();
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.cast::<u8>(), bytes.len());
            up.Unmap(0, None);
            self.begin();
            self.cl.CopyBufferRegion(&self.input, at, &up, 0, bytes.len() as u64);
            self.submit();
        }
    }

    unsafe fn begin(&self) {
        unsafe {
            self.alloc.Reset().unwrap();
            self.cl.Reset(&self.alloc, None).unwrap();
            self.cl.SetDescriptorHeaps(&[Some(self.heap.clone()), Some(self.samplers.clone())]);
        }
    }

    /// Closes, runs and waits for the list; panics on a removed device.
    unsafe fn submit(&self) {
        unsafe {
            self.cl.Close().unwrap();
            self.queue.ExecuteCommandLists(&[Some(self.cl.cast().unwrap())]);
            let n = self.fenced.get() + 1;
            self.fenced.set(n);
            self.queue.Signal(&self.fence, n).unwrap();
            while self.fence.GetCompletedValue() < n {
                if let Err(r) = self.device.GetDeviceRemovedReason() {
                    panic!("device removed after list {n}: {r:?}");
                }
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
        }
    }

    /// The job's pipeline, root data (zero user data, root views of the input buffer and
    /// the UAV buffer) and, for graphics, its targets and a viewport of `size`.
    unsafe fn bind(&self, j: &Job, rtvs: &[D3D12_CPU_DESCRIPTOR_HANDLE], dsv: Option<&D3D12_CPU_DESCRIPTOR_HANDLE>, size: u32) {
        unsafe {
            let cl = &self.cl;
            cl.SetPipelineState(&j.pso);
            if j.compute {
                cl.SetComputeRootSignature(&j.root);
            } else {
                cl.SetGraphicsRootSignature(&j.root);
            }
            for (p, &dwords) in j.stages.iter().enumerate() {
                let mut ud: Vec<u32> = (0..dwords).map(|k| if self.ud_pattern { pattern_seeded(0x4000_0000 + k, self.seed) } else { 0 }).collect();
                if p == 0 {
                    for &(k, v) in &self.ud_set {
                        if let Some(w) = ud.get_mut(k as usize) {
                            *w = v;
                        }
                    }
                }
                if j.compute {
                    cl.SetComputeRoot32BitConstants(p as u32, dwords, ud.as_ptr().cast(), 0);
                } else {
                    cl.SetGraphicsRoot32BitConstants(p as u32, dwords, ud.as_ptr().cast(), 0);
                }
            }
            for &(p, slot, kind) in &j.views {
                let at = self.root_at.iter().find(|r| r.0 == slot && kind == 1).map_or(0, |r| r.1);
                let (z, u) = (self.input.GetGPUVirtualAddress() + at, self.uav.GetGPUVirtualAddress());
                match (j.compute, kind) {
                    (true, 0) => cl.SetComputeRootConstantBufferView(p, z),
                    (true, 1) => cl.SetComputeRootShaderResourceView(p, z),
                    (true, _) => cl.SetComputeRootUnorderedAccessView(p, u),
                    (false, 0) => cl.SetGraphicsRootConstantBufferView(p, z),
                    (false, 1) => cl.SetGraphicsRootShaderResourceView(p, z),
                    (false, _) => cl.SetGraphicsRootUnorderedAccessView(p, u),
                }
            }
            if !j.compute {
                cl.OMSetRenderTargets(rtvs.len() as u32, Some(rtvs.as_ptr()), false, dsv.map(|d| d as *const _));
                cl.RSSetViewports(&[D3D12_VIEWPORT { Width: size as f32, Height: size as f32, MaxDepth: 1.0, ..Default::default() }]);
                cl.RSSetScissorRects(&[windows::Win32::Foundation::RECT { left: 0, top: 0, right: size as i32, bottom: size as i32 }]);
                cl.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            }
        }
    }
}

/// The host's widest wave, as a launch sets it (larp-gpu host.rs: `WaveLaneCountMax`): 32
/// on NVIDIA, which makes console wave64 programs their wave32 forms.
fn launch_waves(host: &Host) {
    let mut o1 = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
    // SAFETY: a feature query into a structure of its size.
    unsafe { host.device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS1, (&raw mut o1).cast(), size_of_val(&o1) as u32) }.expect("options1");
    super::set_host_max_wave(o1.WaveLaneCountMax);
    eprintln!("host waves {}..{} lanes", o1.WaveLaneCountMin, o1.WaveLaneCountMax);
}

/// A target's bytes, row by row without the copy's padding.
unsafe fn read_target(b: &Bench, t: &ID3D12Resource, state: D3D12_RESOURCE_STATES) -> Vec<u8> {
    unsafe {
        let desc = t.GetDesc();
        let mut fp = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let (mut rows, mut row_bytes, mut total) = (0u32, 0u64, 0u64);
        b.device.GetCopyableFootprints(&desc, 0, 1, 0, Some(&mut fp), Some(&mut rows), Some(&mut row_bytes), Some(&mut total));
        let back = buffer(&b.device, total, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false).unwrap();
        b.begin();
        let to = |s0, s1| D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(Some(t.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: s0,
                    StateAfter: s1,
                }),
            },
            ..Default::default()
        };
        b.cl.ResourceBarrier(&[to(state, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        let dst = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(back.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: fp },
        };
        let src = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(t.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        b.cl.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
        b.cl.ResourceBarrier(&[to(D3D12_RESOURCE_STATE_COPY_SOURCE, state)]);
        b.submit();
        let mut p = std::ptr::null_mut();
        back.Map(0, None, Some(&mut p)).unwrap();
        let mut out = Vec::with_capacity((rows as u64 * row_bytes) as usize);
        for r in 0..rows as usize {
            let row = std::slice::from_raw_parts(p.cast::<u8>().add(r * fp.Footprint.RowPitch as usize), row_bytes as usize);
            out.extend_from_slice(row);
        }
        back.Unmap(0, None);
        out
    }
}

/// `LARP_MESH_LOOP` on the device (LARP-SHADER-2): each `ms` job of `LARP_OCC_JOBS` drawn
/// on the pattern ([`pattern`]) with its mesh program translated off, on (the loop) and in
/// the planted wrong form (the loop skips the first wave); every output value each thread
/// writes ([`super::xcost::TAP`]), the drawing statistics, every target and the depth
/// compared with off's. A job counts only where off wrote an output value: nothing
/// written proves nothing. Passes where every counted
/// job's on form is the same as off and the planted form differs from off in every one.
#[test]
#[ignore = "a title's mesh programs named by LARP_OCC_JOBS: run by hand on the device"]
fn occ_mesh_equivalence() {
    use super::xcost::{MESH_LOOP, MESH_OFF, MESH_PLANTED, MeshOverride};
    let _one = super::host::GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let jobs_file = env("LARP_OCC_JOBS").expect("LARP_OCC_JOBS names the job list");
    let groups: u32 = env("LARP_OCC_GROUPS").map_or(256, |s| s.parse().expect("groups"));
    let size: u32 = env("LARP_OCC_SIZE").map_or(512, |s| s.parse().expect("size"));
    let host = Host::new().expect("device");
    launch_waves(&host);
    // Every vertex output and primitive the mesh programs write also goes to this slot
    // (`Lower::tap`), a record of 64 dwords a thread: the values compared.
    const TAP_SLOT: u32 = HEAP - 10;
    let tap_before = super::xcost::TAP.replace(Some(TAP_SLOT));
    let (mut counted, mut same, mut planted_caught, mut blank, mut skipped) = (0, 0, 0, 0, 0);
    let (mut seeded, mut values_total) = (0u32, 0usize);
    let mut bad = Vec::new();
    // SAFETY: see `Bench`.
    unsafe {
        let mut b = Bench::new(&host, true);
        b.ud_pattern = true;
        let rtv_heap: ID3D12DescriptorHeap =
            b.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 8, ..Default::default() }).unwrap();
        let dsv_heap: ID3D12DescriptorHeap =
            b.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV, NumDescriptors: 1, ..Default::default() }).unwrap();
        let rstep = b.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
        let stats_heap: ID3D12QueryHeap = {
            let mut q: Option<ID3D12QueryHeap> = None;
            b.device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS1, Count: 1, NodeMask: 0 }, &mut q).unwrap();
            q.unwrap()
        };
        let stats_back = buffer(&b.device, 256, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false).unwrap();
        // The tap starts as SENTINEL in every dword, so a value written as zero counts as
        // written; a job is tried on seeds 0.. (`LARP_OCC_SEEDS`, default 1) until its off
        // form writes a value other than zero.
        let seeds: u32 = env("LARP_OCC_SEEDS").map_or(1, |s| s.parse().expect("seeds"));
        let tap_bytes = u64::from(groups) * 128 * 256;
        let sentinel_up = buffer(&b.device, tap_bytes, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, false).unwrap();
        {
            let mut p = std::ptr::null_mut();
            sentinel_up.Map(0, None, Some(&mut p)).unwrap();
            std::slice::from_raw_parts_mut(p.cast::<u32>(), (tap_bytes / 4) as usize).fill(SENTINEL);
            sentinel_up.Unmap(0, None);
        }
        for line in std::fs::read_to_string(&jobs_file).expect("jobs").lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') || line.split_whitespace().nth(1) != Some("ms") {
                continue;
            }
            let label = line.split_whitespace().next().unwrap_or_default().to_owned();
            let (looped_before, _) = super::xcost::mesh_counts();
            let made: Result<Vec<Job>, String> = [MESH_OFF, MESH_LOOP, MESH_PLANTED]
                .into_iter()
                .map(|form| {
                    let _o = MeshOverride::set(form);
                    let m = line.split_whitespace().nth(2).unwrap_or_default();
                    mesh_probe_job(&host, &label, m, groups)
                })
                .collect();
            let (looped_after, _) = super::xcost::mesh_counts();
            let jobs = match made {
                Ok(j) => j,
                Err(e) => {
                    eprintln!("{label}: NOT RUN: {e}");
                    skipped += 1;
                    continue;
                }
            };
            if looped_after < looped_before + 2 {
                eprintln!("{label}: the mesh program was not looped (left as it was): not compared");
                skipped += 1;
                continue;
            }
            let mut pictures: Vec<Vec<Vec<u8>>> = Vec::new();
            let mut stats = Vec::new();
            let mut taps: Vec<Vec<u32>> = Vec::new();
            let mut seed_used = 0;
            for seed in 0..seeds {
            if b.seed != seed {
                b.fill(seed);
            }
            pictures.clear();
            stats.clear();
            taps.clear();
            seed_used = seed;
            for j in &jobs {
                let mut keep = Vec::new();
                let mut rtvs = vec![D3D12_CPU_DESCRIPTOR_HANDLE::default(); j.targets.iter().map(|t| t.0 as usize + 1).max().unwrap_or(0)];
                for &(row, format) in &j.targets {
                    let t = target(&b.device, size, format, false).unwrap();
                    let h = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: rtv_heap.GetCPUDescriptorHandleForHeapStart().ptr + row as usize * rstep };
                    b.device.CreateRenderTargetView(&t, None, h);
                    rtvs[row as usize] = h;
                    keep.push((t, false));
                }
                for row in 0..rtvs.len() {
                    if rtvs[row].ptr == 0 {
                        let h = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: rtv_heap.GetCPUDescriptorHandleForHeapStart().ptr + row * rstep };
                        let desc = D3D12_RENDER_TARGET_VIEW_DESC { Format: DXGI_FORMAT_R8G8B8A8_UNORM, ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D, ..Default::default() };
                        b.device.CreateRenderTargetView(None, Some(&desc), h);
                        rtvs[row] = h;
                    }
                }
                let dsv = (j.dsv != DXGI_FORMAT_UNKNOWN).then(|| {
                    let t = target(&b.device, size, j.dsv, true).unwrap();
                    let h = dsv_heap.GetCPUDescriptorHandleForHeapStart();
                    b.device.CreateDepthStencilView(&t, None, h);
                    keep.push((t, true));
                    h
                });
                let tap = buffer(&b.device, tap_bytes, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COPY_DEST, true).unwrap();
                let step = b.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
                let uav_desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_TYPELESS,
                    ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                    Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_UAV { FirstElement: 0, NumElements: (tap_bytes / 4) as u32, Flags: D3D12_BUFFER_UAV_FLAG_RAW, ..Default::default() },
                    },
                };
                b.device.CreateUnorderedAccessView(&tap, None, Some(&uav_desc), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: b.heap.GetCPUDescriptorHandleForHeapStart().ptr + TAP_SLOT as usize * step });
                b.begin();
                b.cl.CopyBufferRegion(&tap, 0, &sentinel_up, 0, tap_bytes);
                b.cl.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                            pResource: std::mem::ManuallyDrop::new(Some(tap.clone())),
                            Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                            StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                            StateAfter: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        }),
                    },
                    ..Default::default()
                }]);
                for (k, h) in rtvs.iter().enumerate() {
                    if j.targets.iter().any(|t| t.0 as usize == k) {
                        b.cl.ClearRenderTargetView(*h, &[0.0; 4], None);
                    }
                }
                if let Some(d) = &dsv {
                    b.cl.ClearDepthStencilView(*d, D3D12_CLEAR_FLAG_DEPTH | D3D12_CLEAR_FLAG_STENCIL, 1.0, 0, None);
                }
                b.bind(j, &rtvs, dsv.as_ref(), size);
                let Call::Mesh(g) = j.call else { unreachable!() };
                b.cl.BeginQuery(&stats_heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, 0);
                b.cl.DispatchMesh(g, 1, 1);
                b.cl.EndQuery(&stats_heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, 0);
                b.cl.ResolveQueryData(&stats_heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, 0, 1, &stats_back, 0);
                b.submit();
                let mut p = std::ptr::null_mut();
                stats_back.Map(0, None, Some(&mut p)).unwrap();
                let st = *p.cast::<D3D12_QUERY_DATA_PIPELINE_STATISTICS1>();
                stats_back.Unmap(0, None);
                stats.push((st.MSInvocations, st.MSPrimitives, st.CInvocations, st.CPrimitives, st.PSInvocations));
                let back = buffer(&b.device, tap_bytes, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false).unwrap();
                b.begin();
                b.cl.CopyBufferRegion(&back, 0, &tap, 0, tap_bytes);
                b.submit();
                let mut p = std::ptr::null_mut();
                back.Map(0, None, Some(&mut p)).unwrap();
                taps.push(std::slice::from_raw_parts(p.cast::<u32>(), (tap_bytes / 4) as usize).to_vec());
                back.Unmap(0, None);
                let mut pic = Vec::new();
                for (t, depth) in &keep {
                    let state = if *depth { D3D12_RESOURCE_STATE_DEPTH_WRITE } else { D3D12_RESOURCE_STATE_RENDER_TARGET };
                    pic.push(read_target(&b, t, state));
                }
                pictures.push(pic);
            }
            if taps[0].iter().any(|&x| x != SENTINEL && x != 0) {
                break;
            }
            }
            let cleared = |pic: &Vec<Vec<u8>>, j: &Job| {
                let colours = j.targets.len();
                pic.iter().enumerate().all(|(k, bytes)| {
                    if k < colours {
                        bytes.iter().all(|&x| x == 0)
                    } else {
                        // depth cleared to 1.0 (any format): every texel alike
                        bytes.chunks(4).all(|c| c == &bytes[..4])
                    }
                })
            };
            let differs = |a: &Vec<Vec<u8>>, z: &Vec<Vec<u8>>| -> usize {
                a.iter().zip(z).map(|(x, y)| x.iter().zip(y).filter(|(p, q)| p != q).count()).sum()
            };
            eprintln!("{label}: (mesh lanes, mesh primitives, clipper in, clipper out, pixels) off {:?} on {:?} planted {:?}", stats[0], stats[1], stats[2]);
            // Mesh lanes differ by design (one wave a group on): primitives, clipping and pixels must not.
            let drawn = |t: &(u64, u64, u64, u64, u64)| (t.1, t.2, t.3, t.4);
            if drawn(&stats[0]) != drawn(&stats[1]) {
                bad.push(format!("{label}: pipeline statistics differ: off {:?} on {:?}", stats[0], stats[1]));
            }
            let written = taps[0].iter().filter(|&&x| x != SENTINEL).count();
            let values = taps[0].iter().filter(|&&x| x != SENTINEL && x != 0).count();
            let tap_diff = |k: usize| taps[0].iter().zip(&taps[k]).filter(|(a, z)| a != z).count();
            if values == 0 {
                eprintln!("{label}: off wrote {written} output dwords, none other than zero, on {seeds} seed(s): NOT COUNTED");
                blank += 1;
                continue;
            }
            counted += 1;
            values_total += values;
            if seed_used > 0 {
                seeded += 1;
            }
            let drew = !cleared(&pictures[0], &jobs[0]);
            let (d_on, d_planted) = (
                differs(&pictures[0], &pictures[1]) + tap_diff(1),
                differs(&pictures[0], &pictures[2]) + tap_diff(2),
            );
            eprintln!("{label}: seed {seed_used}, output dwords written {written} ({values} not zero), picture {}; differing from off (target bytes + output dwords): on {d_on}, planted {d_planted}", if drew { "drawn" } else { "blank" });
            if d_on == 0 {
                same += 1;
            } else {
                bad.push(format!("{label}: on differs from off in {d_on} bytes"));
            }
            // the planted form shows in the values or in what it drew (its first wave's
            // outputs left unwritten)
            if d_planted > 0 || drawn(&stats[0]) != drawn(&stats[2]) {
                planted_caught += 1;
            }
        }
    }
    super::xcost::TAP.set(tap_before);
    println!("mesh loop equivalence: {counted} counted ({seeded} on a seed past 0; {values_total} output dwords other than zero compared), {same} same as off, planted caught in {planted_caught}, {blank} blank (not counted), {skipped} not run or not looped");
    assert!(counted > 0, "no job wrote an output value: the check proves nothing");
    assert!(bad.is_empty(), "{bad:#?}");
    assert!(planted_caught == counted, "the planted wrong form was caught in {planted_caught} of {counted}: the comparison cannot fail there");
}

/// The UAV buffer's dwords, read back (DC-SPEC-1's differential test compares
/// the output every thread wrote, exactly).
unsafe fn read_uav(b: &Bench) -> Vec<u32> {
    unsafe {
        let back = buffer(&b.device, ZEROS, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false).unwrap();
        b.begin();
        b.cl.CopyBufferRegion(&back, 0, &b.uav, 0, ZEROS);
        b.submit();
        let mut p = std::ptr::null_mut();
        back.Map(0, None, Some(&mut p)).unwrap();
        let words = std::slice::from_raw_parts(p.cast::<u32>(), (ZEROS / 4) as usize);
        let out = words.to_vec();
        back.Unmap(0, None);
        out
    }
}

/// DC-SPEC-1 native differential test: each `cs` job of `LARP_OCC_JOBS` run with
/// its program translated three ways — general, specialized with its Constants
/// user-data dwords folded to the values the harness binds
/// (`pattern_seeded(0x4000_0000 + index, 0)`, `ud_pattern`), and specialized with
/// a PLANTED wrong value (the first dword inverted). The root UAV is compared
/// dword for dword: the correct specialization must equal the general program
/// EXACTLY (tolerance 0), and the planted one must differ (the wrong invariant
/// is caught). A job counts only where the general program wrote a non-zero
/// output: nothing written proves nothing. Run by hand on the device:
/// `cargo test -p larp-shader --lib occ_spec_equivalence -- --ignored --nocapture`
/// with `LARP_OCC_JOBS` naming `<label> cs <container>` lines (the hot computes).
#[test]
#[ignore = "a title's compute programs named by LARP_OCC_JOBS: run by hand on the device"]
fn occ_spec_equivalence() {
    let _one = super::host::GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let jobs_file = env("LARP_OCC_JOBS").expect("LARP_OCC_JOBS names the job list");
    let groups: u32 = env("LARP_OCC_GROUPS").map_or(256, |s| s.parse().expect("groups"));
    let host = Host::new().expect("device");
    launch_waves(&host);
    // SAFETY: see `Bench`.
    let mut b = unsafe { Bench::new(&host, true) };
    b.ud_pattern = true;
    unsafe { b.fill(0) };
    let zeros = unsafe { buffer(&b.device, ZEROS, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, false).unwrap() };
    unsafe {
        let mut p = std::ptr::null_mut();
        zeros.Map(0, None, Some(&mut p)).unwrap();
        std::ptr::write_bytes(p.cast::<u8>(), 0, ZEROS as usize);
        zeros.Unmap(0, None);
    }
    let (mut counted, mut same, mut caught, mut blank) = (0u32, 0u32, 0u32, 0u32);
    let mut bad: Vec<String> = Vec::new();
    for line in std::fs::read_to_string(&jobs_file).expect("jobs").lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 3 || f[1] != "cs" {
            continue;
        }
        let (label, c) = (f[0], f[2]);
        let bytes = match std::fs::read(c) {
            Ok(b) => b,
            Err(_) => continue,
        };
        let general = match translate_as_launched(c) {
            Ok(g) => g,
            Err(_) => continue,
        };
        if general.root_srvs.contains(&super::sites::SLOT_RTAS) {
            continue;
        }
        let facts: Vec<(u32, u32)> = general
            .user_data
            .iter()
            .filter(|u| u.root == crate::RootType::Constants)
            .map(|u| (u.index, pattern_seeded(0x4000_0000 + u.index, 0)))
            .collect();
        if facts.is_empty() {
            blank += 1;
            continue;
        }
        let mut planted_facts = facts.clone();
        planted_facts[0].1 ^= 0xFFFF_FFFF;
        let spec = match super::translate_spec(&bytes, &facts) {
            Ok(s) => s,
            Err(e) => {
                bad.push(format!("{label}: spec translate {e}"));
                continue;
            }
        };
        let planted = match super::translate_spec(&bytes, &planted_facts) {
            Ok(s) => s,
            Err(e) => {
                bad.push(format!("{label}: planted translate {e}"));
                continue;
            }
        };
        let mk = |cs: &HostShader| -> Result<Job, String> {
            let (root, pso) = host.compute_pipeline(cs)?;
            let views = root_views(&[cs]);
            Ok(Job {
                label: label.to_owned(),
                root,
                pso,
                compute: true,
                stages: vec![cs.user_data_dwords().max(1)],
                views,
                targets: Vec::new(),
                dsv: DXGI_FORMAT_UNKNOWN,
                call: Call::Dispatch(groups),
                ticks: Vec::new(),
            })
        };
        let arms = [mk(&general), mk(&spec), mk(&planted)];
        let mut outs: [Vec<u32>; 3] = Default::default();
        let mut ok = true;
        for (k, arm) in arms.iter().enumerate() {
            let j = match arm {
                Ok(j) => j,
                Err(e) => {
                    bad.push(format!("{label}: arm {k} {e}"));
                    ok = false;
                    break;
                }
            };
            unsafe {
                b.begin();
                b.cl.CopyBufferRegion(&b.uav, 0, &zeros, 0, ZEROS);
                b.submit();
                b.begin();
                b.bind(j, &[], None, 0);
                if let Call::Dispatch(g) = j.call {
                    b.cl.Dispatch(g, 1, 1);
                }
                b.submit();
                outs[k] = read_uav(&b);
            }
        }
        if !ok {
            continue;
        }
        let written = outs[0].iter().filter(|&&v| v != 0).count();
        if written == 0 {
            blank += 1;
            continue;
        }
        counted += 1;
        let d_spec = outs[0].iter().zip(&outs[1]).filter(|(a, b)| a != b).count();
        let d_planted = outs[0].iter().zip(&outs[2]).filter(|(a, b)| a != b).count();
        eprintln!("{label}: general wrote {written} non-zero dwords; spec differs {d_spec}, planted differs {d_planted}");
        if d_spec == 0 {
            same += 1;
        } else {
            bad.push(format!("{label}: spec differs from general in {d_spec} dwords"));
        }
        if d_planted > 0 {
            caught += 1;
        } else {
            bad.push(format!("{label}: planted wrong invariant NOT caught"));
        }
    }
    println!("spec equivalence: {counted} counted, {same} same as general, planted caught in {caught}, {blank} blank (not counted)");
    assert!(counted > 0, "no job wrote an output value: the check proves nothing");
    assert!(bad.is_empty(), "{bad:#?}");
    assert!(caught == counted, "the planted wrong invariant was caught in {caught} of {counted}: the comparison cannot fail there");
}

/// `LARP_MESH_DECL_BOUNDS` (DC-ARCH-1): each `ms` job of `LARP_OCC_JOBS` drawn
/// with the declaration off, on (the proven bound) and planted (the minimum
/// 1/1, too low). The outputs (`Lower::tap`), the DRAWN pipeline statistics
/// (clipper in/out, pixels — not MSPrimitives, which is the declared count and
/// legitimately falls) and the targets compared: on must equal off; the planted
/// form must be caught in every lowered job that draws more than one primitive.
/// Programs with no proven bound below their declaration are counted as kept
/// (their three arms are the same translation).
#[test]
#[ignore = "a title's mesh programs named by LARP_OCC_JOBS: run by hand on the device"]
fn occ_mesh_decl_bounds_equivalence() {
    use super::xcost::{DECL_BOUNDS_OFF, DECL_BOUNDS_ON, DECL_BOUNDS_PLANTED, DeclBoundsOverride};
    let _one = super::host::GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let jobs_file = env("LARP_OCC_JOBS").expect("LARP_OCC_JOBS names the job list");
    let groups: u32 = env("LARP_OCC_GROUPS").map_or(256, |s| s.parse().expect("groups"));
    let size: u32 = env("LARP_OCC_SIZE").map_or(512, |s| s.parse().expect("size"));
    let host = Host::new().expect("device");
    launch_waves(&host);
    const TAP_SLOT: u32 = HEAP - 10;
    let tap_before = super::xcost::TAP.replace(Some(TAP_SLOT));
    let (mut counted, mut same, mut planted_caught, mut blank, mut skipped, mut kept, mut single) = (0, 0, 0, 0, 0, 0, 0);
    let (mut seeded, mut values_total) = (0u32, 0usize);
    let mut bad = Vec::new();
    // SAFETY: see `Bench`.
    unsafe {
        let mut b = Bench::new(&host, true);
        b.ud_pattern = true;
        let rtv_heap: ID3D12DescriptorHeap =
            b.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 8, ..Default::default() }).unwrap();
        let dsv_heap: ID3D12DescriptorHeap =
            b.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV, NumDescriptors: 1, ..Default::default() }).unwrap();
        let rstep = b.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
        let stats_heap: ID3D12QueryHeap = {
            let mut q: Option<ID3D12QueryHeap> = None;
            b.device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS1, Count: 1, NodeMask: 0 }, &mut q).unwrap();
            q.unwrap()
        };
        let stats_back = buffer(&b.device, 256, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false).unwrap();
        let seeds: u32 = env("LARP_OCC_SEEDS").map_or(1, |s| s.parse().expect("seeds"));
        let tap_bytes = u64::from(groups) * 128 * 256;
        let sentinel_up = buffer(&b.device, tap_bytes, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, false).unwrap();
        {
            let mut p = std::ptr::null_mut();
            sentinel_up.Map(0, None, Some(&mut p)).unwrap();
            std::slice::from_raw_parts_mut(p.cast::<u32>(), (tap_bytes / 4) as usize).fill(SENTINEL);
            sentinel_up.Unmap(0, None);
        }
        for line in std::fs::read_to_string(&jobs_file).expect("jobs").lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') || line.split_whitespace().nth(1) != Some("ms") {
                continue;
            }
            let label = line.split_whitespace().next().unwrap_or_default().to_owned();
            let mut forms = Vec::new();
            let made: Result<Vec<Job>, String> = [DECL_BOUNDS_OFF, DECL_BOUNDS_ON, DECL_BOUNDS_PLANTED]
                .into_iter()
                .map(|form| {
                    let _o = DeclBoundsOverride::set(form);
                    super::xcost::LAST_DECL.set(None);
                    let m = line.split_whitespace().nth(2).unwrap_or_default();
                    let j = mesh_probe_job(&host, &label, m, groups);
                    forms.push(super::xcost::LAST_DECL.get());
                    j
                })
                .collect();
            let jobs = match made {
                Ok(j) => j,
                Err(e) => {
                    eprintln!("{label}: NOT RUN: {e}");
                    skipped += 1;
                    continue;
                }
            };
            // forms[1] is the ON arm's outcome: Ok = lowered, Err = kept.
            let lowered = match forms[1] {
                Some(Ok(())) => true,
                Some(Err(why)) => {
                    eprintln!("{label}: kept at the declaration ({why})");
                    kept += 1;
                    false
                }
                None => {
                    eprintln!("{label}: the declaration site did not run: NOT COMPARED");
                    skipped += 1;
                    continue;
                }
            };
            if !lowered {
                continue;
            }
            let mut pictures: Vec<Vec<Vec<u8>>> = Vec::new();
            let mut stats = Vec::new();
            let mut taps: Vec<Vec<u32>> = Vec::new();
            let mut seed_used = 0;
            for seed in 0..seeds {
                if b.seed != seed {
                    b.fill(seed);
                }
                pictures.clear();
                stats.clear();
                taps.clear();
                seed_used = seed;
                for j in &jobs {
                    let mut keep = Vec::new();
                    let mut rtvs = vec![D3D12_CPU_DESCRIPTOR_HANDLE::default(); j.targets.iter().map(|t| t.0 as usize + 1).max().unwrap_or(0)];
                    for &(row, format) in &j.targets {
                        let t = target(&b.device, size, format, false).unwrap();
                        let h = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: rtv_heap.GetCPUDescriptorHandleForHeapStart().ptr + row as usize * rstep };
                        b.device.CreateRenderTargetView(&t, None, h);
                        rtvs[row as usize] = h;
                        keep.push((t, false));
                    }
                    for row in 0..rtvs.len() {
                        if rtvs[row].ptr == 0 {
                            let h = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: rtv_heap.GetCPUDescriptorHandleForHeapStart().ptr + row * rstep };
                            let desc = D3D12_RENDER_TARGET_VIEW_DESC { Format: DXGI_FORMAT_R8G8B8A8_UNORM, ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D, ..Default::default() };
                            b.device.CreateRenderTargetView(None, Some(&desc), h);
                            rtvs[row] = h;
                        }
                    }
                    let dsv = (j.dsv != DXGI_FORMAT_UNKNOWN).then(|| {
                        let t = target(&b.device, size, j.dsv, true).unwrap();
                        let h = dsv_heap.GetCPUDescriptorHandleForHeapStart();
                        b.device.CreateDepthStencilView(&t, None, h);
                        keep.push((t, true));
                        h
                    });
                    let tap = buffer(&b.device, tap_bytes, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COPY_DEST, true).unwrap();
                    let step = b.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
                    let uav_desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                        Format: DXGI_FORMAT_R32_TYPELESS,
                        ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                            Buffer: D3D12_BUFFER_UAV { FirstElement: 0, NumElements: (tap_bytes / 4) as u32, Flags: D3D12_BUFFER_UAV_FLAG_RAW, ..Default::default() },
                        },
                    };
                    b.device.CreateUnorderedAccessView(&tap, None, Some(&uav_desc), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: b.heap.GetCPUDescriptorHandleForHeapStart().ptr + TAP_SLOT as usize * step });
                    b.begin();
                    b.cl.CopyBufferRegion(&tap, 0, &sentinel_up, 0, tap_bytes);
                    b.cl.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                        Anonymous: D3D12_RESOURCE_BARRIER_0 {
                            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                                pResource: std::mem::ManuallyDrop::new(Some(tap.clone())),
                                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                                StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                                StateAfter: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                            }),
                        },
                        ..Default::default()
                    }]);
                    for (k, h) in rtvs.iter().enumerate() {
                        if j.targets.iter().any(|t| t.0 as usize == k) {
                            b.cl.ClearRenderTargetView(*h, &[0.0; 4], None);
                        }
                    }
                    if let Some(d) = &dsv {
                        b.cl.ClearDepthStencilView(*d, D3D12_CLEAR_FLAG_DEPTH | D3D12_CLEAR_FLAG_STENCIL, 1.0, 0, None);
                    }
                    b.bind(j, &rtvs, dsv.as_ref(), size);
                    let Call::Mesh(g) = j.call else { unreachable!() };
                    b.cl.BeginQuery(&stats_heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, 0);
                    b.cl.DispatchMesh(g, 1, 1);
                    b.cl.EndQuery(&stats_heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, 0);
                    b.cl.ResolveQueryData(&stats_heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, 0, 1, &stats_back, 0);
                    b.submit();
                    let mut p = std::ptr::null_mut();
                    stats_back.Map(0, None, Some(&mut p)).unwrap();
                    let st = *p.cast::<D3D12_QUERY_DATA_PIPELINE_STATISTICS1>();
                    stats_back.Unmap(0, None);
                    stats.push((st.MSInvocations, st.MSPrimitives, st.CInvocations, st.CPrimitives, st.PSInvocations));
                    let back = buffer(&b.device, tap_bytes, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false).unwrap();
                    b.begin();
                    b.cl.CopyBufferRegion(&back, 0, &tap, 0, tap_bytes);
                    b.submit();
                    let mut p = std::ptr::null_mut();
                    back.Map(0, None, Some(&mut p)).unwrap();
                    taps.push(std::slice::from_raw_parts(p.cast::<u32>(), (tap_bytes / 4) as usize).to_vec());
                    back.Unmap(0, None);
                    let mut pic = Vec::new();
                    for (t, depth) in &keep {
                        let state = if *depth { D3D12_RESOURCE_STATE_DEPTH_WRITE } else { D3D12_RESOURCE_STATE_RENDER_TARGET };
                        pic.push(read_target(&b, t, state));
                    }
                    pictures.push(pic);
                }
                if taps[0].iter().any(|&x| x != SENTINEL && x != 0) {
                    break;
                }
            }
            let differs = |a: &Vec<Vec<u8>>, z: &Vec<Vec<u8>>| -> usize {
                a.iter().zip(z).map(|(x, y)| x.iter().zip(y).filter(|(p, q)| p != q).count()).sum()
            };
            eprintln!("{label}: (mesh lanes, mesh primitives, clipper in, clipper out, pixels) off {:?} on {:?} planted {:?}", stats[0], stats[1], stats[2]);
            // Lowering the declaration reserves fewer slots. The clipper processes
            // the reserved (mostly culled, zero-area) primitives, so clipper in/out
            // fall BY DESIGN exactly as MSPrimitives does; only the pixel count is a
            // picture invariant. The tap is 64 dwords a lane: 0..59 the vertex
            // exports, 60..63 the primitive export (lane id, i0, i1, i2). A REAL
            // primitive is one OFF exported with non-zero indices; a CULLED one has
            // indices (0,0,0) (zero area, no pixel). The EQUIVALENCE is: the rendered
            // picture, every vertex export, and every REAL primitive OFF exported
            // are identical in ON -- ON may remove only CULLED slots (the reserved
            // slots the program never fills), never drop or change a real primitive
            // or a vertex. An unsound bound that clips a real primitive fails this.
            let pixels = |t: &(u64, u64, u64, u64, u64)| t.4;
            let lane_dw = 64usize;
            let lanes = taps[0].len() / lane_dw;
            let vertex_tap_diff = |k: usize| taps[0].iter().zip(&taps[k]).enumerate()
                .filter(|(i, (a, z))| i % lane_dw < 60 && a != z).count();
            // A lane's OFF primitive is REAL when it exported (not SENTINEL) with
            // non-zero indices. real_drop(k): OFF real but ON's 4 dwords differ
            // (dropped to SENTINEL, culled to 0, or changed) -- an equivalence break.
            let off_real = |lane: usize| {
                let b = lane * lane_dw;
                taps[0][b + 60] != SENTINEL
                    && !(taps[0][b + 61] == 0 && taps[0][b + 62] == 0 && taps[0][b + 63] == 0)
            };
            let real_drop = |k: usize| (0..lanes).filter(|&lane| {
                if !off_real(lane) { return false; }
                let b = lane * lane_dw;
                taps[0][b + 60..b + 64] != taps[k][b + 60..b + 64]
            }).count();
            let off_real_count = (0..lanes).filter(|&lane| off_real(lane)).count();
            let full_tap_diff = |k: usize| taps[0].iter().zip(&taps[k]).filter(|(a, z)| a != z).count();
            let written = taps[0].iter().filter(|&&x| x != SENTINEL).count();
            let values = taps[0].iter().filter(|&&x| x != SENTINEL && x != 0).count();
            if values == 0 {
                eprintln!("{label}: off wrote {written} output dwords, none other than zero, on {seeds} seed(s): NOT COUNTED");
                blank += 1;
                continue;
            }
            counted += 1;
            values_total += values;
            if seed_used > 0 {
                seeded += 1;
            }
            let pic_on = differs(&pictures[0], &pictures[1]);
            let pic_planted = differs(&pictures[0], &pictures[2]);
            let (v_on, rd_on, ft_on) = (vertex_tap_diff(1), real_drop(1), full_tap_diff(1));
            let (rd_planted, ft_planted) = (real_drop(2), full_tap_diff(2));
            eprintln!("{label}: seed {seed_used}, output dwords written {written} ({values} not zero), OFF real primitives {off_real_count}; picture diff on {pic_on} planted {pic_planted}; vertex-tap diff on {v_on}; REAL-primitive drop on {rd_on} planted {rd_planted}; full-tap diff on {ft_on} planted {ft_planted}");
            if pic_on == 0 && v_on == 0 && rd_on == 0 && pixels(&stats[0]) == pixels(&stats[1]) {
                same += 1;
            } else {
                bad.push(format!("{label}: on breaks equivalence: picture {pic_on}, vertex-tap {v_on}, real-primitive drop {rd_on}, pixels {:?} vs {:?}", pixels(&stats[0]), pixels(&stats[1])));
            }
            // The planted minimum (1/1) must clip a REAL primitive (or change the
            // picture). A job whose OFF draw has no real primitive cannot show the
            // plant -- counted apart as unplantable, never a silent pass.
            if off_real_count == 0 {
                single += 1;
                eprintln!("{label}: off exported no real primitive (all culled): the plant cannot clip it");
            } else if rd_planted > 0 || pic_planted > 0 {
                planted_caught += 1;
            } else {
                bad.push(format!("{label}: the planted too-low declaration was NOT caught (real-primitive drop {rd_planted}, picture {pic_planted}, full-tap {ft_planted})"));
            }
        }
    }
    super::xcost::TAP.set(tap_before);
    println!("mesh decl-bounds equivalence: {counted} counted ({seeded} on a seed past 0; {values_total} output dwords other than zero compared), {same} same as off, planted caught in {planted_caught}, {single} unplantable (no real primitive), {blank} blank (not counted), {kept} kept at the declaration, {skipped} not run");
    assert!(counted > 0, "no lowered job wrote an output value: the check proves nothing");
    assert!(bad.is_empty(), "{bad:#?}");
    assert!(planted_caught + single == counted, "the planted wrong form was caught in {planted_caught} of {} plantable: the comparison cannot fail there", counted - single);
    // Non-vacuity: the plant must actually clip a real primitive somewhere, or the
    // differential never exercised a violation (a green run would prove nothing).
    assert!(planted_caught > 0, "the planted too-low declaration clipped no real primitive in any job: the differential is NOT EXERCISED (vacuous), not a pass");
}

#[test]
#[ignore = "a title's mesh programs named by LARP_OCC_JOBS: the split differential, by hand on the device"]
fn occ_mesh_split_groups_equivalence() {
    use super::xcost::{SplitOverride, SplitPlant};
    let _one = super::host::GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let jobs_file = env("LARP_OCC_JOBS").expect("LARP_OCC_JOBS names the job list");
    let groups: u32 = env("LARP_OCC_GROUPS").map_or(256, |s| s.parse().expect("groups"));
    let size: u32 = env("LARP_OCC_SIZE").map_or(512, |s| s.parse().expect("size"));
    let host = Host::new().expect("device");
    launch_waves(&host);
    const TAP_SLOT: u32 = HEAP - 10;
    let tap_before = super::xcost::TAP.replace(Some(TAP_SLOT));
    let (mut counted, mut same, mut planted_caught, mut blank, mut skipped, mut single) = (0, 0, 0, 0, 0, 0);
    let mut bad = Vec::new();
    // SAFETY: see `Bench`.
    unsafe {
        let mut b = Bench::new(&host, true);
        b.ud_pattern = true;
        let rtv_heap: ID3D12DescriptorHeap =
            b.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 8, ..Default::default() }).unwrap();
        let dsv_heap: ID3D12DescriptorHeap =
            b.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV, NumDescriptors: 1, ..Default::default() }).unwrap();
        let rstep = b.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
        let stats_heap: ID3D12QueryHeap = {
            let mut q: Option<ID3D12QueryHeap> = None;
            b.device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS1, Count: 1, NodeMask: 0 }, &mut q).unwrap();
            q.unwrap()
        };
        let stats_back = buffer(&b.device, 256, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false).unwrap();
        let seeds: u32 = env("LARP_OCC_SEEDS").map_or(1, |s| s.parse().expect("seeds"));
        // the split dispatches twice the groups; the sentinel covers the larger tap.
        let tap_bytes = u64::from(groups) * 2 * 128 * 256;
        let sentinel_up = buffer(&b.device, tap_bytes, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, false).unwrap();
        {
            let mut p = std::ptr::null_mut();
            sentinel_up.Map(0, None, Some(&mut p)).unwrap();
            std::slice::from_raw_parts_mut(p.cast::<u32>(), (tap_bytes / 4) as usize).fill(SENTINEL);
            sentinel_up.Unmap(0, None);
        }
        for line in std::fs::read_to_string(&jobs_file).expect("jobs").lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') || line.split_whitespace().nth(1) != Some("ms") {
                continue;
            }
            let label = line.split_whitespace().next().unwrap_or_default().to_owned();
            let m = line.split_whitespace().nth(2).unwrap_or_default();
            // off: one group a meshlet; on/planted: two (the split dispatches 2x).
            let made: Result<Vec<Job>, String> = [(false, false, groups), (true, false, groups * 2), (true, true, groups * 2)]
                .into_iter()
                .map(|(split, plant, g)| {
                    let _o = SplitOverride::set(split);
                    let _p = SplitPlant::set(plant);
                    mesh_probe_job(&host, &label, m, g)
                })
                .collect();
            let jobs = match made {
                Ok(j) => j,
                Err(e) => {
                    eprintln!("{label}: NOT RUN: {e}");
                    skipped += 1;
                    continue;
                }
            };
            let mut pictures: Vec<Vec<Vec<u8>>> = Vec::new();
            let mut taps: Vec<Vec<u32>> = Vec::new();
            let mut seed_used = 0;
            for seed in 0..seeds {
                if b.seed != seed {
                    b.fill(seed);
                }
                pictures.clear();
                taps.clear();
                seed_used = seed;
                for j in &jobs {
                    let Call::Mesh(g) = j.call else { unreachable!() };
                    let jtap_bytes = u64::from(g) * 128 * 256;
                    let mut rtvs = vec![D3D12_CPU_DESCRIPTOR_HANDLE::default(); j.targets.iter().map(|t| t.0 as usize + 1).max().unwrap_or(0)];
                    let mut keep = Vec::new();
                    for &(row, format) in &j.targets {
                        let t = target(&b.device, size, format, false).unwrap();
                        let h = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: rtv_heap.GetCPUDescriptorHandleForHeapStart().ptr + row as usize * rstep };
                        b.device.CreateRenderTargetView(&t, None, h);
                        rtvs[row as usize] = h;
                        keep.push((t, false));
                    }
                    for row in 0..rtvs.len() {
                        if rtvs[row].ptr == 0 {
                            let h = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: rtv_heap.GetCPUDescriptorHandleForHeapStart().ptr + row * rstep };
                            let desc = D3D12_RENDER_TARGET_VIEW_DESC { Format: DXGI_FORMAT_R8G8B8A8_UNORM, ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D, ..Default::default() };
                            b.device.CreateRenderTargetView(None, Some(&desc), h);
                            rtvs[row] = h;
                        }
                    }
                    let dsv = (j.dsv != DXGI_FORMAT_UNKNOWN).then(|| {
                        let t = target(&b.device, size, j.dsv, true).unwrap();
                        let h = dsv_heap.GetCPUDescriptorHandleForHeapStart();
                        b.device.CreateDepthStencilView(&t, None, h);
                        keep.push((t, true));
                        h
                    });
                    let tap = buffer(&b.device, jtap_bytes, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COPY_DEST, true).unwrap();
                    let step = b.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
                    let uav_desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                        Format: DXGI_FORMAT_R32_TYPELESS,
                        ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                            Buffer: D3D12_BUFFER_UAV { FirstElement: 0, NumElements: (jtap_bytes / 4) as u32, Flags: D3D12_BUFFER_UAV_FLAG_RAW, ..Default::default() },
                        },
                    };
                    b.device.CreateUnorderedAccessView(&tap, None, Some(&uav_desc), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: b.heap.GetCPUDescriptorHandleForHeapStart().ptr + TAP_SLOT as usize * step });
                    b.begin();
                    b.cl.CopyBufferRegion(&tap, 0, &sentinel_up, 0, jtap_bytes);
                    b.cl.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                        Anonymous: D3D12_RESOURCE_BARRIER_0 {
                            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                                pResource: std::mem::ManuallyDrop::new(Some(tap.clone())),
                                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                                StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                                StateAfter: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                            }),
                        },
                        ..Default::default()
                    }]);
                    for (k, h) in rtvs.iter().enumerate() {
                        if j.targets.iter().any(|t| t.0 as usize == k) {
                            b.cl.ClearRenderTargetView(*h, &[0.0; 4], None);
                        }
                    }
                    if let Some(d) = &dsv {
                        b.cl.ClearDepthStencilView(*d, D3D12_CLEAR_FLAG_DEPTH | D3D12_CLEAR_FLAG_STENCIL, 1.0, 0, None);
                    }
                    b.bind(j, &rtvs, dsv.as_ref(), size);
                    b.cl.BeginQuery(&stats_heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, 0);
                    b.cl.DispatchMesh(g, 1, 1);
                    b.cl.EndQuery(&stats_heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, 0);
                    b.cl.ResolveQueryData(&stats_heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, 0, 1, &stats_back, 0);
                    b.submit();
                    let back = buffer(&b.device, jtap_bytes, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false).unwrap();
                    b.begin();
                    b.cl.CopyBufferRegion(&back, 0, &tap, 0, jtap_bytes);
                    b.submit();
                    let mut p = std::ptr::null_mut();
                    back.Map(0, None, Some(&mut p)).unwrap();
                    taps.push(std::slice::from_raw_parts(p.cast::<u32>(), (jtap_bytes / 4) as usize).to_vec());
                    back.Unmap(0, None);
                    let mut pic = Vec::new();
                    for (t, depth) in &keep {
                        let state = if *depth { D3D12_RESOURCE_STATE_DEPTH_WRITE } else { D3D12_RESOURCE_STATE_RENDER_TARGET };
                        pic.push(read_target(&b, t, state));
                    }
                    pictures.push(pic);
                }
                if taps[0].iter().any(|&x| x != SENTINEL && x != 0) {
                    break;
                }
            }
            // Map the split's two groups back to one meshlet: OFF group m lane p is
            // console primitive p of meshlet m; ON group 2m+(p/64) lane p%64 is the
            // same console primitive (host slot p%64). The vertices: OFF group m lane
            // n == ON group 2m lane n (both halves write every vertex). The EQUIVALENCE
            // is the picture + every vertex export + every REAL primitive's indices.
            let lane_dw = 64usize;
            let g = groups as usize;
            let differs = |a: &Vec<Vec<u8>>, z: &Vec<Vec<u8>>| -> usize {
                a.iter().zip(z).map(|(x, y)| x.iter().zip(y).filter(|(p, q)| p != q).count()).sum()
            };
            let mut vdiff = 0usize;
            for mm in 0..g {
                for n in 0..128 {
                    let ob = (mm * 128 + n) * lane_dw;
                    let nb = (2 * mm * 128 + n) * lane_dw;
                    for dw in 0..60 {
                        if taps[0][ob + dw] != taps[1][nb + dw] {
                            vdiff += 1;
                        }
                    }
                }
            }
            let real_drop = |k: usize| -> (usize, usize) {
                let mut drop = 0;
                let mut real = 0;
                for mm in 0..g {
                    for p in 0..128usize {
                        let ob = (mm * 128 + p) * lane_dw;
                        let o_real = taps[0][ob + 60] != SENTINEL
                            && !(taps[0][ob + 61] == 0 && taps[0][ob + 62] == 0 && taps[0][ob + 63] == 0);
                        if !o_real {
                            continue;
                        }
                        real += 1;
                        // The tap is indexed by the LANE (flat=p), not the host slot:
                        // half h exports console primitive p at lane p, host slot p-64h.
                        let nb = ((2 * mm + p / 64) * 128 + p) * lane_dw;
                        if taps[k][nb + 60] == SENTINEL || taps[0][ob + 61..ob + 64] != taps[k][nb + 61..nb + 64] {
                            drop += 1;
                        }
                    }
                }
                (drop, real)
            };
            let (rd_on, off_real) = real_drop(1);
            let (rd_planted, _) = real_drop(2);
            let pic_on = differs(&pictures[0], &pictures[1]);
            let pic_planted = differs(&pictures[0], &pictures[2]);
            let values = taps[0].iter().filter(|&&x| x != SENTINEL && x != 0).count();
            if values == 0 {
                eprintln!("{label}: off wrote no value on {seeds} seed(s): NOT COUNTED");
                blank += 1;
                continue;
            }
            counted += 1;
            eprintln!("{label}: seed {seed_used}, OFF real primitives {off_real}; vertex-tap diff {vdiff}; real-primitive drop on {rd_on} planted {rd_planted}; picture diff on {pic_on} planted {pic_planted}");
            if vdiff == 0 && rd_on == 0 && pic_on == 0 {
                same += 1;
            } else {
                bad.push(format!("{label}: split breaks equivalence: vertex-tap {vdiff}, real-primitive drop {rd_on}, picture {pic_on}"));
            }
            if off_real == 0 {
                single += 1;
                eprintln!("{label}: off exported no real primitive: the plant cannot clip it");
            } else if rd_planted > 0 || pic_planted > 0 {
                planted_caught += 1;
            } else {
                bad.push(format!("{label}: the planted too-low split declaration was NOT caught (real-primitive drop {rd_planted}, picture {pic_planted})"));
            }
        }
    }
    super::xcost::TAP.set(tap_before);
    println!("mesh split-groups equivalence: {counted} counted, {same} same as off, planted caught in {planted_caught}, {single} unplantable, {blank} blank, {skipped} not run");
    assert!(counted > 0, "no job wrote an output value: the check proves nothing");
    assert!(bad.is_empty(), "{bad:#?}");
    assert!(planted_caught + single == counted, "the plant was caught in {planted_caught} of {} plantable", counted - single);
    assert!(planted_caught > 0, "the planted too-low split clipped no real primitive: NOT EXERCISED (vacuous), not a pass");
}
/// `LARP_MESH_REPACK` (MESH-ALLOC-2): the device proof of the repack's SHADER wiring — the
/// 64/64 declaration the repack drives. Extends [`occ_mesh_split_groups_equivalence`]'s
/// harness: each `ms` job is translated OFF (128/128) and ON (64/64, `RepackOverride`), run
/// on the same pattern buffer, and the tap compared. The 64/64 declaration reserves fewer
/// slots; the program's own guards still write what the data says, so ON's vertex exports
/// equal OFF's at every lane (the declaration only reserves slots the program never writes
/// past its counts), and ON never exports a primitive index >=64 (the written bound culls
/// it). The validator must accept ON. A soundness bug (an index >=64 exported, or a vertex
/// export changed) fails the test.
///
/// This proves the declaration lever on the device on the hot programs. The full repack
/// EQUIVALENCE (repacked data drawing identically at 64/64) needs the per-program meshlet
/// layout to repack the title's records — the census run's job (U_Lim, named in the note);
/// the transform itself is proven by `mesh_repack::tests` and `larp_gpu::mesh_repack::tests`
/// on controlled meshlet data (geometry preserved, planted one-index-off remap caught).
#[test]
#[ignore = "a title's programs named by LARP_OCC_JOBS: run by hand on the device"]
fn occ_mesh_repack_declaration() {
    use super::xcost::{RepackOverride, REPACK_ON, REPACK_OFF};
    let _one = super::host::GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let jobs_file = env("LARP_OCC_JOBS").expect("LARP_OCC_JOBS names the job list");
    let groups: u32 = env("LARP_OCC_GROUPS").map_or(256, |s| s.parse().expect("groups"));
    let size: u32 = env("LARP_OCC_SIZE").map_or(512, |s| s.parse().expect("size"));
    let host = Host::new().expect("device");
    launch_waves(&host);
    const TAP_SLOT: u32 = HEAP - 10;
    let tap_before = super::xcost::TAP.replace(Some(TAP_SLOT));
    let (mut counted, mut sound, mut blank, mut skipped) = (0, 0, 0, 0);
    let mut bad = Vec::new();
    // SAFETY: see `Bench`.
    unsafe {
        let mut b = Bench::new(&host, true);
        b.ud_pattern = true;
        let rtv_heap: ID3D12DescriptorHeap =
            b.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 8, ..Default::default() }).unwrap();
        let dsv_heap: ID3D12DescriptorHeap =
            b.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV, NumDescriptors: 1, ..Default::default() }).unwrap();
        let rstep = b.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
        let tap_bytes = u64::from(groups) * 128 * 256;
        let sentinel_up = buffer(&b.device, tap_bytes, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, false).unwrap();
        {
            let mut p = std::ptr::null_mut();
            sentinel_up.Map(0, None, Some(&mut p)).unwrap();
            std::slice::from_raw_parts_mut(p.cast::<u32>(), (tap_bytes / 4) as usize).fill(SENTINEL);
            sentinel_up.Unmap(0, None);
        }
        let seeds: u32 = env("LARP_OCC_SEEDS").map_or(1, |s| s.parse().expect("seeds"));
        for line in std::fs::read_to_string(&jobs_file).expect("jobs").lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') || line.split_whitespace().nth(1) != Some("ms") {
                continue;
            }
            let label = line.split_whitespace().next().unwrap_or_default().to_owned();
            let m = line.split_whitespace().nth(2).unwrap_or_default();
            let made: Result<Vec<Job>, String> = [REPACK_OFF, REPACK_ON]
                .into_iter()
                .map(|form| {
                    let _o = RepackOverride::set(form);
                    mesh_probe_job(&host, &label, m, groups)
                })
                .collect();
            let jobs = match made {
                Ok(j) => j,
                Err(e) => { eprintln!("{label}: NOT RUN: {e}"); skipped += 1; continue; }
            };
            // The ON translation must be valid (the validator accepts the 64/64 declaration).
            // Validate WITHOUT the test-only tap UAV (its store write mask is a harness
            // artifact, not the shipping translation; the split test never validated it).
            let on_ms = {
                let _o = RepackOverride::set(REPACK_ON);
                let tap_save = super::xcost::TAP.replace(None);
                let r = translate_as_launched(m);
                super::xcost::TAP.set(tap_save);
                r
            };
            if let Ok(ms) = &on_ms {
                match super::validator::Validator::load(super::validator::Validator::default_path().as_deref()) {
                    Ok(mut v) => {
                        let mut copy = ms.dxil.clone();
                        if let Err(e) = v.validate(&mut copy) {
                            bad.push(format!("{label}: the 64/64 repack declaration is invalid: {e}"));
                            continue;
                        }
                    }
                    Err(_) => { eprintln!("{label}: no DXIL validator: the 64/64 declaration is not validator-checked"); }
                }
            }
            let mut taps: Vec<Vec<u32>> = Vec::new();
            let mut seed_used = 0;
            for seed in 0..seeds {
                if b.seed != seed { b.fill(seed); }
                taps.clear();
                seed_used = seed;
                for j in &jobs {
                    let mut rtvs = vec![D3D12_CPU_DESCRIPTOR_HANDLE::default(); j.targets.iter().map(|t| t.0 as usize + 1).max().unwrap_or(0)];
                    let mut keep = Vec::new();
                    for &(row, format) in &j.targets {
                        let t = target(&b.device, size, format, false).unwrap();
                        let h = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: rtv_heap.GetCPUDescriptorHandleForHeapStart().ptr + row as usize * rstep };
                        b.device.CreateRenderTargetView(&t, None, h);
                        rtvs[row as usize] = h;
                        keep.push((t, false));
                    }
                    for row in 0..rtvs.len() {
                        if rtvs[row].ptr == 0 {
                            let h = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: rtv_heap.GetCPUDescriptorHandleForHeapStart().ptr + row * rstep };
                            let desc = D3D12_RENDER_TARGET_VIEW_DESC { Format: DXGI_FORMAT_R8G8B8A8_UNORM, ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D, ..Default::default() };
                            b.device.CreateRenderTargetView(None, Some(&desc), h);
                            rtvs[row as usize] = h;
                        }
                    }
                    let dsv = (j.dsv != DXGI_FORMAT_UNKNOWN).then(|| {
                        let t = target(&b.device, size, j.dsv, true).unwrap();
                        let h = dsv_heap.GetCPUDescriptorHandleForHeapStart();
                        b.device.CreateDepthStencilView(&t, None, h);
                        keep.push((t, true));
                        h
                    });
                    let tap = buffer(&b.device, tap_bytes, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COPY_DEST, true).unwrap();
                    let step = b.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
                    let uav_desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                        Format: DXGI_FORMAT_R32_TYPELESS,
                        ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                            Buffer: D3D12_BUFFER_UAV { FirstElement: 0, NumElements: (tap_bytes / 4) as u32, Flags: D3D12_BUFFER_UAV_FLAG_RAW, ..Default::default() },
                        },
                    };
                    b.device.CreateUnorderedAccessView(&tap, None, Some(&uav_desc), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: b.heap.GetCPUDescriptorHandleForHeapStart().ptr + TAP_SLOT as usize * step });
                    b.begin();
                    b.cl.CopyBufferRegion(&tap, 0, &sentinel_up, 0, tap_bytes);
                    b.cl.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                        Anonymous: D3D12_RESOURCE_BARRIER_0 {
                            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                                pResource: std::mem::ManuallyDrop::new(Some(tap.clone())),
                                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                                StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                                StateAfter: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                            }),
                        },
                        ..Default::default()
                    }]);
                    for (k, h) in rtvs.iter().enumerate() {
                        if j.targets.iter().any(|t| t.0 as usize == k) {
                            b.cl.ClearRenderTargetView(*h, &[0.0; 4], None);
                        }
                    }
                    if let Some(d) = &dsv {
                        b.cl.ClearDepthStencilView(*d, D3D12_CLEAR_FLAG_DEPTH | D3D12_CLEAR_FLAG_STENCIL, 1.0, 0, None);
                    }
                    b.bind(j, &rtvs, dsv.as_ref(), size);
                    b.cl.DispatchMesh(groups, 1, 1);
                    b.submit();
                    let back = buffer(&b.device, tap_bytes, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false).unwrap();
                    b.begin();
                    b.cl.CopyBufferRegion(&back, 0, &tap, 0, tap_bytes);
                    b.submit();
                    let mut p = std::ptr::null_mut();
                    back.Map(0, None, Some(&mut p)).unwrap();
                    taps.push(std::slice::from_raw_parts(p.cast::<u32>(), (tap_bytes / 4) as usize).to_vec());
                    back.Unmap(0, None);
                    for (t, depth) in &keep {
                        let state = if *depth { D3D12_RESOURCE_STATE_DEPTH_WRITE } else { D3D12_RESOURCE_STATE_RENDER_TARGET };
                        let _ = read_target(&b, t, state);
                    }
                }
                if taps[0].iter().any(|&x| x != SENTINEL && x != 0) { break; }
            }
            let values = taps[0].iter().filter(|&&x| x != SENTINEL && x != 0).count();
            if values == 0 {
                eprintln!("{label}: off wrote no value on {seeds} seed(s): NOT COUNTED");
                blank += 1;
                continue;
            }
            counted += 1;
            // ON (64/64) reserves fewer slots: within the reserved range (lanes <64) the
            // program writes the same data, so the vertex exports must equal OFF's; past it
            // ON legitimately clips (the random pattern's counts can exceed 64 — the repack's
            // DATA transform is what keeps real counts <=64, proven by the unit tests). ON
            // must never export a primitive index >=64 (the declaration's written bound culls
            // it) at any lane.
            let lane_dw = 64usize;
            let g = groups as usize;
            let mut vdiff = 0usize;
            let mut past64 = 0usize;
            for mm in 0..g {
                for n in 0..64 {
                    let ob = (mm * 128 + n) * lane_dw;
                    for dw in 0..60 {
                        let on = taps[1][ob + dw];
                        let off = taps[0][ob + dw];
                        if on != SENTINEL && on != off { vdiff += 1; }
                    }
                }
                for n in 0..128 {
                    let ob = (mm * 128 + n) * lane_dw;
                    for k in 61..64 {
                        let on = taps[1][ob + k];
                        if on != SENTINEL && on >= 64 { past64 += 1; }
                    }
                }
            }
            eprintln!("{label}: seed {seed_used}, vertex-export diff {vdiff}, ON indices >=64 {past64}");
            if vdiff == 0 && past64 == 0 {
                sound += 1;
            } else {
                bad.push(format!("{label}: the 64/64 declaration breaks soundness: vertex diff {vdiff}, indices>=64 {past64}"));
            }
        }
    }
    super::xcost::TAP.set(tap_before);
    for b in &bad { eprintln!("BAD: {b}"); }
    println!("mesh repack declaration: {counted} counted, {sound} sound at 64/64, {blank} blank, {skipped} not run");
    assert!(counted > 0, "no job wrote an output value: the check proves nothing");
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
#[ignore = "a title's programs named by LARP_OCC_JOBS: run by hand on the device (under a profiler)"]
fn occ_programs() {
    let _one = super::host::GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let jobs_file = env("LARP_OCC_JOBS").expect("LARP_OCC_JOBS names the job list");
    let secs: f64 = env("LARP_OCC_SECS").map_or(6.0, |s| s.parse().expect("secs"));
    let groups: u32 = env("LARP_OCC_GROUPS").map_or(2048, |s| s.parse().expect("groups"));
    let size: u32 = env("LARP_OCC_SIZE").map_or(1024, |s| s.parse().expect("size"));
    let reps: u32 = env("LARP_OCC_REPS").map_or(1, |s| s.parse().expect("reps"));
    let host = Host::new().expect("device");
    let device = host.device.clone();
    launch_waves(&host);
    // `LARP_OCC_DUMP`: write each listed container's translation there as
    // `<hash>.<Cs|Ms|Ps|Vs>.dxil` (the DXIL a launch makes, which the driver figures are
    // read from); with `LARP_OCC_SECS=0` nothing runs.
    if let Some(dir) = env("LARP_OCC_DUMP") {
        std::fs::create_dir_all(&dir).expect("dump dir");
        let text = std::fs::read_to_string(&jobs_file).expect("jobs");
        for path in text.lines().filter(|l| !l.trim_start().starts_with('#')).flat_map(|l| l.split_whitespace().skip(2)) {
            if path == "-" {
                continue;
            }
            let name = std::path::Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let mut parts = name.split('.');
            let (hash, stage) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
            let letter = match stage {
                "compute" => "Cs",
                "mesh" => "Ms",
                "pixel" => "Ps",
                "vertex" => "Vs",
                other => panic!("stage {other:?} of {path}"),
            };
            let before = (super::xcost::remat_counts(), super::xcost::latency_counts(), super::xcost::latency_refusals());
            let sink_before = super::xcost::sink_counts();
            match translate_as_launched(path) {
                Ok(t) => std::fs::write(format!("{dir}/{hash}.{letter}.dxil"), &t.dxil).expect("write"),
                Err(e) => eprintln!("{path}: NOT TRANSLATED: {e}"),
            }
            // GPU-RECOMPILE-2: what the routes did to this program (the per-program admission line)
            let (rm, lat, refused) = (super::xcost::remat_counts(), super::xcost::latency_counts(), super::xcost::latency_refusals());
            let new_refusals: Vec<(&str, u64)> = refused
                .iter()
                .map(|&(k, v)| (k, v - before.2.iter().find(|x| x.0 == k).map_or(0, |x| x.1)))
                .filter(|x| x.1 > 0)
                .collect();
            eprintln!(
                "{hash}.{letter}: remat {} seen / {} copies; load spec {} seen / {} moved; loop {} seen / {} next-step reads; refused {new_refusals:?}",
                rm.0 - before.0.0, rm.1 - before.0.1, lat.0 - before.1.0, lat.1 - before.1.1, lat.2 - before.1.2, lat.3 - before.1.3
            );
            let sk = super::xcost::sink_counts();
            eprintln!(
                "{hash}.{letter}: sink {} candidates / {} to another block / {} down in their block",
                sk.0 - sink_before.0, sk.1 - sink_before.1, sk.2 - sink_before.2
            );
        }
        if secs == 0.0 {
            return;
        }
    }
    // `LARP_OCC_AB=mesh`: each mesh job twice in every round, translated with
    // `LARP_MESH_LOOP` off (`<label>`) and on (`<label>~loop`), side by side, so both
    // arms meet the same clocks and neighbours; and a barrier before each call's first
    // timestamp, so a call's time is its own.
    //
    // `LARP_OCC_AB=f16=1|f16=2|prove|loads=wide|loads=dom|loads=all`: the same for one of
    // LARP-SHADER-1's switches, over EVERY job: `<label>` translated with all three off,
    // `<label>~sw` with the one switch on when that changes some stage's DXIL, and
    // `<label>~same` when it changes none (the control: its driver figures must equal the
    // off form's, or the per-marker method is reading neighbours).
    let ab_mode = env("LARP_OCC_AB");
    let ab = ab_mode.is_some();
    // `LARP_OCC_AB=sw:<set>` (GPU-RECOMPILE-2): any translator switch set as
    // `LARP_EQUIV_SWITCHES` names it (`equiv_tests::switch_set`), e.g. `sw:remat`.
    let sw_set: Option<(u8, bool, u32, u32)> = ab_mode.as_deref().and_then(|m| m.strip_prefix("sw:")).map(super::equiv_tests::switch_set);
    let sw: Option<(u8, bool, u32)> = match ab_mode.as_deref() {
        None | Some("mesh") => None,
        Some(m) if m.starts_with("sw:") => sw_set.map(|s| (s.0, s.1, s.2)),
        Some("f16=1") => Some((super::xcost::F16_NATIVE, false, 0)),
        Some("f16=2") => Some((super::xcost::F16_ADD, false, 0)),
        Some("prove") => Some((super::xcost::F16_BITS, true, 0)),
        Some("loads=wide") => Some((super::xcost::F16_BITS, false, super::xcost::LOADS_WIDE)),
        Some("loads=dom") => Some((super::xcost::F16_BITS, false, super::xcost::LOADS_DOM)),
        Some("loads=all") => Some((super::xcost::F16_BITS, false, super::xcost::LOADS_ALL)),
        Some(other) => panic!("LARP_OCC_AB={other}: not a known form"),
    };
    let off = (super::xcost::F16_BITS, false, 0);
    // `sw:probe-decl64` (GPU-RECOMPILE-2 route 1): the on form's mesh stage at the 64/64 declaration
    // `LARP_MESH_REPACK` drives (registers and warps a SM at 64/64 vs the program's own 128/128).
    let decl64_of = |spec: u32| {
        (
            super::xcost::RepackOverride::set(if spec & super::xcost::SPEC_PROBE_DECL64 != 0 { super::xcost::REPACK_ON } else { super::xcost::REPACK_OFF }),
            super::xcost::MeshOverride::set(if spec & super::xcost::SPEC_PROBE_MESHLOOP != 0 { super::xcost::MESH_LOOP } else { super::xcost::MESH_OFF }),
        )
    };
    let (mut reached, mut same) = (0u32, 0u32);
    let mut jobs = Vec::new();
    for line in std::fs::read_to_string(&jobs_file).expect("jobs").lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(on) = sw {
            // Does the switch reach any stage of this job? Compare each stage's DXIL.
            let changes = line.split_whitespace().skip(2).filter(|p| *p != "-").any(|p| {
                let a = { let _o = super::xcost::Override::set(off.0, off.1, off.2); let _s = super::xcost::SpecOverride::set(0); translate_as_launched(p).map(|t| t.dxil) };
                let b = { let _o = super::xcost::Override::set(on.0, on.1, on.2); let _s = super::xcost::SpecOverride::set(sw_set.map_or(0, |s| s.3)); let _r = decl64_of(sw_set.map_or(0, |s| s.3)); translate_as_launched(p).map(|t| t.dxil) };
                matches!((a, b), (Ok(a), Ok(b)) if a != b)
            });
            if changes { reached += 1 } else { same += 1 }
            for (form, spec, suffix) in [(off, 0, ""), (on, sw_set.map_or(0, |s| s.3), if changes { "~sw" } else { "~same" })] {
                let _o = super::xcost::Override::set(form.0, form.1, form.2);
                let _s = super::xcost::SpecOverride::set(spec);
                let _r = decl64_of(spec);
                match job(&host, line, groups) {
                    Ok(mut j) => {
                        j.label.push_str(suffix);
                        jobs.push(j);
                    }
                    Err(e) => eprintln!("job {line:?}{suffix}: NOT RUN: {e}"),
                }
            }
            continue;
        }
        if ab && line.split_whitespace().nth(1) == Some("ms") {
            for (form, suffix) in [(super::xcost::MESH_OFF, ""), (super::xcost::MESH_LOOP, "~loop")] {
                let _o = super::xcost::MeshOverride::set(form);
                match job(&host, line, groups) {
                    Ok(mut j) => {
                        j.label.push_str(suffix);
                        jobs.push(j);
                    }
                    Err(e) => eprintln!("job {line:?}{suffix}: NOT RUN: {e}"),
                }
            }
            continue;
        }
        match job(&host, line, groups) {
            Ok(j) => jobs.push(j),
            Err(e) => eprintln!("job {line:?}: NOT RUN: {e}"),
        }
    }
    assert!(!jobs.is_empty(), "no job could be made");
    if sw.is_some() {
        eprintln!("ab {}: jobs the switch reaches {reached}, jobs it leaves byte-identical {same}", ab_mode.as_deref().unwrap_or(""));
    }
    let fill = env("LARP_OCC_FILL").is_some_and(|v| v == "pattern");
    eprintln!("inputs: {}", if fill { "pattern" } else { "zeros" });
    // SAFETY: D3D12 calls on live objects with valid descriptions; every resource and
    // heap outlives the lists that use them, each of which is waited for (`Bench`).
    unsafe {
        let mut bench = Bench::new(&host, fill);
        bench.ud_pattern = env("LARP_OCC_UD").is_some_and(|v| v == "pattern");
        eprintln!("user data: {}", if bench.ud_pattern { "pattern" } else { "zeros" });
        let (queue, alloc, cl) = (bench.queue.clone(), bench.alloc.clone(), bench.cl.clone());
        let (heap, samplers, zeros, zero_uav) = (bench.heap.clone(), bench.samplers.clone(), bench.input.clone(), bench.uav.clone());
        // Targets: one set per job (formats differ); a full-target triangle's vertices.
        let rtv_heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 8 * jobs.len() as u32, ..Default::default() })
            .unwrap();
        let dsv_heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV, NumDescriptors: jobs.len() as u32, ..Default::default() })
            .unwrap();
        let rstep = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
        let dstep = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_DSV) as usize;
        let mut keep = Vec::new();
        let mut binds: Vec<(Vec<D3D12_CPU_DESCRIPTOR_HANDLE>, Option<D3D12_CPU_DESCRIPTOR_HANDLE>)> = Vec::new();
        for (k, j) in jobs.iter().enumerate() {
            let mut rtvs = vec![D3D12_CPU_DESCRIPTOR_HANDLE::default(); j.targets.iter().map(|t| t.0 as usize + 1).max().unwrap_or(0)];
            for &(row, format) in &j.targets {
                let t = target(&device, size, format, false).unwrap();
                let h = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: rtv_heap.GetCPUDescriptorHandleForHeapStart().ptr + (8 * k + row as usize) * rstep };
                device.CreateRenderTargetView(&t, None, h);
                rtvs[row as usize] = h;
                keep.push(t);
            }
            // Rows the pixel program does not write (the pipeline has no format there): null views.
            for row in 0..rtvs.len() {
                if rtvs[row].ptr == 0 {
                    let h = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: rtv_heap.GetCPUDescriptorHandleForHeapStart().ptr + (8 * k + row) * rstep };
                    let desc = D3D12_RENDER_TARGET_VIEW_DESC { Format: DXGI_FORMAT_R8G8B8A8_UNORM, ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D, ..Default::default() };
                    device.CreateRenderTargetView(None, Some(&desc), h);
                    rtvs[row] = h;
                }
            }
            let dsv = (j.dsv != DXGI_FORMAT_UNKNOWN).then(|| {
                let t = target(&device, size, j.dsv, true).unwrap();
                let h = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: dsv_heap.GetCPUDescriptorHandleForHeapStart().ptr + k * dstep };
                device.CreateDepthStencilView(&t, None, h);
                keep.push(t);
                h
            });
            binds.push((rtvs, dsv));
        }
        let max_stride = jobs.iter().map(|j| if let Call::Draw { stride, .. } = j.call { stride } else { 0 }).max().unwrap_or(16).max(16);
        let triangle: [f32; 12] = [-1.0, -1.0, 0.5, 1.0, 3.0, -1.0, 0.5, 1.0, -1.0, 3.0, 0.5, 1.0];
        let vbytes = u64::from(max_stride) * u64::from(3 * groups).max(3);
        let vb = buffer(&device, vbytes.max(48), D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, false).unwrap();
        {
            let mut p = std::ptr::null_mut();
            vb.Map(0, None, Some(&mut p)).unwrap();
            std::ptr::write_bytes(p.cast::<u8>(), 0, vbytes.max(48) as usize);
            std::ptr::copy_nonoverlapping(triangle.as_ptr().cast::<u8>(), p.cast::<u8>(), 48);
            vb.Unmap(0, None);
        }
        let n = jobs.len() as u32;
        let stamps: ID3D12QueryHeap = {
            let mut q: Option<ID3D12QueryHeap> = None;
            device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2 * n, NodeMask: 0 }, &mut q).unwrap();
            q.unwrap()
        };
        let back = buffer(&device, 16 * u64::from(n), D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false).unwrap();
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let hz = queue.GetTimestampFrequency().unwrap() as f64;
        let start = std::time::Instant::now();
        let mut rounds = 0u64;
        while start.elapsed().as_secs_f64() < secs {
            alloc.Reset().unwrap();
            cl.Reset(&alloc, None).unwrap();
            cl.SetDescriptorHeaps(&[Some(heap.clone()), Some(samplers.clone())]);
            for (k, j) in jobs.iter().enumerate() {
                cl.SetPipelineState(&j.pso);
                if j.compute {
                    cl.SetComputeRootSignature(&j.root);
                } else {
                    cl.SetGraphicsRootSignature(&j.root);
                }
                for (p, &dwords) in j.stages.iter().enumerate() {
                    let ud: Vec<u32> = (0..dwords).map(|k| if bench.ud_pattern { pattern(0x4000_0000 + k) } else { 0 }).collect();
                    if j.compute {
                        cl.SetComputeRoot32BitConstants(p as u32, dwords, ud.as_ptr().cast(), 0);
                    } else {
                        cl.SetGraphicsRoot32BitConstants(p as u32, dwords, ud.as_ptr().cast(), 0);
                    }
                }
                for &(p, _slot, kind) in &j.views {
                    let (z, u) = (zeros.GetGPUVirtualAddress(), zero_uav.GetGPUVirtualAddress());
                    match (j.compute, kind) {
                        (true, 0) => cl.SetComputeRootConstantBufferView(p, z),
                        (true, 1) => cl.SetComputeRootShaderResourceView(p, z),
                        (true, _) => cl.SetComputeRootUnorderedAccessView(p, u),
                        (false, 0) => cl.SetGraphicsRootConstantBufferView(p, z),
                        (false, 1) => cl.SetGraphicsRootShaderResourceView(p, z),
                        (false, _) => cl.SetGraphicsRootUnorderedAccessView(p, u),
                    }
                }
                if !j.compute {
                    let (rtvs, dsv) = &binds[k];
                    cl.OMSetRenderTargets(rtvs.len() as u32, Some(rtvs.as_ptr()), false, dsv.as_ref().map(|d| d as *const _));
                    cl.RSSetViewports(&[D3D12_VIEWPORT { Width: size as f32, Height: size as f32, MaxDepth: 1.0, ..Default::default() }]);
                    cl.RSSetScissorRects(&[windows::Win32::Foundation::RECT { left: 0, top: 0, right: size as i32, bottom: size as i32 }]);
                    cl.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                }
                // A marker a job (metadata 0: a UTF-16 string): the profiler's ranges by program.
                let name: Vec<u16> = j.label.encode_utf16().chain(std::iter::once(0)).collect();
                cl.BeginEvent(0, Some(name.as_ptr().cast()), 2 * name.len() as u32);
                if ab {
                    cl.ResourceBarrier(&[D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() }]);
                }
                cl.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 2 * k as u32);
                for _ in 0..reps.max(1) {
                    match j.call {
                        Call::Dispatch(g) => cl.Dispatch(g, 1, 1),
                        Call::Mesh(g) => cl.DispatchMesh(g, 1, 1),
                        Call::Draw { vertices, stride } => {
                            if stride > 0 {
                                cl.IASetVertexBuffers(0, Some(&[D3D12_VERTEX_BUFFER_VIEW { BufferLocation: vb.GetGPUVirtualAddress(), SizeInBytes: vbytes.max(48) as u32, StrideInBytes: stride }]));
                            }
                            cl.DrawInstanced(vertices, 1, 0, 0);
                        }
                    }
                }
                cl.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 2 * k as u32 + 1);
                cl.EndEvent();
            }
            cl.ResolveQueryData(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2 * n, &back, 0);
            cl.Close().unwrap();
            queue.ExecuteCommandLists(&[Some(cl.cast().unwrap())]);
            rounds += 1;
            queue.Signal(&fence, rounds).unwrap();
            while fence.GetCompletedValue() < rounds {
                if let Err(r) = device.GetDeviceRemovedReason() {
                    panic!("device removed after {rounds} rounds: {r:?}");
                }
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
            let mut p = std::ptr::null_mut();
            back.Map(0, None, Some(&mut p)).unwrap();
            let t = std::slice::from_raw_parts(p.cast::<u64>(), 2 * n as usize);
            for (k, j) in jobs.iter_mut().enumerate() {
                j.ticks.push(t[2 * k + 1].saturating_sub(t[2 * k]));
            }
            back.Unmap(0, None);
        }
        drop(keep);
        eprintln!("{rounds} rounds in {:.1} s, {groups} groups / triangles a call, targets {size}x{size}", start.elapsed().as_secs_f64());
        println!("label\tcall\tus_median\tus_min\trounds");
        for j in &mut jobs {
            j.ticks.sort_unstable();
            let med = j.ticks[j.ticks.len() / 2] as f64 * 1e6 / hz / f64::from(reps.max(1));
            let min = j.ticks[0] as f64 * 1e6 / hz / f64::from(reps.max(1));
            let call = match j.call {
                Call::Dispatch(_) => "dispatch",
                Call::Mesh(_) => "mesh",
                Call::Draw { .. } => "draw",
            };
            println!("{}\t{call}\t{med:.2}\t{min:.2}\t{}", j.label, j.ticks.len());
        }
    }
}

/// One drawing of a mesh + pixel job (GPU-RECOMPILE-1's graphics differential): fresh
/// targets cleared, the tap set to [`SENTINEL`], one `DispatchMesh` of the job's groups
/// (with `reps` > 0 that many more inside two timestamps, after the compared one); returns
/// every target's bytes (colours, then depth), the drawing statistics (mesh lanes, mesh
/// primitives, clipper in, clipper out, pixels), every tap dword, and the card time a
/// call in microseconds of the timed ones.
struct Drawn {
    pictures: Vec<Vec<u8>>,
    stats: [u64; 5],
    tap: Vec<u32>,
    us: Option<f64>,
}

struct GraphicsKit {
    rtv_heap: ID3D12DescriptorHeap,
    dsv_heap: ID3D12DescriptorHeap,
    rstep: usize,
    stats_heap: ID3D12QueryHeap,
    stats_back: ID3D12Resource,
    stamps: ID3D12QueryHeap,
    stamps_back: ID3D12Resource,
    hz: f64,
    sentinel_up: ID3D12Resource,
    tap_bytes: u64,
    tap_slot: u32,
    size: u32,
    /// The full-target triangle (`fs` / `fv` jobs: four floats a vertex).
    vb: ID3D12Resource,
}

impl GraphicsKit {
    /// SAFETY: D3D12 calls on live objects with valid descriptions.
    unsafe fn new(b: &Bench, size: u32, groups: u32, tap_slot: u32) -> GraphicsKit {
        unsafe {
            let rtv_heap: ID3D12DescriptorHeap =
                b.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 8, ..Default::default() }).unwrap();
            let dsv_heap: ID3D12DescriptorHeap =
                b.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV, NumDescriptors: 1, ..Default::default() }).unwrap();
            let rstep = b.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
            let mut q: Option<ID3D12QueryHeap> = None;
            b.device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS1, Count: 1, NodeMask: 0 }, &mut q).unwrap();
            let stats_heap = q.unwrap();
            let stats_back = buffer(&b.device, 256, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false).unwrap();
            let mut q: Option<ID3D12QueryHeap> = None;
            b.device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 }, &mut q).unwrap();
            let stamps = q.unwrap();
            let stamps_back = buffer(&b.device, 256, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false).unwrap();
            let hz = b.queue.GetTimestampFrequency().unwrap() as f64;
            let tap_bytes = u64::from(groups) * 128 * 256;
            let sentinel_up = buffer(&b.device, tap_bytes, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, false).unwrap();
            let mut p = std::ptr::null_mut();
            sentinel_up.Map(0, None, Some(&mut p)).unwrap();
            std::slice::from_raw_parts_mut(p.cast::<u32>(), (tap_bytes / 4) as usize).fill(SENTINEL);
            sentinel_up.Unmap(0, None);
            let triangle: [f32; 12] = [-1.0, -1.0, 0.5, 1.0, 3.0, -1.0, 0.5, 1.0, -1.0, 3.0, 0.5, 1.0];
            let vb = buffer(&b.device, 48, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, false).unwrap();
            let mut p = std::ptr::null_mut();
            vb.Map(0, None, Some(&mut p)).unwrap();
            std::ptr::copy_nonoverlapping(triangle.as_ptr().cast::<u8>(), p.cast::<u8>(), 48);
            vb.Unmap(0, None);
            GraphicsKit { rtv_heap, dsv_heap, rstep, stats_heap, stats_back, stamps, stamps_back, hz, sentinel_up, tap_bytes, tap_slot, size, vb }
        }
    }

    /// One call of the job: its mesh groups, or (`fs` / `fv`) the full-target triangle.
    /// SAFETY: as [`GraphicsKit::new`], inside a list begun by `b`.
    unsafe fn call(&self, b: &Bench, j: &Job) {
        unsafe {
            match j.call {
                Call::Mesh(g) => b.cl.DispatchMesh(g, 1, 1),
                Call::Draw { vertices: 3, stride: 16 } => {
                    let view = D3D12_VERTEX_BUFFER_VIEW { BufferLocation: self.vb.GetGPUVirtualAddress(), SizeInBytes: 48, StrideInBytes: 16 };
                    b.cl.IASetVertexBuffers(0, Some(&[view]));
                    b.cl.DrawInstanced(3, 1, 0, 0);
                }
                _ => panic!("{}: neither a mesh job nor a full-target pixel job", j.label),
            }
        }
    }

    /// SAFETY: as [`GraphicsKit::new`]; `j` is a mesh job or a full-target pixel job (`fs` / `fv`).
    unsafe fn draw(&self, b: &Bench, j: &Job, reps: u32) -> Drawn {
        unsafe {
            let size = self.size;
            let mut keep = Vec::new();
            let mut rtvs = vec![D3D12_CPU_DESCRIPTOR_HANDLE::default(); j.targets.iter().map(|t| t.0 as usize + 1).max().unwrap_or(0)];
            for &(row, format) in &j.targets {
                let t = target(&b.device, size, format, false).unwrap();
                let h = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.rtv_heap.GetCPUDescriptorHandleForHeapStart().ptr + row as usize * self.rstep };
                b.device.CreateRenderTargetView(&t, None, h);
                rtvs[row as usize] = h;
                keep.push((t, false));
            }
            for row in 0..rtvs.len() {
                if rtvs[row].ptr == 0 {
                    let h = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.rtv_heap.GetCPUDescriptorHandleForHeapStart().ptr + row * self.rstep };
                    let desc = D3D12_RENDER_TARGET_VIEW_DESC { Format: DXGI_FORMAT_R8G8B8A8_UNORM, ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D, ..Default::default() };
                    b.device.CreateRenderTargetView(None, Some(&desc), h);
                    rtvs[row] = h;
                }
            }
            let dsv = (j.dsv != DXGI_FORMAT_UNKNOWN).then(|| {
                let t = target(&b.device, size, j.dsv, true).unwrap();
                let h = self.dsv_heap.GetCPUDescriptorHandleForHeapStart();
                b.device.CreateDepthStencilView(&t, None, h);
                keep.push((t, true));
                h
            });
            let tap = buffer(&b.device, self.tap_bytes, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COPY_DEST, true).unwrap();
            let step = b.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            let uav_desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV { FirstElement: 0, NumElements: (self.tap_bytes / 4) as u32, Flags: D3D12_BUFFER_UAV_FLAG_RAW, ..Default::default() },
                },
            };
            b.device.CreateUnorderedAccessView(&tap, None, Some(&uav_desc), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: b.heap.GetCPUDescriptorHandleForHeapStart().ptr + self.tap_slot as usize * step });
            b.begin();
            b.cl.CopyBufferRegion(&tap, 0, &self.sentinel_up, 0, self.tap_bytes);
            b.cl.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: std::mem::ManuallyDrop::new(Some(tap.clone())),
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                        StateAfter: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    }),
                },
                ..Default::default()
            }]);
            for (k, h) in rtvs.iter().enumerate() {
                if j.targets.iter().any(|t| t.0 as usize == k) {
                    b.cl.ClearRenderTargetView(*h, &[0.0; 4], None);
                }
            }
            if let Some(d) = &dsv {
                b.cl.ClearDepthStencilView(*d, D3D12_CLEAR_FLAG_DEPTH | D3D12_CLEAR_FLAG_STENCIL, 1.0, 0, None);
            }
            b.bind(j, &rtvs, dsv.as_ref(), size);
            b.cl.BeginQuery(&self.stats_heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, 0);
            self.call(b, j);
            b.cl.EndQuery(&self.stats_heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, 0);
            b.cl.ResolveQueryData(&self.stats_heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, 0, 1, &self.stats_back, 0);
            b.submit();
            let mut p = std::ptr::null_mut();
            self.stats_back.Map(0, None, Some(&mut p)).unwrap();
            let st = *p.cast::<D3D12_QUERY_DATA_PIPELINE_STATISTICS1>();
            self.stats_back.Unmap(0, None);
            let stats = match j.call {
                Call::Mesh(_) => [st.MSInvocations, st.MSPrimitives, st.CInvocations, st.CPrimitives, st.PSInvocations],
                _ => [st.VSInvocations, st.IAPrimitives, st.CInvocations, st.CPrimitives, st.PSInvocations],
            };
            let back = buffer(&b.device, self.tap_bytes, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false).unwrap();
            b.begin();
            b.cl.CopyBufferRegion(&back, 0, &tap, 0, self.tap_bytes);
            b.submit();
            let mut p = std::ptr::null_mut();
            back.Map(0, None, Some(&mut p)).unwrap();
            let tap_words = std::slice::from_raw_parts(p.cast::<u32>(), (self.tap_bytes / 4) as usize).to_vec();
            back.Unmap(0, None);
            let mut pictures = Vec::new();
            for (t, depth) in &keep {
                let state = if *depth { D3D12_RESOURCE_STATE_DEPTH_WRITE } else { D3D12_RESOURCE_STATE_RENDER_TARGET };
                pictures.push(read_target(b, t, state));
            }
            // the timed calls (after the compared one: the compared bytes are from one call)
            let us = (reps > 0).then(|| {
                b.begin();
                b.bind(j, &rtvs, dsv.as_ref(), size);
                // A marker around the timed calls (metadata 0: a UTF-16 string): the profiler's
                // ranges by form (xtitle.py reads labels rd-<form>).
                let name: Vec<u16> = j.label.encode_utf16().chain(std::iter::once(0)).collect();
                b.cl.BeginEvent(0, Some(name.as_ptr().cast()), 2 * name.len() as u32);
                b.cl.EndQuery(&self.stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                for _ in 0..reps {
                    self.call(b, j);
                }
                b.cl.EndQuery(&self.stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                b.cl.EndEvent();
                b.cl.ResolveQueryData(&self.stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &self.stamps_back, 0);
                b.submit();
                let mut p = std::ptr::null_mut();
                self.stamps_back.Map(0, None, Some(&mut p)).unwrap();
                let t = std::slice::from_raw_parts(p.cast::<u64>(), 2);
                let ticks = t[1].saturating_sub(t[0]);
                self.stamps_back.Unmap(0, None);
                ticks as f64 * 1e6 / self.hz / f64::from(reps)
            });
            Drawn { pictures, stats, tap: tap_words, us }
        }
    }
}

/// GPU-RECOMPILE-1: translator switches on a title's MESH + PIXEL pair, on the device (the
/// graphics form of `equiv_tests::equiv_switches_write_what_the_translation_writes`). Each
/// `ms` job of `LARP_OCC_JOBS` with a pixel container (`<label> ms <mesh> <pixel>`; the
/// terrain pair: `terrain ms <..>/df4b2c7798c14c90.mesh.cdxil <..>/d9fcb8a4425fc59b.pixel.cdxil`)
/// is translated, BOTH stages, with every switch off, with `LARP_EQUIV_SWITCHES` (default
/// `ir`: the `LARP_NATIVE_IR` form, every exact pass), and with that set planted
/// (`xcost::SPEC_PLANT`), and drawn on the pattern into the same targets:
/// - off is drawn twice: a byte that differs between those two is a race, and the job is
///   NOT counted (no stable picture to compare);
/// - compared: every colour target's bytes and the depth, every output value each mesh
///   thread writes (the tap, [`super::xcost::TAP`]), and the five drawing statistics; at
///   zero tolerance (bit for bit);
/// - a job counts only where off wrote an output value other than zero (seeds 0..
///   `LARP_OCC_SEEDS`, default 4, until it does); its pixel program is EXERCISED only where
///   off ran pixels (`PSInvocations` > 0), and that is printed: a pair whose pixels never
///   ran has its pixel program NOT OBSERVED (absence of observation, not a pass);
/// - the planted form must differ in every counted job (the must-fail control); a mesh plant
///   not seen on the first seed is looked for on later seeds, each of which compares the
///   switched form too (exact on every compared seed); a plant whose mesh code equals the
///   switched code has no site and is reported so (must-fail NOT SHOWN, still a failure);
/// - then both timed: `LARP_OCC_ROUNDS` (default 5) rounds of `LARP_OCC_REPS` (default 16)
///   calls, median card time a call.
/// A set that changes neither stage's translation is reported NO EVENT and not compared.
/// `LARP_OCC_GROUPS` (default 256) mesh groups a call, `LARP_OCC_SIZE` (default 512) targets.
/// `cargo test -p larp-shader --lib occ_switches_graphics_equivalence -- --ignored --nocapture`.
#[test]
#[ignore = "a title's mesh + pixel programs named by LARP_OCC_JOBS: run by hand on the device"]
fn occ_switches_graphics_equivalence() {
    use super::xcost::{F16_BITS, MESH_LOOP, MESH_OFF, MeshOverride, Override, RepackOverride, REPACK_OFF, REPACK_ON, SPEC_PLANT, SPEC_PROBE_DECL64, SPEC_PROBE_LEGACY, SPEC_PROBE_MAXMIN, SPEC_PROBE_MESHLOOP, SpecOverride};
    let _one = super::host::GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let jobs_file = env("LARP_OCC_JOBS").expect("LARP_OCC_JOBS names the job list");
    let switches = env("LARP_EQUIV_SWITCHES").unwrap_or_else(|| "ir".to_owned());
    let set = super::equiv_tests::switch_set(&switches);
    let probe = set.3 & (SPEC_PROBE_LEGACY | SPEC_PROBE_MAXMIN | SPEC_PROBE_DECL64) != 0;
    // `probe-meshloop` alone is exact (LARP_MESH_LOOP is a 0-ULP rewrite, LARP-SHADER-2): it is
    // checked as an exact arm; with `probe-decl64` it is a probe like that one.
    // `probe-decl64` (GPU-RECOMPILE-2 route 1): the mesh stage at the 64/64 declaration the repack
    // drives; every other form (off included) at the program's own declaration.
    let repack_of = |bits: u32| {
        (
            RepackOverride::set(if bits & SPEC_PROBE_DECL64 != 0 { REPACK_ON } else { REPACK_OFF }),
            // the plant of a mesh-loop arm is the loop's own planted wrong form
            MeshOverride::set(match (bits & SPEC_PROBE_MESHLOOP != 0, bits & SPEC_PLANT != 0) {
                (true, true) => super::xcost::MESH_PLANTED,
                (true, false) => MESH_LOOP,
                _ => MESH_OFF,
            }),
        )
    };
    let off_set = (F16_BITS, false, 0u32, 0u32);
    let plant_set = (set.0, set.1, set.2, set.3 | SPEC_PLANT);
    let groups: u32 = env("LARP_OCC_GROUPS").map_or(256, |s| s.parse().expect("groups"));
    let size: u32 = env("LARP_OCC_SIZE").map_or(512, |s| s.parse().expect("size"));
    let seeds: u32 = env("LARP_OCC_SEEDS").map_or(4, |s| s.parse().expect("seeds"));
    let reps: u32 = env("LARP_OCC_REPS").map_or(16, |s| s.parse().expect("reps"));
    let rounds: u32 = env("LARP_OCC_ROUNDS").map_or(5, |s| s.parse().expect("rounds"));
    let host = Host::new().expect("device");
    launch_waves(&host);
    const TAP_SLOT: u32 = HEAP - 10;
    let tap_before = super::xcost::TAP.replace(Some(TAP_SLOT));
    let (mut counted, mut same, mut caught, mut pixels_seen, mut skipped, mut racy) = (0u32, 0u32, 0u32, 0u32, 0u32, 0u32);
    let (mut px_counted, mut px_same, mut px_caught, mut px_unobserved) = (0u32, 0u32, 0u32, 0u32);
    let differs = |a: &Drawn, z: &Drawn| -> usize {
        let pic: usize = a.pictures.iter().zip(&z.pictures).map(|(x, y)| x.iter().zip(y).filter(|(p, q)| p != q).count()).sum();
        let tap = a.tap.iter().zip(&z.tap).filter(|(p, q)| p != q).count();
        pic + tap + usize::from(a.stats != z.stats)
    };
    let mut bad = Vec::new();
    let made = |s: (u8, bool, u32, u32), line: &str| -> Result<Job, String> {
        let _o = Override::set(s.0, s.1, s.2);
        let _s = SpecOverride::set(s.3);
        let _r = repack_of(s.3);
        job(&host, line, groups)
    };
    let code = |s: (u8, bool, u32, u32), c: &str| -> Result<Vec<u8>, String> {
        let _o = Override::set(s.0, s.1, s.2);
        let _s = SpecOverride::set(s.3);
        let _r = repack_of(s.3);
        translate_as_launched(c).map(|t| t.dxil)
    };
    // SAFETY: see `Bench`.
    unsafe {
        let mut b = Bench::new(&host, true);
        b.ud_pattern = true;
        let kit = GraphicsKit::new(&b, size, groups, TAP_SLOT);
        for line in std::fs::read_to_string(&jobs_file).expect("jobs").lines().map(str::trim) {
            let f: Vec<&str> = line.split_whitespace().collect();
            if line.starts_with('#') || f.len() != 4 || f[1] != "ms" || f[3] == "-" {
                continue;
            }
            let label = f[0];
            let before = (super::xcost::counts(), super::xcost::spec_counts(), super::xcost::uniform_counts());
            let rl_before = (super::xcost::remat_counts(), super::xcost::latency_counts());
            let sk_before = super::xcost::sink_counts();
            let changed = match (code(off_set, f[2]), code(set, f[2]), code(off_set, f[3]), code(set, f[3])) {
                (Ok(mo), Ok(mn), Ok(po), Ok(pn)) => [mo != mn, po != pn],
                (a, b2, c, d) => {
                    eprintln!("{label}: NOT RUN: {:?}", [a.err(), b2.err(), c.err(), d.err()]);
                    skipped += 1;
                    continue;
                }
            };
            let after = (super::xcost::counts(), super::xcost::spec_counts(), super::xcost::uniform_counts());
            eprintln!(
                "{label} switches {switches}: legacy {} seen / {} out; max/min {} / {}; clamps {} / {}; uniform reads {} seen / {} marked, {} branches, {} wave tests folded; mesh changed {}, pixel changed {}",
                after.0.1 - before.0.1, after.0.2 - before.0.2, after.1.0 - before.1.0, after.1.1 - before.1.1, after.1.2 - before.1.2, after.1.3 - before.1.3,
                after.2.0 - before.2.0, after.2.1 - before.2.1, after.2.2 - before.2.2, after.2.3 - before.2.3, changed[0], changed[1]
            );
            let rl = (super::xcost::remat_counts(), super::xcost::latency_counts());
            eprintln!(
                "{label}: remat {} seen / {} copies / {} left alone; latency {} reads seen / {} issued above their branch, {} loop reads seen / {} next-step reads (both stages, off + on)",
                rl.0.0 - rl_before.0.0, rl.0.1 - rl_before.0.1, rl.0.2 - rl_before.0.2,
                rl.1.0 - rl_before.1.0, rl.1.1 - rl_before.1.1, rl.1.2 - rl_before.1.2, rl.1.3 - rl_before.1.3
            );
            eprintln!("{label}: latency refusals since the start: {:?}", super::xcost::latency_refusals());
            let sk = super::xcost::sink_counts();
            eprintln!(
                "{label}: sink {} candidates / {} to another block / {} down in their block (both stages, off + on); refusals since the start {:?}",
                sk.0 - sk_before.0, sk.1 - sk_before.1, sk.2 - sk_before.2, super::xcost::sink_refusals()
            );
            // The PIXEL stage (GPU-RECOMPILE-2, amendment a): the mesh draw clips every
            // primitive or covers no sample (PSInvocations 0 in every run4 arm), so the pixel
            // program is drawn on its own under the full-target triangle with inputs that
            // differ per pixel (`fv`), off twice (a race is not counted), switched, planted.
            if changed[1] {
                let pline = format!("{label}-px fv {}", f[3]);
                match (made(off_set, &pline), made(set, &pline), made(plant_set, &pline)) {
                    (Ok(a), Ok(z), Ok(p)) => {
                        let pj = [a, z, p];
                        let mut pd: Vec<Drawn> = Vec::new();
                        let mut pseed = 0;
                        for seed in 0..seeds.max(1) {
                            if b.seed != seed {
                                b.fill(seed);
                            }
                            pseed = seed;
                            pd = vec![kit.draw(&b, &pj[0], 0), kit.draw(&b, &pj[0], 0), kit.draw(&b, &pj[1], 0), kit.draw(&b, &pj[2], 0)];
                            if pd[0].pictures.iter().any(|x| x.iter().any(|&v| v != 0)) {
                                break;
                            }
                        }
                        let ran = pd[0].stats[4];
                        let lit: usize = pd[0].pictures.iter().map(|x| x.iter().filter(|&&v| v != 0).count()).sum();
                        let planted_same_code = code(plant_set, f[3]).ok() == code(off_set, f[3]).ok();
                        if ran == 0 || lit == 0 {
                            eprintln!("{label}: PIXEL NOT OBSERVED: {ran} pixels ran, {lit} target bytes not zero on {seeds} seed(s)");
                            px_unobserved += 1;
                            if !probe {
                                bad.push(format!("{label}: pixel stage NOT OBSERVED ({ran} pixels, {lit} bytes lit)"));
                            }
                        } else if differs(&pd[0], &pd[1]) > 0 {
                            eprintln!("{label}: pixel off differs from itself (a race): NOT COUNTED");
                            racy += 1;
                        } else {
                            px_counted += 1;
                            let (d_on, d_planted) = (differs(&pd[0], &pd[2]), differs(&pd[0], &pd[3]));
                            eprintln!(
                                "{label}: PIXEL seed {pseed}; stats (vertices, prims, clip in, clip out, pixels) off {:?} on {:?} planted {:?}; {lit} target bytes not zero; pixel program EXERCISED; differing from off: on {d_on}, planted {d_planted}{}",
                                pd[0].stats, pd[2].stats, pd[3].stats,
                                if planted_same_code { " (the plant has no site in this pixel program)" } else { "" }
                            );
                            if d_on == 0 {
                                px_same += 1;
                            } else if !probe {
                                bad.push(format!("{label}: the switched PIXEL program differs from the translation in {d_on} places"));
                            }
                            if d_planted > 0 {
                                px_caught += 1;
                            } else if !probe {
                                bad.push(format!(
                                    "{label}: the planted PIXEL form was not caught{}",
                                    if planted_same_code { " (no plant site in the pixel program: must-fail NOT SHOWN)" } else { " (its sites do not reach the targets)" }
                                ));
                            }
                            let (mut ta, mut tb) = (Vec::new(), Vec::new());
                            for _ in 0..rounds.max(1) {
                                ta.push(kit.draw(&b, &pj[0], reps.max(1)).us.unwrap_or(f64::NAN));
                                tb.push(kit.draw(&b, &pj[1], reps.max(1)).us.unwrap_or(f64::NAN));
                            }
                            let med = |v: &mut Vec<f64>| {
                                v.sort_by(f64::total_cmp);
                                v[v.len() / 2]
                            };
                            let (a, z) = (med(&mut ta), med(&mut tb));
                            eprintln!(
                                "{label}: PIXEL card time a full-target call ({size}x{size}), median of {rounds} x {reps}: translation {a:.2} us, switches {switches} {z:.2} us ({:.3}x){}",
                                a / z,
                                if probe { " [PROBE: not exact]" } else { "" }
                            );
                        }
                    }
                    (a, z, p) => {
                        eprintln!("{label}: PIXEL NOT RUN: {:?}", [a.err(), z.err(), p.err()]);
                        if !probe {
                            bad.push(format!("{label}: pixel stage not run (pipeline not made)"));
                        }
                    }
                }
            } else {
                eprintln!("{label}: pixel translation byte-identical under {switches} (the pixel stage cannot differ)");
            }
            if !changed[0] && changed[1] {
                eprintln!("{label}: mesh translation byte-identical under {switches}: mesh stage not compared");
                continue;
            }
            if changed == [false, false] {
                eprintln!("{label}: NO EVENT: the switches change neither stage (nothing compared, nothing timed)");
                skipped += 1;
                continue;
            }
            let jobs = match (made(off_set, line), made(set, line), made(plant_set, line)) {
                (Ok(a), Ok(z), Ok(p)) => [a, z, p],
                (a, z, p) => {
                    eprintln!("{label}: NOT RUN: {:?}", [a.err(), z.err(), p.err()]);
                    skipped += 1;
                    continue;
                }
            };
            // Seeds 0.. in order. The first seed whose off form writes a value and does not race is
            // compared as before. When the plant is not caught there, later seeds are tried too
            // (GPU-RECOMPILE-2 run2: mesh plants of sink / prefetch=3 / remat not caught on the
            // first seed): the switched form must equal off on EVERY compared seed (exactness is
            // checked on more inputs, never fewer), and the must-fail control needs one input
            // where the plant shows.
            let mut first: Option<(u32, [[u64; 5]; 3], usize)> = None;
            let (mut d_on, mut d_planted, mut race, mut compared) = (0usize, 0usize, 0usize, 0u32);
            let mut plant_seed: Option<u32> = None;
            for seed in 0..seeds.max(1) {
                if b.seed != seed {
                    b.fill(seed);
                }
                let mut drawn: Vec<Drawn> = Vec::new();
                for (k, form) in [(0, "off"), (0, "off again"), (1, "switched"), (2, "planted")] {
                    // phase lines: a draw that takes the device down names its form
                    eprintln!("{label}: phase: mesh draw, {form}, seed {seed}");
                    drawn.push(kit.draw(&b, &jobs[k], 0));
                }
                let values = drawn[0].tap.iter().filter(|&&x| x != SENTINEL && x != 0).count();
                if values == 0 {
                    continue;
                }
                let r = differs(&drawn[0], &drawn[1]);
                if r > 0 {
                    race += r;
                    if first.is_none() {
                        break; // the first seed with values races: not counted (as before)
                    }
                    continue;
                }
                compared += 1;
                let (on, planted) = (differs(&drawn[0], &drawn[2]), differs(&drawn[0], &drawn[3]));
                d_on += on;
                if planted > 0 && plant_seed.is_none() {
                    plant_seed = Some(seed);
                    d_planted = planted;
                }
                if first.is_none() {
                    first = Some((seed, [drawn[0].stats, drawn[2].stats, drawn[3].stats], values));
                }
                if plant_seed.is_some() {
                    break;
                }
            }
            let Some((seed_used, st, values)) = first else {
                if race > 0 {
                    eprintln!("{label}: off differs from itself in {race} places (a race): NOT COUNTED");
                    racy += 1;
                } else {
                    eprintln!("{label}: off wrote no output value other than zero on {seeds} seed(s): NOT COUNTED");
                    skipped += 1;
                }
                continue;
            };
            counted += 1;
            let pixels = st[0][4];
            if pixels > 0 {
                pixels_seen += 1;
            }
            let plant_no_site = code(plant_set, f[2]).ok() == code(set, f[2]).ok();
            eprintln!(
                "{label}: seed {seed_used}; stats (mesh lanes, mesh prims, clip in, clip out, pixels) off {:?} on {:?} planted {:?}; {values} output dwords not zero; pixel program {}; seeds compared {compared}; differing from off: on {d_on}, planted {d_planted} ({}){}",
                st[0], st[1], st[2],
                if pixels > 0 { "EXERCISED" } else { "NOT OBSERVED (no pixel ran: only the mesh stage is compared)" },
                plant_seed.map_or_else(|| "on no seed".to_owned(), |s| format!("seed {s}")),
                if plant_no_site { " (the plant has no site in this mesh program)" } else { "" }
            );
            if d_on == 0 {
                same += 1;
            } else if !probe {
                bad.push(format!("{label}: the switched pair differs from the translation in {d_on} places over {compared} seed(s)"));
            }
            if d_planted > 0 {
                caught += 1;
            } else if !probe {
                bad.push(if plant_no_site {
                    format!("{label}: the planted mesh form equals the switched one (no plant site in the mesh program: must-fail NOT SHOWN)")
                } else {
                    format!("{label}: the planted form was not caught on {compared} seed(s) (the sites left out do not reach the compared outputs: absence of observation)")
                });
            }
            // timing: rounds of reps calls each, alternating
            let (mut ta, mut tb) = (Vec::new(), Vec::new());
            for _ in 0..rounds.max(1) {
                ta.push(kit.draw(&b, &jobs[0], reps.max(1)).us.unwrap_or(f64::NAN));
                tb.push(kit.draw(&b, &jobs[1], reps.max(1)).us.unwrap_or(f64::NAN));
            }
            let med = |v: &mut Vec<f64>| {
                v.sort_by(f64::total_cmp);
                v[v.len() / 2]
            };
            let (a, z) = (med(&mut ta), med(&mut tb));
            eprintln!(
                "{label}: card time a call of {groups} mesh groups, median of {rounds} x {reps}: translation {a:.2} us, switches {switches} {z:.2} us ({:.3}x){}",
                a / z,
                if probe { " [PROBE: not exact]" } else { "" }
            );
        }
    }
    super::xcost::TAP.set(tap_before);
    println!(
        "graphics switches {switches}: mesh stage {counted} counted ({pixels_seen} with pixels run), {same} same as off, planted caught in {caught}; pixel stage {px_counted} counted, {px_same} same as off, planted caught in {px_caught}, {px_unobserved} NOT OBSERVED; {racy} racing (not counted), {skipped} not run / no event / blank"
    );
    assert!(counted + px_counted > 0, "no pair was compared: the check proves nothing");
    assert!(bad.is_empty(), "{bad:#?}");
    if !probe {
        assert!(caught == counted, "the planted form was caught in {caught} of {counted}");
    }
}

/// GPU-RECOMPILE-2 route 1 on the TITLE's data: one hot mesh program fed a meshlet record buffer
/// and the vertex buffer it was drawn with in the game (census run m-census2 dumps), drawn
///   A  as the program is (its own 128/128 declaration) on the title's records,
///   B  the same program on the records split in order into runs of <=64 vertices / <=64
///      primitives ([`super::mesh_repack::split_title`]), as many groups as runs,
///   C  the 64/64 variant (`LARP_MESH_REPACK` declaration, [`super::mesh_repack::REPACK_MAX`]) on
///      the split records: route 1's firing form,
///   P  the 64/64 variant on the split records with ONE global vertex index planted wrong
///      (the must-fail control),
/// each repeated over `R` copies of the draw (the program picks record `group mod count`).
/// Compared, bit for bit, in the title's own terms rather than by lane: every vertex output
/// value a lane writes (the tap, [`super::xcost::TAP`]) keyed by the GLOBAL vertex index the
/// record names for that lane (a vertex written twice must be written the same), and every
/// emitted primitive as its three global vertex indices, in draw order. A form is exact when
/// its vertex map and its triangle list equal A's; P must differ. Then each form is timed
/// (`LARP_OCC_ROUNDS` rounds of `LARP_OCC_REPS` calls, median card time a call).
///
/// The input buffer: the pattern, the vertex buffer at 4 MB (root view `LARP_RD_VIEW`, default
/// 3), the record buffer at 8 MB named by list dword `LARP_RD_LIST` (`BYTES_IN_HEAP`), every other
/// list dword 0..256 naming its own 4 KB of the pattern in the heap view; user data zero but
/// `LARP_RD_UD` (`dword=value,..`: the table's list base, 32 x the list dword of entry 0).
/// `LARP_RD_MESH`, `LARP_RD_PIXEL` (containers), `LARP_RD_RECORDS`, `LARP_RD_BLOB` (dumps),
/// `LARP_RD_GROUPS` (default 8192: groups a draw at most, R = that / runs).
/// `cargo test -p larp-shader --lib occ_mesh_title_split -- --ignored --nocapture --test-threads=1`.
#[test]
#[ignore = "a title mesh program and its census dumps named by LARP_RD_*: run by hand on the device"]
fn occ_mesh_title_split() {
    use super::mesh_repack::{parse_title, split_padded, split_title, title_triangles, write_title, TitleMeshlets, REPACK_MAX};
    use super::xcost::{F16_BITS, MESH_OFF, MeshOverride, Override, RepackOverride, REPACK_OFF, REPACK_ON, SpecOverride, SplitPlant};
    use std::collections::BTreeMap;
    let _one = super::host::GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let need = |k: &str| env(k).unwrap_or_else(|| panic!("{k} is needed"));
    let (mesh, pixel) = (need("LARP_RD_MESH"), need("LARP_RD_PIXEL"));
    // LARP_RD_RECORDS=- (the wave split of a program that reads no meshlet record table, e.g.
    // 56a8: its data is the dumped view alone): a stand-in record of 3 vertices / 1 primitive so
    // the record forms still build; only A, S, L and Q are judged then.
    let raw = env("LARP_RD_RECORDS").as_deref() == Some("-");
    let records = if raw {
        write_title(&TitleMeshlets { flags: 0, records: vec![super::mesh_repack::TitleRecord { hi: 0, w2: 0, w3: 0, refs: vec![0, 1, 2], prims: vec![1 << 7 | 2 << 14] }] })
    } else {
        std::fs::read(need("LARP_RD_RECORDS")).expect("records dump")
    };
    let blob = std::fs::read(need("LARP_RD_BLOB")).expect("vertex dump");
    let list: u32 = need("LARP_RD_LIST").parse().expect("list dword");
    let view: u8 = env("LARP_RD_VIEW").map_or(3, |s| s.parse().expect("view slot"));
    let mut ud: Vec<(u32, u32)> = env("LARP_RD_UD")
        .map(|s| s.split(',').filter(|x| !x.is_empty()).map(|x| { let (k, v) = x.split_once('=').expect("dword=value"); (k.parse().unwrap(), v.parse().unwrap()) }).collect())
        .unwrap_or_default();
    let most: u32 = env("LARP_RD_GROUPS").map_or(8192, |s| s.parse().expect("groups"));
    let size: u32 = env("LARP_OCC_SIZE").map_or(512, |s| s.parse().expect("size"));
    let reps: u32 = env("LARP_OCC_REPS").map_or(16, |s| s.parse().expect("reps"));
    let rounds: u32 = env("LARP_OCC_ROUNDS").map_or(5, |s| s.parse().expect("rounds"));
    let title = parse_title(&records).expect("the record buffer is not the decoded layout");
    let split = split_title(&title, REPACK_MAX as usize, REPACK_MAX as usize);
    assert_eq!(title_triangles(&split), title_triangles(&title), "the split changed the triangle list (CPU)");
    // the plant: the first split run's first vertex names its second vertex's global index
    let mut planted = split.clone();
    let pr = planted.records.iter().position(|r| r.refs.len() > 1 && r.refs[0] != r.refs[1]).expect("a run with two vertices");
    planted.records[pr].refs[0] = planted.records[pr].refs[1];
    // LARP_RD_ROOT_CONSTS = "<title root slot>=<v0>,<v1>,..": the census's root constants, put at
    // the console user-data dwords the translation maps them to (`HostShader::user_data`).
    if let Some(rc) = env("LARP_RD_ROOT_CONSTS") {
        let ms = {
            let _o = Override::set(F16_BITS, false, 0);
            translate_as_launched(&mesh).expect("translates")
        };
        let (slot, vals) = rc.split_once('=').expect("slot=values");
        let slot: u8 = slot.parse().expect("slot");
        let vals: Vec<u32> = vals.split(',').filter(|x| !x.is_empty()).map(|x| x.parse().expect("value")).collect();
        for u in &ms.user_data {
            if u.slot == slot && u.root == crate::native::RootType::Constants {
                if let Some(&v) = vals.get(u.dword as usize) {
                    ud.push((u.index, v));
                }
            }
        }
        println!("user data from root {slot} constants {vals:?}: {ud:?} (program's map {:?})",
            ms.user_data.iter().map(|u| (u.index, u.slot, u.dword)).collect::<Vec<_>>());
    }
    // GPU-RECOMPILE-3 route 1, the split form: every record cut into exactly K in-order runs
    // (degenerate padding), K mesh groups per console group through the amplification stage.
    // An instance-packed draw (user dword 13 bits 29..31 = s > 0): the records are not cut; the
    // split form lowers s by d (K = 2^d sub-groups of 2^(s-d) instances each), the least d that
    // brings every record's 2^(s-d) instances within 64/64 (d <= 2).
    // LARP_RD_FORM=wave: the wave split (`translate_split64_wave`): records as they are, K = 2,
    // sub-group j = console wave j (programs whose record is not group mod count, e.g. 56a8).
    let wave = env("LARP_RD_FORM").as_deref() == Some("wave");
    // LARP_RD_FORM=loop: route 2 alone (`translate_mesh_loop`): the program's own form (128/128,
    // its own groups, records as they are) with the mesh loop forced; S = L = that form, Q = its
    // planted form (MESH_PLANTED). The form of the loop-only family (56a8 / 0a2e).
    let loop_only = env("LARP_RD_FORM").as_deref() == Some("loop");
    // LARP_RD_FORM=switches: a translator switch set (LARP_EQUIV_SWITCHES, `equiv_tests::switch_set`,
    // the GPU-RECOMPILE-2 arms) on the program's own form: S = L = the set, Q = the set planted
    // (`SPEC_PLANT`); the mesh plants that synthetic data never reaches (run2g: terrain-b / livery
    // 'not caught on 4 seeds') are looked for on the title's data.
    let switches = (env("LARP_RD_FORM").as_deref() == Some("switches")).then(|| {
        let t = env("LARP_EQUIV_SWITCHES").expect("LARP_RD_FORM=switches needs LARP_EQUIV_SWITCHES");
        (t.clone(), super::equiv_tests::switch_set(&t))
    });
    let loop_only = loop_only || switches.is_some();
    let shift = if wave || loop_only { 0 } else { ud.iter().find(|u| u.0 == super::lower::SPLIT_SHIFT_INDEX).map_or(0, |u| u.1 >> 29) };
    // The game's plan (larp-gpu mesh_repack::split_plan): d = 1 with s >= 2 and the half group
    // within 64/64, the only exact shift form. LARP_RD_SHIFT_D = d forces another d as a
    // must-fail twin (s = 1, or d = 2: the forms behind the black/white skin): its S and L must
    // DIFFER from A, judged inverted.
    let forced_d: Option<u32> = env("LARP_RD_SHIFT_D").map(|v| v.parse().expect("LARP_RD_SHIFT_D"));
    let shift_d = if shift == 0 {
        0
    } else if let Some(d) = forced_d {
        assert!((1..=shift).contains(&d), "LARP_RD_SHIFT_D {d} outside 1..={shift}");
        println!("LARP_RD_SHIFT_D={d}: a form the game never runs (must-fail twin): S and L must DIFFER");
        d
    } else {
        assert!(
            shift >= 2 && title.records.iter().all(|r| (r.refs.len() << (shift - 1)) <= 64 && (r.prims.len() << (shift - 1)) <= 64),
            "instance-packed at s {shift}: the game keeps the program's own form here (no exact shift form)"
        );
        1
    };
    let (padded, k) = if loop_only {
        (title.clone(), 1usize)
    } else if wave {
        (title.clone(), 2usize)
    } else if shift == 0 {
        split_padded(&title, REPACK_MAX as usize, REPACK_MAX as usize, 4).expect("a record needs more than 4 runs: the split form refuses this draw")
    } else {
        (title.clone(), 1usize << shift_d)
    };
    println!("instance shift s {shift}: split form {}", if loop_only { "route 2 alone: the program's own form with the mesh loop forced (S = L; Q its plant)".to_owned() } else if wave { "the wave split (K 2, records as they are; L = S, no loop)".to_owned() } else if shift == 0 { "cuts the records".to_owned() } else { format!("lowers s by {shift_d} (K {k}), records as they are") });
    let (n, ns) = (title.records.len() as u32, split.records.len() as u32);
    let np = padded.records.len() as u32;
    let copies = (most / ns.max(np)).max(1);
    // the mesh groups the split forms' tap holds: K per console group (the cut: K x n padded
    // records, np = K n; the instance shift: K = 2^d sub-groups of the n records; the wave split:
    // the tap keeps console numbering, one group each; loop-only: the console's own groups)
    let split_groups = if loop_only || wave { n * copies } else if shift_d > 0 { k as u32 * n * copies } else { np * copies };
    println!("split form: K {k}, padded records {np} (= K x {n}), padding runs {}", np - ns);
    let fits = |m: &TitleMeshlets| m.records.iter().filter(|r| r.refs.len() <= 64 && r.prims.len() <= 64).count();
    // RECOMPILE-REVIEW-1: whether the split's records are the title's own bytes (K = 1 cases): then
    // C (64/64 on split records) and K (64/64 on title records) are the same work, timed apart.
    println!("split records byte-identical to the title's: {}", write_title(&split) == write_title(&title));
    println!(
        "title records {n} ({} fit 64/64; vertices {}, primitives {}); split runs {ns} (all fit: {}; vertices {}); copies {copies}: groups A {} / split {}",
        fits(&title), title.records.iter().map(|r| r.refs.len()).sum::<usize>(), title.records.iter().map(|r| r.prims.len()).sum::<usize>(),
        fits(&split) == split.records.len(), split.records.iter().map(|r| r.refs.len()).sum::<usize>(), n * copies, ns * copies
    );
    const TAP_SLOT: u32 = HEAP - 10;
    const BLOB_AT: u64 = 4 << 20;
    const REC_AT: u64 = 8 << 20;
    let host = Host::new().expect("device");
    launch_waves(&host);
    let tap_before = super::xcost::TAP.replace(Some(TAP_SLOT));
    let made = |decl64: bool, groups: u32, tag: &str| -> Job {
        let _o = Override::set(F16_BITS, false, 0);
        let _s = SpecOverride::set(0);
        let _r = (RepackOverride::set(if decl64 { REPACK_ON } else { REPACK_OFF }), MeshOverride::set(MESH_OFF));
        job(&host, &format!("rd-{tag}-{} ms {mesh} {pixel}", if decl64 { "decl64" } else { "off" }), groups).expect("job")
    };
    let code = |decl64: bool| {
        let _o = Override::set(F16_BITS, false, 0);
        let _r = RepackOverride::set(if decl64 { REPACK_ON } else { REPACK_OFF });
        translate_as_launched(&mesh).expect("translates").dxil
    };
    assert_ne!(code(false), code(true), "the 64/64 variant equals the program: route 1 does not fire on it");
    // The split form's job: amplification stage K over `as_groups` console groups, the split
    // translation (`loop_`: split-loop; `plant`: the translation drops j, every sub-group reads
    // sub-record 0: must be caught).
    let split_job = |loop_: bool, plant: bool, as_groups: u32| -> Job {
        let _o = Override::set(F16_BITS, false, 0);
        let _s = SpecOverride::set(0);
        let _m = MeshOverride::set(MESH_OFF);
        let _p = SplitPlant::set(plant);
        super::shader::set_view_heap_limit(HEAP - 1);
        super::shader::set_view_title_limit(TITLE_LIMIT);
        let bytes = std::fs::read(&mesh).expect("mesh container");
        let ms = if wave { super::translate_split64_wave(&bytes) } else if shift_d == 0 { super::translate_split64(&bytes, loop_) } else { super::translate_split64_shift(&bytes, loop_, shift_d) }
            .unwrap_or_else(|e| panic!("the split form does not translate: {e}"));
        let ps = if pixel == "-" { host::stub_ps() } else { translate_as_launched(&pixel).expect("pixel translates") };
        let amp = super::split_amplification(k as u32).expect("K 1..4");
        let (root, pso) = host.mesh_pipeline_amp(amp, &ms, &ps).expect("split pipeline");
        let views = root_views(&[&ms, &ps]);
        let stages = vec![ms.user_data_dwords().max(1), ps.user_data_dwords().max(1)];
        let (targets, dsv) = host::targets(&ps.dxil).expect("targets");
        let label = format!("rd-{}-split{}{} {mesh}", if plant { "Q" } else if loop_ { "L" } else { "S" }, if loop_ { "-loop" } else { "" }, if plant { "-planted" } else { "" });
        Job { label, root, pso, compute: false, stages, views, targets, dsv, call: Call::Mesh(as_groups), ticks: Vec::new() }
    };
    // Route 2 alone: the program's own translation with the loop forced (the game's entry,
    // `translate_mesh_loop`), no amplification stage; `plant`: its planted form.
    let loop_job = |plant: bool, groups: u32| -> Job {
        if let Some((name, set)) = &switches {
            let bits = if plant { set.3 | super::xcost::SPEC_PLANT } else { set.3 };
            let _o = Override::set(set.0, set.1, set.2);
            let _s = SpecOverride::set(bits);
            let _r = (RepackOverride::set(REPACK_OFF), MeshOverride::set(MESH_OFF));
            let line = format!("rd-{}-sw:{name}{} ms {mesh} {pixel}", if plant { "Q" } else { "S" }, if plant { "-planted" } else { "" });
            return job(&host, &line, groups).expect("switched job");
        }
        let _o = Override::set(F16_BITS, false, 0);
        let _s = SpecOverride::set(0);
        super::shader::set_view_heap_limit(HEAP - 1);
        super::shader::set_view_title_limit(TITLE_LIMIT);
        let bytes = std::fs::read(&mesh).expect("mesh container");
        let ms = super::translate_mesh_loop(&bytes, plant).unwrap_or_else(|e| panic!("the loop form does not translate: {e}"));
        let own = super::translate(&bytes).expect("translates");
        assert_ne!(ms.dxil, own.dxil, "the loop pass left the program: route 2 alone does not fire on it");
        let ps = if pixel == "-" { host::stub_ps() } else { translate_as_launched(&pixel).expect("pixel translates") };
        let (root, pso) = host.mesh_pipeline(&ms, &ps).expect("loop pipeline");
        let views = root_views(&[&ms, &ps]);
        let stages = vec![ms.user_data_dwords().max(1), ps.user_data_dwords().max(1)];
        let (targets, dsv) = host::targets(&ps.dxil).expect("targets");
        let label = format!("rd-{}-meshloop{} {mesh}", if plant { "Q" } else { "S" }, if plant { "-planted" } else { "" });
        Job { label, root, pso, compute: false, stages, views, targets, dsv, call: Call::Mesh(groups), ticks: Vec::new() }
    };
    /// (global vertex -> its 60 output dwords, triangles in order, lanes that wrote a vertex /
    /// a primitive, lanes past their record's counts that wrote, global vertices written twice
    /// differently, lanes within the counts that wrote nothing)
    struct Canon {
        /// (instance = group / records, global vertex) -> its outputs: a vertex is the same only
        /// within one instance (the instance's transform differs).
        verts: BTreeMap<(u32, u32), Vec<u32>>,
        tris: Vec<[u32; 4]>,
        wrote: (u64, u64),
        stray: u64,
        clash: u64,
        missing: u64,
        values: u64,
    }
    let canon = |tap: &[u32], m: &TitleMeshlets, groups: u32| -> Canon {
        let mut c = Canon { verts: BTreeMap::new(), tris: Vec::new(), wrote: (0, 0), stray: 0, clash: 0, missing: 0, values: 0 };
        let n = m.records.len() as u32;
        for g in 0..groups {
            let r = &m.records[(g % n) as usize];
            for t in 0..128usize {
                let at = (g as usize * 128 + t) * 64;
                let (v, p) = (&tap[at..at + 60], &tap[at + 60..at + 64]);
                let (wv, wp) = (v.iter().any(|&x| x != SENTINEL), p.iter().any(|&x| x != SENTINEL));
                c.values += v.iter().filter(|&&x| x != SENTINEL && x != 0).count() as u64;
                if t < r.refs.len() {
                    if wv {
                        c.wrote.0 += 1;
                        let e = c.verts.entry((g / n, u32::from(r.refs[t]))).or_insert_with(|| v.to_vec());
                        c.clash += u64::from(e.as_slice() != v);
                    } else {
                        c.missing += 1;
                    }
                } else {
                    c.stray += u64::from(wv);
                }
                if t < r.prims.len() {
                    if wp {
                        c.wrote.1 += 1;
                        let g = |x: u32| r.refs.get(x as usize).map_or(u32::MAX, |&y| u32::from(y));
                        c.tris.push([p[0].wrapping_sub(t as u32), g(p[1]), g(p[2]), g(p[3])]);
                    } else {
                        c.missing += 1;
                    }
                } else {
                    c.stray += u64::from(wp);
                }
            }
        }
        c
    };
    let mut bad: Vec<String> = Vec::new();
    // SAFETY: see `Bench`.
    unsafe {
        // LARP_RD_FILL: "zero" (inputs zero but the dumps), a seed number (`Bench::fill`, with
        // LARP_OCC_MAGIC markers from MAGIC_FROM on), default the pattern of seed 0.
        let fill = env("LARP_RD_FILL");
        let mut b = Bench::new(&host, fill.is_none());
        match fill.as_deref() {
            None | Some("zero") => {}
            Some(s) => b.fill(s.parse().expect("LARP_RD_FILL seed")),
        }
        b.ud_set = ud.clone();
        b.root_at = vec![(view, BLOB_AT)];
        b.overlay(BLOB_AT, &blob);
        // LARP_RD_POKE = "<list dword>@<byte offset>=<value>[;..]": a load the program makes past
        // the 16 MB input (a6a6's instance total: table root 0 entry 86 at byte
        // (ud13 & 0x7ffffff) * 4 = ~41 MB; the translation clamps a wrapped offset, so the input
        // cannot be reached by a base) reads 0 and draws nothing. That list dword gets a heap
        // slot of its own: a raw view of an upload buffer holding the value at that byte. "<value>"
        // may be "all" (groups << s, in bits 15..31 as the program reads it: `>> 15`) or "cut"
        // (5 less: the last group partial, the clamp exercised).
        const POKE_SLOT: u32 = 999_900;
        // (list dword, list word, the buffer)
        let mut pokes: Vec<(u32, u32, ID3D12Resource)> = Vec::new();
        for (pi, p) in env("LARP_RD_POKE").unwrap_or_default().split(';').filter(|x| !x.is_empty()).enumerate() {
            let (at, v) = p.split_once('=').expect("dword@offset=value");
            let (d, off) = at.split_once('@').expect("dword@offset");
            let (d, off): (u32, u64) = (d.parse().expect("list dword"), off.parse().expect("byte offset"));
            let total = u64::from(n * copies) << shift;
            let v: u32 = match v {
                "all" => (total.min(0x1ffff) << 15) as u32,
                "cut" => (total.saturating_sub(5).min(0x1ffff) << 15) as u32,
                x => x.parse().expect("value"),
            };
            let size = (off + 16).next_multiple_of(1 << 16);
            let up = buffer(&b.device, size, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, false).unwrap();
            let mut q = std::ptr::null_mut();
            up.Map(0, None, Some(&mut q)).unwrap();
            std::ptr::write_bytes(q.cast::<u8>(), 0, size as usize);
            q.cast::<u8>().add(off as usize).cast::<u32>().write_unaligned(v);
            up.Unmap(0, None);
            let slot = POKE_SLOT + pi as u32;
            // The translation reads a heap-slot list word's base from the shifts view (t253, the
            // input at byte 0) at byte 4 x slot: 0 there, so the program's byte offset is the one
            // it computes (t3 read the pattern there, every group's instance end was garbage and
            // every group came out dead: one culled primitive, no vertex).
            b.overlay(u64::from(slot) * 4, &0u32.to_le_bytes());
            let step = b.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            let cpu = b.heap.GetCPUDescriptorHandleForHeapStart();
            let raw = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_SRV { FirstElement: 0, NumElements: (size / 4) as u32, StructureByteStride: 0, Flags: D3D12_BUFFER_SRV_FLAG_RAW },
                },
            };
            b.device.CreateShaderResourceView(&up, Some(&raw), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + slot as usize * step });
            println!("poke: list dword {d} = heap slot {slot}: a {size}-byte view with {v:#x} (>> 15 = {}) at byte {off}", v >> 15);
            pokes.push((d, slot, up));
        }
        let mut words = Vec::with_capacity(256 * 4);
        for i in 0..256u32 {
            let w = if i == list {
                0x8000_0000 | (REC_AT >> 4) as u32
            } else if let Some(p) = pokes.iter().find(|p| p.0 == i) {
                p.1
            } else {
                0x8000_0000 | ((2 << 20) + 4096 * i) >> 4
            };
            words.extend_from_slice(&w.to_le_bytes());
        }
        b.overlay(0, &words);
        let kit = GraphicsKit::new(&b, size, (n * copies).max(ns * copies).max(split_groups), TAP_SLOT);
        // (name, form: 0 own 128/128, 1 own 64/64, 2 split, 3 split-loop, 4 split with j dropped,
        // fed records, claimed records, mesh groups the canon reads)
        let forms: [(&str, u8, &TitleMeshlets, &TitleMeshlets, u32); 9] = [
            ("A off, title records", 0, &title, &title, n * copies),
            ("B off, split records", 0, &split, &split, ns * copies),
            ("C 64/64, split records (route 1)", 1, &split, &split, ns * copies),
            ("P 64/64, split records, one index planted wrong", 1, &planted, &split, ns * copies),
            ("S split form: AS-K + 64-thread program, padded records (route 1)", 2, &padded, &padded, split_groups),
            ("L split-loop form: S + MESH_LOOP 2 x 32 (routes 1+2)", 3, &padded, &padded, split_groups),
            ("Q split form, translation planted (sub-group j dropped)", 4, &padded, &padded, split_groups),
            // RECOMPILE-REVIEW-1 (LARP_MESH_REPACK_K1): the 64/64 declaration on the title's records
            // as they are, the title's groups. Exact where every record is within 64/64 (the game
            // takes it only then); where a record is over 64 it is the must-fail twin (judged below)
            ("K 64/64 on the title records (LARP_MESH_REPACK_K1)", 1, &title, &title, n * copies),
            // RECOMPILE-REVIEW-1 order control: C again, timed last (after the amplification forms):
            // where C and K are the same work (split == title), C2 tells whether K's time is the
            // form's or its place in the run. Not judged for geometry.
            ("2 C again, timed last (order control)", 1, &split, &split, ns * copies),
        ];
        let mut got: Vec<(Canon, Drawn, f64)> = Vec::new();
        for (name, form, fed, claimed, groups) in forms {
            let bytes = write_title(fed);
            b.overlay(REC_AT, &bytes);
            let j = match form {
                0 | 1 => made(form == 1, groups, &name[..1]),
                _ if loop_only => loop_job(form == 4, n * copies),
                _ => split_job(form == 3, form == 4, n * copies),
            };
            let first = kit.draw(&b, &j, 0);
            let again = kit.draw(&b, &j, 0);
            if first.tap != again.tap {
                bad.push(format!("{name}: the tap differs between two draws (a race): not comparable"));
            }
            let mut us: Vec<f64> = (0..rounds.max(1)).map(|_| kit.draw(&b, &j, reps.max(1)).us.unwrap()).collect();
            us.sort_by(f64::total_cmp);
            let med = us[us.len() / 2];
            let c = canon(&first.tap, claimed, groups);
            println!(
                "{name}: groups {groups}, lanes wrote {} vertices / {} primitives, {} (instance, global vertex) pairs, {} triangles, nonzero values {}, past-count writes {}, vertices written twice differently {}, lanes that wrote nothing {}; stats (lanes, prims, clip in, clip out, pixels) {:?}; card {med:.2} us a call (min {:.2}, {} rounds x {reps})",
                c.wrote.0, c.wrote.1, c.verts.len(), c.tris.len(), c.values, c.stray, c.clash, c.missing, first.stats, us[0], us.len()
            );
            got.push((c, first, med));
        }
        // The verdict: the GEOMETRY each form draws, independent of how lanes and groups map to
        // records (it holds for instance-packed groups and any record selection): in group order,
        // each written primitive as the three output-hashes of the vertices its local indices name
        // in its own group, zero-area ones (three equal vertices) left out. Equal in order = the
        // same triangles with the same vertex outputs, in the same order.
        struct Geo {
            tris: Vec<[u64; 3]>,
            /// primitives naming a vertex its group did not write
            dangling: u64,
            /// primitives written (any), degenerate left out
            degenerate: u64,
            /// primitives whose three indices are one vertex: they cannot cover a pixel whatever
            /// the vertex holds (a dead group's culled primitive, indices 0, 0, 0, IR fe66
            /// %15858-%15874); counted apart, not judged (a split form adds one per dead sub-group)
            collapsed: u64,
        }
        let geometry = |tap: &[u32], groups: u32| -> Geo {
            let mut g = Geo { tris: Vec::new(), dangling: 0, degenerate: 0, collapsed: 0 };
            let hv = |at: usize| -> Option<u64> {
                let v = &tap[at..at + 60];
                if v.iter().all(|&x| x == SENTINEL) {
                    return None;
                }
                let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                for &x in v {
                    h = (h ^ u64::from(x)).wrapping_mul(0x100_0000_01b3);
                }
                Some(h)
            };
            for grp in 0..groups as usize {
                for t in 0..128usize {
                    let at = (grp * 128 + t) * 64;
                    let p = &tap[at + 60..at + 64];
                    if p.iter().all(|&x| x == SENTINEL) {
                        continue;
                    }
                    if p[1] == p[2] && p[2] == p[3] {
                        g.collapsed += 1;
                        continue;
                    }
                    let c = [p[1], p[2], p[3]].map(|i| if i < 128 { hv((grp * 128 + i as usize) * 64) } else { None });
                    match c {
                        [Some(x), Some(y), Some(z)] => {
                            if x == y && y == z {
                                g.degenerate += 1;
                            } else {
                                g.tris.push([x, y, z]);
                            }
                        }
                        _ => g.dangling += 1,
                    }
                }
            }
            g
        };
        let geos: Vec<Geo> = got.iter().zip(&forms).map(|((_, d, _), f)| geometry(&d.tap, f.4)).collect();
        let a = &got[0].0;
        let ga = &geos[0];
        println!("A geometry: {} covering triangles, {} zero-area, {} naming an unwritten vertex, {} with one index three times", ga.tris.len(), ga.degenerate, ga.dangling, ga.collapsed);
        if ga.tris.is_empty() || a.values == 0 {
            bad.push(format!("A drew {} covering triangles ({} nonzero output values): NOT EXERCISED", ga.tris.len(), a.values));
        }
        if a.clash != 0 {
            println!("A: {} (instance, vertex) pairs written twice differently (record canon; informative: instance-packed groups break its assumption)", a.clash);
        }
        let want_v = u64::from(copies) * title.records.iter().map(|r| r.refs.len() as u64).sum::<u64>();
        if a.wrote.0 != want_v || a.missing != 0 || a.stray != 0 {
            println!("A (record canon, informative): {} vertex lanes wrote, one record a group says {want_v}; {} missing, {} past the counts: groups are not one record each here", a.wrote.0, a.missing, a.stray);
        }
        let first_diff = |x: &Geo| ga.tris.iter().zip(&x.tris).position(|(p, q)| p != q).unwrap_or(ga.tris.len().min(x.tris.len()));
        // C (the 64/64 declaration on cut records) is a probe of the record cut: the shift form
        // cuts no record, so for it C is informative only (printed, not judged)
        let judged: &[(usize, &str)] = if raw || loop_only {
            &[(4, "S"), (5, "L")]
        } else if shift_d > 0 {
            &[(1, "B"), (4, "S"), (5, "L")]
        } else {
            &[(1, "B"), (2, "C"), (4, "S"), (5, "L")]
        };
        if raw {
            println!("LARP_RD_RECORDS=-: B, C and P run on a stand-in record and are not judged");
        }
        if let Some((name, set)) = &switches {
            // the switched and planted forms must differ from off in the code, or there is no event
            let tr = |bits: u32| {
                let _o = Override::set(set.0, set.1, set.2);
                let _s = SpecOverride::set(bits);
                let _r = (RepackOverride::set(REPACK_OFF), MeshOverride::set(MESH_OFF));
                translate_as_launched(&mesh).expect("translates").dxil
            };
            let (on, pl) = (tr(set.3), tr(set.3 | super::xcost::SPEC_PLANT));
            println!("LARP_RD_FORM=switches {name}: S = L = the switched form, Q its plant; mesh code changed by the set {}, plant differs from the set {}", on != code(false), pl != on);
            if on == code(false) {
                println!("{name}: the set does not change this mesh program: NO EVENT (not a pass)");
            }
            if pl == on {
                bad.push(format!("{name}: the plant leaves the mesh code as the set makes it: must-fail NOT SHOWN"));
            }
        } else if loop_only {
            println!("LARP_RD_FORM=loop: S = L = the loop-only form (route 2 alone), Q its plant; B, C and P (record cuts) are not this form and are not judged");
        }
        for &(k, name) in judged {
            let gx = &geos[k];
            let same = gx.tris == ga.tris;
            println!("{name} vs A: GEOMETRY {} ({} vs {} covering triangles, first difference at {}; zero-area {} vs {}, dangling {} vs {}, one-index {} vs {}); record canon: vertex map {}, clashes {}; card {:.2} vs {:.2} us = {:.3}x",
                if same { "EQUAL" } else { "DIFFERS" }, gx.tris.len(), ga.tris.len(), first_diff(gx), gx.degenerate, ga.degenerate, gx.dangling, ga.dangling, gx.collapsed, ga.collapsed,
                if got[k].0.verts == a.verts { "equal" } else { "differs" }, got[k].0.clash, got[k].2, got[0].2, got[0].2 / got[k].2);
            let exact = same && gx.dangling == ga.dangling;
            if forced_d.is_some() && shift > 0 && (name == "S" || name == "L") {
                if exact {
                    bad.push(format!("{name}: the forced form came out exact: the must-fail twin cannot fail here"));
                } else {
                    println!("{name}: must-fail twin CAUGHT (the forced form differs)");
                }
            } else if !exact {
                bad.push(format!("{name}: geometry not exact on the title's data"));
            }
            let pix = got[0].1.pictures.iter().zip(&got[k].1.pictures).map(|(p, q)| p.iter().zip(q).filter(|(u, v)| u != v).count()).sum::<usize>();
            println!("{name} vs A: target bytes differing {pix} (pixels ran: A {}, {name} {})", got[0].1.stats[4], got[k].1.stats[4]);
        }
        let plants: &[(usize, &str)] = if raw || loop_only { &[(6, "Q (split translation planted: j dropped)")] } else { &[(3, "P (planted run index)"), (6, "Q (split translation planted: j dropped)")] };
        for &(k, name) in plants {
            // RECOMPILE-REVIEW-1: Q drops sub-group j of a cut record; where the cut is K = 1 (every
            // title record is one run: ns == n, e.g. df4b 250075db00, 1 record 19/18) there is no
            // sub-group to drop, so Q is not applicable there (said, not counted as caught).
            if k == 6 && ns == n {
                println!("{name} vs A: NOT APPLICABLE (the cut is K = 1: {ns} runs for {n} records, no sub-group to drop)");
                continue;
            }
            let caught = geos[k].tris != ga.tris;
            println!("{name} vs A: {} (geometry {}, first difference at {})", if caught { "CAUGHT" } else { "NOT CAUGHT" }, if caught { "differs" } else { "equal" }, first_diff(&geos[k]));
            if !caught {
                bad.push(format!("{name} was not caught: the comparison cannot fail"));
            }
        }
        // RECOMPILE-REVIEW-1 (LARP_MESH_REPACK_K1): K = the 64/64 declaration on the title's own
        // records and groups. Every record within 64/64 (the only buffers the game gives it): K
        // must EQUAL A. A record over 64: the twin the game never runs, K must DIFFER (CAUGHT), or
        // the comparison could not tell the declaration's cut. Not judged for the shift form
        // (instance-packed groups: a record within 64/64 does not bound the group) nor for raw /
        // loop-only runs (stand-in records).
        if !(raw || loop_only || shift_d > 0 || switches.is_some()) {
            let fit = title.records.iter().all(|r| r.refs.len() <= REPACK_MAX as usize && r.prims.len() <= REPACK_MAX as usize);
            let gk = &geos[7];
            let same = gk.tris == ga.tris && gk.dangling == ga.dangling;
            println!(
                "K vs A (LARP_MESH_REPACK_K1, records {} 64/64): GEOMETRY {} ({} vs {} covering triangles, first difference at {}); card {:.2} vs {:.2} us = {:.3}x; B -> C (same records, same groups) {:.2} -> {:.2} us = {:.3}x",
                if fit { "within" } else { "over" },
                if same { "EQUAL" } else { "DIFFERS" },
                gk.tris.len(), ga.tris.len(), first_diff(gk), got[7].2, got[0].2, got[0].2 / got[7].2, got[1].2, got[2].2, got[1].2 / got[2].2
            );
            match (fit, same) {
                (true, false) => bad.push("K: the 64/64 declaration on records within 64/64 is not exact".to_string()),
                (false, true) => bad.push("K: the 64/64 declaration on a record over 64 came out equal: the must-fail twin cannot fail here".to_string()),
                (false, false) => println!("K: must-fail twin CAUGHT (a record over 64: the 64/64 declaration differs)"),
                (true, true) => {}
            }
        }
        println!(
            "ORDER CONTROL card us a call: C (3rd) {:.2} | K (8th) {:.2} | C again (9th) {:.2}: C again / C = {:.3}",
            got[2].2, got[7].2, got[8].2, got[8].2 / got[2].2
        );
        println!("TIMING card us a call: A {:.2} | C(probe 64/64 on split records) {:.2} | S split {:.2} ({:.3}x) | L split-loop {:.2} ({:.3}x)",
            got[0].2, got[2].2, got[4].2, got[0].2 / got[4].2, got[5].2, got[0].2 / got[5].2);
    }
    super::xcost::TAP.set(tap_before);
    assert!(bad.is_empty(), "{bad:#?}");
}
