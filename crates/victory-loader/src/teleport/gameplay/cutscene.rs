//! Cutscenes and the camera directors, read on the title thread for the
//! start state and the cutscene watch (`victory_core::start`), from the
//! same-build layout of VIper (viper-community/viper 4d25e17d,
//! GPL-3.0-or-later): the animated-scene manager the title's own "is a
//! cutscene running" query reads (under its reader lock), the three camera
//! directors that show animated scenes, the script camera director, and the
//! skip command the mission scripts run when the player holds skip.
//!
//! A cutscene counts as playing as the title's own query counts it (its
//! walk at image+0x3145333 of 1.0.2.1: a scene in state 6 to 9 whose
//! definition has flag 0x40), widened to VIper's skippable scenes (flag 4).
//!
//! Every address and offset is in the local address file
//! (`menu-symbol` with its first bytes, `menu-value`); the data globals are
//! taken from the checked instruction that reads them (`mov`/`lea` with a
//! rip-relative operand), so a different build is refused even when only
//! data moved. Missing keys: the watch says "unknown" and nothing is called.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use super::{bindings, native, read, symbol, value};
use victory_core::start::scene::{self, Event, Read, Scene};

/// The keys this needs (all of them, or the watch stays unknown).
pub(super) const KEYS: [&str; 30] = [
    "scene_read_lock",
    "scene_read_unlock",
    "scene_manager_read",
    "scene_manager_lock_read",
    "scene_can_skip",
    "scene_skip",
    "scene_camera_1",
    "scene_camera_2",
    "scene_camera_3",
    "script_camera_director",
    "camera_stop_rendering",
    "scene_mgr_group_count",
    "scene_mgr_groups",
    "scene_mgr_group_size",
    "scene_ref_id",
    "scene_definition",
    "scene_name_hash",
    "scene_state",
    "scene_time",
    "scene_duration",
    "scene_flags",
    "scene_script_skippable",
    "scene_was_skipped",
    "scene_def_flags",
    "scene_def_skippable",
    "scene_def_cutscene",
    "scene_state_first",
    "scene_state_last",
    "camera_render_state",
    "camera_not_rendering",
];

/// Also needed: the director's suspended byte.
const SUSPENDED: &str = "camera_suspended";

/// The camera check (optional): the title's gameplay-camera and
/// final-rendered-camera position commands, each with its own hash store
/// (`*_id`, the handler's `movabs rcx, <hash>`) checked too. When the two
/// positions part, another camera (cinematic, idle, script, cutscene) draws.
pub(super) const CAMERA_KEYS: [&str; 4] = ["cam_gameplay_coord", "cam_gameplay_coord_id", "cam_rendered_coord", "cam_rendered_coord_id"];
static CAMERA_READY: AtomicBool = AtomicBool::new(false);
/// The camera gap is read every this many ticks.
const CAMERA_EVERY: u32 = 5;

static READY: AtomicBool = AtomicBool::new(false);
static TICKS: AtomicU32 = AtomicU32::new(0);
/// The scenes are walked every this many ticks (and whenever a cutscene
/// camera shows or a skip is asked).
const WALK_EVERY: u32 = 10;

/// The addresses, resolved once at configure time.
#[derive(Clone, Copy, Debug, Default)]
struct Sites {
    lock_enter: usize,
    lock_leave: usize,
    manager: usize,
    lock: usize,
    can_skip: usize,
    skip: usize,
    directors: [usize; 3],
    script_director: usize,
    stop_rendering: usize,
}

static SITES: std::sync::OnceLock<Sites> = std::sync::OnceLock::new();

/// The global a checked `op reg, [rip+disp32]` at `key` reads: the
/// instruction is 7 bytes, the displacement at +3.
fn rip_global(key: &str) -> Result<usize, String> {
    let at = symbol(key)?;
    let mut disp = [0u8; 4];
    if !read(at + 3, &mut disp) {
        return Err(format!("{key}: unreadable"));
    }
    let target = (at as i64 + 7 + i64::from(i32::from_le_bytes(disp))) as usize;
    let b = bindings()?;
    if !(b.base..b.base + b.size).contains(&target) {
        return Err(format!("{key}: global outside the title image"));
    }
    Ok(target)
}

fn resolve() -> Result<Sites, String> {
    Ok(Sites {
        lock_enter: symbol("scene_read_lock")?,
        lock_leave: symbol("scene_read_unlock")?,
        manager: rip_global("scene_manager_read")?,
        lock: rip_global("scene_manager_lock_read")?,
        can_skip: symbol("scene_can_skip")?,
        skip: symbol("scene_skip")?,
        directors: [rip_global("scene_camera_1")?, rip_global("scene_camera_2")?, rip_global("scene_camera_3")?],
        script_director: rip_global("script_camera_director")?,
        stop_rendering: symbol("camera_stop_rendering")?,
    })
}

/// After the bindings are in: whether everything is there (logged once).
pub(in crate::teleport) fn configure() {
    if !victory_core::start::watch_cutscenes() {
        return;
    }
    let missing: Vec<&str> = KEYS.iter().chain([&SUSPENDED]).copied().filter(|k| bindings().is_ok_and(|b| !b.has(k))).collect();
    if !missing.is_empty() || bindings().is_err() {
        // Each missing key: not in the file, or what the running image has
        // there (bytes our loader patches, e.g. its `gs:[0x58]` rewrite,
        // differ from the file's: the line must check only bytes before them).
        let why: Vec<String> = missing
            .iter()
            .map(|k| match bindings().ok().and_then(|b| b.mismatched.get(*k)) {
                Some((rva, expected, found)) => format!("{k} at image+{rva:#x}: expected {expected}, found {found}"),
                None => format!("{k}: no line in the local address file"),
            })
            .collect();
        tracing::warn!(
            missing = missing.len(),
            first = missing.first().copied().unwrap_or("all (no local bindings)"),
            details = %why.join("; "),
            "cutscene watch: local address lines missing or not this build: cutscenes cannot be seen or skipped"
        );
        return;
    }
    match resolve() {
        Ok(s) => {
            let _ = SITES.set(s);
            READY.store(true, Ordering::Release);
            tracing::info!("cutscene watch: scene manager, camera directors and the skip command found");
            let camera_missing: Vec<String> = CAMERA_KEYS
                .iter()
                .filter(|k| bindings().is_ok_and(|b| !b.has(k)))
                .map(|k| match bindings().ok().and_then(|b| b.mismatched.get(*k)) {
                    Some((rva, expected, found)) => format!("{k} at image+{rva:#x}: expected {expected}, found {found}"),
                    None => format!("{k}: no line"),
                })
                .collect();
            if camera_missing.is_empty() {
                CAMERA_READY.store(true, Ordering::Release);
                tracing::info!("camera check: the gameplay and final rendered camera commands found");
            } else {
                tracing::warn!(details = %camera_missing.join("; "), "camera check: not available (cinematic camera not seen)");
            }
        }
        Err(e) => tracing::warn!(error = %e, "cutscene watch: not this build: cutscenes cannot be seen or skipped"),
    }
}

fn plausible(p: usize) -> bool {
    (0x1_0000..0x7FFF_FFFF_0000).contains(&p) && p & 7 == 0
}

fn get<const N: usize>(at: usize) -> Option<[u8; N]> {
    let mut b = [0u8; N];
    read(at, &mut b).then_some(b)
}

fn u8_at(at: usize) -> Option<u8> {
    get::<1>(at).map(|b| b[0])
}

fn u32_at(at: usize) -> Option<u32> {
    get(at).map(u32::from_le_bytes)
}

fn f32_at(at: usize) -> Option<f32> {
    get(at).map(f32::from_le_bytes)
}

fn usize_at(at: usize) -> Option<usize> {
    get(at).map(usize::from_le_bytes)
}

/// A field offset or flag from the local file (checked complete at configure).
fn v(key: &str) -> usize {
    value(key).unwrap_or(0)
}

/// Whether a director shows the picture: it exists, is not suspended, and
/// its render state is not "not rendering".
fn rendering(director_global: usize) -> Option<bool> {
    let d = usize_at(director_global)?;
    if !plausible(d) {
        return Some(false);
    }
    let state = u32_at(d + v("camera_render_state"))?;
    let suspended = u8_at(d + v(SUSPENDED))? != 0;
    Some(!suspended && state as usize != v("camera_not_rendering"))
}

/// One scene as the manager holds it.
#[derive(Clone, Copy, Debug)]
struct Entry {
    id: u32,
    ptr: usize,
    scene: Scene,
    cutscene: bool,
}

/// Every scene, read under the manager's reader lock (as the title's own
/// query reads them).
///
/// # Safety
/// The title thread, with the bindings resolved.
unsafe fn scenes(s: &Sites) -> Vec<Entry> {
    let mut out = Vec::new();
    let Some(mgr) = usize_at(s.manager).filter(|&m| plausible(m)) else { return out };
    // SAFETY: both functions matched their bytes for this build; the guard
    // is ours (larger than the lock pointer it keeps).
    let (enter, leave) = unsafe {
        (
            std::mem::transmute::<usize, unsafe extern "C" fn(*mut [usize; 4], usize)>(s.lock_enter),
            std::mem::transmute::<usize, unsafe extern "C" fn(usize)>(s.lock_leave),
        )
    };
    let mut guard = [0usize; 4];
    // SAFETY: as above.
    unsafe { enter(&raw mut guard, s.lock) };
    let groups = u32_at(mgr + v("scene_mgr_group_count")).unwrap_or(0) as usize;
    let base = usize_at(mgr + v("scene_mgr_groups")).unwrap_or(0);
    let size = v("scene_mgr_group_size");
    if plausible(base) && groups <= 64 && size == 16 + 16 * 16 {
        let (first, last) = (v("scene_state_first") as u32, v("scene_state_last") as u32);
        let kinds = (v("scene_def_cutscene") | v("scene_def_skippable")) as u8;
        for gi in 0..groups {
            let mut grp = [0u8; 16 + 16 * 16];
            if !read(base + size * gi, &mut grp) {
                continue;
            }
            for j in 0..16 {
                if grp[j] >= 0x80 {
                    continue;
                }
                let e = 16 + 16 * j;
                let id = u32::from_le_bytes(grp[e..e + 4].try_into().unwrap());
                let ptr = usize::from_le_bytes(grp[e + 8..e + 16].try_into().unwrap());
                if !plausible(ptr) {
                    continue;
                }
                let def = usize_at(ptr + v("scene_definition")).unwrap_or(0);
                let def_flags = if plausible(def) { u8_at(def + v("scene_def_flags")).unwrap_or(0) } else { 0 };
                let flags = u8_at(ptr + v("scene_flags")).unwrap_or(0);
                let state = u32_at(ptr + v("scene_state")).unwrap_or(0);
                let scene = Scene {
                    name_hash: u32_at(ptr + v("scene_name_hash")).unwrap_or(0),
                    time: f32_at(ptr + v("scene_time")).unwrap_or(0.0),
                    duration: f32_at(ptr + v("scene_duration")).unwrap_or(0.0),
                    // The definition allows it; narrowed by the can-skip
                    // command in `cutscene`.
                    skippable: def_flags & v("scene_def_skippable") as u8 != 0,
                    script_skippable: flags & v("scene_script_skippable") as u8 != 0,
                    was_skipped: flags & v("scene_was_skipped") as u8 != 0,
                };
                let cutscene = def_flags & kinds != 0 && (first..=last).contains(&state);
                out.push(Entry { id, ptr, scene, cutscene });
            }
        }
    }
    // SAFETY: the lock taken above.
    unsafe { leave(s.lock) };
    out
}

/// A script scene reference: the id at `scene_ref_id`.
#[repr(C, align(8))]
struct SceneRef([u32; 4]);

fn scene_ref(id: u32) -> SceneRef {
    let mut r = SceneRef([0; 4]);
    r.0[(v("scene_ref_id") / 4).min(3)] = id;
    r
}

/// The can-skip command (it does its own locking).
///
/// # Safety
/// The title thread.
unsafe fn can_skip(s: &Sites, id: u32) -> bool {
    // SAFETY: matched its bytes for this build; takes a scene reference.
    let f = unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*const SceneRef) -> u8>(s.can_skip) };
    // SAFETY: as above.
    unsafe { f(&scene_ref(id)) != 0 }
}

/// The first cutscene playing, with whether the game lets it be skipped now.
///
/// # Safety
/// The title thread.
unsafe fn cutscene(s: &Sites) -> Option<Scene> {
    // SAFETY: the caller's promise.
    let found = unsafe { scenes(s) }.into_iter().find(|e| e.cutscene)?;
    let mut scene = found.scene;
    scene.skippable = scene.skippable && scene.script_skippable && !scene.was_skipped
        // SAFETY: the caller's promise.
        && unsafe { can_skip(s, found.id) };
    Some(scene)
}

/// Skips every cutscene the game lets be skipped now (VIper's
/// `skip_cutscenes`): the skip command, once a scene; `force` first marks
/// a scene skippable for its script the way its "skip allowed" event does.
/// How many were skipped.
///
/// # Safety
/// The title thread.
unsafe fn skip(s: &Sites, force: bool) -> u32 {
    let mut n = 0;
    // SAFETY: the caller's promise.
    for e in unsafe { scenes(s) } {
        if !e.cutscene || e.scene.was_skipped {
            continue;
        }
        if force && !e.scene.script_skippable {
            // The scene is still the one just read (same id, same object).
            // SAFETY: the caller's promise.
            if unsafe { scenes(s) }.iter().any(|t| t.id == e.id && t.ptr == e.ptr) {
                let at = e.ptr + v("scene_flags");
                if let Some(f) = u8_at(at) {
                    // SAFETY: a flag byte of a live scene, read just above.
                    unsafe { (at as *mut u8).write_volatile(f | v("scene_script_skippable") as u8) };
                }
            }
        }
        // SAFETY: the caller's promise.
        if unsafe { can_skip(s, e.id) } {
            // SAFETY: matched its bytes for this build; takes a scene reference.
            let f = unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*const SceneRef)>(s.skip) };
            // SAFETY: as above.
            unsafe { f(&scene_ref(e.id)) };
            n += 1;
        }
    }
    n
}

/// Hands a script camera's picture back to the gameplay camera (the base
/// director's stop, no blend). Whether one was showing.
///
/// # Safety
/// The title thread.
unsafe fn release_camera(s: &Sites) -> bool {
    let Some(d) = usize_at(s.script_director).filter(|&d| plausible(d)) else { return false };
    if !rendering(s.script_director).unwrap_or(false) {
        return false;
    }
    // SAFETY: matched its bytes for this build; `d` is the live director.
    let stop = unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(usize, u32, u8)>(s.stop_rendering) };
    // SAFETY: as above.
    unsafe { stop(d, 0, 1) };
    true
}

/// A position command's answer (`() -> Vec3`, two result slots).
///
/// # Safety
/// The title thread; `key` a checked no-argument position command.
unsafe fn position(key: &str) -> Option<[f32; 3]> {
    // SAFETY: the caller's promise.
    let r = unsafe { native(key, &mut [], 2) }.ok()?;
    let v = [f32::from_bits(r[0] as u32), f32::from_bits((r[0] >> 32) as u32), f32::from_bits(r[1] as u32)];
    v.iter().all(|x| x.is_finite()).then_some(v)
}

/// Metres between the final rendered camera and the gameplay camera.
///
/// # Safety
/// The title thread, with the camera keys checked.
unsafe fn camera_gap() -> Option<f32> {
    // SAFETY: the caller's promise.
    let (g, f) = unsafe { (position("cam_gameplay_coord")?, position("cam_rendered_coord")?) };
    Some(((g[0] - f[0]).powi(2) + (g[1] - f[1]).powi(2) + (g[2] - f[2]).powi(2)).sqrt())
}

fn hash(scene: Option<Scene>) -> String {
    scene.map_or("-".into(), |s| format!("{:08x}", s.name_hash))
}

/// One title-thread tick: reads the directors (and every [`WALK_EVERY`]
/// ticks the scenes), publishes them, logs a cutscene's start and end, and
/// runs an asked skip or camera hand-back.
///
/// # Safety
/// The title thread (the main tick hook).
pub(in crate::teleport) unsafe fn tick() {
    if !READY.load(Ordering::Acquire) {
        scene::publish_unknown();
        // Asks that cannot be run are dropped.
        let _ = victory_core::start::take_skip_request();
        let _ = victory_core::start::take_camera_release();
        return;
    }
    let Some(s) = SITES.get() else { return };
    let now = victory_core::start::now_ms();
    let camera = s.directors.iter().any(|&d| rendering(d).unwrap_or(false));
    let script_camera = rendering(s.script_director);
    let skip_asked = victory_core::start::take_skip_request();
    let n = TICKS.fetch_add(1, Ordering::Relaxed);
    let walk = camera || skip_asked.is_some() || n.is_multiple_of(WALK_EVERY);
    // SAFETY: the caller's promise.
    let scenes = walk.then(|| unsafe { cutscene(s) });
    // SAFETY: the caller's promise; the keys were checked at configure.
    let gap = (CAMERA_READY.load(Ordering::Acquire) && n.is_multiple_of(CAMERA_EVERY)).then(|| unsafe { camera_gap() }).flatten();
    let event = scene::publish(Read { camera, scenes, script_camera, camera_gap: gap }, now);
    match event {
        Some(Event::Started { scene, camera }) => tracing::info!(
            scene = %hash(scene),
            camera,
            time_s = scene.map_or(0.0, |s| s.time),
            duration_s = scene.map_or(0.0, |s| s.duration),
            skippable = scene.is_some_and(|s| s.skippable),
            "cutscene playing"
        ),
        Some(Event::Ended { ms, skipped }) => tracing::info!(ms, skipped, "cutscene over"),
        None => {}
    }
    if let Some(force) = skip_asked {
        // SAFETY: the caller's promise.
        let done = unsafe { skip(s, force) };
        victory_core::start::note_skipped(done);
        let (skips, asks, _) = victory_core::start::counts();
        tracing::info!(force, skipped = done, skips, asks, "cutscene skip asked");
    }
    if victory_core::start::take_camera_release() {
        // SAFETY: the caller's promise.
        if unsafe { release_camera(s) } {
            victory_core::start::note_released();
            tracing::info!("script camera handed back to the gameplay camera");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_distinct_and_plausible_is_strict() {
        let mut k: Vec<&str> = KEYS.to_vec();
        k.push(SUSPENDED);
        k.extend(CAMERA_KEYS);
        let n = k.len();
        k.sort_unstable();
        k.dedup();
        assert_eq!(k.len(), n);
        assert!(plausible(0x7ff6_1234_5678));
        assert!(!plausible(0x7ff6_1234_5679), "8-aligned only");
        assert!(!plausible(0x1000));
        assert!(!plausible(0xffff_8000_0000_0000));
    }

    #[test]
    fn scene_refs_put_the_id_where_the_commands_read_it() {
        // Without bindings `scene_ref_id` reads 0: the id lands in word 0.
        assert_eq!(scene_ref(7).0, [7, 0, 0, 0]);
    }
}
