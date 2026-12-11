//! Chinese script conversion with the system's OpenCC (Apache-2.0), linked
//! dynamically. Its C API is five functions, and the runtime package has no
//! headers or unversioned .so, so no crate and no -dev package.

use std::ffi::{CStr, CString, c_char, c_int, c_void};

use crate::Result;

#[link(name = "libopencc.so.1.1", modifiers = "+verbatim")]
unsafe extern "C" {
    fn opencc_open(config: *const c_char) -> *mut c_void;
    fn opencc_close(opencc: *mut c_void) -> c_int;
    fn opencc_convert_utf8(opencc: *mut c_void, input: *const c_char, length: usize)
    -> *mut c_char;
    fn opencc_convert_utf8_free(output: *mut c_char);
    fn opencc_error() -> *const c_char;
}

pub struct OpenCc(*mut c_void);

impl OpenCc {
    /// `config` is a file in OpenCC's data directory, such as "s2t.json".
    pub fn open(config: &str) -> Result<Self> {
        let name = CString::new(config)?;
        // SAFETY: `name` is a C string that outlives the call.
        let handle = unsafe { opencc_open(name.as_ptr()) };
        // Failure is (opencc_t)-1.
        if handle as isize == -1 {
            return Err(format!("OpenCC cannot load {config}: {}", error()).into());
        }
        Ok(Self(handle))
    }

    pub fn convert(&self, text: &str) -> Result<String> {
        // SAFETY: the handle is open, and the pointer and length describe `text`.
        let output = unsafe { opencc_convert_utf8(self.0, text.as_ptr().cast(), text.len()) };
        if output.is_null() {
            return Err(format!("OpenCC conversion failed: {}", error()).into());
        }
        // SAFETY: a non-null result is a C string that we free exactly once.
        unsafe {
            let converted = CStr::from_ptr(output).to_string_lossy().into_owned();
            opencc_convert_utf8_free(output);
            Ok(converted)
        }
    }
}

impl Drop for OpenCc {
    fn drop(&mut self) {
        // SAFETY: the handle came from opencc_open and is closed only here.
        unsafe { opencc_close(self.0) };
    }
}

fn error() -> String {
    // SAFETY: opencc_error returns a C string owned by the library.
    unsafe { CStr::from_ptr(opencc_error()) }
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_by_phrase() {
        // 发 is 髮 in "hair" and 發 in "develop".
        let hk = OpenCc::open("s2hk.json").unwrap();
        assert_eq!(hk.convert("头发发展 OK").unwrap(), "頭髮發展 OK");
        assert!(OpenCc::open("no-such.json").is_err());
    }
}
