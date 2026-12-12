"""GPU-RECOMPILE-2 route 1: meshlet records of the hot mesh programs, decoded from census dumps.

Layout (CODE: tools/native-gen/mesh_counts.py over the off-form DXIL of every hot mesh program):
the program reads its meshlet records through the view table of user-data dword 9 (table root 1
in the title's signature), entry ENTRY[hash] (byte 32*entry of the table):
  dword 0            : record count in bits 0..16 (bit 31 a flag)
  dword 1            : sum of the records' primitive counts (checked)
  dword 2            : sum of the records' vertex counts (checked)
  byte 12 + 16*i     : record i, four dwords:
     w0 bits 0..6    : vertices - 1      (vertex count = (w0 & 127) + 1)
     w0 bits 7..13   : primitives - 1    (primitive count = ((w0 >> 7) & 127) + 1)
     w1 bits 0..15   : running vertex offset   (= sum of the earlier records' vertex counts)
     w1 bits 16..31  : running primitive offset (= sum of the earlier records' primitive counts)
CONFIRMED on data only by the running offsets AND the header sums (the must-fail: a vertex blob,
random or count-like dwords, a planted off-by-one fail them). Other table entries of the same title
data also hold meshlet buffers of this form (meshes the program does not read): those confirm too,
which is right. A dump that fails is reported, not decoded.

Usage: python -I meshlet_fit.py <census dump dir> <census log>   (prints per program and a total)
"""
import os
import re
import struct
import sys

# user-data dword 9's table, entry = byte offset / 32 (mesh_counts.py: E(ud[9] + byte))
ENTRY = {
    "0a2ea81ca59d6510": 5, "377b1b521f53dee9": 3, "5bd95fdec765c0d6": 4, "89a622617919c92a": 6,
    "903776ba469c8bac": 5, "9b330a4c15bc3e97": 4, "a657e35ddede6595": 4, "a6a6702e5c2a8ba9": 3,
    "adc5c689b0552cc2": 5, "b7a81f5b96f4ca93": 2, "ba8d52f4ea1a1bac": 3, "c89489afd89ee7f0": 3,
    "cf43bdbfc75c9296": 2, "df4b2c7798c14c90": 3, "fe660f2d6d57de76": 6, "ff2afa5e9a460ff0": 4,
}
TABLE_ROOT = 1


def decode(b):
    """(records [(v, p)], why) — records only when the running offsets confirm the layout."""
    if len(b) < 28:
        return None, "shorter than a header and one record"
    d = struct.unpack("<%dI" % (len(b) // 4), b[: len(b) // 4 * 4])
    n = d[0] & 0x1FFFF
    if n == 0:
        return None, "count 0"
    if 12 + 16 * n > len(b):
        return None, f"count {n} past the buffer ({len(b)} bytes)"
    recs, vo, po = [], 0, 0
    for i in range(n):
        w0, w1 = d[3 + 4 * i], d[4 + 4 * i]
        v, p = (w0 & 127) + 1, ((w0 >> 7) & 127) + 1
        if (w1 & 0xFFFF) != vo or (w1 >> 16) != po:
            return None, f"running offset breaks at record {i} (w1 {w1:#x}, expected {po:#x}:{vo:#x})"
        recs.append((v, p))
        vo, po = vo + v, po + p
    if d[1] != po or d[2] != vo:
        return None, f"header sums {d[1]}/{d[2]} != primitives {po} / vertices {vo}"
    return recs, "confirmed by the running offsets and the header sums"


def roles(log):
    """(hash, va) -> role text from the census lines ('table root R entry E' or the root view)."""
    out = {}
    pat = re.compile(r"va=(0x[0-9a-f]+) size=\d+ \(table root (\d+) entry (\d+)\)")
    with open(log, encoding="utf-8", errors="replace") as f:
        for line in f:
            m = re.search(r"mesh_repack census ([0-9a-f]{16})", line)
            if not m:
                continue
            h = m.group(1)
            for va, r, e in pat.findall(line):
                out.setdefault((h, int(va, 16)), (int(r), int(e)))
    return out


def main(dump_dir, log):
    role = roles(log)
    total = {"records": 0, "fit64": 0, "over64v": 0, "over64p": 0, "buffers": 0, "draw_fit": 0}
    per = {}
    for name in sorted(os.listdir(dump_dir)):
        m = re.match(r"([0-9a-f]{16})-([0-9a-f]+)\.bin$", name)
        if not m:
            continue
        h, va = m.group(1), int(m.group(2), 16)
        r = role.get((h, va))
        want = ENTRY.get(h)
        if want is None or r != (TABLE_ROOT, want):
            continue
        b = open(os.path.join(dump_dir, name), "rb").read()
        recs, why = decode(b)
        s = per.setdefault(h, {"buffers": 0, "records": 0, "fit64": 0, "maxv": 0, "maxp": 0, "draw_fit": 0, "fail": []})
        if recs is None:
            s["fail"].append(f"{name}: {why}")
            continue
        fit = sum(1 for v, p in recs if v <= 64 and p <= 64)
        s["buffers"] += 1
        s["records"] += len(recs)
        s["fit64"] += fit
        s["maxv"] = max(s["maxv"], max(v for v, _ in recs))
        s["maxp"] = max(s["maxp"], max(p for _, p in recs))
        s["draw_fit"] += fit == len(recs)
        total["buffers"] += 1
        total["records"] += len(recs)
        total["fit64"] += fit
        total["over64v"] += sum(1 for v, _ in recs if v > 64)
        total["over64p"] += sum(1 for _, p in recs if p > 64)
        total["draw_fit"] += fit == len(recs)
    for h, s in per.items():
        print(f"{h} entry {ENTRY[h]}: buffers {s['buffers']} records {s['records']} fit64 {s['fit64']} "
              f"max v {s['maxv']} p {s['maxp']} buffers all-fit {s['draw_fit']}"
              + (f" UNCONFIRMED {len(s['fail'])}: {s['fail'][:2]}" if s["fail"] else ""))
    print("TOTAL " + " ".join(f"{k} {v}" for k, v in total.items()))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
