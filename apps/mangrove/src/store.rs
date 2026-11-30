//! Saved window settings: `key=value` lines, written as UTF-8 by the window
//! (never through the ANSI profile functions). Pure.

use crate::choices::{Choices, Console, Memory};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Saved {
    /// Empty = `game\` beside play-coolfox\ (the .cmd default).
    pub game_dir: String,
    pub choices: Choices,
}

pub fn to_text(s: &Saved) -> String {
    let c = &s.choices;
    let b = |v: bool| if v { "1" } else { "0" };
    format!(
        "# Mangrove launcher settings (written by the launcher window)\r\n\
game_dir={}\r\nconsole={}\r\nmemory={}\r\nrt={}\r\nfps30={}\r\ncopyall={}\r\nfg={}\r\n",
        s.game_dir,
        match c.console {
            Console::S => "s",
            Console::X => "x",
        },
        c.memory.key(),
        b(c.rt),
        b(c.fps30),
        b(c.copyall),
        b(c.fg),
    )
}

/// Unknown keys and bad values fall back to the defaults.
pub fn from_text(text: &str) -> Saved {
    let mut s = Saved::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let on = v.trim() == "1";
        match k.trim() {
            "game_dir" => {
                if check_game_dir(v).is_ok() {
                    s.game_dir = v.to_string();
                }
            }
            "console" => s.choices.console = if v.trim() == "x" { Console::X } else { Console::S },
            "memory" => s.choices.memory = Memory::from_key(v.trim()).unwrap_or(Memory::Normal),
            "rt" => s.choices.rt = on,
            "fps30" => s.choices.fps30 = on,
            "copyall" => s.choices.copyall = on,
            "fg" => s.choices.fg = on,
            _ => {}
        }
    }
    s
}

/// The .cmd cannot carry `%` or `"` in a folder; control characters would
/// break the settings file.
pub fn check_game_dir(dir: &str) -> Result<(), &'static str> {
    if dir.contains(['%', '"']) {
        return Err("the game folder cannot hold % or \"");
    }
    if dir.chars().any(char::is_control) {
        return Err("the game folder holds a control character");
    }
    if dir.starts_with(r"\\") {
        return Err(r"a network (\\) game folder is not supported; copy the title to a local drive");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        for dir in [
            "",
            r"D:\Games\dump",
            r"C:\Program Files (x86)\R & D\title",
            r"C:\Users\Zoë\Spiele\ゲーム",
            r"E:\a b\c",
        ] {
            let s = Saved {
                game_dir: dir.to_string(),
                choices: Choices {
                    console: Console::X,
                    memory: Memory::Card8,
                    rt: true,
                    fps30: false,
                    copyall: true,
                    fg: true,
                },
            };
            assert_eq!(from_text(&to_text(&s)), s, "{dir}");
        }
        assert_eq!(from_text("junk\nmemory=zzz\n"), Saved::default());
    }

    #[test]
    fn refused_folders() {
        assert!(check_game_dir(r"C:\100% games").is_err());
        assert!(check_game_dir("C:\\\"q\"").is_err());
        assert!(check_game_dir("C:\\a\nb").is_err());
        assert!(check_game_dir(r"\\server\share\title").is_err());
        assert!(check_game_dir(r"C:\Program Files (x86)\R & D").is_ok());
        assert_eq!(from_text("game_dir=C:\\100% bad\n").game_dir, "");
    }
}
