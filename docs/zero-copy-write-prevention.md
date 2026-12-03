# Per-chunk write prevention: the blocker was our allocation shape

Checked findings, 2026-12-03. Every claim here is labelled by limitation class:
`H_Lim` proven hardware, `I_Lim` implementation, `U_Lim` not yet understood. Nothing is
declared impossible. The only `H_Lim` in this work remains PB-13 (GPU DMA does not set CPU
PTE dirty bits).

## 1. Error 87 on per-chunk protect is an allocation-shape limit, not a platform limit

Opening a heap **from an address** locks **that address range**. It has nothing to do with
page granularity, large pages, or the placeholder/reservation split.

Three pieces of evidence:

- The code says so where the in-place heap is opened (`inplace.rs`, the range-lock comment).
- A software probe: protecting a page **inside** the opened part fails with error 87, while
  decommitting a page **outside** it in the **same allocation** succeeds.
- On our RTX 5080, with the heap opened on **our view A** of a section, the **title's view B**
  of the **same physical pages** could still be protected, unmapped and remapped: 13 of 13
  steps, including 200 rounds during a 159 ms dispatch. Only A's range was locked.

The load-bearing part of that last experiment is **not** API success. The GPU **continued
consuming the backing** while the CPU-side mapping was manipulated. That is what makes an
independent alias usable rather than merely callable.

Consequence: a pool that is **one private allocation serving as both the title's address and
the heap's opened address** cannot be per-chunk protected. That is an `I_Lim` of the pool's
allocation shape, and it is removable. The kernel reason for the range lock was not
established (`U_Lim`); it does not change the routes.

## 2. The route: two views of one section, guard the title's view

Make the pool **one committed section**. The title's view B stays at the 32-bit reservation;
our view A, also below 4 GiB, is opened as the single heap. Mark B's chunk pages read-only
from record until the consuming fence.

- Blocks writes on **every** path, including an in-place rewrite that a give-back hook alone
  would miss.
- Keeps PB-1/2 (identity), PB-6 (whole-buffer eligibility), PB-12 (no lost write), and
  G-12/PB-14 (the below-4 GiB answer).
- **No additional GPU data movement.** Bus traffic is unchanged.
- A cooperative wait in the hooked writers goes in front, so only unhooked stores reach the
  guard.

**Prevention is asymmetric, and this must not be glossed.** View B gets a hardware page
guard. Our own view A **cannot** be page-protected under the standing heap, because error 87
locks A's range. So every compatibility-layer write through A into a held range is
**software-gated**: consult the ledger, wait for the fence or refuse, never land while held.
A third writable alias fails closed to copy. A guard on B with A ungated is **not**
prevention.

A software gate prevents only writes that go **through** the gate. Its completeness is
therefore an enumeration obligation over our own write paths (land, fill, gather, copy-up,
DMA staging, fallback copy, recovery), and it is fully knowable because those paths are ours.
This is the open review question, not a settled result.

### Shared pages need overlapping lifetimes

Two in-flight chunks can share a 4 KiB page. The guard on that page is a **reference count**
over the chunks on it; the page restores writable only when the **last** consuming fence
completes and no other watch still wants it read-only. Retiring one chunk must not make the
page writable while another is still being consumed.

## 3. Write-once is a performance hypothesis, not a correctness premise

PB-18 clause (c)(2) **does** admit a proven write-once use as an alternative to write
protection. A proof route is not inherently a relabelling. But the clause demands a
**prospective** guarantee: a mechanism that guarantees the property **before** the submit
call. An observation is never a licence.

An inductive argument does not meet that bar: writer coverage that is measured rather than
proven and carries expected misses, a **sampled** canary that by construction cannot catch an
unsampled miss, and a counter reading zero. Those describe the past. They do not bar the next
write.

So write-once is **demoted**: it explains why the guard should almost never fire. It licenses
nothing. The mechanism must stay correct when the title does something unexpected, not
because we expect it never to.

## 4. The vacuity trap that produced this correction

A must-fail that models only **inter-frame** reuse passes with frame pacing ON while the
**intra-frame** hazard remains: the test passes if the claim is false. PB-18 is a per-chunk
rule; holding the next frame's origin bounds frames, not chunks. See OP-1 in
`zero-copy-open-problems.md`.

The general rule, applied to every control here: a run in which no violation was attempted is
**not exercised**, never a pass. A control needs both a reachable satisfying witness and a
well-formed violator.

## 5. Measurement validity: three rules that changed what counts as evidence

**The probe licenses GPU-cost statements only.** A synthetic card probe found no
imported-vs-native difference at the decision margin, and copying into VRAM beating direct
host reads on **GPU cost** at every swept multiplicity. It licenses **nothing** about the
total critical path or frame time. "Copy wins on GPU cost" must not be read as "copying is
better". The reference frame win was CPU-side. Details and the withdrawn headline are in
`zero-copy-findings.md`.

**A released build's copy-back milliseconds are a hidden cost.** With the deferred copy-back
switches on, the frame line's copy-back figure understates the work: it moved, it did not
vanish. The visible symptom is **picture flashes**, which a millisecond line does not show. Do
not bound a prize, a millisecond bar, or a placement decision on that figure. Measure the
deferred work on an explicit arm where it is visible.

**Compare correctly rendered work against correctly rendered work.** A build that achieves
better frame times by omitting necessary synchronization and producing flashes is **not a
valid performance reference**. Both arms of a matched-draw total A/B must pass the picture
goals (RT flicker, skinning) **before** any millisecond delta is admissible as evidence. A
flashing arm is disqualified, not credited with its win.

Together these mean neither the probe nor a released build's frame line is a valid total-frame
reference, and the picture goals are evidence about where the cost went, not a separate
acceptance box beside performance.

## 6. A silent instrumentation class worth sweeping

Three instances of one bug were found in the census:

1. The dominant gathered/wide fill path was invisible to part of the per-block census on a
   32-thread machine.
2. A test arm was thread-local while the production arm is a process-wide launch latch, so
   fanout **worker** threads counted nothing: exactly half the fills, and the suite stayed
   green.
3. A read census kind is not inherited by fill-fanout workers.

The class: **thread-local state gating or tagging a count, while the counted work runs on
worker threads.** The instrument then measures part of the workload and looks correct. This
is more dangerous than a missing counter, because it produces convincing numbers.

Two principles follow. Instrumentation must obey the same architectural rules as the design:
PB-4 says an address is not an allocation identity, so a home keyed by base alone silently
misattributes after address reuse. And a regression gate that does not actually run the
controls is not a gate: the census group was missing from the test-group configuration, so
its must-fails were only ever run by hand.

## Status

Per-chunk write prevention is a **concrete implementation candidate**, not a verified
implementation. PB-18 compliance remains **open** pending implementation validation. The
WT-A1 deviation (a fault plus a wait when the title writes a held chunk) is **awaiting
measured cost and explicit sign-off**; the first stage is a count that measures the protect
cost and how often the guard would fire, without read-only-ing title pages. Global frame
pacing is **potentially avoidable** rather than required.
