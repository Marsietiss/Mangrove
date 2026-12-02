//! The start state's driving thread (`VICTORY_START_*`,
//! `victory_core::start`): from the first frame line it looks every 100 ms
//! at the player (the title-thread tick's position), the seat and pause
//! (the input layer's read), the cutscene watch (the tick's reads), the
//! follow camera's updates and the clock, gives them to the driver and does
//! what it says: a skip asked of the tick, F pressed through the control
//! port's key path, a teleport (held 60 frames) through the tick, a script
//! camera handed back by the tick, the clock written as `time_of_day`
//! writes it. Once reached (or given up) it logs one line and ends.
//!
//! `get_stats` shows `start_state` (`waiting`, `working`, `settling`,
//! `reached`, `gave_up`), `start_ms`, `start_launch_ms`, `start_tries`,
//! `start_camera`, `start_detail`; with the cutscene watch on, `cutscene`
//! (1 while one plays), `cutscene_known`, `cutscene_scene`,
//! `cutscene_time_s`, `cutscene_duration_s`, `cutscene_skippable`,
//! `cutscenes_seen`, `cutscene_skips`, `cutscene_skip_asks`,
//! `script_camera`; with a seat reader, `seat` and `paused`.

use std::time::Duration;

use victory_core::start::driver::{Action, Clock, Cut, Driver, Holder, Observation};
use victory_core::start::{self, Status};

use super::json::{Value, n, s};

/// Starts the thread when a start state is asked for (once, from the first
/// frame line); a refused one is said in the log.
pub(super) fn spawn() {
    if let Some(e) = start::config_error() {
        tracing::warn!(error = e, "start state: VICTORY_START_* refused; nothing is done (the cutscene watch still runs)");
        return;
    }
    let Some(cfg) = start::config() else { return };
    tracing::info!(
        spot = ?cfg.spot,
        clock = ?cfg.clock,
        on_foot = cfg.on_foot,
        gameplay_camera = cfg.gameplay_camera,
        skip = ?cfg.skip,
        tries = cfg.tries,
        settle_ms = cfg.settle_ms,
        timeout_s = cfg.timeout_ms / 1000,
        min_draws = cfg.min_draws,
        "start state asked for"
    );
    let cfg = cfg.clone();
    // The keep-alive key (`VICTORY_CAMERA_KEEP`, with the gameplay camera): its code and period.
    let keep = cfg.keep.as_ref().and_then(|(name, period)| match super::key_code(name) {
        Some(vk) => {
            tracing::info!(key = %name, period_s = *period as f64 / 1000.0, "start state: the gameplay camera is kept for the whole run (keep-alive key, hand-back on a cinematic camera)");
            Some((vk, *period))
        }
        None => {
            tracing::warn!(key = %name, "start state: VICTORY_CAMERA_KEEP names no known key: the camera is not kept");
            None
        }
    });
    if let Err(e) = std::thread::Builder::new().name("victory-start".into()).spawn(move || run(Driver::new(cfg), keep)) {
        tracing::warn!(error = %e, "start state: no thread");
    }
}

fn observe() -> Observation {
    let cut = start::scene::now().map(|w| Cut {
        known: w.known,
        playing: w.playing,
        camera: w.camera,
        was_skipped: w.scene.is_some_and(|s| s.was_skipped),
        script_camera: w.script_camera,
        camera_gap: w.camera_gap,
    });
    let follow = Some(victory_core::camera::observed().seq).filter(|&n| n > 0);
    let clock = if super::clock::hour_at().is_none() {
        Clock::NoControl
    } else {
        super::clock::time().map_or(Clock::Unreadable, |(h, m, _)| Clock::At(h, m))
    };
    // A frame line older than 3 s says nothing about the frames now.
    let draws = super::last_frame().filter(|(_, age)| *age < Duration::from_secs(3)).map_or(0.0, |(f, _)| f.draws);
    Observation {
        now_ms: start::now_ms(),
        hooked: victory_core::teleport::is_hooked(),
        player: victory_core::teleport::live_pos(),
        read: start::player_read(),
        cut,
        follow,
        draws,
        clock,
        skips: start::counts().0,
    }
}

fn act(action: Action, o: &Observation, keep: Option<(u8, u64)>) {
    match action {
        Action::HandBack | Action::KeepAlive => {
            let hand_back = action == Action::HandBack;
            if let Some((vk, _)) = keep {
                super::press(&[vk], Duration::from_millis(100), Duration::ZERO);
                start::note_keep(hand_back);
                if hand_back {
                    let gap = start::scene::now().and_then(|w| w.camera_gap).unwrap_or(f32::NAN);
                    tracing::info!(gap_m = gap, "start state: a cinematic camera shows the picture: keep-alive key pressed");
                }
            } else if hand_back {
                tracing::warn!("start state: a cinematic camera shows the picture and no keep-alive key is set (VICTORY_CAMERA_KEEP)");
            }
        }
        Action::Skip { force } => {
            start::request_skip(force);
            tracing::info!(force, "start state: a cutscene plays: skip asked");
        }
        Action::PressLeave => {
            let seat = o.read.map_or("unknown", |r| r.seat.name());
            super::press(&[b'F'], Duration::from_millis(200), Duration::ZERO);
            tracing::info!(seat, "start state: in a vehicle: F pressed");
        }
        Action::Teleport { spot, hold_frames } => {
            let seq = victory_core::teleport::submit(spot.x, spot.y, Some(spot.z), spot.heading, hold_frames);
            tracing::info!(x = spot.x, y = spot.y, z = spot.z, heading = spot.heading, hold_frames, seq, from = ?o.player, "start state: teleport");
        }
        Action::ReleaseCamera => {
            start::request_camera_release();
            tracing::info!("start state: a script camera shows the picture: hand-back asked");
        }
        Action::SetClock(h, m) => match super::apply(super::Change::Time(h, Some(m))) {
            Ok(()) => tracing::info!("start state: clock set to {h:02}:{m:02}"),
            Err(e) => tracing::warn!(error = %e, "start state: clock not set"),
        },
        Action::Reached(r) => tracing::info!("start state reached {}; {}", r.text(), crate::picture::now().text()),
        Action::GaveUp(r) => tracing::warn!("start state NOT reached {}: {}; {}", r.text(), r.why, crate::picture::now().text()),
    }
}

fn run(mut d: Driver, keep: Option<(u8, u64)>) {
    loop {
        let o = observe();
        for a in d.step(&o) {
            act(a, &o, keep);
        }
        let mut status = Status { state: d.state(), camera: d.camera(&o), ..Status::default() };
        if let Some(r) = d.report() {
            status.ms = Some(r.ms);
            status.launch_ms = Some(r.launch_ms);
            status.tries = r.tries();
            status.detail = if r.why.is_empty() { r.text() } else { format!("{}: {}", r.why, r.text()) };
        }
        start::set_status(status.clone());
        if d.done() {
            if d.state() == "reached"
                && let Some((_, period)) = keep
            {
                hold(Holder::new(period), status, keep);
            }
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// After reached: the gameplay camera for the whole run (`Holder`); the
/// status's camera kept current.
fn hold(mut h: Holder, mut status: Status, keep: Option<(u8, u64)>) {
    loop {
        let o = observe();
        for a in h.step(&o) {
            act(a, &o, keep);
        }
        let kind = start::scene::now().map_or("unverified", |w| w.camera_kind());
        if status.camera != kind {
            status.camera = kind;
            start::set_status(status.clone());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn round(v: f64, by: f64) -> f64 {
    (v * by).round() / by
}

/// `get_stats`' start state, cutscene and seat members (none of them when
/// nothing of it is on).
pub(super) fn members(out: &mut Vec<(&'static str, Value)>) {
    // The run's resolution (`crate::picture`), always.
    let p = crate::picture::now();
    let size = |v: Option<[u32; 2]>| v.map_or(Value::Null, |[w, h]| s(format!("{w}x{h}")));
    out.extend([
        ("render_size", size(p.render)),
        ("upscaled_size", size(p.upscaled)),
        ("swap_chain_size", size(p.swap_chain)),
        ("render_scale", p.scale.map_or(Value::Null, |v| n(round(v, 1000.0)))),
        ("console", s(p.console)),
        ("dlss_mode", s(p.dlss.clone())),
        ("framegen_shown_per_frame", n(p.framegen_shown)),
        ("framegen_asked", n(p.framegen_asked)),
    ]);
    if let Some(st) = start::status() {
        out.push(("start_state", s(st.state)));
        if let Some(ms) = st.ms {
            out.push(("start_ms", n(ms as f64)));
        }
        if let Some(ms) = st.launch_ms {
            out.push(("start_launch_ms", n(ms as f64)));
        }
        out.extend([("start_tries", n(st.tries)), ("start_camera", s(st.camera)), ("start_detail", s(st.detail))]);
    } else if start::config().is_some() {
        out.push(("start_state", s("pending")));
    } else if start::config_error().is_some() {
        out.push(("start_state", s("refused")));
        out.push(("start_detail", s(start::config_error().unwrap_or_default())));
    }
    if start::watch_cutscenes()
        && let Some(w) = start::scene::now()
    {
        let (skips, asks, releases) = start::counts();
        let (keepalives, hand_backs) = start::keep_counts();
        out.extend([
            ("cutscene_known", Value::Bool(w.known)),
            ("cutscene", n(u8::from(w.playing))),
            ("cutscenes_seen", n(w.seen)),
            ("cutscene_skips", n(skips)),
            ("cutscene_skip_asks", n(asks)),
            ("camera_hand_backs", n(releases + hand_backs)),
            ("camera_keepalive_presses", n(keepalives)),
            ("camera", s(w.camera_kind())),
            ("camera_gap_m", w.camera_gap.map_or(Value::Null, |g| n(round(f64::from(g), 100.0)))),
            ("script_camera", w.script_camera.map_or(Value::Null, |b| n(u8::from(b)))),
        ]);
        if w.playing
            && let Some(scene) = w.scene
        {
            out.extend([
                ("cutscene_scene", s(format!("{:08x}", scene.name_hash))),
                ("cutscene_time_s", n(round(f64::from(scene.time), 10.0))),
                ("cutscene_duration_s", n(round(f64::from(scene.duration), 10.0))),
                ("cutscene_skippable", Value::Bool(scene.skippable)),
            ]);
        }
    }
    if let Some(r) = start::player_read() {
        out.extend([("seat", s(r.seat.name())), ("paused", Value::Bool(r.paused))]);
    }
    if let (Some(mode), Some((presents, occluded))) = (victory_core::window::background(), crate::background::counts()) {
        out.extend([("window_mode", s(mode.name())), ("presents", n(presents as f64)), ("presents_occluded", n(occluded as f64))]);
    }
}
