//! The launcher's artwork, drawn by this code: the header banner (a dusk scene
//! over mangroves), the app mark (also the exe's icon: build.rs renders it at
//! build time) and the card titles' line icons. Pure: numbers in, pixels out;
//! no window code and no files. Every shape is an ellipse, a Bezier stroke or
//! a gradient placed by the numbers in this file and one fixed random seed;
//! nothing is traced from or modelled on existing pictures.
//!
//! Shapes are filled by an exact-area scanline rasteriser (signed area per
//! cell, summed along each row), so edges are anti-aliased without
//! supersampling. Gradients are dithered when quantised to 8 bits.

pub type Pt = (f32, f32);
pub type Rgb = [f32; 3];

pub fn rgb(c: u32) -> Rgb {
    [((c >> 16) & 0xFF) as f32, ((c >> 8) & 0xFF) as f32, (c & 0xFF) as f32]
}

pub fn mixc(a: Rgb, b: Rgb, t: f32) -> Rgb {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn scale(a: Rgb, s: f32) -> Rgb {
    [a[0] * s, a[1] * s, a[2] * s]
}

/// `a` lightened by `b` at strength `t` (screen blend).
fn screen(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let f = |x: f32, y: f32| 255.0 - (255.0 - x) * (255.0 - y * t) / 255.0;
    [f(a[0], b[0]), f(a[1], b[1]), f(a[2], b[2])]
}

fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Triangular noise in (-1, 1) from a pixel position (for dithering).
fn noise(x: u32, y: u32) -> f32 {
    let mut h = x.wrapping_mul(0x8DA6_B343) ^ y.wrapping_mul(0xD816_3841) ^ 0x2545_F491;
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    let a = (h & 0xFFFF) as f32 / 65535.0;
    let b = (h >> 16) as f32 / 65535.0;
    a + b - 1.0
}

/// 0..255 floats to 0x00RRGGBB, with +-1 step of triangular dither.
fn quantise(c: Rgb, x: usize, y: usize) -> u32 {
    let n = noise(x as u32, y as u32);
    let q = |v: f32| (v + n).round().clamp(0.0, 255.0) as u32;
    (q(c[0]) << 16) | (q(c[1]) << 8) | q(c[2])
}

/// Deterministic random numbers (splitmix64).
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [0, 1).
    pub fn f(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }

    pub fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f()
    }

    /// Roughly normal, mean 0, deviation 1.
    pub fn gauss(&mut self) -> f32 {
        (self.f() + self.f() + self.f() + self.f() - 2.0) * 1.732
    }
}

// ---- rasteriser ----

/// Coverage of one closed polygon (any winding; `k` scales its points), one
/// call of `put(x, y, coverage)` per touched pixel inside `w` x `h`.
pub fn raster(poly: &[Pt], k: f32, w: usize, h: usize, put: &mut dyn FnMut(usize, usize, f32)) {
    if poly.len() < 3 || w == 0 || h == 0 {
        return;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for &(x, y) in poly {
        x0 = x0.min(x * k);
        y0 = y0.min(y * k);
        x1 = x1.max(x * k);
        y1 = y1.max(y * k);
    }
    if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
        return;
    }
    let bx0 = x0.floor().max(0.0) as usize;
    let by0 = y0.floor().max(0.0) as usize;
    let bx1 = (x1.ceil().max(0.0) as usize).min(w);
    let by1 = (y1.ceil().max(0.0) as usize).min(h);
    if bx0 >= bx1 || by0 >= by1 {
        return;
    }
    let (bw, bh) = (bx1 - bx0, by1 - by0);
    let stride = bw + 2;
    let mut acc = vec![0f32; stride * bh];
    let (ox, oy) = (bx0 as f32, by0 as f32);
    for i in 0..poly.len() {
        let p = poly[i];
        let q = poly[(i + 1) % poly.len()];
        clip_line(&mut acc, stride, bw, bh, (p.0 * k - ox, p.1 * k - oy), (q.0 * k - ox, q.1 * k - oy));
    }
    for y in 0..bh {
        let mut s = 0.0f32;
        let row = &acc[y * stride..y * stride + bw];
        for (x, v) in row.iter().enumerate() {
            s += v;
            let c = s.abs().min(1.0);
            if c > 0.001 {
                put(bx0 + x, by0 + y, c);
            }
        }
    }
}

/// Split a line at x = 0 and x = w; parts outside go onto the border with the
/// same rows (which keeps every row's sum right).
#[inline(never)]
fn clip_line(acc: &mut [f32], stride: usize, w: usize, h: usize, p0: Pt, p1: Pt) {
    let wf = w as f32;
    let mut ts = [0.0f32, 1.0, 1.0, 1.0];
    let mut n = 1;
    let dx = p1.0 - p0.0;
    if dx != 0.0 {
        for bx in [0.0, wf] {
            let t = (bx - p0.0) / dx;
            if t > 0.0 && t < 1.0 {
                ts[n] = t;
                n += 1;
            }
        }
    }
    ts[n] = 1.0;
    ts[..=n].sort_by(|a, b| a.total_cmp(b));
    let at = |t: f32| ((p0.0 + dx * t).clamp(0.0, wf), p0.1 + (p1.1 - p0.1) * t);
    for i in 0..n {
        segment(acc, stride, wf, h, at(ts[i]), at(ts[i + 1]));
    }
}

/// Signed area of one line into the cells it crosses (after font-rs).
fn segment(acc: &mut [f32], stride: usize, wf: f32, h: usize, p0: Pt, p1: Pt) {
    if (p0.1 - p1.1).abs() <= f32::EPSILON {
        return;
    }
    let (dir, p0, p1) = if p0.1 < p1.1 { (1.0, p0, p1) } else { (-1.0, p1, p0) };
    let dxdy = (p1.0 - p0.0) / (p1.1 - p0.1);
    let mut x = p0.0;
    if p0.1 < 0.0 {
        x -= p0.1 * dxdy;
    }
    let y_start = p0.1.max(0.0) as usize;
    let y_end = (p1.1.ceil().max(0.0) as usize).min(h);
    for y in y_start..y_end {
        let row = y * stride;
        let dy = ((y + 1) as f32).min(p1.1) - (y as f32).max(p0.1);
        let xnext = (x + dxdy * dy).clamp(0.0, wf);
        let d = dy * dir;
        let (x0, x1) = if x < xnext { (x, xnext) } else { (xnext, x) };
        let x0floor = x0.floor();
        let x0i = x0floor as usize;
        let x1ceil = x1.ceil();
        let x1i = x1ceil as usize;
        if x1i <= x0i + 1 {
            let xmf = 0.5 * (x + xnext) - x0floor;
            acc[row + x0i] += d - d * xmf;
            acc[row + x0i + 1] += d * xmf;
        } else {
            let s = (x1 - x0).recip();
            let x0f = x0 - x0floor;
            let a0 = 0.5 * s * (1.0 - x0f) * (1.0 - x0f);
            let x1f = x1 - x1ceil + 1.0;
            let am = 0.5 * s * x1f * x1f;
            acc[row + x0i] += d * a0;
            if x1i == x0i + 2 {
                acc[row + x0i + 1] += d * (1.0 - a0 - am);
            } else {
                let a1 = s * (1.5 - x0f);
                acc[row + x0i + 1] += d * (a1 - a0);
                for xi in x0i + 2..x1i - 1 {
                    acc[row + xi] += d * s;
                }
                let a2 = a1 + (x1i - x0i - 3) as f32 * s;
                acc[row + x1i - 1] += d * (1.0 - a2 - am);
            }
            acc[row + x1i] += d * am;
        }
        x = xnext;
    }
}

/// Coverage per pixel (0..1), rows top to bottom; shapes join by maximum.
pub struct Mask {
    pub w: usize,
    pub h: usize,
    pub a: Vec<f32>,
}

impl Mask {
    pub fn new(w: usize, h: usize) -> Mask {
        Mask { w, h, a: vec![0.0; w * h] }
    }

    pub fn fill(&mut self, poly: &[Pt], k: f32) {
        let (w, a) = (self.w, &mut self.a);
        raster(poly, k, w, self.h, &mut |x, y, c| {
            let d = &mut a[y * w + x];
            if c > *d {
                *d = c;
            }
        });
    }

    pub fn fill_all(&mut self, polys: &[Vec<Pt>], k: f32) {
        for p in polys {
            self.fill(p, k);
        }
    }

    pub fn at(&self, x: i32, y: i32) -> f32 {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h {
            0.0
        } else {
            self.a[y as usize * self.w + x as usize]
        }
    }

    /// Bilinear sample at pixel-space (x, y), pixel centres at +0.5.
    pub fn sample(&self, x: f32, y: f32) -> f32 {
        let (fx, fy) = (x - 0.5, y - 0.5);
        let (ix, iy) = (fx.floor() as i32, fy.floor() as i32);
        let (tx, ty) = (fx - ix as f32, fy - iy as f32);
        let a = self.at(ix, iy) * (1.0 - tx) + self.at(ix + 1, iy) * tx;
        let b = self.at(ix, iy + 1) * (1.0 - tx) + self.at(ix + 1, iy + 1) * tx;
        a * (1.0 - ty) + b * ty
    }
}

// ---- shapes (points in the caller's units; `k` = pixels per unit, used only
// to choose how finely curves are cut) ----

pub fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32, k: f32) -> Vec<Pt> {
    let n = (((rx + ry) * k * 1.6) as usize).clamp(12, 160);
    (0..n)
        .map(|i| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            (cx + rx * a.cos(), cy + ry * a.sin())
        })
        .collect()
}

fn cubic(p: [Pt; 4], t: f32) -> Pt {
    let u = 1.0 - t;
    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    (
        a * p[0].0 + b * p[1].0 + c * p[2].0 + d * p[3].0,
        a * p[0].1 + b * p[1].1 + c * p[2].1 + d * p[3].1,
    )
}

fn cubic_pts(p: [Pt; 4], k: f32) -> Vec<Pt> {
    let len = dist(p[0], p[1]) + dist(p[1], p[2]) + dist(p[2], p[3]);
    let n = ((len * k / 2.0) as usize).clamp(6, 64);
    (0..=n).map(|i| cubic(p, i as f32 / n as f32)).collect()
}

fn dist(a: Pt, b: Pt) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// A band along `pts`, `w0` wide at the start and `w1` at the end (flat ends).
pub fn stroke(pts: &[Pt], w0: f32, w1: f32) -> Vec<Pt> {
    let n = pts.len();
    if n < 2 {
        return Vec::new();
    }
    let mut left = Vec::with_capacity(n);
    let mut right = Vec::with_capacity(n);
    for i in 0..n {
        let a = pts[i.saturating_sub(1)];
        let b = pts[(i + 1).min(n - 1)];
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let l = (dx * dx + dy * dy).sqrt().max(1e-6);
        let (nx, ny) = (-dy / l, dx / l);
        let w = 0.5 * (w0 + (w1 - w0) * i as f32 / (n - 1) as f32);
        left.push((pts[i].0 + nx * w, pts[i].1 + ny * w));
        right.push((pts[i].0 - nx * w, pts[i].1 - ny * w));
    }
    right.reverse();
    left.extend(right);
    left
}

/// Round-capped, round-joined line through `pts`, as separate shapes.
pub fn polyline(out: &mut Vec<Vec<Pt>>, pts: &[Pt], width: f32, k: f32) {
    let r = width * 0.5;
    for p in pts.windows(2) {
        out.push(stroke(p, width, width));
    }
    for &p in pts {
        out.push(ellipse(p.0, p.1, r, r, k));
    }
}

/// Rounded rectangle outline (as an open path closed back to its start).
fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Vec<Pt> {
    let mut v = Vec::new();
    let corners = [(x + w - r, y + r, -0.25f32), (x + w - r, y + h - r, 0.0), (x + r, y + h - r, 0.25), (x + r, y + r, 0.5)];
    for (cx, cy, start) in corners {
        for i in 0..=6 {
            let a = (start + 0.25 * i as f32 / 6.0) * std::f32::consts::TAU;
            v.push((cx + r * a.cos(), cy + r * a.sin()));
        }
    }
    v.push(v[0]);
    v
}

// ---- mangroves ----

/// One mangrove standing in water at `wl`: a low, bushy dome of a crown on a
/// few short stems, and under it a tangle of prop roots arching out and down
/// into the water. Units are banner units; `size` is the height from the
/// water to the crown's top.
fn mangrove(out: &mut Vec<Vec<Pt>>, r: &mut Rng, x: f32, wl: f32, size: f32, k: f32) {
    let half_w = size * r.range(0.62, 0.78);
    let crown_h = size * r.range(0.40, 0.46);
    let base = wl - size * 0.56; // the crown's underside
    let root_zone = size * 0.34; // roots leave the stems below wl - root_zone
    let stem_w = (size * 0.034).max(1.0);
    // Stems: two to four, from the roots up into the crown, fanning out.
    let stems = ((size / 18.0) as usize + 1).clamp(1, 4);
    let mut feet = Vec::new();
    for i in 0..stems {
        let f = if stems == 1 { 0.0 } else { i as f32 / (stems - 1) as f32 * 2.0 - 1.0 };
        let foot = x + f * size * 0.05 + r.range(-0.02, 0.02) * size;
        let top = x + f * half_w * r.range(0.30, 0.45);
        let p = [(foot, wl - root_zone * 0.55), (foot, wl - root_zone * 1.1), (top, base + size * 0.04), (top, base - crown_h * 0.3)];
        out.push(stroke(&cubic_pts(p, k), stem_w * 1.2, stem_w * 0.8));
        feet.push(foot);
    }
    // Prop roots: a tangle, each leaving a stem at its own height, arching up
    // and out, then down into the water.
    let roots = ((size / 6.0) as usize + 5).min(18);
    for i in 0..roots {
        let side = if i % 2 == 0 { 1.0 } else { -1.0 };
        let xs = feet[i % feet.len()] + side * r.range(0.0, 0.02) * size;
        let hs = root_zone * r.range(0.45, 1.0);
        let reach = side * size * r.range(0.10, 0.52) * (0.6 + 0.4 * hs / root_zone);
        let xe = xs + reach;
        let p = [
            (xs, wl - hs),
            (xs + reach * r.range(0.25, 0.45), wl - hs - root_zone * r.range(0.04, 0.22)),
            (xe - reach * r.range(0.0, 0.12), wl - hs * r.range(0.25, 0.55)),
            (xe, wl + 1.0),
        ];
        let w = (size * r.range(0.016, 0.026)).max(0.85);
        out.push(stroke(&cubic_pts(p, k), w, (w * 0.75).max(0.75)));
    }
    // A drop root or two from under the crown, curving on the way down.
    if size > 40.0 {
        for _ in 0..(size / 70.0) as usize + 1 {
            let ax = x + r.range(0.35, 0.6) * half_w * if r.f() < 0.5 { -1.0 } else { 1.0 };
            let bend = r.range(0.04, 0.09) * size * (ax - x).signum();
            let p = [(ax, base - 2.0), (ax + bend * 0.2, base + (wl - base) * 0.3), (ax + bend, wl - (wl - base) * 0.3), (ax + bend * 1.3, wl + 1.0)];
            out.push(stroke(&cubic_pts(p, k), (size * 0.011).max(0.7), (size * 0.008).max(0.6)));
        }
    }
    // Crown: a lumpy underside of overlapping ellipses, then a dome of round
    // clumps, smaller toward its edges.
    let n = 7;
    for j in 0..n {
        let f = (j as f32 + 0.5) / n as f32 * 2.0 - 1.0;
        let rx = half_w / n as f32 * r.range(1.5, 2.0);
        let cx = x + f * (half_w - rx * 0.6);
        out.push(ellipse(cx, base - crown_h * r.range(0.10, 0.22), rx, crown_h * r.range(0.18, 0.26), k));
    }
    let clumps = ((size / 3.0) as usize + 8).min(36);
    for _ in 0..clumps {
        let u = r.range(-1.0, 1.0);
        let dome = (1.0 - u * u).max(0.0).sqrt();
        let v = r.f().powf(0.8) * dome;
        let rad = crown_h * r.range(0.20, 0.34) * (1.0 - 0.35 * u.abs());
        let cx = x + u * (half_w - rad * 0.9);
        let cy = base - crown_h * 0.2 - v * (crown_h * 0.8 - rad * 0.9);
        out.push(ellipse(cx, cy, rad * r.range(1.1, 1.35), rad, k));
    }
}

/// The far shore: a low, bumpy line of trees on the horizon, with a gap
/// around `gap` (x from..to) where open water reaches the sky.
fn far_shore(out: &mut Vec<Vec<Pt>>, r: &mut Rng, w: f32, hz: f32, gap: (f32, f32), k: f32) {
    let mut x = -10.0;
    while x < w + 10.0 {
        let fade = if x > gap.0 && x < gap.1 {
            0.0
        } else {
            let d = (gap.0 - x).max(x - gap.1);
            smooth(0.0, 60.0, d)
        };
        if fade > 0.05 {
            let rx = r.range(5.0, 13.0);
            let ry = r.range(2.5, 6.5) * (0.45 + 0.55 * fade);
            out.push(ellipse(x, hz - ry * 0.55, rx, ry, k));
            if r.f() < 0.18 * fade {
                // A taller crown now and then.
                let s = r.range(8.0, 13.0);
                out.push(ellipse(x + r.range(-4.0, 4.0), hz - s * 0.75, s * 0.75, s * 0.42, k));
            }
        }
        x += r.range(4.0, 9.0);
    }
}

// ---- the banner ----

struct Cloud {
    x: f32,
    y: f32,
    rx: f32,
    ry: f32,
    col: Rgb,
    a: f32,
}

struct Scene {
    w: f32,
    h: f32,
    hz: f32,
    sun: Pt,
    sun_r: f32,
    clouds: Vec<Cloud>,
}

const SKY: [(f32, u32); 7] = [
    (0.00, 0x0E0C29),
    (0.22, 0x1F174A),
    (0.45, 0x43215F),
    (0.63, 0x7A2A69),
    (0.78, 0xB93E66),
    (0.91, 0xE96A52),
    (1.00, 0xFFA257),
];

fn ramp(stops: &[(f32, u32)], t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    for s in stops.windows(2) {
        if t <= s[1].0 {
            let u = (t - s[0].0) / (s[1].0 - s[0].0);
            let u = u * u * (3.0 - 2.0 * u) * 0.5 + u * 0.5;
            return mixc(rgb(s[0].1), rgb(s[1].1), u);
        }
    }
    rgb(stops[stops.len() - 1].1)
}

impl Scene {
    #[inline(never)]
    fn sky(&self, x: f32, y: f32) -> Rgb {
        let mut c = ramp(&SKY, y / self.hz);
        let (dx, dy) = (x - self.sun.0, y - self.sun.1);
        let wide = (-((dx / (self.w * 0.26)).powi(2) + (dy / 50.0).powi(2))).exp();
        c = screen(c, rgb(0xFF8A4E), 0.55 * wide);
        let halo = (-(dx * dx + dy * dy) / (30.0 * 30.0)).exp();
        c = screen(c, rgb(0xFFD08A), 0.75 * halo);
        for cl in &self.clouds {
            let e = ((x - cl.x) / cl.rx).powi(2) + ((y - cl.y) / cl.ry).powi(2);
            if e < 9.0 {
                c = mixc(c, cl.col, cl.a * (-e * 1.4).exp());
            }
        }
        c
    }

    #[inline(never)]
    fn water(&self, x: f32, y: f32) -> Rgb {
        let d = y - self.hz;
        let t = (d / (self.h - self.hz)).clamp(0.0, 1.0);
        let my = (self.hz - 1.0 - d * 1.5).max(0.0);
        let ripple = (y * 1.7 + (x * 0.012 + y * 0.31).sin() * 2.4).sin();
        let refl = self.sky(x + ripple * 1.5, my);
        let mut c = mixc(scale(refl, 0.60), rgb(0x150B22), 0.22 + 0.60 * smooth(0.0, 1.0, t));
        c = scale(c, 1.0 + 0.07 * ripple * (1.0 - t));
        let dx = x - self.sun.0;
        let path = (-(dx / (7.0 + 55.0 * t)).powi(2)).exp() * (1.0 - t).powf(1.4);
        screen(c, rgb(0xFF9452), 0.32 * path)
    }

    fn sun_col(&self, y: f32) -> Rgb {
        let t = ((y - (self.sun.1 - self.sun_r)) / (2.0 * self.sun_r)).clamp(0.0, 1.0);
        mixc(rgb(0xFFF0C2), rgb(0xFFAE55), t)
    }
}

struct Layer {
    mask: Mask,
    /// Water line (banner units): the reflection mirrors about it.
    wl: f32,
    col: Rgb,
    /// How much of the sky shows through (distance haze).
    haze: f32,
    /// Reflection strength, and the mist left above the water line.
    refl: f32,
    mist: f32,
}

/// The header banner, `w` x `h` pixels at `k` pixels per banner unit, fading
/// into `bg` at the bottom. 0x00RRGGBB, rows top to bottom.
pub fn banner(w: usize, h: usize, k: f32, bg: u32) -> Vec<u32> {
    let uw = w as f32 / k;
    let uh = h as f32 / k;
    let hz = 84.0;
    let sun = (uw * 0.615, hz - 7.0);
    let mut rng = Rng::new(0x4D41_4E47_524F_5645);
    // Cloud banks: soft puffs along a line. High ones dusky violet, low ones
    // near the sun lit from below.
    let banks: [(f32, f32, f32, f32, u32, f32); 6] = [
        (0.20, 20.0, 0.30, 5.0, 0x34225E, 0.40),
        (0.50, 14.0, 0.22, 4.0, 0x2E1E58, 0.35),
        (0.10, 44.0, 0.16, 3.5, 0x5C2C72, 0.30),
        (0.74, 40.0, 0.18, 3.6, 0xD87A8E, 0.26),
        (0.50, 60.0, 0.16, 2.8, 0xFF9E86, 0.24),
        (0.83, 66.0, 0.14, 2.2, 0xFFBE8C, 0.28),
    ];
    let mut clouds = Vec::new();
    for (fx, y, len, thick, col, a) in banks {
        let n = 7;
        let len = len * uw;
        for j in 0..n {
            let t = j as f32 / (n - 1) as f32 - 0.5;
            clouds.push(Cloud {
                x: uw * fx + t * len + rng.range(-0.05, 0.05) * len,
                y: y + rng.range(-0.5, 0.5) * thick,
                rx: len / n as f32 * rng.range(1.0, 1.7) * (1.0 - t.abs()),
                ry: thick * rng.range(0.55, 1.05),
                col: rgb(col),
                a: a * rng.range(0.6, 1.0),
            });
        }
    }
    let sc = Scene { w: uw, h: uh, hz, sun, sun_r: 15.0, clouds };

    // Layers, far to near.
    let mut far = Vec::new();
    far_shore(&mut far, &mut rng, uw, hz, (sun.0 - 70.0, sun.0 + 55.0), k);
    let mut back = Vec::new();
    for (fx, s) in [(0.06, 15.0), (0.20, 20.0), (0.27, 13.0), (0.43, 22.0), (0.50, 15.0), (0.74, 18.0), (0.84, 14.0)] {
        mangrove(&mut back, &mut rng, uw * fx, hz + 2.0, s, k);
    }
    let mut mid = Vec::new();
    for (fx, s) in [(0.355, 40.0), (0.545, 30.0), (0.70, 46.0)] {
        mangrove(&mut mid, &mut rng, uw * fx, hz + 6.0, s, k);
    }
    let mut near = Vec::new();
    mangrove(&mut near, &mut rng, uw - 175.0, 104.0, 92.0, k);
    mangrove(&mut near, &mut rng, uw - 48.0, 106.0, 150.0, k);
    let layer = |polys: &[Vec<Pt>], wl: f32, col: u32, haze: f32, refl: f32, mist: f32| {
        let mut m = Mask::new(w, h);
        m.fill_all(polys, k);
        Layer { mask: m, wl, col: rgb(col), haze, refl, mist }
    };
    let layers = [
        layer(&far, hz, 0x3B1C4C, 0.42, 0.45, 0.30),
        layer(&back, hz + 2.0, 0x2E173E, 0.30, 0.55, 0.22),
        layer(&mid, hz + 6.0, 0x1E1029, 0.14, 0.65, 0.12),
        layer(&near, 105.0, 0x10091A, 0.03, 0.70, 0.0),
    ];
    let mut sun_mask = Mask::new(w, h);
    sun_mask.fill(&ellipse(sun.0, sun.1, sc.sun_r, sc.sun_r, k), k);

    // Birds: shallow wing strokes above and right of the sun.
    let mut birds = Vec::new();
    for &(bx, by, s) in &[(0.655, 30.0, 6.0), (0.672, 37.0, 4.6), (0.690, 28.0, 3.8), (0.640, 43.0, 3.4), (0.705, 41.0, 3.0)] {
        let bx = uw * bx;
        let tip = s * rng.range(0.25, 0.45);
        let l = [(bx - s, by - tip), (bx - s * 0.55, by - s * 0.55), (bx - s * 0.2, by - s * 0.2), (bx, by)];
        let rr = [(bx, by), (bx + s * 0.2, by - s * 0.22), (bx + s * 0.6, by - s * 0.5), (bx + s * 1.05, by - tip * 1.1)];
        birds.push(stroke(&cubic_pts(l, k), 0.8, 1.25));
        birds.push(stroke(&cubic_pts(rr, k), 1.25, 0.8));
    }
    let mut bird_mask = Mask::new(w, h);
    bird_mask.fill_all(&birds, k);

    // Base: sky, sun, water.
    let mut img: Vec<Rgb> = vec![[0.0; 3]; w * h];
    for py in 0..h {
        let y = (py as f32 + 0.5) / k;
        for px in 0..w {
            let x = (px as f32 + 0.5) / k;
            let i = py * w + px;
            img[i] = if y < hz {
                let c = sc.sky(x, y);
                let s = sun_mask.a[i];
                if s > 0.0 { mixc(c, sc.sun_col(y), s) } else { c }
            } else {
                sc.water(x, y)
            };
            // The horizon line: soft, so it does not alias.
            let e = (y - hz).abs();
            if e < 1.2 {
                img[i] = mixc(img[i], scale(sc.sky(x, hz - 0.5), 1.08), 0.35 * (1.0 - e / 1.2));
            }
        }
    }

    // The sun's path on the water: broken horizontal streaks.
    let streaks = 70;
    for _ in 0..streaks {
        let t = rng.f().powf(1.5);
        let y = hz + 1.5 + t * 52.0;
        let spread = 3.0 + t * 40.0;
        let x = sun.0 + rng.gauss() * spread * 0.55;
        let len = 3.0 + t * 20.0 + rng.f() * 8.0;
        let th = 0.7 + t * 0.9;
        let a = 0.95 * (1.0 - t).powf(0.9) * rng.range(0.55, 1.0);
        let col = mixc(rgb(0xFFE6B0), rgb(0xFF9A5A), t);
        let poly = stroke(&[(x - len * 0.5, y), (x + len * 0.5, y)], th, th);
        raster(&poly, k, w, h, &mut |px, py, c| {
            let i = py * w + px;
            img[i] = screen(img[i], col, a * c);
        });
    }

    // Layers, each with its reflection and the mist above its water line.
    for l in &layers {
        for py in 0..h {
            let y = (py as f32 + 0.5) / k;
            let mist = if l.mist > 0.0 { l.mist * (-((y - (l.wl - 3.0)) / 5.0).powi(2)).exp() } else { 0.0 };
            for px in 0..w {
                let x = (px as f32 + 0.5) / k;
                let i = py * w + px;
                let mut c = img[i];
                if y > l.wl {
                    let d = y - l.wl;
                    let my = l.wl - d;
                    let wob = ((y * 1.3 + x * 0.045).sin() * 0.8 + (y * 3.3).sin() * 0.35) * k;
                    let a = l.mask.sample(px as f32 + 0.5 + wob, my * k);
                    if a > 0.0 {
                        let band = 0.80 + 0.20 * (y * 2.4 + x * 0.01).sin();
                        let fade = 1.0 - 0.65 * smooth(0.0, 34.0, d);
                        let rc = mixc(scale(l.col, 0.85), c, 0.25);
                        c = mixc(c, rc, (a * l.refl * band * fade).min(1.0));
                    }
                }
                let a = l.mask.a[i];
                if a > 0.0 {
                    let body = mixc(l.col, sc.sky(x, y.min(hz - 0.5)), l.haze);
                    c = mixc(c, body, a);
                }
                if mist > 0.003 {
                    let m = scale(sc.sky(x, hz - 1.0), 1.05);
                    c = mixc(c, m, mist.min(1.0));
                }
                img[i] = c;
            }
        }
    }

    // Birds, the title's shade on the left, and the fade into the window.
    let bird = rgb(0x1A1026);
    let bgc = rgb(bg);
    let mut out = vec![0u32; w * h];
    for py in 0..h {
        let y = (py as f32 + 0.5) / k;
        let fade = smooth(98.0, uh, y);
        for px in 0..w {
            let x = (px as f32 + 0.5) / k;
            let i = py * w + px;
            let mut c = img[i];
            let b = bird_mask.a[i];
            if b > 0.0 {
                c = mixc(c, mixc(bird, sc.sky(x, y), 0.15), b);
            }
            let shade = 0.55 * (1.0 - smooth(0.0, 470.0, x)) * (1.0 - smooth(60.0, 100.0, y));
            if shade > 0.0 {
                c = mixc(c, rgb(0x0A0815), shade);
            }
            if fade > 0.0 {
                c = mixc(c, bgc, fade);
            }
            out[i] = quantise(c, px, py);
        }
    }
    out
}

// ---- the mark (app icon) ----

/// The app mark at `size` x `size` pixels: a mangrove before a low sun, in a
/// disc. Straight-alpha RGBA, rows top to bottom. Small sizes get fewer roots
/// and thicker lines so the shape survives.
pub fn mark(size: usize) -> Vec<u8> {
    let s = size as f32;
    let k = s; // shapes in 0..1 units
    let px = 1.0 / s; // one pixel in units
    let r0 = 0.5 - 0.35 * px;
    let mut disc = Mask::new(size, size);
    disc.fill(&ellipse(0.5, 0.5, r0, r0, k), k);
    let wy = 0.70; // water line

    let mut tree = Vec::new();
    let line = |u: f32| u.max(1.05 * px);
    // Crown: a lumpy dome, wider than tall, with an uneven underside.
    let crown: &[(f32, f32, f32, f32)] = if size <= 20 {
        &[(0.50, 0.30, 0.22, 0.15), (0.30, 0.38, 0.16, 0.11), (0.70, 0.38, 0.16, 0.11), (0.50, 0.40, 0.20, 0.08)]
    } else {
        &[
            (0.29, 0.385, 0.155, 0.10),
            (0.71, 0.385, 0.155, 0.10),
            (0.50, 0.33, 0.20, 0.14),
            (0.38, 0.265, 0.13, 0.10),
            (0.62, 0.265, 0.13, 0.10),
            (0.50, 0.205, 0.12, 0.085),
            (0.24, 0.435, 0.09, 0.05),
            (0.39, 0.45, 0.11, 0.05),
            (0.61, 0.45, 0.11, 0.05),
            (0.76, 0.435, 0.09, 0.05),
        ]
    };
    for &(cx, cy, rx, ry) in crown {
        tree.push(ellipse(cx, cy, rx, ry, k));
    }
    // One trunk; at 16 px it runs down to the water between two arches.
    let small = size <= 20;
    let tw = line(if small { 0.095 } else { 0.065 });
    // Above that it ends where the inner roots leave it (no stub below them).
    let foot = if small { wy + 0.03 } else { 0.575 };
    tree.push(stroke(&[(0.5, 0.40), (0.5, foot)], tw, tw * 0.9));
    // Prop roots: arches that leave the trunk (the outer ones higher), rise a
    // little, then come down into the water.
    let ends: &[f32] = match size {
        0..=20 => &[-0.27, 0.27],
        21..=40 => &[-0.31, -0.15, 0.15, 0.31],
        _ => &[-0.33, -0.22, -0.11, 0.11, 0.22, 0.33],
    };
    let rw = line(if small { 0.075 } else if size <= 40 { 0.048 } else { 0.038 });
    for &e in ends {
        let side = e.signum();
        let ys = 0.60 - e.abs() * 0.30;
        let p = [
            (0.5 + side * 0.012, ys),
            (0.5 + e * 0.55, ys - 0.05 - e.abs() * 0.10),
            (0.5 + e * 1.02, ys - 0.01),
            (0.5 + e, wy + 0.03),
        ];
        tree.push(stroke(&cubic_pts(p, k), rw, rw * 0.85));
    }
    let mut tm = Mask::new(size, size);
    tm.fill_all(&tree, k);

    // Sun-path streaks on the water (large sizes only).
    let mut streak = Mask::new(size, size);
    if size >= 32 {
        let rows: &[(f32, f32, f32)] = &[(0.76, 0.25, 0.026), (0.83, 0.17, 0.022), (0.90, 0.10, 0.018)];
        for &(y, half, th) in rows {
            let th = th.max(1.0 * px);
            streak.fill(&stroke(&[(0.5 - half, y), (0.5 + half, y)], th, th), k);
        }
    }

    let sky = [(0.0, 0xFFE193), (0.30, 0xFFB85E), (0.55, 0xFF8550), (0.70, 0xF0604F)];
    let mut out = vec![0u8; size * size * 4];
    for py in 0..size {
        let y = (py as f32 + 0.5) / s;
        for pxi in 0..size {
            let i = py * size + pxi;
            let a = disc.a[i];
            if a <= 0.0 {
                continue;
            }
            let mut c = if y < wy {
                ramp(&sky, y / wy * 0.70)
            } else {
                mixc(rgb(0x5A2150), rgb(0x2A1034), smooth(wy, 1.0, y))
            };
            if streak.a[i] > 0.0 {
                c = mixc(c, rgb(0xFFB070), streak.a[i] * 0.9);
            }
            let t = tm.a[i];
            if t > 0.0 {
                c = mixc(c, rgb(0x1C0E24), t);
            }
            let o = i * 4;
            out[o] = c[0].round().clamp(0.0, 255.0) as u8;
            out[o + 1] = c[1].round().clamp(0.0, 255.0) as u8;
            out[o + 2] = c[2].round().clamp(0.0, 255.0) as u8;
            out[o + 3] = (a * 255.0).round() as u8;
        }
    }
    out
}

// ---- line icons ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Folder,
    Console,
    Pc,
    Memory,
    Picture,
    Sliders,
}

pub const ICONS: [Icon; 6] = [Icon::Folder, Icon::Console, Icon::Pc, Icon::Memory, Icon::Picture, Icon::Sliders];

/// A line icon on a 16-unit grid, `size` pixels square, one stroke weight.
pub fn line_icon(icon: Icon, size: usize) -> Mask {
    let k = size as f32 / 16.0;
    // Stroke: 1.5 units, but never under 1.25 pixels or over 2.5.
    let sw = (1.5 * k).clamp(1.25, 2.5) / k;
    let mut v: Vec<Vec<Pt>> = Vec::new();
    let mut dots: Vec<(f32, f32, f32)> = Vec::new();
    match icon {
        Icon::Folder => {
            let p = [(1.75, 3.5), (6.0, 3.5), (7.5, 5.0), (14.25, 5.0), (14.25, 12.75), (1.75, 12.75), (1.75, 3.5)];
            polyline(&mut v, &p, sw, k);
            polyline(&mut v, &[(1.75, 7.0), (14.25, 7.0)], sw, k);
        }
        Icon::Console => {
            // A rounded pad with grips, a cross and two buttons.
            let mut body = Vec::new();
            for i in 0..=24 {
                let a = i as f32 / 24.0 * std::f32::consts::TAU;
                let (c, s) = (a.cos(), a.sin());
                let grip = if s > 0.0 { 1.0 + 0.55 * s.powi(3) * c.abs().powf(0.5) } else { 1.0 };
                body.push((8.0 + 6.4 * c, 8.4 + 3.6 * s * grip));
            }
            polyline(&mut v, &body, sw, k);
            polyline(&mut v, &[(3.75, 8.25), (6.75, 8.25)], sw, k);
            polyline(&mut v, &[(5.25, 6.75), (5.25, 9.75)], sw, k);
            dots.push((10.6, 7.4, 0.95));
            dots.push((12.0, 9.2, 0.95));
        }
        Icon::Pc => {
            polyline(&mut v, &rounded_rect_path(1.75, 2.5, 12.5, 8.75, 1.25), sw, k);
            polyline(&mut v, &[(8.0, 11.25), (8.0, 13.5)], sw, k);
            polyline(&mut v, &[(5.0, 13.5), (11.0, 13.5)], sw, k);
        }
        Icon::Memory => {
            // A memory module: board, three chips, contacts.
            polyline(&mut v, &rounded_rect_path(1.75, 4.0, 12.5, 6.5, 0.75), sw, k);
            for cx in [4.5, 8.0, 11.5] {
                v.push(rect_poly(cx - 1.2, 5.75, 2.4, 2.6));
            }
            for x in [3.0, 5.0, 7.0, 9.0, 11.0, 13.0] {
                polyline(&mut v, &[(x, 10.5), (x, 12.75)], sw * 0.85, k);
            }
        }
        Icon::Picture => {
            polyline(&mut v, &rounded_rect_path(1.75, 2.75, 12.5, 10.5, 1.25), sw, k);
            polyline(&mut v, &[(1.75, 11.5), (5.75, 7.5), (8.75, 10.5), (10.5, 8.75), (14.25, 12.5)], sw, k);
            dots.push((10.75, 5.75, 1.35));
        }
        Icon::Sliders => {
            for (y, kx) in [(4.0, 10.5), (8.0, 5.5), (12.0, 9.0)] {
                polyline(&mut v, &[(1.75, y), (kx - 2.0, y)], sw, k);
                polyline(&mut v, &[(kx + 2.0, y), (14.25, y)], sw, k);
                let ring = ellipse(kx, y, 1.9, 1.9, k);
                let mut ring_pts = ring.clone();
                ring_pts.push(ring[0]);
                polyline(&mut v, &ring_pts, sw * 0.9, k);
            }
        }
    }
    for (x, y, r) in dots {
        v.push(ellipse(x, y, r, r, k));
    }
    let mut m = Mask::new(size, size);
    m.fill_all(&v, k);
    m
}

fn rect_poly(x: f32, y: f32, w: f32, h: f32) -> Vec<Pt> {
    vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sum(m: &Mask) -> f32 {
        m.a.iter().sum()
    }

    #[test]
    fn raster_areas_are_exact() {
        // A square off the pixel grid, a circle, and both partly outside.
        let mut m = Mask::new(40, 30);
        m.fill(&rect_poly(2.3, 3.7, 10.0, 10.0), 1.0);
        assert!((sum(&m) - 100.0).abs() < 0.01, "{}", sum(&m));
        let mut m = Mask::new(40, 40);
        m.fill(&ellipse(20.0, 20.0, 9.0, 9.0, 1.0), 1.0);
        let circle = std::f32::consts::PI * 81.0;
        assert!((sum(&m) - circle).abs() / circle < 0.01, "{}", sum(&m));
        let mut m = Mask::new(20, 20);
        m.fill(&rect_poly(-5.5, -3.0, 10.0, 8.0), 1.0); // visible 4.5 x 5
        assert!((sum(&m) - 22.5).abs() < 0.01, "{}", sum(&m));
        let mut m = Mask::new(20, 20);
        m.fill(&rect_poly(14.25, 15.0, 10.0, 10.0), 1.0); // visible 5.75 x 5
        assert!((sum(&m) - 28.75).abs() < 0.01, "{}", sum(&m));
        // A slanted edge crossing the left border.
        let mut m = Mask::new(10, 10);
        m.fill(&[(-4.0, 0.0), (6.0, 0.0), (-4.0, 10.0)], 1.0); // visible: trapezoid
        let want = 0.5 * (6.0 + 0.0) * 6.0; // x from 0: width 6 at y=0 down to 0 at y=6
        assert!((sum(&m) - want).abs() < 0.05, "{}", sum(&m));
        // Coverage never above 1 where shapes overlap (union by maximum).
        let mut m = Mask::new(20, 20);
        m.fill(&ellipse(10.0, 10.0, 6.0, 6.0, 1.0), 1.0);
        m.fill(&ellipse(12.0, 10.0, 6.0, 6.0, 1.0), 1.0);
        assert!(m.a.iter().all(|&a| (0.0..=1.0).contains(&a)));
    }

    #[test]
    fn banner_is_fixed_dithered_and_fades_into_the_window() {
        let (w, h, k) = (528, 75, 0.5);
        let a = banner(w, h, k, 0x15131C);
        assert_eq!(a.len(), w * h);
        assert_eq!(a, banner(w, h, k, 0x15131C), "same picture every time");
        // The last row is the window colour (within the dither).
        for &p in &a[(h - 1) * w..] {
            for s in [16, 8, 0] {
                let (got, want) = ((p >> s) & 0xFF, (0x15131C >> s) & 0xFF);
                assert!(got.abs_diff(want) <= 1, "{p:06X}");
            }
        }
        // Dither: no long run of one colour in the sky's gradient.
        let mut longest = 0;
        for y in 2..40 {
            let mut run = 1;
            for x in 1..w {
                run = if a[y * w + x] == a[y * w + x - 1] { run + 1 } else { 1 };
                longest = longest.max(run);
            }
        }
        assert!(longest < 40, "longest flat run {longest}");
        // Darker at the top than at the horizon.
        let luma = |p: u32| ((p >> 16) & 0xFF) + ((p >> 8) & 0xFF) + (p & 0xFF);
        assert!(luma(a[2 * w + w / 2]) < luma(a[42 * w + (w as f32 * 0.615) as usize]));
    }

    #[test]
    fn mark_sizes_have_a_round_edge_and_a_solid_middle() {
        for size in [16, 24, 32, 48, 256] {
            let m = mark(size);
            assert_eq!(m.len(), size * size * 4);
            assert_eq!(m[3], 0, "corner is clear at {size}");
            let c = (size / 2 * size + size / 2) * 4;
            assert_eq!(m[c + 3], 255, "middle is solid at {size}");
            // The tree is dark against the disc somewhere in the middle column.
            let dark = (0..size).any(|y| {
                let o = (y * size + size / 2) * 4;
                m[o + 3] == 255 && (m[o] as u32 + m[o + 1] as u32 + m[o + 2] as u32) < 150
            });
            assert!(dark, "tree visible at {size}");
        }
    }

    #[test]
    fn line_icons_stay_inside_their_box() {
        for size in [14, 16, 21, 24] {
            for icon in ICONS {
                let m = line_icon(icon, size);
                let ink: f32 = sum(&m);
                assert!(ink > size as f32, "{icon:?} at {size}: {ink}");
                // Nothing touches the outermost pixel ring (no clipped strokes).
                for i in 0..size {
                    for (x, y) in [(i, 0), (i, size - 1), (0, i), (size - 1, i)] {
                        assert!(m.a[y * size + x] < 0.35, "{icon:?} at {size}: edge ({x},{y}) = {}", m.a[y * size + x]);
                    }
                }
            }
        }
    }
}
