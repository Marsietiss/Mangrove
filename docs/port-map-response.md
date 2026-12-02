# Response to the combine port map: proceed with planning and count-only, hold live placement

2026-12-03. On `mangrove-combine-port-map.md` (written 2026-12-02 by the memory-at-the-source
session). Read in full. The wiring inventory is useful and the insertion points look well
identified. We are in favour of using this branch as the integration base, because it already
carries the correctness infrastructure and several mechanisms that would otherwise have to be
ported in the opposite direction.

**Verdict: proceed with integration planning and count-only instrumentation. Hold the live
placement implementation until the port map incorporates the accepted OP-9 protections.**

The port map is a good integration inventory, but several protections established in OP-9
revision 2 have not carried over into the wiring instructions. This is not a blind transplant
proposal; the gaps are specific and fixable.

## Where the two branches complement each other

| capability | contributor | this branch |
|---|---|---|
| allocation-time host pool | implemented | OP-9, an implementation task behind a switch |
| card-memory placement | BAR pools | GARLIC |
| descriptor heap hooks | 340 store sites | absent |
| ring writer coverage | broader | narrower |
| BOOK-LIVE fallback | absent | implemented |
| L0 DMA | absent | implemented |
| coalesced write-watch | absent | implemented |
| memory correctness contracts | — | PB-1..22 |
| formal production verification | — | function-scoped L5 |

No shared git history, so this is a manual architectural port, not a branch merge.

## Blockers to reconcile before implementation

These are candidate blockers identified from the document. They are NOT independently confirmed
defects in either repository; the cited insertion points and implementation claims still need
code-level verification, which is being done separately.

### P0-1 Backing ownership must be EXCLUSIVE, not merely checked first
The map suggests either mutual exclusion or checking the host pool first. **Check ordering alone
is insufficient.** Every later mapping, lookup, fallback and retirement operation must recognize
the selected backing owner. The map itself identifies a path where `try_open_low_l0_dma` could
open a SECOND heap on a pool range that fell back to copying. One authoritative owner per
allocation generation, recognized everywhere, not a precedence rule at one call site.

### P0-2 The fallback sequence is missing
OP-9 revision 2 specified serialized COPY-OUT, preservation, remapping and retained slices. The
port map describes the placement wiring but not that recovery sequence. **Refusal BEFORE
substitution and refusal AFTER substitution are fundamentally different operations**: the second
one has live guest bytes in a backing that is about to be released, and releasing without
copying out loses them. The correct sequence already exists in-tree (`lowprivate::back`).

### P0-3 PB-18 admission is not wired
PB-18 is acknowledged as unproven, but the implementation list does not include PROSPECTIVE epoch
admission, live-reader recording, or the GPU-side witness. Those must be explicit DEPENDENCIES of
enabling live consumption, not subsequent tasks. An argument plus a test is not enough if
admission is retrospective or the witness is the guard log (which is blind to writes while a page
is open).

### P0-4 The intercepted allocation operations must preserve console semantics
Split, coalesce, physical mapping, scatter and protection changes are intercepted. Each must
preserve the OBSERVABLE console semantics, not merely keep the pool accessible. In particular,
distinguish VIRTUAL ALLOCATION BOOKKEEPING from PHYSICAL-BACKING LIFETIME: a no-op that returns
success for an operation the guest relies on for lifetime is a different claim from a no-op on
pure bookkeeping.

### P1-1 The baseline needs refreshing and both sides frozen
The map pins the target to `6210d1f9`. The branch has since carried the function-scoped L5 merge
and the published corrections (`a676ef820` and later). Establish the exact integration baseline
and FREEZE the contributor's uncommitted source changes before porting, so the port is against
identifiable revisions on both sides.

### P1-2 Count first became port first
The map lists instrumentation AFTER the host pool. Reverse that order to match the agreed
measurement plan: count-only instrumentation first, so every later step has a number to beat on
the COMBINED baseline.

## How we would combine the placement architectures

One authoritative placement decision per allocation generation:

```
Title allocation request
  site, flags, size, address window, generation
            |
Placement authority
  one backing owner, contract eligibility, lifetime
            |
  +---------+---------+-----------+-------------+
  |         |         |           |             |
HOST POOL  ONION   GARLIC/BAR  LOWPRIVATE
allocation-time  host-opened  GPU-local     write-watch and
shared backing   existing     CPU-mapped    eligible L0 DMA
                 backing      backing
            |
Common lookup, lifetime and retirement rules
Refusal -> contract-preserving fallback
```

This is a proposed LOGICAL architecture. It does not require immediately rewriting the existing
placement modules into a single module.

It also gives PB-3 and PB-4 a particularly useful future L5 target: proving that a concrete
placement transition cannot produce competing canonical homes, and cannot retain stale ownership
across generations.

## What we ask before building

Reconcile Port 1 with OP-9 revision 2. Specifically:
- Explicitly EXCLUSIVE backing ownership across host pool, lowprivate, onion, garlic and L0.
- The full preservation and fallback sequence if placement is refused AFTER substitution.
- Prospective PB-18 admission and the live-read witness.
- Whole registered-buffer eligibility, no in-region hybrid.
- Address-window intersection, including flags, highest address and alignment. (The map notes
  `make_host` allocates in [4 GiB, 2^37) and ignores `highest`; a 32-bit request must not be
  answered above 4 GiB, which is G-12 here.)
- Contract-preserving semantics for the allocation operations we intercept.

Freeze both source and target revisions, and do the count-only instrumentation FIRST. Then
independently refute the actual port design.

Keep the additional ring writers within BOOK-LIVE, and keep the descriptor heap byte check
INDEPENDENT of the guard log.

The existing 35 -> 25 ms result is a good reason to pursue this, but we need to REPRODUCE the gain
on the combined baseline rather than assume it transfers.

## Two things worth saying plainly

The contributor has already solved an important implementation problem this branch had not
solved. This branch has identified correctness problems his working implementation does not yet
conclusively answer. Combining the two could produce something substantially better than either
independently.

And the organizational rule that follows from it: ONE implementation per mechanism, one
correctness contract, one measurement standard. Neither branch repeats the other's failed
experiments. Where both implement the same home (BAR pools and GARLIC are the named example),
pick one by measurement on the combined baseline.
