# Zero-copy title-memory DMA: contracts, design, findings, roadmap

Status: implemented behind switches (default off = byte-identical old path). The card can
DMA directly from the title's own memory for proven CPU-owned / GPU-read-only intervals;
the CPU shuttle is removed for those runs. The frame win is expected to come from DELETING
GPU-write machinery once ownership is proven, not from DMA volume (see Roadmap).

Idea source: an external contributor's native renderer investigation (foxhound issue #413)
and a sanitized native speed-run snapshot; re-implemented here behind switches, never
copied. Console guarantees are referenced by our own contract ids (PB-n below), derived
from the console SDK contract set; no SDK text is reproduced.

## 1. Mechanism

- Substrate (`VICTORY_LOW_PRIVATE_WATCH`): the title's 32-bit graphics reservation shows
  un-aliased pages through write-watched PRIVATE memory (one allocation per mapping call),
  so the GPU side asks the kernel (`GetWriteWatch`) what the title wrote instead of guarding
  views. Aliased pages stay coherent section views (never private).
- L0 (`VICTORY_LOW_L0_DMA`): open a D3D12 heap on the title memory and copy dirty runs
  straight to the card (`CopyBufferRegion`), no CPU upload buffer. The host refuses a heap
  span that crosses two allocations, so a multi-allocation buffer opens on ONE run (the
  largest GPU-read-only run >= 16 MiB), with the exact byte range kept by a bias.
- WC (`VICTORY_WC_BAR=3`): a write-combined, non-UAV title buffer's host copy lives in
  CPU-mapped card memory (resizable BAR); refreshes write changed pages straight into it.
- Asking loop (`VICTORY_ASK_FLUSH=1`): one write-watch walk per noted reservation per flush;
  every asking in that flush (ahead, more, per-copy) answers from the journal.

## 2. Contracts (normative; each has a must-fail test)

- PB-1 backing identity = (section, section_generation, 64KiB page offset); a guest VA is a
  view only. PB-2 every alias of a tuple names one home. PB-3 one live page in at most one
  imported home; contained request reuses, partial overlap falls back to copy.
  PB-4 generation changes on destroy/remap/replacement invalidate stale lookups.
- PB-5 imported outer span expands to containing 64KiB pages; exact inner range via bias;
  no extra padding.
- PB-6 home alive until last resource/segment/fence/landing retires; GPU fence and CPU
  landing are separate edges. PB-7 fence authority = queue order + ordered retirement (not a
  numeric per-backing fence); a pre-remap borrower keeps its backing, a new lookup sees the
  new one. PB-8 mapping changes serialized; lock order acyclic.
- PB-9 holes/scattered/ambiguous/unresolved fail closed to the copy path. PB-10 a write to a
  held page (storage-by-page, CPU store, GPU landing) loses no bytes.
- PB-11 L0 only on the 32-bit reservation, start < 4GiB, len >= 16MiB. PB-12 a run goes
  direct only if !send_changed && !changes_only && (!allow_uav || GPU-RO(run)) AND inside the
  opened span; GPU-RO is necessary not sufficient. PB-13 restore read-write before opening so
  a stale guard does not split the region. PB-14 placeholder coalesce inside the reservation
  is a no-op that KEEPS the standing run's GPU-RO record.
- PB-15 write-combined registration reads the raw asked WC bit before masking, for committed
  allocations too. PB-16 WC_BAR=3 needs GPU-upload-heap support + the agility runtime.
- PB-17 asking coalesces per reservation, journal-cached per flush, re-asked each flush.
  PB-18 an asking reaching outside a noted reservation asks the outside part, refuses on
  None; only holes wholly inside may be skipped.
- PB-19 GPU DMA writes bypass the CPU dirty bit (GetWriteWatch names 0): landings must be
  DECLARED and the refresh compares landed pages vs title bytes, sending only what differs.
- PB-20 aliased 64-bit pages stay MEM_MAPPED views with beside copy/store, coherent across
  aliases; never one-home private.
- PB-21 a fault+read-back deviation from a GUARANTEE needs sign-off; not tagged kept silently.
- PB-22 (Preparing lease) a run going back to views holds a going-back note from before the
  RUNS drop until after the free/restore; prepare must not remove its read-only guard.

## 3. Design notes (implementation)

- Per-run open: whole-buffer place first (unchanged); on refusal, candidates = noted private
  runs intersected with GPU-RO pieces (or the whole buffer when not shader-writable),
  >= 16MiB, first-max (lowest address on tie); prepare read-write; place; L0Dma carries
  off = cand_start - start and span_len; source offset = bias + a - off (a >= off by
  containment). Whole-buffer success keeps off=0 (byte-identical).
- Let-go: mark gone; wait the in-layout counter to 0; sample target = STARTED + queued; wait
  FINISHED >= target (NOT a lag-subtracted ticket); take slots. Timeout retires and the
  title's mapping call fails and retries (counted). The in-layout guard is taken before the
  first gate look and released at record end or on drop (no leak).
- Record never silently skips: if the slot is gone at record, the laid-out runs are re-queued
  to the CPU/pair path (counted), never dropped.
- Preparing lease (PB-22): back() takes the going-back note before dropping RUNS, clears it
  after the free or the restore; prepare_rw skips run_covering OR going_back_covering; the
  asking and candidate pick do NOT consult the going-back note.
- Post-open watch probe: one GetWriteWatch (no reset) over a fully-noted opened span; if it
  answers with 0 pages or refuses, drop the heap, count watch-silent, fail closed to copy.
- Asking loop: ask_reservation_once does one walk per noted reservation per flush, journals
  the union for the whole flush; per-copy writes and lone askings inside a noted reservation
  answer from it; re-asked each flush so a between-flush write is found.

## 4. Findings (measured here unless labelled)

- The host refuses OpenExistingHeapFromAddress1 over a span crossing two private
  allocations (parameter error); private_whole likewise sees two regions. MEASURED (software
  adapter). Hence the per-run open.
- On the real card: whole-buffer refused, per-run fallback opened one heap (the ~27MiB
  GPU-RO run); ~3.5-3.9 MiB / ~127 runs per frame sent direct (the contributor's native figure
  was ~3.2 MiB / 130). 0 watch-silent, 0 run-gone, 0 host-refused; let-go and lease seams 0.
- GPU-upload (resizable BAR) supported = true with the agility runtime present.
- Asking cost before the loop: ~4.5 ms / ~4.9 GiB walked / ~95-110 askings per frame; the
  loop targets one walk per reservation per flush. Net frame delta NOT yet measured (the
  OFF->ON->OFF warm-scene A/B is owed); do not claim a win from engagement alone.
- OPEN correctness gate: a patchy/stale road-tile picture in one play session, matching a
  known landing-latency / card-fill stale-texture class (card-steps stage 1), possibly
  exacerbated by copy-back skipping. Must be settled (ownership proof airtight) before any
  ownership trim ships.

## 5. Switches (all launch-only; off = byte-identical)

- VICTORY_LOW_PRIVATE_WATCH (0): the substrate.
- VICTORY_LOW_L0_DMA (unset): per-run heap, containment, offset, lease, probe, let-go, record
  fallback, counters.
- VICTORY_WC_BAR (unset; 3 = smart): WC buffers in CPU-mapped card memory.
- VICTORY_ASK_FLUSH (0): the per-reservation per-flush asking loop.

## 6. Roadmap: the win is deleting work, not moving bytes

1. Measure L0 OFF->ON->OFF on a warm scene: frame p50/p95, preparation, send take, card-copy,
   write-watch, landing, GPU idle gaps.
2. Prove the interval CPU-owned/GPU-RO via shader binding metadata + actual writer
   declarations; every unresolved write fails closed.
3. Trim the proven interval from GPU-write ownership: no copy-back/landing, no card compare,
   no dword merge, no descriptor dirty-sync from presumed GPU writes, no flight wait for
   returning bytes. This is the large-gain mechanism.
4. Query the ring once per epoch: an immutable dirty-page set shared by every consumer in the
   epoch, invalidated on reset / remap generation / title write / landing.
5. Batch direct copies: coalesce adjacent eligible dirty pages in one backing/generation into
   fewer copy commands; an unchanged gap is copied only if wholly CPU-owned and bound to the
   same flight snapshot.
Payoff expectation (to verify, not believe): L0 alone modest; + watch-elimination several ms;
+ full ownership trim the meaningful gain.

## 7. Residuals / open

- The card opening a placeholder-replaced write-watched run is measured; a silently
  answering watch would fail closed via the probe (counted).
- The road-tile picture gate (section 4) precedes the ownership trim.
- Epoch-level immutable dirty set (roadmap 4) and batching (roadmap 5) are follow-ups.
- No re-open after a let-go (the buffer loses its direct path after its first remap); a
  follow-up, not a regression.