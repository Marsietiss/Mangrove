# LEAN-FORMALIZATION-1: the zero-copy memory model and contract set in Lean 4

Design sub-agent handback, 2026-12-02. Formalization only: no game launch, no game
run, no cargo build of the emulator, no push, no subagents. Neutral names throughout
("title" = the guest program, "card" = the GPU, "host" = the translation layer); no
platform text, game title or company name is reproduced. Rule ids (PB, MEM, WT, CP,
GX, LD) are our own contract ids from `W\docs\contracts\`.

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
- `CopyTrace` = (pre, src, dst, mid, post): the full trace is
  `pre ++ [copyRecord] ++ mid ++ [copyExec] ++ post`. `mid` is the consumption window
  between the record (submit call) and the card's actual read.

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
| PB-18 | `pb18_iff`, `pb18_no_writes`, `pb18_sound`, `pb18_write_breaks` | a direct copy is correct iff the source bytes are frozen between record and ACTUAL consumption; no write in the window implies correct; a value-changing write in the window breaks it |
| PB-18 FAIL | `pb18_canary_fail`, `pb18_done_before_read_fail` | the card-canary FAIL (queued copy reads live memory, source reused before consumption) and the revised hazard (a completion signal told and waited before the card reads, then reuse) are both proved INCORRECT |
| PB-18 restore | `pb18_snapshot_restores`, `pb18_order_bound_restores` | an epoch-frozen snapshot backing restores correctness even when the live source is reused; ordering the reuse after consumption (after the done signal the title waits on) restores it |
| PB-22 | `pb22_no_lost_write` | a between-flush title write is named by the asking (no lost write); the answer depends only on accumulated dirty state, so coalescing asks per reservation between flushes loses nothing |

AXIOM (H_Lim, hardware limit, assumed not derived):
- `pb13_h_lim` : a GPU DMA write does not set the CPU PTE dirty bit (PB-13, MEASURED
  on the card). It is isolated: no proved theorem depends on it. The model proves the
  same property by `rfl` (`pb13_model_dma_dirty`), so the axiom is validated by the
  model rather than used as an unverified premise.

CONJECTURE (I_Lim / U_Lim, OPEN, marked `sorry`, never claimed proved): see section 6.

## 5. The PB-18 story in the model (the revised rule)

PB-18 (revised) is a per-chunk consumption-ordering rule, not "a copy exists". The
epoch window runs from the submit call to the first moment the title can have been
TOLD the work is done; the copy is correct iff every backing it consumes is frozen
from its record to its ACTUAL consumption, ordered by the relevant completion signals.

- `pb18_iff` : `CopyCorrect t <-> WindowFrozen t`, where `WindowFrozen` says the source
  bytes are unchanged across `mid` (the window between record and the card's read).
  This is the semantic iff. `pb18_no_writes` is the enforceable conservative form: no
  write to the source in the window implies frozen implies correct.
- `pb18_canary_fail` : record a copy, the title reuses the source (writes 7) before the
  card runs the copy, the card reads live 7 while the record held 0. Proved INCORRECT.
  This is the measured FAIL config (a queued GPU copy over live source is not a
  snapshot).
- `pb18_done_before_read_fail` : the completion signal is told and the title waits on
  it (authorizing reuse) BEFORE the card consumes; the title reuses, the card reads
  live. Proved INCORRECT. This is the "source read after the relevant done / reuse
  after done before read" rung, a CONFIRMED violation.
- `pb18_snapshot_restores` : the copy reads a private snapshot backing that is never
  written in the window, even though the LIVE source is reused. Proved CORRECT
  (route a).
- `pb18_order_bound_restores` : the reuse is ordered AFTER consumption (and after the
  done signal the title waits on), so the window is empty and the later write belongs
  to a later flight. Proved CORRECT (the consumption-order bound).
- `pb18_write_breaks` : necessity of freeze for a value-changing write. A same-value
  write is the only exception; the contract conservatively forbids any write because
  the layer cannot assume a write preserves the value.

The contrast between `doneBeforeReadTrace` (signal+wait+write in `mid`, FAIL) and
`orderBoundTrace` (signal+wait+write in `post`, CORRECT) is exactly the consumption
ordering the revised rule names.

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