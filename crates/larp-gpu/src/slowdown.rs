//! `LARP_SLOWDOWN_WATCH`: what a later frame has that an earlier one at the
//! same load does not (LARP-SLOWDOWN-1). Off by default: nothing is
//! counted, kept or said, and every hook is one load of a flag.
//!
//! With `1` (or `count`), once a minute, one line (`slowdown watch:`) says:
//! - placement: every request for a copy of title memory on the card
//!   (`crate::shadow` `card_for`) by its outcome and reason, with bytes,
//!   `unaccounted` = requests less the outcomes (must be 0); the 4/5 gate of
//!   `crate::cardmem::may_place` (allowed / refused, and of the refused those
//!   the target gate, `LARP_PLACE_GATE=target`, would have allowed); the
//!   streamed textures' heaps (`may_grow` allowed / refused);
//! - the card and the PC's memory shared with it as the system counts them
//!   (both segment groups: budget, use, what may still be reserved), and of
//!   each what no pool of the layer's names: a rise of the PC's no-pool
//!   share is the system moving the process's card memory to the PC
//!   (demotion; nothing else of the process lands there unnamed);
//! - the age of what the layer holds, by pool and place: bytes of the
//!   objects alive by when they were made (under 1 min, 1-10, 10-60, 60+),
//!   and what of the pool is not aged (pieces of shared heaps, the
//!   streamed textures' allocator);
//! - what no pool names that the layer can see: its pipelines kept alive,
//!   by when made and when last bound (this minute, 1-10 min ago, 10+ min,
//!   never);
//! - CPU-side populations that can only grow (aged objects, pipelines, the
//!   card copies' list) and the minute's median preparing time a frame;
//! - the card's clocks, temperature, power and its clock-limit reasons from
//!   NVML (NVIDIA's management library, loaded at run time; `no NVML`
//!   where it does not load): a card that heats over a long session clocks
//!   down and every frame takes longer at the same load.
//!
//! With `plant`, as `1`, and a 64 MiB buffer of the layer's diagnostics
//! pool is made on the card at the first line and never freed: the
//! positive control of the age report (it must show as 64 MB of
//! `diagnostics` aged 1-10 min, then 10-60, then 60+).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// What the switch asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Off,
    Count,
    Plant,
}

/// The switch's value as a mode: unset, empty, `0`, `off`, `false`, `no`: off.
pub(crate) fn mode_of(v: Option<&str>) -> Mode {
    match v.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        None | Some("" | "0" | "off" | "false" | "no") => Mode::Off,
        Some("plant") => Mode::Plant,
        Some(_) => Mode::Count,
    }
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let m = mode_of(std::env::var("LARP_SLOWDOWN_WATCH").ok().as_deref());
        if m != Mode::Off {
            tracing::info!(mode = ?m, "slowdown watch (LARP_SLOWDOWN_WATCH): a line a minute of placement, ages, segments and the card's clocks");
        }
        m
    })
}

/// Whether the watch is on: every hook asks this first.
#[inline]
pub(crate) fn on() -> bool {
    mode() != Mode::Off
}

fn secs() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs()
}

// ---------------------------------------------------------------- placement

/// The outcomes of a request for a copy of title memory on the card
/// (`crate::shadow` `card_for`), in the order it tests them.
#[derive(Debug, Clone, Copy)]
#[repr(usize)]
pub(crate) enum Card {
    /// Under the least size: in the PC's memory by size.
    Small = 0,
    /// 1 GiB or more.
    Huge,
    /// No host, or the host not ready for card copies.
    NotReady,
    /// Below the host's RAM floor.
    HostRam,
    /// Refused by `cardmem::may_place` (the gate).
    Gate,
    /// Past the most bytes of card copies.
    Most,
    /// The card buffer could not be made.
    MakeFailed,
    /// Placed on the card.
    Placed,
}

const CARD_NAMES: [&str; 8] =
    ["under the least size", "1 GiB or more", "host not ready", "below the RAM floor", "refused by the gate", "past the most", "not made", "placed"];

/// Requests (count, bytes); then outcomes (count, bytes) by [`Card`].
static CARD_ASKED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static CARD_OUT: [[AtomicU64; 2]; 8] = [const { [const { AtomicU64::new(0) }; 2] }; 8];

/// A request for a card copy of `bytes` (`card_for`'s first line).
pub(crate) fn card_asked(bytes: u64) {
    if on() {
        CARD_ASKED[0].fetch_add(1, Relaxed);
        CARD_ASKED[1].fetch_add(bytes, Relaxed);
    }
}

/// Its outcome.
pub(crate) fn card_outcome(what: Card, bytes: u64) {
    if on() {
        CARD_OUT[what as usize][0].fetch_add(1, Relaxed);
        CARD_OUT[what as usize][1].fetch_add(bytes, Relaxed);
    }
}

/// The gate of `may_place`: allowed, refused, refused that the target gate
/// would have allowed (count, bytes each).
static GATE: [[AtomicU64; 2]; 3] = [const { [const { AtomicU64::new(0) }; 2] }; 3];
/// `may_grow`: allowed, refused (count, bytes).
static GROW: [[AtomicU64; 2]; 2] = [const { [const { AtomicU64::new(0) }; 2] }; 2];

/// `may_place`'s answer for `bytes`, and whether the target gate would
/// have allowed it.
pub(crate) fn gate(may: bool, target_would: bool, bytes: u64) {
    if on() {
        let i = if may { 0 } else { 1 };
        GATE[i][0].fetch_add(1, Relaxed);
        GATE[i][1].fetch_add(bytes, Relaxed);
        if !may && target_would {
            GATE[2][0].fetch_add(1, Relaxed);
            GATE[2][1].fetch_add(bytes, Relaxed);
        }
    }
}

/// `may_grow`'s answer for `bytes`.
pub(crate) fn grow(may: bool, bytes: u64) {
    if on() {
        let i = if may { 0 } else { 1 };
        GROW[i][0].fetch_add(1, Relaxed);
        GROW[i][1].fetch_add(bytes, Relaxed);
    }
}

// ---------------------------------------------------------------- ages

/// The age buckets, in minutes: under 1, 1-10, 10-60, 60 and more.
const AGE_EDGES: [u64; 3] = [60, 600, 3600];
const AGE_NAMES: [&str; 4] = ["<1m", "1-10m", "10-60m", "60m+"];

fn bucket(age_s: u64) -> usize {
    AGE_EDGES.iter().position(|&e| age_s < e).unwrap_or(AGE_EDGES.len())
}

/// Objects alive by key, with their pool's name, place and bytes and when
/// they were made: the account's tags (`crate::hostmem`).
#[derive(Default)]
pub(crate) struct Ages {
    live: HashMap<usize, (&'static str, usize, u64, u64)>,
}

impl Ages {
    pub(crate) fn born(&mut self, key: usize, pool: &'static str, place: usize, bytes: u64, now_s: u64) {
        self.live.insert(key, (pool, place, bytes, now_s));
    }

    pub(crate) fn gone(&mut self, key: usize) {
        self.live.remove(&key);
    }

    pub(crate) fn len(&self) -> usize {
        self.live.len()
    }

    /// Bytes by (pool, place) and age bucket at `now_s`, largest first.
    pub(crate) fn by_pool(&self, now_s: u64) -> Vec<((&'static str, usize), [u64; 4])> {
        let mut by: HashMap<(&'static str, usize), [u64; 4]> = HashMap::new();
        for &(pool, place, bytes, born) in self.live.values() {
            by.entry((pool, place)).or_default()[bucket(now_s.saturating_sub(born))] += bytes;
        }
        let mut out: Vec<_> = by.into_iter().collect();
        out.sort_by_key(|(k, b)| (std::cmp::Reverse(b.iter().sum::<u64>()), k.0, k.1));
        out
    }

    /// The report's text at `now_s`: `pool@place a/b/c/d MB` per pool.
    pub(crate) fn report(&self, now_s: u64) -> String {
        let mb = |b: u64| b >> 20;
        let parts: Vec<String> = self
            .by_pool(now_s)
            .into_iter()
            .map(|((pool, place), b)| {
                format!(
                    "{pool}@{} {}/{}/{}/{}",
                    if place == 0 { "card" } else { "pc" },
                    mb(b[0]),
                    mb(b[1]),
                    mb(b[2]),
                    mb(b[3])
                )
            })
            .collect();
        format!("ages MB {}: {}", AGE_NAMES.join("/"), if parts.is_empty() { "none".to_owned() } else { parts.join(", ") })
    }

    /// Bytes aged at (pool, place) in all buckets.
    pub(crate) fn bytes(&self, pool: &str, place: usize) -> u64 {
        self.live.values().filter(|v| v.0 == pool && v.1 == place).map(|v| v.2).sum()
    }
}

static AGES: Mutex<Option<Ages>> = Mutex::new(None);

/// A counted object (`crate::hostmem` `tag`) was made.
pub(crate) fn born(key: usize, pool: &'static str, place: usize, bytes: u64) {
    if on() {
        let now = secs();
        AGES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Ages::default).born(key, pool, place, bytes, now);
    }
}

/// It was destroyed.
pub(crate) fn gone(key: usize) {
    if on() {
        if let Some(a) = AGES.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            a.gone(key);
        }
    }
}

// ---------------------------------------------------------------- pipelines

/// Pipelines kept alive: when made and when last bound (seconds), by key.
#[derive(Default)]
pub(crate) struct Pipes {
    live: HashMap<usize, (u64, Option<u64>)>,
}

impl Pipes {
    pub(crate) fn born(&mut self, key: usize, now_s: u64) {
        self.live.insert(key, (now_s, None));
    }

    pub(crate) fn used(&mut self, key: usize, now_s: u64) {
        // One made before the watch saw it is aged from its first bind.
        self.live.entry(key).or_insert((now_s, None)).1 = Some(now_s);
    }

    pub(crate) fn gone(&mut self, key: usize) {
        self.live.remove(&key);
    }

    /// Counts by age (as [`AGE_NAMES`]) and by last bind: this minute,
    /// 1-10 min ago, 10+ min ago, never.
    pub(crate) fn counts(&self, now_s: u64) -> ([u64; 4], [u64; 4]) {
        let (mut age, mut used) = ([0u64; 4], [0u64; 4]);
        for &(born, last) in self.live.values() {
            age[bucket(now_s.saturating_sub(born))] += 1;
            used[match last.map(|l| now_s.saturating_sub(l)) {
                Some(a) if a < 60 => 0,
                Some(a) if a < 600 => 1,
                Some(_) => 2,
                None => 3,
            }] += 1;
        }
        (age, used)
    }
}

static PIPES: Mutex<Option<Pipes>> = Mutex::new(None);

/// A pipeline the layer keeps was made (`crate::pipeline::make`).
pub(crate) fn pipeline_born(key: usize) {
    if on() {
        let now = secs();
        PIPES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Pipes::default).born(key, now);
    }
}

/// A pipeline was bound to a list.
pub(crate) fn pipeline_used(key: usize) {
    if on() {
        let now = secs();
        PIPES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Pipes::default).used(key, now);
    }
}

/// A pipeline was destroyed.
pub(crate) fn pipeline_gone(key: usize) {
    if on() {
        if let Some(p) = PIPES.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            p.gone(key);
        }
    }
}

// ---------------------------------------------------------------- NVML

/// The card's figures from NVML: graphics and memory clock (MHz),
/// temperature (C), power (W), clock-limit reasons (NVML's bits).
#[derive(Debug, Clone, Copy, Default)]
struct Clocks {
    graphics: u32,
    memory: u32,
    temp: u32,
    watts: u32,
    reasons: u64,
    /// The adapter's memory, every process's: used and total, bytes.
    used: u64,
    total: u64,
}

type NvmlFn1 = unsafe extern "C" fn(*mut std::ffi::c_void, u32, *mut u32) -> i32;
type NvmlFnU = unsafe extern "C" fn(*mut std::ffi::c_void, *mut u32) -> i32;
type NvmlFnR = unsafe extern "C" fn(*mut std::ffi::c_void, *mut u64) -> i32;
type NvmlFnM = unsafe extern "C" fn(*mut std::ffi::c_void, *mut [u64; 3]) -> i32;

struct Nvml {
    device: *mut std::ffi::c_void,
    clock: NvmlFn1,
    temp: NvmlFn1,
    power: NvmlFnU,
    reasons: Option<NvmlFnR>,
    memory: Option<NvmlFnM>,
}

// SAFETY: NVML's handles are process-wide and its calls thread-safe.
unsafe impl Send for Nvml {}
unsafe impl Sync for Nvml {}

fn nvml() -> Option<&'static Nvml> {
    static NVML: OnceLock<Option<Nvml>> = OnceLock::new();
    NVML.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        let wide: Vec<u16> = "nvml.dll".encode_utf16().chain(Some(0)).collect();
        // SAFETY: a null-terminated name.
        let module = unsafe { LoadLibraryW(wide.as_ptr()) };
        if module.is_null() {
            tracing::info!("slowdown watch: nvml.dll did not load; the card's clocks are not said");
            return None;
        }
        macro_rules! get {
            ($name:literal) => {
                // SAFETY: a null-terminated name in a module that stays loaded.
                unsafe { GetProcAddress(module, concat!($name, "\0").as_ptr()) }
            };
        }
        let init = get!("nvmlInit_v2")?;
        let handle = get!("nvmlDeviceGetHandleByIndex_v2")?;
        let clock = get!("nvmlDeviceGetClockInfo")?;
        let temp = get!("nvmlDeviceGetTemperature")?;
        let power = get!("nvmlDeviceGetPowerUsage")?;
        let reasons = get!("nvmlDeviceGetCurrentClocksEventReasons").or(get!("nvmlDeviceGetCurrentClocksThrottleReasons"));
        let memory = get!("nvmlDeviceGetMemoryInfo");
        // SAFETY: the exports have the signatures of NVML's header.
        unsafe {
            let init: unsafe extern "C" fn() -> i32 = std::mem::transmute(init);
            let handle: unsafe extern "C" fn(u32, *mut *mut std::ffi::c_void) -> i32 = std::mem::transmute(handle);
            if init() != 0 {
                return None;
            }
            let mut device = std::ptr::null_mut();
            // The first card: the one this PC renders on (one card, I_Lim).
            if handle(0, &mut device) != 0 {
                return None;
            }
            Some(Nvml {
                device,
                clock: std::mem::transmute::<_, NvmlFn1>(clock),
                temp: std::mem::transmute::<_, NvmlFn1>(temp),
                power: std::mem::transmute::<_, NvmlFnU>(power),
                reasons: reasons.map(|f| std::mem::transmute::<_, NvmlFnR>(f)),
                // `nvmlMemory_t`: total, free, used.
                memory: memory.map(|f| std::mem::transmute::<_, NvmlFnM>(f)),
            })
        }
    })
    .as_ref()
}

fn clocks() -> Option<Clocks> {
    let n = nvml()?;
    let mut c = Clocks::default();
    let (mut g, mut m, mut t, mut p, mut r) = (0u32, 0u32, 0u32, 0u32, 0u64);
    // SAFETY: NVML's calls on its own handle, filling our values.
    unsafe {
        // NVML_CLOCK_GRAPHICS 0, NVML_CLOCK_MEM 2; NVML_TEMPERATURE_GPU 0.
        if (n.clock)(n.device, 0, &mut g) == 0 {
            c.graphics = g;
        }
        if (n.clock)(n.device, 2, &mut m) == 0 {
            c.memory = m;
        }
        if (n.temp)(n.device, 0, &mut t) == 0 {
            c.temp = t;
        }
        if (n.power)(n.device, &mut p) == 0 {
            c.watts = p / 1000;
        }
        if let Some(f) = n.reasons {
            if f(n.device, &mut r) == 0 {
                c.reasons = r;
            }
        }
        let mut mem = [0u64; 3];
        if let Some(f) = n.memory {
            if f(n.device, &mut mem) == 0 {
                (c.total, c.used) = (mem[0], mem[2]);
            }
        }
    }
    Some(c)
}

/// NVML's clock-limit reason bits, named.
fn reason_names(bits: u64) -> String {
    const NAMES: [(u64, &str); 8] = [
        (0x1, "idle"),
        (0x2, "app clocks"),
        (0x4, "power cap"),
        (0x8, "hw slowdown"),
        (0x10, "sync boost"),
        (0x20, "sw thermal"),
        (0x40, "hw thermal"),
        (0x80, "power brake"),
    ];
    let n: Vec<&str> = NAMES.iter().filter(|(b, _)| bits & b != 0).map(|(_, n)| *n).collect();
    if n.is_empty() { "none".to_owned() } else { n.join("+") }
}

// ---------------------------------------------------------------- the line

/// The minute's samples: preparing ms a frame; clocks.
#[derive(Default)]
struct Minute {
    prep: Vec<f64>,
    clocks: Vec<Clocks>,
    reasons: HashMap<u64, u32>,
    last_line_s: u64,
    lines: u64,
    first_pc_unnamed: Option<i64>,
    planted: Option<windows::Win32::Graphics::Direct3D12::ID3D12Resource>,
}

static MINUTE: Mutex<Option<Minute>> = Mutex::new(None);

fn median_u(v: &mut [u32]) -> u32 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[v.len() / 2]
}

/// Once a second, from the frame line, with the second's preparing time a
/// frame (ms).
pub(crate) fn second(prep_ms: f64) {
    if !on() {
        return;
    }
    let now = secs();
    let clock = clocks();
    let mut g = MINUTE.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(Minute::default);
    m.prep.push(prep_ms);
    if let Some(c) = clock {
        *m.reasons.entry(c.reasons).or_default() += 1;
        m.clocks.push(c);
    }
    if now < m.last_line_s + 60 {
        return;
    }
    m.last_line_s = now;
    m.lines += 1;
    if mode() == Mode::Plant && m.planted.is_none() {
        m.planted = crate::host::host_if_initialized()
            .and_then(|h| h.uav_buffer(crate::hostmem::Pool::Diagnostics, 64 << 20));
        tracing::info!(made = m.planted.is_some(), "slowdown watch: planted 64 MiB of diagnostics on the card, never freed (positive control)");
    }
    let line = minute_line(m, now);
    drop(g);
    tracing::info!("{line}");
}

fn take2(a: &[AtomicU64; 2]) -> [u64; 2] {
    [a[0].swap(0, Relaxed), a[1].swap(0, Relaxed)]
}

fn minute_line(m: &mut Minute, now: u64) -> String {
    use crate::hostmem::Place;
    let mb = |b: u64| b >> 20;
    let mut out = format!("slowdown watch (LARP_SLOWDOWN_WATCH) line {} at {} s", m.lines, now);

    // Placement.
    let asked = take2(&CARD_ASKED);
    let outs: Vec<[u64; 2]> = CARD_OUT.iter().map(take2).collect();
    let counted: u64 = outs.iter().map(|o| o[0]).sum();
    let parts: Vec<String> = outs
        .iter()
        .zip(CARD_NAMES)
        .filter(|(o, _)| o[0] > 0)
        .map(|(o, n)| format!("{n} {} ({} MB)", o[0], mb(o[1])))
        .collect();
    out += &format!(
        "; card copies asked {} ({} MB): {}; unaccounted {}",
        asked[0],
        mb(asked[1]),
        if parts.is_empty() { "none".to_owned() } else { parts.join(", ") },
        asked[0] as i64 - counted as i64
    );
    let gate: Vec<[u64; 2]> = GATE.iter().map(take2).collect();
    let grow: Vec<[u64; 2]> = GROW.iter().map(take2).collect();
    out += &format!(
        "; may_place allowed {} ({} MB), refused {} ({} MB), of them the target gate would allow {} ({} MB); gate {}; \
         may_grow allowed {} ({} MB), refused {} ({} MB)",
        gate[0][0],
        mb(gate[0][1]),
        gate[1][0],
        mb(gate[1][1]),
        gate[2][0],
        mb(gate[2][1]),
        crate::cardmem::gate_name(),
        grow[0][0],
        mb(grow[0][1]),
        grow[1][0],
        mb(grow[1][1]),
    );

    // Segments and what no pool names.
    let a = crate::hostmem::now();
    if let Some([own, shared]) = crate::host::host_if_initialized().and_then(|h| h.video_memory_groups()) {
        let card_unnamed = own[1] as i64 - a.total(Place::Card) as i64;
        let pc_unnamed = shared[1] as i64 - a.total(Place::Pc) as i64;
        let first = *m.first_pc_unnamed.get_or_insert(pc_unnamed);
        out += &format!(
            "; card own: budget {} use {} may reserve {}; PC shared: budget {} use {} may reserve {}; no pool on the card {} MB, \
             in the PC's shared {} MB ({:+} since the first line: a rise is the system moving card memory out)",
            mb(own[0]),
            mb(own[1]),
            mb(own[2]),
            mb(shared[0]),
            mb(shared[1]),
            mb(shared[2]),
            card_unnamed >> 20,
            pc_unnamed >> 20,
            (pc_unnamed - first) >> 20
        );
    }

    // Ages, and what of each pool is not aged.
    let (ages_text, aged_n, not_aged) = {
        let g = AGES.lock().unwrap_or_else(|e| e.into_inner());
        match g.as_ref() {
            Some(ag) => {
                let not: Vec<String> = [Place::Card, Place::Pc]
                    .into_iter()
                    .flat_map(|place| {
                        a.largest(place).into_iter().filter_map(move |(pool, bytes)| {
                            let aged = ag.bytes(pool.name(), place as usize);
                            (bytes > aged + (1 << 20)).then(|| {
                                format!(
                                    "{}@{} {}",
                                    pool.name(),
                                    if place == Place::Card { "card" } else { "pc" },
                                    mb(bytes - aged)
                                )
                            })
                        })
                    })
                    .collect();
                (ag.report(now), ag.len(), not.join(", "))
            }
            None => ("ages: nothing made since the watch began".to_owned(), 0, String::new()),
        }
    };
    out += &format!("; {ages_text}; not aged (heap pieces, the textures' allocator) MB: {not_aged}");

    // Pipelines.
    let (pn, (page, pused)) = {
        let g = PIPES.lock().unwrap_or_else(|e| e.into_inner());
        g.as_ref().map_or((0, ([0; 4], [0; 4])), |p| (p.live.len(), p.counts(now)))
    };
    out += &format!(
        "; pipelines kept {pn}: made {}/{}/{}/{} ({}), last bound this minute {} / 1-10m {} / 10m+ {} / never {}",
        page[0],
        page[1],
        page[2],
        page[3],
        AGE_NAMES.join("/"),
        pused[0],
        pused[1],
        pused[2],
        pused[3]
    );

    // CPU-side populations and the minute's preparing time.
    let mut prep = std::mem::take(&mut m.prep);
    prep.sort_by(|x, y| x.total_cmp(y));
    let prep_med = prep.get(prep.len() / 2).copied().unwrap_or(0.0);
    out += &format!(
        "; CPU: aged objects {aged_n}, card copies listed {}, preparing a frame median {prep_med:.2} ms",
        crate::shadow::carded_len()
    );

    // The card's clocks.
    let mut cl = std::mem::take(&mut m.clocks);
    let reasons = std::mem::take(&mut m.reasons);
    if cl.is_empty() {
        out += "; clocks: no NVML";
    } else {
        let mut g: Vec<u32> = cl.iter().map(|c| c.graphics).collect();
        let mut mm: Vec<u32> = cl.iter().map(|c| c.memory).collect();
        let mut t: Vec<u32> = cl.iter().map(|c| c.temp).collect();
        let mut w: Vec<u32> = cl.iter().map(|c| c.watts).collect();
        let gmin = g.iter().copied().min().unwrap_or(0);
        let tmax = t.iter().copied().max().unwrap_or(0);
        let adapter_used = cl.iter().map(|c| c.used).max().unwrap_or(0) >> 20;
        let adapter_total = cl.last().map_or(0, |c| c.total) >> 20;
        let mut rs: Vec<(u64, u32)> = reasons.into_iter().collect();
        rs.sort_by_key(|r| std::cmp::Reverse(r.1));
        let rtext: Vec<String> = rs.iter().map(|(b, n)| format!("{} {n}s", reason_names(*b))).collect();
        out += &format!(
            "; clocks: graphics median {} MHz (least {gmin}), memory {} MHz, {} C (most {tmax}), {} W; limited by: {};              the adapter's memory, every process's: most used {adapter_used} of {adapter_total} MB",
            median_u(&mut g),
            median_u(&mut mm),
            median_u(&mut t),
            median_u(&mut w),
            rtext.join(", ")
        );
        cl.clear();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_off_unless_asked() {
        for off in [None, Some(""), Some("0"), Some("off"), Some(" FALSE "), Some("no")] {
            assert_eq!(mode_of(off), Mode::Off, "{off:?}");
        }
        assert_eq!(mode_of(Some("1")), Mode::Count);
        assert_eq!(mode_of(Some("count")), Mode::Count);
        assert_eq!(mode_of(Some("plant")), Mode::Plant);
    }

    /// The positive control: a planted object never freed shows in every
    /// later report, in the bucket of its age; one freed leaves it.
    #[test]
    fn a_planted_allocation_that_is_never_freed_shows_in_the_age_report() {
        let mut a = Ages::default();
        a.born(1, "diagnostics", 0, 64 << 20, 0);
        a.born(2, "title memory copies", 0, 8 << 20, 0);
        a.gone(2);
        assert_eq!(a.report(30), "ages MB <1m/1-10m/10-60m/60m+: diagnostics@card 64/0/0/0");
        assert_eq!(a.report(61), "ages MB <1m/1-10m/10-60m/60m+: diagnostics@card 0/64/0/0");
        assert_eq!(a.report(700), "ages MB <1m/1-10m/10-60m/60m+: diagnostics@card 0/0/64/0");
        assert_eq!(a.report(3600), "ages MB <1m/1-10m/10-60m/60m+: diagnostics@card 0/0/0/64");
        assert_eq!(a.bytes("diagnostics", 0), 64 << 20);
        // A planted case that must fail: freed, it is gone from the report.
        a.gone(1);
        assert_eq!(a.report(3600), "ages MB <1m/1-10m/10-60m/60m+: none");
    }

    #[test]
    fn pipelines_are_counted_by_age_and_last_bind() {
        let mut p = Pipes::default();
        p.born(1, 0);
        p.born(2, 0);
        p.used(1, 650);
        p.used(3, 690); // made before the watch saw it: aged from its bind
        let (age, used) = p.counts(700);
        assert_eq!(age, [1, 0, 2, 0]);
        assert_eq!(used, [2, 0, 0, 1]);
        p.gone(2);
        assert_eq!(p.counts(700).1, [2, 0, 0, 0]);
    }

    #[test]
    fn reason_bits_are_named() {
        assert_eq!(reason_names(0), "none");
        assert_eq!(reason_names(0x4 | 0x20), "power cap+sw thermal");
    }
}
