//! DC-NATIVE-1: the native implementation of console program f8425d3c03df62a0 (a half matrix
//! multiply that adds into its output, `shaders/native/f8425d3c03df62a0.compute.hlsl`) against
//! the translation, against an exact model of the console's arithmetic, and the check mode's
//! observer, on the device.
//!
//! The CPU part (always run): [`model`] computes the program's result with exact integer
//! arithmetic and one rounding per console operation (the console's contract: v_pk_mul_f16,
//! v_pk_fma_f16 fused, v_add_f16, v_pk_add_f16, each rounded once to nearest even, denormals
//! kept), and the translation's form (each f16 operation in f32, the fused multiply-add as an f32
//! fused multiply-add rounded to f32 and then to f16: two roundings). Its tests show the two forms
//! differ (the double-rounding class exists, found by search, a witness printed) and that the
//! model's GEMM is the program's.
//!
//! The device part (ignored, run by hand; the console container is the title's, outside the
//! tree): `LARP_NATIVE_CONTAINER=<f8425d3c03df62a0.compute.cdxil>` (from `LARP_SHADER_SAVE`, or
//! cut from the pipeline book), `cargo test -p larp-shader --lib native_f8425d3c -- --ignored
//! --nocapture`. It translates the container as a launch does, compiles the native variants
//! with dxc (`DXC` or the newest Windows Kits), runs every case on synthetic views laid out as
//! the layer binds them (the unsigned twins of the three half views, the constant view as raw
//! bytes, the table list in `t252`), and asserts:
//! 1. translation == the model's translation form, bit for bit (the model is the program);
//! 2. native exact == translation, every byte of C (tolerance 0, NaN payloads included);
//! 3. native fused == the model's console form, bit for bit on finite data (or says it is not:
//!    the driver did not fuse the half `mad`, or flushed f16 denormals; U_Lim until run);
//! 4. native fused vs translation: within `TOL_ULP` last places, no NaN/infinity class change;
//! 5. planted 1 (the pairs (k, k+1 | k+2, k+3) in place of the console's (k, k+2 | k+1, k+3):
//!    a rounding-level fault) must FAIL 2; planted 2 (the first group of four of each tile dropped)
//!    must FAIL 4;
//! 6. the check mode as the layer records it (native check -> translation -> compare, the scratch
//!    at a heap slot named in user data): its record counts every element and reports the
//!    differences of 4; with the planted 2 check variant it must report elements beyond tolerance
//!    (the positive control that the observer sees the outputs);
//! 7. timing: card time a dispatch, translation vs native exact vs native fused (median of 5).

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::HostShader;
use super::host::Host;
use crate::native::RootType;

/// The tolerance of the fused form against the translation, in last places of the output half:
/// the stated rejection bound of check mode (`crates/larp-gpu/src/native.rs` `FUSED_TOL_ULP`,
/// the HLSL's `NATIVE_TOL`).
const TOL_ULP: u32 = 8;

// ---------------------------------------------------------------------------------------------
// The exact model.
// ---------------------------------------------------------------------------------------------

/// A finite half's value as an integer multiple of 2^-48 (exact: products of halves are
/// multiples of 2^-48, below 2^32 in size, so 2^80 scaled; a sum stays inside i128).
fn h_exact(h: u16) -> i128 {
    let sign = h >> 15 != 0;
    let e = (h >> 10 & 0x1f) as i32;
    let m = i128::from(h & 0x3ff);
    // value = m * 2^-24 (denormal) or (1024 + m) * 2^(e - 25)
    let v = if e == 0 { m << 24 } else { (1024 + m) << (e - 25 + 48) };
    if sign { -v } else { v }
}

/// Rounds `v` * 2^-`scale` to nearest even at `mant` mantissa bits (hidden bit included), with
/// the least exponent `emin` (the value of the least normal is 2^emin) and the largest finite
/// `max_exp` (an overflow is infinity): the float's (sign, magnitude as m * 2^q) as an exact
/// value scaled by 2^-`scale` again, or None for infinity.
fn round_exact(v: i128, scale: i32, mant: u32, emin: i32, max_exp: i32) -> Option<i128> {
    if v == 0 {
        return Some(0);
    }
    let neg = v < 0;
    let a = v.unsigned_abs();
    // a * 2^-scale; its leading bit's exponent:
    let lead = 127 - a.leading_zeros() as i32 - scale;
    let e = lead.max(emin);
    // the last place's exponent:
    let q = e - (mant as i32 - 1);
    let shift = q + scale; // bits of a below the last place
    let r: u128 = if shift <= 0 {
        a << (-shift) as u32
    } else {
        let sh = shift as u32;
        if sh >= 127 {
            0
        } else {
            let kept = a >> sh;
            let rest = a & ((1u128 << sh) - 1);
            let half = 1u128 << (sh - 1);
            if rest > half || (rest == half && kept & 1 == 1) { kept + 1 } else { kept }
        }
    };
    // r * 2^q; overflow?
    let top = if r == 0 { i32::MIN } else { 127 - r.leading_zeros() as i32 + q };
    if top > max_exp {
        return None;
    }
    let back = if q + scale >= 0 { r << (q + scale) as u32 } else { r >> (-(q + scale)) as u32 };
    let back = back as i128;
    Some(if neg { -back } else { back })
}

/// A half's bits from an exact value (2^-48 units) already on the half grid, or infinity.
fn to_half(v: Option<i128>, neg_zero: bool) -> u16 {
    let Some(v) = v else {
        return 0x7c00;
    };
    if v == 0 {
        return if neg_zero { 0x8000 } else { 0 };
    }
    let sign: u16 = if v < 0 { 0x8000 } else { 0 };
    let a = v.unsigned_abs();
    // a = m * 2^k (2^-48 units)
    let lead = 127 - a.leading_zeros() as i32 - 48; // exponent of the leading bit
    if lead < -14 {
        // denormal: m * 2^-24
        let m = (a >> 24) as u16;
        return sign | m;
    }
    let e = (lead + 15) as u16;
    let m = ((a >> (lead + 48 - 10) as u32) & 0x3ff) as u16;
    sign | e << 10 | m
}

fn round_h(v: i128) -> Option<i128> {
    round_exact(v, 48, 11, -14, 15)
}
fn round_f(v: i128) -> Option<i128> {
    round_exact(v, 48, 24, -126, 127)
}

fn is_finite(h: u16) -> bool {
    h & 0x7c00 != 0x7c00
}

/// The two forms of the arithmetic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Form {
    /// The console: one rounding per 16-bit result, the multiply-add fused.
    Console,
    /// The translation: an f32 result narrowed; the multiply-add an f32 fused multiply-add
    /// (one f32 rounding) narrowed (a second rounding).
    Translation,
}

/// Exact product; None if an input is not finite (the model covers finite data only).
fn mul16(a: u16, b: u16) -> Option<u16> {
    if !is_finite(a) || !is_finite(b) {
        return None;
    }
    let p = h_exact(a) * h_exact(b) >> 48;
    let neg_zero = (a ^ b) >> 15 != 0;
    // (exact: a product of halves is a multiple of 2^-48; >> 48 restores the scale)
    Some(to_half(round_h(p), neg_zero))
}

fn fma16(a: u16, b: u16, c: u16, form: Form) -> Option<u16> {
    if !is_finite(a) || !is_finite(b) || !is_finite(c) {
        return None;
    }
    let p = h_exact(a) * h_exact(b) >> 48;
    let s = p + h_exact(c);
    let neg_zero = s == 0 && (a ^ b) >> 15 != 0 && c >> 15 != 0;
    let r = match form {
        Form::Console => round_h(s),
        Form::Translation => round_f(s).and_then(round_h),
    };
    Some(to_half(r, neg_zero))
}

fn add16(a: u16, b: u16) -> Option<u16> {
    if !is_finite(a) || !is_finite(b) {
        return None;
    }
    let s = h_exact(a) + h_exact(b);
    let neg_zero = s == 0 && a >> 15 != 0 && b >> 15 != 0;
    Some(to_half(round_h(s), neg_zero))
}

/// The program's constants.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Dims {
    pub m: u32,
    pub k: u32,
    pub n: u32,
    pub slice: u32,
    pub c_off: u32,
    pub a_off: u32,
    pub b_off: u32,
}

/// The halves of a buffer of four-half elements at the half index `i` read as the program reads
/// it: the element `i >> 2`, clamped as the translation clamps, zeros past the end.
fn element(buf: &[u16], i: u32) -> [u16; 4] {
    let e = (i >> 2).min(134_217_727) as usize;
    if 4 * e + 4 <= buf.len() { [buf[4 * e], buf[4 * e + 1], buf[4 * e + 2], buf[4 * e + 3]] } else { [0; 4] }
}

/// The program on `a`, `b`, `c` (four-half element buffers), in `form`: C after it, or None
/// where a non-finite value met the arithmetic (the model's limit). `planted`: 1 pairs (k, k+1 |
/// k+2, k+3), 2 drops the first group of four of each tile (the HLSL's planted variants).
pub(crate) fn model(d: Dims, a: &[u16], b: &[u16], c: &[u16], groups: (u32, u32), form: Form, planted: u32) -> Option<Vec<u16>> {
    let mut out = c.to_vec();
    let k_first = d.slice << 8;
    let k_end = (k_first + 256).min(d.k);
    for gx in 0..groups.0 {
        for gy in 0..groups.1 {
            for ty in 0..16u32 {
                for tx in 0..16u32 {
                    let row0 = (gx << 6) + (ty << 2);
                    let col = (gy << 6) + (tx << 2);
                    let mut acc = [[0u16; 4]; 4];
                    let mut kb = k_first;
                    while kb < k_end {
                        // The tile's operands (zeros past M, N, K), per group of four.
                        for kq in 0..16u32 {
                            if planted == 2 && kq == 0 {
                                continue;
                            }
                            let ka = kb + kq * 4;
                            for j in 0..4u32 {
                                let row = row0 | j;
                                let av = if row >= d.m || ka >= d.k {
                                    [0; 4]
                                } else {
                                    element(a, ka.wrapping_add(row.wrapping_mul(d.k)).wrapping_add(d.a_off << 3))
                                };
                                for cc in 0..4u32 {
                                    let mut bv = [0u16; 4];
                                    for (i, x) in bv.iter_mut().enumerate() {
                                        let kr = (kb + kq * 4) | i as u32;
                                        *x = if col >= d.n || kr >= d.k {
                                            0
                                        } else {
                                            element(b, kr.wrapping_mul(d.n).wrapping_add(col).wrapping_add(d.b_off << 3))[cc as usize]
                                        };
                                    }
                                    // planted 1: (k, k+1) and (k+2, k+3) form the halves' pairs.
                                    let (lo, hi) = if planted == 1 {
                                        (
                                            fma16(av[0], bv[0], mul16(av[2], bv[2])?, form)?,
                                            fma16(av[1], bv[1], mul16(av[3], bv[3])?, form)?,
                                        )
                                    } else {
                                        (
                                            fma16(av[0], bv[0], mul16(av[1], bv[1])?, form)?,
                                            fma16(av[2], bv[2], mul16(av[3], bv[3])?, form)?,
                                        )
                                    };
                                    let t = add16(lo, hi)?;
                                    let acc_ = &mut acc[j as usize][cc as usize];
                                    *acc_ = add16(t, *acc_)?;
                                }
                            }
                        }
                        kb += 64;
                    }
                    for j in 0..4u32 {
                        let row = row0 | j;
                        if row >= d.m || col >= d.n {
                            continue;
                        }
                        let idx = (row.wrapping_mul(d.n).wrapping_add(col).wrapping_add(d.c_off << 3) >> 2).min(134_217_727) as usize;
                        if 4 * idx + 4 > out.len() {
                            continue;
                        }
                        for cc in 0..4 {
                            out[4 * idx + cc] = add16(c[4 * idx + cc], acc[j as usize][cc])?;
                        }
                    }
                }
            }
        }
    }
    Some(out)
}

/// Deterministic halves: mostly in [-1, 1], some small (denormals among them), some larger.
fn halves(seed: u32, n: usize) -> Vec<u16> {
    (0..n)
        .map(|i| {
            let mut x = (i as u32).wrapping_mul(0x9E37_79B9) ^ seed.wrapping_mul(0x85EB_CA6B) ^ 0x2545_F491;
            x ^= x >> 15;
            x = x.wrapping_mul(0x2C1B_3C6D);
            x ^= x >> 12;
            let sign = ((x >> 31) as u16) << 15;
            let kind = x >> 24 & 0x1f;
            let m = (x & 0x3ff) as u16;
            let e: u16 = match kind {
                0 => 0,                         // denormal
                1 => 1 + (x >> 10 & 3) as u16,  // tiny normals
                2 => 16 + (x >> 10 & 3) as u16, // 2..16
                _ => 9 + (x >> 10 & 7) as u16,  // 2^-6 .. 2^1
            };
            sign | e << 10 | m
        })
        .collect()
}

#[test]
fn model_rounds_halves_as_ieee_does() {
    // 1 + 2^-11 (a tie) rounds to 1; 1 + 3*2^-11 to 1 + 2^-9 (even); the least denormal; overflow.
    let one = 0x3c00u16;
    let tie = h_exact(one) + (1i128 << 37);
    assert_eq!(to_half(round_h(tie), false), 0x3c00);
    assert_eq!(to_half(round_h(h_exact(one) + 3 * (1i128 << 37)), false), 0x3c02);
    assert_eq!(to_half(round_h(1i128 << 24), false), 0x0001);
    assert_eq!(to_half(round_h(1i128 << 23), false), 0x0000, "half the least denormal ties to 0");
    assert_eq!(to_half(round_h(3i128 << 23), false), 0x0002);
    assert_eq!(to_half(round_h(h_exact(0x7bff) + (1i128 << 52)), false), 0x7c00, "past 65520 is infinity");
    assert_eq!(to_half(round_h(h_exact(0x7bff) + (1i128 << 51)), false), 0x7bff);
    for h in [0x0001u16, 0x03ff, 0x0400, 0x3c00, 0x7bff, 0x8001, 0xbc00, 0x3555] {
        assert_eq!(to_half(round_h(h_exact(h)), h >> 15 != 0), h, "{h:#06x} is its own rounding");
    }
    assert_eq!(mul16(0x3c00, 0x4000), Some(0x4000));
    assert_eq!(add16(0x3c00, 0xbc00), Some(0x0000));
    assert_eq!(fma16(0x8000, 0x3c00, 0x8000, Form::Console), Some(0x8000), "-0*1 + -0 = -0");
}

/// The double-rounding class: a multiply-add whose f32-then-f16 result differs from the console's
/// single rounding exists among ordinary halves (search; the witness printed). This is what the
/// translation's `FMad in f32, as v_fma_f16` (lower.rs) changes, and what the native fused form
/// keeps of the console's contract.
#[test]
fn translation_double_rounds_some_multiply_adds() {
    let v = halves(7, 1 << 20);
    let mut found = None;
    let mut differ = 0u32;
    let tries = v.len() / 3;
    for t in 0..tries {
        let (a, b, c) = (v[3 * t], v[3 * t + 1], v[3 * t + 2]);
        let x = fma16(a, b, c, Form::Console).unwrap();
        let y = fma16(a, b, c, Form::Translation).unwrap();
        if x != y {
            differ += 1;
            found.get_or_insert((a, b, c, x, y));
        }
    }
    let (a, b, c, x, y) = found.expect("no double-rounding case in the sample: the class is not shown");
    eprintln!(
        "double rounding: {differ} of {tries} random multiply-adds differ; e.g. fma({a:#06x}, {b:#06x}, {c:#06x}) console {x:#06x}, translation {y:#06x}"
    );
    // and never by more than one last place
    let ord = |h: u16| if h & 0x8000 != 0 { 0x7fff - i32::from(h & 0x7fff) } else { 0x8000 + i32::from(h) };
    assert!((ord(x) - ord(y)).abs() == 1);
}

#[test]
fn model_gemm_is_a_matrix_product_within_half_rounding() {
    let d = Dims { m: 70, k: 200, n: 72, slice: 0, c_off: 0, a_off: 0, b_off: 0 };
    let a = halves(1, (d.m * d.k) as usize);
    let b = halves(2, (d.k * d.n) as usize);
    let c = halves(3, (d.m * d.n) as usize);
    let out = model(d, &a, &b, &c, (2, 2), Form::Console, 0).unwrap();
    let f = |h: u16| f64::from(half_to_f32(h));
    for r in 0..d.m as usize {
        for col in 0..d.n as usize {
            let mut s = f(c[r * d.n as usize + col]);
            let mut mag = s.abs();
            for k in 0..d.k as usize {
                let p = f(a[r * d.k as usize + k]) * f(b[k * d.n as usize + col]);
                s += p;
                mag += p.abs();
            }
            let got = f(out[r * d.n as usize + col]);
            // |error| <= (groups + 2) * 2^-10 * sum|terms|, loosely: 4 roundings a group of four
            let bound = (d.k as f64 / 4.0 * 4.0 + 2.0) * 2f64.powi(-11) * mag + 2f64.powi(-24);
            assert!((got - s).abs() <= bound, "({r},{col}): model {got} exact {s} bound {bound}");
        }
    }
    // A slice past K adds nothing: C + 0 (and -0 becomes +0).
    let e = Dims { slice: 1, ..d };
    let mut c0 = c.clone();
    c0[0] = 0x8000;
    let out = model(e, &a, &b, &c0, (2, 2), Form::Console, 0).unwrap();
    assert_eq!(out[0], 0x0000);
    assert_eq!(&out[1..], &c0[1..]);
}

fn half_to_f32(h: u16) -> f32 {
    let s = if h >> 15 != 0 { -1.0f32 } else { 1.0 };
    let e = i32::from(h >> 10 & 0x1f);
    let m = f32::from(h & 0x3ff);
    if e == 0x1f {
        return if m == 0.0 { s * f32::INFINITY } else { f32::NAN };
    }
    if e == 0 { s * m * 2f32.powi(-24) } else { s * (1024.0 + m) * 2f32.powi(e - 25) }
}

// ---------------------------------------------------------------------------------------------
// The device.
// ---------------------------------------------------------------------------------------------

const HEAP: u32 = 1_000_000;
const TITLE_LIMIT: u32 = HEAP - 1 - 1 - (1 << 17) - (1 << 18);
/// Slots: B, C, A as R16G16B16A16_UINT typed UAVs, the constants as a raw SRV, the scratch raw UAV.
const SLOT_B: u32 = 16;
const SLOT_C: u32 = 17;
const SLOT_A: u32 = 18;
const SLOT_CB: u32 = 19;
const SLOT_SCRATCH: u32 = 20;
const SCRATCH_BYTES: u64 = 64 << 20;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn dxc_path() -> std::path::PathBuf {
    if let Some(d) = env("DXC") {
        return d.into();
    }
    let kits = std::path::Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut found: Vec<std::path::PathBuf> = std::fs::read_dir(kits)
        .into_iter()
        .flatten()
        .flatten()
        .map(|v| v.path().join("x64").join("dxc.exe"))
        .filter(|p| p.is_file())
        .collect();
    found.sort();
    found.pop().unwrap_or_else(|| "dxc".into())
}

/// The native source compiled with `defines` as `crates/larp-gpu/build.rs` compiles it.
fn native(defines: &[&str]) -> Vec<u8> {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/native/f8425d3c03df62a0.compute.hlsl");
    let out = std::env::temp_dir().join(format!("dc-native-1-{}-{}.dxil", std::process::id(), defines.join("_").replace(['-', '='], "")));
    let mut cmd = std::process::Command::new(dxc_path());
    cmd.args(["-nologo", "-T", "cs_6_6", "-E", "main", "-HV", "2021", "-enable-16bit-types", "-O3", "-Qstrip_reflect", "-Qstrip_debug"]);
    cmd.arg(format!("-DLARP_VIEW_HEAP_SIZE={HEAP}u"));
    for d in defines {
        cmd.arg(format!("-D{d}"));
    }
    let run = cmd.arg(&src).arg("-Fo").arg(&out).output().expect("dxc");
    assert!(run.status.success(), "dxc {defines:?}: {}", String::from_utf8_lossy(&run.stderr));
    let bytes = std::fs::read(&out).expect("dxil");
    let _ = std::fs::remove_file(&out);
    bytes
}

fn buffer(device: &ID3D12Device, bytes: u64, heap: D3D12_HEAP_TYPE, state: D3D12_RESOURCE_STATES, uav: bool) -> ID3D12Resource {
    let props = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes.max(256),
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
    unsafe { device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut r) }.expect("CreateCommittedResource");
    r.expect("resource")
}

fn upload(device: &ID3D12Device, bytes: &[u8]) -> ID3D12Resource {
    let r = buffer(device, bytes.len() as u64, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, false);
    // SAFETY: a mapped upload buffer of at least `bytes.len()` bytes.
    unsafe {
        let mut at = std::ptr::null_mut();
        r.Map(0, None, Some(&mut at)).expect("Map");
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.cast::<u8>(), bytes.len());
        r.Unmap(0, None);
    }
    r
}

fn uav_barrier() -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER { pResource: std::mem::ManuallyDrop::new(None) }),
        },
    }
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

fn as_bytes(h: &[u16]) -> Vec<u8> {
    h.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// One case on the device: the inputs, and the C each sequence of programs leaves, plus the
/// check record when the sequence is the check mode's.
struct Case {
    d: Dims,
    a: Vec<u16>,
    b: Vec<u16>,
    c: Vec<u16>,
    groups: (u32, u32),
}

/// What to run: `programs` in order with a UAV barrier between them, user data dwords 5-7
/// set for the check programs (scratch slot, groups, check number).
struct Run {
    c: Vec<u16>,
    record: [u32; 16],
    us: f64,
}

fn run(host: &Host, root: &ID3D12RootSignature, translated: &HostShader, programs: &[&ID3D12PipelineState], case: &Case, reps: u32) -> Run {
    let device = &host.device;
    let e = |e: windows::core::Error| e.to_string();
    let go = || -> Result<Run, String> {
        // SAFETY: D3D12 calls on live objects with valid descriptions; every resource outlives
        // the list's execution, which is waited for.
        unsafe {
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).map_err(e)?;
            let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).map_err(e)?;
            let cl: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None).map_err(e)?;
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
            let raw_srv = |n: u32| D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_SRV { FirstElement: 0, NumElements: n, StructureByteStride: 0, Flags: D3D12_BUFFER_SRV_FLAG_RAW },
                },
            };
            let zeros = buffer(device, 1 << 20, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON, false);
            for slot in [0, HEAP - 1, TITLE_LIMIT + 1] {
                device.CreateShaderResourceView(&zeros, Some(&raw_srv(1 << 18)), at(slot));
            }
            let mut keep: Vec<ID3D12Resource> = Vec::new();
            // The three half views: default buffers of the data, R16G16B16A16_UINT typed UAVs.
            let mut made = Vec::new();
            for (slot, data) in [(SLOT_B, &case.b), (SLOT_C, &case.c), (SLOT_A, &case.a)] {
                let bytes = as_bytes(data);
                let r = buffer(device, bytes.len() as u64, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COPY_DEST, true);
                let up = upload(device, &bytes);
                cl.CopyBufferRegion(&r, 0, &up, 0, bytes.len() as u64);
                cl.ResourceBarrier(&[transition(&r, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
                let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                    Format: DXGI_FORMAT_R16G16B16A16_UINT,
                    ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                    Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_UAV { FirstElement: 0, NumElements: (data.len() / 4) as u32, ..Default::default() },
                    },
                };
                device.CreateUnorderedAccessView(&r, None, Some(&desc), at(slot));
                keep.push(up);
                made.push(r);
            }
            let c_buf = made[1].clone();
            // The constants: dword 0 c_off, 1 a_off, 2 b_off, 4 M, 5 K, 6 N, 7 slice.
            let d = case.d;
            let consts: Vec<u32> = vec![d.c_off, d.a_off, d.b_off, 0, d.m, d.k, d.n, d.slice];
            let cb = upload(device, &consts.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>());
            device.CreateShaderResourceView(&cb, Some(&raw_srv(64)), at(SLOT_CB));
            // The scratch of check mode: records then per-group results.
            let scratch = buffer(device, SCRATCH_BYTES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, true);
            let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV { FirstElement: 0, NumElements: (SCRATCH_BYTES / 4) as u32, Flags: D3D12_BUFFER_UAV_FLAG_RAW, ..Default::default() },
                },
            };
            device.CreateUnorderedAccessView(&scratch, None, Some(&uav), at(SLOT_SCRATCH));
            // The table's list: entries 0 B, 1 C, 2 A, 3 the constants (a raw view's slot, top bit clear).
            let mut list = vec![0u32; 64];
            list[0] = SLOT_B;
            list[1] = SLOT_C;
            list[2] = SLOT_A;
            list[3] = SLOT_CB;
            let lists = upload(device, &list.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>());
            cl.SetDescriptorHeaps(&[Some(heap.clone())]);
            cl.SetComputeRootSignature(root);
            // Root views after user data, in register order: only t252 here.
            let mut views: Vec<(u8, u8)> = translated
                .root_cbvs
                .iter()
                .map(|&r| (r, 0))
                .chain(translated.root_srvs.iter().map(|&r| (r, 1)))
                .chain(translated.root_uavs.iter().map(|&r| (r, 2)))
                .collect();
            views.sort_unstable();
            views.dedup();
            for (k, &(reg, kind)) in views.iter().enumerate() {
                match (reg, kind) {
                    (super::shader::SLOT_TABLES, 1) => cl.SetComputeRootShaderResourceView(1 + k as u32, lists.GetGPUVirtualAddress()),
                    other => return Err(format!("root view {other:?}: not made here")),
                }
            }
            let mut ud = vec![0u32; translated.user_data_dwords().max(8) as usize];
            for u in &translated.user_data {
                ud[u.index as usize] = match u.root {
                    RootType::Table => 0, // the list at byte 0 of t252, times 8
                    other => return Err(format!("user data {other:?} not made here")),
                };
            }
            // Check mode's dwords (unread by the translation): the scratch slot, the groups, check 5.
            ud[5] = SLOT_SCRATCH;
            ud[6] = case.groups.0 | case.groups.1 << 16;
            ud[7] = 5;
            cl.SetComputeRoot32BitConstants(0, ud.len() as u32, ud.as_ptr().cast(), 0);
            let stamps: ID3D12QueryHeap = {
                let mut q: Option<ID3D12QueryHeap> = None;
                device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 }, &mut q).map_err(e)?;
                q.ok_or("query heap")?
            };
            let stamp_back = buffer(device, 16, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false);
            cl.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            for r in 0..reps.max(1) {
                for (i, p) in programs.iter().enumerate() {
                    if i > 0 || r > 0 {
                        cl.ResourceBarrier(&[uav_barrier()]);
                    }
                    cl.SetPipelineState(*p);
                    cl.Dispatch(case.groups.0, case.groups.1, 1);
                }
            }
            cl.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            cl.ResolveQueryData(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &stamp_back, 0);
            let c_bytes = (case.c.len() * 2) as u64;
            let back = buffer(device, c_bytes + 64, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, false);
            cl.ResourceBarrier(&[uav_barrier()]);
            cl.ResourceBarrier(&[transition(&c_buf, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            cl.CopyBufferRegion(&back, 0, &c_buf, 0, c_bytes);
            cl.ResourceBarrier(&[transition(&scratch, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            // record 5 of check number 5: byte 5 * 64
            cl.CopyBufferRegion(&back, c_bytes, &scratch, 5 * 64, 64);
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
            let mut p = std::ptr::null_mut();
            back.Map(0, None, Some(&mut p)).map_err(e)?;
            let c = std::slice::from_raw_parts(p.cast::<u16>(), case.c.len()).to_vec();
            let mut record = [0u32; 16];
            record.copy_from_slice(std::slice::from_raw_parts(p.cast::<u8>().add(c_bytes as usize).cast::<u32>(), 16));
            back.Unmap(0, None);
            drop(keep);
            Ok(Run { c, record, us })
        }
    };
    go().expect("device run")
}

/// The halves of two C buffers compared: (differing, largest last-place distance among finite
/// pairs of one class, class changes (NaN/infinity in one only)).
fn compare(a: &[u16], b: &[u16]) -> (usize, u32, usize) {
    let ord = |h: u16| if h & 0x8000 != 0 { 0x7fff - i32::from(h & 0x7fff) } else { 0x8000 + i32::from(h) };
    let nan = |h: u16| h & 0x7c00 == 0x7c00 && h & 0x3ff != 0;
    let inf = |h: u16| h & 0x7fff == 0x7c00;
    let (mut n, mut ulp, mut class) = (0, 0u32, 0);
    for (&x, &y) in a.iter().zip(b) {
        if x == y {
            continue;
        }
        n += 1;
        if nan(x) && nan(y) {
            continue;
        }
        if nan(x) != nan(y) || inf(x) != inf(y) {
            class += 1;
            continue;
        }
        let d = if x & 0x7fff == 0 && y & 0x7fff == 0 { 0 } else { (ord(x) - ord(y)).unsigned_abs() };
        ulp = ulp.max(d);
    }
    (n, ulp, class)
}

fn cases() -> Vec<Case> {
    let mk = |d: Dims, seed: u32| {
        let rows = d.m.div_ceil(64) * 64;
        let cols = d.n.div_ceil(64) * 64;
        let a = halves(seed, ((rows * d.k + 8 * d.a_off + 64) as usize).next_multiple_of(4));
        let b = halves(seed + 1, ((d.k.div_ceil(64) * 64 * d.n + 8 * d.b_off + cols + 64) as usize).next_multiple_of(4));
        let c = halves(seed + 2, ((rows * d.n + 8 * d.c_off + 64) as usize).next_multiple_of(4));
        Case { d, a, b, c, groups: (d.m.div_ceil(64), d.n.div_ceil(64)) }
    };
    let base = Dims { m: 100, k: 300, n: 72, slice: 0, c_off: 0, a_off: 0, b_off: 0 };
    vec![
        mk(base, 11),
        mk(Dims { slice: 1, ..base }, 21),                       // the partial second slice (256..300)
        mk(Dims { slice: 2, ..base }, 31),                       // past K: C + 0
        mk(Dims { k: 301, ..base }, 41),                         // K not a multiple of four
        mk(Dims { c_off: 3, a_off: 5, b_off: 7, ..base }, 51),   // offsets
        mk(Dims { m: 128, k: 256, n: 128, ..base }, 61),         // whole tiles
    ]
}

fn translate_as_launched(container: &str) -> HostShader {
    super::shader::set_view_heap_limit(HEAP - 1);
    super::shader::set_view_title_limit(TITLE_LIMIT);
    super::translate(&std::fs::read(container).expect("container")).expect("translate")
}

#[test]
#[ignore = "the title's program, named by LARP_NATIVE_CONTAINER: run by hand on the device"]
fn native_f8425d3c_on_the_device() {
    let _one = super::host::GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let container = env("LARP_NATIVE_CONTAINER").expect("LARP_NATIVE_CONTAINER names the console container of f8425d3c03df62a0");
    let translated = translate_as_launched(&container);
    eprintln!(
        "translation: {} bytes of DXIL, user data {:?}, root SRVs {:?}, half views {:?}; LARP_F16_NATIVE={:?}",
        translated.dxil.len(),
        translated.user_data.iter().map(|u| (u.index, u.root, u.slot, u.dword)).collect::<Vec<_>>(),
        translated.root_srvs,
        translated.half_views,
        std::env::var("LARP_F16_NATIVE").ok()
    );
    let host = Host::new().expect("device");
    let (root, t_pso) = host.compute_pipeline(&translated).expect("the translation's pipeline");
    let pso = |defs: &[&str]| host.compute_pipeline_with(&root, &native(defs)).expect("a native pipeline");
    let fused = pso(&[]);
    let exact = pso(&["NATIVE_EXACT"]);
    let planted1 = pso(&["NATIVE_EXACT", "NATIVE_PLANTED=1"]);
    let planted2 = pso(&["NATIVE_PLANTED=2"]);
    let check_fused = pso(&["NATIVE_CHECK"]);
    let check_planted = pso(&["NATIVE_CHECK", "NATIVE_PLANTED=2"]);
    let tol = format!("NATIVE_TOL={TOL_ULP}u");
    let compare_fused = pso(&["NATIVE_COMPARE", &tol]);
    let check_exact = pso(&["NATIVE_CHECK", "NATIVE_EXACT"]);
    let compare_exact = pso(&["NATIVE_COMPARE", "NATIVE_TOL=0u"]);
    let mut fused_matches_console = true;
    for (i, case) in cases().iter().enumerate() {
        let d = case.d;
        let t = run(&host, &root, &translated, &[&t_pso], case, 1);
        let m_t = model(d, &case.a, &case.b, &case.c, case.groups, Form::Translation, 0).expect("finite data");
        let m_c = model(d, &case.a, &case.b, &case.c, case.groups, Form::Console, 0).expect("finite data");
        let changed = t.c.iter().zip(&case.c).filter(|(x, y)| x != y).count();
        eprintln!("case {i} {d:?} groups {:?}: the translation changed {changed} halves of C", case.groups);
        if d.slice < 2 {
            assert!(changed > 0, "case {i}: the translation wrote nothing: the inputs do not reach its stores");
        }
        // 1. the model is the program.
        assert_eq!(compare(&t.c, &m_t), (0, 0, 0), "case {i}: the translation differs from the model's translation form");
        let (cd, cu, _) = compare(&m_t, &m_c);
        eprintln!("case {i}: model console vs translation form: {cd} halves differ (largest {cu} last places): the double rounding");
        // 2. native exact == translation, every byte.
        let x = run(&host, &root, &translated, &[&exact], case, 1);
        assert_eq!(x.c, t.c, "case {i}: native exact differs from the translation");
        // 3. native fused vs the console model.
        let f = run(&host, &root, &translated, &[&fused], case, 1);
        let (fd, fu, fc) = compare(&f.c, &m_c);
        if fd != 0 {
            fused_matches_console = false;
            let (ud, uu, _) = compare(&f.c, &m_t);
            eprintln!("case {i}: native fused differs from the console model in {fd} halves (largest {fu}, classes {fc}); from the translation form in {ud} (largest {uu})");
        }
        // 4. native fused vs translation: within tolerance.
        let (n, u, c) = compare(&f.c, &t.c);
        eprintln!("case {i}: native fused vs translation: {n} halves differ, largest {u} last places, {c} class changes");
        assert!(u <= TOL_ULP && c == 0, "case {i}: native fused beyond {TOL_ULP} last places of the translation");
        // 5. planted faults must fail.
        if d.slice < 2 {
            let p1 = run(&host, &root, &translated, &[&planted1], case, 1);
            assert_ne!(p1.c, t.c, "case {i}: planted 1 (pair order) not caught by the exact comparison");
            let p2 = run(&host, &root, &translated, &[&planted2], case, 1);
            let (_, u2, c2) = compare(&p2.c, &t.c);
            assert!(u2 > TOL_ULP || c2 > 0, "case {i}: planted 2 (a dropped group) within tolerance: the tolerance does not see faults");
        }
        // 6. check mode as the layer records it.
        // Every half the program stores: rows below M, columns of a quad that starts below N.
        let elements: u32 = d.m * (0..case.groups.1 * 16).filter(|q| q * 4 < d.n).count() as u32 * 4;
        let k = run(&host, &root, &translated, &[&check_fused, &t_pso, &compare_fused], case, 1);
        eprintln!("case {i}: check record (fused) {:?}", &k.record[..10]);
        assert_eq!(k.c, t.c, "case {i}: check mode changed what the translation writes");
        assert_eq!(k.record[0], 6, "case {i}: the record's number (check 5, plus one)");
        assert_eq!(k.record[1], case.groups.0 * case.groups.1, "case {i}: groups compared");
        assert_eq!(k.record[2], elements, "case {i}: elements compared");
        assert_eq!(k.record[2] - k.record[3], n as u32, "case {i}: the record's differing halves are the comparison's");
        assert_eq!(k.record[5], 0, "case {i}: check mode reports beyond-tolerance halves the comparison does not");
        let ke = run(&host, &root, &translated, &[&check_exact, &t_pso, &compare_exact], case, 1);
        assert_eq!((ke.record[2], ke.record[3]), (elements, elements), "case {i}: check (exact) not all equal: {:?}", &ke.record[..10]);
        if d.slice < 2 {
            let kp = run(&host, &root, &translated, &[&check_planted, &t_pso, &compare_fused], case, 1);
            eprintln!("case {i}: check record (planted 2) {:?}", &kp.record[..10]);
            assert!(kp.record[5] > 0, "case {i}: check mode did not see the planted fault (vacuous observer)");
        }
    }
    eprintln!(
        "native fused {} the console model on every case (finite data): {}",
        if fused_matches_console { "matches" } else { "does NOT match" },
        if fused_matches_console {
            "the driver fuses the half mad and keeps f16 denormals"
        } else {
            "see the lines above (unfused mad or flushed denormals)"
        }
    );
    // 7. timing, on a larger case (the title's sizes are not known: U_Lim).
    let big = {
        let d = Dims { m: 512, k: 768, n: 512, slice: 0, c_off: 0, a_off: 0, b_off: 0 };
        let a = halves(91, (d.m * d.k) as usize);
        let b = halves(92, (d.k * d.n) as usize);
        let c = halves(93, (d.m * d.n) as usize);
        Case { d, a, b, c, groups: (8, 8) }
    };
    let reps: u32 = env("LARP_NATIVE_REPS").map_or(32, |r| r.parse().expect("reps"));
    let med = |p: &ID3D12PipelineState| {
        let mut v: Vec<f64> = (0..5).map(|_| run(&host, &root, &translated, &[p], &big, reps).us).collect();
        v.sort_by(f64::total_cmp);
        v[2]
    };
    let (tt, te, tf) = (med(&t_pso), med(&exact), med(&fused));
    eprintln!(
        "card time a dispatch of 8x8 groups (M=N=512, a 256 slice), median of 5 x {reps}: translation {tt:.2} us, native exact {te:.2} us ({:.2}x), native fused {tf:.2} us ({:.2}x)",
        tt / te,
        tt / tf
    );
}
