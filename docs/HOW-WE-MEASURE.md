# How we measure (VIctory RTX 5080 line)

Machine: Ryzen 9 9950X3D, RTX 5080 16 GB, Series S mode (`s` launch argument), 1080p window. The game is CPU-bound, so the verdict is **ms per frame and CPU prep ms at matched draws**, never fps from a single screenshot.

## The fixed spot
- Teleport to **(-2111.68, -5490.27, 5.36), heading 0**, `hold_frames` 120 (control port `teleport`, or MCP `teleport`).
- Set **time of day to 12** (`set_switch time_of_day 12` / MCP `set_time`) right before sampling, every run: pedestrians and traffic change with the clock, and so do the draws.
- Wait ~20-30 s after the teleport for streaming to settle.
- A light scene for "max fps" checks: the garage at **(-74.0, 3598.1, 3.8)** (~1.3k draws).

## Stop the idle cinematic camera
- After ~30 s without camera input the game switches to an idle cinematic camera that pans around; draws then swing by ~1,000 and hide gains under ~3 ms. **Re-teleporting does not stop it.**
- Fix: `victory-coolfox\victory.toml` binds **J = right stick left, L = right stick right** (unused keys). Before **every** sample the sampler taps J then L (60 ms each) and waits 2.5 s, so the camera is always the fresh behind-player view.

## Sampling
- Script: `scratchpad\sample3.py <label> <n>` (n = 10-14). Per sample: tap J, tap L, wait 2.5 s, read `get_stats` over the control port (127.0.0.1:47800).
- Reported: **median ms/frame**, mean, mean draws, median `preparing_ms` (CPU prep), `split_refreshes_ms`, `split_list_steps_ms`.
- Compare **ms and prep per draw** (us/draw) when draw counts differ by more than ~5 %.

## Live A/B (preferred)
- For switches that are live (`crate::perf` / F8 menu / `set_switch`): one session, same spot, flip **ON/OFF in 3 cycles** with 4+ samples per state after an 8 s settle (`scratchpad\ab*.py`). The run's own log can also be split by switch time (`scratchpad\cmp24.py <log> <switch>`), skipping the first per-5 s line after each flip.
- Switches back to the launcher values afterwards.

## Relaunch A/B (launch-only switches)
- Separate launchers `Play-modNN.cmd` / `Play-modNNoff.cmd`: same exe, only the switch line differs. Off first, then on; for a verdict, **two launches of each** (OFF, ON, OFF, ON) with the time reset and nudges. Close the previous game fully before launching (`stop_session force`, check no `victory-mod17-run.exe` is left).
- Noisier than live flips: trust only differences that hold per draw across both pairs.

## Load time
- Time from pressing **Enter at the gray screen** to the first in-world frame line with 4-digit draws and `(0 being made)` (shell loop over `victory.log`). OFF, ON, OFF.

## Counters before code
- Diagnostics builds log per-second lines (`victory_gpu::host` and per-feature targets such as `deferstat`, `land`, `clip`). Before building a change, add a counter that sizes the opportunity on our build (e.g. deferrable copy-back share, host re-reads by caller, read-only clip MB). If the share is small, the change is dropped.
- Diagnostics counters can slow the exe; their frame times are not used for perf verdicts.

## Picture checks (user)
- Anything touching copies, write tracking or stale data needs the user's eyes before a push: stretched people/cars, stale or flickering surfaces, missing faces/panels. RT is judged on **water and sky** (mirror water, missing clouds, white-out = bad), not early frames.

## Recording
- Every run: one row in the run log artifact (build, purpose, spot, ms, fps, draws, verdict, pushed, notes, switches) and one line in `WORKBOARD.md`.
- Verdicts: win (clear per-draw gain, picture OK) / neutral (within noise) / partial / diag / regression / broken / crash. Only wins are pushed as `rtx5080/*`.
