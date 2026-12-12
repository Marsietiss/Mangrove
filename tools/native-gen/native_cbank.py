"""DC-NATIVE-3: a hoisted decompile of a translated program (hoist.py's group-shared form) -> a native program
for crates/larp-gpu/src/native.rs with its dispatch-uniform values in a CONSTANT BUFFER.

Why (the route, sec. 2 of notes/current/DC-NATIVE-3.md): the volumetric gathers (CS_Gather_Classified_*) are
register-bound (168 registers, 12 warps a unit: LARP-SHADER-2 / VK-SPIRV-1, MEASURED) and latency-bound on the
march's dependent reads (VOLFOG-REWRITE-1). Of their ~170 live values, ~89 are dispatch-uniform (LARP-SHADER-2,
MEASURED in the DXIL). Held per thread (the translation) they take vector registers; in group-shared memory
(hoist.py's form, LARP-SHADER-1: 0.89-0.91x) each use is an LDS read in the march's dependent chain; in
registers (0.84x) they raise the count further. A constant buffer read at a literal offset can live in the
card's uniform registers / constant operands instead (GUESS for this driver: the device timing decides), so
the register count can fall without adding a dependent read.

What it writes (one file, every variant by define; build.rs markers `// native: prepass`, `// native: all-gis`,
`// native: texel-check`):
- NATIVE_PREPASS: one thread computes the hoisted prologue (the translation's own statements, copied by
  hoist.py) and stores every value the march reads into the scratch region the layer hands it (a raw UAV
  slot in user-data dword NATIVE_KONST_DWORD);
- default (`1`, `check`): the main program, every hoisted value read from a heap ConstantBuffer (the same
  region, a CBV slot in the same dword); no prologue, no group barrier;
- NATIVE_EXACT (`exact`, `check-exact`): hoist.py's group-shared form unchanged (LARP-SHADER-1's route): the
  control that isolates the constant-buffer effect; no prepass;
- NATIVE_CHECK: every texel store goes through native_check.hlsli (translation first, compare in place,
  restore); a store whose value reads the same target (read-modify-write) is NOT compared in check mode
  (its title value already went through the translation: comparing would apply the change twice); the
  device differential compares it;
- NATIVE_PLANTED (device test only): 1 = the prepass flips the lowest bit of every value it stores (a
  constant-buffer fault); 2 = the first compared 2-D store's value is halved.
Tolerance: bit for bit (NATIVE_TOL_REL / _ABS 0): the arithmetic is the translation's, statement for statement
(restore.py marks every float precise; build.rs compiles every variant -Gis for this file).

usage: native_cbank.py hoisted-lds.hlsl out.hlsl --hash <16 hex> --name "<program name>" [--class N]
"""
import re
import sys

src_path, out_path = sys.argv[1], sys.argv[2]
args = sys.argv[3:]
hash16 = args[args.index("--hash") + 1]
name = args[args.index("--name") + 1] if "--name" in args else ""
klass = args[args.index("--class") + 1] if "--class" in args else None

KONST_DWORD = 6        # ud[1].z: read by no translation of these programs (user data 4, 5, 7)
CHECK_DWORD = 3        # ud[0].w: idem
MAX_DWORDS = 1024      # native.rs KONST_BYTES / 4

lines = open(src_path, encoding="utf-8").read().split("\n")

gs = next(i for i, l in enumerate(lines) if re.match(r"^groupshared uint march_k\[(\d+)\];$", l))
n_lds = int(re.match(r"^groupshared uint march_k\[(\d+)\];$", lines[gs]).group(1))
cm = next(i for i, l in enumerate(lines) if re.match(r"^void comp_main\(\)$", l))
assert lines[cm + 1] == "{", "comp_main's body opens on the next line"
first = cm + 2
if lines[first].strip().startswith("// Dispatch-uniform"):
    first += 1
bar = next(i for i in range(first, len(lines)) if lines[i].strip() == "GroupMemoryBarrierWithGroupSync();")
entry = next(i for i, l in enumerate(lines) if re.match(r"^void main\(SPIRV_Cross_Input stage_input\)$", l))
# comp_main ends at the last "}" before the entry's attributes.
attrs = entry
while lines[attrs - 1].startswith("["):
    attrs -= 1
cm_end = max(i for i in range(bar, attrs) if lines[i] == "}")

head = lines[:gs]
mid = lines[gs + 1:cm]            # helpers between the group-shared array and comp_main
prologue = lines[first:bar]
body = lines[bar + 1:cm_end]      # comp_main after the barrier (without its closing brace)
entry_lines = lines[attrs:]

DECL = re.compile(r"^\s*(?:precise\s+)?(bool|int|uint|float)([234]?)\s+(u_\d+)\s*=")
types = {}
for l in prologue:
    m = DECL.match(l)
    if m:
        types[m.group(3)] = (m.group(1), int(m.group(2) or 1))

body_text = "\n".join(body)
kept = sorted(set(re.findall(r"\bu_\d+\b", body_text)), key=lambda s: int(s[2:]))
for u in kept:
    assert u in types, "a hoisted value of an unknown type: %s" % u

# Dwords: march_k first (hoist.py's numbering), then the values the body names directly.
alloc = {}
at = n_lds
for u in kept:
    alloc[u] = at
    at += types[u][1]
n_dwords = at
assert n_dwords <= MAX_DWORDS, "%d dwords: past the region (%d)" % (n_dwords, MAX_DWORDS)
n4 = (n_dwords + 3) // 4
COMP = "xyzw"


def read_expr(u):
    ty, n = types[u]
    parts = []
    for c in range(n):
        k = "KONST(%du)" % (alloc[u] + c)
        parts.append({"uint": k, "int": "asint(%s)" % k, "float": "asfloat(%s)" % k, "bool": "(%s != 0u)" % k}[ty])
    if n == 1:
        return "(" + parts[0] + ")"
    return "%s%d(%s)" % (ty, n, ", ".join(parts))


def store_exprs(u):
    ty, n = types[u]
    out = []
    for c in range(n):
        v = u if n == 1 else "%s.%s" % (u, COMP[c])
        out.append((alloc[u] + c, {"uint": v, "int": "asuint(%s)" % v, "float": "asuint(%s)" % v,
                                    "bool": "(%s ? 1u : 0u)" % v}[ty]))
    return out


# --- the texel stores: check-mode wrappers -------------------------------------------------------------------
def balanced(text, i, open_c, close_c):
    """index just past the bracket that closes the one at text[i]"""
    assert text[i] == open_c
    depth = 0
    for j in range(i, len(text)):
        depth += (text[j] == open_c) - (text[j] == close_c)
        if depth == 0:
            return j + 1
    raise ValueError("unbalanced")


STORE = re.compile(r"^(\s*)(heap_rwtex([23])d)\(")
loaded_from = {}   # variable -> handle text it was loaded from (heap_rwtex2d(<h>)[...])
planted_done = set()   # the versions whose first compared 2-D store carries NATIVE_PLANT2
n_st = {"2": 0, "3": 0, "rmw": 0}


def wrap_store(line, version):
    """heap_rwtexNd(H)[P] = V;  ->  NATIVE_STN(heap_rwtexNd(H), P, V);"""
    global planted_done
    m = STORE.match(line)
    if not m:
        return line
    indent, fn, dim = m.group(1), m.group(2), m.group(3)
    h_open = m.end() - 1
    h_end = balanced(line, h_open, "(", ")")
    if h_end >= len(line) or line[h_end] != "[":
        return line                                  # a load, not a store
    p_end = balanced(line, h_end, "[", "]")
    rest = line[p_end:]
    sm = re.match(r"^ = (.*);$", rest)
    if not sm:
        return line                                  # a load in an expression
    handle = line[len(indent):h_end]
    coord = line[h_end + 1:p_end - 1]
    value = sm.group(1)
    rmw = handle in value or any(v for v, h in loaded_from.items() if h == handle and re.search(r"\b%s\b" % v, value))
    if rmw:
        macro = "NATIVE_ST_RMW"
        if version == "konst":
            n_st["rmw"] += 1
    else:
        macro = "NATIVE_ST%s" % dim
        if version == "konst":
            n_st[dim] += 1
        # Both bodies plant the same store, so the `exact` control has its own must-fail form too.
        if dim == "2" and version not in planted_done:
            planted_done.add(version)
            value = "NATIVE_PLANT2(%s)" % value
    return "%s%s(%s, %s, %s);" % (indent, macro, handle, coord, value)


def note_loads(line):
    m = re.match(r"^\s*(?:precise\s+)?float4 (_\d+) = (heap_rwtex2d\(_\d+\))\[", line)
    if m:
        loaded_from[m.group(1)] = m.group(2)


def wrapped(body_lines, version):
    loaded_from.clear()
    out = []
    for l in body_lines:
        note_loads(l)
        out.append(wrap_store(l, version))
    return out


# --- the two bodies -------------------------------------------------------------------------------------------
konst_body = []
for l in body:
    l = re.sub(r"\bmarch_k\[(\d+)\]", r"KONST(\1u)", l)
    l = re.sub(r"\bu_\d+\b", lambda m: read_expr(m.group(0)), l)
    konst_body.append(l)
assert "march_k" not in "\n".join(konst_body)
konst_body = wrapped(konst_body, "konst")
exact_body = wrapped(body, "exact")
assert planted_done == {"konst", "exact"}, "a body without its planted store"

prepass = []
for l in prologue:
    m = re.match(r"^(\s*)march_k\[(\d+)\] = (.*);$", l)
    if m:
        prepass.append("%skonst_store(%su, %s);" % (m.group(1), m.group(2), m.group(3)))
    else:
        prepass.append(l)
for u in kept:
    for k, e in store_exprs(u):
        prepass.append("    konst_store(%du, %s);" % (k, e))

# The entry: comp_main, then (check mode) the record.
entry_text = "\n".join(entry_lines)
assert "    comp_main();" in entry_text
entry_text = entry_text.replace(
    "    comp_main();",
    "    comp_main();\n#ifdef NATIVE_CHECK\n    check_finish(native_group_index);\n#endif",
)
# The check's flush takes the flat thread index from its own SV_GroupIndex parameter: the decompile of an
# 8 x 4 program declares only gl_LocalInvocationID (8bbcbda6), so gl_LocalInvocationIndex is not there.
assert "void main(SPIRV_Cross_Input stage_input)" in entry_text
entry_text = entry_text.replace(
    "void main(SPIRV_Cross_Input stage_input)",
    "void main(SPIRV_Cross_Input stage_input, uint native_group_index : SV_GroupIndex)",
)

hdr = [
    "// %s, compute: %s%s" % (hash16, name, " (class %s)" % klass if klass else ""),
    "// DC-NATIVE-3 native program, GENERATED by tools/native-gen/native_cbank.py from the decompile of this",
    "// program's translation (tools/native-gen/README.md: the steps). Do not edit by hand: regenerate.",
    "// Route: the translation's arithmetic, statement for statement, with its %d dispatch-uniform values"
    % n_dwords,
    "// (%d read by the march through hoist.py's dwords, %d named directly) computed ONCE per dispatch by a"
    % (n_lds, n_dwords - n_lds),
    "// one-thread prepass and read by the main program from a heap ConstantBuffer at literal offsets.",
    "//   1 / check            the constant-buffer form (prepass first; the slot in user-data dword %d)" % KONST_DWORD,
    "//   exact / check-exact  hoist.py's group-shared form (LARP-SHADER-1's route), the control; no prepass",
    "//   check modes          translation first, then this program compares every compared store in place, bit",
    "//                        for bit; %d read-modify-write stores are not compared there (the device test does)"
    % n_st["rmw"],
    "//   NATIVE_PLANTED       device test only: 1 flips two bits of every prepass value, 2 adds 1 to the first compared store (both forms; a halving was masked where the values are 0)",
    "// native: texel-check",
    "// native: prepass",
    "// native: all-gis",
    "",
]
# The head as hoist.py left it, minus its first comment line (the name is in ours).
head_lines = head[1:] if head and head[0].startswith("//") else head

defs = [
    "",
    "#ifndef NATIVE_PLANTED",
    "#define NATIVE_PLANTED 0",
    "#endif",
    "#define NATIVE_CHECK_DWORD %d" % CHECK_DWORD,
    "#define NATIVE_KONST_DWORD %d" % KONST_DWORD,
    "#define NATIVE_TOL_REL 0.0f",
    "#define NATIVE_TOL_ABS 0.0f",
    '#include "native_check.hlsli"',
    "",
    "#ifdef NATIVE_CHECK",
    "#define NATIVE_ST2(t, p, v) check_texel(t, p, v)",
    "#define NATIVE_ST3(t, p, v) check_texel3(t, p, v)",
    "#define NATIVE_ST_RMW(t, p, v) {}",
    "#else",
    "#define NATIVE_ST2(t, p, v) t[p] = v",
    "#define NATIVE_ST3(t, p, v) t[p] = v",
    "#define NATIVE_ST_RMW(t, p, v) t[p] = v",
    "#endif",
    "#if NATIVE_PLANTED == 2",
    "#define NATIVE_PLANT2(v) ((v) + 1.0f)",
    "#else",
    "#define NATIVE_PLANT2(v) (v)",
    "#endif",
    "",
    "uint konst_slot() { return min(ud[uint(NATIVE_KONST_DWORD) >> 2u][uint(NATIVE_KONST_DWORD) & 3u], NULL_SLOT); }",
    "",
]

out = hdr + head_lines + defs
out += [
    "#if defined(NATIVE_PREPASS)",
    "",
    "RWByteAddressBuffer konst_out() { RWByteAddressBuffer r = ResourceDescriptorHeap[konst_slot()]; return r; }",
    "void konst_store(uint k, uint v)",
    "{",
    "#if NATIVE_PLANTED == 1",
    "    v ^= 0x00400001u;",
    "#endif",
    "    konst_out().Store(k * 4u, v);",
    "}",
] + mid + [
    "[numthreads(1, 1, 1)]",
    "void main()",
    "{",
] + prepass + [
    "}",
    "",
    "#else",
    "",
    "#if defined(NATIVE_EXACT)",
    "groupshared uint march_k[%d];" % n_lds,
    "#else",
    "struct Konst { uint4 k[%d]; };" % n4,
    "ConstantBuffer<Konst> konst_cb() { ConstantBuffer<Konst> c = ResourceDescriptorHeap[konst_slot()]; return c; }",
    "#define KONST(i) konst_cb().k[(i) >> 2u][(i) & 3u]",
    "#endif",
] + mid + [
    "void comp_main()",
    "{",
    "#if defined(NATIVE_EXACT)",
] + prologue + ["    GroupMemoryBarrierWithGroupSync();"] + exact_body + [
    "#else",
] + konst_body + [
    "#endif",
    "}",
    "",
    entry_text,
    "#endif",
]
text = "\n".join(out)
if not text.endswith("\n"):
    text += "\n"
# The heap layout lives in shaders/replace/ (the DC-NATIVE-1/-2 sources include it that way): build.rs
# gives dxc no include path, so the include names it relative to shaders/native/.
text = text.replace('#include "view_heap_layout.hlsli"', '#include "../replace/view_heap_layout.hlsli"')
assert '#include "../replace/view_heap_layout.hlsli"' in text, "the heap layout include is missing"
open(out_path, "w", encoding="utf-8", newline="\n").write(text)
print("%s: %d dwords (%d group-shared, %d named), %d 2-D + %d 3-D stores compared, %d read-modify-write not"
      % (hash16, n_dwords, n_lds, n_dwords - n_lds, n_st["2"], n_st["3"], n_st["rmw"]))
