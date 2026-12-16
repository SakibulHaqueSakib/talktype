//! talktype-dictate: press Ctrl+Shift+Space, speak, and the words are typed
//! into the focused X11 window, as spoken or translated.

use std::collections::HashMap;
use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::sleep;
use std::time::{Duration, Instant};

use sherpa_onnx::Wave;
use talktype_desktop::engine::{
    Lang, Listener, Models, Options, Script, Session, Sink, Status, punct, translate,
};
use talktype_desktop::{Feed, MODELS, Result, SAMPLE_RATE, Setup, serve, type_once};

const CHUNK: usize = SAMPLE_RATE as usize / 10;

const USAGE: &str = "Usage: talktype-dictate [options] [--model <dir>]
       talktype-dictate [options] --ibus-engine   start the TalkType IBus component
       talktype-dictate --type <text>   type text into the focused X11 window and exit
       talktype-dictate [options] --transcribe [--no-vad] [--realtime] <wav>...
                                        print what dictating each file would type
       talktype-dictate [--punct 47|en] --punctuate [--whole]
                                        punctuate lines of words from stdin as
                                        dictation would (--whole: all at once)
       talktype-dictate [options] --translate-to <lang> --translate
                                        translate lines from stdin
Options:
  --lang en|bn|es|zh|yue  language to start in (default en)
  --script hans|hant      script for Mandarin (default: hans in the zh_CN and
                          zh_SG locales, else hant)
  --punct 47|en           punctuation model: 47 languages (default) or English
                          only. Spanish uses neither: its recognizer punctuates.
  --translate-to <lang>   type a translation of what you say: en, es, bn,
                          zh (zh-Hans), zh-Hant or yue (written Chinese, Hong
                          Kong characters)
  --allow-unvalidated     also offer Cantonese translation, which has not passed
                          its quality gate (for testing)
--model replaces the starting language's model directory.
Ctrl+Shift+Space starts and stops dictation, Ctrl+Shift+L switches to the next
language, Ctrl+C quits. While dictating, hold Right Ctrl and say a command:
delete word, delete N words, delete that, undo, new line, new paragraph, stop
listening (commands/*.toml). Erase and undo require the active text route to read
back the text TalkType typed at its original location.
  --test-feed <file>      testing: lines \"say <words>\" are dictated as if
                          recognized, \"draft <words>\" sets preedit without committing,
                          a line \"cmd <words>\" is what the next
                          command key press hears, and \"delay <ms>\" how long
                          that takes (the file is read as it grows)";

/// The tool's output, as it has always been: one line for each thing worth
/// saying, and the tentative text after "…" on the last line.
fn print(status: Status) {
    let line = |text: String| eprintln!("\r\x1b[K{text}");
    match status {
        Status::State(_) | Status::Level(_) => {}
        Status::Tentative(text) => {
            eprint!("\r\x1b[K");
            if !text.is_empty() {
                eprint!("… {}", text.trim().to_lowercase());
            }
            let _ = std::io::stderr().flush();
        }
        Status::Commit(text) => line(format!("typed: {text:?}")),
        Status::Original { source, ms } => {
            line(format!("original: {source:?} (translated in {ms} ms)"));
        }
        Status::TranslationFailed { error, source } => {
            line(format!(
                "{error}\nnot translated (copy it from here): {source}"
            ));
        }
        Status::Heard(text) => line(format!("heard: {text:?}")),
        Status::NotACommand(heard) => line(format!("Not a command (heard: {heard:?})")),
        Status::Erased(text) => line(format!("erased: {text:?}")),
        Status::PutBack(text) => line(format!("put back: {text:?}")),
        Status::LineBreak => line("line break".into()),
        Status::Stopped => {}
        Status::CommandCancelled(why) => line(format!("Command cancelled: {why}")),
        Status::NotTyped(text) => line(format!("not typed (copy it from here): {text}")),
        Status::Refused(text) | Status::Note(text) | Status::ConfirmPending(text) | Status::Error { message: text, .. } => {
            line(text);
        }
    }
}

fn listener() -> Listener {
    Arc::new(print)
}

fn dictate(
    options: Options,
    model: Option<PathBuf>,
    feed: Option<PathBuf>,
    ibus: bool,
) -> Result<()> {
    let quit = Arc::new(AtomicBool::new(false));
    let flag = quit.clone();
    ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed))?;
    let models = std::env::var_os("TALKTYPE_MODELS_DIR").map(PathBuf::from);
    let setup = Setup {
        options,
        models: models.as_deref().unwrap_or_else(|| Path::new(MODELS)),
        asr_dir: model.as_deref(),
        feed: feed.map(Feed::open).transpose()?,
        language_hotkey: true,
        command_button: None,
        start_on_ready: None,
        on_ready: None,
    };
    if ibus {
        talktype_desktop::serve_ibus(setup, None, &quit, &listener())
    } else {
        serve(setup, None, &quit, &listener())
    }
}

/// A sink that collects the text, for `--transcribe`.
#[derive(Default)]
struct Transcript(HashMap<u64, String>);

impl Sink for Transcript {
    fn focused(&self) -> u64 {
        1
    }

    fn type_text(&mut self, editor: u64, text: &str) -> std::result::Result<(), (usize, String)> {
        self.0.entry(editor).or_default().push_str(text);
        Ok(())
    }

    fn typed_before(&self, _editor: u64) -> &str {
        ""
    }
}

/// Run each file through a dictation session and print "name<TAB>typed text",
/// then the CPU time used, not counting model loading.
fn transcribe(options: Options, files: &[PathBuf], gated: bool, realtime: bool) -> Result<()> {
    #[cfg(windows)]
    let models_override = std::env::var_os("TALKTYPE_MODELS_DIR").map(PathBuf::from);
    #[cfg(windows)]
    let models_dir = models_override
        .as_deref()
        .unwrap_or_else(|| Path::new(MODELS));
    #[cfg(not(windows))]
    let models_dir = Path::new(MODELS);
    let models = Models::load(options, models_dir, None, gated, listener())?;
    let cpu_before = cpu_seconds()?;
    let mut audio_seconds = 0.0;
    for path in files {
        let wave = path
            .to_str()
            .and_then(Wave::read)
            .filter(|wave| wave.sample_rate() == SAMPLE_RATE as i32)
            .ok_or_else(|| format!("cannot read 16 kHz WAV {}", path.display()))?;
        let mut sink = Transcript::default();
        let mut session = Session::new(&models, sink.focused(), &sink);
        let start = Instant::now();
        for (index, chunk) in wave.samples().chunks(CHUNK).enumerate() {
            if realtime {
                let due = Duration::from_millis(100 * (index as u64 + 1));
                sleep(due.saturating_sub(start.elapsed()));
            }
            session.push(&mut sink, chunk.to_vec());
        }
        session.stop(&mut sink, Vec::new(), 0);
        audio_seconds += wave.samples().len() as f64 / f64::from(SAMPLE_RATE);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let text = sink.0.remove(&1).unwrap_or_default();
        println!("{name}\t{text}");
    }
    eprintln!(
        "\r\x1b[Kaudio {audio_seconds:.1} s, CPU {:.2} s",
        cpu_seconds()? - cpu_before
    );
    Ok(())
}

/// Punctuate each stdin line (words separated by spaces, one utterance) the way
/// dictation commits it: a word goes out once two more follow it, and the rest
/// at the end. Reports the time per commit and the model's memory on stderr.
fn punctuate(backend: punct::Backend, whole: bool) -> Result<()> {
    let before_load = rss_mb()?;
    punct::load(backend, Path::new(MODELS))?;
    let loaded = rss_mb()?;
    let mut times = Vec::new();
    for line in std::io::stdin().lock().lines() {
        let words: Vec<String> = line?.split_whitespace().map(str::to_owned).collect();
        if whole {
            let marked = punct::mark(&words).ok_or("punctuation failed")?;
            println!("{}", punct::join(&marked));
            continue;
        }
        let mut typed = String::new();
        let mut next = 0;
        while next < words.len() {
            let held = words.len() - next > punct::LOOKAHEAD;
            let end = if held { next + 1 } else { words.len() };
            let stable = punct::join(&words[next..end]);
            let after = punct::join(&words[end..words.len().min(end + punct::LOOKAHEAD)]);
            let start = Instant::now();
            let chunk = punct::format(&typed, &stable, &after);
            times.push(start.elapsed().as_secs_f64() * 1_000.0);
            if !typed.is_empty() && punct::spaced(&words[next - 1], &chunk) {
                typed.push(' ');
            }
            typed.push_str(&chunk);
            next = end;
        }
        println!("{typed}");
    }
    times.sort_by(f64::total_cmp);
    if let Some(max) = times.last() {
        let at = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
        eprintln!(
            "{} commits, ms per commit: p50 {:.1}, p95 {:.1}, max {max:.1}",
            times.len(),
            at(0.5),
            at(0.95)
        );
    }
    eprintln!(
        "RSS MB: before load {before_load:.0}, loaded {loaded:.0}, after run {:.0}",
        rss_mb()?
    );
    Ok(())
}

/// Print the translation of each stdin line, for scripts and tests.
fn translate_lines(options: Options, to: talktype_mt::Lang) -> Result<()> {
    let from = options.lang.mt(options.script);
    translate::check(from, to, options.allow_unvalidated)?;
    let models = Path::new(MODELS).join("mt");
    let translator = talktype_mt::Translator::load(&models, from, to)?;
    for line in std::io::stdin().lock().lines() {
        println!("{}", translator.translate(&line?)?);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn rss_mb() -> Result<f64> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let kb = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|rest| rest.split_whitespace().next())
        .ok_or("no VmRSS in /proc/self/status")?;
    Ok(kb.parse::<f64>()? / 1024.0)
}

#[cfg(not(target_os = "linux"))]
fn rss_mb() -> Result<f64> {
    Ok(0.0)
}

/// User plus system time of this process, all threads.
#[cfg(target_os = "linux")]
fn cpu_seconds() -> Result<f64> {
    let stat = std::fs::read_to_string("/proc/self/stat")?;
    let fields = stat.rsplit_once(')').ok_or("bad /proc/self/stat")?.1;
    let ticks: u64 = fields
        .split_whitespace()
        .skip(11)
        .take(2)
        .map(str::parse::<u64>)
        .sum::<std::result::Result<_, _>>()?;
    // Linux reports these in units of 10 ms.
    Ok(ticks as f64 / 100.0)
}

#[cfg(windows)]
fn cpu_seconds() -> Result<f64> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    let (mut create, mut exit, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: GetCurrentProcess returns a pseudo-handle valid for the calling process.
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut create,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    }?;
    let to_u64 = |ft: FILETIME| (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
    // FILETIME ticks are 100 ns.
    Ok((to_u64(kernel) + to_u64(user)) as f64 / 10_000_000.0)
}

/// Take the leading "--name value" options off `args`.
fn parse_options(args: &mut Vec<std::ffi::OsString>) -> Option<Options> {
    let mut options = Options::new(Lang::En, Script::from_locale());
    while let Some(
        flag @ ("--lang" | "--script" | "--punct" | "--translate-to" | "--allow-unvalidated"),
    ) = args.first().and_then(|arg| arg.to_str())
    {
        if flag == "--allow-unvalidated" {
            options.allow_unvalidated = true;
            args.remove(0);
            continue;
        }
        let value = args.get(1)?.to_str()?;
        match flag {
            "--lang" => options.lang = Lang::parse(value)?,
            "--script" => options.script = Script::parse(value)?,
            "--translate-to" => {
                let target = value.parse();
                options.translate_to =
                    Some(target.map_err(|e| eprintln!("--translate-to: {e}")).ok()?);
            }
            _ => {
                options.punct = match value {
                    "47" => punct::Backend::Multi,
                    "en" => punct::Backend::English,
                    _ => return None,
                }
            }
        }
        args.drain(..2);
    }
    let english_only = matches!(options.punct, punct::Backend::English);
    (!english_only || options.lang == Lang::En).then_some(options)
}

fn main() -> ExitCode {
    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.iter().any(|arg| arg == "--wake") {
        eprintln!("--wake is unsupported. Hold the command key to speak a command.");
        return ExitCode::from(2);
    }
    // For tests: where to read what to dictate (and its words are typed as given).
    let feed = args
        .iter()
        .position(|arg| arg == "--test-feed")
        .filter(|&at| at + 1 < args.len());
    let feed = feed.map(|at| {
        let path = PathBuf::from(args.remove(at + 1));
        args.remove(at);
        path
    });
    let Some(mut options) = parse_options(&mut args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    options.plain = feed.is_some();
    let punct = options.punct;
    let result = match args.as_slice() {
        [] => dictate(options, None, feed, false),
        [flag] if flag == "--ibus-engine" => dictate(options, None, feed, true),
        [flag, dir] if flag == "--model" => dictate(options, Some(dir.into()), feed, false),
        [flag] if flag == "--punctuate" => punctuate(punct, false),
        [flag] if flag == "--translate" && options.translate_to.is_some() => {
            translate_lines(options, options.translate_to.unwrap())
        }
        [flag, whole] if flag == "--punctuate" && whole == "--whole" => punctuate(punct, true),
        [flag, rest @ ..] if flag == "--transcribe" => {
            let flags = rest
                .iter()
                .take_while(|arg| *arg == "--no-vad" || *arg == "--realtime")
                .count();
            let (flags, files) = rest.split_at(flags);
            let files: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
            transcribe(
                options,
                &files,
                !flags.iter().any(|arg| arg == "--no-vad"),
                flags.iter().any(|arg| arg == "--realtime"),
            )
        }
        [flag, text] if flag == "--type" => match text.to_str() {
            Some(text) => type_once(text),
            None => Err("text must be UTF-8".into()),
        },
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
