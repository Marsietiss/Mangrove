//! Opacity micromaps (DXR 1.2) for the host ray-tracing structures, behind `LARP_RT_OMM`
//! (default 0: every path and every shader as before).
//!
//! What it is for: the replacement programs for the title's tracers (`shaders/replace/`) run
//! the title's own alpha-test body inside a `RayQuery::Proceed()` loop for every candidate
//! triangle of a non-opaque geometry (foliage, fences: a leaf card hit is a candidate, the body
//! samples the card's texture and rejects the clear part). An opacity micromap tells the
//! hardware, per micro-triangle of a triangle, "opaque" (commit), "transparent" (skip) or
//! "unknown" (hand the shader a candidate), so the body runs only where the texture is not
//! clear-cut. The micromaps are **baked on the card from the title's own alpha decision**
//! (its material record, its texture coordinates, its texture, its 0.1 threshold), see
//! [`classify`], and a region is opaque or transparent only where the answer holds for every
//! sample the body can take (every level of detail it can pick, every texel a bilinear sample
//! can touch); anywhere not certain it is unknown and the body decides as before.
//!
//! Modules: [`abi`] (D3D12's structures, the crate's `windows` has none), [`curve`] (the order
//! of the entries), [`classify`] (the rule, tested), [`bake`] (the card pass and its inputs),
//! [`link`] (the bottom-level twins and their instances), [`vet`] (which programs may trace a
//! structure with micromaps). The design and what is not checked: `notes/current/LARP-OMM-1.md`
//! of the research tree and `docs/environment-variables.md`.

pub(crate) mod abi;
pub(crate) mod classify;
pub(crate) mod curve;
pub(crate) mod link;
pub(crate) mod stats;
pub(crate) mod vet;

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

/// What `LARP_RT_OMM` asked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    /// 0 (the default, and anything else not named below): nothing of this module runs.
    Off,
    /// 1: opaque and transparent micro-triangles where certain. A transparent micro-triangle's
    /// hit no longer reaches the title's body, so what the body does besides deciding is not
    /// done for it: its reject budget (a reject adds 1, or the whole budget for a class-3
    /// record, and a spent budget makes the next candidate commit untested), the commit of a
    /// transparent texel by a ray whose alpha test is off, and the pass count against the
    /// walk's cap. Not the title's picture for those rays (note section B), by design.
    Full,
    /// 2: opaque micro-triangles only; transparent ones stay unknown and the body rejects
    /// them. Every hit, reject and record the body gives is unchanged; only the walk's pass
    /// count is lower (an opaque micro-triangle no longer reaches the body), which can end a
    /// walk later than the cap would have (note section B).
    OpaqueOnly,
}

impl Mode {
    /// The mode `value` of `LARP_RT_OMM` names (`None`: unset).
    pub(crate) fn parse(value: Option<&str>) -> Mode {
        match value.map(str::trim) {
            Some("1") => Mode::Full,
            Some("2") => Mode::OpaqueOnly,
            _ => Mode::Off,
        }
    }

    pub(crate) fn allows_transparent(self) -> bool {
        self == Mode::Full
    }
}

/// The settings, read once.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Config {
    pub mode: Mode,
    /// The subdivision level of every micromap, `LARP_RT_OMM_LEVEL` (2 to 5, default 3: 64
    /// micro-triangles, 16 bytes a triangle).
    pub level: u32,
    /// The most memory the micromaps and the bottom-level twins may take together,
    /// `LARP_RT_OMM_MB` (default 384).
    pub budget_bytes: u64,
    /// The most primitives baked a frame, `LARP_RT_OMM_BAKE_PRIMS` (default 8192): one batch of
    /// at most this many (an item over it alone is taken whole) is recorded a frame.
    pub prims_per_frame: u32,
}

impl Config {
    pub(crate) fn parse(get: impl Fn(&str) -> Option<String>) -> Config {
        let num = |name: &str, lo: u64, hi: u64, default: u64| {
            get(name).and_then(|v| v.trim().parse::<u64>().ok()).filter(|v| (lo..=hi).contains(v)).unwrap_or(default)
        };
        Config {
            mode: Mode::parse(get("LARP_RT_OMM").as_deref()),
            level: num("LARP_RT_OMM_LEVEL", 2, 5, 3) as u32,
            budget_bytes: num("LARP_RT_OMM_MB", 16, 8192, 384) << 20,
            prims_per_frame: num("LARP_RT_OMM_BAKE_PRIMS", 64, 1 << 20, 8192) as u32,
        }
    }
}

/// The settings (the environment read on the first call).
pub(crate) fn config() -> &'static Config {
    static CONFIG: OnceLock<Config> = OnceLock::new();
    CONFIG.get_or_init(|| Config::parse(|name| std::env::var(name).ok()))
}

/// Whether the switch is on (what the environment asked, before the device is asked).
pub(crate) fn requested() -> bool {
    config().mode != Mode::Off
}

/// Runtime state of the feature: 0 not decided, 1 on, 2 off (with the reason logged once).
static STATE: AtomicU8 = AtomicU8::new(0);

/// Decides, once the device's ray-tracing tier is known (`tier`: `D3D12_RAYTRACING_TIER` as an
/// integer, 12 for 1.2), whether micromaps run: the switch is on, the replacement folder in use
/// holds the bake (`bake_shader`) and the tier is 1.2.
/// Switch on with a lower tier: said once and left off.
pub(crate) fn decide(tier: i32, bake_shader: bool) -> bool {
    if !requested() {
        STATE.store(2, Ordering::Relaxed);
        return false;
    }
    if !bake_shader {
        // (the program that runs the bake is not the one the layer loads: nothing could be baked)
        STATE.store(2, Ordering::Relaxed);
        stats::set_off_reason(stats::OffReason::NoBakeShader);
        tracing::warn!(
            "opacity micromaps: LARP_RT_OMM is on but the replacement folder in use has no micromap bake              (omm-bake.marker): name the shader-replace-omm folder in LARP_SHADER_REPLACE; they stay off"
        );
        return false;
    }
    if tier < abi::TIER_1_2 {
        STATE.store(2, Ordering::Relaxed);
        stats::set_off_reason(stats::OffReason::Tier);
        tracing::warn!(
            tier = tier,
            "opacity micromaps: LARP_RT_OMM is on but the device's ray-tracing tier is not 1.2 (DXR 1.2 \
             opacity micromaps); they stay off"
        );
        return false;
    }
    STATE.store(1, Ordering::Relaxed);
    let c = config();
    tracing::info!(
        mode = ?c.mode,
        level = c.level,
        budget_mb = c.budget_bytes >> 20,
        prims_per_frame = c.prims_per_frame,
        "opacity micromaps: on"
    );
    true
}

/// Whether micromaps run (decided on, and not turned off since).
pub(crate) fn on() -> bool {
    STATE.load(Ordering::Relaxed) == 1
}

/// Turns micromaps off for the rest of the run, with the reason (counted and said once).
pub(crate) fn turn_off(why: stats::OffReason, detail: &str) {
    if STATE.swap(2, Ordering::Relaxed) == 1 {
        stats::set_off_reason(why);
        tracing::warn!(reason = ?why, detail, "opacity micromaps: turned off for the rest of the run");
    }
}

/// The pipeline-state flags every pipeline that can hold a `RayQuery` is made with while micromaps
/// are on (`0` otherwise, so that an off run creates exactly the pipelines it did).
pub(crate) fn pipeline_flags() -> i32 {
    if on() { abi::PIPELINE_FLAG_RAYQUERY_ALLOW_OMM_PRE_SM69 } else { 0 }
}

/// What the name of a pipeline on disk carries so that a pipeline made with the flag never
/// shares a cached blob with one made without (`""` while micromaps are off: names unchanged).
pub(crate) fn pipeline_tag() -> &'static str {
    if on() { "+omm" } else { "" }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| (*v).to_owned())
    }

    #[test]
    fn the_switch_defaults_off_and_only_one_and_two_turn_it_on() {
        assert_eq!(Mode::parse(None), Mode::Off);
        assert_eq!(Mode::parse(Some("0")), Mode::Off);
        assert_eq!(Mode::parse(Some("")), Mode::Off);
        assert_eq!(Mode::parse(Some("true")), Mode::Off, "only the digits are words of this switch");
        assert_eq!(Mode::parse(Some("1")), Mode::Full);
        assert_eq!(Mode::parse(Some(" 2 ")), Mode::OpaqueOnly);
        assert!(Mode::Full.allows_transparent());
        assert!(!Mode::OpaqueOnly.allows_transparent());
        assert!(!Mode::Off.allows_transparent());
    }

    #[test]
    fn the_settings_default_and_bound() {
        let c = Config::parse(env(&[]));
        assert_eq!((c.mode, c.level, c.budget_bytes >> 20, c.prims_per_frame), (Mode::Off, 3, 384, 8192));
        let c = Config::parse(env(&[
            ("LARP_RT_OMM", "1"),
            ("LARP_RT_OMM_LEVEL", "4"),
            ("LARP_RT_OMM_MB", "128"),
            ("LARP_RT_OMM_BAKE_PRIMS", "1000"),
        ]));
        assert_eq!((c.mode, c.level, c.budget_bytes >> 20, c.prims_per_frame), (Mode::Full, 4, 128, 1000));
        // Out of range or not a number: the default.
        let c = Config::parse(env(&[("LARP_RT_OMM_LEVEL", "9"), ("LARP_RT_OMM_MB", "x"), ("LARP_RT_OMM_BAKE_PRIMS", "1")]));
        assert_eq!((c.level, c.budget_bytes >> 20, c.prims_per_frame), (3, 384, 8192));
    }

    /// The text of a `#define` of `shaders/omm/bake.hlsl`.
    fn define(name: &str) -> String {
        let hlsl = include_str!("../../../../shaders/omm/bake.hlsl");
        hlsl.lines()
            .find_map(|l| l.trim().strip_prefix("#define ")?.strip_prefix(name)?.strip_prefix(' ').map(|v| v.trim().to_owned()))
            .unwrap_or_else(|| panic!("bake.hlsl has no #define {name}"))
    }

    #[test]
    fn the_bake_shader_holds_the_numbers_of_the_rust_side() {
        use super::classify::{Params, THRESHOLD};
        let p = Params::default();
        assert_eq!(define("OMM_AT_BYTES"), format!("{}u", crate::rt::OMM_AT_BYTES), "the mailbox's place in the counts buffer");
        assert_eq!(define("OMM_MAGIC"), format!("0x{:08X}u", link::MAGIC));
        assert_eq!(define("OMM_RESULTS_AT"), format!("{}u", crate::rt::OMM_RESULTS_AT));
        assert_eq!(define("OMM_RBASE_AT"), "28u", "dword 7 of the mailbox holds the batch's first result slot");
        let num = |name: &str| define(name).trim_end_matches(['f', 'u']).parse::<f32>().unwrap();
        assert_eq!(num("OMM_THRESHOLD"), THRESHOLD);
        assert_eq!(num("OMM_MARGIN"), p.margin);
        assert_eq!(num("OMM_UV_PAD"), p.uv_pad);
        assert_eq!(num("OMM_BOX_CAP") as u32, p.box_cap);
        // The states the bake writes are the entries' (2-bit) values; unknown is written as
        // unknown-opaque.
        assert_eq!(define("OMM_TRANSPARENT"), format!("{}u", abi::State::Transparent as u8));
        assert_eq!(define("OMM_OPAQUE"), format!("{}u", abi::State::Opaque as u8));
        assert_eq!(define("OMM_UNKNOWN"), format!("{}u", abi::State::UnknownOpaque as u8));
    }

    #[test]
    fn the_mailbox_and_the_results_fit_the_counts_buffer_region() {
        // dwords 0..8 the mailbox, 16..19 the instance pass's counters, results from byte 128: 16
        // bytes for each slot, and a batch of up to 64 items takes a run of them.
        let region_bytes = 128 + 16 * crate::rt::OMM_RESULT_SLOTS as usize;
        assert_eq!(crate::rt::OMM_DWORDS as usize * 4, region_bytes);
        assert!(crate::rt::OMM_RESULT_SLOTS as usize >= 4 * link::MAX_ITEMS, "room for several batches in flight");
        assert!(16 * 4 + 12 <= 128, "the instance counters sit below the results");
    }

    #[test]
    fn with_the_switch_off_the_pipelines_get_no_flag() {
        // (this test binary never sets LARP_RT_OMM: the module is not on)
        assert!(!on());
        assert_eq!(pipeline_flags(), 0);
    }
}
