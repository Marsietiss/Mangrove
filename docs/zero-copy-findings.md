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

## Method notes
- Matched draws at a fixed spot is the bar; us/draw alone drifts (an earlier "~14%/draw"
  placement claim was scene drift, draws unmatched, and is withdrawn).
- Count-only stages change nothing; every behaviour change is behind a switch, default off.