//! The launch-time start state (`VICTORY_START_*`) and the cutscene watch,
//! shared between the title-thread tick (`victory-loader`'s `teleport`,
//! which reads the title's cutscene and camera state and runs the skip),
//! the input layer (`victory-hle`'s `mousehook`, which reads the seat and
//! whether a menu or pause is up) and the thread that drives the start
//! state (`victory-gpu`'s `modmenu::start_state`).
//!
//! All of it is off unless a `VICTORY_START_*` variable, or
//! `VICTORY_CUTSCENE_WATCH=1`, is set; then nothing here is read but one
//! `OnceLock` per caller.
//!
//! The variables (read once):
//! - `VICTORY_START_SPOT=x,y,z[,heading]`: the player stands there (within
//!   `VICTORY_START_RADIUS` m, 2); heading in radians, as `teleport` takes;
//! - `VICTORY_START_CLOCK=hh[:mm]`: the title's clock;
//! - `VICTORY_START_ONFOOT=1`: out of any vehicle (F, as a player gets out);
//! - `VICTORY_START_CAMERA=gameplay`: no cutscene or script camera shows the
//!   picture (a script camera left on is handed back);
//! - `VICTORY_START_SKIP_CUTSCENE=1`: a cutscene playing is skipped the way
//!   the game's own skip does it (`2`: also when its script has not offered
//!   the skip yet);
//! - `VICTORY_START_TRIES` (6): presses, teleports, camera hand-backs and
//!   clock writes, each at most this many;
//! - `VICTORY_START_SETTLE_MS` (2000): how long it must hold;
//! - `VICTORY_START_TIMEOUT_S` (300): from the first frame line;
//! - `VICTORY_START_MIN_DRAWS` (1000): draws a frame before the world counts
//!   as shown (the loading screen draws far fewer).

pub mod driver;
pub mod scene;

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// Where the player is put.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    /// Radians, as the control port's `teleport` takes it.
    pub heading: f32,
}

/// `VICTORY_START_SKIP_CUTSCENE`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Skip {
    #[default]
    Off,
    /// As the player's skip: only when the game lets it be skipped now.
    Button,
    /// Also marks the scene skippable for its script first.
    Force,
}

/// The start state asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub spot: Option<Spot>,
    /// Hour and minute.
    pub clock: Option<(u32, u32)>,
    pub on_foot: bool,
    pub gameplay_camera: bool,
    pub skip: Skip,
    pub tries: u32,
    pub settle_ms: u64,
    pub timeout_ms: u64,
    pub min_draws: f64,
    pub radius: f32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            spot: None,
            clock: None,
            on_foot: false,
            gameplay_camera: false,
            skip: Skip::Off,
            tries: 6,
            settle_ms: 2000,
            timeout_ms: 300_000,
            min_draws: 1000.0,
            radius: 2.0,
        }
    }
}

fn number<T: std::str::FromStr>(name: &str, v: &str) -> Result<T, String> {
    v.trim().parse::<T>().map_err(|_| format!("{name}={v:?} is not a number"))
}

impl Config {
    /// The start state the variables ask for: `Ok(None)` when none of
    /// spot, clock, on foot, camera or skip is asked for.
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Result<Option<Config>, String> {
        let get = |name: &str| get(name).filter(|v| !v.trim().is_empty());
        let mut c = Config::default();
        if let Some(v) = get("VICTORY_START_SPOT") {
            let parts: Vec<&str> = v.split(',').map(str::trim).collect();
            if !(3..=4).contains(&parts.len()) {
                return Err(format!("VICTORY_START_SPOT={v:?}: x,y,z or x,y,z,heading"));
            }
            let f = |i: usize| -> Result<f32, String> {
                let n: f32 = number("VICTORY_START_SPOT", parts[i])?;
                if n.is_finite() { Ok(n) } else { Err(format!("VICTORY_START_SPOT={v:?}: not finite")) }
            };
            let (x, y, z) = (f(0)?, f(1)?, f(2)?);
            let heading = if parts.len() == 4 { f(3)? } else { 0.0 };
            if x.abs() > 130_000.0 || y.abs() > 130_000.0 || !(-500.0..=10_000.0).contains(&z) {
                return Err(format!("VICTORY_START_SPOT={v:?}: outside the world (as teleport takes it)"));
            }
            c.spot = Some(Spot { x, y, z, heading });
        }
        if let Some(v) = get("VICTORY_START_CLOCK") {
            let (h, m) = v.trim().split_once(':').unwrap_or((v.trim(), "0"));
            let (h, m): (u32, u32) = (number("VICTORY_START_CLOCK", h)?, number("VICTORY_START_CLOCK", m)?);
            if h > 23 || m > 59 {
                return Err(format!("VICTORY_START_CLOCK={v:?}: hh or hh:mm"));
            }
            c.clock = Some((h, m));
        }
        if let Some(v) = get("VICTORY_START_ONFOOT") {
            c.on_foot = match v.trim() {
                "1" => true,
                "0" => false,
                _ => return Err(format!("VICTORY_START_ONFOOT={v:?}: 1 or 0")),
            };
        }
        if let Some(v) = get("VICTORY_START_CAMERA") {
            c.gameplay_camera = match v.trim().to_ascii_lowercase().as_str() {
                "gameplay" => true,
                "0" | "off" => false,
                _ => return Err(format!("VICTORY_START_CAMERA={v:?}: gameplay")),
            };
        }
        if let Some(v) = get("VICTORY_START_SKIP_CUTSCENE") {
            c.skip = match v.trim() {
                "0" => Skip::Off,
                "1" => Skip::Button,
                "2" => Skip::Force,
                _ => return Err(format!("VICTORY_START_SKIP_CUTSCENE={v:?}: 0, 1 or 2")),
            };
        }
        if let Some(v) = get("VICTORY_START_TRIES") {
            c.tries = number::<u32>("VICTORY_START_TRIES", &v)?.clamp(1, 50);
        }
        if let Some(v) = get("VICTORY_START_SETTLE_MS") {
            c.settle_ms = number::<u64>("VICTORY_START_SETTLE_MS", &v)?.min(60_000);
        }
        if let Some(v) = get("VICTORY_START_TIMEOUT_S") {
            c.timeout_ms = number::<u64>("VICTORY_START_TIMEOUT_S", &v)?.clamp(10, 3600) * 1000;
        }
        if let Some(v) = get("VICTORY_START_MIN_DRAWS") {
            c.min_draws = number::<f64>("VICTORY_START_MIN_DRAWS", &v)?.max(0.0);
        }
        if let Some(v) = get("VICTORY_START_RADIUS") {
            let r: f32 = number("VICTORY_START_RADIUS", &v)?;
            if !(0.1..=100.0).contains(&r) {
                return Err(format!("VICTORY_START_RADIUS={v:?}: 0.1 to 100 m"));
            }
            c.radius = r;
        }
        let asked = c.spot.is_some() || c.clock.is_some() || c.on_foot || c.gameplay_camera || c.skip != Skip::Off;
        Ok(asked.then_some(c))
    }
}

fn read_config() -> &'static Result<Option<Config>, String> {
    static CONFIG: OnceLock<Result<Option<Config>, String>> = OnceLock::new();
    CONFIG.get_or_init(|| Config::from_vars(|name| std::env::var(name).ok()))
}

/// The start state asked for at launch (`None`: none, or the variables were
/// wrong: [`config_error`]).
pub fn config() -> Option<&'static Config> {
    read_config().as_ref().ok().and_then(Option::as_ref)
}

/// Why the `VICTORY_START_*` variables were refused, if they were.
pub fn config_error() -> Option<&'static str> {
    read_config().as_ref().err().map(String::as_str)
}

/// Whether the title-thread tick reads the cutscene and camera state: with a
/// start state asked for (or refused: it says so) or `VICTORY_CUTSCENE_WATCH=1`.
pub fn watch_cutscenes() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        config().is_some()
            || config_error().is_some()
            || std::env::var("VICTORY_CUTSCENE_WATCH").is_ok_and(|v| v.trim() == "1")
    })
}

/// Milliseconds since the first call in this process (monotonic).
pub fn now_ms() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

// --- The seat and pause, from the input layer -------------------------------

/// The local player's seat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Seat {
    #[default]
    None,
    Driver,
    Passenger,
    Pilot,
}

impl Seat {
    pub fn name(self) -> &'static str {
        match self {
            Seat::None => "none",
            Seat::Driver => "driver",
            Seat::Passenger => "passenger",
            Seat::Pilot => "pilot",
        }
    }
}

/// One read of the player's state the input layer can make.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerRead {
    /// A pause, map, frontend or modal menu is up (the seat then says
    /// nothing).
    pub paused: bool,
    pub seat: Seat,
}

static READER: OnceLock<fn() -> PlayerRead> = OnceLock::new();

/// Registers the input layer's reader (`victory-hle`'s `mousehook`, once its
/// hook is in).
pub fn set_player_reader(read: fn() -> PlayerRead) {
    let _ = READER.set(read);
}

/// The input layer's read now, if it registered a reader.
pub fn player_read() -> Option<PlayerRead> {
    READER.get().map(|read| read())
}

// --- Requests to the title-thread tick ---------------------------------------

/// 0 none, 1 skip as the button does, 2 also marked skippable first.
static SKIP_ASKED: AtomicU8 = AtomicU8::new(0);
static RELEASE_ASKED: AtomicBool = AtomicBool::new(false);
static SKIPS: AtomicU32 = AtomicU32::new(0);
static SKIP_ASKS: AtomicU32 = AtomicU32::new(0);
static RELEASES: AtomicU32 = AtomicU32::new(0);

/// Asks the tick to skip the cutscene playing.
pub fn request_skip(force: bool) {
    SKIP_ASKS.fetch_add(1, Ordering::Relaxed);
    SKIP_ASKED.store(if force { 2 } else { 1 }, Ordering::Release);
}

/// For the tick: a skip asked for (`Some(force)`), once.
pub fn take_skip_request() -> Option<bool> {
    match SKIP_ASKED.swap(0, Ordering::AcqRel) {
        0 => None,
        v => Some(v == 2),
    }
}

/// For the tick: `n` cutscenes skipped.
pub fn note_skipped(n: u32) {
    SKIPS.fetch_add(n, Ordering::Relaxed);
}

/// Asks the tick to hand a script camera's picture back to the gameplay camera.
pub fn request_camera_release() {
    RELEASE_ASKED.store(true, Ordering::Release);
}

/// For the tick: a camera hand-back asked for, once.
pub fn take_camera_release() -> bool {
    RELEASE_ASKED.swap(false, Ordering::AcqRel)
}

/// For the tick: the script camera was handed back.
pub fn note_released() {
    RELEASES.fetch_add(1, Ordering::Relaxed);
}

/// Skips done, skips asked, camera hand-backs done.
pub fn counts() -> (u32, u32, u32) {
    (SKIPS.load(Ordering::Relaxed), SKIP_ASKS.load(Ordering::Relaxed), RELEASES.load(Ordering::Relaxed))
}

// --- The status the control port shows ---------------------------------------

/// Where the start state is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// `waiting` (for the world), `working`, `settling`, `reached`, `gave_up`.
    pub state: &'static str,
    /// From the world shown to reached (or given up).
    pub ms: Option<u64>,
    /// From the first frame line to reached (or given up).
    pub launch_ms: Option<u64>,
    /// Actions taken (presses, teleports, hand-backs, clock writes, skip asks).
    pub tries: u32,
    /// The camera as last seen: `follow`, `cutscene`, `script`, `unverified`.
    pub camera: &'static str,
    /// Why it gave up, or the reached line's summary.
    pub detail: String,
}

static STATUS: Mutex<Option<Status>> = Mutex::new(None);

/// For the driving thread.
pub fn set_status(status: Status) {
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Some(status);
}

/// The start state's status (`None` before the driving thread ran).
pub fn status() -> Option<Status> {
    STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(list: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |name| list.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
    }

    #[test]
    fn nothing_asked_is_off() {
        assert_eq!(Config::from_vars(vars(&[])), Ok(None));
        assert_eq!(Config::from_vars(vars(&[("VICTORY_START_ONFOOT", "0"), ("VICTORY_START_TRIES", "3")])), Ok(None));
        assert_eq!(Config::from_vars(vars(&[("VICTORY_START_SPOT", " ")])), Ok(None));
    }

    #[test]
    fn the_shop_front_launch() {
        let c = Config::from_vars(vars(&[
            ("VICTORY_START_SPOT", "-2029.14,-5326.99,5.98,0"),
            ("VICTORY_START_CLOCK", "12"),
            ("VICTORY_START_ONFOOT", "1"),
            ("VICTORY_START_CAMERA", "gameplay"),
            ("VICTORY_START_SKIP_CUTSCENE", "1"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(c.spot, Some(Spot { x: -2029.14, y: -5326.99, z: 5.98, heading: 0.0 }));
        assert_eq!(c.clock, Some((12, 0)));
        assert!(c.on_foot && c.gameplay_camera);
        assert_eq!(c.skip, Skip::Button);
        assert_eq!((c.tries, c.settle_ms, c.timeout_ms, c.radius), (6, 2000, 300_000, 2.0));
    }

    #[test]
    fn wrong_values_are_refused_with_the_name() {
        for (k, v) in [
            ("VICTORY_START_SPOT", "1,2"),
            ("VICTORY_START_SPOT", "1,2,3,4,5"),
            ("VICTORY_START_SPOT", "1,x,3"),
            ("VICTORY_START_SPOT", "999999,0,0"),
            ("VICTORY_START_CLOCK", "25"),
            ("VICTORY_START_CLOCK", "12:61"),
            ("VICTORY_START_ONFOOT", "yes"),
            ("VICTORY_START_CAMERA", "cinematic"),
            ("VICTORY_START_SKIP_CUTSCENE", "3"),
            ("VICTORY_START_RADIUS", "0"),
        ] {
            let list: &'static [(&'static str, &'static str)] = Box::leak(Box::new([(k, v)]));
            let e = Config::from_vars(vars(list)).unwrap_err();
            assert!(e.contains(k), "{k}={v}: {e}");
        }
    }

    #[test]
    fn spot_heading_clock_minutes_and_limits() {
        let c = Config::from_vars(vars(&[
            ("VICTORY_START_SPOT", "1.5, -2, 3"),
            ("VICTORY_START_CLOCK", "6:30"),
            ("VICTORY_START_TRIES", "999"),
            ("VICTORY_START_TIMEOUT_S", "1"),
            ("VICTORY_START_SKIP_CUTSCENE", "2"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(c.spot.unwrap().heading, 0.0);
        assert_eq!(c.clock, Some((6, 30)));
        assert_eq!(c.tries, 50);
        assert_eq!(c.timeout_ms, 10_000);
        assert_eq!(c.skip, Skip::Force);
    }

    #[test]
    fn requests_are_taken_once() {
        assert_eq!(take_skip_request(), None);
        request_skip(true);
        request_skip(false);
        assert_eq!(take_skip_request(), Some(false));
        assert_eq!(take_skip_request(), None);
        assert!(!take_camera_release());
        request_camera_release();
        assert!(take_camera_release());
        assert!(!take_camera_release());
    }
}
