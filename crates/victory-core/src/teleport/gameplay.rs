//! Typed menu requests for the existing verified game-thread hook.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};

use super::PENDING;

#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Feature {
    Weather,
    Traffic,
    Parked,
    Heal,
    Armor,
    GodMode,
    ClearWanted,
    NeverWanted,
    Weapons,
    InfiniteAmmo,
    RefillAmmo,
    VehicleSpawn,
    VehicleRepair,
    VehicleUpright,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    Weather(Option<&'static str>),
    Traffic(Option<u8>),
    Parked(Option<u8>),
    Heal,
    BodyArmor,
    ToggleGodMode,
    ClearWanted,
    ToggleNeverWanted,
    GiveWeapons(Option<u8>),
    ToggleInfiniteAmmo,
    RefillAmmo,
    SpawnVehicle(u8),
    RepairVehicle,
    FlipVehicle,
}

impl Command {
    pub fn feature(self) -> Feature {
        match self {
            Self::Weather(_) => Feature::Weather,
            Self::Traffic(_) => Feature::Traffic,
            Self::Parked(_) => Feature::Parked,
            Self::Heal => Feature::Heal,
            Self::BodyArmor => Feature::Armor,
            Self::ToggleGodMode => Feature::GodMode,
            Self::ClearWanted => Feature::ClearWanted,
            Self::ToggleNeverWanted => Feature::NeverWanted,
            Self::GiveWeapons(_) => Feature::Weapons,
            Self::ToggleInfiniteAmmo => Feature::InfiniteAmmo,
            Self::RefillAmmo => Feature::RefillAmmo,
            Self::SpawnVehicle(_) => Feature::VehicleSpawn,
            Self::RepairVehicle => Feature::VehicleRepair,
            Self::FlipVehicle => Feature::VehicleUpright,
        }
    }
}

type Outcome = Result<String, String>;
static AVAILABLE: AtomicU32 = AtomicU32::new(0);

pub fn enable(feature: Feature) {
    AVAILABLE.fetch_or(1 << feature as u32, Ordering::Release);
}

pub fn available(feature: Feature) -> bool {
    super::is_hooked() && AVAILABLE.load(Ordering::Acquire) & (1 << feature as u32) != 0
}

pub struct Request {
    pub command: Command,
    reply: Sender<Outcome>,
}

impl Request {
    pub fn finish(self, outcome: Outcome) {
        PENDING.lock().unwrap_or_else(|e| e.into_inner()).handling_gameplay = false;
        let _ = self.reply.send(outcome);
    }
}

pub fn queue(command: Command) -> Result<Receiver<Outcome>, String> {
    if !available(command.feature()) {
        return Err("The game-thread hook or local bindings are unavailable.".into());
    }
    enqueue(command)
}

fn enqueue(command: Command) -> Result<Receiver<Outcome>, String> {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if pending.gameplay.is_some() || pending.handling_gameplay {
        return Err("A gameplay action is already in progress.".into());
    }
    let (reply, receiver) = mpsc::channel();
    pending.gameplay = Some(Request { command, reply });
    pending.publish();
    Ok(receiver)
}

pub fn take() -> Option<Request> {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let request = pending.gameplay.take()?;
    pending.handling_gameplay = true;
    pending.publish();
    Some(request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gameplay_requests_use_the_shared_pending_flag_once() {
        let _lock = super::super::tests::TEST_LOCK.lock().unwrap();
        let receiver = enqueue(Command::Weather(None)).unwrap();
        assert!(super::super::has_pending());
        assert!(enqueue(Command::Traffic(None)).is_err());
        let request = take().unwrap();
        assert!(!super::super::has_pending());
        assert_eq!(request.command, Command::Weather(None));
        request.finish(Ok("Restored".into()));
        assert_eq!(receiver.try_recv(), Ok(Ok("Restored".into())));
    }
}
