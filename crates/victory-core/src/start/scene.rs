//! The cutscene watch: what the title-thread tick reads each frame (the
//! cutscene camera directors, the script camera director, and every few
//! frames the title's running animated scenes), kept here with the moments
//! a cutscene starts and ends.
//!
//! A cutscene counts as playing while a cutscene camera shows the picture
//! or a scene whose definition is a cutscene's (or skippable) is starting
//! or playing: the title's own "is a cutscene running" reads the same
//! scenes. It ends once neither has been seen for [`END_QUIET_MS`], so a
//! cut between two cameras is not an end.

use std::sync::Mutex;

/// Quiet this long (ms) before a cutscene counts as over.
pub const END_QUIET_MS: u64 = 500;

/// A cutscene scene as the tick read it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scene {
    pub name_hash: u32,
    /// Seconds played, and the scene's length.
    pub time: f32,
    pub duration: f32,
    /// The game would let it be skipped now (its can-skip command).
    pub skippable: bool,
    /// Its script let it be skipped.
    pub script_skippable: bool,
    pub was_skipped: bool,
}

/// One tick's read.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Read {
    /// A cutscene camera director shows the picture.
    pub camera: bool,
    /// The scenes were walked this tick: the first cutscene among them, or
    /// none. `None`: not walked this tick (the last walk stands).
    pub scenes: Option<Option<Scene>>,
    /// The script camera director: `Some(true)` while it shows the picture
    /// (or blends in or out).
    pub script_camera: Option<bool>,
}

/// The watch's view now.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Now {
    /// The tick can read the title's state (the local bindings are there).
    pub known: bool,
    /// A cutscene plays (until [`END_QUIET_MS`] after the last sign of it).
    pub playing: bool,
    pub camera: bool,
    pub scene: Option<Scene>,
    pub script_camera: Option<bool>,
    /// When the cutscene playing began.
    pub since_ms: u64,
    /// Cutscenes seen since launch.
    pub seen: u32,
}

/// A change worth a log line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Started { scene: Option<Scene>, camera: bool },
    Ended { ms: u64, skipped: bool },
}

#[derive(Debug, Default)]
pub struct Watch {
    now: Now,
    last_scene: Option<Scene>,
    quiet_since: Option<u64>,
    skipped: bool,
}

impl Watch {
    /// Takes one tick's read at `now_ms`.
    pub fn update(&mut self, read: Read, now_ms: u64) -> Option<Event> {
        self.now.known = true;
        if let Some(scene) = read.scenes {
            self.last_scene = scene;
        }
        self.now.camera = read.camera;
        self.now.script_camera = read.script_camera;
        self.now.scene = self.last_scene;
        let sign = read.camera || self.last_scene.is_some();
        if self.last_scene.is_some_and(|s| s.was_skipped) {
            self.skipped = true;
        }
        match (self.now.playing, sign) {
            (false, true) => {
                self.now.playing = true;
                self.now.since_ms = now_ms;
                self.now.seen += 1;
                self.quiet_since = None;
                self.skipped = self.last_scene.is_some_and(|s| s.was_skipped);
                Some(Event::Started { scene: self.last_scene, camera: read.camera })
            }
            (true, true) => {
                self.quiet_since = None;
                None
            }
            (true, false) => {
                let quiet = *self.quiet_since.get_or_insert(now_ms);
                if now_ms.saturating_sub(quiet) >= END_QUIET_MS {
                    self.now.playing = false;
                    self.quiet_since = None;
                    Some(Event::Ended { ms: quiet.saturating_sub(self.now.since_ms), skipped: self.skipped })
                } else {
                    None
                }
            }
            (false, false) => None,
        }
    }

    pub fn now(&self) -> Now {
        self.now
    }
}

static WATCH: Mutex<Option<Watch>> = Mutex::new(None);

/// For the tick: one read; the change it makes, if any.
pub fn publish(read: Read, now_ms: u64) -> Option<Event> {
    let mut w = WATCH.lock().unwrap_or_else(|e| e.into_inner());
    w.get_or_insert_with(Watch::default).update(read, now_ms)
}

/// For the tick: the title's state cannot be read (no local bindings).
pub fn publish_unknown() {
    let mut w = WATCH.lock().unwrap_or_else(|e| e.into_inner());
    w.get_or_insert_with(Watch::default).now.known = false;
}

/// The watch now (`None` before the tick's first read).
pub fn now() -> Option<Now> {
    WATCH.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(Watch::now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(skipped: bool) -> Scene {
        Scene { name_hash: 0x1234, time: 1.0, duration: 30.0, skippable: true, script_skippable: true, was_skipped: skipped }
    }

    #[test]
    fn start_cut_between_cameras_and_end() {
        let mut w = Watch::default();
        assert_eq!(w.update(Read::default(), 0), None);
        assert!(!w.now().playing && w.now().known);
        // The camera first, the scene walk a few frames later.
        let e = w.update(Read { camera: true, ..Read::default() }, 100);
        assert_eq!(e, Some(Event::Started { scene: None, camera: true }));
        assert_eq!(w.update(Read { camera: true, scenes: Some(Some(scene(false))), ..Read::default() }, 200), None);
        assert_eq!(w.now().scene.map(|s| s.name_hash), Some(0x1234));
        // A cut: the camera off for 300 ms, the scene walk not run.
        assert_eq!(w.update(Read::default(), 300), None);
        // The last walk still saw the scene: still playing.
        assert!(w.now().playing);
        // The walk finds no scene, the camera is off: quiet from 1000.
        assert_eq!(w.update(Read { scenes: Some(None), ..Read::default() }, 1000), None);
        assert!(w.now().playing, "quiet less than END_QUIET_MS");
        assert_eq!(w.update(Read::default(), 1499), None);
        assert_eq!(w.update(Read::default(), 1500), Some(Event::Ended { ms: 900, skipped: false }));
        assert!(!w.now().playing);
        assert_eq!(w.now().seen, 1);
    }

    #[test]
    fn a_skip_is_remembered_and_a_new_one_counts() {
        let mut w = Watch::default();
        assert!(matches!(w.update(Read { scenes: Some(Some(scene(false))), ..Read::default() }, 0), Some(Event::Started { .. })));
        assert_eq!(w.update(Read { scenes: Some(Some(scene(true))), ..Read::default() }, 100), None);
        assert_eq!(w.update(Read { scenes: Some(None), ..Read::default() }, 200), None);
        assert_eq!(w.update(Read::default(), 800), Some(Event::Ended { ms: 200, skipped: true }));
        assert!(matches!(w.update(Read { camera: true, ..Read::default() }, 5000), Some(Event::Started { .. })));
        assert_eq!(w.now().seen, 2);
        assert_eq!(w.now().since_ms, 5000);
    }

    #[test]
    fn script_camera_is_carried_not_a_cutscene() {
        let mut w = Watch::default();
        assert_eq!(w.update(Read { script_camera: Some(true), ..Read::default() }, 0), None);
        assert!(!w.now().playing);
        assert_eq!(w.now().script_camera, Some(true));
    }
}
