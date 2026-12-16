//! Desktop diagnostic log (`<app data>/logs/talktype.log`) and panic hook.
//! Tees app stderr lines to disk so Windows release builds (`windows_subsystem = "windows"`)
//! retain startup errors, engine status notes, and panics. Privacy (plan-app §7): never log
//! dictated words here — only lifecycle events, status notes, and errors.

use std::cell::Cell;
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, TryLockError};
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

thread_local! {
    static IN_LOGGER: Cell<bool> = const { Cell::new(false) };
}

struct LoggerScope;

impl LoggerScope {
    fn enter() -> Option<Self> {
        IN_LOGGER.with(|active| {
            if active.get() {
                None
            } else {
                active.set(true);
                Some(Self)
            }
        })
    }
}

impl Drop for LoggerScope {
    fn drop(&mut self) {
        IN_LOGGER.with(|active| active.set(false));
    }
}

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

/// Append a timestamped copy to `<app data>/logs/talktype.log`, then write a fallible line to stderr.
pub fn line(msg: &str) {
    line_with_stderr(&LOGGER, msg, &mut std::io::stderr());
}

fn line_with_stderr(logger: &Mutex<Logger>, msg: &str, stderr: &mut dyn std::io::Write) {
    let formatted = format!("{} {msg}\n", timestamp_utc());
    if let Some(_scope) = LoggerScope::enter() {
        let mut g = logger.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(dir) = g.dir.clone() {
            write_entry(&mut g, &dir, formatted.as_bytes(), MAX_BYTES);
        }
    }
    let _ = writeln!(stderr, "{msg}");
}

/// Best-effort file-only write for the panic hook: never blocks on a busy logger, never re-enters,
/// and never writes to stderr (which may be a broken or blocked pipe).
fn try_write_panic(logger: &Mutex<Logger>, msg: &str) -> bool {
    let Some(_scope) = LoggerScope::enter() else {
        return false;
    };
    let mut g = match logger.try_lock() {
        Ok(g) => g,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => return false,
    };
    let Some(dir) = g.dir.clone() else {
        return false;
    };
    let formatted = format!("{} {msg}\n", timestamp_utc());
    write_entry(&mut g, &dir, formatted.as_bytes(), MAX_BYTES);
    true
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
        // Replace `.1` in place (`rename` uses ReplaceIfExists on Windows and is atomic on Unix)
        // so a failed rotation keeps the previous log intact; skip appends while blocked.
        if fs::rename(&path, &old).is_err() {
            return;
        }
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

fn format_panic_report(
    thread_name: &str,
    location: Option<(&str, u32, u32)>,
    backtrace: &str,
) -> String {
    match location {
        Some((file, line, col)) => {
            format!("PANIC on thread '{thread_name}' at {file}:{line}:{col}\n{backtrace}")
        }
        None => format!("PANIC on thread '{thread_name}' at <unknown location>\n{backtrace}"),
    }
}

/// Record panic location and forced backtrace to the log file before the default hook runs.
/// Omits the panic payload (privacy: may hold dictated text) and skips a busy logger.
pub fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let current = std::thread::current();
        let name = current.name().unwrap_or("<unnamed>");
        let loc = info.location().map(|l| (l.file(), l.line(), l.column()));
        let bt = std::backtrace::Backtrace::force_capture().to_string();
        let report = format_panic_report(name, loc, &bt);
        let _ = try_write_panic(&LOGGER, &report);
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
    use std::io;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_log_dir(label: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "talktype-log-test-{label}-{}-{n}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos()
        ))
    }

    struct BrokenPipeWriter;
    impl io::Write for BrokenPipeWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"))
        }
    }

    #[test]
    fn rotates_at_limit_and_keeps_one_old_file() {
        let dir = temp_log_dir("rotate");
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
    fn file_write_succeeds_even_when_stderr_breaks() {
        let dir = temp_log_dir("stderr-broken");
        let logger = Mutex::new(Logger { dir: Some(dir.clone()), file: None, size: 0 });
        let mut broken = BrokenPipeWriter;
        line_with_stderr(&logger, "startup ok", &mut broken);
        let content = fs::read_to_string(dir.join(LOG_FILE)).unwrap();
        assert!(content.contains("startup ok"), "{content}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn panic_writer_skips_busy_or_reentered_logger() {
        let dir = temp_log_dir("panic-busy");
        let logger = Mutex::new(Logger { dir: Some(dir.clone()), file: None, size: 0 });
        {
            let _held = logger.lock().unwrap();
            assert!(!try_write_panic(&logger, "should skip while locked"));
        }
        {
            let _scope = LoggerScope::enter().unwrap();
            assert!(!try_write_panic(&logger, "should skip on re-entry"));
        }
        assert!(try_write_panic(&logger, "recorded when idle"));
        let content = fs::read_to_string(dir.join(LOG_FILE)).unwrap();
        assert!(!content.contains("should skip"));
        assert!(content.contains("recorded when idle"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn panic_report_records_location_and_backtrace_without_payload() {
        let report = format_panic_report("worker", Some(("src/foo.rs", 42, 9)), "stack frame 0");
        assert!(report.contains("PANIC on thread 'worker' at src/foo.rs:42:9"));
        assert!(report.contains("stack frame 0"));
        assert!(!report.contains("secret dictated words"));
    }

    #[cfg(unix)]
    #[test]
    fn failed_rotation_preserves_old_log_and_skips_appends_until_unblocked() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_log_dir("rotate-blocked");
        let mut logger = Logger { dir: Some(dir.clone()), file: None, size: 0 };
        write_entry(&mut logger, &dir, b"previous-log\n", 20);
        write_entry(&mut logger, &dir, b"current-full\n", 20);
        assert_eq!(fs::read_to_string(dir.join(OLD_FILE)).unwrap(), "previous-log\n");
        assert_eq!(fs::read_to_string(dir.join(LOG_FILE)).unwrap(), "current-full\n");

        // Block directory rename while keeping the active file itself writable.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        write_entry(&mut logger, &dir, b"overflow-entry\n", 20);
        assert_eq!(fs::read_to_string(dir.join(OLD_FILE)).unwrap(), "previous-log\n");
        assert_eq!(fs::read_to_string(dir.join(LOG_FILE)).unwrap(), "current-full\n");

        // Once rotation is unblocked, the next write rotates and resumes.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        write_entry(&mut logger, &dir, b"after-unblock\n", 20);
        assert_eq!(fs::read_to_string(dir.join(OLD_FILE)).unwrap(), "current-full\n");
        assert_eq!(fs::read_to_string(dir.join(LOG_FILE)).unwrap(), "after-unblock\n");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn formats_known_utc_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_803), (2026, 12, 16));
    }
}
