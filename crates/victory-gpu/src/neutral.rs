//! The 1x1 stand-in a texture slot shows while its own texture's upload has
//! not run (`crate::descriptor::host`), and two default-off aids for telling
//! whether it is what flashes.
//!
//! Its texel is 0x80 in every channel of an `R8G8B8A8_UNORM` texture, so a
//! shader reads 0.5, linear, alpha included. A foliage albedo is far under
//! that, and a card cut out by alpha is cut by half, so leaves drawn with the
//! stand-in come out pale, whole cards of them.
//!
//! - `VICTORY_NEUTRAL_RGBA=RRGGBBAA` (read once; default `80808080`, as
//!   before): the texel. A flash that takes on this colour is the stand-in.
//! - `VICTORY_NEUTRAL_COUNT=1`: with every 5 s in which one was placed, how
//!   many, the most in one second, why the slot did not keep what it showed,
//!   and the formats of the textures waited for.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

const BEFORE: [u8; 4] = [0x80; 4];

/// Eight hexadecimal digits, red first; anything else is the usual texel.
fn parse_texel(raw: Option<&str>) -> [u8; 4] {
    let Some(raw) = raw.map(str::trim) else { return BEFORE };
    if raw.len() != 8 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return BEFORE;
    }
    u32::from_str_radix(raw, 16).map_or(BEFORE, u32::to_be_bytes)
}

/// The stand-in's texel.
pub(crate) fn texel() -> [u8; 4] {
    static TEXEL: OnceLock<[u8; 4]> = OnceLock::new();
    *TEXEL.get_or_init(|| {
        let texel = parse_texel(std::env::var("VICTORY_NEUTRAL_RGBA").ok().as_deref());
        if texel != BEFORE {
            tracing::info!(?texel, "the stand-in for textures not there yet has another colour (VICTORY_NEUTRAL_RGBA)");
        }
        texel
    })
}

/// `VICTORY_NEUTRAL_COUNT=1`, read once.
pub(crate) fn counting() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_NEUTRAL_COUNT").is_ok_and(|v| v.trim() == "1"))
}

/// Why a slot did not go on showing what it showed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Why {
    /// It showed no texture of its own (new, or null).
    Nothing,
    /// The same description elsewhere, not kept.
    Moved,
    /// The same texture with other levels, not kept.
    Sized,
    /// Another texture of the same dimension.
    Another,
    /// A view of another dimension or kind.
    Unlike,
}

const WHY: [&str; 5] = ["showed nothing", "moved, not kept", "resized, not kept", "another texture", "unlike view"];

/// The stand-ins placed since the last line.
#[derive(Default)]
struct Count {
    total: u64,
    why: [u64; 5],
    /// Placed per format of the texture waited for.
    formats: BTreeMap<u32, u64>,
    /// The current second and what was placed in it; the most in one.
    second: u64,
    in_second: u64,
    most: u64,
}

impl Count {
    fn add(&mut self, now_ms: u64, why: Why, format: u32) {
        self.total += 1;
        self.why[why as usize] += 1;
        *self.formats.entry(format).or_default() += 1;
        let second = now_ms / 1000;
        if second != self.second {
            (self.second, self.in_second) = (second, 0);
        }
        self.in_second += 1;
        self.most = self.most.max(self.in_second);
    }

    fn text(&self) -> String {
        let why: Vec<String> = WHY.iter().zip(self.why).filter(|(_, n)| *n > 0).map(|(w, n)| format!("{w} {n}")).collect();
        let mut formats: Vec<(u32, u64)> = self.formats.iter().map(|(&f, &n)| (f, n)).collect();
        formats.sort_by_key(|&(f, n)| (std::cmp::Reverse(n), f));
        let formats: Vec<String> = formats.iter().take(6).map(|(f, n)| format!("{f}: {n}")).collect();
        format!("{} placed, at most {} in one second; {}; by DXGI format: {}", self.total, self.most, why.join(", "), formats.join(", "))
    }
}

/// A stand-in was placed in a slot waiting for a texture of `format`.
pub(crate) fn placed(why: Why, format: u32) {
    static COUNT: Mutex<Option<(Instant, Count)>> = Mutex::new(None);
    if !counting() {
        return;
    }
    let mut count = COUNT.lock().unwrap_or_else(|e| e.into_inner());
    let (since, count) = count.get_or_insert_with(|| (Instant::now(), Count::default()));
    count.add(crate::host::now_ms(), why, format);
    if since.elapsed().as_secs() >= 5 {
        tracing::info!(
            frame = crate::frame::current(),
            "texture stand-ins in {:.1} s (VICTORY_NEUTRAL_COUNT=1): {}",
            since.elapsed().as_secs_f64(),
            count.text()
        );
        (*since, *count) = (Instant::now(), Count::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stand_in_is_gray_unless_a_whole_colour_is_asked_for() {
        assert_eq!(parse_texel(None), [0x80; 4]);
        assert_eq!(parse_texel(Some("")), [0x80; 4]);
        assert_eq!(parse_texel(Some("ff00ff")), [0x80; 4]);
        assert_eq!(parse_texel(Some("+f00ff00")), [0x80; 4]);
        assert_eq!(parse_texel(Some("FF0000ff")), [0xff, 0, 0, 0xff]);
        assert_eq!(parse_texel(Some(" 00000000 ")), [0; 4]);
    }

    #[test]
    fn placements_are_summed_with_the_busiest_second() {
        let mut count = Count::default();
        for (ms, why, format) in [(100, Why::Nothing, 98), (900, Why::Another, 98), (1_100, Why::Another, 71), (1_200, Why::Another, 98), (1_300, Why::Nothing, 71)] {
            count.add(ms, why, format);
        }
        let text = count.text();
        assert_eq!(text, "5 placed, at most 3 in one second; showed nothing 2, another texture 3; by DXGI format: 98: 3, 71: 2");
    }
}
