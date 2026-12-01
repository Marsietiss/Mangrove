//! The mod menu drawn inside the presented frame (`VICTORY_MENU_FRAME`).
//!
//! - `0` (the default): as before, the menu is its own window and nothing
//!   here runs: no resource is made, the presenter loads one flag.
//! - `1` (with `VICTORY_MENU_INPUT=1` or `2`): the menu's window is never
//!   shown. The menu thread publishes what the window would show (a
//!   [`View`], built from the same page model: `window::rows`, `Page::title`,
//!   the stats text, the status line) and the presenter draws it into the
//!   swap chain's back buffer, after the title's picture is in it and before
//!   `Present`, on a command list of its own with its own pipeline, views and
//!   buffers ([`paint`], [`drawer`]). Nothing the title owns is touched.
//!
//! This file is the part without a card: the switch, what the menu thread
//! publishes, and the layout from a [`View`] and the back buffer's size to a
//! list of rectangles and texts ([`Item`]) and from it to quads ([`Quad`]).
//! The layout is in whole pixels at an integer scale that follows the back
//! buffer's height, so a golden file can hold it.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::input::{self, Kind, Mode};

pub(crate) mod drawer;
pub(crate) mod font;
pub(crate) mod paint;

victory_core::launch_var!("VICTORY_MENU_FRAME", "0", "The mod menu drawn inside the presented frame, before Present, on our own command list (1, needs VICTORY_MENU_INPUT=1 or 2: the window is then never shown); 0: the window, as before");

/// The switch's value.
pub(crate) fn parse(value: Option<&str>) -> bool {
    matches!(value.map(str::trim), Some("1"))
}

/// The switch, read once.
pub(crate) fn asked() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse(std::env::var("VICTORY_MENU_FRAME").ok().as_deref()))
}

/// Whether the menu is drawn in the frame: asked for, and with an input
/// mode that never takes the foreground (the window is then no input
/// surface; its keys come from the title's input poll).
pub(crate) fn active() -> bool {
    asked() && matches!(input::kind(), Kind::Overlay { .. })
}

/// What the menu shows, as the window would: published by the menu thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct View {
    pub title: String,
    /// The stats text's lines.
    pub stats: Vec<String>,
    pub rows: Vec<String>,
    pub selected: usize,
    pub status: String,
    /// The number editor's text while it is open.
    pub editor: Option<String>,
}

static MODE: AtomicU8 = AtomicU8::new(0);
static GENERATION: AtomicU64 = AtomicU64::new(0);
static VIEW: Mutex<Option<Arc<View>>> = Mutex::new(None);

/// The menu's mode, from its thread.
pub(crate) fn set_mode(mode: Mode) {
    let code = match mode {
        Mode::Hidden => 0,
        Mode::Passive => 1,
        Mode::Interactive { .. } => 2,
    };
    if MODE.swap(code, Ordering::Relaxed) != code {
        GENERATION.fetch_add(1, Ordering::Release);
    }
}

/// Whether the presenter has anything to draw now: one or two loads.
pub(crate) fn shown() -> bool {
    asked() && MODE.load(Ordering::Relaxed) != 0 && active()
}

pub(crate) fn interactive() -> bool {
    MODE.load(Ordering::Relaxed) == 2
}

/// The menu thread's picture of the window.
pub(crate) fn publish(view: View) {
    let mut held = VIEW.lock().unwrap_or_else(|e| e.into_inner());
    if held.as_deref() == Some(&view) {
        return;
    }
    *held = Some(Arc::new(view));
    GENERATION.fetch_add(1, Ordering::Release);
}

/// The view and its generation (any change of view or mode makes a new one).
pub(crate) fn current() -> Option<(u64, Arc<View>)> {
    let held = VIEW.lock().unwrap_or_else(|e| e.into_inner());
    Some((GENERATION.load(Ordering::Acquire), held.clone()?))
}

// ---------------------------------------------------------------------
// Layout.

/// A colour as the shader takes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rgba(pub u8, pub u8, pub u8, pub u8);

impl Rgba {
    fn float(self) -> [f32; 4] {
        [self.0, self.1, self.2, self.3].map(|c| f32::from(c) / 255.0)
    }

    #[cfg(test)]
    fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}{:02x}", self.0, self.1, self.2, self.3)
    }
}

/// The window's colours (its GDI values are blue-green-red).
const BACKGROUND: Rgba = Rgba(0x18, 0x18, 0x21, 0xFF);
const PANEL: Rgba = Rgba(0x25, 0x1f, 0x30, 0xFF);
const ACCENT: Rgba = Rgba(0x2c, 0x50, 0x75, 0xFF);
const TEXT: Rgba = Rgba(0xed, 0xf3, 0xf9, 0xFF);
const MUTED: Rgba = Rgba(0xbb, 0xc5, 0xd7, 0xFF);

/// A character cell, in pixels at scale 1: the atlas has the same cells.
pub(crate) const CELL: (u32, u32) = (8, 16);
/// The panel's distance from the screen's edges, its padding, the title
/// bar, a line of stats and status, a row of the list, a gap.
const MARGIN: u32 = 24;
const PAD: u32 = 10;
const TITLE_H: u32 = 28;
const LINE: u32 = 18;
const ROW: u32 = 20;
const GAP: u32 = 6;
/// Characters in a line at most, and rows shown at most.
const COLUMNS: u32 = 56;
const ROWS: usize = 16;
const STATS: usize = 5;

const HELP_INTERACTIVE: &str = "Up Down  Move    Enter  Select    Backspace  Back    F8  Close    F6  Keep shown";
const HELP_PASSIVE: &str = "Passive: the game keeps every key.    F8  Use the menu    F6  Hide";

/// What is drawn, in pixels at scale 1 from the screen's top left corner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Item {
    Rect { x: u32, y: u32, w: u32, h: u32, color: Rgba },
    Text { x: u32, y: u32, color: Rgba, text: String },
}

/// The picture for one back buffer size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    /// Pixels to a pixel of `items`, each way.
    pub scale: u32,
    /// The panel's rectangle at scale 1: x, y, width, height.
    pub panel: [u32; 4],
    pub items: Vec<Item>,
}

/// Cuts `text` to `cols` characters (a cut one ends in two dots).
fn cut(text: &str, cols: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= cols {
        return text.to_owned();
    }
    chars[..cols.saturating_sub(2)].iter().collect::<String>() + ".."
}

/// `text` in lines of at most `cols` characters, at most `most` of them.
fn wrap(text: &str, cols: usize, most: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        // (Double spaces of the help text are kept by the caller as words'
        // gaps: a word is never split, a longer one is cut.)
        let word = cut(word, cols);
        match lines.last_mut() {
            Some(last) if last.chars().count() + 1 + word.chars().count() <= cols => {
                last.push(' ');
                last.push_str(&word);
            }
            _ => lines.push(word),
        }
    }
    if lines.len() > most {
        lines.truncate(most);
        if let Some(last) = lines.last_mut() {
            *last = cut(&(last.clone() + "  .."), cols);
        }
    }
    lines
}

/// The window's rows that show with row `selected` of `count` in the middle,
/// `shown` at most.
fn first_row(selected: usize, count: usize, shown: usize) -> usize {
    selected.saturating_sub(shown / 2).min(count.saturating_sub(shown))
}

/// The panel for `view` on a `size` back buffer.
pub(crate) fn layout(view: &View, interactive: bool, (width, height): (u32, u32)) -> Layout {
    let top_scale = (height / 540).max(1);
    let shown_most = view.rows.len().clamp(1, ROWS);
    for scale in (1..=top_scale).rev() {
        let rows_down_to = if scale == 1 { 1 } else { shown_most };
        for shown in (rows_down_to..=shown_most).rev() {
            let l = plan(view, interactive, (width, height), scale, shown);
            let used = l.panel[1] + l.panel[3] + MARGIN;
            if used * scale <= height || (scale == 1 && shown == rows_down_to) {
                return l;
            }
        }
    }
    unreachable!("the scale 1 plan with one row is always returned")
}

fn plan(view: &View, interactive: bool, (width, _): (u32, u32), scale: u32, shown: usize) -> Layout {
    let room = (width / scale).saturating_sub(2 * MARGIN + 2 * PAD) / CELL.0;
    let cols = room.clamp(16, COLUMNS) as usize;
    let stats: Vec<String> = view.stats.iter().filter(|l| !l.trim().is_empty()).take(STATS).map(|l| cut(l.trim(), cols)).collect();
    let status = wrap(&view.status, cols, 2);
    let help = wrap(if interactive { HELP_INTERACTIVE } else { HELP_PASSIVE }, cols, 2);
    let editor = view.editor.is_some();
    let count = view.rows.len();
    let shown = shown.min(count);
    let first = first_row(view.selected.min(count.saturating_sub(1)), count, shown);

    let w = 2 * PAD + cols as u32 * CELL.0;
    let mut h = TITLE_H + GAP;
    if !stats.is_empty() {
        h += stats.len() as u32 * LINE + GAP;
    }
    h += shown.max(1) as u32 * ROW + GAP;
    h += status.len() as u32 * LINE + u32::from(editor) * ROW + help.len() as u32 * LINE + PAD;

    let (x0, y0) = (MARGIN, MARGIN);
    let mut items = vec![
        Item::Rect { x: x0, y: y0, w, h, color: BACKGROUND },
        Item::Rect { x: x0, y: y0, w, h: TITLE_H, color: ACCENT },
    ];
    let text_x = x0 + PAD;
    let mut y = y0;
    let tag = if count > shown { format!("{}/{}", view.selected.min(count.saturating_sub(1)) + 1, count) } else { String::new() };
    let title_cols = cols.saturating_sub(tag.chars().count() + 1);
    items.push(Item::Text { x: text_x, y: y + (TITLE_H - CELL.1) / 2, color: TEXT, text: cut(&view.title, title_cols) });
    if !tag.is_empty() {
        let x = x0 + w - PAD - tag.chars().count() as u32 * CELL.0;
        items.push(Item::Text { x, y: y + (TITLE_H - CELL.1) / 2, color: MUTED, text: tag });
    }
    y += TITLE_H + GAP;
    if !stats.is_empty() {
        for line in stats {
            items.push(Item::Text { x: text_x, y: y + (LINE - CELL.1) / 2, color: MUTED, text: line });
            y += LINE;
        }
        y += GAP;
    }
    let list_h = shown.max(1) as u32 * ROW;
    items.push(Item::Rect { x: text_x, y, w: w - 2 * PAD, h: list_h, color: PANEL });
    for (n, row) in view.rows.iter().enumerate().skip(first).take(shown) {
        let ry = y + (n - first) as u32 * ROW;
        if interactive && n == view.selected {
            items.push(Item::Rect { x: text_x, y: ry, w: w - 2 * PAD, h: ROW, color: ACCENT });
        }
        items.push(Item::Text { x: text_x + 8, y: ry + (ROW - CELL.1) / 2, color: TEXT, text: cut(row, cols - 2) });
    }
    y += list_h + GAP;
    for line in status {
        items.push(Item::Text { x: text_x, y: y + (LINE - CELL.1) / 2, color: MUTED, text: line });
        y += LINE;
    }
    if let Some(edit) = &view.editor {
        items.push(Item::Rect { x: text_x, y, w: w - 2 * PAD, h: ROW, color: PANEL });
        items.push(Item::Text { x: text_x + 8, y: y + (ROW - CELL.1) / 2, color: TEXT, text: cut(&format!("> {edit}_"), cols - 2) });
        y += ROW;
    }
    for line in help {
        items.push(Item::Text { x: text_x, y: y + (LINE - CELL.1) / 2, color: MUTED, text: line });
        y += LINE;
    }
    debug_assert_eq!(y + PAD, y0 + h);
    Layout { scale, panel: [x0, y0, w, h], items }
}

/// The golden file's text of a layout: the draw list.
#[cfg(test)]
pub(crate) fn describe(l: &Layout, size: (u32, u32)) -> String {
    let mut out = format!("size {}x{} scale {} panel {} {} {} {}\n", size.0, size.1, l.scale, l.panel[0], l.panel[1], l.panel[2], l.panel[3]);
    for item in &l.items {
        match item {
            Item::Rect { x, y, w, h, color } => out.push_str(&format!("R {x} {y} {w} {h} {}\n", color.hex())),
            Item::Text { x, y, color, text } => out.push_str(&format!("T {x} {y} {} {text:?}\n", color.hex())),
        }
    }
    out
}

/// One rectangle of the picture as the card takes it: where (pixels), which
/// part of the atlas, what colour.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Quad {
    pub rect: [f32; 4],
    pub uv: [f32; 4],
    pub color: [f32; 4],
}

/// The quads of a layout: a rectangle is one from the atlas's solid cell, a
/// text one for each character that is not a space.
pub(crate) fn quads(l: &Layout) -> Vec<Quad> {
    let s = l.scale;
    let mut out = Vec::new();
    for item in &l.items {
        match item {
            Item::Rect { x, y, w, h, color } => out.push(Quad {
                rect: [x * s, y * s, w * s, h * s].map(|v| v as f32),
                uv: font::solid_uv(),
                color: color.float(),
            }),
            Item::Text { x, y, color, text } => {
                for (i, c) in text.chars().enumerate() {
                    let b = font::fold(c);
                    if b == b' ' || out.len() >= paint::MAX_QUADS {
                        continue;
                    }
                    out.push(Quad {
                        rect: [(x + i as u32 * CELL.0) * s, y * s, CELL.0 * s, CELL.1 * s].map(|v| v as f32),
                        uv: font::glyph_uv(b),
                        color: color.float(),
                    });
                }
            }
        }
    }
    out.truncate(paint::MAX_QUADS);
    out
}

/// What the layout changed from the last draw: nothing, only the size, or
/// the swap chain's format (a new pipeline).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    First,
    Same,
    Size,
    Format,
}

pub(crate) fn change<F: PartialEq + Copy>(before: Option<(F, (u32, u32))>, now: (F, (u32, u32))) -> Change {
    match before {
        None => Change::First,
        Some((f, _)) if f != now.0 => Change::Format,
        Some((_, s)) if s != now.1 => Change::Size,
        _ => Change::Same,
    }
}

// ---------------------------------------------------------------------
// The cost, for the frame line.

pub(crate) static COST: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// Indices: CPU nanoseconds, frames drawn, GPU nanoseconds, GPU timings.
pub(crate) const CPU_NS: usize = 0;
pub(crate) const DRAWN: usize = 1;
pub(crate) const GPU_NS: usize = 2;
pub(crate) const GPU_N: usize = 3;
pub(crate) static REBUILDS: AtomicU64 = AtomicU64::new(0);

/// The frame line's part for this menu: only with the switch on and frames
/// drawn since the last line. GPU time is the card's own timestamps of our
/// list (read when a list is used again, so a few frames old).
pub(crate) fn line(frames: f64) -> Option<String> {
    if !asked() {
        return None;
    }
    let [cpu, drawn, gpu, gpu_n] = [CPU_NS, DRAWN, GPU_NS, GPU_N].map(|i| COST[i].swap(0, Ordering::Relaxed));
    if drawn == 0 {
        return None;
    }
    let per = |ns: u64, n: u64| if n == 0 { 0.0 } else { ns as f64 / n as f64 / 1e6 };
    Some(format!(
        "mod menu in the frame (VICTORY_MENU_FRAME=1): drawn in {drawn} of {frames:.0} frames, {:.3} ms CPU and {:.3} ms GPU a drawn frame (target: under 0.3 ms at 1080p), {} pipeline or atlas rebuilds so far",
        per(cpu, drawn),
        per(gpu, gpu_n),
        REBUILDS.load(Ordering::Relaxed),
    ))
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod warp;
