//! Android-only: asks the `KeyboardPlugin` (Kotlin, in the app module) about the TalkType keyboard and the microphone.

use serde_json::Value;
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::{AppHandle, Manager, Wry};

struct Kb(PluginHandle<Wry>);

pub fn plugin() -> TauriPlugin<Wry> {
    Builder::new("keyboard")
        .setup(|app, api| {
            app.manage(Kb(api.register_android_plugin("org.talktype.app", "KeyboardPlugin")?));
            Ok(())
        })
        .build()
}

/// `method`: state | openKeyboardSettings | showKeyboardPicker | askMic | openAppSettings | setSystemBars {light}
pub fn call(app: &AppHandle, method: &str, args: Value) -> Result<Value, String> {
    app.state::<Kb>().0.run_mobile_plugin(method, args).map_err(|e| e.to_string())
}
