//! The launcher's look: colours, fonts, and a small anti-aliased painter on a
//! 32-bit DIB (rounded boxes and rings from a signed distance, text by GDI).
//! Window code only: nothing here decides what a control does.

use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{LPARAM, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CLEARTYPE_QUALITY, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER, DT_EDITCONTROL, DT_END_ELLIPSIS, DT_NOPREFIX, DT_PATH_ELLIPSIS,
    DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, EnumFontFamiliesExW, GdiFlush, GetDC,
    GetTextExtentPoint32W, GetTextMetricsW, HBITMAP, HDC, HFONT, HGDIOBJ, LOGFONTW, ReleaseDC, SRCCOPY, SelectObject,
    SetBkMode, SetTextCharacterExtra, SetTextColor, TEXTMETRICW, TRANSPARENT,
};

// Colours, 0xRRGGBB.
pub const BG: u32 = 0x14171C;
pub const CARD: u32 = 0x1C2129;
pub const CARD_LINE: u32 = 0x272D37;
pub const FOOTER: u32 = 0x101317;
pub const FOOTER_LINE: u32 = 0x232933;
pub const FIELD: u32 = 0x13161B;
pub const FIELD_LINE: u32 = 0x313845;
pub const TEXT: u32 = 0xE6E9EE;
pub const MUTED: u32 = 0x8B94A3;
pub const DIM: u32 = 0x5A626F;
pub const ACCENT: u32 = 0x2FBF8F;
pub const ACCENT_HOT: u32 = 0x47D2A3;
pub const ACCENT_DOWN: u32 = 0x27A47B;
pub const ON_ACCENT: u32 = 0x05271B;
pub const BTN: u32 = 0x29303B;
pub const BTN_HOT: u32 = 0x333B48;
pub const BTN_DOWN: u32 = 0x22272F;
pub const BTN_LINE: u32 = 0x38414E;
pub const SEG_ON: u32 = 0x353E4B;
pub const KNOB: u32 = 0xF3F7F5;
pub const AMBER: u32 = 0xE8B15A;
pub const RED: u32 = 0xF07C7C;
pub const CODE: u32 = 0xC4CCD7;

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
        self.shape(x, y, w, h, r, c, None);
    }

    /// Border of thickness `t` just inside the rounded box.
    #[allow(clippy::too_many_arguments)]
    pub fn ring(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, t: f32, c: u32) {
        self.shape(x, y, w, h, r, c, Some(t));
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, c: u32) {
        self.shape(cx - r, cy - r, 2.0 * r, 2.0 * r, r, c, None);
    }

    #[allow(clippy::too_many_arguments)]
    fn shape(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: u32, ring: Option<f32>) {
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
            let qy = ((py as f32 + 0.5) - cy).abs() - hy;
            let row = &mut px[(py * cw) as usize..((py + 1) * cw) as usize];
            for xx in x0..x1 {
                let qx = ((xx as f32 + 0.5) - cx).abs() - hx;
                let d = if qx > 0.0 && qy > 0.0 { (qx * qx + qy * qy).sqrt() } else { qx.max(qy) } - r;
                let mut a = (0.5 - d).clamp(0.0, 1.0);
                if let Some(t) = ring {
                    a -= (0.5 - (d + t)).clamp(0.0, 1.0);
                }
                if a <= 0.0 {
                    continue;
                }
                let p = &mut row[xx as usize];
                *p = if a >= 0.999 { c } else { blend(*p, c, a) };
            }
        }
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
    pub header: Font,
    pub play: Font,
    pub mono: Font,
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
            header: font(display, 22),
            play: font((text.0, 700), 15),
            mono: font(mono, 12),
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
        cv.text(chip, &l.small, dim(ACCENT), rc(chx, cht, chx + cw, cht + ch), TEXT_LINE | DT_CENTER);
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

fn push(cv: &mut Canvas, l: &Look, kind: Kind, text: &str, st: State, surface: u32) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let m = l.p(3);
    let r = l.f(6.0);
    let primary = matches!(kind, Kind::Primary);
    let (fill, line, fg) = if st.disabled {
        match kind {
            Kind::Primary => (Some(mix(surface, ACCENT, 0.2)), None, mix(surface, ACCENT, 0.55)),
            Kind::Ghost => (None, None, DIM),
            _ => (Some(mix(surface, BTN, 0.5)), None, DIM),
        }
    } else {
        let pick = |n: u32, hot: u32, down: u32| {
            if st.down {
                down
            } else if st.hot {
                hot
            } else {
                n
            }
        };
        match kind {
            Kind::Primary => (Some(pick(ACCENT, ACCENT_HOT, ACCENT_DOWN)), None, ON_ACCENT),
            Kind::Danger => {
                let t = if st.down {
                    0.08
                } else if st.hot {
                    0.22
                } else {
                    0.13
                };
                (Some(mix(surface, RED, t)), Some(mix(surface, RED, 0.45)), RED)
            }
            Kind::Ghost => {
                let fill = if st.down {
                    Some(BTN_DOWN)
                } else if st.hot {
                    Some(BTN)
                } else {
                    None
                };
                (fill, None, if st.hot || st.down { ACCENT_HOT } else { ACCENT })
            }
            _ => (Some(pick(BTN, BTN_HOT, BTN_DOWN)), Some(BTN_LINE), TEXT),
        }
    };
    if let Some(c) = fill {
        cv.rrect(m, m, w - 2.0 * m, h - 2.0 * m, r, c);
    }
    if let Some(c) = line {
        cv.ring(m, m, w - 2.0 * m, h - 2.0 * m, r, l.f(1.0), c);
    }
    if st.focus {
        let c = if primary { TEXT } else { ACCENT };
        cv.ring(l.f(0.5), l.f(0.5), w - l.f(1.0), h - l.f(1.0), r + m - l.f(0.5), l.f(1.5), c);
    }
    let font = if primary { &l.play } else { &l.body };
    if matches!(kind, Kind::Ghost) {
        cv.text(text, font, fg, rc(l.s(3 + 8), 0, cv.w - l.s(3), cv.h), TEXT_LINE | DT_END_ELLIPSIS);
    } else {
        cv.text(text, font, fg, rc(0, 0, cv.w, cv.h), TEXT_LINE | DT_CENTER);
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
    /// Card title: small capitals, spaced out.
    Title,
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
        Text::Title => {
            cv.spacing(l.s(1).max(1));
            cv.text(&text.to_uppercase(), &l.title, MUTED, full, TEXT_LINE);
            cv.spacing(0);
        }
        Text::Found => {
            if text.is_empty() {
                return;
            }
            let ok = text.starts_with("found:");
            let c = if ok { ACCENT } else { AMBER };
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
