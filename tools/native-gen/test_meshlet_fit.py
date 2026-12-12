"""Tests of meshlet_fit.decode: a positive control and must-fail cases (python -I test_meshlet_fit.py)."""
import os
import random
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import meshlet_fit as m  # noqa: E402


def buf(counts, flag=0x80000000, sums=True, tail=64):
    vo = po = 0
    recs = []
    for v, p in counts:
        recs += [(v - 1) | (p - 1) << 7 | 0x3E000000, vo | po << 16, 0x7FF7FF, 0x805]
        vo, po = vo + v, po + p
    hdr = [flag | len(counts), po if sums else po + 1, vo if sums else vo]
    return struct.pack("<%dI" % (3 + len(recs) + tail), *hdr, *recs, *range(tail))


def run():
    failed = []

    def check(name, cond):
        print(("ok   " if cond else "FAIL ") + name)
        if not cond:
            failed.append(name)

    counts = [(127, 82), (128, 87), (43, 33)]
    recs, why = m.decode(buf(counts))
    check("positive control: 89a6-shaped records decode", recs == counts)
    recs, _ = m.decode(buf([(64, 64), (1, 1)]))
    check("positive control: 64/64 and 1/1 edges", recs == [(64, 64), (1, 1)])
    # must-fail
    b = bytearray(buf(counts))
    struct.pack_into("<I", b, 12 + 16 * 2 + 4, (127 + 1) | (82 + 87) << 16)  # running vertex offset off by one
    check("must-fail: planted off-by-one running offset", m.decode(bytes(b))[0] is None)
    check("must-fail: header sum off by one", m.decode(buf(counts, sums=False))[0] is None)
    rnd = random.Random(7)
    check("must-fail: random dwords (100 buffers)", all(
        m.decode(struct.pack("<256I", *[rnd.getrandbits(32) for _ in range(256)]))[0] is None for _ in range(100)))
    check("must-fail: small count-like integers (100 buffers)", all(
        m.decode(struct.pack("<256I", *([rnd.randint(1, 40)] + [rnd.randint(0, 300) for _ in range(255)])))[0] is None
        for _ in range(100)))
    check("must-fail: count past the buffer", m.decode(struct.pack("<8I", 0x80000100, 0, 0, 0, 0, 0, 0, 0))[0] is None)
    check("must-fail: count 0", m.decode(struct.pack("<8I", 0x80000000, 0, 0, 0, 0, 0, 0, 0))[0] is None)
    print(f"meshlet_fit tests: {8 - len(failed)} passed, {len(failed)} failed")
    return not failed


if __name__ == "__main__":
    sys.exit(0 if run() else 1)
