//! `VICTORY_WINDOW=background`: a run the user does not see. The title's
//! top-level window is made without activation (never the foreground, never
//! topmost, no taskbar button), kept where the user cannot see it while it
//! stays "shown" for the compositor, so the swap chain keeps presenting;
//! no raw mouse is registered, the cursor is never clipped (both only
//! happen for a focused window anyway), and the process's audio sessions
//! are muted. Input from the harness (control port keys, teleport, the
//! start state) does not need the OS focus.
//!
//! Unset (or `visible`): today's window. `background` takes the default way
//! (`cloak`); `background:cloak` (the compositor's cloak, the window where
//! it would be) and `background:offscreen` (beyond the right edge of the
//! virtual screen) pick one, for the visible-vs-background check.

use std::sync::OnceLock;

/// How the window is kept out of sight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Background {
    /// Cloaked by the compositor (`DWMWA_CLOAK`), where it would be.
    Cloak,
    /// Shown beyond the right edge of the virtual screen.
    OffScreen,
}

impl Background {
    pub fn name(self) -> &'static str {
        match self {
            Background::Cloak => "cloak",
            Background::OffScreen => "offscreen",
        }
    }
}

/// The default way (the present probe on this PC: see MAX-ABHARNESS-1.md).
pub const DEFAULT: Background = Background::Cloak;

/// `VICTORY_WINDOW`'s value.
pub fn parse(value: Option<&str>) -> Result<Option<Background>, String> {
    match value.map(|v| v.trim().to_ascii_lowercase()) {
        None => Ok(None),
        Some(v) if v.is_empty() || v == "visible" => Ok(None),
        Some(v) if v == "background" => Ok(Some(DEFAULT)),
        Some(v) if v == "background:cloak" => Ok(Some(Background::Cloak)),
        Some(v) if v == "background:offscreen" => Ok(Some(Background::OffScreen)),
        Some(v) => Err(format!("VICTORY_WINDOW={v:?}: visible, background, background:cloak or background:offscreen")),
    }
}

fn read() -> &'static Result<Option<Background>, String> {
    static MODE: OnceLock<Result<Option<Background>, String>> = OnceLock::new();
    MODE.get_or_init(|| parse(std::env::var("VICTORY_WINDOW").ok().as_deref()))
}

/// The background mode asked for (`None`: the visible window, also when the
/// value was refused: [`error`]).
pub fn background() -> Option<Background> {
    read().as_ref().ok().copied().flatten()
}

/// Why `VICTORY_WINDOW` was refused.
pub fn error() -> Option<&'static str> {
    read().as_ref().err().map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values() {
        assert_eq!(parse(None), Ok(None));
        assert_eq!(parse(Some("visible")), Ok(None));
        assert_eq!(parse(Some(" ")), Ok(None));
        assert_eq!(parse(Some("background")), Ok(Some(DEFAULT)));
        assert_eq!(parse(Some("Background:Cloak")), Ok(Some(Background::Cloak)));
        assert_eq!(parse(Some("background:offscreen")), Ok(Some(Background::OffScreen)));
        assert!(parse(Some("hidden")).unwrap_err().contains("VICTORY_WINDOW"));
    }
}
