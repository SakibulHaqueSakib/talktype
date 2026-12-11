//! Android/iOS have no system tray: same API as `tray.rs`, every call does nothing.

use crate::events::{ErrorKind, SessionState};
use std::sync::Mutex;
use tauri::AppHandle;

pub struct TrayState(#[allow(dead_code)] pub Mutex<Option<()>>);

pub fn init(_app: &AppHandle, _mode: &str) -> bool {
    false
}
pub fn on_session(_app: &AppHandle, _state: &SessionState) {}
pub fn on_error(_app: &AppHandle, _kind: ErrorKind) {}
pub fn on_mode(_app: &AppHandle, _mode: &str) {}
