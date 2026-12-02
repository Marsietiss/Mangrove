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

## Two findings from the export lists that unblock the port (added 2026-12-03)

Analysis of the supplied function/import lists (`EXPORT-LISTS-ANALYSIS-1.md`). The lists are
Ghidra-style exports at absolute base 0x140000000, with NO game-side symbols: they establish
function boundaries, the import surface and .rdata strings, and nothing else. Every claim below
is DATA-level identity, not a verified call target.

1. THE GUEST RESERVATION CALLER THE PORT MAP LACKED: `FUN_141e86440`, call site `0x1e8649f`.
   The port map noted our `placeonion::site_rva` returns an offset in our own exe rather than a
   guest RVA, so a guest-side identification was genuinely missing. This is that identification,
   at the level of function-boundary identity. The call target and arguments remain unverified.
2. THE FIVE "BLOCKS" ARE CALL SITES OF ONE ALLOCATOR. `1e1d03e`, `1e1d186`, `1e1d28d`, `1e1d36e`
   and `1e1d4db` are call sites inside a single allocator `FUN_141e1cf60`, not five independent
   allocators. Key the book by CALL-SITE RVA and record the shared parent, or the per-block
   numbers will read as five subsystems and mis-attribute the cost.

Corroboration worth having: every hook entry RVA in our notes lands EXACTLY on a function
boundary in this snapshot (~20 hits), every store window falls inside the function our notes
name, and no site contradicts our notes. That is strong evidence the snapshot matches our
image's code layout; byte-identity is still unverified.

What the lists do NOT establish, so nobody over-reads them: no builder candidates by name exist
(zero descriptor/heap/table/bind names in game code), which confirms the builder-hook lever stays
withdrawn rather than advancing it; the globals (the second-allocator cursors and slot tables)
are beyond coverage, so their absence is not evidence of absence; and two plausible unhooked
writers (a record memcpy at `0x4e50182` in a different function, and an allocate-and-copy at
`FUN_14004c100`) are adjacency GUESSES, not evidence.

Import gaps found on our side (implementation limits, not blockers): plain `VirtualAlloc` and
`VirtualQueryEx` are unintercepted (only `VirtualFree` is exported), and two imported libraries
are not HLE'd. The title does not import `VirtualProtect`, `GetWriteWatch`/`ResetWriteWatch` or
any fence/signal API — those are inline or handled host-side, which is consistent with our
tracking design.

## Two things worth saying plainly

The contributor has already solved an important implementation problem this branch had not
solved. This branch has identified correctness problems his working implementation does not yet
conclusively answer. Combining the two could produce something substantially better than either
independently.

And the organizational rule that follows from it: ONE implementation per mechanism, one
correctness contract, one measurement standard. Neither branch repeats the other's failed
experiments. Where both implement the same home (BAR pools and GARLIC are the named example),
pick one by measurement on the combined baseline.
