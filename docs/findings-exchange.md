# Findings exchange: what we have already established, before either branch re-solves it

For the contributor working the allocation-time placement mechanism. Our branch brings
correctness contracts, independent refutes, banked asking optimizations and the start of
production-level formal verification; yours brings a working placement mechanism. These are
complementary. Everything below is already settled on our side, with the evidence class marked.
Nothing here is a port plan; it is findings, so you do not spend time on problems we have
already investigated.

Evidence classes: CODE = read in our tree at the cited commit. MEASURED = a recorded run.
THEIRS = your numbers as relayed, not re-derived by us. GUESS = illustrative, not a prize.

## 1. Descriptor tables: do NOT build the builder hook yet (this is the urgent one)
Two independent refutes are back. The lever is largely already banked and its ceiling is an
order of magnitude smaller than the figure in circulation.

- THREE memos already exist, not one. `table_same` and `fresh_tables` (within-list) plus
  `HostHeap.quick` (`crates/victory-gpu/src/descriptor/host.rs:4135`, ON BY DEFAULT), which is
  already a CROSS-LIST, generation-validated per-slot reuse. CODE.
- The genuinely new population is at most 2,562 of 53,780 binds (4.8%). A recorded count run
  prints "table entries not made afresh per frame: 53,780, 51,218 of them left as they were"
  (95.2-95.5%). MEASURED, but see the provenance caveat below.
- THE MEASURED CEILING IS 0.66 ms/frame for table fills (0.64-0.68; 7,053 calls of 54,267).
  Descriptor heap sync is 4.7-4.9 ms thread with only 0.63-0.89 ms WAITED. The 12-16 ms figure
  is wrong by an order of magnitude, and units flipped between ms and us in the design.
- Translation is NOT a pure function of table bytes. It depends on the host view generation per
  record (`descriptor.rs:1528-1538`, `descriptor/host.rs:4155-4161`), bind context
  (`draw.rs:5062-5106`, root constants pick computed indices), list epoch (`draw.rs:5113`), and
  CBV data copied at submit (`draw.rs:5258-5271`). A contents-only cache key is INVALID. CODE.
- Cross-list reuse is structurally blocked: made slots are PER-LIST dynamic slots released at
  `tables_done` (`draw.rs:957-970`), and `defer_constants` is recorded per list at table-making
  (`draw.rs:5271`). A cross-list hit that skips the making loop records no copy for the new list.
- A write-time stamp covers GUEST writers only. Our own `descriptor::record()` writes
  (`descriptor.rs:1488-1496`, called at `:1579-1752`) are invisible to a guest hook.
- The lane does NOT translate tables. The lane runs `entry.what.go` (`behind.rs:497`);
  `State::tables` runs on the 8 thin threads. The lane's 39.3 ms is ~29 ms own work plus 10.3 ms
  card wait. The table share of the lane is UNKNOWN, not measured.
- A read census cannot see these reads: they are raw `read_unaligned` (`draw.rs:4940,5097`;
  `descriptor.rs:1547-1567`) that never call the census, and the tables live in SHADER_HEAPS
  (a 925.7 MiB span), NOT the 27 MiB ring. Filtering to the ring excludes them by construction.
- PROVENANCE CAVEAT: run 190231 is a diagnostics count exe (`0f59631f1`, PACE_COUNT plus
  L0_RING_COUNT, throttle phases), not a clean baseline, and its draws are NOT matched. Treat
  its ratios as indicative and re-measure at matched draws before betting on them.
- A CHEAPER candidate than any hook: the `SAME_ENTRIES` linear scan over up to 256 entries per
  list, replaceable with a hash set in one commit. Unmeasured, but local and bounded.

## 2. Guard removal: the guard log cannot prove coverage
Writes to an ALREADY-OPEN page never fault, so "the guard found nothing the hooks missed" can
be a FALSE ZERO. Use an independent byte-canary as the authority, with its baseline at the
PREVIOUS submit/consume and its diff at the CURRENT submit (a snapshot-at-submit /
compare-at-consume window detects post-submit writes, which are the guest's freedom, and misses
a writer whose stores all land before submit).
Distinguish CONTENT CORRECTNESS from WRITE-EVENT COVERAGE: a canary that only checks content can
miss an unrecorded write that happened to write the same bytes.
Keep BOOK-LIVE (guards armed, book replaces asking, a miss falls back to asking) as the DEFAULT
intermediate state. It banks the asking prize with the guard as backstop and needs no permanent
canary. Guard removal is the exception and must justify itself on cost: with guards off the
canary runs forever, and its cost can exceed the asking it replaces.
Also: a regression fallback must COPY OUT before releasing a sub-region, or it loses live guest
bytes. The correct sequence already exists in-tree (`lowprivate::back`).

## 3. Quiet buffers: bind to backing identity and generation, not address
ASK_FLUSH (one ask per flush per reservation) is already banked on our branch; do not re-credit
it. Quiet status must follow BACKING IDENTITY AND ALLOCATION GENERATION, or an address reuse
inherits an obsolete quiet declaration. Must-fail: an address reused with a new generation must
NOT inherit quiet.

## 4. Placement granularity: the smallest live unit is the registered buffer
Our serve lookup asks for a placement covering the WHOLE registered buffer, and the placement
predicate requires `start + len <= placement.end()`. A ring-only placement therefore cannot
serve the registered buffer and it falls back to the copy path. Per-piece graduation inside a
substituted buffer does not work as written. This is consistent with your rpart3 finding (the
driver will not let PC memory sit beside a card mapping); yours is the stronger, driver-level
reason. Sub-range serve is a real code change, not a configuration.

## 5. The late-upload race: refuse is not enough, it must be atomic
A landing or upload writing AFTER a newer guest write loses bytes. `safecopy::merge`
(`safecopy.rs:181`) is compare-then-store, and its own comment admits guest threads may be
writing beside it. The landing holds only a read lock that gates refresh-versus-landing, NOT
guest stores; the kernel watch is past-tense; the range lock is anti-remap, not write protection.
So a guest store between the re-ask and the per-dword store STILL loses bytes. A re-ask narrows
a ~1-frame window to a merge-duration window; it does not close it. Fix: per-dword CAS against
the held baseline. And the control must inject DURING the merge, not before it, or it passes
while the race persists.
Separately: placed-copy GPU writes are NOT declared. `gpu_writes` (`shadow.rs:6314`) returns
early for placed copies (`:6320`) with a comment admitting the aliasing copy "is not told", so
per-allocation GPU-writer tracking is blind to exactly the cross-copy aliasing case it exists
to catch.
Keep WRITE-TOO-LATE distinct from READ-TOO-EARLY (a completion signal told before the card
consumed). Both produce a wrong picture; they are different mechanisms and need different fixes.

## 6. Reader-triggered fetch must preserve three guarantees
Eliminating landing also eliminates its merge hazards, which is why copy-back is potentially
the largest architectural prize. But a reader hook cannot merely return the latest available
bytes: it must preserve VISIBILITY (the value the guest is entitled to see at that moment),
ORDERING (its relation to the producing work and to completion), and LIFETIME (the backing must
still exist and still be the one the guest's address refers to). Each needs its own must-fail.

## 7. The one proven hardware limit
A GPU DMA write does NOT set the CPU PTE dirty bit. So neither a page guard nor a CPU
instruction book can observe it. GPU-written regions cannot graduate by any CPU-side book;
they need declared landings, a GPU-side mechanism, or they stay tracked. Everything else we
have called a wall turned out to be an implementation limit, so classify before declaring.

## 8. What "verified" means here, and the first result
Six levels: L1 kernel acceptance, L2 axiom audit, L3 vacuity and mutation tests, L4 contract
correspondence, L5 implementation refinement (the actual code preserves the guarantees),
L6 hardware canaries. A green proof build is at most L1-L4 and is NOT a verified implementation.
Every safety theorem needs BOTH a legal reachable satisfying witness AND a well-formed violator,
or it can be "proved" by making bad executions impossible by definition.
First L5 result: `l0_span_allowed` is machine-checked refined IN PLACE against an unbounded-integer
spec (Verus/Z3), no verification-only twin, ghost code erased, four mutants fail, ordinary build
and 25 tests pass. Scoped to that one function at that one commit, three lines of code. The
methodology is reusable for your placement predicates.

## 9. Measurement discipline
Matched draws at a fixed spot is the bar; per-draw rates alone drift. Our canonical spot is the
shop front (-2029.14, -5326.99, 5.98, 0), noon, 256 lists. The road artifact is now testable:
spot (-2292, -5547, 3, 0), clock 12, on foot, 256 lists, with a save and a road-era backup.
SKINNING FACES and RT FLICKER are HARD pass/fail goals on every run; a perf win that regresses
either is not a win. Causal profiling cannot shorten a card-bound wait, so a null delta there is
inconclusive, not evidence of headroom; use an intervene A/B for those.

## 10. What we would like from your side
- The allocation-time placement mechanism: how a piece is moved by pointing guest globals at a
  new buffer, and what invalidates the old references.
- The rpart3 evidence (the driver refusing PC memory beside a card mapping), so we can classify
  it as an implementation limit or an architectural one rather than assume.
- The run configurations behind rcopy2, rdma1/2, rwc1 and rmovers1: spot, draws, list count,
  switches, and whether draws were matched. Your per-block numbers are the best attribution
  either branch has, and we want to compare them like for like.
- Which regions of the 1.3 GB pool are CPU-read, CPU-written and GPU-consumed. Placement should
  follow access behaviour, and indiscriminate host placement measured 91-100 ms there.
