use std::path::Path;

pub const FOREVER_SECONDS: &str = "2592000";

pub fn format_guid_hex(d1: u32, d2: u16, d3: u16, d4: &[u8; 8]) -> String {
    format!(
        "{d1:08x}{d2:04x}{d3:04x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        d4[0], d4[1], d4[2], d4[3], d4[4], d4[5], d4[6], d4[7]
    )
}

pub fn format_arrange_args(what: &str, log_dir: &Path, monitor: &str) -> String {
    let log_path = log_dir.join(format!("{what}.log"));
    format!("{what} \"{}\" 0 \"{monitor}\"", log_path.display())
}

pub fn format_kept_args(kind: &str, log_dir: &Path, extra: Option<&str>) -> String {
    let log_path = log_dir.join(format!("{kind}.log"));
    match extra {
        Some(arg) => format!(
            "{kind} \"{}\" {FOREVER_SECONDS} \"{arg}\"",
            log_path.display()
        ),
        None => format!("{kind} \"{}\" {FOREVER_SECONDS}", log_path.display()),
    }
}

pub fn parse_test_load(what: &str) -> Option<&str> {
    what.split(' ').nth(2)
}

pub fn format_test_eye_args(seen_path: &Path, load: Option<&str>) -> String {
    match load {
        Some(n) => format!("\"{}\" {n} load", seen_path.display()),
        None => format!("\"{}\"", seen_path.display()),
    }
}

pub fn format_restore_summary(values: &[(String, Option<i32>)]) -> String {
    let items: Vec<String> = values
        .iter()
        .map(|(name, val)| match val {
            Some(v) => format!("{name}={v}"),
            None => format!("{name}="),
        })
        .collect();
    format!("restored: {}", items.join(", "))
}

#[cfg(windows)]
mod win_service {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use seat_core::config::SeatConfig;
    use seat_core::log::append_service_line;
    use seat_core::protocol::{Board, DoorCommand, LinkCommand, LinkEvent, LinkOrder, Phase};
    use seat_core::state::Changed;
    use seat_win::handle::OwnedHandle;
    use seat_win::pipes::{
        create_named_pipe, process_of, read_line, wait_for_connection, write_line,
    };
    use seat_win::scm::{run_service as scm_run_service, wake_remote_desktop, ServiceStop};
    use seat_win::session::{
        allow_unlock, children_allowed, disconnected, is_process_running_in_session,
        kill_processes_named, locked, logoff, set_children_allowed, sid_to_string,
        start_in_session, user_sid, ChildProcess,
    };
    use seat_win::{data_dir, dpapi, from_wide, log_dir, program_dir, registry, to_wide, WinError};
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Security::{LookupAccountNameW, PSID, SID_NAME_USE};
    use windows::Win32::System::Com::CoCreateGuid;
    use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    use windows::Win32::System::SystemInformation::{
        ComputerNameNetBIOS, GetComputerNameExW, GetLocalTime,
    };
    use windows::Win32::System::IO::CancelIoEx;

    use crate::door::SeatDoor;

    use super::{
        format_arrange_args, format_guid_hex, format_kept_args, format_restore_summary,
        format_test_eye_args, parse_test_load,
    };

    const NOT_FOUND_EXIT: u32 = 3;
    static NOTE_LOCK: Mutex<()> = Mutex::new(());

    #[derive(Debug)]
    pub enum SeatError {
        Cancelled,
        Message(String),
    }

    impl SeatError {
        fn msg(m: impl Into<String>) -> Self {
            Self::Message(m.into())
        }
    }

    impl std::fmt::Display for SeatError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::Cancelled => f.write_str("cancelled"),
                Self::Message(m) => f.write_str(m),
            }
        }
    }

    impl From<WinError> for SeatError {
        fn from(e: WinError) -> Self {
            Self::Message(e.to_string())
        }
    }

    impl From<seat_usb::UsbError> for SeatError {
        fn from(e: seat_usb::UsbError) -> Self {
            Self::Message(e.to_string())
        }
    }

    impl From<seat_core::config::ConfigError> for SeatError {
        fn from(e: seat_core::config::ConfigError) -> Self {
            Self::Message(e.to_string())
        }
    }

    impl From<seat_core::state::StateError> for SeatError {
        fn from(e: seat_core::state::StateError) -> Self {
            Self::Message(e.to_string())
        }
    }

    impl From<std::io::Error> for SeatError {
        fn from(e: std::io::Error) -> Self {
            Self::Message(e.to_string())
        }
    }

    struct Files {
        data: PathBuf,
        log: PathBuf,
        bin: PathBuf,
        changed: PathBuf,
    }

    impl Files {
        fn resolve() -> Self {
            let data = data_dir();
            let log = log_dir();
            let bin = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
                .unwrap_or_else(program_dir);
            let changed = data.join("changed.json");
            Self {
                data,
                log,
                bin,
                changed,
            }
        }

        fn config(&self) -> Result<SeatConfig, SeatError> {
            Ok(SeatConfig::read(&self.data.join("seat.json"))?)
        }

        fn password(&self) -> Result<String, SeatError> {
            let cipher = fs::read(self.data.join("secret"))?;
            let plain = dpapi::unprotect_machine(&cipher)?;
            String::from_utf8(plain).map_err(|e| SeatError::msg(e.to_string()))
        }

        fn changed(&self) -> Result<Option<Changed>, SeatError> {
            Ok(Changed::read(&self.changed)?)
        }

        fn forget(&self) -> Result<(), SeatError> {
            Ok(Changed::forget(&self.changed)?)
        }

        fn remember(&self, what: &Changed) -> Result<(), SeatError> {
            Ok(what.write_atomic(&self.changed)?)
        }

        fn note(&self, text: &str) {
            let _guard = NOTE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _ = append_service_line(&self.data.join("service.log"), text);
        }
    }

    fn new_guid_hex() -> Result<String, SeatError> {
        // SAFETY: `CoCreateGuid` takes no pointers and returns a fresh GUID.
        let guid =
            unsafe { CoCreateGuid() }.map_err(|e| SeatError::msg(format!("CoCreateGuid: {e}")))?;
        Ok(format_guid_hex(
            guid.data1,
            guid.data2,
            guid.data3,
            &guid.data4,
        ))
    }

    fn computer_name() -> String {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        // SAFETY: `buf` has capacity `len` wide characters.
        let res =
            unsafe { GetComputerNameExW(ComputerNameNetBIOS, PWSTR(buf.as_mut_ptr()), &mut len) };
        if res.is_ok() {
            from_wide(&buf[..len as usize])
        } else {
            String::new()
        }
    }

    fn local_hh_mm() -> String {
        // SAFETY: `GetLocalTime` returns the current local system time.
        let t = unsafe { GetLocalTime() };
        format!("{:02}:{:02}", t.wHour, t.wMinute)
    }

    fn resolve_local_user_sid(username: &str) -> Result<String, SeatError> {
        let comp = computer_name();
        let account = if comp.is_empty() {
            username.to_string()
        } else {
            format!("{comp}\\{username}")
        };
        let account_w = to_wide(&account);
        let mut sid_size = 0u32;
        let mut dom_size = 0u32;
        let mut sid_use = SID_NAME_USE::default();
        // SAFETY: queries required buffer sizes for `LookupAccountNameW`.
        let _ = unsafe {
            LookupAccountNameW(
                PCWSTR::null(),
                PCWSTR(account_w.as_ptr()),
                PSID::default(),
                &mut sid_size,
                PWSTR::null(),
                &mut dom_size,
                &mut sid_use,
            )
        };
        if sid_size == 0 {
            return Err(SeatError::msg(format!(
                "Account {account} not found: {}",
                WinError::last("LookupAccountNameW")
            )));
        }

        let words = (sid_size as usize).div_ceil(std::mem::size_of::<u64>());
        let mut sid_buf = vec![0u64; words];
        let mut dom_buf = vec![0u16; dom_size.max(1) as usize];
        let psid = PSID(sid_buf.as_mut_ptr().cast());
        // SAFETY: `sid_buf` is 8-byte aligned and sized >= `sid_size`; `dom_buf` >= `dom_size`.
        unsafe {
            LookupAccountNameW(
                PCWSTR::null(),
                PCWSTR(account_w.as_ptr()),
                psid,
                &mut sid_size,
                PWSTR(dom_buf.as_mut_ptr()),
                &mut dom_size,
                &mut sid_use,
            )
        }
        .map_err(|e| SeatError::msg(format!("LookupAccountNameW({account}): {e}")))?;

        // SAFETY: `psid` was populated by `LookupAccountNameW`.
        unsafe { sid_to_string(psid) }.map_err(SeatError::from)
    }

    struct Link {
        pipe: Arc<OwnedHandle>,
        process: ChildProcess,
        write_lock: Mutex<()>,
        problem: Arc<Mutex<Option<String>>>,
        session: Arc<AtomicI64>,
        lost: Arc<AtomicBool>,
        reader: Option<JoinHandle<()>>,
    }

    impl Link {
        fn new(owner: u32, files: &Files) -> Result<Self, SeatError> {
            let name = format!("seat-link-{}", new_guid_hex()?);
            let owner_sid = user_sid(owner)?
                .ok_or_else(|| SeatError::msg(format!("Owner session {owner} has no user")))?;
            let pipe = create_named_pipe(&name, &owner_sid, true)?;
            let args = format!("link {name} \"{}\"", files.log.display());
            let process = start_in_session(owner, &files.bin.join("Seat.exe"), &args)?;

            let connected = wait_for_connection(&pipe, 15_000, None)?;
            if !connected {
                process.kill();
                return Err(SeatError::msg("The link process did not start"));
            }
            if process_of(&pipe).unwrap_or(0) != process.pid() {
                process.kill();
                return Err(SeatError::msg(
                    "Another program answered instead of the link process",
                ));
            }

            Ok(Self {
                pipe: Arc::new(pipe),
                process,
                write_lock: Mutex::new(()),
                problem: Arc::new(Mutex::new(None)),
                session: Arc::new(AtomicI64::new(-1)),
                lost: Arc::new(AtomicBool::new(false)),
                reader: None,
            })
        }

        fn connect(&mut self, seat: &SeatConfig, password: &str) -> Result<(), SeatError> {
            let order = LinkOrder {
                user: seat.user.clone(),
                password: password.to_string(),
                size: seat.size.clone(),
                scale: seat.scale,
                sound: seat.sound_or_empty().to_string(),
                tune: seat.tune.clone(),
            };
            let json = order
                .to_json()
                .map_err(|e| SeatError::msg(format!("serialize LinkOrder: {e}")))?;
            {
                let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
                write_line(&self.pipe, &json)?;
            }

            let pipe = Arc::clone(&self.pipe);
            let problem = Arc::clone(&self.problem);
            let session = Arc::clone(&self.session);
            let lost = Arc::clone(&self.lost);

            let reader = thread::spawn(move || {
                while let Ok(Some(line)) = read_line(&pipe) {
                    match LinkEvent::parse(&line) {
                        Some(LinkEvent::Session(id)) => {
                            session.store(i64::from(id), Ordering::Release);
                        }
                        Some(LinkEvent::Error(msg)) => {
                            *problem.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg);
                        }
                        Some(LinkEvent::Lost) => {
                            lost.store(true, Ordering::Release);
                        }
                        None => {}
                    }
                }
                lost.store(true, Ordering::Release);
            });

            self.reader = Some(reader);
            Ok(())
        }

        fn tell(&self, what: &str) {
            let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
            let _ = write_line(&self.pipe, what);
        }

        fn lost(&self) -> bool {
            self.lost.load(Ordering::Acquire) || !self.process.alive()
        }

        fn problem(&self) -> Option<String> {
            self.problem
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }

        fn inside(&self) -> Option<u32> {
            let id = self.session.load(Ordering::Acquire);
            if id < 0 {
                None
            } else {
                Some(id as u32)
            }
        }

        fn close(&mut self) {
            self.process.kill();
            // SAFETY: cancels any pending read on `self.pipe` so `reader` exits cleanly.
            unsafe {
                let _ = CancelIoEx(self.pipe.as_raw(), None);
            }
            if let Some(handle) = self.reader.take() {
                let _ = handle.join();
            }
        }
    }

    impl Drop for Link {
        fn drop(&mut self) {
            self.close();
        }
    }

    struct Kept {
        session: u32,
        exe: String,
        arguments: String,
        bin_dir: PathBuf,
        process: Option<ChildProcess>,
        next: Option<Instant>,
    }

    impl Kept {
        fn start_new(
            session: u32,
            exe: &str,
            arguments: String,
            files: &Files,
        ) -> Result<Self, SeatError> {
            let mut item = Self {
                session,
                exe: exe.to_string(),
                arguments,
                bin_dir: files.bin.clone(),
                process: None,
                next: None,
            };
            item.start(files)?;
            Ok(item)
        }

        fn start(&mut self, files: &Files) -> Result<(), SeatError> {
            let proc =
                start_in_session(self.session, &self.bin_dir.join(&self.exe), &self.arguments)?;
            files.note(&format!(
                "{} pid {} in session {}",
                self.exe,
                proc.pid(),
                self.session
            ));
            self.process = Some(proc);
            self.next = None;
            Ok(())
        }

        fn check(&mut self, files: &Files) -> Result<(), SeatError> {
            if self.process.as_ref().is_some_and(ChildProcess::alive) {
                return Ok(());
            }
            match self.next {
                None => {
                    let pid = self.process.as_ref().map_or(0, ChildProcess::pid);
                    files.note(&format!("{} pid {} ended", self.exe, pid));
                    self.next = Some(Instant::now() + Duration::from_secs(1));
                }
                Some(due) if Instant::now() >= due => {
                    self.start(files)?;
                }
                Some(_) => {}
            }
            Ok(())
        }

        fn kill(&mut self) {
            if let Some(p) = &self.process {
                p.kill();
            }
        }
    }

    #[derive(Default)]
    struct CommandQueue {
        asked: Option<String>,
        owner: u32,
    }

    struct Signal {
        queue: Mutex<CommandQueue>,
        wake: Condvar,
        stop: ServiceStop,
    }

    impl Signal {
        fn new(stop: ServiceStop) -> Self {
            Self {
                queue: Mutex::new(CommandQueue::default()),
                wake: Condvar::new(),
                stop,
            }
        }

        fn push(&self, what: &str, session: u32, files: &Files) {
            if DoorCommand::parse(what).is_none() {
                return;
            }
            files.note(&format!("{what} asked from session {session}"));
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            if what == "open" {
                q.owner = session;
            }
            q.asked = Some(what.to_string());
            self.wake.notify_all();
        }

        fn wait_and_take(&self, timeout: Duration) -> (Option<String>, u32) {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            if q.asked.is_none() && !self.stop.is_stopping() {
                let (next_q, _) = self
                    .wake
                    .wait_timeout(q, timeout)
                    .unwrap_or_else(|e| e.into_inner());
                q = next_q;
            }
            (q.asked.take(), q.owner)
        }

        fn take_close_if_asked(&self) -> bool {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            if q.asked.as_deref() == Some("close") {
                q.asked = None;
                true
            } else {
                false
            }
        }
    }

    pub struct SeatController {
        board: Arc<Board>,
        files: Files,
        signal: Signal,
    }

    impl SeatController {
        pub fn new(board: Arc<Board>, stop: ServiceStop) -> Self {
            Self {
                board,
                files: Files::resolve(),
                signal: Signal::new(stop),
            }
        }

        pub fn command(&self, what: &str, session: u32) {
            self.signal.push(what, session, &self.files);
        }

        pub fn run(&self) {
            let mut runtime = SeatRuntime::new(Arc::clone(&self.board), &self.files, &self.signal);
            runtime.run();
        }
    }

    struct SeatRuntime<'a> {
        board: Arc<Board>,
        files: &'a Files,
        signal: &'a Signal,
        kept: Vec<Kept>,
        owner: u32,
        inside: u32,
        link: Option<Link>,
        open: bool,
        returned: Option<Instant>,
        knocked: Option<Instant>,
        knocks: u32,
    }

    impl<'a> SeatRuntime<'a> {
        fn new(board: Arc<Board>, files: &'a Files, signal: &'a Signal) -> Self {
            Self {
                board,
                files,
                signal,
                kept: Vec::new(),
                owner: 0,
                inside: 0,
                link: None,
                open: false,
                returned: None,
                knocked: None,
                knocks: 0,
            }
        }

        fn run(&mut self) {
            self.guard(|s| {
                kill_processes_named(&["SeatInput", "seatview"])?;
                s.restore()
            });

            while !self.signal.stop.is_stopping() {
                let (mut now, req_owner) = self.signal.wait_and_take(Duration::from_millis(500));
                if self.signal.stop.is_stopping() {
                    break;
                }
                if now.as_deref() == Some("see") && self.open {
                    if let Some(link) = &self.link {
                        link.tell("see");
                    }
                    now = None;
                }
                if now.as_deref() == Some("open") && !self.open {
                    self.owner = req_owner;
                    self.guard(Self::open);
                } else if now.as_deref() == Some("close") {
                    self.guard(|s| s.close(""));
                } else if self.open {
                    match now.as_deref() {
                        Some(cmd) if cmd.starts_with("test") => {
                            self.guard(|s| s.test(cmd));
                        }
                        _ => self.guard(Self::check),
                    }
                }
            }

            if self.open {
                self.guard(|s| s.close(""));
            }
        }

        fn guard<F>(&mut self, work: F)
        where
            F: FnOnce(&mut Self) -> Result<(), SeatError>,
        {
            if let Err(err) = work(self) {
                let mut text = match err {
                    SeatError::Cancelled => {
                        self.files.note("cancelled");
                        String::new()
                    }
                    SeatError::Message(msg) => {
                        self.files.note(&format!("FAILED {msg}"));
                        msg
                    }
                };
                if let Err(worse) = self.close(&text) {
                    let w = worse.to_string();
                    self.files.note(&format!("FAILED to close: {w}"));
                    text = w;
                }
                let phase = if text.is_empty() {
                    Phase::Closed
                } else {
                    Phase::Failed
                };
                self.board.show(phase, &text);
            }
        }

        fn until<F>(&self, mut ready: F, seconds: u64, otherwise: &str) -> Result<(), SeatError>
        where
            F: FnMut() -> Result<bool, SeatError>,
        {
            let deadline = Instant::now() + Duration::from_secs(seconds);
            while !ready()? {
                if self.signal.stop.is_stopping() || self.signal.take_close_if_asked() {
                    return Err(SeatError::Cancelled);
                }
                if let Some(link) = &self.link {
                    if let Some(problem) = link.problem() {
                        return Err(SeatError::Message(problem));
                    }
                    if link.lost() {
                        return Err(SeatError::msg(format!(
                            "{otherwise}: the connection to the seat was lost"
                        )));
                    }
                }
                if Instant::now() > deadline {
                    return Err(SeatError::msg(format!("{otherwise} within {seconds} s")));
                }
                thread::sleep(Duration::from_millis(100));
            }
            Ok(())
        }

        fn step(&self, text: &str) {
            self.files.note(text);
            self.board.show(Phase::Opening, text);
        }

        fn open(&mut self) -> Result<(), SeatError> {
            self.step("Looking for the monitor");
            if self.files.changed()?.is_some() {
                self.restore()?;
            }
            let seat = self.files.config()?;
            let who = resolve_local_user_sid(&seat.user)?;

            if let Ok(entries) = fs::read_dir(&self.files.log) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("log"))
                    {
                        let _ = fs::remove_file(path);
                    }
                }
            }

            let mut link = Link::new(self.owner, self.files)?;

            let mut changed = Changed {
                owner: self.owner,
                children: children_allowed(),
                boot: registry::boot_id(),
                devices: seat.devices.clone(),
                settings: registry::snapshot_wanted()?,
                session: 0,
            };
            self.files.remember(&changed)?;
            registry::apply_wanted()?;
            set_children_allowed(true)?;

            let answer = Self::arrange("apart", self.owner, &seat.monitor, self.files)?;
            if answer != 0 {
                let msg = if answer == NOT_FOUND_EXIT {
                    format!("Monitor {} not found. Is it on?", seat.monitor)
                } else {
                    format!("Windows did not give up monitor {}", seat.monitor)
                };
                return Err(SeatError::Message(msg));
            }

            self.step(&format!("Signing in as {}", seat.user));
            allow_unlock(&who)?;
            wake_remote_desktop()?;
            let password = self.files.password()?;
            link.connect(&seat, &password)?;
            self.link = Some(link);

            self.until(
                || Ok(self.link.as_ref().is_some_and(|l| l.inside().is_some())),
                60,
                &format!("Windows did not let {} in", seat.user),
            )?;

            let inside = self
                .link
                .as_ref()
                .and_then(Link::inside)
                .ok_or_else(|| SeatError::msg("missing child session id"))?;
            self.inside = inside;

            self.until(
                || Ok(user_sid(inside)?.is_some()),
                20,
                &format!("{} did not finish signing in", seat.user),
            )?;
            if user_sid(inside)?.as_deref() != Some(who.as_str()) {
                return Err(SeatError::msg("The wrong user is in the second seat"));
            }
            changed.session = inside;
            self.files.remember(&changed)?;

            self.step("Waiting for the desktop");
            self.until(
                || Ok(is_process_running_in_session("explorer", inside)?),
                120,
                &format!(
                    concat!(
                        "The desktop did not appear. If {} has never signed in on this PC, ",
                        "do it once the normal way and sign out"
                    ),
                    seat.user
                ),
            )?;

            self.step("Taking the mouse and keyboard");
            for d in &seat.devices {
                seat_usb::driver::take(d)?;
            }

            self.step("Starting input and picture");
            if let Some(link) = &self.link {
                link.tell(&LinkCommand::Devices(seat.devices.clone()).format());
            }

            self.kept.push(Kept::start_new(
                inside,
                "seatview.exe",
                format_kept_args("send", &self.files.log, None),
                self.files,
            )?);
            self.kept.push(Kept::start_new(
                self.owner,
                "seatview.exe",
                format_kept_args("show", &self.files.log, Some(&seat.monitor)),
                self.files,
            )?);
            if seat.own_sound() {
                self.kept.push(Kept::start_new(
                    self.owner,
                    "seatview.exe",
                    format_kept_args("speak", &self.files.log, Some(seat.sound_or_empty())),
                    self.files,
                )?);
                self.kept.push(Kept::start_new(
                    inside,
                    "seatview.exe",
                    format_kept_args("hear", &self.files.log, None),
                    self.files,
                )?);
            }

            self.open = true;
            self.files
                .note(&format!("open in session {} on {}", inside, seat.monitor));
            self.board
                .show(Phase::Open, &format!("since {}", local_hh_mm()));
            Ok(())
        }

        fn test(&self, what: &str) -> Result<(), SeatError> {
            let seen = self.files.log.join("eye.log");
            let _ = fs::remove_file(&seen);
            let load = parse_test_load(what);
            let args = format_test_eye_args(&seen, load);
            let _ = start_in_session(self.inside, &self.files.bin.join("seateye.exe"), &args)?;
            for _ in 0..100 {
                if seen.exists() {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            thread::sleep(Duration::from_millis(1500));
            if let Some(link) = &self.link {
                match load {
                    None => link.tell("rehearse"),
                    Some(n) => link.tell(&format!("stir {n}")),
                }
            }
            Ok(())
        }

        fn check(&mut self) -> Result<(), SeatError> {
            let lost = self.link.as_ref().is_none_or(Link::lost);
            if !lost {
                for k in &mut self.kept {
                    k.check(self.files)?;
                }
                self.unlock();
                return Ok(());
            }

            self.files.note("link lost");
            let deadline = Instant::now() + Duration::from_secs(5);
            while !disconnected(self.inside)
                && user_sid(self.inside)?.is_some()
                && Instant::now() < deadline
            {
                thread::sleep(Duration::from_millis(100));
            }

            if !disconnected(self.inside) {
                self.close("the session ended by itself")?;
            } else if self
                .returned
                .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
            {
                self.close("the connection keeps dropping")?;
            } else {
                self.return_link()?;
            }
            Ok(())
        }

        fn unlock(&mut self) {
            const TRIES: u32 = 3;
            if !locked(self.inside) {
                if self.knocks > 0 {
                    self.files.note("unlocked");
                }
                self.knocks = 0;
                return;
            }
            if self.knocks == TRIES
                || self
                    .knocked
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(6))
            {
                return;
            }
            self.knocks += 1;
            self.knocked = Some(Instant::now());
            self.files.note(&format!("locked, try {}", self.knocks));
            if let Some(link) = &self.link {
                link.tell("unlock");
            }
        }

        fn return_link(&mut self) -> Result<(), SeatError> {
            self.step("Connection lost, going back");
            let seat = self.files.config()?;
            let password = self.files.password()?;
            let deadline = Instant::now() + Duration::from_secs(60);

            for log in ["link", "freerdp"] {
                let src = self.files.log.join(format!("{log}.log"));
                let dst = self.files.log.join(format!("{log}.lost.log"));
                if src.exists() {
                    fs::copy(&src, &dst)?;
                }
            }

            loop {
                if let Some(mut old_link) = self.link.take() {
                    old_link.close();
                }
                let attempt = (|| -> Result<(), SeatError> {
                    wake_remote_desktop()?;
                    let mut fresh = Link::new(self.owner, self.files)?;
                    fresh.connect(&seat, &password)?;
                    self.link = Some(fresh);
                    self.until(
                        || Ok(self.link.as_ref().is_some_and(|l| l.inside().is_some())),
                        20,
                        &format!("Windows did not let {} in", seat.user),
                    )
                })();
                match attempt {
                    Ok(()) => break,
                    Err(SeatError::Cancelled) => return Err(SeatError::Cancelled),
                    Err(SeatError::Message(msg)) => {
                        self.files.note(&format!("no way back yet: {msg}"));
                        if Instant::now() > deadline {
                            return Err(SeatError::Message(msg));
                        }
                        thread::sleep(Duration::from_millis(1000));
                    }
                }
            }

            if self.link.as_ref().and_then(Link::inside) != Some(self.inside) {
                return Err(SeatError::msg("The old session did not come back"));
            }
            if let Some(link) = &self.link {
                link.tell(&LinkCommand::Devices(seat.devices).format());
            }
            self.returned = Some(Instant::now());
            self.knocks = 0;
            self.files.note(&format!("back in session {}", self.inside));
            self.board
                .show(Phase::Open, &format!("again since {}", local_hh_mm()));
            Ok(())
        }

        fn close(&mut self, why: &str) -> Result<(), SeatError> {
            self.board.show(Phase::Closing, "");
            self.open = false;
            for k in &mut self.kept {
                k.kill();
            }
            self.kept.clear();
            if let Some(mut link) = self.link.take() {
                link.close();
            }
            self.restore()?;
            self.files.note(&if why.is_empty() {
                "closed".to_string()
            } else {
                format!("closed: {why}")
            });
            self.board.show(Phase::Closed, why);
            Ok(())
        }

        fn arrange(what: &str, owner: u32, monitor: &str, files: &Files) -> Result<u32, SeatError> {
            let args = format_arrange_args(what, &files.log, monitor);
            let work = start_in_session(owner, &files.bin.join("seatview.exe"), &args)?;
            for _ in 0..100 {
                if !work.alive() {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            Ok(work.exit_code()?)
        }

        fn restore(&self) -> Result<(), SeatError> {
            let Some(mut was) = self.files.changed()? else {
                return Ok(());
            };
            let current_boot = registry::boot_id();
            if was.session != 0 && was.boot == current_boot && user_sid(was.session)?.is_some() {
                logoff(was.session);
                for _ in 0..200 {
                    if user_sid(was.session)?.is_none() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
            if was.owner != 0 && was.boot == current_boot && user_sid(was.owner)?.is_some() {
                let _ = Self::arrange("back", was.owner, "", self.files)?;
            }

            was.session = 0;
            was.owner = 0;
            let mut stuck = Vec::new();
            for d in &was.devices {
                if let Err(e) = seat_usb::driver::give(d) {
                    self.files.note(&format!("{d} did not return: {e}"));
                    stuck.push(d.clone());
                }
            }

            registry::restore_settings(&was.settings)?;
            if !was.children {
                set_children_allowed(false)?;
            }

            if !stuck.is_empty() {
                was.devices = stuck.clone();
                self.files.remember(&was)?;
                return Err(SeatError::msg(format!(
                    "Windows did not take back: {}. Check the cable and close the seat again",
                    stuck.join(", ")
                )));
            }

            self.files.forget()?;
            let current_vals: Vec<(String, Option<i32>)> = was
                .settings
                .iter()
                .map(|s| {
                    let cur = registry::read_dword(HKEY_LOCAL_MACHINE, &s.path, &s.name)
                        .ok()
                        .flatten()
                        .map(|v| v as i32);
                    (s.name.clone(), cur)
                })
                .collect();
            self.files.note(&format_restore_summary(&current_vals));
            Ok(())
        }
    }

    pub fn run_service(owner_sid: &str) -> Result<(), SeatError> {
        let owner_sid = owner_sid.to_string();
        scm_run_service("Seat", move |stop| {
            let board = Arc::new(Board::new());
            let seat = Arc::new(SeatController::new(Arc::clone(&board), stop));
            let door_seat = Arc::clone(&seat);
            let mut door = SeatDoor::start(
                owner_sid,
                board,
                Arc::new(move |cmd, sess| door_seat.command(cmd, sess)),
            );
            seat.run();
            door.stop();
        })?;
        Ok(())
    }
}

#[cfg(windows)]
pub use win_service::run_service;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_guid_and_worker_arguments() {
        let g = format_guid_hex(
            0x0102_0304,
            0x0506,
            0x0708,
            &[0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10],
        );
        assert_eq!(g, "0102030405060708090a0b0c0d0e0f10");
        assert_eq!(g.len(), 32);

        let log_dir = Path::new("logs");
        let apart_log = log_dir.join("apart.log");
        let send_log = log_dir.join("send.log");
        let show_log = log_dir.join("show.log");
        let eye_log = log_dir.join("eye.log");
        assert_eq!(
            format_arrange_args("apart", log_dir, "AOC2790"),
            format!("apart \"{}\" 0 \"AOC2790\"", apart_log.display())
        );
        assert_eq!(
            format_kept_args("send", log_dir, None),
            format!("send \"{}\" 2592000", send_log.display())
        );
        assert_eq!(
            format_kept_args("show", log_dir, Some("AOC2790")),
            format!("show \"{}\" 2592000 \"AOC2790\"", show_log.display())
        );
        assert_eq!(parse_test_load("test"), None);
        assert_eq!(parse_test_load("test load 250"), Some("250"));
        assert_eq!(
            format_test_eye_args(&eye_log, None),
            format!("\"{}\"", eye_log.display())
        );
        assert_eq!(
            format_test_eye_args(&eye_log, Some("250")),
            format!("\"{}\" 250 load", eye_log.display())
        );
        assert_eq!(
            format_restore_summary(&[
                ("DWMFRAMEINTERVAL".to_string(), None),
                ("PromptOnSecureDesktop".to_string(), Some(1)),
            ]),
            "restored: DWMFRAMEINTERVAL=, PromptOnSecureDesktop=1"
        );
    }
}
