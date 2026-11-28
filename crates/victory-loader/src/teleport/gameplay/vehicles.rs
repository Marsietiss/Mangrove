//! Stock spawn cheat and vehicle engine operations, from the independently
//! checked VIper layout (4d25e17d, GPL-3.0-or-later).

use super::{Command, Feature, bindings, field, symbol, value};

pub(super) const SUPPORT: [(Feature, &[&str]); 3] = [
    (Feature::VehicleSpawn, &[
        "vehicle_spawn", "model_lookup", "invalid_model", "model_type", "model_mask",
        "vehicle_type", "vehicle_a", "vehicle_b", "vehicle_c",
    ]),
    (Feature::VehicleRepair, &[
        "current_vehicle_ped_component", "vehicle_from_id", "entity_id", "vehicle_info",
        "vehicle_info_flags", "vehicle_info_seated", "vehicle_info_id",
        "repair_vehicle", "vehicle_parts_health", "vehicle_parts_count", "vehicle_parts_list",
        "vehicle_part_stride", "vehicle_part_restore", "vehicle_drawable", "shader_params", "shader_dirt",
    ]),
    (Feature::VehicleUpright, &[
        "current_vehicle_ped_component", "vehicle_from_id", "entity_id", "vehicle_info",
        "vehicle_info_flags", "vehicle_info_seated", "vehicle_info_id",
        "vehicle_set_heading", "vehicle_heading_slot", "vehicle_forward", "vehicle_ground",
    ]),
];

fn pointer(object: usize, key: &str) -> Result<usize, String> {
    Ok(usize::from_le_bytes(field(object, value(key)?)?))
}

fn tagged_u32(key: &str) -> Result<u32, String> {
    u32::try_from(value(key)?).map_err(|_| format!("Invalid local value for {key}."))
}

pub(super) unsafe fn execute(command: Command, ped: *mut u8) -> Result<String, String> {
    // SAFETY: the caller is inside the checked game hook with a live local ped.
    unsafe {
        match command {
            Command::SpawnVehicle(i) => spawn(i),
            Command::RepairVehicle => repair(current(ped)?),
            Command::FlipVehicle => flip(current(ped)?),
            _ => unreachable!(),
        }
    }
}

unsafe fn spawn(index: u8) -> Result<String, String> {
    let key = ["vehicle_a", "vehicle_b", "vehicle_c"]
        .get(usize::from(index)).ok_or("Unknown vehicle preset.")?;
    let hash = u64::try_from(value(key)?).map_err(|_| "Invalid model hash.")?;
    let invalid = tagged_u32("invalid_model")?;
    // SAFETY: the stock spawn function and model lookup matched the local profile.
    unsafe {
        let lookup: unsafe extern "C" fn(u64, *mut u32, u8) -> usize =
            std::mem::transmute(symbol("model_lookup")?);
        let mut id = invalid;
        let model = lookup(hash, &mut id, 0);
        if model == 0 || id & invalid == invalid {
            return Err("That model is unavailable.".into());
        }
        let kind = usize::from(field::<1>(model, value("model_type")?)?[0]);
        if kind & value("model_mask")? != value("vehicle_type")? {
            return Err("That model is not a vehicle.".into());
        }
        let spawn: unsafe extern "C" fn(u64) = std::mem::transmute(symbol("vehicle_spawn")?);
        spawn(hash);
    }
    Ok("Stock vehicle spawn requested. The game chooses the nearby placement.".into())
}

unsafe fn current(ped: *mut u8) -> Result<usize, String> {
    let entity = u32::from_le_bytes(field(ped as usize, value("entity_id")?)?);
    // SAFETY: the ped is live and both lookups matched the title build.
    unsafe {
        let component: unsafe extern "C" fn(u32) -> usize =
            std::mem::transmute(symbol("current_vehicle_ped_component")?);
        let lookup: unsafe extern "C" fn(u32) -> usize = std::mem::transmute(symbol("vehicle_from_id")?);
        let comp = component(entity);
        if comp == 0 {
            return Err("Enter a vehicle first.".into());
        }
        let info = pointer(comp, "vehicle_info")?;
        if info == 0 || usize::from(field::<1>(info, value("vehicle_info_flags")?)?[0])
            & value("vehicle_info_seated")? == 0
        {
            return Err("Enter a vehicle first.".into());
        }
        let id = u32::from_le_bytes(field(info, value("vehicle_info_id")?)?);
        let veh = lookup(id);
        if veh == 0 {
            return Err("The current vehicle is unavailable.".into());
        }
        let vt = usize::from_le_bytes(field(veh, 0)?);
        let b = bindings()?;
        if !(b.base..b.base + b.size).contains(&vt) {
            return Err("The current vehicle could not be verified.".into());
        }
        Ok(veh)
    }
}

unsafe fn repair(veh: usize) -> Result<String, String> {
    // SAFETY: the caller resolved a live vehicle through the validated title API.
    unsafe {
        let fix: unsafe extern "C" fn(usize) = std::mem::transmute(symbol("repair_vehicle")?);
        let parts_for: unsafe extern "C" fn(u32) -> usize = std::mem::transmute(symbol("vehicle_parts_health")?);
        let restore: unsafe extern "C" fn(usize) = std::mem::transmute(symbol("vehicle_part_restore")?);
        let params_for: unsafe extern "C" fn(usize) -> usize = std::mem::transmute(symbol("shader_params")?);
        let dirt: unsafe extern "C" fn(usize, f32, u8) = std::mem::transmute(symbol("shader_dirt")?);

        let entity = u32::from_le_bytes(field(veh, value("entity_id")?)?);
        let parts = parts_for(entity);
        let list = if parts == 0 { 0 } else { pointer(parts, "vehicle_parts_list")? };
        let count = if list == 0 { 0 } else {
            u32::from_le_bytes(field(parts, value("vehicle_parts_count")?)?).min(256)
        };
        let stride = value("vehicle_part_stride")?;
        if !(1..=256).contains(&stride) {
            return Err("Invalid local vehicle-part layout.".into());
        }
        let drawable = pointer(veh, "vehicle_drawable")?;
        let params = if drawable == 0 { 0 } else { params_for(drawable) };

        fix(veh);
        for i in 0..count as usize {
            restore(list + stride * i);
        }
        if params != 0 {
            dirt(params, 0.0, 0);
        }
    }
    Ok("Vehicle repair requested and accessible dirt cleared.".into())
}

unsafe fn flip(veh: usize) -> Result<String, String> {
    let vt = usize::from_le_bytes(field(veh, 0)?);
    let setter = symbol("vehicle_set_heading")?;
    if pointer(vt, "vehicle_heading_slot")? != setter {
        return Err("This vehicle class has a different heading method.".into());
    }
    let forward: [u8; 8] = field(veh, value("vehicle_forward")?)?;
    let x = f32::from_le_bytes(forward[..4].try_into().unwrap());
    let y = f32::from_le_bytes(forward[4..].try_into().unwrap());
    if !x.is_finite() || !y.is_finite() {
        return Err("The vehicle has no valid heading.".into());
    }
    // SAFETY: the live vehicle's virtual heading method matched the verified
    // class implementation, and the ground placement method was checked.
    unsafe {
        let set: unsafe extern "C" fn(usize, f32) = std::mem::transmute(setter);
        let ground: unsafe extern "C" fn(usize) = std::mem::transmute(symbol("vehicle_ground")?);
        set(veh, (-x).atan2(y).rem_euclid(std::f32::consts::TAU));
        ground(veh);
    }
    Ok("Vehicle placed upright.".into())
}
