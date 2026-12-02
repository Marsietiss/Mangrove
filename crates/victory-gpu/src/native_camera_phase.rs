//! Reconstruct a phase-free perspective pair from the pinned native b0 and b18
//! contracts. Callers must authenticate both fills and the selected motion path.
//! This module cannot admit a frame or identify a camera by itself.

type Matrix = [[f64; 4]; 4];

/// Signed pixels are the projected geometry translation in top-left coordinates
/// (the negative of the authored b18 sample on this specific renderer route).
/// Apply the inverse translation *after* projection; only changing P20/P21
/// would yield the wrong answer for a matrix whose homogeneous column differs.
pub(super) fn split(
    actual: [Matrix; 2],
    embedded_previous: Matrix,
    signed_pixels: [[f32; 2]; 2],
    extent: [u32; 2],
) -> Option<[Matrix; 2]> {
    if extent != [2560, 1440]
        || !signed_pixels.iter().flatten().all(|p| p.is_finite() && p.abs() <= 0.5)
        || (0..2).any(|i| (signed_pixels[0][i] - signed_pixels[1][i]).abs() < 0.004)
        || ![&actual[0], &actual[1], &embedded_previous]
            .into_iter()
            .all(|p| p[2][3] == -1. && [p[0][3], p[1][3], p[3][3]] == [0.; 3]
                && p.iter().flatten().all(|v| v.is_finite()))
    {
        return None;
    }
    let scale = [2. / f64::from(extent[0]), -2. / f64::from(extent[1])];
    let remove = |mut p: Matrix, j: [f32; 2]| {
        for row in &mut p {
            for i in 0..2 {
                row[i] -= row[3] * f64::from(j[i]) * scale[i];
            }
        }
        p
    };
    let same_lens = |a: &Matrix, b: &Matrix| {
        (0..4).all(|r| (0..4).all(|c| {
            let delta = (a[r][c] - b[r][c]).abs();
            if r == 2 && c < 2 {
                delta <= 0.002 * scale[c].abs()
            } else {
                // The exact focal/depth terms do not participate in phase subtraction.
                delta <= 1e-8
            }
        }))
    };
    let [previous, current] = std::array::from_fn(|i| remove(actual[i], signed_pixels[i]));
    if !same_lens(&previous, &current)
        || !signed_pixels.iter().any(|&j| same_lens(&previous, &remove(embedded_previous, j)))
    {
        return None;
    }
    Some([previous, current])
}
