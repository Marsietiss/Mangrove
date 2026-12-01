//! The menu's characters as an atlas, made at first use at each scale.
//!
//! Source: GDI, which every Windows has: the system's monospace face
//! (Consolas, else Lucida Console, else Courier New) is drawn white on black
//! into a memory bitmap, one cell of 8 x 16 pixels times the integer scale
//! for each of the 224 characters of Latin-1 from the space on, and the
//! bitmap's brightness is the coverage. No file is read, nothing is fetched,
//! no crate is added. The atlas is 16 x 16 cells; the last row's first cell
//! is solid, for rectangles. Anything outside Latin-1 is folded to a
//! character of it ([`fold`]).

use windows_sys::Win32::Foundation::{RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;

use super::CELL;

/// Cells across and down.
pub(crate) const GRID: u32 = 16;
/// The cell of the solid square.
const SOLID: (u32, u32) = (0, 15);

/// The Latin-1 character the menu draws for `c`: arrows and the single
/// angle quote of the menu's texts as plain marks, others as `?`.
pub(crate) fn fold(c: char) -> u8 {
    match c {
        ' '..='~' | '\u{a1}'..='\u{ff}' => c as u8,
        '\u{a0}' => b' ',
        '\u{203a}' | '\u{2192}' => b'>',
        '\u{2039}' | '\u{2190}' => b'<',
        '\u{2191}' => b'^',
        '\u{2193}' => b'v',
        '\u{2013}' | '\u{2014}' => b'-',
        '\u{2018}' | '\u{2019}' => b'\'',
        '\u{201c}' | '\u{201d}' => b'"',
        '\u{2026}' => b'.',
        _ => b'?',
    }
}

/// A character's cell in the grid (column, row).
fn cell(b: u8) -> (u32, u32) {
    let i = u32::from(b.max(b' ') - b' ');
    (i % GRID, i / GRID)
}

fn uv_of((col, row): (u32, u32)) -> [f32; 4] {
    let g = GRID as f32;
    [col as f32 / g, row as f32 / g, (col + 1) as f32 / g, (row + 1) as f32 / g]
}

/// The atlas coordinates of a character: left, top, right, bottom.
pub(crate) fn glyph_uv(b: u8) -> [f32; 4] {
    uv_of(cell(b))
}

/// The solid cell's.
pub(crate) fn solid_uv() -> [f32; 4] {
    uv_of(SOLID)
}

/// The atlas's size in pixels at `scale`.
pub(crate) fn size(scale: u32) -> (u32, u32) {
    (GRID * CELL.0 * scale, GRID * CELL.1 * scale)
}

/// The atlas: one byte of coverage a pixel, rows of `size(scale).0` bytes.
#[allow(dead_code)]
pub(crate) struct Atlas {
    pub scale: u32,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    /// The face it was drawn with.
    pub face: String,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The font of the largest height whose "M" fits a cell, in the first of
/// the faces that the system has. Returns it (selected into `dc`, the old
/// one in the second place) and the face's name.
///
/// # Safety
/// `dc` is a live memory device context.
unsafe fn pick(dc: HDC, scale: u32) -> Option<(HFONT, HGDIOBJ, String)> {
    let (cw, ch) = ((CELL.0 * scale) as i32, (CELL.1 * scale) as i32);
    for face in ["Consolas", "Lucida Console", "Courier New"] {
        let name = wide(face);
        let mut height = ch;
        while height >= 6 {
            // SAFETY: plain GDI calls on our own objects.
            unsafe {
                let font = CreateFontW(
                    -height, 0, 0, 0, FW_NORMAL as i32, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32,
                    CLIP_DEFAULT_PRECIS as u32, ANTIALIASED_QUALITY as u32, (FIXED_PITCH | FF_MODERN) as u32, name.as_ptr(),
                );
                if font.is_null() {
                    return None;
                }
                let old = SelectObject(dc, font);
                let mut got = [0u16; 64];
                GetTextFaceW(dc, 64, got.as_mut_ptr());
                let got = String::from_utf16_lossy(&got[..got.iter().position(|&c| c == 0).unwrap_or(0)]);
                let mut m = TEXTMETRICW::default();
                GetTextMetricsW(dc, &mut m);
                let mut extent = SIZE::default();
                GetTextExtentPoint32W(dc, wide("M").as_ptr(), 1, &mut extent);
                if got.eq_ignore_ascii_case(face) && extent.cx <= cw && m.tmHeight <= ch {
                    return Some((font, old, got));
                }
                SelectObject(dc, old);
                DeleteObject(font);
                if !got.eq_ignore_ascii_case(face) {
                    break;
                }
            }
            height -= 1;
        }
    }
    None
}

/// Draws the atlas at `scale`. `None` if GDI gives no bitmap or no face.
pub(crate) fn build(scale: u32) -> Option<Atlas> {
    let (width, height) = size(scale);
    let (cw, ch) = (CELL.0 * scale, CELL.1 * scale);
    // SAFETY: our own memory device context, bitmap and font, all released
    // before the return; the bitmap's bits are read after `GdiFlush`.
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            return None;
        }
        let mut info = BITMAPINFO::default();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if bitmap.is_null() || bits.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old_bitmap = SelectObject(dc, bitmap);
        let Some((font, old_font, face)) = pick(dc, scale) else {
            SelectObject(dc, old_bitmap);
            DeleteObject(bitmap);
            DeleteDC(dc);
            return None;
        };
        std::ptr::write_bytes(bits.cast::<u8>(), 0, (width * height * 4) as usize);
        SetTextColor(dc, 0x00FF_FFFF);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextAlign(dc, TA_TOP | TA_LEFT);
        for b in b' '..=0xFFu8 {
            if (0x7F..0xA1).contains(&b) {
                continue;
            }
            let (col, row) = cell(b);
            let (x, y) = ((col * cw) as i32, (row * ch) as i32);
            let rect = RECT { left: x, top: y, right: x + cw as i32, bottom: y + ch as i32 };
            let text = [u16::from(b)];
            ExtTextOutW(dc, x, y, ETO_CLIPPED, &rect, text.as_ptr(), 1, std::ptr::null());
        }
        GdiFlush();
        let bgra = std::slice::from_raw_parts(bits.cast::<u8>(), (width * height * 4) as usize);
        let mut pixels: Vec<u8> = bgra.chunks_exact(4).map(|p| p[1]).collect();
        // The solid cell.
        let (col, row) = SOLID;
        for y in row * ch..(row + 1) * ch {
            let at = (y * width + col * cw) as usize;
            pixels[at..at + cw as usize].fill(0xFF);
        }
        SelectObject(dc, old_font);
        DeleteObject(font);
        SelectObject(dc, old_bitmap);
        DeleteObject(bitmap);
        DeleteDC(dc);
        Some(Atlas { scale, width, height, pixels, face })
    }
}
