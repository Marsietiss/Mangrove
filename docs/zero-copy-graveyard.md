# Zero-copy graveyard (refuted / ruled dead, and why)

Negative results are published, not discarded. Each entry: the approach, why it died, and the
limitation class. "Dead" here means dead AS WRITTEN / as a fps claim, not a hardware impossibility
unless labelled H_Lim.

## G-1: pool host-open stage 2 as a 2-5 ms win (I_Lim, cost/risk)
Died: the estimate double-counts wins already banked by the write-watched private substrate +
L0 DMA + coalesced asking in the measured arm; the one-allocation delta is only the run split.
Also give-back cannot restore a placeholder from a committed region (see OP-6), and a whole-pool
give-back stalls up to the let-go timeout then fails the mapping call. Parked, not impossible.

## G-2: the "~14%/draw" placement claim (measurement error)
Died: measured at the wrong spot with unmatched draws (>5% apart); ms/frame was identical and
the per-draw gap was scene drift. Withdrawn. The bar is matched draws at the fixed shop spot.

## G-3: "mode S card copy is a flight-private snapshot" (false assumption)
Died: the card canary showed a queued GPU copy reads live title memory at execution; a copy is
not inherently a snapshot. Replaced by the revised consumption-ordering / completion-signal
contract (OP-1).

## G-4: "PB-18 is an impossibility" (misclassification)
Died: re-labelled I_Lim/U_Lim. A scheduling/implementation limit (a consumption-order bound or
an epoch-frozen snapshot removes it), not a hardware impossibility. Several other declared
"impossibilities" (multi-allocation heap wall, zero-copy inert, source-epoch) were broken the
same day; default to I_Lim/U_Lim and keep attempting.

## G-5: ring host-open by site/length gate on the current substrate (I_Lim)
Died as a quick gate: the upload pool is a multi-allocation placeholder (5 pieces), so
private_whole fails for the whole ring buffer and no single reservation matches the gate.
Needs the substrate change (OP-5/OP-6), not a placement-gate tweak.

CORRECTION (2026-12-02): the block this entry describes has been BROKEN on a reference line,
so it must not be read as a dead end. The route never lets the five pieces exist: when the
guest asks for the ~185 MB ring reservation (site 1e8649f), the pool maker answers with ONE
committed allocation of ours, whole, below 2^37, opened as one card heap; the memory module
then turns the guest's own operations on that block into no-ops (splitting it, its
VirtualProtect, and mapping physical pages into it). The card then reads the ring where the
CPU wrote it: nothing copied, nothing asked of the write watch, nothing guarded. Reported
35 -> ~25 ms on that line, versus a card-side copy route that still pays ~4.5 ms/frame of
asking and measured ~1-2 ms OVER its no-placement baseline.
Status: demonstrated on the reference line, NOT re-implemented in our build (our ring gate is
still blocked by the five-piece substrate). I_Lim, an implementation task behind a switch.
See OP-6 and OP-9. This is the fourth declared block broken; the class was always I_Lim.

## G-6: re-porting already-banked donor submit levers (double count)
Died: run-based mapping + in-place retention, table reuse, root views/memo, and the Series S
render-target reserve are already present/on; porting them again credits the same win twice.
The heap-ticket lever is live in the arm (not inert) and under the 1 ms bar.

## G-7: naive descriptor prune / pack (correctness)
Died as written: pruning fresh tables drops descriptor-array slots a shader may index past;
packing a typed/strided buffer view as a raw record changes the values the shader reads.
Any pack/prune must keep array slots and refuse typed/strided views (OP-4).

## G-8: "accept any heap-sync round" without the done-signal guard (correctness)
Died: the take_now guard is the stale-records fix; accepting any round without bounding by a
relevant completion signal reads stale descriptors. Keep the guard (OP-1).

## G-9: per-piece substitution inside a registered buffer (I_Lim, inert as written)
Died as written: the serve lookup asks for a placement covering the whole registered buffer and
the placement predicate requires `start + len <= placement.end()`, so a ring-only placement
cannot serve it and the buffer falls back to the copy path. The smallest live unit is the
registered buffer, not the ring. A hybrid that serves the GPU-read-only pieces live while
filling the GPU-writable pieces by card copy inside the host region has no view and no write
watch, and keeps the put-back lost write. Sub-range serve is a real code change, not a config.
Confirmed independently by two refuters. Not a hardware limit.

## G-10: the "tell costs more than asking, therefore a loss" headline (measurement error)
Died: the comparison used a single-ask mirror figure (3.5 ms) against a per-submit tell cost
(5.95-6.92 ms). The fair per-submit ask baseline is 6.6-7.4 ms, which makes tell roughly
break-even. Withdrawn as a cost conclusion. The separate coverage argument still stands: the
guard-fault-based coverage figure is an upper bound blind to open-page writes, and residual
writers are never told.

## G-11: a regression fallback that releases without copying out (correctness)
Died as written: releasing a substituted sub-region with no copy-out loses the guest's live
bytes. The correct sequence already exists in-tree (let the heap go, copy bytes out,
release-with-preserve, re-map views), and it disproves the claim that per-piece preserve must
fail with error 87. Any fallback must copy out first.

## G-12: answering a 32-bit reservation request above 4 GiB (contract)
Died as written: a substitution window of (2^32, 2^37) answers a flags-7 32-bit request above
4 GiB, breaking the address-width rule and contradicting the span bound that is now
machine-verified for the L0 gate. The below-2^37 ceiling and the request's address width are
separate constraints and both must hold.