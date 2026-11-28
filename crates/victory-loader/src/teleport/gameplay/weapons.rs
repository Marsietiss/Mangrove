//! Checked inventory requests and ammo handlers, based on VIper 4d25e17d
//! (GPL-3.0-or-later). Handler addresses and layout values are local.

use std::sync::Mutex;
use super::{Command, Feature, bindings, field, native, symbol, value};
use super::super::cash;

pub(super) const SUPPORT: [(Feature, &[&str]); 3] = [
    (Feature::Weapons, &[
        "find_weapon_info", "can_add_weapon", "add_weapon", "inventory_query",
        "weapon_a", "weapon_b", "weapon_request_size", "weapon_callback_size",
        "weapon_hash_field", "weapon_reason_field", "weapon_ammo_field",
        "weapon_slot_field", "weapon_reason", "weapon_slot_none",
    ]),
    (Feature::InfiniteAmmo, &["clip_infinite", "reserve_infinite", "inventory_query"]),
    (Feature::RefillAmmo, &[
        "entity_handle", "held_weapon", "find_item", "ammo_type", "ammo_max",
        "item_key", "inventory_query",
    ]),
];

#[repr(align(16))]
struct Block([u8; 256]);

static INFINITE: Mutex<Option<(usize, bool)>> = Mutex::new(None);

pub(super) unsafe fn execute(command: Command, ped: *mut u8) -> Result<String, String> {
    let base = bindings()?.base;
    // SAFETY: dispatch came from the verified hook; all supported weapons operations
    // require the verified inventory ABI and a live local ped.
    let inventory = unsafe { cash::player_inventory(base, ped)? };
    let query = inventory.checked_add(value("inventory_query")?).ok_or("Invalid inventory query.")?;
    unsafe {
        match command {
            Command::GiveWeapons(which) => give(query, which),
            Command::ToggleInfiniteAmmo => {
                let mut saved = INFINITE.lock().unwrap_or_else(|e| e.into_inner());
                let on = *saved != Some((inventory, true));
                let clip: unsafe extern "C" fn(usize, u8) = std::mem::transmute(symbol("clip_infinite")?);
                let reserve: unsafe extern "C" fn(usize, u8) = std::mem::transmute(symbol("reserve_infinite")?);
                clip(query, u8::from(on));
                reserve(query, u8::from(on));
                *saved = Some((inventory, on));
                Ok(if on { "Infinite ammo enabled." } else { "Infinite ammo disabled." }.into())
            }
            Command::RefillAmmo => refill(base, ped, inventory, query),
            _ => unreachable!(),
        }
    }
}

unsafe fn give(query: usize, which: Option<u8>) -> Result<String, String> {
    let names: &[&str] = match which {
        None => &["weapon_a", "weapon_b"],
        Some(0) => &["weapon_a"],
        Some(1) => &["weapon_b"],
        _ => return Err("Unknown weapon preset.".into()),
    };
    let req_size = value("weapon_request_size")?;
    let callback_size = value("weapon_callback_size")?;
    if !(1..=256).contains(&req_size) || !(1..=256).contains(&callback_size) {
        return Err("Invalid local weapon request layout.".into());
    }
    // SAFETY: every method below matched the local inventory ABI and the request
    // buffers are stack-owned for the duration of the game's transaction call.
    unsafe {
        let find: unsafe extern "C" fn(u32) -> usize = std::mem::transmute(symbol("find_weapon_info")?);
        let can_add: unsafe extern "C" fn(usize, usize, u8) -> bool = std::mem::transmute(symbol("can_add_weapon")?);
        let add: unsafe extern "C" fn(usize, *mut u32, *const u8, *mut u8) =
            std::mem::transmute(symbol("add_weapon")?);
        let mut accepted = 0;
        for name in names {
            let hash = u32::try_from(value(name)?).map_err(|_| "Invalid weapon hash.")?;
            let info = find(hash);
            if info == 0 || !can_add(query, info, 0) {
                continue;
            }
            let mut request = Block([0; 256]);
            for (field_name, raw) in [
                ("weapon_hash_field", hash),
                ("weapon_reason_field", u32::try_from(value("weapon_reason")?).map_err(|_| "Invalid pickup reason.")?),
                ("weapon_ammo_field", 125),
                ("weapon_slot_field", u32::try_from(value("weapon_slot_none")?).map_err(|_| "Invalid slot value.")?),
            ] {
                let offset = value(field_name)?;
                request.0[..req_size].get_mut(offset..offset.saturating_add(4))
                    .ok_or("Invalid weapon request field.")?.copy_from_slice(&raw.to_le_bytes());
            }
            let mut callback = Block([0; 256]);
            let mut transaction = 0;
            add(query, &mut transaction, request.0.as_ptr(), callback.0.as_mut_ptr());
            if transaction != 0 {
                accepted += 1;
            }
        }
        if accepted == 0 {
            return Err("No weapon accepted. Check carry slots and the configured models.".into());
        }
        Ok(format!("Queued {accepted} of {} weapons.", names.len()))
    }
}

unsafe fn refill(base: usize, ped: *mut u8, inventory: usize, query: usize) -> Result<String, String> {
    // SAFETY: local bindings define a live ped's script handle, held weapon
    // and four-word inventory key. The title owns reserve-ammo transactions.
    unsafe {
        let handle_for: unsafe extern "C" fn(*mut u8, *mut [u64; 2], i32) =
            std::mem::transmute(symbol("entity_handle")?);
        let mut handle = [0; 2];
        handle_for(ped, &mut handle, 2);
        if handle[0] == 0 {
            return Err("The local player has no script handle.".into());
        }
        let mut held = 0u32;
        let ok = native("held_weapon", &mut [handle[0], handle[1], (&mut held as *mut u32) as u64, 0, 0], 1)?[0];
        if ok == 0 || held == 0 {
            return Err("Equip a weapon first.".into());
        }
        let find: unsafe extern "C" fn(usize, *const u32, *mut i32, *mut i32) -> usize =
            std::mem::transmute(symbol("find_item")?);
        let item = find(query, &held, &mut -1, &mut -1);
        if item == 0 {
            return Err("The held weapon has no inventory item.".into());
        }
        let key_bytes: [u8; 16] = field(item, value("item_key")?)?;
        let key = std::array::from_fn::<_, 4, _>(|i| {
            let offset = (i ^ 1) * 4;
            u32::from_le_bytes(key_bytes[offset..offset + 4].try_into().unwrap())
        });
        let ammo = native("ammo_type", &mut [handle[0], handle[1], key.as_ptr() as u64], 1)?[0] as u32;
        let mut max = 0i32;
        let ok = native("ammo_max", &mut [handle[0], handle[1], (&mut max as *mut i32) as u64, u64::from(held)], 1)?[0];
        if ammo == 0 || max <= 0 || ok == 0 {
            return Err("The held weapon has no verified reserve ammo capacity.".into());
        }
        let have = cash::item_count(base, inventory, ammo);
        let amount = (max as u32).saturating_sub(have);
        if amount == 0 {
            return Ok("Reserve ammo is full.".into());
        }
        cash::grant_item(base, inventory, ammo, amount)?;
        Ok("Reserve ammo refill queued.".into())
    }
}
