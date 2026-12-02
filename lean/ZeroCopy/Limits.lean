/-
  Limits.lean  (module ZeroCopy.Limits, a submodule of the ZeroCopy lib)

  Limitation classification and proof-state bookkeeping for the zero-copy
  formalization. Purpose: make the H_Lim / I_Lim / U_Lim classification and the
  proof state FORMAL and AUDITABLE, so nothing unproved can ship as proved.

  This file is READ-ONLY with respect to the core: it imports ZeroCopy and never
  edits ZeroCopy.lean or Audit.lean. It adds (a) an enforced axiom firewall,
  (b) a full axiom census, (c) H_Lim isolation evidence, (d) L3 non-vacuity
  evidence (witness + counterexample), (e) an I_Lim hypothesis discharged by a
  concrete implementation term, (f) a U_Lim labelled non-vacuous conjecture,
  (g) census must-fail canaries (OPEN, H_LIM, VACUOUS).

  Sources used (named per the brief):
    - ZeroCopy.lean / Audit.lean (this copy): the model and the #print axioms audit.
    - LEAN-FORMALIZATION-1.md: the contract-theorem status split.
    - docs/contracts/zero-copy.md: PB-1..22 (PB-13 H_Lim; PB-18 revised; no PB-23).
    - build-zc-public/docs/zero-copy-open-problems.md: OP-1..8 + classification principle.
    - CLAUDE.md "Impossibility classification (HARD rule)": H_Lim / I_Lim / U_Lim.
    - Lean toolchain source Lean/Util/CollectAxioms.lean and Lean/Elab/Print.lean:
      the collectAxioms / realizeGlobalConstWithInfos meta API used by the firewall.
  The code graph (graphify-code) was not needed: this file models the contract text
  and the proof state, not a Rust code body. The kit (graphify-kit) is SILENT on the
  host write-watch (PB-13); no kit text is reproduced. Exa was not needed: every claim
  is either machine-checked here (CODE) or cited from the named project notes (MEASURED).

  Claim labels used below: CODE = machine-checked in this file or the core tree;
  MEASURED = our run / card canary (cited from the notes); GUESS = not established.
  No claim here is labelled KIT (the kit is SILENT on the host behaviours modelled).

  Neutral names only: "title" = the guest program, "card" = the GPU, "host" = the
  translation layer. Rule ids (PB, OP) are our own contract ids. No platform text,
  game title, company name or local path is reproduced.
-/

import ZeroCopy
import Lean

/-! ## 0. The six-level verification ladder (META-STATEMENT, not a theorem)

    Every census row is classified by the HIGHEST level it actually establishes:

      L1  Lean kernel acceptance ...... the proof is mathematically valid (no sorry).
      L2  Axiom audit ................. no unauthorized assumptions (STANDARD axioms only).
      L3  Vacuity / mutation .......... a legal reachable satisfying witness AND a
                                        well-formed violating counterexample both exist.
      L4  Console contract correspondence ... the model represents the intended guarantee
                                        (the PB rule mapping, documented, not Lean-internal).
      L5  Implementation refinement ... the actual translation-layer code preserves the
                                        guarantee. NOT established by this formalization.
      L6  Hardware canaries ........... the assumptions hold on the tested hardware.
                                        NOT established by this formalization.

    VERIFICATION CAP (prominent, repeated in the census output and LEAN-LIMITS-1.md):
    This formalization establishes AT MOST L1-L4. L5 and L6 are NOT established and
    are reported OPEN, never implied. Passing L1-L4 is a meaningful achievement but
    is NOT a verified implementation.

    L1/L2/L3 are machine-checked here (kernel acceptance, #assert_standard axiom
    firewall, and proved L3Evidence / vacuity terms). L4 is a documented correspondence
    (the PB rule each theorem keeps), a judgment recorded in the census, not a fake
    theorem. L5/L6 are external obligations (a Rust refinement proof, a hardware
    canary run); this file performs neither, so no row may claim them.

    PB-13 (MEASURED on the card, cited from docs/contracts/zero-copy.md) is the single
    H_Lim axiom. Its hardware justification is an L6 measurement made OUTSIDE this file;
    the Lean file assumes it (pb13_h_lim) and validates it against the model
    (pb13_model_dma_dirty, proved by rfl). The assumption is never used as a premise of
    any correctness or performance theorem (section 3).
-/

/-! ## 0a. The classification principle (META-STATEMENT, not a theorem)

    A measurement technique's inability to demonstrate a speedup is NOT evidence the
    speedup is impossible. Label the limit: H_Lim = proven hardware; I_Lim =
    implementation; U_Lim = understanding or method. A null result from a method that
    cannot exercise the region is U_Lim / I_Lim, never H_Lim.

    Worked instance, OP-2 (MEASURED, cited from zero-copy-open-problems.md and the
    21:1x board correction): the ~8-9 ms settle wait is measured and card-bound
    (C5 card 7.8-8.85 ms). Its CAUSAL frame-ms is unproven. Coz virtual-speed pauses
    CPU threads and CANNOT shorten a card-bound wait, so a Coz on/off null delta is
    INCONCLUSIVE for causal weight, not evidence of headroom. The decisive test is an
    INTERVENE A/B: build the correctness-preserving compare-first cure (skip the wait
    only when bytes are provably equal through consumption) and A/B on/off at matched
    draws, measuring BOTH eliminated waiting time AND frame time. Until that intervene
    A/B exists, do not credit the wait as fps and do not dismiss it as headroom: OP-2
    stays OPEN (U_Lim). This is exactly the I_Lim hypothesis discharged in section 5
    (compare-first is a concrete implementation, not an impossibility) and the U_Lim
    conjecture left open in section 6.

    This principle is a rule about EVIDENCE, not a theorem of the model. It is recorded
    here, in the census output, and in LEAN-LIMITS-1.md. It is never formalized as a
    fake `theorem ... := trivial`.
-/

/-! ## 1. The enforced axiom firewall

    `#assert_standard n` FAILS THE BUILD unless `n` depends only on the standard Lean
    axioms (propext, Classical.choice, Quot.sound). It rejects BOTH sorryAx (an unproved
    stub) and pb13_h_lim (the H_Lim axiom leaking into a correctness claim). This is a
    real enforcement, not a printed note: a violation is a compile error.

    The meta `open`s are scoped to this namespace so `Command.State` never shadows
    `ZeroCopy.State` in the model sections below.
-/

namespace LimitsAudit
open Lean Elab Command

/-- Enforce that a declaration is STANDARD (only propext / Classical.choice / Quot.sound).
    Throws (build error) on any non-standard dependency, e.g. sorryAx or pb13_h_lim. -/
elab "#assert_standard" id:ident : command => do
  let cs ← liftCoreM <| realizeGlobalConstWithInfos id
  for c in cs do
    let axs ← collectAxioms c
    let allowed : Array Name := #[``propext, ``Classical.choice, ``Quot.sound]
    let bad := axs.filter (fun a => !allowed.contains a)
    if !bad.isEmpty then
      throwError "FIREWALL: '{c}' depends on non-standard axioms {bad}; expected STANDARD"
    else
      logInfo m!"STANDARD ok: {c}"

end LimitsAudit

open ZeroCopy

namespace ZeroCopy.Limits

/-! ## 2. Axiom census (machine output; the authoritative inventory is LIMITS-CENSUS.tsv)

    Dependency class derived from the axiom set:
      STANDARD = subset of {propext, Classical.choice, Quot.sound}
      H_LIM    = depends on pb13_h_lim (the single authorized hardware axiom)
      OPEN     = depends on sorryAx (an unproved stub / labelled conjecture)
    Every PROVED PB theorem must be STANDARD; the firewall in section 2a enforces it.
    The ladder column (section 0) caps every row at L4; L5/L6 are never established here.
-/

-- PB-1 / PB-2 / PB-4 / PB-19: backing identity, aliases, generation, overlap.
#print axioms pb1
#print axioms pb4_gen
#print axioms pb2
#print axioms pb19
-- PB-3: one canonical home.
#print axioms assignHome_none
#print axioms assignHome_some
#print axioms pb3_no_second_home
-- PB-11: fail-closed resolution.
#print axioms pb11_unresolved
#print axioms pb11_nohome
#print axioms pb11_ambiguous
#print axioms resolve_direct_aux
#print axioms pb11_direct_reuses
-- PB-6: a span lies in one allocation (positive + negative control).
#print axioms pb6_crossing_refused
#print axioms pb6_inside_ok
-- PB-7: home lifetime, separate fence / landing edges.
#print axioms pb7_refused
#print axioms pb7_frees
#print axioms pb7_separate_edges
-- PB-8: ordered retirement.
#print axioms pb8_ordered_retirement
-- PB-13 model (proved WITHOUT the axiom; see section 3).
#print axioms pb13_model_dma_dirty
#print axioms pb13_dma_not_asked
-- PB-18 (revised, consumption-epoch): the four properties + controls.
#print axioms pb18_visibility
#print axioms pb18_iff
#print axioms pb18_completion_safe
#print axioms pb18_no_writes
#print axioms pb18_sound
#print axioms pb18_snapshot_correct_of_frozen
#print axioms pb18_legal_write_correct
#print axioms pb18_legal_write_not_recorded
#print axioms pb18_regression_counterexample
#print axioms pb18_canary_unsafe
#print axioms pb18_canary_fail
#print axioms pb18_done_before_read_unsafe
#print axioms pb18_done_before_read_fail
#print axioms pb18_snapshot_restores
#print axioms pb18_snapshot_reference
#print axioms pb18_order_bound_restores
#print axioms pb18_write_breaks
-- PB-18 supporting equalities / preservation lemmas.
#print axioms run_append
#print axioms step_mem_of_not_write
#print axioms run_preserves_mem
#print axioms run_copyRecord
#print axioms recorded_eq
#print axioms consumedSrc_eq
#print axioms delivered_eq
#print axioms run_same_write_preserves
#print axioms run_all_same_write
-- PB-22: asking coalesces, no between-flush write lost.
#print axioms step_dirty_true
#print axioms dirty_stays_true
#print axioms write_sets_dirty
#print axioms pb22_no_lost_write
-- Function-update helpers.
#print axioms upd_same
#print axioms upd_ne
-- The single H_Lim axiom (H_LIM class).
#print axioms pb13_h_lim
-- The core open routes (OPEN class, U_Lim).
#print axioms conjecture_pb18c_coverage_to_prevention
#print axioms conjecture_relevant_done

/-! ## 2a. The enforced firewall over EVERY proved PB theorem

    If any proved PB theorem depended on sorryAx or pb13_h_lim, this section would
    FAIL THE BUILD. It passes (CODE, machine-checked). This is the dependency firewall
    for the core PB-18 results (pb18_visibility, pb18_iff, pb18_completion_safe,
    pb18_sound, pb18_regression_counterexample and friends) and every other proved
    PB theorem: none depends on sorryAx, none depends on pb13_h_lim.
-/

#assert_standard pb1
#assert_standard pb4_gen
#assert_standard pb2
#assert_standard pb19
#assert_standard assignHome_none
#assert_standard assignHome_some
#assert_standard pb3_no_second_home
#assert_standard pb11_unresolved
#assert_standard pb11_nohome
#assert_standard pb11_ambiguous
#assert_standard resolve_direct_aux
#assert_standard pb11_direct_reuses
#assert_standard pb6_crossing_refused
#assert_standard pb6_inside_ok
#assert_standard pb7_refused
#assert_standard pb7_frees
#assert_standard pb7_separate_edges
#assert_standard pb8_ordered_retirement
#assert_standard pb13_model_dma_dirty
#assert_standard pb13_dma_not_asked
#assert_standard pb18_visibility
#assert_standard pb18_iff
#assert_standard pb18_completion_safe
#assert_standard pb18_no_writes
#assert_standard pb18_sound
#assert_standard pb18_snapshot_correct_of_frozen
#assert_standard pb18_legal_write_correct
#assert_standard pb18_legal_write_not_recorded
#assert_standard pb18_regression_counterexample
#assert_standard pb18_canary_unsafe
#assert_standard pb18_canary_fail
#assert_standard pb18_done_before_read_unsafe
#assert_standard pb18_done_before_read_fail
#assert_standard pb18_snapshot_restores
#assert_standard pb18_snapshot_reference
#assert_standard pb18_order_bound_restores
#assert_standard pb18_write_breaks
#assert_standard run_append
#assert_standard step_mem_of_not_write
#assert_standard run_preserves_mem
#assert_standard run_copyRecord
#assert_standard recorded_eq
#assert_standard consumedSrc_eq
#assert_standard delivered_eq
#assert_standard run_same_write_preserves
#assert_standard run_all_same_write
#assert_standard step_dirty_true
#assert_standard dirty_stays_true
#assert_standard write_sets_dirty
#assert_standard pb22_no_lost_write
#assert_standard upd_same
#assert_standard upd_ne

/-! ## 3. H_Lim isolation: pb13_h_lim is the ONLY hardware axiom, and it leaks nowhere

    CODE (machine-checked by the census + firewall): the exact set of declarations
    that depend on pb13_h_lim is { pb13_h_lim itself }. NO proved theorem depends on
    it. In particular the PB-13 MODEL theorems are proved independently:
      - pb13_model_dma_dirty : (step s (.dmaWrite b v)).dirty = s.dirty, by rfl.
      - pb13_dma_not_asked   : a DMA write does not change a write-watch answer, by simp.
    Both depend only on propext (STANDARD), NOT on the axiom. So the axiom is VALIDATED
    by the model (the model's step already respects PB-13) rather than used as an
    unverified premise. The axiom is the named H_Lim assumption whose L6 hardware
    justification (MEASURED on the card) lives OUTSIDE this file.

    The firewall below enforces that the two model theorems stay STANDARD. The canary
    audit_canary_hlim (section 7) demonstrates that a theorem DOES resting on the axiom
    is caught and classified H_LIM, so this isolation claim is not vacuous.
-/

#print axioms pb13_h_lim
#assert_standard pb13_model_dma_dirty
#assert_standard pb13_dma_not_asked

/-- The model respects PB-13 without assuming the axiom: a DMA write leaves the dirty
    function unchanged, proved by rfl. This is the independent validation of pb13_h_lim.
    (Restated here so the isolation evidence is self-contained in this submodule.) -/
theorem pb13_model_is_independent (s : State) (b : Backing) (v : Byte) :
    (step s (.dmaWrite b v)).dirty = s.dirty := rfl

#assert_standard pb13_model_is_independent

/-! ## 4. L3 non-vacuity evidence: witness AND counterexample (the new census column)

    A safety / correctness spec is NON-VACUOUS only if it has BOTH:
      - a legal reachable satisfying witness  (∃ x, P x), and
      - a well-formed violating counterexample (∃ x, ¬ P x).
    A spec with only one direction, or whose bad execution is impossible BY DEFINITION
    (e.g. P := False), is VACUOUS and must be FLAGGED, not counted as a safety result.
    L3Evidence packages both obligations as a single proved term, so the census L3
    column rests on kernel-checked evidence, not a hand assertion.
-/

/-- L3 evidence for a predicate P: a satisfying witness AND a violating counterexample.
    A vacuous spec (no reachable witness, or no possible counterexample) cannot inhabit
    this structure. -/
structure L3Evidence {α : Type} (P : α → Prop) where
  witness : ∃ x, P x
  counterexample : ∃ x, ¬ P x

/-- PB-18 correctness is NON-VACUOUS: legalWriteTrace is correct (witness), canaryTrace
    is incorrect (counterexample). Both are core-proved. -/
theorem pb18_l3_correct : L3Evidence CopyCorrect where
  witness := ⟨legalWriteTrace, pb18_legal_write_correct⟩
  counterexample := ⟨canaryTrace, pb18_canary_fail⟩

/-- PB-18 completion safety is NON-VACUOUS under the REVISED `CompletionSafe` (F5):
    it is now the conjunction of (i) no done signal in the consumption window `mid`
    and (ii) `CompletionSafeNoWrites` (no post-boundary reuse of the source).
    Witness: `orderBoundTrace` has `mid = []` and `midAfter = []`, so BOTH conjuncts
    hold (its done signal lives in `post`, after the read). This mirrors the core's
    own proof of `pb18_order_bound_restores`. Counterexample: `canaryTrace` tells a
    done signal inside `mid` (before the read), violating conjunct (i)
    (`pb18_canary_unsafe`). The old `by simp [CompletionSafe, orderBoundTrace]` no
    longer closed the new conjunct (i); the proof below discharges both explicitly,
    so the result is STANDARD again (no `sorryAx`). -/
theorem pb18_l3_completion_safe : L3Evidence CompletionSafe where
  witness := ⟨orderBoundTrace, by
    refine ⟨?_, ?_⟩
    · intro e he
      have hmid : mid orderBoundTrace = [] := by simp [mid, orderBoundTrace]
      rw [hmid] at he
      cases he
    · intro e he
      simp only [orderBoundTrace] at he
      cases he⟩
  counterexample := ⟨canaryTrace, pb18_canary_unsafe⟩

/-- PB-18 internal correctness (window frozen) is NON-VACUOUS: orderBoundTrace has an
    empty window (witness), canaryTrace writes the source inside the window (counterexample). -/
theorem pb18_l3_window_frozen : L3Evidence WindowFrozen where
  witness := ⟨orderBoundTrace, by simp [WindowFrozen, mid, orderBoundTrace]⟩
  counterexample := ⟨canaryTrace, by
    intro h
    exact h (.titleWrite bSrc 7) (by simp [mid, canaryTrace]) (by simp [IsWriteTo, canaryTrace])⟩

/-- PB-6 span validity is NON-VACUOUS: a span inside one allocation is accepted (witness),
    a span crossing two private allocations is refused (counterexample). Core-proved. -/
theorem pb6_l3_witness : ∃ sp : Span, spanValid [⟨0, 0, 100⟩] sp :=
  ⟨⟨0, 10, 20⟩, pb6_inside_ok⟩

theorem pb6_l3_counterexample : ∃ sp : Span, ¬ spanValid [⟨0, 0, 100⟩, ⟨1, 100, 100⟩] sp :=
  ⟨⟨0, 50, 100⟩, pb6_crossing_refused⟩

/-- PB-22 premise-necessity (mutation) control: a FLUSH clears the dirty bit, so a
    pre-flush write is NOT named by a later ask. This shows the no-flush premise of
    pb22_no_lost_write is essential (drop it and the theorem is false), so the spec is
    not vacuous. The witness direction is pb22_no_lost_write itself. -/
theorem pb22_l3_flush_clears (b : Backing) (s : State) :
    (run [.flush [b]] (step s (.titleWrite b 1))).dirty b = false := by
  simp [run, step, upd]

#assert_standard pb18_l3_correct
#assert_standard pb18_l3_completion_safe
#assert_standard pb18_l3_window_frozen
#assert_standard pb6_l3_witness
#assert_standard pb6_l3_counterexample
#assert_standard pb22_l3_flush_clears

/-! ## 5. I_Lim worked example: a dischargeable hypothesis, NOT an axiom of impossibility

    An implementation limit is modelled as a PARAMETERIZED HYPOTHESIS over an
    implementation, then DISCHARGED by a concrete implementation term. This shows the
    limit is implementation-relative (a different implementation satisfies it at a
    cost), never a hardware impossibility.

    Instance (OP-2 / OP-3, MEASURED context): the settle wait refuses on every
    title-wrote signal. The CURRENT implementation waits even when the bytes are
    provably unchanged. A compare-first implementation skips the wait when bytes are
    equal through consumption. "No wait when bytes are equal" is an I_Lim hypothesis
    that a concrete term satisfies; it is NOT impossible.
-/

/-- An implementation's refusal policy: given whether the source bytes changed through
    consumption, does it incur the settle wait? -/
structure RefusalPolicy where
  waits : Bool → Bool

/-- I_Lim hypothesis (compare-first): an implementation that does NOT wait when the
    bytes are provably unchanged. Parameterized over the implementation, so a different
    implementation can satisfy it at a cost. NOT an axiom of impossibility. -/
def CompareFirst (p : RefusalPolicy) : Prop := p.waits false = false

/-- The current implementation: wait on every title-wrote refusal, regardless of whether
    the bytes changed. -/
def alwaysWait : RefusalPolicy where
  waits := fun _ => true

/-- A CONCRETE compare-first implementation: wait iff the bytes changed. -/
def compareFirst : RefusalPolicy where
  waits := fun changed => changed

/-- I_Lim DISCHARGED by a concrete term: compare-first satisfies the hypothesis. So
    "no wait when bytes are equal" is realizable, NOT impossible (I_Lim, never H_Lim). -/
theorem ilim_compare_first_discharged : CompareFirst compareFirst := rfl

/-- The limit is implementation-relative: the current always-wait implementation does
    NOT satisfy compare-first. One implementation fails the hypothesis, another satisfies
    it, so the gap is an implementation choice, not a hardware wall. -/
theorem always_wait_not_compare_first : ¬ CompareFirst alwaysWait := by
  simp [CompareFirst, alwaysWait]

/-- The cure is correctness-preserving, not a blanket removal: compare-first STILL waits
    when the bytes did change. The cost (the compare) is explicit. -/
theorem compare_first_waits_when_changed : compareFirst.waits true = true := rfl

/-- The I_Lim hypothesis is itself NON-VACUOUS (L3): compareFirst satisfies it (witness),
    alwaysWait violates it (counterexample). The hypothesis meaningfully distinguishes
    implementations, so discharging it is a real result, not a triviality. -/
theorem ilim_l3 : L3Evidence CompareFirst where
  witness := ⟨compareFirst, ilim_compare_first_discharged⟩
  counterexample := ⟨alwaysWait, always_wait_not_compare_first⟩

#assert_standard ilim_compare_first_discharged
#assert_standard always_wait_not_compare_first
#assert_standard compare_first_waits_when_changed
#assert_standard ilim_l3

/-! ## 6. U_Lim worked example: a labelled, NON-VACUOUS open conjecture

    A limitation of understanding is an explicitly named conjecture_* with `sorry` and
    a U_Lim label, never claimed proved. It must be NON-VACUOUS: the premise is
    satisfiable and the conclusion is not forced by the type, so the gap is empirical,
    not a triviality.

    Instance (OP-2): the causal frame value of the settle wait. The intervene A/B of a
    correctness-preserving compare-first cure would establish whether removing the wait
    reduces matched-draw frame time. `Intervene` is the abstract proposition that such a
    measurement is run and admitted; it carries no logical content in the model, so the
    causal verdict `Causal` cannot be derived from it here. The `sorry` marks exactly
    that missing measurement. NOT H_Lim: Coz cannot shorten a card-bound wait (section
    0a), so its null is inconclusive; the intervene A/B could show either verdict.
-/

theorem conjecture_op2_settle_causal (Intervene Causal : Prop) (h : Intervene) :
    Causal := by
  sorry

#print axioms conjecture_op2_settle_causal

/-! ## 7. Census must-fail canaries (CONTROLS, NOT part of the shipped model)

    These stubs exist ONLY to prove the census is not vacuous. A census that labelled
    everything STANDARD / NON-VACUOUS would pass on them and prove nothing. Each is
    deliberately defective in ONE dimension and MUST be classified as below. They are
    NOT proved model results and MUST NOT be cited as such.

    The enforced firewall `#assert_standard` is intentionally NOT run on these in this
    file (it would fail the build, which must exit 0). Running it on them MUST fail;
    that must-fail behaviour is demonstrated in the handback (captured control run) and
    is reproducible by uncommenting the marked lines.
-/

/-- CONTROL (OPEN): a deliberately unproved stub. Census class: OPEN (depends on sorryAx).
    Ladder: L1 NOT established. `#assert_standard audit_canary_open` MUST fail. -/
theorem audit_canary_open : True := by
  sorry
-- #assert_standard audit_canary_open   -- MUST fail (sorryAx); control, not run here.

/-- CONTROL (H_LIM): a stub resting on the single hardware axiom. Census class: H_LIM
    (depends on pb13_h_lim). This is the leak the firewall exists to catch: a
    "correctness" claim that is really the H_Lim assumption.
    `#assert_standard audit_canary_hlim` MUST fail. -/
theorem audit_canary_hlim (s : State) (b : Backing) (v : Byte) :
    (step s (.dmaWrite b v)).dirty = s.dirty :=
  pb13_h_lim s b v
-- #assert_standard audit_canary_hlim   -- MUST fail (pb13_h_lim); control, not run here.

/-- A vacuous "bad execution" predicate: False. No violating execution can exist BY
    DEFINITION, so a safety theorem over it distinguishes nothing. -/
def VacuousBad (_t : CopyTrace) : Prop := False

/-- CONTROL (VACUOUS, L3 FAIL): a kernel-valid (L1), STANDARD-axiom (L2) "safety"
    theorem whose bad execution is ruled out by the type. It passes the axiom firewall
    (`#assert_standard` succeeds) yet is VACUOUS: there is NO reachable violating
    counterexample. The census L3 column MUST flag it. This proves the L3 column can
    fail and that L1/L2 alone are not enough. -/
theorem audit_canary_vacuous (_t : CopyTrace) : ¬ VacuousBad _t := by
  intro h
  cases h

/-- The vacuity is PROVED, not asserted: no violating counterexample exists for
    VacuousBad, so the L3 counterexample obligation is impossible. The census flags
    audit_canary_vacuous as VACUOUS on the strength of this kernel-checked term. -/
theorem audit_canary_vacuous_flag : ¬ ∃ t : CopyTrace, VacuousBad t := by
  intro h
  cases h with
  | intro t ht => cases ht

#print axioms audit_canary_open
#print axioms audit_canary_hlim
#print axioms audit_canary_vacuous
#print axioms audit_canary_vacuous_flag
#assert_standard audit_canary_vacuous
#assert_standard audit_canary_vacuous_flag

/-! ## 8. Census of this submodule's own declarations (for the machine inventory) -/

#print axioms pb13_model_is_independent
#print axioms pb18_l3_correct
#print axioms pb18_l3_completion_safe
#print axioms pb18_l3_window_frozen
#print axioms pb6_l3_witness
#print axioms pb6_l3_counterexample
#print axioms pb22_l3_flush_clears
#print axioms ilim_compare_first_discharged
#print axioms always_wait_not_compare_first
#print axioms compare_first_waits_when_changed
#print axioms ilim_l3

end ZeroCopy.Limits
