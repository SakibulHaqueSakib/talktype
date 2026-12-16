//! Real dictation on Linux/X11: the `talktype-desktop` service on its own thread. It owns the
//! microphone, the Ctrl+Shift+Space and Right Ctrl keys, typing and erasing; this file turns
//! settings into engine options and engine status into `DictationEvent`s and history entries.

use crate::events::{CommandOutcome as C, DictationEvent as E, ErrorKind, Mode, SessionState as S};
use crate::store::{self, HistoryEntry, Paths, Settings};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use talktype_desktop::engine::{
    Fault, Lang, Listener, ModelLoadError, Options, Script, State, Status, Target,
};
use talktype_desktop::{
    serve, CommandButton, Control, Feed, HotkeyError, Setup, ERROR_HOTKEY_ALREADY_REGISTERED,
};
use tauri::AppHandle;

/// What kind of operation last failed, so Retry repeats that exact operation and
/// only clears the error once that operation succeeds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FailedOp {
    Startup,
    Configure,
    Activation,
}

/// What the running service was last told to load; a settings change that leaves this alone
/// (theme, zoom…) does not reload anything.
type Key = (Lang, Script, Option<String>, bool, u32, bool);

pub struct Dictation {
    tx: mpsc::Sender<Control>,
    quit: Arc<AtomicBool>,
    applied: Mutex<Key>,
    button: CommandButton,
    view: Arc<Mutex<View>>,
    failed_op: Arc<Mutex<Option<FailedOp>>>,
}

/// What the overlay should say the session is (languages and mode of the loaded models).
#[derive(Clone, Default)]
struct View {
    translating: bool,
    src: String,
    dst: String,
}

/// The settings as engine options. `Err` is a target the engine can't parse.
fn options(s: &Settings) -> (Options, Key, View) {
    let lang = Lang::parse(&s.source_lang).unwrap_or(Lang::En);
    let script = match s.mandarin_script.as_str() {
        "simplified" => Script::Hans,
        "traditional" => Script::Hant,
        _ => Script::from_locale(),
    };
    // ponytail: custom words are not passed to the recogniser: the engine decodes greedy, and sherpa
    // hotwords need modified_beam_search plus a hotwords file (transducers only). Wire it with the words page.
    // ponytail: Cantonese is always Traditional (HK) in the engine; `cantoneseScript` is not used.
    let translating = s.mode == "translation";
    let target = translating.then(|| match s.target_lang.as_str() {
        "zh" if script == Script::Hans => "zh".to_owned(),
        "zh" => "zh-Hant".to_owned(),
        other => other.to_owned(),
    });
    let mut o = Options::new(lang, script);
    o.dev_models = crate::model_fallback();
    o.translate_to = target.as_deref().and_then(|t| t.parse::<Target>().ok());
    // The tray and the picker can pick a pair the engine refuses (Cantonese): let it say so.
    o.allow_unvalidated = false;
    // Spanish punctuates itself in the recognizer and ignores this.
    o.plain = !s.auto_punctuation;
    o.pause_s = s.pause_ms as f32 / 1000.0;
    o.type_at_pause_only = s.type_at_pause_only;
    o.wake = false;
    let key = (lang, script, target, o.plain, s.pause_ms, o.type_at_pause_only);
    let view = View { translating, src: s.source_lang.clone(), dst: s.target_lang.clone() };
    (o, key, view)
}

fn classify_startup_error(err: &(dyn std::error::Error + 'static)) -> (Fault, String) {
    if let Some(model_err) = err.downcast_ref::<ModelLoadError>() {
        return match model_err {
            ModelLoadError::Missing { .. } => (
                Fault::ModelMissing,
                "Required language models are missing. Open Models to download them.".into(),
            ),
            ModelLoadError::AccessDenied { path, .. } => (
                Fault::Other,
                format!("Cannot access model files at {}: permission denied.", path.display()),
            ),
            ModelLoadError::Io { .. } => {
                (Fault::Other, format!("Cannot read model files: {model_err}"))
            }
        };
    }
    if let Some(hk) = err.downcast_ref::<HotkeyError>() {
        let message = match hk.win32_code {
            Some(ERROR_HOTKEY_ALREADY_REGISTERED) => {
                let hresult = 0x8007_0000u32 | ERROR_HOTKEY_ALREADY_REGISTERED;
                if hk.hotkey == "Ctrl+Shift+Space" {
                    format!(
                        "Couldn't register Ctrl+Shift+Space — another app or keyboard switcher may already use it (Win32 error {ERROR_HOTKEY_ALREADY_REGISTERED} / 0x{hresult:08X})."
                    )
                } else {
                    format!(
                        "Couldn't register {} — another app may already use it (Win32 error {ERROR_HOTKEY_ALREADY_REGISTERED} / 0x{hresult:08X}).",
                        hk.hotkey
                    )
                }
            }
            Some(code) => {
                let hresult = 0x8007_0000u32 | (code & 0xFFFF);
                format!(
                    "Couldn't register {} (Win32 error {code} / 0x{hresult:08X}).",
                    hk.hotkey
                )
            }
            None => format!("Couldn't register {}: {}", hk.hotkey, hk.detail),
        };
        return (Fault::Other, message);
    }
    let raw = err.to_string();
    let lower = raw.to_ascii_lowercase();
    if lower.contains("cannot open the microphone") || lower.contains("no default input device") {
        return (Fault::Mic, format!("Microphone unavailable: {raw}"));
    }
    (Fault::Other, format!("Dictation is not available: {raw}"))
}

fn coalesce_recovery_controls(
    options: &mut Options,
    pending_start: &mut Option<std::time::Instant>,
    queued: impl IntoIterator<Item = Control>,
) {
    for asked in queued {
        match asked {
            Control::Configure(next) => *options = next,
            Control::Toggle(at) | Control::Start(at) => {
                pending_start.get_or_insert(at);
            }
            Control::Stop(_) => *pending_start = None,
            Control::Undo => {}
        }
    }
}

fn retry_uses_activation(failed: Option<FailedOp>, last_error: Option<ErrorKind>) -> bool {
    last_error == Some(ErrorKind::MicPermission) || failed == Some(FailedOp::Activation)
}

fn should_clear_on_ready(failed: Option<FailedOp>) -> bool {
    matches!(failed, Some(FailedOp::Startup | FailedOp::Configure))
}

fn translation_failure_log_line(_error: &str) -> &'static str {
    "talktype: event=translation_failed"
}

fn delivery_failure_log_line() -> &'static str {
    "talktype: event=delivery_failed"
}

/// Start the service. Models load on its thread: the overlay shows "Loading…" meanwhile.
pub fn start(app: &AppHandle, paths: &Paths, s: &Settings, feed: Option<String>) -> Dictation {
    let (o, key, view) = options(s);
    let (tx, rx) = mpsc::channel();
    let quit = Arc::new(AtomicBool::new(false));
    let view = Arc::new(Mutex::new(view));
    let failed_op = Arc::new(Mutex::new(None));
    let mapper = Mapper {
        app: app.clone(),
        paths: paths.clone(),
        view: view.clone(),
        failed_op: failed_op.clone(),
        inner: Mutex::default(),
    };
    let listener: Listener = Arc::new(move |status| mapper.handle(status));
    let (models, flag) = (paths.models.clone(), quit.clone());
    let button = CommandButton::default();
    let service_button = button.clone();
    let err_app = app.clone();
    let thread_failed = failed_op.clone();
    let ready_app = app.clone();
    let ready_failed = failed_op.clone();
    let on_ready: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let mut op = ready_failed.lock().unwrap_or_else(|e| e.into_inner());
        if should_clear_on_ready(*op) {
            *op = None;
            drop(op);
            crate::emit(&ready_app, E::ErrorCleared);
        }
    });
    let spawned = std::thread::Builder::new().name("dictation".into()).spawn(move || {
        let mut options = o;
        let mut pending_start = None;
        while !flag.load(Ordering::Relaxed) {
            let feed = feed.as_ref().and_then(|path| {
                Feed::open(path.into()).map_err(|e| crate::log::line(&format!("talktype: --test-feed: {e}"))).ok()
            });
            let setup = Setup {
                options,
                models: &models,
                asr_dir: None,
                feed,
                language_hotkey: false,
                command_button: Some(service_button.clone()),
                start_on_ready: pending_start.take(),
                on_ready: Some(on_ready.clone()),
            };
            match serve(setup, Some(&rx), &flag, &listener) {
                Ok(()) => return,
                Err(e) => {
                    crate::log::line(&format!("talktype: startup failed: {e}"));
                    let (fault, message) = classify_startup_error(e.as_ref());
                    *thread_failed.lock().unwrap_or_else(|err| err.into_inner()) =
                        Some(FailedOp::Startup);
                    listener(Status::State(State::Idle));
                    listener(Status::Error { fault, message });
                }
            }
            // A fresh install, missing model, UIA failure, or hotkey conflict can be resolved
            // while running. Retry on config change or user Start/Toggle (carrying one Start).
            loop {
                match rx.recv_timeout(std::time::Duration::from_millis(250)) {
                    Ok(Control::Configure(next)) => {
                        options = next;
                        coalesce_recovery_controls(&mut options, &mut pending_start, rx.try_iter());
                        crate::log::line("talktype: retrying dictation after configuration change");
                        break;
                    }
                    Ok(Control::Toggle(at) | Control::Start(at)) => {
                        pending_start = Some(at);
                        coalesce_recovery_controls(&mut options, &mut pending_start, rx.try_iter());
                        crate::log::line("talktype: retrying dictation after user request");
                        break;
                    }
                    Ok(Control::Stop(_)) => {
                        pending_start = None;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    _ if flag.load(Ordering::Relaxed) => return,
                    _ => {}
                }
            }
        }
    });
    if let Err(e) = spawned {
        let msg = format!("Couldn't start the dictation service: {e}");
        crate::log::line(&format!("talktype: cannot start the dictation thread: {e}"));
        crate::emit(&err_app, E::Error { kind: ErrorKind::Other, message: msg, saved_text: None });
    }
    Dictation { tx, quit, applied: Mutex::new(key), button, view, failed_op }
}

impl Dictation {
    pub fn toggle(&self) {
        let _ = self.tx.send(Control::Toggle(std::time::Instant::now()));
    }
    pub fn command_key(&self, down: bool) {
        self.button.set(down);
    }
    pub fn undo(&self) {
        let _ = self.tx.send(Control::Undo);
    }
    pub fn quit(&self) {
        self.quit.store(true, Ordering::Relaxed);
    }
    /// Language, mode, script, pause or punctuation changed: reload the models for it.
    pub fn settings_changed(&self, s: &Settings) {
        self.configure(s, false);
    }

    pub fn models_changed(&self, s: &Settings) {
        self.configure(s, true);
    }

    pub fn retry(&self, s: &Settings, last_error: Option<ErrorKind>) {
        let failed = *self.failed_op.lock().unwrap_or_else(|e| e.into_inner());
        if retry_uses_activation(failed, last_error) {
            let _ = self.tx.send(Control::Start(std::time::Instant::now()));
        } else {
            self.configure(s, true);
        }
    }

    fn configure(&self, s: &Settings, reload: bool) {
        let (o, key, view) = options(s);
        let mut applied = self.applied.lock().unwrap_or_else(|e| e.into_inner());
        if reload || *applied != key {
            *applied = key;
            *self.view.lock().unwrap_or_else(|e| e.into_inner()) = view;
            let _ = self.tx.send(Control::Configure(o));
        }
    }
}

/// One dictation, as history will have it.
struct Entry {
    started_at: u64,
    typed: String,
    original: String,
    undelivered: Vec<String>,
}

#[derive(Default)]
struct Inner {
    entry: Option<Entry>,
    /// Translation: the segment being translated, and what its translation was.
    source: String,
}

struct Mapper {
    app: AppHandle,
    paths: Paths,
    view: Arc<Mutex<View>>,
    failed_op: Arc<Mutex<Option<FailedOp>>>,
    inner: Mutex<Inner>,
}

impl Mapper {
    fn emit(&self, e: E) {
        crate::emit(&self.app, e);
    }

    fn error(&self, kind: ErrorKind, message: impl Into<String>, saved_text: Option<String>) {
        self.emit(E::Error { kind, message: message.into(), saved_text });
    }

    fn handle(&self, status: Status) {
        let view = self.view.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let lang = view.src.clone();
        match status {
            Status::State(State::Loading(name)) => {
                crate::log::line(&format!("talktype: loading {name} model"));
                self.emit(E::State { state: S::Loading { message: format!("Loading {name} model…") } });
            }
            Status::State(State::Idle) => {
                if let Some(entry) = inner.entry.take() {
                    self.finish(&view, entry);
                }
                self.emit(E::State { state: S::Idle });
            }
            Status::State(State::Listening) => {
                *self.failed_op.lock().unwrap_or_else(|e| e.into_inner()) = None;
                inner.entry.get_or_insert_with(|| Entry {
                    started_at: store::now_ms(),
                    typed: String::new(),
                    original: String::new(),
                    undelivered: Vec::new(),
                });
                self.emit(E::State {
                    state: S::Listening {
                        mode: if view.translating { Mode::Translation } else { Mode::Dictation },
                        source_lang: view.src,
                        target_lang: view.translating.then_some(view.dst),
                    },
                });
            }
            Status::State(State::Command) => self.emit(E::State { state: S::Command { text: String::new() } }),
            Status::State(State::Finishing) => self.emit(E::State { state: S::Finishing }),
            Status::Level(level) => self.emit(E::Level { level }),
            Status::Tentative(text) if view.translating && text.trim().is_empty() => {}
            Status::Tentative(text) if view.translating => {
                // What is typed is the translation: the words heard are the original.
                self.emit(E::TranslationPreview {
                    source: text.trim().to_owned(),
                    source_lang: view.src,
                    draft: String::new(),
                    target_lang: view.dst,
                    is_final: false,
                });
            }
            Status::Tentative(text) => self.emit(E::Tentative { text, lang }),
            Status::Commit(text) => {
                if let Some(entry) = &mut inner.entry {
                    entry.typed.push_str(&text);
                    if !view.translating {
                        entry.original.push_str(&text);
                    }
                }
                if view.translating {
                    self.emit(E::TranslationPreview {
                        source: inner.source.clone(),
                        source_lang: view.src,
                        draft: text.trim().to_owned(),
                        target_lang: view.dst,
                        is_final: true,
                    });
                } else {
                    self.emit(E::Commit { text, lang });
                }
            }
            Status::Original { source, .. } => {
                if let Some(entry) = &mut inner.entry {
                    if !entry.original.is_empty() {
                        entry.original.push(' ');
                    }
                    entry.original.push_str(&source);
                }
                inner.source = source.clone();
                self.emit(E::TranslationPreview {
                    source,
                    source_lang: view.src,
                    draft: String::new(),
                    target_lang: view.dst,
                    is_final: false,
                });
            }
            Status::TranslationFailed { error, source } => {
                crate::log::line(translation_failure_log_line(&error));
                self.error(ErrorKind::DeliveryFailed, "Couldn't translate that. The original is saved.", Some(source));
            }
            Status::Heard(text) => self.emit(E::State { state: S::Command { text } }),
            Status::NotACommand(heard) => self.emit(E::CommandResult { result: C::NotACommand { heard } }),
            Status::Erased(text) => self.emit(E::CommandResult { result: C::Erased { text } }),
            Status::PutBack(text) => self.emit(E::CommandResult { result: C::Undone { text } }),
            Status::LineBreak => self.emit(E::CommandResult { result: C::Executed { name: "New line".into() } }),
            Status::Stopped => self.emit(E::CommandResult { result: C::Executed { name: "Stop listening".into() } }),
            Status::Refused(reason) | Status::CommandCancelled(reason) => {
                crate::log::line(&format!("talktype: {reason}"));
                self.emit(E::CommandResult { result: C::Refused { reason } });
            }
            Status::NotTyped(text) => {
                if let Some(entry) = &mut inner.entry {
                    entry.undelivered.push(text.clone());
                }
                self.error(ErrorKind::DeliveryFailed, "Couldn't type that. It is saved so you can copy it.", Some(text));
            }
            Status::Error { fault, message } => {
                if fault == Fault::Delivery {
                    // Followed by `NotTyped` with the text; log fixed event code only.
                    crate::log::line(delivery_failure_log_line());
                    return;
                }
                crate::log::line(&format!("talktype: error ({fault:?}): {message}"));
                {
                    let mut op = self.failed_op.lock().unwrap_or_else(|e| e.into_inner());
                    match fault {
                        Fault::Mic => *op = Some(FailedOp::Activation),
                        Fault::ModelMissing if *op != Some(FailedOp::Startup) => {
                            *op = Some(FailedOp::Configure);
                        }
                        Fault::Other if *op != Some(FailedOp::Startup) => {
                            *op = if message.starts_with("cannot switch to ") {
                                Some(FailedOp::Configure)
                            } else {
                                Some(FailedOp::Activation)
                            };
                        }
                        _ => {}
                    }
                }
                let kind = match fault {
                    Fault::Delivery => return,
                    Fault::Mic => ErrorKind::MicPermission,
                    Fault::ModelMissing => ErrorKind::ModelMissing,
                    Fault::Other => ErrorKind::Other,
                };
                self.error(kind, message, None);
            }
            Status::ConfirmPending(text) => {
                self.emit(E::CommandResult { result: C::Confirm { text } });
            }
            Status::Note(text) => crate::log::line(&format!("talktype: {text}")),
        }
    }

    /// The dictation is over: it goes into history if anything was typed or kept.
    fn finish(&self, view: &View, e: Entry) {
        let s = store::settings_get(&self.paths);
        if !s.history_enabled || (e.typed.is_empty() && e.undelivered.is_empty()) {
            return;
        }
        let delivery = match (e.typed.is_empty(), e.undelivered.is_empty()) {
            (_, true) => "delivered",
            (true, false) => "failed",
            (false, false) => "partial",
        };
        let original = if e.original.is_empty() { e.typed.clone() } else { e.original };
        let entry = HistoryEntry {
            started_at: e.started_at,
            ended_at: store::now_ms(),
            mode: if view.translating { "translation" } else { "dictation" }.into(),
            src_lang: view.src.clone(),
            dst_lang: view.translating.then(|| view.dst.clone()),
            original_text: original.trim().to_owned(),
            typed_text: e.typed.trim().to_owned(),
            delivery: delivery.into(),
            undelivered_text: (!e.undelivered.is_empty()).then(|| e.undelivered.join(" ")),
            ..HistoryEntry::default()
        };
        if let Err(err) = store::history_add(&self.paths, entry) {
            crate::log::line(&format!("talktype: history not saved: {err}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    #[test]
    fn classifies_typed_model_and_hotkey_errors() {
        let missing = ModelLoadError::Missing {
            path: PathBuf::from("/tmp/tokens.txt"),
            detail: None,
        };
        assert_eq!(classify_startup_error(&missing).0, Fault::ModelMissing);

        let denied = ModelLoadError::AccessDenied {
            path: PathBuf::from("/tmp/mt/en_es"),
            source: io::Error::new(io::ErrorKind::PermissionDenied, "permission denied"),
        };
        let (fault, msg) = classify_startup_error(&denied);
        assert_eq!(fault, Fault::Other);
        assert!(msg.contains("permission denied"), "{msg}");

        let already = HotkeyError {
            hotkey: "Ctrl+Shift+Space",
            win32_code: Some(ERROR_HOTKEY_ALREADY_REGISTERED),
            detail: "cannot register Ctrl+Shift+Space: (0x80070581)".into(),
        };
        let (fault, msg) = classify_startup_error(&already);
        assert_eq!(fault, Fault::Other);
        assert!(msg.contains("already use it"), "{msg}");
        assert!(msg.contains("1409") && msg.contains("0x80070581"), "{msg}");

        let other_hk = HotkeyError {
            hotkey: "Ctrl+Shift+Space",
            win32_code: Some(5),
            detail: "cannot register Ctrl+Shift+Space: Access is denied. (0x80070005)".into(),
        };
        let (fault, msg) = classify_startup_error(&other_hk);
        assert_eq!(fault, Fault::Other);
        assert!(!msg.contains("already use it"), "{msg}");
        assert!(msg.contains("5") && msg.contains("0x80070005"), "{msg}");

        let route_err: Box<dyn std::error::Error> =
            "can't type here: this IBus route requires a GNOME Wayland session".into();
        assert_eq!(classify_startup_error(route_err.as_ref()).0, Fault::Other);
    }

    #[test]
    fn translation_failure_log_line_omits_native_error_text() {
        let line = translation_failure_log_line("Bergamot failed on input: secret spoken words");
        assert_eq!(line, "talktype: event=translation_failed");
        assert!(!line.contains("secret spoken words"));
    }

    #[test]
    fn retry_targets_failed_operation_and_only_clears_matching_errors_on_ready() {
        assert!(retry_uses_activation(Some(FailedOp::Activation), Some(ErrorKind::MicPermission)));
        assert!(retry_uses_activation(None, Some(ErrorKind::MicPermission)));
        assert!(!retry_uses_activation(Some(FailedOp::Startup), Some(ErrorKind::Other)));
        assert!(!retry_uses_activation(Some(FailedOp::Configure), Some(ErrorKind::ModelMissing)));

        assert!(should_clear_on_ready(Some(FailedOp::Startup)));
        assert!(should_clear_on_ready(Some(FailedOp::Configure)));
        assert!(!should_clear_on_ready(Some(FailedOp::Activation)));
        assert!(!should_clear_on_ready(None));
    }

    #[test]
    fn recovery_coalesces_extra_toggles_into_one_pending_start() {
        let mut opts = Options::new(Lang::En, Script::Hans);
        let t1 = Instant::now();
        let t2 = t1 + Duration::from_millis(20);
        let t3 = t1 + Duration::from_millis(40);
        let mut pending_start = Some(t1);
        let next_opts = Options::new(Lang::Es, Script::Hans);
        coalesce_recovery_controls(
            &mut opts,
            &mut pending_start,
            [Control::Toggle(t2), Control::Configure(next_opts), Control::Toggle(t3)],
        );
        assert_eq!(pending_start, Some(t1));
        assert_eq!(opts.lang, Lang::Es);

        coalesce_recovery_controls(&mut opts, &mut pending_start, [Control::Stop(t3)]);
        assert_eq!(pending_start, None);
    }
}
