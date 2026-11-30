//! What resolution the run is at, for `get_stats` and the start state's
//! line: the title's render size and its upscaled size (the last upscaling
//! the title asked for, DLSS or its own), our swap chain's size, the
//! console profile, the DLSS mode with the render scale, and frame
//! generation. Two relaxed stores a frame keep it.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static RENDER: AtomicU64 = AtomicU64::new(0);
static UPSCALED: AtomicU64 = AtomicU64::new(0);
static SWAP: AtomicU64 = AtomicU64::new(0);

fn pack([w, h]: [u32; 2]) -> u64 {
    u64::from(w) << 32 | u64::from(h)
}

fn unpack(v: u64) -> Option<[u32; 2]> {
    (v != 0).then_some([(v >> 32) as u32, v as u32])
}

/// An upscaling the title asked for: from `render` to `output` pixels.
pub(crate) fn upscaled(render: [u32; 2], output: [u32; 2]) {
    RENDER.store(pack(render), Relaxed);
    UPSCALED.store(pack(output), Relaxed);
}

/// Our swap chain's size, at each present.
pub(crate) fn swap_chain(width: u32, height: u32) {
    SWAP.store(pack([width, height]), Relaxed);
}

/// The picture now.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Picture {
    pub render: Option<[u32; 2]>,
    pub upscaled: Option<[u32; 2]>,
    pub swap_chain: Option<[u32; 2]>,
    pub console: &'static str,
    pub dlss: String,
    /// Render width over upscaled width.
    pub scale: Option<f64>,
    /// Frames shown for each one rendered (1: off), and what is asked.
    pub framegen_shown: u32,
    pub framegen_asked: u32,
}

pub(crate) fn now() -> Picture {
    let render = unpack(RENDER.load(Relaxed));
    let upscaled = unpack(UPSCALED.load(Relaxed));
    let scale = match (render, upscaled) {
        (Some([rw, _]), Some([ow, _])) if ow > 0 => Some(f64::from(rw) / f64::from(ow)),
        _ => None,
    };
    Picture {
        render,
        upscaled,
        swap_chain: unpack(SWAP.load(Relaxed)),
        console: crate::console::current().name(),
        dlss: crate::streamline::dlss_mode_text(),
        scale,
        framegen_shown: crate::streamline::shown_per_frame(),
        framegen_asked: crate::streamline::framegen_wanted(),
    }
}

fn size(s: Option<[u32; 2]>) -> String {
    s.map_or("?".into(), |[w, h]| format!("{w}x{h}"))
}

impl Picture {
    /// For log lines.
    pub(crate) fn text(&self) -> String {
        format!(
            "render {} -> upscaled {} (scale {}), swap chain {}, {}, DLSS {}, frame generation {}",
            size(self.render),
            size(self.upscaled),
            self.scale.map_or("?".into(), |s| format!("{s:.3}")),
            size(self.swap_chain),
            self.console,
            self.dlss,
            if self.framegen_shown > 1 {
                format!("on ({}x)", self.framegen_shown)
            } else if self.framegen_asked > 1 {
                format!("asked {}x, not showing", self.framegen_asked)
            } else {
                "off".into()
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_pack_and_scale() {
        assert_eq!(unpack(pack([2560, 1440])), Some([2560, 1440]));
        assert_eq!(unpack(0), None);
        let p = Picture {
            render: Some([1706, 960]),
            upscaled: Some([2560, 1440]),
            swap_chain: Some([2560, 1440]),
            console: "S",
            dlss: "quality".into(),
            scale: Some(1706.0 / 2560.0),
            framegen_shown: 1,
            framegen_asked: 0,
        };
        assert_eq!(
            p.text(),
            "render 1706x960 -> upscaled 2560x1440 (scale 0.666), swap chain 2560x1440, S, DLSS quality, frame generation off"
        );
    }
}
