//! The start state's driver: a state machine with no I/O. The driving
//! thread (`victory-gpu`'s `modmenu::start_state`) gives it an [`Observation`]
//! every ~100 ms and carries out the [`Action`]s it returns.
//!
//! Order, one step at a time (each re-checked before the next): wait for the
//! world (the player valid, no pause or menu, the frame line's draws up for
//! a second) -> a cutscene playing is skipped (or waited out) -> out of the
//! vehicle (F) -> teleport to the spot (held 60 frames) -> a script camera
//! handed back -> the clock written. When everything holds for
//! `settle_ms` the state is reached; each kind of action is tried at most
//! `tries` times (cutscene skips: until the time-out), then it gives up and
//! says what failed. After reached or given up it does nothing more: the
//! runner owns the session from there.

use super::{Config, PlayerRead, Seat, Skip, Spot};

/// The world must stay shown this long before anything is done.
pub const LIVE_HOLD_MS: u64 = 1000;
/// Frames a teleport is held (as the samplers do).
pub const TELEPORT_HOLD_FRAMES: u32 = 60;
/// The seat unreadable this long after the world is shown: give up.
pub const NO_SEAT_MS: u64 = 10_000;
/// A follow camera update seen within this counts as the follow camera.
pub const FOLLOW_FRESH_MS: u64 = 1500;

const SKIP: usize = 0;
const LEAVE: usize = 1;
const TELEPORT: usize = 2;
const RELEASE: usize = 3;
const CLOCK: usize = 4;
/// Least time between two actions of a kind (ms).
const GAP_MS: [u64; 5] = [1000, 2500, 3000, 1500, 2000];

/// The cutscene watch as the tick last saw it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cut {
    /// The tick can read the title's state.
    pub known: bool,
    pub playing: bool,
    /// A cutscene camera shows the picture.
    pub camera: bool,
    pub was_skipped: bool,
    /// The script camera director: `Some(true)` while it shows the picture.
    pub script_camera: Option<bool>,
    /// Final rendered vs gameplay camera, metres (`None`: not readable).
    pub camera_gap: Option<f32>,
}

impl Cut {
    fn cinematic(&self) -> bool {
        self.known && !self.camera && self.script_camera != Some(true)
            && self.camera_gap.is_some_and(|g| g > super::scene::CAMERA_GAP_M)
    }
}

/// The title's clock, as far as it can be seen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Clock {
    /// No clock control (writes off or no address line).
    #[default]
    NoControl,
    Unreadable,
    At(u32, u32),
}

/// What the driving thread sees now.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Observation {
    pub now_ms: u64,
    /// The title-thread tick is in (teleport, cutscene reads, skips).
    pub hooked: bool,
    pub player: Option<(f32, f32, f32)>,
    /// The input layer's read (`None`: no reader, the native mouse hook off).
    pub read: Option<PlayerRead>,
    /// `None` before the tick's first read.
    pub cut: Option<Cut>,
    /// Follow camera updates seen (`None`: none yet).
    pub follow: Option<u64>,
    /// The frame line's draws a frame.
    pub draws: f64,
    pub clock: Clock,
    /// Cutscenes skipped by the tick so far.
    pub skips: u32,
}

/// What to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Skip { force: bool },
    /// Press F (get out of the vehicle).
    PressLeave,
    Teleport { spot: Spot, hold_frames: u32 },
    ReleaseCamera,
    /// Press the keep-alive key now: a cinematic (idle) camera shows the picture.
    HandBack,
    /// Press the keep-alive key at its cadence.
    KeepAlive,
    SetClock(u32, u32),
    Reached(Report),
    GaveUp(Report),
}

/// The line's numbers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// From the world shown to now.
    pub ms: u64,
    /// From the driver's first step (the first frame line) to now.
    pub launch_ms: u64,
    pub spot: Option<Spot>,
    pub dist: Option<f32>,
    pub seat: &'static str,
    pub camera: &'static str,
    pub cutscene: String,
    pub clock: String,
    /// Presses of F, teleports, camera hand-backs, clock writes, skips asked.
    pub counts: [u32; 5],
    /// Why it gave up (empty when reached).
    pub why: String,
}

impl Report {
    /// The log line (after "start state reached" / "start state NOT reached").
    pub fn text(&self) -> String {
        let spot = match (self.spot, self.dist) {
            (Some(s), Some(d)) => format!("spot {:.2},{:.2},{:.2} at {d:.2} m", s.x, s.y, s.z),
            (Some(s), None) => format!("spot {:.2},{:.2},{:.2}, player not seen", s.x, s.y, s.z),
            (None, _) => "spot not asked".into(),
        };
        let [skips, leave, teleport, release, clock] = self.counts;
        format!(
            "in {} ms ({spot}, seat {}, camera {}, cutscene {}, clock {}; {:.1} s after the first frame line; F {leave}, teleports {teleport}, camera hand-backs {release}, clock writes {clock}, skips asked {skips})",
            self.ms,
            self.seat,
            self.camera,
            self.cutscene,
            self.clock,
            self.launch_ms as f64 / 1000.0,
        )
    }

    /// Actions taken in all.
    pub fn tries(&self) -> u32 {
        self.counts.iter().sum()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Waiting,
    Working,
    Settling(u64),
    Reached,
    GaveUp,
}

pub struct Driver {
    cfg: Config,
    start_ms: Option<u64>,
    first_live: Option<u64>,
    live_since: Option<u64>,
    phase: Phase,
    last: [Option<u64>; 5],
    count: [u32; 5],
    follow_seen: Option<(u64, u64)>,
    report: Option<Report>,
    /// Since when the frames have drawn less than `min_draws`.
    low_since: Option<u64>,
}

fn dist(a: (f32, f32, f32), s: Spot) -> f32 {
    let (dx, dy, dz) = (a.0 - s.x, a.1 - s.y, a.2 - s.z);
    (dx * dx + dy * dy + dz * dz).sqrt()
}

impl Driver {
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
            start_ms: None,
            first_live: None,
            live_since: None,
            phase: Phase::Waiting,
            last: [None; 5],
            count: [0; 5],
            follow_seen: None,
            report: None,
            low_since: None,
        }
    }

    /// `waiting`, `working`, `settling`, `reached`, `gave_up`.
    pub fn state(&self) -> &'static str {
        match self.phase {
            Phase::Waiting => "waiting",
            Phase::Working => "working",
            Phase::Settling(_) => "settling",
            Phase::Reached => "reached",
            Phase::GaveUp => "gave_up",
        }
    }

    pub fn done(&self) -> bool {
        matches!(self.phase, Phase::Reached | Phase::GaveUp)
    }

    /// The final report (after reached or given up).
    pub fn report(&self) -> Option<&Report> {
        self.report.as_ref()
    }

    /// The camera as `o` shows it.
    pub fn camera(&self, o: &Observation) -> &'static str {
        match o.cut {
            Some(c) if c.known && c.camera => "cutscene",
            Some(c) if c.known && c.script_camera == Some(true) => "script",
            Some(c) if c.cinematic() => "cinematic",
            Some(c) if c.known && c.camera_gap.is_some() => "follow",
            _ if self.follow_seen.is_some_and(|(_, at)| o.now_ms.saturating_sub(at) <= FOLLOW_FRESH_MS) => "follow",
            _ => "unverified",
        }
    }

    fn make_report(&self, o: &Observation, why: String) -> Report {
        let live = self.first_live.unwrap_or(o.now_ms);
        let cutscene = match o.cut {
            Some(c) if c.known && c.playing => "playing".to_string(),
            Some(c) if c.known => "none".to_string(),
            _ => "unverified (no local bindings)".to_string(),
        };
        let cutscene = if o.skips > 0 { format!("{cutscene} ({} skipped)", o.skips) } else { cutscene };
        let clock = match (self.cfg.clock, o.clock) {
            (None, Clock::At(h, m)) => format!("{h:02}:{m:02} (not asked)"),
            (None, _) => "not asked".into(),
            (Some(_), Clock::NoControl) => "NOT set (no clock control: VICTORY_CONTROL_WRITE=1 and the clock line)".into(),
            (Some(_), Clock::Unreadable) => "NOT set (unreadable)".into(),
            (Some(_), Clock::At(h, m)) => format!("{h:02}:{m:02}"),
        };
        let seat = match o.read {
            Some(r) if r.paused => "unknown (paused)",
            Some(r) => r.seat.name(),
            None => "unknown (no reader)",
        };
        Report {
            ms: o.now_ms.saturating_sub(live),
            launch_ms: o.now_ms.saturating_sub(self.start_ms.unwrap_or(o.now_ms)),
            spot: self.cfg.spot,
            dist: self.cfg.spot.and_then(|s| o.player.map(|p| dist(p, s))),
            seat,
            camera: self.camera(o),
            cutscene,
            clock,
            counts: self.count,
            why,
        }
    }

    fn give_up(&mut self, o: &Observation, why: String) -> Vec<Action> {
        self.phase = Phase::GaveUp;
        let r = self.make_report(o, why);
        self.report = Some(r.clone());
        vec![Action::GaveUp(r)]
    }

    /// Whether an action of `kind` may go now; if so it is counted.
    fn due(&mut self, kind: usize, now: u64) -> bool {
        if self.last[kind].is_some_and(|at| now.saturating_sub(at) < GAP_MS[kind]) {
            return false;
        }
        self.last[kind] = Some(now);
        self.count[kind] += 1;
        true
    }

    /// One step.
    pub fn step(&mut self, o: &Observation) -> Vec<Action> {
        if self.done() {
            return Vec::new();
        }
        let now = o.now_ms;
        let start = *self.start_ms.get_or_insert(now);
        if let Some(seq) = o.follow
            && self.follow_seen.is_none_or(|(s, _)| s != seq)
        {
            self.follow_seen = Some((seq, now));
        }
        if !o.hooked {
            return self.give_up(o, "the title-thread hook is not in (VICTORY_CONTROL_WRITE=1, a supported title build)".into());
        }

        // The conditions.
        let cfg = self.cfg.clone();
        let cut = o.cut.filter(|c| c.known);
        let cut_ok = cut.is_none_or(|c| !c.playing);
        let seat = o.read.filter(|r| !r.paused).map(|r| r.seat);
        let seat_ok = !cfg.on_foot || seat == Some(Seat::None);
        let d = cfg.spot.and_then(|s| o.player.map(|p| dist(p, s)));
        let pos_ok = cfg.spot.is_none() || d.is_some_and(|d| d <= cfg.radius);
        let script_cam = cut.is_some_and(|c| c.script_camera == Some(true));
        let cinematic = cut.is_some_and(|c| c.cinematic());
        let cam_ok = !cfg.gameplay_camera || (cut.is_none_or(|c| !c.camera) && !script_cam && !cinematic);
        let clock_ok = match (cfg.clock, o.clock) {
            (None, _) | (Some(_), Clock::NoControl | Clock::Unreadable) => true,
            (Some((h, _)), Clock::At(ch, _)) => self.count[CLOCK] > 0 && ch == h,
        };
        let all_ok = cut_ok && seat_ok && pos_ok && cam_ok && clock_ok;
        let failing = || {
            let mut f = Vec::new();
            if !cut_ok {
                f.push("a cutscene plays".to_string());
            }
            if !seat_ok {
                f.push(format!("seat {}", seat.map_or("unknown", Seat::name)));
            }
            if !pos_ok {
                f.push(d.map_or("player not seen".into(), |d| format!("{d:.1} m from the spot")));
            }
            if !cam_ok {
                f.push("not the gameplay camera".into());
            }
            if !clock_ok {
                f.push("clock not set".into());
            }
            f.join(", ")
        };

        if now.saturating_sub(start) >= cfg.timeout_ms {
            let why = format!("timed out after {} s: {}", cfg.timeout_ms / 1000, if all_ok { "still settling".into() } else { failing() });
            return self.give_up(o, why);
        }

        // The world shown?
        let live = o.player.is_some() && o.read.is_none_or(|r| !r.paused) && o.draws >= cfg.min_draws;
        if !live {
            self.live_since = None;
            self.phase = Phase::Waiting;
            // At the title's menu (or a loading screen): few draws. Past the
            // last scripted key plus `menu_ms`, nothing will start the game.
            if o.draws < cfg.min_draws {
                let low = *self.low_since.get_or_insert(now);
                let after_keys = start + cfg.keys_end_ms.unwrap_or(0);
                if now >= low.max(after_keys) + cfg.menu_ms {
                    let why = format!(
                        "still at the title menu (draws < {} for {} s, player {}){}",
                        cfg.min_draws,
                        now.saturating_sub(low) / 1000,
                        if o.player.is_some() { "seen" } else { "not seen" },
                        if cfg.keys_end_ms.is_none() {
                            "; no scripted menu keys (the launcher's 4th argument auto)"
                        } else {
                            ""
                        },
                    );
                    return self.give_up(o, why);
                }
            } else {
                self.low_since = None;
            }
            return Vec::new();
        }
        self.low_since = None;
        let since = *self.live_since.get_or_insert(now);
        self.first_live.get_or_insert(now);
        if now.saturating_sub(since) < LIVE_HOLD_MS {
            self.phase = Phase::Waiting;
            return Vec::new();
        }
        if cfg.on_foot && o.read.is_none() && now.saturating_sub(self.first_live.unwrap_or(now)) >= NO_SEAT_MS {
            return self.give_up(o, "the seat cannot be read (the native mouse hook is off: VICTORY_NATIVE_MOUSE)".into());
        }

        if all_ok {
            match self.phase {
                Phase::Settling(at) if now.saturating_sub(at) >= cfg.settle_ms => {
                    self.phase = Phase::Reached;
                    let r = self.make_report(o, String::new());
                    self.report = Some(r.clone());
                    return vec![Action::Reached(r)];
                }
                Phase::Settling(_) => {}
                _ => self.phase = Phase::Settling(now),
            }
            return Vec::new();
        }
        self.phase = Phase::Working;
        let (tries, skip, spot, clock) = (cfg.tries, cfg.skip, cfg.spot, cfg.clock);

        // 1. A cutscene: skipped, or waited out.
        if !cut_ok {
            let c = cut.unwrap_or_default();
            if skip != Skip::Off && !c.was_skipped && self.due(SKIP, now) {
                return vec![Action::Skip { force: skip == Skip::Force }];
            }
            return Vec::new();
        }
        // 2. Out of the vehicle.
        if !seat_ok {
            if seat.is_none() {
                return Vec::new();
            }
            if self.count[LEAVE] >= tries && self.last[LEAVE].is_some_and(|at| now.saturating_sub(at) >= GAP_MS[LEAVE]) {
                let why = format!("still in a vehicle (seat {}) after {} presses of F", seat.map_or("unknown", Seat::name), self.count[LEAVE]);
                return self.give_up(o, why);
            }
            if self.count[LEAVE] < tries && self.due(LEAVE, now) {
                return vec![Action::PressLeave];
            }
            return Vec::new();
        }
        // 3. At the spot.
        if !pos_ok {
            let spot = spot.expect("pos_ok holds without a spot");
            if self.count[TELEPORT] >= tries && self.last[TELEPORT].is_some_and(|at| now.saturating_sub(at) >= GAP_MS[TELEPORT]) {
                let why = format!("not within {} m of the spot after {} teleports ({})", cfg.radius, self.count[TELEPORT], failing());
                return self.give_up(o, why);
            }
            if self.count[TELEPORT] < tries && self.due(TELEPORT, now) {
                return vec![Action::Teleport { spot, hold_frames: TELEPORT_HOLD_FRAMES }];
            }
            return Vec::new();
        }
        // 4. The gameplay camera.
        if !cam_ok {
            if self.count[RELEASE] >= tries && self.last[RELEASE].is_some_and(|at| now.saturating_sub(at) >= GAP_MS[RELEASE]) {
                let why = format!("a script camera still shows the picture after {} hand-backs", self.count[RELEASE]);
                return self.give_up(o, why);
            }
            if script_cam && self.count[RELEASE] < tries && self.due(RELEASE, now) {
                return vec![Action::ReleaseCamera];
            }
            if cinematic && self.count[RELEASE] < tries && self.due(RELEASE, now) {
                return vec![Action::HandBack];
            }
            return Vec::new();
        }
        // 5. The clock.
        if !clock_ok {
            let (h, m) = clock.expect("clock_ok holds without a clock");
            if self.count[CLOCK] >= tries && self.last[CLOCK].is_some_and(|at| now.saturating_sub(at) >= GAP_MS[CLOCK]) {
                let why = format!("the clock is not at {h:02}:{m:02} after {} writes", self.count[CLOCK]);
                return self.give_up(o, why);
            }
            if self.count[CLOCK] < tries && self.due(CLOCK, now) {
                return vec![Action::SetClock(h, m)];
            }
        }
        Vec::new()
    }
}

/// After the start state: keeps the gameplay camera for the whole run
/// (`VICTORY_START_CAMERA=gameplay`). The keep-alive key at its fixed
/// cadence (the title's idle camera never starts); at once when a cinematic
/// camera shows anyway (at most every 2 s); a script camera handed back.
pub struct Holder {
    period_ms: u64,
    last_keep: Option<u64>,
    last_hand: Option<u64>,
    last_release: Option<u64>,
}

impl Holder {
    pub fn new(period_ms: u64) -> Self {
        Self { period_ms, last_keep: None, last_hand: None, last_release: None }
    }

    pub fn step(&mut self, o: &Observation) -> Vec<Action> {
        let now = o.now_ms;
        let mut out = Vec::new();
        let cut = o.cut.filter(|c| c.known);
        if cut.is_some_and(|c| c.script_camera == Some(true) && !c.camera)
            && self.last_release.is_none_or(|t| now.saturating_sub(t) >= 1500)
        {
            self.last_release = Some(now);
            out.push(Action::ReleaseCamera);
        }
        if cut.is_some_and(|c| c.cinematic()) && self.last_hand.is_none_or(|t| now.saturating_sub(t) >= 2000) {
            self.last_hand = Some(now);
            // The cadence counts from here: the same spacing of presses.
            self.last_keep = Some(now);
            out.push(Action::HandBack);
        } else if self.last_keep.is_none_or(|t| now.saturating_sub(t) >= self.period_ms) {
            self.last_keep = Some(now);
            out.push(Action::KeepAlive);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOP: Spot = Spot { x: -2029.14, y: -5326.99, z: 5.98, heading: 0.0 };

    fn cfg() -> Config {
        Config {
            spot: Some(SHOP),
            clock: Some((12, 0)),
            on_foot: true,
            gameplay_camera: true,
            skip: Skip::Button,
            ..Config::default()
        }
    }

    /// A fake title: what the actions do to it.
    #[derive(Clone, Copy)]
    struct Title {
        o: Observation,
        /// Presses of F that are ignored (loading).
        ignore_f: u32,
        /// The cutscene can be skipped after this many asks.
        skippable_after: u32,
        /// Teleports that do not stick (the save's own placement).
        teleports_lost: u32,
        script_camera_stuck: bool,
    }

    impl Title {
        fn new() -> Self {
            let o = Observation {
                now_ms: 0,
                hooked: true,
                player: Some((-2100.0, -5400.0, 6.0)),
                read: Some(PlayerRead { paused: false, seat: Seat::Driver }),
                cut: Some(Cut { known: true, ..Cut::default() }),
                follow: Some(1),
                draws: 5000.0,
                clock: Clock::At(18, 33),
                skips: 0,
            };
            Self { o, ignore_f: 0, skippable_after: 0, teleports_lost: 0, script_camera_stuck: false }
        }

        fn apply(&mut self, a: &Action) {
            match a {
                Action::Skip { .. } => {
                    if self.skippable_after == 0 {
                        let c = self.o.cut.as_mut().unwrap();
                        c.playing = false;
                        c.camera = false;
                        self.o.skips += 1;
                    } else {
                        self.skippable_after -= 1;
                    }
                }
                Action::PressLeave => {
                    if self.ignore_f == 0 {
                        self.o.read.as_mut().unwrap().seat = Seat::None;
                    } else {
                        self.ignore_f -= 1;
                    }
                }
                Action::Teleport { spot, hold_frames } => {
                    assert_eq!(*hold_frames, TELEPORT_HOLD_FRAMES);
                    if self.teleports_lost == 0 {
                        self.o.player = Some((spot.x + 0.3, spot.y, spot.z - 0.1));
                    } else {
                        self.teleports_lost -= 1;
                    }
                }
                Action::ReleaseCamera => {
                    if !self.script_camera_stuck {
                        self.o.cut.as_mut().unwrap().script_camera = Some(false);
                    }
                }
                Action::SetClock(h, m) => self.o.clock = Clock::At(*h, *m),
                Action::HandBack | Action::KeepAlive => {
                    if let Some(c) = self.o.cut.as_mut() {
                        c.camera_gap = Some(0.0);
                    }
                }
                Action::Reached(_) | Action::GaveUp(_) => {}
            }
        }
    }

    /// Steps every 100 ms (the follow camera updating) until done or `ms`;
    /// every action taken.
    fn run(d: &mut Driver, t: &mut Title, ms: u64) -> Vec<Action> {
        let mut all = Vec::new();
        while t.o.now_ms <= ms && !d.done() {
            for a in d.step(&t.o) {
                t.apply(&a);
                all.push(a);
            }
            t.o.now_ms += 100;
            t.o.follow = t.o.follow.map(|f| f + 3);
        }
        all
    }

    fn reached(all: &[Action]) -> &Report {
        match all.last() {
            Some(Action::Reached(r)) => r,
            other => panic!("not reached: {other:?}"),
        }
    }

    #[test]
    fn in_a_car_in_a_cutscene_at_dusk() {
        let mut t = Title::new();
        t.o.cut = Some(Cut { known: true, playing: true, camera: true, ..Cut::default() });
        t.o.cut.as_mut().unwrap().script_camera = Some(true);
        t.ignore_f = 1;
        t.skippable_after = 2;
        let mut d = Driver::new(cfg());
        let all = run(&mut d, &mut t, 60_000);
        let kinds: Vec<&str> = all
            .iter()
            .map(|a| match a {
                Action::Skip { .. } => "skip",
                Action::PressLeave => "F",
                Action::Teleport { .. } => "tp",
                Action::ReleaseCamera => "cam",
                Action::SetClock(..) => "clock",
                Action::HandBack => "hand back",
                Action::KeepAlive => "keep",
                Action::Reached(_) => "reached",
                Action::GaveUp(_) => "gave up",
            })
            .collect();
        assert_eq!(kinds, ["skip", "skip", "skip", "F", "F", "tp", "cam", "clock", "reached"]);
        let r = reached(&all);
        assert_eq!(r.counts, [3, 2, 1, 1, 1]);
        assert_eq!((r.seat, r.camera), ("none", "follow"));
        assert_eq!(r.cutscene, "none (1 skipped)");
        assert_eq!(r.clock, "12:00");
        assert!(r.dist.unwrap() < 0.5);
        let line = r.text();
        assert!(line.contains("seat none") && line.contains("camera follow") && line.contains("cutscene none (1 skipped)"), "{line}");
        assert_eq!(d.state(), "reached");
        // Nothing more after reached.
        assert!(d.step(&t.o).is_empty());
    }

    #[test]
    fn waits_for_the_world_and_holds_it_for_the_settle_time() {
        let mut t = Title::new();
        t.o.read.as_mut().unwrap().seat = Seat::None;
        t.o.player = None;
        t.o.draws = 300.0;
        let mut d = Driver::new(Config { clock: None, ..cfg() });
        assert!(run(&mut d, &mut t, 5000).is_empty());
        assert_eq!(d.state(), "waiting");
        // The player appears but the loading screen still draws little.
        t.o.player = Some((0.0, 0.0, 0.0));
        assert!(run(&mut d, &mut t, 8000).is_empty());
        t.o.draws = 4000.0;
        let all = run(&mut d, &mut t, 30_000);
        assert!(matches!(all[0], Action::Teleport { .. }));
        let r = reached(&all);
        // World shown at 8100; held 1 s; teleport at 9100; settling from
        // 9200, reached 2 s later.
        assert_eq!(r.ms, 3100);
        assert_eq!(r.launch_ms, 11_200);
    }

    #[test]
    fn a_pause_is_not_on_foot_and_resets_the_wait() {
        let mut t = Title::new();
        t.o.read = Some(PlayerRead { paused: true, seat: Seat::None });
        let mut d = Driver::new(Config { spot: None, clock: None, gameplay_camera: false, ..cfg() });
        assert!(run(&mut d, &mut t, 3000).is_empty());
        assert_eq!(d.state(), "waiting");
        t.o.read = Some(PlayerRead { paused: false, seat: Seat::None });
        let all = run(&mut d, &mut t, 10_000);
        assert_eq!(all.len(), 1);
        reached(&all);
    }

    #[test]
    fn sitting_at_the_title_menu_gives_up_after_menu_ms() {
        // No scripted keys: 120 s of menu frames from the first frame line.
        let mut t = Title::new();
        t.o.player = None;
        t.o.draws = 11.0;
        let mut d = Driver::new(cfg());
        let all = run(&mut d, &mut t, 400_000);
        match all.as_slice() {
            [Action::GaveUp(r)] => {
                assert!(r.why.starts_with("still at the title menu (draws < 1000 for 120 s, player not seen)"), "{}", r.why);
                assert!(r.why.contains("4th argument auto"), "{}", r.why);
                assert_eq!(r.launch_ms, 120_000);
            }
            other => panic!("{other:?}"),
        }
        // With keys up to 120 s: 240 s; a loading screen that ends in time is fine.
        let mut t = Title::new();
        t.o.player = None;
        t.o.draws = 11.0;
        let mut d = Driver::new(Config { keys_end_ms: Some(120_000), ..cfg() });
        assert!(run(&mut d, &mut t, 200_000).is_empty());
        t.o.player = Some((0.0, 0.0, 0.0));
        t.o.draws = 4000.0;
        t.o.read.as_mut().unwrap().seat = Seat::None;
        let all = run(&mut d, &mut t, 400_000);
        assert!(matches!(all.last(), Some(Action::Reached(_))), "{all:?}");
    }

    #[test]
    fn a_cinematic_camera_is_handed_back_before_reached() {
        let mut t = Title::new();
        t.o.read.as_mut().unwrap().seat = Seat::None;
        t.o.cut.as_mut().unwrap().camera_gap = Some(6.0);
        let mut d = Driver::new(Config { clock: None, ..cfg() });
        let all = run(&mut d, &mut t, 60_000);
        assert!(all.contains(&Action::HandBack), "{all:?}");
        assert_eq!(reached(&all).camera, "follow");
    }

    #[test]
    fn the_holder_keeps_the_cadence_and_hands_back_at_once() {
        let mut h = Holder::new(8000);
        let mut o = Title::new().o;
        o.cut.as_mut().unwrap().camera_gap = Some(0.0);
        let mut presses = Vec::new();
        for ms in (0..=30_000).step_by(100) {
            o.now_ms = ms;
            if ms == 12_000 {
                o.cut.as_mut().unwrap().camera_gap = Some(5.0);
            }
            if ms == 12_500 {
                o.cut.as_mut().unwrap().camera_gap = Some(0.0);
            }
            for a in h.step(&o) {
                presses.push((ms, a));
            }
        }
        let at: Vec<(u64, &str)> = presses
            .iter()
            .map(|(ms, a)| (*ms, if *a == Action::HandBack { "hand" } else { "keep" }))
            .collect();
        assert_eq!(at, [(0, "keep"), (8000, "keep"), (12_000, "hand"), (20_000, "keep"), (28_000, "keep")]);
    }

    #[test]
    fn gives_up_after_the_tries_and_says_why() {
        let mut t = Title::new();
        t.ignore_f = 100;
        let mut d = Driver::new(Config { tries: 3, ..cfg() });
        let all = run(&mut d, &mut t, 60_000);
        assert_eq!(all.iter().filter(|a| **a == Action::PressLeave).count(), 3);
        match all.last() {
            Some(Action::GaveUp(r)) => assert!(r.why.contains("still in a vehicle (seat driver) after 3 presses of F"), "{}", r.why),
            other => panic!("{other:?}"),
        }
        assert_eq!(d.state(), "gave_up");
    }

    #[test]
    fn lost_teleports_are_repeated_within_the_tries() {
        let mut t = Title::new();
        t.o.read.as_mut().unwrap().seat = Seat::None;
        t.teleports_lost = 2;
        let mut d = Driver::new(cfg());
        let all = run(&mut d, &mut t, 60_000);
        assert_eq!(reached(&all).counts[TELEPORT], 3);

        let mut t = Title::new();
        t.o.read.as_mut().unwrap().seat = Seat::None;
        t.teleports_lost = 99;
        let mut d = Driver::new(Config { tries: 2, ..cfg() });
        match run(&mut d, &mut t, 60_000).last() {
            Some(Action::GaveUp(r)) => assert!(r.why.contains("after 2 teleports"), "{}", r.why),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_stuck_script_camera_gives_up() {
        let mut t = Title::new();
        t.o.read.as_mut().unwrap().seat = Seat::None;
        t.o.cut.as_mut().unwrap().script_camera = Some(true);
        t.script_camera_stuck = true;
        let mut d = Driver::new(Config { tries: 2, ..cfg() });
        match run(&mut d, &mut t, 60_000).last() {
            Some(Action::GaveUp(r)) => {
                assert!(r.why.contains("script camera"), "{}", r.why);
                assert_eq!(r.camera, "script");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn without_skip_a_cutscene_is_waited_out_then_times_out() {
        let mut t = Title::new();
        t.o.read.as_mut().unwrap().seat = Seat::None;
        t.o.cut = Some(Cut { known: true, playing: true, ..Cut::default() });
        let mut d = Driver::new(Config { skip: Skip::Off, timeout_ms: 20_000, ..cfg() });
        let all = run(&mut d, &mut t, 60_000);
        assert_eq!(all.len(), 1);
        match &all[0] {
            Action::GaveUp(r) => assert!(r.why.contains("timed out after 20 s: a cutscene plays"), "{}", r.why),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn force_skip_and_unknown_cutscene_state() {
        let mut t = Title::new();
        t.o.read.as_mut().unwrap().seat = Seat::None;
        t.o.cut = Some(Cut { known: true, playing: true, ..Cut::default() });
        let mut d = Driver::new(Config { skip: Skip::Force, ..cfg() });
        let all = run(&mut d, &mut t, 60_000);
        assert_eq!(all[0], Action::Skip { force: true });
        reached(&all);

        // No bindings: the cutscene cannot be seen; the rest still holds.
        let mut t = Title::new();
        t.o.read.as_mut().unwrap().seat = Seat::None;
        t.o.cut = Some(Cut::default());
        let mut d = Driver::new(cfg());
        let r = reached(&run(&mut d, &mut t, 60_000)).clone();
        assert_eq!(r.cutscene, "unverified (no local bindings)");
    }

    #[test]
    fn no_hook_and_no_seat_reader_give_up_early() {
        let mut t = Title::new();
        t.o.hooked = false;
        let mut d = Driver::new(cfg());
        let all = run(&mut d, &mut t, 60_000);
        assert!(matches!(&all[..], [Action::GaveUp(r)] if r.why.contains("hook")));

        let mut t = Title::new();
        t.o.read = None;
        let mut d = Driver::new(cfg());
        match run(&mut d, &mut t, 60_000).last() {
            Some(Action::GaveUp(r)) => assert!(r.why.contains("seat cannot be read"), "{}", r.why),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn clock_without_control_does_not_block_and_says_so() {
        let mut t = Title::new();
        t.o.read.as_mut().unwrap().seat = Seat::None;
        t.o.clock = Clock::NoControl;
        let mut d = Driver::new(cfg());
        let r = reached(&run(&mut d, &mut t, 60_000)).clone();
        assert!(r.clock.starts_with("NOT set"), "{}", r.clock);
        assert_eq!(r.counts[CLOCK], 0);
    }

    #[test]
    fn a_broken_condition_while_settling_restarts_the_settle() {
        let mut t = Title::new();
        t.o.read.as_mut().unwrap().seat = Seat::None;
        let mut d = Driver::new(Config { clock: None, ..cfg() });
        // Teleport at 1000 ms; settling from 1100.
        run(&mut d, &mut t, 1500);
        assert_eq!(d.state(), "settling");
        // The save's placement moves the player away: teleport again.
        t.o.player = Some((0.0, 0.0, 0.0));
        let again = run(&mut d, &mut t, 4500);
        assert!(matches!(again.as_slice(), [Action::Teleport { .. }]), "{again:?}");
        let r = reached(&run(&mut d, &mut t, 60_000)).clone();
        assert_eq!(r.counts[TELEPORT], 2);
    }
}
