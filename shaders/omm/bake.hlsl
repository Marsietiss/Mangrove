// LARP_RT_OMM: the card's bake of opacity micromaps for 6d7fe7745ab9c6d8 (RaytraceVBuffer ... Mixed_WithFar).
//
// This text is not a shader of its own: apps/larp/build.rs puts it in a COPY of
// shaders/replace/6d7fe7745ab9c6d8.compute.hlsl, before `comp_main`, and starts `comp_main` with the
// call at the end of this file, so that the bake runs inside a dispatch of that program with that program's
// bindings (the material record table, the mesh and coordinate buffers and the textures are reachable only
// through them). The copy is compiled into `target/shader-replace-omm/`; the shader the layer loads
// without LARP_RT_OMM is the unchanged one in `target/shader-replace/`.
//
// What it reproduces, statement for statement, is the candidate body of that file (its alpha test and
// the reads that lead to it): the record at (geometry + contribution) * 116 (flags dword 0, mesh buffer
// +12, coordinate buffer +16, texture +52, scale and offset +68), the primitive's three vertex indices
// from the mesh buffer, their coordinates from the coordinate buffer, the interpolation with the
// barycentrics of the hit (x weighs the second vertex, y the third), the record's scale and offset, and
// `0.1 <= tex.SampleLevel(...).w`. It differs in asking, per micro-triangle, "is this decided the same
// way for every sample the body can take" (crates/larp-gpu/src/omm/classify.rs holds the rule, with its
// tests; the constants below are the same numbers and a test of the crate compares them):
//   opaque: the least alpha over every texel a bilinear sample in the micro-triangle's box can touch, at
//           every level of detail the body can pick, is at least 0.1 + 0.004;
//   transparent: (mode 1 only) the greatest is below 0.1 - 0.004;
//   else unknown (the body decides as before). A box reaching the texture's edge, with more than 40 x 40
//   texels at a level, or not finite is unknown.
//
// The mailbox, in the layer's counts buffer (rt_counts) from byte OMM_AT_BYTES, written by the layer
// before a bake dispatch and cleared after it (dword 0 is the magic only while a bake runs):
//   0 magic  1 byte of rt_pool where the items are  2 items  3 primitives in all  4 byte of rt_pool where
//   the micromaps are written  5 level  6 mode (1: transparent allowed)  7 the first result slot of the batch
// An item is 16 bytes in rt_pool: geometry index, instance contribution, primitives, first primitive of the
// item in the batch. The result of item i is three dwords at OMM_AT_BYTES + 128 + 16 * i + 4: micro-triangles
// found opaque, transparent, unknown (added by atomics; the layer reads them once they add up). The
// slot of item i is slot (mailbox dword 7) + i of the results area: batches in flight use runs of slots
// of their own.

#define OMM_MAGIC 0x4F4D4D31u
#define OMM_AT_BYTES 34064u
#define OMM_RESULTS_AT 128u
#define OMM_RBASE_AT 28u
#define OMM_THRESHOLD 0.1f
#define OMM_MARGIN 0.004f
#define OMM_UV_PAD 0.00006103515625f
#define OMM_BOX_CAP 1600u
// micromap entry states
#define OMM_TRANSPARENT 0u
#define OMM_OPAQUE 1u
#define OMM_UNKNOWN 3u

uint omm_even_bits(uint x)
{
    x &= 0x55555555u;
    x = (x | (x >> 1u)) & 0x33333333u;
    x = (x | (x >> 2u)) & 0x0f0f0f0fu;
    x = (x | (x >> 4u)) & 0x00ff00ffu;
    x = (x | (x >> 8u)) & 0x0000ffffu;
    return x;
}

uint omm_prefix_xor(uint x)
{
    x ^= x >> 1u;
    x ^= x >> 2u;
    x ^= x >> 4u;
    x ^= x >> 8u;
    return x;
}

// The corners (x, y barycentrics of the hit) of entry `index` of a micromap of `level` (curve.rs, `corners`).
void omm_corners(uint index, uint level, out float2 c0, out float2 c1, out float2 c2)
{
    uint b0 = omm_even_bits(index);
    uint b1 = omm_even_bits(index >> 1u);
    uint fx = omm_prefix_xor(b0);
    uint fy = omm_prefix_xor(b0 & ~b1);
    uint t = fy ^ b1;
    uint u = (fx & ~t) | (b0 & ~t) | (~b0 & ~fx & t);
    uint v = fy ^ b0;
    uint w = (~fx & ~t) | (b0 & ~t) | (~b0 & fx & t);
    uint mask = (1u << level) - 1u;
    uint iu = u & mask;
    uint iv = v & mask;
    uint iw = w & mask;
    bool upright = ((iu ^ iv ^ iw) & 1u) != 0u;
    if (!upright)
    {
        iu += 1u;
        iv += 1u;
    }
    float step = 1.0f / float(1u << level);
    float x = float(iu) * step;
    float y = float(iv) * step;
    float d = upright ? step : -step;
    c0 = float2(x, y);
    c1 = float2(x + d, y);
    c2 = float2(x, y + d);
}

// The state of the micro-triangle whose coordinates (already through the record's scale and offset) are
// uv0, uv1, uv2 (classify.rs, `classify`).
uint omm_classify(Texture2D<float4> tex, uint w, uint h, uint levels, float2 uv0, float2 uv1, float2 uv2,
                  bool fixed_three, bool allow_transparent)
{
    if (!(isfinite(uv0.x) && isfinite(uv0.y) && isfinite(uv1.x) && isfinite(uv1.y) && isfinite(uv2.x) && isfinite(uv2.y)))
        return OMM_UNKNOWN;
    float2 lo = min(uv0, min(uv1, uv2));
    float2 hi = max(uv0, max(uv1, uv2));
    uint last = levels - 1u;
    uint highest;
    if (fixed_three)
    {
        highest = min(3u, last);
    }
    else
    {
        uint m = max(1u, min(w, h));
        uint lg = firstbithigh(m);
        uint ceil_log2 = ((m & (m - 1u)) == 0u) ? lg : lg + 1u;
        highest = min(ceil_log2 > 6u ? ceil_log2 - 6u : 0u, last);
    }
    uint first = fixed_three ? highest : 0u;
    float min_a = 3.402823e38f;
    float max_a = -3.402823e38f;
    for (uint mip = first; mip <= highest; ++mip)
    {
        float mw = float(max(w >> mip, 1u));
        float mh = float(max(h >> mip, 1u));
        float x0 = floor((lo.x - OMM_UV_PAD) * mw - 0.5f);
        float x1 = floor((hi.x + OMM_UV_PAD) * mw - 0.5f) + 1.0f;
        float y0 = floor((lo.y - OMM_UV_PAD) * mh - 0.5f);
        float y1 = floor((hi.y + OMM_UV_PAD) * mh - 0.5f) + 1.0f;
        if (x0 < 0.0f || y0 < 0.0f || x1 > mw - 1.0f || y1 > mh - 1.0f)
            return OMM_UNKNOWN;
        uint ux0 = uint(x0), ux1 = uint(x1), uy0 = uint(y0), uy1 = uint(y1);
        if ((ux1 - ux0 + 1u) * (uy1 - uy0 + 1u) > OMM_BOX_CAP)
            return OMM_UNKNOWN;
        for (uint y = uy0; y <= uy1; ++y)
        {
            for (uint x = ux0; x <= ux1; ++x)
            {
                float a = tex.Load(int3(int(x), int(y), int(mip))).w;
                min_a = min(min_a, a);
                max_a = max(max_a, a);
            }
        }
    }
    if (min_a >= OMM_THRESHOLD + OMM_MARGIN)
        return OMM_OPAQUE;
    if (allow_transparent && max_a < OMM_THRESHOLD - OMM_MARGIN)
        return OMM_TRANSPARENT;
    return OMM_UNKNOWN;
}

// A vertex's coordinates from the coordinate buffer (heap slot uvslot): the body's reads.
float2 omm_vertex_uv(uint uvslot, uint index, uint fmt, uint base, uint stride)
{
    ByteAddressBuffer b = heap_srv_raw(NonUniformResourceIndex(uvslot));
    uint at = (((index << 8u) >> 8u) * stride) + base;
    if (fmt == 2u)
    {
        uint a = at >> 2u;
        return asfloat(uint2(b.Load<uint>(shifted(uvslot, a * 4)), b.Load<uint>(shifted(uvslot, (a + 1u) * 4))));
    }
    float scale = asfloat(b.Load<uint>(shifted(uvslot, (124u >> 2u) * 4)));
    uint q = b.Load<uint>(shifted(uvslot, (min(at, 2147483584u) >> 2u) * 4));
    float s0 = float(int(uint(int((q & 65535u) << 16u) >> int(16u)))) / 32767.0f;
    float s1 = float(int(uint(int(((q >> 16u) & 65535u) << 16u) >> int(16u)))) / 32767.0f;
    return float2(scale * max(s0, -1.0f), scale * max(s1, -1.0f));
}

void omm_bake(uint thread)
{
    uint n_items = rt_counts.Load(OMM_AT_BYTES + 8u);
    uint total = rt_counts.Load(OMM_AT_BYTES + 12u);
    if (thread >= total)
        return;
    uint items_at = rt_counts.Load(OMM_AT_BYTES + 4u);
    uint out_at = rt_counts.Load(OMM_AT_BYTES + 16u);
    uint level = rt_counts.Load(OMM_AT_BYTES + 20u);
    uint rbase = rt_counts.Load(OMM_AT_BYTES + OMM_RBASE_AT);
    bool allow_transparent = rt_counts.Load(OMM_AT_BYTES + 24u) != 0u;
    uint it = 0u;
    uint4 item = uint4(0u, 0u, 0u, 0u);
    for (; it < n_items; ++it)
    {
        item = rt_pool.Load4(items_at + 16u * it);
        if (thread - item.w < item.z)
            break;
    }
    if (it >= n_items)
        return;
    uint prim = thread - item.w;
    uint entries = 1u << (2u * level);
    uint bytes = entries >> 2u;
    uint out_base = out_at + thread * bytes;
    // The record table of the program (the same reads comp_main makes of its constants).
    uint4 cb1 = asuint(_67_m0[1u]);
    uint tl = _50.Load<uint>(((((cb1.x + 576u) >> 5u) << 2u) >> 2u) * 4 + 0);
    uint s_rec = min(tl, NULL_SLOT);
    ByteAddressBuffer rec = heap_srv_raw(s_rec);
    uint sh = view_shifts.Load<uint>(min(s_rec, 2097151u) * 4);
    uint geom = ((item.x << 8u)) >> 8u;
    uint r24 = min(((geom + (16777215u & item.y)) * 116u), 2147483584u);
    uint flags = rec.Load<uint>(shifted_by(sh, (r24 >> 2u) * 4 + 0));
    uint counts_opaque = 0u, counts_transparent = 0u, counts_unknown = 0u;
    // Not the plain alpha path (the body does more than decide, or does not test): all unknown.
    if ((flags & (4096u | 2048u | 245760u | 512u)) != 0u)
    {
        for (uint dw = 0u; dw < (bytes >> 2u); ++dw)
            rt_pool.Store(out_base + 4u * dw, 0xFFFFFFFFu);
        counts_unknown = entries;
    }
    else
    {
        uint r14 = (geom + (16383u & item.y)) * 116u;
        uint4 sb = uint4(rec.Load<uint>(shifted_by(sh, ((r14 + 68u) >> 2u) * 4 + 0)),
                         rec.Load<uint>(shifted_by(sh, (((r14 + 68u) >> 2u) + 1u) * 4 + 0)),
                         rec.Load<uint>(shifted_by(sh, (((r14 + 68u) >> 2u) + 2u) * 4 + 0)),
                         rec.Load<uint>(shifted_by(sh, (((r14 + 68u) >> 2u) + 3u) * 4 + 0)));
        float4 so = asfloat(sb);
        uint mesh_slot = min(((rec.Load<uint>(shifted_by(sh, ((r14 + 12u) >> 2u) * 4 + 0))) << 5u) >> 5u, TITLE_LIMIT);
        uint uv_slot = min(((rec.Load<uint>(shifted_by(sh, ((r14 + 16u) >> 2u) * 4 + 0))) << 5u) >> 5u, TITLE_LIMIT);
        bool swap = 1u == (1u & (rec.Load<uint>(shifted_by(sh, ((r14 + 4u) >> 2u) * 4 + 0)) >> 6u));
        uint tex_slot = min(((rec.Load<uint>(shifted_by(sh, ((r14 + 52u) >> 2u) * 4 + 0))) << 5u) >> 5u, TITLE_LIMIT);
        bool fixed_three = 3u == (7u & flags);
        ByteAddressBuffer mesh = heap_srv_raw(NonUniformResourceIndex(mesh_slot));
        float2 hdr = asfloat(uint2(mesh.Load<uint>(shifted(mesh_slot, 0)), mesh.Load<uint>(shifted(mesh_slot, 4))));
        uint a0 = ((asuint(hdr.x) << 4u) & 2097136u) | 12u;
        uint w47 = mesh.Load<uint>(shifted(mesh_slot, (min(((prim << 2u) + a0), 2147483584u) >> 2u) * 4));
        uint b52 = (12u + (32752u & (w47 >> 17u))) >> 2u;
        float2 h59 = asfloat(uint2(mesh.Load<uint>(shifted(mesh_slot, b52 * 4)), mesh.Load<uint>(shifted(mesh_slot, (b52 + 1u) * 4))));
        uint base72 = (a0 + (asuint(hdr.y) << 2u)) + ((((asuint(h59.x) << 2u) & 65536u) | (65535u & asuint(h59.y))) << 1u);
        uint ad0 = base72 + (254u & (w47 << 1u));
        uint ad1 = base72 + (254u & (w47 >> 6u));
        uint ad2 = base72 + (254u & (w47 >> 13u));
        uint q0 = mesh.Load<uint>(shifted(mesh_slot, (min((2147483644u & ad0), 2147483584u) >> 2u) * 4));
        uint q1 = mesh.Load<uint>(shifted(mesh_slot, (min((2147483644u & ad1), 2147483584u) >> 2u) * 4));
        uint q2 = mesh.Load<uint>(shifted(mesh_slot, (min((2147483644u & ad2), 2147483584u) >> 2u) * 4));
        uint i0 = (1u == (1u & (ad0 >> 1u))) ? (q0 >> 16u) : (65535u & q0);
        uint i1 = (1u == (1u & (ad1 >> 1u))) ? (q1 >> 16u) : (65535u & q1);
        uint i2 = (1u == (1u & (ad2 >> 1u))) ? (q2 >> 16u) : (65535u & q2);
        ByteAddressBuffer uvb = heap_srv_raw(NonUniformResourceIndex(uv_slot));
        uint fmtw = uvb.Load<uint>(shifted(uv_slot, 12u));
        uint fmt = 15u & fmtw;
        uint ubase = 33554428u & (fmtw >> 7u);
        uint stride = ((60u & (fmtw >> 3u)) << 8u) >> 8u;
        // The vertices the body weighs by (1 - x - y), x and y.
        float2 uvF = omm_vertex_uv(uv_slot, swap ? i2 : i0, fmt, ubase, stride);
        float2 uvS = omm_vertex_uv(uv_slot, i1, fmt, ubase, stride);
        float2 uvT = omm_vertex_uv(uv_slot, swap ? i0 : i2, fmt, ubase, stride);
        // The record's scale and offset of the interpolated coordinate.
        uvF = float2(so.x * uvF.x + so.z, so.y * uvF.y + so.w);
        uvS = float2(so.x * uvS.x + so.z, so.y * uvS.y + so.w);
        uvT = float2(so.x * uvT.x + so.z, so.y * uvT.y + so.w);
        Texture2D<float4> tex = heap_tex2d(NonUniformResourceIndex(tex_slot));
        uint tw, th, tl_levels;
        tex.GetDimensions(0u, tw, th, tl_levels);
        for (uint dw = 0u; dw < (bytes >> 2u); ++dw)
        {
            uint word = 0u;
            for (uint k = 0u; k < 16u; ++k)
            {
                uint e = dw * 16u + k;
                float2 c0, c1, c2;
                omm_corners(e, level, c0, c1, c2);
                float2 p0 = uvF + c0.x * (uvS - uvF) + c0.y * (uvT - uvF);
                float2 p1 = uvF + c1.x * (uvS - uvF) + c1.y * (uvT - uvF);
                float2 p2 = uvF + c2.x * (uvS - uvF) + c2.y * (uvT - uvF);
                uint s = omm_classify(tex, tw, th, tl_levels, p0, p1, p2, fixed_three, allow_transparent);
                word |= s << (2u * k);
                counts_opaque += (s == OMM_OPAQUE) ? 1u : 0u;
                counts_transparent += (s == OMM_TRANSPARENT) ? 1u : 0u;
                counts_unknown += (s == OMM_UNKNOWN) ? 1u : 0u;
            }
            rt_pool.Store(out_base + 4u * dw, word);
        }
    }
    uint was;
    uint res = OMM_AT_BYTES + OMM_RESULTS_AT + 16u * (rbase + it) + 4u;
    rt_counts.InterlockedAdd(res, counts_opaque, was);
    rt_counts.InterlockedAdd(res + 4u, counts_transparent, was);
    rt_counts.InterlockedAdd(res + 8u, counts_unknown, was);
}
// ---- the call comp_main starts with (build.rs puts it there) ----
//   if (rt_counts.Load(OMM_AT_BYTES) == OMM_MAGIC) { omm_bake(gl_WorkGroupID.x * 32u + gl_LocalInvocationIndex); return; }
