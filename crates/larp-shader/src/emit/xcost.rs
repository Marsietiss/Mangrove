//! Switches that make the translated code cheaper on the host card (LARP-SHADER-1), each
//! off by default. Off, the translation is the one before them byte for byte: every
//! switch only adds a branch the lowering or the clean-up takes when it is set. Each is
//! part of what a kept translation was made with (`crate::SWITCHES`, read by `larp-gpu`'s
//! shader cache and pipeline manifest), so a run with one set never takes a translation
//! cached without it, nor the other way round.
//!
//! - `LARP_F16_NATIVE` ([`f16_native`]): how an f32 result is narrowed to the console's
//!   16-bit float when rounding to nearest even (`lower.rs` `f16_bits`).
//!   - unset or `0`: on the bits, about 48 integer operations a narrowing (as before).
//!   - `1` or `native`: the host's own conversion, `fptrunc float to half` in a module of
//!     native 16-bit types (shader model 6.2 and later, the `UseNativeLowPrecision` flag),
//!     with a NaN's payload kept as the console keeps it. Exact only where the host's
//!     conversion rounds to nearest even: the device tests decide
//!     (`xcost_tests::gpu::f16_native_form_on_the_devices_is_the_bit_form`, and over every
//!     f32 `f16_forms_on_the_hardware_for_every_f32`). The RTX 5080 rounds so; WARP was
//!     seen to round the other way in the last place (0x38801001 to 0x0400).
//!   - `2` or `add`: one float addition that rounds at the half's last place
//!     (`f16_by_add`), exact by construction on any host whose f32 addition rounds to
//!     nearest even (IEEE 754, which D3D requires of `fadd`), and checked over every f32
//!     on the CPU (`xcost_tests::add_form_is_the_bit_form_for_every_f32`).
//!
//!   Toward-zero narrowing (MODE's 16-bit rounding field 3, the packing `v_cvt_pkrtz`)
//!   stays on the bits whatever the switch says.
//! - `LARP_LEGACY_MUL_PROVE` ([`legacy_mul_prove`]): `1` runs the clean-up pass that
//!   drops a legacy multiply's zero guard where it proves the plain product has the same
//!   bits for every input (`bitcode/legacy.rs`).
//! - `LARP_XLATE_LOADS` ([`xlate_loads`]): clean-up passes over raw buffer reads, from
//!   the open upstream pull request 3145 (`bitcode/opt.rs`, `coalesce_raw_loads` and the
//!   dominated reads in `merge`): `wide` (bit 1), adjacent one-dword reads of one view at
//!   a base plus constant offsets joined into one read of several (the vector reads of a
//!   view with a shift carry the shift's wrap test in their address and stay apart); `dom` (bit 2), a read
//!   of the same place as a read in a block above it with no write between gives that
//!   read's result; `all` or a number for both or a set.
//! - `LARP_MESH_LOOP` ([`mesh_loop`], LARP-SHADER-2): `1` declares a mesh program of more
//!   than one wave of 32 threads as one wave that runs its code once per wave it stands
//!   for (`bitcode::Module::mesh_loop`). NVIDIA runs a mesh group in one warp and keeps
//!   every thread's state in a lane's registers at once; in the loop a lane holds one
//!   pass's. Programs it would change the meaning of (shared memory, barriers, other
//!   thread ids) are left as they were.
//! - `LARP_MESH_DECL_BOUNDS` ([`decl_bounds`], DC-ARCH-1): `1` lowers a mesh program's
//!   DECLARED maxima to a proven static bound on the counts its allocation request
//!   sends (`emit::mesh_bounds`): the per-group output allocation the driver reserves
//!   is sized from the declaration, so a proven lower bound raises the groups in
//!   flight. Programs without a proven bound below their declaration keep it.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// f16 narrowings to nearest even the lowering wrote since the start, in any form (a
/// positive control: the sites `LARP_F16_NATIVE` changes are reached).
static F16_SITES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn count_f16_site() {
    F16_SITES.fetch_add(1, Relaxed);
}

/// (f16 narrowings to nearest even written, legacy-multiply guards seen by
/// `LARP_LEGACY_MUL_PROVE`'s pass, guards it left out) since the start.
pub fn counts() -> (u64, u64, u64) {
    let (seen, proven) = super::bitcode::legacy::counts();
    (F16_SITES.load(Relaxed), seen, proven)
}

/// `LARP_F16_NATIVE`'s forms.
pub const F16_BITS: u8 = 0;
pub const F16_NATIVE: u8 = 1;
pub const F16_ADD: u8 = 2;

/// `LARP_MESH_LOOP`'s forms: off, on, and (tests only) the planted wrong form.
pub const MESH_OFF: u8 = 0;
pub const MESH_LOOP: u8 = 1;
#[cfg(test)]
pub const MESH_PLANTED: u8 = 2;

/// Mesh programs `LARP_MESH_LOOP` looped and left as they were (a positive control:
/// the site is reached; the refusals by reason are in the translation log).
static MESH_LOOPED: AtomicU64 = AtomicU64::new(0);
static MESH_LEFT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn count_mesh_loop(result: Result<(), &'static str>) {
    if result.is_ok() { &MESH_LOOPED } else { &MESH_LEFT }.fetch_add(1, Relaxed);
    #[cfg(test)]
    LAST_MESH.set(Some(result));
}

#[cfg(test)]
thread_local! {
    /// Tests only: a heap slot (a writable raw buffer) where a mesh program's lowering also
    /// stores every vertex output and primitive it writes, a record of 64 dwords a thread
    /// (`Lower::tap`): the mesh loop's equivalence check compares them.
    pub(crate) static TAP: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// The last `LARP_MESH_LOOP` outcome on this thread (`Err`: why the program was left).
    pub(crate) static LAST_MESH: std::cell::Cell<Option<Result<(), &'static str>>> = const { std::cell::Cell::new(None) };
}

/// (mesh programs looped, mesh programs left) since the start.
pub fn mesh_counts() -> (u64, u64) {
    (MESH_LOOPED.load(Relaxed), MESH_LEFT.load(Relaxed))
}

/// The switches whose effect on a program its admission decides before the program is
/// translated (LARP-CACHE-KEY-1): under `LARP_CACHE_KEY_PER_SHADER` (`larp-gpu`'s shader
/// cache) each enters a program's key only where [`may_change`] says it can change that
/// program's translation. The other switches of `crate::SWITCHES` act on what the lowering
/// or the clean-up meets in the program (an f16 narrowing, a legacy multiply's guard, raw
/// reads), known only once it is translated, and so stay in every program's key.
pub const PER_PROGRAM: &[&str] = &["LARP_MESH_LOOP", "LARP_MESH_DECL_BOUNDS", "LARP_MESH_SPLIT_GROUPS", "LARP_MESH_REPACK"];

/// `LARP_MESH_LOOP`'s admission by a mesh group's lane count: the waves of 32 it loops
/// over, `None` where it leaves the program whatever it is set to (a group of one wave or
/// less, or not of whole waves). The lowering's own test (`lower.rs`, where the loop is
/// made) and [`may_change`]'s.
pub fn mesh_loop_passes(threads: u32) -> Option<u32> {
    (threads > 32 && threads % 32 == 0).then_some(threads / 32)
}

/// Whether `LARP_MESH_LOOP` can change the translation of `native`: a mesh program (the
/// lowering's `Shader::mesh` is set for them alone) whose group [`mesh_loop_passes`]
/// takes. `false` is a proof that the translation is the same with the switch on or off:
/// the switch is read at one place, behind exactly this test. `true` does not say the
/// program is looped (the pass may still leave it, `bitcode::Module::mesh_loop`): the
/// switch then stays in its key.
pub fn mesh_loop_may_change(native: &crate::native::NativeProgram) -> bool {
    match &native.io {
        crate::native::StageIo::Ms(ms) => mesh_loop_passes(ms.threads).is_some(),
        _ => false,
    }
}

/// `LARP_MESH_DECL_BOUNDS`'s forms: off, on, and (tests only) the planted wrong form
/// (the declaration at the minimum 1/1: too low, which the device check must catch).
pub const DECL_BOUNDS_OFF: u8 = 0;
pub const DECL_BOUNDS_ON: u8 = 1;
#[cfg(test)]
pub const DECL_BOUNDS_PLANTED: u8 = 2;

/// Mesh programs `LARP_MESH_DECL_BOUNDS` lowered to a proven bound, and kept at their
/// declaration (a positive control: the site is reached; the refusals by reason are
/// counted by [`count_decl_bounds`]).
static DECL_LOWERED: AtomicU64 = AtomicU64::new(0);
static DECL_KEPT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn count_decl_bounds(result: Result<(), &'static str>) {
    if result.is_ok() { &DECL_LOWERED } else { &DECL_KEPT }.fetch_add(1, Relaxed);
    #[cfg(test)]
    LAST_DECL.set(Some(result));
}

#[cfg(test)]
thread_local! {
    /// The last `LARP_MESH_DECL_BOUNDS` outcome on this thread (`Err`: why the declaration stayed).
    pub(crate) static LAST_DECL: std::cell::Cell<Option<Result<(), &'static str>>> = const { std::cell::Cell::new(None) };
}

/// (mesh declarations lowered to a proven bound, declarations kept) since the start.
pub fn decl_bounds_counts() -> (u64, u64) {
    (DECL_LOWERED.load(Relaxed), DECL_KEPT.load(Relaxed))
}

#[cfg(test)]
thread_local! {
    static DECL_BOUNDS_OVERRIDE: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
}

/// While alive, `LARP_MESH_DECL_BOUNDS` reads as given on this thread.
#[cfg(test)]
pub(crate) struct DeclBoundsOverride(Option<u8>);

#[cfg(test)]
impl DeclBoundsOverride {
    pub(crate) fn set(form: u8) -> Self {
        Self(DECL_BOUNDS_OVERRIDE.replace(Some(form)))
    }
}

#[cfg(test)]
impl Drop for DeclBoundsOverride {
    fn drop(&mut self) {
        DECL_BOUNDS_OVERRIDE.set(self.0);
    }
}

/// `LARP_MESH_DECL_BOUNDS`'s form ([`DECL_BOUNDS_OFF`], [`DECL_BOUNDS_ON`]).
pub fn decl_bounds() -> u8 {
    #[cfg(test)]
    if let Some(form) = DECL_BOUNDS_OVERRIDE.get() {
        return form;
    }
    static FORM: OnceLock<u8> = OnceLock::new();
    *FORM.get_or_init(|| if parse_on(std::env::var("LARP_MESH_DECL_BOUNDS").ok().as_deref()) { DECL_BOUNDS_ON } else { DECL_BOUNDS_OFF })
}

/// Whether `LARP_MESH_DECL_BOUNDS`'s code runs at all (`crate::switched_sources`).
pub fn decl_bounds_on() -> bool {
    decl_bounds() != DECL_BOUNDS_OFF
}

/// Whether `LARP_MESH_DECL_BOUNDS` can change the translation of `native`: a mesh
/// program (the declaration it lowers is a mesh program's alone). `false` is a proof
/// the translation is the same with the switch on or off.
pub fn decl_bounds_may_change(native: &crate::native::NativeProgram) -> bool {
    matches!(native.io, crate::native::StageIo::Ms(_))
}

/// `LARP_MESH_SPLIT_GROUPS` (DC-ARCH-1): one meshlet -> two mesh groups, each declaring
/// half the primitives, halving the per-group primitive output reservation. Off = the
/// old single-group translation, byte-identical.
pub fn split_groups() -> bool {
    #[cfg(test)]
    if let Some(on) = SPLIT_OVERRIDE.get() {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_on(std::env::var("LARP_MESH_SPLIT_GROUPS").ok().as_deref()))
}

/// Whether `LARP_MESH_SPLIT_GROUPS`'s code runs at all (`crate::switched_sources`).
pub fn split_groups_on() -> bool {
    split_groups()
}

/// Whether the split can change `native`: a mesh program (the declaration it halves and
/// the group-id/export remap are a mesh program's alone).
pub fn split_groups_may_change(native: &crate::native::NativeProgram) -> bool {
    matches!(native.io, crate::native::StageIo::Ms(_))
}

#[cfg(test)]
thread_local! {
    static SPLIT_OVERRIDE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// The split's planted wrong form (tests): declare 1 primitive a group, too low,
    /// which the device differential must catch as clipped primitives.
    static SPLIT_PLANT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The split's planted too-low declaration (tests only).
#[cfg(test)]
pub(crate) fn split_plant() -> bool {
    SPLIT_PLANT.get()
}

#[cfg(test)]
pub(crate) struct SplitPlant(bool);

#[cfg(test)]
impl SplitPlant {
    pub(crate) fn set(on: bool) -> Self {
        Self(SPLIT_PLANT.replace(on))
    }
}

#[cfg(test)]
impl Drop for SplitPlant {
    fn drop(&mut self) {
        SPLIT_PLANT.set(self.0);
    }
}

/// While alive, `LARP_MESH_SPLIT_GROUPS` reads as given on this thread.
#[cfg(test)]
pub(crate) struct SplitOverride(Option<bool>);

#[cfg(test)]
impl SplitOverride {
    pub(crate) fn set(on: bool) -> Self {
        Self(SPLIT_OVERRIDE.replace(Some(on)))
    }
}

#[cfg(test)]
impl Drop for SplitOverride {
    fn drop(&mut self) {
        SPLIT_OVERRIDE.set(self.0);
    }
}

/// `LARP_MESH_REPACK`'s forms (MESH-ALLOC-2): off, on (repack the meshlet data and lower
/// the declaration to 64/64), and census (the connectivity census only, no declaration
/// change — the per-meshlet numbers the repack is driven by).
pub const REPACK_OFF: u8 = 0;
pub const REPACK_ON: u8 = 1;
pub const REPACK_CENSUS: u8 = 2;

/// Mesh programs `LARP_MESH_REPACK` lowered to 64/64, and kept at their declaration
/// (counted by [`count_repack`]).
static REPACK_LOWERED: AtomicU64 = AtomicU64::new(0);
static REPACK_KEPT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn count_repack(result: Result<(), &'static str>) {
    match result {
        Ok(()) => REPACK_LOWERED.fetch_add(1, Ordering::Relaxed),
        Err(_) => REPACK_KEPT.fetch_add(1, Ordering::Relaxed),
    };
}

/// `(lowered, kept)` over the translations this process made.
pub fn repack_counts() -> (u64, u64) {
    (REPACK_LOWERED.load(Ordering::Relaxed), REPACK_KEPT.load(Ordering::Relaxed))
}

thread_local! {
    /// The last `LARP_MESH_REPACK` outcome on this thread (`Err`: why the declaration stayed).
    pub(crate) static LAST_REPACK: std::cell::Cell<Option<Result<(), &'static str>>> = const { std::cell::Cell::new(None) };
    static REPACK_OVERRIDE: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
}

/// While alive, `LARP_MESH_REPACK` reads as given on this thread.
#[cfg(test)]
pub(crate) struct RepackOverride(Option<u8>);

#[cfg(test)]
impl RepackOverride {
    pub(crate) fn set(form: u8) -> Self {
        Self(REPACK_OVERRIDE.replace(Some(form)))
    }
}

#[cfg(test)]
impl Drop for RepackOverride {
    fn drop(&mut self) {
        REPACK_OVERRIDE.set(self.0);
    }
}

pub(crate) fn parse_repack(v: Option<&str>) -> u8 {
    match v.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("1") | Some("on") | Some("repack") => REPACK_ON,
        Some("census") | Some("2") => REPACK_CENSUS,
        _ => REPACK_OFF,
    }
}

/// `LARP_MESH_REPACK`'s form ([`REPACK_OFF`], [`REPACK_ON`], [`REPACK_CENSUS`]).
pub fn repack() -> u8 {
    #[cfg(test)]
    if let Some(form) = REPACK_OVERRIDE.get() {
        return form;
    }
    static FORM: OnceLock<u8> = OnceLock::new();
    *FORM.get_or_init(|| parse_repack(std::env::var("LARP_MESH_REPACK").ok().as_deref()))
}

/// Whether the repack lowers the declaration (on; census observes only).
pub fn repack_lowers() -> bool {
    repack() == REPACK_ON
}

/// Whether `LARP_MESH_REPACK`'s code runs at all (`crate::switched_sources`): on or census.
pub fn repack_on() -> bool {
    repack() != REPACK_OFF
}

/// Whether the repack can change `native`: a mesh program (the declaration it lowers and
/// the data it repacks are a mesh program's alone).
pub fn repack_may_change(native: &crate::native::NativeProgram) -> bool {
    matches!(native.io, crate::native::StageIo::Ms(_))
}

/// For each of [`PER_PROGRAM`], in order, whether it can change the translation of the
/// program `native` (`super::per_program_admissions` for a container).
pub fn may_change(native: &crate::native::NativeProgram) -> [bool; PER_PROGRAM.len()] {
    [mesh_loop_may_change(native), decl_bounds_may_change(native), split_groups_may_change(native), repack_may_change(native)]
}

/// `LARP_XLATE_LOADS` bits.
pub const LOADS_WIDE: u32 = 1;
pub const LOADS_DOM: u32 = 2;
pub const LOADS_ALL: u32 = LOADS_WIDE | LOADS_DOM;

#[cfg(test)]
thread_local! {
    /// A test's own values of the switches on its thread ([`Override`]).
    static OVERRIDE: std::cell::Cell<Option<(u8, bool, u32)>> = const { std::cell::Cell::new(None) };
}

/// While alive, the switches on this thread read as given (tests translate the same
/// program with a switch off and on in one process).
#[cfg(test)]
pub(crate) struct Override(Option<(u8, bool, u32)>);

#[cfg(test)]
impl Override {
    pub(crate) fn set(f16: u8, legacy: bool, loads: u32) -> Self {
        Self(OVERRIDE.replace(Some((f16, legacy, loads))))
    }
}

#[cfg(test)]
impl Drop for Override {
    fn drop(&mut self) {
        OVERRIDE.set(self.0);
    }
}

#[cfg(test)]
thread_local! {
    static MESH_OVERRIDE: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
}

/// While alive, `LARP_MESH_LOOP` reads as given on this thread.
#[cfg(test)]
pub(crate) struct MeshOverride(Option<u8>);

#[cfg(test)]
impl MeshOverride {
    pub(crate) fn set(form: u8) -> Self {
        Self(MESH_OVERRIDE.replace(Some(form)))
    }
}

#[cfg(test)]
impl Drop for MeshOverride {
    fn drop(&mut self) {
        MESH_OVERRIDE.set(self.0);
    }
}

/// `LARP_MESH_LOOP`'s form ([`MESH_OFF`], [`MESH_LOOP`]).
pub fn mesh_loop() -> u8 {
    #[cfg(test)]
    if let Some(form) = MESH_OVERRIDE.get() {
        return form;
    }
    static FORM: OnceLock<u8> = OnceLock::new();
    *FORM.get_or_init(|| if parse_on(std::env::var("LARP_MESH_LOOP").ok().as_deref()) { MESH_LOOP } else { MESH_OFF })
}

#[cfg(test)]
fn overridden() -> Option<(u8, bool, u32)> {
    OVERRIDE.get()
}

#[cfg(not(test))]
fn overridden() -> Option<(u8, bool, u32)> {
    None
}

/// `LARP_F16_NATIVE`'s form ([`F16_BITS`], [`F16_NATIVE`] or [`F16_ADD`]).
pub fn f16_native() -> u8 {
    if let Some((f16, _, _)) = overridden() {
        return f16;
    }
    static FORM: OnceLock<u8> = OnceLock::new();
    *FORM.get_or_init(|| parse_f16(std::env::var("LARP_F16_NATIVE").ok().as_deref()))
}

/// `LARP_LEGACY_MUL_PROVE` set and not `0`.
pub fn legacy_mul_prove() -> bool {
    if let Some((_, legacy, _)) = overridden() {
        return legacy;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_on(std::env::var("LARP_LEGACY_MUL_PROVE").ok().as_deref()))
}

/// `LARP_XLATE_LOADS`'s passes ([`LOADS_WIDE`], [`LOADS_DOM`]).
pub fn xlate_loads() -> u32 {
    if let Some((_, _, loads)) = overridden() {
        return loads;
    }
    static BITS: OnceLock<u32> = OnceLock::new();
    *BITS.get_or_init(|| parse_loads(std::env::var("LARP_XLATE_LOADS").ok().as_deref()))
}

pub(crate) fn parse_f16(v: Option<&str>) -> u8 {
    match v.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("1" | "native" | "half") => F16_NATIVE,
        Some("2" | "add" | "exact") => F16_ADD,
        _ => F16_BITS,
    }
}

pub(crate) fn parse_on(v: Option<&str>) -> bool {
    v.map(str::trim).is_some_and(|v| !v.is_empty() && v != "0")
}

pub(crate) fn parse_loads(v: Option<&str>) -> u32 {
    let Some(v) = v.map(str::trim) else { return 0 };
    let mut bits = 0;
    for part in v.split([',', '+', ' ']).filter(|p| !p.is_empty()) {
        bits |= match part.to_ascii_lowercase().as_str() {
            "wide" => LOADS_WIDE,
            "dom" | "dominated" => LOADS_DOM,
            "all" => LOADS_ALL,
            n => n.parse::<u32>().unwrap_or(0) & LOADS_ALL,
        };
    }
    bits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_and_zero_are_off() {
        assert_eq!(parse_f16(None), F16_BITS);
        assert_eq!(parse_f16(Some("0")), F16_BITS);
        assert_eq!(parse_f16(Some("yes")), F16_BITS);
        assert_eq!(parse_f16(Some("1")), F16_NATIVE);
        assert_eq!(parse_f16(Some(" add ")), F16_ADD);
        assert!(!parse_on(None));
        assert!(!parse_on(Some("0")));
        assert!(!parse_on(Some("")));
        assert!(parse_on(Some("1")));
        assert_eq!(parse_loads(None), 0);
        assert_eq!(parse_loads(Some("0")), 0);
        assert_eq!(parse_loads(Some("wide")), LOADS_WIDE);
        assert_eq!(parse_loads(Some("wide,dom")), LOADS_ALL);
        assert_eq!(parse_loads(Some("all")), LOADS_ALL);
        assert_eq!(parse_loads(Some("2")), LOADS_DOM);
        assert_eq!(parse_loads(Some("255")), LOADS_ALL);
    }

    /// The switches decided per program are switches of the cache key, and the three whose
    /// effect is known only after translation are not among them (they stay in every
    /// program's key).
    #[test]
    fn per_program_switches_are_cache_switches_and_only_mesh_loop() {
        for name in PER_PROGRAM {
            assert!(crate::SWITCHES.contains(name), "{name} is not in larp_shader::SWITCHES");
        }
        for name in ["LARP_F16_NATIVE", "LARP_LEGACY_MUL_PROVE", "LARP_XLATE_LOADS"] {
            assert!(!PER_PROGRAM.contains(&name), "{name} is decided only after translation");
        }
    }

    /// `LARP_MESH_LOOP`'s admission by lane count: whole waves past one.
    #[test]
    fn mesh_loop_passes_takes_whole_waves_past_one() {
        for (threads, passes) in [(0, None), (16, None), (32, None), (33, None), (48, None), (64, Some(2)), (96, Some(3)), (128, Some(4)), (130, None)] {
            assert_eq!(mesh_loop_passes(threads), passes, "{threads} lanes");
        }
    }

    /// Every switch is part of what a kept translation was made with.
    #[test]
    fn every_switch_is_in_the_cache_key() {
        for name in ["LARP_F16_NATIVE", "LARP_LEGACY_MUL_PROVE", "LARP_XLATE_LOADS", "LARP_MESH_LOOP"] {
            assert!(crate::SWITCHES.contains(&name), "{name} is not in larp_shader::SWITCHES");
        }
    }
}
