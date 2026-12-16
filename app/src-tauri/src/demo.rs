//! `--demo` and `--demo-state=<name>`: scripted events through the real event path, so every overlay
//! state can be seen without the pipeline. Nothing here touches settings or history.

use crate::events::{CommandOutcome as C, DictationEvent as E, ErrorKind, Mode, SessionState as S};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;
use tauri::AppHandle;

/// 0 = quiet, 1 = moving wave, 2 = fixed 0.7 (stable screenshots).
static LEVEL_MODE: AtomicU8 = AtomicU8::new(0);

fn listening(mode: Mode, src: &str, dst: Option<&str>) -> E {
    E::State { state: S::Listening { mode, source_lang: src.into(), target_lang: dst.map(Into::into) } }
}
fn tent(text: &str, lang: &str) -> E {
    E::Tentative { text: text.into(), lang: lang.into() }
}
fn commit(text: &str, lang: &str) -> E {
    E::Commit { text: text.into(), lang: lang.into() }
}
fn cmd(text: &str) -> E {
    E::State { state: S::Command { text: text.into() } }
}
fn res(result: C) -> E {
    E::CommandResult { result }
}
fn tr(source: &str, sl: &str, draft: &str, tl: &str, fin: bool) -> E {
    E::TranslationPreview { source: source.into(), source_lang: sl.into(), draft: draft.into(), target_lang: tl.into(), is_final: fin }
}
fn err(kind: ErrorKind, message: &str, saved: Option<&str>) -> E {
    E::Error { kind, message: message.into(), saved_text: saved.map(Into::into) }
}
fn dict() -> E {
    listening(Mode::Dictation, "en", None)
}
fn trans(src: &str, dst: &str) -> E {
    listening(Mode::Translation, src, Some(dst))
}

pub const STATE_NAMES: &[&str] = &[
    "loading", "listening", "committed", "command", "erased", "refused", "refused-unclear", "refused-unsupported", "confirm", "not-command", "no-command", "finishing", "rescue",
    "error-mic", "translation", "translation-bn", "translation-command", "translation-loading",
];

/// Events that leave the overlay in one named state, for screenshots.
pub fn hold(name: &str) -> Option<Vec<E>> {
    let committed = commit("Send the draft tomorrow, ", "en");
    Some(match name {
        "loading" => vec![E::State { state: S::Loading { message: "Loading Spanish model…".into() } }],
        "listening" => vec![dict(), tent("send the draft tomorrow", "en")],
        "committed" => vec![dict(), committed, tent("and add the budget", "en")],
        "command" => vec![dict(), cmd("delete last word")],
        "erased" => vec![dict(), res(C::Erased { text: "on Thursday".into() })],
        "refused" => vec![dict(), res(C::Refused { reason: "Can't erase here: the text changed".into() })],
        "refused-unclear" => vec![dict(), res(C::Refused { reason: "Command decoders disagreed".into() })],
        "refused-unsupported" => vec![dict(), res(C::Refused { reason: "Command not supported yet".into() })],
        "confirm" => vec![listening(Mode::Dictation, "es", None), res(C::Confirm { text: "Hold and say the same command again to confirm".into() })],
        "not-command" => vec![dict(), res(C::NotACommand { heard: "delete the next word".into() })],
        "no-command" => vec![dict(), res(C::NoCommandRecognized)],
        "finishing" => vec![dict(), E::State { state: S::Finishing }],
        "rescue" => vec![err(ErrorKind::DeliveryFailed, "Couldn't type into target window — text saved", Some("Send the draft tomorrow."))],
        "error-mic" => vec![err(ErrorKind::MicPermission, "Microphone permission needed", None)],
        "translation" => vec![
            trans("es", "en"),
            tr("Necesito cambiar la reunión a las cuatro…", "es", "I need to move the meeting to four", "en", false),
        ],
        "translation-bn" => vec![
            trans("bn", "en"),
            tr("কালকে সকালে আমাদের মিটিং আছে...", "bn", "We have a meeting tomorrow morning", "en", false),
        ],
        "translation-command" => vec![
            trans("es", "en"),
            tr("Necesito cambiar la reunión a las cuatro.", "es", "I need to move the meeting to four.", "en", true),
            cmd("delete that"),
        ],
        "translation-loading" => vec![
            trans("es", "en"),
            E::State { state: S::Loading { message: "Loading Spanish → English translation…".into() } },
        ],
        _ => return None,
    })
}

/// The full tour, `(delay before the event in ms, event)`.
fn script() -> Vec<(u64, E)> {
    let en = "en";
    vec![
        (0, E::State { state: S::Loading { message: "Loading English model…".into() } }),
        (1400, dict()),
        (600, tent("send the", en)),
        (350, tent("send the draft", en)),
        (350, tent("send the draft tomorrow", en)),
        (500, commit("Send the draft tomorrow. ", en)),
        (0, tent("", en)),
        (500, tent("it is on", en)),
        (350, tent("it is on Thursday", en)),
        (500, commit("It is on Thursday. ", en)),
        (0, tent("", en)),
        (900, cmd("")),
        (500, cmd("delete last")),
        (400, cmd("delete last word")),
        (700, res(C::Erased { text: "Thursday.".into() })),
        (0, dict()),
        (3000, cmd("mm")),
        (800, res(C::NotACommand { heard: "delete the next word".into() })),
        (0, dict()),
        (3000, res(C::NoCommandRecognized)),
        (3000, cmd("delete that")),
        (700, res(C::Refused { reason: "Can't erase here: the text changed".into() })),
        (0, dict()),
        (3000, E::State { state: S::Finishing }),
        (1000, E::State { state: S::Idle }),
        (2500, E::State { state: S::Loading { message: "Loading Spanish → English translation…".into() } }),
        (1400, trans("es", "en")),
        (500, tr("Necesito cambiar", "es", "I need to change", "en", false)),
        (500, tr("Necesito cambiar la reunión a las cuatro…", "es", "I need to move the meeting to four", "en", false)),
        (900, tr("Necesito cambiar la reunión a las cuatro.", "es", "I need to move the meeting to four.", "en", true)),
        (1500, tr("কালকে সকালে আমাদের মিটিং আছে...", "bn", "We have a meeting tomorrow morning", "en", false)),
        (1500, E::State { state: S::Finishing }),
        (900, E::State { state: S::Idle }),
        (2500, err(ErrorKind::DeliveryFailed, "Couldn't type into target window — text saved", Some("We have a meeting tomorrow morning."))),
        (4500, err(ErrorKind::MicPermission, "Microphone permission needed", None)),
        (4500, E::State { state: S::Idle }),
    ]
}

fn level_thread(app: AppHandle) {
    std::thread::spawn(move || {
        let mut t = 0f32;
        loop {
            std::thread::sleep(Duration::from_millis(50));
            t += 0.05;
            let level = match LEVEL_MODE.load(Ordering::Relaxed) {
                1 => (0.45 + 0.4 * (t * 7.0).sin() * (t * 2.3).cos()).clamp(0.05, 1.0),
                2 => 0.7,
                _ => 0.02,
            };
            crate::emit(&app, E::Level { level });
        }
    });
}

/// Called once the overlay webview is listening.
pub fn start(app: AppHandle, demo: bool, state: Option<String>) {
    std::thread::spawn(move || {
        if let Some(name) = state {
            let Some(events) = hold(&name) else {
                crate::log::line(&format!("unknown --demo-state {name}; one of {STATE_NAMES:?}"));
                return;
            };
            LEVEL_MODE.store(2, Ordering::Relaxed);
            level_thread(app.clone());
            for e in events {
                crate::emit(&app, e);
                std::thread::sleep(Duration::from_millis(80));
            }
        } else if demo {
            level_thread(app.clone());
            loop {
                for (delay, e) in script() {
                    std::thread::sleep(Duration::from_millis(delay));
                    let speaking = matches!(&e, E::State { state: S::Listening { .. } | S::Command { .. } } | E::Tentative { .. } | E::TranslationPreview { .. });
                    let quiet = matches!(&e, E::State { state: S::Idle | S::Finishing | S::Loading { .. } } | E::CommandResult { .. } | E::Error { .. });
                    if speaking {
                        LEVEL_MODE.store(1, Ordering::Relaxed);
                    } else if quiet {
                        LEVEL_MODE.store(0, Ordering::Relaxed);
                    }
                    crate::emit(&app, e);
                }
                std::thread::sleep(Duration::from_millis(3000));
            }
        }
    });
}
