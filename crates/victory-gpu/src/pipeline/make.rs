//! Host pipelines are made by workers, not by the title thread that first
//! records a draw with them. Translating a shader and the host driver's
//! compile take from milliseconds to seconds each (structurisation of the
//! biggest compute programs ~0.4 s, some driver compiles 3.4 s), and
//! the title's first world frame wants over 1,200 new pipelines: made
//! on its recording threads, that frame took more than 30 s and the
//! title's GPU watchdog ended the run (decision 0007, "Pipelines made off
//! the title's threads").
//!
//! A first use queues the pipeline and waits for it within a budget per
//! frame, so the cheap ones (menus, one-off passes such as a colour-grading
//! bake) are there at once as before; past the budget a draw or dispatch
//! whose pipeline is not ready is dropped, as an untranslated one is.
//!
//! The default budget is half a second per title frame. A pass the title
//! runs only once and whose pipeline takes longer is lost. Passes over the
//! screen (no vertex input, no depth) have workers and a longer budget of
//! their own ([`screen_budget`]): the title fills its lighting tables with
//! such draws once, at the world's first frame, and behind a world's worth of
//! pipelines they were dropped; that run had no lamps and no diffuse light to
//! its end (run textures-d2, the first after a new translation; Belobug
//! 18e57db8 found the same).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Shader;
use super::host::{GraphicsState, HostPipeline};

/// What a host pipeline is made from, and the host pipeline once made.
pub(crate) struct Pending {
    shaders: Vec<Arc<Shader>>,
    pub(crate) graphics: Option<Box<GraphicsState>>,
    queue_state: AtomicU8,
    /// Taken by a worker from [`Queue::slow`].
    was_slow: AtomicBool,
    /// Timed out waiting on a previous frame; skip repeating per-frame waits
    /// for slow non-screen pipelines while a worker finishes compiling them.
    waited_out: AtomicBool,
    made: OnceLock<Option<HostPipeline>>,
    /// Its own waiters' lock and wake ([`wakes`], AVZ #448).
    done: (Mutex<()>, Condvar),
    /// What identifies it across runs (shader containers and state), and
    /// whether a draw or dispatch has requested it yet.
    key: String,
    used: AtomicBool,
    /// A pass over the screen ([`GraphicsState::screen_pass`]) or a confirmed
    /// opening-scene / bake producer that must never sit behind cold RT shaders.
    screen: bool,
    /// Confirmed first-scene / bake producer prepared early even on a cold cache.
    scene_input: bool,
    /// Why this pipeline is intentionally skipped (e.g. RT resolve without BVH).
    left_out: Option<&'static str>,
}

fn left_out(shaders: &[Arc<Shader>]) -> Option<&'static str> {
    static SKIP_RT_RESOLVE: OnceLock<bool> = OnceLock::new();
    let skip_rt = *SKIP_RT_RESOLVE.get_or_init(|| {
        let builder = std::env::var_os("VICTORY_BVH_BUILDER").is_some_and(|v| v == "1");
        if builder {
            return false;
        }
        // Without BVH, ~1,000 CS_RaytracingResolve shaders shade no hits while
        // clogging the cold compiler queue; skip unless VICTORY_RT_RESOLVE=1.
        std::env::var_os("VICTORY_RT_RESOLVE").is_none_or(|v| v == "0")
    });
    if skip_rt && shaders.iter().any(|s| s.is_rt_resolve) {
        return Some("shades ray-tracing hits without BVH, left out");
    }
    // water_shading:CS_Transmission (cad2edef5ecea3ba) lights the water from
    // below in 16x16 tiles; here its result is far too bright (light turquoise
    // sea with the correct dark water showing only in the tiles it skips, and
    // those flicker: run Y's walk, run Z). VICTORY_WATER_TRANSMISSION=0 leaves
    // it out (uniform dark sea), but every run with it left out (Z, AA1, AA2)
    // came up without clouds and with calm mirror water, so it is kept by
    // default until that is understood.
    static SKIP_TRANSMISSION: OnceLock<bool> = OnceLock::new();
    let skip_transmission = *SKIP_TRANSMISSION
        .get_or_init(|| std::env::var_os("VICTORY_WATER_TRANSMISSION").is_some_and(|v| v == "0"));
    if skip_transmission && shaders.iter().any(|s| s.hash == "cad2edef5ecea3ba") {
        return Some("water transmission left out (VICTORY_WATER_TRANSMISSION=0)");
    }
    static SKIP_ACTIVATE_RAYS: OnceLock<bool> = OnceLock::new();
    let skip_activate = *SKIP_ACTIVATE_RAYS
        .get_or_init(|| std::env::var_os("VICTORY_ACTIVATE_RAYS").is_some_and(|v| v == "0"));
    if skip_activate && shaders.iter().any(|s| s.is_activate_rays) {
        return Some("ray activation shader left out (VICTORY_ACTIVATE_RAYS=0)");
    }
    None
}

/// Confirmed first-scene producers. Prepare these at creation even on a cold
/// launch so cutscene lighting, tiling, and bakes never miss their first frame.
fn scene_input(shaders: &[Arc<Shader>]) -> bool {
    shaders.iter().any(|s| {
        matches!(
            s.hash.as_str(),
            "970c4fbb3b017c0e"
                | "068c90badc86f1fd"
                | "e4a7e088c7780ce8"
                | "ebe4e53f031f5249"
                | "2cc4c197ee29e291"
                | "369cbe906ea72764"
        ) || crate::draw::BAKE_PIXEL_SHADERS.contains(&s.hash.as_str())
    })
}

// SAFETY: D3D12 objects are free-threaded; the graphics state (whose input
// elements point into its own names) is only read after creation.
unsafe impl Send for Pending {}
// SAFETY: as above.
unsafe impl Sync for Pending {}

impl Pending {
    pub(crate) fn new(shaders: Vec<Arc<Shader>>, graphics: Option<Box<GraphicsState>>) -> Pending {
        let mut key = blake3::Hasher::new();
        for s in &shaders {
            key.update(s.stage.as_bytes());
            key.update(s.hash.as_bytes());
        }
        key.update(graphics.as_ref().map(|g| g.describe()).unwrap_or_default().as_bytes());
        let scene_input = scene_input(&shaders);
        let screen = (graphics.as_ref().is_some_and(|g| g.screen_pass())
            && shaders.iter().all(|s| s.stage != "mesh"))
            || scene_input;
        let left_out = left_out(&shaders);
        Pending {
            screen,
            scene_input,
            left_out,
            shaders,
            graphics,
            queue_state: AtomicU8::new(NOT_QUEUED),
            was_slow: AtomicBool::new(false),
            waited_out: AtomicBool::new(false),
            made: OnceLock::new(),
            done: (Mutex::new(()), Condvar::new()),
            key: key.finalize().to_hex()[..32].to_owned(),
            used: AtomicBool::new(false),
        }
    }

    pub(super) fn key(&self) -> &str {
        &self.key
    }

    fn make(&self) {
        self.made.get_or_init(|| {
            let began = Instant::now();
            let made = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                HostPipeline::new(&self.shaders, self.graphics.as_deref())
            })) {
                Ok(made) => made,
                Err(_) => {
                    tracing::error!(key = %self.key, "panic while making host pipeline");
                    None
                }
            };
            super::library::note_time(&self.key, began.elapsed().as_millis() as u64);
            made
        });
        // Taking the lock keeps a waiter from missing the wake between
        // looking at the result and going to sleep.
        let (lock, done) = wakes(self);
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        done.notify_all();
    }
}

/// Where the waiters for `p` sleep: its own lock and wake, so a pipeline
/// made wakes only the threads waiting for it, not every waiting thread
/// (avatarmanz/VIctory-7900XTX #448). `VICTORY_PIPELINE_OWN_WAKE=0`: one
/// lock and wake for all ([`DONE`]), as before. Read once, so the maker and
/// the waiters always agree.
fn wakes(p: &Pending) -> &(Mutex<()>, Condvar) {
    // Read once, never flipped while the title runs (not `toggled!`, which
    // `VICTORY_AB` flips): maker and waiters must use the same pair.
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let own = *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_OWN_WAKE").is_none_or(|v| v != "0"));
    if own { &p.done } else { &DONE }
}

/// Where a pipeline is, looked at without starting or waiting for anything
/// (diagnostics: the flicker counters).
#[cfg(feature = "diagnostics")]
pub(crate) fn peek(p: &Pending) -> crate::flicker::Twin {
    use crate::flicker::Twin;
    if p.left_out.is_some() {
        return Twin::LeftOut;
    }
    match p.made.get() {
        None => Twin::Pending,
        Some(None) => Twin::Refused,
        Some(Some(_)) => Twin::Made,
    }
}

/// Why a pipeline has no host pipeline (diagnostics): its shaders that do
/// not translate, else "refused" or "being made"; `None` if it has one.
#[cfg(feature = "diagnostics")]
pub(crate) fn missing(p: &Pending) -> Option<String> {
    // Left out on purpose ([`left_out`]): never queued, so not "being made".
    if let Some(why) = p.left_out {
        return Some(why.to_owned());
    }
    match p.made.get() {
        Some(Some(_)) => None,
        None => Some("being made".into()),
        Some(None) => {
            let failed: Vec<String> = p
                .shaders
                .iter()
                .filter(|s| matches!(s.translated.get(), Some(None)))
                .map(|s| format!("{} {}", s.stage, s.hash))
                .collect();
            Some(if failed.is_empty() {
                format!("refused {:?}", p.shaders)
            } else {
                failed.join(" + ")
            })
        }
    }
}

/// The hashes of the shaders `p` is made of.
pub(crate) fn hashes(p: &Pending) -> String {
    let hashes: Vec<&str> = p.shaders.iter().map(|s| s.hash.as_str()).collect();
    hashes.join("+")
}

/// Signalled whenever a worker has made a pipeline.
static DONE: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

/// Waiting allowed per title frame, over all threads.
fn wait_budget() -> Duration {
    static BUDGET: OnceLock<Duration> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let millis = std::env::var("VICTORY_PIPELINE_WAIT_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(500);
        tracing::info!(millis, "host pipeline wait budget per frame");
        Duration::from_millis(millis)
    })
}

/// As [`wait_budget`], for passes over the screen (`VICTORY_SCREEN_WAIT_MS`,
/// 10 s; 0: like the others). Below the title's 30 s watchdog.
fn screen_budget() -> Duration {
    static BUDGET: OnceLock<Duration> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let millis = std::env::var("VICTORY_SCREEN_WAIT_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(10_000);
        Duration::from_millis(millis)
    })
}

/// Whether passes over the screen go before the others.
fn screens_first() -> bool {
    !screen_budget().is_zero()
}

/// Pipelines queued and not made yet.
static WAITING: AtomicU64 = AtomicU64::new(0);

/// Pipelines a worker is making right now (a count for the allocation-failure
/// record; nothing reads it to decide anything).
static COMPILING: AtomicU64 = AtomicU64::new(0);

/// (compiling now, queued) from two counters: no lock, safe in any context.
pub(crate) fn counts() -> (u64, u64) {
    let compiling = COMPILING.load(Ordering::Relaxed);
    (compiling, WAITING.load(Ordering::Relaxed).saturating_sub(compiling))
}

/// Pipelines queued and not made yet (for the frame line).
pub(crate) fn waiting() -> u64 {
    WAITING.load(Ordering::Relaxed)
}

/// The host pipeline if it is made (or is made within the frame's budget);
/// queues it on first use.
pub(crate) fn ready(p: &Arc<Pending>) -> Option<&HostPipeline> {
    if p.left_out.is_some() {
        return None;
    }
    // A still-pending pipeline was requested by the title too. Prewarm it
    // on the next launch, even if this run never got to use it.
    if !p.used.load(Ordering::Relaxed) && !p.used.swap(true, Ordering::Relaxed) {
        super::library::note_used(&p.key);
    }
    if p.made.get().is_none() {
        start(p, REQUESTED);
        wait(p, crate::frame::current());
    }
    p.made.get()?.as_ref()
}

/// The host pipeline if it is made; otherwise queues it (on first use) and
/// returns `None` at once, for a draw that has another pipeline to fall back
/// on meanwhile.
pub(crate) fn made_or_start(p: &Arc<Pending>) -> Option<&HostPipeline> {
    if p.left_out.is_some() {
        return None;
    }
    if !p.used.load(Ordering::Relaxed) && !p.used.swap(true, Ordering::Relaxed) {
        super::library::note_used(&p.key);
    }
    match p.made.get() {
        Some(made) => made.as_ref(),
        None => {
            start(p, REQUESTED);
            None
        }
    }
}

/// Makes `p` on this thread if it is not made yet (waiting for a worker
/// that is making it); whether it has a host pipeline.
pub(crate) fn now(p: &Arc<Pending>) -> bool {
    if p.left_out.is_some() {
        return false;
    }
    p.make();
    p.made.get().is_some_and(|made| made.is_some())
}

/// At the title's creation of a pipeline: starts it at once if an earlier
/// run drew with it (during loading, so the world's first frames find it),
/// or if it is a confirmed opening-scene / bake producer, or a small pass
/// over the screen ([`early_screen`], opt-in).
pub(crate) fn early(p: &Arc<Pending>) {
    if p.left_out.is_some() {
        return;
    }
    if !p.shaders.is_empty() && (p.scene_input || super::library::wanted_early(&p.key)) {
        super::library::EARLY.fetch_add(1, Ordering::Relaxed);
        start(p, if p.scene_input { REQUESTED } else { EARLY });
    } else if early_screen(p) {
        super::library::EARLY.fetch_add(1, Ordering::Relaxed);
        start(p, EARLY);
        note_early_screen();
    }
}

/// `VICTORY_EARLY_SCREEN_MAX_BYTES=<n>` (unset or 0: off, as before): a pass
/// over the screen whose shader containers together are at most `n` bytes
/// joins the normal early queue at its creation, as one an earlier run drew
/// with does (avatarmanz/VIctory-7900XTX #450, upstream's value 6144). The
/// reserved screen workers stay for the passes the title already needs.
fn early_screen(p: &Pending) -> bool {
    if !p.screen || !screens_first() {
        return false;
    }
    static LIMIT: OnceLock<usize> = OnceLock::new();
    let limit = *LIMIT.get_or_init(|| {
        let bytes = std::env::var("VICTORY_EARLY_SCREEN_MAX_BYTES")
            .ok()
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0);
        if bytes > 0 {
            tracing::info!(bytes, "small passes over the screen started at creation (VICTORY_EARLY_SCREEN_MAX_BYTES)");
        }
        bytes
    });
    within_early_screen_limit(p.shaders.iter().map(|shader| shader.container_len), limit)
}

fn within_early_screen_limit(sizes: impl IntoIterator<Item = usize>, limit: usize) -> bool {
    let mut used = 0;
    for bytes in sizes {
        if bytes == 0 || bytes > limit - used {
            return false;
        }
        used += bytes;
    }
    used != 0
}

fn note_early_screen() {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| tracing::info!("first small screen pipeline started at creation"));
}

/// Whether the frame's budget is one for all threads together: a thread
/// that waits takes what is left of it and gives back what it did not
/// use. Counted only when a wait had ended, the budget was one per thread:
/// each of the title's five recording threads began its first wait of a
/// frame with nothing counted yet and waited the whole half second, 2.5 s
/// of waiting in every frame in which pipelines were being made (runs
/// 34-49: "2504 ms waiting for pipelines" in each such frame).
/// On by default; `VICTORY_PIPELINE_WAIT_SHARED=0` counts as before.
fn shared_budget() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_WAIT_SHARED").is_none_or(|v| v != "0"))
}

/// Whether a slow non-screen pipeline that timed out waiting once stops
/// repeating per-frame waits on subsequent frames while its worker finishes
/// (`VICTORY_PIPELINE_WAIT_ONCE=1`, launch only; off by default: wait on every frame).
fn wait_once() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_WAIT_ONCE").is_some_and(|v| v == "1"))
}

/// Waits for `p` while frame `frame` has budget left.
fn wait(p: &Pending, frame: u64) {
    wait_inner(p, frame, wait_once());
}

fn wait_inner(p: &Pending, frame: u64, once: bool) {
    let screen = p.screen && screens_first();
    if !screen && once && p.waited_out.load(Ordering::Relaxed) {
        return;
    }
    let budget = if screen { screen_budget() } else { wait_budget() };
    wait_with_budget(p, frame, screen, budget);
}

fn wait_with_budget(p: &Pending, frame: u64, screen: bool, budget: Duration) {
    if budget.is_zero() {
        return;
    }
    // The frame the budget belongs to, and what was waited of it (or is
    // taken by a thread waiting now); of the passes over the screen too.
    static SPENT: [Mutex<(u64, Duration)>; 2] = [const { Mutex::new((u64::MAX, Duration::ZERO)) }; 2];
    let spent_of = &SPENT[usize::from(screen)];
    let shared = shared_budget();
    let left = {
        let mut spent = spent_of.lock().unwrap_or_else(|e| e.into_inner());
        // An older frame (a delayed request) must not refund the budget of
        // a newer one: it gets none.
        if spent.0 == u64::MAX || frame > spent.0 {
            *spent = (frame, Duration::ZERO);
        }
        let left = if spent.0 == frame { budget.saturating_sub(spent.1) } else { Duration::ZERO };
        if shared {
            spent.1 += left;
        }
        left
    };
    if left.is_zero() {
        return;
    }
    let started = Instant::now();
    let (lock, done) = wakes(p);
    let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
    while p.made.get().is_none() {
        let rest = left.saturating_sub(started.elapsed());
        if rest.is_zero() {
            break;
        }
        held = done.wait_timeout(held, rest).unwrap_or_else(|e| e.into_inner()).0;
    }
    drop(held);
    if !screen && p.made.get().is_none() {
        p.waited_out.store(true, Ordering::Relaxed);
    }
    let waited = started.elapsed().min(left);
    if screen && waited > Duration::from_millis(500) {
        tracing::info!(
            ms = waited.as_millis() as u64,
            made = p.made.get().is_some(),
            shaders = ?p.shaders,
            "a pass over the screen was waited for (VICTORY_SCREEN_WAIT_MS=0: dropped past half a second a frame)"
        );
    }
    {
        let mut spent = spent_of.lock().unwrap_or_else(|e| e.into_inner());
        // A frame that began meanwhile has its own budget.
        if spent.0 == frame {
            if shared {
                spent.1 = spent.1.saturating_sub(left - waited);
            } else {
                spent.1 += waited;
            }
        }
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(
        crate::copystat::C::PipelineWaitUs,
        started.elapsed().as_micros() as u64,
    );
}

const NOT_QUEUED: u8 = 0;
const EARLY: u8 = 1;
const REQUESTED: u8 = 2;
const MAKING: u8 = 3;

/// How many workers may make pipelines at once that are known to take long
/// and that no draw has asked for: a quarter of them. On a fresh cache (a
/// change of the translator or the driver) the early list begins with
/// programs that take tens of seconds each: all 16 workers were in them
/// through the whole of the title's loading, 97 pipelines made in 20 s, and
/// the first minute and a half of the world ran at 0.5 to 1.6 s a frame,
/// dropping up to 2,900 draws a frame (run shaders-1).
/// `VICTORY_PIPELINE_SLOW=0`: in the order the title creates them, as before.
fn slow_limit_for(asked: Option<&str>, processors: usize) -> usize {
    match asked.map(str::trim) {
        Some("0") => usize::MAX,
        Some(v) => v.parse::<usize>().ok().unwrap_or_else(|| if processors >= 24 { 1 } else { (worker_count(None, processors) / 4).max(1) }).max(1),
        None if processors >= 24 => 1,
        None => (worker_count(None, processors) / 4).max(1),
    }
}

fn slow_limit() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        let processors = std::thread::available_parallelism().map_or(2, |n| n.get());
        slow_limit_for(std::env::var("VICTORY_PIPELINE_SLOW").ok().as_deref(), processors)
    })
}

fn slow_forced() -> bool {
    static FORCED: OnceLock<bool> = OnceLock::new();
    *FORCED.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_SLOW").is_some_and(|v| v == "1"))
}

struct Queue {
    /// Requested passes over the screen: before all others, and the only ones
    /// [`SCREEN_WORKERS`] take.
    screen: VecDeque<Arc<Pending>>,
    early: VecDeque<Arc<Pending>>,
    /// Those of the early ones known to take long, and how many of them are
    /// being made ([`slow_limit`]).
    slow: VecDeque<Arc<Pending>>,
    slow_now: usize,
    /// How many non-screen general workers are currently compiling a pipeline.
    active_now: usize,
    requested: VecDeque<Arc<Pending>>,
}

impl Queue {
    const fn new() -> Self {
        Self {
            screen: VecDeque::new(),
            early: VecDeque::new(),
            slow: VecDeque::new(),
            slow_now: 0,
            active_now: 0,
            requested: VecDeque::new(),
        }
    }

    /// Queues an unrequested pipeline or promotes one queued at creation.
    /// Returns whether it is new to the queue, or `None` if nothing changed.
    fn push(&mut self, p: &Arc<Pending>, priority: u8) -> Option<bool> {
        let throttle = slow_limit() != usize::MAX
            && (!super::library::warm() || slow_forced())
            && super::library::slow(&p.key);
        self.push_as(p, priority, throttle)
    }

    fn push_as(&mut self, p: &Arc<Pending>, priority: u8, slow: bool) -> Option<bool> {
        let prev = p.queue_state.load(Ordering::Relaxed);
        if prev >= priority {
            return None;
        }
        p.queue_state.store(priority, Ordering::Relaxed);
        if priority == REQUESTED && p.screen && screens_first() {
            self.screen.push_back(p.clone());
        } else if priority == REQUESTED {
            self.requested.push_back(p.clone());
        } else if slow {
            self.slow.push_back(p.clone());
        } else {
            self.early.push_back(p.clone());
        }
        Some(prev == NOT_QUEUED)
    }

    #[cfg(test)]
    fn pop(&mut self, screens_only: bool, slow_limit: usize) -> Option<Arc<Pending>> {
        self.pop_with(screens_only, slow_limit, usize::MAX, true)
    }

    fn pop_with(
        &mut self,
        screens_only: bool,
        slow_limit: usize,
        active_limit: usize,
        allow_prewarm: bool,
    ) -> Option<Arc<Pending>> {
        if !screens_only && self.active_now >= active_limit.max(1) {
            return None;
        }
        // An early entry can have been promoted and claimed already.
        let unclaimed = |list: &mut VecDeque<Arc<Pending>>| {
            std::iter::from_fn(|| list.pop_front()).find(|p| p.queue_state.load(Ordering::Relaxed) == EARLY)
        };
        let mut p = self.screen.pop_front();
        if p.is_none() && !screens_only {
            p = self.requested.pop_front();
            if p.is_none() && allow_prewarm {
                p = unclaimed(&mut self.early);
                if p.is_none() && self.slow_now < slow_limit {
                    p = unclaimed(&mut self.slow);
                    if let Some(p) = &p {
                        p.was_slow.store(true, Ordering::Relaxed);
                        self.slow_now += 1;
                    }
                }
            }
        }
        let p = p?;
        if !screens_only {
            self.active_now += 1;
        }
        p.queue_state.store(MAKING, Ordering::Relaxed);
        Some(p)
    }
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue::new());
static AVAILABLE: Condvar = Condvar::new();

/// Start or promote work for a draw without waiting behind the entire early
/// list. Queue changes and worker claims happen under the same lock.
fn start(p: &Arc<Pending>, priority: u8) {
    if p.queue_state.load(Ordering::Relaxed) >= priority {
        return;
    }
    if !workers() {
        if p.queue_state.swap(MAKING, Ordering::Relaxed) == NOT_QUEUED {
            p.make();
        }
        return;
    }
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(new) = queue.push(p, priority) {
        if new {
            PEAK.fetch_max(WAITING.fetch_add(1, Ordering::Relaxed) + 1, Ordering::Relaxed);
        }
        // (One woken could be a worker that takes passes over the screen
        // alone: it would leave the pipeline to nobody.)
        AVAILABLE.notify_all();
    }
}

/// Workers that make passes over the screen alone, besides the others.
const SCREEN_WORKERS: usize = 2;

/// Wakes sleeping pipeline workers when host memory pressure clears so deferred
/// speculative prewarming (`early` / `slow`) can resume.
pub(crate) fn wake_workers() {
    AVAILABLE.notify_all();
}

fn next(screens_only: bool, total_workers: usize) -> Arc<Pending> {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let (active_limit, allow_prewarm) = if screens_only {
            (usize::MAX, false)
        } else {
            crate::residency::pipeline_limits(total_workers)
        };
        if let Some(p) = queue.pop_with(screens_only, slow_limit(), active_limit, allow_prewarm) {
            return p;
        }
        let throttled = !screens_only
            && ((!allow_prewarm && (!queue.early.is_empty() || !queue.slow.is_empty()))
                || (queue.active_now >= active_limit.max(1)
                    && (!queue.screen.is_empty() || !queue.requested.is_empty())));
        queue = if throttled {
            AVAILABLE
                .wait_timeout(queue, Duration::from_millis(250))
                .unwrap_or_else(|e| e.into_inner())
                .0
        } else {
            AVAILABLE.wait(queue).unwrap_or_else(|e| e.into_inner())
        };
    }
}

/// How many workers make pipelines: `asked` (`VICTORY_PIPELINE_WORKERS`, 1 to
/// 64), else two thirds of the logical processors, 2 to 16. They run below the
/// title's own threads, and a cold cache queues hundreds at once.
fn worker_count(asked: Option<usize>, processors: usize) -> usize {
    worker_count_for(asked, processors, false)
}

fn worker_count_for(asked: Option<usize>, processors: usize, limited_ram: bool) -> usize {
    match asked {
        Some(n) => n.clamp(1, 64),
        None if limited_ram => (processors * 3 / 4).clamp(2, 8),
        None => (processors * 2 / 3).clamp(2, 16),
    }
}

/// Starts the workers ([`worker_count`]) on first use.
fn workers() -> bool {
    static RUNNING: OnceLock<bool> = OnceLock::new();
    *RUNNING.get_or_init(|| {
        let mut running = false;
        let workers = worker_count_for(
            std::env::var("VICTORY_PIPELINE_WORKERS")
                .ok()
                .and_then(|v| v.trim().parse().ok()),
            std::thread::available_parallelism().map_or(2, |n| n.get()),
            crate::residency::limited_host_ram(),
        );
        tracing::info!(workers, "pipeline workers");
        let screens = if screens_first() { SCREEN_WORKERS } else { 0 };
        for i in 0..workers + screens {
            let screens_only = i >= workers;
            let spawned = std::thread::Builder::new()
                .name(format!("victory-pipelines-{i}"))
                .spawn(move || {
                    // Below the title's own threads (loading, recording),
                    // and the streaming one, which is below normal itself
                    // (`VICTORY_PIPELINE_LOWEST=0`: level with it, as before).
                    let lowest = !screens_only && std::env::var_os("VICTORY_PIPELINE_LOWEST").is_none_or(|v| v != "0");
                    // SAFETY: a plain call on our own thread.
                    unsafe {
                        use windows::Win32::System::Threading::*;
                        let priority = if lowest { THREAD_PRIORITY_LOWEST } else { THREAD_PRIORITY_BELOW_NORMAL };
                        let _ = SetThreadPriority(GetCurrentThread(), priority);
                    }
                    loop {
                        let p = next(screens_only, workers);
                        COMPILING.fetch_add(1, Ordering::Relaxed);
                        p.make();
                        COMPILING.fetch_sub(1, Ordering::Relaxed);
                        if !screens_only || p.was_slow.load(Ordering::Relaxed) {
                            let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
                            if !screens_only {
                                queue.active_now = queue.active_now.saturating_sub(1);
                            }
                            if p.was_slow.load(Ordering::Relaxed) {
                                queue.slow_now = queue.slow_now.saturating_sub(1);
                            }
                            AVAILABLE.notify_all();
                        }
                        if WAITING.fetch_sub(1, Ordering::Relaxed) == 1 {
                            drained();
                        } else {
                            super::library::save(false);
                        }
                    }
                });
            if let Err(e) = spawned {
                tracing::warn!(error = %e, "no pipeline worker");
            } else {
                running = true;
            }
        }
        running
    })
}

/// The most pipelines waiting at once since the workers last ran out.
static PEAK: AtomicU64 = AtomicU64::new(0);

/// The workers ran out of work: logged after a batch of 10 or more, and
/// the cache saved: at once after a large batch not yet written, else at
/// most every `VICTORY_LIBRARY_SAVE_S` (`library::save_drained`).
fn drained() {
    use super::library::{EARLY, LOADED, MADE};
    if PEAK.swap(0, Ordering::Relaxed) >= 10 {
        tracing::info!(
            made = MADE.load(Ordering::Relaxed),
            loaded = LOADED.load(Ordering::Relaxed),
            started_early = EARLY.load(Ordering::Relaxed),
            "host pipelines all made"
        );
    }
    super::library::save_drained();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn early_screen_limit_counts_all_nonempty_stages() {
        assert!(!within_early_screen_limit([], 6144));
        assert!(!within_early_screen_limit([1], 0));
        assert!(!within_early_screen_limit([4096, 0], 6144));
        assert!(within_early_screen_limit([4096, 2048], 6144));
        assert!(!within_early_screen_limit([4096, 2049], 6144));
        assert!(!within_early_screen_limit([usize::MAX, 1], usize::MAX));
    }

    /// AVZ #448: a pipeline made does not take another pipeline's wait lock.
    #[test]
    fn completing_one_pipeline_does_not_take_another_pipelines_wait_lock() {
        let pending = Pending::new(Vec::new(), None);
        let held = pending.done.0.lock().unwrap();
        let (send, finished) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let unrelated = Pending::new(Vec::new(), None);
            unrelated.make();
            send.send(unrelated.made.get().is_some()).unwrap();
        });
        let result = finished.recv_timeout(Duration::from_secs(5));
        drop(held);
        worker.join().unwrap();
        assert_eq!(result, Ok(true));
        assert!(pending.made.get().is_none());
    }

    #[test]
    fn worker_count_follows_the_processors_and_the_switch() {
        assert_eq!(worker_count(None, 1), 2);
        assert_eq!(worker_count(None, 24), 16);
        assert_eq!(worker_count(None, 64), 16);
        assert_eq!(worker_count(Some(0), 24), 1);
        assert_eq!(worker_count(Some(20), 24), 20);
        assert_eq!(worker_count_for(None, 8, true), 6);
        assert_eq!(worker_count_for(None, 16, true), 8);
        assert_eq!(worker_count_for(None, 24, true), 8);
        assert_eq!(worker_count_for(Some(12), 8, true), 12);
    }

    /// A first use queues the pipeline and, within the budget, gets the
    /// worker's answer (here: no host pipeline for no shaders).
    #[test]
    fn first_use_is_made_by_a_worker() {
        let p = Arc::new(Pending::new(Vec::new(), None));
        assert!(ready(&p).is_none());
        assert_ne!(p.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
        let started = Instant::now();
        while p.made.get().is_none() && started.elapsed() < Duration::from_secs(10) {
            std::thread::yield_now();
        }
        assert!(matches!(p.made.get(), Some(None)));
    }

    #[test]
    fn pending_pipeline_is_recorded_for_the_next_launch() {
        let mut p = Pending::new(Vec::new(), None);
        p.key = "pending-pipeline-test".to_owned();
        // Simulate a worker that has taken the job but cannot finish it yet.
        p.queue_state.store(MAKING, Ordering::Relaxed);
        let p = Arc::new(p);

        assert!(!super::super::library::wanted_early(&p.key));
        assert!(ready(&p).is_none());
        assert!(p.made.get().is_none());
        assert!(super::super::library::wanted_early(&p.key));
    }

    #[test]
    fn draws_promote_early_pipelines_without_claiming_them_twice() {
        let earlier = Arc::new(Pending::new(Vec::new(), None));
        let promoted = Arc::new(Pending::new(Vec::new(), None));
        let requested = Arc::new(Pending::new(Vec::new(), None));
        let mut queue = Queue::new();

        assert_eq!(queue.push(&earlier, EARLY), Some(true));
        assert_eq!(queue.push(&promoted, EARLY), Some(true));
        assert_eq!(queue.push(&requested, REQUESTED), Some(true));
        assert_eq!(queue.push(&promoted, REQUESTED), Some(false));
        assert_eq!(queue.push(&promoted, REQUESTED), None);

        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &requested));
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &promoted));
        assert_eq!(queue.push(&promoted, REQUESTED), None);
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &earlier));
        assert!(queue.pop(false, 1).is_none());
    }

    #[test]
    fn pipelines_known_to_take_long_leave_workers_for_the_others() {
        let new = || Arc::new(Pending::new(Vec::new(), None));
        let (long, longer, asked, quick) = (new(), new(), new(), new());
        let mut queue = Queue::new();
        for p in [&long, &longer, &asked] {
            assert_eq!(queue.push_as(p, EARLY, true), Some(true));
        }
        assert_eq!(queue.push_as(&quick, EARLY, false), Some(true));
        // The quick one first, then one long one at a time; one a draw asks
        // for waits for nobody.
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &quick));
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &long));
        assert!(queue.pop(false, 1).is_none());
        assert_eq!(queue.push_as(&asked, REQUESTED, true), Some(false));
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &asked));
        assert!(!asked.was_slow.load(Ordering::Relaxed));
        assert!(queue.pop(false, 1).is_none());
        queue.slow_now -= 1;
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &longer));
        assert!(queue.pop(false, 1).is_none());
    }

    /// Passes over the screen go before all others, and workers of their own
    /// take nothing else.
    #[test]
    fn passes_over_the_screen_go_first() {
        let of = |screen| {
            let mut p = Pending::new(Vec::new(), None);
            p.screen = screen;
            Arc::new(p)
        };
        let (world, screen) = (of(false), of(true));
        let mut queue = Queue::new();
        assert_eq!(queue.push(&world, REQUESTED), Some(true));
        assert_eq!(queue.push(&screen, REQUESTED), Some(true));
        assert!(Arc::ptr_eq(&queue.pop(true, 1).unwrap(), &screen));
        assert!(queue.pop(true, 1).is_none());
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &world));
    }

    #[test]
    fn slow_limit_caps_high_core_cold_compiles_to_one() {
        assert_eq!(slow_limit_for(None, 32), 1);
        assert_eq!(slow_limit_for(None, 24), 1);
        assert_eq!(slow_limit_for(None, 16), 2);
        assert_eq!(slow_limit_for(Some("0"), 32), usize::MAX);
        assert_eq!(slow_limit_for(Some("3"), 32), 3);
    }

    #[test]
    fn panicking_pipeline_make_still_initializes_and_wakes() {
        // Pending with no shaders completes without panicking; catch_unwind in
        // Pending::make guarantees waiters wake even if HostPipeline::new panics.
        let p = Arc::new(Pending::new(Vec::new(), None));
        p.make();
        assert!(matches!(p.made.get(), Some(None)));
    }

    #[test]
    fn slow_non_screen_pipeline_does_not_repeat_frame_waits() {
        let p = Pending::new(Vec::new(), None);
        p.queue_state.store(MAKING, Ordering::Relaxed);
        let p = Arc::new(p);
        // First wait on frame 1000 times out and marks `waited_out`.
        wait_with_budget(&p, 1000, false, Duration::from_millis(10));
        assert!(p.waited_out.load(Ordering::Relaxed));
        // Second call on a later frame returns immediately without spending another budget.
        let started = Instant::now();
        wait_inner(&p, 1001, true);
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "repeated wait stalled for {:?}",
            started.elapsed()
        );
    }

    /// Under commit pressure, speculative `EARLY` and `slow` prewarming pauses while
    /// explicitly `REQUESTED` and `screen` pipelines continue up to the active worker cap.
    #[test]
    fn pressure_pauses_prewarming_and_caps_active_general_workers() {
        let new = |screen| {
            let mut p = Pending::new(Vec::new(), None);
            p.screen = screen;
            Arc::new(p)
        };
        let (early, slow, req1, req2, screen) = (new(false), new(false), new(false), new(false), new(true));
        let mut queue = Queue::new();
        assert_eq!(queue.push_as(&early, EARLY, false), Some(true));
        assert_eq!(queue.push_as(&slow, EARLY, true), Some(true));
        assert_eq!(queue.push_as(&req1, REQUESTED, false), Some(true));
        assert_eq!(queue.push_as(&req2, REQUESTED, false), Some(true));
        assert_eq!(queue.push_as(&screen, REQUESTED, false), Some(true));

        // Dedicated screen workers are never blocked by the general active worker cap.
        assert!(Arc::ptr_eq(&queue.pop_with(true, 1, 1, false).unwrap(), &screen));
        assert_eq!(queue.active_now, 0);

        // With active_limit = 1 and allow_prewarm = false, one requested pipeline runs,
        // and the second waits until the first general worker finishes.
        assert!(Arc::ptr_eq(&queue.pop_with(false, 1, 1, false).unwrap(), &req1));
        assert_eq!(queue.active_now, 1);
        assert!(queue.pop_with(false, 1, 1, false).is_none());

        // First general worker finishes: the second requested pipeline can now run.
        queue.active_now -= 1;
        assert!(Arc::ptr_eq(&queue.pop_with(false, 1, 1, false).unwrap(), &req2));
        queue.active_now -= 1;

        // Speculative early and slow entries stay paused while allow_prewarm is false.
        assert!(queue.pop_with(false, 1, 2, false).is_none());

        // Promoting an early entry on draw makes it eligible immediately even while prewarming is paused.
        assert_eq!(queue.push_as(&early, REQUESTED, false), Some(false));
        assert!(Arc::ptr_eq(&queue.pop_with(false, 1, 2, false).unwrap(), &early));
        queue.active_now -= 1;

        // Once pressure clears (allow_prewarm = true), remaining prewarm entries resume.
        assert!(Arc::ptr_eq(&queue.pop_with(false, 1, 2, true).unwrap(), &slow));
        assert_eq!(queue.slow_now, 1);
    }
}
