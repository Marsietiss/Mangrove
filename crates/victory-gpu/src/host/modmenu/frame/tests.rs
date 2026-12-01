use super::*;

fn page(rows: usize, long: bool) -> View {
    View {
        title: "VICTORY  /  MOD8".into(),
        stats: (0..6).map(|i| format!("stats line {i} {}", "x".repeat(if long { 90 } else { 10 }))).collect(),
        rows: (0..rows).map(|i| format!("Row {i}  \u{b7}  {}", "word ".repeat(if long { 30 } else { 1 }))).collect(),
        selected: rows / 2,
        status: if long { "A long status line that has to wrap onto a second line and then some more words past that".into() } else { "ok".into() },
        editor: Some("0.5".into()),
        build: "0a6ff4275".into(),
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
    assert_eq!(bars(&a), 1);
    assert_eq!(bars(&layout(&view, false, (1280, 720))), 0);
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

// ---------------------------------------------------------------------
// The look (stage 3b).

/// The four sizes the look is checked at.
const SIZES: [(u32, u32); 4] = [(1280, 720), (1920, 1080), (2560, 1440), (3440, 1440)];

fn texts(l: &Layout) -> Vec<(&str, u32, u32)> {
    l.items.iter().filter_map(|i| if let Item::Text { text, x, y, .. } = i { Some((text.as_str(), *x, *y)) } else { None }).collect()
}

fn rows_of_the_menu() -> Vec<String> {
    [
        "Game  \u{203a}",
        "Frame cap  \u{b7}  As launched (locked)",
        "Frame generation  \u{b7}  not ready (the swap chain is not Streamline's)",
        "A label of a row that is much too long for the width of the panel  \u{b7}  30 FPS",
        "Add whole-dollar amount from clipboard",
        "Time of day  \u{b7}  21:30",
    ]
    .map(str::to_owned)
    .to_vec()
}

#[test]
fn the_panel_is_760_px_wide_at_1080p_and_fits_at_all_four_sizes() {
    let mut view = page(40, false);
    view.build = "0a6ff4275".into();
    let mut widths = Vec::new();
    for size in SIZES {
        let l = layout(&view, true, size);
        let (right, bottom) = extent(&l);
        assert!(right <= size.0 && bottom <= size.1, "{size:?}: {right}x{bottom}");
        // Every character and rectangle is inside the panel.
        let [px, py, pw, ph] = l.panel;
        for q in quads(&l) {
            assert!(q.rect[0] >= (px * l.scale) as f32 && q.rect[0] + q.rect[2] <= ((px + pw) * l.scale) as f32, "{size:?}");
            assert!(q.rect[1] >= (py * l.scale) as f32 && q.rect[1] + q.rect[3] <= ((py + ph) * l.scale) as f32, "{size:?}");
        }
        widths.push((size, pw * l.scale, l.scale));
    }
    // 760 px at 1080p (it was 880 in the draft and 936 in stage 3a).
    assert_eq!(widths[1].1, 760, "{widths:?}");
    // At 720p the panel is 380 (scale 1); a wide screen does not make it wider.
    assert_eq!(widths[0].1, 380);
    assert_eq!(widths[3].1, widths[2].1);
}

/// The words that must not be drawn anywhere (the old title, badge and the game's names).
fn banned_words(l: &Layout) -> Vec<&'static str> {
    let joined = texts(l).into_iter().map(|t| t.0).collect::<Vec<_>>().join("\n");
    ["Mod menu", "MENU", "MOD8", "VICTORY", "Victory", "Mod8"].into_iter().filter(|b| joined.contains(b)).collect()
}

#[test]
fn the_only_name_is_mangrove_and_the_page_is_beside_it() {
    for page_title in ["VICTORY  /  MOD8", "MOD8  /  GAME", "MOD8  /  PERFORMANCE", "TELEPORT  /  SAVED SPOTS", "Advanced (testing only)"] {
        let mut view = page(5, false);
        view.title = page_title.into();
        view.rows = vec!["Game  \u{203a}".into()];
        view.build = "0a6ff4275".into();
        for interactive in [true, false] {
            let l = layout(&view, interactive, (1920, 1080));
            let all: Vec<&str> = texts(&l).into_iter().map(|t| t.0).collect();
            let joined = all.join("\n");
            assert_eq!(all.iter().filter(|t| **t == "Mangrove").count(), 1, "{page_title}");
            assert_eq!(banned_words(&l), Vec::<&str>::new(), "on {page_title}: {joined}");
            // The page's name is on the header's line, to the right of the name.
            let name = texts(&l).into_iter().find(|t| t.0 == "Mangrove").unwrap();
            let pagename = page_name(page_title);
            let page = texts(&l).into_iter().find(|t| t.0 == pagename).unwrap_or_else(|| panic!("{pagename:?} not drawn: {all:?}"));
            assert_eq!(page.2, name.2);
            assert!(page.1 > name.1 + 8 * CELL.0);
        }
    }
    assert_eq!(page_name("MOD8  /  GAME"), "Game");
    assert_eq!(page_name("TELEPORT  /  SAVED SPOTS"), "Saved spots");
    assert_eq!(page_name("VICTORY  /  MOD8"), "Main");
    // The controls that must fail: the check finds the old header and badge when they are drawn.
    let mut old = layout(&View { title: "x".into(), rows: vec!["x".into()], ..Default::default() }, true, (1920, 1080));
    assert!(banned_words(&old).is_empty());
    old.items.push(Item::Text { x: 0, y: 0, color: TEXT, text: "Mod menu".into() });
    old.items.push(Item::Text { x: 0, y: 0, color: TEXT, text: "MENU".into() });
    assert_eq!(banned_words(&old), vec!["Mod menu", "MENU"]);
    // And the window's own title, fed through the layout as it is, never reaches the picture.
    let l = layout(&View { title: "VICTORY  /  MOD8".into(), rows: vec!["x".into()], ..Default::default() }, true, (1920, 1080));
    assert!(banned_words(&l).is_empty());
}

#[test]
fn the_build_number_is_in_the_hints_line_and_only_there() {
    let mut view = page(3, false);
    view.build = "abc123def".into();
    for size in SIZES {
        for interactive in [true, false] {
            let l = layout(&view, interactive, size);
            let hits: Vec<_> = texts(&l).into_iter().filter(|t| t.0.contains("abc123def")).collect();
            assert_eq!(hits.len(), 1, "{size:?}");
            assert_eq!(hits[0].0, "build abc123def");
            // It is on the lowest line of the panel's text: the hints' last.
            let lowest = texts(&l).into_iter().map(|t| t.2).max().unwrap();
            assert_eq!(hits[0].2, lowest, "{size:?}");
            // Right-aligned inside the panel.
            let [px, _, pw, _] = l.panel;
            assert_eq!(hits[0].1 + 15 * CELL.0, px + pw - PAD);
        }
    }
    view.build.clear();
    assert!(!texts(&layout(&view, true, (1920, 1080))).iter().any(|t| t.0.starts_with("build")));
}

#[test]
fn no_row_loses_its_value_at_any_width() {
    for size in [(1280, 720), (1920, 1080), (640, 360), (1024, 768)] {
        let mut view = View { rows: rows_of_the_menu(), ..Default::default() };
        view.selected = 3;
        for interactive in [true, false] {
            let l = layout(&view, interactive, size);
            let drawn: Vec<&str> = texts(&l).into_iter().map(|t| t.0).collect();
            for (want, label_start) in [("\u{203a}", "Game"), ("As launched (locked)", "Frame cap"), ("30 FPS", "A label"), ("21:30", "Time of day")] {
                assert!(drawn.contains(&want), "{want:?} lost at {size:?}: {drawn:?}");
                assert!(drawn.iter().any(|t| t.starts_with(label_start)), "{label_start}");
            }
        }
    }
    // The label gives way, the value stays; the pieces fit the room.
    for avail in [43, 30, 20] {
        for row in rows_of_the_menu() {
            let (label, value) = fit_row(&row, avail);
            let used = label.chars().count() + value.as_ref().map_or(0, |v| v.chars().count() + 2);
            assert!(used <= avail.max(4), "{row:?} in {avail}: {label:?} {value:?}");
            if let Some((_, v)) = row.rsplit_once(VALUE_AT) {
                if v.chars().count() <= (avail / 2).min(VALUE_FLOOR) {
                    assert_eq!(value.as_deref(), Some(v), "{row:?} in {avail}");
                }
            }
        }
    }
    // The control that must fail: the plain cut of the whole row loses the value.
    assert!(!cut(&rows_of_the_menu()[3], 41).ends_with("30 FPS"));
    assert_eq!(fit_row(&rows_of_the_menu()[3], 41).1.as_deref(), Some("30 FPS"));
}

#[test]
fn the_status_line_gives_shown_then_rendered_with_frame_generation() {
    // On: both counters, shown first.
    assert_eq!(fps_text(Some(59.4), Some((59.2, 118.4))).as_deref(), Some("118 fps shown / 59 rendered"));
    // Off: one number.
    assert_eq!(fps_text(Some(59.6), None).as_deref(), Some("60 fps"));
    // On, but the counter is missing or says nothing: the one number, no claim.
    assert_eq!(fps_text(Some(30.0), Some((0.0, 0.0))).as_deref(), Some("30 fps"));
    // Neither: no text.
    assert_eq!(fps_text(None, None), None);
    // The counters alone still say it.
    assert_eq!(fps_text(None, Some((40.0, 80.0))).as_deref(), Some("80 fps shown / 40 rendered"));
    // It is the stats' first line, in the text colour.
    let view = View { stats: vec!["118 fps shown / 59 rendered".into(), "VRAM 1 / 2 MB".into()], rows: vec!["x".into()], ..Default::default() };
    let l = layout(&view, true, (1920, 1080));
    assert!(l.items.iter().any(|i| matches!(i, Item::Text { text, color, .. } if text == "118 fps shown / 59 rendered" && *color == TEXT)));
}

#[test]
fn the_panel_is_semi_transparent_at_one_named_alpha() {
    assert_eq!(PANEL_ALPHA, 0.90);
    let l = layout(&page(8, false), true, (1920, 1080));
    let bg = l.items.iter().filter(|i| matches!(i, Item::Rect { color, .. } if *color == BACKGROUND)).count();
    assert_eq!(bg, 1);
    assert_eq!(BACKGROUND.3, 230);
    assert!(STRIP.3 > BACKGROUND.3 && STRIP.3 < 255);
    // Text and the selected row are opaque; the panel and strips are not.
    for i in &l.items {
        match i {
            Item::Text { color, .. } => assert_eq!(color.3, 255),
            Item::Rect { color, .. } if *color == ACCENT => assert_eq!(color.3, 255),
            _ => {}
        }
    }
}

#[test]
fn the_dusk_strip_and_mark_are_plain_art() {
    let l = layout(&page(3, false), true, (1920, 1080));
    // Three bands under the header, no text in them.
    let bands = l.items.iter().filter(|i| matches!(i, Item::Rect { color, .. } if DUSK.contains(color))).count();
    assert_eq!(bands, 3);
    let y = l.panel[1] + HEAD_H;
    assert!(l.items.iter().all(|i| !matches!(i, Item::Text { y: ty, .. } if (y..y + DUSK_H).contains(ty))));
    // The mark has pixels, inside its square at the header's left, and not many quads.
    let (x0, y0) = (l.panel[0] + PAD, l.panel[1] + (HEAD_H - MARK_SIDE) / 2);
    let mark_rects = l
        .items
        .iter()
        .filter(|i| matches!(i, Item::Rect { x, y, w, h, .. } if *x >= x0 && x + w <= x0 + MARK_SIDE && *y >= y0 && y + h <= y0 + MARK_SIDE && *h == 1))
        .count();
    assert!(mark_rects > 20 && mark_rects < 200, "{mark_rects}");
}

#[test]
fn off_is_the_old_path() {
    // Without the switch: nothing is shown, nothing is made, no line is added.
    assert!(!asked() && !active() && !shown());
    assert_eq!(drawer::Drawer::new().resources(), 0);
    assert!(line(60.0).is_none());
}

// ---------------------------------------------------------------------
// Review 3 fixes.

#[test]
fn a_resize_or_scale_change_makes_a_new_slot_generation() {
    let view = page(6, false);
    let mut cache = drawer::MadeCache::new();
    let a = cache.slot_generation(5, &view, true, (1280, 720));
    // The same view, mode and size: the slots keep their quads.
    assert_eq!(cache.slot_generation(5, &view, true, (1280, 720)), a);
    assert_eq!(cache.rebuilds(), 1);
    // The same view (same generation), a new size: new quads, so a new slot generation.
    // (The old code keyed slots by the view's generation, 5 both times: the slots kept the old panel.)
    let b = cache.slot_generation(5, &view, true, (1920, 1080));
    assert_ne!(b, a);
    // A change of scale alone (4K is scale 4, 1080p scale 2) is a size change too.
    let c = cache.slot_generation(5, &view, true, (3840, 2160));
    assert!(c > b);
    // The mode, and a new view generation, too.
    let d = cache.slot_generation(5, &view, false, (3840, 2160));
    assert!(d > c);
    let e = cache.slot_generation(6, &view, false, (3840, 2160));
    assert!(e > d);
    // Going back to an earlier size is still new (never a number used before).
    let f = cache.slot_generation(6, &view, false, (1280, 720));
    assert!(f > e);
    // The numbers start above 0, the "no quads" mark of an empty slot.
    assert!(a >= 1);
}

#[test]
fn a_retired_atlas_goes_on_its_fence_not_after_a_count_of_records() {
    // Retired while submission 40 was the newest in the air.
    let mut retired = vec![(40u64, "old atlas")];
    // Many records later but 40 not finished (a slow card): it stays.
    for _ in 0..1000 {
        paint::prune_retired(&mut retired, 39);
    }
    assert_eq!(retired.len(), 1, "the old rule dropped it after 256 records");
    paint::prune_retired(&mut retired, 40);
    assert!(retired.is_empty());
    // Nothing in the air when it was retired: it may go at once.
    let mut none = vec![(0u64, "x")];
    paint::prune_retired(&mut none, 0);
    assert!(none.is_empty());
}

#[test]
fn the_hints_are_two_fixed_lines_with_their_gaps() {
    for interactive in [true, false] {
        let mut view = page(3, false);
        view.build = "165daaf70".into();
        let l = layout(&view, interactive, (1920, 1080));
        let all: Vec<&str> = texts(&l).into_iter().map(|t| t.0).collect();
        let want: [&str; 2] = if interactive { HELP_INTERACTIVE } else { HELP_PASSIVE };
        for line in want {
            assert!(all.contains(&line), "{line:?} missing: {all:?}");
        }
        // The gaps of two and four spaces are kept.
        assert!(want.iter().any(|l| l.contains("    ")) && want.iter().all(|l| l.chars().count() <= COLUMNS as usize));
        // Wrapping them as words would lose the gaps: the control that must fail.
        for line in want.iter().filter(|l| l.contains("  ")) {
            assert_ne!(wrap(line, 45, 2).join(" "), *line);
        }
    }
}

#[test]
fn a_value_gets_half_the_room_and_the_label_keeps_eighteen() {
    let avail = 43;
    let (label, value) = fit_row("Frame generation  \u{b7}  not ready (the swap chain is not Streamline's)", avail);
    let value = value.unwrap();
    assert!(value.chars().count() <= avail / 2, "{value:?}");
    assert_eq!(label, "Frame generation", "{label:?}");
    let (label, value) = fit_row("Texture streaming budget (testing only)  \u{b7}  Auto", avail);
    assert_eq!((label.as_str(), value.as_deref()), ("Texture streaming budget (testing)", Some("Auto")), "the suffix is shortened");
    assert_eq!(page_name("Advanced (testing only)"), "Advanced (testing)");
    // A long label and a long value: the label keeps 18 characters at least.
    let (label, value) = fit_row("Texture streaming budget (testing only)  \u{b7}  a value that is long and long", avail);
    assert!(label.chars().count() >= 18 && value.unwrap().chars().count() <= avail / 2);
    // The control that must fail: the old two-thirds rule left this label with 15 characters.
    let old_value = 43 * 2 / 3;
    assert!(43 - (old_value + 2) < 18 + 0 || old_value > avail / 2);
}

/// `VICTORY_BUILD_LABEL` at build time replaces the commit / branch the build
/// names itself with (the build scripts' own function, included here).
#[test]
fn the_build_label_replaces_what_git_says_only_when_set() {
    mod script {
        include!("../../../../build_label.rs");
    }
    use script::pick_label;
    assert_eq!(pick_label(None, "max/modmenu-3b"), "max/modmenu-3b", "unset: as today");
    assert_eq!(pick_label(Some(""), "165daaf70"), "165daaf70", "empty counts as unset");
    assert_eq!(pick_label(Some("  "), "165daaf70"), "165daaf70");
    // The control that must fail: set, the git name must not be in the result.
    let set = pick_label(Some("0.4.5"), "max/modmenu-3b");
    assert_eq!(set, "0.4.5");
    assert!(!set.contains("modmenu"));
    // The menu's string is the build script's value, whatever it was.
    assert_eq!(build_label(), env!("VICTORY_GPU_BUILD_COMMIT"));
}
