//! Translation on its own thread, so that it never stalls recognition (plan
//! §1.5), plugged into core's `translate` hook.

use std::path::Path;
use std::sync::{
    Mutex, OnceLock,
    mpsc::{self, Receiver, Sender},
};
use std::thread;
use std::time::Instant;

use talktype_core::Language;
use talktype_mt::{Lang, Translator};

use crate::Result;

/// A source segment and its translation.
type Done = (String, String);

struct Worker {
    jobs: Sender<String>,
    done: Receiver<Done>,
    /// A job is out. There is only ever one: core asks in order.
    busy: bool,
    /// A finished job that core has not collected yet.
    result: Option<Done>,
}

/// Global because core's `translate` hook is a plain function pointer.
static WORKER: OnceLock<Mutex<Worker>> = OnceLock::new();

/// Load the models for one direction and start the thread.
pub fn start(cache: &Path, from: Lang, to: Lang) -> Result<()> {
    let translator = Translator::load(&cache.join("mt"), from, to)?;
    // The first translation sets up the model's backend: do it now, not on
    // the first thing the user says.
    translator.translate("Hello.")?;
    let (jobs, inbox) = mpsc::channel::<String>();
    let (outbox, done) = mpsc::channel();
    thread::Builder::new()
        .name("translate".into())
        .spawn(move || {
            for source in inbox {
                let start = Instant::now();
                let translated = translator.translate(&source).unwrap_or_else(|e| {
                    eprintln!("\r\x1b[K{e}\nnot translated (copy it from here): {source}");
                    String::new()
                });
                let ms = start.elapsed().as_secs_f64() * 1_000.0;
                eprintln!("\r\x1b[Koriginal: {source:?} (translated in {ms:.0} ms)");
                if outbox.send((source, translated)).is_err() {
                    break;
                }
            }
        })?;
    let _ = WORKER.set(Mutex::new(Worker {
        jobs,
        done,
        busy: false,
        result: None,
    }));
    Ok(())
}

/// The language core should space the output as.
pub fn language(lang: Lang) -> Language {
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
    let mut worker = WORKER.get()?.lock().ok()?;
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
    WORKER
        .get()
        .and_then(|worker| worker.lock().ok())
        .is_some_and(|mut worker| worker.collect(wait))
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
