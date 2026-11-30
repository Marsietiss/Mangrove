# Testing Mangrove

Mangrove is tested on one PC by its maintainers. Everything known about other
hardware comes from people who ran it and posted what they saw. This page says
what to run and where to post it.

## After any session: the report

Run `play-coolfox\Report-Log.cmd`. It writes `victory-report.txt` from the
newest run's log: hardware names, frame times and memory lines, and no
personal data. Attach it to whatever you post. A run's full log is in its
folder under `bvh-runs\` (the launcher's "Open run folder" button) if you are
asked for more.

## What is worth testing

| Test | How | What to post |
|---|---|---|
| Does it start and play | Start with `Mangrove.exe`, play ten minutes | The report, where you were, anything that looked wrong (with a picture) |
| First start against second | Start, reach the world, close; start again | Both reports. The first start makes shaders and stutters; the second should not |
| Ray-traced lighting | Use "Warm up first" when the launcher offers it, then play | The report, and whether the first minutes stuttered |
| A switch on and off | Same place, same time of day, a few minutes each | Both reports and what you compared |
| Low memory | 16 GB of RAM or an 8 GB card, with the matching preset | The report, and whether it ran out of memory |

Say plainly what you measured and what you only saw. One run each way is a
hint, not a result: repeat it if you can.

## Card tests (no game needed)

The work on landing the card's writes in place has tests that run on the
graphics card alone. They need Rust and this repository, not the game:

```
git clone https://github.com/Marsietiss/Mangrove
cd Mangrove
git checkout rtx5080/zerocopy-gate
cargo test -p victory-gpu --lib host::inplace_land -- --ignored --nocapture --test-threads=1
```

Close everything that uses the card first. Post the tables the tests print,
with your card, driver, CPU and system. Results from other cards and from
Proton have already changed the design twice.

## Where to post

- **A problem:** [new issue, "Problem report"](https://github.com/Marsietiss/Mangrove/issues/new/choose).
- **A result:** [new issue, "Test result"](https://github.com/Marsietiss/Mangrove/issues/new/choose).
- **Questions and longer threads:** [Discussions](https://github.com/Marsietiss/Mangrove/discussions).

Never attach anything from the game's own files.
