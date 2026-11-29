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
  switches (also reachable from a local control port for scripts).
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

## Known issues

- The two main launchers leave out one shadow pass, as an unproven workaround
  for blocks around characters. Some shadows can be missing or wrong, and
  stair-step shadow edges can come back. See [CHANGES.md](CHANGES.md) to undo it.
- On a first start, objects can be missing for a while as pipelines are made.
- Ground flicker with `VICTORY_WATCH_LARGE_XMEM=1` (hence off by default).
- Rectangles in the sky (stuck cloud tiles).
- Far trees fade with a wrong tint.
- PCs with 16 GB of RAM can run out of shared GPU memory. Use
  `Play-mangrove-16gb.cmd` (not tried on a 16 GB PC yet).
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
The early list and first-use order (`early-seed-0.2.0.bin`,
`first-use-0.2.0.txt`) are in the release ZIP, not in this repository.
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
