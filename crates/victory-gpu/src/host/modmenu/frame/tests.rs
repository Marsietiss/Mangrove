use super::*;

fn page(rows: usize, long: bool) -> View {
    View {
        title: "VICTORY  /  MOD8".into(),
        stats: (0..6).map(|i| format!("stats line {i} {}", "x".repeat(if long { 90 } else { 10 }))).collect(),
        rows: (0..rows).map(|i| format!("Row {i}  \u{b7}  {}", "word ".repeat(if long { 30 } else { 1 }))).collect(),
        selected: rows / 2,
        status: if long { "A long status line that has to wrap onto a second line and then some more words past that".into() } else { "ok".into() },
        editor: Some("0.5".into()),
    }
}

/// Where a layout's rectangles and characters end up, in pixels.
fn extent(l: &Layout) -> (u32, u32) {
    let (mut right, mut bottom) = (0, 0);
    for q in quads(l) {
        right = right.max((q.rect[0] + q.rect[2]) as u32);
        bottom = bottom.max((q.rect[1] + q.rect[3]) as u32);
    }
    (right, bottom)
}

#[test]
fn the_switch_reads_0_and_1() {
    assert!(!parse(None));
    assert!(!parse(Some("0")));
    assert!(!parse(Some("2")));
    assert!(!parse(Some("")));
    assert!(parse(Some("1")));
    assert!(parse(Some(" 1 ")));
}

#[test]
fn the_switch_is_off_here_and_nothing_is_drawn() {
    // This process has no VICTORY_MENU_FRAME: nothing shows, the presenter's
    // check is false, and a drawer holds no card object.
    assert!(!asked() && !active() && !shown());
    assert_eq!(drawer::Drawer::new().resources(), 0);
    assert!(line(60.0).is_none());
}

#[test]
fn the_panel_stays_inside_the_screen_at_any_size() {
    let sizes = [(1280, 720), (3840, 2160), (1920, 1080), (2560, 1440), (800, 600), (640, 360), (1024, 768), (3440, 1440), (320, 200)];
    for size in sizes {
        for (rows, long) in [(1, false), (8, false), (40, true), (0, false)] {
            for interactive in [true, false] {
                let view = page(rows, long);
                let l = layout(&view, interactive, size);
                let (right, bottom) = extent(&l);
                // The smallest sizes cannot hold even one row and the help text.
                if size.1 >= 360 {
                    assert!(right <= size.0 && bottom <= size.1, "{size:?} rows {rows}: {right}x{bottom} scale {}", l.scale);
                }
                assert!(l.panel[0] * l.scale + l.panel[2] * l.scale <= size.0 || size.0 < 700, "{size:?}");
                assert!(quads(&l).len() <= paint::MAX_QUADS);
            }
        }
    }
}

#[test]
fn the_scale_is_an_integer_that_follows_the_height() {
    let view = page(8, false);
    let mut last = 0;
    for height in [360, 540, 720, 1080, 1440, 2160, 4320] {
        let l = layout(&view, true, (height * 16 / 9, height));
        assert!(l.scale >= last, "height {height}");
        assert!(l.scale >= 1 && l.scale <= (height / 540).max(1));
        // Whole pixels: every quad's numbers are integers.
        for q in quads(&l) {
            assert!(q.rect.iter().all(|v| v.fract() == 0.0));
        }
        last = l.scale;
    }
    assert_eq!(layout(&view, true, (1280, 720)).scale, 1);
    assert!(layout(&view, true, (3840, 2160)).scale >= 3);
}

#[test]
fn a_new_size_makes_a_new_layout_and_a_new_format_a_new_pipeline() {
    assert_eq!(change::<u32>(None, (1, (1920, 1080))), Change::First);
    assert_eq!(change(Some((1u32, (1920, 1080))), (1, (1920, 1080))), Change::Same);
    assert_eq!(change(Some((1u32, (1920, 1080))), (1, (1280, 720))), Change::Size);
    assert_eq!(change(Some((1u32, (1920, 1080))), (2, (1920, 1080))), Change::Format);
    assert_eq!(change(Some((1u32, (1920, 1080))), (2, (1280, 720))), Change::Format);
    let view = page(8, false);
    assert_ne!(layout(&view, true, (1280, 720)), layout(&view, true, (3840, 2160)));
}

#[test]
fn the_picture_changes_with_the_selection_and_the_mode() {
    let mut view = page(8, false);
    let a = layout(&view, true, (1280, 720));
    view.selected += 1;
    let b = layout(&view, true, (1280, 720));
    assert_ne!(a, b);
    // The selection bar only with the menu interactive; passive has fewer items and other help.
    assert_ne!(layout(&view, false, (1280, 720)), b);
    let bars = |l: &Layout| l.items.iter().filter(|i| matches!(i, Item::Rect { color, .. } if *color == ACCENT)).count();
    assert_eq!(bars(&a), 2);
    assert_eq!(bars(&layout(&view, false, (1280, 720))), 1);
}

#[test]
fn quads_use_the_atlas_cells_of_their_characters() {
    let view = View { title: "Ab".into(), rows: vec!["x".into()], ..Default::default() };
    let l = layout(&view, true, (1280, 720));
    let q = quads(&l);
    // The glyph of 'A' (code 65: cell 33 = column 1, row 2) is in the list, spaces are not.
    assert!(q.iter().any(|q| q.uv == font::glyph_uv(b'A')));
    assert!(q.iter().all(|q| q.uv.iter().all(|u| (0.0..=1.0).contains(u))));
    assert_eq!(font::glyph_uv(b'A'), [1.0 / 16.0, 2.0 / 16.0, 2.0 / 16.0, 3.0 / 16.0]);
    assert_eq!(font::solid_uv(), [0.0, 15.0 / 16.0, 1.0 / 16.0, 1.0]);
}

#[test]
fn characters_fold_into_latin_1() {
    assert_eq!(font::fold('a'), b'a');
    assert_eq!(font::fold('\u{b7}'), 0xb7);
    assert_eq!(font::fold('\u{d7}'), 0xd7);
    assert_eq!(font::fold('\u{203a}'), b'>');
    assert_eq!(font::fold('\u{2191}'), b'^');
    assert_eq!(font::fold('\u{4e2d}'), b'?');
    assert_eq!(font::fold('\u{7f}'), b'?');
}

#[test]
fn texts_are_cut_and_wrapped() {
    assert_eq!(cut("abcdef", 10), "abcdef");
    assert_eq!(cut("abcdef", 5), "abc..");
    assert_eq!(wrap("one two three", 7, 3), vec!["one two", "three"]);
    assert_eq!(wrap("one two three", 7, 1).len(), 1);
    assert!(wrap("", 7, 2).is_empty());
    assert_eq!(first_row(0, 30, 16), 0);
    assert_eq!(first_row(29, 30, 16), 14);
    assert_eq!(first_row(10, 30, 16), 2);
}

#[test]
fn a_same_view_is_not_a_new_generation() {
    // (Mode first: the hidden mode makes no draw either way.)
    set_mode(Mode::Hidden);
    let view = page(3, false);
    publish(view.clone());
    let (a, _) = current().unwrap();
    publish(view.clone());
    assert_eq!(current().unwrap().0, a);
    let mut other = view;
    other.selected = 2;
    publish(other);
    assert!(current().unwrap().0 > a);
}
