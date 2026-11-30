//! Drift guards: the window's settings mapping checked against the real
//! play-coolfox Play launchers. Fails when a launcher changes a word, its
//! meaning, the run folder name, or the version the window expects.

use mangrove::RELEASE;
use mangrove::choices::{Choices, Memory, NO_OP, RIG_ONLY};
use mangrove::cmdfile;
use std::path::PathBuf;

fn play_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../play-coolfox")
}

fn read(file: &str) -> String {
    let p = play_dir().join(file);
    String::from_utf8_lossy(&std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))).into_owned()
}

fn launchers() -> Vec<(Memory, String)> {
    Memory::ALL.into_iter().map(|m| (m, read(m.cmd_file()))).collect()
}

/// The words the window offers and the rig-only words, by position
/// (index 0 = words read anywhere). Every word a Play launcher reads must be
/// listed here: a new word fails this test until the window decides on it.
/// (`copyall` and `fast` are accepted by the launchers but read by no line.)
const KNOWN: [(usize, &[&str]); 7] = [
    (0, &["fg", "fastcopy"]),
    (1, &["x"]),
    (2, &["rt", "cap"]),
    (3, &["30"]),
    (4, &["auto"]),
    (5, &["prof"]),
    (6, &["alt"]),
];

/// What each offered word must still do (the window's labels and its rules).
const MEANINGS: [(&str, &[&str]); 5] = [
    ("if /i \"%~1\"==\"x\"", &["set \"CONSOLE=series-x\""]),
    (
        "if /i \"%~2\"==\"rt\"",
        &["set \"VICTORY_BVH_BUILDER=1\"", "set \"VICTORY_UNIFIED_BACK=0\"", "set \"VICTORY_LATE_WAIT_LISTS=32\""],
    ),
    ("if \"%~3\"==\"30\"", &["set \"VICTORY_FRAME_UNCAP=\""]),
    ("for %%a in (%*) do if /i \"%%~a\"==\"fg\"", &["set \"VICTORY_FRAMEGEN=1\""]),
    ("for %%a in (%*) do if /i \"%%~a\"==\"fastcopy\"", &["set \"VICTORY_UNIFIED_BACK=1\""]),
];

/// `set "NAME=value"` -> (NAME, value).
fn name_value(set: &str) -> Option<(&str, &str)> {
    let rest = set.strip_prefix("set \"")?;
    rest[..rest.rfind('"')?].split_once('=')
}

/// Line index of the last line that is `cond` followed by `set`.
fn last_line(text: &str, cond: &str, set: &str) -> Option<usize> {
    text.lines().map(str::trim).enumerate().filter(|(_, l)| l.strip_prefix(cond).map(str::trim) == Some(set)).map(|(i, _)| i).last()
}

#[test]
fn banner_matches_this_launcher() {
    for (m, text) in launchers() {
        assert_eq!(cmdfile::banner_version(&text), Some(RELEASE), "{}", m.cmd_file());
    }
}

#[test]
fn launchers_read_exactly_the_known_words() {
    for (m, text) in launchers() {
        let w = cmdfile::words(&text);
        for (pos, known) in KNOWN {
            let got = if pos == 0 { &w.anywhere } else { &w.positional[pos] };
            let mut got: Vec<&str> = got.iter().map(String::as_str).collect();
            let mut want = known.to_vec();
            got.sort_unstable();
            want.sort_unstable();
            assert_eq!(got, want, "{} position {pos}: the launcher's words changed", m.cmd_file());
        }
        for pos in 7..10 {
            assert!(w.positional[pos].is_empty(), "{} reads word {pos}", m.cmd_file());
        }
    }
}

#[test]
fn every_emitted_word_is_read_and_means_what_the_window_says() {
    for (m, text) in launchers() {
        let w = cmdfile::words(&text);
        for c in Choices::all().into_iter().filter(|c| c.memory == m) {
            for (i, word) in c.words().into_iter().enumerate() {
                let pos = i + 1;
                assert!(!RIG_ONLY.contains(&word), "{word}");
                assert_ne!(word, NO_OP, "the window never sends {NO_OP}");
                let positional = w.positional.get(pos).map(|v| v.iter().any(|x| x == word)).unwrap_or(false);
                match (pos, word) {
                    (1, "s") => assert!(!positional, "s must stay the default"),
                    (_, "-") => {
                        assert!(!positional && !w.anywhere.iter().any(|x| x == "-"), "'-' must mean nothing")
                    }
                    (1..=4, _) => assert!(positional, "{} does not read {word} at {pos}", m.cmd_file()),
                    _ => {
                        assert!(w.anywhere.iter().any(|x| x == word), "{} does not read {word}", m.cmd_file());
                        assert!(!positional, "{word} at {pos} would also be a positional word");
                    }
                }
            }
        }
        for (cond, sets) in MEANINGS {
            let got = cmdfile::conditional_sets(&text, cond);
            for s in sets {
                assert!(got.contains(s), "{}: {cond} no longer does {s} (has {got:?})", m.cmd_file());
            }
        }
        // Without words: the safe pair (everything copied back, 32 lists in the
        // air), so Fast copy is off by default.
        assert_eq!(cmdfile::set_value(&text, "VICTORY_UNIFIED_BACK"), Some("0"), "{}", m.cmd_file());
        assert_eq!(cmdfile::set_value(&text, "VICTORY_LATE_WAIT_LISTS"), Some("32"), "{}", m.cmd_file());
        // Ray tracing turns Fast copy off: for each name fastcopy sets, rt sets
        // it back to the launcher's default, on a later line (the last wins).
        let (rt_cond, fast_cond) = (MEANINGS[1].0, MEANINGS[4].0);
        let rt = cmdfile::conditional_sets(&text, rt_cond);
        for s in cmdfile::conditional_sets(&text, fast_cond) {
            let (name, _) = name_value(s).unwrap_or_else(|| panic!("{}: fastcopy line {s}", m.cmd_file()));
            let default = cmdfile::set_value(&text, name).unwrap_or_else(|| panic!("{}: no default for {name}", m.cmd_file()));
            let undo = format!("set \"{name}={default}\"");
            assert!(rt.contains(&undo.as_str()), "{}: fastcopy does {s} but rt does not do {undo}", m.cmd_file());
            let (fast_at, rt_at) = (last_line(&text, fast_cond, s), last_line(&text, rt_cond, &undo));
            assert!(fast_at < rt_at, "{}: rt's {undo} must come after fastcopy's {s}", m.cmd_file());
        }
    }
}

#[test]
fn game_folder_input_is_kept_and_the_default_is_game() {
    for (m, text) in launchers() {
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        let keep = lines.iter().position(|l| *l == "set \"GAME_IN=%VICTORY_GAME_DIR%\"");
        let wipe = lines.iter().position(|l| l.starts_with("for /f \"delims==\" %%v in ('set VICTORY_"));
        let used = lines.iter().position(|l| *l == "if defined GAME_IN set \"VICTORY_GAME_DIR=%GAME_IN%\"");
        assert!(keep.is_some() && wipe.is_some() && used.is_some(), "{}", m.cmd_file());
        assert!(keep < wipe && wipe < used, "{}: the game folder is saved before the wipe", m.cmd_file());
        assert_eq!(cmdfile::set_value(&text, "VICTORY_GAME_DIR"), Some(r"%W%\game"), "{}", m.cmd_file());
    }
}

#[test]
fn names_and_paths_the_window_reads() {
    let suffixes = [
        (Memory::Normal, "-mangrove-series-s-play", "-mangrove-series-x-play"),
        (Memory::Ram16, "-mangrove-16gb-series-s-play", "-mangrove-16gb-series-x-play"),
        (Memory::Card8, "-mangrove-sweep-series-s-play", "-mangrove-sweep-series-x-play"),
    ];
    for (m, text) in launchers() {
        let f = m.cmd_file();
        let (_, s_sfx, x_sfx) = suffixes.iter().find(|(mm, _, _)| *mm == m).unwrap();
        let s = cmdfile::console_value(&text, "s").expect(f);
        let x = cmdfile::console_value(&text, "x").expect(f);
        assert_eq!(cmdfile::run_leaf_suffix(&text, s).as_deref(), Some(*s_sfx), "{f}");
        assert_eq!(cmdfile::run_leaf_suffix(&text, x).as_deref(), Some(*x_sfx), "{f}");
        let title = cmdfile::title_exe(&text).expect(f);
        assert!(title.ends_with(".exe"), "{f}: {title}");
        assert_eq!(cmdfile::set_value(&text, "EXE"), Some("%~dp0victory.exe"), "{f}");
        let sl = cmdfile::set_value(&text, "VICTORY_STREAMLINE_DIR").expect(f);
        let sl = cmdfile::expand(sl, r"C:\R & D\play-coolfox", r"C:\R & D", Some(r"C:\Users\A B\AppData\Local")).expect(f);
        assert!(sl.starts_with(r"C:\Users\A B\AppData\Local\"), "{f}: {sl}");
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        assert!(lines.contains(&"echo exit %ERRORLEVEL% > \"%RUN%\\exit.txt\""), "{f}: exit.txt line");
        assert!(
            lines.iter().any(|l| l.starts_with("\"%EXE%\" run ") && l.ends_with(">> \"%RUN%\\victory.log\" 2>&1")),
            "{f}: victory.log line"
        );
        // The upscaling line the window shows: DLSS on where its files are, no mode words.
        assert_eq!(cmdfile::set_value(&text, "VICTORY_DLSS"), Some("1"), "{f}");
    }
}

#[test]
fn memory_launchers_do_what_their_labels_say() {
    let normal = read(Memory::Normal.cmd_file());
    let ram16 = read(Memory::Ram16.cmd_file());
    let card8 = read(Memory::Card8.cmd_file());
    assert_eq!(cmdfile::set_value(&normal, "VICTORY_SWEEP_UNMAPPED"), None);
    assert_eq!(cmdfile::set_value(&normal, "VICTORY_LOW_RAM"), None);
    assert_eq!(cmdfile::set_value(&card8, "VICTORY_SWEEP_UNMAPPED"), Some("1"));
    assert_eq!(cmdfile::set_value(&ram16, "VICTORY_LOW_RAM"), Some("1"));
    // "includes the 8 GB card sweep"
    assert_eq!(cmdfile::set_value(&ram16, "VICTORY_SWEEP_UNMAPPED"), Some("1"));
    for t in [&ram16, &card8] {
        assert!(t.to_ascii_lowercase().contains("untested"), "the window labels both untested");
    }
}
