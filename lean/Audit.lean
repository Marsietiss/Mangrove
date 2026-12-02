import ZeroCopy

open ZeroCopy

-- Proved theorems: should depend only on standard Lean axioms
-- (propext / Classical.choice / Quot.sound), never on `sorryAx` or `pb13_h_lim`.
#print axioms pb1
#print axioms pb4_gen
#print axioms pb2
#print axioms pb19
#print axioms pb13_model_dma_dirty
#print axioms pb13_dma_not_asked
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
#print axioms pb3_no_second_home
#print axioms pb11_direct_reuses
#print axioms pb6_crossing_refused
#print axioms pb6_inside_ok
#print axioms pb7_refused
#print axioms pb7_frees
#print axioms pb7_separate_edges
#print axioms pb8_ordered_retirement
#print axioms pb22_no_lost_write

-- The hardware limit is an axiom (H_Lim).
#print axioms pb13_h_lim

-- The open routes are conjectures (sorryAx), explicitly NOT proved.
#print axioms conjecture_pb18c_coverage_to_prevention
#print axioms conjecture_relevant_done