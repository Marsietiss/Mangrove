//! FRONTGROVE-P9-PORT exactness test: Frontgrove's P9-A bin counts (`p9_count_bin`,
//! `shaders/replace/p9_wave_binning.hlsli`) against the serialized WaveReadLaneFirst loops they
//! replace, on the card, on synthetic bins. Both kernels are made from the TEXT of the shipped
//! files: the loops and the two P9 calls are cut out of `6d7fe7745ab9c6d8.compute.hlsl` (its
//! `#if LARP_P9_WAVE_MATCH ... #else ... #endif` at the end of `comp_main`), and the helper is
//! included from its own file, so a change to either is what is tested. The harness gives them
//! what they read in the program: `_50` (the table words), `view_shifts` (the slot shifts),
//! `heap_uav_raw` (the view heap, indexed directly), `shifted_by`, `NULL_SLOT`, and `_171` (the
//! table base), and the bins `_29451` / `_29450` per lane.
//!
//! Cases (64 groups of the program's wave of 32): every lane the sentinel 65535; every lane one
//! bin; 32 distinct bins; a partial wave (19 lanes active, the rest returned before the counts);
//! one lane; the edges 0 and 65534 with the sentinel; then 58 pseudo-random groups (1-32 lanes
//! active, bins from a small set so they repeat). Expected: the CPU's histogram (each active lane
//! with a bin other than 65535 adds 1 at its bin, the second table's counts 4 bytes in by the
//! slot's shift). Must hold: original == CPU, P9 == CPU, P9 == original, dword for dword.
//! Must fail: a planted wrong expected count, and a planted wrong helper (`countbits(peers) + 1u`),
//! are each reported as a mismatch.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R32_TYPELESS, DXGI_SAMPLE_DESC};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::Interface;

const GROUPS: u32 = 64;
const SENTINEL: u32 = 65_535;
const SLOT_A: u32 = 3;
const SLOT_B: u32 = 9;
const HEAP_SLOTS: u32 = 16;
const TABLE_BASE: u32 = 64;
const SHIFT_B: u32 = 4;
const HIST_BYTES: u64 = 65_536 * 4 + 16;
const HEADER_BYTES: u32 = GROUPS * 4;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// The original loops and the P9 calls, cut out of the shipped source.
fn cut_blocks() -> (String, String) {
    let path = repo().join("shaders").join("replace").join("6d7fe7745ab9c6d8.compute.hlsl");
    let source = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).replace("\r\n", "\n");
    let open = "#if defined(LARP_P9_WAVE_MATCH) && LARP_P9_WAVE_MATCH\n    p9_count_bin(";
    assert_eq!(source.matches(open).count(), 1, "one P9 block at the end of comp_main");
    let at = source.find(open).unwrap() + "#if defined(LARP_P9_WAVE_MATCH) && LARP_P9_WAVE_MATCH\n".len();
    let rest = &source[at..];
    let else_at = rest.find("#else\n").expect("#else of the P9 block");
    let end_at = rest.find("#endif // LARP_P9_WAVE_MATCH").expect("#endif of the P9 block");
    let p9 = rest[..else_at].to_owned();
    let original = rest[else_at + "#else\n".len()..end_at].to_owned();
    assert!(p9.contains("p9_count_bin(_29451, _171, 352u);") && p9.contains("p9_count_bin(_29450, _171, 480u);"));
    assert!(original.contains("WaveReadLaneFirst(_29451)") && original.contains("WaveReadLaneFirst(_29450)"));
    assert!(original.contains("(_171 + 352u)") && original.contains("(_171 + 480u)"));
    (original, p9)
}

/// The harness around a body (`helper`: the P9 helper's text, or "" for the original loops).
fn harness(body: &str, helper: &str) -> String {
    format!(
        "#define NULL_SLOT {null}u\n\
         ByteAddressBuffer _50 : register(t0);\n\
         ByteAddressBuffer view_shifts : register(t1);\n\
         ByteAddressBuffer bins_in : register(t2);\n\
         cbuffer K : register(b0) {{ uint table_base; }};\n\
         uint shifted_by(uint s, uint off) {{ uint b = off + s; return b < s ? off : b; }}\n\
         RWByteAddressBuffer heap_uav_raw(uint i) {{ RWByteAddressBuffer r = ResourceDescriptorHeap[i]; return r; }}\n\
         {helper}\n\
         [RootSignature(\"RootFlags(CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED), SRV(t0), SRV(t1), SRV(t2), RootConstants(num32BitConstants=1, b0)\")]\n\
         [WaveSize(32)]\n\
         [numthreads(32, 1, 1)]\n\
         void main(uint3 gid : SV_GroupID, uint li : SV_GroupIndex)\n\
         {{\n\
             uint active = bins_in.Load(gid.x * 4u);\n\
             if (li >= active)\n\
                 return;\n\
             uint t = gid.x * 32u + li;\n\
             uint _29451 = bins_in.Load({header}u + t * 8u);\n\
             uint _29450 = bins_in.Load({header}u + t * 8u + 4u);\n\
             uint _171 = table_base;\n\
         {body}\n\
         }}\n",
        null = HEAP_SLOTS - 1,
        header = HEADER_BYTES,
    )
}

fn dxc() -> PathBuf {
    if let Some(named) = std::env::var_os("DXC").filter(|d| !d.is_empty()) {
        return named.into();
    }
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut found: Vec<PathBuf> = std::fs::read_dir(kits)
        .into_iter()
        .flatten()
        .flatten()
        .map(|v| v.path().join("x64").join("dxc.exe"))
        .filter(|e| e.is_file())
        .collect();
    found.sort();
    found.pop().unwrap_or_else(|| "dxc".into())
}

fn compile(name: &str, source: &str) -> Vec<u8> {
    let dir = std::env::temp_dir().join(format!("larp-p9-exact-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let from = dir.join(format!("{name}.hlsl"));
    let to = dir.join(format!("{name}.dxil"));
    std::fs::write(&from, source).unwrap();
    let include = repo().join("shaders").join("replace");
    let run = std::process::Command::new(dxc())
        .args(["-nologo", "-T", "cs_6_6", "-E", "main", "-HV", "2021", "-O3", "-I"])
        .arg(&include)
        .arg(&from)
        .arg("-Fo")
        .arg(&to)
        .output()
        .expect("dxc started");
    assert!(run.status.success(), "{name}: dxc failed:\n{}\n{source}", String::from_utf8_lossy(&run.stderr));
    std::fs::read(&to).unwrap()
}

/// Per group: the active lanes, and per lane its two bins.
fn cases() -> Vec<(u32, Vec<(u32, u32)>)> {
    let mut groups: Vec<(u32, Vec<(u32, u32)>)> = Vec::new();
    groups.push((32, (0..32).map(|_| (SENTINEL, SENTINEL)).collect()));
    groups.push((32, (0..32).map(|_| (7, 65_534)).collect()));
    groups.push((32, (0..32).map(|l| (100 + l, 2000 + 3 * l)).collect()));
    groups.push((19, (0..32).map(|l| (l % 5, if l % 3 == 0 { SENTINEL } else { 40 + l % 2 })).collect()));
    groups.push((1, (0..32).map(|l| (11 + l, 12 + l)).collect()));
    groups.push((32, (0..32).map(|l| ([0, 65_534, SENTINEL, 0][l as usize % 4], [SENTINEL, 0, 65_534][l as usize % 3])).collect()));
    let mut x: u32 = 0x1234_5678;
    let mut next = || {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        x >> 8
    };
    let set = [0u32, 1, 2, 3, 500, 4095, 65_534, SENTINEL];
    while groups.len() < GROUPS as usize {
        let active = 1 + next() % 32;
        let lanes = (0..32).map(|_| (set[(next() % 8) as usize], set[(next() % 8) as usize])).collect();
        groups.push((active, lanes));
    }
    groups
}

/// The CPU's histograms: (table A, table B), each as the whole buffer's dwords.
fn expected(groups: &[(u32, Vec<(u32, u32)>)]) -> (Vec<u32>, Vec<u32>) {
    let dwords = (HIST_BYTES / 4) as usize;
    let (mut a, mut b) = (vec![0u32; dwords], vec![0u32; dwords]);
    for (active, lanes) in groups {
        for &(x, y) in &lanes[..*active as usize] {
            if x != SENTINEL {
                a[x as usize] += 1;
            }
            if y != SENTINEL {
                b[(y + SHIFT_B / 4) as usize] += 1;
            }
        }
    }
    (a, b)
}

/// The first dword that differs, as a mismatch; `Ok` when equal.
fn same(what: &str, got: &[u32], want: &[u32]) -> Result<(), String> {
    match got.iter().zip(want).position(|(g, w)| g != w) {
        None if got.len() == want.len() => Ok(()),
        None => Err(format!("{what}: lengths {} and {}", got.len(), want.len())),
        Some(i) => Err(format!("{what}: dword {i}: {} and {}", got[i], want[i])),
    }
}

struct Card {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    fenced: std::cell::Cell<u64>,
}

impl Card {
    fn new() -> Card {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation on the default adapter.
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.expect("D3D12CreateDevice");
        let device = device.expect("device");
        // SAFETY: plain queue and fence creation.
        let (queue, fence) = unsafe {
            (
                device
                    .CreateCommandQueue::<ID3D12CommandQueue>(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                        ..Default::default()
                    })
                    .expect("CreateCommandQueue"),
                device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE).expect("CreateFence"),
            )
        };
        Card { device, queue, fence, fenced: std::cell::Cell::new(0) }
    }

    /// A mapped CPU-accessible UAV buffer of `bytes`, cleared.
    fn buffer(&self, bytes: u64) -> (ID3D12Resource, *mut u32) {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut buf: Option<ID3D12Resource> = None;
        let mut ptr = std::ptr::null_mut();
        // SAFETY: plain creation and mapping of a CPU-accessible UAV buffer.
        unsafe {
            self.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut buf)
                .expect("CreateCommittedResource");
            let b = buf.unwrap();
            b.Map(0, None, Some(&mut ptr)).expect("Map");
            std::ptr::write_bytes(ptr.cast::<u8>(), 0, bytes as usize);
            (b, ptr.cast::<u32>())
        }
    }

    /// Runs `dxil` on the groups; the two histogram buffers read back.
    fn run(&self, dxil: &[u8], groups: &[(u32, Vec<(u32, u32)>)]) -> (Vec<u32>, Vec<u32>) {
        let (table, table_p) = self.buffer(256);
        let (shifts, shifts_p) = self.buffer(256);
        let (bins, bins_p) = self.buffer(u64::from(HEADER_BYTES) + u64::from(GROUPS) * 32 * 8);
        let (hist_a, hist_a_p) = self.buffer(HIST_BYTES);
        let (hist_b, hist_b_p) = self.buffer(HIST_BYTES);
        // SAFETY: writes inside the mapped buffers' sizes.
        unsafe {
            *table_p.add(((TABLE_BASE + 352) >> 5) as usize) = SLOT_A;
            *table_p.add(((TABLE_BASE + 480) >> 5) as usize) = SLOT_B;
            *shifts_p.add(SLOT_B as usize) = SHIFT_B;
            for (g, (active, lanes)) in groups.iter().enumerate() {
                *bins_p.add(g) = *active;
                for (l, &(x, y)) in lanes.iter().enumerate() {
                    let t = g * 32 + l;
                    *bins_p.add((HEADER_BYTES / 4) as usize + 2 * t) = x;
                    *bins_p.add((HEADER_BYTES / 4) as usize + 2 * t + 1) = y;
                }
            }
        }
        // SAFETY: plain D3D12 object creation and one submission, waited for.
        unsafe {
            let root: ID3D12RootSignature = self.device.CreateRootSignature(0, dxil).expect("root signature from the DXIL");
            let pso: ID3D12PipelineState = self
                .device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: dxil.as_ptr().cast(), BytecodeLength: dxil.len() },
                    ..Default::default()
                })
                .expect("PSO");
            let heap: ID3D12DescriptorHeap = self
                .device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: HEAP_SLOTS,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .expect("descriptor heap");
            let step = self.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            let start = heap.GetCPUDescriptorHandleForHeapStart();
            let raw = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV {
                        FirstElement: 0,
                        NumElements: (HIST_BYTES / 4) as u32,
                        StructureByteStride: 0,
                        CounterOffsetInBytes: 0,
                        Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                    },
                },
            };
            for slot in 0..HEAP_SLOTS {
                let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + slot as usize * step };
                let target = match slot {
                    SLOT_A => Some(&hist_a),
                    SLOT_B => Some(&hist_b),
                    _ => None,
                };
                self.device.CreateUnorderedAccessView(target, None::<&ID3D12Resource>, Some(&raw), at);
            }
            let alloc: ID3D12CommandAllocator =
                self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("allocator");
            let list: ID3D12GraphicsCommandList =
                self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, &pso).expect("list");
            list.SetDescriptorHeaps(&[Some(heap.clone())]);
            list.SetComputeRootSignature(&root);
            list.SetComputeRootShaderResourceView(0, table.GetGPUVirtualAddress());
            list.SetComputeRootShaderResourceView(1, shifts.GetGPUVirtualAddress());
            list.SetComputeRootShaderResourceView(2, bins.GetGPUVirtualAddress());
            list.SetComputeRoot32BitConstant(3, TABLE_BASE, 0);
            list.Dispatch(GROUPS, 1, 1);
            list.Close().expect("close");
            self.queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            let value = self.fenced.get() + 1;
            self.fenced.set(value);
            self.queue.Signal(&self.fence, value).expect("signal");
            let event = CreateEventW(None, false, false, None).expect("CreateEventW");
            self.fence.SetEventOnCompletion(value, event).expect("SetEventOnCompletion");
            WaitForSingleObject(event, INFINITE);
            let _ = CloseHandle(event);
            assert!(self.device.GetDeviceRemovedReason().is_ok(), "device removed");
            let n = (HIST_BYTES / 4) as usize;
            let out = (std::slice::from_raw_parts(hist_a_p, n).to_vec(), std::slice::from_raw_parts(hist_b_p, n).to_vec());
            drop((table, shifts, bins, hist_a, hist_b));
            out
        }
    }
}

/// Every check of one kernel's output against the CPU's.
fn matches(what: &str, got: &(Vec<u32>, Vec<u32>), want: &(Vec<u32>, Vec<u32>)) -> Result<(), String> {
    same(&format!("{what} table A (352)"), &got.0, &want.0)?;
    same(&format!("{what} table B (480)"), &got.1, &want.1)
}

#[test]
fn the_cut_blocks_and_harnesses_are_the_shipped_text() {
    let (original, p9) = cut_blocks();
    let helper = std::fs::read_to_string(repo().join("shaders").join("replace").join("p9_wave_binning.hlsli")).unwrap();
    assert!(helper.contains("WaveMatch(bin).x") && helper.contains("min(") && helper.contains("NULL_SLOT"));
    let code: String = helper.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
    assert!(code.contains("NULL_SLOT") && !code.contains("999999u"), "the helper's code uses NULL_SLOT, not Frontgrove's 1M-heap literal");
    let o = harness(&original, "");
    let p = harness(&p9, "#include \"p9_wave_binning.hlsli\"");
    assert!(o.contains("WaveReadLaneFirst(_29451)") && !o.contains("p9_count_bin"));
    assert!(p.contains("p9_count_bin(_29451, _171, 352u)") && !p.contains("WaveReadLaneFirst"));
    // (the checker itself: equal is Ok, one dword off is a mismatch)
    assert!(same("x", &[1, 2, 3], &[1, 2, 3]).is_ok());
    assert!(same("x", &[1, 2, 3], &[1, 2, 4]).is_err());
}

#[test]
#[ignore = "requires a D3D12 device and dxc (run through tools\\lock with --ignored)"]
fn p9_bin_counts_equal_the_serialized_loops_on_the_card() {
    let (original, p9) = cut_blocks();
    let helper_path = repo().join("shaders").join("replace").join("p9_wave_binning.hlsli");
    let helper = std::fs::read_to_string(&helper_path).unwrap();
    let original_dxil = compile("original", &harness(&original, ""));
    let p9_dxil = compile("p9", &harness(&p9, "#include \"p9_wave_binning.hlsli\""));
    // The planted wrong helper: one more than the lanes of each bin.
    let wrong_helper = helper.replace("countbits(peers), unused", "countbits(peers) + 1u, unused");
    assert_ne!(wrong_helper, helper, "the planted fault must change the helper");
    let wrong_dxil = compile("p9-wrong", &harness(&p9, &wrong_helper));

    let groups = cases();
    let want = expected(&groups);
    let nonzero_a = want.0.iter().filter(|&&n| n != 0).count();
    let nonzero_b = want.1.iter().filter(|&&n| n != 0).count();
    assert!(nonzero_a > 40 && nonzero_b > 40, "the cases must count many bins ({nonzero_a}, {nonzero_b})");
    assert_eq!(want.0[SENTINEL as usize], 0, "the sentinel is never counted");

    let card = Card::new();
    let got_original = card.run(&original_dxil, &groups);
    let got_p9 = card.run(&p9_dxil, &groups);
    let got_wrong = card.run(&wrong_dxil, &groups);

    matches("original loops vs CPU", &got_original, &want).unwrap();
    matches("P9 vs CPU", &got_p9, &want).unwrap();
    matches("P9 vs original loops", &got_p9, &got_original).unwrap();

    // Must fail 1: a planted wrong expected count (one bin of table A one higher).
    let mut planted = want.clone();
    let bin = planted.0.iter().position(|&n| n != 0).unwrap();
    planted.0[bin] += 1;
    assert!(matches("P9 vs planted", &got_p9, &planted).is_err(), "a planted wrong count must be reported");
    assert!(matches("original vs planted", &got_original, &planted).is_err());
    // Must fail 2: the planted wrong helper on the card.
    let err = matches("wrong helper vs CPU", &got_wrong, &want).expect_err("the planted wrong helper must be reported");
    eprintln!("planted faults reported as they must be: {err}");
}
