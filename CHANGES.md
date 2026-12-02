# Changes

## 0.4.5-exp4 (since 0.4.5-exp3)

Corrected experimental pre-release. 0.4.5-exp3 was withdrawn because the
launcher's performance presets carried a stale picture warning. This release
fixes that, turns the two confirmed picture fixes on in the exe itself, and
merges the two fast-copy variables into one user-facing switch. **No zero-copy
is in this release** (the 0.4.5-exp3 exclusion is kept, verified absent).

### DEFAULT CHANGES: a bare exe run now differs from 0.4.5-exp3

These are exe defaults, not launcher-only settings, so running `victory.exe`
directly (or through a third-party launcher) now gets both fixes. Every switch
is kept, so each can still be turned off.

- **Freeze fix on** (`VICTORY_MAP_DECOUPLE`, was 0, now **3**). Level 3: a free
  of a whole allocation finds its end before it takes the guards' lock; a batch
  of page-mapping copies takes the views' lock one range at a time; mapping
  calls and kernel writes into title memory take the guards' lock before other
  takers; and a write fault on a guarded block no other view shows changes its
  protection after letting go of the guards' lock, with waits for such an
  opening sleeping after 20 ms. Set `VICTORY_MAP_DECOUPLE=0` for the old path.
- **Flicker fix on** (`VICTORY_LAZY_HOLDBACK`, was 0, now **1**;
  `VICTORY_LAZY_COMPARE_MB`, was unset/off, now **64**). The restored lazy
  hold-back compare leaves the pieces pending since their last compare out of a
  send's hash passes and forces them into this submission's compare, so a
  shader write the CPU's send up would otherwise cover is found rather than
  lost (the tree flicker, judged gone with it on, eye A/B 2026-12-01). It acts
  only with `VICTORY_LAZY_COMPARE_MB` above 0. Set `VICTORY_LAZY_HOLDBACK=0`, or
  `VICTORY_LAZY_COMPARE_MB=0`, for the old path. The 16 GB RAM launcher still
  sets `VICTORY_LAZY_COMPARE_MB=0` (low-RAM shedding), so the fix stays off
  there.

### One experimental-performance switch (`VICTORY_EXPERIMENTAL_PERF`)

- The launcher's `fastcopy` argument now sets **one** switch,
  `VICTORY_EXPERIMENTAL_PERF=1` (off by default). On, it supplies the fast pair
  where the two underlying variables are unset: copy-back by memory class
  (`VICTORY_UNIFIED_BACK`) **1** and **256** lists in the air
  (`VICTORY_LATE_WAIT_LISTS`). Off leaves the safe pair (everything copied
  back, 32 lists).
- The two old variables keep working and are documented as the underlying
  pair: an explicit `VICTORY_UNIFIED_BACK` or `VICTORY_LATE_WAIT_LISTS` (a
  settings file, or `rt`) wins over the switch, so an existing `my-settings.txt`
  is not broken. `rt` turns the switch off and forces the safe pair, even with
  `fastcopy`; the exe also holds copy-back by class at 0 under ray-traced
  lighting. The 16 GB launcher keeps 32 lists explicit even with `fastcopy`.
- The fast pair is the banked copy-back win (**-5.17 ms / -14.8%** at 256 lists,
  batch 11, matched draws). It is not the console's contract: the game may read
  older bytes where it reads memory the mode leaves out.

### Preset and warning corrections

- The stale claim that `fastcopy` is "measured to stretch faces and people on
  every launch" (and that switching it off in the F8 menu does not heal it) is
  **withdrawn**. The judged record: stretch gone with copy-back by class at 256
  lists at the shop front, and the performance config judged good (user verdict
  2026-12-03, run 20261203-003604). Corrected in the four Play/Warm launchers,
  the launcher window's Fast copy text, the README, and the release-defaults
  and drift-guard tests. Still open and stated plainly: a face close-up at 256
  was never judged, and ray-traced lighting flicker is a separate goal.
- The three hardware presets were audited against the launchers and the exe and
  found accurate: `16gb-card.txt` (default, tested) sets nothing and inherits
  the launcher and exe defaults; `16gb-ram.txt` (untested) matches the 16 GB
  launcher (low-RAM shedding, smaller host pools, 32 lists, at most 8 pipeline
  workers, the 8 GB sweep); `8gb-card.txt` (untested) matches the sweep launcher
  and the exe's card-buffer cap (512 MB up to 12 GiB). Their titles and
  tested/untested tags are unchanged. The commented `VICTORY_WINDOWS_BAR_MB`
  line in `16gb-ram.txt` is the pre-existing Resizable BAR option, not zero-copy.

### Deliberately NOT in this release

- **Zero-copy, whole line, and its dependencies**, exactly as 0.4.5-exp3: the
  in-place L0 DMA / direct-send path, the write-watched private substrate
  (`VICTORY_LOW_PRIVATE_WATCH`), ring substitution (`VICTORY_RING_SUB`),
  `placeonion` / `placegarlic` / `placepool`, `HOST_POOLS`, the host-opened
  onion substrate, `VICTORY_LOW_L0_DMA` / `VICTORY_L0_*`, `VICTORY_WC_BAR`,
  `VICTORY_L0_EPOCH_CLASS`, the ring book, `VICTORY_ASK_FLUSH`,
  `VICTORY_GPU_RO_LEAVES`, `VICTORY_PACE_COUNT`, and the xmem
  reservation/placement rewrite (`VICTORY_SECTION_MB` / `VICTORY_MAP_TIME`).
  Verified absent: 0 source hits in `crates/` and `apps/`, and the launchers and
  presets set none of them.

## 0.4.5-exp3 (since 0.4.5-exp2)

Experimental pre-release: 0.4.5-exp2 plus the merged opt-in Series X DLSS Super
Resolution contributor PR, one confirmed picture fix turned on in the launcher,
and the switch declarations. **No zero-copy is in this release** (see below).
With the new options off, every launcher and preset starts as in 0.4.5-exp2.

### New: opt-in DLSS Super Resolution for Series X (merged PR #12, fever308)

- New in the launcher window (`Mangrove.exe`): **Picture -> DLSS Super
  Resolution**, saved separately for Series X (off by default) and Series S (on
  by default, the game's own upscaler path). Turning the Series X option on uses
  NVIDIA DLSS Super Resolution in Quality mode, frame generation off, 32 lists
  and full copy-back; turning it off uses the game's own upscaler. The Series X
  path reserves the 6.09 GiB virtual address range before Streamline initializes
  (the RTX 5090 startup failure reported in issue #8). It needs the app-local,
  hash-verified Microsoft DXC runtime and NVIDIA files; see
  `docs/series-x-dlss.md`. The renderer uses the game's selected motion field,
  validates the frame inputs, and keeps the original path for ineligible frames.
  No game assets, SDK binaries, saves or captures are included.
- Contributor verification (their rig, not ours): standard-build RTX 4090 Series
  X 2560x1440 -> 3840x2160, frame generation off, ten sampled frames matched the
  presentation trace; 70 launcher tests, 25 focused GPU tests, and the GPU crate
  serial suite (1139 passed) reported passed; hosted CI passed on the PR head.
  We re-ran the launcher and GPU tests here (counts in the release notes).

### New: the tree-flicker fix is on in the main launcher (`VICTORY_LAZY_HOLDBACK=1`)

- The send-overlap refactor had dropped the lazy hold-back compare by accident.
  With a card copy of 64 MB or more, the CPU's send up then overwrote a shader
  write before the compare saw it, seen as trees flickering for one frame. The
  restored check leaves the pieces pending since their last compare out of the
  send's hash passes and forces them into this submission's compare. Eye A/B on
  our rig (2026-12-01): flickering gone with it on. The exe's own default stays
  0; the main launcher sets it (it needs `VICTORY_LAZY_COMPARE_MB=64`, already
  set above it). A must-fail test pins the launcher line.

### Carried confirmed wins (already in 0.4.5-exp2, unchanged)

These are the banked, measured improvements this line carries. Numbers are our
rig (RTX 5080, Series S, 1080p, shop front, matched draws) unless noted.

- **Copy-back by memory class** (`VICTORY_UNIFIED_BACK=1` +
  `VICTORY_UNIFIED_KEEP_STORES=0`, batch 11): 34.82 -> 29.65 ms a frame,
  **-5.17 ms (-14.8%)**, CI [-6.33, -3.92], ABAB x4 at matched draws (judged
  2026-11-30 16:36). Default on. Contract caveat: only GPU-read-only memory may
  skip copy-back; this is the upstream #3838 rule, off under ray-traced lighting.
- **256 command lists in the air** (dev.1 default) and **table reuse**
  (`VICTORY_TABLE_SAME=1`, dev.2): banked submit-side levers.
- **Run-based page mapping + in-place reuse** (`VICTORY_PAGE_MAP_COALESCE`,
  default on): the MAP_CHEAP / MAP_RUNS / UNMAP_LATER core, already on.
- **Root views + per-list table memo**, and the **Series S render-target reserve
  (1536 MB)**: banked (below the donor 1792 MB target).
- **Land on helper** (`VICTORY_LAND_ON_HELPER`): prep -2.8 ms, **-7.5 ms a frame**
  (18.6 -> 21.6 fps), every pair (judged 2026-11-2x 18:22).
- **Series S temporal anti-aliasing** (`VICTORY_RENDERER_TEMPORAL=1`): about
  **-4 ms**, no leaf flicker.
- **Water fix** (`VICTORY_WAVE_PAIRS_ONLY=tester`): user eye "good" twice (paired
  tester form, 2026-12-01).
- **Re-plan fix** (`VICTORY_REPLAN_ASK/TAKE`, under the skip-large-copy-back
  option): stale bytes 60/85 -> 0/97 log lines (256 lists), 82/85 -> 0/96 (full
  copy-back); cost within noise with the option, about 1 ms with full copy-back.
- Guards' lock split (`guard_lock_split`), `send_free_first`, `settle_unlocked`,
  `texback_same`, `title_raise`, the F8 mod menu (user "menu passes"), and the
  off-by-default `skip_unread_twins` / `desc_mirror_cap` / thin peephole stage 0.

### Deliberately NOT in this release

- **Zero-copy, whole line.** The in-place L0 DMA / direct-send path, the
  write-watched private substrate (`VICTORY_LOW_PRIVATE_WATCH`), ring
  substitution (`VICTORY_RING_SUB`), `placeonion` / `placegarlic` / `placepool`,
  `HOST_POOLS`, the host-opened onion substrate, `VICTORY_LOW_L0_DMA` /
  `VICTORY_L0_*`, `VICTORY_WC_BAR`, `VICTORY_L0_EPOCH_CLASS` and the ring book.
  None is present or enabled. Measured cost of excluding it: the verified
  zero-copy ready config (run 095849, road spot) was 22.5 fps / 44.5 ms at 10518
  draws (4.23 us/draw) vs the `UNIFIED_BACK=0` baseline 20.3 fps / 49 ms at 9150
  draws (5.36 us/draw), copy-back 7.7 -> 3.0 ms. That whole-stack gain is NOT
  carried here; it is entangled with the substrate and was measured at the road
  spot, not the shop bar, and its correctness (PB-23 flight snapshot) is open.
- **Zero-copy dependencies.** Coalesced asking (`VICTORY_ASK_FLUSH`, banked only
  with placement, ~1-2 ms placement+asking stack), `VICTORY_GPU_RO_LEAVES` (the
  trim's lost-write fix; net ~0 once PB-23 needs a snapshot), `VICTORY_PACE_COUNT`
  (a PB-23 pacing diagnostic), the ring-book ARMING-exclusion / any-fault-marks
  fixes, and the title-wins merge (never intervened in game; the general merge
  lives in the substrate landing). Excluded with the zero-copy line.
- **The xmem reservation/placement rewrite.** `VICTORY_SECTION_MB` (2 MiB
  sections) / `VICTORY_MAP_TIME` and the lobomfz-style placement rewrite. The
  freeze fix is not confirmed (the in-world stalls were not reproduced fixed),
  and this release is the state before that rewrite.
- **Unconfirmed here.** The foxhound #413 port stack (fox-freeze / fox-copyup /
  fox-prelude / beside): the donor reports +48-59% fps, but our paired off/on A/B
  was stopped before a baseline (no gain claim on our rig); beside's frame gain
  is unsettled. The descriptor pack/prune lever (design only, unmeasured). These
  are not confirmed wins on our rig, so they are not carried.

## 0.4.5-exp2 (since 0.4.5-exp)

Experimental pre-release: 0.4.5-exp plus a fix that the option **Experimental:
skip large copy-back** now sets. With the option off, nothing changes.

- **Old bytes on the card for one submission, fixed under the option.** When a
  refresh plan was dropped and made again, the title's newer writes were not
  asked for again, so the card could read old bytes for one submission. The
  option now also sets `VICTORY_REPLAN_ASK=1` and `VICTORY_REPLAN_TAKE=1` (both
  off otherwise, both live switches). Counted at one spot, one launch each, with
  256 lists in the air: such bytes in 60 of 85 log lines without the fix (with
  the option's settings) and in 0 of 97 with it; with full copy-back 82 of 85
  and 0 of 96. The cost was within noise with the option's settings and about
  1 ms with full copy-back. Whether the picture changes was not judged.
- `VICTORY_REPLAN_COUNT=1` counts them (diagnostics, off).
- The option still breaks the console's memory rules (see 0.4.5-exp): this
  fixes one fault of it, not the others.

## 0.4.5-exp (since 0.4.5-dev.2)

Experimental pre-release: 0.4.5-dev.2 plus a new F8 menu and one option that is
**off by default**. With the option off, every launcher, preset and setting
starts as in 0.4.5-dev.2, apart from the menu.

- New F8 menu, drawn inside the picture: its window never takes the foreground
  from the title. While the menu is open (F8) the title gets no keyboard, pad or
  mouse input, as on a console that lost focus; closed, or with only the plate
  (F6 shows or hides it), the title's input is untouched. It has categories and a
  search, remembers favourites, and shows the build number, frame rate and
  memory numbers on a small plate. It does nothing until you open it with F8.
- The local control port (127.0.0.1:47800, for scripts) is now off by default in
  the four public launchers (`VICTORY_CONTROL=0`); 0.4.5-dev.2 had it on. A
  developer turns it on with the line `VICTORY_CONTROL=1` in
  `play-coolfox\my-settings.txt`. When on, it closes a client whose first byte
  is not `{`, so a web page or an HTTP request cannot send it a command.
  Teleport, cash and the menu keep working without it.

- New in the launcher window (`Mangrove.exe`): **Experimental: skip large
  copy-back**, off by default and remembered, for console modes S and X. On, it
  adds exactly four settings to the launch: `VICTORY_LATE_WAIT_LISTS=256`,
  `VICTORY_WC_NO_BACK=2`, `VICTORY_WC_NO_BACK_MIN_KB=256` and
  `VICTORY_UNIFIED_BACK=0`; a line of the same name in a preset or in
  my-settings.txt is replaced, and the window's settings list says so. Off, it
  adds nothing. It is greyed out and not applied while ray-traced lighting or
  Fast copy is on, and on a PC with 16 GB of RAM or less or with the 16 GB RAM
  launcher chosen (the window says why), and it never changes a preset file. The
  check needs the launcher window: a `.cmd` started by hand applies only what its
  settings file says, and a PC whose RAM cannot be read is not refused. It is faster on the test
  PC, but textures can flicker and brightness can be wrong; it is not how the
  console behaves. If the picture breaks, turn it off; to report a problem, send
  the log (`Report-Log.cmd`). The `.cmd` launchers started by hand do not set the option.
  Measured on one PC (RTX 5080, Ryzen 9 9950X3D, Series S mode, 1080p, shop front, frame generation off): two
  launches of each, same build and save, about 44 ms a frame with it off (22-23 fps) and about 32 ms with it on
  (about 30 fps); the draw counts varied (5,500 to 6,200 a frame), and two launches of the same kind differed
  by up to 2.6 ms, most of it from the draw count. It also sends 256
  command lists instead of 32, which is part of that. Other PCs may differ.
- **`VICTORY_DESC_MIRROR_CAP=1`** (launch only, off by default): the heap-record sync
  (`sync_heaps`) asks the write watch about the slots that have host counterparts only
  (`min(title count, host count) * step`), not the title's whole heap. On a capped view heap
  (1,000,000 views) the title's 1,245,184 slots are 38 MiB; the host mirrors 541,247 of them
  with the default dynamic slots (16.5 MiB; 30.5 MiB only with few dynamic slots). The pages past
  that stay unseen in the heap's tracker, so a later, longer ask finds a write made there:
  nothing is lost (test `a_capped_poll_keeps_the_writes_past_the_cap_for_a_longer_one`, with a
  control that fails if the range were used up). The heap line says how many MiB were asked
  about. After POMXARK (discussion #3556, patch 4a-adjacent poll cap). Untested in a game run.
- **`VICTORY_SKIP_UNREAD_TWINS=1`** (launch only, off by default): a view made for a list
  (`make_listed`) no longer gets its raw twin where nothing reads one: the translator has no raw
  views (`raw_views() == 0`: the 1,000,000-view heap, raw_twins=false) and the heap has no twin
  slot. About 12,000-18,500 buffer views and their null twins a frame on NVIDIA. A host that
  gains raw views turns it off at once, and a cached entry made without its twin is made again
  when a heap with twins asks. The frame line says how many were skipped. Not a title-visible
  change (no console rule reads a host twin). After trustno1-coder/VIctory-NVIDIA #3807
  (Robotniq) and #3833 (andrewpozdnakov7-jpg), and POMXARK's patch 4a. Untested in a game run.
- **`VICTORY_WC_NO_BACK=2`** (launch only; `0` and `1` unchanged, off by default):
  upstream's rule for what shaders write into big write-combined buffers. Every
  copy in the card's memory that lies whole in write-combined title memory and is at
  least `VICTORY_WC_NO_BACK_MIN_KB` (1024) long is not copied back, whatever else it
  is (windows, views, shared and unwatched copies included). The launcher window
  refuses the option with ray-traced lighting; a hand-written line is not checked. Breaks the console contract (the CPU may read write-combined
  memory): a speed option for judging by eye, not a fix. The frame line counts what
  our own rule would have refused. After readmet3xt-lab (trustno1-coder/
  VIctory-NVIDIA 50c15a145, 2f81d0c85). By eye on one PC in a few short, unpaired runs: people no longer stretch at 256 lists, textures flicker. The option
  above sets it; by hand it stays launch-only.
- The version name is 0.4.5-exp. The pipeline cache folder keeps its name
  (`bvh-runs\cache-0.4.5`), so a cache filled by 0.4.5-dev.2 is still used.

### Known issues of 0.4.5-exp

- With the option on, textures can flicker and brightness can be wrong.
- Streaming can hitch, above all with little free RAM.
- Characters can show stair-step edges.
- In the swamp opening that belongs to Jason, Lucia can stand there for a moment: a mistimed scene
  switch. It is older than this release; it shows now that Lucia's model is drawn.
- Fast copy still stretches faces and people (the option is refused while Fast
  copy is on).
- Untested: the option on the 8 GB card launcher, and in X mode; frame generation
  with the new menu, and frame generation with the option.
- Turn off NVIDIA Smooth Motion (NVIDIA App) before reporting one-frame glitches:
  it draws in-between pictures that can smear the picture and the menu.
- The known issues of 0.4.5-dev.2 below still apply.

## 0.4.5-dev.2 (since 0.4.5-dev.1)

Development pre-release, a fix of 0.4.5-dev.1. Numbers are from our own runs on
one PC (RTX 5080 16 GB, Series S mode, 1080p output): treat them as rough.

### Start it: the launcher window, Mangrove.exe

- New: `Mangrove.exe` at the top of the release folder, beside
  `play-coolfox\`. Unzip, put your own copy of the title in `game\` beside
  `play-coolfox\` (or choose its folder in the window), and start
  `Mangrove.exe`. It picks the Play launcher and its words (console mode S
  or X, ray-traced lighting, 30 fps cap, frame generation, Fast copy) and
  starts that launcher hidden; the game window opens as before. The `.cmd`
  launchers still work by hand, as in 0.4.5-dev.1. The window needs no
  Visual C++ runtime. It is not signed, so Windows may warn once before it
  starts.
- **Fast copy** (the word `fastcopy`) is off by default. It is faster but
  known to stretch faces and people (see "Changed default: the safe pair"
  below); ray-traced lighting turns it off.
- Hardware presets in `play-coolfox\presets\`: "16 GB card (default)"
  (the launchers' own defaults, as tested on our PC; it sets nothing),
  "8 GB card" and "16 GB RAM" (both untested; each names its launcher and
  a few settings, explained in the file). Automatic picks them from this
  PC's card memory and RAM. The window also sets the helper thread counts
  from this PC's CPU by the launchers' own rule (tested on 32 threads
  only). Your own lines go in `play-coolfox\my-settings.txt` ("Edit
  settings"). At PLAY the window writes the list it shows to
  `bvh-runs\launcher-applied-settings.txt`, and the launcher applies its
  `VICTORY_NAME=value` lines after its own defaults (plain values only;
  other lines are skipped and counted). A launcher started by hand reads no
  such file.
- **Warm up first**: see "Starting in X, or with ray-traced lighting" below.

### Fixed

- **Dark patch over faces and blocky shadows in close-ups, from the second
  launch on.** Cause: the pipeline library stored by a first launch with the
  frame generation plugin loaded (it is loaded whenever frame generation is
  ready, also when it is switched off). The plugin makes objects of its own on
  the graphics device before the title's samplers, so the pipelines stored in
  that launch name the samplers by other numbers than a later launch gives
  them. In our runs every bad launch loaded a library stored with the plugin
  loaded, and every fine one a library stored without it. `table_same` is not
  the cause (the fault showed with it off), so it stays on as in 0.4.5-dev.1.
- The fix: a fixed set of 26 static samplers is made first in every launch,
  before the plugin gets the device (after lxcky77's canonical seed), then the
  cache's list. A pipeline with a static sampler first made after the plugin
  got the device is not stored; the next launch makes that sampler first and
  stores it. Root signatures carry the sampler slot tag by default
  (`VICTORY_SAMPLER_SLOT_TAG=0` turns it off). `VICTORY_SAMPLER_SEED=0` gives
  the order of 0.4.5-dev.1, for comparison only: as the first launch of this
  version it would keep an old, possibly bad library.

### The first launch rebuilds

- Old caches are rebuilt once. The first launch of 0.4.5-dev.2 lets the stored
  pipeline library go and makes every pipeline again, so it starts like a new
  install: longer waits and more missing draws at world entry. Nothing in an
  old cache says whether the plugin was loaded when it was stored, so fine
  caches are rebuilt too. The translated shaders and the early list are kept.
- Known risk of that cold launch: in two of our cold launches at the defaults
  (256 lists in the air, copy-back by memory class) faces in close-ups
  stretched, and stayed so. One cold launch with `copyall` showed clean faces.
  Warm launches at the defaults were fine. Later measurements showed the
  stretch on warm launches too; the defaults are now the safe pair (above).

### Newer Direct3D 12 runtime beside the exe

- The release carries Microsoft's DirectX 12 Agility SDK runtime 1.614.1
  (`play-coolfox\D3D12\D3D12Core.dll`, from the NuGet package
  Microsoft.Direct3D.D3D12, under Microsoft's licence in
  `LICENSE-D3D12Core.txt`, not the project's). Windows uses it only where its
  own runtime is older (Windows 11 23H2 and older, Windows 10); there it brings
  GPU upload heaps, which `VICTORY_WINDOWS_BAR_MB` and `VICTORY_SEND_BAR` need
  (the card must also have Resizable BAR / Smart Access Memory on). Where
  Windows' own is the same or newer (Windows 11 24H2 and later), or the folder
  is missing, nothing changes. The log says which runtime runs:
  `d3d12 runtime core=... core_version=... sdk_asked=... beside=...`.

### Smaller PCs (from testers' logs)

- The launchers take their helper thread counts from the CPU: wide helpers a
  quarter of the logical processors (2 to 8), list translation threads half
  (2 to 8), extra pipeline workers 8 from 24 logical processors, 4 from 12,
  else none. On a 32-thread CPU nothing changes.
- Series S keeps 1,536 MB of the card for its render targets, not the
  Series X figure of 3,072 MB (on an 8 GB card that left textures waiting).
- 16 GB launcher: `VICTORY_OTHER_COUNT=1`, so the log says who holds the
  memory shared with the card.
- After the shared memory ran out, the last trim lets go windows idle for one
  frame also with `VICTORY_LOW_RAM` (it waited four and freed nothing);
  `VICTORY_LOW_RAM_ROOM_FRAMES=4` is the old rule.
- Logs: GPU upload heaps (`yes` / `no`) in every memory line and in the
  out-of-memory report, and the "card memory the CPU maps" line at every
  start; the CPU sides of title buffers' card copies named in the shared
  memory's parts (no longer in "other"); the card-copy cap line in every log,
  and how many copies it turned down; a list that does not close for want of
  memory now says so instead of "invalid command".
- `Report-Log.cmd` prints the Windows build, the Direct3D 12 runtime line, the
  upload heap lines and the card-copy cap.

### Starting in X, or with ray-traced lighting

- One pipeline seed and one first-use order for both console modes:
  `early-seed-0.4.5.bin` and `first-use-0.4.5.txt` (hash-only as before: keys,
  compile times, shader hashes, no shader code) replace the 0.2.0 pair. They
  are made from this version's runs in S and one in X with ray-traced
  lighting. A run in X asks for the same pipelines as runs in S: in our X run,
  2,247 of the 2,281 pipelines first drawn were already named by the 0.2.0
  seed (the new one names all 2,281), and X added 11 pipelines to the cache's
  book. A second pair for X would hold the same keys.
- What made our first start in X slow was ray-traced lighting, not X. Runs
  without `rt` never make the ray-tracing resolve and structure-builder
  programs, so the first start with `rt` on a cache filled without it made
  453 pipelines on the driver (441 of them those), held frames up to 20 s and
  finished them about 3 minutes after the world came up (one run, one PC).
  The new seed carries their compile times, so they are started as slow ones.
- Launcher window: when the chosen lighting has not yet reached the world with
  this cache (read from the run folders in `bvh-runs\`), an amber line under
  the Runs line says its first start makes pipelines and stutters for some
  minutes, with **Warm up first**: it runs `Warm-mangrove.cmd` with the same
  words, which makes every pipeline earlier runs asked for, the ray-tracing
  resolve ones included, without a game window (into the graphics driver's
  own cache; whether that shortens the next start was not measured yet). An
  empty cache has nothing to warm up yet: the line says so, without the
  button.
- `Warm-mangrove.cmd` writes `exit.txt` in its run folder, as the Play
  launchers do.

### Changed default: the safe pair

The launchers start with 32 lists in the air and copy-back by memory class off
(everything the graphics card writes is copied back: correct faces). The fast
pair (256 lists, copy-back by memory class), 0.4.5-dev.1's default, stretched
faces on every launch, cold or warm, in our measurements, and switching it off
live did not heal it. It is now opt-in: `fastcopy` anywhere in the arguments
(the 16 GB launcher keeps 32 lists; `rt` always forces the safe pair).
`copyall` is still accepted and changes nothing.

### What stays on

As 0.4.5-dev.1: `table_same`, `written_at`,
`wrote_parts`, `fence_narrow`, `alias_protect_unlocked`,
`VICTORY_OWN_CPUS=auto`. The known risks and known issues of 0.4.5-dev.1 below
still apply. The cache folder is still `bvh-runs\cache-0.4.5`.

### Also in the code (off by default, or counting only)

- `VICTORY_LATE_WAIT_LISTS` unset now means 32 lists in the air (it meant
  256), so `victory.exe` started without a launcher gets the safe pair too.
- Drops by reason, counting only: every draw, mesh dispatch and dispatch
  the frame line counts as dropped is also counted by kind and reason
  (pipeline not set, left out, refused, still pending after the wait, wrong
  kind, binding failed, and more). `VICTORY_DROP_REASONS=1` (read at
  launch, off by default) prints one line of them after each frame line and
  a few samples. Nothing the title sees changes.
- Live switch `tabled_keep` (off by default): a texture slot that a
  descriptor table read lately and that remapped or streamed memory made
  due is queued for a few frames instead of being left out for good. Not
  judged yet.

### Known issues of 0.4.5-dev.2

- Trees can flash white for a moment.
- Shadows can show stair-step edges at the start of a scene.
- Fast copy (`fastcopy`, opt-in) stretches faces and people, and switching
  it off live in the F8 menu does not heal it. Leave it off unless you are
  measuring speed.
- The first start with ray-traced lighting (`rt`) on a cache filled
  without it makes those pipelines then: it stutters and holds frames for
  some minutes. In the launcher window use **Warm up first** (whether it
  shortens that start was not measured yet).
- In X mode with ray-traced lighting the frame rate is low: about 10 fps on
  a 16 GB high-end card (our RTX 5080).
- The known risks and known issues of 0.4.5-dev.1 below still apply.

## 0.4.5-dev.1 (since 0.4.0-dev.1)

Development pre-release, shipped as is for testing. Every number below is from
our own runs on one PC (RTX 5080 16 GB, Ryzen 9 9950X3D, 32 GB, Series S
mode, 1080p output), one or two sessions each: treat them as rough.

### Run it

As 0.4.0-dev.1: your own copy of the title in `game\` next to
`play-coolfox\` (or `VICTORY_GAME_DIR`), then `play-coolfox\Play-mangrove.cmd`
(`s` / `x`, `rt`, `30`, `auto`, `fg` as before). New: `copyall` anywhere in
the arguments turns copy-back by memory class off and goes back to 32 lists in
the air, as 0.4.0-dev.1 ran (`rt` does the same). `fast` is still accepted but
changes nothing: what it set is the default now. This version keeps its own
cache (`bvh-runs\cache-0.4.5`), so the first start makes every pipeline again
and is slow. `Get-DLSS.cmd` and frame generation are as in 0.4.0-dev.1
(frame generation off by default).

### New defaults

- **Copy-back by memory class, on** (live switch `unified_back`, after x86's
  trustno1-coder/VIctory-NVIDIA PR #3838, ported by hand). What the graphics
  card writes into memory the game reads back rarely (write-combined memory
  in copies of 1 KB or more, and cached non-coherent memory) stays on the
  card instead of being copied back to the game's memory every frame. Memory
  the game was seen reading, smaller copies, memory another of our copies
  holds, and uncached memory are still copied back, and a page the game
  writes goes up whole. Measured at 256 lists in the air, one launch, eight interleaved
  phases at matched draw counts (about 5,200 draws): **34.8 ms a frame off
  against 29.7 ms on, 5.2 ms (14.8%) faster**, 95% range 3.9-6.3 ms. With it
  on we saw no stretched people or cars at 256 lists in the air; in the same
  run they stretched in the phases with it off. See Known risks: this is not
  how the console works.
- **256 lists in the air** (was 32; 0.4.0-dev.1's `fast`). The F8 menu's
  lists row offers 16 and 32 only, never 512; stepping it moves off 256 until
  the next launch. In our measured runs 256 was set after world entry; here it
  is used from the first frame, loading included.
- **Also on by default now**, each judged in one session on the same PC:
  - `written_at`: our own writes of title memory flush only what reads the
    written bytes (after trustno1-coder #3524, Maverick0351a): about 2.5%
    faster per draw.
  - `wrote_parts` and `fence_narrow` (after trustno1-coder #3500, SackDipo;
    0.4.0-dev.1's `fast`).
  - `alias_protect_unlocked`: pages that other views show too change
    protection outside the guards' lock (after ScymicX, trustno1-coder #3760):
    lock waits 15.4 ms down to 5.0 ms a frame, about 5% faster per draw.
  - `VICTORY_OWN_CPUS=auto`: our helper threads run on the processors whose
    last-level cache is not the title's (two-die processors such as the
    9950X3D; nothing changes on one die; after DoubleGhosty/cool_fox #183,
    waldyss): about 5% faster per draw.
  - `table_same`: descriptor table entries a list already brought up to date
    are left as they are (after trustno1-coder 426f5764a, 101Leafy): about
    1.7% faster per draw; its picture was not judged on its own.
- Texture read-backs of the 256x256 tiled layout copy 16-byte chunks with a
  cheaper address walk (`VICTORY_DETILE_FAST`, on; from trustno1-coder #3524,
  Maverick0351a).

### In the code, off (the old path)

`port_guard` (after dyshay's port-guard commit ca21195b, trustno1-coder
#2415), `cheap_prep` (after trustno1-coder #3905 and dyshay fb8b0cc9f7),
`written_epochs` (after trustno1-coder #3756 88a0f30d, ScymicX; #1094
be4e5689, Bazovsky), `bury_aside` (after trustno1-coder #1358, qlfu; #3476,
nyxctura), `sweep_aside` (after trustno1-coder #3951, Colej1921), `prep_split`
and `stretch_route` (measuring only; their lines stay quiet), `submit_split`
(after trustno1-coder #1418, #3103, #3809), `pass_frame`, `frame_throttle`,
`range_memo` (after trustno1-coder #3818, stasadance), `parallel_copy_back`
(after Marvisak/VIctory #3878, luciano-repetti), `texback_whole` and
`texback_dedupe` (after trustno1-coder #3524), `open_unlocked` (after
trustno1 #3604, mstrmoos), `wc_no_back` (after Vice-Tay #462), `land_free`
(after trustno1-coder #3753, ScymicX), `VICTORY_AUTO_TRIM` (after
trustno1-coder #3749, Mikey970), and lxcky77's counters, audits, buffer heaps,
staging trim and sampler slot tags. A launch-time start state for measured
runs (`VICTORY_START_*`, `VICTORY_CUTSCENE_WATCH`, `VICTORY_CAMERA_KEEP`,
`VICTORY_WINDOW`) does nothing unless one of its variables is given; the
launchers give none.

### Known risks of copy-back by memory class

- It leaves out copying back memory the game may read. That is not how the
  console works: where the game does read it, it sees older bytes. We guard
  the places we have seen it read, but not every place.
- It is off with ray-traced lighting (`rt`, and held off inside the exe
  whenever the structure builder is on): upstream testers saw the ray-traced
  lighting blink with it.
- On an upstream build where it is the default, testers report broken
  pictures at 1440p and on ultrawide screens (missing or see-through
  characters, bright surfaces). The cause is not established, and one tester
  there reproduced it with this mode fully switched off, so it is probably
  not this mode. Not tested here at 1440p or on ultrawide.
- One upstream tester saw a whole-system freeze once with it on (an RTX
  3060 Laptop); it did not come back.
- Here it has only run at 1080p output, at one place in town, for minutes at
  a time. Water, reflections, night, other places and
  long sessions are not judged.
- To switch it off: start with `copyall`, or in the F8 menu open Performance,
  Advanced (testing only), and set "Shader writes copied back by memory class"
  to 0 (live switch `unified_back`). With it off, 256 lists in the air stretch
  people and cars again: set "Lists in the air" to 32 as well (`copyall` does
  both).
- PCs with 16 GB of RAM are untested on this build. `Play-mangrove-16gb.cmd`
  carries the same defaults and has never been run on a 16 GB PC.

### Known issues

As 0.4.0-dev.1 (below), except that people and cars no longer stretched at
256 lists in the air with copy-back by memory class on, in our runs. With it
off (`copyall`, `rt`, or the F8 switch at 0) keep 32 lists in the air.

## 0.4.0-dev.1 (since 0.3.0-dev.1)

Pre-release. Every number below is from our own runs on one PC (RTX 5080
16 GB, Series S mode), mostly one session each: treat them as rough.

### Run it

As 0.3.0-dev.1: your own copy of the title in `game\` next to
`play-coolfox\` (or `VICTORY_GAME_DIR`), then `play-coolfox\Play-mangrove.cmd`
(`s` / `x`, `rt`, `30`, `auto` as before). New: `fg` anywhere in the
arguments (or `Play-mangrove-fg.cmd`) starts with frame generation on, and
`fast` anywhere in the arguments puts more GPU work in flight (off by default,
see New). This version keeps its own cache (`bvh-runs\cache-0.4.0`), so the first start makes
every pipeline again and is slow.

For DLSS, run `play-coolfox\Get-DLSS.cmd` once: it downloads NVIDIA's
Streamline and DLSS files from NVIDIA's own GitHub release into
`%LOCALAPPDATA%\victory\nvidia-sdk`. Nothing from NVIDIA is in this zip.
Without those files the launcher keeps the title's own temporal pass
(`VICTORY_RENDERER_TEMPORAL=1`), as in 0.3.0-dev.1; that switch is not used
while DLSS runs.

### Fixed

- **Freezes of several seconds.** The title's memory-mapping calls no longer
  wait behind our guards' lock, and a write fault changes page protection after
  letting go of it (`VICTORY_MAP_DECOUPLE=3`, live switch `map_decouple`). With
  it off we logged a 4.2 s stop and the chain of locks behind it. In a
  26-minute run with it on there was one 2 s pause at world entry and no other
  stop of 2 s or more. The idea of taking the fault out of the lock is also in
  Marker689's fork.
- **The repeat-launch "BAD state"**: a start with a filled cache could come up
  with flat, mirror-like water and no clouds or waves for the whole session.
  Every sampler is now made in one fixed order right after the device
  (`VICTORY_SAMPLER_FIRST=1`, the default). Two warm launches came up right
  after the change. On a brand-new cache the order is now written at the first
  start too (its folder did not exist yet), so the second start makes the
  samplers in the same order.
- **Loading hold**: after a loading screen, draws whose missing pipeline would
  leave a hole (missing heads, staircase shadows) wait for it instead of being
  dropped (`VICTORY_GATE_ALWAYS=3`, live switch `gate_always`). The run before
  this fix dropped 4,679 such draws at world entry. In one cold-cache start
  with it, about 2,200 draws of the same classes were dropped in the hold
  window, about half as many, but it stood still longer: its longest frame at
  world entry was 19.5 s. That is one run each. A longer loading screen was chosen over a broken first minute.
- **Clouds**: the cloud tile sort lost or toggled tiles (rectangles in the
  sky). Its local-memory atomics in loops are now fenced and its out-of-range
  local memory reads zero, for that one program only (`VICTORY_LDS_LOOP_ATOMICS=1`,
  `VICTORY_LDS_BOUNDS=1`; ports of gurvancampion 2d58acc5a, itself
  readmet3xt-lab/foxhound 9f8838b, with the face-program exemption of
  trustno1-coder #938).
- **Green tree tops**: a texture slot with no view yet shows a neutral gray
  texture instead of a null view that decodes to green
  (`VICTORY_NEUTRAL_UNMAKE=1`; port of #1179, EduardoMFOliveira). It was on in
  our last runs but was not judged on its own.
- **White tree flashes**: the texture keep rule (`VICTORY_TEXTURE_KEEP`) is no
  longer set.

### New

- **DLSS Super Resolution** (NVIDIA Streamline, `VICTORY_DLSS=1`) in place of
  the title's upscaler, quality mode, never DLAA in Series S mode. Looked at by
  eye: no leaf flicker. Live switch `dlss_mode` in the F8 menu. Ports of
  readmet3xt-lab's Streamline route through trustno1-coder, with its DLSS
  fixes (commits cd02cc3a1, 3f4c5bc86, 374806cad (#788), 07177e925, 6bf7ecbbb).
- **Frame generation** (DLSS FG) is built in but **off by default**. Switch it
  on in the F8 menu (Graphics, Frame generation: off, on (2x), 3x, 4x where the
  card offers them), or start with `fg`. Its generated frames make motion
  look smoother. Input still answers at the real frame rate, and there is
  about one more real frame of latency. If the NVIDIA App has a frame
  generation override set for `victory.exe`, that override wins over ours: with
  "dynamic" we saw about 5 generated frames for each rendered one.
- **`fast` launcher argument, off by default**: more GPU work in flight (256
  lists in the air instead of 32, plus `wrote_parts` and `fence_narrow`, after
  trustno1-coder #3500, SackDipo). About 20% faster per draw at our heavy test
  spot on an RTX 5080 (37-38 ms against 46-48 ms a frame at matched draws, one
  session). That session also had later changes that this exe does not have,
  so do not expect more than that. But people and cars can briefly stretch
  into long spikes, rarely, so it stays off by default while we fix that. The
  F8 menu's lists row still offers only 16 and 32; stepping it leaves 256
  until the next launch.
- **Lean build**: the release exe is built without the `diagnostics` feature,
  about 2 ms a frame faster at the same spot (3-4% per draw). Frame capture and
  some timing lines are not in it.
- **Streaming**: the title's page-mapping calls go before our texture refreshes
  (`VICTORY_MAP_FIRST`), textures DirectStorage just wrote are refreshed first
  (`VICTORY_STREAM_FIRST`), and real-time queues have 3 workers of their own
  (`VICTORY_DSTORAGE_RT_WORKERS=3`). The wait of a DirectStorage request for
  a worker was 30-130 ms (p99) before. Now it is typically 0-2 ms (p50 and p99
  over 5 s), with peaks up to about 195 ms while loading.
- **Streaming ports** from trustno1-coder: DirectStorage buffers are not
  zeroed before being written over (#3607, tphira612), a file stays open until
  its reads finish (#3586, fl4rion), and card-copy piece hashes are slices of
  shared buffers (#3592, fl4rion).
- Freed physical page numbers are given out again before the 21-bit limit
  (`VICTORY_PAGE_RECYCLE`; Dont-DMCA-ME 108a8971, itself a port of avatarmanz
  #316). A block whose mapping is smaller than the block opens the pages that
  exist (`VICTORY_SMALL_MAP_OPEN`; Marker689 454043c5). DirectStorage workers
  run below normal priority and are raised while requests wait
  (`VICTORY_DSTORAGE_BOOST_MS=16`; Melsinus b8b55ab5).
- A world-entry burst of new host memory (`VICTORY_ENTRY_BURST=2`), the
  pipeline packet's wave-32 bit and launch settings as the console keeps them
  (`VICTORY_PIPELINE_PACKET=1`), and host copies made during loading in
  batches (`VICTORY_TITLE_PREWARM_COUNT=3584`, a Vice-Tay #178/#397 recipe).

### In the code, off

- Present drain (`VICTORY_PRESENT_DRAIN`, live `present_drain`; port of
  trustno1-coder #2185 by bemfavivaEC807E52, reproduced by MagroDaniel,
  counting method DoubleD17). With 64 lists in the air it stopped the
  character stretch, but it was no faster than 32.
- Flight capture (`VICTORY_FLIGHT_CAPTURE`), `wrote_parts` and `fence_narrow`
  (after trustno1-coder #3500, SackDipo; both on with `fast`), `VICTORY_LIST_BELOW_SUBMIT`, the
  title thread placement switch (`VICTORY_TITLE_AFFINITY=ignore`; Marvisak/VIctory
  #3635, TG0000), `title_raise`, the stream trace (`VICTORY_STREAM_TRACE=1`) and
  `show_new_only` (it made textures flicker).

### Pacing

At our heavy spot with 32 lists in the air: about 46 ms a frame at about
7,000 draws (46.2-46.9 ms). More lists in the air are about 20% faster per
draw but stretch characters, so the default stays at 32. With `fast`: 37-38 ms
against 46-48 ms a frame at matched draws (about 5,200), one session.

### Known issues

- Characters stretch with more than 32 lists in the air, so the default stays
  at 32 (being worked on).
- With `fast`: people and cars can briefly stretch into long spikes, rarely.
- One car model's rear hatch is not drawn.
- Some textures can still take seconds to refresh after loading.
- Hair colour can be wrong.
- Haze in some interiors.
- PCs with 16 GB of RAM may run out (`Play-mangrove-16gb.cmd`, untested on
  such a PC).
- The ground and objects can be missing for a few seconds. It is not known
  whether this is pipelines still being made or late loading.
- The first seconds of a brand-new start can be uneven while the remaining
  pipelines build in the background.
- Blocks of light and dark shading can appear on and around characters, and
  come and go. **Unproven workaround, off by default:** set `cascade_alpha` to
  `skip` in the F8 menu's switches (or `VICTORY_CASCADE_ALPHA_SKIP=1` in a copy
  of the launcher). It leaves out one shadow pass, so some shadows can be
  missing or wrong, and stair-step shadow edges can come back.
- Stair-step edges can show underwater. The cause is not known.
- A cold first start waits long at world entry (see Loading hold).
- Tested on one machine only.

## 0.3.0-dev.1 (since 0.2.0-dev.22)

### Run it

Put `victory.exe` in `play-coolfox\` (it is already there in this zip), your own
copy of the title in `game\` next to `play-coolfox\` (or set `VICTORY_GAME_DIR`
to its folder before starting), and start
`play-coolfox\Play-mangrove.cmd` (`s` = Series S, the default; `x` = Series X;
`rt` as 2nd argument = ray tracing; `30` as 3rd = capped at 30 fps). Saves,
caches and logs go to `bvh-runs\` next to it. The exe keeps the same name on
every start, so the graphics driver's shader cache is reused from the second
start on. 16 GB of RAM: start `Play-mangrove-16gb.cmd` instead.

### Fewer dropped draws on a first start

With an empty cache, draws are dropped while their pipelines are still being
made, and objects (heads and faces too) can be missing. This version makes more
of them sooner. One run each, with a new save, an empty cache and an executable
name not used before. Menu time differed and the driver cache was not checked,
except where noted, so these are rough:

| | Dropped draws |
|---|---|
| Switches off | 76,472 |
| Workers, order, seed, and a wait of up to 4 s a frame (about 28 s in all) | 4,914 |
| Development build with this launcher's pipeline switches (up to 250 ms a frame) | 8,456 |
| A later build with the same pipeline switches; shader caches moved aside, except files in use; run cut short | 9,374 |

This release waits less at world entry, so it drops more than the 4 s version.
Most of the drops come in the first seconds in the world. It does not remove
them.

- More pipeline workers, adapting to your CPU (logical processors minus 4, or
  two thirds of them if that is more, 4 to 20), with several slow compiles at
  once (`VICTORY_PIPELINE_WORKERS`, `VICTORY_PIPELINE_SLOW`) and the extra
  workers helping with the prewarm (`VICTORY_PSO_EXTRA_PREWARM`).
- Prewarm order: compute first, then one pipeline per shader set, then the
  state variants (`VICTORY_PSO_BASE_FIRST`).
- A bundled early-seed list (`early-seed-0.2.0.bin`, hash-only: no shader code
  and no game data) so a fresh cache already knows which pipelines the title
  builds first (`VICTORY_EARLY_SEED`; `victory early-seed` makes one from your
  own cache). The idea is ScarlettPort's (#154, with the seed-and-fill
  follow-up in #254).
- Prefetch at the title's first pipeline (`VICTORY_PIPELINE_PREFETCH`, with
  `VICTORY_PREFETCH_SLOW=0`; idea: trustno1-coder #1268). It needs a pipeline
  book with its shaders, recorded on your own PC. **On an empty cache it starts
  nothing.** The launcher records a book; whether it helps later starts has not
  been measured. Books hold the title's own code: do not share them. The bundled
  `first-use-0.2.0.txt` (`VICTORY_PREFETCH_ORDER`, keys only) orders the work.
- A gentle world-entry gate: for the first minute, draws whose pipeline is still
  being made wait up to 250 ms a frame instead of being dropped, but only those
  whose drop would leave a hole (compute, depth, opaque; blending ones drop at
  once), and the gate closes once the first-scene set is made
  (`VICTORY_FIRST_FRAMES_WAIT=60,250,64`, `VICTORY_GATE_HOLES`,
  `VICTORY_GATE_UNTIL_SCENE`). The log says how many first-scene pipelines
  were ready at world entry (`VICTORY_WORLD_ENTRY_LINE`).

### Shadow and cloud tile lists

The title builds lists of screen tiles on the card for cascade shadows, fog
and clouds. Our copy-back could put a frame-old list, count or flag over the
card's own bytes. Those ranges
are now left alone and a wait is placed before each pass of the chain
(`VICTORY_TILE_LISTS=both`, set in `Play-mangrove.cmd`; live switch
`tile_lists` in the F8 menu: `off`, `keep`, `fence`, `both`). A kept range is
let go as soon as the title frees, unmaps, remaps or reserves its memory anew
(and taken again when the chain binds it again), so it can never keep the
title's own CPU data from being refreshed later in the session.

### 16 GB RAM

- Low-RAM shedding from 0.2.0-dev.22 (`VICTORY_LOW_RAM`, off unless set;
  `auto` = on at 20 GB RAM or less): under a free-RAM floor, idle host copies
  (title memory windows, texture copies) are let go, least lately used first,
  until free RAM is back above it (`VICTORY_LOW_RAM_FLOOR_MB`, `_TARGET_MB`,
  `_SHED_MB`, `_WINDOWS_MB`, `_TEXTURES_MB`; `VICTORY_LOW_RAM_PIPELINES=1` also
  slows pipeline making, off). Nothing is refused: past the caps copies are
  still made and counted.
- `Play-mangrove-16gb.cmd`: `Play-mangrove.cmd` plus `VICTORY_LOW_RAM=1`, the
  0.2.0-dev.22 16 GB preset (smaller host-memory pools, unmapped placed copies
  freed, double buffering) and at most 8 pipeline workers. Untested on a 16 GB
  PC.

### Diagnostics

- The launchers set `VICTORY_MEMORY_MAP=0`: no address-space walk for the
  memory map line, which in diagnostics builds held up other threads' memory
  calls and caused frame spikes (trustno1-coder #2783).
- `Report-Log.cmd` also reports the pipeline start-up (early seed and first-use
  order loaded or missing, prefetch, worker count, world-entry gate and the
  pipelines ready at world entry, pipeline drops and their waits), the
  tile-list counters (ranges held, taken and let go), frame pacing, the
  memory-map setting, the low-RAM settings and events, and the exe name.

### Fixes and ports carried from 0.2.0-dev.23

- Black squares along the shore gone: mesh indirect records hold only X (#996,
  trustno1-coder) and small UAV-only textures get host copies with their views
  (#1183, seabed-dev).
- Crash and out-of-memory guards: a small allocation failure no longer ends the
  title (#1624, mizzied); back off on every out-of-memory code and say which
  memory ran out (ad3lre fork, BvtterFvcker); validate pipeline stream
  subobjects (Vice-Tay #350) and leave mapped views alone when removing an empty
  range (Vice-Tay #351, Ahmet BAGCI); an unknown topology is drawn as a triangle
  list (gurvancampion/VIctory-NVIDIA); a 512-entry tile fill no longer writes
  past its table (Marvisak/VIctory #3787, shaneth4312).
- A copy let go leaves the looks until used again (long-session slowdown;
  readmet3xt-lab via gurvancampion/VIctory-NVIDIA); `HOST_WRITTEN` read under a
  shared lock (trustno1-coder #2226); a placed view's four console words no
  longer tell views apart (flamingo, realblastex).
- Copy destinations kept is on by default (`VICTORY_COPY_DEST_KEEP=0` turns it
  off; Xeltax/VIcky).
- `VICTORY_RT_CLEAR_UNUSED`, `VICTORY_STREAM_DEPTH_DEFAULT` (#2531, #2535,
  fuzeofficlal), `VICTORY_LIST_TWIN_MOVE` (#2248, RB-404), rectangle vertex
  ranges checked with wide arithmetic (#2547) and `VICTORY_BOUND_KEEP`
  (#2542, fuzeofficlal), all off unless set.
- A compute shader the RTX 5080 driver refused (a group-shared subtract)
  is now made, so its effect (weather particles) is no longer missing.
- Logs start with the build's commit and the `VICTORY_` switches, and each
  frame-rate line carries the memory limits; the log says why the card has no
  room for a texture (flamingo, realblastex).
- Diagnostics: `VICTORY_SHAPE_DUMP`, per-pipeline count of mesh records drawn
  only because of the (X,1,1) rule (`VICTORY_A0_COUNT`), live switches that
  bring back 0.2.0-dev.21 behaviour for single changes (`mesh_yz_old`,
  `view_words_kept`, `unordered_now_off`, `let_go_stamp_kept`; all off).

### Discord activity and an experimental switch

- **Discord activity is on by default** in `Play-mangrove.cmd` and
  `Play-mangrove-16gb.cmd`. If Discord is running and activity sharing is on,
  people who can see your activity see the title's name and icon (with "Playing
  on Mangrove 0.3.0-dev.1" when hovering over it; Mangrove is unofficial) and how long the game has been
  running. The game talks only to the Discord app on this PC. To turn it
  off, put `0` in `play-coolfox/discord-app-id.local.txt`, or set
  `VICTORY_DISCORD_APP_ID=0` first. Use your own app ID there to show your own
  app instead.
- `VICTORY_GUARD_LOCK_SPLIT=1` (live: `guard_lock_split`), **off by default and
  experimental**: a write fault changes its block's protection outside the
  guards' lock. No speedup has been shown. Turn it off if you see flicker or
  stale geometry.

### Known issues

- **Severe freezes.** In the last first-start test (32 GB of RAM), three log
  entries in a row averaged 3.4 to 5.7 seconds a frame, about 5 minutes in. The
  cause is not known. Free RAM fell to 0.5-1.4 GB around that time, but low RAM
  alone does not explain it. Close other programs before you play.
- **The ground and objects can be missing** for a few seconds. It is not known
  whether this is pipelines still being made or late loading.
- The first seconds of a brand-new start can still be uneven while the
  remaining pipelines build in the background.
- Blocks missing in clouds and some flicker of leaves and power lines against
  the sky (cloud ray-tile binning on 32-lane hosts; a fix is in testing).
- Blocks of light and dark shading can still appear on and around characters,
  and come and go. `VICTORY_TILE_LISTS=both` made them clear faster but did not
  stop them. **Unproven workaround, off by default:** set `cascade_alpha` to
  `skip` in the F8 menu's switches (or `VICTORY_CASCADE_ALPHA_SKIP=1` in a copy
  of the launcher). In one test the blocks went away after a while. It leaves
  out one shadow pass, so some shadows can be missing or wrong, and older
  stair-step shadow edges can come back. Set it to `run` to undo it.
- Stair-step edges can show underwater. The cause is not known.
- NPCs can stretch if the number of command lists in flight is raised above 32
  (`VICTORY_LATE_WAIT_LISTS`); 32 is the tested value.
- 16 GB RAM machines can run out of shared GPU memory; use
  `Play-mangrove-16gb.cmd` (not yet tried on such a PC).
- Behaviour is judged on one machine (RTX 5080 16 GB, Series S mode); expect
  rough edges elsewhere.
- This is a first 0.3.0 preview build.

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
