//! Weather and persistent traffic caps, using the VIper world ABI
//! (viper-community/viper at 4d25e17d, GPL-3.0-or-later).

use super::{Command, Feature, native, symbol};

pub(super) const SUPPORT: [(Feature, &[&str]); 3] = [
    (Feature::Weather, &["weather_index", "weather_reset", "weather_set", "weather_clear"]),
    (Feature::Traffic, &["traffic_cap", "traffic_reset"]),
    (Feature::Parked, &["parked_cap", "parked_reset"]),
];

fn joaat(name: &str) -> u32 {
    let mut hash = 0u32;
    for byte in name.bytes() {
        hash = hash.wrapping_add(u32::from(byte.to_ascii_lowercase()));
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
    }
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash.wrapping_add(hash << 15)
}

pub(super) unsafe fn execute(command: Command) -> Result<String, String> {
    // SAFETY: the invoked addresses passed the build/signature checks, and the
    // world commands use the borrowed game thread without script-owned state.
    unsafe {
        match command {
            Command::Weather(Some(name)) => {
                let index: unsafe extern "C" fn(u32) -> i32 = std::mem::transmute(symbol("weather_index")?);
                let reset: unsafe extern "C" fn(u8) = std::mem::transmute(symbol("weather_reset")?);
                let set: unsafe extern "C" fn(u32, u8) = std::mem::transmute(symbol("weather_set")?);
                let i = index(joaat(name));
                if i < 0 {
                    return Err("This weather is unavailable on the title.".into());
                }
                reset(1);
                set(i as u32, 0);
                Ok(format!("Weather set to {name}."))
            }
            Command::Weather(None) => {
                let clear: unsafe extern "C" fn() = std::mem::transmute(symbol("weather_clear")?);
                clear();
                Ok("Natural weather restored.".into())
            }
            Command::Traffic(cap) => density(cap, "traffic_cap", "traffic_reset"),
            Command::Parked(cap) => density(cap, "parked_cap", "parked_reset"),
            _ => unreachable!(),
        }
    }
}

unsafe fn density(cap: Option<u8>, set: &str, reset: &str) -> Result<String, String> {
    // SAFETY: the verified density handlers take one float slot or no arguments.
    unsafe {
        match cap {
            Some(p) if p <= 100 => {
                let density = f32::from(p) / 100.0;
                native(set, &mut [u64::from(density.to_bits())], 0)?;
                Ok(format!("Traffic cap set to {p}%."))
            }
            None => {
                native(reset, &mut [], 0)?;
                Ok("Default traffic restored.".into())
            }
            Some(_) => Err("Traffic density is out of range.".into()),
        }
    }
}
