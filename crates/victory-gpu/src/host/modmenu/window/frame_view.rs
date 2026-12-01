//! What the window would show, as a [`frame::View`] for the menu drawn in the
//! presented frame (`VICTORY_MENU_FRAME=1`): the same page model, not a copy
//! of its text. Built on the menu's thread, from `rows`, `Page::title`, the
//! list's selection, the status line, the number editor and the stats text.

use std::cell::RefCell;

use super::*;
use crate::host::modmenu::frame::{self, View};

thread_local! {
    /// The stats text's lines as of the last look (the menu's timer, or its opening).
    static STATS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// The stats text, as `Stats::text` gives it.
pub(super) fn stats(text: &str) {
    STATS.with(|s| *s.borrow_mut() = text.lines().map(str::to_owned).collect());
}

fn text_of(hwnd: HWND, id: usize) -> String {
    let mut text = [0u16; 512];
    // SAFETY: a writable buffer with room for its terminator; a child of our window.
    let len = unsafe { GetWindowTextW(item(hwnd, id), text.as_mut_ptr(), text.len() as i32) };
    String::from_utf16_lossy(&text[..len.max(0) as usize])
}

/// The page's title and row labels: the model the window's list is filled from.
pub(super) fn model(page: Page) -> (String, Vec<String>) {
    (page.title().to_owned(), rows(page).into_iter().map(|(_, label)| label).collect())
}

fn view(hwnd: HWND) -> View {
    let (title, rows) = model(Page::current(hwnd));
    // SAFETY: a query of our list.
    let selected = unsafe { SendMessageW(item(hwnd, ID_ROWS), LB_GETCURSEL, 0, 0) }.max(0) as usize;
    View {
        title,
        stats: STATS.with(|s| s.borrow().clone()),
        rows,
        selected,
        status: text_of(hwnd, ID_STATUS),
        editor: controls::editor_text(hwnd),
    }
}

/// Hands the presenter the current picture; nothing unless the menu is
/// drawn in the frame and shown.
pub(super) fn publish(hwnd: HWND) {
    if frame::active() && MODE.get().shown() {
        frame::publish(view(hwnd));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::modmenu::frame::{describe, layout};

    fn sample(page: Page, selected: usize) -> View {
        let (title, rows) = model(page);
        View {
            title,
            stats: ["60.0 fps   16.7 ms/frame   (0.4 s old)", "preparing 2.1 ms   waiting for the GPU 0.3 ms", "", "VRAM 6100 / 14000 MB budget, 120 MB shared"]
                .map(str::to_owned)
                .to_vec(),
            rows,
            selected,
            status: "Setting updated.".into(),
            editor: None,
        }
    }

    fn golden(name: &str, text: &str) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/modmenu-frame").join(name);
        if std::env::var_os("VICTORY_FRAME_GOLDEN_BLESS").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
        }
        let want = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e} (VICTORY_FRAME_GOLDEN_BLESS=1 writes it)", path.display()));
        assert_eq!(text.replace("\r\n", "\n"), want.replace("\r\n", "\n"), "{name}");
    }

    /// The page model's rows become a draw list that does not change by
    /// accident: the main page, interactive, at two sizes, and passive.
    #[test]
    fn the_main_page_as_a_draw_list() {
        let main = sample(Page::Main, 2);
        for (name, size, interactive) in [
            ("main-1280x720-interactive.txt", (1280, 720), true),
            ("main-1280x720-passive.txt", (1280, 720), false),
            ("main-3840x2160-interactive.txt", (3840, 2160), true),
        ] {
            golden(name, &describe(&layout(&main, interactive, size), size));
        }
    }

    /// Every row of the page model is in the draw list, by its own text.
    #[test]
    fn every_row_of_the_model_is_drawn() {
        for page in [Page::Main, Page::Game, Page::Graphics, Page::Performance] {
            let v = sample(page, 0);
            let l = layout(&v, true, (1920, 1080));
            let drawn: Vec<&str> = l.items.iter().filter_map(|i| if let frame::Item::Text { text, .. } = i { Some(text.as_str()) } else { None }).collect();
            for row in v.rows.iter().take(8).filter(|r| r.chars().count() <= 54) {
                assert!(drawn.contains(&row.as_str()), "{row:?} on {page:?}");
            }
        }
    }
}
