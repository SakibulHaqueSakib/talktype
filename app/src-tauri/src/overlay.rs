//! The overlay window: bottom-centre, always on top, not focusable; override-redirect on X11
//! and `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` on Windows (plan-app §3.8, plan-ui §4.2).
//! The UI decides when to show and hide (it owns the idle delay and fades).

use tauri::{AppHandle, LogicalSize, Manager, PhysicalPosition, PhysicalSize};

/// The pill's distance above the bottom of the monitor (`space.12`).
const BOTTOM_OFFSET: f64 = 48.0;
/// Transparent margin around the pill so the floating shadow isn't cut off.
pub const MARGIN: f64 = 16.0;

/// Logical window size (pill + margin) for a variant.
fn size(variant: &str) -> (f64, f64) {
    match variant {
        "dual" => (540.0 + 2.0 * MARGIN, 76.0 + 2.0 * MARGIN),
        "mini" => (44.0 + 2.0 * MARGIN, 44.0 + 2.0 * MARGIN),
        _ => (460.0 + 2.0 * MARGIN, 44.0 + 2.0 * MARGIN),
    }
}

/// Make the window an X11 override-redirect, non-focusable window. Must run on the main thread,
/// before the window is first shown. No-op on Wayland (the IM popup replaces the overlay there).
#[cfg(target_os = "linux")]
pub fn init(app: &AppHandle) {
    use gtk::glib::object::ObjectExt;
    use gtk::prelude::*;
    let Some(w) = app.get_webview_window("overlay") else { return };
    let Ok(gw) = w.gtk_window() else { return };
    let x11 = gdk::Display::default().is_some_and(|d| d.type_().name().contains("X11"));
    gw.set_accept_focus(false);
    gw.set_focus_on_map(false);
    gw.set_skip_taskbar_hint(true);
    gw.set_skip_pager_hint(true);
    gw.set_keep_above(true);
    if x11 {
        gw.realize();
        if let Some(win) = gw.window() {
            win.set_override_redirect(true);
        }
    }
}

/// Disambiguate a `0` return from `GetWindowLongPtrW`/`SetWindowLongPtrW` using the
/// `GetLastError()` code captured after clearing `SetLastError(ERROR_SUCCESS)`.
#[cfg(any(windows, test))]
fn check_window_long_ptr(ret: isize, last_error: u32) -> Result<isize, u32> {
    if ret == 0 && last_error != 0 {
        Err(last_error)
    } else {
        Ok(ret)
    }
}

#[cfg(windows)]
pub fn init(app: &AppHandle) {
    use windows::Win32::Foundation::{ERROR_SUCCESS, GetLastError, HWND, SetLastError};
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SetWindowLongPtrW, SetWindowPos, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW,
    };

    let Some(w) = app.get_webview_window("overlay") else {
        crate::log::line("overlay: overlay window missing during init");
        return;
    };
    let raw = match w.hwnd() {
        Ok(raw) => raw,
        Err(e) => {
            crate::log::line(&format!("overlay: hwnd unavailable during init: {e}"));
            return;
        }
    };
    let hwnd = HWND(raw.0);
    if hwnd.0.is_null() {
        crate::log::line("overlay: null HWND during init");
        return;
    }
    // SAFETY: `hwnd` is a non-null top-level overlay window owned by this process.
    unsafe {
        SetLastError(ERROR_SUCCESS);
        let raw_ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let get_err = if raw_ex == 0 { GetLastError().0 } else { 0 };
        let ex = match check_window_long_ptr(raw_ex, get_err) {
            Ok(ex) => ex,
            Err(code) => {
                crate::log::line(&format!("overlay: GetWindowLongPtrW in init failed (Win32 error {code})"));
                return;
            }
        };
        let next = (ex | WS_EX_NOACTIVATE.0 as isize | WS_EX_TOOLWINDOW.0 as isize)
            & !(WS_EX_APPWINDOW.0 as isize);
        SetLastError(ERROR_SUCCESS);
        let prev = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        let set_err = if prev == 0 { GetLastError().0 } else { 0 };
        if let Err(code) = check_window_long_ptr(prev, set_err) {
            crate::log::line(&format!("overlay: SetWindowLongPtrW in init failed (Win32 error {code})"));
            return;
        }
        if let Err(e) = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        ) {
            crate::log::line(&format!("overlay: SetWindowPos in init failed: {e}"));
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn init(_app: &AppHandle) {
    // ponytail: non-activating NSPanel (macOS) comes with that build.
}

/// Show the overlay in `variant` ("compact" | "dual" | "mini"), or hide it with `None`.
pub fn set(app: &AppHandle, variant: Option<&str>) -> Result<(), String> {
    let w = app.get_webview_window("overlay").ok_or("no overlay window")?;
    let Some(variant) = variant else {
        return w.hide().map_err(|e| e.to_string());
    };
    let (lw, lh) = size(variant);
    w.set_size(LogicalSize::new(lw, lh)).map_err(|e| e.to_string())?;
    // The monitor under the pointer, else the primary one.
    let monitors = app.available_monitors().unwrap_or_default();
    let cursor = app.cursor_position().ok();
    let mon = cursor
        .and_then(|c| {
            monitors.iter().find(|m| {
                let (p, s) = (m.position(), m.size());
                c.x >= p.x as f64 && c.x < (p.x + s.width as i32) as f64 && c.y >= p.y as f64 && c.y < (p.y + s.height as i32) as f64
            })
        })
        .cloned()
        .or_else(|| app.primary_monitor().ok().flatten())
        .or_else(|| monitors.first().cloned())
        .ok_or("no monitor")?;
    let k = mon.scale_factor();
    let win: PhysicalSize<u32> = LogicalSize::new(lw, lh).to_physical(k);
    let x = mon.position().x + (mon.size().width as i32 - win.width as i32) / 2;
    let y = mon.position().y + mon.size().height as i32 - win.height as i32 - ((BOTTOM_OFFSET - MARGIN) * k) as i32;
    w.set_position(PhysicalPosition::new(x, y)).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            HWND_TOPMOST, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
            SWP_SHOWWINDOW, SetWindowPos, ShowWindow,
        };
        let hwnd = HWND(w.hwnd().map_err(|e| e.to_string())?.0);
        if hwnd.0.is_null() {
            return Err("overlay window handle is null".into());
        }
        // SAFETY: `hwnd` is our non-null overlay window; SW_SHOWNOACTIVATE + SWP_NOACTIVATE
        // displays it topmost without stealing foreground focus.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            if let Err(e) = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            ) {
                crate::log::line(&format!("overlay: SetWindowPos in set failed: {e}"));
                return Err(format!("overlay positioning failed: {e}"));
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    w.show().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_long_ptr_disambiguates_zero_returns_with_last_error() {
        assert_eq!(check_window_long_ptr(0, 0), Ok(0));
        assert_eq!(check_window_long_ptr(0, 1400), Err(1400));
        assert_eq!(check_window_long_ptr(0x0800_0000, 0), Ok(0x0800_0000));
        assert_eq!(check_window_long_ptr(0x0800_0000, 1400), Ok(0x0800_0000));
    }
}
