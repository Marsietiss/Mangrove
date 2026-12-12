"""CLI-translation decompile -> the launch form's view-index clamps (the null slot / heap view slot the
layer sets before translating, larp-shader emit/shader.rs set_view_heap_limit / set_view_title_limit):
- `uint _A = _B ? 1u : _C;` with `bool _B = (_C >> 31u) != 0u;` (a table entry that is a constant view:
  the heap's raw constant view, slot TITLE_LIMIT + 1, which is 1 with no title limit) ->
  `uint _A = min((_B ? HEAP_VIEW_SLOT : _C), NULL_SLOT);`
- every heap view's index clamped to NULL_SLOT in the heap_* helpers (the launch form clamps each index it
  reads from a table list; an index past the heap's end is undefined, so the clamp changes no valid read).
usage: launchform.py in.hlsl out.hlsl"""
import re, sys
t = open(sys.argv[1], encoding="utf-8").read()
bools = dict(re.findall(r"bool (_\d+) = \((_\d+) >> 31u\) != 0u;", t))
n = 0
def sub(m):
    global n
    a, b, c = m.group(1), m.group(2), m.group(3)
    assert bools.get(b) == c, (a, b, c)
    n += 1
    return "uint %s = min((%s ? HEAP_VIEW_SLOT : %s), NULL_SLOT);" % (a, b, c)
t = re.sub(r"uint (_\d+) = (_\d+) \? 1u : (_\d+);", sub, t)
assert not re.search(r"uint _\d+ = _\d+ \? 1u : _\d+;", t), "a heap-view select left"
t, k = re.subn(r"= ResourceDescriptorHeap\[i\];", "= ResourceDescriptorHeap[min(i, NULL_SLOT)];", t)
print("heap view selects", n, "helpers clamped", k)
open(sys.argv[2], "w", encoding="utf-8", newline="\n").write(t)
