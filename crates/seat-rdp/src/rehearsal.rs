use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

use seat_core::keymap::{LETTERS, MOUSE_MOVE};

use crate::RdpSession;

const SPACE: u32 = 0x39;
const CONTROL: u32 = 0x1d;
const KEY_A: u32 = 0x1e;
const BACKSPACE: u32 = 0x0e;
const ENTER: u32 = 0x1c;
const SHIFT: u32 = 0x2a;
const MOUSE_DOWN: u16 = 0x8000;

pub fn unlock_sequence(session: &dyn RdpSession, password: &str) {
    let tap = |key: u32| {
        session.send_key(key, true, false);
        session.send_key(key, false, false);
    };
    tap(SPACE);
    thread::sleep(Duration::from_millis(1200));
    session.send_key(CONTROL, true, false);
    tap(KEY_A);
    session.send_key(CONTROL, false, false);
    tap(BACKSPACE);
    session.send_unicode(password);
    tap(ENTER);
}

pub fn stir(session: &dyn RdpSession, seconds: u32) {
    let freq = qpc_freq();
    let step = (freq / 500).max(1);
    let mut next = qpc_now();
    let total = seconds.saturating_mul(500);
    for i in 0..total {
        let dx = if (i / 50) % 2 == 0 { 2 } else { -2 };
        session.send_rel_mouse(MOUSE_MOVE, dx, 0);
        next += step;
        while qpc_now() < next {
            thread::sleep(Duration::from_millis(1));
        }
    }
}

pub fn play(session: &dyn RdpSession, log_path: &Path) {
    button(session, 0x1000);
    thread::sleep(Duration::from_millis(300));

    for c in LETTERS {
        press(session, &[u32::from(c)]);
    }
    for c in LETTERS {
        press(session, &[SHIFT, u32::from(c)]);
    }
    press(session, &[CONTROL, 0x2d]);
    press(session, &[CONTROL, 0x2e]);
    press(session, &[CONTROL, 0x2f]);
    press(session, &[0x39]);
    press(session, &[0x1c]);
    press(session, &[0x148]);

    for b in [0x1000u16, 0x2000, 0x4000, 0x0001, 0x0002] {
        button(session, b);
    }
    session.send_wheel(0x278);
    thread::sleep(Duration::from_millis(20));
    session.send_wheel(0x388);
    thread::sleep(Duration::from_millis(100));

    let freq = qpc_freq();
    let mut sent = Vec::with_capacity(1250);
    for (count, wait) in [(250u32, 8i64), (1000u32, 1i64)] {
        for i in 0..count {
            let next = qpc_now() + freq * wait / 1000;
            let step = ((1 + (i % 5)) as i16) * if (i / 5) % 2 == 0 { 1 } else { -1 };
            sent.push(format!("sent {} {step}", qpc_now()));
            session.send_rel_mouse(MOUSE_MOVE, step, 0);
            while qpc_now() < next {
                thread::yield_now();
            }
        }
    }

    if let Some(parent) = log_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let sep = if cfg!(windows) { "\r\n" } else { "\n" };
    let mut content = sent.join(sep);
    content.push_str(sep);
    let _ = fs::write(log_path, content);
}

fn press(session: &dyn RdpSession, keys: &[u32]) {
    for &k in keys {
        session.send_key(k, true, false);
    }
    for &k in keys.iter().rev() {
        session.send_key(k, false, false);
    }
    thread::sleep(Duration::from_millis(15));
}

fn button(session: &dyn RdpSession, flag: u16) {
    session.send_rel_mouse(flag | MOUSE_DOWN, 0, 0);
    thread::sleep(Duration::from_millis(20));
    session.send_rel_mouse(flag, 0, 0);
    thread::sleep(Duration::from_millis(20));
}

#[cfg(windows)]
fn qpc_freq() -> i64 {
    use windows::Win32::System::Performance::QueryPerformanceFrequency;

    let mut freq = 0i64;
    // SAFETY: `freq` is a valid stack `i64` out-pointer.
    unsafe {
        let _ = QueryPerformanceFrequency(&mut freq);
    }
    freq.max(1)
}

#[cfg(windows)]
fn qpc_now() -> i64 {
    use windows::Win32::System::Performance::QueryPerformanceCounter;

    let mut count = 0i64;
    // SAFETY: `count` is a valid stack `i64` out-pointer.
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
    }
    count
}

#[cfg(not(windows))]
fn qpc_freq() -> i64 {
    1_000_000_000
}

#[cfg(not(windows))]
fn qpc_now() -> i64 {
    use std::sync::OnceLock;
    use std::time::Instant;

    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    start.elapsed().as_nanos().min(i128::from(i64::MAX)) as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;

    use crate::RdpOpenParams;

    #[derive(Debug, PartialEq, Eq)]
    enum Event {
        Key(u32, bool, bool),
        Mouse(u16, i16, i16),
        Wheel(u16),
        Unicode(String),
    }

    #[derive(Default)]
    struct MockSession {
        events: Mutex<Vec<Event>>,
    }

    impl RdpSession for MockSession {
        fn open(&self, _params: &RdpOpenParams) -> Result<(), u32> {
            Ok(())
        }

        fn run(&self) {}

        fn send_rel_mouse(&self, flags: u16, x: i16, y: i16) -> i32 {
            self.events.lock().unwrap().push(Event::Mouse(flags, x, y));
            1
        }

        fn send_wheel(&self, flags: u16) -> i32 {
            self.events.lock().unwrap().push(Event::Wheel(flags));
            1
        }

        fn send_key(&self, scan: u32, down: bool, repeat: bool) -> i32 {
            self.events
                .lock()
                .unwrap()
                .push(Event::Key(scan, down, repeat));
            1
        }

        fn send_unicode(&self, text: &str) {
            self.events
                .lock()
                .unwrap()
                .push(Event::Unicode(text.to_string()));
        }

        fn save_bmp(&self, _path: &Path) -> bool {
            false
        }

        fn set_lights_callback(&self, _cb: Box<dyn Fn(u16) + Send + Sync>) {}
    }

    #[test]
    fn unlock_sequence_emits_exact_keys_and_password() {
        let mock = MockSession::default();
        unlock_sequence(&mock, "p@ss!");
        let events = mock.events.lock().unwrap();
        assert_eq!(
            *events,
            vec![
                Event::Key(0x39, true, false),
                Event::Key(0x39, false, false),
                Event::Key(0x1d, true, false),
                Event::Key(0x1e, true, false),
                Event::Key(0x1e, false, false),
                Event::Key(0x1d, false, false),
                Event::Key(0x0e, true, false),
                Event::Key(0x0e, false, false),
                Event::Unicode("p@ss!".to_string()),
                Event::Key(0x1c, true, false),
                Event::Key(0x1c, false, false),
            ]
        );
    }

    #[test]
    fn stir_emits_expected_oscillating_moves() {
        let mock = MockSession::default();
        stir(&mock, 1);
        let events = mock.events.lock().unwrap();
        assert_eq!(events.len(), 500);
        for (i, ev) in events.iter().enumerate() {
            let expected_x = if (i / 50) % 2 == 0 { 2 } else { -2 };
            assert_eq!(*ev, Event::Mouse(0x800, expected_x, 0));
        }
    }

    #[test]
    fn play_writes_rehearsal_log_and_emits_expected_inputs() {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("seat-rdp-reh-{}-{n}", std::process::id()));
        let log_path = dir.join("rehearsal.log");

        let mock = MockSession::default();
        play(&mock, &log_path);

        let content = fs::read_to_string(&log_path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 1250);
        for (i, line) in lines.iter().enumerate() {
            let parts: Vec<&str> = line.split(' ').collect();
            assert_eq!(parts.len(), 3, "line {i}: {line:?}");
            assert_eq!(parts[0], "sent");
            assert!(parts[1].parse::<i64>().is_ok());
            let idx = if i < 250 { i } else { i - 250 };
            let expected_step = ((1 + (idx % 5)) as i16) * if (idx / 5) % 2 == 0 { 1 } else { -1 };
            assert_eq!(parts[2].parse::<i16>().unwrap(), expected_step);
        }

        let events = mock.events.lock().unwrap();
        assert!(events.contains(&Event::Wheel(0x278)));
        assert!(events.contains(&Event::Wheel(0x388)));
        assert!(events.contains(&Event::Key(0x148, true, false)));
        assert!(events.contains(&Event::Mouse(0x1000 | 0x8000, 0, 0)));
        assert!(events.contains(&Event::Mouse(0x0002, 0, 0)));

        let _ = fs::remove_dir_all(&dir);
    }
}
