"""Hoist dispatch-uniform values out of the loops of a SPIRV-Cross HLSL compute program.

A declaration `T _N = expr;` is dispatch-uniform when expr uses only literals, the user data
(ud[...]), the code table (_75[...]), reads of read-only views (table_lists, view_shifts,
heap_bab(..).Load, heap_buf(..).Load, the constant-view helper) and other dispatch-uniform
values, through pure operators and functions. Every such value that is declared inside a
loop is computed once at the start of comp_main (`u_N`, a copy of its statement), before
any branch; scalars of 32 bits go through group-shared dwords `march_k[]` (one barrier), and
the declaration in the loop becomes a read of it. Reads of read-only views are bounded (the
code's own clamps; past a view's end a read is 0), so computing them where the program may
not have reached is harmless.

usage: hoist.py in.hlsl out.hlsl [--registers] [--slots-only]   (--registers: keep every hoisted value in
a register instead of group-shared memory)
"""
import re
import sys

src = open(sys.argv[1], encoding="utf-8").read().splitlines()
registers = "--registers" in sys.argv
# --slots-only: hoist only the integer values made without a view's data (the slots and offsets read from
# t252 / t253 and the user data: the dependent chain before each of the loops' reads), not the data.
slots_only = "--slots-only" in sys.argv

DECL = re.compile(r"^(\s*)(precise\s+)?(bool|int|uint|float|int[234]|uint[234]|float[234])\s+(_\d+)\s*=\s*(.*);\s*$")
ASSIGN = re.compile(r"^\s*(_\d+)(\.\w+|\[[^\]]*\])?\s*([-+*/%|&^]|<<|>>)?=(?!=)")
NAKED = re.compile(r"^\s*(bool|int|uint|float|int[234]|uint[234]|float[234])\s+(_\d+)\s*;\s*$")
PURE_FUNCS = {
    "min", "max", "asuint", "asfloat", "asint", "uint", "int", "float", "uint2", "uint3", "uint4",
    "int2", "int3", "int4", "float2", "float3", "float4", "bool", "abs", "clamp", "firstbithigh",
    "firstbitlow", "countbits", "reversebits", "f32tof16", "f16tof32", "rcp", "sqrt", "rsqrt", "exp2",
    "log2", "frac", "floor", "ceil", "round", "trunc", "saturate", "dot", "mad", "isnan", "isinf",
    "sign", "select", "any", "all", "spvSelect", "max_zero", "table_cbv",
}
READS = ("table_lists.Load", "view_shifts.Load")
VIEW_READ = re.compile(r"heap_(bab|buf)\(")

# Where the body of comp_main starts and ends.
start = next(i for i, l in enumerate(src) if re.match(r"\s*void comp_main\(\)", l))
open_line = start + 1
assert src[open_line].strip() == "{", src[open_line]
depth = 0
end = None
loop_depth = [0] * len(src)
stack = []  # per open brace: is it a loop body
pending_loop = False
for i in range(open_line, len(src)):
    s = src[i].strip()
    if re.match(r"(for|while)\s*\(", s) or s == "do":
        pending_loop = True
    loop_depth[i] = sum(stack)
    for ch in s:
        if ch == "{":
            stack.append(1 if pending_loop else 0)
            pending_loop = False
        elif ch == "}":
            stack.pop()
    if not stack:
        end = i
        break
mutable = set()
for l in src[open_line:end]:
    m = ASSIGN.match(l)
    if m and not DECL.match(l):
        mutable.add(m.group(1))
    m = NAKED.match(l)
    if m:
        mutable.add(m.group(2))

decls = {}
order = []
for i in range(open_line, end):
    m = DECL.match(src[i])
    if m:
        name = m.group(4)
        decls[name] = (i, m.group(2) or "", m.group(3), m.group(5))
        order.append(name)

uniform = set()


def pure(expr):
    """Whether expr uses only uniform values, literals and reads of read-only views."""
    e = expr
    for r in READS:
        e = e.replace(r, " ")
    e = VIEW_READ.sub(" ", e)
    e = re.sub(r"\.Load(<\w+>)?\(", "(", e)
    e = re.sub(r"\bud\[", "[", e)
    e = re.sub(r"\b_75\[", "[", e)
    for tok in re.findall(r"[A-Za-z_]\w*", e):
        if re.fullmatch(r"_\d+", tok):
            if tok not in uniform:
                return False
        elif tok in PURE_FUNCS or tok in ("u", "f", "x", "y", "z", "w", "xy", "xyz", "zw", "true", "false",
                                         "NULL_SLOT", "HEAP_VIEW_SLOT", "TITLE_LIMIT"):
            continue
        elif re.fullmatch(r"[xyzw]{1,4}", tok):
            continue
        elif re.fullmatch(r"\d*[eE]\d*|[0-9a-fA-FxX]+u?", tok):
            continue
        else:
            return False
    return True


changed = True
while changed:
    changed = False
    for n in order:
        if n in uniform or n in mutable:
            continue
        if pure(decls[n][3]):
            uniform.add(n)
            changed = True

inside = [n for n in order if n in uniform and loop_depth[decls[n][0]] > 0]
if slots_only:
    inside = [n for n in inside if decls[n][2] in ("uint", "int", "bool") and not VIEW_READ.search(decls[n][3])]
# A value the loops use: its uniform operands come with it.
needed = set()


def need(n):
    if n in needed:
        return
    needed.add(n)
    for tok in re.findall(r"_\d+", decls[n][3]):
        if tok in uniform:
            need(tok)


for n in inside:
    need(n)
hoisted = [n for n in order if n in needed]

out = src[: open_line + 1]
slots = {}
lines = []
for n in hoisted:
    _, prec, ty, expr = decls[n]
    e = re.sub(r"\b(_\d+)\b", lambda m: "u" + m.group(1) if m.group(1) in needed else m.group(1), expr)
    lines.append(f"    {prec}{ty} u{n} = {e};")
    if not registers and n in inside and ty in ("uint", "int", "float"):
        slots[n] = len(slots)
        conv = "asuint" if ty != "uint" else ""
        lines.append(f"    march_k[{slots[n]}] = {conv}(u{n});")
out += ["    // Dispatch-uniform values of the loops, once (hoist.py): {} values, {} through group-shared dwords.".format(len(hoisted), len(slots))]
out += lines
if slots:
    out += ["    GroupMemoryBarrierWithGroupSync();"]
for i in range(open_line + 1, end + 1):
    l = src[i]
    m = DECL.match(l)
    if m and m.group(4) in inside:
        n = m.group(4)
        ty = m.group(3)
        if n in slots:
            conv = {"uint": "", "int": "asint", "float": "asfloat"}[ty]
            l = f"{m.group(1)}{ty} {n} = {conv}(march_k[{slots[n]}]);"
        else:
            # Copy, not reference: a uniform vector or bool kept in a register.
            l = f"{m.group(1)}{ty} {n} = u{n};"
    out.append(l)
out += src[end + 1 :]
text = "\n".join(out) + "\n"
if slots:
    text = text.replace("void comp_main()", f"groupshared uint march_k[{len(slots)}];\n\nvoid comp_main()", 1)
open(sys.argv[2], "w", encoding="utf-8").write(text)
print(f"hoisted {len(hoisted)} values ({len(inside)} declared in loops, {len(slots)} in group-shared dwords); uniform {len(uniform)} of {len(order)} declarations", file=sys.stderr)
