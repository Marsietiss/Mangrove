"""GPU-RECOMPILE-2: LARP_RECOMPILE=best's table from device logs.

usage: python -I recompile_best.py <log folder> [<log folder> ...] [--min 1.01] [--out <table>]

Reads the logs of tools/native-gen/recompile2_device_test.sh (and recompile_device_test.sh):
  fog-<hash>-<set>-<fill>.log     equiv_switches_write_what_the_translation_writes
  dc2-switches_<hash8>_on_the_device-<set>.log
  gfx-<set>.log                   occ_switches_graphics_equivalence (+ graphics-jobs.txt for the hashes)
A (program, set) arm is a candidate only if it is EXACT on every log of it:
  - the test passed ("test result: ok", or "ok" after the timing line for dc2),
  - 0 differences at 0 ULP on every compared fill / case / stage,
  - the planted form was caught on fill 1 (on s2, NOT OBSERVED plants are allowed: the s2
    log must still show 0 differences for the switched form),
  - not a probe;
and TIMED: its card time beats the translation's by --min (default 1.01x; a smaller gain is
inside the noise and is not shipped). Where the log lists every round (fog, GI), the FASTEST
round of each side is compared: run1 showed one slow round moving a median of 5 by 10% (8bbc:
two forms of one program at 0.989x and 1.088x by medians, 0.990x / 0.985x by fastest rounds).
A graphics row under 2 us a call is too short to time and is not shipped. dc2: the planted form
must be caught in at least one case (its coverage is printed). Per program, the fastest candidate
is chosen; a program with none keeps its translation (not listed). Logs at different
dispatch sizes are not mixed: the newest folder given last wins per (program, set).
Prints the table and every arm's verdict (why it was or was not chosen).
"""
import os
import re
import sys

CARD = re.compile(r"card time .*?translation ([\d.]+) us, (?:switches|replacement) (\S+) ([\d.]+) us \(([\d.]+)x\)(?:; runs \[([^\]]*)\] / \[([^\]]*)\])?")


def card_time(c):
    """(translation us, switched us, speed-up) of a CARD match: fastest rounds where listed."""
    if c.group(5) and c.group(6):
        a = min(float(x) for x in c.group(5).split(","))
        b = min(float(x) for x in c.group(6).split(","))
        return (a, b, a / b)
    return (float(c.group(1)), float(c.group(3)), float(c.group(4)))
PIX = re.compile(r"^(\S+): PIXEL card time .*?translation ([\d.]+) us, switches (\S+) ([\d.]+) us \(([\d.]+)x\)", re.M)
MESH = re.compile(r"^(\S+): card time a call of .*?translation ([\d.]+) us, switches (\S+) ([\d.]+) us \(([\d.]+)x\)", re.M)


def norm(s):
    return "+".join(p for p in re.split(r"[,+ ]", s) if p)


def fog_arms(folder):
    out = {}
    for f in sorted(os.listdir(folder)):
        m = re.match(r"fog-([0-9a-f]{16})-(.+)-(1|s2)\.log$", f)
        if not m:
            continue
        h, s, fill = m.group(1), norm(m.group(2)), m.group(3)
        if s.startswith("probe"):
            continue
        t = open(os.path.join(folder, f), encoding="utf-8", errors="replace").read()
        a = out.setdefault((h, s), {"ok": True, "why": [], "time": None, "log": f})
        if "NO EVENT" in t:
            a["ok"] = False
            a["why"].append(f"{fill}: no event")
            continue
        d = re.search(r"(\d+) texels differ beyond 0 last places", t)
        if not d or int(d.group(1)) != 0:
            a["ok"] = False
            a["why"].append(f"{fill}: differs or not compared")
        if fill == "1":
            p = re.search(r"planted: (\d+) texels differ", t)
            if not p or int(p.group(1)) == 0:
                a["ok"] = False
                a["why"].append("1: plant not caught")
            c = CARD.search(t)
            if c:
                a["time"] = card_time(c)
                a["log"] = f
            elif "test result: ok" not in t:
                a["why"].append("1: no timing")
    return out


def dc2_arms(folder):
    out = {}
    for f in sorted(os.listdir(folder)):
        m = re.match(r"dc2-switches_([0-9a-f]{8})_on_the_device-(.+)\.log$", f)
        if not m:
            continue
        s = norm(m.group(2))
        if s.startswith("probe"):
            continue
        t = open(os.path.join(folder, f), encoding="utf-8", errors="replace").read()
        full = re.search(r"^([0-9a-f]{16}) ", t, re.M)
        h = full.group(1) if full else m.group(1)
        a = {"ok": True, "why": [], "time": None, "log": f}
        if "NO EVENT" in t:
            out[(h, s)] = {"ok": False, "why": ["no event (the switches change nothing here)"], "time": None, "log": f}
            continue
        cases = re.findall(r"switched vs translation: .*?(\d+) differ in bits", t)
        if not cases or any(int(x) for x in cases):
            a["ok"] = False
            a["why"].append("differs or not compared")
        plants = re.findall(r"planted: (\d+) differ", t)
        caught = sum(1 for x in plants if int(x) > 0)
        if caught == 0:
            a["ok"] = False
            a["why"].append("plant caught in no case")
        elif caught < len(cases):
            a["why"].append(f"plant caught in {caught} of {len(cases)} cases")
        c = CARD.search(t)
        if c:
            a["time"] = card_time(c)
        out[(h, s)] = a
    return out


def gfx_arms(folder):
    jobs = {}
    jf = os.path.join(folder, "graphics-jobs.txt")
    if os.path.exists(jf):
        for line in open(jf, encoding="utf-8"):
            f = line.split()
            if len(f) == 4:
                hm = re.search(r"([0-9a-f]{16})\.mesh", f[2])
                hp = re.search(r"([0-9a-f]{16})\.pixel", f[3])
                jobs[f[0]] = (hm.group(1) if hm else None, hp.group(1) if hp else None)
    out = {}
    for f in sorted(os.listdir(folder)):
        m = re.match(r"gfx-(.+)\.log$", f)
        if not m:
            continue
        s = norm(m.group(1))
        if s.startswith("probe"):
            continue
        t = open(os.path.join(folder, f), encoding="utf-8", errors="replace").read()
        passed = "test result: ok" in t
        for label, (hm, hp) in jobs.items():
            for stage, h, rx in (("mesh", hm, MESH), ("pixel", hp, PIX)):
                if not h:
                    continue
                a = {"ok": passed, "why": [] if passed else ["test failed (see its bad list)"], "time": None, "log": f}
                if stage == "mesh":
                    line = re.search(rf"^{re.escape(label)}: seed .*differing from off: on (\d+), planted (\d+)", t, re.M)
                else:
                    line = re.search(rf"^{re.escape(label)}: PIXEL seed .*differing from off: on (\d+), planted (\d+)", t, re.M)
                if not line:
                    a["ok"] = False
                    a["why"].append(f"{label} {stage}: not compared")
                elif int(line.group(1)) != 0 or int(line.group(2)) == 0:
                    a["ok"] = False
                    a["why"].append(f"{label} {stage}: on {line.group(1)}, planted {line.group(2)}")
                for c in rx.finditer(t):
                    if c.group(1) == label:
                        a["time"] = (float(c.group(2)), float(c.group(4)), float(c.group(5)))
                        if a["time"][0] < 2.0:
                            a["ok"] = False
                            a["why"].append(f"{label} {stage}: {a['time'][0]} us a call, too short to time")
                out[(h, s)] = a
    return out


def main(argv):
    folders, confirms, minimum, out_path = [], [], 1.01, None
    i = 0
    while i < len(argv):
        if argv[i] == "--min":
            minimum = float(argv[i + 1]); i += 2
        elif argv[i] == "--out":
            out_path = argv[i + 1]; i += 2
        elif argv[i] == "--confirm":
            confirms.append(argv[i + 1]); i += 2
        else:
            folders.append(argv[i]); i += 1

    def gather(group):
        found = {}
        for folder in group:
            for get in (fog_arms, dc2_arms, gfx_arms):
                found.update({k: dict(v, folder=os.path.basename(folder.rstrip("/\\"))) for k, v in get(folder).items()})
        return found

    arms = gather(folders)
    # each confirmation folder re-runs the arms on their own: a set is kept only where it is
    # exact and at least `minimum` faster in every one of them too; its speed is the slowest seen
    again = [gather([c]) for c in confirms]
    for k, a in arms.items():
        if not a["ok"] or a["time"] is None:
            continue
        for c, got in zip(confirms, again):
            b = got.get(k)
            name = os.path.basename(c.rstrip("/\\"))
            if b is None:
                a["ok"] = False; a["why"] = [f"not re-run in {name}"]; break
            if not b["ok"] or b["time"] is None:
                a["ok"] = False; a["why"] = [f"{name}: " + "; ".join(b["why"] or ["not timed"])]; break
            if b["time"][2] < a["time"][2]:
                a["time"], a["log"], a["folder"] = b["time"], b["log"], b["folder"]
    best = {}
    print("# every arm: program set verdict")
    for (h, s), a in sorted(arms.items()):
        t = a["time"]
        if not a["ok"]:
            verdict = "NOT EXACT/NOT SHOWN: " + "; ".join(a["why"])
        elif t is None:
            verdict = "exact, NOT TIMED"
        elif t[2] < minimum:
            verdict = f"exact, {t[2]:.3f}x < {minimum}: not shipped (I_Lim of this form for this program)"
        else:
            verdict = f"exact, {t[2]:.3f}x: candidate"
            if h not in best or t[2] > best[h][1][2]:
                best[h] = (s, t, a)
        print(f"#  {h} {s:32} {verdict}  [{a['folder']}/{a['log']}]")
    lines = [
        "# LARP_RECOMPILE=best (GPU-RECOMPILE-2): the fastest exact translator combination per program.",
        "# Generated by tools/native-gen/recompile_best.py from device logs (0 ULP, plant caught, timed;",
        "# with --confirm: re-timed in each confirmation folder, the slowest of the timings kept);",
        f"# a program is listed only where its chosen set timed at least {minimum}x faster than its translation.",
        "# <hash16> <set>  # <evidence: log, speedup>",
    ]
    for h, (s, t, a) in sorted(best.items()):
        lines.append(f"{h} {s.replace('+', ',')}  # {a['folder']}/{a['log']}: {t[0]:.2f} -> {t[1]:.2f} us, {t[2]:.3f}x")
    text = "\n".join(lines) + "\n"
    print(text)
    if out_path:
        with open(out_path, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)


if __name__ == "__main__":
    main(sys.argv[1:])
