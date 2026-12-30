use std::thread;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_PIPE_BUSY,
    ERROR_PIPE_CONNECTED, FALSE, HANDLE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_FIRST_PIPE_INSTANCE,
    FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_SHARE_MODE, FILE_WRITE_ATTRIBUTES,
    FILE_WRITE_DATA, FILE_WRITE_EA, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_ANONYMOUS,
    SECURITY_SQOS_PRESENT,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeClientSessionId,
    WaitNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForMultipleObjects};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use crate::handle::{OwnedHandle, SecDescGuard};
use crate::{to_wide, IntoWinResult, WinError};

const PIPE_BUFFER_SIZE: u32 = 4096;
const MAX_PIPE_INSTANCES: u32 = 32;
// Matches the owner ACE in `pipe_security_sddl` (0x0012019b) without
// `FILE_CREATE_PIPE_INSTANCE` (0x4), which `GENERIC_WRITE` implicitly requests.
const PIPE_CLIENT_ACCESS: u32 =
    FILE_GENERIC_READ.0 | FILE_WRITE_DATA.0 | FILE_WRITE_ATTRIBUTES.0 | FILE_WRITE_EA.0;

/// Returns the SDDL string used for `\\.\pipe\seat` and `\\.\pipe\seat-link-*`.
pub fn pipe_security_sddl(owner_sid: &str) -> String {
    format!("D:(D;;GA;;;NU)(A;;GA;;;SY)(A;;0x0012019b;;;{owner_sid})")
}

fn pipe_full_name(name: &str) -> String {
    if name.starts_with(r"\\.\pipe\") {
        name.to_string()
    } else {
        format!(r"\\.\pipe\{name}")
    }
}

fn create_named_pipe_with_sddl(
    name: &str,
    sddl: &str,
    first_instance: bool,
) -> Result<OwnedHandle, WinError> {
    let pipe_path = pipe_full_name(name);
    let pipe_w = to_wide(&pipe_path);
    let sddl_w = to_wide(sddl);

    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `sddl_w` is NUL-terminated; `sd` is freed via `SecDescGuard`.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl_w.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .map_err(|e| WinError::api("ConvertStringSecurityDescriptorToSecurityDescriptorW", e))?;
    }
    // SAFETY: `sd` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
    let _sd_guard = unsafe { SecDescGuard::from_raw(sd) }
        .ok_or_else(|| WinError::msg("Failed to allocate pipe security descriptor"))?;

    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: FALSE,
    };

    let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first_instance {
        open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let pipe_mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;

    // SAFETY: `pipe_w` is NUL-terminated and `sa.lpSecurityDescriptor` stays valid for the call.
    let raw = unsafe {
        CreateNamedPipeW(
            PCWSTR(pipe_w.as_ptr()),
            open_mode,
            pipe_mode,
            MAX_PIPE_INSTANCES,
            PIPE_BUFFER_SIZE,
            PIPE_BUFFER_SIZE,
            0,
            Some(&sa),
        )
    };
    // SAFETY: `raw` is an owned pipe handle or `INVALID_HANDLE_VALUE`.
    unsafe { OwnedHandle::from_raw(raw) }
        .ok_or_else(|| WinError::last(format!("CreateNamedPipeW({pipe_path})")))
}

pub fn create_named_pipe(
    name: &str,
    owner_sid: &str,
    first_instance: bool,
) -> Result<OwnedHandle, WinError> {
    create_named_pipe_with_sddl(name, &pipe_security_sddl(owner_sid), first_instance)
}

fn create_manual_event() -> Result<OwnedHandle, WinError> {
    // SAFETY: creates an unnamed manual-reset unsignaled event object.
    let raw = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
        .map_err(|e| WinError::api("CreateEventW", e))?;
    // SAFETY: `raw` is a newly created event handle.
    unsafe { OwnedHandle::from_raw(raw) }
        .ok_or_else(|| WinError::msg("CreateEventW returned invalid handle"))
}

/// Waits asynchronously for a client to connect to `pipe`, optionally aborting on `abort_event`.
/// Returns `Ok(true)` if connected, `Ok(false)` on timeout or abort.
pub fn wait_for_connection(
    pipe: &OwnedHandle,
    timeout_ms: u32,
    abort_event: Option<HANDLE>,
) -> Result<bool, WinError> {
    let event = create_manual_event()?;
    let mut overlapped = OVERLAPPED {
        hEvent: event.as_raw(),
        ..Default::default()
    };

    // SAFETY: `pipe` is opened with `FILE_FLAG_OVERLAPPED`; `overlapped` outlives any pending I/O.
    let res = unsafe { ConnectNamedPipe(pipe.as_raw(), Some(&mut overlapped)) };
    match res {
        Ok(()) => Ok(true),
        Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => Ok(true),
        Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
            let mut handles = [event.as_raw(), HANDLE::default()];
            let slice = if let Some(abort) = abort_event {
                handles[1] = abort;
                &handles[..2]
            } else {
                &handles[..1]
            };

            // SAFETY: all handles in `slice` are valid kernel handles.
            let wait = unsafe { WaitForMultipleObjects(slice, false, timeout_ms) };
            if wait.0 == WAIT_OBJECT_0.0 {
                let mut transferred = 0u32;
                // SAFETY: `overlapped` completed via `event`.
                unsafe { GetOverlappedResult(pipe.as_raw(), &overlapped, &mut transferred, false) }
                    .map_err(|err| WinError::api("GetOverlappedResult(ConnectNamedPipe)", err))?;
                Ok(true)
            } else if wait == WAIT_TIMEOUT
                || (abort_event.is_some() && wait.0 == WAIT_OBJECT_0.0 + 1)
            {
                // SAFETY: cancel pending I/O and wait for completion before `overlapped` drops.
                unsafe {
                    let _ = CancelIoEx(pipe.as_raw(), Some(&overlapped)).into_win_result();
                    let mut dummy = 0u32;
                    let _ = GetOverlappedResult(pipe.as_raw(), &overlapped, &mut dummy, true);
                }
                Ok(false)
            } else if wait == WAIT_FAILED {
                let err = WinError::last("WaitForMultipleObjects(ConnectNamedPipe)");
                // SAFETY: drain pending overlapped operation before `overlapped` drops.
                unsafe {
                    let _ = CancelIoEx(pipe.as_raw(), Some(&overlapped)).into_win_result();
                    let mut dummy = 0u32;
                    let _ = GetOverlappedResult(pipe.as_raw(), &overlapped, &mut dummy, true);
                }
                Err(err)
            } else {
                // SAFETY: drain pending overlapped operation before `overlapped` drops.
                unsafe {
                    let _ = CancelIoEx(pipe.as_raw(), Some(&overlapped)).into_win_result();
                    let mut dummy = 0u32;
                    let _ = GetOverlappedResult(pipe.as_raw(), &overlapped, &mut dummy, true);
                }
                Ok(false)
            }
        }
        Err(e) => Err(WinError::api("ConnectNamedPipe", e)),
    }
}

/// Connects to an existing named pipe as a client with `FILE_FLAG_OVERLAPPED`.
pub fn connect_named_pipe_client(name: &str, timeout_ms: u32) -> Result<OwnedHandle, WinError> {
    let pipe_path = pipe_full_name(name);
    let pipe_w = to_wide(&pipe_path);
    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    let flags = FILE_FLAGS_AND_ATTRIBUTES(
        FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_ANONYMOUS.0,
    );

    loop {
        // SAFETY: `pipe_w` is NUL-terminated.
        let res = unsafe {
            CreateFileW(
                PCWSTR(pipe_w.as_ptr()),
                PIPE_CLIENT_ACCESS,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                flags,
                None,
            )
        };

        match res {
            Ok(raw) => {
                // SAFETY: `raw` is an owned client pipe handle.
                return unsafe { OwnedHandle::from_raw(raw) }
                    .ok_or_else(|| WinError::msg(format!("CreateFileW({pipe_path}) invalid")));
            }
            Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(WinError::api(format!("CreateFileW({pipe_path})"), e));
                }
                let rem_ms = deadline
                    .saturating_duration_since(now)
                    .as_millis()
                    .min(u128::from(u32::MAX)) as u32;
                // SAFETY: `pipe_w` is NUL-terminated.
                let _ = unsafe { WaitNamedPipeW(PCWSTR(pipe_w.as_ptr()), rem_ms.max(1)) };
            }
            Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => {
                if Instant::now() >= deadline {
                    return Err(WinError::api(format!("CreateFileW({pipe_path})"), e));
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(WinError::api(format!("CreateFileW({pipe_path})"), e)),
        }
    }
}

/// Writes `line` followed by `\n` over an overlapped pipe handle.
pub fn write_line(pipe: &OwnedHandle, line: &str) -> Result<(), WinError> {
    let mut buf = Vec::with_capacity(line.len() + 1);
    buf.extend_from_slice(line.as_bytes());
    buf.push(b'\n');

    let event = create_manual_event()?;
    let mut written = 0usize;
    while written < buf.len() {
        // SAFETY: `event` is a valid manual-reset event.
        unsafe { ResetEvent(event.as_raw()) }
            .into_win_result()
            .map_err(|e| WinError::api("ResetEvent", e))?;
        let mut overlapped = OVERLAPPED {
            hEvent: event.as_raw(),
            ..Default::default()
        };

        // SAFETY: `pipe` is opened overlapped; `overlapped` outlives the pending `WriteFile`.
        let res = unsafe {
            WriteFile(
                pipe.as_raw(),
                Some(&buf[written..]),
                None,
                Some(&mut overlapped),
            )
        };
        match res {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {}
            Err(e) => return Err(WinError::api("WriteFile", e)),
        }

        let mut transferred = 0u32;
        // SAFETY: waits for `overlapped` completion before `overlapped` goes out of scope.
        unsafe { GetOverlappedResult(pipe.as_raw(), &overlapped, &mut transferred, true) }
            .map_err(|e| WinError::api("GetOverlappedResult(WriteFile)", e))?;
        if transferred == 0 {
            return Err(WinError::msg("Pipe write transferred 0 bytes"));
        }
        written += transferred as usize;
    }
    Ok(())
}

/// Reads a `\n`-terminated UTF-8 line from an overlapped pipe handle (`\r\n` tolerated).
/// Returns `Ok(None)` on clean EOF / broken pipe with no buffered bytes.
pub fn read_line(pipe: &OwnedHandle) -> Result<Option<String>, WinError> {
    let event = create_manual_event()?;
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];

    loop {
        // SAFETY: `event` is a valid manual-reset event.
        unsafe { ResetEvent(event.as_raw()) }
            .into_win_result()
            .map_err(|e| WinError::api("ResetEvent", e))?;
        let mut overlapped = OVERLAPPED {
            hEvent: event.as_raw(),
            ..Default::default()
        };

        // SAFETY: `pipe` is opened overlapped; `overlapped` outlives the pending `ReadFile`.
        let res = unsafe { ReadFile(pipe.as_raw(), Some(&mut byte), None, Some(&mut overlapped)) };
        match res {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {}
            Err(e) if e.code() == ERROR_BROKEN_PIPE.to_hresult() => {
                if buf.is_empty() {
                    return Ok(None);
                }
                break;
            }
            Err(e) => return Err(WinError::api("ReadFile", e)),
        }

        let mut transferred = 0u32;
        // SAFETY: waits for `overlapped` completion before `overlapped` goes out of scope.
        let ov_res =
            unsafe { GetOverlappedResult(pipe.as_raw(), &overlapped, &mut transferred, true) };
        match ov_res {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_BROKEN_PIPE.to_hresult() => {
                if buf.is_empty() {
                    return Ok(None);
                }
                break;
            }
            Err(e) => return Err(WinError::api("GetOverlappedResult(ReadFile)", e)),
        }

        if transferred == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        if byte[0] == b'\n' {
            break;
        }
        buf.push(byte[0]);
    }

    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(Some(String::from_utf8(buf)?))
}

pub fn session_of(pipe: &OwnedHandle) -> Result<u32, WinError> {
    let mut session_id = 0u32;
    // SAFETY: `pipe` is a valid named pipe server handle.
    unsafe { GetNamedPipeClientSessionId(pipe.as_raw(), &mut session_id) }
        .into_win_result()
        .map_err(|e| WinError::api("GetNamedPipeClientSessionId", e))?;
    Ok(session_id)
}

pub fn process_of(pipe: &OwnedHandle) -> Result<u32, WinError> {
    let mut process_id = 0u32;
    // SAFETY: `pipe` is a valid named pipe server handle.
    unsafe { GetNamedPipeClientProcessId(pipe.as_raw(), &mut process_id) }
        .into_win_result()
        .map_err(|e| WinError::api("GetNamedPipeClientProcessId", e))?;
    Ok(process_id)
}

#[cfg(all(test, windows))]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    use super::*;
    use crate::session::{current_process_user_sid, current_session_id};

    #[test]
    fn sddl_matches_spec() {
        assert_eq!(
            pipe_security_sddl("S-1-5-21-1-2-3-1000"),
            "D:(D;;GA;;;NU)(A;;GA;;;SY)(A;;0x0012019b;;;S-1-5-21-1-2-3-1000)"
        );
    }

    #[test]
    fn client_access_matches_owner_ace_without_create_instance() {
        const _: () = assert!(PIPE_CLIENT_ACCESS == 0x0012_019b);
        const _: () = assert!(PIPE_CLIENT_ACCESS & 0x4 == 0);
        let sddl = pipe_security_sddl("S-1-5-21-1-2-3-1000");
        let expected = format!("(A;;0x{PIPE_CLIENT_ACCESS:08x};;;S-1-5-21-1-2-3-1000)");
        assert!(sddl.contains(&expected), "sddl={sddl}");
    }

    #[test]
    fn first_instance_allows_subsequent_instances() {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let sid = current_process_user_sid().expect("current_process_user_sid");
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pipe_name = format!("seat-win-multi-{}-{n}", std::process::id());
        // Production SDDL grants FILE_CREATE_PIPE_INSTANCE only to SYSTEM; grant GA to the
        // test user here so we verify the nMaxInstances contract rather than the owner DACL.
        let sddl = format!("D:(A;;GA;;;{sid})");

        let first = create_named_pipe_with_sddl(&pipe_name, &sddl, true).expect("first instance");
        assert!(create_named_pipe_with_sddl(&pipe_name, &sddl, true).is_err());
        let second =
            create_named_pipe_with_sddl(&pipe_name, &sddl, false).expect("second instance");
        drop((second, first));
    }

    #[test]
    fn named_pipe_round_trip_and_identity() {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let sid = current_process_user_sid().expect("current_process_user_sid");
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pipe_name = format!("seat-win-test-{}-{n}", std::process::id());

        let server = create_named_pipe(&pipe_name, &sid, true).expect("create_named_pipe");
        let client_name = pipe_name.clone();
        let client_thread = thread::spawn(move || {
            let client =
                connect_named_pipe_client(&client_name, 5000).expect("connect_named_pipe_client");
            let greeting = read_line(&client).expect("client read_line").expect("eof");
            assert_eq!(greeting, "Closed|");
            write_line(&client, "open").expect("client write_line");
        });

        assert!(wait_for_connection(&server, 5000, None).expect("wait_for_connection"));
        assert_eq!(
            session_of(&server).expect("session_of"),
            current_session_id()
        );
        assert_eq!(process_of(&server).expect("process_of"), std::process::id());

        write_line(&server, "Closed|").expect("server write_line");
        let cmd = read_line(&server).expect("server read_line").expect("eof");
        assert_eq!(cmd, "open");
        assert_eq!(read_line(&server).expect("eof read_line"), None);

        client_thread.join().expect("client thread");
    }
}
