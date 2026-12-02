/-
  ZeroCopy/Ordering.lean

  OP-1 refinement (the user's spec): submission, source consumption and the
  relevant completion are INDEPENDENTLY ORDERED events. The three event times
  t_submit, t_consume, t_done are free fields of the flight type; NO ordering
  holds by construction. The temporal ordering t_submit <= t_consume <= t_done
  is proved SEPARATELY from explicit named hypotheses (visibility, ownership,
  lifetime). Byte equality is a SEPARATE property and is shown NOT to substitute
  for temporal ordering, in both directions.

  This file is a submodule of the ZeroCopy lib: it imports the core model
  (ZeroCopy.lean) and reuses its `Byte` abbrev. Core Lean only, no Mathlib, no
  Batteries. Every theorem below is proved (no `sorry`); the open implementation
  question (does the live build establish the hypotheses) is the core's existing
  U_Lim conjectures, not re-stated here.

  Self-containment: OrderedFlight carries three INDEPENDENT event times and its
  own lifecycle machine (section 7). It does NOT use the core CopyTrace or its
  segment order (pre ++ [copyRecord] ++ midBefore ++ boundary ++ midAfter ++
  [copyExec] ++ post), which bakes in consumption-last. The ordering here is a
  theorem from named hypotheses plus a guarded reachability mechanism, never a
  consequence of the type.

  Verification levels established: L1 (Lean kernel acceptance), L2 (axiom audit,
  no sorryAx / no pb13_h_lim), L3 (vacuity guard + must-fail mutants + paired
  reachable witnesses), L4 (console-contract correspondence to the PB-18 event
  ladder). NOT established: L5 (the Rust implementation preserves the
  guarantees) and L6 (hardware canaries). This is NOT a verified implementation.

  Contract grounding (our own rule ids, not platform text):
    PB-18 (revised) event ladder, docs/contracts/zero-copy.md:
      "source read completes before done ............ legal"
      "source read after the relevant done .......... CONFIRMED violation"
    VISIBILITY  <-> the card reads LIVE memory at execution (core pb18_visibility,
                    CP-A25 duty: every pre-submit write is seen).
    OWNERSHIP   <-> the consuming read is the execution of THIS submission (queue
                    causality: the source is handed to the flight at the submit
                    call, the card reads it only as an event of that flight).
    LIFETIME    <-> completion safety / protection lifetime: the relevant done
                    signal (GX-A12 fence value, GX-A21 frame origin) is told only
                    after the consuming read finishes, so the title's reuse is
                    authorized no earlier than the read.

  Limit classification (HARD rule): nothing here is declared impossible. The
  ordering is an I_Lim/U_Lim property of an implementation that must ESTABLISH
  the named hypotheses; the model proves the ordering FROM them and proves that
  byte equality alone does not give it. No H_Lim is used or claimed.
-/

import ZeroCopy

open ZeroCopy

namespace Ordering

/-! ## 1. The flight type: three independent event times, no baked-in order -/

/-- A live-source copy flight. The three event times are independent natural
    numbers; any triple is well typed. `src` is the LIVE source byte history
    (time -> byte), `dst` the destination byte history. There is NO ordering
    constraint in the type: a flight with t_consume < t_submit or t_done <
    t_consume is a perfectly well-typed term (used below as must-fail controls). -/
structure OrderedFlight where
  t_submit  : Nat
  t_consume : Nat
  t_done    : Nat
  src : Nat → Byte
  dst : Nat → Byte

/-- Source bytes at the submit call (the record). -/
abbrev recorded (f : OrderedFlight) : Byte := f.src f.t_submit

/-- Source bytes the card actually reads at execution (live). -/
abbrev consumed (f : OrderedFlight) : Byte := f.src f.t_consume

/-- Bytes delivered to the destination by the executed copy (written at the
    consuming read). -/
abbrev delivered (f : OrderedFlight) : Byte := f.dst f.t_consume

/-- Byte equality: delivered bytes equal the record-time bytes. This is a
    SEPARATE property from temporal ordering; neither implies the other.
    `abbrev` so the decidable structure is visible to `decide`. -/
abbrev BytesEqual (f : OrderedFlight) : Prop := delivered f = recorded f

/-- The temporal ordering conclusion for live-source consumption. -/
abbrev Ordered (f : OrderedFlight) : Prop :=
  f.t_submit ≤ f.t_consume ∧ f.t_consume ≤ f.t_done

/-! ## 2. The named hypotheses (visibility / ownership / lifetime)

    Each is labelled with what it guarantees. Ownership does the work for the
    first inequality, Lifetime for the second; Visibility is a byte-level
    guarantee and does NO ordering work (proved below: it is not needed). -/

/-- VISIBILITY: the consuming operation reads LIVE source memory at execution,
    so the delivered bytes are exactly the source bytes at the consumption time
    (every write that landed before the read, including all pre-submit writes,
    is visible). Guarantees a byte identity only; it says NOTHING about the
    order of the three events. Core analogue: pb18_visibility. -/
abbrev Visibility (f : OrderedFlight) : Prop := delivered f = consumed f

/-- OWNERSHIP (queue causality): the consuming read is the execution of THIS
    submission. The source is handed to the flight at the submit call, and the
    card reads it only as an event of that flight, so the read cannot precede
    the handover. Guarantees t_submit <= t_consume. THIS is the hypothesis that
    does the work for the first inequality. It is a causal premise about the
    execution, NOT a consequence of the delivered bytes. -/
abbrev Ownership (f : OrderedFlight) : Prop := f.t_submit ≤ f.t_consume

/-- LIFETIME (completion safety / protection lifetime): the source's protected
    lifetime covers the consuming read, and the relevant completion signal is
    told only after that read finishes (PB-18 ladder rung "source read completes
    before done"). The title's reuse is authorized no earlier than that signal.
    Guarantees t_consume <= t_done. THIS is the hypothesis that does the work
    for the second inequality. -/
abbrev Lifetime (f : OrderedFlight) : Prop := f.t_consume ≤ f.t_done

/-! ## 3. The ordering theorems, proved from the hypotheses (not from bytes) -/

/-- First inequality, from OWNERSHIP alone. -/
theorem submit_le_consume (f : OrderedFlight) (h : Ownership f) :
    f.t_submit ≤ f.t_consume := h

/-- Second inequality, from LIFETIME alone. -/
theorem consume_le_done (f : OrderedFlight) (h : Lifetime f) :
    f.t_consume ≤ f.t_done := h

/-- Combined ordering, from OWNERSHIP and LIFETIME. Visibility is not used. -/
theorem ordering (f : OrderedFlight) (ho : Ownership f) (hl : Lifetime f) :
    Ordered f := ⟨ho, hl⟩

/-- The ordering needs only ownership and lifetime; visibility is irrelevant to
    it. (Same statement as `ordering`, named to make the independence explicit.) -/
theorem ordering_of_ownership_lifetime (f : OrderedFlight)
    (ho : Ownership f) (hl : Lifetime f) : Ordered f := ⟨ho, hl⟩

/-- Transitivity corollary: submission precedes the relevant completion. -/
theorem submit_le_done (f : OrderedFlight) (ho : Ownership f) (hl : Lifetime f) :
    f.t_submit ≤ f.t_done := Nat.le_trans ho hl

/-- The ordering conclusion is exactly the conjunction of the two temporal
    hypotheses (definitional). -/
theorem ordered_iff (f : OrderedFlight) :
    Ordered f ↔ Ownership f ∧ Lifetime f := Iff.rfl

/-! ## 4. INDEPENDENCE: byte equality cannot substitute for temporal ordering -/

/-- A well-typed flight whose delivered bytes EQUAL the recorded bytes (and
    which satisfies Visibility) yet whose temporal ordering FAILS: the card
    consumes at time 3, before the submit call at time 5. Constant bytes make
    the byte identity hold by luck while the order is violated. -/
def byteEqBadOrder : OrderedFlight where
  t_submit  := 5
  t_consume := 3
  t_done    := 4
  src := fun _ => 0
  dst := fun _ => 0

theorem byteEqBadOrder_bytes : BytesEqual byteEqBadOrder := by decide
theorem byteEqBadOrder_visible : Visibility byteEqBadOrder := by decide
theorem byteEqBadOrder_not_ordered : ¬ Ordered byteEqBadOrder := by decide

/-- THE independence counterexample: there is an execution with byte equality
    (and live visibility) but WITHOUT the temporal ordering. So byte equality
    cannot substitute for ordering. -/
theorem ordering_not_from_bytes :
    ∃ f : OrderedFlight, BytesEqual f ∧ Visibility f ∧ ¬ Ordered f :=
  ⟨byteEqBadOrder, byteEqBadOrder_bytes, byteEqBadOrder_visible,
    byteEqBadOrder_not_ordered⟩

/-- The other inequality is also independent of bytes: equal bytes, but the
    relevant completion is told (time 3) before the card consumes (time 5). -/
def byteEqBadOrder2 : OrderedFlight where
  t_submit  := 1
  t_consume := 5
  t_done    := 3
  src := fun _ => 0
  dst := fun _ => 0

theorem byteEqBadOrder2_bytes : BytesEqual byteEqBadOrder2 := by decide
theorem byteEqBadOrder2_not_ordered : ¬ Ordered byteEqBadOrder2 := by decide

/-- Converse independence: temporal ordering does NOT imply byte equality. An
    ordered flight whose delivered bytes differ from the recorded bytes (a legal
    unordered post-submission write changed the live source before the read). -/
def orderedDiffBytes : OrderedFlight where
  t_submit  := 1
  t_consume := 2
  t_done    := 3
  src := fun t => if t = 1 then 0 else 7
  dst := fun _ => 7

theorem orderedDiffBytes_ordered : Ordered orderedDiffBytes := by decide
theorem orderedDiffBytes_visible : Visibility orderedDiffBytes := by decide
theorem orderedDiffBytes_not_bytes : ¬ BytesEqual orderedDiffBytes := by decide

theorem ordering_not_from_bytes_converse :
    ∃ f : OrderedFlight, Ordered f ∧ Visibility f ∧ ¬ BytesEqual f :=
  ⟨orderedDiffBytes, orderedDiffBytes_ordered, orderedDiffBytes_visible,
    orderedDiffBytes_not_bytes⟩

/-! ## 5. MUST-FAIL controls (a test that cannot fail proves nothing) -/

/-- Mutant A: consumption BEFORE submission (t_consume = 3 < t_submit = 5). It
    must NOT satisfy the first inequality, hence not the ordering conclusion. -/
def mutant_consume_lt_submit : OrderedFlight where
  t_submit  := 5
  t_consume := 3
  t_done    := 9
  src := fun _ => 0
  dst := fun _ => 0

theorem mutant_consume_lt_submit_fails_first :
    ¬ (mutant_consume_lt_submit.t_submit ≤ mutant_consume_lt_submit.t_consume) := by
  decide

theorem mutant_consume_lt_submit_fails : ¬ Ordered mutant_consume_lt_submit := by
  decide

/-- Mutant B: completion BEFORE consumption (t_done = 3 < t_consume = 5). It
    must NOT satisfy the second inequality, hence not the ordering conclusion. -/
def mutant_done_lt_consume : OrderedFlight where
  t_submit  := 1
  t_consume := 5
  t_done    := 3
  src := fun _ => 0
  dst := fun _ => 0

theorem mutant_done_lt_consume_fails_second :
    ¬ (mutant_done_lt_consume.t_consume ≤ mutant_done_lt_consume.t_done) := by
  decide

theorem mutant_done_lt_consume_fails : ¬ Ordered mutant_done_lt_consume := by
  decide

/-! ## 6. Vacuity guard and positive control -/

/-- Vacuity guard: the ordering conclusion is NOT trivially true of every
    well-typed flight. At least one well-typed OrderedFlight VIOLATES it, so the
    hypotheses do real work (the theorem is not valid by type alone). -/
theorem ordering_not_vacuous : ∃ f : OrderedFlight, ¬ Ordered f :=
  ⟨mutant_consume_lt_submit, mutant_consume_lt_submit_fails⟩

/-- Positive control: a flight that satisfies all three hypotheses and the
    ordering. Shows the hypotheses are jointly satisfiable (not contradictory),
    so the ordering theorem is not proved from an impossible premise. -/
def goodFlight : OrderedFlight where
  t_submit  := 1
  t_consume := 2
  t_done    := 3
  src := fun _ => 0
  dst := fun _ => 0

theorem goodFlight_ordered : Ordered goodFlight := by decide
theorem goodFlight_visibility : Visibility goodFlight := by decide
theorem goodFlight_ownership : Ownership goodFlight := by decide
theorem goodFlight_lifetime : Lifetime goodFlight := by decide

theorem goodFlight_hyps :
    Visibility goodFlight ∧ Ownership goodFlight ∧ Lifetime goodFlight :=
  ⟨goodFlight_visibility, goodFlight_ownership, goodFlight_lifetime⟩

/-- The positive control also satisfies byte equality (frozen constant source),
    matching the deterministic-reference case. -/
theorem goodFlight_bytes : BytesEqual goodFlight := by decide

/-! ## 7. Reachability: a guarded mechanism, not an arbitrary term

    The positive witness above is a term of the type; the spec asks for a
    REACHABLE execution (constructible from init by a valid event sequence with
    guards satisfied) and a demonstration that the bad ordering is NOT ruled out
    by the type. This section builds an independent lifecycle machine (it does
    NOT use the core CopyTrace or its segment order). The guards are causal
    preconditions (a phase may fire only after its predecessor), and the clock
    ticks forward; the ordering is DERIVED from the guards, not baked into the
    flight type. An UNGUARDED variant reaches a bad ordering, proving the guards
    do real work and that incorrect executions are possible by type.

    Verification level (see LEAN-ORDERING-1.md): L1 kernel acceptance, L2 axiom
    audit, L3 vacuity and mutation tests, L4 console-contract correspondence.
    L5 (the Rust implementation preserves these guarantees) and L6 (hardware
    canaries) are NOT established here. This is not a verified implementation. -/

/-- The three lifecycle phases as independent events. -/
inductive Phase
  | submit
  | consume
  | done
  deriving DecidableEq

/-- Machine state: a monotone clock, which phases have fired, and the recorded
    event times. No byte functions here, so the state is decidable and concrete
    runs reduce by `decide`. -/
structure MState where
  clock      : Nat
  didSubmit  : Bool
  didConsume : Bool
  didDone    : Bool
  tSubmit    : Nat
  tConsume   : Nat
  tDone      : Nat
  deriving DecidableEq

def mInit : MState where
  clock := 1
  didSubmit := false
  didConsume := false
  didDone := false
  tSubmit := 0
  tConsume := 0
  tDone := 0

/-- GUARDED step: each phase fires at most once; consume requires a prior submit
    (queue causality), done requires a prior consume (completion safety). The
    clock ticks forward on every legal event; an illegal event yields `none`. -/
def mStep (s : MState) (p : Phase) : Option MState :=
  match p with
  | .submit =>
      if s.didSubmit = true then none
      else some { s with clock := s.clock + 1, didSubmit := true, tSubmit := s.clock }
  | .consume =>
      if s.didSubmit = true ∧ s.didConsume = false
      then some { s with clock := s.clock + 1, didConsume := true, tConsume := s.clock }
      else none
  | .done =>
      if s.didConsume = true ∧ s.didDone = false
      then some { s with clock := s.clock + 1, didDone := true, tDone := s.clock }
      else none

/-- Run a guarded event sequence from a state; `none` if any guard is violated. -/
def mRun : List Phase → MState → Option MState
  | [], s => some s
  | p :: ps, s => (mStep s p).bind (mRun ps)

/-- UNGUARDED step: no causal preconditions. Used to show a bad ordering is
    reachable when the mechanism is absent. -/
def mStepU (s : MState) (p : Phase) : MState :=
  match p with
  | .submit  => { s with clock := s.clock + 1, didSubmit := true,  tSubmit := s.clock }
  | .consume => { s with clock := s.clock + 1, didConsume := true, tConsume := s.clock }
  | .done    => { s with clock := s.clock + 1, didDone := true,    tDone := s.clock }

def mRunU : List Phase → MState → MState
  | [], s => s
  | p :: ps, s => mRunU ps (mStepU s p)

/-- A flight is REACHABLE if a guarded sequence from init completes (done fired)
    and records exactly its three event times. -/
def Reachable (f : OrderedFlight) : Prop :=
  ∃ (es : List Phase) (s : MState),
    mRun es mInit = some s ∧ s.didDone = true ∧
    s.tSubmit = f.t_submit ∧ s.tConsume = f.t_consume ∧ s.tDone = f.t_done

/-- A flight is reachable WITHOUT guards (the mechanism is absent). -/
def ReachableUnguarded (f : OrderedFlight) : Prop :=
  ∃ (es : List Phase) (s : MState),
    mRunU es mInit = s ∧
    s.tSubmit = f.t_submit ∧ s.tConsume = f.t_consume ∧ s.tDone = f.t_done

/-- The final state of the canonical guarded run submit -> consume -> done. -/
def sGood : MState where
  clock := 4
  didSubmit := true
  didConsume := true
  didDone := true
  tSubmit := 1
  tConsume := 2
  tDone := 3

/-- POSITIVE REACHABLE WITNESS for the ordering theorem: the canonical guarded
    execution reaches `goodFlight` (times 1, 2, 3). -/
theorem goodFlight_reachable : Reachable goodFlight :=
  ⟨[.submit, .consume, .done], sGood, by decide⟩

/-- The same reachable flight satisfies the ordering and both temporal
    hypotheses, so the abstract ordering theorem applies to a REACHABLE flight. -/
theorem goodFlight_reachable_ordered : Reachable goodFlight ∧ Ordered goodFlight :=
  ⟨goodFlight_reachable, goodFlight_ordered⟩

theorem goodFlight_reachable_hyps :
    Reachable goodFlight ∧ Ownership goodFlight ∧ Lifetime goodFlight :=
  ⟨goodFlight_reachable, goodFlight_ownership, goodFlight_lifetime⟩

/-- MECHANISM AT WORK: the guarded machine REFUSES the bad sequence
    consume -> submit -> done (consume fires before any submit). -/
theorem guard_refuses_consume_before_submit :
    mRun [.consume, .submit, .done] mInit = none := by decide

/-- MECHANISM AT WORK: the guarded machine REFUSES done before consume. -/
theorem guard_refuses_done_before_consume :
    mRun [.submit, .done, .consume] mInit = none := by decide

/-- The final state of the UNGUARDED bad run consume -> submit -> done. -/
def sBadU : MState where
  clock := 4
  didSubmit := true
  didConsume := true
  didDone := true
  tSubmit := 2
  tConsume := 1
  tDone := 3

/-- A well-formed flight with the bad ordering reached by the unguarded run. -/
def badUFlight : OrderedFlight where
  t_submit  := 2
  t_consume := 1
  t_done    := 3
  src := fun _ => 0
  dst := fun _ => 0

/-- The bad ordering IS reachable when the guards are absent (so the type does
    not rule it out, and the guards are the mechanism that prevents it). -/
theorem badUFlight_reachable_unguarded : ReachableUnguarded badUFlight :=
  ⟨[.consume, .submit, .done], sBadU, by decide⟩

theorem badUFlight_not_ordered : ¬ Ordered badUFlight := by decide

/-- Non-vacuity, paired witnesses for the ordering theorem: a REACHABLE flight
    satisfies it, and a well-formed (indeed unguarded-reachable) flight violates
    it. The ordering is not valid by type alone. -/
theorem ordering_witnesses :
    (∃ f : OrderedFlight, Reachable f ∧ Ordered f) ∧
    (∃ f : OrderedFlight, ReachableUnguarded f ∧ ¬ Ordered f) :=
  ⟨⟨goodFlight, goodFlight_reachable, goodFlight_ordered⟩,
    ⟨badUFlight, badUFlight_reachable_unguarded, badUFlight_not_ordered⟩⟩

/-! ## 8. Axiom audit: proved theorems use only standard Lean axioms -/

#print axioms submit_le_consume
#print axioms consume_le_done
#print axioms ordering
#print axioms ordering_of_ownership_lifetime
#print axioms submit_le_done
#print axioms ordered_iff
#print axioms byteEqBadOrder_bytes
#print axioms byteEqBadOrder_visible
#print axioms byteEqBadOrder_not_ordered
#print axioms ordering_not_from_bytes
#print axioms byteEqBadOrder2_bytes
#print axioms byteEqBadOrder2_not_ordered
#print axioms orderedDiffBytes_ordered
#print axioms orderedDiffBytes_visible
#print axioms orderedDiffBytes_not_bytes
#print axioms ordering_not_from_bytes_converse
#print axioms mutant_consume_lt_submit_fails_first
#print axioms mutant_consume_lt_submit_fails
#print axioms mutant_done_lt_consume_fails_second
#print axioms mutant_done_lt_consume_fails
#print axioms ordering_not_vacuous
#print axioms goodFlight_ordered
#print axioms goodFlight_visibility
#print axioms goodFlight_ownership
#print axioms goodFlight_lifetime
#print axioms goodFlight_hyps
#print axioms goodFlight_bytes
#print axioms goodFlight_reachable
#print axioms goodFlight_reachable_ordered
#print axioms goodFlight_reachable_hyps
#print axioms guard_refuses_consume_before_submit
#print axioms guard_refuses_done_before_consume
#print axioms badUFlight_reachable_unguarded
#print axioms badUFlight_not_ordered
#print axioms ordering_witnesses

end Ordering