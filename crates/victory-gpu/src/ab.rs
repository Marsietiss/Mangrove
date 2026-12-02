//! Diagnostics: switches that change while the title runs, so that one run
//! measures both sides in the same scene. `VICTORY_AB=<seconds>,<switch>[,<switch>..]`:
//! every so many seconds, at a present, the next phase begins; switch number
//! n is on in the phases whose number has bit n, so that all combinations
//! come one after another, again and again. Each phase's frame times are
//! logged at its end (the frames of its first second left out). A switch
//! named here does not go by its own variable any more.
//!
//! `VICTORY_AB_MIN_DRAWS=<n>` (0, the old way): the phase clock does not
//! start until a frame draws `n` draw calls at least **and fewer pipelines
//! are still queued than a hundredth of its draws**. A save's load shows
//! presents of a handful of draws a frame for about a minute, then the first
//! frame of the world waits for the pipelines of every draw it shows at once
//! (3,022 being made, 21 s in run 20261201-232227) and the next windows
//! carry the backlog (1.7 s, 0.5 s). Counted from the first present, that
//! load fell into the first phase that had both beside switches on, and the
//! run read as a stall of the arm. Counted from the first frame drawn in a
//! settled world, none of the load is a phase's.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

struct Asked {
    seconds: f64,
    switches: Vec<String>,
    /// [`VICTORY_AB_MIN_DRAWS`](self): the draws of a frame that begins the
    /// clock; 0: the first present begins it (the old way).
    min_draws: u64,
}

fn parse(text: &str) -> Option<Asked> {
    let mut parts = text.split(',').map(str::trim);
    let seconds = parts.next()?.parse::<f64>().ok().filter(|s| *s > 1.0)?;
    let switches: Vec<String> = parts.filter(|s| !s.is_empty()).map(str::to_string).collect();
    (!switches.is_empty() && switches.len() <= 8).then_some(Asked { seconds, switches, min_draws: 0 })
}

fn asked() -> Option<&'static Asked> {
    static ASKED: OnceLock<Option<Asked>> = OnceLock::new();
    ASKED
        .get_or_init(|| {
            let mut asked = parse(&std::env::var("VICTORY_AB").ok()?)?;
            asked.min_draws = std::env::var("VICTORY_AB_MIN_DRAWS")
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(0);
            Some(asked)
        })
        .as_ref()
}

/// The switches that are on now, a bit each.
static BITS: AtomicU32 = AtomicU32::new(0);

/// Whether `switch` is on now, if it is one of those that change.
pub(crate) fn pick(switch: &str) -> Option<bool> {
    bit(switch).map(on)
}

/// The number of `switch` among those that change.
pub(crate) fn bit(switch: &str) -> Option<u32> {
    Some(asked()?.switches.iter().position(|s| s == switch)? as u32)
}

/// Whether the switch of that number is on now.
pub(crate) fn on(bit: u32) -> bool {
    BITS.load(Relaxed) >> bit & 1 != 0
}

/// The phase clock of a run: fed the present times, the draws of each frame
/// and the pipelines still queued, it answers when a phase ends. Times are
/// seconds from the run's first present; no clock is read here, so the
/// tests drive it exactly.
struct Windows {
    /// The title's world is not up yet ([`Asked::min_draws`]): presents are
    /// looked at and nothing else; the clock starts at the first frame of
    /// the world's size drawn in a settled world, which is not counted.
    lead_in: bool,
    /// When phase 0 began.
    started: f64,
    /// The phase under way.
    number: u64,
    /// When it began (its first second is left out).
    began: f64,
    /// The last present.
    last: f64,
    /// The draws at the last present.
    drawn: u64,
    frames: Vec<f32>,
    draws: u64,
}

/// A phase that ended, as it is logged.
struct Ended {
    number: u64,
    /// The phase that begins at this present (a long frame may skip windows).
    next: u64,
    mean: f32,
    median: f32,
    most: f32,
    frames: usize,
    draws: u64,
}

/// The frames' mean, median and nine tenths.
fn summary(frames: &mut [f32]) -> (f32, f32, f32) {
    if frames.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let mean = frames.iter().sum::<f32>() / frames.len() as f32;
    frames.sort_by(f32::total_cmp);
    (mean, frames[frames.len() / 2], frames[frames.len() * 9 / 10])
}

/// Whether a present is the first frame of a settled world
/// (`VICTORY_AB_MIN_DRAWS`): it draws them all, and fewer pipelines are
/// still queued than a hundredth of its draws. (The queue of a load stood at
/// 3,518 behind the first world frame and took 3 min to fall under 48; it
/// then parks at 1-2 for the rest of the run, so a count of zero would never
/// begin the clock.)
fn settled_world(min_draws: u64, per_frame: u64, pipelining: u64) -> bool {
    per_frame >= min_draws && pipelining * 100 <= per_frame
}

impl Windows {
    /// A clock whose first present is at `t`, its draws `drawn`.
    fn new(t: f64, drawn: u64, min_draws: u64) -> Windows {
        Windows {
            lead_in: min_draws > 0,
            started: t,
            number: 0,
            began: t,
            last: t,
            drawn,
            frames: Vec::new(),
            draws: 0,
        }
    }

    /// A present at `t`; the draws since the last one are `drawn - self.drawn`
    /// ([`crate::draw::drawn`]), `pipelining` the pipelines still queued
    /// ([`crate::pipeline::waiting`]). Whether a phase ended (the caller logs
    /// it and turns the switches).
    fn present(&mut self, t: f64, drawn: u64, pipelining: u64, asked: &Asked) -> Option<Ended> {
        let per_frame = drawn.saturating_sub(self.drawn);
        if self.lead_in {
            (self.last, self.drawn) = (t, drawn);
            if !settled_world(asked.min_draws, per_frame, pipelining) {
                return None;
            }
            // The world is up and its pipelines are made: phase 0 begins
            // here, and this frame is not one of the phase's.
            self.lead_in = false;
            self.started = t;
            self.began = t;
            return None;
        }
        if t - self.began > 1.0 {
            self.frames.push(((t - self.last) * 1000.0) as f32);
            self.draws += per_frame;
        }
        (self.last, self.drawn) = (t, drawn);
        let number = ((t - self.started) / asked.seconds) as u64;
        if number == self.number {
            return None;
        }
        let (mean, median, most) = summary(&mut self.frames);
        let ended = Ended { number: self.number, next: number, mean, median, most, frames: self.frames.len(), draws: self.draws };
        (self.number, self.began, self.draws) = (number, t, 0);
        self.frames.clear();
        Some(ended)
    }
}

/// The title's present ends on this thread. `change`: called when another
/// phase begins, before any switch changes, with what `switch` is and what it
/// will be.
pub(crate) fn presented(change: impl Fn(&str, bool, bool)) {
    let Some(asked) = asked() else {
        return;
    };
    static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
    static CLOCK: Mutex<Option<Windows>> = Mutex::new(None);
    let t = EPOCH.get_or_init(std::time::Instant::now).elapsed().as_secs_f64();
    let drawn = crate::draw::drawn();
    let pipelining = crate::pipeline::waiting();
    let ended = {
        let mut clock = CLOCK.lock().unwrap_or_else(|e| e.into_inner());
        clock.get_or_insert_with(|| Windows::new(t, drawn, asked.min_draws)).present(t, drawn, pipelining, asked)
    };
    let Some(ended) = ended else {
        return;
    };
    let bits = |number: u64| (number % (1 << asked.switches.len())) as u32;
    let (was, will) = (bits(ended.number), bits(ended.next));
    let on: Vec<&str> = asked.switches.iter().enumerate().filter(|(n, _)| was >> n & 1 != 0).map(|(_, s)| s.as_str()).collect();
    tracing::info!(
        "A/B phase {} bits {was} on [{}]: {} frames, mean {:.1} ms, median {:.1}, p90 {:.1}, {:.0} draws a frame",
        ended.number,
        on.join(" "),
        ended.frames,
        ended.mean,
        ended.median,
        ended.most,
        ended.draws as f64 / ended.frames.max(1) as f64
    );
    for (n, switch) in asked.switches.iter().enumerate() {
        change(switch, was >> n & 1 != 0, will >> n & 1 != 0);
    }
    BITS.store(will, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(seconds: f64, min_draws: u64) -> Asked {
        Asked { seconds, switches: vec!["VICTORY_A".to_string()], min_draws }
    }

    #[test]
    fn switches_and_seconds_are_read_and_frames_summed_up() {
        let a = parse("10, VICTORY_A,VICTORY_B").unwrap();
        assert_eq!((a.seconds, a.switches), (10.0, vec!["VICTORY_A".to_string(), "VICTORY_B".to_string()]));
        assert_eq!(a.min_draws, 0);
        assert!(parse("10").is_none());
        assert!(parse("x,VICTORY_A").is_none());
        assert!(parse("0,VICTORY_A").is_none());
        assert_eq!(summary(&mut [30.0, 10.0, 20.0]), (20.0, 20.0, 30.0));
        assert_eq!(summary(&mut []), (0.0, 0.0, 0.0));
        assert_eq!(pick("VICTORY_NONE_SUCH"), None);
    }

    /// MUST FAIL on the old clock (which began at the first present): the
    /// load's frames of ten draws a frame for a minute are no phase's, nor is
    /// the first frame of the world while 3,022 pipelines are still queued
    /// behind it; phase 0 is the world's own 6,000-draw frames once they are
    /// made. Run 20261201-232227: presents of 7-13 draws until 21:23:31, then
    /// the first world frame (6,873 draws) took 21 s - logged as phase 3's
    /// one frame, the first window with both beside switches on.
    #[test]
    fn the_clock_waits_for_the_world_and_leaves_the_load_out() {
        let a = asked(20.0, 1000);
        // The first present at zero; the load: one present a second, ten
        // draws each, for a minute.
        let mut w = Windows::new(0.0, 0, a.min_draws);
        let mut drawn = 0;
        for second in 1..=60 {
            drawn += 10;
            assert_eq!(w.present(second as f64, drawn, 3518, &a).map(|e| e.number), None, "the load is no phase at {second}");
        }
        // The first frame of the world: 6,873 draws, but 3,022 pipelines are
        // still queued behind it - not yet.
        drawn += 6873;
        assert_eq!(w.present(61.0, drawn, 3022, &a).map(|e| e.number), None, "a pipeline storm is no phase");
        // The next frame: 6,000 draws and the queue down to 48 (it parks at
        // 1-2) - it begins the clock, without being counted as a frame.
        drawn += 6000;
        assert_eq!(w.present(62.0, drawn, 48, &a).map(|e| e.number), None);
        // The world: 6,000 draws a frame, one a second.
        let mut ended = None;
        for second in 63..=83 {
            drawn += 6000;
            if let Some(e) = w.present(second as f64, drawn, 48, &a) {
                ended = Some(e);
                break;
            }
        }
        let e = ended.expect("phase 0 ends after its 20 s");
        assert_eq!(e.number, 0);
        assert_eq!(e.frames, 19, "the first second of the phase is left out");
        assert_eq!(e.draws / e.frames as u64, 6000, "the load's ten-draw frames are not phase 0's");
        assert!(e.mean > 900.0 && e.mean < 1100.0, "one-second frames at the world's size, not the load's");
    }

    /// The old way, and as before: `VICTORY_AB_MIN_DRAWS=0` begins at the
    /// first present, whatever it draws.
    #[test]
    fn without_the_gate_the_first_present_begins_the_clock() {
        let a = asked(20.0, 0);
        let mut w = Windows::new(0.0, 0, a.min_draws);
        let mut drawn = 0;
        let mut ended = None;
        for second in 1..=40 {
            drawn += 10;
            if let Some(e) = w.present(second as f64, drawn, 3518, &a) {
                ended = Some(e);
                break;
            }
        }
        let e = ended.expect("phase 0 ends after its 20 s");
        assert_eq!((e.number, e.frames), (0, 19));
        assert_eq!(e.draws / e.frames as u64, 10);
    }
}