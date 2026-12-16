//! Translation on its own thread, so that it never stalls recognition (plan
//! §1.5), plugged into core's `translate` hook.

use std::path::Path;
use std::sync::{
    Mutex, MutexGuard, PoisonError,
    mpsc::{self, Receiver, Sender},
};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use talktype_core::Language;
use talktype_mt::{Lang, Translator};

use crate::{Listener, Result, Status};

/// A source segment and its translation.
type Done = (String, String);

struct Worker {
    jobs: Sender<String>,
    done: Receiver<Done>,
    /// A job is out. There is only ever one: core asks in order.
    busy: bool,
    /// A finished job that core has not collected yet.
    result: Option<Done>,
    thread: JoinHandle<()>,
}

/// Global because core's `translate` hook is a plain function pointer.
static WORKER: Mutex<Option<Worker>> = Mutex::new(None);

fn lock() -> MutexGuard<'static, Option<Worker>> {
    WORKER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Refuse a direction that is not offered. Cantonese has not passed the
/// translation gate (plan §2.5, G5), as source or as target.
pub fn check(from: Lang, to: Lang, allow_unvalidated: bool) -> Result<()> {
    if from == to {
        return Err("cannot translate a language into itself".into());
    }
    if !allow_unvalidated && [from, to].contains(&Lang::Yue) {
        return Err("Cantonese translation is not available yet".into());
    }
    Ok(())
}

/// The running translator, one at a time. Dropping it unloads its models.
pub struct Running {
    /// The language core should space the output as.
    pub target: Language,
}

/// Load the models for one direction and start the thread. Drop any earlier
/// `Running` first.
pub fn start(cache: &Path, from: Lang, to: Lang, listener: Listener) -> Result<Running> {
    start_from(cache, None, from, to, listener)
}

pub(crate) fn start_from(
    cache: &Path,
    fallback: Option<&Path>,
    from: Lang,
    to: Lang,
    listener: Listener,
) -> Result<Running> {
    let translator = Translator::load_from(from, to, |from, to| {
        let id = format!("mt-{from}-{to}");
        let legacy = Path::new("mt").join(format!("{from}_{to}"));
        talktype_models::model_dir(cache, fallback, &id, &legacy)
    })
    .map_err(|err| -> Box<dyn std::error::Error> {
        match err {
            talktype_mt::Error::MissingModel { path, detail } => {
                Box::new(crate::ModelLoadError::Missing {
                    path,
                    detail: Some(detail),
                })
            }
            talktype_mt::Error::AccessDenied { path, source } => {
                Box::new(crate::ModelLoadError::AccessDenied { path, source })
            }
            talktype_mt::Error::Io { path, source } => {
                Box::new(crate::ModelLoadError::Io { path, source })
            }
            other => Box::new(other),
        }
    })?;
    // The first translation sets up the model's backend: do it now, not on
    // the first thing the user says.
    translator.translate("Hello.")?;
    let (jobs, inbox) = mpsc::channel::<String>();
    let (outbox, done) = mpsc::channel();
    let thread = thread::Builder::new()
        .name("translate".into())
        .spawn(move || {
            for source in inbox {
                let start = Instant::now();
                let translated = translator.translate(&source).unwrap_or_else(|e| {
                    listener(Status::TranslationFailed {
                        error: e.to_string(),
                        source: source.clone(),
                    });
                    String::new()
                });
                listener(Status::Original {
                    source: source.clone(),
                    ms: start.elapsed().as_millis() as u64,
                });
                if outbox.send((source, translated)).is_err() {
                    break;
                }
            }
        })?;
    *lock() = Some(Worker {
        jobs,
        done,
        busy: false,
        result: None,
        thread,
    });
    Ok(Running {
        target: language(to),
    })
}

/// Measurement: load `from` to `to` (through English when neither is), translate `text` and say how long
/// the load and each of three translations took, and the process's PSS in KiB (0 if unreadable) with the
/// models still loaded. Not used by dictation.
pub fn probe(cache: &Path, from: Lang, to: Lang, text: &str) -> Result<(String, Vec<u128>, u64)> {
    check(from, to, false)?;
    let start = Instant::now();
    let translator = Translator::load_from(from, to, |from, to| {
        let id = format!("mt-{from}-{to}");
        talktype_models::model_dir(
            cache,
            None,
            &id,
            &Path::new("mt").join(format!("{from}_{to}")),
        )
    })?;
    crate::give_back_memory();
    let mut times = vec![start.elapsed().as_millis()];
    let mut out = String::new();
    for _ in 0..3 {
        let start = Instant::now();
        out = translator.translate(text)?;
        times.push(start.elapsed().as_millis());
    }
    let pss = std::fs::read_to_string("/proc/self/smaps_rollup")
        .ok()
        .and_then(|text| {
            let line = text.lines().find(|line| line.starts_with("Pss:"))?;
            line.split_whitespace().nth(1)?.parse().ok()
        })
        .unwrap_or(0);
    Ok((out, times, pss))
}

impl Drop for Running {
    fn drop(&mut self) {
        let worker = lock().take();
        if let Some(Worker { jobs, thread, .. }) = worker {
            // Ends the thread's loop; the models go with the thread.
            drop(jobs);
            let _ = thread.join();
        }
    }
}

fn language(lang: Lang) -> Language {
    match lang {
        Lang::En => Language::English,
        Lang::Es => Language::Spanish,
        Lang::Bn => Language::Bengali,
        Lang::ZhHans | Lang::ZhHant => Language::Mandarin,
        Lang::Yue => Language::Cantonese,
    }
}

/// Core's `translate` hook: the translation if the thread has finished it,
/// else None after making sure the thread is working.
pub fn hook(source: &str) -> Option<String> {
    let mut guard = lock();
    let worker = guard.as_mut()?;
    worker.collect(false);
    if worker.result.as_ref().is_some_and(|(of, _)| of == source) {
        return worker.result.take().map(|(_, translated)| translated);
    }
    // A job for a segment that was dropped (focus moved) finishes first.
    if !worker.busy {
        worker.busy = worker.jobs.send(source.to_owned()).is_ok();
    }
    None
}

/// Whether a translation has just finished, so core should be polled. With
/// `wait`, blocks while one is under way.
pub fn finished(wait: bool) -> bool {
    lock().as_mut().is_some_and(|worker| worker.collect(wait))
}

impl Worker {
    fn collect(&mut self, wait: bool) -> bool {
        if !self.busy {
            return false;
        }
        let done = if wait {
            self.done.recv().ok()
        } else {
            self.done.try_recv().ok()
        };
        let Some(done) = done else {
            return false;
        };
        self.busy = false;
        self.result = Some(done);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cantonese_directions_need_the_override() {
        use Lang::{En, Es, Yue, ZhHans, ZhHant};
        for (from, to) in [(Yue, En), (En, Yue), (Yue, ZhHant), (ZhHans, Yue)] {
            let refused = check(from, to, false).unwrap_err().to_string();
            assert_eq!(refused, "Cantonese translation is not available yet");
            assert!(check(from, to, true).is_ok());
        }
        assert!(check(Es, En, false).is_ok());
        assert!(check(ZhHant, ZhHans, false).is_ok());
        assert!(check(Es, Es, true).is_err());
    }
}
