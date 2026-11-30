//! Typed trainer handlers, loaded from a build-specific local address file.

use std::collections::BTreeMap;
use std::sync::OnceLock;
use victory_core::teleport::gameplay::{self, Command, Feature};

mod world;
mod player;
mod weapons;
mod vehicles;
pub(super) mod cutscene;

#[derive(Default)]
struct Bindings {
    base: usize,
    size: usize,
    symbols: BTreeMap<String, usize>,
    values: BTreeMap<String, usize>,
    /// Lines whose bytes the running image does not have: rva, expected and
    /// found bytes (hex; "unreadable" when the page could not be read).
    mismatched: BTreeMap<String, (usize, String, String)>,
}
static BINDINGS: OnceLock<Bindings> = OnceLock::new();

fn hex(text: &str) -> Option<usize> {
    usize::from_str_radix(text.strip_prefix("0x").unwrap_or(text), 16).ok()
}

fn parse_symbols(
    text: &str,
    base: usize,
    size: usize,
    stamp: usize,
    mut read: impl FnMut(usize, &mut [u8]) -> bool,
) -> Bindings {
    let lines = || text.lines().map(|row| row.split('#').next().unwrap_or("").split_whitespace());
    let matches_build = lines().any(|mut fields| {
        let (Some("menu-build"), Some(time), Some(build_size), None) =
            (fields.next(), fields.next(), fields.next(), fields.next()) else { return false };
        hex(time) == Some(stamp) && hex(build_size) == Some(size)
    });
    if !matches_build {
        return Bindings::default();
    }
    let mut mismatched = BTreeMap::new();
    let symbols = lines().filter_map(|mut fields| {
        let (Some("menu-symbol"), Some(name), Some(rva), Some(bytes), None) =
            (fields.next(), fields.next(), fields.next(), fields.next(), fields.next()) else { return None };
        let rva = hex(rva.strip_prefix("image+")?)?;
        if bytes.len() < 16 || !bytes.is_ascii() || bytes.len() % 2 != 0 {
            return None;
        }
        let expected = (0..bytes.len())
            .step_by(2).map(|i| u8::from_str_radix(&bytes[i..i+2], 16))
            .collect::<Result<Vec<_>, _>>().ok()?;
        if rva.checked_add(expected.len())? > size {
            return None;
        }
        let mut actual = vec![0u8; expected.len()];
        let address = base.checked_add(rva)?;
        let readable = read(address, &mut actual);
        if !readable || actual != expected {
            let found = if readable { actual.iter().map(|b| format!("{b:02x}")).collect() } else { "unreadable".into() };
            mismatched.insert(name.to_string(), (rva, bytes.to_ascii_lowercase(), found));
            return None;
        }
        Some((name.to_string(), address))
    }).collect();
    let values = lines().filter_map(|mut fields| {
        let (Some("menu-value"), Some(key), Some(value), None) =
            (fields.next(), fields.next(), fields.next(), fields.next()) else { return None };
        Some((key.to_string(), hex(value)?))
    }).collect();
    Bindings { base, size, symbols, values, mismatched }
}

pub(super) fn read(address: usize, bytes: &mut [u8]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut copied = 0;
    // SAFETY: destination is writable. An unreadable source fails the copy.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(), address as *const _, bytes.as_mut_ptr().cast(), bytes.len(), &mut copied,
        )
    };
    ok != 0 && copied == bytes.len()
}

pub(super) fn configure(base: usize, size: usize, cash_verified: bool) {
    let Some(profile) = victory_core::teleport::address_paths().iter()
        .find_map(|p| std::fs::read_to_string(p).ok()) else { return };
    let mut dos = [0u8; 0x40];
    if size < dos.len() || !read(base, &mut dos) || &dos[..2] != b"MZ" {
        return;
    }
    let pe = u32::from_le_bytes(dos[0x3c..].try_into().unwrap()) as usize;
    let mut header = [0u8; 12];
    if pe + header.len() > size || !read(base + pe, &mut header) || &header[..4] != b"PE\0\0" {
        return;
    }
    let stamp = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
    let bindings = parse_symbols(&profile, base, size, stamp, read);
    for (feature, keys) in world::SUPPORT.into_iter().chain(player::SUPPORT).chain(vehicles::SUPPORT) {
        if keys.iter().all(|&name| bindings.has(name)) {
            gameplay::enable(feature);
        }
    }
    if cash_verified {
        if bindings.values.contains_key("armor_item") {
            gameplay::enable(Feature::Armor);
        }
        for (feature, keys) in weapons::SUPPORT {
            if keys.iter().all(|&name| bindings.has(name)) {
                gameplay::enable(feature);
            }
        }
    }
    tracing::info!(checked = bindings.symbols.len(), mismatched = bindings.mismatched.len(), "mod menu: local gameplay bindings");
    for (name, (rva, expected, found)) in &bindings.mismatched {
        tracing::warn!(
            name,
            at = format_args!("image+{rva:#x}"),
            expected,
            found,
            "local address line does not match the running title (patched by us, or another build): left out"
        );
    }
    let _ = BINDINGS.set(bindings);
}

impl Bindings {
    fn has(&self, key: &str) -> bool {
        self.symbols.contains_key(key) || self.values.contains_key(key)
    }
}

fn bindings() -> Result<&'static Bindings, String> {
    BINDINGS.get().ok_or_else(|| "Local gameplay bindings are missing.".into())
}

fn symbol(key: &str) -> Result<usize, String> {
    bindings()?.symbols.get(key).copied()
        .ok_or_else(|| format!("Local binding unavailable: {key}."))
}

fn value(key: &str) -> Result<usize, String> {
    bindings()?.values.get(key).copied()
        .ok_or_else(|| format!("Local value unavailable: {key}."))
}

fn image_value<const N: usize>(key: &str) -> Result<[u8; N], String> {
    let rva = value(key)?;
    let b = bindings()?;
    if rva.checked_add(N).is_none_or(|end| end > b.size) {
        return Err(format!("Local value outside the title image: {key}."));
    }
    field(b.base, rva)
}

fn field<const N: usize>(address: usize, offset: usize) -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    if address.checked_add(offset).is_some_and(|at| read(at, &mut bytes)) {
        Ok(bytes)
    } else {
        Err("The title object could not be read.".into())
    }
}

#[repr(C)]
struct NativeContext {
    args: *mut u64,
    result: *mut u64,
    arg_count: u32,
    result_count: u32,
}

const _: () = assert!(size_of::<NativeContext>() == 24);

/// Invoke only a checked handler for which this call site knows the slot ABI.
unsafe fn native(key: &str, args: &mut [u64], result_count: u32) -> Result<[u64; 8], String> {
    let address = symbol(key)?;
    let mut result = [0; 8];
    let mut context = NativeContext {
        args: args.as_mut_ptr(),
        result: result.as_mut_ptr(),
        arg_count: args.len() as u32,
        result_count,
    };
    // SAFETY: the caller knows the handler ABI; its address matched the local build.
    let handler: unsafe extern "C" fn(*mut NativeContext) = unsafe { std::mem::transmute(address) };
    unsafe { handler(&mut context) };
    Ok(result)
}

pub(super) unsafe fn execute(command: Command, ped: *mut u8) -> Result<String, String> {
    if !gameplay::available(command.feature()) {
        return Err("The local gameplay binding is unavailable.".into());
    }
    // SAFETY: called only from the validated title-thread hook.
    unsafe {
        match command.feature() {
            Feature::Weather | Feature::Traffic | Feature::Parked => world::execute(command),
            Feature::Weapons | Feature::InfiniteAmmo | Feature::RefillAmmo => weapons::execute(command, ped),
            Feature::VehicleSpawn | Feature::VehicleRepair | Feature::VehicleUpright => vehicles::execute(command, ped),
            _ => player::execute(command, ped),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teleport_gameplay_addresses_require_build_and_matching_code() {
        let mut image = [0u8; 32];
        image[8..16].copy_from_slice(b"AZBYCXDW");
        let profile = "menu-build 1234 20\nmenu-symbol valid image+8 415a425943584457\nmenu-symbol mismatch image+8 0000000000000000";
        let read_fixture = |at: usize, out: &mut [u8]| {
            out.copy_from_slice(&image[at..at + out.len()]);
            true
        };
        let found = parse_symbols(profile, 0, image.len(), 0x1234, read_fixture);
        assert_eq!(found.symbols.len(), 1);
        assert_eq!(found.symbols["valid"], 8);
        assert!(parse_symbols(profile, 0, image.len(), 0x1235, read_fixture).symbols.is_empty());
        // The mismatch is kept with what was found.
        assert_eq!(
            found.mismatched["mismatch"],
            (8, "0000000000000000".to_string(), "415a425943584457".to_string())
        );
    }
}
