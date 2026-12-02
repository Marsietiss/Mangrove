# LEAN-FORMALIZATION-1: the zero-copy memory model and contract set in Lean 4

Design sub-agent handback, 2026-12-02. Formalization only: no game launch, no game
run, no cargo build of the emulator, no push, no subagents. Neutral names throughout
("title" = the guest program, "card" = the GPU, "host" = the translation layer); no
platform text, game title or company name is reproduced. Rule ids (PB, MEM, WT, CP,
GX, LD) are our own contract ids from `docs/contracts/`.

> **SUPERSEDED (2026-12-02).** The revision below is kept for the record, not as the current
> model. Its central claim, that `CopyCorrect t := delivered t = atBoundary t` is the console
> contract, is WITHDRAWN: byte equality at either epoch is not the guarantee. Its
> `legalWriteTrace` exemplar is NOT console-legal, because the completion signal precedes
> source consumption. See `lean-revision-2.md` for the explicit correction, the ordering-based
> contract, and the verification levels (L1-L4 established, L5/L6 not).

## REVISION (2026-12-02, semantics fix): PB-18 is consumption-epoch, not record-time [SUPERSEDED]

The first cut defined `CopyCorrect t := delivered t = recorded t`. That formalizes
the OLD pre-reversal PB-18 (correctness = delivering the bytes present at submission).
Because `delivered = consumedSrc` (the card reads LIVE memory at execution) and
`recorded` is the source at the record, that definition collapsed to "no write at all
in the window" (`WindowFrozen`), so it REJECTED executions the console permits:
UNORDERED post-submission writes before the relevant completion may legally affect
the delivered value. The fix (this revision):

- `CopyTrace` is split at the completion boundary: `midBefore` (unordered
  post-submission events BEFORE the relevant completion), `boundary` (the completion
  signal + the title's wait that authorizes reuse), `midAfter` (events AFTER the
  completion but BEFORE the card's actual read). The full trace is
  `pre ++ [copyRecord] ++ midBefore ++ boundary ++ midAfter ++ [copyExec] ++ post`.
- `CopyCorrect t := delivered t = atBoundary t`, where `atBoundary` is the source
  bytes as of the completion boundary. Legal pre-completion writes are reflected on
  both sides and are CORRECT; only a post-boundary write that leaks into delivery is
  INCORRECT. Correctness is NOT `delivered = recorded`.
- The old definition is KEPT under a new name `SnapshotCorrect t := delivered t =
  recorded t`, a conservative deterministic-reference condition, not the contract.
- The model now distinguishes FOUR properties (section 5): Visibility, Race-free
  outcome, Completion safety, Internal correctness.
- The centerpiece is `pb18_regression_counterexample`: an execution that VIOLATES
  `SnapshotCorrect` yet SATISFIES the console contract (`CopyCorrect`), a mathematical
  counterexample to the original over-restrictive PB-18.

Re-checked after the revision: `lean ZeroCopy.lean` exit 0, `lake build` exit 0,
`lake env lean Audit.lean` exit 0; every proved theorem depends only on standard
axioms, no proved theorem uses `sorryAx` or `pb13_h_lim` (section 2).

## 1. Deliverables (paths)

- `W\lean\ZeroCopy.lean` : the model and the contract theorems (core Lean only, no
  Mathlib, no Batteries; checks with `lean` alone).
- `W\lean\lakefile.toml` , `W\lean\lean-toolchain` : the project (lib `ZeroCopy`,
  toolchain `leanprover/lean4:v4.36.0`).
- `W\lean\Audit.lean` : a `#print axioms` audit of every key theorem (run with
  `lake env lean Audit.lean`).
- `W\LEAN-FORMALIZATION-1.md` : this note.
- One WORKBOARD line, prefix `MAX-LEAN`.

## 2. Toolchain and check status (CHECKED, not claimed)

No lean/lake/elan was present. Installed elan + stable Lean 4 from the official
release (network reachable): toolchain `leanprover/lean4:v4.36.0` under
`%USERPROFILE%\.elan`. The installer download lives in `W\.lean-install\` (its own
directory).

Checks run, all green:
- `lean ZeroCopy.lean` : exit 0. The only warnings are the two intentional `sorry`
  conjectures (section 6).
- `lake build` : "Build completed successfully", exit 0 (same two `sorry` warnings).
- `lake env lean Audit.lean` : exit 0. `#print axioms` confirms:
  - every PROVED theorem depends only on the standard Lean axioms `propext`,
    `Classical.choice`, `Quot.sound` (the PB-7 group uses classical decidability for
    the `freeHome` guard);
  - NO proved theorem depends on `sorryAx` or on the hardware axiom `pb13_h_lim`;
  - `pb13_h_lim` is the single hardware axiom (H_Lim);
  - the two conjectures depend on `sorryAx` and are explicitly OPEN.

So there is no silent `sorry` in any theorem claimed proved.

## 3. The model

Sorts:
- `Backing` = (section `sec`, generation `gen`, 64 KiB page offset `off`). A guest
  virtual address is only a view: `View = Addr -> Option Backing`.
- `Home` = `watched` (host-private write-watched, CPU dirty tracking works) | `card`
  (device-local placed memory) | `heap` (host placed heap opened for DMA). The
  placement strategies onion / garlic / ring / pool resolve to these homes; the home
  is keyed by backing, never by address. `Home.cpuTracked` is true only for `watched`.
- `State` = `mem` (backing -> byte), `dirty` (CPU write-watch bit per page), `home`
  (canonical home per live page), `view`, `signaled` (completion signals told),
  `retired` (GPU fence edge), `landed` (CPU landing edge).
- `Flight` = (id, `epoch`, `consumed : List Backing` in consumption order, `fence`).
- `CopyTrace` = (pre, src, dst, midBefore, boundary, midAfter, post): the full trace is
  `pre ++ [copyRecord] ++ midBefore ++ boundary ++ midAfter ++ [copyExec] ++ post`.
  `midBefore` holds unordered post-submission events before the relevant completion;
  `boundary` holds the completion signal (+ the title's wait) that authorizes reuse;
  `midAfter` holds events after the completion but before the card's actual read.
  `mid t := midBefore ++ boundary ++ midAfter` is the whole consumption window.

Events (`Event`): title write, title read, GPU DMA write (bypasses the CPU dirty bit),
GPU read-at-execution, copy record (queued CopyBufferRegion, moves no bytes), copy
execution (the card reads LIVE src and writes dst), landing, completion signal,
wait-for-signal, write-watch flush, GPU retire, CPU land. `step` gives the semantics;
`run` folds a trace. The split of a queued copy into `copyRecord` (no bytes) and
`copyExec` (reads live) is the heart of PB-18: a recorded copy is NOT a flight-private
snapshot.

## 4. Contract theorems (status split)

PROVED (checked, standard axioms only):

| Rule | Lean theorem | Statement |
|---|---|---|
| PB-1 | `pb1` | backing identity is exactly (sec, gen, off) |
| PB-4 | `pb4_gen` | a generation change makes a different backing at the same sec/off (handle reuse never turns an old home into a new backing) |
| PB-2 | `pb2` | every alias of one backing names one canonical home (home keyed by backing) |
| PB-19 | `pb19` | overlapping views sharing a backing resolve the same bytes |
| PB-3 | `pb3_no_second_home` | a second home assignment through an alias is refused; the first canonical home stands (`assignHome` idempotent) |
| PB-6 | `pb6_crossing_refused`, `pb6_inside_ok` | a span crossing two private allocations is refused; a span inside one allocation is accepted |
| PB-7 | `pb7_refused`, `pb7_frees`, `pb7_separate_edges` | a home is not freed while a live flight references its backing; freed only when no live reference; the GPU fence and CPU landing are separate edges (reuse after fence but before landing is refused) |
| PB-8 | `pb8_ordered_retirement` | retiring a flight only when every earlier-fence flight is retired keeps the retired set downward-closed in fence order (queue order + ordered retirement, not a numeric per-backing fence) |
| PB-11 | `pb11_unresolved`, `pb11_nohome`, `pb11_ambiguous`, `pb11_direct_reuses` | unresolved / homeless / ambiguous requests fail closed to copy; a `direct` answer only reuses an EXISTING canonical home equal to the request, never a second home |
| PB-13 (model) | `pb13_model_dma_dirty`, `pb13_dma_not_asked` | the model's DMA write leaves the dirty function unchanged, so it does not make a page appear in a write-watch answer (landings must be declared and compared) |
| PB-18 (1) Visibility | `pb18_visibility`, `delivered_eq` | the card reads LIVE memory at execution, so pre-submit writes are visible to the consuming operation; a recorded copy is not a record-time snapshot |
| PB-18 (2) Race-free outcome | `pb18_iff`, `pb18_legal_write_correct`, `pb18_legal_write_not_recorded`, `pb18_regression_counterexample` | correct iff no post-boundary write leaks (`PostBoundaryFrozen`); correctness is independent of the unordered pre-completion writes; an unordered pre-completion write changes delivered vs recorded yet is CORRECT, so `SnapshotCorrect` is not necessary (the regression counterexample) |
| PB-18 (3) Completion safety | `pb18_completion_safe`, `pb18_canary_unsafe`, `pb18_canary_fail`, `pb18_done_before_read_unsafe`, `pb18_done_before_read_fail`, `pb18_write_breaks` | no reuse of the source between the done signal and the card read (`CompletionSafe`) implies correct; the card-canary and the told+waited-before-read hazards are completion-safety violations, proved INCORRECT; a value-changing post-boundary write breaks correctness |
| PB-18 (4) Internal correctness | `pb18_sound`, `pb18_no_writes`, `pb18_snapshot_correct_of_frozen`, `pb18_snapshot_restores`, `pb18_snapshot_reference`, `pb18_order_bound_restores` | an intact window (a private snapshot never written, `WindowFrozen`) implies correct and also satisfies the `SnapshotCorrect` reference; ordering the reuse after consumption restores correctness |
| PB-18 reference | `SnapshotCorrect` (def), `pb18_snapshot_correct_of_frozen` | the OLD `delivered = recorded` kept under a new name for deterministic reference tests; a frozen window satisfies it, but it is NOT the contract (the regression counterexample violates it while correct) |
| PB-22 | `pb22_no_lost_write` | a between-flush title write is named by the asking (no lost write); the answer depends only on accumulated dirty state, so coalescing asks per reservation between flushes loses nothing |

AXIOM (H_Lim, hardware limit, assumed not derived):
- `pb13_h_lim` : a GPU DMA write does not set the CPU PTE dirty bit (PB-13, MEASURED
  on the card). It is isolated: no proved theorem depends on it. The model proves the
  same property by `rfl` (`pb13_model_dma_dirty`), so the axiom is validated by the
  model rather than used as an unverified premise.

CONJECTURE (I_Lim / U_Lim, OPEN, marked `sorry`, never claimed proved): see section 6.

## 5. The PB-18 story in the model (the revised, consumption-epoch rule)

PB-18 (revised) is a per-chunk consumption-ordering rule, not "a copy exists" and not
"deliver the record-time bytes". The completion boundary is the relevant done signal
(the signal + the title's wait) that authorizes reuse of the source. The copy is
correct iff delivery respects that boundary: `CopyCorrect t := delivered t = atBoundary t`.
The contract distinguishes FOUR properties, each named in the model:

1. **Visibility** (`pb18_visibility`, `delivered_eq`): the card reads LIVE memory at
   execution (`delivered = consumedSrc`), so every write that landed before consumption,
   including all pre-submit writes, is visible to the consuming operation. A recorded
   copy is NOT a record-time snapshot.
2. **Race-free outcome** (`pb18_iff`): `CopyCorrect t <-> PostBoundaryFrozen t`, where
   `PostBoundaryFrozen` says the source is unchanged across `midAfter` (from the
   boundary to the card's read). Correctness does NOT depend on the unordered
   pre-completion writes in `midBefore`: those MAY affect the delivered value and are
   CORRECT. Explicit synchronization (the boundary signal + wait) imposes the additional
   requirement that after it the source is not reused before the read.
3. **Completion safety** (`CompletionSafe`, `pb18_completion_safe`): no reuse of the
   source between the relevant completion signal and the card's actual read
   (`∀ e ∈ midAfter, ¬ IsWriteTo src e`). This enforceable rule implies correctness.
   - `pb18_canary_unsafe` / `pb18_canary_fail`: the completion signal is TOLD (the title
     keys reuse on it) BEFORE the card consumes; the title reuses (writes 7), the card
     reads live 7 while the boundary held 0. A completion-safety violation, proved
     INCORRECT. This is the measured card-canary FAIL, re-read under the epoch semantics
     (a queued copy over live source is not a snapshot).
   - `pb18_done_before_read_unsafe` / `pb18_done_before_read_fail`: the signal is told AND
     waited (authorizing reuse) BEFORE the card consumes; the title reuses, the card reads
     live. A completion-safety violation, proved INCORRECT ("reuse after done before read").
   - `pb18_write_breaks`: a value-changing POST-BOUNDARY write breaks correctness. A
     same-value write is the only outcome-level exception; completion safety conservatively
     forbids any reuse after the done signal because the layer cannot assume a write
     preserves the value.
4. **Internal correctness** (`WindowFrozen`, `pb18_sound`, `pb18_no_writes`): a private
   snapshot stays intact until consumption finishes. No write to the source anywhere in
   the window implies correct (the conservative route).
   - `pb18_snapshot_restores`: the copy reads a private snapshot backing never written,
     even though the LIVE source is reused after the completion signal. Proved CORRECT.
   - `pb18_snapshot_reference`: the intact snapshot also satisfies `SnapshotCorrect`
     (its bytes never change, so delivered = recorded).
   - `pb18_order_bound_restores`: the reuse is ordered AFTER consumption (in `post`, after
     the done signal the title waits on), so the window is empty and the later write belongs
     to a later flight. Proved CORRECT.

**The regression counterexample (the most important theorem).**
`pb18_regression_counterexample : ∃ t, CopyCorrect t ∧ ¬ SnapshotCorrect t`, witnessed by
`legalWriteTrace`: an UNORDERED post-submission write (7) in `midBefore`, before the
completion boundary, with no post-boundary reuse. Then `delivered = 7`, `recorded = 0`,
`atBoundary = 7`:
- `pb18_legal_write_correct : CopyCorrect legalWriteTrace` (delivery = boundary value);
- `pb18_legal_write_not_recorded : ¬ SnapshotCorrect legalWriteTrace` (7 ≠ 0).
So this execution VIOLATES the old over-strict PB-18 (`SnapshotCorrect`) yet SATISFIES the
console contract (`CopyCorrect`). It is a mathematical counterexample to
`correct = (delivered = recorded)`, falsifying the first cut's definition.

`SnapshotCorrect t := delivered t = recorded t` is kept as a conservative
deterministic-reference condition: `pb18_snapshot_correct_of_frozen` proves a frozen
window satisfies it, but it is neither the contract nor necessary for correctness.

The contrast between `doneBeforeReadTrace` (signal+wait in `boundary`, reuse in `midAfter`,
FAIL) and `orderBoundTrace` (signal+wait+reuse all in `post`, CORRECT) is exactly the
consumption ordering the revised rule names; the contrast between `legalWriteTrace`
(unordered write in `midBefore`, CORRECT) and `canaryTrace` (reuse in `midAfter`, FAIL) is
exactly the completion boundary.

## 6. Limitations, labelled (HARD rule)

- H_Lim (axiom): `pb13_h_lim`, GPU DMA writes bypass the CPU dirty bit. MEASURED on the
  card; unchanged, declared landings plus compare. Also PB-6 (a heap span lies in one
  allocation) is a host/platform limit, MEASURED; in the model it is a proved refusal
  of a crossing span, not a declared impossibility.
- U_Lim (conjecture, OPEN, `sorry`): `conjecture_pb18c_coverage_to_prevention`. The
  implication "prevention => frozen" IS proved (`pb18_no_writes`). What is open is
  deriving the prevention premise from a ring book whose COVERAGE of every take /
  write / give-back / release / read path is established. Coverage is empirical, not
  admitted in our build (PB-18 route c; the one live run logged no book line). The
  `sorry` marks exactly that empirical gap.
- U_Lim (conjecture, OPEN, `sorry`): `conjecture_relevant_done`. Which completion signal
  (fence value or frame token) authorizes reuse of a GIVEN source is not established
  (GX-A31 is SILENT; PB-18 says "relevant done" must be ESTABLISHED, not assumed).
- I_Lim (not formalized, implementation limits, a different implementation could do it
  at cost): the placed-heap VA fixed at open, protect/release under a standing heap,
  queue backlog, guard cost. None is declared impossible.

NOT formalized here (named for honesty, all I_Lim / U_Lim, none impossible):
- Descriptor prune dropping array slots, and pack of typed/strided views changing
  values (SUBMIT-DESCRIPTOR-REFUTE-A P0-1/P0-2). These are instances of the same
  principle the model captures: a transformation that changes the bytes a reader
  consumes is not a frozen snapshot. The model's `copyExec` reads live bytes; a
  value-changing transform is the `pb18_write_breaks` shape.
- Give-back cannot restore a placeholder from a RESERVE|COMMIT region
  (RING-POOL-HOST-REFUTE-A P0-2). A host-API sequence limitation (I_Lim), not a
  hardware impossibility; the model's PB-6/PB-11 refusals are the contract side.
- The ring-book coverage itself, the alias rate, the title run-ahead depth (U_Lim,
  unmeasured). The conjectures above mark the open admission steps.

Nothing in this formalization is declared hardware-impossible except the single
labelled H_Lim axiom (PB-13), which is MEASURED and isolated.

## 7. How to re-check

```
cd W\lean
%USERPROFILE%\.elan\bin\lean.exe ZeroCopy.lean        # exit 0
%USERPROFILE%\.elan\bin\lake.exe build                # exit 0
%USERPROFILE%\.elan\bin\lake.exe env lean Audit.lean  # prints axiom dependencies
```

The two `sorry` warnings are the OPEN conjectures (section 6), by design. Every other
declaration is proved or the single H_Lim axiom.

## 8. Sources used

`W\docs\contracts\zero-copy.md` (PB-1..22, PB-18 revised, no PB-23), and
`W\docs\contracts\{CP,GX,LD,MEM,WT}.md` (the platform axiom set: backing identity,
aliases, write tracking, landings, fence authority). `W\zerocopy-architecture-flowchart.html`
(homes, L0 DMA, mode S live-read FAIL vs mode P). `W\SUBMIT-DESCRIPTOR-REFUTE-A.md` and
`W\RING-POOL-HOST-REFUTE-A.md` (the correctness subtleties). `W\SETTLE-10MS-1.md` (the
settle wait = wait_for_other_writers, host-internal copy refresh under a flight, LD-A1
byte-exactness). The contracts were read directly (they are the named sources); the
code graph was not needed because the formalization models the contract text, not a
code body. No platform page was re-opened and no platform text is reproduced.