"""GPU-RECOMPILE-2 route 1: recover the per-program MESHLET RECORD layout from census run 2.

Census run 1 (m-census 12-11) recorded only each hot mesh program's root SRV, the vertex-attribute
geometry blob (census_layout.py; MEASURED: its stream 0 at byte 128 is packed positions, not records).
The records come through a descriptor TABLE (MESH-ALLOC-2 sec 7, CODE: the counts load is
`buffer_load_dwordx2 ... s[0:3], offen offset:12` with soffset 128, s[0:3] loaded from user data 0xc0;
the program also reloads s[0:3] from 0xa0 / 0x180). Since b13c03dc the census copies the buffer view of
each table's first 16 descriptors (line field `srv(param=253,slot=<root*100+entry>)`, entries 5 / 6 / 12
= user data 0xa0 / 0xc0 / 0x180) and writes whole hot-program buffers to `logs\\census\\<hash>-<va>.bin`.

This script finds, per (program, table entry buffer), a record layout:
  base (bytes; the soffset), stride (bytes), vertex-count and primitive-count dword offsets (adjacent:
  the program loads them with one dwordx2), and CONFIRMS it only when some other dword of the record is
  a running offset that advances by the previous record's vertex count (the unique-vertex list's
  prefix sum) or by its primitive count x {1, 3, 4} (the primitive list's). Counts alone are never
  taken: plausible small integers occur in any data (the must-fail case in the tests).
Then it prints the per-buffer census the route needs: records, max vertices / primitives, and how
many records already fit 64 vertices / 64 primitives (the declaration the 64/64 variant would use).

Usage: python -I census_records.py <census log> [--dumps <dir>] [--table <out file>]
  --table writes `<hash8> root entry base stride vc_off pc_off voff_off poff_off pscale records
  max_v max_p fit64` lines (the layout table the runtime reads; one per confirmed buffer).
Exit 0 always; NOT FOUND / NOT OBSERVED rows say why.
"""
import os
import re
import struct
import sys
from collections import defaultdict

LINE = re.compile(r"mesh_repack census (\w+)( PLANTED-CONTROL)? groups=(\S+) hot=(\w+)(.*)")
BUF = re.compile(r"srv\(param=(\d+),slot=(\d+)\) va=(0x[0-9a-f]+) size=(\d+).*?first(\d+)=\[([^\]]*)\]")
DUMP = re.compile(r"mesh_repack dump (\w+) va=(0x[0-9a-f]+) size=(\d+) -> (.+)$")

MAX_V = 256  # console meshlet ceiling is 128; allow 2x so a near miss is reported, not hidden
MAX_P = 512
MIN_RECORDS = 8  # fewer records than this: too few to confirm a running offset


def plausible(v, p):
    return 1 <= v <= MAX_V and 1 <= p <= MAX_P


def find_layouts(d, max_base=512, max_stride=256, limit_records=4096):
    """All confirmed (base, stride, vc, pc, voff, poff, pscale, records) layouts of dword array d,
    best first. A layout is CONFIRMED when a running-offset field exists (see module doc)."""
    n = len(d)
    found = []
    seen = set()
    for stride in range(8, max_stride + 1, 4):
        sw = stride // 4
        for base in range(0, max_base + 1, 4):
            bw = base // 4
            recs = (n - bw) // sw
            if recs < MIN_RECORDS:
                continue
            recs = min(recs, limit_records)
            for vc in range(0, sw - 1):
                pc = vc + 1
                # the records run while the counts are plausible (a buffer may hold other data after)
                k = 0
                while k < recs and plausible(d[bw + k * sw + vc], d[bw + k * sw + pc]):
                    k += 1
                if k < MIN_RECORDS:
                    continue
                vs = [d[bw + i * sw + vc] for i in range(k)]
                ps = [d[bw + i * sw + pc] for i in range(k)]
                if len(set(vs)) == 1 and len(set(ps)) == 1:
                    continue  # constant counts: cannot confirm a prefix sum (could be any constant)
                voff = poff = None
                pscale = 0
                for f in range(sw):
                    if f in (vc, pc):
                        continue
                    col = [d[bw + i * sw + f] for i in range(k)]
                    if voff is None and all(col[i + 1] - col[i] == vs[i] for i in range(k - 1)):
                        voff = f
                        continue
                    if poff is None:
                        for sc in (1, 3, 4):
                            if all(col[i + 1] - col[i] == sc * ps[i] for i in range(k - 1)):
                                poff, pscale = f, sc
                                break
                if voff is None and poff is None:
                    continue
                # canonical form: the record starts at its first used field ((base 124, +16) and
                # (base 128, +12) name the same bytes)
                lo = min(x for x in (vc, voff, poff) if x is not None)
                cb = base + 4 * lo
                key = (cb, stride, vc - lo, voff - lo if voff is not None else None, poff - lo if poff is not None else None)
                if key in seen:
                    continue
                seen.add(key)
                found.append((cb, stride, vc - lo, pc - lo, key[3], key[4], pscale, k, vs, ps))
        # the smallest stride that confirms wins (a multiple of the true stride can also confirm)
        if found:
            break
    # prefer: more records, both offsets found, smaller base
    found.sort(key=lambda t: (-t[7], -((t[4] is not None) + (t[5] is not None)), t[0]))
    return found


def census(vs, ps):
    return {
        "records": len(vs),
        "max_v": max(vs),
        "max_p": max(ps),
        "fit64": sum(1 for v, p in zip(vs, ps) if v <= 64 and p <= 64),
        "over128": sum(1 for v, p in zip(vs, ps) if v > 128 or p > 128),
    }


def read_dump(path):
    with open(path, "rb") as f:
        b = f.read()
    return list(struct.unpack(f"<{len(b) // 4}I", b[: len(b) // 4 * 4]))


def main():
    path = sys.argv[1]
    dumps = sys.argv[sys.argv.index("--dumps") + 1] if "--dumps" in sys.argv else None
    table = sys.argv[sys.argv.index("--table") + 1] if "--table" in sys.argv else None
    bufs = {}  # (hash8, va) -> (root, entry, size, first dwords)
    files = {}  # (hash, va) -> dump path
    lines = planted = 0
    seen_entries = defaultdict(set)
    with open(path, encoding="utf-8", errors="replace") as f:
        for line in f:
            m = DUMP.search(line)
            if m:
                files[(m.group(1)[:8], int(m.group(2), 16))] = m.group(4).strip()
                continue
            m = LINE.search(line)
            if not m:
                continue
            lines += 1
            if m.group(2):
                planted += 1
                continue
            if m.group(4) != "true":
                continue
            h = m.group(1)[:8]
            for b in BUF.finditer(m.group(5)):
                if b.group(1) != "253":
                    continue
                slot = int(b.group(2))
                va = int(b.group(3), 16)
                seen_entries[h].add(slot)
                if (h, va) not in bufs:
                    d = [int(x) for x in b.group(6).split(",") if x.strip()]
                    bufs[(h, va)] = (slot // 100, slot % 100, int(b.group(4)), d)
    print(f"census lines {lines}, PLANTED-CONTROL {planted} (0 = census NOT OBSERVED in this run)")
    if not bufs:
        print("NO table-entry buffers (param=253) in this log: NOT OBSERVED (a census run on an exe before b13c03dc, "
              "or the hot programs bind no table). Route 1's layout stays U_Lim.")
    rows = []
    for (h, va), (root, entry, size, first) in sorted(bufs.items()):
        d, src = first, f"first {len(first)} dwords"
        fp = files.get((h, va))
        if fp and dumps:
            fp = os.path.join(dumps, os.path.basename(fp.replace("\\", "/")))
        if fp and os.path.exists(fp):
            d, src = read_dump(fp), f"dump {os.path.basename(fp)}"
        lay = find_layouts(d)
        if not lay:
            print(f"{h} root {root} entry {entry:2d} va={va:#x} size={size} ({src}): NOT FOUND (no confirmed record layout)")
            continue
        base, stride, vc, pc, voff, poff, pscale, k, vs, ps = lay[0]
        c = census(vs, ps)
        whole = "whole buffer" if base + k * stride >= size - stride else f"records end at byte {base + k * stride} of {size}"
        print(f"{h} root {root} entry {entry:2d} va={va:#x} size={size} ({src}): base {base} stride {stride} counts "
              f"+{vc * 4}/+{pc * 4} vertex-list offset {'+' + str(voff * 4) if voff is not None else '-'} "
              f"primitive-list offset {'+' + str(poff * 4) + ' x' + str(pscale) if poff is not None else '-'}; "
              f"{c['records']} records ({whole}), max {c['max_v']} v / {c['max_p']} p, {c['fit64']} fit 64/64, "
              f"{c['over128']} over 128; {len(lay) - 1} other candidates")
        rows.append((h, root, entry, base, stride, vc, pc, voff, poff, pscale, c))
    if table:
        with open(table, "w", encoding="utf-8", newline="\n") as f:
            f.write("# hash8 root entry base stride vc_off pc_off voff_off poff_off pscale records max_v max_p fit64\n")
            for h, root, entry, base, stride, vc, pc, voff, poff, pscale, c in rows:
                f.write(f"{h} {root} {entry} {base} {stride} {vc * 4} {pc * 4} {voff * 4 if voff is not None else -1} "
                        f"{poff * 4 if poff is not None else -1} {pscale} {c['records']} {c['max_v']} {c['max_p']} {c['fit64']}\n")
        print(f"layout table: {table} ({len(rows)} rows)")
    for h in sorted(seen_entries):
        print(f"{h}: table entries seen {sorted(seen_entries[h])}")


if __name__ == "__main__":
    main()
