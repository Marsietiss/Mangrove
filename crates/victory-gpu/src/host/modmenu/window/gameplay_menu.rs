use victory_core::teleport::gameplay::{self, Command, Feature};

use super::{Action, HWND, status};

const MISSING: &str = "Local bindings or the game-thread hook are unavailable.";

pub(super) fn action(command: Command, label: impl Into<String>) -> (Action, String) {
    let label = label.into();
    if gameplay::available(command.feature()) {
        (Action::Gameplay(command), label)
    } else {
        (Action::GameplayUnavailable(MISSING), format!("Unavailable  ·  {label}"))
    }
}

pub(super) fn world_rows() -> Vec<(Action, String)> {
    let mut rows = vec![if gameplay::available(Feature::Weather) {
        (Action::Weather, "Weather  ›".into())
    } else {
        (Action::GameplayUnavailable(MISSING), "Unavailable  ·  Weather".into())
    }];
    rows.extend([
        action(Command::Traffic(Some(0)), "Moving traffic  ·  Off"),
        action(Command::Traffic(Some(50)), "Moving traffic  ·  Half"),
        action(Command::Traffic(None), "Moving traffic  ·  Default"),
        action(Command::Parked(Some(0)), "Parked traffic  ·  Off"),
        action(Command::Parked(Some(50)), "Parked traffic  ·  Half"),
        action(Command::Parked(None), "Parked traffic  ·  Default"),
        (
            Action::GameplayUnavailable("No verified pedestrian-density binding for this build."),
            "Unavailable  ·  Pedestrian density".into(),
        ),
    ]);
    rows
}

pub(super) fn weather_rows() -> Vec<(Action, String)> {
    let mut rows = vec![action(Command::Weather(None), "Natural weather")];
    for name in ["Clear", "Clouds", "Overcast", "Foggy", "Rain", "Thunder"] {
        rows.push(action(Command::Weather(Some(name)), name));
    }
    rows
}

pub(super) fn player_available() -> bool {
    [
        Feature::Heal, Feature::Armor, Feature::GodMode, Feature::ClearWanted, Feature::NeverWanted,
        Feature::Weapons, Feature::InfiniteAmmo, Feature::RefillAmmo,
    ]
        .into_iter().any(gameplay::available)
}

pub(super) fn player_rows() -> Vec<(Action, String)> {
    vec![
        action(Command::Heal, "Refill health"),
        action(Command::BodyArmor, "Give body armor item"),
        action(Command::ToggleGodMode, "Toggle god mode"),
        action(Command::ClearWanted, "Clear wanted level"),
        action(Command::ToggleNeverWanted, "Toggle never wanted"),
    ]
}

pub(super) fn weapons_rows() -> Vec<(Action, String)> {
    vec![
        action(Command::GiveWeapons(None), "Give configured weapon set"),
        action(Command::GiveWeapons(Some(0)), "Give weapon preset 1"),
        action(Command::GiveWeapons(Some(1)), "Give weapon preset 2"),
        action(Command::ToggleInfiniteAmmo, "Toggle infinite ammo"),
        action(Command::RefillAmmo, "Refill held weapon reserve ammo"),
    ]
}

pub(super) fn vehicles_rows() -> Vec<(Action, String)> {
    vec![
        if gameplay::available(Feature::VehicleSpawn) {
            (Action::StockSpawn, "Spawn nearby (uses a stock cheat)  ›".into())
        } else {
            (Action::GameplayUnavailable(MISSING), "Unavailable  ·  Vehicle spawn".into())
        },
        action(Command::RepairVehicle, "Repair and clean current vehicle"),
        action(Command::FlipVehicle, "Flip current vehicle upright"),
    ]
}

pub(super) fn stock_spawn_rows() -> Vec<(Action, String)> {
    (0..3).map(|i| action(Command::SpawnVehicle(i), format!("Spawn stock vehicle preset {}", i + 1)))
        .collect()
}

pub(super) fn execute(hwnd: HWND, command: Command) {
    let note = match gameplay::queue(command) {
        Ok(reply) => match reply.recv_timeout(std::time::Duration::from_millis(350)) {
            Ok(result) => result.unwrap_or_else(|error| error),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => "Action queued for the next game tick.".into(),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => "The action did not complete.".into(),
        },
        Err(error) => error,
    };
    status(hwnd, &note);
}
