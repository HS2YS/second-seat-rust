#[cfg(windows)]
pub mod acl;
#[cfg(windows)]
pub mod dpapi;
#[cfg(windows)]
pub mod handle;
#[cfg(windows)]
pub mod pipes;
#[cfg(windows)]
pub mod registry;
#[cfg(windows)]
pub mod scm;
#[cfg(windows)]
pub mod session;

#[cfg(windows)]
mod win_common {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;

    use thiserror::Error;
    use windows::core::{GUID, PCWSTR};
    use windows::Win32::Foundation::{BOOL, WIN32_ERROR};
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        FOLDERID_ProgramData, FOLDERID_ProgramFiles, SHGetKnownFolderPath, KF_FLAG_DEFAULT,
    };

    #[derive(Debug, Error)]
    pub enum WinError {
        #[error("{context}: {source}")]
        Api {
            context: String,
            #[source]
            source: windows::core::Error,
        },
        #[error("{0}")]
        Message(String),
        #[error("I/O error: {0}")]
        Io(#[from] std::io::Error),
        #[error("UTF-8 error: {0}")]
        Utf8(#[from] std::string::FromUtf8Error),
    }

    impl WinError {
        pub fn api(context: impl Into<String>, source: windows::core::Error) -> Self {
            Self::Api {
                context: context.into(),
                source,
            }
        }

        pub fn last(context: impl Into<String>) -> Self {
            Self::api(context, windows::core::Error::from_win32())
        }

        pub fn from_code(context: impl Into<String>, code: u32) -> Self {
            Self::api(context, windows::core::Error::from(WIN32_ERROR(code)))
        }

        pub fn msg(message: impl Into<String>) -> Self {
            Self::Message(message.into())
        }
    }

    pub(crate) trait IntoWinResult {
        fn into_win_result(self) -> windows::core::Result<()>;
    }

    impl IntoWinResult for windows::core::Result<()> {
        fn into_win_result(self) -> windows::core::Result<()> {
            self
        }
    }

    impl IntoWinResult for BOOL {
        fn into_win_result(self) -> windows::core::Result<()> {
            self.ok()
        }
    }

    pub fn to_wide(s: &str) -> Vec<u16> {
        to_wide_os(OsStr::new(s))
    }

    pub fn to_wide_os(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn from_wide(slice: &[u16]) -> String {
        let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        String::from_utf16_lossy(&slice[..end])
    }

    /// Reads a NUL-terminated UTF-16 string from `ptr`.
    ///
    /// # Safety
    /// `ptr` must be null or point to a valid NUL-terminated UTF-16 buffer.
    pub unsafe fn from_wide_ptr(ptr: PCWSTR) -> String {
        if ptr.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        // SAFETY: caller guarantees `ptr` points to a valid NUL-terminated UTF-16 string.
        unsafe {
            while *ptr.0.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr.0, len);
            String::from_utf16_lossy(slice)
        }
    }

    fn known_folder(id: &GUID) -> Option<PathBuf> {
        // SAFETY: `id` is a valid KNOWNFOLDERID GUID; `SHGetKnownFolderPath` allocates with
        // CoTaskMem.
        let raw = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()? };
        // SAFETY: `raw` is a NUL-terminated UTF-16 string allocated by SHGetKnownFolderPath.
        let path = unsafe { from_wide_ptr(PCWSTR(raw.0)) };
        // SAFETY: `raw.0` was allocated by SHGetKnownFolderPath; free via CoTaskMemFree.
        unsafe { CoTaskMemFree(Some(raw.0.cast())) };
        if path.is_empty() {
            None
        } else {
            Some(PathBuf::from(path))
        }
    }

    pub fn data_dir() -> PathBuf {
        known_folder(&FOLDERID_ProgramData)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
            .join("Seat")
    }

    pub fn log_dir() -> PathBuf {
        data_dir().join("log")
    }

    pub fn crash_dir() -> PathBuf {
        data_dir().join("crash")
    }

    pub fn program_dir() -> PathBuf {
        known_folder(&FOLDERID_ProgramFiles)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
            .join("Seat")
    }
}

#[cfg(windows)]
pub(crate) use win_common::IntoWinResult;
#[cfg(windows)]
pub use win_common::{
    crash_dir, data_dir, from_wide, from_wide_ptr, log_dir, program_dir, to_wide, to_wide_os,
    WinError,
};
