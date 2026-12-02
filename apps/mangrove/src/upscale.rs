//! Launcher preferences for Super Resolution. Frame generation is separate.

use crate::choices::{Choices, Console, Memory};
use crate::presets::{self, Group, Merged};

const SERIES_X_SETTINGS: &str = include_str!("../../../docs/series-x-dlss-settings.txt");
pub const NVIDIA_SR: [&str; 4] = [
    "sl.interposer.dll",
    "sl.common.dll",
    "sl.dlss.dll",
    "nvngx_dlss.dll",
];
pub const PC_DXC: [&str; 2] = ["dxcompiler.dll", "dxil.dll"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preference {
    series_s: bool,
    series_x: bool,
}

impl Default for Preference {
    fn default() -> Self {
        Self {
            series_s: true,
            series_x: false,
        }
    }
}

impl Preference {
    pub fn enabled(self, console: Console) -> bool {
        match console {
            Console::S => self.series_s,
            Console::X => self.series_x,
        }
    }

    pub fn set(&mut self, console: Console, enabled: bool) {
        match console {
            Console::S => self.series_s = enabled,
            Console::X => self.series_x = enabled,
        }
    }

    pub fn route(
        self,
        console: Console,
        memory: Memory,
        rt: bool,
        availability: Availability,
    ) -> Route {
        if !self.enabled(console) || availability.unavailable(console, memory, rt).is_some() {
            return Route::Native;
        }
        match console {
            Console::S => Route::SeriesS,
            Console::X => Route::SeriesX,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Availability {
    pub nvidia_sr: bool,
    pub dxc_pair: bool,
}

impl Availability {
    pub fn unavailable(self, console: Console, memory: Memory, rt: bool) -> Option<&'static str> {
        if !self.nvidia_sr {
            return Some(r"DLSS files missing. Run play-coolfox\Get-DLSS.cmd.");
        }
        if console == Console::S {
            return None;
        }
        if memory != Memory::Normal {
            return Some("Series X DLSS needs the Normal Play launcher.");
        }
        if rt {
            return Some("Turn off ray-traced lighting to use Series X DLSS.");
        }
        if !self.dxc_pair {
            return Some("Series X DLSS needs the app-local Microsoft DXC pair.");
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Native,
    SeriesS,
    SeriesX,
}

impl Route {
    /// Disable incompatible launch words without changing the saved choices.
    pub fn launch_choices(self, mut choices: Choices) -> Choices {
        if choices.console == Console::X {
            choices.fg = false;
        }
        if self == Self::SeriesX {
            choices.fastcopy = false;
        }
        choices
    }

    /// Apply a UI choice last: a preset cannot silently undo it. Only the
    /// explicitly selected X route gets the shared, safe Series X settings.
    pub fn apply(self, console: Console, merged: &mut Merged) {
        let mut lines: Vec<(String, String)> = match self {
            Self::Native | Self::SeriesS => vec![
                (
                    "VICTORY_DLSS".into(),
                    if self == Self::SeriesS {
                        "1".into()
                    } else {
                        "0".into()
                    },
                ),
                ("VICTORY_NATIVE_SR_STRICT".into(), "0".into()),
            ],
            Self::SeriesX => {
                let profile =
                    presets::parse("Series X profile", "series-x-dlss", SERIES_X_SETTINGS);
                debug_assert!(profile.skipped.is_empty());
                profile.settings.into_iter().map(|s| (s.name, s.value)).collect()
            }
        };
        // Series X FG alone would make the title invoke its own FidelityFX
        // at unsupported 4K dimensions. Neither X route offers FG yet.
        if console == Console::X && self == Self::Native {
            lines.push(("VICTORY_FRAMEGEN".into(), "0".into()));
        }
        for group in &mut merged.groups {
            let before = group.lines.len();
            group
                .lines
                .retain(|(key, _)| !lines.iter().any(|(name, _)| key == name));
            group.replaced += before - group.lines.len();
        }
        merged.groups.push(Group {
            label: "Picture: DLSS Super Resolution".into(),
            lines,
            ..Default::default()
        });
    }
}
