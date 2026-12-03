/-
  ZeroCopy/Regression.lean

  Regression suite for the revised PB-18 consumption-epoch contract, built on an
  explicit event LADDER (a flat event sequence run from init), NOT on the core's
  `CopyTrace` segment order.

  CORE DEFECT THIS SUITE DOES NOT INHERIT (CODE): the core `CopyTrace` skeleton is
  `pre ++ [copyRecord] ++ midBefore ++ boundary ++ midAfter ++ [copyExec] ++ post`,
  so consumption (`copyExec`) is baked LAST, after the done signal in `boundary`.
  The core's `legalWriteTrace` therefore runs Submit -> Write -> Signal -> Wait ->
  GPU copy: the completion signal PRECEDES consumption. By the console event
  ladder (KIT, PB-18: "source read after the relevant done = CONFIRMED violation")
  that ordering is NOT console-legal, even though its bytes match. This suite
  defines legality on a ladder where CONSUMPTION PRECEDES the relevant done
  signal, and treats the legacy `legalWriteTrace` shape as a REJECTED execution
  (`execLegacy`, a must-fail control).

  WHAT IS PROVED:
    * A and B are LEGAL and REACHABLE: each is exhibited as a concrete event
      sequence from init, well-formed, with submit < consume < done.
    * C is a WELL-FORMED counterexample: constructible from init, delivering
      byte-for-byte the CORRECT bytes (under BOTH the revised outcome and the old
      SnapshotCorrect reference), yet REJECTED because done precedes consume.
    * Positive controls (mutants) in both directions, so the tests can fail.
    * Separation: byte equality does not imply acceptance; acceptance does not
      imply SnapshotCorrect; two executions with identical delivered bytes get
      opposite verdicts.

  ACCEPTANCE IS AN ORDERING RULE, NEVER BYTE EQUALITY. `Accepted e` = well-formed
  + (submit before consume) + (consume before done). Byte correctness is a
  separate property, proved per execution, and C witnesses that correct bytes do
  not imply acceptance.

  FOUR PROPERTY FAMILIES (distinct and named):
    (1) Visibility          : delivery is the card's LIVE read at consumption.
    (2) Race-free outcome   : delivery equals the consumption-epoch source bytes;
                              unordered post-submission writes before consume are
                              legal and reflected.
    (3) Completion safety   : consumption precedes the relevant done signal.
    (4) Internal correctness: the source is unchanged from submit to consume
                              (a private snapshot intact; conservative).
  In the corrected ladder, consumption IS the boundary, so (1) and (2) coincide
  as the equation delivered = consumedSrc; the core separated them only because
  its defective order put done before consume. (3) is the deciding guard.

  WHICH FAMILY EACH EXECUTION TESTS:
    A : Visibility + Race-free outcome (unordered post-submission write that does
        NOT change the consumed bytes), with completion safety satisfied.
    B : Race-free outcome (unordered post-submission write that DOES change the
        bytes vs the record; SnapshotCorrect fails, the revised contract holds),
        with completion safety satisfied. The case the old definition wrongly
        rejected.
    C : Completion safety (PB-18). Done precedes consume; bytes correct; rejected.

  VERIFICATION LEVELS (HARD classification; table in LEAN-REGRESSION-1.md):
    L1 Lean kernel acceptance : this file checks (lake build / lake env lean).
    L2 axiom audit            : #print axioms below; standard axioms only, no
                                sorryAx, no pb13_h_lim.
    L3 vacuity + mutation     : the mutants and non-vacuity witnesses (PRIMARY).
    L4 console correspondence : the acceptance guard (consume before done) is the
                                PB-18 event-ladder "source read completes before
                                done = legal" rung (KIT, own words).
    L5 implementation refinement (Rust preserves the guarantees) and L6 hardware
    canaries are NOT established here. This is NOT a verified implementation.

  Labels: model facts are CODE (checked proof from the read-only core semantics);
  contract citations are KIT (console guarantee, own words, no platform text).
  Nothing is declared impossible. No sorry is added; the core's two U_Lim
  conjectures and its H_Lim axiom are not used.

  Neutral names only: "title" = guest program, "card" = GPU, "host" = translation
  layer. Rule ids (PB) are our own contract ids. Core Lean only.

  REVISION (core F4 repair, 2026-12-02): the revised core separates `State.cardMem`
  (what the card actually reads) from host `mem`, and `copyExec` delivers `cardMem src`.
  A host `titleWrite` reaches the card only after an explicit `sync` coherence event.
  Every trace below therefore publishes its writes with `sync bSrc` before consumption,
  so the card-visible source equals the host source at the read. The intended delivered
  byte values are UNCHANGED (A=3, B=7, C=5, Legacy=7, A_mut=3, C_mut=5); the repair adds
  the coherence step, it does not flip any expectation. Reachability is now the guarded
  core obligation `ValidRun` (F3), proved per execution; A and B are legal AND reachable.
-/
import ZeroCopy

namespace ZeroCopy
namespace Regression

-- Computable equality on events, so ladder positions and byte values are
-- mechanically decidable. The revised core already derives `DecidableEq Event`;
-- this local instance is redundant but harmless (kept so the module is
-- self-contained). A `deriving` command cannot carry a doc comment, so this is a
-- plain comment.
deriving instance DecidableEq for Event

/-! ## 1. Executions as a flat event ladder (not the core's consumption-last segments) -/

/-- An execution: a flat event sequence run from `init`, with a designated copy
    (src -> dst) and a relevant done signal index. The order of submit, consume
    and done is NOT baked in; it is checked by the acceptance guard. -/
structure Exec where
  src    : Backing
  dst    : Backing
  done   : Nat
  events : List Event

def submitEv (e : Exec) : Event := .copyRecord e.src e.dst   -- submit (record, no bytes)
def consumeEv (e : Exec) : Event := .copyExec e.src e.dst    -- consume (card reads LIVE src)
def doneEv (e : Exec) : Event := .signal e.done              -- relevant done signal

/-- Position of the first occurrence of `ev` (the list length if absent). -/
def pos (es : List Event) (ev : Event) : Nat :=
  es.findIdx (fun x => decide (x = ev))

/-- Well-formed: the event sequence contains the designated submit, consume and
    done events. Well-formedness records PRESENCE only. Reachability from init with
    guards satisfied is the separate core obligation `ValidRun` (F3): `step` is
    total, but a `waitSignal` before its signal is not a valid execution and cannot
    advance. The legal witnesses A and B discharge both presence and `ValidRun`
    (see `regression_A_legal_reachable` / `regression_B_legal_reachable`). -/
@[reducible] def WellFormed (e : Exec) : Prop :=
  pos e.events (submitEv e) < e.events.length ∧
  pos e.events (consumeEv e) < e.events.length ∧
  pos e.events (doneEv e) < e.events.length

/-- Ordering guard: submit precedes consumption. -/
@[reducible] def SubmitBeforeConsume (e : Exec) : Prop :=
  pos e.events (submitEv e) < pos e.events (consumeEv e)

/-- Ordering guard (completion safety): consumption precedes the relevant done
    signal. This is the PB-18 event-ladder rung "source read completes before
    done = legal" (KIT). Its negation is "source read after the relevant done =
    CONFIRMED violation". -/
@[reducible] def ConsumeBeforeDone (e : Exec) : Prop :=
  pos e.events (consumeEv e) < pos e.events (doneEv e)

@[reducible] def LegalOrdering (e : Exec) : Prop := SubmitBeforeConsume e ∧ ConsumeBeforeDone e

/-- Contract acceptance = well-formed + the ordering guard. NOT byte equality. -/
def Accepted (e : Exec) : Prop := WellFormed e ∧ LegalOrdering e

/-! ## 2. Byte notions (computed from init) and the four families -/

/-- Events strictly before the first occurrence of `ev`. -/
def prefixBefore (es : List Event) (ev : Event) : List Event :=
  es.takeWhile (fun x => decide (x ≠ ev))

/-- Bytes delivered to dst by running the whole execution from init. -/
def delivered (e : Exec) : Byte := (run e.events init).mem e.dst

/-- Source bytes the card reads LIVE at consumption (the consumption epoch). -/
def consumedSrc (e : Exec) : Byte :=
  (run (prefixBefore e.events (consumeEv e)) init).mem e.src

/-- Source bytes at the submit call (the record). -/
def recorded (e : Exec) : Byte :=
  (run (prefixBefore e.events (submitEv e)) init).mem e.src

/-- (1) Visibility: delivery is the card's live read at consumption. -/
def Visibility (e : Exec) : Prop := delivered e = consumedSrc e

/-- (2) Race-free outcome: delivery equals the consumption-epoch source bytes.
    Unordered post-submission writes before consume are legal and reflected. -/
def RaceFreeOutcome (e : Exec) : Prop := delivered e = consumedSrc e

/-- (3) Completion safety: consumption precedes the relevant done signal. -/
def CompletionSafety (e : Exec) : Prop := ConsumeBeforeDone e

/-- (4) Internal correctness: the source is unchanged from submit to consume
    (a private snapshot intact). Conservative sufficient condition. -/
def InternalCorrectness (e : Exec) : Prop := recorded e = consumedSrc e

/-- The OLD over-strict reference, kept separate: delivery equals the record-time
    bytes. NOT the contract, and NOT the acceptance criterion. -/
def SnapshotCorrect (e : Exec) : Prop := delivered e = recorded e

/-! ## 3. Structural lemmas (acceptance is the ordering rule) -/

theorem accepted_wf (e : Exec) (h : Accepted e) : WellFormed e := h.1
theorem accepted_ordering (e : Exec) (h : Accepted e) : LegalOrdering e := h.2
theorem accepted_completion_safety (e : Exec) (h : Accepted e) : CompletionSafety e := h.2.2

/-- A done-before-consume execution is rejected, regardless of any byte value.
    The rejection is purely positional. -/
theorem done_before_consume_rejects (e : Exec) (h : ¬ ConsumeBeforeDone e) :
    ¬ Accepted e := by
  intro ha
  exact h ha.2.2

/-! ## 4. Concrete executions A, B, C (finite, mechanically decidable)

    Each is a flat event sequence from init. The legal ones place consume BEFORE
    done; the counterexample places done BEFORE consume. -/

/-- A: LEGAL and REACHABLE. An unordered post-submission write that does NOT
    change the consumed bytes (writes the same value 3). Ladder from init:
      titleWrite 3 ; sync ; submit ; titleWrite 3 ; sync ; consume ; done(signal) ; wait.
    submit(2) < consume(5) < done(6). Tests Visibility + Race-free outcome.
    F4 coherence: each host `titleWrite` is followed by `sync bSrc`, publishing the
    bytes to the card-visible side so the card's live read at consumption sees 3.
    Without `sync` the revised `copyExec` reads stale `cardMem` (0); the `sync` is
    the coherence step that makes delivery equal the intended host bytes. -/
def execA : Exec where
  src := bSrc
  dst := bDst
  done := 1
  events :=
    [.titleWrite bSrc 3,
     .sync bSrc,
     .copyRecord bSrc bDst,
     .titleWrite bSrc 3,
     .sync bSrc,
     .copyExec bSrc bDst,
     .signal 1,
     .waitSignal 1]

/-- B: LEGAL and REACHABLE. An unordered post-submission write that DOES change
    the bytes vs the record (0 -> 7), placed before consumption so the card reads
    the new value live. Ladder from init:
      submit ; titleWrite 7 ; sync ; consume ; done(signal) ; wait.
    submit(0) < consume(3) < done(4). SnapshotCorrect FAILS (7 != 0); the revised
    outcome holds (delivered = consumed = 7). Tests Race-free outcome. This is the
    case the old over-strict definition wrongly rejected.
    F4 coherence: `sync bSrc` publishes the unordered write to the card-visible side
    before consumption, so the card's live read sees 7 (not the stale 0). -/
def execB : Exec where
  src := bSrc
  dst := bDst
  done := 1
  events :=
    [.copyRecord bSrc bDst,
     .titleWrite bSrc 7,
     .sync bSrc,
     .copyExec bSrc bDst,
     .signal 1,
     .waitSignal 1]

/-- C: WELL-FORMED counterexample. Done precedes consume; the delivered bytes are
    CORRECT under BOTH the revised outcome and the old SnapshotCorrect reference
    (recorded = consumed = delivered = 5). Ladder from init:
      titleWrite 5 ; sync ; submit ; done(signal) ; wait ; consume.
    submit(2) < done(3) < consume(5): consume is AFTER done, the forbidden order.
    Tests Completion safety (PB-18). Rejected by ordering, not by any byte
    mismatch. F4 coherence: `sync bSrc` publishes the pre-submit write so the card
    reads 5 at consumption; the bytes are correct, yet the ordering is illegal. -/
def execC : Exec where
  src := bSrc
  dst := bDst
  done := 1
  events :=
    [.titleWrite bSrc 5,
     .sync bSrc,
     .copyRecord bSrc bDst,
     .signal 1,
     .waitSignal 1,
     .copyExec bSrc bDst]

/-- The core's `legalWriteTrace` shape, flattened: Submit -> Write -> Sync ->
    Signal -> Wait -> GPU copy. The core called this "correct" (CopyCorrect); by the
    console ladder it is done-before-consume and is REJECTED here. A must-fail
    control naming the core defect. This now matches the revised core's
    `legalWriteTrace` exactly (its `midBefore` is `[titleWrite bSrc 7, sync bSrc]`).
    F4 coherence: `sync bSrc` publishes the write so delivery is 7 (byte-correct),
    while the ordering remains illegal. -/
def execLegacy : Exec where
  src := bSrc
  dst := bDst
  done := 1
  events :=
    [.copyRecord bSrc bDst,
     .titleWrite bSrc 7,
     .sync bSrc,
     .signal 1,
     .waitSignal 1,
     .copyExec bSrc bDst]

/-! ### 4a. Reachability of A and B: exhibit the event sequence from init -/

theorem execA_sequence :
    execA.events =
      [.titleWrite bSrc 3, .sync bSrc, .copyRecord bSrc bDst, .titleWrite bSrc 3,
       .sync bSrc, .copyExec bSrc bDst, .signal 1, .waitSignal 1] := rfl

theorem execB_sequence :
    execB.events =
      [.copyRecord bSrc bDst, .titleWrite bSrc 7, .sync bSrc, .copyExec bSrc bDst,
       .signal 1, .waitSignal 1] := rfl

theorem execA_wellFormed : WellFormed execA := by decide
theorem execB_wellFormed : WellFormed execB := by decide
theorem execC_wellFormed : WellFormed execC := by decide
theorem execLegacy_wellFormed : WellFormed execLegacy := by decide

/-- A satisfies the ordering guards: submit < consume < done. -/
theorem execA_legalOrdering : LegalOrdering execA := by decide
/-- B satisfies the ordering guards: submit < consume < done. -/
theorem execB_legalOrdering : LegalOrdering execB := by decide

/-! ### 4a'. Guarded reachability (F3): every wait is enabled when reached

    The revised core guards `waitSignal` (`Enabled` / `ValidRun` / `stepGuard`): a
    wait on an unsignaled signal cannot advance. "REACHABLE from init with guards
    satisfied" is therefore the core's `ValidRun` obligation, proved here for every
    execution by `decide`. Each trace tells `signal 1` before `waitSignal 1`, so the
    guard holds and the sequence is a valid execution from `init`. -/

theorem execA_valid : ValidRun execA.events init := by decide
theorem execB_valid : ValidRun execB.events init := by decide
theorem execC_valid : ValidRun execC.events init := by decide
theorem execLegacy_valid : ValidRun execLegacy.events init := by decide
-- The mutant validity theorems are stated in section 5, after the mutants are defined.

/-! ### 4b. Byte values (computed by run from init) -/

theorem execA_delivered : delivered execA = 3 := by decide
theorem execA_consumed : consumedSrc execA = 3 := by decide
theorem execA_recorded : recorded execA = 3 := by decide

theorem execB_delivered : delivered execB = 7 := by decide
theorem execB_consumed : consumedSrc execB = 7 := by decide
theorem execB_recorded : recorded execB = 0 := by decide

theorem execC_delivered : delivered execC = 5 := by decide
theorem execC_consumed : consumedSrc execC = 5 := by decide
theorem execC_recorded : recorded execC = 5 := by decide

theorem execLegacy_delivered : delivered execLegacy = 7 := by decide
theorem execLegacy_consumed : consumedSrc execLegacy = 7 := by decide
theorem execLegacy_recorded : recorded execLegacy = 0 := by decide

/-! ### 4c. The essential regression verdicts -/

/-- A is ACCEPTED (well-formed + legal ordering). Guarded reachability from init is
    proved separately (`execA_valid`) and combined below. -/
theorem regression_A_accepted : Accepted execA :=
  ⟨execA_wellFormed, execA_legalOrdering⟩

/-- B is ACCEPTED (well-formed + legal ordering). Guarded reachability from init is
    proved separately (`execB_valid`) and combined below. -/
theorem regression_B_accepted : Accepted execB :=
  ⟨execB_wellFormed, execB_legalOrdering⟩

/-- A is LEGAL and REACHABLE: accepted by the ordering contract AND a valid guarded
    execution from init (F3). The reachable positive witness for the contract. -/
theorem regression_A_legal_reachable : Accepted execA ∧ ValidRun execA.events init :=
  ⟨regression_A_accepted, execA_valid⟩

/-- B is LEGAL and REACHABLE: accepted by the ordering contract AND a valid guarded
    execution from init (F3). The reachable positive witness for the contract. -/
theorem regression_B_legal_reachable : Accepted execB ∧ ValidRun execB.events init :=
  ⟨regression_B_accepted, execB_valid⟩

/-- C's ordering violation: done precedes consume. Purely positional, no bytes. -/
theorem execC_done_before_consume : ¬ ConsumeBeforeDone execC := by decide

/-- C is REJECTED. The proof uses ONLY the ordering violation, never a byte
    value, so the rejection does NOT follow from a byte mismatch. -/
theorem regression_C_rejected : ¬ Accepted execC :=
  done_before_consume_rejects execC execC_done_before_consume

/-- C's delivered bytes ARE correct under the revised contract
    (delivered = consumed = 5). Proved SEPARATELY from the rejection. -/
theorem regression_C_bytes_correct : RaceFreeOutcome execC := by
  simp only [RaceFreeOutcome, execC_delivered, execC_consumed]

/-- C's bytes are correct even under the OLD over-strict reference
    (delivered = recorded = 5). Byte equality, old or revised, cannot be the
    acceptance criterion: C passes both yet is rejected. -/
theorem regression_C_snapshot_correct : SnapshotCorrect execC := by
  simp only [SnapshotCorrect, execC_delivered, execC_recorded]

/-- The legacy core shape is REJECTED (done before consume), though its revised
    outcome bytes are correct (delivered = consumed = 7). -/
theorem execLegacy_done_before_consume : ¬ ConsumeBeforeDone execLegacy := by decide
theorem regression_legacy_rejected : ¬ Accepted execLegacy :=
  done_before_consume_rejects execLegacy execLegacy_done_before_consume
theorem execLegacy_bytes_correct : RaceFreeOutcome execLegacy := by
  simp only [RaceFreeOutcome, execLegacy_delivered, execLegacy_consumed]

/-- A satisfies Visibility, the revised outcome, internal correctness and the old
    reference (its unordered write does not change the value). -/
theorem regression_A_visibility : Visibility execA := by
  simp only [Visibility, execA_delivered, execA_consumed]
theorem regression_A_outcome : RaceFreeOutcome execA := by
  simp only [RaceFreeOutcome, execA_delivered, execA_consumed]
theorem regression_A_internal : InternalCorrectness execA := by
  simp only [InternalCorrectness, execA_recorded, execA_consumed]
theorem regression_A_snapshot : SnapshotCorrect execA := by
  simp only [SnapshotCorrect, execA_delivered, execA_recorded]

/-- B satisfies the revised outcome but NOT the old reference: the regression
    counterexample to `correct = (delivered = recorded)`, on a LEGAL ladder. -/
theorem regression_B_outcome : RaceFreeOutcome execB := by
  simp only [RaceFreeOutcome, execB_delivered, execB_consumed]
theorem regression_B_not_snapshot : ¬ SnapshotCorrect execB := by
  simp only [SnapshotCorrect, execB_delivered, execB_recorded]
  decide

/-! ## 5. Positive controls (mutants): the tests CAN fail

    Each mutant is the smallest change to its base execution (relocating the
    consume event across the done signal), and each verdict is proved. A zero
    without a must-fail case proves nothing. -/

/-- Mutant of A (must be REJECTED): move consume AFTER the done signal. The bytes
    stay correct (3); only the ordering changes. Mirrors C. F4 coherence: the same
    `sync bSrc` steps as A publish both writes, so delivery stays 3. -/
def execA_mut : Exec where
  src := bSrc
  dst := bDst
  done := 1
  events :=
    [.titleWrite bSrc 3,
     .sync bSrc,
     .copyRecord bSrc bDst,
     .titleWrite bSrc 3,
     .sync bSrc,
     .signal 1,
     .waitSignal 1,
     .copyExec bSrc bDst]

theorem execA_mut_done_before_consume : ¬ ConsumeBeforeDone execA_mut := by decide
theorem regression_A_mut_rejected : ¬ Accepted execA_mut :=
  done_before_consume_rejects execA_mut execA_mut_done_before_consume
theorem execA_mut_delivered : delivered execA_mut = 3 := by decide
theorem execA_mut_consumed : consumedSrc execA_mut = 3 := by decide
/-- The rejected A mutant still delivers correct bytes: rejection is ordering. -/
theorem execA_mut_bytes_correct : RaceFreeOutcome execA_mut := by
  simp only [RaceFreeOutcome, execA_mut_delivered, execA_mut_consumed]

/-- Mutant of B (must be REJECTED): move consume AFTER the done signal. This is
    exactly the legacy done-before-consume shape with the value-changing write
    (identical to `execLegacy`). F4 coherence: `sync bSrc` publishes the write, so
    it matches the revised core's `legalWriteTrace` shape; rejection is ordering. -/
def execB_mut : Exec where
  src := bSrc
  dst := bDst
  done := 1
  events :=
    [.copyRecord bSrc bDst,
     .titleWrite bSrc 7,
     .sync bSrc,
     .signal 1,
     .waitSignal 1,
     .copyExec bSrc bDst]

theorem execB_mut_done_before_consume : ¬ ConsumeBeforeDone execB_mut := by decide
theorem regression_B_mut_rejected : ¬ Accepted execB_mut :=
  done_before_consume_rejects execB_mut execB_mut_done_before_consume

/-- Mutant of C (must be ACCEPTED): the smallest change that makes C legal. Move
    consume BEFORE the done signal. The delivered bytes are IDENTICAL to C (5);
    only the ordering of consume vs done changes. This proves C's rejection is
    about the forbidden ordering, not about C being arbitrary or about its bytes.
    F4 coherence: `sync bSrc` publishes the write so delivery stays 5, as in C. -/
def execC_mut : Exec where
  src := bSrc
  dst := bDst
  done := 1
  events :=
    [.titleWrite bSrc 5,
     .sync bSrc,
     .copyRecord bSrc bDst,
     .copyExec bSrc bDst,
     .signal 1,
     .waitSignal 1]

theorem execC_mut_wellFormed : WellFormed execC_mut := by decide
theorem execC_mut_legalOrdering : LegalOrdering execC_mut := by decide
theorem regression_C_mut_accepted : Accepted execC_mut :=
  ⟨execC_mut_wellFormed, execC_mut_legalOrdering⟩
theorem execC_mut_delivered : delivered execC_mut = 5 := by decide
/-- C and its accepted mutant deliver the SAME bytes. -/
theorem regression_C_mut_bytes_same : delivered execC_mut = delivered execC := by
  rw [execC_mut_delivered, execC_delivered]

/-- Guarded reachability (F3) of the mutants: each tells `signal 1` before
    `waitSignal 1`, so each is a valid execution from init. The rejected mutants are
    rejected by ORDERING, not by an invalid wait. -/
theorem execA_mut_valid : ValidRun execA_mut.events init := by decide
theorem execB_mut_valid : ValidRun execB_mut.events init := by decide
theorem execC_mut_valid : ValidRun execC_mut.events init := by decide

/-! ## 6. Separation theorems (two directions, concrete witnesses) -/

/-- Direction 1: byte equality (revised outcome) does NOT imply acceptance.
    Witnessed by C: correct bytes, rejected by ordering. -/
theorem separation_bytes_not_acceptance :
    ∃ e : Exec, RaceFreeOutcome e ∧ ¬ Accepted e :=
  ⟨execC, regression_C_bytes_correct, regression_C_rejected⟩

/-- Direction 1 (stronger): even the OLD over-strict byte reference
    (SnapshotCorrect) does NOT imply acceptance. Witnessed by C. -/
theorem separation_snapshot_not_acceptance :
    ∃ e : Exec, SnapshotCorrect e ∧ ¬ Accepted e :=
  ⟨execC, regression_C_snapshot_correct, regression_C_rejected⟩

/-- Direction 2: acceptance does NOT imply SnapshotCorrect. Witnessed by B:
    accepted (legal ladder), yet delivered (7) != recorded (0). -/
theorem separation_acceptance_not_snapshot :
    ∃ e : Exec, Accepted e ∧ ¬ SnapshotCorrect e :=
  ⟨execB, regression_B_accepted, regression_B_not_snapshot⟩

/-- Universal form of direction 1. -/
theorem byte_equality_insufficient : ¬ (∀ e : Exec, RaceFreeOutcome e → Accepted e) := by
  intro h
  exact regression_C_rejected (h execC regression_C_bytes_correct)

/-- Universal form of direction 2. -/
theorem acceptance_not_snapshot : ¬ (∀ e : Exec, Accepted e → SnapshotCorrect e) := by
  intro h
  exact regression_B_not_snapshot (h execB regression_B_accepted)

/-- Two executions with IDENTICAL delivered bytes, one accepted and one rejected.
    Byte equality therefore cannot determine acceptance. Witnessed by C_mut
    (accepted, consume before done) and C (rejected, done before consume), both
    delivering 5. -/
theorem same_bytes_different_acceptance :
    ∃ e1 e2 : Exec, delivered e1 = delivered e2 ∧ Accepted e1 ∧ ¬ Accepted e2 :=
  ⟨execC_mut, execC, regression_C_mut_bytes_same,
    regression_C_mut_accepted, regression_C_rejected⟩

/-! ## 7. Non-vacuity: the predicate is neither always true nor always false,
    and a well-formed execution can violate it. -/

theorem acceptance_nonvacuous :
    (∃ e : Exec, Accepted e) ∧ (∃ e : Exec, WellFormed e ∧ ¬ Accepted e) :=
  ⟨⟨execA, regression_A_accepted⟩, ⟨execC, execC_wellFormed, regression_C_rejected⟩⟩

/-- Both directions exist for the acceptance predicate: a reachable legal witness
    and a well-formed violating witness. -/
theorem acceptance_both_directions :
    (∃ e : Exec, WellFormed e ∧ LegalOrdering e ∧ Accepted e) ∧
    (∃ e : Exec, WellFormed e ∧ ¬ LegalOrdering e ∧ ¬ Accepted e) :=
  ⟨⟨execA, execA_wellFormed, execA_legalOrdering, regression_A_accepted⟩,
   ⟨execC, execC_wellFormed, fun h => execC_done_before_consume h.2,
    regression_C_rejected⟩⟩

/-! ## 8. Two flights reusing one chunk before the next frame origin -/

private def secondDst : Backing := ⟨2, 0, 0⟩

/-- Guest signal 1 lets the title reuse the chunk before flight 1 reads it.
    The second copy targets a different backing. Signal 3 is the next frame origin. -/
private def sameFrameEarly : Exec where
  src := bSrc
  dst := bDst
  done := 1
  events :=
    [.titleWrite bSrc 5, .sync bSrc, .copyRecord bSrc bDst,
     .signal 1, .waitSignal 1, .titleWrite bSrc 7, .sync bSrc,
     .copyRecord bSrc secondDst, .copyExec bSrc bDst, .retire 1,
     .copyExec bSrc secondDst, .retire 2, .signal 2, .signal 3]

/-- The first copy reads and retires before the title gets its reuse signal. -/
private def sameFrameOrdered : Exec where
  src := bSrc
  dst := bDst
  done := 1
  events :=
    [.titleWrite bSrc 5, .sync bSrc, .copyRecord bSrc bDst,
     .copyExec bSrc bDst, .retire 1, .signal 1, .waitSignal 1,
     .titleWrite bSrc 7, .sync bSrc, .copyRecord bSrc secondDst,
     .copyExec bSrc secondDst, .retire 2, .signal 2, .signal 3]

/-- The next frame origin accepts both traces. The chunk's own completion
    rejects the early trace, whose first destination sees the second write. -/
theorem same_frame_reuse_requires_chunk_completion :
    ValidRun sameFrameEarly.events init ∧ ValidRun sameFrameOrdered.events init ∧
    Accepted { sameFrameEarly with done := 3 } ∧ Accepted { sameFrameOrdered with done := 3 } ∧
    ¬ Accepted sameFrameEarly ∧ Accepted sameFrameOrdered ∧
    delivered sameFrameEarly = 7 ∧ delivered sameFrameOrdered = 5 ∧
    (run sameFrameEarly.events init).mem secondDst = 7 ∧
    (run sameFrameOrdered.events init).mem secondDst = 7 := by
  simp only [Accepted]
  decide

/-! ## 9. Axiom audit (L2): every proved theorem here depends only on the standard
    Lean axioms (propext / Classical.choice / Quot.sound), never on sorryAx and
    never on the H_Lim axiom pb13_h_lim. This file adds no sorry. -/

#print axioms accepted_wf
#print axioms accepted_ordering
#print axioms accepted_completion_safety
#print axioms done_before_consume_rejects
#print axioms execA_wellFormed
#print axioms execB_wellFormed
#print axioms execC_wellFormed
#print axioms execA_legalOrdering
#print axioms execB_legalOrdering
#print axioms regression_A_accepted
#print axioms regression_B_accepted
#print axioms execC_done_before_consume
#print axioms regression_C_rejected
#print axioms regression_C_bytes_correct
#print axioms regression_C_snapshot_correct
#print axioms regression_legacy_rejected
#print axioms execLegacy_bytes_correct
#print axioms regression_A_visibility
#print axioms regression_A_outcome
#print axioms regression_A_internal
#print axioms regression_A_snapshot
#print axioms regression_B_outcome
#print axioms regression_B_not_snapshot
#print axioms regression_A_mut_rejected
#print axioms execA_mut_bytes_correct
#print axioms regression_B_mut_rejected
#print axioms regression_C_mut_accepted
#print axioms regression_C_mut_bytes_same
#print axioms separation_bytes_not_acceptance
#print axioms separation_snapshot_not_acceptance
#print axioms separation_acceptance_not_snapshot
#print axioms byte_equality_insufficient
#print axioms acceptance_not_snapshot
#print axioms same_bytes_different_acceptance
#print axioms acceptance_nonvacuous
#print axioms acceptance_both_directions
-- Guarded reachability (F3) and the combined legal+reachable witnesses.
#print axioms execA_valid
#print axioms execB_valid
#print axioms execC_valid
#print axioms execLegacy_valid
#print axioms execA_mut_valid
#print axioms execB_mut_valid
#print axioms execC_mut_valid
#print axioms regression_A_legal_reachable
#print axioms regression_B_legal_reachable
#print axioms same_frame_reuse_requires_chunk_completion

end Regression
end ZeroCopy
