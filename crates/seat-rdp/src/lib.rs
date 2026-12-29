#[cfg(windows)]
pub mod client;
#[cfg(windows)]
pub mod link_worker;
pub mod rehearsal;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use seat_core::keymap::InputSink;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RdpError {
    #[error("FreeRDP connection failed with code {0:#010x}")]
    ConnectFailed(u32),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid link order: {0}")]
    InvalidOrder(String),
    #[cfg(windows)]
    #[error(transparent)]
    Win(#[from] seat_win::WinError),
    #[cfg(windows)]
    #[error(transparent)]
    Usb(#[from] seat_usb::UsbError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RdpOpenParams {
    pub log_path: PathBuf,
    pub user: String,
    pub password: String,
    pub width: i32,
    pub height: i32,
    pub scale: i32,
    pub sound: String,
    pub tune: String,
}

pub trait RdpSession: Send + Sync {
    fn open(&self, params: &RdpOpenParams) -> Result<(), u32>;
    fn run(&self);
    fn send_rel_mouse(&self, flags: u16, x: i16, y: i16) -> i32;
    fn send_wheel(&self, flags: u16) -> i32;
    fn send_key(&self, scan: u32, down: bool, repeat: bool) -> i32;
    fn send_unicode(&self, text: &str);
    fn save_bmp(&self, path: &Path) -> bool;
    fn set_lights_callback(&self, cb: Box<dyn Fn(u16) + Send + Sync>);
}

/// Adapts an [`RdpSession`] into a [`seat_core::keymap::InputSink`] for `seat-usb`.
pub struct SessionInputSink(pub Arc<dyn RdpSession>);

impl InputSink for SessionInputSink {
    fn send_mouse(&self, flags: u16, x: i16, y: i16) -> i32 {
        self.0.send_rel_mouse(flags, x, y)
    }

    fn send_wheel(&self, flags: u16) -> i32 {
        self.0.send_wheel(flags)
    }

    fn send_key(&self, scan: u32, down: bool, repeat: bool) -> i32 {
        self.0.send_key(scan, down, repeat)
    }

    fn set_lights_callback(&self, cb: Box<dyn Fn(u16) + Send + Sync>) {
        self.0.set_lights_callback(cb);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct MockSession {
        events: Mutex<Vec<String>>,
    }

    impl RdpSession for MockSession {
        fn open(&self, _params: &RdpOpenParams) -> Result<(), u32> {
            Ok(())
        }

        fn run(&self) {}

        fn send_rel_mouse(&self, flags: u16, x: i16, y: i16) -> i32 {
            self.events
                .lock()
                .unwrap()
                .push(format!("mouse:{flags:#x}:{x}:{y}"));
            1
        }

        fn send_wheel(&self, flags: u16) -> i32 {
            self.events
                .lock()
                .unwrap()
                .push(format!("wheel:{flags:#x}"));
            1
        }

        fn send_key(&self, scan: u32, down: bool, repeat: bool) -> i32 {
            self.events
                .lock()
                .unwrap()
                .push(format!("key:{scan:#x}:{down}:{repeat}"));
            1
        }

        fn send_unicode(&self, text: &str) {
            self.events.lock().unwrap().push(format!("unicode:{text}"));
        }

        fn save_bmp(&self, _path: &Path) -> bool {
            false
        }

        fn set_lights_callback(&self, cb: Box<dyn Fn(u16) + Send + Sync>) {
            cb(3);
            self.events.lock().unwrap().push("lights_cb".to_string());
        }
    }

    #[test]
    fn session_input_sink_forwards_all_calls() {
        let mock = Arc::new(MockSession::default());
        let sink = SessionInputSink(mock.clone());
        assert_eq!(sink.send_mouse(0x800, 10, -5), 1);
        assert_eq!(sink.send_wheel(0x278), 1);
        assert_eq!(sink.send_key(0x1e, true, false), 1);

        let seen_lights = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&seen_lights);
        sink.set_lights_callback(Box::new(move |flags| {
            captured.lock().unwrap().push(flags);
        }));

        assert_eq!(*seen_lights.lock().unwrap(), vec![3]);
        assert_eq!(
            *mock.events.lock().unwrap(),
            vec![
                "mouse:0x800:10:-5",
                "wheel:0x278",
                "key:0x1e:true:false",
                "lights_cb",
            ]
        );
    }
}
