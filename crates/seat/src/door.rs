#[cfg(windows)]
mod win_door {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use seat_core::protocol::{Board, DOOR_PIPE_NAME};
    use seat_win::handle::OwnedHandle;
    use seat_win::pipes::{
        create_named_pipe, read_line, session_of, wait_for_connection, write_line,
    };
    use windows::core::PCWSTR;
    use windows::Win32::System::Threading::{CreateEventW, SetEvent};
    use windows::Win32::System::IO::CancelIoEx;

    pub type CommandHandler = Arc<dyn Fn(&str, u32) + Send + Sync>;

    const WAIT_INFINITE: u32 = 0xFFFF_FFFF;

    pub struct SeatDoor {
        stopping: Arc<AtomicBool>,
        abort_event: Arc<OwnedHandle>,
        listener: Option<JoinHandle<()>>,
    }

    impl SeatDoor {
        pub fn start(owner_sid: String, board: Arc<Board>, command: CommandHandler) -> Self {
            Self::start_named(DOOR_PIPE_NAME, owner_sid, board, command)
        }

        pub fn start_named(
            pipe_name: &str,
            owner_sid: String,
            board: Arc<Board>,
            command: CommandHandler,
        ) -> Self {
            let stopping = Arc::new(AtomicBool::new(false));
            // SAFETY: creates an unnamed manual-reset unsignaled event object.
            let raw_event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
                .expect("CreateEventW for SeatDoor");
            // SAFETY: `raw_event` is an owned event handle returned by `CreateEventW`.
            let abort_event = Arc::new(
                unsafe { OwnedHandle::from_raw(raw_event) }
                    .expect("CreateEventW returned invalid handle"),
            );

            let name = pipe_name.to_string();
            let stop_flag = Arc::clone(&stopping);
            let abort = Arc::clone(&abort_event);
            let listener = thread::spawn(move || {
                listen_loop(&name, &owner_sid, &board, &command, &stop_flag, &abort);
            });

            Self {
                stopping,
                abort_event,
                listener: Some(listener),
            }
        }

        pub fn stop(&mut self) {
            self.stopping.store(true, Ordering::Release);
            // SAFETY: `self.abort_event` is a valid manual-reset event handle.
            unsafe {
                let _ = SetEvent(self.abort_event.as_raw());
            }
            if let Some(handle) = self.listener.take() {
                let _ = handle.join();
            }
        }
    }

    impl Drop for SeatDoor {
        fn drop(&mut self) {
            self.stop();
        }
    }

    fn listen_loop(
        pipe_name: &str,
        owner_sid: &str,
        board: &Arc<Board>,
        command: &CommandHandler,
        stopping: &Arc<AtomicBool>,
        abort_event: &OwnedHandle,
    ) {
        while !stopping.load(Ordering::Acquire) {
            let pipe = match create_named_pipe(pipe_name, owner_sid, false) {
                Ok(p) => p,
                Err(_) => {
                    thread::sleep(Duration::from_millis(200));
                    continue;
                }
            };

            match wait_for_connection(&pipe, WAIT_INFINITE, Some(abort_event.as_raw())) {
                Ok(true) => {
                    let guest = Arc::new(pipe);
                    let guest_board = Arc::clone(board);
                    let guest_cmd = Arc::clone(command);
                    let guest_stop = Arc::clone(stopping);
                    thread::spawn(move || serve(guest, guest_board, guest_cmd, guest_stop));
                }
                Ok(false) => break,
                Err(_) => {
                    thread::sleep(Duration::from_millis(200));
                }
            }
        }
    }

    fn serve(
        pipe: Arc<OwnedHandle>,
        board: Arc<Board>,
        command: CommandHandler,
        stopping: Arc<AtomicBool>,
    ) {
        let session = session_of(&pipe).unwrap_or(0);
        let gone = Arc::new(AtomicBool::new(false));

        let read_pipe = Arc::clone(&pipe);
        let read_gone = Arc::clone(&gone);
        let reader = thread::spawn(move || {
            while let Ok(Some(line)) = read_line(&read_pipe) {
                command(&line, session);
            }
            read_gone.store(true, Ordering::Release);
        });

        let mut seen = 0u64;
        while !gone.load(Ordering::Acquire) && !stopping.load(Ordering::Acquire) {
            if let Some((next_ver, line)) = board.wait_since(seen, Duration::from_millis(1000)) {
                seen = next_ver;
                if write_line(&pipe, &line).is_err() {
                    break;
                }
            }
        }

        // SAFETY: cancels any pending read when the writer exits so `reader` terminates promptly.
        unsafe {
            let _ = CancelIoEx(pipe.as_raw(), None);
        }
        let _ = reader.join();
    }

    #[cfg(test)]
    mod tests {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Mutex;

        use seat_core::protocol::Phase;
        use seat_win::pipes::connect_named_pipe_client;
        use seat_win::session::{current_process_user_sid, current_session_id};

        use super::*;

        #[test]
        fn door_streams_board_and_forwards_commands() {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let pipe_name = format!("seat-door-test-{}-{n}", std::process::id());
            let sid = current_process_user_sid().expect("current_process_user_sid");
            let board = Arc::new(Board::new());
            let received = Arc::new(Mutex::new(Vec::<(String, u32)>::new()));
            let rec_clone = Arc::clone(&received);

            let mut door = SeatDoor::start_named(
                &pipe_name,
                sid,
                Arc::clone(&board),
                Arc::new(move |cmd, sess| {
                    rec_clone.lock().unwrap().push((cmd.to_string(), sess));
                }),
            );

            let client =
                connect_named_pipe_client(&pipe_name, 5000).expect("connect_named_pipe_client");
            let first = read_line(&client).expect("read first").expect("eof");
            assert_eq!(first, "Closed|");

            write_line(&client, "open").expect("write open");
            board.show(Phase::Open, "since 12:34");
            let second = read_line(&client).expect("read second").expect("eof");
            assert_eq!(second, "Open|since 12:34");

            drop(client);
            thread::sleep(Duration::from_millis(50));
            assert_eq!(
                *received.lock().unwrap(),
                vec![("open".to_string(), current_session_id())]
            );
            door.stop();
        }
    }
}

#[cfg(windows)]
pub use win_door::{CommandHandler, SeatDoor};
