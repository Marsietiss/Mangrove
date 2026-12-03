use mangrove::choices::{Choices, Console, Memory};
use mangrove::presets::{self, Source};
use mangrove::store;
use mangrove::upscale::{Availability, Preference, Route};

const READY: Availability = Availability {
    nvidia_sr: true,
    dxc_pair: true,
};

#[test]
fn old_settings_preserve_series_s_but_do_not_opt_series_x_in() {
    let mut saved = store::from_text("console=x\r\nfg=1\r\n");
    assert!(saved.dlss_sr.enabled(Console::S));
    assert!(!saved.dlss_sr.enabled(Console::X));
    assert!(!saved.series_x_fg, "the old Series S FG choice does not opt Series X in");
    saved.dlss_sr.set(Console::S, false);
    saved.dlss_sr.set(Console::X, true);
    let reloaded = store::from_text(&store::to_text(&saved));
    assert!(!reloaded.dlss_sr.enabled(Console::S));
    assert!(reloaded.dlss_sr.enabled(Console::X));
    assert!(
        reloaded.choices.fg,
        "SR preferences do not edit the saved FG choice"
    );
}

#[test]
fn series_x_choice_overrides_conflicting_preset_values_but_not_other_settings() {
    let preset = presets::parse(
        "settings",
        "settings",
        concat!(
            "VICTORY_DLSS=0\nVICTORY_FRAMEGEN=1\nVICTORY_LATE_WAIT_LISTS=256\n",
            "VICTORY_UNIFIED_BACK=1\nVICTORY_SERIES_X_DLSS_ROUTE=experimental\n",
            "VICTORY_THIN=0\nVICTORY_FPS=30\n"
        ),
    );
    let mut merged = presets::merge(
        &[Source {
            label: "Preset".into(),
            settings: preset.settings,
        }],
        Console::X,
    );
    Route::SeriesX.apply(Console::X, &mut merged);
    let output = merged.file_text(&[], &[]);
    for required in [
        "VICTORY_DLSS=1",
        "VICTORY_DLSS_MODE=quality",
        "VICTORY_NATIVE_SR_STRICT=1",
        "VICTORY_THIN=1",
        "VICTORY_FRAMEGEN=0",
        "VICTORY_LATE_WAIT_LISTS=32",
        "VICTORY_SAFE_COPY=1",
        "VICTORY_READ_BACK=1",
        "VICTORY_UNIFIED_BACK=0",
        "VICTORY_SERIES_X_DLSS_ROUTE=",
        "VICTORY_FPS=30",
    ] {
        assert!(
            output.split("\r\n").any(|line| line == required),
            "{required}\n{output}"
        );
    }
    assert_eq!(
        merged
            .lines()
            .iter()
            .filter(|(key, _)| *key == "VICTORY_FRAMEGEN")
            .count(),
        1
    );
}

#[test]
fn unavailable_series_x_routes_never_emit_a_strict_request() {
    let mut pref = Preference::default();
    assert_eq!(
        pref.route(Console::S, Memory::Normal, false, READY),
        Route::SeriesS
    );
    assert_eq!(
        pref.route(Console::X, Memory::Normal, false, READY),
        Route::Native
    );
    pref.set(Console::X, true);
    assert_eq!(
        pref.route(Console::X, Memory::Normal, false, READY),
        Route::SeriesX
    );
    for (memory, rt, available) in [
        (
            Memory::Normal,
            false,
            Availability {
                nvidia_sr: true,
                dxc_pair: false,
            },
        ),
        (
            Memory::Normal,
            false,
            Availability {
                nvidia_sr: false,
                dxc_pair: true,
            },
        ),
        (Memory::Card8, false, READY),
        (Memory::Normal, true, READY),
    ] {
        let route = pref.route(Console::X, memory, rt, available);
        let mut merged = presets::Merged::default();
        route.apply(Console::X, &mut merged);
        assert!(merged.lines().contains(&("VICTORY_NATIVE_SR_STRICT", "0")));
        assert!(merged.lines().contains(&("VICTORY_DLSS", "0")));
        assert!(merged.lines().contains(&("VICTORY_FRAMEGEN", "0")));
    }
}

#[test]
fn series_s_has_no_new_strict_profile_and_can_turn_sr_off() {
    let mut pref = Preference::default();
    for enabled in [true, false] {
        pref.set(Console::S, enabled);
        let mut merged = presets::Merged::default();
        pref.route(Console::S, Memory::Normal, false, READY)
            .apply(Console::S, &mut merged);
        assert_eq!(
            merged.lines(),
            [
                ("VICTORY_DLSS", if enabled { "1" } else { "0" }),
                ("VICTORY_NATIVE_SR_STRICT", "0")
            ],
        );
    }
}

#[test]
fn launcher_does_not_request_diagnostic_captures_for_series_x_sr() {
    let mut merged = presets::Merged::default();
    Route::SeriesX.apply(Console::X, &mut merged);
    for director_probe in [
        "VICTORY_SR_ADMISSION_TIMING",
        "VICTORY_NATIVE_TAA_TRACE",
        "VICTORY_NATIVE_MOTION_OBSERVER",
        "VICTORY_NATIVE_MOTION_SAMPLE_RECT",
        "VICTORY_NATIVE_SELECTED_READBACK",
        "VICTORY_NATIVE_SELECTED_TAP",
        "VICTORY_NATIVE_TAA_PHOTOMETRY",
        "VICTORY_SR_CACHE_KEYS",
    ] {
        assert!(!merged.lines().iter().any(|(name, _)| *name == director_probe), "{director_probe}");
    }
}

#[test]
fn series_x_fg_selects_safe_copyback_independently_of_sr() {
    let saved = Choices {
        console: Console::X,
        fg: true,
        fastcopy: true,
        ..Choices::default()
    };
    assert_eq!(
        Route::SeriesX.launch_choices(saved).words(),
        ["x", "-", "-", "-", "fg"]
    );
    assert_eq!(
        Route::Native.launch_choices(saved).words(),
        ["x", "-", "-", "-", "fg"]
    );
    let series_s = Choices { console: Console::S, ..saved };
    assert_eq!(Route::SeriesS.launch_choices(series_s).words(), ["s", "-", "-", "-", "fg", "fastcopy"]);
}

#[test]
fn series_x_framegen_keeps_the_chosen_sr_route() {
    for (route, expected_sr) in [(Route::Native, "0"), (Route::SeriesX, "1")] {
        let preset = presets::parse("settings", "settings", "VICTORY_RENDERER_TEMPORAL=1\n");
        let mut merged = presets::merge(&[Source { label: "Preset".into(), settings: preset.settings }], Console::X);
        route.apply_with_framegen(Console::X, true, &mut merged);
        let settings = merged.lines();
        for line in [("VICTORY_DLSS", expected_sr), ("VICTORY_NATIVE_SR_STRICT", expected_sr),
            ("VICTORY_SERIES_X_FRAMEGEN", "1"), ("VICTORY_FRAMEGEN", "1"), ("VICTORY_FRAMEGEN_X", "2"),
            ("VICTORY_RENDERER_TEMPORAL", "0"), ("VICTORY_NATIVE_SR_CAMERA_FRAME", "1"), ("VICTORY_SR_BOUND_VIEWS", "1")] {
            assert!(settings.contains(&line), "missing {line:?} for {route:?}");
        }
        assert!(!settings.contains(&("VICTORY_RENDERER_TEMPORAL", "1")));
        assert_eq!(settings.iter().filter(|(key, _)| *key == "VICTORY_FRAMEGEN").count(), 1);
    }
}
