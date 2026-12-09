//! Launch switch of the card-time memory route of the host ray tracing counts buffer
//! (LARP-MEM-CARD-2). It changes no shader and no pipeline's description, so it is
//! runtime-only for the warm manifest (`crate::pipeline::manifest`).
//!
//! - `LARP_RT_COUNTS_VRAM` (ON by default; `0` / `off` turns it off): the host ray
//!   tracing counts buffer (`u252`) in card memory the CPU maps (GPU_UPLOAD, with
//!   unordered access) instead of system memory (`crate::rt`). Default on because it is
//!   MEASURED -1.35 ms a frame on an RTX 5080 (compute program 6d7fe774, 1.50 -> 0.147
//!   ms at Balanced, run b1910-memcard). A host with no card memory the CPU maps falls
//!   back to system memory by itself (`crate::rt::counts_buffer`), logged.

use std::sync::OnceLock;

/// The names, for the tests (the warm manifest's runtime-only list names them itself).
#[cfg(test)]
pub(crate) const NAMES: [&str; 1] = ["LARP_RT_COUNTS_VRAM"];

/// A value of a switch that is ON by default: trimmed; unset, empty, `1`, `on` and `true`
/// are on, `0`, `off`, `false` and `no` are off; junk is on, the measured default (never a
/// silent third mode).
pub(crate) fn on_by_default(value: Option<&std::ffi::OsStr>) -> bool {
    let Some(v) = value.and_then(|v| v.to_str()).map(str::trim) else { return true };
    !(v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no"))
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

    /// The switch changes no shader: it is no translator switch, so it does not belong in
    /// the shader cache key.
    #[test]
    fn no_switch_is_a_shader_switch() {
        for name in NAMES {
            assert!(!larp_shader::SWITCHES.contains(&name), "{name}");
        }
    }
}
