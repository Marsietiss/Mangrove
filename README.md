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

`Play-mangrove.cmd` and `Play-mangrove-16gb.cmd` turn on a Discord activity by
default. It shows the title's name and icon, which belong to their owners, with
"Playing on Mangrove" when hovering over the icon. Mangrove is unofficial and
not affiliated with or endorsed by them. To turn it off, put `0` in
`play-coolfox/discord-app-id.local.txt`.

## What is different from upstream

- **Launchers tuned for an RTX 5080** (Series S mode by default), plus a
  16 GB-RAM launcher.
- **A measured A/B method** ([docs/HOW-WE-MEASURE.md](docs/HOW-WE-MEASURE.md)):
  teleport to a fixed spot, fixed time of day, nudge the idle camera, sample
  many frames, compare median **ms/frame** and **us/draw** (not single fps
  readings). Live switches are flipped ON/OFF in cycles in one session;
  launch-only switches get relaunch pairs. Picture-affecting changes need a
  human look.
- **F8 mod menu**: key rebinding, overlay, presets, teleport spots, live
  switches. A local control port for scripts exists but is off by default; a
  developer turns it on with the line `VICTORY_CONTROL=1` in
  `play-coolfox\my-settings.txt`.
- **Native 1:1 mouse aiming and seat-based vehicle controls** (port of
  trustno1 #1356).
- **Memory and CPU work**: lazy landing with a `keep_ahead` stale-read fix,
  journal batching, a staging limit, a sweep for 8 GB cards, and
  `WATCH_LARGE_XMEM` off by default (it caused ground flicker).

- **Cold-start pipeline work** (0.3.0-dev.1): more workers, a better order, a
  hash-only early list and a short wait at world entry. Fewer draws are dropped
  on a first start, but not none; see [CHANGES.md](CHANGES.md).
- **Shadow and cloud tile lists** made on the card are kept from older title
  bytes (`VICTORY_TILE_LISTS=both`, set by the launchers `Play-mangrove.cmd`
  and `Play-mangrove-16gb.cmd`).
- **0.4.0-dev.1**: fixes for freezes of several seconds, the repeat-launch
  "BAD state" (sampler order), the loading hold (no dropped hole draws after a
  loading screen), cloud tiles and green tree tops; DLSS Super Resolution with
  your own NVIDIA files (`Get-DLSS.cmd`); frame generation built in but off by
  default (F8 menu, or the launcher argument `fg`); an opt-in launcher
  argument `fast` (more GPU work in flight); streaming fixes; a lean
  release build. See [CHANGES.md](CHANGES.md).
- **0.4.5-dev.1** (development pre-release, shipped as is for testing):
  copy-back by memory class on by default (after trustno1-coder #3838; about
  5 ms a frame faster at our test spot, and no stretched people at 256 lists
  in the air there), 256 lists in the air, and the batch switches judged on
  our PC (`written_at`, `wrote_parts`, `fence_narrow`,
  `alias_protect_unlocked`, own CPUs, `table_same`). `copyall` (and `rt`)
  turn copy-back by memory class off with 32 lists in the air (since
  0.4.5-dev.2 that is the default and `fastcopy` turns the fast mode on). See
  the known risks in [CHANGES.md](CHANGES.md).
- **0.4.5-exp2** (experimental pre-release): 0.4.5-exp with a fix for old bytes
  the card could read for one submission while the option below is on (see
  [CHANGES.md](CHANGES.md)).
- **0.4.5-exp** (experimental pre-release): 0.4.5-dev.2 plus one launcher
  window option, **Experimental: skip large copy-back**, off by default (after
  readmet3xt-lab; see [CHANGES.md](CHANGES.md)). It is faster on the test PC but
  can flicker textures and give wrong brightness; it is not the console's
  behaviour. Turn it off if the picture breaks.
- **0.4.5-dev.2** (development pre-release): fixes the dark patch over faces
  and blocky shadows in close-ups from the second launch on. Cause: a pipeline
  library stored by a first launch with the frame generation plugin loaded.
  The samplers are now made in a fixed order before the plugin gets the
  device. The launchers now start with the safe pair, 32 lists in the air and
  everything copied back (correct faces); the faster pair (256 lists, copy-back
  by memory class) stretched faces on every launch in our runs and is opt-in
  with `fastcopy`. Old caches are rebuilt once: the first launch is slow, like a new
  install. Everything else of 0.4.5-dev.1 stays on, `table_same` included.
  New: Microsoft's newer Direct3D 12 runtime in `play-coolfox\D3D12\`, used
  only where Windows' own is older (Windows 11 23H2 and older, Windows 10);
  it brings GPU upload heaps there. Microsoft's licence for it is in
  `LICENSE-D3D12Core.txt`. The bundled `D3D12Core.dll` is Microsoft's, is covered by the terms in `LICENSE-D3D12Core.txt`, and by using this package you accept those terms for that file.
  New: a launcher window, `Mangrove.exe` (release zip, beside
  `play-coolfox\`): console mode, ray-traced lighting, 30 fps cap, frame
  generation and Fast copy (off by default; the experimental-performance
  switch, faster; faces judged good at the shop front), hardware presets in
  `play-coolfox\presets\` ("8 GB card" and
  "16 GB RAM" untested), your own settings lines, and **Warm up first**
  when the chosen lighting has made no pipelines with this cache yet. Also
  new, off by default or counting only: `VICTORY_LATE_WAIT_LISTS` unset
  means 32; `VICTORY_DROP_REASONS=1` prints why draws were dropped; live
  switch `tabled_keep`.

## Known issues

- Copy-back by memory class (opt-in with `fastcopy`, the experimental-performance
  switch, since 0.4.5-dev.2; it was on by default in 0.4.5-dev.1) is not how the
  console works: the game can see older bytes where it reads memory the mode
  leaves out. The earlier "stretches faces and people on every launch" warning
  was stale and is withdrawn: the faces were judged good in the fast config
  (256 lists, copy-back by class) at the shop front, stretch gone (user verdict
  2026-12-03). Still open: a face close-up at 256 was never judged, and
  ray-traced lighting flicker is a separate goal. It is off with `rt`. Broken
  pictures at 1440p and ultrawide were reported upstream on a build with it on
  (cause not known). Without `fastcopy` it is off.
- People and cars stretch with more than 32 lists in the air when copy-back
  by memory class is off; the launchers keep 32 (`rt` forces it).
- With the experimental option on (0.4.5-exp): textures can flicker, brightness
  can be wrong, streaming can hitch with little free RAM, and characters can show
  stair-step edges.
- Trees can flash white for a moment.
- Shadows can show stair-step edges at the start of a scene.
- The first start with ray-traced lighting (`rt`) on a cache filled without
  it makes those pipelines then and stutters for some minutes; the launcher
  window's **Warm up first** makes them beforehand (whether that shortens
  the start was not measured yet).
- In X mode with ray-traced lighting the frame rate is low: about 10 fps on
  a 16 GB high-end card (our RTX 5080).
- One car model's rear hatch is not drawn.
- Some textures can still take seconds to refresh after loading.
- Hair colour can be wrong; haze in some interiors.
- A cold first start waits long at world entry while pipelines are made.
- The ground and objects can be missing for a few seconds, above all on a first
  start. More known issues are listed in CHANGES.md.
- Ground flicker with `VICTORY_WATCH_LARGE_XMEM=1` (hence off by default).
- PCs with 16 GB of RAM can run out of memory. Use `Play-mangrove-16gb.cmd`
  (a tester's 16 GB PC still ran out of memory at world entry with it on
  0.4.5-dev.1; not run by us on 0.4.5-dev.2). Its log now names what fills the
  memory shared with the card (`VICTORY_OTHER_COUNT=1`).
- Behaviour is judged on one machine; expect rough edges elsewhere.

## Requirements and tested hardware

Windows 10/11 x64, an AVX2 CPU, a Direct3D 12 GPU with shader model 6.6 and
mesh shaders, the pinned Rust toolchain (`rust-toolchain.toml`) and the MSVC
build tools with a Windows SDK.

Tested on: RTX 5080 16 GB, Ryzen 9 9950X3D, Series S mode. Other hardware is
untested.

## Build

```powershell
cargo build --locked --release -p victory
```

Release zips are built this way (lean). `--features diagnostics` adds frame
capture and more timing lines, at about 2 ms a frame. The launcher window is
`cargo build --locked --release -p mangrove` (release zips build it with
`RUSTFLAGS=-C target-feature=+crt-static`, so it needs no C++ runtime, and
ship it as `Mangrove.exe`).

## Run

From a release zip: unzip it, put your own copy of the title in `game\`
beside `play-coolfox\` (or choose its folder in the window), and start
`Mangrove.exe`. The `.cmd` launchers below still work by hand.

Point the launcher at your own dump (`VICTORY_GAME_DIR`, or `CF_GAME_DIR` for
the scripts in `scripts/coolfox-play`). The ready-made launchers are in
[`play-coolfox/`](play-coolfox): put the built `victory.exe` next to them and
the title in `game\` beside that folder, or set `VICTORY_GAME_DIR`. Start with
`Play-mangrove.cmd s`; `-16gb`, `-sweep` (8 GB cards), `-fg` (frame
generation on from the start) and `-rt` (ray tracing) are variants. Run
`Get-DLSS.cmd` once for DLSS (it downloads NVIDIA's files; none ship here).
Frame generation is off by default: switch it on in the F8 menu (Graphics,
Frame generation) or pass `fg`.
Since 0.4.5-dev.2 the launchers start with 32 lists in the air and everything
copied back (correct faces). `fastcopy` anywhere in the arguments sets the one
experimental-performance switch (`VICTORY_EXPERIMENTAL_PERF=1`): 256 lists in
the air and copy-back by memory class, faster; faces judged good at the shop
front (the 16 GB launcher keeps 32 lists; `rt` always forces the safe pair).
`copyall` and `fast` are still accepted and change nothing.
The early list, the first-use order and the blocks the title was seen reading
(`early-seed-0.4.5.bin`, `first-use-0.4.5.txt`, `unified-read-blocks.txt`)
are in the release ZIP, not in this repository. One seed and one order serve
both console modes.
`Warm-mangrove.cmd all` builds the shader cache once (with the switches of
`Play-mangrove.cmd`). scripts/coolfox-play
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
