//! TalkType desktop app shell. The UI lives in `../ui`; this crate owns the windows, the tray,
//! the JSON data files and the dictation event channel. The real pipeline (core) plugs in later.

mod demo;
#[cfg(any(target_os = "linux", windows))]
mod dictation;
mod events;
mod log;
mod overlay;
mod store;
#[cfg(target_os = "android")]
mod keyboard_android;
#[cfg(desktop)]
mod tray;
#[cfg(mobile)]
#[path = "tray_mobile.rs"]
mod tray;

use events::{DictationEvent, Mode, SessionState, EVENT_NAME};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Mutex;
use store::{HistoryEntry, Paths, Settings, StorageInfo, Word};
use tauri::{AppHandle, Emitter, Manager, State};

#[cfg(any(target_os = "linux", windows))]
static BUNDLED_MODELS: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Command-line flags (screenshots and demos).
/// `--test-feed=<file>` feeds what the command key hears (end-to-end tests).
/// `--demo` plays the scripted tour; `--demo-state=<name>` holds one overlay state;
/// `--page=<route>` opens the companion window on a route; `--hide-main` keeps it hidden.
#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct LaunchArgs {
    demo: bool,
    demo_state: Option<String>,
    page: Option<String>,
    hide_main: bool,
    /// Testing (end-to-end): a file whose `cmd <words>` lines are what the command key hears.
    #[serde(skip)]
    test_feed: Option<String>,
}

impl LaunchArgs {
    fn parse() -> Self {
        let mut a = Self::default();
        for arg in std::env::args().skip(1) {
            match arg.split_once('=') {
                _ if arg == "--demo" => a.demo = true,
                _ if arg == "--hide-main" => a.hide_main = true,
                Some(("--demo-state", v)) => a.demo_state = Some(v.into()),
                Some(("--page", v)) => a.page = Some(v.into()),
                Some(("--test-feed", v)) => a.test_feed = Some(v.into()),
                _ => {}
            }
        }
        a
    }
}

struct Session {
    state: SessionState,
    last_error: Option<DictationEvent>,
}

impl Default for Session {
    fn default() -> Self {
        Self { state: SessionState::Idle, last_error: None }
    }
}

impl Session {
    fn listening(&self) -> bool {
        !matches!(self.state, SessionState::Idle)
    }
}

/// No dictation engine off Linux/Windows yet: the window, tray and overlay run on the placeholders.
#[cfg(not(any(target_os = "linux", windows)))]
mod dictation {
    pub struct Dictation;
    impl Dictation {
        pub fn toggle(&self) {}
        pub fn command_key(&self, _: bool) {}
        pub fn undo(&self) {}
        pub fn quit(&self) {}
        pub fn settings_changed(&self, _: &crate::store::Settings) {}
        pub fn models_changed(&self, _: &crate::store::Settings) {}
        pub fn retry(&self, _: &crate::store::Settings, _: Option<crate::events::ErrorKind>) {}
    }
}

struct Ctx {
    paths: Paths,
    args: LaunchArgs,
    session: Mutex<Session>,
    demo_started: Mutex<bool>,
    /// The real engine; `None` in `--demo` and where there is none.
    dictation: Mutex<Option<dictation::Dictation>>,
}

/// The one way events reach the UI. Also keeps the session flag and the tray in step.
pub fn emit(app: &AppHandle, ev: DictationEvent) {
    match &ev {
        DictationEvent::State { state } => {
            {
                let ctx = app.state::<Ctx>();
                let mut s = ctx.session.lock().unwrap_or_else(|e| e.into_inner());
                s.state = state.clone();
                if matches!(state, SessionState::Listening { .. }) {
                    s.last_error = None;
                }
            }
            tray::on_session(app, state);
        }
        DictationEvent::Error { kind, .. } => {
            if *kind != events::ErrorKind::DeliveryFailed {
                app.state::<Ctx>().session.lock().unwrap_or_else(|e| e.into_inner()).last_error = Some(ev.clone());
            }
            tray::on_error(app, *kind);
        }
        DictationEvent::ErrorCleared => {
            let state = {
                let ctx = app.state::<Ctx>();
                let mut s = ctx.session.lock().unwrap_or_else(|e| e.into_inner());
                s.last_error = None;
                s.state.clone()
            };
            tray::on_session(app, &state);
        }
        _ => {}
    }
    // Testing (end-to-end): every event as a JSON line in this file.
    if let Some(path) = std::env::var_os("TALKTYPE_EVENT_LOG") {
        use std::io::Write as _;
        if let (Ok(line), Ok(mut f)) = (serde_json::to_string(&ev), std::fs::OpenOptions::new().create(true).append(true).open(path)) {
            let _ = writeln!(f, "{line}");
        }
    }
    let _ = app.emit(EVENT_NAME, &ev);
}

pub fn open_main(app: &AppHandle, page: Option<&str>) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        #[cfg(desktop)]
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
    if let Some(p) = page {
        let _ = app.emit_to("main", "navigate", p);
    }
}

pub fn set_mode(app: &AppHandle, mode: &str) {
    let ctx = app.state::<Ctx>();
    let mut s = store::settings_get(&ctx.paths);
    s.mode = mode.into();
    if let Ok(s) = store::settings_set(&ctx.paths, s) {
        if let Some(d) = ctx.dictation.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            d.settings_changed(&s);
        }
        tray::on_mode(app, &s.mode);
        let _ = app.emit("settings-changed", &s);
    }
}

/// Start or stop dictation: the engine's, or in `--demo` a placeholder that only flips the events.
pub fn toggle_dictation(app: &AppHandle) {
    let ctx = app.state::<Ctx>();
    if let Some(d) = ctx.dictation.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        d.toggle();
        return;
    }
    let listening = ctx.session.lock().unwrap_or_else(|e| e.into_inner()).listening();
    if listening {
        emit(app, DictationEvent::State { state: SessionState::Finishing });
        emit(app, DictationEvent::State { state: SessionState::Idle });
    } else {
        let s = store::settings_get(&ctx.paths);
        let translating = s.mode == "translation";
        emit(
            app,
            DictationEvent::State {
                state: SessionState::Listening {
                    mode: if translating { Mode::Translation } else { Mode::Dictation },
                    source_lang: s.source_lang,
                    target_lang: translating.then_some(s.target_lang),
                },
            },
        );
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PlatformInfo {
    os: &'static str,
    /// "x11" | "wayland" | "other"
    session: String,
    desktop: String,
    data_dir: String,
    models_dir: String,
    log_dir: String,
    default_mandarin_script: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DictationSnapshot {
    state: SessionState,
    error: Option<DictationEvent>,
}

pub fn quit(app: &AppHandle) {
    if let Some(d) = app.state::<Ctx>().dictation.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        d.quit();
    }
    app.exit(0);
}

#[cfg(desktop)]
pub fn open_log_folder_for(app: &AppHandle) -> Result<(), String> {
    let dir = app.state::<Ctx>().paths.data.join("logs");
    log::open_folder(&dir)
}

#[tauri::command]
fn launch_args(ctx: State<Ctx>) -> LaunchArgs {
    ctx.args.clone()
}

#[tauri::command]
fn platform_info(ctx: State<Ctx>) -> PlatformInfo {
    let session = match std::env::var("XDG_SESSION_TYPE").unwrap_or_default().as_str() {
        "x11" => "x11",
        "wayland" if std::env::var("GDK_BACKEND").is_ok_and(|b| b.starts_with("x11")) => "x11",
        "wayland" => "wayland",
        _ if std::env::var("WAYLAND_DISPLAY").is_ok() => "wayland",
        _ if std::env::var("DISPLAY").is_ok() => "x11",
        _ => "other",
    };
    #[cfg(any(target_os = "linux", windows))]
    let script = match talktype_desktop::engine::Script::from_locale() {
        talktype_desktop::engine::Script::Hans => "simplified",
        talktype_desktop::engine::Script::Hant => "traditional",
    };
    #[cfg(not(any(target_os = "linux", windows)))]
    let script = "traditional";
    PlatformInfo {
        default_mandarin_script: script,
        os: std::env::consts::OS,
        session: session.into(),
        desktop: std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
        data_dir: ctx.paths.data.to_string_lossy().into_owned(),
        models_dir: ctx.paths.models.to_string_lossy().into_owned(),
        log_dir: ctx.paths.data.join("logs").to_string_lossy().into_owned(),
    }
}

#[tauri::command]
fn dictation_state(ctx: State<Ctx>) -> DictationSnapshot {
    let s = ctx.session.lock().unwrap_or_else(|e| e.into_inner());
    DictationSnapshot { state: s.state.clone(), error: s.last_error.clone() }
}

#[tauri::command]
fn dictation_retry(ctx: State<Ctx>) {
    let last_kind = match &ctx.session.lock().unwrap_or_else(|e| e.into_inner()).last_error {
        Some(DictationEvent::Error { kind, .. }) => Some(*kind),
        _ => None,
    };
    let settings = store::settings_get(&ctx.paths);
    if let Some(d) = ctx.dictation.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        d.retry(&settings, last_kind);
    }
}

#[tauri::command]
fn dictation_clear_error(ctx: State<Ctx>) {
    ctx.session.lock().unwrap_or_else(|e| e.into_inner()).last_error = None;
}

#[tauri::command]
fn open_log_folder(ctx: State<Ctx>) -> Result<(), String> {
    log::open_folder(&ctx.paths.data.join("logs"))
}

#[tauri::command]
fn settings_get(ctx: State<Ctx>) -> Settings {
    store::settings_get(&ctx.paths)
}

#[tauri::command]
fn settings_set(app: AppHandle, ctx: State<Ctx>, settings: Settings) -> Result<Settings, String> {
    let s = store::settings_set(&ctx.paths, settings)?;
    if let Some(d) = ctx.dictation.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        d.settings_changed(&s);
    }
    #[cfg(desktop)]
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.set_zoom(s.ui_zoom);
    }
    tray::on_mode(&app, &s.mode);
    let _ = app.emit("settings-changed", &s);
    Ok(s)
}

#[tauri::command]
fn words_list(ctx: State<Ctx>) -> Vec<Word> {
    store::words_list(&ctx.paths)
}
#[tauri::command]
fn words_save(ctx: State<Ctx>, word: Word) -> Result<Vec<Word>, String> {
    store::words_save(&ctx.paths, word)
}
#[tauri::command]
fn words_delete(ctx: State<Ctx>, id: u64) -> Result<Vec<Word>, String> {
    store::words_delete(&ctx.paths, id)
}
/// Writes `words-export.txt` next to the data files and returns its path.
#[tauri::command]
fn words_export(ctx: State<Ctx>) -> Result<String, String> {
    let path = ctx.paths.data.join("words-export.txt");
    std::fs::write(&path, store::words_to_text(&store::words_list(&ctx.paths))).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}
#[derive(Serialize)]
struct Imported {
    words: Vec<Word>,
    added: usize,
}
#[tauri::command]
fn words_import(ctx: State<Ctx>, text: String) -> Result<Imported, String> {
    let (words, added) = store::words_import(&ctx.paths, &text)?;
    Ok(Imported { words, added })
}

#[tauri::command]
fn history_list(ctx: State<Ctx>) -> Vec<HistoryEntry> {
    let s = store::settings_get(&ctx.paths);
    store::history_list(&ctx.paths, s.history_retention_days)
}
#[tauri::command]
fn history_add(ctx: State<Ctx>, entry: HistoryEntry) -> Result<(), String> {
    if !store::settings_get(&ctx.paths).history_enabled {
        return Ok(());
    }
    store::history_add(&ctx.paths, entry)
}
#[tauri::command]
fn history_delete(ctx: State<Ctx>, id: u64) -> Result<(), String> {
    store::history_delete(&ctx.paths, id)
}
#[tauri::command]
fn history_clear(ctx: State<Ctx>) -> Result<(), String> {
    store::history_clear(&ctx.paths)
}

#[tauri::command]
fn models_list(ctx: State<Ctx>) -> Result<Vec<talktype_models::Pack>, String> {
    let catalogue = talktype_models::embedded().map_err(|error| error.to_string())?;
    #[allow(unused_mut)]
    let mut packs = catalogue.packs(&ctx.paths.models, model_fallback());
    // The phone dictates English and translates it into the other languages: only the English-to-X
    // translation packs can be used there (Bergamot only; OpenCC and the other sources are desktop).
    #[cfg(target_os = "android")]
    packs.retain(|pack| !pack.id.starts_with("mt-") || pack.id.starts_with("mt-en-"));
    Ok(packs)
}

#[tauri::command]
async fn models_download(
    app: AppHandle,
    pack: String,
    progress: tauri::ipc::Channel<DownloadProgress>,
) -> Result<(), String> {
    let paths = app.state::<Ctx>().paths.clone();
    // ponytail: hand Android transfers to DownloadManager for background
    // downloads and Wi-Fi-only scheduling.
    tauri::async_runtime::spawn_blocking(move || {
        let catalogue = talktype_models::embedded().map_err(|error| error.to_string())?;
        let size = catalogue.packs(&paths.models, model_fallback()).into_iter()
            .find(|entry| entry.id == pack).map_or(0, |entry| entry.download_bytes);
        if store::storage_info(&paths).free_bytes.is_some_and(|free| free < size.saturating_mul(2)) {
            return Err("Free up at least twice the pack size before downloading.".to_owned());
        }
        catalogue.download_pack(&paths.models, model_fallback(), &pack, |update| {
            let _ = progress.send(DownloadProgress::from(update));
        }).map_err(|error| error.to_string())?;
        #[cfg(any(target_os = "linux", windows))]
        {
            let ctx = app.state::<Ctx>();
            if let Some(dictation) = ctx.dictation.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                dictation.models_changed(&store::settings_get(&paths));
            }
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        let _ = app;
        Ok(())
    }).await.map_err(|error| error.to_string())?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DownloadProgress {
    completed_bytes: u64,
    total_bytes: u64,
}

impl From<talktype_models::Progress<'_>> for DownloadProgress {
    fn from(update: talktype_models::Progress<'_>) -> Self {
        Self { completed_bytes: update.completed_bytes, total_bytes: update.total_bytes }
    }
}

#[tauri::command]
async fn models_delete(app: AppHandle, pack: String) -> Result<(), String> {
    let ctx = app.state::<Ctx>();
    let paths = ctx.paths.clone();
    #[cfg(any(target_os = "linux", windows))]
    if ctx.dictation.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        if ctx.session.lock().unwrap_or_else(|e| e.into_inner()).listening() {
            return Err("Stop dictation before deleting model packs.".into());
        }
        let settings = store::settings_get(&paths);
        if pack == format!("asr-{}", settings.source_lang) {
            return Err("Switch the dictation language before deleting this pack.".into());
        }
    }
    tauri::async_runtime::spawn_blocking(move || {
        let catalogue = talktype_models::embedded().map_err(|error| error.to_string())?;
        catalogue.delete_pack(&paths.models, &pack).map_err(|error| error.to_string())
    }).await.map_err(|error| error.to_string())?
}
#[tauri::command]
fn storage_info(ctx: State<Ctx>) -> StorageInfo {
    store::storage_info(&ctx.paths)
}

#[tauri::command]
fn dictation_toggle(app: AppHandle) {
    toggle_dictation(&app);
}
/// The overlay's HOLD CMD button (Right Ctrl is read by the engine itself).
#[tauri::command]
fn dictation_command_key(app: AppHandle, ctx: State<Ctx>, down: bool) {
    if let Some(d) = ctx.dictation.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        d.command_key(down);
        return;
    }
    if !ctx.session.lock().unwrap_or_else(|e| e.into_inner()).listening() {
        return;
    }
    if down {
        emit(&app, DictationEvent::State { state: SessionState::Command { text: String::new() } });
    } else {
        emit(&app, DictationEvent::CommandResult { result: events::CommandOutcome::NotACommand { heard: String::new() } });
        let s = store::settings_get(&ctx.paths);
        let translating = s.mode == "translation";
        emit(
            &app,
            DictationEvent::State {
                state: SessionState::Listening {
                    mode: if translating { Mode::Translation } else { Mode::Dictation },
                    source_lang: s.source_lang,
                    target_lang: translating.then_some(s.target_lang),
                },
            },
        );
    }
}

/// The overlay's Undo button after a verified erase.
#[tauri::command]
fn dictation_undo(app: AppHandle, ctx: State<Ctx>, text: String) {
    if let Some(d) = ctx.dictation.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        d.undo();
        return;
    }
    emit(&app, DictationEvent::CommandResult { result: events::CommandOutcome::Undone { text } });
}

/// The overlay UI calls this once it is listening; the demo starts then.
#[tauri::command]
fn overlay_ready(app: AppHandle, ctx: State<Ctx>) {
    let mut started = ctx.demo_started.lock().unwrap_or_else(|e| e.into_inner());
    if !*started && (ctx.args.demo || ctx.args.demo_state.is_some()) {
        *started = true;
        demo::start(app.clone(), ctx.args.demo, ctx.args.demo_state.clone());
    }
}
/// `variant`: "compact" | "dual" | "mini" to show, null to hide.
#[tauri::command]
fn overlay_set(app: AppHandle, variant: Option<String>) -> Result<(), String> {
    overlay::set(&app, variant.as_deref())
}
#[tauri::command]
fn open_main_window(app: AppHandle, page: Option<String>) {
    open_main(&app, page.as_deref());
}
/// Android setup (TalkType keyboard on/selected, microphone). Other platforms have nothing to ask.
#[tauri::command]
fn keyboard(app: AppHandle, method: String, args: Option<serde_json::Value>) -> Result<serde_json::Value, String> {
    #[cfg(target_os = "android")]
    return keyboard_android::call(&app, &method, args.unwrap_or_default());
    #[cfg(not(target_os = "android"))]
    {
        let _ = (app, method, args);
        Err("keyboard setup is Android-only".into())
    }
}
#[tauri::command]
fn quit_app(app: AppHandle) {
    quit(&app);
}

fn data_paths(app: &tauri::App) -> Paths {
    let data: PathBuf = std::env::var_os("TALKTYPE_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| app.path().app_data_dir().ok())
        .unwrap_or_else(|| PathBuf::from("talktype-data"));
    #[cfg(target_os = "android")]
    let models = app.path().app_data_dir()
        .expect("Android application data directory")
        .join("files")
        .join("models");
    #[cfg(not(target_os = "android"))]
    let models = std::env::var_os("TALKTYPE_MODELS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| data.join("models"));
    let _ = std::fs::create_dir_all(&data);
    Paths { data, models }
}

fn model_fallback() -> Option<&'static std::path::Path> {
    #[cfg(any(target_os = "linux", windows))]
    if std::env::var_os("TALKTYPE_MODELS_DIR").is_none() {
        if let Some(dir) = BUNDLED_MODELS.get() {
            return Some(dir);
        }
        if tauri::utils::platform::bundle_type().is_none() {
            return Some(std::path::Path::new(talktype_desktop::MODELS));
        }
    }
    None
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    log::set_dir(log::default_log_dir());
    log::install_panic_hook();
    let args = LaunchArgs::parse();
    let builder = tauri::Builder::default();
    #[cfg(target_os = "android")]
    let builder = builder.plugin(keyboard_android::plugin());
    let run_res = builder
        .manage(tray::TrayState(Mutex::new(None)))
        .invoke_handler(tauri::generate_handler![
            launch_args,
            platform_info,
            settings_get,
            settings_set,
            words_list,
            words_save,
            words_delete,
            words_export,
            words_import,
            history_list,
            history_add,
            history_delete,
            history_clear,
            models_list,
            models_download,
            models_delete,
            storage_info,
            dictation_state,
            dictation_retry,
            dictation_clear_error,
            dictation_toggle,
            dictation_command_key,
            dictation_undo,
            overlay_ready,
            overlay_set,
            open_main_window,
            open_log_folder,
            keyboard,
            quit_app,
        ])
        .setup(move |app| {
            #[cfg(any(target_os = "linux", windows))]
            if let Ok(dir) = app.path().resource_dir() {
                let models = dir.join("bundled-models");
                if models.is_dir() {
                    let _ = BUNDLED_MODELS.set(models);
                }
            }
            let paths = data_paths(app);
            log::set_dir(paths.data.join("logs"));
            log::line(&format!(
                "talktype {} starting on {} (data={}, models={}, bundled={})",
                app.package_info().version,
                std::env::consts::OS,
                paths.data.display(),
                paths.models.display(),
                model_fallback().map_or_else(|| "none".into(), |p| p.display().to_string()),
            ));
            let settings = store::settings_get(&paths);
            let hide_main = args.hide_main;
            let test_feed = args.test_feed.clone();
            let engine_wanted = !args.demo && args.demo_state.is_none();
            let engine_paths = paths.clone();
            app.manage(Ctx {
                paths,
                args,
                session: Mutex::new(Session::default()),
                demo_started: Mutex::new(false),
                dictation: Mutex::new(None),
            });
            let handle = app.handle().clone();
            overlay::init(&handle);
            let tray_ok = tray::init(&handle, &settings.mode);
            log::line(&format!("talktype: tray_ok={tray_ok} engine_wanted={engine_wanted}"));
            // After `manage`, `overlay::init`, and `tray::init`: the engine's thread emits events at once.
            #[cfg(any(target_os = "linux", windows))]
            if engine_wanted {
                *app.state::<Ctx>().dictation.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(dictation::start(&handle, &engine_paths, &settings, test_feed));
            }
            #[cfg(not(any(target_os = "linux", windows)))]
            let _ = (engine_wanted, engine_paths, test_feed);
            if let Some(main) = app.get_webview_window("main") {
                #[cfg(desktop)]
                let _ = main.set_zoom(settings.ui_zoom);
                if hide_main {
                    let _ = main.hide();
                } else if tray_ok {
                    // Closing the window keeps TalkType in the tray; Quit in the tray menu exits.
                    let w = main.clone();
                    main.on_window_event(move |e| {
                        if let tauri::WindowEvent::CloseRequested { api, .. } = e {
                            api.prevent_close();
                            let _ = w.hide();
                        }
                    });
                }
            }
            Ok(())
        })
        .run(tauri::generate_context!());
    if let Err(e) = run_res {
        log::line(&format!("talktype: fatal error while running app: {e}"));
        panic!("error while running TalkType: {e}");
    }
}
