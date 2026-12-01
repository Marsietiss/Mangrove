<p align="center">
  <img src="docs/art/banner.svg" width="100%" alt="Mangrove banner: dusk over mangroves in still water, drawn by our own code">
</p>

# <img src="docs/art/icon.svg" width="40" height="40" alt=""> Mangrove

*Many contributors' work, rooted together.*

Mangrove is a performance-focused fork of
[VIctory](https://github.com/Marvisak/VIctory) (upstream, by Marvisak and
contributors): a research and preservation emulator project, a compatibility
layer that runs a console title natively on Windows. It tracks the NVIDIA line,
[trustno1-coder/VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA),
and carries ports from many other forks ([CREDITS.md](CREDITS.md)). Speed
and picture results here are from our own runs on one PC unless marked as a
tester's. **It ships no game files:** you need your own legally obtained copy.
Mangrove is an independent project; its name and artwork use no third-party
trademarks or logos.

## Status (2026-12-01)

| Release | State |
|---|---|
| **Use** | [0.4.5-dev.2](https://github.com/Marsietiss/Mangrove/releases/tag/v0.4.5-dev.2), a pre-release: safe default, repeat-launch face fix, launcher window |
| **Do not use** | 0.4.5-dev.1: marked broken on its release page (with its defaults, faces get a dark mask and spikes) |
| **Experimental** | [0.4.5-exp](https://github.com/Marsietiss/Mangrove/releases/tag/v0.4.5-exp): 0.4.5-dev.2 plus a new F8 menu and one speed option, off by default, that breaks the picture and the console's memory rules in known ways (its release page) |
| **`main`** | 0.1.0 code plus this page. Every release is built from its tag. |
| **Tested on** | one PC: RTX 5080 16 GB, Ryzen 9 9950X3D, 32 GB RAM, Series S mode, 1080p output. Other PCs: testers' logs only |

**What works and what does not**

| Area | State |
|---|---|
| Faces and people at the safe default (32 lists in the air, everything the card writes copied back) | no stretched faces or people in our cold and warm starts |
| Dark patch over faces and blocky shadows from the second launch on | fixed in 0.4.5-dev.2: samplers are made in a fixed order before the frame generation plugin gets the device (after lxcky77's canonical seed); seen fixed cold, then warm |
| Freezes of several seconds | **open**: 4 to 7 s freezes measured in free roam on 2026-12-01 in test builds with the speed option on and under 1.5 GB of RAM free (cause being looked for). 0.4.0-dev.1 had one 2 s pause in a 26-minute run |
| Upscaling, frame generation | NVIDIA's upscaler after `Get-DLSS.cmd`; frame generation built in, off by default |
| F8 mod menu, native 1:1 mouse aiming, seat-based vehicle controls | in every release |
| Fast copy (`fastcopy`, 0.4.5 line) | **picture broken**: stretches faces and people, cold or warm; opt-in only |
| Launcher window | from 0.4.5-dev.2; that build was clicked through live once on one PC (start, console modes, ray-traced lighting); otherwise checked with snapshots and tests |
| PCs with 16 GB of RAM | a tester's PC ran out of memory at world entry (0.4.5-dev.1, 16 GB launcher) |
| 8 GB cards | a tester's RTX 4060 8 GB: about 5 fps (192 ms a frame) on 0.4.0-dev.1, held up by the card |

**Open picture bugs**

| Bug | Seen with, or since |
|---|---|
| Surfaces flash white for a moment, then come back (ground, a streak in a shadow); cause not known | the safe default too |
| Trees and their shadows vanish for one to three frames, then come back; once the whole picture went dark for a frame; cause not known | seen in 0.4.5-exp with its option off, and in later test builds with it on |
| Under water: black blocks in 16-pixel steps | test builds, 2026-12-01 |
| Heads missing or speckled in a crowded indoor scene: their textures never arrive | fast copy on. At the safe default the heads were there in one warm run of the 0.4.5-dev.2 build (recording, 2026-11-30); one run is not a fix |
| People and cars stretch with more than 32 lists in the air | fast copy off (why the default is 32) |
| Ground and objects missing for a few seconds, above all on a first start | since 0.3.0-dev.1 |
| Blocks of light and dark shading on and around characters; stair-step edges underwater | since 0.3.0-dev.1 |
| Hair colour can be wrong; haze in some interiors; one car model's rear hatch is not drawn | since 0.4.0-dev.1 |
| Ground flicker | only with `VICTORY_WATCH_LARGE_XMEM=1` (off by default) |

Also open: a first start waits long at world entry while pipelines are made,
and some textures take seconds to refresh after loading.

**Frame times** (RTX 5080 16 GB, Ryzen 9 9950X3D, Series S mode, 1080p output;
median ms a frame)

| Settings | ms a frame | fps | Spot | Build, date, how |
|---|---|---|---|---|
| 32 lists, everything copied back: **the safe default** | 40.1 | ~25 | shop front | 0.4.5 development build, 2026-11-30, run 154708, phases in one launch |
| 32 lists, copy-back by memory class | 33.6 | ~30 | shop front | same launch |
| 256 lists, everything copied back (people stretch) | 34.8 | ~29 | shop front, ~5,200 draws | 0.4.5 development build (lean), 2026-11-30, A-B-A-B x4 in one launch at matched draws |
| 256 lists, copy-back by memory class: **`fastcopy`** | 29.7 | ~34 | shop front, ~5,200 draws | same launch: 5.2 ms faster, 95 % range 3.9-6.3 ms |
| 0.4.0-dev.1 default (32 lists, everything copied back) | 46.2-46.9 | ~21 | heavy spot, ~7,000 draws | 0.4.0-dev.1 release notes (released 2026-11-30) |

Rows from different launches differ in draws and spot: compare within a launch.

## Quick start

**With the scripts** (every release):

1. Download the zip from the [0.4.5-dev.2 release](https://github.com/Marsietiss/Mangrove/releases/tag/v0.4.5-dev.2)
   and unpack it to a folder you can write to (for example Documents).
2. Put your own copy of the title in `game\` beside `play-coolfox\`, or set
   `VICTORY_GAME_DIR` to its folder.
3. Once, for NVIDIA's upscaler: `play-coolfox\Get-DLSS.cmd` (it downloads
   NVIDIA's files; none ship here).
4. Start `play-coolfox\Play-mangrove.cmd`. Saves, caches and logs go to
   `bvh-runs\` beside `play-coolfox\`. The first start makes every pipeline
   and waits long at world entry.

| Launcher | For |
|---|---|
| `Play-mangrove.cmd` | the default |
| `Play-mangrove-16gb.cmd` | PCs with 16 GB of RAM (on 0.4.5-dev.1 it did not keep the tester's PC above from running out) |
| `Play-mangrove-sweep.cmd` | 8 GB cards (untested on one) |
| `Play-mangrove-fg.cmd` | frame generation on from the start |
| `Play-mangrove-rt.cmd` | ray-traced lighting |
| `Warm-mangrove.cmd all` | builds the shader cache once, with the switches of `Play-mangrove.cmd` |
| `Report-Log.cmd` | after a session: the report to attach to an issue |

Words after the launcher name: 1st `s` (default) or `x` (console mode), 2nd
`rt`, 3rd `30` (cap at 30 fps), 4th `auto` (scripted menu keys); `fg` anywhere.
Example: `Play-mangrove.cmd s rt 30`.

**With the launcher window** (from 0.4.5-dev.2):
`Mangrove.exe` in the unpacked release folder. It finds the title (`game\`
beside `play-coolfox\`, or a folder you pick), reads this PC's card, RAM and
CPU, picks a hardware preset, and shows the launcher line and every setting it
will apply before PLAY (or Enter) starts the game hidden. Choices: console
mode, frame generation, ray-traced lighting, fast copy, frame rate cap, and
the preset (16 GB card is the tested one; 8 GB card and 16 GB RAM are marked
untested). Your own settings go in `my-settings.txt` (Edit settings).

**From source**: `main` holds 0.1.0 code, so build a release tag. Windows
10/11 x64, an AVX2 CPU, a Direct3D 12 GPU with shader model 6.6 and mesh
shaders, the pinned Rust toolchain (`rust-toolchain.toml`) and the MSVC build
tools with a Windows SDK.

```powershell
git clone https://github.com/Marsietiss/Mangrove
cd Mangrove
git checkout v0.4.5-dev.2
cargo build --locked --release -p victory
```

Release zips are built this way (lean); `--features diagnostics` adds frame
capture and timing lines at about 2 ms a frame. Run the exe from a release's
`play-coolfox\` folder: the zip carries small hash and key lists (no game data)
that this repository does not.

## Settings that matter

| Setting | Default | What it does | Known fault |
|---|---|---|---|
| Safe pair: 32 lists in the air, everything the card writes copied back | on (0.4.0-dev.1, 0.4.5-dev.2) | correct faces | slower: 5-6.5 ms a frame more than copy-back by memory class at the same number of lists (table above) |
| `fastcopy` (0.4.5 line; "Fast copy" in the window) | off since 0.4.5-dev.2 | 256 lists in the air and copy-back by memory class | stretches faces and people, cold or warm; switching it off in the F8 menu does not heal the running game. Not how the console works: the game can see older bytes. The 16 GB launcher keeps 32 lists |
| `fast` (0.4.0-dev.1) | off | 256 lists in the air: about 20 % faster per draw | people and cars can briefly stretch into long spikes, rarely |
| `rt` (ray-traced lighting) | off | ray-traced lighting; always with the safe pair | upstream testers saw it blink with copy-back by memory class, hence the safe pair |
| `fg`, or F8, Graphics, Frame generation | off | generated frames between rendered ones (needs `Get-DLSS.cmd`) | input still answers at the real frame rate, with about one more real frame of latency |
| Activity status | on | shows the title's name and play time in a desktop chat app, to people who can see your activity | how to turn it off: the comment at the top of `Play-mangrove.cmd` |

## How we measure

| Rule | Why |
|---|---|
| Own runs on one PC; numbers from other forks or testers are marked as theirs until we repeat them | speed depends on the card, CPU and memory |
| Fixed spot, fixed time of day, gameplay camera held | the idle camera pans and swings draws by about 1,000 |
| Median ms a frame at matched draw counts, never a single fps reading | 1,000 draws cost about 1-1.5 ms a frame |
| Live switches: A-B-A-B phases in one launch, with a 95 % range and a noise floor; launch-only switches: off, on, off, on relaunches | draws differ between launches (5,400-6,800 at one spot), so single launches are not compared |
| A gain that breaks the picture does not become a default | copy-back by memory class is 5.2 ms faster but stretches faces, so it is opt-in |

Details: [docs/HOW-WE-MEASURE.md](docs/HOW-WE-MEASURE.md).

## Roadmap

- Picture at the safe default: the white flashes; more runs of the indoor scene before the missing heads are called gone.
- Smaller PCs, from testers' logs: memory on 16 GB of RAM, speed on 8 GB cards.
- Research: land the card's writes in the title's memory in place instead of copying them back. Card tests only so far (our RTX 5080; testers have run some on other cards); in no release, no dates.

## Reporting a bug

What to run, what to attach and where to post it: [TESTING.md](TESTING.md). Results that worked are as welcome as ones that did not.

1. After the session, run `play-coolfox\Report-Log.cmd`. It writes
   `victory-report.txt` beside the newest run's `victory.log` in `bvh-runs\`
   and copies it to your Desktop. It holds no personal data except your
   hardware names.
2. [Open an issue](https://github.com/Marsietiss/Mangrove/issues) and attach
   `victory-report.txt` (and `victory.log` from the same folder if asked).
3. Say which release and launcher words you used (for example `s rt` or
   `fastcopy`), whether it was the first start after unpacking, where in the
   game you were, and what you saw.

## More

- [docs/README.md](docs/README.md): index of the docs.
- [Release notes](https://github.com/Marsietiss/Mangrove/releases): what changed in each release.
- Nothing from the game is ever committed: [docs/asset-policy.md](docs/asset-policy.md).

## Credits

Mangrove is built on upstream VIctory and the NVIDIA line, with ports from many
forks and testers. Who did what: [CREDITS.md](CREDITS.md).

## Licence

GPL-3.0, see [LICENSE](LICENSE). The source of every release is this repository
at the tagged commit. From 0.4.5-dev.2, release zips also carry a newer
Direct3D 12 runtime beside the exe under its own licence
(`LICENSE-D3D12Core.txt`); it is not covered by the GPL and is never in this
repository.
