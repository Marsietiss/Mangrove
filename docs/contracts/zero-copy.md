# Zero-copy contract (ZC / PB-1..22)

Normative statements for title-memory zero-copy DMA. Each rule names the console guarantee
it keeps (the console SDK contract set, own words; doc cited, no kit text reproduced), or says
SILENT (a host behaviour the kit does not guarantee: counted/measured, and changing
title-visible behaviour there needs sign-off). Labels: KIT = console guarantee,
MEASURED = our run/canary, THEIRS = external native prior (unverified here), CODE = tree.
Every rule has a must-fail test (named in the canary/test suite).

## A. Backing identity
- PB-1 backing identity = (section, section_generation, 64KiB page offset); a guest VA is a
  view only. Keeps AL-1/AL-3 (one page shown at many addresses). Must-fail: two VAs over one
  page resolve to two homes.
- PB-2 every alias of a tuple names one physical page and one canonical home. Keeps AL-1/3,
  MEM-A16. Must-fail: an alias resolves bytes differing from the owner.
- PB-3 one live page in at most one imported home; contained request reuses; partial overlap
  falls back to copy. Keeps MEM-A14/A16. Must-fail: partial overlap imports a second home.
- PB-4 generation changes on destroy/recreate, unmap/remap, page replacement; stale lookups
  invalidated; handle reuse never turns an old home into a new backing. Keeps AL-3, MEM-A14.
  Must-fail: freed handle reused, old home resolves as new backing.

## B. Outer span, inner resource
- PB-5 imported outer span expands to every containing 64KiB page; exact inner range kept by
  bias; no padding beyond containing-page expansion. MEASURED (host whole-page open rule);
  THEIRS boundary fixture (start 128B before boundary, len 3*64KiB+256 -> five pages, bias
  64KiB-128, no extra padding). Must-fail: boundary-straddling resource opens fewer pages or
  wrong bias.
- PB-6 (host, SILENT in kit) a heap span must lie in ONE allocation; the host refuses a span
  crossing two private allocations (parameter error). MEASURED (software + card). Hence a
  multi-allocation buffer opens per-run, not whole. Must-fail: a two-allocation span opens.

## C. Lifetime and fence authority
- PB-7 home alive until last referencing resource/segment/fence/landing retires; GPU fence
  and CPU landing are separate edges. Keeps CP-A25, LD-A16, SY-3. Must-fail: reuse after GPU
  fence but before CPU landing (or vice versa).
- PB-8 fence authority = queue order + ordered retirement (mapping_done), not a numeric
  per-backing fence; a pre-remap borrower keeps its backing, a new lookup sees the new one.
  Keeps SY-1/2, CP-A25; THEIRS native object-lifetime contract. Must-fail: pre-remap borrower
  reads new backing, or new lookup reads retired backing.
- PB-9 mapping changes serialized; lock order acyclic (no VIEWS->GUARDS while GUARDS->VIEWS).
  MEASURED lock order. Must-fail: opposite-order deadlock control.
- PB-10 (Preparing lease) a run going back to views holds a going-back note from before the
  RUNS drop until after free/restore; prepare must not remove its read-only guard.
  Keeps MEM-7, PB-11. Must-fail: prepare restores RW on a mid-back run.

## D. Fail-closed and writes
- PB-11 holes/scattered/multi-section/ambiguous/unresolved fail closed to the copy path.
  Keeps MEM-A14, CP-A25. Must-fail: any of those imports a home instead of copying.
- PB-12 a write to a held page (storage-by-page, CPU store, GPU landing) loses no bytes; a
  storage pre-write lands before the notice. Keeps MEM-7, MEM-A14, LD-A16. Must-fail: a
  pre-write overwritten by the landing.
- PB-13 GPU DMA writes bypass the CPU dirty bit (GetWriteWatch names 0): landings must be
  DECLARED and the refresh compares landed pages vs title bytes, sending only what differs.
  MEASURED (card: GPU write names 0); KIT SILENT on host watch. Keeps MEM-7, LD-A16.
  Must-fail: an undeclared landing, or a title store lost in a landed page.

## E. L0 eligibility and the epoch
- PB-14 L0 only on the 32-bit graphics reservation: the WHOLE span [start, start+len) lies
  below 4GiB (start + len <= 4GiB, no overflow), and len >= 16MiB. MEASURED (the floor);
  CODE: try_open_low_l0_dma checks the whole span before opening a heap. Must-fail:
  `l0_dma_refuses_spans_outside_the_32_bit_reservation` covers starts at 4GiB, spans
  crossing 4GiB, overflow, and spans shorter than 16MiB, with an exact-boundary control.
- PB-15 a run goes direct only if !send_changed && !changes_only && (!allow_uav ||
  GPU-RO(run)) AND inside the opened span AND its source is PB-18-legal (a, b or an admitted
  c) at the submit call. GPU-RO necessary not sufficient. Keeps LD-A1,
  CP-A25; KIT GPU-read-only = GPU cannot write (graphics-memory-overview). Must-fail: a
  UAV-writable run direct, a run outside the span direct, a run whose source is not
  PB-18-legal direct, or a run that meets EVERY condition above (GPU-RO, inside the span,
  !send_changed, !changes_only, PB-18-legal) refused. A GPU-RO run refused because another
  condition is false is correct, not a failure.
- PB-16 restore read-write before opening so a stale guard does not split the region; do not
  break write tracking. MEASURED. Must-fail: a guard-RO page makes the whole-region query
  refuse.
- PB-17 placeholder coalesce inside the reservation is a no-op that KEEPS the standing run's
  GPU-RO record. MEASURED. Must-fail: coalesce splits below 16MiB, frees the home, or clears
  the record. REVERSED 12-02: an earlier draft of this rule said the no-op CLEARS the
  record; the code keeps it (xmem.rs title_virtual_free) because the run still stands and
  range_is_gpu_readonly needs it to route GPU-RO runs. Clearing it makes the gate refuse
  every run: safe, no gain. Do not "fix the code to match" the old text.
- PB-18 (FLIGHT-SNAPSHOT / source-epoch) [TEXT FROZEN 12-02: changes only from an audit or
  measurement finding, cited; AMENDED 12-02 after the snapshot-path audit: the epoch is
  bounded by 'told done', not by the submit call; RE-FROZEN 12-02 after the event ladder:
  next change only from a measured ladder outcome] every copy a submission reads (direct
  or snapshot) consumes bytes of its submission EPOCH = the window from its submit call to
  the first moment the title can have been TOLD the work is done (a fence value it can
  read, GX-A12; a frame origin, GX-A21; any other done signal). Inside the window: every
  title write made before the call MUST be seen (CP-A25 duty); a write after the call is
  the title's race, either value legal (CP-A25 freedom, CP-A2), counted, not judged. A
  write after the title was told done belongs to a later flight and must not alter the
  earlier destination. A live-memory read at GPU execution violates this when the title
  is told done (and reuses the source) before the card has read it. MEASURED (card canary FAIL for live L0; upload-snapshot control PASS); THEIRS native assumed serialized flights.
  Classification (HARD rule): NOT H_Lim. I_Lim (our placed-heap VA fixed at open, protect/
  release fail under a standing heap, queue backlog, guard cost) + U_Lim (epoch route below
  not measured). A source is legal only by ONE of:
  (a) SNAPSHOT: flight-private bytes frozen before the submit call returns (exact offsets,
      kept to the consuming fence, recheck before submit / refuse+rebuild, never refreshed
      while active). A GPU copy RECORDED from live memory and read at execution is NOT a
      snapshot (a recorded copy is the measured FAIL config).
  (b) IMMUTABLE: memory provably unchanged until the consuming fence (GPU-RO alone is not
      proof: the title rewrites GPU-RO ring slots).
  (c) EPOCH (ring book; U_Lim, NOT MEASURED, NOT ADMITTED): a ring chunk may be read live
      only if, BEFORE the submit call, a MECHANISM guarantees for every byte the run reads,
      from the record to the reading submission's fence: (1) the chunk is not given back
      and taken again (e.g. its give-back is held until that fence), AND (2) the title
      does not write those bytes while it still holds the chunk (ownership is not
      immutability: a chunk not reacquired can still be rewritten by its holder; this
      needs its own proof, e.g. write protection or a proven write-once use of the chunk).
      Admission is PROSPECTIVE: an observation that a chunk was not reused after the
      submission finished is evidence for design, never a licence to submit; detecting
      corruption is not preventing it. The book is an OBSERVER, not an authority, until its
      COVERAGE is established: zero
      observed premature reuses is not zero premature reuses. Coverage = every path that
      takes, writes, gives back, releases or reads a ring chunk is enumerated and hooked
      (today: two give-backs hooked, a third release site not; chunks read through the watch
      record no reader), each with a positive control (an injected premature reuse on that
      path MUST be reported), and the book cross-checked against an independent detector
      (card canary / destination byte compare): canary FAIL while the book reports 0 =
      coverage gap, route closed. Also: the reader-vs-finished boundary pinned by a test.
      The one live ring-book run logged no book line: no reuse figure exists.
      Holding a give-back until the fence changes title-visible timing: SILENT, counted
      first, needs sign-off.
  ADMISSION IS ATOMIC (all of a, b, c): the guarantee covers the WHOLE interval from
  capturing the intended source epoch to the card's consumption (the reading submission's
  fence), with no unprotected gap. Order: take the protection first (snapshot copied, or
  give-back held and writes to the read bytes prevented), THEN check that the source is
  still the intended epoch, THEN record; release at the consuming fence what the route
  keeps (PROTECTION LIFETIME, per route):
    route       kept until the consuming fence           original memory
    (a) snapshot  the private snapshot                     only from arm to the recheck;
                                                           then free to reuse
    (b) immutable the original source bytes                protected to the fence
    (c) epoch     the original bytes AND their ownership   protected (no write, no
                  (give-back held)                         give-back) to the fence
  Releasing (a)'s snapshot early, or (b)/(c)'s source before the fence, is the same
  failure as no protection. A failed
  check after the protection is taken releases it and falls back ONLY under the epoch rule
  below. Check-then-protect is forbidden: each step correct, the sequence still races
  (check passes -> another thread releases or writes the chunk -> protection taken -> card
  reads the wrong epoch).
  SNAPSHOT RECHECK DETECTS WRITES, not ownership: an ownership/epoch recheck passes over a
  torn copy when the title rewrites bytes without changing who holds the chunk. Order:
  arm write detection over the copied range (watch reset or guard) BEFORE the copy reads
  a byte, copy, then ask: any title write overlapping the copied range since the arm =
  torn, refuse. Arming first also catches a write in progress (a multi-store update that
  straddles the copy: its later stores land after the arm). Comparing the bytes twice is
  not enough (a write and a write-back of the same value between the reads is missed).
  A passing recheck proves CONSISTENCY (no write overlapped the copy), not the epoch. The
  epoch test is separate: the copy holds every write made before the submit call (the
  journal duty, CP-A25) AND was taken before any done signal for that submission reached
  the title. A copy of bytes written after the call (call -> write B -> copy B) is LEGAL
  if both hold (the title's race, CP-A2); it is a VIOLATION if the copy was taken after a
  done signal reached the title, or if a pre-call write is missing. A copy taken on another
  thread after the call returned (async submit) is therefore legal only while no done
  signal for its submission can have reached the title; that is counted per copy.
  A FALLBACK is valid only while the epoch window is still open (no done signal for the
  submission has reached the title) or a copy taken inside it is still held. Once the
  title was told done and reused the bytes, no rebuild recovers them: a snapshot of the
  later bytes is a later flight's epoch and must never be shipped as this one. Such a
  case is counted as a violation (fail loud); the cure is prevention (copy, or hold the
  done signal, before the window closes).
  MEASURING IT (event ladder; a count names which rung it saw):
    source read completes before done ............ legal
    consuming fence retires before done .......... proven safe (if the fence covers the read)
    done before the consuming fence .............. POTENTIAL violation only (the card may
                                                   have read the source already)
    source read after the relevant done .......... CONFIRMED violation
    title reuses the source after done, before
    the read ..................................... CONFIRMED hazardous reuse
  'Relevant done' must be ESTABLISHED, not assumed: the signal counts only for memory whose
  reuse the title actually keys on it (which fence or frame token authorizes reuse of a
  given source is U_Lim until shown). A submission in flight after a later frame's token
  is a potential violation, never a confirmed one by itself.
  INTERNAL vs CONSOLE: a missing protection of ours (no second ask, no retention, admission
  on GPU-RO alone) means safety is NOT PROVEN (an internal design violation); it is a
  console-contract violation only when a confirmed rung above shows it observable.
  FRAME-LEVEL SYNC IS TOO COARSE: PB-18 is a per-chunk rule. Pacing (PresentX hold, origin
  gating, present drain) bounds frames, not chunks: with even one frame of CPU lead a ring
  chunk can be rewritten before the card reads it (CODE/GUESS: holds whenever a chunk is
  given back and taken again inside one frame; not measured). MEASURED (one launch, shop spot): the
  title is at most 1 present ahead at the origin, no early tokens, so no PresentX hold
  could have closed it there; road not measured. Must-fail: record, pause, reuse ring,
  resume -> earlier destination holds later bytes; a queued live GPU copy offered as (a);
  (c) with a re-take before the reader's fence; (c) with a title write to a read byte
  while the chunk is held; (c) admitted on a retrospective count without a preventing
  mechanism; (c) accepted while any coverage path lacks its positive control; any source
  admitted with a release or title write injected between the admitting check and the
  protection (the check-then-protect gap) or between record and the consuming fence; a
  title write overlapping a snapshot copy in progress that the recheck passes; a fallback
  that ships a snapshot of bytes written after a done signal reached the title; a copy that
  misses a write made before the submit call.
- PB-19 (overlap identity) descriptor/table and buffer views sharing backing use one backing
  identity + generation, exact inner offsets. Keeps AL-1/3, MEM-A16, PB-1/2/5. Must-fail:
  overlapping views resolve different bytes or wrongly invalidate each other.

## F. Write-combined and asking
- PB-20 WC registration reads the raw asked WC bit before masking, for committed allocations
  too. MEASURED. Must-fail: a committed WC allocation does not register.
- PB-21 WC_BAR=3 needs GPU-upload-heap support + agility runtime; smart gate admits no-UAV WC
  buffers. MEASURED supported=true. Must-fail: placed without support, or a no-UAV WC buffer
  refused under mode 3.
- PB-22 asking coalesces per reservation, one walk per flush, journal-cached, re-asked each
  flush (a between-flush write found); an asking reaching outside a noted reservation asks
  the outside part and refuses on None. Keeps MEM-7. MEASURED. Must-fail: >1 walk per
  reservation per flush, a between-flush write lost, or an outside part skipped.

## G. Settled findings (contract-relevant, measured)
- The shipped unified_back=1/ro LEAVES GPU-RO pieces on the card (memclass::leaves(ReadOnly,
  GPU_RO)=true), i.e. no copy-back/fetch/land for them; UNIFIED_BACK=0 declares them. Hence a
  "trim GPU-write machinery for the GPU-RO ring" is SUBSUMED by the default; the ~2ms measured
  under UNIFIED_BACK=0 is an artifact, not additive. PARK the trim. MEASURED + CODE.
- Aliased 64-bit pages stay MEM_MAPPED coherent views (beside copy/store), never one-home
  private; the private pool is only un-aliased 32-bit reservation. Keeps AL-1/3; THEIRS.
  Must-fail: an aliased page made private loses cross-alias coherence.
- WT-A1 is a GUARANTEE; a fault+read-back deviation needs sign-off, not tagged kept. Must-fail:
  ships tagged KEPT without sign-off.
- Wrong-material semantics: contracts catch wrong BYTES; a valid-looking descriptor index
  selecting the wrong material is only caught with expected bytes supplied (canary must
  assert expected material bytes).
