//! Which state a micro-triangle gets: the reference of the card's bake pass
//! (`shaders/omm/*.hlsl`), kept in Rust so that the rule is tested without a card.
//!
//! The title's candidate body decides a candidate triangle by reading its material record,
//! interpolating the triangle's texture coordinates at the hit's barycentrics and comparing the
//! alpha of one `SampleLevel` of the record's texture with 0.1 (`shaders/replace/6d7fe774...`,
//! site 1's body); a hit passes when `0.1 <= alpha`. A micromap says the same thing ahead of
//! the ray, for a region, so it may only say what the body would say **for every hit in the
//! region**:
//!
//! - the sample's level of detail depends on the ray (`min(max(0, 7 + log2(2 * t * k)),
//!   max(0, log2(min(width, height)) - 6))`, or 3.0 for one class of material), so a region is
//!   judged at every level the body can use, `0..=ceil(max)`;
//! - a sample is bilinear (and trilinear between two levels): the value is within the minimum
//!   and the maximum of the texels it can touch, so a region is judged by the texels of its
//!   (padded) coordinate box at each level, and a box that reaches past the texture's edge
//!   (where the sampler's address mode decides) or holds more texels than [`Params::box_cap`]
//!   is unknown;
//! - **opaque** only when the minimum over the box at every level is at least the threshold plus
//!   a margin, **transparent** only when the maximum is below the threshold minus the margin;
//!   anything else is unknown, and the body decides there as it does today.
//!
//! So a texel region that is wholly transparent can never come out opaque: the tests hold a
//! case for it that must (and does) fail the other way round.

use super::abi::State;

/// The alpha threshold of the title's test (`0.1 <= alpha` passes).
pub(crate) const THRESHOLD: f32 = 0.1;

/// One mip level's alpha channel, row-major, `w * h` values in `[0, 1]`.
#[derive(Clone, Debug)]
pub(crate) struct Mip {
    pub w: u32,
    pub h: u32,
    pub alpha: Vec<f32>,
}

impl Mip {
    pub(crate) fn solid(w: u32, h: u32, alpha: f32) -> Mip {
        Mip { w, h, alpha: vec![alpha; (w * h) as usize] }
    }

    fn at(&self, x: u32, y: u32) -> f32 {
        self.alpha[(y * self.w + x) as usize]
    }
}

/// A texture's alpha at every level, level 0 first.
#[derive(Clone, Debug)]
pub(crate) struct Pyramid {
    pub mips: Vec<Mip>,
}

impl Pyramid {
    /// Box-filtered levels from `base` down to 1x1 (a stand-in for a texture's own mips; the
    /// card's pass reads the real ones).
    pub(crate) fn from_base(base: Mip) -> Pyramid {
        let mut mips = vec![base];
        while mips.last().is_some_and(|m| m.w > 1 || m.h > 1) {
            let p = mips.last().unwrap();
            let (w, h) = ((p.w / 2).max(1), (p.h / 2).max(1));
            let mut alpha = Vec::with_capacity((w * h) as usize);
            for y in 0..h {
                for x in 0..w {
                    let mut sum = 0.0;
                    let mut n = 0.0;
                    for dy in 0..2 {
                        for dx in 0..2 {
                            let (sx, sy) = ((2 * x + dx).min(p.w - 1), (2 * y + dy).min(p.h - 1));
                            sum += p.at(sx, sy);
                            n += 1.0;
                        }
                    }
                    alpha.push(sum / n);
                }
            }
            mips.push(Mip { w, h, alpha });
        }
        Pyramid { mips }
    }
}

/// The knobs of the rule.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Params {
    /// Coordinate padding on every side of a micro-triangle's box (the hit's barycentrics and
    /// the interpolation are `f32`).
    pub uv_pad: f32,
    /// Margin on the threshold, for the sampler's fixed-point weights and the texture format's
    /// rounding.
    pub margin: f32,
    /// The most texels a box may hold at one level; a larger box is unknown.
    pub box_cap: u32,
    /// Whether transparent may be answered (opaque-only mode leaves transparent regions to the
    /// body).
    pub allow_transparent: bool,
}

impl Default for Params {
    fn default() -> Params {
        Params { uv_pad: 1.0 / 16384.0, margin: 0.004, box_cap: 40 * 40, allow_transparent: true }
    }
}

/// Why a region came out unknown (counted by the pass).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Why {
    /// The region's alpha straddles the threshold somewhere in the levels the body can sample.
    Straddles,
    /// The padded box reaches past the texture's edge at some level: the address mode decides.
    Edge,
    /// The box holds more texels than the cap at some level.
    Large,
    /// A coordinate is not a finite number.
    NotFinite,
    /// Opaque-only mode: the region is transparent, left to the body.
    TransparentLeftToBody,
}

/// What the rule says of a region.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Verdict {
    Opaque,
    Transparent,
    Unknown(Why),
}

impl Verdict {
    /// The entry written into a 4-state micromap.
    pub(crate) fn state(self) -> State {
        match self {
            Verdict::Opaque => State::Opaque,
            Verdict::Transparent => State::Transparent,
            Verdict::Unknown(_) => State::UnknownOpaque,
        }
    }
}

/// The highest level (inclusive) the body's `SampleLevel` can use on a texture of `w x h`
/// with `mips` levels: `ceil(max(0, log2(min(w, h)) - 6))`, or 3 for the one class of material
/// that fixes it, never past the last level.
pub(crate) fn highest_level(w: u32, h: u32, mips: u32, fixed_three: bool) -> u32 {
    let last = mips.saturating_sub(1);
    if fixed_three {
        return 3.min(last);
    }
    let m = w.min(h).max(1);
    let lg = 31 - m.leading_zeros();
    // ceil(log2(m)) - 6, never below 0.
    let ceil_log2 = if m.is_power_of_two() { lg } else { lg + 1 };
    ceil_log2.saturating_sub(6).min(last)
}

/// The levels to judge: all of `0..=highest`, or just `highest` for the fixed-three class (a
/// sample at lod 3.0 reads level 3 alone).
fn levels(highest: u32, fixed_three: bool) -> std::ops::RangeInclusive<u32> {
    if fixed_three { highest..=highest } else { 0..=highest }
}

/// Minimum and maximum alpha over the texels a bilinear sample at a coordinate in the box
/// `[lo, hi]` can touch at `mip`, or why not.
fn box_bounds(mip: &Mip, lo: (f32, f32), hi: (f32, f32), p: &Params) -> Result<(f32, f32), Why> {
    let (w, h) = (mip.w as f32, mip.h as f32);
    let x0 = ((lo.0 - p.uv_pad) * w - 0.5).floor();
    let x1 = ((hi.0 + p.uv_pad) * w - 0.5).floor() + 1.0;
    let y0 = ((lo.1 - p.uv_pad) * h - 0.5).floor();
    let y1 = ((hi.1 + p.uv_pad) * h - 0.5).floor() + 1.0;
    if !(x0.is_finite() && x1.is_finite() && y0.is_finite() && y1.is_finite()) {
        return Err(Why::NotFinite);
    }
    if x0 < 0.0 || y0 < 0.0 || x1 > w - 1.0 || y1 > h - 1.0 {
        return Err(Why::Edge);
    }
    let (x0, x1, y0, y1) = (x0 as u32, x1 as u32, y0 as u32, y1 as u32);
    if (x1 - x0 + 1) * (y1 - y0 + 1) > p.box_cap {
        return Err(Why::Large);
    }
    let (mut lo_a, mut hi_a) = (f32::MAX, f32::MIN);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let a = mip.at(x, y);
            lo_a = lo_a.min(a);
            hi_a = hi_a.max(a);
        }
    }
    Ok((lo_a, hi_a))
}

/// The verdict for a region whose coordinates (after the record's scale and offset) are the
/// three corners `uv` (a micro-triangle).
pub(crate) fn classify(pyr: &Pyramid, uv: [(f32, f32); 3], fixed_three: bool, p: &Params) -> Verdict {
    // `f32::min` / `max` drop a NaN, so the corners themselves are checked.
    if !uv.iter().all(|c| c.0.is_finite() && c.1.is_finite()) {
        return Verdict::Unknown(Why::NotFinite);
    }
    let lo = (uv[0].0.min(uv[1].0).min(uv[2].0), uv[0].1.min(uv[1].1).min(uv[2].1));
    let hi = (uv[0].0.max(uv[1].0).max(uv[2].0), uv[0].1.max(uv[1].1).max(uv[2].1));
    if !(lo.0.is_finite() && lo.1.is_finite() && hi.0.is_finite() && hi.1.is_finite()) {
        return Verdict::Unknown(Why::NotFinite);
    }
    let base = &pyr.mips[0];
    let highest = highest_level(base.w, base.h, pyr.mips.len() as u32, fixed_three);
    let (mut min_a, mut max_a) = (f32::MAX, f32::MIN);
    for m in levels(highest, fixed_three) {
        match box_bounds(&pyr.mips[m as usize], lo, hi, p) {
            Ok((a, b)) => {
                min_a = min_a.min(a);
                max_a = max_a.max(b);
            }
            Err(why) => return Verdict::Unknown(why),
        }
    }
    if min_a >= THRESHOLD + p.margin {
        Verdict::Opaque
    } else if max_a < THRESHOLD - p.margin {
        if p.allow_transparent { Verdict::Transparent } else { Verdict::Unknown(Why::TransparentLeftToBody) }
    } else {
        Verdict::Unknown(Why::Straddles)
    }
}

/// The three corners of micro-triangle `corners` (barycentric `(x, y)` of the hit) of a
/// primitive whose coordinates at barycentrics (0,0), (1,0), (0,1) are `uv00`, `uv10`, `uv01`:
/// the body's interpolation `uv = uv00 + x (uv10 - uv00) + y (uv01 - uv00)`.
pub(crate) fn corner_uvs(
    uv00: (f32, f32),
    uv10: (f32, f32),
    uv01: (f32, f32),
    corners: &super::curve::Corners,
) -> [(f32, f32); 3] {
    let at = |(x, y): (f32, f32)| {
        (uv00.0 + x * (uv10.0 - uv00.0) + y * (uv01.0 - uv00.0), uv00.1 + x * (uv10.1 - uv00.1) + y * (uv01.1 - uv00.1))
    };
    [at(corners[0]), at(corners[1]), at(corners[2])]
}

/// The micromap of one primitive: an entry per micro-triangle of `level`, from `pyr`, and the
/// counts of what it says (opaque, transparent, unknown).
pub(crate) fn bake(
    pyr: &Pyramid,
    uv00: (f32, f32),
    uv10: (f32, f32),
    uv01: (f32, f32),
    level: u32,
    fixed_three: bool,
    p: &Params,
) -> (Vec<u8>, [u32; 3]) {
    let n = 1u32 << (2 * level);
    let mut data = vec![0u8; super::abi::micromap_bytes(level, super::abi::FORMAT_OC1_4_STATE) as usize];
    let mut counts = [0u32; 3];
    for i in 0..n {
        let corners = super::curve::corners(i, level);
        let v = classify(pyr, corner_uvs(uv00, uv10, uv01, &corners), fixed_three, p);
        let s = v.state();
        super::curve::set_state(&mut data, i, s as u8);
        counts[match v {
            Verdict::Opaque => 0,
            Verdict::Transparent => 1,
            Verdict::Unknown(_) => 2,
        }] += 1;
    }
    (data, counts)
}

/// How a primitive's entries are put in the geometry's linkage: one of the uniform states when
/// every entry says the same (no array entry is read), else its entry of the array.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Link {
    Entry,
    Uniform(State),
}

/// Whether `data` (4-state, `level`) is uniform.
pub(crate) fn uniform(data: &[u8], level: u32) -> Link {
    let n = 1u32 << (2 * level);
    let first = super::curve::get_state(data, 0);
    if (0..n).all(|i| super::curve::get_state(data, i) == first) {
        Link::Uniform(State::from_bits(first))
    } else {
        Link::Entry
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::omm::curve::corners;

    fn solid(w: u32, a: f32) -> Pyramid {
        Pyramid::from_base(Mip::solid(w, w, a))
    }

    /// A card in the middle of a 256x256 texture: opaque in `[64, 192)` square, clear around.
    fn leaf() -> Pyramid {
        let mut m = Mip::solid(256, 256, 0.0);
        for y in 64..192 {
            for x in 64..192 {
                m.alpha[y * 256 + x] = 1.0;
            }
        }
        Pyramid::from_base(m)
    }

    fn tri(c: [(f32, f32); 3]) -> [(f32, f32); 3] {
        c
    }

    #[test]
    fn a_fully_opaque_texture_region_is_opaque() {
        let v = classify(&solid(256, 1.0), tri([(0.4, 0.4), (0.5, 0.4), (0.4, 0.5)]), false, &Params::default());
        assert_eq!(v, Verdict::Opaque);
    }

    #[test]
    fn a_fully_transparent_texel_region_is_transparent_and_never_opaque() {
        // The case that must fail if the rule ever lets clear texels through as opaque.
        let v = classify(&solid(256, 0.0), tri([(0.4, 0.4), (0.5, 0.4), (0.4, 0.5)]), false, &Params::default());
        assert_eq!(v, Verdict::Transparent);
        assert_ne!(v, Verdict::Opaque);
        assert_ne!(v.state(), State::Opaque);
        // ... and in opaque-only mode it is left to the body, still not opaque.
        let only = Params { allow_transparent: false, ..Params::default() };
        let v = classify(&solid(256, 0.0), tri([(0.4, 0.4), (0.5, 0.4), (0.4, 0.5)]), false, &only);
        assert_eq!(v, Verdict::Unknown(Why::TransparentLeftToBody));
        assert!(v.state().is_unknown());
    }

    #[test]
    fn a_region_on_the_edge_of_the_leaf_is_unknown() {
        // The leaf's left edge is at u = 0.25; a box over it holds both clear and opaque texels.
        let v = classify(&leaf(), tri([(0.24, 0.5), (0.27, 0.5), (0.24, 0.53)]), false, &Params::default());
        assert_eq!(v, Verdict::Unknown(Why::Straddles));
    }

    #[test]
    fn a_region_inside_the_leaf_stays_opaque_at_every_level_the_body_can_sample() {
        // 256 wide: highest level 2 (log2 256 - 6); the 4x4 box deep inside is opaque at 0, 1, 2.
        assert_eq!(highest_level(256, 256, 9, false), 2);
        let v = classify(&leaf(), tri([(0.45, 0.45), (0.55, 0.45), (0.45, 0.55)]), false, &Params::default());
        assert_eq!(v, Verdict::Opaque);
    }

    #[test]
    fn a_clear_region_near_the_leaf_is_unknown_when_a_coarse_level_blurs_it_with_the_leaf() {
        // Just outside the leaf (u in [0.235, 0.245], its edge at 0.25) levels 0 and 1 are clear,
        // but the bilinear taps at level 2 (64 texels wide) reach the leaf's first texel (16):
        // not transparent for every sample the body can take.
        let v = classify(&leaf(), tri([(0.235, 0.5), (0.245, 0.5), (0.235, 0.51)]), false, &Params::default());
        assert_eq!(v, Verdict::Unknown(Why::Straddles));
        // Well outside, every level is clear.
        let v = classify(&leaf(), tri([(0.15, 0.5), (0.17, 0.5), (0.15, 0.52)]), false, &Params::default());
        assert_eq!(v, Verdict::Transparent);
        // Far from the leaf, clear of the border at every level: the whole texture's clear
        // corner is not opaque whatever the rule answers.
        let v = classify(&leaf(), tri([(0.08, 0.08), (0.11, 0.08), (0.08, 0.11)]), false, &Params::default());
        assert_ne!(v, Verdict::Opaque);
    }

    #[test]
    fn a_region_whose_box_reaches_the_texture_edge_is_unknown_for_the_address_mode() {
        let v = classify(&solid(256, 1.0), tri([(0.0, 0.5), (0.02, 0.5), (0.0, 0.52)]), false, &Params::default());
        assert_eq!(v, Verdict::Unknown(Why::Edge));
        let v = classify(&solid(256, 1.0), tri([(0.98, 0.5), (1.0, 0.5), (0.98, 0.52)]), false, &Params::default());
        assert_eq!(v, Verdict::Unknown(Why::Edge));
        // Coordinates outside [0, 1] wrap or clamp by the sampler: unknown.
        let v = classify(&solid(256, 1.0), tri([(1.2, 0.5), (1.3, 0.5), (1.2, 0.6)]), false, &Params::default());
        assert_eq!(v, Verdict::Unknown(Why::Edge));
    }

    #[test]
    fn a_region_with_more_texels_than_the_cap_is_unknown() {
        let big = Params { box_cap: 16, ..Params::default() };
        let v = classify(&solid(256, 1.0), tri([(0.3, 0.3), (0.6, 0.3), (0.3, 0.6)]), false, &big);
        assert_eq!(v, Verdict::Unknown(Why::Large));
    }

    #[test]
    fn a_non_finite_coordinate_is_unknown() {
        let v = classify(&solid(64, 1.0), tri([(f32::NAN, 0.5), (0.5, 0.5), (0.5, 0.6)]), false, &Params::default());
        assert_eq!(v, Verdict::Unknown(Why::NotFinite));
    }

    #[test]
    fn alpha_just_above_the_threshold_is_not_certain_but_clearly_above_is() {
        // 0.1 passes the title's `0.1 <= alpha`, but within the margin the sampler's rounding
        // may land either side: unknown. Clearly above, opaque.
        let near = classify(&solid(256, 0.101), tri([(0.4, 0.4), (0.5, 0.4), (0.4, 0.5)]), false, &Params::default());
        assert_eq!(near, Verdict::Unknown(Why::Straddles));
        let above = classify(&solid(256, 0.2), tri([(0.4, 0.4), (0.5, 0.4), (0.4, 0.5)]), false, &Params::default());
        assert_eq!(above, Verdict::Opaque);
        let below = classify(&solid(256, 0.05), tri([(0.4, 0.4), (0.5, 0.4), (0.4, 0.5)]), false, &Params::default());
        assert_eq!(below, Verdict::Transparent);
    }

    #[test]
    fn the_highest_level_follows_the_bodys_formula() {
        assert_eq!(highest_level(1024, 1024, 11, false), 4);
        assert_eq!(highest_level(2048, 1024, 12, false), 4, "the smaller side");
        assert_eq!(highest_level(4096, 4096, 13, false), 6);
        assert_eq!(highest_level(64, 64, 7, false), 0);
        assert_eq!(highest_level(32, 32, 6, false), 0);
        assert_eq!(highest_level(1024, 1024, 11, true), 3, "the fixed class reads level 3");
        // Never past the last level the texture has.
        assert_eq!(highest_level(1024, 1024, 2, false), 1);
        assert_eq!(highest_level(1024, 1024, 2, true), 1);
    }

    #[test]
    fn the_fixed_class_is_judged_at_level_three_alone() {
        // A texture whose level 3 is clear while level 0 is solid: only the fixed class says
        // transparent (the body samples lod 3.0 exactly), the others are judged at all levels.
        let mut p = Pyramid::from_base(Mip::solid(1024, 1024, 1.0));
        for a in &mut p.mips[3].alpha {
            *a = 0.0;
        }
        let r = tri([(0.4, 0.4), (0.43, 0.4), (0.4, 0.43)]);
        assert_eq!(classify(&p, r, true, &Params::default()), Verdict::Transparent);
        assert_eq!(classify(&p, r, false, &Params::default()), Verdict::Unknown(Why::Straddles));
    }

    #[test]
    fn bake_of_the_leaf_has_opaque_clear_and_unknown_entries_and_unknown_wherever_not_certain() {
        // The primitive covers the whole texture: uv = barycentrics.
        let (data, counts) = bake(&leaf(), (0.0, 0.0), (1.0, 0.0), (0.0, 1.0), 3, false, &Params::default());
        let [opaque, clear, unknown] = counts;
        assert_eq!(opaque + clear + unknown, 64);
        assert!(opaque > 0, "the leaf's middle is certain");
        assert!(unknown > 0, "its edge is not");
        // Every entry the data holds is what the verdict said, and an opaque entry's centre is
        // inside the leaf (never a clear texel marked opaque).
        for i in 0..64 {
            let s = crate::omm::curve::get_state(&data, i);
            let c = corners(i, 3);
            let (cx, cy) = ((c[0].0 + c[1].0 + c[2].0) / 3.0, (c[0].1 + c[1].1 + c[2].1) / 3.0);
            if s == State::Opaque as u8 {
                assert!((0.25..0.75).contains(&cx) && (0.25..0.75).contains(&cy), "entry {i} at ({cx}, {cy}) is clear");
            }
            if s == State::Transparent as u8 {
                assert!(!(0.25..0.75).contains(&cx) || !(0.25..0.75).contains(&cy), "entry {i} at ({cx}, {cy}) is leaf");
            }
        }
    }

    #[test]
    fn uniform_detects_one_state_everywhere() {
        let mut data = vec![0u8; 16];
        assert_eq!(uniform(&data, 3), Link::Uniform(State::Transparent));
        for i in 0..64 {
            crate::omm::curve::set_state(&mut data, i, State::Opaque as u8);
        }
        assert_eq!(uniform(&data, 3), Link::Uniform(State::Opaque));
        crate::omm::curve::set_state(&mut data, 17, State::UnknownOpaque as u8);
        assert_eq!(uniform(&data, 3), Link::Entry);
    }
}
