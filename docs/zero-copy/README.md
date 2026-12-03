# Zero-copy title-memory DMA: contracts, design, findings, roadmap

The L0 experiment is opt-in. A direct copy requires a source proven immutable through
the consuming fence (PB-18). GPU-read-only intervals can still be rewritten by the CPU.
Production code currently declares no immutable sources, so ordinary sends use the upload
path. The earlier opt-in measurements predate mandatory immutability. Per-range completion
and reuse ordering remains open.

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

## 2. Contracts

See the [zero-copy contract and must-fail cases](../contracts/zero-copy.md). PB-14 covers
the full 32-bit address span, PB-15 covers direct-copy admission, and PB-18 covers source
visibility, consumption and title-visible completion.

## 3. Design notes (implementation)

- Per-run open: whole-buffer place first (unchanged); on refusal, candidates = noted private
  runs intersected with GPU-RO pieces (or the whole buffer when not shader-writable),
  >= 16MiB, first-max (lowest address on tie); prepare read-write; place; L0Dma carries
  off = cand_start - start and span_len; source offset = bias + a - off (a >= off by
  containment). Whole-buffer success keeps off=0 (byte-identical).
- Direct sends retain the placed buffer and heap from layout through GPU completion.
  If the slot is closed or absent at layout, the same submission uses its upload buffer.
- Asynchronous sends require a private upload snapshot even when `VICTORY_SEND_OWN=0`
  was requested. If the rounded size cannot be allocated, retry the exact size. A second
  failure stops the submission before a shared staging buffer can enter the queue.
- Synchronous submission, settle and copy-back verify the host fence's completed value.
  A failed event wait or a device-removal sentinel cannot authorize reuse.
- Let-go closes admission before waiting for recording, prompt and flight completion.
  It releases only slots with no outstanding reader. On a timeout the runtime leaves the
  private run intact and lets the mapping call retry against the closed slot.
- Preparing lease (PB-10): back() takes the going-back note before dropping RUNS, clears it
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
- A controlled RTX 3090 run reused one chunk within a frame. Separate snapshots retained
  their own bytes. Forced direct reads consumed the newer bytes twice. On a committed
  section with two views, two GPU readers held different halves of one page. Protecting the
  guest view through the second fence preserved both reads. Releasing it at the first fence
  let a guest write change the second read. The title's live mutable ring still needs
  protection across every writable alias and outstanding asynchronous write.
- Asking cost before the loop: ~4.5 ms / ~4.9 GiB walked / ~95-110 askings per frame; the
  loop targets one walk per reservation per flush. Net frame delta NOT yet measured (the
  OFF->ON->OFF warm-scene A/B is owed); do not claim a win from engagement alone.
- OPEN correctness gate: patchy road tiles appeared in one play session. Premature source
  reuse and stale copy-back are separate candidate mechanisms. The cause of the road
  defect remains unconfirmed.

## 5. Switches (all launch-only; off = byte-identical)

- VICTORY_LOW_PRIVATE_WATCH (0): the substrate.
- VICTORY_LOW_L0_DMA (unset): per-run heap, containment, offset, lease, probe, let-go, record
  retry counters.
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

- The L0 classifier covers the send path. Host-opened onion and ring placements and
  GPU-upload garlic placements bind live backing directly. Their eligibility checks
  establish placement feasibility. They still need a per-range consumption and reuse
  guarantee before live reads can be validated.
- The prompt canary compares the destination with a pre-copy CPU sample. To establish a
  completion violation, correlate the read with the title-observed completion signal and
  the reuse of the same backing generation and byte range.
- The card opening a placeholder-replaced write-watched run is measured; a silently
  answering watch would fail closed via the probe (counted).
- The road-tile picture gate (section 4) precedes the ownership trim.
- Epoch-level immutable dirty set (roadmap 4) and batching (roadmap 5) are follow-ups.
- No re-open after a let-go (the buffer loses its direct path after its first remap); a
  follow-up, not a regression.
