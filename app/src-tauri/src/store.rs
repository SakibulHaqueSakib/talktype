//! Settings, custom words and history as JSON files in the platform data directory (plan-app §6).
//! ponytail: one JSON file each, rewritten whole on every change. Core takes these over with SQLite
//! (history) and its own settings file when the real pipeline lands.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Serialises file access: commands run on a thread pool.
static LOCK: Mutex<()> = Mutex::new(());

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone)]
pub struct Paths {
    pub data: PathBuf,
    pub models: PathBuf,
}

fn read_json<T: for<'a> Deserialize<'a> + Default>(path: &Path) -> T {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Atomic: write a temp file, then rename over the target.
fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- settings

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Favourite {
    pub src: String,
    pub dst: Option<String>,
}

impl Default for Favourite {
    fn default() -> Self {
        Self { src: "en".into(), dst: None }
    }
}

/// Subset of plan-app §6.4 that the shell shows. `version` lets core migrate later.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub version: u32,
    pub onboarded: bool,
    /// "dictation" | "translation"
    pub mode: String,
    pub source_lang: String,
    pub target_lang: String,
    pub favourites: Vec<Favourite>,
    /// Read-only in the shell for now (remapping arrives with the hotkey task).
    pub toggle_hotkey: String,
    pub command_key: String,
    pub wake_word: bool,
    /// "low" | "balanced" | "high"
    pub wake_sensitivity: String,
    /// Phrase-ending pause: 400 | 600 | 900.
    pub pause_ms: u32,
    pub type_at_pause_only: bool,
    pub auto_punctuation: bool,
    /// "system" | "light" | "dark" | "hc-light" | "hc-dark"
    pub theme: String,
    /// "compact" | "default" | "large"
    pub preview_size: String,
    /// "hide" | "mini"
    pub idle_indicator: String,
    pub audio_cues: bool,
    /// Webview zoom, 1.0 to 2.0 (the §7 "200% text" path).
    pub ui_zoom: f64,
    pub history_enabled: bool,
    /// Days; 0 keeps until deleted.
    pub history_retention_days: u32,
    /// Chinese script for Mandarin: "system" | "simplified" | "traditional".
    pub mandarin_script: String,
    /// Cantonese output: "traditional-hk" | "simplified".
    pub cantonese_script: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            onboarded: false,
            mode: "dictation".into(),
            source_lang: "en".into(),
            target_lang: "es".into(),
            favourites: vec![
                Favourite { src: "en".into(), dst: None },
                Favourite { src: "es".into(), dst: Some("en".into()) },
            ],
            toggle_hotkey: "Ctrl+Shift+Space".into(),
            command_key: "Right Ctrl".into(),
            wake_word: true,
            wake_sensitivity: "balanced".into(),
            pause_ms: 600,
            type_at_pause_only: false,
            auto_punctuation: true,
            theme: "system".into(),
            preview_size: "default".into(),
            idle_indicator: "hide".into(),
            audio_cues: false,
            ui_zoom: 1.0,
            history_enabled: true,
            history_retention_days: 30,
            mandarin_script: "system".into(),
            cantonese_script: "traditional-hk".into(),
        }
    }
}

pub fn settings_get(p: &Paths) -> Settings {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_json(&p.data.join("settings.json"))
}

pub fn settings_set(p: &Paths, mut s: Settings) -> Result<Settings, String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    s.version = 1;
    s.ui_zoom = s.ui_zoom.clamp(1.0, 2.0);
    if !matches!(s.pause_ms, 400 | 600 | 900) {
        s.pause_ms = 600;
    }
    write_json(&p.data.join("settings.json"), &s)?;
    Ok(s)
}

// ---------------------------------------------------------------- words

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Word {
    /// 0 = new.
    pub id: u64,
    pub written: String,
    pub sounds_like: Vec<String>,
    /// Empty = all languages.
    pub langs: Vec<String>,
    pub created_at: u64,
}

#[derive(Serialize, Deserialize, Default)]
struct WordsFile {
    words: Vec<Word>,
}

pub fn words_list(p: &Paths) -> Vec<Word> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_json::<WordsFile>(&p.data.join("words.json")).words
}

pub fn words_save(p: &Paths, mut w: Word) -> Result<Vec<Word>, String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    w.written = w.written.trim().to_string();
    if w.written.is_empty() {
        return Err("The written form can't be empty.".into());
    }
    w.sounds_like = w.sounds_like.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    let path = p.data.join("words.json");
    let mut f: WordsFile = read_json(&path);
    if f.words.len() >= 1000 && w.id == 0 {
        return Err("The list is full (1,000 words).".into());
    }
    if let Some(slot) = f.words.iter_mut().find(|x| w.id != 0 && x.id == w.id) {
        w.created_at = slot.created_at;
        *slot = w;
    } else {
        w.id = now_ms() * 1000 + f.words.len() as u64 % 1000;
        w.created_at = now_ms();
        f.words.push(w);
    }
    write_json(&path, &f)?;
    Ok(f.words)
}

pub fn words_delete(p: &Paths, id: u64) -> Result<Vec<Word>, String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = p.data.join("words.json");
    let mut f: WordsFile = read_json(&path);
    f.words.retain(|w| w.id != id);
    write_json(&path, &f)?;
    Ok(f.words)
}

/// Plain text, one word per line: `written` or `written<TAB>sounds like, sounds like`.
pub fn words_to_text(words: &[Word]) -> String {
    words
        .iter()
        .map(|w| if w.sounds_like.is_empty() { w.written.clone() } else { format!("{}\t{}", w.written, w.sounds_like.join(", ")) })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn words_import(p: &Paths, text: &str) -> Result<(Vec<Word>, usize), String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = p.data.join("words.json");
    let mut f: WordsFile = read_json(&path);
    let mut added = 0;
    for line in text.lines() {
        let (written, sounds) = line.split_once('\t').unwrap_or((line, ""));
        let written = written.trim();
        if written.is_empty() || f.words.len() >= 1000 || f.words.iter().any(|w| w.written == written) {
            continue;
        }
        f.words.push(Word {
            id: now_ms() * 1000 + f.words.len() as u64 % 1000,
            written: written.into(),
            sounds_like: sounds.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
            langs: vec![],
            created_at: now_ms(),
        });
        added += 1;
    }
    write_json(&path, &f)?;
    Ok((f.words, added))
}

// ---------------------------------------------------------------- history

/// plan-app §6.1 row. `delivery`: "delivered" | "partial" | "failed" | "unverified".
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct HistoryEntry {
    pub id: u64,
    pub started_at: u64,
    pub ended_at: u64,
    pub app_id: Option<String>,
    /// "dictation" | "translation"
    pub mode: String,
    pub src_lang: String,
    pub dst_lang: Option<String>,
    pub original_text: String,
    pub typed_text: String,
    pub delivery: String,
    pub undelivered_text: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
struct HistoryFile {
    entries: Vec<HistoryEntry>,
}

/// Newest first. Entries past the retention window are dropped on read.
pub fn history_list(p: &Paths, retention_days: u32) -> Vec<HistoryEntry> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = p.data.join("history.json");
    let mut f: HistoryFile = read_json(&path);
    if retention_days > 0 {
        let cutoff = now_ms().saturating_sub(retention_days as u64 * 86_400_000);
        let before = f.entries.len();
        f.entries.retain(|e| e.started_at >= cutoff);
        if f.entries.len() != before {
            let _ = write_json(&path, &f);
        }
    }
    f.entries.sort_by_key(|e| std::cmp::Reverse(e.started_at));
    f.entries
}

pub fn history_add(p: &Paths, mut e: HistoryEntry) -> Result<(), String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = p.data.join("history.json");
    let mut f: HistoryFile = read_json(&path);
    if e.id == 0 {
        e.id = now_ms() * 1000 + f.entries.len() as u64 % 1000;
    }
    f.entries.push(e);
    write_json(&path, &f)
}

pub fn history_delete(p: &Paths, id: u64) -> Result<(), String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = p.data.join("history.json");
    let mut f: HistoryFile = read_json(&path);
    f.entries.retain(|e| e.id != id);
    write_json(&path, &f)
}

pub fn history_clear(p: &Paths) -> Result<(), String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    write_json(&p.data.join("history.json"), &HistoryFile::default())
}

// ---------------------------------------------------------------- local models

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LocalModel {
    pub id: String,
    pub versions: Vec<String>,
    pub size_bytes: u64,
    /// The packs the picker counts as installed because of this folder.
    pub packs: Vec<String>,
}

/// The engine's folder names (`talktype-engine/src/lang.rs`) as the picker's pack ids.
fn packs_of(dir: &Path, id: &str) -> Vec<String> {
    let one = |p: &str| vec![p.to_owned()];
    match id {
        "sherpa-onnx-streaming-zipformer-en-2023-06-21" => one("asr-en"),
        "sherpa-onnx-streaming-zipformer-bn-vosk-2026-02-09" => one("asr-bn"),
        "sherpa-onnx-nemo-canary-180m-flash-en-es-de-fr-int8" => one("asr-es"),
        "sherpa-onnx-streaming-zipformer-multi-zh-hans-2023-12-12" => one("asr-zh"),
        "sherpa-onnx-streaming-paraformer-trilingual-zh-cantonese-en" => one("asr-yue"),
        "punct47" => one("core"),
        // `mt/<from>_<to>`, with the two Chinese scripts as one pack.
        "mt" => fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .filter_map(|d| {
                        let name = d.file_name().to_string_lossy().replace("-Hans", "").replace("-Hant", "");
                        let (a, b) = name.split_once('_')?;
                        Some(format!("mt-{a}-{b}"))
                    })
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn dir_size(p: &Path) -> u64 {
    fs::read_dir(p)
        .map(|rd| {
            rd.flatten()
                .map(|e| match e.metadata() {
                    Ok(m) if m.is_dir() => dir_size(&e.path()),
                    Ok(m) => m.len(),
                    Err(_) => 0,
                })
                .sum()
        })
        .unwrap_or(0)
}

/// `models/<id>/<version>/…` (plan-app §6.3). The real catalogue comes later; this only lists what is on disk.
pub fn models_list(p: &Paths) -> Vec<LocalModel> {
    let mut out: Vec<LocalModel> = fs::read_dir(&p.models)
        .map(|rd| {
            rd.flatten()
                // `fleurs*` are the test recordings of a checkout's cache, not models.
                .filter(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    e.path().is_dir() && !name.starts_with('.') && !name.starts_with("fleurs")
                })
                .map(|e| {
                    let mut versions: Vec<String> = fs::read_dir(e.path())
                        .map(|v| v.flatten().filter(|x| x.path().is_dir()).map(|x| x.file_name().to_string_lossy().into_owned()).collect())
                        .unwrap_or_default();
                    versions.sort();
                    let id = e.file_name().to_string_lossy().into_owned();
                    LocalModel { packs: packs_of(&e.path(), &id), id, versions, size_bytes: dir_size(&e.path()) }
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct StorageInfo {
    pub free_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
}

#[cfg(unix)]
pub fn storage_info(p: &Paths) -> StorageInfo {
    let probe = if p.models.exists() { &p.models } else { &p.data };
    let Ok(c) = std::ffi::CString::new(probe.to_string_lossy().as_bytes()) else {
        return StorageInfo { free_bytes: None, total_bytes: None };
    };
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is a valid NUL-terminated path and `st` a valid out-pointer.
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } == 0 {
        let frsize = st.f_frsize as u64;
        StorageInfo { free_bytes: Some(st.f_bavail as u64 * frsize), total_bytes: Some(st.f_blocks as u64 * frsize) }
    } else {
        StorageInfo { free_bytes: None, total_bytes: None }
    }
}

#[cfg(not(unix))]
pub fn storage_info(_p: &Paths) -> StorageInfo {
    // ponytail: Windows free-space query (GetDiskFreeSpaceExW) arrives with the Windows build task.
    StorageInfo { free_bytes: None, total_bytes: None }
}
