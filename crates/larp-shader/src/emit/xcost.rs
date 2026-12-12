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
//! - `LARP_MAXMIN_PROVE` ([`maxmin_prove`], GPU-RECOMPILE-1): `1` runs the clean-up pass
//!   that drops the max/min two-zeros fix where it proves the fix gives the host's own
//!   result for every input (`bitcode/spec.rs`).
//! - `LARP_CLAMP_PROVE` ([`clamp_prove`], GPU-RECOMPILE-1): `1` runs the clean-up pass that
//!   drops a buffer offset's clamp `UMin(x, K)` where it proves `x <= K` for every input
//!   (`bitcode/spec.rs`; the clamp's purpose, no out-of-range access, is kept).
//! - `LARP_UNIFORM` ([`uniform_recover`], GPU-RECOMPILE-1): `1` recovers the console's
//!   scalar work: values proved the same in every lane of a wave (reads of read-only views
//!   at invariant addresses, branches and wave tests on invariant values) are marked uniform
//!   with `WaveReadLaneFirst` so the host keeps them in its uniform registers and branches
//!   once per wave (`bitcode/uniform.rs`; exact: each marked value is the value itself).
//! - `LARP_REMAT` ([`remat_forms`], GPU-RECOMPILE-2): register pressure. `1` makes compares
//!   and `i1` logic again in each block that reads them where their operands are live
//!   anyway, so a guard made once is not held across the program; `2` also casts and
//!   integer ALU with a constant operand (`bitcode/remat.rs`; exact: the same operation
//!   of the same operands).
//! - `LARP_LOAD_SPEC` ([`load_spec`], GPU-RECOMPILE-2): latency. `1` issues reads of
//!   read-only views above the branches that guard them, where the view is read on every
//!   path already and nothing is written in between, so dependent reads overlap
//!   (`bitcode/latency.rs`; exact: the same read of the same place, its value used where
//!   it was).
//! - `LARP_LOOP_PREFETCH` ([`loop_prefetch`], GPU-RECOMPILE-2): latency. `1` issues a loop's
//!   next-step reads of read-only views during the current step (software pipelining over
//!   the march steps; `bitcode/latency.rs`; exact as `LARP_LOAD_SPEC`). `2` also takes
//!   reads of read-only views into a next-step address (a gather whose place comes from a
//!   table read in the step) and loops whose only writes are stores through UAV views
//!   (the fog march stores its slice each step); see `bitcode/latency.rs` for what that
//!   rests on.
//!   `3` is form 2 within a register budget: at most `PREFETCH_BUDGET` (16) values a loop
//!   held for the next step, dependent-read roots first, one round (form 2 held ~190 and
//!   timed 0.61-0.67x on the fog).
//! - `LARP_SINK` ([`sink_forms`], GPU-RECOMPILE-2): register pressure, live-range shortening.
//!   `1` moves instructions without effect down to the block that dominates their reads (in
//!   no deeper loop), or down to their first read in their own block, where that frees at
//!   least the registers it lengthens; `2` also moves reads of read-only heap views past no
//!   write (load reordering) (`bitcode/sink.rs`; exact: the same instruction on the same
//!   values, on every path that reads it).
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
/// `variant` (GPU-RECOMPILE-2 route 1): no data repack; a mesh draw whose bound meshlet records
/// all fit 64/64 (a per-program layout table, checked per buffer) binds the program's 64/64
/// translation (`emit::translate_decl64`); every other draw keeps the program's own.
pub const REPACK_VARIANT: u8 = 3;
/// `split` (GPU-RECOMPILE-3 route 1): a hot mesh draw whose records the runtime cuts into runs of
/// <=64 vertices / <=64 primitives, exactly `k` a record, runs the program's split form
/// (`emit::translate_split64`: 64/64, 64 threads) behind the amplification stage
/// `emit::split_amplification(k)`, with the cut records bound in place of the title's.
pub const REPACK_SPLIT: u8 = 4;
/// `split-loop`: as [`REPACK_SPLIT`], the split form's 64 threads run as one wave of 32 looping
/// twice (`LARP_MESH_LOOP`'s form on the split program).
pub const REPACK_SPLIT_LOOP: u8 = 5;

/// Mesh programs `LARP_MESH_REPACK` lowered to 64/64, and kept at their declaration
/// (counted by [`count_repack`]).
static REPACK_LOWERED: AtomicU64 = AtomicU64::new(0);
static REPACK_KEPT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn count_repack(result: Result<(), &'static str>) {
    match result {
        Ok(()) => REPACK_LOWERED.fetch_add(1, Relaxed),
        Err(_) => REPACK_KEPT.fetch_add(1, Relaxed),
    };
}

/// `(lowered, kept)` over the translations this process made.
pub fn repack_counts() -> (u64, u64) {
    (REPACK_LOWERED.load(Relaxed), REPACK_KEPT.load(Relaxed))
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
        Some("variant") | Some("3") => REPACK_VARIANT,
        Some("split") | Some("4") => REPACK_SPLIT,
        Some("split-loop") | Some("5") => REPACK_SPLIT_LOOP,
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

/// Whether `LARP_MESH_REPACK`'s form `form` can change any program's OWN translation
/// ([`super::translate`]): only `on` (the declaration lowered in place, `lower.rs`, behind
/// `repack_lowers()`). `census` observes; `variant`, `split` and `split-loop` make other forms
/// (`translate_decl64`, `translate_split64*`, `translate_mesh_loop`) in cache entries of their
/// own, keyed by their own tag and [`crate::repack_form_source`], and leave every program's own
/// translation byte-identical to off. GPU-RECOMPILE-3 priority 0b (12-11 21:2x, MEASURED: the
/// same exe's `split-loop` and off launches had translator c3a5b13e.. vs ece4a6ad.. and the off
/// launch queued 52,019 pipelines): such a form stays out of every key.
pub fn repack_form_changes_own(form: u8) -> bool {
    form == REPACK_ON
}

/// [`repack_form_changes_own`] of this run's form: whether `emit/mesh_repack.rs` runs in a
/// program's own translation (`crate::switched_sources`).
pub fn repack_changes_own() -> bool {
    repack_form_changes_own(repack())
}

/// Whether the repack can change `native`: a mesh program (the declaration it lowers and
/// the data it repacks are a mesh program's alone), and only under a form that changes a
/// program's own translation ([`repack_form_changes_own`]).
pub fn repack_may_change(native: &crate::native::NativeProgram) -> bool {
    repack_changes_own() && matches!(native.io, crate::native::StageIo::Ms(_))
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

thread_local! {
    /// GPU-RECOMPILE-3 route 2 alone (`super::translate_mesh_loop`, the loop-only family of
    /// `LARP_MESH_REPACK=split-loop`): this translation runs `LARP_MESH_LOOP`'s form whatever the
    /// switch says. None: the switch decides.
    static MESH_FORCE: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with `LARP_MESH_LOOP` read as `form` on this thread (the loop-only translation).
pub(crate) fn with_mesh_loop_forced<R>(form: u8, f: impl FnOnce() -> R) -> R {
    let old = MESH_FORCE.replace(Some(form));
    let r = f();
    MESH_FORCE.set(old);
    r
}

/// `LARP_MESH_LOOP`'s form ([`MESH_OFF`], [`MESH_LOOP`]).
pub fn mesh_loop() -> u8 {
    #[cfg(test)]
    if let Some(form) = MESH_OVERRIDE.get() {
        return form;
    }
    if let Some(form) = MESH_FORCE.get() {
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
    let form = *FORM.get_or_init(|| parse_f16(std::env::var("LARP_F16_NATIVE").ok().as_deref()));
    // `LARP_NATIVE_IR`: a listed program's narrowings take the exact add form.
    if form == F16_BITS && native_ir_current() {
        return F16_ADD;
    }
    // `LARP_RECOMPILE=best`: the program's chosen form (the f16 form only where unset)
    match best_current() {
        Some(b) if form == F16_BITS => b.0,
        _ => form,
    }
}

/// `LARP_LEGACY_MUL_PROVE` set and not `0` (or the program being translated is listed in
/// `LARP_NATIVE_IR`).
pub fn legacy_mul_prove() -> bool {
    if let Some((_, legacy, _)) = overridden() {
        return legacy;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_on(std::env::var("LARP_LEGACY_MUL_PROVE").ok().as_deref())) || native_ir_current() || best_current().is_some_and(|b| b.1)
}

/// `LARP_NATIVE_IR` (GPU-RECOMPILE-1): a comma list of programs (hashes as the layer names
/// them, 16 hex digits, or a prefix of at least 8) whose translation is made with every
/// exact pass of the translator on: the legacy-multiply guard proof, the max/min fix proof,
/// the buffer-clamp proof, the uniform recovery (`LARP_UNIFORM`), the dominated rereads
/// (`LARP_XLATE_LOADS=dom`), and the f16 add form where `LARP_F16_NATIVE` is unset (each
/// exact by construction: the program's own translation with only provably identical values
/// replaced, so it keeps the translation's operations and their rounding). It is the native
/// form made from the translator's IR, per program, with no decompiler. Not in
/// `crate::SWITCHES`: it enters only the listed programs' keys (`by_hash::rules_for`, with
/// the code of the passes), so every other program keeps its kept translation. Unset or
/// empty: no program listed, byte-identical translations and keys.
pub fn native_ir_listed(h: u64) -> bool {
    #[cfg(test)]
    if let Some(t) = NATIVE_IR_OVERRIDE.get() {
        return t == h;
    }
    static LIST: OnceLock<Vec<String>> = OnceLock::new();
    let list = LIST.get_or_init(|| parse_native_ir(std::env::var("LARP_NATIVE_IR").ok().as_deref()));
    if list.is_empty() || h == 0 {
        return false;
    }
    let name = format!("{h:016x}");
    list.iter().any(|p| name.starts_with(p.as_str()))
}

pub(crate) fn parse_native_ir(v: Option<&str>) -> Vec<String> {
    v.unwrap_or("")
        .split([',', ' ', ';'])
        .map(|p| p.trim().trim_start_matches("0x").to_ascii_lowercase())
        .filter(|p| (8..=16).contains(&p.len()) && p.chars().all(|c| c.is_ascii_hexdigit()))
        .collect()
}

/// Listed programs translated with the exact passes since the start (distinct; a positive
/// control: 0 with programs listed means none of them was translated, not that none ran).
static NATIVE_IR_SEEN: std::sync::Mutex<Option<std::collections::HashSet<u64>>> = std::sync::Mutex::new(None);

/// Whether the program being translated on this thread is listed in `LARP_NATIVE_IR`.
fn native_ir_current() -> bool {
    let h = super::by_hash::current_hash();
    if !native_ir_listed(h) {
        return false;
    }
    if let Ok(mut seen) = NATIVE_IR_SEEN.lock() {
        seen.get_or_insert_with(Default::default).insert(h);
    }
    true
}

/// Distinct `LARP_NATIVE_IR` programs translated with the exact passes since the start.
pub fn native_ir_count() -> usize {
    NATIVE_IR_SEEN.lock().map_or(0, |s| s.as_ref().map_or(0, |s| s.len()))
}

#[cfg(test)]
thread_local! {
    static NATIVE_IR_OVERRIDE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// While alive, `LARP_NATIVE_IR` lists exactly `hash` on this thread.
#[cfg(test)]
pub(crate) struct NativeIrOverride(Option<u64>);

#[cfg(test)]
impl NativeIrOverride {
    pub(crate) fn set(hash: u64) -> Self {
        Self(NATIVE_IR_OVERRIDE.replace(Some(hash)))
    }
}

#[cfg(test)]
impl Drop for NativeIrOverride {
    fn drop(&mut self) {
        NATIVE_IR_OVERRIDE.set(self.0);
    }
}

/// `LARP_XLATE_LOADS`'s passes ([`LOADS_WIDE`], [`LOADS_DOM`]).
pub fn xlate_loads() -> u32 {
    if let Some((_, _, loads)) = overridden() {
        return loads;
    }
    static BITS: OnceLock<u32> = OnceLock::new();
    let bits = *BITS.get_or_init(|| parse_loads(std::env::var("LARP_XLATE_LOADS").ok().as_deref()));
    // `LARP_NATIVE_IR`: a listed program's dominated rereads give the earlier read's value
    // (exact: the same place, no write between).
    let bits = bits | best_current().map_or(0, |b| b.2);
    if native_ir_current() { bits | LOADS_DOM } else { bits }
}

/// `LARP_MAXMIN_PROVE` and `LARP_CLAMP_PROVE` (GPU-RECOMPILE-1, `bitcode/spec.rs`), as
/// bits of [`SpecOverride`].
pub const SPEC_MAXMIN: u32 = 1;
pub const SPEC_CLAMP: u32 = 2;
/// `LARP_UNIFORM` as a bit of [`SpecOverride`].
pub const SPEC_UNIFORM: u32 = 4;
/// `LARP_REMAT=1` / `=2` as bits of [`SpecOverride`] (GPU-RECOMPILE-2).
pub const SPEC_REMAT_I1: u32 = 8;
pub const SPEC_REMAT_CHEAP: u32 = 16;
/// `LARP_LOAD_SPEC` and `LARP_LOOP_PREFETCH` as bits of [`SpecOverride`] (GPU-RECOMPILE-2).
pub const SPEC_LOAD_SPEC: u32 = 32;
pub const SPEC_PREFETCH: u32 = 64;
/// `LARP_LOOP_PREFETCH=2` as a bit of [`SpecOverride`] (GPU-RECOMPILE-2).
pub const SPEC_PREFETCH2: u32 = 128;
/// The switch bits of [`SpecOverride`] (the rest are test-only probes and plants).
const SPEC_SWITCHES: u32 = SPEC_MAXMIN | SPEC_CLAMP | SPEC_UNIFORM | SPEC_REMAT_I1 | SPEC_REMAT_CHEAP | SPEC_LOAD_SPEC | SPEC_PREFETCH | SPEC_PREFETCH2 | SPEC_SINK | SPEC_SINK_READS | SPEC_PREFETCH3;
/// Tests only, never a switch (the device differential's controls; read through
/// [`spec_test_bits`], 0 outside tests): every legacy-multiply guard left out, proved or
/// not (an upper bound of the guard's cost on the card, NOT exact; needs
/// `LARP_LEGACY_MUL_PROVE`'s pass to run).
pub const SPEC_PROBE_LEGACY: u32 = 1 << 8;
/// Tests only: every max/min fix left out, proved or not (upper bound, NOT exact).
pub const SPEC_PROBE_MAXMIN: u32 = 1 << 9;
/// `LARP_SINK=1` / `=2` as bits of [`SpecOverride`] (GPU-RECOMPILE-2).
pub const SPEC_SINK: u32 = 1 << 10;
pub const SPEC_SINK_READS: u32 = 1 << 11;
/// `LARP_LOOP_PREFETCH=3` (form 2 within a register budget) as a bit of [`SpecOverride`].
pub const SPEC_PREFETCH3: u32 = 1 << 12;
/// Tests only (GPU-RECOMPILE-2 route 1): the mesh program translated at the 64/64 declaration
/// `LARP_MESH_REPACK` drives (`RepackOverride`), on the harness's synthetic data: the timing
/// ceiling of the output-allocation step, NOT exact where a group's counts pass 64.
pub const SPEC_PROBE_DECL64: u32 = 1 << 13;
/// Tests only (GPU-RECOMPILE-2 route 1): the mesh program translated with `LARP_MESH_LOOP` on
/// (`MeshOverride`), alone or with [`SPEC_PROBE_DECL64`]: route 1 needs both the register and
/// the output-allocation limit lifted (LARP-SHADER-2 B2: MESH_LOOP alone kept 6-9% occupancy).
pub const SPEC_PROBE_MESHLOOP: u32 = 1 << 14;
/// Tests only: each site a pass leaves out is also made wrong (the must-fail control).
pub const SPEC_PLANT: u32 = 1 << 16;

#[cfg(test)]
thread_local! {
    static SPEC_OVERRIDE: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// While alive, `LARP_MAXMIN_PROVE` / `LARP_CLAMP_PROVE` read as the bits given on this
/// thread, and the test-only probe and plant bits are set.
#[cfg(test)]
pub(crate) struct SpecOverride(Option<u32>);

#[cfg(test)]
impl SpecOverride {
    pub(crate) fn set(bits: u32) -> Self {
        Self(SPEC_OVERRIDE.replace(Some(bits)))
    }
}

#[cfg(test)]
impl Drop for SpecOverride {
    fn drop(&mut self) {
        SPEC_OVERRIDE.set(self.0);
    }
}

#[cfg(test)]
fn spec_overridden() -> Option<u32> {
    SPEC_OVERRIDE.get()
}

#[cfg(not(test))]
fn spec_overridden() -> Option<u32> {
    None
}

/// The test-only probe and plant bits ([`SPEC_PROBE_LEGACY`], [`SPEC_PROBE_MAXMIN`],
/// [`SPEC_PLANT`]); always 0 outside tests.
pub fn spec_test_bits() -> u32 {
    spec_overridden().unwrap_or(0) & !SPEC_SWITCHES
}

/// `LARP_MAXMIN_PROVE` set and not `0`.
pub fn maxmin_prove() -> bool {
    if let Some(bits) = spec_overridden() {
        return bits & SPEC_MAXMIN != 0;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_on(std::env::var("LARP_MAXMIN_PROVE").ok().as_deref())) || native_ir_current() || best_bit(SPEC_MAXMIN)
}

/// `LARP_CLAMP_PROVE` set and not `0`.
pub fn clamp_prove() -> bool {
    if let Some(bits) = spec_overridden() {
        return bits & SPEC_CLAMP != 0;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_on(std::env::var("LARP_CLAMP_PROVE").ok().as_deref())) || native_ir_current() || best_bit(SPEC_CLAMP)
}

/// `LARP_UNIFORM` set and not `0` (or the program being translated is listed in
/// `LARP_NATIVE_IR`).
pub fn uniform_recover() -> bool {
    if let Some(bits) = spec_overridden() {
        return bits & SPEC_UNIFORM != 0;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_on(std::env::var("LARP_UNIFORM").ok().as_deref())) || native_ir_current() || best_bit(SPEC_UNIFORM)
}

/// `LARP_REMAT`'s forms (GPU-RECOMPILE-2, `bitcode/remat.rs`): `1` compares and `i1` logic,
/// `2` also casts and integer ALU with a constant operand; unset, `0` or anything else: 0
/// (off, nothing runs).
pub fn remat_forms() -> u32 {
    use super::bitcode::remat::{REMAT_CHEAP, REMAT_I1};
    if let Some(bits) = spec_overridden() {
        return (if bits & SPEC_REMAT_I1 != 0 { REMAT_I1 } else { 0 }) | (if bits & SPEC_REMAT_CHEAP != 0 { REMAT_I1 | REMAT_CHEAP } else { 0 });
    }
    static FORMS: OnceLock<u32> = OnceLock::new();
    let forms = *FORMS.get_or_init(|| parse_remat(std::env::var("LARP_REMAT").ok().as_deref()));
    forms | if best_bit(SPEC_REMAT_CHEAP) { REMAT_I1 | REMAT_CHEAP } else if best_bit(SPEC_REMAT_I1) { REMAT_I1 } else { 0 }
}

pub(crate) fn parse_remat(v: Option<&str>) -> u32 {
    use super::bitcode::remat::{REMAT_CHEAP, REMAT_I1};
    match v.map(str::trim) {
        Some("1" | "i1") => REMAT_I1,
        Some("2" | "cheap") => REMAT_I1 | REMAT_CHEAP,
        _ => 0,
    }
}

/// Whether `bitcode/remat.rs`'s code runs (`LARP_REMAT`).
pub fn remat_code_runs() -> bool {
    remat_forms() != 0
}

/// (values read in another block, copies made, reading blocks left alone) since the start;
/// 0 seen when off.
pub fn remat_counts() -> (u64, u64, u64) {
    super::bitcode::remat::counts()
}

/// `LARP_SINK`'s forms (GPU-RECOMPILE-2, `bitcode/sink.rs`): `1` instructions without
/// effect, `2` (or `reads`) also reads of read-only heap views; unset, `0` or anything else:
/// 0 (off, nothing runs).
pub fn sink_forms() -> u32 {
    use super::bitcode::sink::{SINK_PURE, SINK_READS};
    let of = |bits: u32| if bits & SPEC_SINK_READS != 0 { SINK_PURE | SINK_READS } else if bits & SPEC_SINK != 0 { SINK_PURE } else { 0 };
    if let Some(bits) = spec_overridden() {
        return of(bits);
    }
    static FORMS: OnceLock<u32> = OnceLock::new();
    let forms = *FORMS.get_or_init(|| parse_sink(std::env::var("LARP_SINK").ok().as_deref()));
    forms | if best_bit(SPEC_SINK_READS) { SINK_PURE | SINK_READS } else if best_bit(SPEC_SINK) { SINK_PURE } else { 0 }
}

pub(crate) fn parse_sink(v: Option<&str>) -> u32 {
    use super::bitcode::sink::{SINK_PURE, SINK_READS};
    match v.map(str::trim) {
        Some("1" | "pure") => SINK_PURE,
        Some("2" | "reads") => SINK_PURE | SINK_READS,
        _ => 0,
    }
}

/// Whether `bitcode/sink.rs`'s code runs (`LARP_SINK`).
pub fn sink_code_runs() -> bool {
    sink_forms() != 0
}

/// (candidates seen, moved to another block, moved down in their block) since the start; 0
/// seen when off.
pub fn sink_counts() -> (u64, u64, u64) {
    super::bitcode::sink::counts()
}

/// `LARP_SINK` refusals since the start, by reason.
pub fn sink_refusals() -> Vec<(&'static str, u64)> {
    super::bitcode::sink::refusals()
}

/// `LARP_LOAD_SPEC` set and not `0` (GPU-RECOMPILE-2, `bitcode/latency.rs`).
pub fn load_spec() -> bool {
    if let Some(bits) = spec_overridden() {
        return bits & SPEC_LOAD_SPEC != 0;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_on(std::env::var("LARP_LOAD_SPEC").ok().as_deref())) || best_bit(SPEC_LOAD_SPEC)
}

/// `LARP_LOOP_PREFETCH` set and not `0` (GPU-RECOMPILE-2, `bitcode/latency.rs`).
pub fn loop_prefetch() -> bool {
    loop_prefetch_form() != 0
}

/// `LARP_LOOP_PREFETCH`'s form: `2` (or `deps`) 2, any other value set and not `0` 1,
/// unset 0 (GPU-RECOMPILE-2, `bitcode/latency.rs`).
pub fn loop_prefetch_form() -> u32 {
    if let Some(bits) = spec_overridden() {
        return if bits & SPEC_PREFETCH3 != 0 { 3 } else if bits & SPEC_PREFETCH2 != 0 { 2 } else { u32::from(bits & SPEC_PREFETCH != 0) };
    }
    static FORM: OnceLock<u32> = OnceLock::new();
    let form = *FORM.get_or_init(|| parse_prefetch(std::env::var("LARP_LOOP_PREFETCH").ok().as_deref()));
    form.max(if best_bit(SPEC_PREFETCH3) { 3 } else if best_bit(SPEC_PREFETCH2) { 2 } else { u32::from(best_bit(SPEC_PREFETCH)) })
}

pub(crate) fn parse_prefetch(v: Option<&str>) -> u32 {
    match v.map(str::trim) {
        Some("2" | "deps") => 2,
        Some("3" | "budget") => 3,
        v => u32::from(parse_on(v)),
    }
}

// ---- LARP_RECOMPILE=best (GPU-RECOMPILE-2, the user's 'best of both worlds') ----

/// A switch set as the tests and the `best` table write it ([`parse_set`]): (f16 form,
/// legacy proof, `LARP_XLATE_LOADS` bits, spec bits).
pub type Set = (u8, bool, u32, u32);

/// A switch set from its text: comma / `+` / space separated names, each optionally
/// `=value`: `legacy`, `maxmin`, `clamp`, `uniform`, `ir` (the `LARP_NATIVE_IR` form: legacy,
/// maxmin, clamp, uniform, dominated rereads, the f16 add form), `f16=<form>`,
/// `loads=<wide|dom|all>`, `remat` / `remat=2`, `sink` / `sink=2`, `loadspec`, `prefetch` / `prefetch=2` / `prefetch=3`; with `probes`, also
/// the test-only `probe-legacy` / `probe-maxmin` / `probe-decl64` / `probe-meshloop` (timing probes). An unknown name is an error.
pub(crate) fn parse_set(text: &str, probes: bool) -> Result<Set, String> {
    let (mut f16, mut legacy, mut loads, mut spec) = (F16_BITS, false, 0u32, 0u32);
    for part in text.split([',', '+', ' ']).map(str::trim).filter(|p| !p.is_empty()) {
        let (name, value) = part.split_once('=').unwrap_or((part, "1"));
        match name {
            "legacy" => legacy = value != "0",
            "maxmin" => spec |= SPEC_MAXMIN,
            "clamp" => spec |= SPEC_CLAMP,
            "uniform" => spec |= SPEC_UNIFORM,
            "ir" => {
                legacy = true;
                spec |= SPEC_MAXMIN | SPEC_CLAMP | SPEC_UNIFORM;
                loads |= LOADS_DOM;
                f16 = F16_ADD;
            }
            "f16" => f16 = parse_f16(Some(value)),
            "loads" => loads |= parse_loads(Some(value)),
            "remat" => spec |= if value == "2" { SPEC_REMAT_CHEAP } else { SPEC_REMAT_I1 },
            "loadspec" => spec |= SPEC_LOAD_SPEC,
            "sink" => spec |= if value == "2" { SPEC_SINK_READS } else { SPEC_SINK },
            "prefetch" => spec |= match value { "3" => SPEC_PREFETCH3, "2" => SPEC_PREFETCH2, _ => SPEC_PREFETCH },
            "probe-legacy" if probes => {
                legacy = true;
                spec |= SPEC_PROBE_LEGACY;
            }
            "probe-maxmin" if probes => spec |= SPEC_MAXMIN | SPEC_PROBE_MAXMIN,
            "probe-decl64" if probes => spec |= SPEC_PROBE_DECL64,
            "probe-meshloop" if probes => spec |= SPEC_PROBE_MESHLOOP,
            other => return Err(format!("unknown switch {other:?} in {text:?}")),
        }
    }
    Ok((f16, legacy, loads, spec))
}

/// The table `LARP_RECOMPILE=best` reads (`emit/recompile_best.txt`, generated from the
/// device timings by `tools/native-gen/recompile_best.py`): a program a line, `<16 hex
/// digits> <set>` and the measured evidence after `#`. A program is listed only with the
/// fastest combination that was bit-equal on the device (0 ULP, plant caught) and timed
/// faster than its translation; a program not listed keeps its translation.
pub const BEST_TABLE: &str = include_str!("recompile_best.txt");

/// The table's entries; a line that does not parse is left out and said once.
pub(crate) fn parse_best(text: &str) -> Vec<(u64, Set)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((h, set)) = line.split_once(char::is_whitespace) else { continue };
        match (u64::from_str_radix(h.trim(), 16), parse_set(set, false)) {
            (Ok(h), Ok(set)) if h != 0 => out.push((h, set)),
            (h, set) => eprintln!("larp-shader: LARP_RECOMPILE table line {line:?} left out: {:?} {:?}", h.err(), set.err()),
        }
    }
    out
}

/// `LARP_RECOMPILE=best`: each program listed in [`BEST_TABLE`] is translated with its
/// chosen set (on top of whatever the global switches say); unset or any other value: no
/// program changes. Not in `crate::SWITCHES`: it enters only the listed programs' keys
/// (`by_hash::best_keyed`), so every other program keeps its kept translation.
pub fn recompile_best_on() -> bool {
    #[cfg(test)]
    if let Some(t) = BEST_OVERRIDE.get() {
        return t.is_some();
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| matches!(std::env::var("LARP_RECOMPILE").ok().as_deref().map(str::trim), Some("best")))
}

/// The chosen set of program `h` under `LARP_RECOMPILE=best`, if listed.
pub fn best_set(h: u64) -> Option<Set> {
    if h == 0 || !recompile_best_on() {
        return None;
    }
    #[cfg(test)]
    if let Some(Some((t, set))) = BEST_OVERRIDE.get() {
        return (t == h).then_some(set);
    }
    static TABLE: OnceLock<std::collections::HashMap<u64, Set>> = OnceLock::new();
    TABLE.get_or_init(|| parse_best(BEST_TABLE).into_iter().collect()).get(&h).copied()
}

/// Listed programs translated with their chosen set since the start (distinct; the positive
/// control: 0 with `best` on means no listed program was translated, not that none ran).
static BEST_SEEN: std::sync::Mutex<Option<std::collections::HashSet<u64>>> = std::sync::Mutex::new(None);

/// The chosen set of the program being translated on this thread, if any.
fn best_current() -> Option<Set> {
    let h = super::by_hash::current_hash();
    let set = best_set(h)?;
    if let Ok(mut seen) = BEST_SEEN.lock() {
        seen.get_or_insert_with(Default::default).insert(h);
    }
    Some(set)
}

fn best_bit(bit: u32) -> bool {
    best_current().is_some_and(|b| b.3 & bit != 0)
}

/// Distinct `LARP_RECOMPILE=best` programs translated with their chosen set since the start.
pub fn best_count() -> usize {
    BEST_SEEN.lock().map_or(0, |s| s.as_ref().map_or(0, |s| s.len()))
}

#[cfg(test)]
thread_local! {
    static BEST_OVERRIDE: std::cell::Cell<Option<Option<(u64, Set)>>> = const { std::cell::Cell::new(None) };
}

/// While alive, `LARP_RECOMPILE=best` is on with a table of exactly `hash -> set` on this thread.
#[cfg(test)]
pub(crate) struct BestOverride(Option<Option<(u64, Set)>>);

#[cfg(test)]
impl BestOverride {
    pub(crate) fn set(hash: u64, set: Set) -> Self {
        Self(BEST_OVERRIDE.replace(Some(Some((hash, set)))))
    }
}

#[cfg(test)]
impl Drop for BestOverride {
    fn drop(&mut self) {
        BEST_OVERRIDE.set(self.0);
    }
}

/// Whether `bitcode/latency.rs`'s code runs (`LARP_LOAD_SPEC` or `LARP_LOOP_PREFETCH`).
pub fn latency_code_runs() -> bool {
    load_spec() || loop_prefetch()
}

/// Whether any code of `bitcode/latency.rs` runs: its passes, or `LARP_SINK`, which reads
/// its read helpers (so the file is in the key whenever either runs).
pub fn latency_file_runs() -> bool {
    latency_code_runs() || sink_code_runs()
}

/// (reads seen, reads issued above their branch, loop reads seen, next-step reads issued)
/// since the start; 0 seen when off.
pub fn latency_counts() -> (u64, u64, u64, u64) {
    super::bitcode::latency::counts()
}

/// `LARP_LOAD_SPEC` / `LARP_LOOP_PREFETCH` refusals since the start, by reason.
pub fn latency_refusals() -> Vec<(&'static str, u64)> {
    super::bitcode::latency::refusals()
}

/// Whether `bitcode/uniform.rs`'s code runs (`LARP_UNIFORM`).
pub fn uniform_code_runs() -> bool {
    uniform_recover()
}

/// (reads seen by `LARP_UNIFORM`'s pass, read components marked uniform, branches marked,
/// wave tests folded) since the start; 0 seen when off.
pub fn uniform_counts() -> (u64, u64, u64, u64) {
    super::bitcode::uniform::counts()
}

/// Whether `bitcode/legacy.rs`'s code runs: its own pass, or `LARP_MAXMIN_PROVE`'s,
/// which reads its facts (the file is in the translator's key exactly then).
pub fn legacy_code_runs() -> bool {
    legacy_mul_prove() || maxmin_prove()
}

/// Whether `bitcode/spec.rs`'s code runs (`LARP_MAXMIN_PROVE` or `LARP_CLAMP_PROVE`).
pub fn spec_code_runs() -> bool {
    maxmin_prove() || clamp_prove()
}

/// (max/min fixes seen by `LARP_MAXMIN_PROVE`'s pass, left out, buffer clamps seen by
/// `LARP_CLAMP_PROVE`'s pass, left out) since the start; 0 seen when off.
pub fn spec_counts() -> (u64, u64, u64, u64) {
    super::bitcode::spec::counts()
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

    #[test]
    fn native_ir_lists_parse() {
        assert!(parse_native_ir(None).is_empty());
        assert!(parse_native_ir(Some("")).is_empty());
        assert_eq!(parse_native_ir(Some("87df99711607dd60, 0xDF4B2C77")), vec!["87df99711607dd60", "df4b2c77"]);
        // Too short, too long, not hex: ignored (a typo lists nothing rather than everything).
        assert!(parse_native_ir(Some("87df,87df99711607dd6000,zzzzzzzz")).is_empty());
    }

    /// `LARP_NATIVE_IR` is not a global switch of the key: it enters the listed programs'
    /// keys only (`by_hash::rules_for`).
    #[test]
    fn native_ir_is_not_a_global_switch() {
        assert!(!crate::SWITCHES.contains(&"LARP_NATIVE_IR"));
    }

    /// The switches decided per program are switches of the cache key, and the three whose
    /// effect is known only after translation are not among them (they stay in every
    /// program's key).
    #[test]
    fn per_program_switches_are_cache_switches_and_only_mesh_loop() {
        for name in PER_PROGRAM {
            assert!(crate::SWITCHES.contains(name), "{name} is not in larp_shader::SWITCHES");
        }
        for name in ["LARP_F16_NATIVE", "LARP_LEGACY_MUL_PROVE", "LARP_XLATE_LOADS", "LARP_MAXMIN_PROVE", "LARP_CLAMP_PROVE", "LARP_UNIFORM", "LARP_REMAT", "LARP_LOAD_SPEC", "LARP_LOOP_PREFETCH", "LARP_SINK"] {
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

    /// GPU-RECOMPILE-3 priority 0b: `LARP_MESH_REPACK` at a form that leaves every program's own
    /// translation as off (census, variant, split, split-loop) is keyed as unset, and the
    /// translator's digest under it is the digest with the switch off; `on`, which lowers mesh
    /// programs in place, stays in (the must-fail twin: were it keyed as unset, a program it
    /// changes would be served its off entry).
    #[test]
    fn repack_forms_that_change_no_program_leave_every_key() {
        use std::ffi::OsString;
        for v in ["split", "split-loop", "4", "5", "census", "2", "variant", "3", "", "nonsense"] {
            assert_eq!(crate::key_value("LARP_MESH_REPACK", Some(OsString::from(v))), None, "{v}");
        }
        for v in ["1", "on", "repack", " ON "] {
            assert_eq!(crate::key_value("LARP_MESH_REPACK", Some(OsString::from(v))), Some(OsString::from(v)), "{v}: must stay in the key");
        }
        assert_eq!(crate::key_value("LARP_MESH_REPACK", None), None);
        // other switches pass through, whatever their value
        for name in ["LARP_MESH_LOOP", "LARP_REMAT", "LARP_SINK"] {
            assert_eq!(crate::key_value(name, Some(OsString::from("split"))), Some(OsString::from("split")), "{name}");
        }
        // the translator's digest: split / split-loop / census / variant = off; on differs
        let digest = |form: u8| {
            let _o = RepackOverride::set(form);
            crate::digest_of(crate::sources())
        };
        let off = digest(REPACK_OFF);
        for form in [REPACK_SPLIT, REPACK_SPLIT_LOOP, REPACK_CENSUS, REPACK_VARIANT] {
            assert_eq!(digest(form), off, "form {form} changed the translator's digest (every program's key)");
            assert!(!repack_form_changes_own(form));
        }
        assert_ne!(digest(REPACK_ON), off, "must fail: `on` runs emit/mesh_repack.rs in the translation");
        assert!(repack_form_changes_own(REPACK_ON));
    }

    /// Every switch is part of what a kept translation was made with.
    #[test]
    fn every_switch_is_in_the_cache_key() {
        for name in ["LARP_F16_NATIVE", "LARP_LEGACY_MUL_PROVE", "LARP_XLATE_LOADS", "LARP_MESH_LOOP", "LARP_MAXMIN_PROVE", "LARP_CLAMP_PROVE", "LARP_UNIFORM", "LARP_REMAT", "LARP_LOAD_SPEC", "LARP_LOOP_PREFETCH", "LARP_SINK"] {
            assert!(crate::SWITCHES.contains(&name), "{name} is not in larp_shader::SWITCHES");
        }
    }
}
