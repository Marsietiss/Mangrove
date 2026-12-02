# L5 status: what has actually been verified about the production code

The verification levels are defined in `lean-revision-2.md`. L5 means machine-checked
implementation refinement: a proof that the ACTUAL production code preserves the architectural
specification. It is not code inspection, not a passing test, and not a Lean re-implementation
proved equivalent to a model.

## Established

| function | commit | evidence | scope |
|---|---|---|---|
| `l0_span_allowed` (`crates/victory-gpu/src/l0_span.rs`) | `8c2ad1e`, merged `6622266e6` | (d) machine-checked refinement, Verus / Z3 on the production function in place | this function ONLY |

Three lines of executable code plus its constant. That is the whole L5 surface today, and it is
reported at that scale deliberately: the metric is the amount of production code whose
correctness is established, not the number of theorems proved.

### What was proved
The production function is annotated in place; there is no verification-only twin. Its
postcondition is `b == span_ok_math(start as int, len as int)` where
`span_ok_math(start, len) = len >= 16 MiB && start + len <= 2^32` over UNBOUNDED integers, and
the abstraction function is the `u64 -> int` cast. The ensures clause is universally quantified
over all u64 inputs (no `requires`), so overflow and boundary cases are covered, not sampled.
Because the spec bounds `start + len` by `2^32` over unbounded integers, overflow is ruled out
mathematically; no machine integers appear in the specification.

Lean remains the architectural specification and is unchanged. The cross-language tie is
spec-statement to spec-statement, not implementation equivalence, so there is no second
implementation of the algorithm to keep in sync.

### The four conditions, independently reviewed
1. Targets an actual production function, not a rewritten equivalent. The executable body is
   token-identical under the ordinary build and under verification, and its compiled machine
   code is instruction-identical to the original `is_some_and` body.
2. The concrete-to-abstract relationship is explicit: the `u64 -> int` cast, stated.
3. A deliberately broken implementation fails verification. Four mutants (the old open-coded
   start check, a strict `<` bound, a wrapping add, a dropped minimum-length floor) each fail
   the postcondition with the proof hints intact, and a wrong-specification control also fails.
   A boundary witness proves the spec admits an exclusive end of exactly 2^32 and refuses
   one-past, overflow and below-floor.
4. Every external assumption is documented and audited: the constant values are proven to the
   solver by `bit_vector` hints rather than assumed; `checked_add` / `wrapping_add` carry
   upstream vstd specifications; the trusted base is Verus VIR + Z3 + rustc semantics + vstd.
   No new `assume_specification` is introduced.

Ordinary build exit 0 with no new warnings; 25 lib tests pass, 0 fail, 2 ignored, including the
boundary test that fails against the old predicate. Ghost symbols are absent from the rlib and
the exe while the executable function is present, so the annotations add no runtime cost.

### Explicitly NOT established
- Not L5 for the caller (`try_open_low_l0_dma`), which checks the switch, the GPU-read-only test
  and PB-6 placement eligibility. Those are outside this predicate and its specification.
- Not L5 for the allocation subsystem, the crate, or any other function.
- Full-crate `cargo verus verify` was NOT RUN.
- The cross-language spec tie is inspection-based, not machine-checked; the Lean production
  obligation remains an explicitly labelled open goal by design.
- L6 (hardware canaries) is not established by this result.

## Everything else

The Lean model establishes at most L1-L4. The production coverage census records 0 lines at L5
before this result and 3 lines after it; the remaining inspected and test-covered code stays at
its own lower evidence kind. Seventeen implementation obligations identified by the
correspondence map remain open and are tracked individually, not as a batch.

## Pipeline priority after this result
1. PB-14: establish the verification pipeline. DONE for this function.
2. PB-3 / PB-4: backing identity and generation management.
3. PB-12: lost-write prevention, using the newly identified production transitions.
4. PB-15 / PB-18: admission and completion semantics connected to production.

Do not attempt to close all open obligations simultaneously.
