# Changes

## 0.2.0-dev.22

Low-RAM shedding (`VICTORY_LOW_RAM`): when free RAM drops under a floor, the
residency pass sheds cold texture data, windows and (optionally) pipelines
before the system pages. Off by default; `auto` turns it on at 20 GB RAM or
less. `Play-mangrove-16gb.cmd` sets `VICTORY_LOW_RAM=1` with default thresholds
(`VICTORY_LOW_RAM_FLOOR_MB`, `_TARGET_MB`, `_SHED_MB`, `_WINDOWS_MB`,
`_TEXTURES_MB`; `VICTORY_LOW_RAM_PIPELINES=1` also sheds pipelines, off).
`VICTORY_SIMULATE_RAM_MB` tests it on a larger machine.

## 0.2.0-dev.21

On by default: conformance fixes (copy footprints, clock calibration, state
write handling kept to the switches below); the per-key shader-cache gate after
#2072 (ArturoWolff): concurrent misses on one key convert once. Frame pacing
measured at host presents (PR #4, fever308; merged in dev.20).

Camera control port: `get_camera` / `set_camera` with an optional hold, for
repeatable test frames (diagnostic use; nothing changes unless called).

Behind switches (off unless set): `VICTORY_COPY_DEST_KEEP=1` keeps what a card
copy wrote into a texture the title would otherwise overwrite by a late upload
(ported from Xeltax/VIcky 3f398f6e and a125ffce; the three `Play-mangrove*.cmd`
launchers set it); `VICTORY_STATE_WRITE_ALONE`; `VICTORY_FOOTPRINT_PLACEMENT=256`.

## 0.2.0-dev.20

Recommended launcher settings (set in the sanitized `play-coolfox/Play-mangrove*.cmd`):
`VICTORY_RENDERER_TEMPORAL=1`, `VICTORY_PSO_DEMAND_FIRST=1`,
`VICTORY_PSO_EXTRA_WORKERS=8`, `VICTORY_PSO_BOOST=1`, `VICTORY_PSO_DEMAND_MOST=1`,
`VICTORY_PSO_DEDUPE=1`.

Pipeline compile (dev.19-20):

- `pso_demand_first`: pipelines a draw is waiting on compile before background
  work. Cold cache, measured in ABBA runs: dropped draws -33%.
- Throughput set: `pso_extra_workers` (extra compile threads, 0/4/8/16),
  `pso_boost`, `pso_demand_most`, `pso_dedupe`. Together a further ~-71% dropped
  draws on a cold cache. Warm frame time is unchanged.
- All five are live switches in the F8 menu and are off unless the launcher sets
  them (the recommended launchers do).

Shader fixes (dev.18): #1891 (Melow-code) and #1860 (cloph-dsp, with the upstream
quad guard). On by default.

Diagnostics (feature `diagnostics`): a read probe; deserialize overlap
diagnostics; `VICTORY_DESERIALIZE_COMPUTE=1` (off by default).

## 0.2.0-dev.17

On by default: copy-back split by allocation class; XMem working-set query
(0x78); DirectStorage queue table of 40 entries; call-ABI argument widths;
`ClearUnorderedAccessView` fixes and thin lists; `SetOptionX`.

Off by default:

- `VICTORY_ATTR_SKIP` (0-3): leaves some memory out of the fetch back from the
  card. Unsafe: memory the GPU reads can change on the CPU side. Keep it 0.
- `VICTORY_TEXBACK_SAME`: texture read-backs write only differing bytes. It
  causes white and black flashes. Keep it off.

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
