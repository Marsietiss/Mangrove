//! `LARP_MESH_SPLIT_GROUPS` (DC-ARCH-1): change the mesh output RESERVATION by splitting
//! one meshlet into two mesh groups, each declaring half the primitives (128 verts / 64
//! prims instead of 128/128). The per-group output allocation is
//! `4 * (vertex_scalars * align32(maxV) + prim_scalars * align32(maxP))`
//! (`container::mesh_output_bytes`); halving `maxP` halves the primitive term, the lever
//! the user singled out (the 128/128 reservation caps achieved occupancy at 6-9%).
//!
//! Soundness: both groups run the whole program (all 128 lanes write the vertices, so the
//! vertex reservation is unchanged and every vertex a primitive references is present).
//! Group `half = groupId & 1` reads meshlet `groupId >> 1` and emits the console
//! primitives `[64*half, 64*half+64)` into host slots `[0,64)`; the other lanes' primitive
//! exports are guarded off. Every console primitive is emitted by exactly one group, with
//! its own indices, so the drawn geometry is identical (the device differential verifies
//! this; a planted too-low declaration must clip).
//!
//! The VERTEX term cannot be split soundly here: a primitive's three indices reference any
//! local vertex `0..127`, so a vertex-half split breaks cross-half index references (the
//! meshlet-connectivity obstacle, U_Lim — it would need a per-meshlet connectivity census
//! or a preprocessing remap). This switch halves the primitive term only. Both groups
//! running the full program is a 2x mesh-compute cost (I_Lim): the A/B judges whether the
//! occupancy step outweighs it; the rejection criterion is written first in the note.
//!
//! Default off: none of this runs, the translation is byte-identical.

/// The per-group primitive declaration under the split (half of 128).
pub(crate) const SPLIT_PRIMS: u32 = 64;

/// The per-group primitive declaration: half the console's, rounded up.
pub(crate) fn per_group(max_primitives: u32) -> u32 {
    max_primitives.div_ceil(2).max(1)
}

/// Whether the split applies to a mesh group: triangles, single-pass (the lanes cover
/// the declared primitives, so lane n exports console primitive n), vertices within the
/// lane count. The console's meshlets are at most 128 (the kit's MAX_MESHLET_SIZE) and the
/// HLSL group fills its waves (128 lanes), so every mesh program is single-pass; halving
/// the primitive declaration then keeps every console primitive across the two groups.
/// A multi-pass group (primitives past the lanes) is NOT admitted: its lane->primitive
/// mapping is not the single export this remap assumes.
pub(crate) fn admits(threads: u32, max_vertices: u32, max_primitives: u32, topology: u8) -> bool {
    topology == 2 && max_primitives >= 2 && threads >= max_primitives && max_vertices <= threads
}

#[cfg(test)]
mod tests {
    #[test]
    fn split_admits_only_single_pass_triangle_groups() {
        assert!(super::admits(128, 128, 128, 2));
        assert!(super::admits(128, 64, 128, 2));
        assert!(super::admits(128, 128, 64, 2), "a 64-primitive single-pass group splits to 32");
        assert_eq!(super::per_group(128), 64);
        assert_eq!(super::per_group(64), 32);
        assert!(!super::admits(64, 128, 128, 2), "primitives past the lanes: multi-pass, not admitted");
        assert!(!super::admits(128, 128, 128, 1), "lines are not triangles");
        assert!(!super::admits(128, 256, 128, 2), "vertices past the lanes");
        assert!(!super::admits(128, 128, 1, 2), "a single primitive cannot halve");
    }
}
