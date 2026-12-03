# Measured on the RTX 5080: the dual-view mechanism works, and our epoch observer is mostly blind

2026-12-03. Two runs, both read to completion. Every figure here is OURS on our card
(RTX 5080, Ryzen 9 9950X3D, 32 GB, Series S mode) unless marked otherwise. Limitation classes:
`H_Lim` proven hardware, `I_Lim` implementation, `U_Lim` not yet understood. PB-13 remains the
only `H_Lim`.

## 1. The dual-view mechanism is confirmed with bytes, not API success

A synthetic probe on memory of its own, in the release build, through the real fault handler:

| Claim | Result |
|---|---|
| GPU reads the view's bytes | **true** |
| CPU reads through the view what the GPU wrote | **true** |
| The view made read-only under the heap | **true** |
| The GPU writes it all the same while the view is read-only | **true** |
| The view unmapped under the heap | **true** |
| The GPU's write then shows in a view mapped afterwards | **true** |
| GPU reads bytes the CPU wrote afterwards, with no call in between | **true** |

That is independent alias protection plus continued GPU consumption, byte-verified. The
load-bearing part is not that the calls succeeded: the card kept consuming the backing while
the CPU-side mapping was manipulated.

**The error-87 range lock is now measured here, not inferred.** With the heap standing, the
title's own calls: read-only *inside* the opened part **false**, decommit *inside* **false**,
decommit *outside* **true**. Opening a heap from an address locks that address range and no
other. A pool that is one private allocation serving as both the title's address and the
heap's opened address therefore cannot be per-chunk protected. That is an `I_Lim` of the
allocation shape, and it is removable.

**A new concrete requirement:** a section made **reserved**, as the page pool is today, is
**REFUSED 0x80070057** (the parameter is incorrect). A section made **committed** opens fine.
So the two-view route's pool must be committed, not reserved. Measured, not assumed.

**PB-13 reconfirmed in the same run:** the CPU reads what the GPU wrote by a copy (true) and
by a shader through unordered access (true), but **write watching saw 0 of the copy's 16
pages**. GPU DMA does not set CPU PTE dirty bits.

Device: ID3D12Device3 true, ID3D12Device13 true, cross-adapter row-major textures **false**,
heap tier 2. Heap flags 0x421 (shared, cross-adapter, write watch, shader atomics), custom
type, write-back CPU pages, pool 1 (PC memory), alignment 65536.

### Cost, 192 MB never touched

| Route | Open | Card copies out |
|---|---|---|
| Private memory | 50.3 ms | 5.3 ms |
| Committed section view | 73.8 ms | 6.6 ms |
| Today's shared buffer (comparison) | - | 5.6 ms |

So the section route costs about **1 ms more per 192 MB copy** and about 23 ms more to open.
These are mechanism costs, not frame-time wins.

## 2. The headline finding: our correctness observer is mostly blind

In-world at the shop front, 5401 draws/frame, 31.1 fps, 32.1 ms/frame, the ring book reported:

```
booked 585244   give_backs 585244   reuses 585028
epoch_violations 0   readers_noted 23890   state_polls 77723
told_bytes 12545628020   tell_miss 124254
```

**The epoch observer noted a reader for about 4% of reuses.** So `epoch_violations = 0` is
**not** evidence that no violation occurred: roughly **96% of reuses were never observed**.
Against a blind-share threshold fixed before the run at 0.20, this zero is **UNANSWERABLE,
not safety**.

This is the first road measurement of observer completeness, and it is unfavourable. It is
also exactly the failure mode the project's review standard exists to catch, now quantified
rather than suspected. An instrument intended to establish memory correctness was reporting
a clean zero while observing almost none of the events it claims to cover.

**Absence of evidence must never be represented as evidence of absence.** Four instances of
that one principle have now been found at four layers: the formal model (invalid executions
excluded by construction), correctness instrumentation (this epoch counter), performance
instrumentation (fanout worker activity missing or misclassified), and the regression gate
(zero executed tests reported as clean).

## 3. The road census, in world

| Counter | Value |
|---|---|
| Title memory read by our own code | **96.88 MB per frame** |
| refresh | 1035 reads, 68.95 MB |
| send | 12682 reads, 6.46 MB |
| consumer | 498 reads, 20.92 MB |
| compare / land / copy-run | 10 / 33 / 47 reads |
| Watched | 44009.4 MB in 426 ranges |
| Hooks reached | asks 22794, guard 7788, write-faults 19080, copy-up 436069, fetch 342, landing 467 |
| Not reached | home |
| Block-count self-cost | 2.246 ms |
| Frame | preparing 22.7 ms, prep copies 12.49 ms for 53.36 MB, GPU wait 0.2 ms, heap sync 5.56 ms |

The frame is CPU-copy-bound and the card is nearly idle. That is the shape of the opportunity,
not a measured win.

## 4. What is NOT established

- **No measured total frame-time gain from zero copy.** The live arm is not built. Nothing
  here credits a millisecond of frame time to zero copy.
- **Whether a heap opened on a view above 4 GiB works on this card.** The probe does not print
  the view address, so the question is open. A software adapter accepted one; that is neither
  reproduced nor refuted on the 5080.
- Write prevention as an implemented mechanism. The hardware premise is confirmed; the
  surrounding synchronization is still being corrected.
- The would-fire rate and the blind share of the *new* per-page hold observer, which is not
  built yet.
- Economic viability. A released build's copy-back milliseconds are a **hidden cost** whose
  symptom is picture flashes, so they are not a valid reference; and a performance reference
  must compare correctly rendered work against correctly rendered work, with a flashing arm
  disqualified rather than credited.

## 5. Three instrumentation lessons, each of which produced a false result first

**The launcher's log whitelist silently discarded the probe.** `VICTORY_LOG` is a whitelist
with a default level of warn, and the probe's module was not on it. Every probe line was
filtered out, so a working probe looked like a probe that never ran. Every diagnostic arm must
name its log target in the run settings.

**A one-shot latch was consumed before its precondition.** The probe's start latch was taken
by compare-exchange before checking that the host existed; if the first sweep preceded the
host, the latch was spent and the probe skipped forever. Fixed to give the latch back. This
was a real latent defect, but it was **not** proven to be the cause of the silence above, and
presenting it as the root cause was an error.

**The first census run sat in the menu.** 11 draws/frame at 590 fps, not 5401 at 31. Two
verdicts taken from it were wrong and are retracted: `fetch` reported NOT REACHED in the menu
but is reached in world (342), and the ring book printed nothing in the menu while booking
585244 spans in world. A reachability conclusion drawn in the wrong scene is not a
reachability conclusion.

## Status

The physical dual-view mechanism is **hardware-demonstrated and byte-verified on our card**.
Canonical page identity, write prevention, and observer completeness are **implementation
pending**. Observer reachability is established for the arms listed above; observer
completeness is **measured and poor** for the epoch counter. Economic viability is
**unmeasured**.

The next step is not more theory. It is a count whose observer is proven armed, whose blind
share is reported beside every zero, and whose positive control fires in the shipping
configuration at the measurement spot.
