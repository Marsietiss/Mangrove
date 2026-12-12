//! `LARP_MESH_REPACK` (MESH-ALLOC-2): cut the per-group VERTEX output reservation
//! 128 -> 64 — the dominant term of the mesh output allocation that caps achieved
//! occupancy at 6-9% (DC-ARCH-1 sec 5c, LARP-SHADER-2 B2, LARP-RQ-CARD-1 C4).
//!
//! `LARP_MESH_SPLIT_GROUPS` halves only the PRIMITIVE term: both its groups write all
//! 128 vertices, because a primitive's three indices name any local vertex `0..127`, so
//! a vertex-half split breaks cross-half references. The vertex term needs the DATA to
//! actually carry <=64 vertices a group. This module repacks each console meshlet into
//! sub-meshlets of <=64 vertices / <=64 primitives, remapping primitive indices into the
//! sub-meshlet's local `0..63` range and DUPLICATING shared vertices (a vertex referenced
//! by primitives in two sub-meshlets appears in both their unique-vertex lists, so both
//! compute the same position). The console program then runs unmodified at a 64/64
//! declaration: lane n writes vertex n / primitive n, and `emit_indices` culls an index
//! >= the declared 64 — exactly the range the repack guarantees.
//!
//! The repack is a pure DATA transform on the meshlet records (the kit's meshlet carries a
//! unique-vertex-index list, ms-meshlet-culling/render): same record stride, smaller counts,
//! remapped indices, duplicated vertex refs. The title's meshlet descriptor buffers are
//! placed buffers whose bytes the title CPU writes once at load and never changes
//! (pieces.rs), so a one-time pass at buffer creation is the natural instantiation; a
//! compute pre-pass is the alternative when the data is rewritten per frame.
//!
//! Default off: none of this runs, the translation is byte-identical. `census` runs the
//! connectivity census only (no declaration change), printing the per-meshlet numbers the
//! repack is driven by.
//!
//! Correctness invariant (unit-tested, and the device differential's criterion): the
//! multiset of global vertex triples the repacked sub-meshlets draw equals the original
//! meshlet's. A planted wrong remap (one index off) MUST break it.

use std::collections::HashMap;

/// The repack's per-sub-meshlet vertex / primitive ceiling (the declaration it drives).
pub const REPACK_MAX: u32 = 64;

/// Whether the per-program meshlet LAYOUT has been recovered, so the runtime can repack the
/// title's records and the 64/64 declaration is safe (the data carries <=64v/<=64p a group).
///
/// U_Lim (MESH-ALLOC-2): the layout is program-specific and multi-buffer — the console
/// program reads the counts from one scalar descriptor (e.g. 89a62261 at meshlet+12 from the
/// descriptor its user data 0xc0 names), the vertex attributes from another, the primitive
/// indices from a third (listing-hot4.txt). Recovering it per program on the title's real
/// data is the connectivity census run's job (`LARP_MESH_REPACK=census`). Until it is
/// recovered, the declaration is NOT lowered in a release build (the program keeps 128/128
/// and draws unchanged — never clips); the declaration machinery is device-verified under
/// `cfg(test)` (`occ_mesh_repack_declaration`) and the transform is unit-tested on controlled
/// data. This gate is what keeps the switch safe while the recovery is open.
pub fn layout_recovered() -> bool {
    false
}

/// A parsed console meshlet: `vertex_count` local vertices, each referencing a global
/// vertex id through the unique-vertex-index list (`vertex_refs`), and `primitive_count`
/// triangles naming three local vertex ids each (`indices`, 3 per primitive).
#[derive(Clone, Debug, Default)]
pub struct Meshlet {
    pub vertex_count: u32,
    pub primitive_count: u32,
    /// Global vertex id per local vertex; `len == vertex_count`.
    pub vertex_refs: Vec<u32>,
    /// Three local vertex ids per primitive; `len == 3 * primitive_count`.
    pub indices: Vec<u32>,
}

impl Meshlet {
    /// The global vertex triple of primitive `p` (what the card draws).
    fn tri(&self, p: usize) -> [u32; 3] {
        let b = 3 * p;
        [
            self.vertex_refs[self.indices[b] as usize],
            self.vertex_refs[self.indices[b + 1] as usize],
            self.vertex_refs[self.indices[b + 2] as usize],
        ]
    }
}

/// A repacked sub-meshlet: <=64 local vertices (global refs, shared ones duplicated across
/// sub-meshlets) and <=64 primitives whose indices are remapped to local `0..63`.
#[derive(Clone, Debug, Default)]
pub struct SubMeshlet {
    /// Global vertex id per local vertex; `len <= REPACK_MAX`.
    pub vertex_refs: Vec<u32>,
    /// Three local vertex ids (< `vertex_refs.len()`) per primitive; `len == 3 * prims`.
    pub indices: Vec<u32>,
}

impl SubMeshlet {
    pub fn vertex_count(&self) -> u32 {
        self.vertex_refs.len() as u32
    }
    pub fn primitive_count(&self) -> u32 {
        (self.indices.len() / 3) as u32
    }
    /// The global vertex triple of primitive `p`.
    fn tri(&self, p: usize) -> [u32; 3] {
        let b = 3 * p;
        [
            self.vertex_refs[self.indices[b] as usize],
            self.vertex_refs[self.indices[b + 1] as usize],
            self.vertex_refs[self.indices[b + 2] as usize],
        ]
    }
}

/// Per-meshlet connectivity census (the brief's part 1): the numbers that drive the repack
/// and say where the vertex term can fall.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MeshletCensus {
    pub vertex_count: u32,
    pub primitive_count: u32,
    /// Primitives with at least one index in `[0, half)` and at least one in `[half, 128)`
    /// — a naive vertex-id-half split cannot assign these to one 64-vertex group.
    pub cross_half_primitives: u32,
    /// Distinct vertices referenced by primitives touching BOTH halves — the vertices a
    /// 64-vertex re-split must duplicate to keep every cross-half primitive.
    pub shared_across_halves: u32,
    /// Sub-meshlets the connectivity repack produces (<=64v / <=64p each).
    pub bins: u32,
    /// Total local vertices across the repacked sub-meshlets (`>= vertex_count`).
    pub repacked_vertices: u32,
    /// The duplication the repack adds (`repacked_vertices - vertex_count`).
    pub duplicated_vertices: u32,
}

/// Whether the repack applies to a mesh group: triangles, single-pass (the lanes cover the
/// declared primitives and vertices, so lane n exports console primitive/vertex n), within
/// the console's 128 meshlet ceiling. The same admission shape as the split; the repack
/// then lowers BOTH terms to 64.
pub fn admits(threads: u32, max_vertices: u32, max_primitives: u32, topology: u8) -> bool {
    topology == 2
        && max_primitives >= 1
        && max_vertices >= 1
        && threads >= max_primitives
        && max_vertices <= threads
        && max_vertices <= 128
        && max_primitives <= 128
}

/// The connectivity census of one meshlet at the given vertex half (64).
pub fn census(m: &Meshlet, half: u32) -> MeshletCensus {
    let mut c = MeshletCensus {
        vertex_count: m.vertex_count,
        primitive_count: m.primitive_count,
        ..Default::default()
    };
    // Vertices referenced by a primitive that spans BOTH halves: a 64-vertex re-split must
    // duplicate these (the primitive cannot live in one vertex-half group). A vertex in
    // either half counts — what matters is that a cross-half primitive references it.
    let mut cross: Vec<bool> = vec![false; m.vertex_count as usize];
    for p in 0..m.primitive_count as usize {
        let b = 3 * p;
        let tri = [m.indices[b], m.indices[b + 1], m.indices[b + 2]];
        let has_lo = tri.iter().any(|&v| v < half);
        let has_hi = tri.iter().any(|&v| v >= half);
        if has_lo && has_hi {
            c.cross_half_primitives += 1;
            for &v in &tri {
                if (v as usize) < cross.len() {
                    cross[v as usize] = true;
                }
            }
        }
    }
    c.shared_across_halves = cross.iter().filter(|&&x| x).count() as u32;
    let subs = repack(m, REPACK_MAX, REPACK_MAX);
    c.bins = subs.len() as u32;
    c.repacked_vertices = subs.iter().map(|s| s.vertex_count()).sum();
    c.duplicated_vertices = c.repacked_vertices.saturating_sub(m.vertex_count);
    c
}

/// Repack one meshlet into sub-meshlets of <=`max_v` vertices / <=`max_p` primitives.
/// Greedy first-fit in primitive order: a primitive joins the first bin whose primitive
/// count is below `max_p` and whose vertex union with the primitive's three vertices stays
/// <=`max_v`; otherwise it opens a new bin. Shared vertices are duplicated across bins
/// (each bin keeps its own local vertex list mapping to the original global refs). Every
/// original primitive is emitted exactly once, with its global vertex triple preserved.
///
/// A primitive naming a local vertex >= `vertex_count` is dropped (the console culls it:
/// `emit_indices` culls an index past the declared count); it cannot be repacked soundly.
pub fn repack(m: &Meshlet, max_v: u32, max_p: u32) -> Vec<SubMeshlet> {
    let max_v = max_v.max(1) as usize;
    let max_p = max_p.max(1) as usize;
    let mut bins: Vec<SubMeshlet> = Vec::new();
    let mut maps: Vec<HashMap<u32, u32>> = Vec::new();
    for p in 0..m.primitive_count as usize {
        let b = 3 * p;
        let tri = [m.indices[b], m.indices[b + 1], m.indices[b + 2]];
        // A primitive referencing a vertex past the meshlet's count is culled by the
        // console; skip it (it draws nothing).
        if tri.iter().any(|&v| v >= m.vertex_count) {
            continue;
        }
        let mut placed = false;
        for (bin, map) in bins.iter_mut().zip(maps.iter_mut()) {
            if bin.primitive_count() as usize >= max_p {
                continue;
            }
            let new = tri.iter().filter(|v| !map.contains_key(v)).count();
            if map.len() + new > max_v {
                continue;
            }
            for &v in &tri {
                let next = bin.vertex_refs.len() as u32;
                let local = *map.entry(v).or_insert_with(|| {
                    bin.vertex_refs.push(m.vertex_refs[v as usize]);
                    next
                });
                bin.indices.push(local);
            }
            placed = true;
            break;
        }
        if !placed {
            let mut bin = SubMeshlet::default();
            let mut map: HashMap<u32, u32> = HashMap::new();
            for &v in &tri {
                let next = bin.vertex_refs.len() as u32;
                let local = *map.entry(v).or_insert_with(|| {
                    bin.vertex_refs.push(m.vertex_refs[v as usize]);
                    next
                });
                bin.indices.push(local);
            }
            bins.push(bin);
            maps.push(map);
        }
    }
    bins
}

/// The global vertex triples a set of sub-meshlets draws, sorted (the multiset the card
/// rasterises). The equivalence checker compares this to the original meshlet's.
pub fn drawn_tris(subs: &[SubMeshlet]) -> Vec<[u32; 3]> {
    let mut out: Vec<[u32; 3]> = Vec::new();
    for s in subs {
        for p in 0..s.primitive_count() as usize {
            out.push(s.tri(p));
        }
    }
    out.sort_unstable();
    out
}

/// The global vertex triples the original meshlet draws, sorted (excluding primitives the
/// console culls: an index past the vertex count).
pub fn original_tris(m: &Meshlet) -> Vec<[u32; 3]> {
    let mut out: Vec<[u32; 3]> = Vec::new();
    for p in 0..m.primitive_count as usize {
        let b = 3 * p;
        let tri = [m.indices[b], m.indices[b + 1], m.indices[b + 2]];
        if tri.iter().any(|&v| v >= m.vertex_count) {
            continue;
        }
        out.push(m.tri(p));
    }
    out.sort_unstable();
    out
}

/// Whether the repack preserves the meshlet's geometry exactly (the correctness invariant).
pub fn preserves_geometry(m: &Meshlet, subs: &[SubMeshlet]) -> bool {
    drawn_tris(subs) == original_tris(m)
}

/// GPU-RECOMPILE-2 route 1: the title's meshlet record buffer, as its hot mesh programs read it
/// (CODE: `tools/native-gen/mesh_counts.py` traced the export guards of the 16 hot programs back
/// to their loads; MEASURED: `meshlet_fit.py` confirmed it on the 28 record buffers of census run
/// m-census2 by the running offsets and the header sums). Byte offsets:
/// - 0: dword 0 = the record count in bits 0..16 (the bits above are flags, kept), dword 1 = the
///   records' primitive total, dword 2 = their vertex total;
/// - 12 + 16 i: record i, four dwords: w0 bits 0..6 = vertices - 1, bits 7..13 = primitives - 1,
///   bit 14 / 15 = bit 16 of the vertex / primitive offset, bits 16.. other data (kept); w1 = the
///   vertex offset (bits 0..15) and primitive offset (bits 16..31); w2, w3 other data (kept);
/// - 12 + 16 n + 4 (po + k): primitive k of a record, one dword, three 7-bit local vertex indices
///   at bits 0 / 7 / 14 (the bits above kept);
/// - 12 + 16 n + 4 P + 2 (vo + t): local vertex t's global vertex index, a u16.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleMeshlets {
    /// Dword 0 without the count (bits 17..31).
    pub flags: u32,
    pub records: Vec<TitleRecord>,
}

/// One record of [`TitleMeshlets`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleRecord {
    /// w0 bits 16.. (the record's other data; a sub-meshlet keeps its parent's).
    pub hi: u32,
    pub w2: u32,
    pub w3: u32,
    /// Global vertex index of each local vertex (`1..=128` of them).
    pub refs: Vec<u16>,
    /// The primitive dwords (`1..=128`), local indices in bits 0..20.
    pub prims: Vec<u32>,
}

impl TitleRecord {
    /// The three local vertex indices of primitive `k`.
    pub fn local(&self, k: usize) -> [u32; 3] {
        let d = self.prims[k];
        [d & 127, d >> 7 & 127, d >> 14 & 127]
    }
}

fn word(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
}

/// Decodes a record buffer; an error where the running offsets, the header totals or the
/// buffer's length do not hold (the layout is then not this one).
pub fn parse_title(b: &[u8]) -> Result<TitleMeshlets, String> {
    let d0 = word(b, 0).ok_or("shorter than a header")?;
    let n = (d0 & 0x1_ffff) as usize;
    if n == 0 {
        return Err("count 0".into());
    }
    let (tp, tv) = (word(b, 4).unwrap_or(0) as usize, word(b, 8).unwrap_or(0) as usize);
    let (prim_at, ref_at) = (12 + 16 * n, 12 + 16 * n + 4 * tp);
    if ref_at + 2 * tv > b.len() {
        return Err(format!("{n} records, {tp} primitives, {tv} vertices need {} bytes, the buffer has {}", ref_at + 2 * tv, b.len()));
    }
    let (mut vo, mut po) = (0usize, 0usize);
    let mut records = Vec::with_capacity(n);
    for i in 0..n {
        let (w0, w1) = (word(b, 12 + 16 * i).unwrap(), word(b, 16 + 16 * i).unwrap());
        let (v, p) = ((w0 & 127) as usize + 1, (w0 >> 7 & 127) as usize + 1);
        let (rvo, rpo) = ((w1 & 0xffff | (w0 >> 14 & 1) << 16) as usize, (w1 >> 16 | (w0 >> 15 & 1) << 16) as usize);
        if (rvo, rpo) != (vo, po) {
            return Err(format!("record {i}: offsets {rvo}/{rpo}, running {vo}/{po}"));
        }
        let refs = (0..v).map(|t| u16::from_le_bytes([b[ref_at + 2 * (vo + t)], b[ref_at + 2 * (vo + t) + 1]])).collect();
        let prims = (0..p).map(|k| word(b, prim_at + 4 * (po + k)).unwrap()).collect();
        records.push(TitleRecord { hi: w0 >> 16, w2: word(b, 20 + 16 * i).unwrap(), w3: word(b, 24 + 16 * i).unwrap(), refs, prims });
        vo += v;
        po += p;
    }
    if (po, vo) != (tp, tv) {
        return Err(format!("header totals {tp}/{tv}, records {po}/{vo}"));
    }
    Ok(TitleMeshlets { flags: d0 & !0x1_ffff, records })
}

/// The buffer [`parse_title`] reads back as `m`.
pub fn write_title(m: &TitleMeshlets) -> Vec<u8> {
    let n = m.records.len();
    let tp: usize = m.records.iter().map(|r| r.prims.len()).sum();
    let tv: usize = m.records.iter().map(|r| r.refs.len()).sum();
    let mut out = Vec::with_capacity(12 + 16 * n + 4 * tp + 2 * tv + 2);
    out.extend_from_slice(&(m.flags | n as u32).to_le_bytes());
    out.extend_from_slice(&(tp as u32).to_le_bytes());
    out.extend_from_slice(&(tv as u32).to_le_bytes());
    let (mut vo, mut po) = (0u32, 0u32);
    for r in &m.records {
        let (v, p) = (r.refs.len() as u32, r.prims.len() as u32);
        let w0 = (v - 1) | (p - 1) << 7 | (vo >> 16 & 1) << 14 | (po >> 16 & 1) << 15 | r.hi << 16;
        for w in [w0, vo & 0xffff | (po & 0xffff) << 16, r.w2, r.w3] {
            out.extend_from_slice(&w.to_le_bytes());
        }
        vo += v;
        po += p;
    }
    for r in &m.records {
        r.prims.iter().for_each(|d| out.extend_from_slice(&d.to_le_bytes()));
    }
    for r in &m.records {
        r.refs.iter().for_each(|g| out.extend_from_slice(&g.to_le_bytes()));
    }
    while out.len() % 4 != 0 {
        out.push(0);
    }
    out
}

/// Each record cut, IN ORDER, into runs of consecutive primitives with at most `max_p`
/// primitives and `max_v` distinct local vertices (route 1's split form): a run's vertices are
/// its primitives' vertices in first-use order (a vertex shared by two runs is in both), its
/// primitives keep their dwords with the local indices renumbered, and it keeps its parent's
/// other data (w0 bits 16.., w2, w3). The records' order and the primitives' order are kept,
/// so the global triangles are drawn in the original sequence. A primitive whose index is past
/// its record's vertex count (culled by the program) is kept as it was, its index renumbered to
/// one past the run's (still culled). Records already within the bounds are left whole.
pub fn split_title(m: &TitleMeshlets, max_v: usize, max_p: usize) -> TitleMeshlets {
    let mut records = Vec::new();
    for r in &m.records {
        if r.refs.len() <= max_v && r.prims.len() <= max_p {
            records.push(r.clone());
            continue;
        }
        let mut k = 0;
        while k < r.prims.len() {
            let mut map: Vec<Option<u32>> = vec![None; 128];
            let mut sub = TitleRecord { hi: r.hi, w2: r.w2, w3: r.w3, refs: Vec::new(), prims: Vec::new() };
            while k < r.prims.len() && sub.prims.len() < max_p {
                let tri = r.local(k);
                let new = {
                    let mut seen = [u32::MAX; 3];
                    let mut c = 0;
                    for (j, &v) in tri.iter().enumerate() {
                        if (v as usize) < r.refs.len() && map[v as usize].is_none() && !seen[..j].contains(&v) {
                            c += 1;
                        }
                        seen[j] = v;
                    }
                    c
                };
                if sub.refs.len() + new > max_v {
                    break;
                }
                let mut d = r.prims[k] & !0x1f_ffff;
                for (j, &v) in tri.iter().enumerate() {
                    let local = if (v as usize) < r.refs.len() {
                        *map[v as usize].get_or_insert_with(|| {
                            sub.refs.push(r.refs[v as usize]);
                            sub.refs.len() as u32 - 1
                        })
                    } else {
                        127
                    };
                    d |= local << (7 * j);
                }
                sub.prims.push(d);
                k += 1;
            }
            if sub.refs.is_empty() {
                // only culled primitives so far: one vertex keeps the record well formed
                sub.refs.push(r.refs[0]);
            }
            records.push(sub);
        }
    }
    TitleMeshlets { flags: m.flags, records }
}

/// The most records, primitives or vertices a record buffer can name (17 bits: dword 0's count,
/// and the offsets' bit 16 in w0 bits 14 / 15).
pub const TITLE_LIMIT: usize = 1 << 17;

/// GPU-RECOMPILE-3 route 1 (`LARP_MESH_REPACK=split`): `m` cut as [`split_title`] does, every
/// record into EXACTLY `k` records in order (`k` = the most runs any record needs; a record
/// needing fewer is followed by padding records: one vertex, the parent's first, and one
/// primitive naming it three times, zero area, so it covers no sample; the parent's other data
/// kept so the program decides about it as about its parent). The split program reads console
/// group `g`'s sub-group `j` as group `k g + j`, and the program picks record `(group mod count)`
/// and instance `(group / count)`: with `k n` records, record `k (g mod n) + j` and instance
/// `g / n`, so every console group's triangles come in their order from its own `k` runs
/// ([`split_group_record`]). None if `k` would pass `most_k` or the buffer would pass
/// [`TITLE_LIMIT`].
pub fn split_padded(m: &TitleMeshlets, max_v: usize, max_p: usize, most_k: usize) -> Option<(TitleMeshlets, usize)> {
    let per: Vec<Vec<TitleRecord>> = m
        .records
        .iter()
        .map(|r| split_title(&TitleMeshlets { flags: m.flags, records: vec![r.clone()] }, max_v, max_p).records)
        .collect();
    let k = per.iter().map(Vec::len).max()?;
    if k == 0 || k > most_k {
        return None;
    }
    let mut records = Vec::with_capacity(k * per.len());
    for (r, runs) in m.records.iter().zip(per) {
        let n = runs.len();
        records.extend(runs);
        for _ in n..k {
            records.push(TitleRecord { hi: r.hi, w2: r.w2, w3: r.w3, refs: vec![r.refs[0]], prims: vec![r.prims[0] & !0x1f_ffff] });
        }
    }
    let out = TitleMeshlets { flags: m.flags, records };
    let (tv, tp): (usize, usize) = (out.records.iter().map(|r| r.refs.len()).sum(), out.records.iter().map(|r| r.prims.len()).sum());
    (out.records.len() < TITLE_LIMIT && tv < TITLE_LIMIT && tp < TITLE_LIMIT).then_some((out, k))
}

/// The record and instance the split program reads for console group `g`'s sub-group `j` of `k`,
/// over `n` console records (`k n` split records): what [`split_padded`]'s order rests on.
pub fn split_group_record(g: u32, j: u32, k: u32, n: u32) -> (u32, u32) {
    let group = g * k + j;
    (group % (k * n), group / (k * n))
}

/// [`title_triangles`] without the zero-area triangles (all three corners one vertex): what a
/// draw covers, the same for a buffer and its [`split_padded`] form.
pub fn covering_triangles(m: &TitleMeshlets) -> Vec<[u32; 3]> {
    title_triangles(m).into_iter().filter(|t| !(t[0] == t[1] && t[1] == t[2])).collect()
}

/// The global triangles `m` draws, in order ([`u32::MAX`] for a culled corner): the split's
/// invariant is that [`split_title`] keeps this list.
pub fn title_triangles(m: &TitleMeshlets) -> Vec<[u32; 3]> {
    let mut out = Vec::new();
    for r in &m.records {
        for k in 0..r.prims.len() {
            let l = r.local(k);
            out.push(l.map(|x| r.refs.get(x as usize).map_or(u32::MAX, |&g| u32::from(g))));
        }
    }
    out
}

#[cfg(test)]
mod decl64_tests {
    /// `LARP_MESH_REPACK=variant` (GPU-RECOMPILE-2): on the title's hot mesh programs (the `ms`
    /// lines of `LARP_OCC_JOBS`, e.g. W\builds\larp-gpu-recompile-2\occ\gr2.jobs), the 64/64
    /// variant (`translate_decl64`) differs from the program's own translation where the repack
    /// admits the program, the validator accepts it, and the program's own translation is
    /// byte-identical before and after a variant was made on the same thread (the variant's
    /// thread-local does not leak into the general translation). CPU only (no device).
    #[test]
    #[ignore = "the title's containers named by LARP_OCC_JOBS"]
    fn decl64_variant_differs_validates_and_leaves_the_program_alone() {
        let jobs = std::env::var("LARP_OCC_JOBS").expect("LARP_OCC_JOBS names the job list");
        let (mut seen, mut changed) = (0, 0);
        let mut bad = Vec::new();
        let mut done = std::collections::HashSet::new();
        for line in std::fs::read_to_string(&jobs).expect("jobs").lines().map(str::trim) {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 3 || f[1] != "ms" || !done.insert(f[2].to_owned()) {
                continue;
            }
            let c = std::fs::read(f[2]).expect("container");
            let (Ok(a), Ok(v), Ok(b)) = (super::super::translate(&c), super::super::translate_decl64(&c), super::super::translate(&c)) else {
                bad.push(format!("{}: does not translate", f[0]));
                continue;
            };
            seen += 1;
            if a.dxil != b.dxil {
                bad.push(format!("{}: the program's own translation changed after the variant was made", f[0]));
            }
            if v.dxil != a.dxil {
                changed += 1;
                if let Ok(mut val) = super::super::validator::Validator::load(super::super::validator::Validator::default_path().as_deref()) {
                    let mut copy = v.dxil.clone();
                    if let Err(e) = val.validate(&mut copy) {
                        bad.push(format!("{}: the 64/64 variant is invalid: {e}", f[0]));
                    }
                }
            }
            eprintln!("{}: variant {}", f[0], if v.dxil != a.dxil { "made (64/64)" } else { "= own (not admitted)" });
        }
        println!("decl64 variant: {seen} mesh programs, {changed} with a 64/64 variant");
        assert!(seen > 0, "no mesh program was translated: NOT EXERCISED");
        assert!(changed > 0, "no program took the 64/64 declaration: the variant would never differ (vacuous)");
        assert!(bad.is_empty(), "{bad:#?}");
    }

    /// The PSV0 runtime info of a container: (threads x, payload bytes at the mesh / amplification
    /// info's place), or None.
    fn psv_threads_payload(dxil: &[u8], amplification: bool) -> Option<(u32, u32)> {
        let c = crate::Container::parse(dxil).ok()?;
        let d = c.part(crate::FourCC::PSV0)?.data;
        let info = d.get(4..)?;
        let u = |at: usize| info.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        Some((u(36)?, if amplification { u(0)? } else { u(8)? }))
    }

    /// `LARP_MESH_REPACK=split` (GPU-RECOMPILE-3 route 1), CPU only: on the title's mesh programs
    /// (`ms` lines of `LARP_OCC_JOBS`) the split form (`translate_split64`) is made for every
    /// program the pass admits and refused, with its reason, for the others; a made one declares
    /// 64 threads (32 under the loop), reads an 8-byte payload, and the validator accepts it (the
    /// validator must load: a skipped validation is a failure here); the planted form (sub-group
    /// dropped) differs from it; the program's own translation is byte-identical before and after.
    /// The amplification programs (k 1..4) validate and say an 8-byte payload. The split must be
    /// made for the hot programs of the record-mod-count family (89a62261 fe660f2d df4b2c77
    /// a6a6702e c89489af when present).
    #[test]
    #[ignore = "the title's containers named by LARP_OCC_JOBS"]
    fn split64_form_is_made_validates_and_leaves_the_program_alone() {
        use super::super::validator::Validator;
        let mut val = Validator::load(Validator::default_path().as_deref()).expect("the DXIL validator must load (a skipped validation is no pass)");
        for k in 1..=4 {
            let mut a = super::super::split_amplification(k).expect("k 1..4").to_vec();
            if let Err(e) = val.validate(&mut a) {
                panic!("amplification k={k} invalid: {e}");
            }
            assert_eq!(psv_threads_payload(&a, true), Some((1, 8)), "amplification k={k}: threads / payload");
        }
        assert!(super::super::split_amplification(5).is_none());
        let jobs = std::env::var("LARP_OCC_JOBS").expect("LARP_OCC_JOBS names the job list");
        let (mut seen, mut made) = (0, 0);
        let mut bad = Vec::new();
        let mut done = std::collections::HashSet::new();
        let must = ["89a62261", "fe660f2d", "df4b2c77", "a6a6702e", "c89489af"];
        let mut made_hot = Vec::new();
        for line in std::fs::read_to_string(&jobs).expect("jobs").lines().map(str::trim) {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 3 || f[1] != "ms" || !done.insert(f[2].to_owned()) {
                continue;
            }
            let c = std::fs::read(f[2]).expect("container");
            let Ok(a) = super::super::translate(&c) else {
                bad.push(format!("{}: does not translate", f[0]));
                continue;
            };
            seen += 1;
            let s = super::super::translate_split64(&c, false);
            let sl = super::super::translate_split64(&c, true);
            let planted = {
                let _p = super::super::xcost::SplitPlant::set(true);
                super::super::translate_split64(&c, false)
            };
            let b = super::super::translate(&c).expect("translates again");
            if a.dxil != b.dxil {
                bad.push(format!("{}: the program's own translation changed after the split form was made", f[0]));
            }
            match (&s, &sl, &planted) {
                (Ok(s), Ok(sl), Ok(p)) => {
                    made += 1;
                    if must.iter().any(|h| f[0].contains(h)) {
                        made_hot.push(f[0].to_owned());
                    }
                    for (name, x, threads) in [("split", s, 64), ("split-loop", sl, 32)] {
                        let mut copy = x.dxil.clone();
                        if let Err(e) = val.validate(&mut copy) {
                            bad.push(format!("{}: the {name} form is invalid: {e}", f[0]));
                        }
                        if psv_threads_payload(&x.dxil, false) != Some((threads, 8)) {
                            bad.push(format!("{}: the {name} form declares {:?} (threads, payload), not ({threads}, 8)", f[0], psv_threads_payload(&x.dxil, false)));
                        }
                    }
                    if p.dxil == s.dxil {
                        bad.push(format!("{}: the planted split form equals the split form (the plant changes nothing)", f[0]));
                    }
                    eprintln!("{}: split form made", f[0]);
                }
                (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => eprintln!("{}: split form refused: {e}", f[0]),
            }
        }
        let (m, r) = super::super::split64_counts();
        println!("split form: {seen} mesh programs, {made} made (counters: made {m}, refused {r}); hot made {made_hot:?}");
        assert!(seen > 0, "no mesh program was translated: NOT EXERCISED");
        assert!(made > 0, "no program took the split form (vacuous)");
        let present: Vec<&str> = must.iter().copied().filter(|h| done.iter().any(|p| p.contains(h))).collect();
        for h in present {
            if !made_hot.iter().any(|x| x.contains(h)) {
                bad.push(format!("{h}: a hot program of the record-mod-count family was refused the split form"));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A title record buffer of `recs` records, record i with `v` vertices (globals 1000 i + t)
    /// and `p` primitives naming (k, k+1, k+2) mod v, high bits k.
    fn title(recs: &[(usize, usize)]) -> TitleMeshlets {
        let records = recs
            .iter()
            .enumerate()
            .map(|(i, &(v, p))| TitleRecord {
                hi: 0x3d5b + i as u32,
                w2: 0x7f97fd,
                w3: 0x814 + i as u32,
                refs: (0..v).map(|t| (1000 * i + t) as u16).collect(),
                prims: (0..p).map(|k| (k % v) as u32 | (((k + 1) % v) as u32) << 7 | (((k + 2) % v) as u32) << 14 | (k as u32) << 21).collect(),
            })
            .collect();
        TitleMeshlets { flags: 0x8000_0000, records }
    }

    #[test]
    fn title_layout_round_trips_and_its_checks_fail_on_a_broken_buffer() {
        let m = title(&[(127, 82), (128, 87), (43, 33)]);
        let b = write_title(&m);
        assert_eq!(b.len(), 1464); // the m-census2 89a6 buffer 0x25097d2d00: 12 + 16 * 3 + 4 * 202 + 2 * 298
        assert_eq!(parse_title(&b).unwrap(), m);
        // must-fail: a running offset off by one, a header total off by one, a short buffer
        let mut x = b.clone();
        x[16] ^= 1;
        assert!(parse_title(&x).is_err());
        let mut x = b.clone();
        x[4] ^= 1;
        assert!(parse_title(&x).is_err());
        assert!(parse_title(&b[..b.len() - 8]).is_err());
    }

    #[test]
    fn split_padded_gives_every_record_exactly_k_runs_in_order() {
        let m = title(&[(127, 82), (128, 128), (43, 33), (64, 64), (100, 120)]);
        let (s, k) = split_padded(&m, 64, 64, 4).expect("fits");
        assert!(k >= 2);
        assert_eq!(s.records.len(), k * m.records.len());
        assert!(s.records.iter().all(|r| r.refs.len() <= 64 && r.prims.len() <= 64));
        // what the draw covers is unchanged, in order
        assert_eq!(covering_triangles(&s), covering_triangles(&m));
        // console group g's k sub-groups read its own k runs, in order, at its instance
        let n = m.records.len() as u32;
        for g in 0..3 * n {
            let runs: Vec<&TitleRecord> = (0..k as u32)
                .map(|j| {
                    let (rec, inst) = split_group_record(g, j, k as u32, n);
                    assert_eq!(inst, g / n);
                    &s.records[rec as usize]
                })
                .collect();
            let mine = TitleMeshlets { flags: m.flags, records: runs.into_iter().cloned().collect() };
            let orig = TitleMeshlets { flags: m.flags, records: vec![m.records[(g % n) as usize].clone()] };
            assert_eq!(covering_triangles(&mine), covering_triangles(&orig), "group {g}");
        }
        assert_eq!(parse_title(&write_title(&s)).unwrap(), s);
        // must-fail: the planted form (sub-group index dropped) reads the first run k times
        let g = 1;
        let planted: Vec<[u32; 3]> = (0..k as u32)
            .flat_map(|_| {
                let (rec, _) = split_group_record(g, 0, k as u32, n);
                covering_triangles(&TitleMeshlets { flags: m.flags, records: vec![s.records[rec as usize].clone()] })
            })
            .collect();
        assert_ne!(planted, covering_triangles(&TitleMeshlets { flags: m.flags, records: vec![m.records[1].clone()] }));
        // a k past the most refused
        assert!(split_padded(&m, 64, 64, 1).is_none());
        // the 64/64 record buffer stays k = 1, unchanged
        let small = title(&[(64, 64), (10, 5)]);
        let (s1, k1) = split_padded(&small, 64, 64, 4).unwrap();
        assert_eq!((k1, &s1), (1, &small));
    }

    #[test]
    fn title_split_keeps_the_triangles_in_order_and_fits_64_64() {
        let m = title(&[(127, 82), (128, 128), (43, 33), (64, 64)]);
        let s = split_title(&m, 64, 64);
        assert!(s.records.iter().all(|r| r.refs.len() <= 64 && r.prims.len() <= 64));
        assert!(s.records.len() > m.records.len());
        assert_eq!(title_triangles(&s), title_triangles(&m));
        // the per-primitive data above the indices and the records' other data are kept
        let hi = |m: &TitleMeshlets| m.records.iter().flat_map(|r| r.prims.iter().map(|d| d >> 21)).collect::<Vec<_>>();
        assert_eq!(hi(&s), hi(&m));
        assert_eq!(s.records.last().unwrap(), m.records.last().unwrap()); // a 64/64 record stays whole
        assert_eq!(parse_title(&write_title(&s)).unwrap(), s);
        // must-fail: one remapped global index wrong breaks the triangle list
        let mut bad = s.clone();
        bad.records[1].refs[0] ^= 1;
        assert_ne!(title_triangles(&bad), title_triangles(&m));
    }

    /// A meshlet whose primitives are the given local-vertex triples, with an identity
    /// unique-vertex list (local v -> global v) over `vertex_count` vertices.
    fn meshlet(vertex_count: u32, tris: &[[u32; 3]]) -> Meshlet {
        let mut indices = Vec::new();
        for t in tris {
            indices.extend_from_slice(t);
        }
        Meshlet {
            vertex_count,
            primitive_count: tris.len() as u32,
            vertex_refs: (0..vertex_count).collect(),
            indices,
        }
    }

    #[test]
    fn admits_single_pass_triangle_groups_within_the_console_ceiling() {
        assert!(admits(128, 128, 128, 2));
        assert!(admits(128, 64, 64, 2));
        assert!(!admits(64, 128, 128, 2), "vertices past the lanes: multi-pass");
        assert!(!admits(128, 128, 128, 1), "lines are not triangles");
        assert!(!admits(128, 256, 128, 2), "past the console's 128 meshlet ceiling");
        assert!(!admits(128, 128, 0, 2), "no primitives");
    }

    #[test]
    fn a_64_vertex_meshlet_stays_one_bin_with_no_duplication() {
        // 64 vertices, 64 primitives all within the first 64 -> one sub-meshlet, no dup.
        let tris: Vec<[u32; 3]> = (0..64).map(|i| [i, (i + 1) % 64, (i + 2) % 64]).collect();
        let m = meshlet(64, &tris);
        let subs = repack(&m, 64, 64);
        assert_eq!(subs.len(), 1, "a <=64v/<=64p meshlet needs no split");
        assert_eq!(subs[0].vertex_count(), 64);
        assert_eq!(subs[0].primitive_count(), 64);
        assert!(preserves_geometry(&m, &subs));
        let c = census(&m, 64);
        assert_eq!(c.bins, 1);
        assert_eq!(c.duplicated_vertices, 0);
        assert_eq!(c.cross_half_primitives, 0);
    }

    #[test]
    fn cross_half_primitives_force_duplication_and_more_bins() {
        // 128 vertices; primitives span both halves so a vertex-id-half split breaks them.
        // A fan over vertices 0..127 with triangles crossing the 64 boundary.
        let mut tris = Vec::new();
        for i in 0..128u32 {
            tris.push([i, (i + 1) % 128, (i + 64) % 128]); // every tri spans both halves
        }
        let m = meshlet(128, &tris);
        let c = census(&m, 64);
        assert_eq!(c.cross_half_primitives, 128, "every primitive spans both halves");
        assert!(c.shared_across_halves > 0, "vertices shared across the halves");
        let subs = repack(&m, 64, 64);
        assert!(subs.len() >= 2, "cross-half connectivity needs >1 bin");
        assert!(preserves_geometry(&m, &subs), "the repack keeps every triangle");
        assert!(c.duplicated_vertices > 0, "shared vertices are duplicated");
        for s in &subs {
            assert!(s.vertex_count() <= 64);
            assert!(s.primitive_count() <= 64);
            assert!(s.indices.iter().all(|&i| i < s.vertex_count()));
        }
    }

    #[test]
    fn vertex_local_connectivity_splits_cleanly_into_two_bins() {
        // Two disjoint vertex-local clusters (0..63 and 64..127), no cross-half primitive:
        // the ideal meshletizer output -> exactly 2 bins, no duplication.
        let mut tris = Vec::new();
        for i in 0..60u32 {
            tris.push([i, i + 1, i + 2]);
            tris.push([64 + i, 64 + i + 1, 64 + i + 2]);
        }
        let m = meshlet(128, &tris);
        let c = census(&m, 64);
        assert_eq!(c.cross_half_primitives, 0);
        let subs = repack(&m, 64, 64);
        assert_eq!(subs.len(), 2, "two vertex-local clusters -> two sub-meshlets");
        assert_eq!(c.duplicated_vertices, 0, "no shared vertex -> no duplication");
        assert!(preserves_geometry(&m, &subs));
    }

    #[test]
    fn a_planted_wrong_remap_one_index_off_breaks_geometry() {
        // The brief's planted wrong case: corrupt ONE remapped index; the geometry
        // invariant MUST fail (this is what the device differential's plant detects).
        let mut tris = Vec::new();
        for i in 0..128u32 {
            tris.push([i, (i + 1) % 128, (i + 64) % 128]);
        }
        let m = meshlet(128, &tris);
        let mut subs = repack(&m, 64, 64);
        assert!(preserves_geometry(&m, &subs));
        // Plant: one index off in the first sub-meshlet that has a primitive.
        let s = subs.iter_mut().find(|s| !s.indices.is_empty()).expect("a sub-meshlet");
        s.indices[0] = (s.indices[0] + 1) % s.vertex_count().max(1);
        assert!(!preserves_geometry(&m, &subs), "a one-index-off remap MUST break geometry");
    }

    #[test]
    fn non_vacuity_the_repack_fires_on_a_128_vertex_meshlet() {
        // A full 128v/128p meshlet with realistic sharing: the repack must produce >1
        // sub-meshlet (it actually fires), not pass through unchanged.
        let mut tris = Vec::new();
        for i in 0..128u32 {
            tris.push([i, (i + 1) % 128, (i + 2) % 128]);
        }
        let m = meshlet(128, &tris);
        let subs = repack(&m, 64, 64);
        assert!(subs.len() > 1, "the repack fires: a 128v meshlet becomes >1 sub-meshlet");
        assert!(preserves_geometry(&m, &subs));
        let total_prims: u32 = subs.iter().map(|s| s.primitive_count()).sum();
        assert_eq!(total_prims, 128, "every primitive emitted exactly once");
    }

    #[test]
    fn empty_and_single_primitive_meshlets() {
        let m = meshlet(0, &[]);
        assert!(repack(&m, 64, 64).is_empty());
        assert!(preserves_geometry(&m, &repack(&m, 64, 64)));
        let m = meshlet(3, &[[0, 1, 2]]);
        let subs = repack(&m, 64, 64);
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].primitive_count(), 1);
        assert!(preserves_geometry(&m, &subs));
    }

    #[test]
    fn a_primitive_past_the_vertex_count_is_culled_not_repacked() {
        // The console culls an index >= the declared count; the repack drops it too.
        let m = meshlet(4, &[[0, 1, 2], [0, 1, 9]]);
        let subs = repack(&m, 64, 64);
        let total: u32 = subs.iter().map(|s| s.primitive_count()).sum();
        assert_eq!(total, 1, "the out-of-range primitive is culled");
        assert!(preserves_geometry(&m, &subs));
    }

    #[test]
    fn every_sub_meshlet_respects_the_ceiling_and_local_index_range() {
        // A dense worst case: many primitives sharing few vertices, plus spread ones.
        let mut tris = Vec::new();
        for i in 0..128u32 {
            tris.push([i % 128, (i * 7) % 128, (i * 13 + 5) % 128]);
        }
        let m = meshlet(128, &tris);
        let subs = repack(&m, 64, 64);
        assert!(preserves_geometry(&m, &subs));
        for s in &subs {
            assert!(s.vertex_count() <= 64, "vertex ceiling");
            assert!(s.primitive_count() <= 64, "primitive ceiling");
            assert!(s.indices.iter().all(|&i| i < s.vertex_count()), "local index range");
        }
        let total: u32 = subs.iter().map(|s| s.primitive_count()).sum();
        assert_eq!(total, m.primitive_count, "every primitive emitted exactly once");
    }

    #[test]
    fn duplicated_vertex_computes_the_same_global_position() {
        // A vertex shared by two sub-meshlets appears in both with the SAME global ref,
        // so both compute the same position (the equivalence the device test checks).
        let m = meshlet(128, &[[0, 1, 64], [64, 65, 0], [2, 3, 66]]);
        let subs = repack(&m, 64, 64);
        assert!(preserves_geometry(&m, &subs));
        // Global vertex 0 and 64 are shared across the cross-half primitives.
        let refs: Vec<u32> = subs.iter().flat_map(|s| s.vertex_refs.iter().copied()).collect();
        assert!(refs.iter().filter(|&&r| r == 0).count() >= 1);
        assert!(preserves_geometry(&m, &subs));
    }

    /// Layout recovery (the instruction analysis the partial listing could not give): for
    /// each hot mesh program, dump every `buffer_load`'s address-operand definition chain
    /// from the FULL program IR, so the meshlet record stride / counts offset / vertex-list
    /// and primitive-list offsets can be read off the address expressions (groupId/lane/
    /// constants). Run by hand: LARP_OCC_JOBS=occ-ms.jobs.
    #[test]
    #[ignore = "layout recovery: dump the meshlet load address chains of the hot programs"]
    fn mesh_repack_layout_listing() {
        use crate::ir::{Program, Value};
        use std::collections::HashMap;
        let Some(file) = std::env::var("LARP_OCC_JOBS").ok() else {
            eprintln!("LARP_OCC_JOBS names the job list");
            return;
        };
        // Every value's maker: (block, inst); phis and inputs marked separately.
        enum D { In, Phi, I(usize, usize) }
        fn chain(v: Value, p: &Program, defs: &HashMap<Value, D>, depth: usize, out: &mut String) {
            if depth > 7 {
                out.push_str("…");
                return;
            }
            match defs.get(&v) {
                None | Some(D::In) => out.push_str(&format!("in({v:?})")),
                Some(D::Phi) => out.push_str(&format!("phi({v:?})")),
                Some(&D::I(b, i)) => {
                    let inst = &p.blocks[b].insts[i];
                    out.push_str(inst.name());
                    out.push('(');
                    for &(reg, val) in &inst.reads {
                        out.push_str(&format!("{reg:?}:"));
                        chain(val, p, defs, depth + 1, out);
                        out.push(' ');
                    }
                    out.push(')');
                }
            }
        }
        for line in std::fs::read_to_string(&file).expect("jobs").lines().map(str::trim) {
            let w: Vec<&str> = line.split_whitespace().collect();
            if w.len() < 3 || w[1] != "ms" {
                continue;
            }
            let (label, path) = (w[0], w[2]);
            let bytes = std::fs::read(path).expect("container");
            let c = crate::dxbc::Container::parse(&bytes).expect("parse");
            let native = super::super::translated_program(&c).expect("native");
            let p = crate::spill::build(&native).expect("ir");
            let mut defs: HashMap<Value, D> = HashMap::new();
            for &(_, v) in &p.inputs {
                defs.insert(v, D::In);
            }
            for (b, blk) in p.blocks.iter().enumerate() {
                for ph in &blk.phis {
                    defs.insert(ph.value, D::Phi);
                }
                for (i, inst) in blk.insts.iter().enumerate() {
                    for &(_, v) in &inst.writes {
                        defs.insert(v, D::I(b, i));
                    }
                }
            }
            println!("==== {label}");
            for (b, blk) in p.blocks.iter().enumerate() {
                for (i, inst) in blk.insts.iter().enumerate() {
                    let n = inst.name();
                    if !n.starts_with("buffer_load") && !n.starts_with("tbuffer_load") {
                        continue;
                    }
                    // The address operand (a vector reg) and the scalar descriptor.
                    let mut addr = String::new();
                    if let crate::gfx10::Fields::Buffer { addr: op, .. } = &inst.fields {
                        if let crate::gfx10::Operand::Vector { reg, .. } = op {
                            if let Some(v) = inst.read(crate::ir::Reg::V(*reg)) {
                                chain(v, &p, &defs, 0, &mut addr);
                            }
                        }
                    }
                    println!("  b{b} i{i} {n} fields={:?} addr={addr}", inst.fields);
                }
            }
        }
    }
}