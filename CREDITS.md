# Credits

This file lists the code ported into this tree from other projects, file by file, as DropItLikeItsHot's CREDITS.md
does. The project's own credits section is in `README.md` ("Credits, Contributors & License"); this tree is
GPL-3.0-or-later (`LICENSE`).

## Barrier work (LOOM-PORT-1, branch `perf/loom-port`, 2026-12-12)

- **Atlas Package** (Atlas, Mid-Layer, Loom; "Atlas Package Contributors"; its CREDITS name no handles),
  GPL-3.0-or-later. Loom, taken from DropItLikeItsHot's copy (`crates/larp-gpu/src/barriers/loom.rs`, commit
  `c39a535492`), ported by intent onto our `barriers.rs` (which records title buffer entries as global barriers and
  carries `LARP_SCHED_NARROW`'s buffer barriers), each part behind its own switch with the same name as theirs,
  all off by default here:
  - `LARP_COMPUTE_CHAIN`, `LARP_COMPUTE_CHAIN_TEX`, `LARP_BARRIER_COALESCE`, `LARP_SYNC_AFTER_COMPUTE`:
    `crates/larp-gpu/src/barriers/loom.rs` (narrowing rules, buffering, the 30-s count line) and its tests
    `barriers/loom/tests.rs`; the hooks in `crates/larp-gpu/src/list.rs`, `host.rs` (the `HostList.loom` field,
    open, close, the once-a-second line), `dlss.rs`, `fsr.rs` and `barriers.rs`. Our rules are stricter than theirs
    in the chain's access coverage, the chain's restart and the owed graphics wait (`notes`: LOOM-PORT-1).
  - `LARP_RT_ENHANCED_BARRIERS` (their C44): the scoped ray-tracing structure barriers, `crates/larp-gpu/src/rt.rs`
    (`EnhancedRt`, `rt_global_barrier`, tests `enhanced_tests`), with COPY before the builds and ALL after them.
- **DropItLikeItsHot** by RicerBoy and contributors (github.com/RicerBoy/DropItLikeItsHot, larp-dilih 1.3,
  commit `c39a535492`), GPL-3.0: the source of the Loom and ray-tracing ports above, and of
  - `LARP_SCOPED_COPY_BARRIER` (`Wait::BufferCopyBefore` / `BufferCopyAfter`, `Wait::global_for` in
    `crates/larp-gpu/src/barriers.rs`; theirs after DelusionFix 1.5.2, by way of CNF's larp source),
  - `LARP_BARRIER_DEDUP` and `LARP_BARRIER_SUBSUME` (`Read::dedup_globals`, `Global::subsumes` in
    `crates/larp-gpu/src/barriers.rs`; theirs after uwutaube's PR #272), with their tests `port_tests`.
- **Darner** (TrustNo1/Darner and contributors, GPL-3.0-or-later): `LARP_NARROW_BARRIERS` (`groups`, `place`;
  `crates/larp-gpu/src/narrow.rs`, the read-time drop in `barriers.rs`, the copy waits in `list.rs`), after
  `DARNER_NARROW_BARRIERS` by way of VIctory's `VICTORY_NARROW_BARRIERS` and trustno1 #799; ported in
  `port/card-time` 41d451d and brought onto this branch.

## Ray-traced V-buffer (FRONTGROVE-P9-PORT, branch `perf/vfrcp-port`, 2026-12-12)

- **Frontgrove** by Zeonymous (git.gtahub.st/Zeonymous/Frontgrove, commit `d7187fe`, "P9: qualified RC10.1
  release overlay"), GPL-3.0-or-later: P9 on the replacement of `6d7fe7745ab9c6d8`
  (RaytraceVBuffer_RayBinning_ShaderBinning_Mixed_WithFar), behind `LARP_P9_6D7FE774` (default off):
  - P9-A, the bin counts by WaveMatch (one atomic add per distinct bin per wave in place of the serialized
    WaveReadLaneFirst loops): `shaders/replace/p9_wave_binning.hlsli` (after theirs, with our `NULL_SLOT` in place
    of their 1M-heap literal) and its call in `shaders/replace/6d7fe7745ab9c6d8.compute.hlsl`;
  - P9-B, no position / facing counter writes (`rt_count` in the same file), with `rt::positions_report` saying
    it has no data while the P9 build runs;
  - the variant's build (`apps/larp/build.rs`, `p9/` and `p9/heap-2097152/`) and its pick
    (`crates/larp-gpu/src/shader_replace.rs`) are ours; the exactness test
    `crates/larp-gpu/src/shader_replace_p9_test.rs` is ours.

## Root views, ray-query replacements, loop shaping and the merged batch (PERF-PORT-1, branch `perf/one5`, 2026-12-12)

All of it from upstream Larp and the vfrcp fork, GPL-3.0-or-later; each behind its own switch, default off.

- **egemego**: upstream PR #3458 (`d8cef2c`), table constant views and fixed-offset buffer views as root views,
  shader cache version 2 -> 3, the root signature budget (`crates/larp-shader/src/emit/`, `crates/larp-gpu/src/`
  root signature and binding). Gated here by `LARP_ROOT_VIEWS` (ours).
- **AritoUser**: the review fix of #3458 (`pr-3458-fix.patch`, posted on the PR), bounds of the promoted views.
- **vfrcp** (vfrcp/larp): `LARP_DIRECT_CBV` (`f3cf297`), `LARP_DIRECT_BUFFERS` (`8393dfb`) and the alignment count
  of table constant views as root views (`1c6fcab`); they act only with `LARP_ROOT_VIEWS` on.
- **xinsys**: upstream PR #5475 (merged as `5616ce07`), the ray-query replacement programs compiled at -O3 with
  ray-query and branch optimizations; here the `shaders/replace-rq/` folder, built as `rq/` variants and picked by
  `LARP_RQ_5475` (the folder's build and pick are ours, as is P9 on top of it).
- **aptenstudio**: `905c8040` (NaN sign and payload in the f16 sort keys), `321ac4f3` (the translation where a
  16-bit replacement cannot run: `native_16bit` refusal in `crates/larp-gpu/src/shader_replace.rs` and
  `host.rs`), `5ea84561` (the RT counters as their own variant, found through includes:
  `apps/larp/build_support/shader_sources.rs`).
- **montesbelosent-cloud**: `35746f06` (#4871), negative TMin clamped in seven ray-query replacements.
- **Hoernchen**: `62785bee` (#3958), local-shadow denoise records counted on the ballot taken before the branch.
- **jstBRA**: `9e7b1c3c` (#5603), structured -O3 for `191ecaed66eea3b1` within the Blackwell ptxas memory limit
  (`STRUCTURED_O3_MAX_BYTES`, `nvidia_shadow_policy`).
- **ambrosia-works**: `ca64b8f7`, `LARP_LOOP_EXIT` and `LARP_JOIN_EDGES` (`crates/larp-shader/src/emit/lower.rs`,
  `bitcode.rs`); made selectable on every host here (upstream: on by default on Windows, off under Wine).
- **owsware**: #4448 (`13d9b4f1`), the mip lock released before reading upload memory
  (`crates/larp-gpu/src/mips.rs`), behind `LARP_MIP_READ_UNLOCKED`.
- **modeape**: #5646 (`b99238c7`), the lock-free card-dirty fast path and allocation-free watch scans
  (`crates/larp-gpu/src/shadow.rs`, `watch.rs`), behind `LARP_CARD_DIRTY_FAST`.
- **yaro**: #5664 (`7605b88d`), the heap pass frame claimed before the whole pass (`crates/larp-gpu/src/draw.rs`),
  behind `LARP_HEAP_PASS_CLAIM`.
- **SnakeD (G. Corrêa)**: #5409 (`ce8bda10`), the region checks of a list's table constant fills batched at
  its close (`crates/larp-gpu/src/fillclose.rs`), behind `LARP_FILL_BATCH`.
- **shreezzz**: #4774 (`8c61cff6`), the SSE2 leaf copy for reads in place of up to 1 KiB
  (`crates/larp-gpu/src/safecopy.rs`), behind `LARP_SAFECOPY_SMALL`.
- **liam-mcelhaney122**: #5119 (`8e8c8aaf`), buffer objects' uploaded copies as pieces of the card heaps
  (`crates/larp-gpu/src/shadow.rs`, `heaps.rs`, `host.rs`), behind `LARP_CARD_HEAP_COPIES`.
