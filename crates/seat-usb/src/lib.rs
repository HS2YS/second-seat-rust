#[cfg(windows)]
pub mod driver;
#[cfg(windows)]
pub mod input;
#[cfg(windows)]
pub mod presence;
#[cfg(windows)]
pub mod winusb;

#[cfg(windows)]
mod usb_error {
    use thiserror::Error;
    use windows::Win32::Foundation::WIN32_ERROR;

    #[derive(Debug, Error)]
    pub enum UsbError {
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
        #[error(transparent)]
        Win(#[from] seat_win::WinError),
    }

    impl UsbError {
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
}

#[cfg(windows)]
pub use usb_error::UsbError;
