use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    ERROR_CALL_NOT_IMPLEMENTED, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST,
    NO_ERROR,
};
use windows::Win32::System::Services::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx,
    RegisterServiceCtrlHandlerExW, SetServiceStatus, StartServiceCtrlDispatcherW, StartServiceW,
    SC_HANDLE, SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICES_ACTIVE_DATABASE,
    SERVICE_ACCEPT_STOP, SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_STOP, SERVICE_PAUSED,
    SERVICE_PAUSE_PENDING, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE, SERVICE_STATUS_HANDLE,
    SERVICE_STATUS_PROCESS, SERVICE_STOP, SERVICE_STOPPED, SERVICE_STOP_PENDING,
    SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
};

use crate::{to_wide, WinError};

struct ScHandleGuard(SC_HANDLE);

impl ScHandleGuard {
    fn as_raw(&self) -> SC_HANDLE {
        self.0
    }
}

impl Drop for ScHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an owned SCM/service handle.
            unsafe {
                let _ = CloseServiceHandle(self.0);
            }
        }
    }
}

fn state_label(state: SERVICE_STATUS_CURRENT_STATE) -> &'static str {
    match state {
        SERVICE_STOPPED => "Stopped",
        SERVICE_START_PENDING => "StartPending",
        SERVICE_STOP_PENDING => "StopPending",
        SERVICE_RUNNING => "Running",
        SERVICE_PAUSE_PENDING => "PausePending",
        SERVICE_PAUSED => "Paused",
        _ => "Unknown",
    }
}

fn query_status(svc: SC_HANDLE) -> Result<SERVICE_STATUS_PROCESS, WinError> {
    let mut ssp = SERVICE_STATUS_PROCESS::default();
    let mut needed = 0u32;
    // SAFETY: `ssp` is mutated in-place as a byte slice of exact struct size.
    unsafe {
        let buf = std::slice::from_raw_parts_mut(
            (&raw mut ssp).cast::<u8>(),
            std::mem::size_of::<SERVICE_STATUS_PROCESS>(),
        );
        QueryServiceStatusEx(svc, SC_STATUS_PROCESS_INFO, Some(buf), &mut needed)
    }
    .map_err(|e| WinError::api("QueryServiceStatusEx", e))?;
    Ok(ssp)
}

/// Ensures `TermService` (Remote Desktop Services) is running, waiting up to 20 seconds.
pub fn wake_remote_desktop() -> Result<(), WinError> {
    // SAFETY: opens local SCM with `SC_MANAGER_CONNECT`.
    let scm_raw =
        unsafe { OpenSCManagerW(PCWSTR::null(), SERVICES_ACTIVE_DATABASE, SC_MANAGER_CONNECT) }
            .map_err(|e| WinError::api("OpenSCManagerW", e))?;
    let scm = ScHandleGuard(scm_raw);

    let name_w = to_wide("TermService");
    // SAFETY: `name_w` is NUL-terminated and `scm` is valid.
    let svc_raw = unsafe {
        OpenServiceW(
            scm.as_raw(),
            PCWSTR(name_w.as_ptr()),
            SERVICE_QUERY_STATUS | SERVICE_START,
        )
    }
    .map_err(|e| WinError::api("OpenServiceW(TermService)", e))?;
    let svc = ScHandleGuard(svc_raw);

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let ssp = query_status(svc.as_raw())?;
        if ssp.dwCurrentState == SERVICE_RUNNING {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(WinError::msg(format!(
                "Windows Remote Desktop Services do not start: {}",
                state_label(ssp.dwCurrentState)
            )));
        }
        if ssp.dwCurrentState == SERVICE_STOPPED {
            // SAFETY: attempts to start `TermService`.
            if let Err(e) = unsafe { StartServiceW(svc.as_raw(), None) } {
                if e.code() != ERROR_SERVICE_ALREADY_RUNNING.to_hresult() {
                    return Err(WinError::api("StartServiceW(TermService)", e));
                }
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// Stops service `name` if installed and running, waiting up to `timeout` for `SERVICE_STOPPED`.
/// Returns `Ok(false)` if the service does not exist, `Ok(true)` if stopped.
pub fn stop_service_and_wait(name: &str, timeout: Duration) -> Result<bool, WinError> {
    // SAFETY: opens local SCM with `SC_MANAGER_CONNECT`.
    let scm_raw =
        unsafe { OpenSCManagerW(PCWSTR::null(), SERVICES_ACTIVE_DATABASE, SC_MANAGER_CONNECT) }
            .map_err(|e| WinError::api("OpenSCManagerW", e))?;
    let scm = ScHandleGuard(scm_raw);

    let name_w = to_wide(name);
    // SAFETY: `name_w` is NUL-terminated.
    let svc_raw = match unsafe {
        OpenServiceW(
            scm.as_raw(),
            PCWSTR(name_w.as_ptr()),
            SERVICE_QUERY_STATUS | SERVICE_STOP,
        )
    } {
        Ok(h) => h,
        Err(e) if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() => return Ok(false),
        Err(e) => return Err(WinError::api(format!("OpenServiceW({name})"), e)),
    };
    let svc = ScHandleGuard(svc_raw);

    let ssp = query_status(svc.as_raw())?;
    if ssp.dwCurrentState == SERVICE_STOPPED {
        return Ok(true);
    }

    if ssp.dwCurrentState != SERVICE_STOP_PENDING {
        let mut status = SERVICE_STATUS::default();
        // SAFETY: sends stop control code to the service.
        unsafe { ControlService(svc.as_raw(), SERVICE_CONTROL_STOP, &mut status) }
            .map_err(|e| WinError::api(format!("ControlService({name}, STOP)"), e))?;
    }

    let deadline = Instant::now() + timeout;
    loop {
        let ssp = query_status(svc.as_raw())?;
        if ssp.dwCurrentState == SERVICE_STOPPED {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Err(WinError::msg(format!(
                "Service {name} did not stop within {} s ({})",
                timeout.as_secs(),
                state_label(ssp.dwCurrentState)
            )));
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// Cooperative stop signal passed to a Windows service handler started via [`run_service`].
#[derive(Clone)]
pub struct ServiceStop {
    stopping: Arc<AtomicBool>,
    signal: Arc<(Mutex<bool>, Condvar)>,
}

impl ServiceStop {
    fn new() -> Self {
        Self {
            stopping: Arc::new(AtomicBool::new(false)),
            signal: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    /// Waits up to `timeout` for a stop request, returning `true` if stop was requested.
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        if self.is_stopping() {
            return true;
        }
        let (lock, cv) = &*self.signal;
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if *guard {
            return true;
        }
        let (after, _) = cv
            .wait_timeout(guard, timeout)
            .unwrap_or_else(|e| e.into_inner());
        *after
    }

    fn trigger(&self) {
        self.stopping.store(true, Ordering::Release);
        let (lock, cv) = &*self.signal;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        *guard = true;
        cv.notify_all();
    }
}

struct CtrlState {
    status_handle: Mutex<Option<usize>>,
    stop: ServiceStop,
    checkpoint: AtomicU32,
}

impl CtrlState {
    fn set_status(&self, state: SERVICE_STATUS_CURRENT_STATE, wait_hint: u32, check_point: u32) {
        let raw = {
            let guard = self.status_handle.lock().unwrap_or_else(|e| e.into_inner());
            *guard
        };
        let Some(raw) = raw else {
            return;
        };
        let handle = SERVICE_STATUS_HANDLE(raw as *mut c_void);
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: if state == SERVICE_RUNNING {
                SERVICE_ACCEPT_STOP
            } else {
                0
            },
            dwWin32ExitCode: 0,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: check_point,
            dwWaitHint: wait_hint,
        };
        // SAFETY: `handle` was returned by `RegisterServiceCtrlHandlerExW`.
        unsafe {
            let _ = SetServiceStatus(handle, &status);
        }
    }
}

struct PendingService {
    name_w: Vec<u16>,
    handler: Box<dyn FnOnce(ServiceStop) + Send>,
}

static PENDING_SERVICE: Mutex<Option<PendingService>> = Mutex::new(None);
static ACTIVE_CTRL: Mutex<Option<Arc<CtrlState>>> = Mutex::new(None);

unsafe extern "system" fn ctrl_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut c_void,
    context: *mut c_void,
) -> u32 {
    if context.is_null() {
        return ERROR_CALL_NOT_IMPLEMENTED.0;
    }
    // SAFETY: `context` points to an `Arc<CtrlState>` kept alive in `ACTIVE_CTRL` for the entire
    // lifetime of `StartServiceCtrlDispatcherW`.
    let state = unsafe { &*(context.cast::<CtrlState>()) };
    match control {
        SERVICE_CONTROL_STOP => {
            let cp = state.checkpoint.fetch_add(1, Ordering::AcqRel);
            state.set_status(SERVICE_STOP_PENDING, 10000, cp);
            state.stop.trigger();
            NO_ERROR.0
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR.0,
        _ => ERROR_CALL_NOT_IMPLEMENTED.0,
    }
}

fn wait_for_worker<F>(done_rx: &mpsc::Receiver<()>, interval: Duration, mut on_timeout: F)
where
    F: FnMut(),
{
    loop {
        match done_rx.recv_timeout(interval) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => on_timeout(),
        }
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    let pending = PENDING_SERVICE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    let Some(pending) = pending else {
        return;
    };

    let stop = ServiceStop::new();
    let state = Arc::new(CtrlState {
        status_handle: Mutex::new(None),
        stop: stop.clone(),
        checkpoint: AtomicU32::new(1),
    });
    *ACTIVE_CTRL.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&state));

    let ctx_ptr: *const CtrlState = Arc::as_ptr(&state);
    // SAFETY: `pending.name_w` is NUL-terminated and `ctx_ptr` remains valid while `ACTIVE_CTRL`
    // holds `Arc<CtrlState>`.
    let handle = unsafe {
        RegisterServiceCtrlHandlerExW(
            PCWSTR(pending.name_w.as_ptr()),
            Some(ctrl_handler),
            Some(ctx_ptr.cast()),
        )
    };
    let Ok(handle) = handle else {
        return;
    };

    *state
        .status_handle
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(handle.0 as usize);
    state.set_status(SERVICE_RUNNING, 0, 0);

    let (done_tx, done_rx) = mpsc::channel::<()>();
    let worker = thread::spawn(move || {
        (pending.handler)(stop);
        let _ = done_tx.send(());
    });

    // Wait for either natural exit or stop request; on stop, extend SCM wait hint every 5s.
    wait_for_worker(&done_rx, Duration::from_secs(5), || {
        if state.stop.is_stopping() {
            let cp = state.checkpoint.fetch_add(1, Ordering::AcqRel);
            state.set_status(SERVICE_STOP_PENDING, 10000, cp);
        }
    });
    let _ = worker.join();
    state.set_status(SERVICE_STOPPED, 0, 0);
}

/// Dispatches a Windows service via `StartServiceCtrlDispatcherW`.
pub fn run_service<F>(name: &str, handler: F) -> Result<(), WinError>
where
    F: FnOnce(ServiceStop) + Send + 'static,
{
    let mut table_name_w = to_wide(name);
    let name_w = to_wide(name);
    {
        let mut slot = PENDING_SERVICE.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return Err(WinError::msg("A service dispatcher is already active"));
        }
        *slot = Some(PendingService {
            name_w,
            handler: Box::new(handler),
        });
    }

    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(table_name_w.as_mut_ptr()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];

    // SAFETY: `table` is NUL-terminated by the trailing default `SERVICE_TABLE_ENTRYW`, and
    // `table_name_w` remains alive for the entire duration of `StartServiceCtrlDispatcherW`.
    let res = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    *PENDING_SERVICE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *ACTIVE_CTRL.lock().unwrap_or_else(|e| e.into_inner()) = None;

    res.map_err(|e| WinError::api("StartServiceCtrlDispatcherW", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_for_worker_exits_on_completion_and_disconnect() {
        let (done_tx, done_rx) = mpsc::channel();
        let mut timeouts = 0usize;
        done_tx.send(()).expect("send done");
        wait_for_worker(&done_rx, Duration::from_millis(10), || timeouts += 1);
        assert_eq!(timeouts, 0);

        let (panic_tx, panic_rx) = mpsc::channel::<()>();
        let mut disconnect_timeouts = 0usize;
        drop(panic_tx);
        wait_for_worker(&panic_rx, Duration::from_millis(10), || {
            disconnect_timeouts += 1
        });
        assert_eq!(disconnect_timeouts, 0);
    }

    #[test]
    fn wait_for_worker_ticks_on_timeout_until_disconnect() {
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let mut tx = Some(done_tx);
        let mut timeouts = 0usize;
        wait_for_worker(&done_rx, Duration::from_millis(5), || {
            timeouts += 1;
            if timeouts == 2 {
                drop(tx.take());
            }
        });
        assert_eq!(timeouts, 2);
    }
}
