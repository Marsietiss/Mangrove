# Zero-copy open problems (conjecture / unchecked)

These are the live conjectures. None is declared impossible; each is labelled by limitation
class: H_Lim = proven hardware limit, I_Lim = implementation limit, U_Lim = not yet understood.
A conjecture stays open until a count, a canary, or a proof closes it.

## OP-1 (U_Lim): the snapshot path / consumption ordering (PB-18, revised)
A queued GPU copy (CopyBufferRegion) reads LIVE title memory at execution, so it is NOT
inherently a flight-private snapshot. The revised contract asks for the relevant completion
signals and the actual consumption ordering. Open: characterize exactly when a direct copy
is correct (source frozen between record and consumption), and prove or bound it. The
epoch-frozen snapshot and a consumption-order bound are candidate cures; neither is verified
on the road picture yet. A Lean formalization of the model is in progress.

Sharpened 2026-12-03 by an independent refute of a proposed cure. PB-18 is a PER-CHUNK rule,
and the hazard is a chunk given back and taken again INSIDE ONE FRAME, before the queued
draw that reads it has executed. Frame-level pacing therefore does NOT prevent it: holding
the next frame's origin bounds frames, not chunks, so the title can still recycle the chunk
within the current frame. A design whose must-fail models only INTER-frame reuse passes with
such pacing ON while the hazard remains, i.e. the test passes if the claim is false. The
required mechanism is a per-chunk give-back hold plus write prevention, and its must-fail
must exercise the intra-frame sequence. RelevantDone (which completion signal the title
actually keys reuse on) is still unidentified and is a prior dependency: identifying it as
the frame origin does not close the intra-frame case. Frame pacing is SILENT in the
contracts, so any default change there needs sign-off; that silence is implementation
freedom, not freedom to violate an observable synchronization guarantee.

## OP-2 (U_Lim): causal frame value of the settle wait (OPEN opportunity, not banked / not disproven)
The ~8-9 ms settle wait is measured and card-bound (C5 card 7.8-8.85 ms). Its CAUSAL frame-ms
is unproven. A Coz causal pass on the settle region is INCONCLUSIVE: Coz virtual-speed pauses
CPU threads and cannot shorten a card-bound wait, so a null on/off delta is not evidence of
headroom. The decisive test is an INTERVENE A/B: build the correctness-preserving compare-first
cure (skip the wait only when bytes are provably equal through consumption) and A/B on/off at
matched draws, measuring BOTH eliminated waiting time and frame time. If wait drops ~8 ms but
frame time is unchanged, that is evidence of headroom; if frame time drops, the wait was causal.
Compare-first would remove ~0.95 of title-wrote refusals (CMP zero-change 0.95/1.00). Until the
intervene A/B, do not credit the wait as fps and do not dismiss it as headroom.

## Classification principle (applies to every open problem)
A measurement technique's inability to demonstrate a speedup is NOT evidence the speedup is
impossible. Label the limit: H_Lim = proven hardware; I_Lim = implementation; U_Lim =
understanding or method. A null result from a method that cannot exercise the region (e.g. Coz
on a card-bound wait) is U_Lim/I_Lim, never H_Lim. Keep the opportunity open until an intervene
test closes it.

## OP-3 (U_Lim): the refuse-less payoff on the settle wait
How many title-wrote refusals had ZERO changed bytes (the compare-first candidates)? The
byte-compare control compared 0 in the first count run; enabling it is pending. This decides
the "refuse less when bytes are equal" cure (~0.65 waits/frame).

## OP-4 (I_Lim): descriptor pack/prune prize on the translation pool
Out-of-table buffer views + emit-only-read descriptors: the prize is the translation-pool /
lane wait, not the submit thread. Count translation ms per kind and per thread, the lane wait
on recordings, and the present wait first. Prune must keep descriptor-array slots (a shader
may index past named entries); pack must refuse typed/strided views (format+stride matter).

## OP-5 (I_Lim): the pool census gate + the pool alias rate
Fix the reservation-shape gate so the real upload-pool placeholder is booked and its 5 pieces
attach; then read the true alias/unmap/remap rate and the one-allocation residual. The pool
host-open stage 2 stays parked (see graveyard) regardless; the alias rate is for the record.

## OP-6 (I_Lim): give-back cannot restore a placeholder
A committed RESERVE|COMMIT region cannot be freed back into placeholder pieces
(MEM_PRESERVE_PLACEHOLDER needs a placeholder). Any pool host-open give-back must release the
whole region and re-reserve it as a placeholder at the same base, then split and map views.
Unbuilt; cost/risk parked.

CORRECTION (2026-12-02): the give-back problem is AVOIDED, not solved, on a reference line.
If the five placeholder pieces are never created (one committed allocation answers the
reservation, and the guest's split / protect / map operations on it are no-ops), there is no
placeholder to restore and no give-back to perform. The constraint stated above is still true
for a region that WAS committed as pieces; it is not a wall against the substitution route.
See G-5 and OP-9.

## OP-7 (U_Lim): GPU-bound shader descriptor-resolve inflation
On the GPU-bound 1440p RT configuration the frame is shader-instruction inflation
(descriptor resolve ~25.7% of translated instructions, SALU/SGPR pressure). A different
subsystem/config from the CPU-bound shop bar; the descriptor-resolve dedup / one-record lever
is unmeasured here.

## OP-8 (U_Lim): title-blocked time is not fully observed
The settle census covers room, present and drain. A diagnostics build with
`VICTORY_TIMELINE=<seconds>,<frames>,<file.json>` also reports a title wait census in
the accompanying `.txt`. It counts calls reaching the frame-origin and blocking-fence
hooks, times origin sleeps (including the loading gate and optional card pacing), and
records pending blocking-fence calls. The census associates a recorded single-object or
address wait with a guest fence notification when both the object and interval match.

The report clips completed waits to the present interval and unions overlaps per thread
and across threads. The subtotal includes host work inside a blocking call. An
unreached hook is reported as `not observed`. General OS waits, unattributed asynchronous
waits, polling and waits without a recorded return remain outside the subtotal. A Windows
end-to-end control exercises the guest event and address waits, an already-completed fence
and an unsignalled wait that times out. Total title-blocked time remains unmeasured.

## OP-10 (I_Lim): road artifact test kit exists; the capture and the attribution are what remain
CORRECTION (2026-12-02): the earlier entry here said there is NO road save and NO recorded
coordinates, so the artifact cannot be reproduced on demand. That claim is WITHDRAWN. The
coordinates and the save exist and are recorded; see `docs/road-artifact-test-kit.md`.

What exists (evidenced in the kit doc):
- Road spot x = -2292, y = -5547, z = 3, heading 0, clock 12:00, on foot, gameplay camera,
  256 lists. Primary record: run 20261202-094222 `env.txt` `VICTORY_START_SPOT=-2292,-5547,3,0`
  and `victory.log` lines 1670 / 14424 / 14942; `ledger/runs.jsonl` records the same spot for
  16 runs on 2026-12-02.
- Save: title 7952987A, `data-9376` on the substrate rig. The stable road-era snapshot
  `data-9376-backup-ringhost` (2026-12-02 18:09) loads in the road scene about 66 m from the
  spot (run 180920 `victory.log` line 5208). Progress save sha256 and size are in the kit doc.
  The save binary is not committed (personal game progress, live/moving, 204 MB data dir).
- Recipe: artifact config (`LOW_L0_DMA=1`, `UNIFIED_BACK=0`, `CARD_STEPS=2`, `L0_EPOCH_CLASS`
  off) plus the teleport; clean control adds `L0_EPOCH_CLASS=1` (runs 094222 / 095849 clean).

What is still missing (the open part):
- A recorder capture showing the artifact at the spot. It was seen by eye in run 070512
  (user-driven, no recording); the recorder refused starts during the road runs (disk below
  25 GB; a stale window-pinned capture was active). No dedicated road footage exists.
- A recorded teleport run with the artifact config at the spot (the 16 recorded road runs all
  used the clean `L0_EPOCH_CLASS=1` config).
- The in-game mechanism attribution: put-back lost-write (RING-PUTBACK-1, confirmed by code)
  vs premature-completion / flight-snapshot (PB-23, card canary FAIL) are distinct and neither
  is attributed in-game.

Class: I_Lim. The test artifacts exist; the remaining gaps are a capture and an attribution
run, not a hardware limit, and not a missing save or coordinates. Until the capture and the
attribution run land, the road artifact stays OPEN and UNATTRIBUTED: no release note or
finding may cite it as fixed, as reproduced on camera, or as caused by a particular mechanism.
The shop-front bar still cannot substitute for the road scene.

## OP-9 (I_Lim): re-implement the direct-read ring route behind a switch
The large prize is the ring block in PC memory read by the card DIRECTLY, not a card-side copy
of dirty runs. Reported 35 -> ~25 ms on a reference line, and it removes the asking cost
entirely (~4.5 ms/frame that a copy route still pays). Route: one committed allocation answers
the ~185 MB ring reservation (site 1e8649f), whole and below 2^37, opened as one card heap; the
guest's split / VirtualProtect / map-physical operations on that block become no-ops. Nothing
copied, nothing asked, nothing guarded. Demonstrated on the reference line, NOT in our build;
our ring gate is still blocked by the five-piece substrate (G-5, OP-6).
Constraints measured on that line, all of which a re-implementation must keep:
- PC memory, not card memory: our own CPU reads descriptors out of the ring, and in card
  memory those reads made frames take 800 ms or more.
- Cached pages cost the card ~1.7x more per draw than write-combined ones, but the net is
  still ~10 ms better.
- The allocation must be below 2^37, or shaders that read memory by address read zeros.
- Writer coverage: the second allocator (a two-ended ring per buffer kind, cursors at
  +0x77ae340) and the transform-job writer are separate sources a partial hook set misses.
  CORRECTION (2026-12-02): the figures "~99.9% of guard faults" and "~60% of the remaining
  faults" were reported to us and are NOT in the reference package; they are withdrawn as
  package measurements. The package's own numbers: the ring is 84-85% of ALL guard faults;
  with the ring out of guards, 247 -> 8 faults/frame on the launcher scene and ~15 on the
  mover scene; the instruction book MISSES 4.8-6.6% at best.
- The direct-read host pool needs NO instruction book and NO guards: the card reads live guest
  PC memory and there is no landing copy, so the put-back hazard does not arise on that route.
  The elaborate writer book belongs to the separate mirror line, which is parked. Do not
  conflate the two.
Correctness: for the DIRECT-read route the live read is how the console works, and the guest's
own fenced reuse of ring chunks is the mechanism that keeps it correct ("the pool has a chunk
back once the card is done with it"). That is a reported mechanism, NOT proven by a must-fail
test, and the reference's own picture check for this route is not recorded. It is U_Lim under
our completion timing, not H_Lim, and it is a concrete candidate answer for RelevantDone. For
the COPY route the consumption-ordering obligation still stands (OP-1).