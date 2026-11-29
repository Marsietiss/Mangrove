# Changes

## 0.2.0-dev.15

Merges the DirectStorage work (dev.14) into the graphics fixes (dev.13).

- Graphics pipeline bind restores the pipeline's sample mask (the masked
  `OMSetSampleMaskX` twin no longer leaks into later draws).
  `VICTORY_COVERAGE_FIX` (LOD crossfade discard, idea from #1407): default on,
  `0` turns it off.
- Allocator upload method takes 32-bit size and alignment (#1299, #1831 ideas).
- Pipeline wait budget stays on the newest frame; compute detection reads the
  pipeline's shader stages.
- DirectStorage: `CreateQueue1` option bit 0 (explicit submit) and queue slot
  0x60 (set event) are wired; `Query1` (slot 0x68) is implemented. One log line
  says which queue interface the title used.
- Diagnostics (feature `diagnostics`): per-frame flicker counters in
  `capture_frames` output, allocation-failure records, own-frame capture.
- Shared-memory budget and gates, lock-free `Card::before`, overlapped send
  copies (`VICTORY_SEND_OVERLAP`, `VICTORY_UNDER_LOCKFREE`, default on).
- Linear video textures refresh on submission; a present with no flip wait is
  held to its flip tick.

Off by default (set to 1 to enable):

- `VICTORY_RENDERER_TEMPORAL`: the title's own temporal pass instead of its
  FidelityFX path (ignored with DLSS or frame generation).
- `VICTORY_DSTORAGE_EXPLICIT`: honour the explicit-submit queue option.
- `VICTORY_DSTORAGE_EVENTS`: enqueue set-event entries.

On by default: `VICTORY_COVERAGE_FIX`.
