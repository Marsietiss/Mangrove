import sys, struct
book, out = sys.argv[1:3]; names = sys.argv[3:]
d = open(book,'rb').read()
for nm in names:
    at = d.find(nm.encode())
    while at >= 0:
        s = d.rfind(b"DXBC", 0, at)
        size = struct.unpack_from('<I', d, s+24)[0]
        if s + size > at:
            fn=f"{out}/{nm.strip('_')}.cdxil"; open(fn,'wb').write(d[s:s+size]); print(nm, hex(s), size)
        at = d.find(nm.encode(), at+1)
