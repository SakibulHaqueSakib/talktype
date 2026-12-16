//! Desktop diagnostic log (`<app data>/logs/talktype.log`) and panic hook.
//! Tees app stderr lines to disk so Windows release builds (`windows_subsystem = "windows"`)
//! retain startup errors, engine status notes, and panics. Privacy (plan-app §7): never log
//! dictated words here — only lifecycle events, status notes, and errors.

use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_BYTES: u64 = 1024 * 1024;
const LOG_FILE: &str = "talktype.log";
const OLD_FILE: &str = "talktype.log.1";

struct Logger {
    dir: Option<PathBuf>,
    file: Option<File>,
    size: u64,
}

static LOGGER: Mutex<Logger> = Mutex::new(Logger { dir: None, file: None, size: 0 });

/// Fallback log directory used before Tauri's `setup` resolves `app_data_dir`, so early
/// panics (e.g. WebView2 init failures) still reach `<app data>/logs/talktype.log`.
pub fn default_log_dir() -> PathBuf {
    let base = std::env::var_os("TALKTYPE_DATA_DIR")
        .map(PathBuf::from)
        .or_else(platform_data_dir)
        .unwrap_or_else(|| PathBuf::from("talktype-data"));
    base.join("logs")
}

fn platform_data_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("org.talktype.app"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(|p| PathBuf::from(p).join("Library/Application Support/org.talktype.app"))
    }
    #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .map(|p| p.join("org.talktype.app"))
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
    #[cfg(target_os = "android")]
    {
        None
    }
}

/// Set or update the log directory (`<app data>/logs`).
pub fn set_dir(dir: PathBuf) {
    let mut g = LOGGER.lock().unwrap_or_else(|e| e.into_inner());
    if g.dir.as_ref() != Some(&dir) {
        g.dir = Some(dir);
        g.file = None;
        g.size = 0;
    }
}

/// Write a line to stderr and append a timestamped copy to `<app data>/logs/talktype.log`.
pub fn line(msg: &str) {
    eprintln!("{msg}");
    let formatted = format!("{} {msg}\n", timestamp_utc());
    let mut g = LOGGER.lock().unwrap_or_else(|e| e.into_inner());
    let Some(dir) = g.dir.clone() else { return };
    write_entry(&mut g, &dir, formatted.as_bytes(), MAX_BYTES);
}

fn write_entry(g: &mut Logger, dir: &Path, bytes: &[u8], max_bytes: u64) {
    let path = dir.join(LOG_FILE);
    if g.file.is_none() {
        if fs::create_dir_all(dir).is_err() {
            return;
        }
        g.size = fs::metadata(&path).map_or(0, |m| m.len());
    }
    if g.size > 0 && g.size.saturating_add(bytes.len() as u64) > max_bytes {
        g.file = None;
        let old = dir.join(OLD_FILE);
        let _ = fs::remove_file(&old);
        let _ = fs::rename(&path, &old);
        g.size = 0;
    }
    if g.file.is_none() {
        let Ok(f) = OpenOptions::new().create(true).append(true).open(&path) else {
            return;
        };
        g.size = f.metadata().map_or(0, |m| m.len());
        g.file = Some(f);
    }
    if let Some(f) = &mut g.file {
        if f.write_all(bytes).is_ok() {
            let _ = f.flush();
            g.size = g.size.saturating_add(bytes.len() as u64);
        } else {
            g.file = None;
        }
    }
}

/// Record panics and forced backtraces to the log file before the default hook runs.
pub fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let current = std::thread::current();
        let name = current.name().unwrap_or("<unnamed>");
        let bt = std::backtrace::Backtrace::force_capture();
        line(&format!("PANIC on thread '{name}': {info}\n{bt}"));
        prev(info);
    }));
}

/// Open the log folder in the system file manager (Explorer / Finder / xdg-open).
pub fn open_folder(dir: &Path) -> Result<(), String> {
    let _ = fs::create_dir_all(dir);
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe")
            .arg(dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Couldn't open log folder: {e}"))
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Couldn't open log folder: {e}"))
    }
    #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
    {
        std::process::Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Couldn't open log folder: {e}"))
    }
    #[cfg(not(any(windows, target_os = "macos", all(unix, not(target_os = "macos"), not(target_os = "android")))))]
    {
        let _ = dir;
        Err("Opening the log folder is only available on desktop.".into())
    }
}

/// Compact UTC timestamp (`YYYY-MM-DDTHH:MM:SS.mmmZ`) using stdlib only.
fn timestamp_utc() -> String {
    let dur = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = dur.as_secs();
    let millis = dur.subsec_millis();
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    let rem = secs % 86_400;
    let h = rem / 3600;
    let min = (rem % 3600) / 60;
    let s = rem % 60;
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}.{millis:03}Z")
}

/// Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    (y, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_at_limit_and_keeps_one_old_file() {
        let dir = std::env::temp_dir().join(format!(
            "talktype-log-test-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos()
        ));
        let mut logger = Logger { dir: Some(dir.clone()), file: None, size: 0 };
        write_entry(&mut logger, &dir, b"first-entry\n", 20);
        write_entry(&mut logger, &dir, b"second-entry\n", 20);
        assert_eq!(fs::read_to_string(dir.join(OLD_FILE)).unwrap(), "first-entry\n");
        assert_eq!(fs::read_to_string(dir.join(LOG_FILE)).unwrap(), "second-entry\n");

        write_entry(&mut logger, &dir, b"third-entry!\n", 20);
        assert_eq!(fs::read_to_string(dir.join(OLD_FILE)).unwrap(), "second-entry\n");
        assert_eq!(fs::read_to_string(dir.join(LOG_FILE)).unwrap(), "third-entry!\n");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn formats_known_utc_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_803), (2026, 12, 16));
    }
}
