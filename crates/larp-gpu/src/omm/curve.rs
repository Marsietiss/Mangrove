//! The order of a micromap's entries: a space-filling curve through the 4^level micro-triangles
//! of a triangle ("bird curve", the specification's "Opacity micromap encoding"), and the
//! packing of entries into bytes.
//!
//! The curve is the one DXR, Vulkan's `VK_EXT_opacity_micromap` and OptiX share; its closed form
//! (a distance along the curve to discrete barycentric coordinates by bit interleaving and a
//! prefix exclusive-or) is the published one of NVIDIA's OptiX 7.6 / OMM SDK. It is written out
//! here in this layer's form and **checked by properties**, not against that code: the entries
//! are a bijection onto the cells of the uniform subdivision, consecutive entries share an edge
//! (a curve), the first entry touches vertex 0 and the last vertex 2 (the specification's
//! figure: the curve begins at the bottom-left corner and ends at the apex). Whether the
//! hardware reads the same orientation is not observable without it (U_Lim, recorded in
//! `notes/current/LARP-OMM-1.md`).
//!
//! Barycentric coordinates here are the ones `RayQuery` reports: a hit's `(x, y)` weighs vertices
//! 1 and 2, vertex 0 weighs `1 - x - y`. A micro-triangle's corner is `(x, y)` on the grid of
//! `2^level` steps.

/// The bits at even positions of `x`, gathered to the low 16.
fn even_bits(mut x: u32) -> u32 {
    x &= 0x5555_5555;
    x = (x | (x >> 1)) & 0x3333_3333;
    x = (x | (x >> 2)) & 0x0f0f_0f0f;
    x = (x | (x >> 4)) & 0x00ff_00ff;
    x = (x | (x >> 8)) & 0x0000_ffff;
    x
}

/// Bit `i` of the result is the exclusive or of bits `0..=i` of `x` (low 16 bits).
fn prefix_xor(mut x: u32) -> u32 {
    x ^= x >> 1;
    x ^= x >> 2;
    x ^= x >> 4;
    x ^= x >> 8;
    x
}

/// The entry `index`'s cell on the grid of the curve: three integer coordinates `(u, v, w)`, bit
/// `k` of each for the subdivision step `k` (the caller masks to the level).
fn cell(index: u32) -> (u32, u32, u32) {
    let b0 = even_bits(index);
    let b1 = even_bits(index >> 1);
    let fx = prefix_xor(b0);
    let fy = prefix_xor(b0 & !b1);
    let t = fy ^ b1;
    let u = (fx & !t) | (b0 & !t) | (!b0 & !fx & t);
    let v = fy ^ b0;
    let w = (!fx & !t) | (b0 & !t) | (!b0 & fx & t);
    (u, v, w)
}

/// A micro-triangle's three corners as `(x, y)` barycentric coordinates in `[0, 1]`.
pub(crate) type Corners = [(f32, f32); 3];

/// The corners of entry `index` of a micromap of `level` (a level 0 micromap is the whole
/// triangle: `(0,0), (1,0), (0,1)`). `index` is below `4^level`.
pub(crate) fn corners(index: u32, level: u32) -> Corners {
    if level == 0 {
        return [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)];
    }
    let (u, v, w) = cell(index);
    let mask = (1u32 << level) - 1;
    let (mut iu, mut iv, iw) = (u & mask, v & mask, w & mask);
    let upright = ((iu ^ iv ^ iw) & 1) != 0;
    if !upright {
        iu += 1;
        iv += 1;
    }
    let step = 1.0 / (1u32 << level) as f32;
    let (x, y) = (iu as f32 * step, iv as f32 * step);
    let d = if upright { step } else { -step };
    [(x, y), (x + d, y), (x, y + d)]
}

/// The state's two bits of entry `index` of a 4-state micromap `data` (entry 0 in the low bits
/// of byte 0, four entries a byte).
pub(crate) fn get_state(data: &[u8], index: u32) -> u8 {
    (data[(index / 4) as usize] >> ((index % 4) * 2)) & 3
}

/// Sets entry `index` of a 4-state micromap to `state`.
pub(crate) fn set_state(data: &mut [u8], index: u32, state: u8) {
    let shift = (index % 4) * 2;
    let byte = &mut data[(index / 4) as usize];
    *byte = (*byte & !(3 << shift)) | ((state & 3) << shift);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// The doubled centroid of a micro-triangle on the integer grid of `2 * 3 * 2^level` (exact).
    fn centroid_key(c: &Corners, level: u32) -> (i64, i64) {
        let s = (3u32 << level) as f64;
        let x = (c[0].0 + c[1].0 + c[2].0) as f64 * s;
        let y = (c[0].1 + c[1].1 + c[2].1) as f64 * s;
        (x.round() as i64, y.round() as i64)
    }

    fn area(c: &Corners) -> f64 {
        let (a, b, d) = (c[0], c[1], c[2]);
        (f64::from(b.0 - a.0) * f64::from(d.1 - a.1) - f64::from(d.0 - a.0) * f64::from(b.1 - a.1)).abs() / 2.0
    }

    fn shared_corners(a: &Corners, b: &Corners) -> usize {
        a.iter().filter(|p| b.iter().any(|q| (p.0 - q.0).abs() < 1e-6 && (p.1 - q.1).abs() < 1e-6)).count()
    }

    #[test]
    fn every_entry_is_a_distinct_cell_and_the_cells_tile_the_triangle() {
        for level in 1..=6u32 {
            let n = 1u32 << (2 * level);
            let mut seen = HashSet::new();
            let mut total = 0.0;
            for i in 0..n {
                let c = corners(i, level);
                // Inside the triangle.
                for &(x, y) in &c {
                    assert!(x >= -1e-6 && y >= -1e-6 && x + y <= 1.0 + 1e-6, "level {level} entry {i}: {c:?}");
                }
                assert!(seen.insert(centroid_key(&c, level)), "level {level}: entry {i} repeats a cell");
                total += area(&c);
            }
            assert_eq!(seen.len(), n as usize);
            assert!((total - 0.5).abs() < 1e-5, "level {level}: the cells cover area {total}, not a triangle's 0.5");
        }
    }

    #[test]
    fn consecutive_entries_touch_and_exactly_a_third_of_the_steps_only_at_a_corner() {
        // The curve is continuous: two consecutive micro-triangles always share a corner, and
        // they share a whole edge except where it steps from one corner triangle of a parent to
        // the next (those touch at a point only): (4^level - 1) / 3 steps of the 4^level - 1.
        for level in 1..=6u32 {
            let n = 1u32 << (2 * level);
            let mut corner_only = 0u32;
            for i in 1..n {
                let (a, b) = (corners(i - 1, level), corners(i, level));
                match shared_corners(&a, &b) {
                    2 => {}
                    1 => corner_only += 1,
                    k => panic!("level {level}: entries {} and {i} share {k} corners (a gap or a repeat)", i - 1),
                }
            }
            assert_eq!(corner_only, (n - 1) / 3, "level {level}");
        }
    }

    #[test]
    fn the_curve_begins_at_vertex_0_and_ends_at_vertex_2() {
        for level in 1..=6u32 {
            let n = 1u32 << (2 * level);
            let first = corners(0, level);
            let last = corners(n - 1, level);
            assert!(first.iter().any(|&(x, y)| x.abs() < 1e-6 && y.abs() < 1e-6), "level {level}: first {first:?}");
            assert!(last.iter().any(|&(x, y)| x.abs() < 1e-6 && (y - 1.0).abs() < 1e-6), "level {level}: last {last:?}");
        }
    }

    #[test]
    fn level_zero_is_the_whole_triangle_and_level_one_has_the_middle_cell_inverted() {
        assert_eq!(corners(0, 0), [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)]);
        let mut inverted = 0;
        for i in 0..4 {
            let c = corners(i, 1);
            if c[1].0 < c[0].0 {
                inverted += 1;
            }
        }
        assert_eq!(inverted, 1);
    }

    #[test]
    fn states_pack_two_bits_low_first_and_do_not_disturb_neighbours() {
        let mut data = [0u8; 4];
        for i in 0..16u32 {
            set_state(&mut data, i, (i % 4) as u8);
        }
        // entries 0..3 = 0,1,2,3 in byte 0: 0b11_10_01_00.
        assert_eq!(data[0], 0b1110_0100);
        for i in 0..16u32 {
            assert_eq!(get_state(&data, i), (i % 4) as u8);
        }
        set_state(&mut data, 5, 0);
        assert_eq!(get_state(&data, 4), 0);
        assert_eq!(get_state(&data, 5), 0);
        assert_eq!(get_state(&data, 6), 2);
        assert_eq!(get_state(&data, 7), 3);
    }
}
