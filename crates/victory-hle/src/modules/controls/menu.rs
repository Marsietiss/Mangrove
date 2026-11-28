use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use toml_edit::{Array, DocumentMut, Item, Table, TableLike, Value};
use victory_gpu::modmenu::{BindingRow, ControlsMenu, MouseSettings};

use super::{Controls, Layout, Look, OUTPUTS, Pulse, Settings, key_code, key_name};
use crate::modules::gameinput::{cursor, edit_controls};

static PATH: OnceLock<PathBuf> = OnceLock::new();
static SAVED: Mutex<Option<Settings>> = Mutex::new(None);
const DISABLED: &str = "Keyboard and mouse controls are disabled in victory.toml.";

pub fn configure_menu(path: &Path) -> std::io::Result<()> {
    let _ = PATH.set(path.canonicalize().or_else(|_| std::path::absolute(path))?);
    victory_gpu::modmenu::register_controls(&Editor);
    Ok(())
}

struct Editor;

impl ControlsMenu for Editor {
    fn bindings(&self, vehicle: bool) -> Option<Vec<BindingRow>> {
        edit_controls(|c, _| {
            let layout = if vehicle { &c.s.vehicle } else { &c.s.on_foot };
            OUTPUTS.iter().map(|&(action, output)| BindingRow {
                action,
                keys: layout.0.iter().filter(|(_, outputs)| outputs.contains(&output))
                    .map(|(&vk, _)| (vk, key_name(vk))).collect(),
            }).collect()
        })
    }

    fn rebind(&self, vehicle: bool, action: usize, old: Option<u8>, new: u8) -> Result<(), String> {
        edit_controls(|c, _| rebind(c, vehicle, action, old, new)).ok_or(DISABLED.to_string())?
    }

    fn reset_bindings(&self) -> Result<(), String> {
        edit_controls(|c, _| {
            let defaults = Settings::default();
            c.s.on_foot = defaults.on_foot;
            c.s.vehicle = defaults.vehicle;
            clear_input(c);
        }).ok_or_else(|| DISABLED.into())
    }

    fn mouse(&self) -> Option<MouseSettings> {
        edit_controls(|c, _| MouseSettings {
            sensitivity: c.s.sensitivity,
            y_scale: c.s.y_scale,
            invert_y: c.s.invert_y,
            capture: c.s.capture,
        })
    }

    fn set_mouse(&self, mouse: MouseSettings) -> Result<(), String> {
        if [mouse.sensitivity, mouse.y_scale].iter().any(|v| !(0.01..=100.0).contains(v)) {
            return Err("Mouse sensitivity and Y scale must be between 0.01 and 100.".into());
        }
        edit_controls(|c, counts| {
            if mouse.capture != c.s.capture {
                cursor::ENABLED.store(mouse.capture, std::sync::atomic::Ordering::Relaxed);
                if !mouse.capture {
                    cursor::release();
                }
            }
            c.s.sensitivity = mouse.sensitivity;
            c.s.y_scale = mouse.y_scale;
            c.s.invert_y = mouse.invert_y;
            c.s.capture = mouse.capture;
            c.look = Look::default();
            counts.drain();
        }).ok_or_else(|| DISABLED.into())
    }

    fn save(&self) -> Result<PathBuf, String> {
        let path = PATH.get().ok_or("No controls configuration file was selected.")?;
        let mut saved = SAVED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = edit_controls(|c, _| c.s.clone()).ok_or(DISABLED)?;
        let before = saved.get_or_insert_with(super::settings);
        if *before != current {
            save(path, before, &current).map_err(|e| format!("{}: {e}", path.display()))?;
            *before = current;
        }
        Ok(path.clone())
    }
}

fn rebind(c: &mut Controls, vehicle: bool, action: usize, old: Option<u8>, new: u8) -> Result<(), String> {
    let &(_, output) = OUTPUTS.get(action).ok_or("Unknown control action.")?;
    if key_code(&key_name(new)) != Some(new) {
        return Err("That key cannot be bound. Try another key or mouse button.".into());
    }
    let layout = if vehicle { &mut c.s.vehicle } else { &mut c.s.on_foot };
    if let Some(old) = old
        && old != new
        && let Some(outputs) = layout.0.get_mut(&old)
    {
        outputs.retain(|&o| o != output);
        if outputs.is_empty() {
            layout.0.remove(&old);
        }
    }
    let outputs = layout.0.entry(new).or_default();
    if !outputs.contains(&output) {
        outputs.push(output);
    }
    clear_input(c);
    Ok(())
}

fn clear_input(c: &mut Controls) {
    c.derived = c.derive(c.held.iter().copied());
    c.latched = 0;
    c.latched_triggers = (false, false);
    c.wheel.clear();
    c.pulse = Pulse::Idle;
    c.toggle_capture = false;
}

fn table<'a>(parent: &'a mut dyn TableLike, key: &str) -> Result<&'a mut dyn TableLike, String> {
    if !parent.contains_key(key) {
        if parent.is_dotted() {
            let mut child = Table::new();
            child.set_dotted(true);
            parent.insert(key, Item::Table(child));
        } else {
            parent.insert(key, Item::Table(Table::new()));
        }
    }
    parent.get_mut(key).and_then(Item::as_table_like_mut)
        .ok_or_else(|| format!("{key} must be a TOML table"))
}

fn write_value(table: &mut dyn TableLike, key: &str, mut value: Value) {
    if let Some(existing) = table.get_mut(key).and_then(Item::as_value_mut) {
        *value.decor_mut() = existing.decor().clone();
        *existing = value;
    } else {
        table.insert(key, Item::Value(value));
    }
}

fn write_layout(table: &mut dyn TableLike, before: &Layout, after: &Layout) {
    let keys: std::collections::BTreeSet<_> = before.0.keys().chain(after.0.keys()).copied().collect();
    for vk in keys {
        let (old, new) = (before.outputs(vk), after.outputs(vk));
        if old == new {
            continue;
        }
        // The loader applies aliases in sorted order. Update the effective one.
        let name = table.iter().map(|(name, _)| name)
            .filter(|name| key_code(name) == Some(vk))
            .max().map_or_else(|| key_name(vk), str::to_owned);
        let outputs: Vec<_> = new.iter()
            .map(|output| OUTPUTS.iter().find(|(_, o)| output == o).unwrap().0)
            .collect();
        if let Some(array) = table.get_mut(&name).and_then(Item::as_array_mut) {
            // An empty output is ignored by the loader. Keep slots with
            // formatting or comments when an action is removed.
            for i in 0..array.len() {
                let output = outputs.get(i).copied().unwrap_or("");
                if array.get(i).and_then(Value::as_str) != Some(output) {
                    array.replace(i, output);
                }
            }
            for &output in outputs.iter().skip(array.len()) {
                array.push(output);
            }
        } else {
            let value = match outputs.as_slice() {
                [] => Value::from(""),
                [only] => Value::from(*only),
                _ => Value::Array(outputs.into_iter().collect::<Array>()),
            };
            write_value(table, &name, value);
        }
    }
}

fn update(document: &mut DocumentMut, before: &Settings, after: &Settings) -> Result<(), String> {
    let controls = table(document.as_table_mut(), "controls")?;
    for (name, value) in [
        ("mouse_sensitivity", (before.sensitivity != after.sensitivity)
            .then(|| Value::from(f64::from(after.sensitivity)))),
        ("mouse_y_scale", (before.y_scale != after.y_scale)
            .then(|| Value::from(f64::from(after.y_scale)))),
        ("mouse_invert_y", (before.invert_y != after.invert_y).then(|| Value::from(after.invert_y))),
        ("mouse_capture", (before.capture != after.capture).then(|| Value::from(after.capture))),
    ] {
        if let Some(value) = value {
            write_value(controls, name, value);
        }
    }
    for (name, old, new) in [
        ("on_foot", &before.on_foot, &after.on_foot),
        ("vehicle", &before.vehicle, &after.vehicle),
    ] {
        if old != new {
            write_layout(table(controls, name)?, old, new);
        }
    }
    Ok(())
}

fn save(path: &Path, before: &Settings, after: &Settings) -> Result<(), String> {
    let original = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e.to_string()),
    };
    let mut document: DocumentMut = original.as_deref().unwrap_or("").parse()
        .map_err(|e: toml_edit::TomlError| e.to_string())?;
    update(&mut document, before, after)?;
    let written = document.to_string();
    let checked: toml::Table = toml::from_str(&written).map_err(|e| format!("Cannot save TOML: {e}"))?;
    let controls = checked.get("controls").and_then(toml::Value::as_table).ok_or("Missing [controls].")?;
    Settings::parse(controls)?;
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or("Missing config directory.")?)
        .map_err(|e| e.to_string())?;
    file.write_all(written.as_bytes()).map_err(|e| e.to_string())?;
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    if let Some(original) = original {
        if std::fs::read_to_string(path).map_err(|e| e.to_string())? != original {
            return Err("The config changed while saving. Try Save again.".into());
        }
        file.persist(path).map_err(|e| e.error.to_string())?;
    } else {
        file.persist_noclobber(path).map_err(|e| e.error.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::controls::{Counts, Output};

    fn settings_from(text: &str) -> Settings {
        let table: toml::Table = toml::from_str(text).unwrap();
        Settings::parse(table["controls"].as_table().unwrap()).unwrap()
    }

    #[test]
    fn rebinds_live_without_moving_other_actions_or_alternate_keys() {
        let mut c = Controls::new(Settings::default());
        let action = OUTPUTS.iter().position(|&(n, _)| n == "ToggleVehicle").unwrap();
        rebind(&mut c, false, action, Some(b'F'), b'H').unwrap();
        assert_eq!(c.s.on_foot.outputs(b'F'), [OUTPUTS[3].1]);
        assert_eq!(c.s.on_foot.outputs(b'G'), [Output::ToggleVehicle]);
        assert_eq!(c.s.on_foot.outputs(b'H'), [Output::ToggleVehicle]);
        assert!(c.s.vehicle.outputs(b'F').contains(&Output::ToggleVehicle));

        let counts = Counts::default();
        c.feed(b"F", &counts);
        assert!(!c.vehicle);
        c.feed(b"H", &counts);
        assert!(c.vehicle);
    }

    #[test]
    fn saves_bindings_and_mouse_with_comments_and_aliases_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("victory.toml");
        let original = concat!(
            "# configuration\n[paths]\ndata_dir = 'saves' # keep this\n\n",
            "[controls]\nmouse_capture = true # capture note\nmouse_carry = false\n\n",
            "[controls.on_foot]\nShift = 'A' # alias\n",
            "LShift = 'X' # earlier spelling\n",
            "F = [\n  'Y', # pad action\n  'ToggleVehicle', # layout action\n]\n",
            "# end\n",
        );
        std::fs::write(&path, original).unwrap();
        let before = settings_from(original);
        let mut c = Controls::new(before.clone());
        let action = OUTPUTS.iter().position(|&(n, _)| n == "ToggleVehicle").unwrap();
        rebind(&mut c, false, action, Some(b'F'), b'H').unwrap();
        rebind(&mut c, false, 0, Some(0xA0), b'J').unwrap();
        c.s.capture = false;
        c.s.sensitivity = 1.25;
        save(&path, &before, &c.s).unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        for snippet in [
            "# configuration\n[paths]\ndata_dir = 'saves' # keep this",
            "mouse_capture = false # capture note",
            "mouse_carry = false",
            "LShift = 'X' # earlier spelling",
            "# alias",
            "# pad action",
            "# layout action",
            "# end",
        ] {
            assert!(written.contains(snippet), "{snippet} missing from {written}");
        }
        assert_eq!(settings_from(&written), c.s);
    }

    #[test]
    fn creates_missing_config_and_keeps_inline_tables_valid() {
        let dir = tempfile::tempdir().unwrap();
        for initial in [None, Some("controls = { mouse_invert_y = true } # inline\n")] {
            let path = dir.path().join(if initial.is_some() { "inline.toml" } else { "new.toml" });
            if let Some(initial) = initial {
                std::fs::write(&path, initial).unwrap();
            }
            let before = initial.map_or_else(Settings::default, settings_from);
            let mut c = Controls::new(before.clone());
            rebind(&mut c, true, 0, Some(0xA0), b'Z').unwrap();
            save(&path, &before, &c.s).unwrap();
            let written = std::fs::read_to_string(&path).unwrap();
            assert_eq!(settings_from(&written), c.s);
            if initial.is_some() {
                assert!(written.contains("# inline"));
            }
        }
    }
}
