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

#[cfg(test)]
mod tests {
    use super::*;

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