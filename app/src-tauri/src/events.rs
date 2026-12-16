//! Events the UI consumes (docs/plan-ui.md §5, §6). `dictation.rs` maps the engine's status onto
//! these on the `dictation` event (`demo.rs` plays them from a script).
//! The wire format is JSON with camelCase fields and a `type` tag; `ui/src/lib/types.ts` mirrors it.

use serde::{Deserialize, Serialize};

/// Name of the Tauri event every window listens to.
pub const EVENT_NAME: &str = "dictation";

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    Dictation,
    Translation,
}

/// Where the session is (§6 table rows: Idle, Listening, Command Capture, Processing).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum SessionState {
    Idle,
    /// Cold model warm-up, e.g. "Loading Spanish model…".
    Loading { message: String },
    Listening {
        mode: Mode,
        source_lang: String,
        target_lang: Option<String>,
    },
    /// `CMD` held or "Hey TalkType" heard; `text` is the quarantined command speech (never typed).
    Command { text: String },
    /// Finalising the trailing sentence after Stop ("Finishing…").
    Finishing,
}

/// What a command attempt ended in (§5.3).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum CommandOutcome {
    /// Shown only after the target editor confirmed the deletion.
    Erased { text: String },
    Undone { text: String },
    /// Command refused or cancelled with a plain-language reason.
    Refused { reason: String },
    /// Waiting for a second matching hold within 5 s to confirm an edit.
    Confirm { text: String },
    /// CMD held, nothing matched: nothing typed.
    NotACommand { heard: String },
    /// "Hey TalkType" heard, nothing matched: the buffered speech was typed as text.
    NoCommandRecognized,
    /// Any other command that ran (`new line`, `stop listening`, `switch to Spanish`…).
    Executed { name: String },
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ErrorKind {
    MicPermission,
    StorageFull,
    LowMemory,
    ModelMissing,
    /// The target window rejected input; the text is saved for Copy (rescue, amber).
    DeliveryFailed,
    /// Anything else the engine reports (no focused window, no input route…).
    Other,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum DictationEvent {
    State { state: SessionState },
    /// Mic level 0..1 at 15–30 Hz, for the VU meter.
    Level { level: f32 },
    /// The unconfirmed tail of speech (underlined). Replaces the previous tail.
    Tentative { text: String, lang: String },
    /// Words locked in and typed into the target app. Appends to the committed text.
    Commit { text: String, lang: String },
    /// Translation mode: the original (preview only) and the draft or final translation.
    TranslationPreview {
        source: String,
        source_lang: String,
        draft: String,
        target_lang: String,
        is_final: bool,
    },
    CommandResult { result: CommandOutcome },
    /// `message` is the plain-language line; for `DeliveryFailed` it also carries the saved text.
    Error {
        kind: ErrorKind,
        message: String,
        saved_text: Option<String>,
    },
    /// Previous startup or model error resolved after the retried operation succeeded.
    ErrorCleared,
}
