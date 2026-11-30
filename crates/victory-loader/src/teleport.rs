//! Main-thread per-frame hook for live player position readout and `CPed::Teleport`
//! (`game_scarlett_master.exe` 1.0.2.1).
//!
//! Every target site is byte-checked before patching; if any byte differs from
//! the expected build, nothing is patched and the hook stays disabled.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

mod cash;
mod gameplay;

pub const TICK_FUNC_RVA: usize = 0x00a8_11e0;
pub const TICK_CALL_RVA: usize = 0x00a8_11e4;
pub const TICK_TARGET_RVA: usize = 0x00a8_1940;
const FIND_LOCAL_PLAYER_RVA: usize = 0x04f8_c6a0;
const PED_TELEPORT_RVA: usize = 0x01ca_ad90;
const PLAYER_HANDLE_RVA: usize = 0x0691_d518;
const PED_POOL_PTR_RVA: usize = 0x0abb_6918;
const HEIGHTMAP_RVA: usize = 0x076d_58d0;

const TICK_FUNC_BYTES: [u8; 31] = [
    0x48, 0x83, 0xec, 0x28, 0xe8, 0x57, 0x07, 0x00, 0x00, 0xe8, 0x82, 0x00, 0x00, 0x00, 0xe8, 0x0d,
    0x00, 0x00, 0x00, 0xe8, 0xf8, 0x01, 0x00, 0x00, 0xb0, 0x01, 0x48, 0x83, 0xc4, 0x28, 0xc3,
];

const FIND_LOCAL_PLAYER_BYTES: [u8; 24] = [
    0x8b, 0x15, 0x72, 0x0e, 0x99, 0x01, 0x48, 0x81, 0xfa, 0xff, 0xff, 0x01, 0x00, 0x74, 0x4d, 0x48,
    0x8b, 0x0d, 0x62, 0xa2, 0xc2, 0x05, 0x89, 0xd0,
];

const PED_TELEPORT_BYTES: [u8; 24] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0xb8,
    0x09, 0x00, 0x00, 0xc5, 0x78, 0x29, 0xb4, 0x24,
];

static IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);
static IMAGE_SIZE: AtomicUsize = AtomicUsize::new(0);
static IN_TICK: AtomicBool = AtomicBool::new(false);

#[repr(C)]
struct WorldPos {
    x_local: f32,
    y_local: f32,
    z: f32,
    sector_x: i16,
    sector_y: i16,
}

#[repr(C, align(16))]
struct AlignedVec4([f32; 4]);

/// Builds the 25-byte trampoline stub that invokes `hook_fn` with 16-byte stack
/// alignment and tail-jumps to `original_target`.
fn build_stub(stub: usize, hook_fn: usize, original_target: usize) -> Option<[u8; 25]> {
    let jmp = crate::stubs::jump(stub + 20, original_target)?;
    let addr = (hook_fn as u64).to_le_bytes();
    let mut out = [0u8; 25];
    // sub rsp, 0x28
    out[0..4].copy_from_slice(&[0x48, 0x83, 0xec, 0x28]);
    // movabs rax, hook_fn
    out[4..6].copy_from_slice(&[0x48, 0xb8]);
    out[6..14].copy_from_slice(&addr);
    // call rax
    out[14..16].copy_from_slice(&[0xff, 0xd0]);
    // add rsp, 0x28
    out[16..20].copy_from_slice(&[0x48, 0x83, 0xc4, 0x28]);
    // jmp rel32 original_target
    out[20..25].copy_from_slice(&jmp);
    Some(out)
}

/// Builds the 5-byte `call rel32` instruction from `at` to `to`.
fn build_call(at: usize, to: usize) -> Option<[u8; 5]> {
    let rel = i32::try_from(to as i64 - (at as i64 + 5)).ok()?;
    let [a, b, c, d] = rel.to_le_bytes();
    Some([0xe8, a, b, c, d])
}

/// Samples the quantized world fallback heightmap grid for `(x, y)`.
fn sample_heightmap_from_slice(
    w: u32,
    h: u32,
    bounds: [f32; 6],
    grid: &[u8],
    x: f32,
    y: f32,
) -> Option<f32> {
    if w == 0 || w > 4096 || h == 0 || h > 4096 {
        return None;
    }
    let [minx, miny, minz, maxx, maxy, maxz] = bounds;
    if bounds.iter().any(|v| !v.is_finite()) || maxx <= minx || maxy <= miny || maxz <= minz {
        return None;
    }
    let count = (w as usize).checked_mul(h as usize)?;
    if grid.len() < count {
        return None;
    }
    let fx = ((x - minx) / (maxx - minx)) * w as f32;
    let fy = ((y - miny) / (maxy - miny)) * h as f32;
    if !fx.is_finite() || !fy.is_finite() {
        return None;
    }
    let ix = (fx.floor() as isize).clamp(0, w as isize - 1) as usize;
    let iy = (fy.floor() as isize).clamp(0, h as isize - 1) as usize;
    let val = grid[iy * w as usize + ix];
    Some(minz + (f32::from(val) / 255.0) * (maxz - minz))
}

unsafe fn sample_heightmap(base: usize, size: usize, x: f32, y: f32) -> Option<f32> {
    if HEIGHTMAP_RVA + 0x60 > size {
        return None;
    }
    let hm = base + HEIGHTMAP_RVA;
    // SAFETY: checked against mapped image size.
    let w = unsafe { (hm as *const u32).read() };
    let h = unsafe { ((hm + 4) as *const u32).read() };
    if w == 0 || w > 4096 || h == 0 || h > 4096 {
        return None;
    }
    let bounds = unsafe { ((hm + 0x10) as *const [f32; 6]).read() };
    let grid_ptr = unsafe { ((hm + 0x50) as *const usize).read() };
    if grid_ptr < 0x10000 {
        return None;
    }
    let count = (w as usize).checked_mul(h as usize)?;
    // SAFETY: `hm + 0x50` points to the `w * h` u8 max-height grid in title memory.
    let grid = unsafe { std::slice::from_raw_parts(grid_ptr as *const u8, count) };
    sample_heightmap_from_slice(w, h, bounds, grid, x, y)
}

fn missing_player(reason: &str) {
    use victory_core::teleport as game;

    game::clear_live_pos();
    if !game::has_pending() {
        return;
    }
    if let Some((seq, _, _, _, _, should_report)) = game::step_pending() {
        game::cancel_pending();
        if should_report {
            game::finish(seq, Err(reason.into()));
        }
    }
    if let Some(request) = game::cash::take() {
        request.finish(Err(reason.into()));
    }
    if let Some(request) = game::gameplay::take() {
        request.finish(Err(reason.into()));
    }
}

unsafe extern "C" fn on_game_tick() {
    struct ResetGuard;
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            IN_TICK.store(false, Ordering::Release);
        }
    }
    if IN_TICK.swap(true, Ordering::Acquire) {
        return;
    }
    let _guard = ResetGuard;

    let base = IMAGE_BASE.load(Ordering::Acquire);
    let size = IMAGE_SIZE.load(Ordering::Acquire);
    if base == 0 || size == 0 {
        return;
    }
    // The cutscene watch and the start state's skips and camera hand-backs
    // (`VICTORY_START_*`, `VICTORY_CUTSCENE_WATCH`): before the player checks,
    // a cutscene can run while there is none.
    if victory_core::start::watch_cutscenes() {
        // SAFETY: this is the title's main tick.
        unsafe { gameplay::cutscene::tick() };
    }

    // SAFETY: offsets validated in `apply`.
    let handle = unsafe { ((base + PLAYER_HANDLE_RVA) as *const u32).read_volatile() };
    let pool = unsafe { ((base + PED_POOL_PTR_RVA) as *const usize).read_volatile() };
    if (handle & 0x1ffff) == 0x1ffff || pool < 0x10000 {
        missing_player("no local player ped yet");
        return;
    }

    // SAFETY: signature and prologue bytes verified in `apply`.
    let find_local_player: unsafe extern "C" fn() -> *mut u8 =
        unsafe { std::mem::transmute(base + FIND_LOCAL_PLAYER_RVA) };
    let ped = unsafe { find_local_player() };
    if ped.is_null() || (ped as usize) < 0x10000 {
        missing_player("FindLocalPlayer returned null");
        return;
    }

    // Sanity check vtable lies within the title image before reading/calling.
    // SAFETY: `ped` was just returned by `FindLocalPlayer`.
    let vt = unsafe { (ped as *const usize).read() };
    if vt < base || vt >= base + size {
        victory_core::teleport::clear_live_pos();
        if victory_core::teleport::has_pending()
            && let Some(request) = victory_core::teleport::cash::take()
        {
            request.finish(Err("local player could not be verified".into()));
        }
        if victory_core::teleport::has_pending()
            && let Some(request) = victory_core::teleport::gameplay::take()
        {
            request.finish(Err("local player could not be verified".into()));
        }
        return;
    }

    // SAFETY: `CPed + 0x70` holds the 16-byte sector-encoded `WorldPos`.
    let wp = unsafe { (ped.add(0x70) as *const WorldPos).read() };
    let cur_x = wp.x_local + f32::from(wp.sector_x) * 32.0;
    let cur_y = wp.y_local + f32::from(wp.sector_y) * 32.0;
    victory_core::teleport::set_live_pos(cur_x, cur_y, wp.z);

    if !victory_core::teleport::has_pending() {
        return;
    }
    if let Some((seq, x, y, opt_z, heading, should_report)) = victory_core::teleport::step_pending() {
        let z = opt_z.unwrap_or_else(|| {
            // SAFETY: reads validated heightmap structure inside mapped image.
            unsafe { sample_heightmap(base, size, x, y) }
                .map_or(50.0, |hz| hz + 3.0)
        });
        let pos = AlignedVec4([x, y, z, 0.0]);
        // SAFETY: `pos` is 16-byte aligned; `CPed::Teleport` ABI verified on 1.0.2.1.
        let ped_teleport: unsafe extern "C" fn(*mut u8, *const [f32; 4], f32, u8, u8, u8, u8) =
            unsafe { std::mem::transmute(base + PED_TELEPORT_RVA) };
        unsafe { ped_teleport(ped, &raw const pos.0, heading, 0, 1, 1, 1) };
        victory_core::teleport::set_live_pos(x, y, z);
        if should_report {
            victory_core::teleport::finish(seq, Ok((x, y, z)));
        }
    }
    if let Some(request) = victory_core::teleport::cash::take() {
        // SAFETY: the local ped was verified above, and only a byte-checked
        // inventory path could accept this request.
        let outcome = unsafe { cash::execute(base, ped, request.command) };
        request.finish(outcome);
    }
    if let Some(request) = victory_core::teleport::gameplay::take() {
        // SAFETY: this is the verified title-thread hook with a live local ped.
        let outcome = unsafe { gameplay::execute(request.command, ped) };
        request.finish(outcome);
    }
}

/// Checks expected bytes for all teleport hook sites and installs the main-thread
/// per-frame hook. Returns `true` if hooked.
///
/// # Safety
/// The title's main image is mapped at `base` for `size` bytes and has not
/// started executing yet.
pub unsafe fn apply(base: usize, size: usize) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let checks: [(usize, &[u8]); 3] = [
        (TICK_FUNC_RVA, &TICK_FUNC_BYTES),
        (FIND_LOCAL_PLAYER_RVA, &FIND_LOCAL_PLAYER_BYTES),
        (PED_TELEPORT_RVA, &PED_TELEPORT_BYTES),
    ];
    let required_end = [
        HEIGHTMAP_RVA + 0x60,
        PED_POOL_PTR_RVA + 8,
        PLAYER_HANDLE_RVA + 4,
        TICK_TARGET_RVA + 4,
    ]
    .into_iter()
    .max()
    .unwrap_or(0);
    if size < required_end
        || checks
            .iter()
            .any(|(rva, expected)| rva.checked_add(expected.len()).is_none_or(|e| e > size))
    {
        tracing::warn!(size, "teleport: image smaller than expected, hook skipped");
        return false;
    }

    for &(rva, expected) in &checks {
        // SAFETY: bounds checked above.
        let actual = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, expected.len()) };
        if actual != expected {
            tracing::warn!(
                site = %format_args!("{rva:#x}"),
                "teleport: another build? bytes differ, hook skipped"
            );
            return false;
        }
    }

    let call_site = base + TICK_CALL_RVA;
    let Some(stub) = crate::stubs::near(call_site) else {
        tracing::warn!("teleport: could not allocate near executable stub, hook skipped");
        return false;
    };
    let Some(stub_code) = build_stub(stub, on_game_tick as *const () as usize, base + TICK_TARGET_RVA) else {
        tracing::warn!("teleport: stub tail jump out of rel32 range");
        return false;
    };
    let Some(call_code) = build_call(call_site, stub) else {
        tracing::warn!("teleport: call site jump out of rel32 range");
        return false;
    };

    IMAGE_BASE.store(base, Ordering::Release);
    IMAGE_SIZE.store(size, Ordering::Release);

    // SAFETY: `stub` is RWX from `VirtualAlloc`; `call_site` is inside mapped `.text`.
    unsafe {
        std::ptr::copy_nonoverlapping(stub_code.as_ptr(), stub as *mut u8, stub_code.len());
        let mut old = 0;
        if VirtualProtect(call_site as *const _, call_code.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            tracing::warn!("teleport: VirtualProtect failed at tick call site");
            return false;
        }
        std::ptr::copy_nonoverlapping(call_code.as_ptr(), call_site as *mut u8, call_code.len());
        VirtualProtect(call_site as *const _, call_code.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), stub as *const _, stub_code.len());
        FlushInstructionCache(GetCurrentProcess(), call_site as *const _, call_code.len());
    }
    // SAFETY: the mapped title image stays alive and is not running yet.
    let cash_supported = unsafe { cash::verify(base, size) };
    victory_core::teleport::cash::set_supported(cash_supported);
    tracing::info!(supported = cash_supported, "mod menu: wallet inventory bindings");
    gameplay::configure(base, size, cash_supported);
    gameplay::cutscene::configure();
    victory_core::teleport::set_hooked(true);
    tracing::info!(site = %format_args!("{TICK_CALL_RVA:#x}"), "teleport: hooked main tick");
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stub_and_call_encoding() {
        let stub = 0x1_4000_0000usize;
        let hook = 0x7ffc_1234_5678_9abcusize;
        let target = 0x1_40a8_1940usize;
        let code = build_stub(stub, hook, target).expect("in rel32 range");
        assert_eq!(code[0..4], [0x48, 0x83, 0xec, 0x28]);
        assert_eq!(code[4..6], [0x48, 0xb8]);
        assert_eq!(&code[6..14], &(hook as u64).to_le_bytes());
        assert_eq!(code[14..16], [0xff, 0xd0]);
        assert_eq!(code[16..20], [0x48, 0x83, 0xc4, 0x28]);
        assert_eq!(code[20], 0xe9);
        let rel = i32::from_le_bytes(code[21..25].try_into().unwrap());
        assert_eq!((stub + 20) as i64 + 5 + rel as i64, target as i64);

        let call_site = 0x1_40a8_11e4usize;
        let call = build_call(call_site, stub).expect("in rel32 range");
        assert_eq!(call[0], 0xe8);
        let call_rel = i32::from_le_bytes(call[1..5].try_into().unwrap());
        assert_eq!(call_site as i64 + 5 + call_rel as i64, stub as i64);
    }

    #[test]
    fn heightmap_sampling() {
        let grid = [0u8, 128u8, 255u8, 64u8];
        let bounds = [0.0, 0.0, -100.0, 100.0, 100.0, 155.0];
        let z0 = sample_heightmap_from_slice(2, 2, bounds, &grid, 10.0, 10.0).unwrap();
        assert!((z0 - (-100.0)).abs() < 1e-4);
        let z2 = sample_heightmap_from_slice(2, 2, bounds, &grid, 10.0, 75.0).unwrap();
        assert!((z2 - 155.0).abs() < 1e-4);
        assert!(sample_heightmap_from_slice(0, 2, bounds, &grid, 0.0, 0.0).is_none());
    }

    #[test]
    fn apply_rejects_small_or_mismatched_buffer() {
        let mut fake = vec![0u8; 4096];
        // SAFETY: `fake` is a valid buffer of 4096 bytes.
        assert!(!unsafe { apply(fake.as_mut_ptr() as usize, fake.len()) });
    }
}
