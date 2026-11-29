//! Camera angles shared between the native mouse hook (`victory-hle`'s
//! `mousehook`) and the control port (`victory-gpu`'s `get_camera` /
//! `set_camera`).
//!
//! The title's look code gives per-frame radian DELTAS (the hook adds the
//! mouse's to them), not absolute angles. The absolute heading and pitch
//! the hook can see are the follow camera's (`camFollowAutoCenter`'s
//! heading and pitch floats, observed on each call). `set_camera` therefore
//! injects the delta `target - observed` through the same look block, once
//! per new observation, and keeps doing so while the optional hold lasts.
//! The look block's sign against the observed angle is learned from what
//! the first correction did. Angles are radians; heading wraps to -pi..=pi.

use std::f32::consts::PI;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// Smaller than this (radians, about 0.06 deg) counts as reached.
pub const TOLERANCE: f32 = 1.0e-3;

/// Wraps an angle to -pi..=pi.
pub fn wrap(a: f32) -> f32 {
    if !a.is_finite() {
        return 0.0;
    }
    let mut r = a % (2.0 * PI);
    if r > PI {
        r -= 2.0 * PI;
    } else if r < -PI {
        r += 2.0 * PI;
    }
    r
}

/// What `get_camera` says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Observed {
    /// Absolute heading and pitch of the follow camera, if seen yet.
    pub angles: Option<(f32, f32)>,
    /// Observations so far (grows once per camera update that saw them).
    pub seq: u64,
    /// Sum of every look delta (the title's own and ours) the hook saw: a
    /// relative heading and pitch since the first look call.
    pub accum: (f32, f32),
    /// Look calls seen (the hook is alive when it grows).
    pub looks: u64,
}

/// A pending `set_camera`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lock {
    pub heading: f32,
    pub pitch: f32,
    /// Engine milliseconds until which to keep correcting; 0 = none.
    pub until_ms: u32,
    /// Look calls to keep correcting when the engine clock is unknown.
    pub frames: u32,
}

struct State {
    lock: Option<Lock>,
    /// Observation `seq` the last correction was applied against.
    applied_seq: u64,
    /// The last requested `(heading_error, observed_heading_before)`.
    last: Option<(f32, f32)>,
    /// +1 or -1: the look block's sign against the observed angle.
    sign: f32,
    reached: bool,
}

static STATE: Mutex<State> = Mutex::new(State { lock: None, applied_seq: 0, last: None, sign: 1.0, reached: false });
static HAVE: AtomicBool = AtomicBool::new(false);
static OBS_H: AtomicU32 = AtomicU32::new(0);
static OBS_P: AtomicU32 = AtomicU32::new(0);
static OBS_SEQ: AtomicU64 = AtomicU64::new(0);
static ACC_H: AtomicU32 = AtomicU32::new(0);
static ACC_P: AtomicU32 = AtomicU32::new(0);
static LOOKS: AtomicU64 = AtomicU64::new(0);
static LOCKED: AtomicBool = AtomicBool::new(false);

/// The hook saw the follow camera's absolute angles.
pub fn observe(heading: f32, pitch: f32) {
    if !heading.is_finite() || !pitch.is_finite() {
        return;
    }
    OBS_H.store(heading.to_bits(), Ordering::Relaxed);
    OBS_P.store(pitch.to_bits(), Ordering::Relaxed);
    HAVE.store(true, Ordering::Release);
    OBS_SEQ.fetch_add(1, Ordering::Release);
}

/// The hook saw one look block's final deltas (after the mouse's and ours).
pub fn note_look(dh: f32, dp: f32) {
    let h = f32::from_bits(ACC_H.load(Ordering::Relaxed)) + if dh.is_finite() { dh } else { 0.0 };
    let p = f32::from_bits(ACC_P.load(Ordering::Relaxed)) + if dp.is_finite() { dp } else { 0.0 };
    ACC_H.store(h.to_bits(), Ordering::Relaxed);
    ACC_P.store(p.to_bits(), Ordering::Relaxed);
    LOOKS.fetch_add(1, Ordering::Relaxed);
}

/// The current numbers.
pub fn observed() -> Observed {
    let have = HAVE.load(Ordering::Acquire);
    Observed {
        angles: have.then(|| (f32::from_bits(OBS_H.load(Ordering::Relaxed)), f32::from_bits(OBS_P.load(Ordering::Relaxed)))),
        seq: OBS_SEQ.load(Ordering::Acquire),
        accum: (f32::from_bits(ACC_H.load(Ordering::Relaxed)), f32::from_bits(ACC_P.load(Ordering::Relaxed))),
        looks: LOOKS.load(Ordering::Relaxed),
    }
}

/// True while a `set_camera` is still being applied.
pub fn is_locked() -> bool {
    LOCKED.load(Ordering::Relaxed)
}

/// Asks for the camera to turn to `heading`/`pitch`, correcting while
/// `hold_ms` lasts (0: until reached once). `now_ms` is the engine clock,
/// when known.
pub fn set(heading: f32, pitch: f32, hold_ms: u32, now_ms: Option<u32>) {
    let (until_ms, frames) = match now_ms {
        Some(n) if hold_ms > 0 => (n.wrapping_add(hold_ms), 0),
        Some(_) => (0, 0),
        None => (0, hold_ms / 16),
    };
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.lock = Some(Lock { heading: wrap(heading), pitch, until_ms, frames });
    st.applied_seq = 0;
    st.last = None;
    st.reached = false;
    LOCKED.store(true, Ordering::Relaxed);
}

/// Drops any pending `set_camera`.
pub fn clear() {
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.lock = None;
    LOCKED.store(false, Ordering::Relaxed);
}

/// Called by the hook once per look call: the `(heading, pitch)` radian
/// delta to add to the look block, if any. `now_ms` is the engine clock.
pub fn correction(now_ms: u32) -> Option<(f32, f32)> {
    if !LOCKED.load(Ordering::Relaxed) {
        return None;
    }
    let obs = observed();
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let lock = st.lock?;
    let (h, p) = obs.angles?;
    if obs.seq == st.applied_seq {
        return None; // the last correction is not seen yet: would overshoot
    }
    // Learn the block's sign from what the last correction did.
    if let Some((asked, before)) = st.last.take() {
        let moved = wrap(h - before);
        if asked.abs() > 0.02 && moved.abs() > 0.5 * asked.abs() && moved * asked < 0.0 {
            st.sign = -st.sign;
        }
    }
    let timed = lock.until_ms != 0 && (lock.until_ms.wrapping_sub(now_ms) as i32) > 0;
    let framed = lock.frames > 0;
    let holding = timed || framed;
    if framed && let Some(l) = st.lock.as_mut() {
        l.frames -= 1;
    }
    let eh = wrap(lock.heading - h);
    let ep = lock.pitch - p;
    let reached = eh.abs() <= TOLERANCE && ep.abs() <= TOLERANCE;
    if reached {
        st.reached = true;
    }
    if (reached || st.reached) && !holding || (!reached && !st.reached && !holding && lock.until_ms != 0) {
        // One shot done, or the hold has run out.
        st.lock = None;
        LOCKED.store(false, Ordering::Relaxed);
        return None;
    }
    if reached {
        return None;
    }
    st.applied_seq = obs.seq;
    st.last = Some((eh, h));
    Some((st.sign * eh, st.sign * ep))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps() {
        assert!((wrap(0.5) - 0.5).abs() < 1e-6);
        assert!((wrap(-4.0) - (2.0 * PI - 4.0)).abs() < 1e-5);
        assert!((wrap(2.0 * PI + 0.25) - 0.25).abs() < 1e-5);
        assert_eq!(wrap(f32::NAN), 0.0);
    }

    #[test]
    fn corrects_once_per_observation_and_learns_sign() {
        // One test: the state is process-wide.
        clear();
        assert_eq!(correction(0), None);
        observe(0.0, 0.0);
        set(1.0, 0.2, 0, Some(1000));
        let (dh, dp) = correction(1000).expect("first correction");
        assert!((dh - 1.0).abs() < 1e-5 && (dp - 0.2).abs() < 1e-5);
        // No new observation yet: no second correction (it would overshoot).
        assert_eq!(correction(1016), None);
        // The camera moved the other way: the block's sign is inverted.
        observe(-0.8, -0.1);
        let (dh, _) = correction(1032).expect("after the sign flip");
        assert!(dh < 0.0, "sign flipped, got {dh}");
        // Now it moves as asked (inverted block): no further flip, and reached ends the shot.
        observe(1.0, 0.2);
        assert_eq!(correction(1048), None);
        assert!(!is_locked());
        // A hold keeps the lock past reaching it.
        set(0.0, 0.0, 500, Some(2000));
        observe(0.0, 0.0);
        assert_eq!(correction(2016), None);
        assert!(is_locked());
        observe(0.3, 0.0);
        assert!(correction(2032).is_some());
        observe(0.0, 0.0);
        assert_eq!(correction(2600), None);
        assert!(!is_locked());
        clear();
    }
}
