"""GPU-RECOMPILE-2 route 1: where a translated mesh program's live vertex / primitive counts come from.

The translation declares SetMeshOutputCounts(128, 128) and guards each export with
`icmp ugt i32 <count>, <thread>`: thread t writes vertex t only while t < vertex count, and
primitive t only while t < primitive count. This tool finds those two guards in a DXIL text dump
(`.ll`) and prints each count as an expression back to its loads, with the translation's
descriptor patterns folded:

- `ud[n]`            user-data dword n (cbuffer b0, register n/4, component n%4);
- `E(ud[n]+b)`       the table entry at byte b of the view table whose list offset is user-data dword n
                     (`t252` list dword ((ud[n]+b)>>5)), i.e. table entry b/32;
- `base(E(..))`      that entry's first byte in its view (the `t253` shift or, for bytes in the heap
                     view, the list word << 4);
- `LD[E(..)](off)`   a dword load through that entry's view at byte `off`.

Usage: python -I mesh_counts.py <file.Ms.ll> [...]   (prints one block per program)
"""
import re
import sys

DEF = re.compile(r"^\s*(%\d+) = (.*)$")


def parse(path):
    defs, lines = {}, []
    with open(path, encoding="utf-8", errors="replace") as f:
        for n, line in enumerate(f, 1):
            lines.append(line.rstrip("\n"))
            m = DEF.match(line)
            if m:
                defs[m.group(1)] = (n, m.group(2).split(" ; ")[0].strip())
    return defs, lines


ARG = r"(%\d+|-?\d+|true|false|undef)"


class Tracer:
    def __init__(self, defs, max_depth=40):
        self.d = defs
        self.max_depth = max_depth
        self.memo = {}

    def ops(self, text):
        return re.findall(ARG, text)

    def handle(self, v, depth):
        _, t = self.d.get(v, (0, ""))
        if "annotateHandle" in t:
            inner = re.search(r"%dx\.types\.Handle (%\d+)", t).group(1)
            return self.handle(inner, depth)
        m = re.search(r"ResBind \{ i32 (\d+), i32 \d+, i32 (\d+)", t)
        if "createHandleFromBinding" in t and m:
            slot, space = int(m.group(1)), int(m.group(2))
            return {252: "LIST", 253: "SHIFTS", 254: "MEMORY"}.get(slot, f"t{slot}s{space}")
        if "createHandleFromHeap" in t:
            idx = re.search(r"i32 218, i32 (%\d+|\d+)", t).group(1)
            return self.entry_of_heap(idx, depth)
        return f"H({v})"

    def entry_of_heap(self, idx, depth):
        # heap(UMin(select(word>>31 != 0, 606783, word), 999999)) -> the list word's entry
        _, t = self.d.get(idx, (0, ""))
        m = re.search(r"i32 40, i32 (%\d+), i32 999999", t)
        if m:
            _, s = self.d.get(m.group(1), (0, ""))
            sm = re.match(r"select i1 %\d+, i32 606783, i32 (%\d+)", s)
            if sm:
                return self.list_word(sm.group(1), depth)
        return f"heap({self.expr(idx, depth + 1)})"

    def list_word(self, word, depth):
        # word = bitcast(extract(rawBufferLoad(LIST, UMin(((ud+K)>>5)<<2, ..)))) -> E(ud+K)
        load = self.load_of(word)
        if load:
            h, off = load
            if self.handle(h, depth) == "LIST":
                return "E(" + self.list_offset(off, depth) + ")"
        return f"word({self.expr(word, depth + 1)})"

    def list_offset(self, off, depth):
        o = self.strip(off)
        _, t = self.d.get(o, (0, ""))
        m = re.match(r"shl i32 (%\d+), 2$", t)
        if m:
            _, t2 = self.d.get(m.group(1), (0, ""))
            m2 = re.match(r"lshr i32 (%\d+), 5$", t2)
            if m2:
                return self.expr(m2.group(1), depth + 1)
        return f"list@{self.expr(off, depth + 1)}"

    def load_of(self, v):
        _, t = self.d.get(v, (0, ""))
        m = re.match(r"bitcast float (%\d+) to i32", t)
        if m:
            v = m.group(1)
            _, t = self.d.get(v, (0, ""))
        m = re.match(r"extractvalue %dx\.types\.ResRet\.f32 (%\d+), (\d+)", t)
        if not m:
            return None
        _, t2 = self.d.get(m.group(1), (0, ""))
        m2 = re.search(r"rawBufferLoad\.f32\(i32 139, %dx\.types\.Handle (%\d+), i32 (%\d+|\d+)", t2)
        if not m2:
            return None
        k = int(m.group(2))
        off = m2.group(2)
        return (m2.group(1), off if k == 0 else (off, k))

    def strip(self, v):
        """UMin(x, 2147483584) and the add-overflow select of a byte offset -> x."""
        if isinstance(v, tuple):
            return v
        for _ in range(4):
            _, t = self.d.get(v, (0, ""))
            m = re.search(r"i32 40, i32 (%\d+), i32 2147483584", t)
            if m:
                v = m.group(1)
                continue
            m = re.match(r"select i1 (%\d+), i32 (%\d+|\d+), i32 (%\d+)$", t)
            if m:
                _, c = self.d.get(m.group(1), (0, ""))
                if re.match(rf"icmp ult i32 {m.group(3)}, ", c):
                    v = m.group(3)
                    continue
            break
        return v

    def base(self, v, depth):
        # select(word>>31, word<<4, LOAD[SHIFTS](UMin(word, 2097151)<<2)) -> base(E(..))
        _, t = self.d.get(v, (0, ""))
        m = re.match(r"select i1 %\d+, i32 (%\d+), i32 (%\d+)$", t)
        if m:
            _, s = self.d.get(m.group(1), (0, ""))
            sm = re.match(r"shl i32 (%\d+), 4$", s)
            ld = self.load_of(m.group(2))
            if sm and ld and self.handle(ld[0], depth) == "SHIFTS":
                return "base(" + self.list_word(sm.group(1), depth) + ")"
        return None

    def expr(self, v, depth=0):
        if not v.startswith("%"):
            return v
        if depth > self.max_depth:
            return "\u00b7"
        key = (v, self.max_depth - depth)
        if key in self.memo:
            return self.memo[key]
        n, t = self.d.get(v, (0, "?"))
        out = None
        b = self.base(v, depth)
        if b:
            out = b
        if out is None:
            ld = self.load_of(v)
            if ld:
                h, off = ld
                k = 0
                if isinstance(off, tuple):
                    off, k = off
                hd = self.handle(h, depth)
                o = self.expr(self.strip(off), max(depth + 1, self.max_depth - 5))
                out = f"LD[{hd}]({o}{'+' + str(4 * k) if k else ''})"
        if out is None:
            m = re.match(r"extractvalue %dx\.types\.CBufRet\.i32 (%\d+), (\d+)", t)
            if m:
                _, c = self.d.get(m.group(1), (0, ""))
                r = re.search(r"cbufferLoadLegacy\.i32\(i32 59, %dx\.types\.Handle %\d+, i32 (\d+)\)", c)
                if r:
                    out = f"ud[{int(r.group(1)) * 4 + int(m.group(2))}]"
        if out is None and "flattenedThreadIdInGroup" in t:
            out = "tid"
        if out is None and "groupId" in t:
            out = "gid"
        if out is None:
            m = re.match(r"call i32 @dx\.op\.waveReadLaneFirst\.i32\(i32 118, i32 (%\d+|\d+)\)", t)
            if m:
                out = "first(" + self.expr(m.group(1), depth + 1) + ")"
        if out is None:
            m = re.match(r"(add|sub|mul|and|or|xor|shl|lshr|ashr|udiv|urem) i32 (\S+), (\S+)$", t)
            if m:
                sym = {"add": "+", "sub": "-", "mul": "*", "and": "&", "or": "|", "xor": "^", "shl": "<<",
                       "lshr": ">>", "ashr": ">>a", "udiv": "/", "urem": "%"}[m.group(1)]
                a, c = m.group(2).rstrip(","), m.group(3)
                out = f"({self.expr(a, depth + 1)} {sym} {self.expr(c, depth + 1)})"
        if out is None:
            m = re.match(r"phi i32 (.*)$", t)
            if m:
                arms = re.findall(r"\[ (\S+), %\d+ \]", m.group(1))
                out = "phi{" + " | ".join(self.expr(a, depth + 1) for a in arms) + "}"
        if out is None:
            m = re.match(r"select i1 (%\d+), i32 (\S+), i32 (\S+)$", t)
            if m:
                out = f"sel({v}: {self.expr(m.group(2), depth + 1)} : {self.expr(m.group(3), depth + 1)})"
        if out is None:
            m = re.match(r"call i32 @dx\.op\.binary\.i32\(i32 (\d+), i32 (\S+), i32 (\S+)\)", t)
            if m:
                fn = {"39": "umax", "40": "umin", "37": "imax", "38": "imin"}.get(m.group(1), "op" + m.group(1))
                out = f"{fn}({self.expr(m.group(2).rstrip(','), depth + 1)}, {self.expr(m.group(3), depth + 1)})"
        if out is None:
            out = f"{v}<{t[:60]}>"
        self.memo[key] = out
        return out


def guards(defs, lines):
    """(vertex count value, primitive count value) of the export guards."""
    first_v = next(i for i, l in enumerate(lines) if "storeVertexOutput" in l and "call void" in l)
    emits = [i for i, l in enumerate(lines) if "call void @dx.op.emitIndices" in l]
    last_emit = emits[-1] if emits else None

    def guard_before(at):
        for i in range(at, max(0, at - 400), -1):
            m = re.match(r"\s*%\d+ = icmp ugt i32 (%\d+), (%\d+)$", lines[i].split(" ; ")[0])
            if m:
                return m.group(1), m.group(2), i + 1
        return None

    return guard_before(first_v), guard_before(last_emit) if last_emit else None


def main(paths):
    for p in paths:
        defs, lines = parse(p)
        tr = Tracer(defs, max_depth=int(__import__("os").environ.get("DEPTH", "12")))
        v, pr = guards(defs, lines)
        print(f"== {p.split('/')[-1].split(chr(92))[-1]}")
        for name, g in (("vertices", v), ("primitives", pr)):
            if not g:
                print(f"  {name}: NO GUARD FOUND")
                continue
            print(f"  {name} (line {g[2]}, thread {tr.expr(g[1])}): {tr.expr(g[0])}")


if __name__ == "__main__":
    main(sys.argv[1:])
