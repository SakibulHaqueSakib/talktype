//! The overlay window: bottom-centre, always on top, not focusable; override-redirect on X11
//! (plan-app §3.8, plan-ui §4.2). The UI decides when to show and hide (it owns the idle delay and fades).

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

#[cfg(not(target_os = "linux"))]
pub fn init(_app: &AppHandle) {
    // ponytail: WS_EX_NOACTIVATE (Windows) and a non-activating NSPanel (macOS) come with those builds.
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
    w.show().map_err(|e| e.to_string())
}
