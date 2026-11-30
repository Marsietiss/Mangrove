//! Window choices -> (.cmd file, argument words). Pure.
//!
//! Word order: `<s|x> <rt|-> <30|-> - [fg] [copyall]`. The 4th position is
//! always `-`, so the rig-only `auto` (and `cap`, `prof`, `alt`) is never sent.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Console {
    S,
    X,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Memory {
    Normal,
    Ram16,
    Card8,
}

impl Memory {
    pub const ALL: [Memory; 3] = [Memory::Normal, Memory::Ram16, Memory::Card8];

    pub fn cmd_file(self) -> &'static str {
        match self {
            Memory::Normal => "Play-mangrove.cmd",
            Memory::Ram16 => "Play-mangrove-16gb.cmd",
            Memory::Card8 => "Play-mangrove-sweep.cmd",
        }
    }

    /// The text in the Memory list. Both non-default launchers are untested.
    pub fn label(self) -> &'static str {
        match self {
            Memory::Normal => "Normal",
            Memory::Ram16 => "16 GB RAM (untested; includes the 8 GB card sweep)",
            Memory::Card8 => "8 GB graphics card (untested)",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Memory::Normal => "normal",
            Memory::Ram16 => "16gb",
            Memory::Card8 => "8gb",
        }
    }

    pub fn from_key(key: &str) -> Option<Memory> {
        Memory::ALL.into_iter().find(|m| m.key() == key)
    }

    pub fn index(self) -> usize {
        match self {
            Memory::Normal => 0,
            Memory::Ram16 => 1,
            Memory::Card8 => 2,
        }
    }

    pub fn from_index(i: usize) -> Memory {
        Memory::ALL.get(i).copied().unwrap_or(Memory::Normal)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choices {
    pub console: Console,
    pub memory: Memory,
    /// Ray-traced lighting (2nd word `rt`); the .cmd then also turns safe picture on.
    pub rt: bool,
    /// Frame rate capped at 30 (3rd word `30`); otherwise uncapped.
    pub fps30: bool,
    /// Safe picture: copy everything back (word `copyall`).
    pub copyall: bool,
    /// Frame generation from the start (word `fg`).
    pub fg: bool,
}

impl Default for Choices {
    fn default() -> Self {
        Choices {
            console: Console::S,
            memory: Memory::Normal,
            rt: false,
            fps30: false,
            copyall: false,
            fg: false,
        }
    }
}

/// Words the rig uses that the window never sends.
pub const RIG_ONLY: [&str; 5] = ["cap", "auto", "prof", "alt", "fast"];

impl Choices {
    /// Safe picture as the game gets it: `rt` turns it on in the .cmd.
    pub fn copyall_effective(&self) -> bool {
        self.copyall || self.rt
    }

    pub fn words(&self) -> Vec<&'static str> {
        let mut w = vec![
            match self.console {
                Console::S => "s",
                Console::X => "x",
            },
            if self.rt { "rt" } else { "-" },
            if self.fps30 { "30" } else { "-" },
            "-",
        ];
        if self.fg {
            w.push("fg");
        }
        // rt already does what copyall does (checked against the .cmd in tests).
        if self.copyall && !self.rt {
            w.push("copyall");
        }
        w
    }

    /// The line shown as "Runs:" and written to `<run>\launcher.txt`.
    pub fn command_line(&self) -> String {
        format!("{} {}", self.memory.cmd_file(), self.words().join(" "))
    }

    /// Every combination the window can produce (96).
    pub fn all() -> Vec<Choices> {
        let mut v = Vec::new();
        for console in [Console::S, Console::X] {
            for memory in Memory::ALL {
                for bits in 0u8..16 {
                    v.push(Choices {
                        console,
                        memory,
                        rt: bits & 1 != 0,
                        fps30: bits & 2 != 0,
                        copyall: bits & 4 != 0,
                        fg: bits & 8 != 0,
                    });
                }
            }
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_combinations_map_to_words() {
        let all = Choices::all();
        assert_eq!(all.len(), 96);
        for c in &all {
            let w = c.words();
            assert!(w.len() >= 4 && w.len() <= 6, "{w:?}");
            assert!(matches!(w[0], "s" | "x"));
            assert!(matches!(w[1], "rt" | "-"));
            assert!(matches!(w[2], "30" | "-"));
            assert_eq!(w[3], "-", "4th word is always '-' so auto is never sent");
            for word in &w {
                assert!(!RIG_ONLY.contains(word), "rig-only word {word} sent");
            }
            assert_eq!(w.contains(&"fg"), c.fg);
            assert_eq!(w.contains(&"copyall"), c.copyall && !c.rt);
            assert_eq!(w[1] == "rt", c.rt);
            assert_eq!(w[2] == "30", c.fps30);
            assert_eq!(w[0] == "x", c.console == Console::X);
        }
    }

    #[test]
    fn memory_picks_the_file() {
        let mut c = Choices::default();
        assert_eq!(c.command_line(), "Play-mangrove.cmd s - - -");
        c.memory = Memory::Ram16;
        assert!(c.command_line().starts_with("Play-mangrove-16gb.cmd "));
        c.memory = Memory::Card8;
        c.console = Console::X;
        c.rt = true;
        c.copyall = true;
        c.fg = true;
        assert_eq!(c.command_line(), "Play-mangrove-sweep.cmd x rt - - fg");
        assert!(c.copyall_effective());
    }

    #[test]
    fn memory_keys_round_trip() {
        for m in Memory::ALL {
            assert_eq!(Memory::from_key(m.key()), Some(m));
            assert_eq!(Memory::from_index(m.index()), m);
        }
        assert_eq!(Memory::from_key("x"), None);
        assert!(Memory::Ram16.label().contains("untested"));
        assert!(Memory::Card8.label().contains("untested"));
    }
}
