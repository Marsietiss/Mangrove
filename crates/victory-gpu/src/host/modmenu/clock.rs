//! The title's clock and time scale for the mod menu and the control port
//! (`time_of_day`, `time_scale`): two globals of the title found by a
//! memory diff (`MOD-CHEATS.md`). Their offsets are not in the code: they
//! are read once from a local file (`VICTORY_MOD_ADDRESSES`, else
//! `mod-addresses.local.txt` beside the exe or in the folder above it),
//! lines like
//!
//! ```text
//! image+0x1234  u32 clock HOUR (master; ...)   (minute at +4, second at +8)
//! image+0x5678  f32 TIME SCALE (1.0 normal ...)
//! ```
//!
//! (`=` after the offset is allowed; a line that says "copy" is a copy the
//! title refreshes, not taken). No file, no line, writes off
//! (`VICTORY_CONTROL_WRITE=1`) or no title image: the control is hidden.
//! Before each write the value there is read and must look like what it
//! is (an hour 0-23 and a minute 0-59; a scale 0-10), else nothing is
//! written (another exe build). Writes go through the control port's own
//! path (`memory::write`: the guards told first, the safe copy, then the
//! journal and the card's copies), allowed only these ranges.

use std::sync::OnceLock;

use super::memory;

/// The hour's dword, the minute's and the second's.
const CLOCK_BYTES: usize = 12;

/// Offsets in the title's image, from the local file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Offsets {
    pub hour: Option<usize>,
    pub scale: Option<usize>,
}

/// The file's offsets: the first line of each kind.
pub(crate) fn parse(text: &str) -> Offsets {
    let mut out = Offsets::default();
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.starts_with('#') {
            continue;
        }
        let Some(rest) = line.strip_prefix("image+") else { continue };
        let (offset, rest) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let offset = offset.trim_end_matches('=');
        let hex = offset.strip_prefix("0x").or_else(|| offset.strip_prefix("0X")).unwrap_or(offset);
        let Ok(offset) = usize::from_str_radix(hex, 16) else { continue };
        let rest = rest.trim_start().trim_start_matches('=').trim_start().to_ascii_lowercase();
        let (ty, what) = rest.split_once(char::is_whitespace).unwrap_or((rest.as_str(), ""));
        if ty == "u32" && what.contains("clock hour") && !what.contains("copy") && out.hour.is_none() {
            out.hour = Some(offset);
        } else if ty == "f32" && what.contains("time scale") && out.scale.is_none() {
            out.scale = Some(offset);
        }
    }
    out
}

/// The file's offsets, read once.
fn offsets() -> Offsets {
    static READ: OnceLock<Offsets> = OnceLock::new();
    *READ.get_or_init(|| {
        for path in victory_core::teleport::address_paths() {
            if let Ok(text) = std::fs::read_to_string(&path) {
                let found = parse(&text);
                tracing::info!(path = %path.display(), hour = found.hour.is_some(), scale = found.scale.is_some(), "mod menu: title addresses read");
                return found;
            }
        }
        Offsets::default()
    })
}

/// The control's address, if it is shown: its offset known, writes on,
/// and the image known (and the offset inside it).
fn at(offset: Option<usize>, len: usize) -> Option<usize> {
    if !super::memory::write_on() {
        return None;
    }
    let offset = offset?;
    let (base, size) = memory::image()?;
    (offset + len <= size).then_some(base + offset)
}

pub(crate) fn hour_at() -> Option<usize> {
    at(offsets().hour, CLOCK_BYTES)
}

pub(crate) fn scale_at() -> Option<usize> {
    at(offsets().scale, 4)
}

fn read(at: usize, len: usize) -> Option<Vec<u8>> {
    let mut bytes = vec![0u8; len];
    memory::read_title(at, &mut bytes).is_empty().then_some(bytes)
}

fn word(bytes: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
}

/// Hour, minute and second, if they look like them.
pub(crate) fn time() -> Option<(u32, u32, u32)> {
    let bytes = read(hour_at()?, CLOCK_BYTES)?;
    let (h, m, s) = (word(&bytes, 0), word(&bytes, 1), word(&bytes, 2));
    (h < 24 && m < 60 && s < 60).then_some((h, m, s))
}

pub(crate) fn scale() -> Option<f32> {
    let v = f32::from_bits(word(&read(scale_at()?, 4)?, 0));
    (v.is_finite() && (0.0..=10.0).contains(&v)).then_some(v)
}

/// The allow-list of the two controls, for `memory::write`.
fn allow() -> String {
    let mut list = String::new();
    if let Some(at) = hour_at() {
        list.push_str(&format!("{}:{CLOCK_BYTES}\n", memory::hex(at)));
    }
    if let Some(at) = scale_at() {
        list.push_str(&format!("{}:4\n", memory::hex(at)));
    }
    list
}

fn write(at: usize, bytes: &[u8]) -> Result<(), String> {
    let (before, after) = memory::write(memory::write_on(), Ok(&allow()), memory::image(), at, bytes)?;
    tracing::warn!(
        at = %memory::in_image(at, memory::image()).unwrap_or_default(),
        before = ?before,
        after = ?after,
        "mod menu: wrote the title's clock or time scale"
    );
    if after != bytes {
        return Err("written, but read back otherwise".into());
    }
    Ok(())
}

/// Why a control is hidden.
fn hidden(what: &str, offset: Option<usize>) -> String {
    if offset.is_none() {
        format!("{what}: no address (mod-addresses.local.txt or VICTORY_MOD_ADDRESSES)")
    } else if !super::memory::write_on() {
        format!("{what}: needs VICTORY_CONTROL_WRITE=1")
    } else {
        format!("{what}: the title's image is not known yet")
    }
}

/// Sets the clock to `hour`:`minute`:00 (`minute` None: the hour only).
pub(crate) fn set_time(hour: u32, minute: Option<u32>) -> Result<(), String> {
    let at = hour_at().ok_or_else(|| hidden("time_of_day", offsets().hour))?;
    if hour > 23 || minute.is_some_and(|m| m > 59) {
        return Err("time_of_day: an hour 0-23 (and a minute 0-59)".into());
    }
    time().ok_or("time_of_day: what is at the address is not a time (another exe build?): nothing written")?;
    match minute {
        None => write(at, &hour.to_le_bytes()),
        Some(m) => write(at, &[hour.to_le_bytes(), m.to_le_bytes(), 0u32.to_le_bytes()].concat()),
    }
}

/// Sets the time scale (0.1 to 2.0).
pub(crate) fn set_scale(v: f32) -> Result<(), String> {
    let at = scale_at().ok_or_else(|| hidden("time_scale", offsets().scale))?;
    if !(0.1..=2.0).contains(&v) {
        return Err("time_scale: 0.1 to 2.0".into());
    }
    scale().ok_or("time_scale: what is at the address is not a time scale (another exe build?): nothing written")?;
    write(at, &v.to_bits().to_le_bytes())
}

/// `time_of_day` as given: `22`, `22:30`.
pub(crate) fn parse_time(value: &str) -> Result<(u32, Option<u32>), String> {
    let v = value.trim();
    let wrong = || format!("time_of_day: {v:?} is not an hour 0-23 or hh:mm");
    let (h, m) = match v.split_once(':') {
        Some((h, m)) => (h, Some(m)),
        None => (v, None),
    };
    // (A number from JSON comes as "22" or "22.0".)
    let h = h.trim().strip_suffix(".0").unwrap_or(h.trim()).parse::<u32>().map_err(|_| wrong())?;
    let m = m.map(|m| m.trim().parse::<u32>().map_err(|_| wrong())).transpose()?;
    if h > 23 || m.is_some_and(|m| m > 59) {
        return Err(wrong());
    }
    Ok((h, m))
}

pub(crate) fn parse_scale(value: &str) -> Result<f32, String> {
    let v = value.trim();
    v.parse::<f32>()
        .ok()
        .filter(|s| (0.1..=2.0).contains(s))
        .ok_or_else(|| format!("time_scale: {v:?} is not a number from 0.1 to 2.0"))
}

/// The menu's time scale choices.
pub(crate) const SCALES: [f32; 6] = [0.1, 0.25, 0.5, 1.0, 1.5, 2.0];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_file() {
        // Offsets made up for the test.
        let text = "# game_scarlett_master.exe\r\n\
                    image+0x1230  u32 clock HOUR (master; writes stick)   record: -16 day, +4 minute\r\n\
                    image+0x4560  u32 clock HOUR (copy, refreshed from master)\r\n\
                    image+0x7890  f32 TIME SCALE (1.0 normal). Mirrors: image+0x9990\r\n";
        assert_eq!(parse(text), Offsets { hour: Some(0x1230), scale: Some(0x7890) });
        // The copy alone is not taken; '=' forms are.
        let copy = "image+0x4560  u32 clock HOUR (copy)\n";
        assert_eq!(parse(copy), Offsets::default());
        let eq = "image+0xab0 = u32 clock hour; the minute is at +4\nimage+0xcd0= f32 time scale\n";
        assert_eq!(parse(eq), Offsets { hour: Some(0xab0), scale: Some(0xcd0) });
        assert_eq!(parse("image+0xzz u32 clock hour\n# image+0x10 u32 clock hour\n"), Offsets::default());
        assert_eq!(parse(""), Offsets::default());
    }

    #[test]
    fn values_are_checked() {
        assert_eq!(parse_time("22"), Ok((22, None)));
        assert_eq!(parse_time("22.0"), Ok((22, None)));
        assert_eq!(parse_time(" 6:30 "), Ok((6, Some(30))));
        assert!(parse_time("24").is_err() && parse_time("12:60").is_err() && parse_time("noon").is_err() && parse_time("-1").is_err());
        assert_eq!(parse_scale("0.3"), Ok(0.3));
        assert!(parse_scale("0.05").is_err() && parse_scale("2.5").is_err() && parse_scale("nan").is_err());
        for s in SCALES {
            assert!(parse_scale(&s.to_string()).is_ok(), "{s}");
        }
    }

    /// Tests run without writes on and with no title image: hidden, and
    /// nothing written.
    #[test]
    fn hidden_without_writes_or_image() {
        if super::super::memory::write_on() {
            return;
        }
        assert_eq!(hour_at(), None);
        assert_eq!(scale_at(), None);
        assert!(set_time(22, None).is_err());
        assert!(set_scale(1.0).is_err());
        assert_eq!(time(), None);
    }
}
