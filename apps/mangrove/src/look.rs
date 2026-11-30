//! The launcher's look: colours, fonts, and a small anti-aliased painter on a
//! 32-bit DIB (rounded boxes and rings from a signed distance, masks and
//! pictures from art.rs, text by GDI). Window code only: nothing here decides
//! what a control does.

use mangrove::art::{self, Icon};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{LPARAM, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CLEARTYPE_QUALITY, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER, DT_EDITCONTROL, DT_END_ELLIPSIS, DT_NOPREFIX, DT_PATH_ELLIPSIS,
    DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, EnumFontFamiliesExW, GdiFlush, GetDC,
    GetTextExtentPoint32W, GetTextMetricsW, HBITMAP, HDC, HFONT, HGDIOBJ, LOGFONTW, ReleaseDC, SRCCOPY, SelectObject,
    SetBkMode, SetTextCharacterExtra, SetTextColor, TEXTMETRICW, TRANSPARENT,
};

// Colours, 0xRRGGBB. Neutrals lean to the banner's dusk violet, the accent is
// its sunset orange. Contrast is checked by the tests at the end of this file
// (text 4.5:1 or more, disabled text and icons 3:1 or more).
pub const BG: u32 = 0x14121B;
pub const CARD: u32 = 0x1D1A26;
pub const CARD_LINE: u32 = 0x2B2736;
pub const FOOTER: u32 = 0x100E16;
pub const FOOTER_LINE: u32 = 0x262230;
pub const FIELD: u32 = 0x120F18;
pub const FIELD_LINE: u32 = 0x3A3447;
pub const TEXT: u32 = 0xEFEAF2;
pub const MUTED: u32 = 0x9F96AB;
/// Disabled text.
pub const DIM: u32 = 0x7B7288;
pub const ACCENT: u32 = 0xFF8B55;
pub const ACCENT_HOT: u32 = 0xFFA06F;
pub const ACCENT_DOWN: u32 = 0xE5733F;
pub const ON_ACCENT: u32 = 0x2A1006;
/// Good news (found, Ready): a mangrove leaf green.
pub const OK: u32 = 0x5CCB94;
/// The card titles' line icons.
pub const ICON: u32 = 0xE59A74;
pub const BTN: u32 = 0x2C2838;
pub const BTN_HOT: u32 = 0x373246;
pub const BTN_DOWN: u32 = 0x24202E;
pub const BTN_LINE: u32 = 0x403A50;
pub const SEG_ON: u32 = 0x3B3549;
pub const KNOB: u32 = 0xFFF7F2;
pub const AMBER: u32 = 0xF3C45A;
pub const RED: u32 = 0xF47C7E;
pub const CODE: u32 = 0xD6CEE0;

pub const TEXT_LINE: u32 = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;
const TEXT_WRAP: u32 = DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS | DT_NOPREFIX;

/// `a` moved toward `b` by `t` (0..1).
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let x = ((a >> s) & 0xFF) as f32;
        let y = ((b >> s) & 0xFF) as f32;
        ((x + (y - x) * t).round().clamp(0.0, 255.0) as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

/// 0xRRGGBB -> GDI COLORREF (0x00BBGGRR).
pub fn cref(c: u32) -> u32 {
    ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)
}

fn blend(d: u32, s: u32, a: f32) -> u32 {
    let k = (a * 256.0) as u32;
    let ik = 256 - k;
    let ch = |sh: u32| ((((s >> sh) & 0xFF) * k + ((d >> sh) & 0xFF) * ik) >> 8) << sh;
    ch(16) | ch(8) | ch(0)
}

/// Moving average over `r` pixels each side, along rows then columns.
fn box_blur(a: &mut [f32], w: usize, h: usize, r: usize) {
    let mut tmp = vec![0f32; a.len()];
    let n = (2 * r + 1) as f32;
    for y in 0..h {
        let row = &a[y * w..(y + 1) * w];
        let mut s: f32 = (0..=r).map(|i| row[i.min(w - 1)]).sum::<f32>() + row[0] * r as f32;
        for x in 0..w {
            tmp[y * w + x] = s / n;
            let add = row[(x + r + 1).min(w - 1)];
            let sub = row[x.saturating_sub(r)];
            s += add - sub;
        }
    }
    for x in 0..w {
        let col = |y: usize| tmp[y.min(h - 1) * w + x];
        let mut s: f32 = (0..=r).map(col).sum::<f32>() + col(0) * r as f32;
        for y in 0..h {
            a[y * w + x] = s / n;
            s += col(y + r + 1) - col(y.saturating_sub(r));
        }
    }
}

/// UTF-16 with a terminating 0 (an empty Vec's pointer is dangling, and GDI
/// may read the first character even when told the length is 0).
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Off-screen 32-bit top-down DIB with its own DC: shapes are written to the
/// pixels, text goes through GDI, and the result is copied out in one blit.
pub struct Canvas {
    pub dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    pub w: i32,
    pub h: i32,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Option<Canvas> {
        let (w, h) = (w.max(1), h.max(1));
        let mut bi: BITMAPINFO = unsafe { std::mem::zeroed() };
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -h;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB;
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        if dc.is_null() {
            return None;
        }
        let mut bits = null_mut();
        let bmp = unsafe { CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0) };
        if bmp.is_null() || bits.is_null() {
            unsafe {
                if !bmp.is_null() {
                    DeleteObject(bmp);
                }
                DeleteDC(dc);
            }
            return None;
        }
        let old = unsafe { SelectObject(dc, bmp) };
        unsafe { SetBkMode(dc, TRANSPARENT as i32) };
        Some(Canvas { dc, bmp, old, bits: bits.cast(), w, h })
    }

    /// The pixels, 0x00RRGGBB, rows top to bottom (pending GDI text flushed first).
    pub fn pixels(&mut self) -> &mut [u32] {
        unsafe { GdiFlush() };
        // SAFETY: the DIB section holds w*h 32-bit pixels and lives as long as self.
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize) }
    }

    pub fn clear(&mut self, c: u32) {
        self.pixels().fill(c);
    }

    pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        let (cw, ch) = (self.w, self.h);
        let (x0, x1, y0, y1) = (x.max(0), (x + w).min(cw), y.max(0), (y + h).min(ch));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let px = self.pixels();
        for yy in y0..y1 {
            px[(yy * cw + x0) as usize..(yy * cw + x1) as usize].fill(c);
        }
    }

    /// Filled rounded box (anti-aliased).
    pub fn rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: u32) {
        self.shape(x, y, w, h, r, None, 1.0, (c, c, 0.0, 1.0));
    }

    /// Filled rounded box, see-through by `opacity`.
    #[allow(clippy::too_many_arguments)]
    pub fn rrect_a(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: u32, opacity: f32) {
        self.shape(x, y, w, h, r, None, opacity, (c, c, 0.0, 1.0));
    }

    /// Filled rounded box with a top-to-bottom gradient.
    #[allow(clippy::too_many_arguments)]
    pub fn rrect_grad(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, top: u32, bottom: u32) {
        self.shape(x, y, w, h, r, None, 1.0, (top, bottom, y, h.max(1.0)));
    }

    /// Border of thickness `t` just inside the rounded box.
    #[allow(clippy::too_many_arguments)]
    pub fn ring(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, t: f32, c: u32) {
        self.shape(x, y, w, h, r, Some(t), 1.0, (c, c, 0.0, 1.0));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ring_a(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, t: f32, c: u32, opacity: f32) {
        self.shape(x, y, w, h, r, Some(t), opacity, (c, c, 0.0, 1.0));
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, c: u32) {
        self.shape(cx - r, cy - r, 2.0 * r, 2.0 * r, r, None, 1.0, (c, c, 0.0, 1.0));
    }

    /// col = (top colour, bottom colour, gradient top, gradient height).
    #[allow(clippy::too_many_arguments)]
    fn shape(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, ring: Option<f32>, opacity: f32, col: (u32, u32, f32, f32)) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
        let cw = self.w;
        let x0 = (x.floor() as i32).max(0);
        let x1 = ((x + w).ceil() as i32).min(cw);
        let y0 = (y.floor() as i32).max(0);
        let y1 = ((y + h).ceil() as i32).min(self.h);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let (cx, cy, hx, hy) = (x + w * 0.5, y + h * 0.5, w * 0.5 - r, h * 0.5 - r);
        let px = self.pixels();
        for py in y0..y1 {
            let (top, bottom, gy, gh) = col;
            let c = if top == bottom { top } else { mix(top, bottom, ((py as f32 + 0.5 - gy) / gh).clamp(0.0, 1.0)) };
            let qy = ((py as f32 + 0.5) - cy).abs() - hy;
            let row = &mut px[(py * cw) as usize..((py + 1) * cw) as usize];
            for xx in x0..x1 {
                let qx = ((xx as f32 + 0.5) - cx).abs() - hx;
                let d = if qx > 0.0 && qy > 0.0 { (qx * qx + qy * qy).sqrt() } else { qx.max(qy) } - r;
                let mut a = (0.5 - d).clamp(0.0, 1.0);
                if let Some(t) = ring {
                    a -= (0.5 - (d + t)).clamp(0.0, 1.0);
                }
                a *= opacity;
                if a <= 0.0 {
                    continue;
                }
                let p = &mut row[xx as usize];
                *p = if a >= 0.999 { c } else { blend(*p, c, a) };
            }
        }
    }

    /// Soft light around a rounded box (outside it only): `strength` at the
    /// edge, gone `spread` pixels out.
    #[allow(clippy::too_many_arguments)]
    pub fn glow(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, spread: f32, c: u32, strength: f32) {
        if strength <= 0.0 || spread <= 0.0 {
            return;
        }
        let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
        let cw = self.w;
        let x0 = ((x - spread).floor() as i32).max(0);
        let x1 = ((x + w + spread).ceil() as i32).min(cw);
        let y0 = ((y - spread).floor() as i32).max(0);
        let y1 = ((y + h + spread).ceil() as i32).min(self.h);
        let (cx, cy, hx, hy) = (x + w * 0.5, y + h * 0.5, w * 0.5 - r, h * 0.5 - r);
        let px = self.pixels();
        for py in y0..y1 {
            // A little more light below than above, as from a lit button.
            let qy0 = (py as f32 + 0.5) - cy;
            let qy = qy0.abs() - hy;
            let lift = if qy0 > 0.0 { 1.0 } else { 0.8 };
            for xx in x0..x1 {
                let qx = ((xx as f32 + 0.5) - cx).abs() - hx;
                let d = if qx > 0.0 && qy > 0.0 { (qx * qx + qy * qy).sqrt() } else { qx.max(qy) } - r;
                if d <= 0.0 || d >= spread {
                    continue;
                }
                let t = 1.0 - d / spread;
                let a = strength * lift * t * t * t;
                let p = &mut px[(py * cw + xx) as usize];
                *p = blend(*p, c, a.min(1.0));
            }
        }
    }

    /// A coverage mask (art.rs) in one colour, its top-left at (x, y).
    pub fn mask(&mut self, x: i32, y: i32, m: &art::Mask, c: u32, opacity: f32) {
        let (cw, ch) = (self.w, self.h);
        let px = self.pixels();
        for my in 0..m.h as i32 {
            let py = y + my;
            if py < 0 || py >= ch {
                continue;
            }
            for mx in 0..m.w as i32 {
                let xx = x + mx;
                let a = m.a[(my as usize) * m.w + mx as usize] * opacity;
                if xx < 0 || xx >= cw || a <= 0.0 {
                    continue;
                }
                let p = &mut px[(py * cw + xx) as usize];
                *p = if a >= 0.999 { c } else { blend(*p, c, a) };
            }
        }
    }

    /// Straight-alpha RGBA pixels (`w` x `h`) blended in at (x, y).
    pub fn rgba(&mut self, x: i32, y: i32, w: usize, h: usize, src: &[u8]) {
        let (cw, ch) = (self.w, self.h);
        let px = self.pixels();
        for sy in 0..h as i32 {
            let py = y + sy;
            if py < 0 || py >= ch {
                continue;
            }
            for sx in 0..w as i32 {
                let xx = x + sx;
                let o = ((sy as usize) * w + sx as usize) * 4;
                let a = src[o + 3] as f32 / 255.0;
                if xx < 0 || xx >= cw || a <= 0.0 {
                    continue;
                }
                let c = (src[o] as u32) << 16 | (src[o + 1] as u32) << 8 | src[o + 2] as u32;
                let p = &mut px[(py * cw + xx) as usize];
                *p = if a >= 0.999 { c } else { blend(*p, c, a) };
            }
        }
    }

    /// Copy `w` x `h` pixels in at (x, y) (rows top to bottom).
    pub fn put(&mut self, x: i32, y: i32, w: usize, src: &[u32]) {
        let (cw, ch) = (self.w, self.h);
        let px = self.pixels();
        for (sy, row) in src.chunks(w.max(1)).enumerate() {
            let py = y + sy as i32;
            if py < 0 || py >= ch {
                continue;
            }
            let x0 = x.max(0);
            let x1 = (x + w as i32).min(cw);
            if x0 >= x1 {
                continue;
            }
            let d = (py * cw) as usize;
            px[d + x0 as usize..d + x1 as usize].copy_from_slice(&row[(x0 - x) as usize..(x1 - x) as usize]);
        }
    }

    /// A blurred dark copy of `s` under where `text` would draw it (soft shadow).
    #[allow(clippy::too_many_arguments)]
    pub fn text_shadow(&mut self, s: &str, font: &Font, rc: RECT, flags: u32, dy: i32, radius: i32, strength: f32) {
        let pad = radius * 3;
        let (w, h) = (rc.right - rc.left + 2 * pad, rc.bottom - rc.top + 2 * pad);
        let Some(mut t) = Canvas::new(w, h) else { return };
        t.clear(0);
        t.text(s, font, 0xFFFFFF, RECT { left: pad, top: pad, right: w - pad, bottom: h - pad }, flags);
        let mut a: Vec<f32> = t.pixels().iter().map(|&p| ((p >> 8) & 0xFF) as f32 / 255.0).collect();
        let (wu, hu) = (w as usize, h as usize);
        for _ in 0..3 {
            box_blur(&mut a, wu, hu, radius.max(1) as usize);
        }
        let m = art::Mask { w: wu, h: hu, a };
        self.mask(rc.left - pad, rc.top - pad + dy, &m, 0x05040A, strength);
    }

    pub fn text(&mut self, s: &str, font: &Font, color: u32, rc: RECT, flags: u32) {
        if s.is_empty() {
            return;
        }
        let w = wide(s);
        let mut r = rc;
        unsafe {
            SelectObject(self.dc, font.h);
            SetTextColor(self.dc, cref(color));
            DrawTextW(self.dc, w.as_ptr(), (w.len() - 1) as i32, &mut r, flags);
        }
    }

    pub fn width(&self, s: &str, font: &Font) -> i32 {
        if s.is_empty() {
            return 0;
        }
        let w = wide(s);
        let mut sz = SIZE { cx: 0, cy: 0 };
        unsafe {
            SelectObject(self.dc, font.h);
            GetTextExtentPoint32W(self.dc, w.as_ptr(), (w.len() - 1) as i32, &mut sz);
        }
        sz.cx
    }

    pub fn spacing(&self, extra: i32) {
        unsafe { SetTextCharacterExtra(self.dc, extra) };
    }

    pub fn blit(&self, dst: HDC, x: i32, y: i32) {
        unsafe { BitBlt(dst, x, y, self.w, self.h, self.dc, 0, 0, SRCCOPY) };
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

pub struct Font {
    pub h: HFONT,
    pub ascent: i32,
    pub height: i32,
}

/// Fonts and scale for one DPI.
pub struct Look {
    pub dpi: i32,
    pub body: Font,
    pub body_semi: Font,
    pub small: Font,
    pub title: Font,
    pub play: Font,
    pub mono: Font,
    /// The name on the banner.
    pub banner: Font,
}

unsafe extern "system" fn face_found(_: *const LOGFONTW, _: *const TEXTMETRICW, _: u32, lp: LPARAM) -> i32 {
    // SAFETY: lp is the &mut bool passed by has_face for the length of the call.
    unsafe { *(lp as *mut bool) = true };
    0
}

fn has_face(dc: HDC, name: &str) -> bool {
    let mut lf: LOGFONTW = unsafe { std::mem::zeroed() };
    lf.lfCharSet = DEFAULT_CHARSET;
    for (d, s) in lf.lfFaceName.iter_mut().zip(name.encode_utf16().take(31)) {
        *d = s;
    }
    let mut found = false;
    unsafe { EnumFontFamiliesExW(dc, &lf, Some(face_found), &mut found as *mut bool as LPARAM, 0) };
    found
}

fn make_font(dc: HDC, face: &str, px: i32, weight: i32) -> Font {
    let name: Vec<u16> = face.encode_utf16().chain(Some(0)).collect();
    let h = unsafe {
        CreateFontW(
            -px,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            name.as_ptr(),
        )
    };
    let mut tm: TEXTMETRICW = unsafe { std::mem::zeroed() };
    unsafe {
        let old = SelectObject(dc, h);
        GetTextMetricsW(dc, &mut tm);
        SelectObject(dc, old);
    }
    Font { h, ascent: tm.tmAscent, height: tm.tmHeight }
}

impl Look {
    /// Segoe UI Variable where Windows has it, else Segoe UI. GDI lists the
    /// semibold cuts as families of their own (names cut at 31 characters);
    /// asking the base family for weight 600 gets a synthesized bold.
    pub fn new(dpi: i32) -> Look {
        let dc = unsafe { GetDC(null_mut()) };
        type Face = (&'static str, i32);
        let pick = |want: &[Face], or: Face| want.iter().copied().find(|f| has_face(dc, f.0)).unwrap_or(or);
        let text = pick(&[("Segoe UI Variable Text", 400)], ("Segoe UI", 400));
        let semi = pick(&[("Segoe UI Variable Text Semibold", 400), ("Segoe UI Semibold", 400)], ("Segoe UI", 600));
        let small = pick(&[("Segoe UI Variable Small", 400)], text);
        let small_semi = pick(&[("Segoe UI Variable Small Semibol", 400)], semi);
        let display = pick(&[("Segoe UI Variable Display Semib", 400)], semi);
        let mono = pick(&[("Cascadia Mono", 400)], ("Consolas", 400));
        let px = |v: i32| v * dpi / 96;
        let font = |f: Face, size: i32| make_font(dc, f.0, px(size), f.1);
        let look = Look {
            dpi,
            body: font(text, 14),
            body_semi: font(semi, 14),
            small: font(small, 12),
            title: font(small_semi, 11),
            play: font((text.0, 700), 15),
            mono: font(mono, 12),
            banner: font(display, 32),
        };
        unsafe { ReleaseDC(null_mut(), dc) };
        look
    }

    /// Design units (96 dpi) to pixels, rounded the way the layout is.
    pub fn s(&self, v: i32) -> i32 {
        v * self.dpi / 96
    }

    /// Same, as f32 for the painter.
    pub fn p(&self, v: i32) -> f32 {
        self.s(v) as f32
    }

    /// Fine sizes (radii, strokes) without rounding.
    pub fn f(&self, v: f32) -> f32 {
        v * self.dpi as f32 / 96.0
    }
}

#[derive(Clone, Copy, Default)]
pub struct State {
    pub hot: bool,
    pub down: bool,
    pub focus: bool,
    pub disabled: bool,
    pub checked: bool,
}

#[derive(Clone, Copy)]
pub enum Kind {
    /// Filled with the accent (PLAY).
    Primary,
    Secondary,
    /// Stop: red text and border while it can act.
    Danger,
    /// No fill until hovered; text left-aligned.
    Ghost,
    /// Check box drawn as a row with a switch on the right.
    Toggle,
    /// Radio button drawn as one part of a pill track; the RECT is the whole
    /// track in the control's own coordinates.
    Segment(RECT),
    /// Radio button drawn as a list row: `"title\ntag\nchip"` (tag in amber
    /// after the title, chip right-aligned; either may be empty).
    Choice,
}

/// `"main\nsecond"` -> ("main", Some("second")).
fn split2(s: &str) -> (&str, Option<&str>) {
    match s.split_once('\n') {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    }
}

fn rc(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT { left, top, right, bottom }
}

pub fn button(cv: &mut Canvas, l: &Look, kind: Kind, text: &str, st: State, surface: u32) {
    cv.clear(surface);
    match kind {
        Kind::Toggle => toggle(cv, l, text, st, surface),
        Kind::Segment(track) => segment(cv, l, track, text, st, surface),
        Kind::Choice => choice(cv, l, text, st, surface),
        _ => push(cv, l, kind, text, st, surface),
    }
}

fn choice(cv: &mut Canvas, l: &Look, text: &str, st: State, surface: u32) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let live = !st.disabled;
    let dim = |c: u32| if live { c } else { mix(surface, c, 0.42) };
    let bg = if live && st.down {
        Some(mix(surface, BTN, 0.35))
    } else if live && st.hot {
        Some(mix(surface, BTN, 0.6))
    } else if st.checked {
        Some(mix(surface, BTN, 0.4))
    } else {
        None
    };
    if let Some(c) = bg {
        cv.rrect(0.0, 0.0, w, h, l.f(6.0), c);
    }
    if st.focus {
        cv.ring(l.f(0.5), l.f(0.5), w - l.f(1.0), h - l.f(1.0), l.f(6.0), l.f(1.5), ACCENT);
    }
    // The radio mark.
    let r = l.f(8.0);
    let (cx, cy) = (l.f(10.0) + r, (h * 0.5).round());
    if st.checked {
        cv.circle(cx, cy, r, dim(ACCENT));
        cv.circle(cx, cy, l.f(3.5), dim(ON_ACCENT));
    } else {
        cv.circle(cx, cy, r, dim(FIELD));
        let ring = if live && st.hot { 0x7D8899 } else { 0x5B6574 };
        cv.ring(cx - r, cy - r, 2.0 * r, 2.0 * r, r, l.f(1.25), dim(ring));
    }
    let mut parts = text.splitn(3, '\n');
    let (main, tag, chip) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let x0 = (cx + r) as i32 + l.s(10);
    let mut right = cv.w - l.s(8);
    // The chip first: the title gives way to it.
    if !chip.is_empty() {
        let cw = cv.width(chip, &l.small) + l.s(16);
        let ch = l.s(20);
        let chx = right - cw;
        let cht = (cv.h - ch) / 2;
        let (fx, fy, fw, fh) = (chx as f32, cht as f32, cw as f32, ch as f32);
        cv.rrect(fx, fy, fw, fh, fh * 0.5, dim(mix(surface, ACCENT, 0.14)));
        // Disabled: quieter, but still 3:1 on the chip (tests below).
        let word = if live { ACCENT } else { mix(surface, ACCENT, 0.62) };
        cv.text(chip, &l.small, word, rc(chx, cht, chx + cw, cht + ch), TEXT_LINE | DT_CENTER);
        right = chx - l.s(8);
    }
    let font = if st.checked && live { &l.body_semi } else { &l.body };
    let fg = if !live {
        DIM
    } else if st.checked || st.hot {
        TEXT
    } else {
        mix(MUTED, TEXT, 0.45)
    };
    let gap = l.s(6);
    let wt = if tag.is_empty() { 0 } else { cv.width(tag, &l.small) + gap };
    let wm = cv.width(main, font).min((right - x0 - wt).max(0));
    let top = (cv.h - font.height) / 2;
    let flags = DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;
    cv.text(main, font, fg, rc(x0, top, x0 + wm + 1, top + font.height), flags);
    if !tag.is_empty() {
        let tt = top + font.ascent - l.small.ascent;
        let c = if live { mix(AMBER, MUTED, 0.3) } else { DIM };
        cv.text(tag, &l.small, c, rc(x0 + wm + gap, tt, right, tt + l.small.height), flags);
    }
}

/// One line of the settings list: `#` lines muted, settings as code.
pub fn list_line(cv: &mut Canvas, l: &Look, text: &str, surface: u32) {
    cv.clear(surface);
    let c = if text.starts_with('#') { MUTED } else { CODE };
    let font = if text.starts_with('#') { &l.small } else { &l.mono };
    cv.text(text, font, c, rc(l.s(2), 0, cv.w - l.s(2), cv.h), TEXT_LINE | DT_END_ELLIPSIS);
}

/// PLAY's soft light, around its visible box (x, y, w, h in the canvas): the
/// window paints it around the button and the button paints the same light in
/// its own margin, so the two meet without a seam. None while disabled.
#[allow(clippy::too_many_arguments)]
pub fn play_glow(cv: &mut Canvas, l: &Look, x: f32, y: f32, w: f32, h: f32, st: State) {
    if st.disabled {
        return;
    }
    let strength = if st.down {
        0.16
    } else if st.hot {
        0.42
    } else {
        0.28
    };
    cv.glow(x, y, w, h, l.f(6.0), l.f(PLAY_GLOW as f32), ACCENT, strength);
}

/// How far PLAY's light reaches beyond it (96-dpi units).
pub const PLAY_GLOW: i32 = 18;

fn push(cv: &mut Canvas, l: &Look, kind: Kind, text: &str, st: State, surface: u32) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let m = l.p(3);
    let r = l.f(6.0);
    let (bx, by, bw, bh) = (m, m, w - 2.0 * m, h - 2.0 * m);
    let primary = matches!(kind, Kind::Primary);
    if matches!(kind, Kind::Ghost) {
        return link(cv, l, text, st);
    }
    let fg = if primary {
        play_glow(cv, l, bx, by, bw, bh, st);
        if st.disabled {
            // Flat and quiet, but its word still readable (3:1 on its fill).
            cv.rrect(bx, by, bw, bh, r, mix(surface, ACCENT, 0.13));
            cv.ring(bx, by, bw, bh, r, l.f(1.0), mix(surface, ACCENT, 0.30));
            mix(surface, ACCENT, 0.66)
        } else {
            let (top, bottom) = if st.down {
                (mix(ACCENT_DOWN, 0x000000, 0.06), ACCENT_DOWN)
            } else if st.hot {
                (mix(ACCENT_HOT, 0xFFE2B8, 0.30), mix(ACCENT_HOT, 0xF0604F, 0.18))
            } else {
                (mix(ACCENT, 0xFFD9A8, 0.30), mix(ACCENT, 0xE9584C, 0.25))
            };
            cv.rrect_grad(bx, by, bw, bh, r, top, bottom);
            // A thin light edge along the top.
            cv.rrect_a(bx + r, by + l.f(1.0), bw - 2.0 * r, l.f(1.0), l.f(0.5), 0xFFF1DE, 0.45);
            ON_ACCENT
        }
    } else if st.disabled {
        // Disabled: an outline, not a grey block.
        cv.ring(bx, by, bw, bh, r, l.f(1.0), mix(surface, BTN_LINE, 0.85));
        DIM
    } else if matches!(kind, Kind::Danger) {
        let t = if st.down {
            0.08
        } else if st.hot {
            0.22
        } else {
            0.13
        };
        cv.rrect(bx, by, bw, bh, r, mix(surface, RED, t));
        cv.ring(bx, by, bw, bh, r, l.f(1.0), mix(surface, RED, 0.45));
        RED
    } else {
        let fill = if st.down {
            BTN_DOWN
        } else if st.hot {
            BTN_HOT
        } else {
            BTN
        };
        cv.rrect(bx, by, bw, bh, r, fill);
        cv.ring(bx, by, bw, bh, r, l.f(1.0), BTN_LINE);
        TEXT
    };
    if st.focus {
        let c = if primary { TEXT } else { ACCENT };
        cv.ring(l.f(0.5), l.f(0.5), w - l.f(1.0), h - l.f(1.0), r + m - l.f(0.5), l.f(1.5), c);
    }
    let font = if primary { &l.play } else { &l.body };
    cv.text(text, font, fg, rc(0, 0, cv.w, cv.h), TEXT_LINE | DT_CENTER);
}

/// "Open run folder": a folder icon and the words; hover underlines, no box.
fn link(cv: &mut Canvas, l: &Look, text: &str, st: State) {
    let fg = if st.disabled {
        DIM
    } else if st.down {
        ACCENT_DOWN
    } else if st.hot {
        ACCENT_HOT
    } else {
        ACCENT
    };
    let isz = l.s(16) as usize;
    let x0 = l.s(3 + 6);
    let icon = art::line_icon(Icon::Folder, isz);
    cv.mask(x0, (cv.h - isz as i32) / 2, &icon, fg, 1.0);
    let tx = x0 + isz as i32 + l.s(7);
    let tw = cv.width(text, &l.body).min(cv.w - tx - l.s(4));
    cv.text(text, &l.body, fg, rc(tx, 0, cv.w - l.s(3), cv.h), TEXT_LINE | DT_END_ELLIPSIS);
    if !st.disabled && (st.hot || st.down) {
        let base = (cv.h - l.body.height) / 2 + l.body.ascent + l.s(2);
        cv.rect(tx, base, tw, l.s(1).max(1), fg);
    }
    if st.focus {
        let (w, h) = (cv.w as f32, cv.h as f32);
        cv.ring(l.f(0.5), l.f(0.5), w - l.f(1.0), h - l.f(1.0), l.f(7.0), l.f(1.5), ACCENT);
    }
}

fn toggle(cv: &mut Canvas, l: &Look, text: &str, st: State, surface: u32) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let dim = |c: u32| if st.disabled { mix(surface, c, 0.42) } else { c };
    let live = !st.disabled;
    if live && (st.hot || st.down) {
        cv.rrect(0.0, 0.0, w, h, l.f(6.0), mix(surface, BTN, if st.down { 0.35 } else { 0.6 }));
    }
    let (tw, th) = (l.f(40.0), l.f(20.0));
    let tx = (w - l.f(10.0) - tw).round();
    let ty = ((h - th) * 0.5).round();
    let hot = live && st.hot;
    if st.checked {
        cv.rrect(tx, ty, tw, th, th * 0.5, dim(if hot { ACCENT_HOT } else { ACCENT }));
        cv.circle(tx + tw - th * 0.5, ty + th * 0.5, l.f(if hot { 7.0 } else { 6.0 }), dim(KNOB));
    } else {
        cv.rrect(tx, ty, tw, th, th * 0.5, dim(FIELD));
        cv.ring(tx, ty, tw, th, th * 0.5, l.f(1.0), dim(if hot { 0x7D8899 } else { 0x5B6574 }));
        cv.circle(tx + th * 0.5, ty + th * 0.5, l.f(if hot { 6.0 } else { 5.0 }), dim(if hot { TEXT } else { MUTED }));
    }
    if st.focus {
        cv.ring(l.f(0.5), l.f(0.5), w - l.f(1.0), h - l.f(1.0), l.f(6.0), l.f(1.5), ACCENT);
    }
    let left = l.s(8);
    let right = tx as i32 - l.s(12);
    let (main, sub) = split2(text);
    let c1 = if live { TEXT } else { DIM };
    match sub {
        None => cv.text(main, &l.body, c1, rc(left, 0, right, cv.h), TEXT_LINE | DT_END_ELLIPSIS),
        Some(sub) => {
            let gap = l.s(1);
            let top = (cv.h - (l.body.height + gap + l.small.height)) / 2;
            let mid = top + l.body.height;
            let flags = DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;
            cv.text(main, &l.body, c1, rc(left, top, right, mid), flags);
            let c2 = if live { MUTED } else { DIM };
            cv.text(sub, &l.small, c2, rc(left, mid + gap, right, mid + gap + l.small.height), flags);
        }
    }
}

fn segment(cv: &mut Canvas, l: &Look, track: RECT, text: &str, st: State, surface: u32) {
    let live = !st.disabled;
    let (tx, ty) = (track.left as f32, track.top as f32);
    let (tw, th) = ((track.right - track.left) as f32, (track.bottom - track.top) as f32);
    let r = l.f(8.0);
    cv.rrect(tx, ty, tw, th, r, if live { FIELD } else { mix(surface, FIELD, 0.6) });
    cv.ring(tx, ty, tw, th, r, l.f(1.0), if live { FIELD_LINE } else { mix(surface, FIELD_LINE, 0.5) });
    let i = l.p(3);
    let (x, y, w, h) = (i, i, cv.w as f32 - 2.0 * i, cv.h as f32 - 2.0 * i);
    let ri = l.f(6.0);
    let thumb = if st.checked {
        Some(if !live {
            mix(FIELD, SEG_ON, 0.45)
        } else if st.down {
            mix(SEG_ON, FIELD, 0.3)
        } else if st.hot {
            mix(SEG_ON, TEXT, 0.07)
        } else {
            SEG_ON
        })
    } else if live && (st.hot || st.down) {
        Some(mix(FIELD, SEG_ON, if st.down { 0.3 } else { 0.5 }))
    } else {
        None
    };
    if let Some(c) = thumb {
        cv.rrect(x, y, w, h, ri, c);
    }
    if st.focus {
        cv.ring(x, y, w, h, ri, l.f(1.5), ACCENT);
    }
    let (main, tag) = split2(text);
    let font = if st.checked && live { &l.body_semi } else { &l.body };
    let fg = if !live {
        DIM
    } else if st.checked || st.hot {
        TEXT
    } else {
        MUTED
    };
    let gap = l.s(6);
    let wm = cv.width(main, font);
    let wt = tag.map(|t| cv.width(t, &l.small) + gap).unwrap_or(0);
    let x0 = ((cv.w - wm - wt) / 2).max(l.s(6));
    let top = (cv.h - font.height) / 2;
    let base = top + font.ascent;
    cv.text(main, font, fg, rc(x0, top, x0 + wm + 1, top + font.height), DT_SINGLELINE | DT_NOPREFIX);
    if let Some(t) = tag {
        let tt = base - l.small.ascent;
        let c = if live { mix(AMBER, MUTED, 0.3) } else { DIM };
        cv.text(
            t,
            &l.small,
            c,
            rc(x0 + wm + gap, tt, cv.w - l.s(4), tt + l.small.height),
            DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
    }
}

/// What an owner-drawn static shows.
#[derive(Clone, Copy)]
pub enum Text {
    /// Card title: a line icon, then small capitals, spaced out.
    Title(Option<Icon>),
    /// "found: ..." / "not found: ..." with a dot.
    Found,
    /// Muted, wraps.
    Note,
    /// Body text, wraps.
    Body,
    /// Amber with a "!" mark; empty = nothing.
    Warn,
    /// Plain row label.
    Label,
    /// The "Runs:" line as a code chip.
    Runs,
    /// Why PLAY cannot run (amber), empty = nothing.
    Problem,
    Last,
    Err,
}

/// Card-title icons: 16 units square (16 px at 100 %, 24 at 150 %).
pub fn title_icon_size(l: &Look) -> i32 {
    l.s(16)
}

/// The header chip (Ready / Not ready / Running) on the banner: a dark glass
/// pill with a coloured dot.
pub fn status_chip(cv: &mut Canvas, l: &Look, right: i32, cy: i32, label: &str, c: u32) {
    let cw = cv.width(label, &l.small) + l.s(34);
    let ch = l.s(26);
    let cx = right - cw;
    let ct = cy - ch / 2;
    let (fx, fy, fw, fh) = (cx as f32, ct as f32, cw as f32, ch as f32);
    cv.rrect_a(fx, fy, fw, fh, fh * 0.5, 0x0B0912, 0.62);
    cv.ring_a(fx, fy, fw, fh, fh * 0.5, l.f(1.0), c, 0.55);
    let dot = fx + l.f(14.0);
    cv.glow(dot - l.f(3.5), cy as f32 - l.f(3.5), l.f(7.0), l.f(7.0), l.f(3.5), l.f(5.0), c, 0.45);
    cv.circle(dot, cy as f32, l.f(3.5), c);
    cv.text(label, &l.small, mix(c, TEXT, 0.25), rc(cx + l.s(23), ct, cx + cw, ct + ch), TEXT_LINE);
}

/// Amber text with a round "!" mark before it.
fn warn(cv: &mut Canvas, l: &Look, text: &str) {
    let r = l.f(7.0);
    let cx = r + l.f(1.0);
    let cy = l.small.height as f32 * 0.5 + l.f(1.0);
    cv.circle(cx, cy, r, AMBER);
    let icon = rc((cx - r) as i32, (cy - r) as i32, (cx + r).ceil() as i32, (cy + r).ceil() as i32);
    cv.text("!", &l.title, 0x2A1B04, icon, TEXT_LINE | DT_CENTER);
    cv.text(text, &l.small, AMBER, rc(l.s(22), l.s(1), cv.w, cv.h), TEXT_WRAP);
}

pub fn text_item(cv: &mut Canvas, l: &Look, kind: Text, text: &str, surface: u32) {
    cv.clear(surface);
    let full = rc(0, 0, cv.w, cv.h);
    match kind {
        Text::Title(icon) => {
            let mut x = 0;
            if let Some(icon) = icon {
                let isz = title_icon_size(l);
                let m = art::line_icon(icon, isz as usize);
                cv.mask(0, (cv.h - isz) / 2, &m, ICON, 1.0);
                x = isz + l.s(7);
            }
            cv.spacing(l.s(1).max(1));
            cv.text(&text.to_uppercase(), &l.title, MUTED, rc(x, 0, cv.w, cv.h), TEXT_LINE);
            cv.spacing(0);
        }
        Text::Found => {
            if text.is_empty() {
                return;
            }
            let ok = text.starts_with("found:");
            let c = if ok { OK } else { AMBER };
            cv.circle(l.f(4.0), cv.h as f32 * 0.5, l.f(3.5), c);
            cv.text(
                text,
                &l.small,
                if ok { MUTED } else { AMBER },
                rc(l.s(14), 0, cv.w, cv.h),
                TEXT_LINE | DT_PATH_ELLIPSIS,
            );
        }
        Text::Note => cv.text(text, &l.small, MUTED, full, TEXT_WRAP),
        Text::Body => cv.text(text, &l.body, TEXT, full, TEXT_WRAP),
        Text::Warn => {
            if !text.is_empty() {
                warn(cv, l, text);
            }
        }
        Text::Label => cv.text(text, &l.body, TEXT, full, TEXT_LINE),
        Text::Runs => {
            let (w, h) = (cv.w as f32, cv.h as f32);
            cv.rrect(0.0, 0.0, w, h, l.f(6.0), FIELD);
            cv.ring(0.0, 0.0, w, h, l.f(6.0), l.f(1.0), CARD_LINE);
            let lx = l.s(10);
            let (label, rest) = match text.split_once(": ") {
                Some((a, b)) => (a, b),
                None => ("", text),
            };
            cv.spacing(l.s(1).max(1));
            let lw = cv.width(&label.to_uppercase(), &l.title);
            cv.text(&label.to_uppercase(), &l.title, MUTED, rc(lx, 0, cv.w, cv.h), TEXT_LINE);
            cv.spacing(0);
            let x = lx + lw + l.s(10);
            cv.text(rest, &l.mono, CODE, rc(x, 0, cv.w - lx, cv.h), TEXT_LINE | DT_END_ELLIPSIS);
        }
        Text::Problem => {
            if text.is_empty() {
                // Nothing in the way: say what PLAY does (play() minimises, done() restores).
                let hint = "PLAY (or Enter) starts the line above. The launcher minimises while the game runs and comes back when it ends.";
                cv.text(hint, &l.small, MUTED, rc(l.s(2), l.s(1), cv.w, cv.h), TEXT_WRAP);
                return;
            }
            warn(cv, l, text);
        }
        // "Last run <folder>   <result>": the folder on line 1, the result under it.
        Text::Last => match text.split_once("   ") {
            Some((run, what)) => {
                let flags = DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;
                let mid = l.body_semi.height;
                cv.text(run, &l.body_semi, TEXT, rc(0, 0, cv.w, mid), flags);
                cv.text(what.trim(), &l.body, TEXT, rc(0, mid, cv.w, cv.h), flags);
            }
            None => cv.text(text, &l.body_semi, TEXT, full, TEXT_WRAP),
        },
        // Muted: the line may be the plain "exited with" line, not an error.
        Text::Err => cv.text(text, &l.small, MUTED, full, TEXT_WRAP),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG contrast ratio of two 0xRRGGBB colours.
    fn contrast(a: u32, b: u32) -> f64 {
        let lum = |c: u32| {
            let ch = |s: u32| {
                let v = ((c >> s) & 0xFF) as f64 / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
        };
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn text_on_every_surface_is_readable() {
        let surfaces = [("card", CARD), ("window", BG), ("footer", FOOTER), ("field", FIELD)];
        // Normal text: 4.5:1.
        for (name, fg) in [("text", TEXT), ("muted", MUTED), ("code", CODE), ("accent", ACCENT), ("ok", OK), ("amber", AMBER), ("red", RED)] {
            for (sn, bg) in surfaces {
                let c = contrast(fg, bg);
                assert!(c >= 4.5, "{name} on {sn}: {c:.2}");
            }
        }
        let pairs = [
            ("text on button", TEXT, BTN),
            ("text on hovered button", TEXT, BTN_HOT),
            ("link hover on footer", ACCENT_HOT, FOOTER),
            ("link pressed on footer", ACCENT_DOWN, FOOTER),
            ("PLAY word", ON_ACCENT, ACCENT),
            ("PLAY word, hover", ON_ACCENT, ACCENT_HOT),
            ("PLAY word, pressed", ON_ACCENT, ACCENT_DOWN),
            ("PLAY word on its gradient top", ON_ACCENT, mix(ACCENT, 0xFFD9A8, 0.30)),
            ("PLAY word on its gradient bottom", ON_ACCENT, mix(ACCENT, 0xE9584C, 0.25)),
            ("PLAY word on hover bottom", ON_ACCENT, mix(ACCENT_HOT, 0xF0604F, 0.18)),
            ("Stop", RED, mix(FOOTER, RED, 0.22)),
            ("untested tag", mix(AMBER, MUTED, 0.3), CARD),
            ("this PC chip", ACCENT, mix(CARD, ACCENT, 0.14)),
            ("checked row", TEXT, mix(CARD, BTN, 0.6)),
            ("chip word on its glass over the sky", mix(OK, TEXT, 0.25), mix(0x7A2A69, 0x0B0912, 0.62)),
            ("chip word (amber)", mix(AMBER, TEXT, 0.25), mix(0x7A2A69, 0x0B0912, 0.62)),
            ("chip word (orange)", mix(ACCENT, TEXT, 0.25), mix(0x7A2A69, 0x0B0912, 0.62)),
        ];
        for (name, fg, bg) in pairs {
            let c = contrast(fg, bg);
            assert!(c >= 4.5, "{name}: {c:.2}");
        }
        // Disabled text and the icons: 3:1.
        for (sn, bg) in surfaces {
            assert!(contrast(DIM, bg) >= 3.0, "disabled on {sn}: {:.2}", contrast(DIM, bg));
            assert!(contrast(ICON, bg) >= 3.0, "icon on {sn}");
        }
        let play_off = contrast(mix(FOOTER, ACCENT, 0.66), mix(FOOTER, ACCENT, 0.13));
        assert!(play_off >= 3.0, "disabled PLAY word: {play_off:.2}");
        // The disabled "this PC" chip: its word on its dimmed fill (dim() of 0.14 at 0.42).
        let chip_off = contrast(mix(CARD, ACCENT, 0.62), mix(CARD, ACCENT, 0.14 * 0.42));
        assert!(chip_off >= 3.0, "disabled chip word: {chip_off:.2}");
        // ...and disabled stays visibly quieter than enabled.
        assert!(contrast(DIM, CARD) < contrast(MUTED, CARD));
    }
}
