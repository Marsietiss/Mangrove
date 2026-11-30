# Docs

Back to the [front page](../README.md).

| Doc | What is in it |
|---|---|
| [HOW-WE-MEASURE.md](HOW-WE-MEASURE.md) | The A/B method: fixed spot, holding the camera, sampling, live and relaunch A/B, picture checks. The helper scripts it names live outside this repository. |
| [architecture.md](architecture.md) | How the user's files flow through the loader, the pipeline and the cache; the crates, import resolution, shaders. |
| [asset-policy.md](asset-policy.md) | Rule #1, nothing from the game in this repository: what is allowed, the one exception, how `cargo xtask policy` enforces it. |
| [findings.md](findings.md) | What was learned on the first test PC (2026-11-23 to 11-25, 1440p): where a frame goes, faults found, what was measured and not worth it, other repositories compared. |
| [fork-ray-tracing.md](fork-ray-tracing.md) | Ray tracing: what the title does, what was built (`VICTORY_BVH_BUILDER`, `VICTORY_AMBIENT`), status of 2026-11-25. |
| [replay.md](replay.md) | Recording one frame's Direct3D 12 work in a diagnostics build and running it again without the title. |
| [README-fxceless.md](README-fxceless.md) | The README of fxceless/victory-fork as this fork took it over: commands and debugging switches. Its speed claims are of that fork and another PC. |
| [../scripts/coolfox-play/README.md](../scripts/coolfox-play/README.md) | The base launcher and test rig (cool_fox with our fixes): what was fixed and what was open then. |
| [art/](art/) | `banner.svg` and `icon.svg`: the launcher window's artwork (a dusk scene over mangroves, the app mark) redrawn as vector shapes by our own code. |

Release notes for each version: the
[releases page](https://github.com/Marsietiss/Mangrove/releases).
