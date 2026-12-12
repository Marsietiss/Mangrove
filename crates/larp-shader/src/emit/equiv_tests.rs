//! A native replacement against the translation it replaces, on the device: both run
//! with the translation's interface (one root signature, `Host::compute_pipeline`), on
//! one set of synthetic views made from a list of the program's table entries, and
//! every byte of every view the program writes is compared, except the texels where
//! runs of the translation itself differ (its own races, counted and printed). A planted replacement (one
//! constant changed) must differ: the positive control that the comparison sees the
//! outputs. The program's container and the files are the title's and ours, outside
//! the tree, so the test is ignored and named by the environment:
//!
//! - `LARP_EQUIV_CONTAINER`: the console container (`<hash>.compute.cdxil`);
//! - `LARP_EQUIV_VIEWS`: its table entries, a line each: `<user-data dword> <byte in the
//!   table> <kind as dxc -dumpbin prints the handle>` (from the translation's
//!   disassembly; every heap handle of the program traces to one);
//! - `LARP_EQUIV_REPLACEMENT`: the replacement's container (compiled as the build does);
//! - `LARP_EQUIV_PLANTED`: a replacement that must give other bytes;
//! - `LARP_EQUIV_PREPASS`, `LARP_EQUIV_PLANTED_PREPASS`: a constant-bank native's prepass (DC-NATIVE-3;
//!   run before every dispatch of the replacement) and its must-fail form; `LARP_EQUIV_KONST_DWORD`
//!   (default 6) the user-data dword of the constants' slot;
//! - `LARP_EQUIV_REPS` (default 64): dispatches per timed batch (5 batches; 256 for DC-NATIVE-3);
//! - `LARP_EQUIV_GROUPS` (default 16): groups dispatched;
//! - `LARP_EQUIV_RUNS` (default 4): runs of the translation that find its own races;
//! - `LARP_EQUIV_ULP` (default 0): last places a float may differ by (counted; see the test);
//! - `LARP_EQUIV_FILL` (default `1`): the float views' range ([`fill_range`]);
//! - `LARP_EQUIV_TIME_ONLY`: the translation's time alone (choosing inputs for timing);
//! - `LARP_EQUIV_DUMP`: also write the translation's container there (the form a launch
//!   makes, with the heap's null slot and title limit set; `larp translate` sets neither),
//!   which is what a replacement is written from (`equiv_dump_translation` does only that).
//!
//! `cargo test -p larp-shader --lib equiv -- --ignored --nocapture`.

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::HostShader;
use super::host::Host;
use crate::native::RootType;

/// The view heap's size and title limit the replacements are compiled for
/// (`shaders/replace/view_heap_layout.hlsli`).
const HEAP: u32 = 1_000_000;
const TITLE_LIMIT: u32 = HEAP - 1 - 1 - (1 << 17) - (1 << 18);
/// The first heap slot of the entries' views; slot 0 is a raw view of zeros.
const FIRST: u32 = 16;
/// Where each table's list starts in `t252`, in dwords.
const LIST: [u32; 2] = [0, 512];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Raw,
    Typed,
    Tex1,
    Tex2,
    Tex2U,
    Tex2Arr,
    Tex3,
    Tex3U,
    Rw2,
    Rw3,
}

impl Kind {
    fn parse(s: &str) -> Option<Kind> {
        Some(match s {
            "ByteAddressBuffer" => Kind::Raw,
            "TypedBuffer<4xF32>" => Kind::Typed,
            "Texture1D<4xF32>" => Kind::Tex1,
            "Texture2D<4xF32>" => Kind::Tex2,
            "Texture2D<4xU32>" => Kind::Tex2U,
            "Texture2DArray<4xF32>" => Kind::Tex2Arr,
            "Texture3D<4xF32>" => Kind::Tex3,
            "Texture3D<4xU32>" => Kind::Tex3U,
            "RWTexture2D<4xF32>" => Kind::Rw2,
            "RWTexture3D<4xF32>" => Kind::Rw3,
            _ => return None,
        })
    }
    fn written(self) -> bool {
        matches!(self, Kind::Rw2 | Kind::Rw3)
    }
    fn format(self) -> DXGI_FORMAT {
        match self {
            Kind::Tex2U | Kind::Tex3U => DXGI_FORMAT_R32G32B32A32_UINT,
            _ => DXGI_FORMAT_R32G32B32A32_FLOAT,
        }
    }
    /// Width, height, depth or layers.
    fn size(self) -> (u32, u32, u32) {
        match self {
            Kind::Tex1 => (64, 1, 1),
            Kind::Tex2 | Kind::Tex2U | Kind::Rw2 => (64, 32, 1),
            Kind::Tex2Arr => (32, 32, 4),
            Kind::Tex3 | Kind::Tex3U => (16, 16, 16),
            Kind::Rw3 => (32, 16, 72),
            Kind::Raw | Kind::Typed => (4096, 1, 1),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    table: usize,
    byte: u32,
    kind: Kind,
    /// Byte places of a raw view held at 0 (`zero=<byte>,...` on its line; at most 4).
    zero: [u32; 4],
}

fn entries(text: &str) -> Vec<Entry> {
    let mut v = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let f: Vec<&str> = line.split_whitespace().collect();
        let (ud, byte, kind, zeros) = match f[..] {
            [ud, byte, kind] => (ud, byte, kind, ""),
            [ud, byte, kind, z] => (ud, byte, kind, z.strip_prefix("zero=").unwrap_or_else(|| panic!("bad field {z:?}"))),
            _ => panic!("bad line {line:?}"),
        };
        let mut zero = [u32::MAX; 4];
        for (k, b) in zeros.split(',').filter(|b| !b.is_empty()).enumerate() {
            zero[k] = b.parse().expect("zero byte");
        }
        let table = match ud {
            "4" => 0,
            "5" => 1,
            other => panic!("user-data dword {other}: tables 4 and 5 only"),
        };
        let kind = Kind::parse(kind).unwrap_or_else(|| panic!("kind {kind:?}"));
        v.push(Entry { table, byte: byte.parse().expect("byte"), kind, zero });
    }
    v
}

/// The synthetic dwords of entry `e`, element `i`: floats in [0, 1) for float views,
/// small integers for integer ones, 0 at a raw view's `zero` places, and for the tile
/// list (table 1 +32) a tile word a group (x and y in the low two bytes of a normal float),
/// so no two groups write one texel; groups whose tile is off the targets compute and
/// store nothing that lands.
fn word(e: &Entry, n: usize, i: usize) -> u32 {
    let mut x = (n as u32).wrapping_mul(0x9E37_79B9) ^ (i as u32).wrapping_mul(0x85EB_CA6B) ^ 0x2545_F491;
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    match e.kind {
        Kind::Typed if e.table == 1 && e.byte == 32 => {
            // Element k (its .x, dword 4k) is tile (2k mod 256, 2 (2k div 256)): no two
            // tiles side by side, so the targets of a third of the resolution (cells of
            // 3 x 3 pixels) never take one cell from two groups.
            let k = i as u32 / 4;
            0x3F80_0000 | ((2 * k >> 8) * 2 & 0xFF) << 8 | (2 * k & 0xFF)
        }
        Kind::Raw if e.zero.contains(&(4 * i as u32)) => 0,
        Kind::Tex2U | Kind::Tex3U => x & 0xFF,
        _ => {
            let (scale, signed) = fill_range();
            let u = f32::from_bits(0x3F80_0000 | x >> 9) - 1.0;
            ((if signed { 2.0 * u - 1.0 } else { u }) * scale).to_bits()
        }
    }
}

/// `LARP_EQUIV_FILL`: the float views' values, `[s]<scale>` (default `1`: [0, 1); `s2`:
/// [-2, 2)). Equivalence holds on any; timing depends on how far the inputs take the
/// program's loops.
fn fill_range() -> (f32, bool) {
    static F: std::sync::OnceLock<(f32, bool)> = std::sync::OnceLock::new();
    *F.get_or_init(|| {
        let v = env("LARP_EQUIV_FILL").unwrap_or_default();
        let (signed, rest) = v.strip_prefix('s').map_or((false, v.as_str()), |r| (true, r));
        (rest.parse().unwrap_or(1.0), signed)
    })
}

struct Run {
    /// Each written view's bytes, by entry.
    outputs: Vec<(usize, Vec<u8>)>,
    /// Microseconds a dispatch, over `reps` dispatches between two timestamps.
    us: f64,
}

fn run(host: &Host, shader: &HostShader, list: &[Entry], groups: u32, reps: u32) -> Result<Run, String> {
    run_with(host, shader, None, list, groups, reps)
}

/// DC-NATIVE-3: a constant-bank native's dispatch-uniform values, `KONST_BYTES` at most, written by its
/// one-thread prepass through a raw view in `KONST_UAV` and read by the program through a constant view
/// of the same bytes in `KONST_CBV`; the user-data dword `konst_dword()` names the slot each reads
/// (larp-gpu native.rs `konst_region`, draw.rs `native_konst_record`: the game's order).
const KONST_BYTES: u32 = 4096;
const KONST_UAV: u32 = 8;
const KONST_CBV: u32 = 9;

/// `LARP_EQUIV_KONST_DWORD` (default 6): the user-data dword of the constants' slot.
fn konst_dword() -> usize {
    env("LARP_EQUIV_KONST_DWORD").map_or(6, |d| d.parse().expect("konst dword"))
}

/// [`run`], with a prepass (compiled with the program's root signature) dispatched as one group before
/// every dispatch of the program, as the game does: prepass writes the region, a transition makes it
/// constant-buffer readable, the program reads it, a transition returns it.
fn run_with(host: &Host, shader: &HostShader, prepass: Option<&[u8]>, list: &[Entry], groups: u32, reps: u32) -> Result<Run, String> {
    let (root, pso) = host.compute_pipeline(shader)?;
    let pre = prepass.map(|d| host.compute_pipeline_with(&root, d)).transpose()?;
    let device = &host.device;
    let e = |e: windows::core::Error| e.to_string();
    // SAFETY: D3D12 calls on live objects with valid descriptions; every resource outlives
    // the list's execution, which is waited for.
    unsafe {
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
            .map_err(e)?;
        let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).map_err(e)?;
        let cl: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None).map_err(e)?;
        let heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: HEAP,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .map_err(e)?;
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let cpu = heap.GetCPUDescriptorHandleForHeapStart();
        let at = |slot: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + slot as usize * step };
        let mut keep: Vec<ID3D12Resource> = Vec::new();
        let raw_srv = |n: u32| D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV { FirstElement: 0, NumElements: n, StructureByteStride: 0, Flags: D3D12_BUFFER_SRV_FLAG_RAW },
            },
        };
        // Slot 0, the null slot and the heap view: raw views of zeros.
        let zeros = buffer(device, 1 << 23, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON, false);
        for slot in [0, HEAP - 1, TITLE_LIMIT + 1] {
            device.CreateShaderResourceView(&zeros, Some(&raw_srv(1 << 21)), at(slot));
        }
        // The entries' views.
        let mut list_words = vec![0u32; 1024];
        let mut written: Vec<(usize, ID3D12Resource)> = Vec::new();
        for (n, en) in list.iter().enumerate() {
            let slot = FIRST + n as u32;
            list_words[(LIST[en.table] + en.byte / 32) as usize] = slot;
            let (w, h, d) = en.kind.size();
            let texels = (w * h * d) as usize;
            let data: Vec<u32> = (0..texels * 4).map(|i| word(en, n, i)).collect();
            match en.kind {
                Kind::Raw => {
                    let r = upload(device, &data);
                    device.CreateShaderResourceView(&r, Some(&raw_srv(data.len() as u32)), at(slot));
                    keep.push(r);
                }
                Kind::Typed => {
                    let r = upload(device, &data);
                    let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                        Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                        ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                            Buffer: D3D12_BUFFER_SRV { FirstElement: 0, NumElements: texels as u32, StructureByteStride: 0, Flags: D3D12_BUFFER_SRV_FLAG_NONE },
                        },
                    };
                    device.CreateShaderResourceView(&r, Some(&desc), at(slot));
                    keep.push(r);
                }
                _ => {
                    let tex = texture(device, en.kind)?;
                    fill(device, &cl, &tex, en.kind, &data, &mut keep)?;
                    if en.kind.written() {
                        let dim = if en.kind == Kind::Rw2 { D3D12_UAV_DIMENSION_TEXTURE2D } else { D3D12_UAV_DIMENSION_TEXTURE3D };
                        let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                            Format: en.kind.format(),
                            ViewDimension: dim,
                            Anonymous: if en.kind == Kind::Rw2 {
                                D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } }
                            } else {
                                D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture3D: D3D12_TEX3D_UAV { MipSlice: 0, FirstWSlice: 0, WSize: d } }
                            },
                        };
                        device.CreateUnorderedAccessView(&tex, None, Some(&desc), at(slot));
                        written.push((n, tex.clone()));
                    } else {
                        let mut desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                            Format: en.kind.format(),
                            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                            ..Default::default()
                        };
                        match en.kind {
                            Kind::Tex1 => {
                                desc.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE1D;
                                desc.Anonymous.Texture1D = D3D12_TEX1D_SRV { MipLevels: 1, ..Default::default() };
                            }
                            Kind::Tex2 | Kind::Tex2U => {
                                desc.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
                                desc.Anonymous.Texture2D = D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() };
                            }
                            Kind::Tex2Arr => {
                                desc.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2DARRAY;
                                desc.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_SRV { MipLevels: 1, ArraySize: d, ..Default::default() };
                            }
                            _ => {
                                desc.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE3D;
                                desc.Anonymous.Texture3D = D3D12_TEX3D_SRV { MipLevels: 1, ..Default::default() };
                            }
                        }
                        device.CreateShaderResourceView(&tex, Some(&desc), at(slot));
                    }
                    keep.push(tex);
                }
            }
        }
        let lists = upload(device, &list_words);
        let konst = if pre.is_some() {
            let k = buffer(device, u64::from(KONST_BYTES), D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, true);
            let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV { FirstElement: 0, NumElements: KONST_BYTES / 4, StructureByteStride: 0, CounterOffsetInBytes: 0, Flags: D3D12_BUFFER_UAV_FLAG_RAW },
                },
            };
            device.CreateUnorderedAccessView(&k, None, Some(&uav), at(KONST_UAV));
            device.CreateConstantBufferView(
                Some(&D3D12_CONSTANT_BUFFER_VIEW_DESC { BufferLocation: k.GetGPUVirtualAddress(), SizeInBytes: KONST_BYTES }),
                at(KONST_CBV),
            );
            Some(k)
        } else {
            None
        };
        // Root parameters: user data, then the root views in register order.
        cl.SetDescriptorHeaps(&[Some(heap.clone())]);
        cl.SetComputeRootSignature(&root);
        cl.SetPipelineState(&pso);
        let mut views: Vec<(u8, u8)> = shader
            .root_cbvs
            .iter()
            .map(|&r| (r, 0))
            .chain(shader.root_srvs.iter().map(|&r| (r, 1)))
            .chain(shader.root_uavs.iter().map(|&r| (r, 2)))
            .collect();
        views.sort_unstable();
        views.dedup();
        for (k, &(reg, kind)) in views.iter().enumerate() {
            let param = 1 + k as u32;
            match (reg, kind) {
                (super::shader::SLOT_TABLES, 1) => cl.SetComputeRootShaderResourceView(param, lists.GetGPUVirtualAddress()),
                (_, 0) => cl.SetComputeRootConstantBufferView(param, zeros.GetGPUVirtualAddress()),
                (_, 1) => cl.SetComputeRootShaderResourceView(param, zeros.GetGPUVirtualAddress()),
                _ => return Err(format!("a root UAV u{reg}: not made here")),
            }
        }
        let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
        for u in &shader.user_data {
            ud[u.index as usize] = match u.root {
                RootType::Table if u.slot <= 1 => LIST[u.slot as usize] * 32,
                RootType::Other(super::shader::USER_GROUP_BASE) => 0,
                other => return Err(format!("user data {other:?} not made here")),
            };
        }
        cl.SetComputeRoot32BitConstants(0, ud.len() as u32, ud.as_ptr().cast(), 0);
        if pre.is_some() {
            let k = konst_dword();
            if k >= ud.len() || shader.user_data.iter().any(|u| u.index as usize == k) {
                return Err(format!("user-data dword {k} is not free in this program's {} dwords", ud.len()));
            }
        }
        let stamps: ID3D12QueryHeap = {
            let mut q: Option<ID3D12QueryHeap> = None;
            device
                .CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 }, &mut q)
                .map_err(e)?;
            q.ok_or("query heap")?
        };
        let stamp_back = buffer(device, 16, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false);
        cl.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
        for k in 0..reps.max(1) {
            if k > 0 {
                cl.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER { pResource: std::mem::ManuallyDrop::new(None) }),
                    },
                }]);
            }
            if let (Some(pre), Some(k)) = (&pre, &konst) {
                let at_k = konst_dword() as u32;
                cl.SetComputeRoot32BitConstant(0, KONST_UAV, at_k);
                cl.SetPipelineState(pre);
                cl.Dispatch(1, 1, 1);
                cl.ResourceBarrier(&[transition(k, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER)]);
                cl.SetComputeRoot32BitConstant(0, KONST_CBV, at_k);
                cl.SetPipelineState(&pso);
                cl.Dispatch(groups, 1, 1);
                cl.ResourceBarrier(&[transition(k, D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
            } else {
                cl.Dispatch(groups, 1, 1);
            }
        }
        cl.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
        cl.ResolveQueryData(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &stamp_back, 0);
        // Read the written views back.
        let mut backs = Vec::new();
        for (n, tex) in &written {
            cl.ResourceBarrier(&[transition(tex, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            let (fp, rows, row, total) = footprint(device, tex);
            let back = buffer(device, total, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false);
            let dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&back),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: fp },
            };
            let src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(tex),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            cl.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            backs.push((*n, back, fp, rows, row));
        }
        cl.Close().map_err(e)?;
        queue.ExecuteCommandLists(&[Some(windows::core::Interface::cast(&cl).map_err(e)?)]);
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(e)?;
        queue.Signal(&fence, 1).map_err(e)?;
        while fence.GetCompletedValue() < 1 {
            if device.GetDeviceRemovedReason().is_err() {
                return Err(format!("device removed: {:?}", device.GetDeviceRemovedReason()));
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let us = {
            let mut p = std::ptr::null_mut();
            stamp_back.Map(0, None, Some(&mut p)).map_err(e)?;
            let t = std::slice::from_raw_parts(p.cast::<u64>(), 2);
            let ticks = t[1].saturating_sub(t[0]);
            stamp_back.Unmap(0, None);
            let hz = queue.GetTimestampFrequency().map_err(e)?;
            ticks as f64 * 1e6 / hz as f64 / f64::from(reps.max(1))
        };
        let mut outputs = Vec::new();
        for (n, back, fp, rows, row) in backs {
            let mut p = std::ptr::null_mut();
            back.Map(0, None, Some(&mut p)).map_err(e)?;
            let depth = fp.Footprint.Depth as usize;
            let pitch = fp.Footprint.RowPitch as usize;
            let mut bytes = Vec::with_capacity(depth * rows as usize * row as usize);
            for z in 0..depth {
                for y in 0..rows as usize {
                    let at = p.cast::<u8>().add(fp.Offset as usize + (z * rows as usize + y) * pitch);
                    bytes.extend_from_slice(std::slice::from_raw_parts(at, row as usize));
                }
            }
            back.Unmap(0, None);
            outputs.push((n, bytes));
        }
        drop(keep);
        drop(konst);
        Ok(Run { outputs, us })
    }
}

fn buffer(device: &ID3D12Device, bytes: u64, heap: D3D12_HEAP_TYPE, state: D3D12_RESOURCE_STATES, uav: bool) -> ID3D12Resource {
    let props = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: if uav { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE },
        ..Default::default()
    };
    let mut r: Option<ID3D12Resource> = None;
    // SAFETY: valid descriptions and out pointer.
    unsafe { device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut r) }
        .expect("CreateCommittedResource");
    r.expect("resource")
}

fn upload(device: &ID3D12Device, words: &[u32]) -> ID3D12Resource {
    let r = buffer(device, (words.len().max(1) * 4) as u64, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, false);
    // SAFETY: a mapped upload buffer of at least `words.len()` dwords.
    unsafe {
        let mut at = std::ptr::null_mut();
        r.Map(0, None, Some(&mut at)).expect("Map");
        std::ptr::copy_nonoverlapping(words.as_ptr(), at.cast::<u32>(), words.len());
        r.Unmap(0, None);
    }
    r
}

fn texture(device: &ID3D12Device, kind: Kind) -> Result<ID3D12Resource, String> {
    let (w, h, d) = kind.size();
    let dim = match kind {
        Kind::Tex1 => D3D12_RESOURCE_DIMENSION_TEXTURE1D,
        Kind::Tex3 | Kind::Tex3U | Kind::Rw3 => D3D12_RESOURCE_DIMENSION_TEXTURE3D,
        _ => D3D12_RESOURCE_DIMENSION_TEXTURE2D,
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: dim,
        Width: u64::from(w),
        Height: h,
        DepthOrArraySize: d as u16,
        MipLevels: 1,
        Format: kind.format(),
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: if kind.written() { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE },
        ..Default::default()
    };
    let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut r: Option<ID3D12Resource> = None;
    // SAFETY: valid descriptions and out pointer.
    unsafe { device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut r) }
        .map_err(|e| e.to_string())?;
    r.ok_or_else(|| "texture".to_owned())
}

/// Subresource 0's (or a 3-D texture's) placed footprint, rows, row bytes and total.
fn footprint(device: &ID3D12Device, tex: &ID3D12Resource) -> (D3D12_PLACED_SUBRESOURCE_FOOTPRINT, u32, u64, u64) {
    let mut fp = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
    let (mut rows, mut row, mut total) = (0u32, 0u64, 0u64);
    // SAFETY: out pointers to locals; one subresource.
    unsafe {
        let desc = tex.GetDesc();
        device.GetCopyableFootprints(&desc, 0, 1, 0, Some(&mut fp), Some(&mut rows), Some(&mut row), Some(&mut total));
    }
    (fp, rows, row, total)
}

/// Fills a texture (every array layer) with `data`, rows of `width` texels of 16 bytes,
/// and leaves it readable or, written by the program, in the unordered state.
fn fill(
    device: &ID3D12Device,
    cl: &ID3D12GraphicsCommandList,
    tex: &ID3D12Resource,
    kind: Kind,
    data: &[u32],
    keep: &mut Vec<ID3D12Resource>,
) -> Result<(), String> {
    let (w, _h, d) = kind.size();
    let layers = if kind == Kind::Tex2Arr { d } else { 1 };
    let depth = if layers == 1 { d } else { 1 };
    let row_texels = w as usize * 4;
    // SAFETY: the footprints are the device's for this texture; the upload buffer holds them all.
    unsafe {
        let desc = tex.GetDesc();
        let mut fps = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); layers as usize];
        let mut rows = vec![0u32; layers as usize];
        let mut rowb = vec![0u64; layers as usize];
        let mut total = 0u64;
        device.GetCopyableFootprints(
            &desc,
            0,
            layers,
            0,
            Some(fps.as_mut_ptr()),
            Some(rows.as_mut_ptr()),
            Some(rowb.as_mut_ptr()),
            Some(&mut total),
        );
        let up = buffer(device, total, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, false);
        let mut p = std::ptr::null_mut();
        up.Map(0, None, Some(&mut p)).map_err(|e| e.to_string())?;
        let mut src = 0usize;
        for (l, fp) in fps.iter().enumerate() {
            for z in 0..depth as usize {
                for y in 0..rows[l] as usize {
                    let at = p.cast::<u8>().add(fp.Offset as usize + (z * rows[l] as usize + y) * fp.Footprint.RowPitch as usize);
                    std::ptr::copy_nonoverlapping(data[src..src + row_texels].as_ptr().cast::<u8>(), at, row_texels * 4);
                    src += row_texels;
                }
            }
        }
        up.Unmap(0, None);
        for (l, fp) in fps.iter().enumerate() {
            let dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(tex),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: l as u32 },
            };
            let s = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&up),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: *fp },
            };
            cl.CopyTextureRegion(&dst, 0, 0, 0, &s, None);
        }
        let to = if kind.written() {
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS
        } else {
            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE
        };
        cl.ResourceBarrier(&[transition(tex, D3D12_RESOURCE_STATE_COPY_DEST, to)]);
        keep.push(up);
    }
    Ok(())
}

fn transition(r: &ID3D12Resource, from: D3D12_RESOURCE_STATES, to: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed pointer the barrier never releases.
                pResource: unsafe { std::mem::transmute_copy(r) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: from,
                StateAfter: to,
            }),
        },
    }
}

/// Per written view, the texels (of 16 bytes) where some runs of the translation differ
/// from the first: the program's own races (lanes and groups that store to one texel of a
/// target of a third of the resolution, last writer wins), excluded from the comparison
/// and counted.
type Unstable = Vec<Vec<bool>>;

fn unstable(runs: &[Run]) -> Unstable {
    let first = &runs[0];
    first
        .outputs
        .iter()
        .enumerate()
        .map(|(k, (_, x))| {
            (0..x.len() / 16)
                .map(|t| runs[1..].iter().any(|r| r.outputs[k].1[16 * t..16 * t + 16] != x[16 * t..16 * t + 16]))
                .collect()
        })
        .collect()
}

/// Last-place distance of two f32 bit patterns of one sign (both finite), else `None`.
fn ulps(a: u32, b: u32) -> Option<u32> {
    let finite = |x: u32| x & 0x7F80_0000 != 0x7F80_0000;
    (a >> 31 == b >> 31 && finite(a) && finite(b)).then(|| a.abs_diff(b))
}

/// What two runs' written views differ in: the texels (of 16 bytes) that differ beyond
/// `ulp` last places in any component (the report lines), and the texels that differ
/// within it (counted, with the largest distance). The translation's own racing texels
/// are left out. Every written view is R32G32B32A32_FLOAT.
struct Compared {
    beyond: Vec<String>,
    near: usize,
    near_max: u32,
}

fn differences(a: &Run, b: &Run, list: &[Entry], skip: &Unstable, ulp: u32) -> Compared {
    let mut c = Compared { beyond: Vec::new(), near: 0, near_max: 0 };
    let word = |v: &[u8], i: usize| u32::from_le_bytes(v[4 * i..4 * i + 4].try_into().unwrap());
    for (k, ((n, x), (_, y))) in a.outputs.iter().zip(&b.outputs).enumerate() {
        let mut differ = Vec::new();
        for t in 0..x.len() / 16 {
            if skip[k][t] || x[16 * t..16 * t + 16] == y[16 * t..16 * t + 16] {
                continue;
            }
            let d = (0..4).map(|j| ulps(word(x, 4 * t + j), word(y, 4 * t + j))).try_fold(0u32, |m, u| u.map(|u| m.max(u)));
            match d {
                Some(d) if d <= ulp => {
                    c.near += 1;
                    c.near_max = c.near_max.max(d);
                }
                _ => differ.push(t),
            }
        }
        if !differ.is_empty() {
            let show = |b: &[u8], t: usize| -> String { (0..4).map(|j| format!("{:08x}", word(b, 4 * t + j))).collect::<Vec<_>>().join(" ") };
            let some: Vec<String> = differ.iter().take(4).map(|&t| format!("texel {t}: {} vs {}", show(x, t), show(y, t))).collect();
            c.beyond.push(format!(
                "table {} +{} ({:?}): {} texels differ; {}",
                list[*n].table,
                list[*n].byte,
                list[*n].kind,
                differ.len(),
                some.join("; ")
            ));
        }
    }
    c
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// The program translated as a launch translates it: the heap's null slot and title
/// limit set as `larp-gpu` descriptor.rs sets them for a heap of [`HEAP`] views; written
/// to `LARP_EQUIV_DUMP` when that is set.
fn translate_as_launched(container: &str) -> HostShader {
    super::shader::set_view_heap_limit(HEAP - 1);
    super::shader::set_view_title_limit(TITLE_LIMIT);
    let translated = super::translate(&std::fs::read(container).expect("container")).expect("translate");
    if let Some(dump) = env("LARP_EQUIV_DUMP") {
        std::fs::write(&dump, &translated.dxil).expect("LARP_EQUIV_DUMP");
        eprintln!("wrote the translation to {dump}");
    }
    translated
}

#[test]
#[ignore = "a title's program, named by LARP_EQUIV_CONTAINER and LARP_EQUIV_DUMP: run by hand"]
fn equiv_dump_translation() {
    let (Some(container), Some(_)) = (env("LARP_EQUIV_CONTAINER"), env("LARP_EQUIV_DUMP")) else {
        panic!("LARP_EQUIV_CONTAINER and LARP_EQUIV_DUMP name the program and where its translation goes");
    };
    // PERF-PORT-1: `LARP_EQUIV_LAUNCH_NV=1` sets the host facts an RTX 5080 launch sets
    // (`larp-gpu` host.rs: 32-lane waves, NVIDIA, native 16-bit ops) before translating, so the
    // dump is the launch's DXIL there (the offline numbers and the switch-off byte identity).
    if env("LARP_EQUIV_LAUNCH_NV").is_some() {
        super::set_host_max_wave(32);
        super::set_host_nvidia(true);
        super::set_host_native_fp16(true);
    }
    translate_as_launched(&container);
}

#[test]
#[ignore = "a title's program and a replacement, named by LARP_EQUIV_*: run by hand on the device"]
fn equiv_replacement_writes_what_the_translation_writes() {
    let _one = super::host::GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (Some(container), Some(views), Some(replacement)) =
        (env("LARP_EQUIV_CONTAINER"), env("LARP_EQUIV_VIEWS"), env("LARP_EQUIV_REPLACEMENT"))
    else {
        panic!("LARP_EQUIV_CONTAINER, LARP_EQUIV_VIEWS and LARP_EQUIV_REPLACEMENT name the program, its views and the replacement");
    };
    let groups: u32 = env("LARP_EQUIV_GROUPS").map_or(16, |g| g.parse().expect("groups"));
    let translated = translate_as_launched(&container);
    let list = entries(&std::fs::read_to_string(&views).expect("views"));
    assert!(list.iter().any(|e| e.kind.written()), "no written view listed");
    let host = Host::new().expect("device");
    let with = |path: &str| HostShader { dxil: std::fs::read(path).expect("replacement"), ..translated.clone() };
    // DC-NATIVE-3: a constant-bank native runs its prepass first (LARP_EQUIV_PREPASS, the `prepass`
    // variant); LARP_EQUIV_PLANTED_PREPASS (NATIVE_PREPASS + NATIVE_PLANTED=1: every value's low bit
    // flipped) must then be caught with the good program, the control that the constants are read.
    let prepass: Option<Vec<u8>> = env("LARP_EQUIV_PREPASS").map(|p| std::fs::read(p).expect("prepass"));
    let pre = prepass.as_deref();
    let t = run(&host, &translated, &list, groups, 1).expect("the translation");
    // The positive control that the program ran and wrote: texels the translation
    // changed from what the views held.
    let t0 = t.outputs.iter().map(|(_, b)| b.len()).sum::<usize>();
    let changed: usize = t
        .outputs
        .iter()
        .map(|(n, b)| {
            let held: Vec<u8> = (0..b.len() / 4).flat_map(|i| word(&list[*n], *n, i).to_le_bytes()).collect();
            b.chunks(16).zip(held.chunks(16)).filter(|(x, y)| x != y).count()
        })
        .sum();
    eprintln!("the translation wrote {changed} texels of {}", t0 / 16);
    assert!(changed > 0, "the translation wrote nothing: the inputs do not reach its stores");
    if env("LARP_EQUIV_TIME_ONLY").is_some() {
        let mut a: Vec<f64> = (0..3).map(|_| run(&host, &translated, &list, groups, 8).expect("timing").us).collect();
        a.sort_by(f64::total_cmp);
        eprintln!("fill {:?}: translation {:.2} us a dispatch of {groups} groups, {changed} texels written", fill_range(), a[1]);
        return;
    }
    // The translation's own races: texels that differ between runs of the translation
    // itself are left out (and counted per view); every other byte of every written view
    // must match. A must-fail control below shows the rest is compared.
    let runs: u32 = env("LARP_EQUIV_RUNS").map_or(4, |r| r.parse().expect("runs"));
    let mut all = vec![t];
    for _ in 1..runs {
        all.push(run(&host, &translated, &list, groups, 1).expect("the translation again"));
    }
    let skip = unstable(&all);
    let t = &all[0];
    for (k, (n, b)) in t.outputs.iter().enumerate() {
        let racy = skip[k].iter().filter(|u| **u).count();
        eprintln!(
            "table {} +{} ({:?}): {} texels, {racy} differ between {runs} runs of the translation (its own races; left out)",
            list[*n].table,
            list[*n].byte,
            list[*n].kind,
            b.len() / 16
        );
    }
    let racy_total: usize = skip.iter().map(|v| v.iter().filter(|u| **u).count()).sum();
    assert!(racy_total < changed, "every written texel races: nothing stable left to compare");
    // LARP_EQUIV_ULP (default 0 = every byte): last places a float may differ by, for a
    // replacement compiled with IEEE strictness (dxc -Gis: every operation precise)
    // against a translation whose operations carry no precise mark, so the driver may
    // fuse its multiply-adds (one rounding where the replacement has two). Counted.
    let ulp: u32 = env("LARP_EQUIV_ULP").map_or(0, |u| u.parse().expect("ulp"));
    let r = run_with(&host, &with(&replacement), pre, &list, groups, 1).expect("the replacement");
    let diff = differences(t, &r, &list, &skip, ulp);
    eprintln!(
        "compared {} written views, {} bytes, {racy_total} racing texels left out; {} texels differ within {ulp} last places (largest {})",
        t.outputs.len(),
        t0,
        diff.near,
        diff.near_max
    );
    assert!(diff.beyond.is_empty(), "the replacement differs from the translation: {:#?}", diff.beyond);
    if let Some(planted) = env("LARP_EQUIV_PLANTED") {
        let p = run_with(&host, &with(&planted), pre, &list, groups, 1).expect("the planted replacement");
        let diff = differences(t, &p, &list, &skip, ulp);
        eprintln!("planted: {:?}", diff.beyond);
        assert!(!diff.beyond.is_empty(), "a planted wrong replacement was not caught: the comparison does not see the outputs");
        if pre.is_some() {
            let bad = env("LARP_EQUIV_PLANTED_PREPASS").expect("LARP_EQUIV_PLANTED_PREPASS: the must-fail prepass of a constant-bank native");
            let bad = std::fs::read(bad).expect("planted prepass");
            let p = run_with(&host, &with(&replacement), Some(&bad), &list, groups, 1).expect("the planted prepass");
            let diff = differences(t, &p, &list, &skip, ulp);
            eprintln!("planted prepass: {:?}", diff.beyond);
            assert!(!diff.beyond.is_empty(), "a planted wrong prepass was not caught: the program does not read the constants");
        }
    } else {
        panic!("LARP_EQUIV_PLANTED names the must-fail replacement: without it the comparison is not shown to see anything");
    }
    // Card time a dispatch, the two alternated (timing only: the targets read and
    // written keep changing, which both see alike).
    let reps: u32 = env("LARP_EQUIV_REPS").map_or(64, |r| r.parse().expect("reps"));
    let (mut a, mut b) = (Vec::new(), Vec::new());
    for _ in 0..5 {
        a.push(run(&host, &translated, &list, groups, reps).expect("timing").us);
        b.push(run_with(&host, &with(&replacement), pre, &list, groups, reps).expect("timing").us);
    }
    let med = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let (ta, tb) = (med(&mut a), med(&mut b));
    eprintln!(
        "card time a dispatch of {groups} groups (replacement: prepass included when set), median of 5 x {reps}: translation {ta:.2} us, replacement {tb:.2} us ({:.2}x); runs {a:.2?} / {b:.2?}",
        ta / tb
    );
}

/// GPU-RECOMPILE-1: translator switches as `LARP_EQUIV_SWITCHES` names them, a comma list
/// of `legacy`, `maxmin`, `clamp`, `f16=<form>`, `loads=<bits>` (unnamed = off), read as
/// (f16 form, legacy, loads, spec bits).
pub(super) fn switch_set(text: &str) -> (u8, bool, u32, u32) {
    super::xcost::parse_set(text, true).unwrap_or_else(|e| panic!("LARP_EQUIV_SWITCHES: {e}"))
}

/// PERF-PORT-1 item 3: `LARP_LOOP_EXIT` / `LARP_JOIN_EDGES` (ambrosia-works ca64b8f7, default
/// off) against the translation with both off, on the device, every written byte compared as
/// [`equiv_switches_write_what_the_translation_writes`] does, then both timed.
///
/// - `LARP_EQUIV_CONTAINER`, `LARP_EQUIV_VIEWS`, `LARP_EQUIV_GROUPS`, `LARP_EQUIV_RUNS`,
///   `LARP_EQUIV_ULP`, `LARP_EQUIV_REPS`: as there;
/// - `LARP_EQUIV_LOOP`: `exit`, `edges` or `both`, the switches on.
///
/// The must-fail control is each switch's planted wrong form (`emit::loop_plant`): it must
/// differ, or the comparison is not shown to reach what the switch changed. A program the
/// switches leave as it is is reported (NO EVENT) and not compared.
#[test]
#[ignore = "a title's program, named by LARP_EQUIV_*: run by hand on the device"]
fn equiv_loop_switches_write_what_the_translation_writes() {
    let _one = super::host::GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (Some(container), Some(views), Some(which)) =
        (env("LARP_EQUIV_CONTAINER"), env("LARP_EQUIV_VIEWS"), env("LARP_EQUIV_LOOP"))
    else {
        panic!("LARP_EQUIV_CONTAINER, LARP_EQUIV_VIEWS and LARP_EQUIV_LOOP name the program, its views and the switches");
    };
    let (exit, edges) = match which.as_str() {
        "exit" => (true, false),
        "edges" => (false, true),
        "both" => (true, true),
        other => panic!("LARP_EQUIV_LOOP={other}: exit, edges or both"),
    };
    let plant = if exit { super::PLANT_LOOP_EXIT } else { 0 } | if edges { super::PLANT_JOIN_EDGES } else { 0 };
    let groups: u32 = env("LARP_EQUIV_GROUPS").map_or(16, |g| g.parse().expect("groups"));
    let off = super::with_loop_switches(false, false, || translate_as_launched(&container));
    let on = super::with_loop_switches(exit, edges, || translate_as_launched(&container));
    let planted =
        super::with_loop_switches(exit, edges, || super::with_loop_plant(plant, || translate_as_launched(&container)));
    eprintln!(
        "LARP_EQUIV_LOOP={which}: {} -> {} bytes of DXIL (planted {}); on {} off",
        off.dxil.len(),
        on.dxil.len(),
        planted.dxil.len(),
        if on.dxil == off.dxil { "==" } else { "!=" }
    );
    if on.dxil == off.dxil {
        eprintln!("NO EVENT: the switches change nothing in this program (nothing compared, nothing timed)");
        return;
    }
    assert_ne!(planted.dxil, on.dxil, "nothing planted: the switches' sites were not reached");
    let list = entries(&std::fs::read_to_string(&views).expect("views"));
    assert!(list.iter().any(|e| e.kind.written()), "no written view listed");
    let host = Host::new().expect("device");
    let runs: u32 = env("LARP_EQUIV_RUNS").map_or(4, |r| r.parse().expect("runs"));
    let mut all = Vec::new();
    for _ in 0..runs.max(1) {
        all.push(run(&host, &off, &list, groups, 1).expect("the translation"));
    }
    let skip = unstable(&all);
    let t = &all[0];
    let written: usize = t.outputs.iter().map(|(_, b)| b.len() / 16).sum();
    let racy: usize = skip.iter().map(|v| v.iter().filter(|u| **u).count()).sum();
    assert!(racy < written, "every written texel races: nothing stable left to compare");
    let ulp: u32 = env("LARP_EQUIV_ULP").map_or(0, |u| u.parse().expect("ulp"));
    let r = run(&host, &on, &list, groups, 1).expect("the switched translation");
    let diff = differences(t, &r, &list, &skip, ulp);
    eprintln!(
        "compared {} written views, {written} texels, {racy} racing left out; {} texels differ beyond {ulp} last places, {} within (largest {})",
        t.outputs.len(),
        diff.beyond.len(),
        diff.near,
        diff.near_max
    );
    assert!(diff.beyond.is_empty(), "the switched translation differs from the translation: {:#?}", diff.beyond);
    let p = run(&host, &planted, &list, groups, 1).expect("the planted translation");
    let pd = differences(t, &p, &list, &skip, ulp);
    eprintln!("planted: {} texels differ", pd.beyond.len());
    assert!(
        !pd.beyond.is_empty(),
        "the planted form was not caught: what the switch changed does not reach the compared outputs with these inputs (absence of observation, not a pass)"
    );
    let reps: u32 = env("LARP_EQUIV_REPS").map_or(64, |r| r.parse().expect("reps"));
    // A correctness-only run still requires both exact agreement and a detected mutation.
    if reps == 0 {
        eprintln!("timing disabled by LARP_EQUIV_REPS=0");
        return;
    }
    let (mut a, mut b) = (Vec::new(), Vec::new());
    for _ in 0..5 {
        a.push(run(&host, &off, &list, groups, reps).expect("timing").us);
        b.push(run(&host, &on, &list, groups, reps).expect("timing").us);
    }
    let med = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let (ta, tb) = (med(&mut a), med(&mut b));
    eprintln!("card time a dispatch of {groups} groups, median of 5 x {reps}: off {ta:.2} us, {which} {tb:.2} us ({:.3}x)", ta / tb);
}

/// The program translated as a launch translates it with switches `set` on this thread.
fn translate_switched(container: &str, set: (u8, bool, u32, u32)) -> HostShader {
    let _o = super::xcost::Override::set(set.0, set.1, set.2);
    let _s = super::xcost::SpecOverride::set(set.3);
    translate_as_launched(container)
}

/// GPU-RECOMPILE-1: the translation with translator switches on against the translation
/// with every switch off, on the device, every written byte compared (as
/// [`equiv_replacement_writes_what_the_translation_writes`], whose inputs and views it
/// takes), then both timed. The switches leave the program's interface as it is, so both
/// run with one root signature.
///
/// - `LARP_EQUIV_SWITCHES`: the switches on ([`switch_set`]), e.g. `legacy,maxmin,clamp`.
///   The must-fail control is the same set with each site a pass left out made wrong
///   (`xcost::SPEC_PLANT`): it must differ, or the comparison is not shown to see the sites
///   (a set that leaves nothing out of this program is reported and not compared: no event,
///   said as such). A `probe-*` entry (tests only) leaves out every site of a pattern
///   whether proved or not: NOT exact; its run prints the differences and the time and
///   asserts nothing about equality (the upper bound of what the pattern costs).
#[test]
#[ignore = "a title's program and translator switches, named by LARP_EQUIV_*: run by hand on the device"]
fn equiv_switches_write_what_the_translation_writes() {
    let _one = super::host::GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (Some(container), Some(views), Some(switches)) =
        (env("LARP_EQUIV_CONTAINER"), env("LARP_EQUIV_VIEWS"), env("LARP_EQUIV_SWITCHES"))
    else {
        panic!("LARP_EQUIV_CONTAINER, LARP_EQUIV_VIEWS and LARP_EQUIV_SWITCHES name the program, its views and the switches");
    };
    let set = switch_set(&switches);
    let probe = set.3 & (super::xcost::SPEC_PROBE_LEGACY | super::xcost::SPEC_PROBE_MAXMIN) != 0;
    let groups: u32 = env("LARP_EQUIV_GROUPS").map_or(16, |g| g.parse().expect("groups"));
    let off = translate_switched(&container, (super::xcost::F16_BITS, false, 0, 0));
    let before = (super::xcost::counts(), super::xcost::spec_counts());
    let uni_before = super::xcost::uniform_counts();
    let (rm_before, lat_before) = (super::xcost::remat_counts(), super::xcost::latency_counts());
    let sink_before = super::xcost::sink_counts();
    let on = translate_switched(&container, set);
    let sink = super::xcost::sink_counts();
    eprintln!(
        "sink: {} candidates, {} moved to another block, {} moved down in their block; refusals since the start {:?}",
        sink.0 - sink_before.0, sink.1 - sink_before.1, sink.2 - sink_before.2, super::xcost::sink_refusals()
    );
    let after = (super::xcost::counts(), super::xcost::spec_counts());
    let uni_after = super::xcost::uniform_counts();
    let (rm, lat) = (super::xcost::remat_counts(), super::xcost::latency_counts());
    eprintln!(
        "remat: {} values read in another block, {} copies made, {} reading blocks left alone; latency: {} reads seen, {} issued above their branch, {} loop reads seen, {} next-step reads issued",
        rm.0 - rm_before.0, rm.1 - rm_before.1, rm.2 - rm_before.2,
        lat.0 - lat_before.0, lat.1 - lat_before.1, lat.2 - lat_before.2, lat.3 - lat_before.3
    );
    eprintln!("latency refusals since the start: {:?}", super::xcost::latency_refusals());
    eprintln!(
        "uniform reads {} seen / {} marked, {} branches marked, {} wave tests folded",
        uni_after.0 - uni_before.0, uni_after.1 - uni_before.1, uni_after.2 - uni_before.2, uni_after.3 - uni_before.3
    );
    eprintln!(
        "switches {switches}: legacy guards {} seen / {} left out; max/min fixes {} / {}; clamps {} / {}; {} -> {} bytes of DXIL",
        after.0.1 - before.0.1,
        after.0.2 - before.0.2,
        after.1.0 - before.1.0,
        after.1.1 - before.1.1,
        after.1.2 - before.1.2,
        after.1.3 - before.1.3,
        off.dxil.len(),
        on.dxil.len()
    );
    if on.dxil == off.dxil {
        eprintln!("NO EVENT: the switches change nothing in this program (nothing compared, nothing timed)");
        return;
    }
    let list = entries(&std::fs::read_to_string(&views).expect("views"));
    assert!(list.iter().any(|e| e.kind.written()), "no written view listed");
    // Phase lines: run2 (12-10 23:56) ended six arms with exit code 1 and no panic text at
    // different points (U_Lim: an outside kill or the driver); the last phase line says where.
    eprintln!("phase: device");
    let host = Host::new().expect("device");
    eprintln!("phase: translation runs");
    let runs: u32 = env("LARP_EQUIV_RUNS").map_or(4, |r| r.parse().expect("runs"));
    let mut all = Vec::new();
    for _ in 0..runs.max(1) {
        all.push(run(&host, &off, &list, groups, 1).expect("the translation"));
    }
    let skip = unstable(&all);
    let t = &all[0];
    let written: usize = t.outputs.iter().map(|(_, b)| b.len() / 16).sum();
    let racy: usize = skip.iter().map(|v| v.iter().filter(|u| **u).count()).sum();
    assert!(racy < written, "every written texel races: nothing stable left to compare");
    let ulp: u32 = env("LARP_EQUIV_ULP").map_or(0, |u| u.parse().expect("ulp"));
    let r = run(&host, &on, &list, groups, 1).expect("the switched translation");
    let diff = differences(t, &r, &list, &skip, ulp);
    eprintln!(
        "compared {} written views, {written} texels, {racy} racing left out; {} texels differ beyond {ulp} last places, {} within (largest {})",
        t.outputs.len(),
        diff.beyond.len(),
        diff.near,
        diff.near_max
    );
    if !probe {
        assert!(diff.beyond.is_empty(), "the switched translation differs from the translation: {:#?}", diff.beyond);
        let planted = translate_switched(&container, (set.0, set.1, set.2, set.3 | super::xcost::SPEC_PLANT));
        assert_ne!(planted.dxil, on.dxil, "nothing planted: no site a pass left out (the f16 / loads switches have no plant here: use equiv_replacement_writes_what_the_translation_writes with LARP_EQUIV_PLANTED)");
        eprintln!("phase: planted run");
        let p = run(&host, &planted, &list, groups, 1).expect("the planted translation");
        let pd = differences(t, &p, &list, &skip, ulp);
        eprintln!("planted: {} texels differ", pd.beyond.len());
        assert!(!pd.beyond.is_empty(), "the planted form was not caught: the sites left out do not reach the compared outputs with these inputs (absence of observation, not a pass)");
    }
    let reps: u32 = env("LARP_EQUIV_REPS").map_or(64, |r| r.parse().expect("reps"));
    let (mut a, mut b) = (Vec::new(), Vec::new());
    for round in 0..5 {
        eprintln!("phase: timing round {round}");
        a.push(run(&host, &off, &list, groups, reps).expect("timing").us);
        b.push(run(&host, &on, &list, groups, reps).expect("timing").us);
    }
    let med = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let (ta, tb) = (med(&mut a), med(&mut b));
    eprintln!(
        "card time a dispatch of {groups} groups, median of 5 x {reps}: translation {ta:.2} us, switches {switches} {tb:.2} us ({:.3}x){}; runs {a:.2?} / {b:.2?}",
        ta / tb,
        if probe { " [PROBE: not exact, an upper bound of the pattern's cost]" } else { "" }
    );
}
