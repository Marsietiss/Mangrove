//! Run results: `exit.txt`, the last error line of `victory.log`, and finding
//! the run folder a launch made. Pure.

/// `exit.txt` holds `exit N ` (the .cmd's `echo exit %ERRORLEVEL%`).
pub fn parse_exit(text: &str) -> Option<i64> {
    let rest = text.trim().strip_prefix("exit")?;
    rest.trim().parse().ok()
}

/// A plain-words reading of an exit code. `None` = no `exit.txt`.
pub fn describe_exit(code: Option<i64>) -> String {
    let Some(code) = code else {
        return "ended before the exe returned (no exit.txt)".into();
    };
    let words = match code {
        0 => "normal end",
        9009 => "victory.exe was not found (an antivirus may have moved it)",
        101 => "the emulator stopped on an internal error (see the last error line)",
        -1073741515 => "a DLL is missing: install the Visual C++ 2015-2022 runtime (x64)",
        -1073741819 => "crash (access violation)",
        -1073740791 => "crash (fast fail)",
        -1073741571 => "crash (stack overflow)",
        -1073741510 => "closed from its console",
        _ => "",
    };
    let hex = code as i32 as u32;
    if words.is_empty() {
        format!("exit {code} (0x{hex:08X})")
    } else if code < 0 {
        format!("exit 0x{hex:08X}: {words}")
    } else {
        format!("exit {code}: {words}")
    }
}

/// The last line that reads as an error (the Report-Log.ps1 patterns:
/// ` ERROR `, `exception`, `panicked`, `device removed`, `DXGI_ERROR`), else
/// the last `exited with` line. Cut to 300 characters.
pub fn last_error_line(log: &str) -> Option<String> {
    let mut err = None;
    let mut exited = None;
    for line in log.lines() {
        let lower = line.to_ascii_lowercase();
        if line.contains(" ERROR ")
            || lower.contains("exception")
            || lower.contains("panicked")
            || lower.contains("device removed")
            || line.contains("DXGI_ERROR")
        {
            err = Some(line);
        } else if lower.contains("exited with") {
            exited = Some(line);
        }
    }
    let line = err.or(exited)?.trim();
    Some(line.chars().take(300).collect())
}

/// `yyyyMMdd-HHmmss` + `suffix`.
pub fn is_run_leaf(name: &str, suffix: &str) -> bool {
    let b = name.as_bytes();
    name.len() == 15 + suffix.len()
        && name.ends_with(suffix)
        && b[..15].iter().enumerate().all(|(i, c)| if i == 8 { *c == b'-' } else { c.is_ascii_digit() })
}

/// The newest folder in `after` that is a run leaf for `suffix` and was not in `before`.
pub fn newest_new_run<'a>(before: &[String], after: &'a [String], suffix: &str) -> Option<&'a str> {
    after
        .iter()
        .filter(|n| is_run_leaf(n, suffix) && !before.contains(n))
        .map(String::as_str)
        .max()
}

/// The newest run leaf for any of `suffixes`.
pub fn newest_run<'a>(names: &'a [String], suffixes: &[String]) -> Option<&'a str> {
    names
        .iter()
        .filter(|n| suffixes.iter().any(|s| is_run_leaf(n, s)))
        .map(String::as_str)
        .max_by_key(|n| &n[..15])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_text() {
        assert_eq!(parse_exit("exit 0 \r\n"), Some(0));
        assert_eq!(parse_exit("exit -1073741515 "), Some(-1073741515));
        assert_eq!(parse_exit(""), None);
        assert_eq!(parse_exit("exit"), None);
        assert_eq!(describe_exit(Some(0)), "exit 0: normal end");
        assert!(describe_exit(Some(-1073741515)).contains("0xC0000135"));
        assert!(describe_exit(Some(-1073741515)).contains("Visual C++"));
        assert!(describe_exit(Some(-1073741819)).contains("0xC0000005"));
        assert!(describe_exit(Some(9009)).contains("victory.exe"));
        assert!(describe_exit(None).contains("no exit.txt"));
        assert_eq!(describe_exit(Some(7)), "exit 7 (0x00000007)");
    }

    #[test]
    fn last_error() {
        let log = "2026-11-30T18:44:02Z  WARN victory_gpu::frame: slow\n\
2026-11-30T18:44:03Z ERROR victory_gpu::device: device removed reason=0x887A0006\n\
2026-11-30T18:44:04Z  WARN victory_gpu::frame: slow again\n\
title exited with 3\n";
        assert!(last_error_line(log).unwrap().contains("device removed"));
        assert_eq!(last_error_line("ok\ntitle exited with 0\n").as_deref(), Some("title exited with 0"));
        assert_eq!(last_error_line("thread 'main' panicked at x\n").as_deref(), Some("thread 'main' panicked at x"));
        assert_eq!(last_error_line("only WARN lines\n"), None);
        assert_eq!(last_error_line(&format!(" ERROR {}", "x".repeat(400))).unwrap().chars().count(), 300);
    }

    #[test]
    fn run_folders() {
        let sfx = "-mangrove-series-s-play";
        assert!(is_run_leaf("20261130-184402-mangrove-series-s-play", sfx));
        assert!(!is_run_leaf("20261130-184402-mangrove-16gb-series-s-play", sfx));
        assert!(!is_run_leaf("2026113a-184402-mangrove-series-s-play", sfx));
        assert!(!is_run_leaf("20261130_184402-mangrove-series-s-play", sfx));
        let before = vec!["20261130-184402-mangrove-series-s-play".to_string()];
        let after = vec![
            "20261130-184402-mangrove-series-s-play".to_string(),
            "20261130-190000-mangrove-series-x-play".to_string(),
            "20261130-190001-mangrove-series-s-play".to_string(),
            "cache-0.4.5".to_string(),
        ];
        assert_eq!(newest_new_run(&before, &after, sfx), Some("20261130-190001-mangrove-series-s-play"));
        assert_eq!(newest_new_run(&after, &after, sfx), None);
        let sfxs = vec![sfx.to_string(), "-mangrove-series-x-play".to_string()];
        assert_eq!(newest_run(&after, &sfxs), Some("20261130-190001-mangrove-series-s-play"));
    }
}
