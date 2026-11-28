# coolfox-play: launchers and test rig

This is the branch `rtx5080/coolfox-play`: codec-d/cool_fox f4b48ad7 with our fixes. It is tested on an RTX 5080 (16 GB) and a Ryzen 9 9950X3D with 32 GB RAM, Series S mode.

## What works and what is still open (as of b56a3918)

**Fixed:**
- **Black sun and black glint specks.** Legacy multiply and multiply-add now behave as on RDNA2: fused, with subnormal inputs flushed, and the zero test treats subnormals as zero.
- **Staircase face shadows.** Typed buffer UAVs of 32-bit integer formats are now bit-exact. `VICTORY_TYPED_BIT_EXACT`: unset or `uav` for UAVs only (the default), `srv`, `1`, or `0`. Turning it on for shader views made skin look sweaty.
- **Water.** The tester's list (fever308 ac521d14 / FX #1248) runs 5 water programs in the wave-wide form; 5dc3b259 and 6f225b64 must NOT be on it (black rectangles around the boat). Set by `VICTORY_WAVE_WIDE_ONLY` in the launchers, not a code default. Water copy-back fixes FX #1152/#1170/#1331 are in the code.
- **Speed.** The launcher runs uncapped (60 fps, game clock patched to match) with the perf switches of run NX1 on (23.7 fps heavy vs 20.0); third argument `30` caps it.

**Open:**
- **Intermittent "bad state":** some runs with identical settings get calm mirror water, a cloudless sky and shiny skin.
- Rainbow tiles on clothes. The candidate fix is FX PR #1156.
- Distant trees tinted magenta while they load.
- Blue rectangles in the sky.
- Over-bright lens reflections.

## Use

1. Build the game: `cargo build --release -p victory`. The test rig's frame captures need `--features diagnostics`.
2. Set `CF_GAME_DIR` to your own game folder (the one with `game_scarlett_master.exe`). Optional:
   - `CF_EXE`: path to victory.exe (default: `target\release\victory.exe`);
   - `CF_WORK`: where runs, caches and saves go (default: the folder that holds this repository).
3. Run `Shaders-cfplay.cmd` once per build. It translates every shader into `%CF_WORK%\bvh-runs\cache-coolfox`.
4. Run `Play-cfplay.cmd s` to play in Series S mode; use `x` for Series X.
   - The launcher sets cool_fox's settings plus `FETCH_CHECK=1`, `REFLECTION=miss` and the water `WAVE_WIDE_ONLY`.
   - Saves go to `%CF_WORK%\bvh-runs\data-9376`.

## Unattended test rig

`Run-cf-auto.cmd <name>` runs the game with the same settings. It copies a save from `%CF_WORK%\bvh-runs\saves-preboat` into a scratch data folder; put your own save from just before "Gone Fishing" there. It also presses scripted keys, captures frames and logs to `%CF_WORK%\bvh-runs\<time>-cfauto-<name>`.

`Flip-run.ps1` wraps it. It stops the run at a frame and takes a list of env overrides:

```
.\Flip-run.ps1 -Name test1 -Exe <diagnostics victory.exe> -StopAt 9000 -Sets @('VICTORY_TEXTURE_STAGE_MB=768')
```

Frames are captured every 50 from 2000 to 10000, plus back-to-back pairs in the water shots. `-Frames` overrides that list.

Useful diagnostics switches (diagnostics builds only):
- `VICTORY_DUMP_TARGETS=1` dumps every render target of the captured frames. It also writes `frame-N-nonfinite.txt` with NaN/Inf counts and `frame-N-ops.txt` with every pass in record order.
- `VICTORY_SKIP_PIPELINES=<hash,...>` skips passes.
- `VICTORY_NAN_TRACE=<program name>` paints the instruction of the first NaN into the colour output (works in release too).

## Rules

- GPL-3.0 only. Never copy XCL code (GPL-2.0-only).
- No game data in commits.
- Don't compile while a game process runs.
- Repeat a run before trusting a verdict: the bad state above makes single runs misleading.
