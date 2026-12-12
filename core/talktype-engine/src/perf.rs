//! Timing for the Android speech worker. No audio or recognised text reaches logcat.

#[cfg(target_os = "android")]
use std::{cell::Cell, ffi::CString, time::Instant};

#[derive(Clone, Copy)]
pub enum Stage {
    Decode,
    Punctuation,
    TextOps,
}

#[cfg(target_os = "android")]
#[derive(Clone, Copy, Default)]
pub struct Timings {
    pub decode_us: u64,
    pub punctuation_us: u64,
    pub text_ops_us: u64,
}

#[cfg(target_os = "android")]
thread_local! { static TIMINGS: Cell<Timings> = Cell::new(Timings::default()); }

/// Return the timings since the previous chunk on this worker.
#[cfg(target_os = "android")]
pub fn take() -> Timings {
    TIMINGS.take()
}

pub fn measure<T>(stage: Stage, run: impl FnOnce() -> T) -> T {
    #[cfg(target_os = "android")]
    let start = Instant::now();
    let result = run();
    #[cfg(target_os = "android")]
    {
        let us = start.elapsed().as_micros() as u64;
        let mut timings = TIMINGS.get();
        match stage {
            Stage::Decode => timings.decode_us += us,
            Stage::Punctuation => timings.punctuation_us += us,
            Stage::TextOps => timings.text_ops_us += us,
        }
        TIMINGS.set(timings);
    }
    #[cfg(not(target_os = "android"))]
    let _ = stage;
    result
}

#[cfg(target_os = "android")]
pub fn log(message: &str) {
    use std::ffi::{c_char, c_int};

    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }

    if let Ok(text) = CString::new(message) {
        // SAFETY: both strings are NUL-terminated and live through the call.
        unsafe { __android_log_write(4, c"TTPerf".as_ptr(), text.as_ptr()) };
    }
}
