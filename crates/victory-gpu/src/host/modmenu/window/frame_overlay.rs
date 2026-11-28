use std::cell::RefCell;

use super::*;
use crate::host::modmenu::{Frame, last_frame};

pub(super) const TIMER: usize = 3;
const WIDTH: i32 = 292;
const HEIGHT: i32 = 30;
const INSET: i32 = 14;

struct Overlay {
    window: HWND,
    text: String,
}

thread_local! {
    static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) };
}

pub(super) fn enabled() -> bool {
    OVERLAY.with(|state| state.borrow().is_some())
}

pub(super) fn toggle(menu: HWND, game: HWND) -> Result<(), String> {
    if enabled() {
        stop(menu);
        return Ok(());
    }
    // SAFETY: the menu owns this timer and its thread owns the overlay.
    unsafe {
        let window = create(game);
        if window.is_null() {
            return Err("Could not create the frame-time overlay.".into());
        }
        if SetTimer(menu, TIMER, 250, None) == 0 {
            DestroyWindow(window);
            return Err("Could not start the frame-time overlay timer.".into());
        }
        OVERLAY.with(|state| *state.borrow_mut() = Some(Overlay { window, text: String::new() }));
    }
    update(menu, game);
    Ok(())
}

pub(super) fn stop(menu: HWND) {
    if let Some(overlay) = OVERLAY.with(|state| state.borrow_mut().take()) {
        // SAFETY: the menu thread owns this timer and popup.
        unsafe {
            KillTimer(menu, TIMER);
            DestroyWindow(overlay.window);
        }
    }
}

fn readout(frame: Option<Frame>, multiplier: Option<u32>) -> String {
    let Some(frame) = frame else { return "Waiting for frame stats".into() };
    let mut text = format!("{:.1} FPS   ·   {:.1} ms/frame", frame.fps, frame.ms);
    if let Some(multiplier) = multiplier {
        text.push_str(&format!("   ·   ~{:.1} FPS output", frame.fps * f64::from(multiplier)));
    }
    text
}

pub(super) fn update(menu: HWND, game: HWND) {
    OVERLAY.with(|state| {
        let mut state = state.borrow_mut();
        let Some(overlay) = state.as_mut() else { return };
        // SAFETY: queries use the published game HWND. Movement and text
        // updates target our non-activating popup.
        unsafe {
            let front = GetForegroundWindow();
            let mut rect = RECT::default();
            if game.is_null() || (front != game && front != menu) || IsIconic(game) != 0
                || GetClientRect(game, &mut rect) == 0
            {
                if IsWindowVisible(overlay.window) != 0 {
                    ShowWindow(overlay.window, SW_HIDE);
                }
                return;
            }
            if IsWindow(overlay.window) == 0 {
                overlay.window = create(game);
                if overlay.window.is_null() {
                    return;
                }
                overlay.text.clear();
            } else if GetWindow(overlay.window, GW_OWNER) != game {
                SetWindowLongPtrW(overlay.window, GWLP_HWNDPARENT, game as isize);
            }
            let fg = (crate::streamline::framegen_live() && crate::streamline::framegen_wanted() != 0)
                .then(crate::streamline::shown_per_frame);
            let text = readout(last_frame().map(|(frame, _)| frame), fg);
            if text != overlay.text {
                SetWindowTextW(overlay.window, wide(&text).as_ptr());
                InvalidateRect(overlay.window, std::ptr::null(), 0);
                overlay.text = text;
            }
            let mut origin = POINT { x: (rect.right - WIDTH - INSET).max(0), y: INSET };
            if ClientToScreen(game, &mut origin) != 0 {
                let mut old = RECT::default();
                GetWindowRect(overlay.window, &mut old);
                if old.left != origin.x || old.top != origin.y || IsWindowVisible(overlay.window) == 0 {
                    SetWindowPos(overlay.window, null_mut(), origin.x, origin.y, 0, 0,
                        SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE | SWP_SHOWWINDOW);
                }
            }
        }
    });
}

fn create(game: HWND) -> HWND {
    // SAFETY: the caller is the menu thread, which owns the popup.
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide("victory.modmenu.frame_time");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 && GetClassInfoW(instance, class.as_ptr(), &mut WNDCLASSW::default()) == 0 {
            return null_mut();
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            class.as_ptr(), wide("").as_ptr(), WS_POPUP, 0, 0, WIDTH, HEIGHT,
            game, null_mut(), instance, null_mut(),
        );
        if !hwnd.is_null() && SetLayeredWindowAttributes(hwnd, 0, 225, LWA_ALPHA) == 0 {
            DestroyWindow(hwnd);
            return null_mut();
        }
        hwnd
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: Win32 supplies the window and valid message parameters.
    unsafe {
        match msg {
            WM_NCHITTEST => HTTRANSPARENT as LRESULT,
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                let mut rect = RECT::default();
                GetClientRect(hwnd, &mut rect);
                let brush = GetStockObject(DC_BRUSH);
                SetDCBrushColor(dc, BACKGROUND);
                FillRect(dc, &rect, brush);
                let previous = SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT));
                SetTextColor(dc, TEXT);
                SetBkMode(dc, TRANSPARENT as i32);
                let mut text = [0u16; 96];
                let len = GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32);
                DrawTextW(dc, text.as_ptr(), len, &mut rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                SelectObject(dc, previous);
                EndPaint(hwnd, &paint);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_toggle_creates_and_destroys_the_native_popup() {
        // SAFETY: this test owns all windows and timers on its thread.
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let owner = CreateWindowExW(
                0, wide("STATIC").as_ptr(), wide("").as_ptr(), WS_OVERLAPPEDWINDOW,
                0, 0, 600, 400, null_mut(), null_mut(), instance, null_mut(),
            );
            assert!(!owner.is_null());
            assert!(!enabled());
            toggle(owner, owner).unwrap();
            let window = OVERLAY.with(|state| state.borrow().as_ref().unwrap().window);
            assert_eq!(GetWindow(window, GW_OWNER), owner);
            let style = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
            assert_eq!(style & (WS_EX_NOACTIVATE | WS_EX_TRANSPARENT), WS_EX_NOACTIVATE | WS_EX_TRANSPARENT);
            toggle(owner, owner).unwrap();
            assert!(!enabled());
            assert_eq!(IsWindow(window), 0);
            DestroyWindow(owner);
        }
    }

    #[test]
    fn overlay_reports_render_rate_and_optional_generated_output() {
        let frame = Frame { fps: 24.4, ms: 41.0, ..Frame::default() };
        assert_eq!(readout(Some(frame), None), "24.4 FPS   ·   41.0 ms/frame");
        assert_eq!(readout(Some(frame), Some(2)), "24.4 FPS   ·   41.0 ms/frame   ·   ~48.8 FPS output");
        assert_eq!(readout(None, Some(2)), "Waiting for frame stats");
    }
}
