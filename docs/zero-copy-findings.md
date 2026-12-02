# Zero-copy findings (checked / measured)

State legend follows the swarm-map model: CHECKED = measured or code-verified here;
CONJECTURE = unproven, see zero-copy-open-problems.md; DEAD = see zero-copy-graveyard.md.
All numbers are from our rig (RTX 5080, Series S profile, 720p->1080) at the shop-front
measurement spot, matched draws, unless labelled as a donor/other-config figure.

## CHECKED: memory placement is a banked PERFORMANCE win
- In-place unified memory (host write-watched private substrate + per-run L0 DMA heaps on
  GPU-read-only runs) removes the CPU upload copy for the GPU-RO ring: ~0 MB copied up per
  frame, card reads via CopyBufferRegion of dirty runs.
- A donor/other-config figure (1206x680, RT off) reports 38.7 vs 24.55 fps for in-place
  unified memory; on our shop bar the placement+asking stack measures ~1-2 ms over the
  no-placement baseline (~42.4 ms/frame). Performance only; semantic correctness is a
  separate, pending audit (see open problems).
- Asking coalesced per reservation per flush (one write-watch walk) is banked; the
  read census (our own CPU reads by kind) gates placement homes fail-closed.

## CHECKED: the settle wait is real and card-bound
- One relay_wait per frame on the submitting thread, ~8-9.3 ms, split:
  title-wrote-the-writer's-bytes ~4.8-6.4 ms (0.65-0.73 waits/frame) and
  plan-made-again ~2.9-3.3 ms (0.27-0.30 waits/frame).
- It is dominated by CARD execution wait (7.8-8.85 ms); landing-to-pending-empty is only
  0.2-0.4 ms. So reordering landings does not remove it.
- The byte-compare control (title bytes at check vs after the wait) compared 0 in the count
  run, so the "refuse less when bytes are equal" payoff is NOT yet measured (open problem).

## CHECKED: which submit/descriptor levers are already banked
- Run-based page mapping + in-place retention, table reuse (table_same), root views and the
  table memo, and the Series S render-target reserve (1536 MB) are already present/on.
- The heap-ticket round-coverage lever is LIVE in the measured arm (relay on by default +
  the async submit lane), not inert; its measured ceiling is ~0.11-0.63 ms (under a 1 ms bar).
- The only un-banked potentially-large submit lever is descriptor pack/prune (out-of-table
  buffer views + emit-only-read descriptors); its prize is the translation-pool / lane wait,
  unmeasured here (count first).

## CHECKED: the pool census gate mis-recognizes the pool
- With the pool census on, 0 reservations were booked (414 rejected, 5 orphan piece-splits):
  the reservation-shape gate does not match the real upload-pool placeholder, so alias /
  unmap / residual counters read 0 and are meaningless until the gate is fixed.

## CHECKED: the first machine-checked refinement of production code (L5)
- `l0_span_allowed` is verified IN PLACE against an unbounded-integer architectural spec
  (Verus / Z3), with no verification-only twin. See `l5-status.md` for the scope and the four
  independently reviewed conditions. Three lines of executable code plus its constant.
- The executable body is token-identical under the ordinary build and under verification, and
  its compiled machine code is instruction-identical to the original body. Ghost annotations
  are erased: absent from the rlib and the exe, no runtime cost.
- Scoped to that one function at that one commit. Not the caller, not placement eligibility,
  not the subsystem, not the crate. Lean remains the architectural specification.

## CHECKED: the smallest live unit is the registered buffer, not the ring
- The serve lookup asks for a placement covering the WHOLE registered buffer, and the
  placement predicate requires `start + len <= placement.end()`. A ring-only placement
  therefore cannot serve the registered buffer, and the buffer falls back to the copy path.
- Verified independently by two refuters. Consequence: per-piece graduation INSIDE a
  substituted buffer does not work as written, and the GPU-writable pieces cannot be deferred
  while the GPU-read-only pieces are served live. Sub-range serve would be a real code change
  with its own correctness burden, not a configuration.

## CHECKED: an intermediate state already banks the asking prize without removing guards
- The ring book already implements BOOK-LIVE: guards stay armed, the book replaces asking, and
  a miss falls back to asking. This captures the asking win with the guard as backstop, at a
  lower coverage bar, and needs no permanent canary.
- Guard removal is the further, riskier step. With guards off, an independent byte-canary
  becomes the only unbooked-writer detector and must run permanently, which can cost more than
  the asking it replaces. Graduation should therefore target BOOK-LIVE by default.

## CHECKED: the guard-fault log is blind to writes while a page is open
- A shadow comparison against guard faults alone can produce a false zero: a write that lands
  while the page is open never faults. Any coverage claim needs an independent byte-canary as
  the authority, not the guard log.
- Related: the book's epoch-violation counter rises only on take/give-back, so an in-place
  rewrite of a still-held chunk reads zero. The live-read route has no destination for the
  existing copy-route canary to compare, so it needs its own witness (a GPU-side readback arm
  plus a write-before-fence counter, with an injected early-done positive control).

## CHECKED: the placed serve really does remove copy, fetch and land
- For a genuinely placed range the card handle is none, the copy/fetch/land paths return early,
  and the landing and merge-relay counters return zero. Both refuters attacked this and could
  not break it. The put-back hazard is removed by construction for that range, not guarded.
- This does NOT extend to a hybrid where a refused piece is filled by the card inside the host
  region: that has no view and no write watch, and keeps the lost-write hazard.

## CORRECTED: the tell-versus-ask cost comparison
- An earlier "tell 5.95-6.92 ms vs ask 3.5 ms = LOSS" headline used a SINGLE-ASK mirror figure.
  The PER-SUBMIT ask is 6.6-7.4 ms, which is the fair baseline for a per-flush route, making
  tell roughly BREAK-EVEN. The tell was measured guards-on in check mode.
- The 93.4-95.2% coverage figure is guard-fault-based, an upper bound blind to open-page
  writes. The negative conclusion about the instruction book is sound on COVERAGE (residual
  writers never told), not on a proven cost loss.

## Method notes
- Matched draws at a fixed spot is the bar; us/draw alone drifts (an earlier "~14%/draw"
  placement claim was scene drift, draws unmatched, and is withdrawn).
- Count-only stages change nothing; every behaviour change is behind a switch, default off.