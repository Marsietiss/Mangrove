use std::cell::Cell;
use std::fmt::Write as _;
use std::io::{ErrorKind, Write};
use std::path::Path;

use super::{Action, HWND, Page, open_page, refresh, status};

type Point = (f32, f32, f32);
type Slots = [Option<Point>; 5];

thread_local! {
    static SLOTS: Cell<Slots> = const { Cell::new([None; 5]) };
}

fn path() -> std::path::PathBuf {
    super::super::settings_path().with_file_name("mod-menu-spots.txt")
}

fn load(path: &Path) -> Result<Slots, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok([None; 5]),
        Err(err) => return Err(err.to_string()),
    };
    let mut slots = [None; 5];
    for (n, line) in text.lines().enumerate() {
        let err = || format!("Invalid saved spot on line {}.", n + 1);
        let Some((index, coords)) = line.split_once('=') else { return Err(err()) };
        let i = index.parse::<usize>().map_err(|_| err())?;
        let slot = slots.get_mut(i.checked_sub(1).ok_or_else(err)?).ok_or_else(err)?;
        let (x, y, Some(z)) = super::super::parse_teleport_coords(coords).map_err(|_| err())? else {
            return Err(err());
        };
        if slot.is_some() {
            return Err(err());
        }
        *slot = Some((x, y, z));
    }
    Ok(slots)
}

fn store(path: &Path, slot: usize, point: Point) -> Result<Slots, String> {
    let mut slots = load(path)?;
    *slots.get_mut(slot).ok_or("Unknown spot slot.")? = Some(point);
    let mut text = String::new();
    for (i, point) in slots.iter().enumerate() {
        if let Some((x, y, z)) = point {
            writeln!(text, "{}={x},{y},{z}", i + 1).unwrap();
        }
    }
    let dir = path.parent().ok_or("Saved spots directory is missing.")?;
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    temp.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    temp.persist(path).map_err(|e| e.error.to_string())?;
    Ok(slots)
}

pub(super) fn rows() -> Vec<(Action, String)> {
    let mut rows = Vec::new();
    let can_teleport = victory_core::teleport::is_hooked();
    for (i, point) in SLOTS.get().into_iter().enumerate() {
        if let Some((x, y, z)) = point {
            let label = if can_teleport {
                format!("Load spot {}  ·  ({x:.0}, {y:.0}, {z:.0})", i + 1)
            } else {
                format!("Unavailable  ·  spot {} needs the teleport hook", i + 1)
            };
            rows.push((Action::LoadSpot(i), label));
        }
        let verb = if point.is_some() { "Replace" } else { "Save" };
        rows.push((Action::StoreSpot(i), format!("{verb} spot {} with current position", i + 1)));
    }
    rows
}

pub(super) fn open(hwnd: HWND) {
    let slots = load(&path());
    SLOTS.set(slots.clone().unwrap_or([None; 5]));
    open_page(hwnd, Page::SavedSpots);
    if let Err(err) = slots {
        status(hwnd, &format!("Saved spots: {err}"));
    }
}

pub(super) fn save(hwnd: HWND, slot: usize) {
    let result = victory_core::teleport::live_pos()
        .ok_or_else(|| "Current position is unavailable. Enter the world first.".to_string())
        .and_then(|point| store(&path(), slot, point));
    match result {
        Ok(slots) => {
            SLOTS.set(slots);
            status(hwnd, &format!("Saved spot {}.", slot + 1));
            refresh(hwnd, false);
        }
        Err(err) => status(hwnd, &err),
    }
}

pub(super) fn teleport(hwnd: HWND, slot: usize) {
    let result = match SLOTS.get().get(slot).copied().flatten() {
        Some((x, y, z)) => super::super::trigger_teleport(x, y, Some(z)),
        None => Err("That slot is empty.".into()),
    };
    report_teleport(hwnd, result);
}

pub(super) fn report_teleport(hwnd: HWND, result: Result<Point, String>) {
    match result {
        Ok((x, y, z)) => status(hwnd, &format!("Teleport requested to ({x:.1}, {y:.1}, {z:.1}).")),
        Err(err) => status(hwnd, &err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_persist_and_replacing_one_keeps_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("spots.txt");
        assert_eq!(load(&path).unwrap(), [None; 5]);
        store(&path, 4, (16.0, 8.0, 3.0)).unwrap();
        store(&path, 0, (1.0, 2.0, 3.0)).unwrap();
        let slots = store(&path, 4, (9.0, 8.0, 7.0)).unwrap();
        assert_eq!(load(&path).unwrap(), slots);
        assert_eq!(slots[0], Some((1.0, 2.0, 3.0)));
        assert_eq!(slots[4], Some((9.0, 8.0, 7.0)));
        assert!(store(&path, 5, (1.0, 2.0, 3.0)).is_err());
    }
}
