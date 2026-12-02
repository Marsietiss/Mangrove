//! The menu's shapes, drawn by this code at the size they are shown at:
//! the icons (star, triangle, lock, chevrons, arrows, magnifier, the pad's
//! ring) as coverage masks, and the two pictures (the mangrove mark and the
//! dusk strip of the header) in colour. All are the launcher's own art as the
//! approved mock-up (`docs/menu-look/mock.html`) has it: paths, ellipses and
//! gradients given by the numbers below, no picture file.

type Curve = Vec<(f32, f32)>;

/// A shape in a small coordinate box of its own.
enum Shape {
    /// Filled closed curves (non-zero winding).
    Fill(Vec<Curve>),
    /// A line of a width along open curves, with round ends or (false) flat ones.
    Line(Vec<Curve>, f32, bool),
}

/// An SVG path being read.
#[derive(Default)]
struct Reader {
    out: Vec<Curve>,
    at: (f32, f32),
    control: Option<(f32, f32)>,
}

impl Reader {
    fn to(&mut self, p: (f32, f32)) {
        self.at = p;
        self.control = None;
        if let Some(c) = self.out.last_mut() {
            c.push(p);
        }
    }

    fn cubic(&mut self, c1: (f32, f32), c2: (f32, f32), end: (f32, f32)) {
        let from = self.at;
        for k in 1..=16 {
            let t = k as f32 / 16.0;
            let u = 1.0 - t;
            let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            self.to((
                w[0] * from.0 + w[1] * c1.0 + w[2] * c2.0 + w[3] * end.0,
                w[0] * from.1 + w[1] * c1.1 + w[2] * c2.1 + w[3] * end.1,
            ));
        }
        self.control = Some(c2);
    }

    /// One command with all its numbers (a command may repeat).
    fn command(&mut self, command: char, n: &[f32]) {
        let relative = command.is_ascii_lowercase();
        let kind = command.to_ascii_uppercase();
        if kind == 'Z' {
            if let Some(&first) = self.out.last().and_then(|c| c.first()) {
                self.to(first);
            }
            return;
        }
        let each = match kind {
            'M' | 'L' => 2,
            'H' | 'V' => 1,
            'S' => 4,
            'C' => 6,
            _ => return,
        };
        for (nth, n) in n.chunks_exact(each).enumerate() {
            let base = if relative { self.at } else { (0.0, 0.0) };
            let p = |i: usize| (base.0 + n[i], base.1 + n[i + 1]);
            match kind {
                'M' if nth == 0 => {
                    self.out.push(Vec::new());
                    self.to(p(0));
                }
                'M' | 'L' => self.to(p(0)),
                'H' => self.to((base.0 + n[0], self.at.1)),
                'V' => self.to((self.at.0, base.1 + n[0])),
                'C' => self.cubic(p(0), p(2), p(4)),
                _ => {
                    let first = self.control.map_or(self.at, |k| (2.0 * self.at.0 - k.0, 2.0 * self.at.1 - k.1));
                    self.cubic(first, p(0), p(2));
                }
            }
        }
    }
}

/// The curves of an SVG path (`M L H V C S Z`), cut into lines.
fn path(d: &str) -> Vec<Curve> {
    let mut reader = Reader::default();
    let (mut command, mut numbers, mut text) = (' ', Vec::new(), String::new());
    for c in d.chars().chain(['\0']) {
        let ends = !(c.is_ascii_digit() || c == '.') || (c == '.' && text.contains('.'));
        if ends && !text.is_empty() {
            numbers.extend(text.parse::<f32>());
            text.clear();
        }
        if c.is_ascii_alphabetic() || c == '\0' {
            reader.command(command, &numbers);
            numbers.clear();
            command = c;
        } else if c.is_ascii_digit() || c == '.' || c == '-' {
            text.push(c);
        }
    }
    reader.out
}

fn circle(cx: f32, cy: f32, rx: f32, ry: f32) -> Curve {
    (0..=48)
        .map(|i| {
            let a = i as f32 / 48.0 * std::f32::consts::TAU;
            (cx + rx * a.cos(), cy + ry * a.sin())
        })
        .collect()
}

fn winding(curves: &[Curve], x: f32, y: f32) -> bool {
    let mut w = 0;
    for c in curves {
        for i in 0..c.len() {
            let (a, b) = (c[i], c[(i + 1) % c.len()]);
            if (a.1 <= y) != (b.1 <= y) {
                let cross = (b.0 - a.0) * (y - a.1) - (x - a.0) * (b.1 - a.1);
                if a.1 <= y && cross > 0.0 {
                    w += 1;
                } else if a.1 > y && cross < 0.0 {
                    w -= 1;
                }
            }
        }
    }
    w != 0
}

fn near_line(curves: &[Curve], half: f32, round: bool, x: f32, y: f32) -> bool {
    curves.iter().any(|c| {
        let last = c.len().saturating_sub(2);
        c.windows(2).enumerate().any(|(i, s)| {
            let (a, b) = (s[0], s[1]);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let t = ((x - a.0) * dx + (y - a.1) * dy) / (dx * dx + dy * dy).max(1e-9);
            if !round && ((i == 0 && t < 0.0) || (i == last && t > 1.0)) {
                return false;
            }
            let t = t.clamp(0.0, 1.0);
            let (px, py) = (a.0 + t * dx - x, a.1 + t * dy - y);
            px * px + py * py <= half * half
        })
    })
}

impl Shape {
    fn has(&self, x: f32, y: f32) -> bool {
        match self {
            Shape::Fill(c) => winding(c, x, y),
            Shape::Line(c, w, round) => near_line(c, w / 2.0, *round, x, y),
        }
    }

    /// The shape's box (a line's, a little larger than it).
    fn bounds(&self) -> [f32; 4] {
        let (c, m) = match self {
            Shape::Fill(c) => (c, 0.0),
            Shape::Line(c, w, _) => (c, *w),
        };
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for p in c.iter().flatten() {
            b = [b[0].min(p.0 - m), b[1].min(p.1 - m), b[2].max(p.0 + m), b[3].max(p.1 + m)];
        }
        b
    }

    /// How much of the pixel (`px`, `py`) it covers, its box scaled by (`kx`, `ky`).
    fn cover(&self, px: u32, py: u32, kx: f32, ky: f32) -> f32 {
        const N: u32 = 6;
        let mut hit = 0;
        for j in 0..N {
            for i in 0..N {
                let x = (px as f32 + (i as f32 + 0.5) / N as f32) / kx;
                let y = (py as f32 + (j as f32 + 0.5) / N as f32) / ky;
                hit += u32::from(self.has(x, y));
            }
        }
        hit as f32 / (N * N) as f32
    }
}

/// The menu's icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Icon {
    Star,
    /// The triangle, and the mark on it (its own colour).
    Warn,
    WarnMark,
    /// The same in 20 px (the experimental banner's).
    Warn20,
    WarnMark20,
    Lock,
    ChevLeft,
    ChevRight,
    Search,
    Up,
    Down,
    Left,
    Right,
    /// The two small triangles of a pad's D-pad hint.
    UpDown,
    LeftRight,
    /// The ring round a pad's button.
    Ring,
}

impl Icon {
    pub(crate) const ALL: [Icon; 16] = [
        Icon::Star, Icon::Warn, Icon::WarnMark, Icon::Warn20, Icon::WarnMark20, Icon::Lock, Icon::ChevLeft, Icon::ChevRight,
        Icon::Search, Icon::Up, Icon::Down, Icon::Left, Icon::Right, Icon::UpDown, Icon::LeftRight, Icon::Ring,
    ];

    /// Its side in pixels at 1080p.
    pub(crate) fn side(self) -> u32 {
        match self {
            Icon::Warn20 | Icon::WarnMark20 => 20,
            Icon::Up | Icon::Down | Icon::Left | Icon::Right => 14,
            Icon::Ring | Icon::UpDown | Icon::LeftRight => 24,
            _ => 16,
        }
    }

    /// The shapes, in a box of this many units a side.
    fn shapes(self) -> (f32, Vec<Shape>) {
        let fill = |d: &str| vec![Shape::Fill(path(d))];
        match self {
            Icon::Star => (16.0, fill("M8 1l2.2 4.7 5.1.6-3.8 3.5 1 5.1L8 12.4 3.5 14.9l1-5.1L.7 6.3l5.1-.6z")),
            Icon::Warn | Icon::Warn20 => (16.0, fill("M8 1L15.5 14.5H.5z")),
            Icon::WarnMark | Icon::WarnMark20 => (16.0, fill("M7.2 6h1.6v4.2H7.2zM7.2 11.2h1.6V13H7.2z")),
            Icon::Lock => {
                let mut arc = vec![(5.0, 7.0), (5.0, 5.0)];
                arc.extend((0..=24).map(|i| {
                    let a = std::f32::consts::PI * (1.0 + i as f32 / 24.0);
                    (8.0 + 3.0 * a.cos(), 5.0 + 3.0 * a.sin())
                }));
                arc.push((11.0, 7.0));
                (16.0, vec![Shape::Fill(path("M3 7h10v8H3z")), Shape::Line(vec![arc], 1.6, false)])
            }
            // (A 12 x 16 box, centred in 16 x 16.)
            Icon::ChevLeft => (16.0, vec![Shape::Line(path("M10.5 2L5 8l5.5 6"), 2.0, false)]),
            Icon::ChevRight => (16.0, vec![Shape::Line(path("M5.5 2L11 8l-5.5 6"), 2.0, false)]),
            Icon::Search => (
                16.0,
                vec![Shape::Line(vec![circle(6.5, 6.5, 4.5, 4.5)], 1.8, true), Shape::Line(path("M10 10l5 5"), 2.0, false)],
            ),
            Icon::Up => (14.0, fill("M7 1.5L12.5 11.5H1.5z")),
            Icon::Down => (14.0, fill("M1.5 2.5H12.5L7 12.5z")),
            Icon::Left => (14.0, fill("M1.5 7L11.5 1.5V12.5z")),
            Icon::Right => (14.0, fill("M2.5 1.5L12.5 7L2.5 12.5z")),
            Icon::UpDown => (24.0, fill("M8 8L11.6 15.6H4.4zM12.4 8.4H19.6L16 16z")),
            Icon::LeftRight => (24.0, fill("M4.2 12L11.4 8.4V15.6zM12.6 8.4L19.8 12L12.6 15.6z")),
            Icon::Ring => (24.0, vec![Shape::Line(vec![circle(12.0, 12.0, 11.0, 11.0)], 2.0, true)]),
        }
    }

    /// Its coverage at `side` pixels a side, rows of `side` bytes.
    pub(crate) fn mask(self, side: u32) -> Vec<u8> {
        let (units, shapes) = self.shapes();
        let k = side as f32 / units;
        let mut out = vec![0u8; (side * side) as usize];
        for y in 0..side {
            for x in 0..side {
                let c = shapes.iter().map(|s| s.cover(x, y, k, k)).fold(0.0, f32::max);
                out[(y * side + x) as usize] = (c * 255.0 + 0.5) as u8;
            }
        }
        out
    }
}

// ---------------------------------------------------------------------
// The two pictures in colour.

type Rgb = [f32; 3];
/// A gradient's stop: its place, colour and opacity.
type Stop = (f32, u32, f32);

fn rgb(c: u32) -> Rgb {
    [((c >> 16) & 0xFF) as f32, ((c >> 8) & 0xFF) as f32, (c & 0xFF) as f32]
}

fn gradient(stops: &[Stop], t: f32) -> (Rgb, f32) {
    let first = stops[0];
    if t <= first.0 {
        return (rgb(first.1), first.2);
    }
    for pair in stops.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if t <= b.0 {
            let k = (t - a.0) / (b.0 - a.0).max(1e-6);
            let (ca, cb) = (rgb(a.1), rgb(b.1));
            return ([0, 1, 2].map(|i| ca[i] + (cb[i] - ca[i]) * k), a.2 + (b.2 - a.2) * k);
        }
    }
    let last = stops[stops.len() - 1];
    (rgb(last.1), last.2)
}

/// Straight-alpha RGBA rows, painted one shape over another.
struct Canvas {
    w: u32,
    h: u32,
    px: Vec<[f32; 4]>,
}

impl Canvas {
    fn new(w: u32, h: u32) -> Canvas {
        Canvas { w, h, px: vec![[0.0; 4]; (w * h) as usize] }
    }

    fn over(&mut self, x: u32, y: u32, c: Rgb, a: f32) {
        let d = &mut self.px[(y * self.w + x) as usize];
        let out = a + d[3] * (1.0 - a);
        if out > 0.0 {
            for i in 0..3 {
                d[i] = (c[i] * a + d[i] * d[3] * (1.0 - a)) / out;
            }
        }
        d[3] = out;
    }

    /// `shape` in units scaled by (`kx`, `ky`), painted with `paint` of a pixel's middle in units.
    fn draw(&mut self, shape: &Shape, kx: f32, ky: f32, paint: &dyn Fn(f32, f32) -> (Rgb, f32)) {
        let b = shape.bounds();
        let range = |lo: f32, hi: f32, k: f32, most: u32| ((lo * k).floor().max(0.0) as u32, ((hi * k).ceil().max(0.0) as u32).min(most));
        let (x0, x1) = range(b[0], b[2], kx, self.w);
        let (y0, y1) = range(b[1], b[3], ky, self.h);
        for y in y0..y1 {
            for x in x0..x1 {
                let cover = shape.cover(x, y, kx, ky);
                if cover > 0.0 {
                    let (c, a) = paint((x as f32 + 0.5) / kx, (y as f32 + 0.5) / ky);
                    self.over(x, y, c, a * cover);
                }
            }
        }
    }

    fn bytes(&self) -> Vec<u8> {
        self.px
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], p[3] * 255.0].map(|v| (v + 0.5).clamp(0.0, 255.0) as u8))
            .collect()
    }
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Shape {
    Shape::Fill(vec![vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)]])
}

/// The mangrove mark, `side` pixels a side, straight-alpha RGBA.
pub(crate) fn mark(side: u32) -> Vec<u8> {
    const SKY: [Stop; 5] = [(0.0, 0xFFE193, 1.0), (0.45, 0xFF9A58, 1.0), (0.7, 0xF0604F, 1.0), (0.72, 0x5A2150, 1.0), (1.0, 0x2A1034, 1.0)];
    let k = side as f32 / 64.0;
    let mut c = Canvas::new(side, side);
    c.draw(&Shape::Fill(vec![circle(32.0, 32.0, 31.0, 31.0)]), k, k, &|_, y| gradient(&SKY, (y - 1.0) / 62.0));
    let ink = |_: f32, _: f32| (rgb(0x150B22), 1.0);
    for (x, y, rx, ry) in [(32.0, 19.0, 13.0, 9.0), (22.0, 25.0, 11.0, 8.0), (42.0, 25.0, 11.0, 8.0), (32.0, 28.0, 16.0, 6.0)] {
        c.draw(&Shape::Fill(vec![circle(x, y, rx, ry)]), k, k, &ink);
    }
    for d in ["M16 46C16 36 20 34 22 31", "M24 47C24 38 28 35 29 32", "M40 47C40 38 36 35 35 32", "M48 46C48 36 44 34 42 31"] {
        c.draw(&Shape::Line(path(d), 3.0, true), k, k, &ink);
    }
    for d in ["M18 50H46", "M23 54H41", "M28 58H36"] {
        c.draw(&Shape::Line(path(d), 2.0, true), k, k, &|_, _| (rgb(0xF0A070), 1.0));
    }
    c.bytes()
}

/// The header's dusk strip (opaque: the panel's colour at the left, a dusk
/// horizon over mangroves at the right), `w` x `h` pixels, RGBA. No words.
pub(crate) fn dusk(w: u32, h: u32) -> Vec<u8> {
    const SKY: [Stop; 6] = [
        (0.0, 0x0E0C29, 1.0), (0.25, 0x1F174A, 1.0), (0.5, 0x43215F, 1.0), (0.7, 0x7A2A69, 1.0), (0.86, 0xE96A52, 1.0), (1.0, 0xFFA257, 1.0),
    ];
    const SUN: [Stop; 3] = [(0.0, 0xFFF0C2, 1.0), (0.4, 0xFFAE55, 0.8), (1.0, 0xFF8A4E, 0.0)];
    const PANEL: u32 = 0x14121B;
    let (kx, ky) = (w as f32 / 880.0, h as f32 / 52.0);
    let mut c = Canvas::new(w, h);
    let flat = |v: u32| move |_: f32, _: f32| (rgb(v), 1.0);
    c.draw(&rect(0.0, 0.0, 880.0, 52.0), kx, ky, &flat(PANEL));
    c.draw(&rect(300.0, 0.0, 580.0, 52.0), kx, ky, &|_, y| (gradient(&SKY, y / 52.0).0, 0.95));
    c.draw(&Shape::Fill(vec![circle(640.0, 42.0, 22.0, 22.0)]), kx, ky, &|x, y| {
        gradient(&SUN, ((x - 640.0).powi(2) + (y - 42.0).powi(2)).sqrt() / 22.0)
    });
    c.draw(&Shape::Fill(vec![circle(640.0, 44.0, 8.0, 8.0)]), kx, ky, &flat(0xFFE6B0));
    for d in [
        // (The horizon: the mock's path, its smooth joins written out.)
        "M300 52V46C340 44 380 47 420 45C460 43 520 47 560 45C600 43 700 47 760 44C820 41 840 46 880 43V52z",
        "M520 46c4-9 12-10 18-8 5-5 14-4 16 3 4 0 6 3 4 7z",
        "M760 46c3-11 14-14 22-10 7-7 18-3 19 5 5 0 7 3 5 5z",
    ] {
        c.draw(&Shape::Fill(path(d)), kx, ky, &flat(0x1E1029));
    }
    c.draw(&Shape::Line(path("M826 52c2-14 8-28 14-34M850 52c-2-14-2-24 2-34"), 3.0, false), kx, ky, &flat(0x10091A));
    // The fade at the left, so that the name sits on flat colour.
    c.draw(&rect(280.0, 0.0, 200.0, 52.0), kx, ky, &|x, _| (rgb(PANEL), (1.0 - (x - 280.0) / 200.0).clamp(0.0, 1.0)));
    c.bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_read_as_svg_reads_it() {
        assert_eq!(path("M8 1L15.5 14.5H.5z"), vec![vec![(8.0, 1.0), (15.5, 14.5), (0.5, 14.5), (8.0, 1.0)]]);
        // Two curves, relative, with numbers that run together.
        let two = path("M7.2 6h1.6v4.2H7.2zM7.2 11.2h1.6V13H7.2z");
        assert_eq!(two.len(), 2);
        assert_eq!(two[1][0], (7.2, 11.2));
        let star = path("M8 1l2.2 4.7 5.1.6-3.8 3.5");
        assert_eq!(star[0].len(), 4);
        assert!((star[0][2].0 - 15.3).abs() < 1e-4 && (star[0][2].1 - 6.3).abs() < 1e-4);
    }

    #[test]
    fn every_icon_has_ink_and_clear_parts_at_every_scale() {
        for icon in Icon::ALL {
            for q in [2u32, 3, 4, 5, 6, 8] {
                let side = (icon.side() * q + 2) / 4;
                let m = icon.mask(side);
                assert_eq!(m.len(), (side * side) as usize);
                assert!(m.iter().any(|&a| a > 50), "{icon:?} at {side} has no ink");
                assert!(m.iter().any(|&a| a == 0), "{icon:?} at {side} is a box");
            }
        }
        // The pair that differs only by direction is a mirror image.
        let (l, r) = (Icon::ChevLeft.mask(32), Icon::ChevRight.mask(32));
        for y in 0..32 {
            for x in 0..32 {
                assert!(l[y * 32 + x].abs_diff(r[y * 32 + 31 - x]) <= 16);
            }
        }
    }

    #[test]
    fn the_pictures_are_the_mark_and_a_strip_without_words() {
        let m = mark(32);
        assert_eq!(m.len(), 32 * 32 * 4);
        assert_eq!(m[3], 0, "clear outside the disc");
        assert_eq!(m[(16 * 32 + 16) * 4 + 3], 255);
        let d = dusk(756, 52);
        assert!(d.chunks_exact(4).all(|p| p[3] == 255), "opaque");
        // The left is the panel's own colour, flat, where the name is.
        for y in 0..52 {
            for x in 0..200 {
                assert_eq!(&d[(y * 756 + x) * 4..][..3], &[0x14, 0x12, 0x1B]);
            }
        }
        // The right is a dusk sky: violet at the top, warm low down.
        let at = |x: usize, y: usize| &d[(y * 756 + x) * 4..][..3];
        assert!(at(600, 2)[2] > at(600, 2)[0] && at(600, 38)[0] > at(600, 38)[2]);
    }
}
