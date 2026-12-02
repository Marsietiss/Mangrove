# Road artifact test kit

Reproduce the road-texture artifact (the "road quilt", PB-23 flight-snapshot class) on
demand. Paths below are relative to the project work root (W), the same convention as
`HOW-WE-MEASURE.md`.

**Status: the coordinates and the save EXIST and are recorded here.** The earlier OP-10
claim (2026-12-02) that there is no road save and no recorded coordinates is withdrawn:
it is contradicted by the run ledger and the run logs cited below. What is still missing
is a recorder capture of the artifact and the in-game mechanism attribution, not the
test artifacts.

## The road spot

- World coordinates **x = -2292, y = -5547, z = 3, heading 0**.
- Time of day **12:00 (noon)**, **on foot**, **gameplay / follow camera**,
  **256 lists** (`VICTORY_LATE_WAIT_LISTS=256`).
- Xbox Series S mode, render 1280x720 upscaled to 1920x1080, DLSS quality,
  frame generation off (the recorded road runs' resolution path).
- This spot is **distinct** from the shop fps bar (-2029.14, -5326.99, 5.98, 0) and from
  the `HOW-WE-MEASURE.md` fixed spot (-2111.68, -5490.27, 5.36). The artifact is a
  road-scene picture bug; the shop bar cannot substitute for it.

Primary record (run `20261202-094222-mangrove-series-s-play`, substrate rig
`rel045-dev2-check/substrate/bvh-runs/`):
- `env.txt`: `VICTORY_START_SPOT=-2292,-5547,3,0`, `VICTORY_START_CLOCK=12`,
  `VICTORY_START_ONFOOT=1`, `VICTORY_START_CAMERA=gameplay`.
- `victory.log` line 1670: start state asked for `Spot { x: -2292.0, y: -5547.0, z: 3.0,
  heading: 0.0 }`, clock (12, 0), on foot.
- `victory.log` line 14424: teleport to (-2292, -5547, 3, 0).
- `victory.log` line 14942: start state reached, spot -2292.00, -5547.00, 3.00, clock 12:01.
- `ab-launcher.cmd`: `VICTORY_START_SPOT=-2292,-5547,3,0`.

`ledger/runs.jsonl` records the same spot `[-2292, -5547, 3, 0]` for **16 runs on
2026-12-02** (experiments `epoch-road-substrate`, `coz-ask-on/off`, `coz-prep_copy-on/off`,
`coz-desc-on/off`, `ringbook-live/off`, `wcbar-arm`, `r1r2`, `place-onion`). The
experiment JSONs in `tools-ab/` were later edited to the shop spot (the fps bar
correction); the ledger and the run `env.txt` files preserve the original road spot.

## The save

Title `7952987A`, data dir `data-9376` on the substrate rig:
`rel045-dev2-check/substrate/bvh-runs/data-9376`.

The save is **live**: runs write it on exit, so its load point moves. On 2026-12-02:
- Run 094222 (09:42) loaded near the shop: `from = (-2006.5444, -5337.0645, 6.2451744)`
  (`victory.log` line 14424), then teleported to the road spot.
- From run 110953 (11:09) onward the save loaded **in the road area**:
  `from = (-2353.7434, -5515.719, 2.961578)` (`victory.log` line 14575), and for runs
  121341 / 134817 / 144950 / 170455 / 171436
  `from = (-2352.7126, -5522.367, 7.017975)`, about 66 m from the road spot.

**Stable road-era snapshot (the road-loading save artifact):**
`rel045-dev2-check/substrate/bvh-runs/data-9376-backup-ringhost`, taken 2026-12-02
18:09 PC before run 180920. Run 180920 loaded from this state at
(-2352.7126, -5522.367, 7.017975) (`victory.log` line 5208) and teleported to the shop,
which proves the backup's load point is in the road scene.
- Progress save `SARC0015~f3ad35e1a05a7da0/v1480/0`: **307904 bytes**,
  sha256 `bcdfc2bbd4be42da0c16d74348e9ff9bdbf5a1a39ff1a3e1559dc5f4499f1ea7`.
- `SARC0000~f3a9b4e1a0576c96/v1/0`: 280048 bytes,
  sha256 `6126e3cfc969ab45f35bbde9d574ebf34f65c17c64027073c1235245220519ef`.
- `Player~333dc56ddffd8ea0/v400/0`: 2012 bytes,
  sha256 `43a6427e66413963a81ac01a532a8208c5f70e3009ed4eef22001ffcb61aa8b8`.

The original shop-era save (old rig `bvh-runs/data-9376`, `SARC0015` v1363, 2026-11-30)
loads near the shop and is **not** the road save.

**Committing the save binary is not appropriate.** It is the user's game progress
(personal data), the live data dir is 204 MB including a storage container and crash
dumps, and the live save is a moving target (a run was active while this kit was
written). The deliverable is this doc plus the path and sha256. Obtain the save by
copying `data-9376-backup-ringhost` from the rig into a fresh data dir; never modify the
rig backup. No save binary is committed.

## Reproduction recipe

1. Copy `data-9376-backup-ringhost` to a fresh data dir (read-only on the rig backup).
   The live `data-9376` also works; the teleport covers any load-point difference.
2. Launch with the **artifact config** (the run 070512 config):
   `VICTORY_LOW_L0_DMA=1`, `VICTORY_UNIFIED_BACK=0`, `VICTORY_CARD_STEPS=2`,
   `VICTORY_LATE_WAIT_LISTS=256`, `VICTORY_L0_EPOCH_CLASS` unset (0).
3. Teleport to **(-2292, -5547, 3, 0), heading 0**, clock 12, on foot, gameplay camera.
   Either `VICTORY_START_SPOT=-2292,-5547,3,0` at launch, or the control port / MCP
   `teleport` after load.
4. **Clean control:** the same config plus `VICTORY_L0_EPOCH_CLASS=1` (mutable rings get
   the epoch-frozen snapshot). Runs 094222 and 095849 with this flag were clean at the
   road spot; 095849 (ready config, `Play-zerocopy-ready.cmd`) was judged road CLEAN at
   22.5 fps / 44.5 ms / 10518 draws.
5. **Recorder ON.** The artifact is a picture bug; a capture is required to attribute it.
   The recorder refuses to start below 25 GB free disk, so check free space first.

## What is still missing

- **A recorder capture showing the artifact at the road spot.** The artifact was seen by
  eye in run 070512 (user-driven, no teleport, no recording). The recorder log
  (`recordings/.rec.log`) shows starts refused during the road runs (20.2 GB free, below
  25 GB, at 07:43:39Z; "already recording" later). The only active capture
  (`20261202-022934`) is window-pinned to a different shop-run exe and does not follow
  road runs. No dedicated road footage exists.
- **A recorded teleport run with the artifact config (`L0_EPOCH_CLASS` off) at the spot.**
  The 16 recorded road runs all used `L0_EPOCH_CLASS=1` (clean). The artifact config at
  the spot via teleport is the next run, not yet recorded.
- **Mechanism attribution.** Put-back lost-write (RING-PUTBACK-1, confirmed by code) and
  premature-completion / flight-snapshot (PB-23, card canary FAIL) are distinct, and
  neither is attributed in-game. The kit enables the A/B that decides it.

## Classification

I_Lim. The test artifacts (coordinates, save, recipe) exist and are evidenced. The
remaining gaps are a capture and an attribution run, not a hardware limit. The prior
"no save, no coordinates" claim is withdrawn as contradicted by the ledger and run logs.