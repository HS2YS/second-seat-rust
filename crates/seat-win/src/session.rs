use std::path::Path;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    ERROR_MEMBER_IN_ALIAS, ERROR_NO_MORE_ITEMS, FALSE, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::NetworkManagement::NetManagement::{
    NERR_Success, NetLocalGroupAddMembers, LOCALGROUP_MEMBERS_INFO_0,
};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSidToSidW};
use windows::Win32::Security::{
    CreateWellKnownSid, GetTokenInformation, LookupAccountSidW, TokenUser,
    WinBuiltinRemoteDesktopUsersSid, PSID, SID_NAME_USE, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Environment::CreateEnvironmentBlock;
use windows::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTSConnectState, WTSDisconnected, WTSDomainName, WTSEnableChildSessions,
    WTSIsChildSessionsEnabled, WTSLogoffSession, WTSQuerySessionInformationW, WTSQueryUserToken,
    WTSSessionInfoEx, WTSUserName, WTSINFOEXW, WTS_SESSIONSTATE_LOCK,
};
use windows::Win32::System::Threading::{
    CreateProcessAsUserW, GetCurrentProcess, GetCurrentProcessId, GetExitCodeProcess, OpenProcess,
    OpenProcessToken, TerminateProcess, WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT,
    PROCESS_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, STARTUPINFOW,
};

use crate::handle::{EnvBlockGuard, LocalAllocGuard, OwnedHandle, SidGuard, WtsMemGuard};
use crate::{from_wide, from_wide_ptr, to_wide, to_wide_os, IntoWinResult, WinError};

/// Returns whether WTS child sessions are currently enabled.
pub fn children_allowed() -> bool {
    let mut enabled = FALSE;
    // SAFETY: `enabled` is a valid out-pointer to `BOOL`.
    let ok = unsafe { WTSIsChildSessionsEnabled(&mut enabled) };
    ok.as_bool() && enabled.as_bool()
}

/// Enables or disables WTS child sessions.
pub fn set_children_allowed(allow: bool) -> Result<(), WinError> {
    // SAFETY: toggles WTS child session support on the local machine.
    unsafe { WTSEnableChildSessions(allow) }
        .into_win_result()
        .map_err(|e| WinError::api("WTSEnableChildSessions", e))
}

/// Returns the Windows session ID of the current process.
pub fn current_session_id() -> u32 {
    // SAFETY: `GetCurrentProcessId` takes no pointers and always succeeds.
    let pid = unsafe { GetCurrentProcessId() };
    let mut session = 0u32;
    // SAFETY: `session` is a valid out-pointer.
    if unsafe { ProcessIdToSessionId(pid, &mut session) }.is_ok() {
        session
    } else {
        0
    }
}

/// Converts a raw `PSID` into its `S-1-5-...` string representation.
///
/// # Safety
/// `sid` must point to a valid Windows SID structure.
pub unsafe fn sid_to_string(sid: PSID) -> Result<String, WinError> {
    let mut str_ptr = PWSTR::null();
    // SAFETY: caller guarantees `sid` is valid; `str_ptr` is freed via `LocalAllocGuard`.
    unsafe { ConvertSidToStringSidW(sid, &mut str_ptr) }
        .into_win_result()
        .map_err(|e| WinError::api("ConvertSidToStringSidW", e))?;
    // SAFETY: `str_ptr` was allocated by `ConvertSidToStringSidW` via `LocalAlloc`.
    let _guard = unsafe { LocalAllocGuard::from_raw(str_ptr.0.cast()) };
    // SAFETY: `str_ptr` is NUL-terminated UTF-16 while `_guard` is alive.
    Ok(unsafe { from_wide_ptr(PCWSTR(str_ptr.0)) })
}

/// Extracts the `TokenUser` SID string from a token handle.
///
/// # Safety
/// `token` must be a valid token `HANDLE` opened with `TOKEN_QUERY`.
pub unsafe fn token_user_sid(token: HANDLE) -> Result<String, WinError> {
    let mut needed = 0u32;
    // SAFETY: querying required buffer size for `TokenUser`.
    let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut needed) };
    if needed == 0 {
        return Err(WinError::last("GetTokenInformation(TokenUser) size"));
    }

    let words = (needed as usize).div_ceil(std::mem::size_of::<u64>());
    let mut buf = vec![0u64; words];
    // SAFETY: `buf` is 8-byte aligned and at least `needed` bytes long.
    unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
    }
    .into_win_result()
    .map_err(|e| WinError::api("GetTokenInformation(TokenUser)", e))?;

    // SAFETY: `GetTokenInformation(TokenUser)` wrote a valid `TOKEN_USER` at the start of `buf`.
    let token_user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    // SAFETY: `token_user.User.Sid` points into `buf` and remains valid for this call.
    unsafe { sid_to_string(token_user.User.Sid) }
}

/// Returns the user SID string of the current process token.
pub fn current_process_user_sid() -> Result<String, WinError> {
    let mut raw_token = HANDLE::default();
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle; `raw_token` is closed by `OwnedHandle`.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) }
        .into_win_result()
        .map_err(|e| WinError::api("OpenProcessToken", e))?;
    // SAFETY: `raw_token` is an owned token handle.
    let token = unsafe { OwnedHandle::from_raw(raw_token) }
        .ok_or_else(|| WinError::msg("OpenProcessToken returned invalid handle"))?;
    // SAFETY: `token` is a valid `TOKEN_QUERY` handle.
    unsafe { token_user_sid(token.as_raw()) }
}

/// Returns the user SID string logged into `session`, or `None` if no user token exists.
pub fn user_sid(session: u32) -> Result<Option<String>, WinError> {
    let mut raw_token = HANDLE::default();
    // SAFETY: `raw_token` receives an owned primary token handle on success.
    if unsafe { WTSQueryUserToken(session, &mut raw_token) }.is_err() {
        return Ok(None);
    }
    // SAFETY: `raw_token` is an owned token handle from `WTSQueryUserToken`.
    let Some(token) = (unsafe { OwnedHandle::from_raw(raw_token) }) else {
        return Ok(None);
    };
    // SAFETY: `token` has `TOKEN_QUERY` access.
    unsafe { token_user_sid(token.as_raw()) }.map(Some)
}

fn query_wts_string(
    session: u32,
    class: windows::Win32::System::RemoteDesktop::WTS_INFO_CLASS,
) -> Result<String, WinError> {
    let mut buf = PWSTR::null();
    let mut bytes = 0u32;
    // SAFETY: `buf` receives WTS-allocated UTF-16 string freed via `WtsMemGuard`.
    unsafe { WTSQuerySessionInformationW(None, session, class, &mut buf, &mut bytes) }
        .into_win_result()
        .map_err(|e| WinError::api("WTSQuerySessionInformationW", e))?;
    // SAFETY: `buf` was allocated by `WTSQuerySessionInformationW`.
    let _guard = unsafe { WtsMemGuard::from_raw(buf.0.cast()) };
    // SAFETY: `buf` is NUL-terminated UTF-16 while `_guard` is alive.
    Ok(unsafe { from_wide_ptr(PCWSTR(buf.0)) })
}

/// Returns `(username, domain)` for `session`.
pub fn session_username(session: u32) -> Result<(String, String), WinError> {
    let user = query_wts_string(session, WTSUserName)?;
    let domain = query_wts_string(session, WTSDomainName)?;
    Ok((user, domain))
}

/// Returns `true` if `session` is currently in `WTSDisconnected` state.
pub fn disconnected(session: u32) -> bool {
    let mut buf = PWSTR::null();
    let mut bytes = 0u32;
    // SAFETY: `buf` receives a WTS-allocated `WTS_CONNECTSTATE_CLASS` value.
    if unsafe { WTSQuerySessionInformationW(None, session, WTSConnectState, &mut buf, &mut bytes) }
        .is_err()
    {
        return false;
    }
    // SAFETY: `buf` was allocated by `WTSQuerySessionInformationW`.
    let _guard = unsafe { WtsMemGuard::from_raw(buf.0.cast()) };
    if buf.0.is_null() || (bytes as usize) < std::mem::size_of::<i32>() {
        return false;
    }
    // SAFETY: `buf` contains at least an `i32` (`WTS_CONNECTSTATE_CLASS`).
    let state = unsafe { *(buf.0.cast::<i32>()) };
    state == WTSDisconnected.0
}

/// Returns `true` if `session` is currently locked (`WTS_SESSIONSTATE_LOCK`).
pub fn locked(session: u32) -> bool {
    let mut buf = PWSTR::null();
    let mut bytes = 0u32;
    // SAFETY: `buf` receives a WTS-allocated `WTSINFOEXW` structure.
    if unsafe { WTSQuerySessionInformationW(None, session, WTSSessionInfoEx, &mut buf, &mut bytes) }
        .is_err()
    {
        return false;
    }
    // SAFETY: `buf` was allocated by `WTSQuerySessionInformationW`.
    let _guard = unsafe { WtsMemGuard::from_raw(buf.0.cast()) };
    if buf.0.is_null() || (bytes as usize) < std::mem::size_of::<WTSINFOEXW>() {
        return false;
    }
    // SAFETY: `bytes >= size_of::<WTSINFOEXW>()` and WTS buffer is properly aligned.
    let info = unsafe { &*(buf.0.cast::<WTSINFOEXW>()) };
    if info.Level != 1 {
        return false;
    }
    // SAFETY: `Level == 1` selects the `WTSInfoExLevel1` union variant.
    let flags = unsafe { info.Data.WTSInfoExLevel1.SessionFlags };
    i64::from(flags) == i64::from(WTS_SESSIONSTATE_LOCK)
}

/// Adds `sid_str` to the localized `Remote Desktop Users` group (`S-1-5-32-555`),
/// ignoring `ERROR_MEMBER_IN_ALIAS` (1378).
pub fn allow_unlock(sid_str: &str) -> Result<(), WinError> {
    let mut group_sid_buf = [0u64; 16];
    let mut group_sid_size = std::mem::size_of_val(&group_sid_buf) as u32;
    let group_psid = PSID(group_sid_buf.as_mut_ptr().cast());
    // SAFETY: `group_sid_buf` is 128-byte aligned storage exceeding `SECURITY_MAX_SID_SIZE`.
    unsafe {
        CreateWellKnownSid(
            WinBuiltinRemoteDesktopUsersSid,
            None,
            group_psid,
            &mut group_sid_size,
        )
    }
    .into_win_result()
    .map_err(|e| WinError::api("CreateWellKnownSid(RemoteDesktopUsers)", e))?;

    let mut cch_name = 0u32;
    let mut cch_domain = 0u32;
    let mut sid_use = SID_NAME_USE::default();
    // SAFETY: queries required buffer sizes for `LookupAccountSidW`.
    let _ = unsafe {
        LookupAccountSidW(
            PCWSTR::null(),
            group_psid,
            PWSTR::null(),
            &mut cch_name,
            PWSTR::null(),
            &mut cch_domain,
            &mut sid_use,
        )
    };
    if cch_name == 0 {
        return Err(WinError::last("LookupAccountSidW(RemoteDesktopUsers) size"));
    }

    let mut name_buf = vec![0u16; cch_name as usize];
    let mut domain_buf = vec![0u16; cch_domain.max(1) as usize];
    // SAFETY: buffers are sized according to the preceding `LookupAccountSidW` call.
    unsafe {
        LookupAccountSidW(
            PCWSTR::null(),
            group_psid,
            PWSTR(name_buf.as_mut_ptr()),
            &mut cch_name,
            PWSTR(domain_buf.as_mut_ptr()),
            &mut cch_domain,
            &mut sid_use,
        )
    }
    .into_win_result()
    .map_err(|e| WinError::api("LookupAccountSidW(RemoteDesktopUsers)", e))?;

    let sid_w = to_wide(sid_str);
    let mut raw_user_sid = PSID::default();
    // SAFETY: `sid_w` is NUL-terminated; `raw_user_sid` is freed via `SidGuard`.
    unsafe { ConvertStringSidToSidW(PCWSTR(sid_w.as_ptr()), &mut raw_user_sid) }
        .into_win_result()
        .map_err(|e| WinError::api(format!("ConvertStringSidToSidW({sid_str})"), e))?;
    // SAFETY: `raw_user_sid` was allocated by `ConvertStringSidToSidW`.
    let user_sid_guard = unsafe { SidGuard::from_raw(raw_user_sid) }
        .ok_or_else(|| WinError::msg(format!("ConvertStringSidToSidW({sid_str}) returned null")))?;

    let member = LOCALGROUP_MEMBERS_INFO_0 {
        lgrmi0_sid: user_sid_guard.as_raw(),
    };
    // SAFETY: `name_buf` is NUL-terminated and `member` holds a valid `LOCALGROUP_MEMBERS_INFO_0`.
    let status = unsafe {
        NetLocalGroupAddMembers(
            PCWSTR::null(),
            PCWSTR(name_buf.as_ptr()),
            0,
            (&raw const member).cast(),
            1,
        )
    };
    if status == NERR_Success || status == ERROR_MEMBER_IN_ALIAS.0 {
        Ok(())
    } else {
        let group_name = from_wide(&name_buf);
        Err(WinError::from_code(
            format!("NetLocalGroupAddMembers({group_name})"),
            status,
        ))
    }
}

/// Requests asynchronous logoff of `session`.
pub fn logoff(session: u32) {
    // SAFETY: requests logoff on `session` without blocking.
    let _ = unsafe { WTSLogoffSession(None, session, false) };
}

/// RAII wrapper around a child process started via `CreateProcessAsUserW`.
#[derive(Debug)]
pub struct ChildProcess {
    handle: OwnedHandle,
    pid: u32,
}

impl ChildProcess {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn alive(&self) -> bool {
        // SAFETY: `self.handle` is a valid process handle.
        unsafe { WaitForSingleObject(self.handle.as_raw(), 0) != WAIT_OBJECT_0 }
    }

    pub fn exit_code(&self) -> Result<u32, WinError> {
        let mut code = 0u32;
        // SAFETY: `self.handle` is a valid process handle.
        unsafe { GetExitCodeProcess(self.handle.as_raw(), &mut code) }
            .into_win_result()
            .map_err(|e| WinError::api("GetExitCodeProcess", e))?;
        Ok(code)
    }

    pub fn wait(&self, timeout_ms: u32) -> bool {
        // SAFETY: `self.handle` is a valid process handle.
        unsafe { WaitForSingleObject(self.handle.as_raw(), timeout_ms) == WAIT_OBJECT_0 }
    }

    pub fn kill(&self) {
        // SAFETY: `self.handle` is a valid process handle; ignores failure if already exited.
        unsafe {
            let _ = TerminateProcess(self.handle.as_raw(), 1);
            let _ = WaitForSingleObject(self.handle.as_raw(), 3000);
        }
    }
}

/// Starts `exe` with `args` inside `session` on `winsta0\default`.
pub fn start_in_session(session: u32, exe: &Path, args: &str) -> Result<ChildProcess, WinError> {
    let mut raw_token = HANDLE::default();
    // SAFETY: `raw_token` receives an owned user token handle.
    unsafe { WTSQueryUserToken(session, &mut raw_token) }
        .into_win_result()
        .map_err(|e| WinError::api(format!("WTSQueryUserToken {session}"), e))?;
    // SAFETY: `raw_token` was returned by `WTSQueryUserToken`.
    let token = unsafe { OwnedHandle::from_raw(raw_token) }
        .ok_or_else(|| WinError::msg(format!("WTSQueryUserToken {session} returned null")))?;

    let mut raw_env = std::ptr::null_mut();
    // SAFETY: `raw_env` receives an environment block freed via `EnvBlockGuard`.
    unsafe { CreateEnvironmentBlock(&mut raw_env, token.as_raw(), false) }
        .into_win_result()
        .map_err(|e| WinError::api("CreateEnvironmentBlock", e))?;
    // SAFETY: `raw_env` was created by `CreateEnvironmentBlock`.
    let env = unsafe { EnvBlockGuard::from_raw(raw_env) }
        .ok_or_else(|| WinError::msg("CreateEnvironmentBlock returned null"))?;

    let exe_str = exe.to_string_lossy();
    let cmd_line = if args.is_empty() {
        format!("\"{exe_str}\"")
    } else {
        format!("\"{exe_str}\" {args}")
    };
    let exe_w = to_wide(&exe_str);
    let mut cmd_w = to_wide(&cmd_line);
    let mut desktop_w = to_wide(r"winsta0\default");
    let cwd_w = exe.parent().map(|p| to_wide_os(p.as_os_str()));

    let si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        lpDesktop: PWSTR(desktop_w.as_mut_ptr()),
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();

    // SAFETY: all wide strings, token, environment block, and `STARTUPINFOW` are valid for call.
    unsafe {
        CreateProcessAsUserW(
            token.as_raw(),
            PCWSTR(exe_w.as_ptr()),
            PWSTR(cmd_w.as_mut_ptr()),
            None,
            None,
            false,
            CREATE_UNICODE_ENVIRONMENT,
            Some(env.as_raw()),
            cwd_w
                .as_ref()
                .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
            &si,
            &mut pi,
        )
    }
    .into_win_result()
    .map_err(|e| WinError::api(format!("CreateProcessAsUser {exe_str}"), e))?;

    // SAFETY: close thread handle now and transfer process handle ownership to `ChildProcess`.
    let _thread_guard = unsafe { OwnedHandle::from_raw(pi.hThread) };
    // SAFETY: `pi.hProcess` is a newly created process handle.
    let process = unsafe { OwnedHandle::from_raw(pi.hProcess) }
        .ok_or_else(|| WinError::msg("CreateProcessAsUserW returned invalid process handle"))?;

    Ok(ChildProcess {
        handle: process,
        pid: pi.dwProcessId,
    })
}

fn strip_exe_suffix(name: &str) -> &str {
    let bytes = name.as_bytes();
    if bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".exe") {
        &name[..bytes.len() - 4]
    } else {
        name
    }
}

fn enumerate_processes() -> Result<Vec<(u32, String)>, WinError> {
    // SAFETY: creates a process snapshot closed via `OwnedHandle`.
    let raw_snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
        .map_err(|e| WinError::api("CreateToolhelp32Snapshot", e))?;
    // SAFETY: `raw_snap` is a valid snapshot handle.
    let snap = unsafe { OwnedHandle::from_raw(raw_snap) }
        .ok_or_else(|| WinError::msg("CreateToolhelp32Snapshot returned invalid handle"))?;

    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut out = Vec::new();
    // SAFETY: `entry.dwSize` is initialized and `snap` is a valid process snapshot.
    if let Err(e) = unsafe { Process32FirstW(snap.as_raw(), &mut entry) }.into_win_result() {
        if e.code() == ERROR_NO_MORE_ITEMS.to_hresult() {
            return Ok(out);
        }
        return Err(WinError::api("Process32FirstW", e));
    }

    loop {
        out.push((entry.th32ProcessID, from_wide(&entry.szExeFile)));
        // SAFETY: `entry.dwSize` remains valid across iterations.
        match unsafe { Process32NextW(snap.as_raw(), &mut entry) }.into_win_result() {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_NO_MORE_ITEMS.to_hresult() => break,
            Err(e) => return Err(WinError::api("Process32NextW", e)),
        }
    }
    Ok(out)
}

/// Terminates running processes matching `names` (case-insensitive, `.exe` optional).
pub fn kill_processes_named(names: &[&str]) -> Result<(), WinError> {
    // SAFETY: `GetCurrentProcessId` takes no pointers.
    let self_pid = unsafe { GetCurrentProcessId() };
    for (pid, exe) in enumerate_processes()? {
        if pid == self_pid || pid == 0 {
            continue;
        }
        let stem = strip_exe_suffix(&exe);
        if !names
            .iter()
            .any(|n| strip_exe_suffix(n).eq_ignore_ascii_case(stem))
        {
            continue;
        }
        // SAFETY: opens target process to terminate and wait briefly; ignores processes that exit.
        if let Ok(raw) = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid) }
        {
            // SAFETY: `raw` is an owned process handle.
            if let Some(handle) = unsafe { OwnedHandle::from_raw(raw) } {
                // SAFETY: terminates matched stray process.
                unsafe {
                    let _ = TerminateProcess(handle.as_raw(), 1);
                    let _ = WaitForSingleObject(handle.as_raw(), 3000);
                }
            }
        }
    }
    Ok(())
}

/// Returns `true` if any process matching `names` (case-insensitive, `.exe` optional) is running
/// in a session not listed in `excluded_sessions`.
pub fn any_process_running_outside(
    names: &[String],
    excluded_sessions: &[u32],
) -> Result<bool, WinError> {
    for (pid, exe) in enumerate_processes()? {
        if pid == 0 {
            continue;
        }
        let stem = strip_exe_suffix(&exe);
        if !names
            .iter()
            .any(|n| strip_exe_suffix(n).eq_ignore_ascii_case(stem))
        {
            continue;
        }
        let mut sid = 0u32;
        // SAFETY: `sid` is a valid out-pointer.
        if unsafe { ProcessIdToSessionId(pid, &mut sid) }.is_ok()
            && !excluded_sessions.contains(&sid)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Returns `true` if any process matching `name` (`.exe` optional) is running inside `session`.
pub fn is_process_running_in_session(name: &str, session: u32) -> Result<bool, WinError> {
    let target = strip_exe_suffix(name);
    for (pid, exe) in enumerate_processes()? {
        if pid == 0 {
            continue;
        }
        if !strip_exe_suffix(&exe).eq_ignore_ascii_case(target) {
            continue;
        }
        let mut sid = 0u32;
        // SAFETY: `sid` is a valid out-pointer.
        if unsafe { ProcessIdToSessionId(pid, &mut sid) }.is_ok() && sid == session {
            return Ok(true);
        }
    }
    Ok(false)
}
