# Lean revision 2: the contract is an execution-ordering predicate, not byte equality

2026-12-02. This document CORRECTS and supersedes the central claim of
`lean-formalization.md` (published at 6c73228). The correction is explicit rather than a
silent replacement.

## CORRECTION to the exemplar published in the previous revision

The exemplar `legalWriteTrace`, published in commit 6c73228 and described there as a
console-legal execution that violates the over-strict `delivered = recorded` reading, is NOT
console-legal. Its event order is submit, write, completion signal, wait, then consumption:
the relevant completion signal PRECEDES source consumption. The trace type appended
consumption last (`pre ++ [copyRecord] ++ midBefore ++ boundary ++ midAfter ++ [copyExec] ++ post`),
so every trace in that model had premature completion by construction, and an ordering
theorem over it would have been vacuous.

`pb18_regression_counterexample` remains valid for what it actually proves: the two
byte-equality predicates differ. It does not witness a legal execution. An execution with
illegal completion ordering can satisfy both the byte-equality predicate (bytes unchanged)
and the old no-writes completion-safety predicate. Correct output is not correct execution
ordering.

The previous revision's claim that `CopyCorrect t := delivered t = atBoundary t` is the
console contract is WITHDRAWN. Byte equality at either epoch is not the guarantee.

## What the revised model states

An independent source inspection found eight defects; all eight were confirmed against the
file and are answered.

- `Ladder`: submission, source consumption and relevant completion are INDEPENDENTLY ordered
  positions (`tSubmit`, `tConsume`, `tDone`), with no ordering constraint in the type.
- `ContractAccepts` is an ORDERING predicate. `ordering_from_hypotheses` derives
  `tSubmit <= tConsume <= tDone` from named ownership and lifetime hypotheses.
- `CompletionSafeL l := tConsume <= tDone` rejects premature completion even with zero
  intervening writes. The old no-writes meaning is kept as `CompletionSafeNoWrites`.
- `waitSignal` is guarded. `Enabled` / `ValidRun` / `stepGuard` make a wait on an unsignaled
  completion a stuck, invalid execution rather than a no-op.
- Visibility is no longer definitional. `State.cardMem` (what the card reads) is distinct
  from host `mem`, `sync` is the explicit coherence mechanism, and `VisibilityHyp` /
  `CoherentSrc` are real hypotheses. A stale-backing flight violates visibility.
- Snapshot creation is established: `snapCreate` copies source bytes at submit,
  `snapshot_equals_source_at_creation` proves it, and an uncreated zero-initialized backing
  fails `SnapshotCreatedCorrect`.
- `BookCoverage` is concrete over the ladder, and `PreventionMechanism` is an explicit
  DISCHARGEABLE hypothesis (I_Lim). Coverage alone does not prevent reuse.
- `RelevantDone` is concrete: completion caused by consumption AND the title actually keys
  reuse on it. `vacuity_canary` records that the previous `exists p : Prop, p` form was
  trivially provable. WHICH signal authorizes reuse during gameplay remains an open,
  labelled conjecture; no answer is invented.

Separation is proved in both directions: correct bytes does not imply contract acceptance
(witness C), and contract acceptance does not imply `SnapshotCorrect` (witness B). A third
separation shows ordering acceptance does not imply visibility (stale backing).

The revised regression suite accepts two reachable legal executions and rejects an
illegal-ordering execution whose delivered bytes are CORRECT. The old exemplar's shape is
retained as a rejected execution.

## Verification levels: what this establishes, and what it does not

| level | meaning | established here |
|---|---|---|
| L1 | Lean kernel acceptance (the proof is mathematically valid) | yes, every proved result |
| L2 | axiom audit (no unauthorized assumptions) | yes |
| L3 | vacuity and mutation tests (the spec distinguishes correct from incorrect) | yes |
| L4 | contract correspondence (the model represents the intended guarantees) | yes, at the model level |
| L5 | implementation refinement (the actual code preserves those guarantees) | NO |
| L6 | hardware canaries (the assumptions hold on the tested hardware) | NO |

Passing L1-L4 is a meaningful achievement, NOT a verified implementation. A matching function
name is not L5. Code inspection, executable assertions and model correspondence are distinct
evidence kinds and none of them is machine-checked implementation refinement.

BOTH-WITNESSES RULE: every safety theorem needs a legal, REACHABLE execution that satisfies it
(constructible from the initial state with guards satisfied, not an arbitrary term of the
type) AND a well-formed counterexample that violates it. A theorem whose type makes the bad
execution impossible by definition is VACUOUS and is flagged, not counted as a safety result.

A green kernel check is not evidence about a different level. Kernel acceptance of a proof of
the wrong property is not a failure of the prover; it is why independent specification review
is indispensable. All eight defects passed L1 and L2 cleanly and were caught only by source
inspection.

## Machine-checked state

`lake build` and `lake env lean Audit.lean` both exit 0. 84 census results. Every proved
result depends only on `propext` / `Classical.choice` / `Quot.sound`. The single isolated
hardware axiom (a DMA write does not set the CPU dirty bit) appears only in itself. `sorryAx`
appears only in the two explicitly labelled open conjectures. No proved result depends on
either.

## Module status

- `ZeroCopy.lean`, `Audit.lean`: checked, published.
- `ZeroCopy/Ordering.lean`: checked, axiom-free, published. Independent event ladder,
  ordering not derivable from byte equality (both directions), must-fail mutants for
  `tConsume < tSubmit` and `tDone < tConsume`, and a vacuity guard.
- `ZeroCopy/Regression.lean`, `ZeroCopy/Limits.lean`: written against the previous core and
  being repaired against the revised semantics. NOT published until they check. During the
  merge, the Limits module's own dependency firewall caught a `sorryAx` dependency in a
  result that had been standard; that is the audit working as intended, and it is being
  repaired or honestly reclassified, not silenced.

## Limitation classification

None of the eight modelling defects establishes a hardware limitation. The spec errors and
missing mechanisms are implementation-level (a different model or implementation states them
correctly); the mis-stated open problems are understanding-level. The single hardware axiom
remains the only proven hardware limit in the model. No impossibility is declared.
