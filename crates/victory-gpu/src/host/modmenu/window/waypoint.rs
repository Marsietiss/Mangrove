//! Read the map marker using the same getter and slot layout as VIper
//! (GPL-3.0-or-later, commit 4d25e17d). All image and field offsets are local.

use std::sync::OnceLock;

use crate::host::modmenu::memory;

struct Layout {
    getter: usize,
    blip: usize,
    set: usize,
    x: usize,
    y: usize,
}

impl Layout {
    fn parse(text: &str) -> Option<Self> {
        let fields: Vec<_> = text.lines().find_map(|line| {
            let mut words = line.split('#').next()?.split_whitespace();
            (words.next()? == "menu-waypoint").then(|| words.collect())
        })?;
        let [getter, blip, set, x, y] = fields[..] else { return None };
        let hex = |s: &str| usize::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).ok();
        let field = |s| hex(s).filter(|&n| n <= 4096);
        Some(Self {
            getter: hex(getter.strip_prefix("image+")?)?,
            blip: field(blip)?,
            set: field(set)?,
            x: field(x)?,
            y: field(y)?,
        })
    }
}

fn layout() -> Option<&'static Layout> {
    static LAYOUT: OnceLock<Option<Layout>> = OnceLock::new();
    LAYOUT.get_or_init(|| {
        victory_core::teleport::address_paths().iter().find_map(|p| {
            std::fs::read_to_string(p).ok()
        }).and_then(|text| Layout::parse(&text))
    }).as_ref()
}

fn read<const N: usize>(at: usize) -> Option<[u8; N]> {
    let mut out = [0; N];
    memory::read_title(at, &mut out).is_empty().then_some(out)
}

fn manager_pointer_slot(base: usize, size: usize, getter: usize, instruction: [u8; 8]) -> Option<usize> {
    // mov rax, [rip + disp32]; ret.
    if instruction[..3] != [0x48, 0x8b, 0x05] || instruction[7] != 0xc3 {
        return None;
    }
    let disp = i32::from_le_bytes(instruction[3..7].try_into().ok()?);
    let slot = getter.checked_add(7)?.checked_add_signed(disp as isize)?;
    (slot.checked_add(size_of::<usize>())? <= size).then(|| base.checked_add(slot)).flatten()
}

pub(super) fn position() -> Result<(f32, f32), String> {
    if !victory_core::teleport::is_hooked() {
        return Err("enable VICTORY_CONTROL_WRITE=1 on the supported build".into());
    }
    let layout = layout().ok_or("map waypoint binding missing")?;
    let (base, size) = memory::image().ok_or("title image unavailable")?;
    let slot = (|| {
        if layout.getter.checked_add(8)? > size {
            return None;
        }
        let instruction = read(base.checked_add(layout.getter)?)?;
        manager_pointer_slot(base, size, layout.getter, instruction)
    })().ok_or("map waypoint getter signature differs")?;
    let mgr = usize::from_le_bytes(read(slot).ok_or("cannot read waypoint manager")?);
    if mgr == 0 {
        return Err("set a map waypoint first".into());
    }
    let (blip, set, x, y) = (|| {
        Some((
            usize::from_le_bytes(read(mgr.checked_add(layout.blip)?)?),
            u8::from_le_bytes(read(mgr.checked_add(layout.set)?)?),
            f32::from_le_bytes(read(mgr.checked_add(layout.x)?)?),
            f32::from_le_bytes(read(mgr.checked_add(layout.y)?)?),
        ))
    })().ok_or("map waypoint memory unreadable")?;
    if blip == 0 && set == 0 {
        return Err("set a map waypoint first".into());
    }
    if !x.is_finite() || !y.is_finite() || x.abs().max(y.abs()) > 130_000.0 {
        return Err("map waypoint coordinates are invalid".into());
    }
    Ok((x, y))
}

pub(super) fn label() -> String {
    match position() {
        Ok((x, y)) => format!("Teleport to map waypoint  ·  ({x:.0}, {y:.0})"),
        Err(reason) => format!("Unavailable  ·  {reason}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waypoint_getter_requires_a_matching_read_inside_the_image() {
        let raw = [0x48, 0x8b, 0x05, 0x09, 0, 0, 0, 0xc3];
        assert_eq!(manager_pointer_slot(0x1000, 0x100, 0x10, raw), Some(0x1020));
        assert_eq!(manager_pointer_slot(0x1000, 0x20, 0x10, raw), None);
        assert_eq!(manager_pointer_slot(0x1000, 0x100, 0x10, [0; 8]), None);
        assert!(Layout::parse("menu-waypoint image+0x100 8 20 14 18").is_some());
        assert!(Layout::parse("menu-waypoint image+0x100 8 2010 14 18").is_none());
    }
}
