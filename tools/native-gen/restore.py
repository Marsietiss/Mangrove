"""Restore a SPIRV-Cross HLSL decompile (dxil-spirv --ssbo-srv --ssbo-uav, then spirv-cross --hlsl
--shader-model 66) of a Larp translation to the replacement interface (shaders/replace/README.md):
heap arrays -> heap_*(i) helpers over ResourceDescriptorHeap, the user-data cbuffer -> ud[], t252 /
t253 -> table_lists / view_shifts, samplers -> sampN, the code table -> _75 (what hoist.py reads).

usage: restore.py in.hlsl out.hlsl --wave 32 --hash <hash16> --name "<program name>"
"""
import re
import sys

src = open(sys.argv[1], encoding="utf-8").read()
out_path = sys.argv[2]
args = sys.argv[3:]
wave = args[args.index("--wave") + 1] if "--wave" in args else None
hash16 = args[args.index("--hash") + 1] if "--hash" in args else "?"
name = args[args.index("--name") + 1] if "--name" in args else ""

HELPERS = {
    "ByteAddressBuffer": ("heap_bab", "ByteAddressBuffer"),
    "Buffer<float4>": ("heap_buf", "Buffer<float4>"),
    "Buffer<uint4>": ("heap_bufu", "Buffer<uint4>"),
    "Texture1D<float4>": ("heap_tex1d", "Texture1D<float4>"),
    "Texture2D<float4>": ("heap_tex2d", "Texture2D<float4>"),
    "Texture2D<uint4>": ("heap_tex2du", "Texture2D<uint4>"),
    "Texture2DArray<float4>": ("heap_tex2darr", "Texture2DArray<float4>"),
    "Texture3D<float4>": ("heap_tex3d", "Texture3D<float4>"),
    "Texture3D<uint4>": ("heap_tex3du", "Texture3D<uint4>"),
    "RWTexture2D<float4>": ("heap_rwtex2d", "RWTexture2D<float4>"),
    "RWTexture3D<float4>": ("heap_rwtex3d", "RWTexture3D<float4>"),
    "RWByteAddressBuffer": ("heap_rwbab", "RWByteAddressBuffer"),
}

lines = src.split("\n")
arrays = {}      # _N -> helper
used_helpers = {}
samplers = []
header_drop = set()
table_lists = view_shifts = cbuf = cbuf_member = code = None
for i, l in enumerate(lines):
    m = re.match(r"^(\S.*?) (_\d+)\[\] : register\(([tu])\d+, space0\);$", l)
    if m:
        ty, n = m.group(1), m.group(2)
        if ty not in HELPERS:
            sys.exit("unknown heap type %r" % ty)
        arrays[n] = HELPERS[ty][0]
        used_helpers[HELPERS[ty][0]] = HELPERS[ty][1]
        header_drop.add(i)
        continue
    m = re.match(r"^ByteAddressBuffer (_\d+) : register\(t(252|253), space1\);$", l)
    if m:
        if m.group(2) == "252":
            table_lists = m.group(1)
        else:
            view_shifts = m.group(1)
        header_drop.add(i)
        continue
    m = re.match(r"^(SamplerState|SamplerComparisonState) (_\d+) : register\(s(\d+), space0\);$", l)
    if m:
        samplers.append((m.group(1), m.group(2), int(m.group(3))))
        header_drop.add(i)
        continue
    m = re.match(r"^cbuffer (_\d+_\d+) : register\(b0, space0\)$", l)
    if m:
        cbuf = i
        mem = re.match(r"^\s*float4 (_\d+_m0)\[(\d+)\] : packoffset\(c0\);$", lines[i + 2])
        cbuf_member, cbuf_len = mem.group(1), mem.group(2)
        header_drop.update({i, i + 1, i + 2, i + 3})
        continue
    m = re.match(r"^static const uint (_\d+)\[\d+\] = ", l)
    if m:
        code = m.group(1)

body = "\n".join(l for i, l in enumerate(lines) if i not in header_drop)


def replace_indexed(text, arr, helper):
    """arr[expr] -> helper(expr), with nested brackets."""
    out = []
    pat = re.compile(r"\b%s\[" % re.escape(arr))
    pos = 0
    while True:
        m = pat.search(text, pos)
        if not m:
            out.append(text[pos:])
            return "".join(out)
        out.append(text[pos:m.start()])
        depth, j = 1, m.end()
        while depth:
            c = text[j]
            depth += (c == "[") - (c == "]")
            j += 1
        out.append("%s(%s)" % (helper, replace_indexed(text[m.end():j - 1], arr, helper)))
        pos = j


for arr, helper in arrays.items():
    body = replace_indexed(body, arr, helper)
if cbuf_member:
    n_asuint = len(re.findall(r"asuint\(%s\[" % cbuf_member, body))
    n_all = len(re.findall(r"\b%s\b" % cbuf_member, body))
    assert n_asuint == n_all, "user data read other than as uint4"
    body = re.sub(r"asuint\(%s\[([^\]]*)\]\)" % cbuf_member, r"ud[\1]", body)
if table_lists:
    body = re.sub(r"\b%s\b" % table_lists, "table_lists", body)
if view_shifts:
    body = re.sub(r"\b%s\b" % view_shifts, "view_shifts", body)
for kind, n, reg in samplers:
    body = re.sub(r"\b%s\b" % n, "samp%d" % reg, body)
if code:
    assert not re.search(r"\b_75\b", body.replace(code, "")), "_75 taken"
    body = re.sub(r"\b%s\b" % code, "_75", body)
# The translation's reads of 2-4 dwords at once (one rawBufferLoad, mask 3/7/15), which the decompile
# splits into one read a dword: back to one read.
VIEW = r"((?:heap_bab|heap_rwbab)\(_\d+\)|table_lists|view_shifts)"
wide = 0
for n in (4, 3, 2):
    parts = [r"%s\.Load<uint>\((_\d+) \* 4 \+ 0\)" % VIEW]
    for k in range(1, n):
        parts.append(r"\1\.Load<uint>\(\(\2 \+ %du\) \* 4 \+ 0\)" % k)
    pat = re.compile(r"uint%d\(%s\)" % (n, ", ".join(parts)))
    body, c = pat.subn(r"\1.Load<uint%d>(\2 * 4 + 0)" % n, body)
    wide += c
print("wide reads restored", wide)
# The heap's slots, as literals of the 1,000,000-view heap the translation was made for: the names of
# view_heap_layout.hlsli, so each heap variant gets its own.
HEAP = 1000000
names = {HEAP - 1: "NULL_SLOT", HEAP - 1 - 1 - (1 << 17) - (1 << 18): "TITLE_LIMIT",
         HEAP - 1 - (1 << 17) - (1 << 18): "HEAP_VIEW_SLOT"}
for value, nm in names.items():
    body, c = re.subn(r"\b%du\b" % value, nm, body)
    print(nm, c)
# Every float value precise, as the translation's are (no fast-math flag may reach a compare).
body = re.sub(r"^(\s+)(float|float2|float3|float4) (_\d+)", r"\1precise \2 \3", body, flags=re.M)
if wave:
    body = body.replace("[numthreads(", "[WaveSize(%s)]\n[numthreads(" % wave)

decl = ["// %s, compute: %s" % (hash16, name), "",
        '#include "view_heap_layout.hlsli"', ""]
first_static = body.index("static ")
pre = body[:first_static]
rest = body[first_static:]
# Insert the interface after the static values and the code table.
cut = rest.index("\n\n", rest.index("static const uint _75[")) if "static const uint _75[" in rest else rest.index("\n\n")
iface = ["", "cbuffer UserData : register(b0, space0) { uint4 ud[%s]; };" % (cbuf_len if cbuf_member else 2),
         "", "ByteAddressBuffer table_lists : register(t252, space1);",
         "ByteAddressBuffer view_shifts : register(t253, space1);", ""]
for kind, n, reg in sorted(samplers, key=lambda s: s[2]):
    iface.append("%s samp%d : register(s%d, space0);" % (kind, reg, reg))
iface.append("")
for helper, ty in used_helpers.items():
    iface.append("%s %s(uint i) { %s r = ResourceDescriptorHeap[i]; return r; }" % (ty, helper, ty))
text = "\n".join(decl) + pre + rest[:cut] + "\n" + "\n".join(iface) + rest[cut:]
open(out_path, "w", encoding="utf-8", newline="\n").write(text)
print("arrays", arrays, "samplers", len(samplers), "code", code)
