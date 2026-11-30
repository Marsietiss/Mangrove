//! Launcher window for the play-coolfox `.cmd` launchers: the parts that hold
//! no window code (choices to words, reading the `.cmd` text, run results,
//! saved settings, the snapshot's BMP file). The window itself is `main.rs`,
//! its drawing `look.rs`.
//!
//! The `.cmd` files stay the only list of launch variables. This crate names
//! only `VICTORY_GAME_DIR` (input the `.cmd` already keeps) and
//! `VICTORY_STREAMLINE_DIR` (read from the `.cmd` for display).

pub mod bmp;
pub mod choices;
pub mod cmdfile;
pub mod runinfo;
pub mod store;

/// The release this launcher belongs to. Line 2 of every Play launcher must
/// carry the same version (checked by `tests/cmd_words.rs` and at run time).
pub const RELEASE: &str = "0.4.5-dev.1";
