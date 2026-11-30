//! The swap chain's side of `VICTORY_WINDOW=background`
//! (`victory_core::window`; the window itself is `victory-hle`'s
//! `lifecycle::background`): every Present's result counted, one line once
//! 600 presents are in (how many came back occluded, presents a second),
//! and the process's audio sessions muted (on every active output, looked
//! for every 2 s for the first 3 minutes: the title's audio starts late).
//! Off: one `OnceLock` read per present.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::DXGI_STATUS_OCCLUDED;
use windows::core::HRESULT;

static PRESENTS: AtomicU64 = AtomicU64::new(0);
static OCCLUDED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static FIRST: OnceLock<Instant> = OnceLock::new();
/// Presents counted before the line is said.
const LINE_AFTER: u64 = 600;

/// After each Present of the title's frames.
pub(crate) fn presented(result: HRESULT) {
    let Some(mode) = victory_core::window::background() else { return };
    let first = *FIRST.get_or_init(|| {
        if std::thread::Builder::new().name("victory-mute".into()).spawn(mute_loop).is_err() {
            tracing::warn!("window mode background: no thread to mute the audio");
        }
        Instant::now()
    });
    if result == DXGI_STATUS_OCCLUDED {
        OCCLUDED.fetch_add(1, Ordering::Relaxed);
    } else if result.is_err() {
        FAILED.fetch_add(1, Ordering::Relaxed);
    }
    let n = PRESENTS.fetch_add(1, Ordering::Relaxed) + 1;
    if n == LINE_AFTER {
        let occluded = OCCLUDED.load(Ordering::Relaxed);
        tracing::info!(
            mode = mode.name(),
            presents = n,
            occluded,
            failed = FAILED.load(Ordering::Relaxed),
            per_s = format_args!("{:.1}", n as f64 / first.elapsed().as_secs_f64().max(1e-3)),
            "window mode background: presents {}",
            if occluded == 0 { "not occluded" } else { "OCCLUDED (results not comparable)" }
        );
    }
}

/// Presents, occluded ones (`None`: not a background run).
pub(crate) fn counts() -> Option<(u64, u64)> {
    victory_core::window::background()?;
    Some((PRESENTS.load(Ordering::Relaxed), OCCLUDED.load(Ordering::Relaxed)))
}

fn mute_loop() {
    let start = Instant::now();
    let mut said = 0;
    while start.elapsed() < Duration::from_secs(180) {
        // SAFETY: COM on this thread of ours.
        match unsafe { mute_sessions() } {
            Ok(n) if n > said => {
                tracing::info!(sessions = n, "window mode background: audio muted");
                said = n;
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(error = %e, "window mode background: audio not muted");
                return;
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Mutes every audio session of this process on every active output; how
/// many there are.
///
/// # Safety
/// A thread of ours (COM is set up on it here).
unsafe fn mute_sessions() -> windows::core::Result<u32> {
    use windows::Win32::Media::Audio::{
        DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
        MMDeviceEnumerator, eRender,
    };
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
    use windows::core::Interface;
    // SAFETY: plain COM calls on objects made here.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let outputs = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        let pid = std::process::id();
        let mut ours = 0;
        for i in 0..outputs.GetCount()? {
            let manager: IAudioSessionManager2 = outputs.Item(i)?.Activate(CLSCTX_ALL, None)?;
            let sessions = manager.GetSessionEnumerator()?;
            for j in 0..sessions.GetCount()? {
                let session = sessions.GetSession(j)?;
                let Ok(control) = session.cast::<IAudioSessionControl2>() else { continue };
                if control.GetProcessId().is_ok_and(|p| p == pid) {
                    let volume: ISimpleAudioVolume = session.cast()?;
                    volume.SetMute(true, std::ptr::null())?;
                    ours += 1;
                }
            }
        }
        Ok(ours)
    }
}
