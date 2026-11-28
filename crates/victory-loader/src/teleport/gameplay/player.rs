//! Local player controls via VIper's verified engine methods (4d25e17d, GPL-3.0-or-later).

use std::sync::Mutex;
use super::{Command, Feature, bindings, field, image_value, symbol, value};

pub(super) const SUPPORT: [(Feature, &[&str]); 4] = [
    (Feature::Heal, &["health_max", "health_set", "death_state", "entity_id", "revive_downed", "set_downed"]),
    (Feature::GodMode, &["damage_set", "damage_component", "damage_block", "damage_first", "damage_stride", "damage_types", "entity_id"]),
    (Feature::ClearWanted, &["wanted_clear"]),
    (Feature::NeverWanted, &["wanted_clear", "wanted_set_max", "wanted_max_rva"]),
];

struct GodState {
    entity: u32,
    previous: Vec<f32>,
}

static GOD: Mutex<Option<GodState>> = Mutex::new(None);
static WANTED: Mutex<Option<i32>> = Mutex::new(None);

fn entity_id(ped: *mut u8) -> Result<u32, String> {
    Ok(u32::from_le_bytes(field(ped as usize, value("entity_id")?)?))
}

pub(super) unsafe fn execute(command: Command, ped: *mut u8) -> Result<String, String> {
    // SAFETY: only a verified title tick with the live local ped can dispatch this.
    unsafe {
        match command {
            Command::Heal => {
                let state: unsafe extern "C" fn(u32) -> u8 = std::mem::transmute(symbol("death_state")?);
                let death = state(entity_id(ped)?);
                if death >= 5 {
                    return Err("The player is dying or dead.".into());
                }
                if death == 4 {
                    let revive: unsafe extern "C" fn(*mut u8) = std::mem::transmute(symbol("revive_downed")?);
                    let downed: unsafe extern "C" fn(*mut u8, u32) = std::mem::transmute(symbol("set_downed")?);
                    revive(ped);
                    downed(ped, 0);
                }
                let max: unsafe extern "C" fn(*mut u8) -> f32 = std::mem::transmute(symbol("health_max")?);
                let set: unsafe extern "C" fn(*mut u8, f32, u8) = std::mem::transmute(symbol("health_set")?);
                let health = max(ped);
                if !health.is_finite() || health <= 0.0 {
                    return Err("The player has no valid maximum health.".into());
                }
                set(ped, health, 1);
                Ok("Health refilled.".into())
            }
            Command::BodyArmor => {
                let item = u32::try_from(value("armor_item")?).map_err(|_| "Armor item does not fit its definition.")?;
                let base = bindings()?.base;
                let inv = super::super::cash::player_inventory(base, ped)?;
                super::super::cash::grant_item(base, inv, item, 1)?;
                Ok("Body armor queued. Use it from the game's inventory.".into())
            }
            Command::ToggleGodMode => god_mode(ped),
            Command::ClearWanted => {
                clear_wanted(ped)?;
                Ok("Wanted level cleared.".into())
            }
            Command::ToggleNeverWanted => never_wanted(ped),
            _ => unreachable!(),
        }
    }
}

unsafe fn clear_wanted(ped: *mut u8) -> Result<(), String> {
    // SAFETY: matched engine method, called on the title thread with its live player.
    unsafe {
        let clear: unsafe extern "C" fn(*mut u8) = std::mem::transmute(symbol("wanted_clear")?);
        clear(ped);
    }
    Ok(())
}

unsafe fn never_wanted(ped: *mut u8) -> Result<String, String> {
    let mut saved = WANTED.lock().unwrap_or_else(|err| err.into_inner());
    // SAFETY: the local bindings matched the title's wanted method.
    unsafe {
        let set: unsafe extern "C" fn(i32) = std::mem::transmute(symbol("wanted_set_max")?);
        if let Some(limit) = saved.take() {
            set(limit);
            return Ok("Never wanted disabled. Original cap restored.".into());
        }
        let current = i32::from_le_bytes(image_value("wanted_max_rva")?);
        if !(0..=6).contains(&current) {
            return Err("The wanted cap could not be verified.".into());
        }
        clear_wanted(ped)?;
        set(0);
        *saved = Some(current);
    }
    Ok("Never wanted enabled.".into())
}

unsafe fn god_mode(ped: *mut u8) -> Result<String, String> {
    let entity = entity_id(ped)?;
    let mut saved = GOD.lock().unwrap_or_else(|err| err.into_inner());
    let count = value("damage_types")?.min(64);
    if count == 0 {
        return Err("No verified damage types.".into());
    }

    // SAFETY: the matched setter makes the writes on the title's live ped.
    unsafe {
        let set: unsafe extern "C" fn(*mut u8, i32, f32) = std::mem::transmute(symbol("damage_set")?);
        if saved.as_ref().is_some_and(|state| state.entity == entity) {
            let old = saved.take().unwrap();
            for (i, amount) in old.previous.into_iter().enumerate() {
                set(ped, i as i32, amount);
            }
            return Ok("God mode disabled. Previous damage restored.".into());
        }
        // Once an actor is replaced, do not touch its old pointer.
        let get_component: unsafe extern "C" fn(u32) -> usize = std::mem::transmute(symbol("damage_component")?);
        let comp = get_component(entity);
        let block = if comp == 0 { 0 } else {
            usize::from_le_bytes(field(comp, value("damage_block")?)?)
        };
        let mut previous = vec![1.0; count];
        if block != 0 {
            let first = value("damage_first")?;
            let stride = value("damage_stride")?;
            for (i, amount) in previous.iter_mut().enumerate() {
                let offset = stride.checked_mul(i).and_then(|v| first.checked_add(v))
                    .ok_or("Invalid local damage layout.")?;
                *amount = f32::from_le_bytes(field(block, offset)?);
                if !amount.is_finite() {
                    return Err("The player's damage multipliers could not be verified.".into());
                }
            }
        }
        for i in 0..count {
            set(ped, i as i32, 0.0);
        }
        *saved = Some(GodState { entity, previous });
    }
    Ok("God mode enabled for the current character.".into())
}
