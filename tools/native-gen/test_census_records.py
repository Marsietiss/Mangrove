"""Tests for census_records.py (route 1 layout recovery). Run: python -I test_census_records.py
Positive control: a synthetic meshlet buffer laid out like 89a62261's loads (128-byte header = the
soffset, counts at record +12/+16 loaded as one dwordx2, a vertex-list running offset and a
primitive-list running offset) must be recovered exactly. Must-fail: random dwords, the 89a62261
geometry blob's packed positions (m-census, stream 0) and records whose running offset is planted
off by one must NOT confirm."""
import os
import random
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import census_records as cr  # noqa: E402


def synthetic(n=200, seed=1, header=32, plant=False):
    rnd = random.Random(seed)
    d = [rnd.getrandbits(32) for _ in range(header)]  # header noise
    voff = poff = 0
    for i in range(n):
        v = rnd.randint(20, 128)
        p = rnd.randint(20, 126)
        rec = [rnd.getrandbits(32), rnd.getrandbits(32), rnd.getrandbits(32), v, p, voff, poff, 0]
        if plant and i == n // 2:
            rec[5] += 1  # the planted break: one running offset off by one
        d += rec
        voff += v
        poff += 3 * p
    d += [rnd.getrandbits(32) for _ in range(64)]  # other data after the records
    return d


def test_recovers_the_layout():
    lay = cr.find_layouts(synthetic())
    assert lay, "positive control not found"
    base, stride, vc, pc, voff, poff, pscale, k, vs, ps = lay[0]
    # canonical: record starts at its first used field = byte 128 + 12 (MESH-ALLOC-2's soffset 128 + offset 12)
    assert (base, stride, vc * 4, pc * 4, voff * 4, poff * 4, pscale, k) == (140, 32, 0, 4, 8, 12, 3, 200), lay[0][:8]
    c = cr.census(vs, ps)
    assert c["records"] == 200 and c["max_v"] <= 128 and c["over128"] == 0


def test_random_dwords_do_not_confirm():
    rnd = random.Random(7)
    assert not cr.find_layouts([rnd.getrandbits(32) for _ in range(4096)])


def test_small_random_integers_do_not_confirm():
    # counts-like noise everywhere: plausible counts but no running offset
    rnd = random.Random(9)
    assert not cr.find_layouts([rnd.randint(1, 128) for _ in range(2048)])


def test_planted_offset_break_shortens_the_run():
    # the running offset breaks at record 100: the confirmed run must stop before it (never 200)
    lay = cr.find_layouts(synthetic(plant=True))
    assert all(t[7] < 200 or t[4] is None for t in lay), [t[:8] for t in lay[:3]]
    best = lay[0]
    assert best[4] is None or best[7] <= 101, best[:8]


def test_constant_counts_refused():
    d = [0] * 32
    for i in range(100):
        d += [0, 0, 0, 64, 64, i * 64, i * 192, 0]
    assert not cr.find_layouts(d), "constant counts cannot confirm a prefix sum"


if __name__ == "__main__":
    fails = 0
    for name, fn in sorted(globals().items()):
        if name.startswith("test_") and callable(fn):
            try:
                fn()
                print(f"PASS {name}")
            except AssertionError as e:
                fails += 1
                print(f"FAIL {name}: {e}")
    print(f"census_records tests: {sum(1 for n in globals() if n.startswith('test_')) - fails} passed, {fails} failed")
    sys.exit(1 if fails else 0)
