use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use seat_core::keymap::InputSink;
use seat_core::protocol::{LinkCommand, LinkEvent, LinkOrder};
use seat_usb::input::SeatInput;
use seat_usb::presence::Presence;
use seat_win::handle::OwnedHandle;
use seat_win::pipes::{connect_named_pipe_client, read_line, write_line};
use windows::Win32::Foundation::BOOL;
use windows::Win32::System::RemoteDesktop::WTSGetChildSessionId;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, SetPriorityClass, SetThreadPriority, HIGH_PRIORITY_CLASS,
    THREAD_PRIORITY_HIGHEST,
};

use crate::client::FreeRdpSession;
use crate::rehearsal;
use crate::{RdpError, RdpOpenParams, RdpSession, SessionInputSink};

const PIPE_CONNECT_TIMEOUT_MS: u32 = 10_000;
const NOBODY_LISTENS: u32 = 0x0002_000c;
const RETRY_LIMIT: Duration = Duration::from_secs(20);
const RETRY_DELAY: Duration = Duration::from_millis(500);
const SESSION_POLL_DELAY: Duration = Duration::from_millis(100);

pub fn run(pipe_name: &str, logs_dir: &Path) -> Result<(), RdpError> {
    let pipe = Arc::new(connect_named_pipe_client(
        pipe_name,
        PIPE_CONNECT_TIMEOUT_MS,
    )?);
    let write_lock = Arc::new(Mutex::new(()));

    let Some(order_line) = read_line(&pipe)? else {
        return Ok(());
    };

    let _presence = Presence::watch()?;
    // SAFETY: `GetCurrentProcess` returns a valid pseudo-handle for this process.
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS).into_bool_ok();
    }

    let order = LinkOrder::from_json(&order_line)?;
    let (width, height) = parse_size(&order.size)?;
    let params = RdpOpenParams {
        log_path: logs_dir.join("link.log"),
        user: order.user.clone(),
        password: order.password.clone(),
        width,
        height,
        scale: order.scale,
        sound: order.sound.clone(),
        tune: order.tune.clone(),
    };

    let session: Arc<dyn RdpSession> = Arc::new(FreeRdpSession::new());
    let started = Instant::now();
    let open_result = loop {
        match session.open(&params) {
            Ok(()) => break Ok(()),
            Err(code) if code == NOBODY_LISTENS && started.elapsed() < RETRY_LIMIT => {
                thread::sleep(RETRY_DELAY);
            }
            Err(code) => break Err(code),
        }
    };

    if let Err(code) = open_result {
        let msg = LinkEvent::Error(format!(
            "Windows did not let {} in, code {:08x}",
            order.user, code
        ))
        .format();
        write_pipe_line(&pipe, &write_lock, &msg);
        return Ok(());
    }

    let inputs: Arc<Mutex<Vec<SeatInput>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let cmd_pipe = Arc::clone(&pipe);
        let cmd_session = Arc::clone(&session);
        let cmd_logs = logs_dir.to_path_buf();
        let cmd_password = order.password;
        let cmd_inputs = Arc::clone(&inputs);
        thread::spawn(move || {
            while let Ok(Some(line)) = read_line(&cmd_pipe) {
                obey(&line, &cmd_password, &cmd_logs, &cmd_session, &cmd_inputs);
            }
            std::process::exit(0);
        });
    }

    {
        let watch_pipe = Arc::clone(&pipe);
        let watch_lock = Arc::clone(&write_lock);
        thread::spawn(move || {
            let id = wait_for_child_session();
            write_pipe_line(&watch_pipe, &watch_lock, &LinkEvent::Session(id).format());
        });
    }

    session.run();
    write_pipe_line(&pipe, &write_lock, &LinkEvent::Lost.format());
    Ok(())
}

fn obey(
    line: &str,
    password: &str,
    logs_dir: &Path,
    session: &Arc<dyn RdpSession>,
    inputs: &Mutex<Vec<SeatInput>>,
) {
    match LinkCommand::parse(line) {
        Some(LinkCommand::Unlock) => {
            rehearsal::unlock_sequence(&**session, password);
        }
        Some(LinkCommand::Devices(ids)) => {
            let sink: Arc<dyn InputSink> = Arc::new(SessionInputSink(Arc::clone(session)));
            let mut guard = inputs.lock().unwrap_or_else(|e| e.into_inner());
            for id in ids {
                guard.push(SeatInput::start(id, logs_dir, Arc::clone(&sink)));
            }
        }
        Some(LinkCommand::See) => {
            session.save_bmp(&logs_dir.join("see.bmp"));
        }
        Some(LinkCommand::Stir(seconds)) => {
            let stir_session = Arc::clone(session);
            thread::spawn(move || {
                elevate_current_thread();
                rehearsal::stir(&*stir_session, seconds);
            });
        }
        Some(LinkCommand::Rehearse) => {
            let reh_session = Arc::clone(session);
            let reh_log = logs_dir.join("rehearsal.log");
            thread::spawn(move || {
                elevate_current_thread();
                rehearsal::play(&*reh_session, &reh_log);
            });
        }
        None => {}
    }
}

fn wait_for_child_session() -> u32 {
    loop {
        let mut id = 0u32;
        // SAFETY: `id` is a valid out-pointer to `u32`.
        let ok = unsafe { WTSGetChildSessionId(&mut id) }.into_bool_ok();
        if ok && id != u32::MAX {
            return id;
        }
        thread::sleep(SESSION_POLL_DELAY);
    }
}

fn write_pipe_line(pipe: &OwnedHandle, lock: &Mutex<()>, line: &str) {
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let _ = write_line(pipe, line);
}

fn elevate_current_thread() {
    // SAFETY: `GetCurrentThread` returns a valid pseudo-handle for the calling thread.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
}

fn parse_size(size: &str) -> Result<(i32, i32), RdpError> {
    let (w_raw, h_raw) = size
        .split_once('x')
        .ok_or_else(|| RdpError::InvalidOrder(format!("invalid size {size:?}")))?;
    if h_raw.contains('x') {
        return Err(RdpError::InvalidOrder(format!("invalid size {size:?}")));
    }
    let width: i32 = w_raw
        .trim()
        .parse()
        .map_err(|_| RdpError::InvalidOrder(format!("invalid size {size:?}")))?;
    let height: i32 = h_raw
        .trim()
        .parse()
        .map_err(|_| RdpError::InvalidOrder(format!("invalid size {size:?}")))?;
    if width <= 0 || height <= 0 {
        return Err(RdpError::InvalidOrder(format!("invalid size {size:?}")));
    }
    Ok((width, height))
}

trait IntoBoolOk {
    fn into_bool_ok(self) -> bool;
}

impl IntoBoolOk for windows::core::Result<()> {
    fn into_bool_ok(self) -> bool {
        self.is_ok()
    }
}

impl IntoBoolOk for BOOL {
    fn into_bool_ok(self) -> bool {
        self.as_bool()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_size_accepts_valid_dimensions_and_rejects_invalid() {
        assert_eq!(parse_size("2560x1440").unwrap(), (2560, 1440));
        assert_eq!(parse_size("1920x1080").unwrap(), (1920, 1080));
        for bad in ["", "1920", "0x1080", "1920x0", "-1x1080", "1x2x3", "axb"] {
            assert!(parse_size(bad).is_err(), "expected error for {bad:?}");
        }
    }
}
