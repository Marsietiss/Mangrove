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
pub(crate) mod mark;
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
    /// The build number for the hints line (empty: none shown).
    pub build: String,
}

/// The build the menu names in its hints line: the commit this crate was
/// built from (empty without git).
pub(crate) fn build_label() -> String {
    env!("VICTORY_GPU_BUILD_COMMIT").to_owned()
}

/// The status line's frame rate, as the player sees it. With frame generation
/// running (`rates`: frames rendered and frames shown a second, as the
/// "DLSS per second" line has them) the frames shown come first, then the
/// frames rendered; without it, or with no number from it, the one number
/// the frame line has (`frame_fps`). `None` when there is neither.
pub(crate) fn fps_text(frame_fps: Option<f64>, rates: Option<(f64, f64)>) -> Option<String> {
    match (rates, frame_fps) {
        (Some((rendered, shown)), _) if rendered > 0.0 && shown > 0.0 => Some(format!("{shown:.0} fps shown / {rendered:.0} rendered")),
        (_, Some(fps)) => Some(format!("{fps:.0} fps")),
        _ => None,
    }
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

/// How much of the scene the panel hides: one named number (the user has
/// not answered whether 0.90 is right; it is the lowest that keeps the
/// secondary text readable over a white scene without plates behind it).
pub(crate) const PANEL_ALPHA: f32 = 0.90;
/// The strips (header, stats, status and hints) a little denser.
pub(crate) const STRIP_ALPHA: f32 = 0.94;

const fn alpha(a: f32) -> u8 {
    (a * 255.0 + 0.5) as u8
}

/// The launcher's dusk look (`apps/mangrove/src/look.rs`, `art.rs`), as the
/// spec has it (docs/menu-look/SPEC.md, section 4).
const BACKGROUND: Rgba = Rgba(0x14, 0x12, 0x1B, alpha(PANEL_ALPHA));
const STRIP: Rgba = Rgba(0x10, 0x0E, 0x16, alpha(STRIP_ALPHA));
const FIELD: Rgba = Rgba(0x1D, 0x1A, 0x26, 0xFF);
const EDGE: Rgba = Rgba(0x6E, 0x65, 0x80, 0xFF);
const RULE: Rgba = Rgba(0x2B, 0x27, 0x36, 0xFF);
const ACCENT: Rgba = Rgba(0xFF, 0x8B, 0x55, 0xFF);
/// Text on the accent.
const INK: Rgba = Rgba(0x2A, 0x10, 0x06, 0xFF);
const TEXT: Rgba = Rgba(0xEF, 0xEA, 0xF2, 0xFF);
const MUTED: Rgba = Rgba(0xB5, 0xAD, 0xC0, 0xFF);
/// The dusk strip's bands, from the launcher's sky ramp (`art.rs`).
const DUSK: [Rgba; 3] = [Rgba(0xFF, 0xB8, 0x5E, 0xFF), Rgba(0xFF, 0x85, 0x50, 0xFF), Rgba(0xF0, 0x60, 0x4F, 0xFF)];

/// A character cell, in pixels at scale 1: the atlas has the same cells.
pub(crate) const CELL: (u32, u32) = (8, 16);
/// The panel's distance from the screen's edges, its padding, the header, the
/// dusk strip under it, a line of stats and status, a row of the list, a gap.
const MARGIN: u32 = 24;
const PAD: u32 = 10;
const HEAD_H: u32 = 28;
const DUSK_H: u32 = 3;
const LINE: u32 = 18;
const ROW: u32 = 20;
const GAP: u32 = 6;
/// The mark's side, and the gap after it.
const MARK_SIDE: u32 = 16;
/// Characters in a line at most (the panel is 380 units wide: 760 px at
/// 1080p, where the scale is 2), and rows shown at most.
const COLUMNS: u32 = 45;
const ROWS: usize = 10;
const STATS: usize = 5;

/// The value of a row after its label (`Label  ·  value`).
const VALUE_AT: &str = "  \u{b7}  ";

/// The hints: two fixed lines (the gaps are kept as written; the build
/// number may sit at the right of the second).
const HELP_INTERACTIVE: [&str; 2] = ["Up Down  Move    Enter  Select    Bksp  Back", "F8  Close    F6  Keep shown"];
const HELP_PASSIVE: [&str; 2] = ["Passive: the game keeps every key.", "F8  Use the menu    F6  Hide"];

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
        // (A word is never split, a longer one is cut. The hints are not
        // wrapped: they are fixed lines.)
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

/// The label's characters kept at least (a shorter label is kept whole).
const LABEL_MIN: usize = 18;

/// A row as its label on the left and its value on the right, in `avail`
/// characters. The value gets at most half the room, and the label keeps at
/// least `LABEL_MIN` characters (or all of a shorter one): when a long value
/// does not fit beside that, the value is the part that is cut. A row that
/// ends in the arrow of a page (`Game  ›`) has the arrow as its value.
pub(crate) fn fit_row(row: &str, avail: usize) -> (String, Option<String>) {
    let (label, value) = match row.rsplit_once(VALUE_AT) {
        Some((label, value)) if !value.is_empty() => (label, value.to_owned()),
        _ => match row.strip_suffix('\u{203a}') {
            Some(label) => (label.trim_end(), "\u{203a}".to_owned()),
            None => return (cut(&short(row), avail), None),
        },
    };
    let label = short(label);
    let keep = label.chars().count().min(LABEL_MIN);
    // Half the room at most, less where the label would keep fewer than
    // `LABEL_MIN`, but not below `VALUE_FLOOR` (a narrow panel keeps short
    // values whole).
    let half = avail / 2;
    let most = half.min(avail.saturating_sub(keep + 2)).max(half.min(VALUE_FLOOR)).max(1);
    let value = cut(&value, most);
    let room = avail.saturating_sub(value.chars().count() + 2);
    (cut(&label, room.max(1)), Some(value))
}

/// A value of at most this many characters is kept whole in half the room.
const VALUE_FLOOR: usize = 8;

/// The words of a label that only cost room: `(testing only)` is `(testing)`.
fn short(label: &str) -> String {
    label.replace("(testing only)", "(testing)")
}

/// The page's name for the header, from the window's title (`MOD8  /  GAME`
/// is Game; the main page is Main).
pub(crate) fn page_name(title: &str) -> String {
    let title = short(title);
    let last = title.rsplit('/').next().unwrap_or(&title).trim();
    if last.eq_ignore_ascii_case("MOD8") || last.is_empty() {
        return "Main".into();
    }
    let mut chars = last.chars();
    let first = chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
    first + &chars.as_str().to_lowercase()
}

/// The mark as rectangles: `mark::GRID` squares a side, equal neighbours in a
/// row joined, at (`x`, `y`), each square `MARK_SIDE / GRID` units.
fn mark_items(x: u32, y: u32, out: &mut Vec<Item>) {
    let n = mark::GRID as u32;
    let unit = (MARK_SIDE / n).max(1);
    for (row, line) in mark::PIXELS.chunks(mark::GRID).enumerate() {
        let mut col = 0;
        while col < line.len() {
            let c = line[col];
            let mut end = col + 1;
            while end < line.len() && line[end] == c {
                end += 1;
            }
            if c >> 24 != 0 {
                let color = Rgba((c >> 24) as u8, (c >> 16) as u8, (c >> 8) as u8, c as u8);
                out.push(Item::Rect { x: x + col as u32 * unit, y: y + row as u32 * unit, w: (end - col) as u32 * unit, h: unit, color });
            }
            col = end;
        }
    }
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
    let mut help: Vec<String> = (if interactive { HELP_INTERACTIVE } else { HELP_PASSIVE }).iter().map(|l| cut(l, cols)).collect();
    // The build number: at the right of the hints' last line, or on a line of its own.
    let build = (!view.build.is_empty()).then(|| format!("build {}", view.build));
    let build_on_last = build.as_ref().is_some_and(|b| help.last().is_some_and(|l| l.chars().count() + 2 + b.chars().count() <= cols));
    if build.is_some() && !build_on_last {
        help.push(String::new());
    }
    let editor = view.editor.is_some();
    let count = view.rows.len();
    let shown = shown.min(count);
    let first = first_row(view.selected.min(count.saturating_sub(1)), count, shown);

    let w = 2 * PAD + cols as u32 * CELL.0;
    let mut h = HEAD_H + DUSK_H;
    if !stats.is_empty() {
        h += stats.len() as u32 * LINE + GAP;
    }
    let list_h = shown.max(1) as u32 * ROW;
    h += list_h;
    let foot_h = GAP + status.len() as u32 * LINE + u32::from(editor) * ROW + help.len() as u32 * LINE + GAP / 2;
    h += foot_h;

    let (x0, y0) = (MARGIN, MARGIN);
    let text_x = x0 + PAD;
    let mut items = Vec::new();
    // The header, with the mark, the one name and the page's.
    items.push(Item::Rect { x: x0, y: y0, w, h: HEAD_H, color: STRIP });
    mark_items(text_x, y0 + (HEAD_H - MARK_SIDE) / 2, &mut items);
    let ty = y0 + (HEAD_H - CELL.1) / 2;
    let name_x = text_x + MARK_SIDE + 6;
    items.push(Item::Text { x: name_x, y: ty, color: TEXT, text: "Mangrove".into() });
    let divider = name_x + 8 * CELL.0 + 6;
    items.push(Item::Rect { x: divider, y: y0 + (HEAD_H - 14) / 2, w: 1, h: 14, color: RULE });
    let page_x = divider + 7;
    let tag = if count > shown { format!("{}/{}", view.selected.min(count.saturating_sub(1)) + 1, count) } else { String::new() };
    let tag_w = if tag.is_empty() { 0 } else { (tag.chars().count() as u32 + 1) * CELL.0 };
    let page_cols = ((x0 + w - PAD).saturating_sub(tag_w).saturating_sub(page_x) / CELL.0) as usize;
    items.push(Item::Text { x: page_x, y: ty, color: MUTED, text: cut(&page_name(&view.title), page_cols) });
    if !tag.is_empty() {
        let x = x0 + w - PAD - tag.chars().count() as u32 * CELL.0;
        items.push(Item::Text { x, y: ty, color: MUTED, text: tag });
    }
    // The dusk strip: plain bands, no words.
    for (i, color) in DUSK.iter().enumerate() {
        items.push(Item::Rect { x: x0, y: y0 + HEAD_H + i as u32, w, h: 1, color: *color });
    }
    let mut y = y0 + HEAD_H + DUSK_H;
    if !stats.is_empty() {
        items.push(Item::Rect { x: x0, y, w, h: stats.len() as u32 * LINE + GAP, color: STRIP });
        for (i, line) in stats.into_iter().enumerate() {
            items.push(Item::Text { x: text_x, y: y + (LINE - CELL.1) / 2, color: if i == 0 { TEXT } else { MUTED }, text: line });
            y += LINE;
        }
        y += GAP;
    }
    items.push(Item::Rect { x: x0, y, w, h: list_h, color: BACKGROUND });
    let avail = cols - 2;
    for (n, row) in view.rows.iter().enumerate().skip(first).take(shown) {
        let ry = y + (n - first) as u32 * ROW;
        let on = interactive && n == view.selected;
        if on {
            items.push(Item::Rect { x: x0, y: ry, w, h: ROW, color: ACCENT });
        }
        let (label, value) = fit_row(row, avail);
        let (label_color, value_color) = if on { (INK, INK) } else { (TEXT, MUTED) };
        items.push(Item::Text { x: text_x + 8, y: ry + (ROW - CELL.1) / 2, color: label_color, text: label });
        if let Some(value) = value {
            let x = text_x + (cols as u32 - 1 - value.chars().count() as u32) * CELL.0;
            items.push(Item::Text { x, y: ry + (ROW - CELL.1) / 2, color: value_color, text: value });
        }
    }
    y += list_h;
    // The status, the number editor and the hints.
    items.push(Item::Rect { x: x0, y, w, h: foot_h, color: STRIP });
    y += GAP;
    for line in status {
        items.push(Item::Text { x: text_x, y: y + (LINE - CELL.1) / 2, color: MUTED, text: line });
        y += LINE;
    }
    if let Some(edit) = &view.editor {
        items.push(Item::Rect { x: text_x, y, w: w - 2 * PAD, h: ROW, color: FIELD });
        items.push(Item::Text { x: text_x + 8, y: y + (ROW - CELL.1) / 2, color: TEXT, text: cut(&format!("> {edit}_"), cols - 2) });
        y += ROW;
    }
    let lines = help.len();
    for (i, line) in help.into_iter().enumerate() {
        if !line.is_empty() {
            items.push(Item::Text { x: text_x, y: y + (LINE - CELL.1) / 2, color: MUTED, text: line });
        }
        if i + 1 == lines {
            if let Some(build) = &build {
                let x = text_x + (cols as u32 - build.chars().count() as u32) * CELL.0;
                items.push(Item::Text { x, y: y + (LINE - CELL.1) / 2, color: MUTED, text: build.clone() });
            }
        }
        y += LINE;
    }
    debug_assert_eq!(y + GAP / 2, y0 + h);
    // The edge, a line all round.
    for (x, y, w, h) in [(x0, y0, w, 1), (x0, y0 + h - 1, w, 1), (x0, y0, 1, h), (x0 + w - 1, y0, 1, h)] {
        items.push(Item::Rect { x, y, w, h, color: EDGE });
    }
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
#[cfg(test)]
mod pngout;
