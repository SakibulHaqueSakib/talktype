//! The C++ shim (`shim.cpp`) and the OpenCC C API, made safe.

#[cfg(not(target_os = "android"))]
use std::ffi::c_int;
use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::{self, NonNull};

use crate::{Error, Result};

unsafe extern "C" {
    fn tt_load(config: *const c_char, error: *mut *mut c_char) -> *mut c_void;
    fn tt_translate(
        model: *const c_void,
        text: *const c_char,
        length: usize,
        error: *mut *mut c_char,
    ) -> *mut c_char;
    fn tt_free(model: *mut c_void);
    fn tt_string_free(text: *mut c_char);
}

#[cfg(not(target_os = "android"))]
unsafe extern "C" {
    fn opencc_open(config: *const c_char) -> *mut c_void;
    fn opencc_close(handle: *mut c_void) -> c_int;
    fn opencc_convert_utf8(handle: *mut c_void, text: *const c_char, length: usize) -> *mut c_char;
    fn opencc_convert_utf8_free(text: *mut c_char);
    fn opencc_error() -> *const c_char;
}

#[cfg(not(target_os = "android"))]
fn opencc_failure(what: &str) -> Error {
    // SAFETY: opencc_error returns a C string owned by the library.
    let ptr = unsafe { opencc_error() };
    let why = if ptr.is_null() {
        std::borrow::Cow::Borrowed("unknown error")
    } else {
        unsafe { CStr::from_ptr(ptr) }.to_string_lossy()
    };
    Error::Script(format!("OpenCC {what}: {why}"))
}

/// Copy a string from the shim and free it.
///
/// # Safety
/// `text` is a NUL-terminated string the shim allocated.
unsafe fn take(text: *mut c_char) -> String {
    let copy = unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .into_owned();
    unsafe { tt_string_free(text) };
    copy
}

/// A loaded Bergamot model.
pub struct Model(NonNull<c_void>);

// SAFETY: the model has no thread affinity, and the shim serialises all use.
unsafe impl Send for Model {}

impl Model {
    pub fn load(config: &str) -> Result<Self> {
        let config =
            CString::new(config).map_err(|_| Error::Model("NUL in model config".into()))?;
        let mut error = ptr::null_mut();
        // SAFETY: a NUL-terminated config and a place for the error.
        let model = unsafe { tt_load(config.as_ptr(), &mut error) };
        NonNull::new(model).map(Self).ok_or_else(|| {
            // SAFETY: on failure the shim sets the error.
            Error::Model(format!("cannot load the translation model: {}", unsafe {
                take(error)
            }))
        })
    }

    pub fn translate(&self, text: &str) -> Result<String> {
        let mut error = ptr::null_mut();
        // SAFETY: a live model, and `text` with its length.
        let out = unsafe {
            tt_translate(
                self.0.as_ptr(),
                text.as_ptr().cast(),
                text.len(),
                &mut error,
            )
        };
        if out.is_null() {
            // SAFETY: on failure the shim sets the error.
            return Err(Error::Model(format!("translation failed: {}", unsafe {
                take(error)
            })));
        }
        // SAFETY: on success `out` is the shim's string.
        Ok(unsafe { take(out) })
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        // SAFETY: from tt_load, freed once.
        unsafe { tt_free(self.0.as_ptr()) }
    }
}

#[cfg(not(target_os = "android"))]
mod opencc {
    use super::*;

    /// Chinese script conversion with the system's OpenCC (Apache-2.0), linked
    /// dynamically.
    pub struct OpenCc(NonNull<c_void>);

    // SAFETY: the converter has no thread affinity and is not shared (not Sync).
    unsafe impl Send for OpenCc {}

    impl OpenCc {
        /// `config` is one of OpenCC's installed files, such as `s2t.json`.
        pub fn open(config: &str) -> Result<Self> {
            #[cfg(windows)]
            let resolved = super::resolve_opencc_config(config);
            #[cfg(windows)]
            let config = resolved.as_deref().unwrap_or(config);
            let name = CString::new(config)
                .map_err(|_| Error::Script("NUL in OpenCC config name".into()))?;
            // SAFETY: a NUL-terminated name.
            let handle = unsafe { opencc_open(name.as_ptr()) };
            // OpenCC reports failure as (opencc_t)-1.
            NonNull::new(handle)
                .filter(|handle| handle.as_ptr() as isize != -1)
                .map(Self)
                .ok_or_else(|| opencc_failure(&format!("cannot load {config}")))
        }

        pub fn convert(&self, text: &str) -> Result<String> {
            // SAFETY: a live handle, and `text` with its length.
            let out =
                unsafe { opencc_convert_utf8(self.0.as_ptr(), text.as_ptr().cast(), text.len()) };
            if out.is_null() {
                return Err(opencc_failure("conversion failed"));
            }
            // SAFETY: a NUL-terminated string from OpenCC, freed once.
            unsafe {
                let converted = CStr::from_ptr(out).to_string_lossy().into_owned();
                opencc_convert_utf8_free(out);
                Ok(converted)
            }
        }
    }

    impl Drop for OpenCc {
        fn drop(&mut self) {
            // SAFETY: from opencc_open, closed once.
            unsafe { opencc_close(self.0.as_ptr()) };
        }
    }
}

#[cfg(not(target_os = "android"))]
pub use opencc::OpenCc;

/// No OpenCC on Android: nothing there needs it (Android dictates English, and English
/// reaches every offered target through a Bergamot model), so a route that does fails to load.
#[cfg(target_os = "android")]
pub struct OpenCc;

#[cfg(target_os = "android")]
impl OpenCc {
    pub fn open(config: &str) -> Result<Self> {
        Err(Error::Script(format!(
            "OpenCC ({config}) is not available on Android"
        )))
    }

    pub fn convert(&self, text: &str) -> Result<String> {
        Ok(text.to_owned())
    }
}

#[cfg(windows)]
fn resolve_opencc_config(config: &str) -> Option<String> {
    use std::path::{Path, PathBuf};

    let path = Path::new(config);
    if path.is_absolute() || path.is_file() {
        return None;
    }
    let mut dirs = Vec::<PathBuf>::new();
    if let Some(dir) = std::env::var_os("OPENCC_DATA_DIR") {
        dirs.push(PathBuf::from(dir));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        dirs.push(parent.join("opencc"));
        dirs.push(parent.join("resources").join("opencc"));
    }
    if let Some(dir) = option_env!("TALKTYPE_OPENCC_DATA_DIR") {
        dirs.push(PathBuf::from(dir));
    }
    dirs.into_iter()
        .map(|dir| dir.join(config))
        .find(|candidate| candidate.is_file())
        .and_then(|candidate| candidate.to_str().map(str::to_owned))
}
