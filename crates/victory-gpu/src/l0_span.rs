//! The L0 direct-send span gate (contract PB-14), as one self-contained
//! predicate that production calls and Verus verifies in place.
//!
//! [`l0_span_allowed`] decides whether a title buffer `[start, start + len)`
//! may carry a heap opened straight on title memory for the low L0 DMA path
//! ([`crate::shadow`]): the span must be at least [`L0_DMA_MIN`] bytes and
//! its exclusive end must sit at or below the top of the 32-bit graphics
//! reservation (4 GiB). It is pure span arithmetic. The switch, the
//! GPU-read-only test and the placement eligibility (`VirtualQuery` through
//! `crate::inplace::place_part`, contract PB-6) are checked by the caller and
//! are NOT part of this predicate or its specification.
//!
//! # Verification (machine-integer refinement, no second implementation)
//!
//! The executable body below is the production function; there is no
//! verification-only twin. Under `cfg(verus)` the same body is checked by
//! Verus against [`span_ok_math`], an architectural specification over
//! unbounded integers (`int`): `len >= 16 MiB && start + len <= 2^32`. The
//! abstraction function is the `u64 -> int` cast (total and injective on the
//! u64 range). Because the spec bounds `start + len` by `2^32` over unbounded
//! integers, overflow is ruled out mathematically; no machine integers appear
//! in the spec. This matches the Lean architectural spec (unbounded Nat/int);
//! the tie is spec-to-spec, not implementation-to-implementation.
//!
//! Two toolchains: production builds on the crate's own toolchain with
//! `cfg(verus)` OFF (the ghost items and the `vstd` import are cfg-gated out,
//! the `proof!` block expands to nothing, so the module is ordinary
//! dependency-free Rust); verification runs `verus --cfg verus --crate-type
//! lib` on this file with the 1.100.0 toolchain. Ghost code is erased and
//! adds no runtime cost.
//!
//! # Semantics preservation of the body
//!
//! The body uses `match start.checked_add(len) { Some(end) => ..., None =>
//! false }` in place of the former `.is_some_and(|end| ...)`. These are
//! definitionally equal: the standard library implements
//! `Option::is_some_and(self, f)` as exactly `match self { Some(x) => f(x),
//! None => false }`. The rewrite adds no external axiom (the `is_some_and`
//! route would need an `assume_specification`, absent from vstd at this
//! release); `checked_add` keeps its vstd specification.
//!
//! # External assumptions (audited)
//!
//! - [`L0_DMA_MIN`] is the compile-time constant `16 << 20` = 16 MiB =
//!   `0x100_0000`; its value is PROVEN to the solver by a `bit_vector` hint,
//!   not assumed. The `1 << 32` bound is likewise proven equal to `2^32`.
//! - exec `u64` is Rust `u64` as compiled by rustc; spec arithmetic is
//!   unbounded via `as int`. `checked_add`/`wrapping_add` carry vstd
//!   `assume_specification`s (trusted upstream).
//! - Trusted computing base: Verus (VIR) + bundled Z3 + rustc semantics +
//!   vstd specifications. No new `assume_specification` is introduced here.
//! - PB-6 placement eligibility is outside this predicate (see above).

#[cfg(verus)]
use vstd::prelude::*;

#[cfg(verus)]
verus! {
    /// Architectural specification over unbounded integers (the Lean-side
    /// contract shape): whole span inside the 32-bit reservation, minimum
    /// length, no overflow. `open` so the postcondition unfolds to inline
    /// arithmetic.
    pub open spec fn span_ok_math(start: int, len: int) -> bool {
        len >= 0x100_0000 && start + len <= 0x1_0000_0000
    }

    /// Positive control on the specification itself (both-witnesses rule):
    /// the spec admits an exclusive end of exactly 2^32, and refuses
    /// one-past, overflow, and a length below the floor. Guards against a
    /// vacuous specification.
    proof fn boundary_witness() {
        assert(span_ok_math(0x1_0000_0000int - 0x100_0000int, 0x100_0000int));
        assert(!span_ok_math(0x1_0000_0000int - 0x100_0000int, 0x100_0000int + 1));
        assert(!span_ok_math(1int, u64::MAX as int));
        assert(!span_ok_math(0int, 0x100_0000int - 1));
    }
}

// Ordinary-build stub: with `cfg(verus)` off there is no vstd, so `proof!`
// expands to nothing and the ghost hints below cost nothing at runtime.
#[cfg(not(verus))]
macro_rules! proof { ($($tt:tt)*) => {}; }

/// The smallest title buffer `VICTORY_LOW_L0_DMA` opens a heap on (16 MiB:
/// opening locks the range into the PC's memory).
///
/// `pub` (rather than `pub(crate)`) because Verus reveals an annotated
/// constant through an open proxy, which requires `pub`; the module itself
/// is private, so the effective visibility is crate-only.
#[cfg_attr(verus, verus_spec)]
pub const L0_DMA_MIN: u64 = 16 << 20;

/// Whether `[start, start + len)` may carry a low L0 DMA heap: at least
/// [`L0_DMA_MIN`] bytes and exclusive end at or below 4 GiB (PB-14). Pure
/// span arithmetic; the caller checks the switch, GPU-RO and placement.
///
/// Verified in place against [`span_ok_math`] under `cfg(verus)`; the ghost
/// `proof!` hints and the postcondition are erased in the ordinary build.
#[cfg_attr(verus, verus_spec(b =>
    ensures b == span_ok_math(start as int, len as int),
))]
pub(crate) fn l0_span_allowed(start: u64, len: u64) -> bool {
    proof! {
        assert((1u64 << 32) == 0x1_0000_0000u64) by (bit_vector);
        assert(L0_DMA_MIN == 0x100_0000u64) by (bit_vector);
    }
    len >= L0_DMA_MIN && match start.checked_add(len) {
        Some(end) => end <= (1 << 32),
        None => false,
    }
}
