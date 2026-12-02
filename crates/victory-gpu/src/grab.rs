//! Frames of our own output for the control port's `capture_frames`: the
//! image the host composes for the swap chain, read back from the GPU in
//! `Host::present_planes` BEFORE it is copied to a back buffer that reaches
//! the desktop. Nothing here reads the screen, a window or the desktop; a
//! capture that cannot be read back fails (no screen fallback).
//!
//! Where it sits: the title's own temporal AA and upscaling, and DLSS Super
//! Resolution (which runs in the title's own command list, in place of its
//! FidelityFX dispatch: `streamline::upscale`), are BEFORE this image and in
//! it. Frame generation's extra frames (made in the swap chain's Present) and
//! the desktop's composition come after it and are not.
//!
//! Costs nothing without a request: [`due`] is one atomic load. Memory is
//! bounded: at most [`MAX_HELD`] bytes of cropped RGB are held (checked
//! before the first frame is kept), one full-size readback buffer at a
//! time, dropped after each frame. PNGs are written by the caller on the
//! control thread, so the present thread never encodes.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

/// Most frames one request takes.
pub(crate) const MAX_COUNT: u32 = 16;
/// Most presents between two taken frames.
pub(crate) const MAX_EVERY: u32 = 8;
/// Most bytes of RGB held for one request (16 full 4K frames fit).
pub(crate) const MAX_HELD: u64 = 400 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Crop {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Request {
    pub count: u32,
    pub every: u32,
    pub crop: Option<Crop>,
}

/// One frame taken.
#[derive(Debug)]
pub(crate) struct Taken {
    pub frame: u64,
    pub source_width: u32,
    pub source_height: u32,
    pub crop: Crop,
    pub format: &'static str,
    /// The title's own interface plane was composed in (two-plane output).
    pub composed: bool,
    pub rgb: Vec<u8>,
}

type Done = Result<Vec<Taken>, String>;

fn whole(name: &str, v: f64, low: u32, high: u32) -> Result<u32, String> {
    if !v.is_finite() || v.fract() != 0.0 || v < f64::from(low) || v > f64::from(high) {
        return Err(format!("{name} must be a whole number {low}..={high}"));
    }
    Ok(v as u32)
}

/// Checks a request's numbers. `None` = absent (count 1, every 1, no crop).
pub(crate) fn parse_request(count: Option<f64>, every: Option<f64>, crop: [Option<f64>; 4]) -> Result<Request, String> {
    let count = count.map_or(Ok(1), |v| whole("count", v, 1, MAX_COUNT))?;
    let every = every.map_or(Ok(1), |v| whole("every", v, 1, MAX_EVERY))?;
    let crop = match crop {
        [None, None, None, None] => None,
        [Some(x), Some(y), Some(w), Some(h)] => {
            let c = Crop {
                x: whole("x", x, 0, 65535)?,
                y: whole("y", y, 0, 65535)?,
                w: whole("w", w, 1, 65535)?,
                h: whole("h", h, 1, 65535)?,
            };
            let held = u64::from(c.w) * u64::from(c.h) * 3 * u64::from(count);
            if held > MAX_HELD {
                return Err(format!("{count} crops of {}x{} hold {held} bytes, over the {MAX_HELD} limit", c.w, c.h));
            }
            Some(c)
        }
        _ => return Err("crop needs all of x, y, w, h or none".into()),
    };
    Ok(Request { count, every, crop })
}

/// The crop to read from an image of `width` x `height`: all of it without
/// one; an error if the crop does not lie inside, or the held frames would
/// be over the limit.
pub(crate) fn resolve(req: &Request, width: u32, height: u32) -> Result<Crop, String> {
    if width == 0 || height == 0 {
        return Err("the frame is empty".into());
    }
    let c = req.crop.unwrap_or(Crop { x: 0, y: 0, w: width, h: height });
    if u64::from(c.x) + u64::from(c.w) > u64::from(width) || u64::from(c.y) + u64::from(c.h) > u64::from(height) {
        return Err(format!("crop {}+{} x {}+{} is outside the {width}x{height} frame", c.x, c.w, c.y, c.h));
    }
    let held = u64::from(c.w) * u64::from(c.h) * 3 * u64::from(req.count);
    if held > MAX_HELD {
        return Err(format!(
            "{} frames of {}x{} hold {held} bytes, over the {MAX_HELD} limit: lower count or give a crop",
            req.count, c.w, c.h
        ));
    }
    Ok(c)
}

/// RGB rows of `crop` out of 8-bit 4-byte-pixel `rows` whose lines are `pitch`
/// bytes apart (`bgra`: blue first). Checks the slice holds every byte read.
pub(crate) fn rows_to_rgb(rows: &[u8], pitch: usize, bgra: bool, crop: Crop) -> Result<Vec<u8>, String> {
    let (x, y, w, h) = (crop.x as usize, crop.y as usize, crop.w as usize, crop.h as usize);
    if w == 0 || h == 0 {
        return Err("empty crop".into());
    }
    if pitch < (x + w) * 4 {
        return Err(format!("row pitch {pitch} is shorter than {} pixels", x + w));
    }
    let need = (y + h - 1) * pitch + (x + w) * 4;
    if rows.len() < need {
        return Err(format!("readback holds {} bytes, {need} needed", rows.len()));
    }
    let mut out = Vec::with_capacity(w * h * 3);
    for line in 0..h {
        let row = &rows[(y + line) * pitch + x * 4..][..w * 4];
        for p in row.chunks_exact(4) {
            if bgra {
                out.extend([p[2], p[1], p[0]]);
            } else {
                out.extend_from_slice(&p[..3]);
            }
        }
    }
    Ok(out)
}

struct Job {
    req: Request,
    seen: u32,
    last: Option<(u64, bool)>,
    taken: Vec<Taken>,
    done: Sender<Done>,
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static JOB: Mutex<Option<Job>> = Mutex::new(None);

fn job() -> std::sync::MutexGuard<'static, Option<Job>> {
    JOB.lock().unwrap_or_else(|e| e.into_inner())
}

/// Starts a request; the frames (or why not) come on the receiver. One at a time.
pub(crate) fn start(req: Request) -> Result<Receiver<Done>, String> {
    let mut g = job();
    if g.is_some() {
        return Err("a capture is already running".into());
    }
    let (done, rx) = channel();
    *g = Some(Job { req, seen: 0, last: None, taken: Vec::new(), done });
    ACTIVE.store(true, Ordering::Release);
    Ok(rx)
}

/// Drops a request that did not finish (a timeout).
pub(crate) fn cancel() {
    ACTIVE.store(false, Ordering::Release);
    *job() = None;
}

/// Whether the present of `frame` is to be read back. One atomic load when
/// no capture runs. Asking twice for one frame gives one answer.
pub(crate) fn due(frame: u64) -> bool {
    if !ACTIVE.load(Ordering::Acquire) {
        return false;
    }
    let mut g = job();
    let Some(j) = g.as_mut() else { return false };
    if let Some((f, d)) = j.last
        && f == frame
    {
        return d;
    }
    let d = j.seen % j.req.every == 0;
    j.seen += 1;
    j.last = Some((frame, d));
    d
}

/// Ends the request with an error.
pub(crate) fn fail(why: String) {
    ACTIVE.store(false, Ordering::Release);
    if let Some(j) = job().take() {
        let _ = j.done.send(Err(why));
    }
}

/// What one readback is: where its rows are and what they hold.
pub(crate) struct Shot<'a> {
    pub frame: u64,
    pub width: u32,
    pub height: u32,
    pub pitch: usize,
    pub format: &'static str,
    pub bgra: bool,
    pub composed: bool,
    pub rows: &'a [u8],
}

/// Keeps a frame; sends the lot when the request's count is reached.
pub(crate) fn keep(shot: &Shot) {
    let req = match job().as_ref() {
        Some(j) if (j.taken.len() as u32) < j.req.count => j.req,
        _ => return,
    };
    let result = resolve(&req, shot.width, shot.height).and_then(|crop| {
        rows_to_rgb(shot.rows, shot.pitch, shot.bgra, crop).map(|rgb| Taken {
            frame: shot.frame,
            source_width: shot.width,
            source_height: shot.height,
            crop,
            format: shot.format,
            composed: shot.composed,
            rgb,
        })
    });
    match result {
        Err(why) => fail(why),
        Ok(t) => {
            let mut g = job();
            let Some(j) = g.as_mut() else { return };
            j.taken.push(t);
            if j.taken.len() as u32 >= j.req.count {
                ACTIVE.store(false, Ordering::Release);
                if let Some(j) = g.take() {
                    let _ = j.done.send(Ok(j.taken));
                }
            }
        }
    }
}

/// Maps a readback made by `capture::read_back` (its copy finished) and keeps it.
#[cfg(feature = "diagnostics")]
pub(crate) fn deliver(
    frame: u64,
    buffer: &windows::Win32::Graphics::Direct3D12::ID3D12Resource,
    footprint: &windows::Win32::Graphics::Direct3D12::D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    composed: bool,
) {
    use windows::Win32::Graphics::Dxgi::Common::*;
    let f = footprint.Footprint;
    let (format, bgra) = match f.Format {
        DXGI_FORMAT_R8G8B8A8_UNORM => ("R8G8B8A8_UNORM", false),
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => ("R8G8B8A8_UNORM_SRGB", false),
        DXGI_FORMAT_B8G8R8A8_UNORM => ("B8G8R8A8_UNORM", true),
        DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => ("B8G8R8A8_UNORM_SRGB", true),
        other => return fail(format!("the presented frame is format {}, not 8-bit colour", other.0)),
    };
    let mut data = std::ptr::null_mut();
    // SAFETY: the present's list was executed and waited for before this is
    // called; the slice is the buffer's exact size (the last row unpadded).
    unsafe {
        if buffer.Map(0, None, Some(&mut data)).is_err() || data.is_null() {
            return fail("the readback buffer would not map".into());
        }
        let len = f.RowPitch as usize * (f.Height as usize).saturating_sub(1) + f.Width as usize * 4;
        let rows = std::slice::from_raw_parts(data.cast::<u8>(), len);
        keep(&Shot {
            frame,
            width: f.Width,
            height: f.Height,
            pitch: f.RowPitch as usize,
            format,
            bgra,
            composed,
            rows,
        });
        buffer.Unmap(0, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_checked() {
        let none = [None; 4];
        assert_eq!(parse_request(None, None, none), Ok(Request { count: 1, every: 1, crop: None }));
        assert!(parse_request(Some(0.0), None, none).is_err());
        assert!(parse_request(Some(17.0), None, none).is_err());
        assert!(parse_request(Some(16.0), Some(8.0), none).is_ok());
        assert!(parse_request(None, Some(9.0), none).is_err());
        assert!(parse_request(Some(1.5), None, none).is_err());
        assert!(parse_request(Some(f64::NAN), None, none).is_err());
        assert!(parse_request(None, None, [Some(0.0), Some(0.0), None, None]).is_err());
        assert!(parse_request(None, None, [Some(0.0), Some(0.0), Some(0.0), Some(4.0)]).is_err());
        let r = parse_request(Some(2.0), None, [Some(10.0), Some(20.0), Some(30.0), Some(40.0)]).unwrap();
        assert_eq!(r.crop, Some(Crop { x: 10, y: 20, w: 30, h: 40 }));
    }

    #[test]
    fn memory_is_limited() {
        let r = Request { count: 16, every: 1, crop: None };
        assert!(resolve(&r, 3840, 2160).is_ok(), "16 full 4K frames fit");
        assert!(resolve(&r, 7680, 4320).is_err());
        assert!(parse_request(Some(16.0), None, [Some(0.0), Some(0.0), Some(8000.0), Some(4000.0)]).is_err());
    }

    #[test]
    fn crop_must_lie_inside() {
        let r = Request { count: 1, every: 1, crop: Some(Crop { x: 10, y: 0, w: 100, h: 10 }) };
        assert!(resolve(&r, 109, 10).is_err());
        assert_eq!(resolve(&r, 110, 10), Ok(Crop { x: 10, y: 0, w: 100, h: 10 }));
        assert!(resolve(&Request { crop: None, ..r }, 0, 5).is_err());
    }

    #[test]
    fn row_pitch_padding_is_skipped() {
        // 3x2 pixels, pitch 16 (4 bytes of padding per row), BGRA.
        let mut rows = vec![0xEEu8; 16 * 2];
        for y in 0..2 {
            for x in 0..3 {
                let at = y * 16 + x * 4;
                rows[at..at + 4].copy_from_slice(&[x as u8 + 1, y as u8 + 10, 100, 255]);
            }
        }
        let all = Crop { x: 0, y: 0, w: 3, h: 2 };
        let rgb = rows_to_rgb(&rows, 16, true, all).unwrap();
        assert_eq!(rgb.len(), 18);
        assert_eq!(&rgb[..3], &[100, 10, 1]);
        assert_eq!(&rgb[15..18], &[100, 11, 3]);
        let rgb = rows_to_rgb(&rows, 16, false, Crop { x: 1, y: 1, w: 2, h: 1 }).unwrap();
        assert_eq!(rgb, [2, 11, 100, 3, 11, 100]);
    }

    #[test]
    fn short_data_and_bad_pitch_are_errors() {
        let rows = vec![0u8; 16 + 12]; // the last row has no padding
        assert!(rows_to_rgb(&rows, 16, false, Crop { x: 0, y: 0, w: 3, h: 2 }).is_ok());
        assert!(rows_to_rgb(&rows[..27], 16, false, Crop { x: 0, y: 0, w: 3, h: 2 }).is_err());
        assert!(rows_to_rgb(&rows, 8, false, Crop { x: 0, y: 0, w: 3, h: 1 }).is_err());
    }

    #[test]
    fn nothing_is_due_without_a_request_and_every_skips() {
        // The only test that touches the global job.
        cancel();
        assert!(!due(1));
        let rx = start(Request { count: 2, every: 3, crop: None }).unwrap();
        assert!(start(Request { count: 1, every: 1, crop: None }).is_err());
        let hits: Vec<u64> = (10..20).filter(|&f| due(f)).collect();
        assert_eq!(hits, [10, 13, 16, 19]);
        assert!(due(19), "one answer for one frame");
        let rows = vec![7u8; 16];
        let shot = |frame| Shot { frame, width: 2, height: 2, pitch: 8, format: "R8G8B8A8_UNORM", bgra: false, composed: false, rows: &rows };
        keep(&shot(10));
        assert!(rx.try_recv().is_err());
        keep(&shot(13));
        let got = rx.try_recv().unwrap().unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].frame, 13);
        assert!(!due(22), "finished: no more reads");
    }
}
