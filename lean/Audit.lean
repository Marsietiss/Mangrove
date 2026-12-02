import ZeroCopy

open ZeroCopy

/-
  AXIOM CENSUS (L2). Run: lake env lean Audit.lean

  Every PROVED result must depend only on the standard Lean axioms
  (propext / Classical.choice / Quot.sound). NO proved result may depend on
  `sorryAx` or on the hardware axiom `pb13_h_lim`.

  PB-13 (`pb13_h_lim`) is the SINGLE H_Lim axiom. None of the eight modelling
  defects F1..F8 establishes a hardware limitation.

  The two `conjecture_*` results are OPEN (I_Lim / U_Lim), marked `sorry`, and
  depend on `sorryAx`; they are never claimed proved.

  Verification levels: this census establishes L2 (axiom audit). Together with
  the kernel-checked proofs (L1) and the must-fail / mutation controls below
  (L3) and the contract correspondence (L4), the work establishes AT MOST L1-L4.
  L5 (implementation refinement) and L6 (hardware canaries) are NOT established.
-/

-- ===== Section 1: backing identity / homes (STANDARD) =====
#print axioms pb1
#print axioms pb4_gen
#print axioms pb2
#print axioms pb19

-- ===== Section 2: PB-13 model (STANDARD) and the single H_Lim axiom =====
#print axioms pb13_model_dma_dirty
#print axioms pb13_dma_not_asked
#print axioms pb13_h_lim          -- H_Lim: the ONLY hardware axiom

-- ===== Section 3: PB-18 legacy byte-level layer (STANDARD, restated with
--       the F4 coherence hypothesis; byte equality is NOT the contract) =====
#print axioms pb18_visibility
#print axioms delivered_eq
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
#print axioms snapCreate_eq
#print axioms snapCreate_card_eq

-- ===== Section 4: the event ladder / the real contract (STANDARD) =====
#print axioms ordering_from_hypotheses
#print axioms contract_completion_safe
#print axioms deliveredL_eq
#print axioms deliveredL_prefix
#print axioms ladder_visibility
#print axioms ladderA_visibility_discharged
#print axioms snapshot_equals_source_at_creation
#print axioms coverage_to_prevention
#print axioms vacuity_canary       -- F8: the OLD existential form is trivial

-- ===== Section 5: SEPARATION theorems (STANDARD) =====
-- correct bytes does NOT imply contract acceptance (witness C)
#print axioms bytes_correct_not_contract
-- contract acceptance does NOT imply SnapshotCorrect (witness B)
#print axioms contract_not_snapshot
-- ordering acceptance does NOT imply visibility (stale flight)
#print axioms contract_not_visibility

-- ===== Section 6: MUST-FAIL controls and reachable positive witnesses (L3).
--       Each safety result has a legal reachable witness AND a well-formed
--       violator; the type does not rule out the bad execution. =====
-- F1/F2/F5: A and B accepted, C rejected despite correct bytes
#print axioms ladderA_wf
#print axioms ladderA_valid
#print axioms ladderA_accepts
#print axioms ladderB_wf
#print axioms ladderB_valid
#print axioms ladderB_accepts
#print axioms ladderB_not_snapshot
#print axioms ladderC_wf
#print axioms ladderC_valid
#print axioms ladderC_bytes_correct
#print axioms ladderC_rejected
#print axioms ladderC_completion_unsafe
#print axioms ladderC_no_lifetime
-- F3: wait before signal is invalid / stuck; wait after signal is valid
#print axioms stepGuard_wait_unsignaled
#print axioms enabledB_iff
#print axioms validRun_cons
#print axioms waitBeforeSignal_wf
#print axioms waitBeforeSignal_invalid
#print axioms waitBeforeSignal_stuck
#print axioms waitAfterSignal_valid
-- F4: stale backing fails visibility; coherent case discharges it
#print axioms ladderStale_accepts
#print axioms ladderStale_not_visible
#print axioms ladderA_visible
-- F6: created snapshot correct; uncreated zero backing fails
#print axioms ladderSnap_accepts
#print axioms ladderSnap_created_correct
#print axioms ladderUncreated_wf
#print axioms ladderUncreated_valid
#print axioms ladderUncreated_not_correct
-- F7: enforced mechanism prevents; coverage gap fails
#print axioms ladderGuarded_prevented
#print axioms ladderUnguarded_coverage_gap
-- F8: concrete relevant done positive witness
#print axioms ladderA_relevant_done

-- ===== Section 7: PB-3 / PB-6 / PB-7 / PB-8 / PB-11 / PB-22 (STANDARD) =====
#print axioms pb3_no_second_home
#print axioms pb11_unresolved
#print axioms pb11_nohome
#print axioms pb11_ambiguous
#print axioms pb11_direct_reuses
#print axioms pb6_crossing_refused
#print axioms pb6_inside_ok
#print axioms pb7_refused
#print axioms pb7_frees
#print axioms pb7_separate_edges
#print axioms pb8_ordered_retirement
#print axioms pb22_no_lost_write

-- ===== Section 8: OPEN conjectures (sorryAx), explicitly NOT proved =====
-- U_Lim: empirical ring-book coverage gap (F7)
#print axioms conjecture_pb18c_coverage_to_prevention
-- U_Lim: WHICH signal authorizes reuse of a given source (F8)
#print axioms conjecture_relevant_done
