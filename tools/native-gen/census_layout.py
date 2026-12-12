"""GPU-RECOMPILE-2 route 1: decode `mesh_repack census` lines (LARP_MESH_REPACK=census) into
the per-program geometry-blob layout the repack needs.

What the m-census run (12-11) showed (MEASURED, this script): each hot mesh program's root SRV is
a geometry blob whose first 32 dwords are a header. Dwords 0..22 are stream entries, each
`(offset_in_2_byte_units << 8) | format`, 0 = no stream; dword 23 and on: flags and floats
(bounds). The vertex streams have equal sizes and end exactly at the buffer's end (checked per
buffer below); the first stream (dword 0) starts right after the header (byte 128 / 96).

Usage: python -I census_layout.py <log> [--all]   (hot programs only unless --all)
Prints one row per (program, buffer size): the stream table, whether the equal-stride / ends-at-
size checks hold, and the stream before the vertex streams (the meshlet candidate: format, size).
"""
import re
import sys
from collections import defaultdict

LINE = re.compile(r"mesh_repack census (\w+)( PLANTED-CONTROL)? groups=(\S+) hot=(\w+) user_data\[(\d+)\]=\[([^\]]*)\](.*)")
BUF = re.compile(r"srv\(param=(\d+),slot=(\d+)\) va=(0x[0-9a-f]+) size=(\d+).*?first(\d+)=\[([^\]]*)\]")


def streams(d):
    out = []
    for k in range(min(23, len(d))):
        v = d[k]
        if v:
            out.append((k, (v >> 8) * 2, v & 0xFF))
    return out


def check(d, size):
    s = streams(d)
    if not s:
        return s, "no stream entries", None
    offs = sorted(set(o for _, o, _ in s))
    gaps = [b - a for a, b in zip(offs, offs[1:])]
    # the vertex streams: the longest run of equal gaps ending where the last one ends
    note = []
    last = offs[-1]
    step = gaps[-1] if gaps else 0
    ends = last + step == size if step else False
    run = 1
    for g in reversed(gaps):
        if g == step:
            run += 1
        else:
            break
    first_vertex = offs[len(offs) - run] if gaps else offs[0]
    before = [o for o in offs if o < first_vertex]
    note.append(f"{run} equal streams of {step} B from byte {first_vertex}" + (" ending at the buffer's end" if ends else f" (end {last + step} != size {size})"))
    meshlet = None
    if before:
        o = before[-1]
        fmt = [f for _, oo, f in s if oo == o][0]
        meshlet = (o, first_vertex - o, fmt)
        note.append(f"lead stream(s) {before} ; last lead: byte {o}, {first_vertex - o} B, format {fmt:#x}")
    return s, "; ".join(note), meshlet


def main():
    path = sys.argv[1]
    every = "--all" in sys.argv
    rows = defaultdict(list)
    planted = 0
    lines = 0
    with open(path, encoding="utf-8", errors="replace") as f:
        for line in f:
            m = LINE.search(line)
            if not m:
                continue
            lines += 1
            if m.group(2):
                planted += 1
                continue
            h, groups, hot = m.group(1), m.group(3), m.group(4) == "true"
            if not hot and not every:
                continue
            for b in BUF.finditer(m.group(7)):
                size = int(b.group(4))
                d = [int(x) for x in b.group(6).split(",") if x.strip()]
                rows[h[:8]].append((size, groups, d, b.group(1)))
    print(f"census lines {lines}, PLANTED-CONTROL {planted} (0 = no in-game positive control in this run)")
    for h in sorted(rows):
        seen = set()
        for size, groups, d, param in rows[h]:
            if size in seen:
                continue
            seen.add(size)
            s, note, meshlet = check(d, size)
            hdr = d[23:32] if len(d) >= 32 else []
            print(f"{h} param={param} size={size} groups={groups} streams={[(k, o, hex(fmt)) for k, o, fmt in s]}")
            print(f"    {note}; header[23..32]={hdr}")


if __name__ == "__main__":
    main()
