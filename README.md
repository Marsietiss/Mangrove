# Mangrove

*Many contributors' work, rooted together.*

Mangrove is a performance-focused fork of
[VIctory](https://github.com/Marvisak/VIctory) (upstream, by Marvisak and
contributors). It tracks the NVIDIA line,
[trustno1-coder/VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA),
and carries ports from many other forks (see [CREDITS.md](CREDITS.md)).

It is a research and preservation emulator project: a compatibility layer that
runs a console title natively on Windows. **It ships no game files.** You
need your own legally obtained copy. Mangrove is an independent project; its
name and artwork use no third-party trademarks or logos.

## What is different from upstream

- **Launchers tuned for an RTX 5080** (Series S mode by default), plus a
  16 GB-RAM launcher.
- **A measured A/B method** ([docs/HOW-WE-MEASURE.md](docs/HOW-WE-MEASURE.md)):
  teleport to a fixed spot, fixed time of day, walk the player a step and
  teleport back before every sample (turning the camera does not end the idle
  cinematic camera; only moving the player does), sample many frames, compare
  median **ms/frame** at matching draw counts (not single fps readings). Live switches are flipped ON/OFF in cycles in one session;
  launch-only switches get relaunch pairs. Picture-affecting changes need a
  human look.
- **F8 mod menu**: key rebinding, overlay, presets, teleport spots, live
  switches (also reachable from a local control port for scripts).
- **Native 1:1 mouse aiming and seat-based vehicle controls** (port of
  trustno1 #1356).
- **Memory and CPU work**: lazy landing with a `keep_ahead` stale-read fix,
  journal batching, a staging limit, a sweep for 8 GB cards, and
  `WATCH_LARGE_XMEM` off by default (it caused ground flicker).

## Current progress (0.2.0-dev.20, 2026-11-29)

Newest release: [v0.2.0-dev.20](https://github.com/Marsietiss/Mangrove/releases/tag/v0.2.0-dev.20)
(branch `dev/0.2.0-dev.20`; `main` stays 0.1.0 until its picture is checked). Since 0.1.0:

- **Leaf flicker workaround, `VICTORY_RENDERER_TEMPORAL=1`** (idea from #1299, mrp1no), on in the
  launchers: Series S mode uses the title's own temporal anti-aliasing instead of its FidelityFX path.
- **Cold shader cache: pipelines that draws wait for are built first** (`VICTORY_PSO_DEMAND_FIRST=1`)
  with extra demand workers, priority, most-blocking first and dedupe (`VICTORY_PSO_EXTRA_WORKERS=8`,
  `_BOOST`, `_DEMAND_MOST`, `_DEDUPE`), on in the launchers. Fewer missing objects and black frames
  while a fresh cache fills (numbers below).
- **Console API fixes** checked against the platform headers: sample-mask reset on pipeline bind,
  32-bit allocator upload, full working-set structure, longer queue table, wait/barrier/texture-layout
  widths, ClearUnorderedAccessView, DirectStorage explicit submit and set-event (switches).
- **Upstream shader fixes** #1891 (Melow-code) and #1860 (cloph-dsp).

Next: moving the frame's refresh work off the submitting thread (the census says ~74 % of it could
start with the frame's first submission), then the in-flight cap.

## Measurements

RTX 5080 16 GB, Ryzen 9 9950X3D, Series S mode, fixed spot, diagnostics
build, medians of 16 samples per launch. Single machine; treat as direction,
not a promise.

**Where a frame goes** (0.2.0-dev.11/12 logs, 48-55 ms frames): the
submitting thread is busy the whole frame and sets the pace; the card is only
about half busy.

| Part of the frame | ms |
|---|---|
| preparing (of which list steps ~17.5, refreshes ~11.8) | ~31 |
| waiting for the card (of which ~8.7 at the 32-lists-in-flight cap) | ~11 |
| copying back to title memory | 12-14 |

About 87 % of refresh flushes find nothing new to copy, so the biggest levers
are copy-back, the in-flight cap wait and the empty refresh work.

**Frames** (each row = one launch; draws = draws per frame at the spot,
which move frame time by about 1-1.5 ms per 1,000 draws, so compare rows at
similar draw counts)

| Build | Upscaler | ms/frame | fps | Draws |
|---|---|---|---|---|
| 0.2.0-dev.12 | FidelityFX | 47.1 | 21.3 | 6,000 |
| 0.2.0-dev.12 | FidelityFX | 48.4 | 20.7 | 7,260 |
| 0.2.0-dev.15 | FidelityFX | 45.5 | 22.0 | 6,890 |
| 0.2.0-dev.15 | FidelityFX | 46.3 | 21.6 | 6,280 |
| 0.2.0-dev.15 | title TAA | 41.4 | 24.2 | 5,370 |
| 0.2.0-dev.15 | title TAA | 33.8 | 29.6 | 3,320 (different view) |
| 0.2.0-dev.18 | title TAA | 47.0 | 21.3 | 6,830 (heavier spot from here on) |
| 0.2.0-dev.20 | title TAA | 47.0 | 21.3 | 6,920 |

**A/B results**

| Change | Result |
|---|---|
| 0.2.0-dev.15 vs 0.2.0-dev.12 | ~1-2.5 ms faster at matched draws (45.5 @ 6.9k, 46.3 @ 6.3k vs 47.1 @ 6.0k, 48.4 @ 7.3k) |
| TAA (`RENDERER_TEMPORAL=1`) vs FidelityFX, dev.15 | ~4 ms faster at matched draws (41.4 @ 5.4k); copy-back 9.5-9.8 ms vs 13.6-13.9 ms. No leaf flicker |
| `VICTORY_CACHE_CORES` 0 vs 1 | unresolved (one sample was disturbed by a build) |
| TAA vs FidelityFX at the heavier spot | about equal frame time; the -4 ms above was the lighter spot |
| Cold cache, `PSO_DEMAND_FIRST` (A-B-B-A) | dropped draws 349k/98k (off) vs 234k/66k (on): ~-33 % |
| Cold cache, + throughput set (A-B-B-A) | dropped draws 42k/154k (off) vs 12k/45k (on): ~-71 %; wait p50 1.5-5 s -> 0.4-1.7 s |
| Live switches #1802, #1728 | neutral |
| `texback_same` (#1714 port) | causes white/black flashes: keep off |
| `attr_skip` (skip copy-back of write-combine memory) | -3.4 ms, but the title reads and writes those blocks: unsafe, off |
| `tabled_frames` 60, `upload_pool` 0 (live) | no change in leaf flicker |

## Known issues

- Leaf flicker in Series S mode on the FidelityFX path (see above;
  `VICTORY_RENDERER_TEMPORAL=1` avoids it in the tested scene). Power-line
  flicker is not explained yet.
- Ground flicker with `VICTORY_WATCH_LARGE_XMEM=1` (hence off by default).
- Rectangles in the sky (stuck cloud tiles).
- Far trees fade with a wrong tint.
- PCs with 16 GB of RAM can run out of shared GPU memory; a fix is in progress.
- Behaviour is judged on one machine; expect rough edges elsewhere.

## Requirements and tested hardware

Windows 10/11 x64, an AVX2 CPU, a Direct3D 12 GPU with shader model 6.6 and
mesh shaders, the pinned Rust toolchain (`rust-toolchain.toml`) and the MSVC
build tools with a Windows SDK.

Tested on: RTX 5080 16 GB, Ryzen 9 9950X3D, Series S mode. Other hardware is
untested.

## Build

```powershell
cargo build --release -p victory --features diagnostics
```

## Run

Point the launcher at your own dump (`VICTORY_GAME_DIR`, or `CF_GAME_DIR` for
the scripts in `scripts/coolfox-play`). The ready-made launchers are in
[`play-coolfox/`](play-coolfox): put the built `victory.exe` next to them and
the title in `game\` beside that folder, or set `VICTORY_GAME_DIR`. Start with
`Play-mangrove.cmd s`; `-16gb`, `-sweep` (8 GB cards), `-fg` (frame
generation; run `Get-DLSS.cmd` once) and `-rt` (ray tracing) are variants.
`Warm-mangrove.cmd all` builds the shader cache once. scripts/coolfox-play
holds the base launcher and test rig ([README](scripts/coolfox-play/README.md)). Nothing from the game is
ever committed ([docs/asset-policy.md](docs/asset-policy.md)).

## Reporting problems

Run `play-coolfox\Report-Log.cmd` after a session.
It writes a short `victory-report.txt` from the newest run's log (hardware
names, frame times, memory lines; no personal data) to attach to an issue.

## Credits

See [CREDITS.md](CREDITS.md).

## License

GPL-3.0. See [LICENSE](LICENSE). The source of every release is this repository
at the tagged commit.
