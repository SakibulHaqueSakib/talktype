//! System tray: start/stop, mode, open window, quit (plan-ui §4.2). Icon states: outline = idle,
//! solid vermilion = dictating, solid cobalt = command, amber dot = needs attention.

use crate::events::{ErrorKind, SessionState};
use std::sync::Mutex;
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{AppHandle, Manager, Wry};

#[derive(Clone)]
pub struct Tray {
    icon: TrayIcon,
    toggle: MenuItem<Wry>,
    dictation: CheckMenuItem<Wry>,
    translation: CheckMenuItem<Wry>,
}

/// Held in app state; `None` when the platform has no tray host.
pub struct TrayState(pub Mutex<Option<Tray>>);

fn img(kind: &str) -> Option<Image<'static>> {
    let bytes: &[u8] = match kind {
        "listening" => include_bytes!("../icons/tray-listening.png"),
        "command" => include_bytes!("../icons/tray-command.png"),
        "warning" => include_bytes!("../icons/tray-warning.png"),
        _ => include_bytes!("../icons/tray-idle.png"),
    };
    Image::from_bytes(bytes).ok()
}

fn build(app: &AppHandle, mode: &str) -> tauri::Result<Tray> {
    let toggle = MenuItem::with_id(app, "toggle", "Start dictation", true, None::<&str>)?;
    let dictation = CheckMenuItem::with_id(app, "mode-dictation", "Speech to Text", true, mode != "translation", None::<&str>)?;
    let translation = CheckMenuItem::with_id(app, "mode-translation", "Speak & Translate", true, mode == "translation", None::<&str>)?;
    let modes = Submenu::with_items(app, "Mode", true, &[&dictation, &translation])?;
    let open = MenuItem::with_id(app, "open", "Open TalkType", true, None::<&str>)?;
    let logs = MenuItem::with_id(app, "logs", "Open log folder", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit TalkType", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&toggle, &modes, &open, &logs, &sep, &quit])?;
    let mut b = TrayIconBuilder::with_id("talktype").tooltip("TalkType").menu(&menu).show_menu_on_left_click(true);
    if let Some(i) = img("idle") {
        b = b.icon(i);
    }
    let icon = b
        .on_menu_event(|app, ev| match ev.id().as_ref() {
            "toggle" => crate::toggle_dictation(app),
            "mode-dictation" => crate::set_mode(app, "dictation"),
            "mode-translation" => crate::set_mode(app, "translation"),
            "open" => crate::open_main(app, None),
            "logs" => {
                if let Err(e) = crate::open_log_folder_for(app) {
                    crate::log::line(&format!("tray: {e}"));
                }
            }
            "quit" => crate::quit(app),
            _ => {}
        })
        .build(app)?;
    Ok(Tray { icon, toggle, dictation, translation })
}

/// Build the tray, or return false if the platform can't (no indicator library, no host).
pub fn init(app: &AppHandle, mode: &str) -> bool {
    // The Linux indicator library is loaded at runtime and panics when it is missing.
    let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| build(app, mode)));
    match built {
        Ok(Ok(t)) => {
            *app.state::<TrayState>().0.lock().unwrap_or_else(|e| e.into_inner()) = Some(t);
            true
        }
        Ok(Err(e)) => {
            crate::log::line(&format!("tray unavailable: {e}"));
            false
        }
        Err(_) => {
            crate::log::line("tray unavailable: indicator library missing");
            false
        }
    }
}

/// Follow the session: icon, tooltip and the Start/Stop label.
pub fn on_session(app: &AppHandle, state: &SessionState) {
    let (icon, label, tip) = match state {
        SessionState::Idle => ("idle", "Start dictation", "TalkType — ready"),
        SessionState::Loading { .. } => ("warning", "Stop dictation", "TalkType — loading a model"),
        SessionState::Listening { .. } => ("listening", "Stop dictation", "TalkType — dictating"),
        SessionState::Command { .. } => ("command", "Stop dictation", "TalkType — command"),
        SessionState::Finishing => ("listening", "Stop dictation", "TalkType — finishing"),
    };
    set(app, icon, Some(label), tip);
}

pub fn on_error(app: &AppHandle, _kind: ErrorKind) {
    set(app, "warning", None, "TalkType — needs attention");
}

fn set(app: &AppHandle, icon: &str, label: Option<&str>, tip: &str) {
    // Clone handles out before calling Tauri tray APIs, which dispatch synchronously to the main
    // thread and would deadlock if the main thread concurrently locked `TrayState`.
    let tray = app.state::<TrayState>().0.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(t) = tray {
        if let Some(i) = img(icon) {
            let _ = t.icon.set_icon(Some(i));
        }
        let _ = t.icon.set_tooltip(Some(tip));
        if let Some(l) = label {
            let _ = t.toggle.set_text(l);
        }
    }
}

pub fn on_mode(app: &AppHandle, mode: &str) {
    let tray = app.state::<TrayState>().0.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(t) = tray {
        let _ = t.dictation.set_checked(mode != "translation");
        let _ = t.translation.set_checked(mode == "translation");
    }
}
