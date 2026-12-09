//! Launch switches of the card-time memory routes (LARP-MEM-CARD-2). None of them changes a
//! shader or a pipeline's description, so they are runtime-only for the warm manifest
//! (`crate::pipeline::manifest`).
//!
//! - `LARP_RT_COUNTS_VRAM` (ON by default; `0` / `off` turns it off): the host ray
//!   tracing counts buffer (`u252`) in card memory the CPU maps (GPU_UPLOAD, with
//!   unordered access) instead of system memory (`crate::rt`). Default on because it is
//!   MEASURED -1.35 ms a frame on an RTX 5080 (compute program 6d7fe774, 1.50 -> 0.147
//!   ms at Balanced, run b1910-memcard). A host with no card memory the CPU maps falls
//!   back to system memory by itself (`crate::rt::counts_buffer`), logged.
//! - `LARP_FEED_DIRECT=1|2` (OFF by default; off = the old path byte for byte): the fed
//!   graphics heap in card memory the CPU maps; announced bytes written straight into it
//!   where that is ordered (`crate::heapfeed`, [`FeedDirect`]). Ineffective in run
//!   b1910-memcard, with a known count-line bug (notes LARP-MEM-CARD-2, LARP-RC3-STACK-1).
//! - `LARP_HEAP_COALESCE=1` (OFF by default; stays off by the user's decision of 12-09
//!   19:24): the fed heap's copies of one send joined across gaps of up to 4 KiB
//!   (`crate::heapfeed`).

use std::sync::OnceLock;

/// The names, for the tests (the warm manifest's runtime-only list names them itself).
#[cfg(test)]
pub(crate) const NAMES: [&str; 3] = ["LARP_RT_COUNTS_VRAM", "LARP_FEED_DIRECT", "LARP_HEAP_COALESCE"];

/// A value of a switch that is ON by default: trimmed; unset, empty, `1`, `on` and `true`
/// are on, `0`, `off`, `false` and `no` are off; junk is on, the measured default (never a
/// silent third mode).
pub(crate) fn on_by_default(value: Option<&std::ffi::OsStr>) -> bool {
    let Some(v) = value.and_then(|v| v.to_str()).map(str::trim) else { return true };
    !(v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no"))
}

/// A value of a switch that is OFF by default: trimmed; `1` / `on` is 1, `2` is 2,
/// anything else (unset, empty, `0`, `off`, junk) is 0, the old path.
pub(crate) fn level(value: Option<&std::ffi::OsStr>, most: u8) -> u8 {
    let Some(v) = value.and_then(|v| v.to_str()).map(str::trim) else { return 0 };
    let n = if v.eq_ignore_ascii_case("on") {
        1
    } else {
        v.parse::<u8>().unwrap_or(0)
    };
    if n <= most { n } else { 0 }
}

fn read(cell: &OnceLock<u8>, name: &str, most: u8, what: &str) -> u8 {
    *cell.get_or_init(|| {
        let n = level(std::env::var_os(name).as_deref(), most);
        tracing::info!(value = n, "memory route switch {name}: {what}");
        n
    })
}

/// `LARP_RT_COUNTS_VRAM` (default on).
pub(crate) fn rt_counts_vram() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = on_by_default(std::env::var_os("LARP_RT_COUNTS_VRAM").as_deref());
        tracing::info!(on, "memory route switch LARP_RT_COUNTS_VRAM: ray tracing counts buffer in card memory the CPU maps (default on)");
        on
    })
}

/// How the fed heap is fed (`LARP_FEED_DIRECT`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FeedDirect {
    /// 0: copies through the copy queue, as before.
    Off,
    /// 1: written straight into the card buffer only where no host submission
    /// that may read the old bytes is unfinished and no heap copy over those
    /// pages is queued or unfinished; else (or where the bytes are those the
    /// card buffer already gets) a copy as before, or nothing.
    Ordered,
    /// 2: written straight into the card buffer unless a heap copy over those
    /// pages is queued or unfinished: relies on the title not rewriting bytes
    /// its unfinished work reads (as upstream #1931); the writes that land
    /// while host submissions are unfinished are counted, not prevented.
    TitleOrdered,
}

/// `LARP_FEED_DIRECT`.
pub(crate) fn feed_direct() -> FeedDirect {
    static ON: OnceLock<u8> = OnceLock::new();
    match read(&ON, "LARP_FEED_DIRECT", 2, "the fed heap written straight into card memory") {
        1 => FeedDirect::Ordered,
        2 => FeedDirect::TitleOrdered,
        _ => FeedDirect::Off,
    }
}

/// `LARP_HEAP_COALESCE=1`.
pub(crate) fn heap_coalesce() -> bool {
    static ON: OnceLock<u8> = OnceLock::new();
    read(&ON, "LARP_HEAP_COALESCE", 1, "the fed heap's copies joined across small gaps") == 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn unset_is_on_and_zero_or_off_is_the_old_path() {
        assert!(on_by_default(None));
        assert!(on_by_default(Some(OsStr::new(""))));
        assert!(on_by_default(Some(OsStr::new("1"))));
        assert!(on_by_default(Some(OsStr::new(" ON "))));
        assert!(on_by_default(Some(OsStr::new("junk"))));
        assert!(!on_by_default(Some(OsStr::new("0"))));
        assert!(!on_by_default(Some(OsStr::new(" 0 "))));
        assert!(!on_by_default(Some(OsStr::new("off"))));
        assert!(!on_by_default(Some(OsStr::new("OFF"))));
        assert!(!on_by_default(Some(OsStr::new("false"))));
        assert!(!on_by_default(Some(OsStr::new("no"))));
    }

    /// The off-by-default switches (`LARP_FEED_DIRECT`, `LARP_HEAP_COALESCE`): unset and
    /// anything but their values is the old path.
    #[test]
    fn values_parse_and_anything_else_is_the_old_path() {
        assert_eq!(level(None, 2), 0);
        assert_eq!(level(Some(OsStr::new("")), 2), 0);
        assert_eq!(level(Some(OsStr::new("0")), 2), 0);
        assert_eq!(level(Some(OsStr::new("off")), 2), 0);
        assert_eq!(level(Some(OsStr::new("junk")), 2), 0);
        assert_eq!(level(Some(OsStr::new("1 ")), 2), 1);
        assert_eq!(level(Some(OsStr::new("ON")), 2), 1);
        assert_eq!(level(Some(OsStr::new("2")), 2), 2);
        // Above the switch's highest value: off, never a silent other mode.
        assert_eq!(level(Some(OsStr::new("2")), 1), 0);
        assert_eq!(level(Some(OsStr::new("3")), 2), 0);
    }

    /// None of the three changes a shader: none is a translator switch, so none belongs in
    /// the shader cache key.
    #[test]
    fn no_switch_is_a_shader_switch() {
        for name in NAMES {
            assert!(!larp_shader::SWITCHES.contains(&name), "{name}");
        }
    }
}
