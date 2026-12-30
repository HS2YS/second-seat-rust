use std::ffi::{c_char, c_void, CStr, CString};
use std::fs::File;
use std::io::Write;
use std::mem::size_of;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU16, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use freerdp_sys::{
    freerdp, freerdp_check_event_handles, freerdp_client_add_dynamic_channel,
    freerdp_client_add_static_channel, freerdp_client_context_free, freerdp_client_context_new,
    freerdp_connect, freerdp_get_event_handles, freerdp_get_last_error,
    freerdp_get_last_error_string, freerdp_get_stats, freerdp_input_send_keyboard_event_ex,
    freerdp_input_send_mouse_event, freerdp_input_send_rel_mouse_event,
    freerdp_input_send_unicode_keyboard_event, freerdp_performance_flags_make,
    freerdp_set_connection_type, freerdp_settings_get_bool, freerdp_settings_get_uint32,
    freerdp_settings_set_bool, freerdp_settings_set_string, freerdp_settings_set_uint32,
    freerdp_shall_disconnect_context, gdi_free, gdi_graphics_pipeline_init, gdi_init, gdi_resize,
    rdpClientContext, rdpContext, rdpSettings, ChannelConnectedEventArgs, FreeRDP_AudioPlayback,
    FreeRDP_AuthenticationLevel, FreeRDP_AuthenticationPackageList,
    FreeRDP_AuthenticationServiceClass, FreeRDP_AutoLogonEnabled, FreeRDP_ClientAddress,
    FreeRDP_ColorDepth, FreeRDP_ConnectChildSession, FreeRDP_DeactivateClientDecoding,
    FreeRDP_DesktopHeight, FreeRDP_DesktopScaleFactor, FreeRDP_DesktopWidth,
    FreeRDP_DeviceScaleFactor, FreeRDP_Domain, FreeRDP_ExtSecurity, FreeRDP_FastPathInput,
    FreeRDP_GfxCapsFilter, FreeRDP_GfxThinClient, FreeRDP_HasRelativeMouseEvent,
    FreeRDP_NegotiateSecurityLayer, FreeRDP_NetworkAutoDetect, FreeRDP_NlaSecurity,
    FreeRDP_Password, FreeRDP_RedirectClipboard, FreeRDP_ServerHostname,
    FreeRDP_Settings_Keys_Bool, FreeRDP_Settings_Keys_String, FreeRDP_Settings_Keys_UInt32,
    FreeRDP_SupportGraphicsPipeline, FreeRDP_UnicodeInput, FreeRDP_Username, FreeRDP_VmConnectMode,
    PubSub_SubscribeChannelConnected, RdpgfxClientContext, BOOL as FreerdpBool, CHANNEL_RC_OK,
    CONNECTION_TYPE_LAN, DWORD, KBD_FLAGS_RELEASE, PIXEL_FORMAT_BGRX32, RDPGFX_DVC_CHANNEL_NAME,
    RDP_CLIENT_ENTRY_POINTS_V1, RDP_CLIENT_INTERFACE_VERSION, UINT, UINT16,
};
use seat_core::config::SeatConfig;
use seat_core::log::{LogStyle, Logger};
use seat_win::handle::OwnedHandle;
use seat_win::{from_wide, to_wide, to_wide_os};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{HANDLE, WAIT_FAILED, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::waveOutGetNumDevs;
use windows::Win32::System::Environment::SetEnvironmentVariableW;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::SystemInformation::{ComputerNameNetBIOS, GetComputerNameExW};
use windows::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

use crate::{RdpOpenParams, RdpSession};

type LightsCallback = Box<dyn Fn(u16) + Send + Sync>;

static ACTIVE_SESSION: Mutex<Option<Arc<SessionShared>>> = Mutex::new(None);

struct ContextState {
    ctx: *mut rdpContext,
    active_ops: usize,
    opening: bool,
    running: bool,
    closing: bool,
    live: bool,
}

struct ContextLifecycle {
    state: Mutex<ContextState>,
    changed: Condvar,
}

// SAFETY: Access to `ctx` is synchronized by `state` and `changed`: teardown waits until
// `active_ops == 0` and `!running`, and no new operation can acquire `ctx` while `closing`.
unsafe impl Send for ContextLifecycle {}
// SAFETY: All interior state is guarded by `Mutex<ContextState>`.
unsafe impl Sync for ContextLifecycle {}

impl ContextLifecycle {
    fn new() -> Self {
        Self {
            state: Mutex::new(ContextState {
                ctx: std::ptr::null_mut(),
                active_ops: 0,
                opening: false,
                running: false,
                closing: false,
                live: false,
            }),
            changed: Condvar::new(),
        }
    }

    fn try_begin_open(&self) -> Option<OpenGuard<'_>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.opening || state.running || state.closing {
            return None;
        }
        state.opening = true;
        Some(OpenGuard { lifecycle: self })
    }

    fn try_begin_run(&self) -> Option<RunGuard<'_>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.opening || state.running || state.closing || !state.live || state.ctx.is_null() {
            return None;
        }
        state.running = true;
        Some(RunGuard {
            lifecycle: self,
            ctx: state.ctx,
        })
    }

    fn try_acquire_live(&self) -> Option<ContextGuard<'_>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.live || state.opening || state.closing || state.ctx.is_null() {
            return None;
        }
        state.active_ops += 1;
        Some(ContextGuard {
            lifecycle: self,
            ctx: state.ctx,
        })
    }

    fn try_acquire_active(&self) -> Option<ContextGuard<'_>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closing || state.ctx.is_null() {
            return None;
        }
        state.active_ops += 1;
        Some(ContextGuard {
            lifecycle: self,
            ctx: state.ctx,
        })
    }

    fn callback_ctx(&self) -> *mut rdpContext {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closing {
            std::ptr::null_mut()
        } else {
            state.ctx
        }
    }

    fn begin_close(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closing = true;
        state.live = false;
    }

    fn wait_and_take_for_free(&self) -> *mut rdpContext {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.active_ops > 0 || state.running {
            state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        let ctx = std::mem::replace(&mut state.ctx, std::ptr::null_mut());
        state.closing = false;
        self.changed.notify_all();
        ctx
    }

    fn set_ctx(&self, ctx: *mut rdpContext) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.ctx = ctx;
    }

    fn set_live(&self, live: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.live = live;
    }
}

struct OpenGuard<'a> {
    lifecycle: &'a ContextLifecycle,
}

impl Drop for OpenGuard<'_> {
    fn drop(&mut self) {
        let mut state = self
            .lifecycle
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.opening = false;
        state.closing = false;
        self.lifecycle.changed.notify_all();
    }
}

struct RunGuard<'a> {
    lifecycle: &'a ContextLifecycle,
    ctx: *mut rdpContext,
}

impl Drop for RunGuard<'_> {
    fn drop(&mut self) {
        let mut state = self
            .lifecycle
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.running = false;
        state.live = false;
        self.lifecycle.changed.notify_all();
    }
}

struct ContextGuard<'a> {
    lifecycle: &'a ContextLifecycle,
    ctx: *mut rdpContext,
}

impl Drop for ContextGuard<'_> {
    fn drop(&mut self) {
        let mut state = self
            .lifecycle
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.active_ops -= 1;
        if state.active_ops == 0 {
            self.lifecycle.changed.notify_all();
        }
    }
}

struct SessionShared {
    logger: Mutex<Option<Logger>>,
    sending: Mutex<()>,
    gdi: Mutex<()>,
    slowest_us: AtomicI64,
    ack_value: AtomicI32,
    see_enabled: AtomicBool,
    lit: AtomicU16,
    lights: Mutex<Option<LightsCallback>>,
    lifecycle: ContextLifecycle,
    over_event: Mutex<Option<Arc<OwnedHandle>>>,
}

impl SessionShared {
    fn new() -> Self {
        Self {
            logger: Mutex::new(None),
            sending: Mutex::new(()),
            gdi: Mutex::new(()),
            slowest_us: AtomicI64::new(0),
            ack_value: AtomicI32::new(1),
            see_enabled: AtomicBool::new(false),
            lit: AtomicU16::new(0),
            lights: Mutex::new(None),
            lifecycle: ContextLifecycle::new(),
            over_event: Mutex::new(None),
        }
    }

    fn note(&self, text: &str) {
        let guard = self.logger.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(logger) = guard.as_ref() {
            let _ = logger.log(text);
        }
    }

    fn ensure_logger(&self, path: &Path) {
        let mut guard = self.logger.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Logger::open_truncate(path, LogStyle::WorkerLf).ok();
        }
    }
}

pub struct FreeRdpSession {
    shared: Arc<SessionShared>,
    ledger_thread: Mutex<Option<JoinHandle<()>>>,
}

impl Default for FreeRdpSession {
    fn default() -> Self {
        Self::new()
    }
}

impl FreeRdpSession {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(SessionShared::new()),
            ledger_thread: Mutex::new(None),
        }
    }

    fn signal_over(&self) {
        let guard = self
            .shared
            .over_event
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(ev) = guard.as_ref() {
            // SAFETY: `ev` holds a valid Win32 event handle.
            unsafe {
                let _ = SetEvent(ev.as_raw());
            }
        }
    }

    fn stop_and_free_context(&self) {
        self.shared.lifecycle.begin_close();
        self.signal_over();
        if let Some(handle) = self
            .ledger_thread
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = handle.join();
        }
        *self
            .shared
            .over_event
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;

        let ctx = self.shared.lifecycle.wait_and_take_for_free();
        if !ctx.is_null() {
            // SAFETY: `ctx` was allocated by `freerdp_client_context_new`; `ledger_thread` has
            // been joined, `closing` prevents new operations, and `wait_and_take_for_free` waited
            // until `active_ops == 0` and `!running`.
            unsafe {
                freerdp_client_context_free(ctx);
            }
        }
    }

    fn timed_send<F>(&self, f: F) -> i32
    where
        F: FnOnce(*mut rdpContext) -> FreerdpBool,
    {
        let Some(guard) = self.shared.lifecycle.try_acquire_live() else {
            return 0;
        };
        let _sending = self
            .shared
            .sending
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let began = clock_us();
        let res = f(guard.ctx);
        let took = clock_us().saturating_sub(began);
        self.shared.slowest_us.fetch_max(took, Ordering::AcqRel);
        res
    }
}

impl Drop for FreeRdpSession {
    fn drop(&mut self) {
        self.stop_and_free_context();
        release_active_session(&ACTIVE_SESSION, &self.shared);
    }
}

impl RdpSession for FreeRdpSession {
    fn open(&self, params: &RdpOpenParams) -> Result<(), u32> {
        let Some(_open_guard) = self.shared.lifecycle.try_begin_open() else {
            return Err(1);
        };
        if !try_claim_active_session(&ACTIVE_SESSION, &self.shared) {
            return Err(1);
        }
        let mut active_guard = ActiveSessionGuard {
            slot: &ACTIVE_SESSION,
            shared: &self.shared,
            armed: true,
        };

        let cfg = SeatConfig {
            tune: params.tune.clone(),
            ..SeatConfig::default()
        };
        let knob = |name: &str, default: i32| cfg.knob(name, default);

        self.shared
            .ack_value
            .store(knob("ack", 1), Ordering::Release);
        self.shared
            .see_enabled
            .store(knob("see", 0) != 0, Ordering::Release);

        if knob("log", 0) != 0 {
            set_env_var("WLOG_FILTER", "com.freerdp.channels.rdpsnd.client:DEBUG");
        }
        self.shared.ensure_logger(&params.log_path);

        let folder = params
            .log_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        set_env_var("WLOG_APPENDER", "FILE");
        set_env_var("WLOG_LEVEL", "WARN");
        set_env_var_os("WLOG_FILEAPPENDER_OUTPUT_FILE_PATH", folder);
        set_env_var("WLOG_FILEAPPENDER_OUTPUT_FILE_NAME", "freerdp.log");

        self.stop_and_free_context();

        let entry = RDP_CLIENT_ENTRY_POINTS_V1 {
            Size: size_of::<RDP_CLIENT_ENTRY_POINTS_V1>() as DWORD,
            Version: RDP_CLIENT_INTERFACE_VERSION,
            ContextSize: size_of::<rdpClientContext>() as DWORD,
            ClientNew: Some(client_new),
            ClientFree: Some(client_free),
            ..Default::default()
        };

        // SAFETY: `entry` is initialized with `Size`, `Version`, `ContextSize`, and callbacks.
        let ctx = unsafe { freerdp_client_context_new(&entry) };
        if ctx.is_null() {
            return Err(1);
        }
        self.shared.lifecycle.set_ctx(ctx);

        // SAFETY: `ctx` is a valid non-null `rdpContext*` returned by `freerdp_client_context_new`.
        let (settings, pub_sub, instance) =
            unsafe { ((*ctx).settings, (*ctx).pubSub, (*ctx).instance) };
        // SAFETY: `pub_sub` is valid for `ctx`; subscribes `on_channel_connected`.
        unsafe {
            PubSub_SubscribeChannelConnected(pub_sub, Some(on_channel_connected));
        }

        let pc = computer_name();

        set_str(settings, FreeRDP_ServerHostname, "localhost");
        set_str(settings, FreeRDP_ClientAddress, "0.0.0.0");
        set_str(settings, FreeRDP_AuthenticationServiceClass, "vs-debug");
        set_str(settings, FreeRDP_AuthenticationPackageList, "ntlm");
        set_bool(settings, FreeRDP_ConnectChildSession, true);
        set_bool(settings, FreeRDP_VmConnectMode, true);
        set_bool(settings, FreeRDP_NegotiateSecurityLayer, false);
        set_bool(settings, FreeRDP_NlaSecurity, true);
        set_u32(settings, FreeRDP_AuthenticationLevel, 0);
        // A child session never sends the Early User Authorization result, and logon hangs.
        set_bool(settings, FreeRDP_ExtSecurity, false);
        set_str(settings, FreeRDP_Domain, &pc);
        set_str(settings, FreeRDP_Username, &params.user);
        set_str(settings, FreeRDP_Password, &params.password);
        set_bool(settings, FreeRDP_AutoLogonEnabled, true);

        // SAFETY: `settings` is a valid `rdpSettings*`.
        unsafe {
            freerdp_set_connection_type(settings, CONNECTION_TYPE_LAN);
            freerdp_performance_flags_make(settings);
        }
        set_bool(settings, FreeRDP_NetworkAutoDetect, true);
        set_u32(settings, FreeRDP_ColorDepth, knob("depth", 32) as u32);
        set_bool(
            settings,
            FreeRDP_SupportGraphicsPipeline,
            knob("gfx", 1) != 0,
        );
        if knob("thin", 1) != 0 {
            set_bool(settings, FreeRDP_GfxThinClient, true);
            // Otherwise TermService uses the Progressive encoder and crashes in it.
            let only_versions_8 = !3u32;
            set_u32(settings, FreeRDP_GfxCapsFilter, only_versions_8);
        }
        set_u32(settings, FreeRDP_DesktopWidth, params.width as u32);
        set_u32(settings, FreeRDP_DesktopHeight, params.height as u32);
        set_u32(settings, FreeRDP_DesktopScaleFactor, params.scale as u32);
        set_u32(settings, FreeRDP_DeviceScaleFactor, 100);
        set_bool(settings, FreeRDP_FastPathInput, true);
        set_bool(settings, FreeRDP_HasRelativeMouseEvent, true);
        set_bool(settings, FreeRDP_UnicodeInput, true);
        set_bool(settings, FreeRDP_RedirectClipboard, false);

        let own = knob("ear", 1) != 0;
        // SAFETY: `waveOutGetNumDevs` takes no pointers and queries audio output count.
        let has_wave_out = unsafe { waveOutGetNumDevs() } != 0;
        if own || has_wave_out {
            let rdpsnd = b"rdpsnd\0";
            let sys = if own {
                b"sys:fake\0".as_slice()
            } else {
                b"sys:winmm\0".as_slice()
            };
            let target = cstring_lossy(&format!("dev:{}", params.sound));
            let delay = cstring_lossy(&format!("latency:{}", knob("latency", 100)));
            let mut player: [*const c_char; 4] = [
                rdpsnd.as_ptr().cast(),
                sys.as_ptr().cast(),
                target.as_ptr(),
                delay.as_ptr(),
            ];
            set_bool(settings, FreeRDP_AudioPlayback, true);
            // SAFETY: `settings` is valid and `player` holds 4 NUL-terminated C strings.
            unsafe {
                freerdp_client_add_static_channel(settings, 4, player.as_mut_ptr());
                freerdp_client_add_dynamic_channel(settings, 4, player.as_mut_ptr());
            }
        }

        self.shared.note(&format!(
            "connecting as {pc}\\{}, tune: {}",
            params.user, params.tune,
        ));

        // SAFETY: `instance` is valid and configured.
        let connected = unsafe { freerdp_connect(instance) };
        if connected == 0 {
            // SAFETY: `ctx` is valid after failed `freerdp_connect`.
            let (err, msg) = unsafe {
                let code = freerdp_get_last_error(ctx);
                let text = cstr_lossy(freerdp_get_last_error_string(code));
                (code, text)
            };
            self.shared.note(&format!("FAILED {err:08x} {msg}"));
            self.stop_and_free_context();
            return Err(if err != 0 { err } else { 1 });
        }

        if let Ok(over) = create_manual_event() {
            let over = Arc::new(over);
            *self
                .shared
                .over_event
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&over));
            if knob("log", 0) != 0 {
                let ledger_shared = Arc::clone(&self.shared);
                let handle = thread::spawn(move || ledger_loop(&ledger_shared, &over));
                *self.ledger_thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
            }
        }
        self.shared.lifecycle.set_live(true);
        active_guard.armed = false;

        Ok(())
    }

    fn run(&self) {
        let Some(run_guard) = self.shared.lifecycle.try_begin_run() else {
            return;
        };
        let ctx = run_guard.ctx;
        let mut raw_handles: [freerdp_sys::HANDLE; 64] = [std::ptr::null_mut(); 64];
        let mut win_handles: [HANDLE; 64] = [HANDLE::default(); 64];

        loop {
            // SAFETY: `ctx` remains valid while `run_guard` is held.
            if unsafe { freerdp_shall_disconnect_context(ctx) } != 0 {
                break;
            }
            // SAFETY: `raw_handles` has capacity 64.
            let count = unsafe { freerdp_get_event_handles(ctx, raw_handles.as_mut_ptr(), 64) };
            if count == 0 || count > 64 {
                break;
            }
            let n = count as usize;
            for i in 0..n {
                win_handles[i] = HANDLE(raw_handles[i]);
            }
            // SAFETY: `win_handles[..n]` contains valid FreeRDP event handles.
            let wait = unsafe { WaitForMultipleObjects(&win_handles[..n], false, 1000) };
            if wait == WAIT_FAILED {
                break;
            }
            let checked = {
                let _gdi = self.shared.gdi.lock().unwrap_or_else(|e| e.into_inner());
                // SAFETY: `ctx` remains valid while `run_guard` is held, and `gdi` serializes
                // event-thread graphics updates and `desktop_resize()` with `capture_bmp()`.
                unsafe { freerdp_check_event_handles(ctx) }
            };
            if checked == 0 {
                break;
            }
        }

        self.shared.lifecycle.set_live(false);
        self.signal_over();
        // SAFETY: `ctx` remains valid while `run_guard` is held.
        let (err, msg) = unsafe {
            let code = freerdp_get_last_error(ctx);
            let text = cstr_lossy(freerdp_get_last_error_string(code));
            (code, text)
        };
        self.shared.note(&format!("over {err:08x} {msg}"));
    }

    fn send_rel_mouse(&self, flags: u16, x: i16, y: i16) -> i32 {
        self.timed_send(|ctx| {
            // SAFETY: `ctx` and `(*ctx).input` remain valid while `ContextGuard` is held.
            unsafe { freerdp_input_send_rel_mouse_event((*ctx).input, flags, x, y) }
        })
    }

    fn send_wheel(&self, flags: u16) -> i32 {
        self.timed_send(|ctx| {
            // SAFETY: `ctx` and `(*ctx).input` remain valid while `ContextGuard` is held.
            unsafe { freerdp_input_send_mouse_event((*ctx).input, flags, 0, 0) }
        })
    }

    fn send_key(&self, scan: u32, down: bool, repeat: bool) -> i32 {
        self.timed_send(|ctx| {
            // SAFETY: `ctx` and `(*ctx).input` remain valid while `ContextGuard` is held.
            unsafe {
                freerdp_input_send_keyboard_event_ex(
                    (*ctx).input,
                    FreerdpBool::from(down),
                    FreerdpBool::from(repeat),
                    scan,
                )
            }
        })
    }

    fn send_unicode(&self, text: &str) {
        let Some(guard) = self.shared.lifecycle.try_acquire_live() else {
            return;
        };
        let release = KBD_FLAGS_RELEASE as UINT16;
        for unit in text.encode_utf16() {
            for way in [0u16, release] {
                let _sending = self
                    .shared
                    .sending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                // SAFETY: `guard.ctx` and `(*guard.ctx).input` remain valid while `guard` is held.
                unsafe {
                    freerdp_input_send_unicode_keyboard_event((*guard.ctx).input, way, unit);
                }
            }
        }
    }

    fn save_bmp(&self, path: &Path) -> bool {
        if !self.shared.see_enabled.load(Ordering::Acquire) {
            return false;
        }
        let Some((file_hdr, info_hdr, pixels)) = capture_bmp(&self.shared) else {
            return false;
        };
        let Ok(mut file) = File::create(path) else {
            return false;
        };
        file.write_all(&file_hdr).is_ok()
            && file.write_all(&info_hdr).is_ok()
            && file.write_all(&pixels).is_ok()
    }

    fn set_lights_callback(&self, cb: LightsCallback) {
        let mut guard = self.shared.lights.lock().unwrap_or_else(|e| e.into_inner());
        let flags = self.shared.lit.load(Ordering::Acquire);
        cb(flags);
        *guard = Some(cb);
    }
}

fn ledger_loop(shared: &SessionShared, over: &OwnedHandle) {
    let mut prev_in = 0u64;
    let mut prev_out = 0u64;
    loop {
        // SAFETY: `over` is a valid Win32 event handle.
        let wait = unsafe { WaitForSingleObject(over.as_raw(), 1000) };
        if wait != WAIT_TIMEOUT {
            break;
        }
        let Some(guard) = shared.lifecycle.try_acquire_active() else {
            break;
        };
        let mut cur_in = 0u64;
        let mut cur_out = 0u64;
        // SAFETY: `guard.ctx` remains valid while `guard` is held.
        unsafe {
            let rdp = (*guard.ctx).rdp;
            if !rdp.is_null() {
                freerdp_get_stats(
                    rdp,
                    &mut cur_in,
                    &mut cur_out,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
            }
        }
        drop(guard);
        let worst = shared.slowest_us.swap(0, Ordering::AcqRel);
        shared.note(&format!(
            "in {} KB out {} KB, slowest send {} us",
            cur_in.saturating_sub(prev_in) / 1024,
            cur_out.saturating_sub(prev_out) / 1024,
            worst,
        ));
        prev_in = cur_in;
        prev_out = cur_out;
    }
}

fn capture_bmp(shared: &SessionShared) -> Option<([u8; 14], [u8; 40], Vec<u8>)> {
    let guard = shared.lifecycle.try_acquire_live()?;
    let _gdi = shared.gdi.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: `guard.ctx` remains valid while `guard` is held, `gdi` serializes access with
    // `freerdp_check_event_handles()` / `desktop_resize()`, and `gdi` + `primary_buffer` are
    // checked before use.
    let (width, height, stride, buf_ptr) = unsafe {
        let g = (*guard.ctx).gdi;
        if g.is_null() || (*g).primary_buffer.is_null() {
            return None;
        }
        ((*g).width, (*g).height, (*g).stride, (*g).primary_buffer)
    };
    let (file_hdr, info_hdr, image_size) = build_bmp_headers(width, height, stride)?;
    // SAFETY: `primary_buffer` holds at least `stride * height` bytes for the GDI surface, and
    // we copy into an owned buffer before releasing `gdi` and `guard`.
    let pixels = unsafe { std::slice::from_raw_parts(buf_ptr, image_size).to_vec() };
    Some((file_hdr, info_hdr, pixels))
}

struct ActiveSessionGuard<'a> {
    slot: &'a Mutex<Option<Arc<SessionShared>>>,
    shared: &'a Arc<SessionShared>,
    armed: bool,
}

impl Drop for ActiveSessionGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            release_active_session(self.slot, self.shared);
        }
    }
}

fn try_claim_active_session(
    slot: &Mutex<Option<Arc<SessionShared>>>,
    shared: &Arc<SessionShared>,
) -> bool {
    let mut active = slot.lock().unwrap_or_else(|e| e.into_inner());
    match active.as_ref() {
        Some(existing) if !Arc::ptr_eq(existing, shared) => false,
        _ => {
            *active = Some(Arc::clone(shared));
            true
        }
    }
}

fn release_active_session(slot: &Mutex<Option<Arc<SessionShared>>>, shared: &Arc<SessionShared>) {
    let mut active = slot.lock().unwrap_or_else(|e| e.into_inner());
    if active.as_ref().is_some_and(|s| Arc::ptr_eq(s, shared)) {
        *active = None;
    }
}

fn active_shared() -> Option<Arc<SessionShared>> {
    ACTIVE_SESSION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(Arc::clone)
}

unsafe extern "C" fn client_new(instance: *mut freerdp, _context: *mut rdpContext) -> FreerdpBool {
    if instance.is_null() {
        return 0;
    }
    // SAFETY: `instance` was checked non-null and points to a `freerdp` struct.
    unsafe {
        (*instance).PreConnect = Some(pre_connect);
        (*instance).PostConnect = Some(post_connect);
        (*instance).PostDisconnect = Some(post_disconnect);
        (*instance).VerifyCertificateEx = Some(verify_certificate_ex);
    }
    1
}

unsafe extern "C" fn client_free(_instance: *mut freerdp, _context: *mut rdpContext) {}

unsafe extern "C" fn pre_connect(_instance: *mut freerdp) -> FreerdpBool {
    1
}

unsafe extern "C" fn post_connect(instance: *mut freerdp) -> FreerdpBool {
    if instance.is_null() {
        return 0;
    }
    // SAFETY: `instance` is valid during `PostConnect`.
    if unsafe { gdi_init(instance, PIXEL_FORMAT_BGRX32) } == 0 {
        return 0;
    }
    // SAFETY: `instance` is valid; check `context` before dereferencing.
    let ctx = unsafe { (*instance).context };
    if ctx.is_null() {
        return 0;
    }
    let shared = active_shared();
    let see = shared
        .as_ref()
        .is_some_and(|s| s.see_enabled.load(Ordering::Acquire));

    // SAFETY: `ctx` and `(*ctx).settings` / `(*ctx).update` are valid during `PostConnect`.
    let rel = unsafe {
        freerdp_settings_set_bool(
            (*ctx).settings,
            FreeRDP_DeactivateClientDecoding,
            FreerdpBool::from(!see),
        );
        let update = (*ctx).update;
        if !update.is_null() {
            (*update).DesktopResize = Some(desktop_resize);
            (*update).SetKeyboardIndicators = Some(set_keyboard_indicators);
        }
        freerdp_settings_get_bool((*ctx).settings, FreeRDP_HasRelativeMouseEvent)
    };
    if let Some(s) = shared {
        s.note(&format!("connected, relative mouse {rel}"));
    }
    1
}

unsafe extern "C" fn post_disconnect(instance: *mut freerdp) {
    if !instance.is_null() {
        // SAFETY: `instance` is valid during `PostDisconnect`.
        unsafe {
            gdi_free(instance);
        }
    }
}

unsafe extern "C" fn verify_certificate_ex(
    _instance: *mut freerdp,
    _host: *const c_char,
    _port: UINT16,
    _common_name: *const c_char,
    _subject: *const c_char,
    _issuer: *const c_char,
    _fingerprint: *const c_char,
    _flags: DWORD,
) -> DWORD {
    2
}

unsafe extern "C" fn desktop_resize(ctx: *mut rdpContext) -> FreerdpBool {
    if ctx.is_null() {
        return 0;
    }
    // SAFETY: `ctx` is valid during `DesktopResize` callback.
    unsafe {
        let width = freerdp_settings_get_uint32((*ctx).settings, FreeRDP_DesktopWidth);
        let height = freerdp_settings_get_uint32((*ctx).settings, FreeRDP_DesktopHeight);
        gdi_resize((*ctx).gdi, width, height)
    }
}

unsafe extern "C" fn set_keyboard_indicators(_ctx: *mut rdpContext, flags: UINT16) -> FreerdpBool {
    if let Some(shared) = active_shared() {
        shared.note(&format!("lights {flags:x}"));
        shared.lit.store(flags, Ordering::Release);
        let guard = shared.lights.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cb) = guard.as_ref() {
            cb(flags);
        }
    }
    1
}

unsafe extern "C" fn mute_gfx_open(
    _context: *mut RdpgfxClientContext,
    _do_caps_advertise: *mut FreerdpBool,
    acknowledge: *mut FreerdpBool,
) -> UINT {
    let ack = active_shared().map_or(1, |s| s.ack_value.load(Ordering::Acquire));
    if !acknowledge.is_null() {
        // SAFETY: `acknowledge` is a valid out-pointer from FreeRDP `RdpgfxClientContext::OnOpen`.
        unsafe {
            *acknowledge = ack;
        }
    }
    CHANNEL_RC_OK
}

unsafe extern "C" fn on_channel_connected(
    _context: *mut c_void,
    e: *const ChannelConnectedEventArgs,
) {
    if e.is_null() {
        return;
    }
    // SAFETY: `e` is non-null and points to `ChannelConnectedEventArgs`.
    let (name_ptr, interface) = unsafe { ((*e).name, (*e).pInterface) };
    if name_ptr.is_null() {
        return;
    }
    // SAFETY: `name_ptr` is a NUL-terminated channel name string from FreeRDP.
    let name = unsafe { CStr::from_ptr(name_ptr) };
    let Some(shared) = active_shared() else {
        return;
    };
    shared.note(&format!("channel {}", name.to_string_lossy()));

    if name.to_bytes_with_nul() != RDPGFX_DVC_CHANNEL_NAME.as_slice() || interface.is_null() {
        return;
    }
    let pictures = interface.cast::<RdpgfxClientContext>();
    if shared.see_enabled.load(Ordering::Acquire) {
        let ctx = shared.lifecycle.callback_ctx();
        if !ctx.is_null() {
            // SAFETY: `on_channel_connected` runs synchronously within `open()` or `run()`,
            // which keep `ctx` alive via `OpenGuard` or `RunGuard`, and `pictures` is provided
            // by FreeRDP.
            unsafe {
                gdi_graphics_pipeline_init((*ctx).gdi, pictures);
            }
        }
    } else {
        // SAFETY: `pictures` points to an `RdpgfxClientContext` provided by FreeRDP.
        unsafe {
            (*pictures).OnOpen = Some(mute_gfx_open);
        }
    }
}

fn build_bmp_headers(width: i32, height: i32, stride: u32) -> Option<([u8; 14], [u8; 40], usize)> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let image_size = stride.checked_mul(height as u32)?;
    let header_bytes = 14u32 + 40u32;
    let file_size = header_bytes.checked_add(image_size)?;

    let mut file_hdr = [0u8; 14];
    file_hdr[0..2].copy_from_slice(&0x4d42u16.to_le_bytes());
    file_hdr[2..6].copy_from_slice(&file_size.to_le_bytes());
    file_hdr[10..14].copy_from_slice(&header_bytes.to_le_bytes());

    let mut info_hdr = [0u8; 40];
    info_hdr[0..4].copy_from_slice(&40u32.to_le_bytes());
    info_hdr[4..8].copy_from_slice(&width.to_le_bytes());
    info_hdr[8..12].copy_from_slice(&(-height).to_le_bytes());
    info_hdr[12..14].copy_from_slice(&1u16.to_le_bytes());
    info_hdr[14..16].copy_from_slice(&32u16.to_le_bytes());
    info_hdr[20..24].copy_from_slice(&image_size.to_le_bytes());

    Some((file_hdr, info_hdr, image_size as usize))
}

fn set_str(settings: *mut rdpSettings, key: FreeRDP_Settings_Keys_String, val: &str) {
    let cstr = cstring_lossy(val);
    // SAFETY: `settings` is a valid `rdpSettings*` and `cstr` is NUL-terminated.
    unsafe {
        freerdp_settings_set_string(settings, key, cstr.as_ptr());
    }
}

fn set_bool(settings: *mut rdpSettings, key: FreeRDP_Settings_Keys_Bool, val: bool) {
    // SAFETY: `settings` is a valid `rdpSettings*`.
    unsafe {
        freerdp_settings_set_bool(settings, key, FreerdpBool::from(val));
    }
}

fn set_u32(settings: *mut rdpSettings, key: FreeRDP_Settings_Keys_UInt32, val: u32) {
    // SAFETY: `settings` is a valid `rdpSettings*`.
    unsafe {
        freerdp_settings_set_uint32(settings, key, val);
    }
}

fn cstring_lossy(s: &str) -> CString {
    CString::new(s).unwrap_or_else(|_| {
        let cleaned: String = s.chars().filter(|&c| c != '\0').collect();
        CString::new(cleaned).unwrap_or_default()
    })
}

fn cstr_lossy(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: caller passes a NUL-terminated C string pointer from FreeRDP.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

fn set_env_var(key: &str, val: &str) {
    let k = to_wide(key);
    let v = to_wide(val);
    // SAFETY: `k` and `v` are NUL-terminated UTF-16 strings.
    unsafe {
        let _ = SetEnvironmentVariableW(PCWSTR(k.as_ptr()), PCWSTR(v.as_ptr()));
    }
}

fn set_env_var_os(key: &str, val: &Path) {
    let k = to_wide(key);
    let v = to_wide_os(val.as_os_str());
    // SAFETY: `k` and `v` are NUL-terminated UTF-16 strings.
    unsafe {
        let _ = SetEnvironmentVariableW(PCWSTR(k.as_ptr()), PCWSTR(v.as_ptr()));
    }
}

fn computer_name() -> String {
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` has capacity `len` wide characters.
    let ok = unsafe { GetComputerNameExW(ComputerNameNetBIOS, PWSTR(buf.as_mut_ptr()), &mut len) };
    if ok.is_ok() {
        from_wide(&buf[..len as usize])
    } else {
        String::new()
    }
}

fn clock_us() -> i64 {
    let mut count = 0i64;
    let mut freq = 0i64;
    // SAFETY: `count` and `freq` are valid stack `i64` out-pointers.
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut freq);
    }
    if freq <= 0 {
        0
    } else {
        ((i128::from(count) * 1_000_000) / i128::from(freq)) as i64
    }
}

fn create_manual_event() -> Result<OwnedHandle, ()> {
    // SAFETY: creates an unnamed manual-reset unsignaled event.
    let raw = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.map_err(|_| ())?;
    // SAFETY: `raw` is a newly created kernel event handle.
    unsafe { OwnedHandle::from_raw(raw) }.ok_or(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::NonNull;
    use std::sync::mpsc;
    use std::time::Duration;

    fn fake_ctx() -> *mut rdpContext {
        NonNull::<rdpContext>::dangling().as_ptr()
    }

    #[test]
    fn bmp_headers_match_top_down_bgrx32() {
        let (file_hdr, info_hdr, size) = build_bmp_headers(1920, 1080, 1920 * 4).unwrap();
        assert_eq!(size, 1920 * 1080 * 4);
        assert_eq!(&file_hdr[0..2], b"BM");
        let bf_size = u32::from_le_bytes(file_hdr[2..6].try_into().unwrap());
        let bf_off = u32::from_le_bytes(file_hdr[10..14].try_into().unwrap());
        let bi_size = u32::from_le_bytes(info_hdr[0..4].try_into().unwrap());
        let bi_width = i32::from_le_bytes(info_hdr[4..8].try_into().unwrap());
        let bi_height = i32::from_le_bytes(info_hdr[8..12].try_into().unwrap());
        let bi_planes = u16::from_le_bytes(info_hdr[12..14].try_into().unwrap());
        let bi_bits = u16::from_le_bytes(info_hdr[14..16].try_into().unwrap());
        assert_eq!(bf_size, 54 + size as u32);
        assert_eq!(bf_off, 54);
        assert_eq!(bi_size, 40);
        assert_eq!(bi_width, 1920);
        assert_eq!(bi_height, -1080);
        assert_eq!(bi_planes, 1);
        assert_eq!(bi_bits, 32);
    }

    #[test]
    fn open_is_rejected_while_opening_running_or_closing() {
        let lifecycle = ContextLifecycle::new();

        {
            let _open = lifecycle.try_begin_open().expect("first open");
            assert!(lifecycle.try_begin_open().is_none());
            assert!(lifecycle.try_begin_run().is_none());
            assert!(lifecycle.try_acquire_live().is_none());
        }

        lifecycle.set_ctx(fake_ctx());
        assert!(lifecycle.try_begin_run().is_none());
        lifecycle.set_live(true);

        {
            let _run = lifecycle.try_begin_run().expect("run after open");
            assert!(lifecycle.try_begin_open().is_none());
            assert!(lifecycle.try_begin_run().is_none());
            assert!(lifecycle.try_acquire_live().is_some());
        }

        assert!(lifecycle.try_begin_run().is_none());
        assert!(lifecycle.try_acquire_live().is_none());

        lifecycle.begin_close();
        assert!(lifecycle.try_begin_open().is_none());
        assert!(lifecycle.try_acquire_active().is_none());
        assert!(lifecycle.callback_ctx().is_null());

        assert_eq!(lifecycle.wait_and_take_for_free(), fake_ctx());
        assert!(lifecycle.try_begin_open().is_some());
    }

    #[test]
    fn open_guard_resets_opening_and_closing_on_drop() {
        let lifecycle = ContextLifecycle::new();
        {
            let _open = lifecycle.try_begin_open().expect("open");
            lifecycle.begin_close();
            assert!(lifecycle.try_begin_open().is_none());
        }
        assert!(lifecycle.try_begin_open().is_some());
    }

    #[test]
    fn teardown_waits_for_active_context_guard() {
        let lifecycle = Arc::new(ContextLifecycle::new());
        let expected = fake_ctx();
        lifecycle.set_ctx(expected);
        lifecycle.set_live(true);

        let guard = lifecycle.try_acquire_live().expect("active op");
        let (started_tx, started_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();

        let closer = Arc::clone(&lifecycle);
        let handle = thread::spawn(move || {
            closer.begin_close();
            started_tx.send(()).unwrap();
            let freed = closer.wait_and_take_for_free();
            done_tx.send(freed as usize).unwrap();
        });

        started_rx.recv().unwrap();
        assert!(lifecycle.try_acquire_live().is_none());
        assert!(lifecycle.try_acquire_active().is_none());
        assert!(lifecycle.try_begin_open().is_none());
        assert!(lifecycle.try_begin_run().is_none());
        assert!(lifecycle.callback_ctx().is_null());
        assert!(matches!(
            done_rx.recv_timeout(Duration::from_millis(50)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));

        drop(guard);
        let freed = done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(freed, expected as usize);
        handle.join().unwrap();
    }

    #[test]
    fn teardown_waits_for_run_guard() {
        let lifecycle = Arc::new(ContextLifecycle::new());
        let expected = fake_ctx();
        lifecycle.set_ctx(expected);
        lifecycle.set_live(true);

        let run_guard = lifecycle.try_begin_run().expect("run");
        let (started_tx, started_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();

        let closer = Arc::clone(&lifecycle);
        let handle = thread::spawn(move || {
            closer.begin_close();
            started_tx.send(()).unwrap();
            let freed = closer.wait_and_take_for_free();
            done_tx.send(freed as usize).unwrap();
        });

        started_rx.recv().unwrap();
        assert!(matches!(
            done_rx.recv_timeout(Duration::from_millis(50)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));

        drop(run_guard);
        let freed = done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(freed, expected as usize);
        handle.join().unwrap();
    }

    #[test]
    fn second_session_cannot_claim_active_slot_until_released() {
        let slot: Mutex<Option<Arc<SessionShared>>> = Mutex::new(None);
        let first = Arc::new(SessionShared::new());
        let second = Arc::new(SessionShared::new());

        assert!(try_claim_active_session(&slot, &first));
        assert!(try_claim_active_session(&slot, &first));
        assert!(!try_claim_active_session(&slot, &second));
        assert!(Arc::ptr_eq(slot.lock().unwrap().as_ref().unwrap(), &first));

        release_active_session(&slot, &second);
        assert!(Arc::ptr_eq(slot.lock().unwrap().as_ref().unwrap(), &first));

        release_active_session(&slot, &first);
        assert!(slot.lock().unwrap().is_none());
        assert!(try_claim_active_session(&slot, &second));
    }

    #[test]
    fn active_session_guard_releases_unless_disarmed() {
        let slot: Mutex<Option<Arc<SessionShared>>> = Mutex::new(None);
        let session = Arc::new(SessionShared::new());

        assert!(try_claim_active_session(&slot, &session));
        {
            let _guard = ActiveSessionGuard {
                slot: &slot,
                shared: &session,
                armed: true,
            };
        }
        assert!(slot.lock().unwrap().is_none());

        assert!(try_claim_active_session(&slot, &session));
        {
            let mut guard = ActiveSessionGuard {
                slot: &slot,
                shared: &session,
                armed: true,
            };
            guard.armed = false;
        }
        assert!(Arc::ptr_eq(
            slot.lock().unwrap().as_ref().unwrap(),
            &session
        ));
    }

    #[test]
    fn capture_bmp_waits_for_gdi_lock_and_copies_pixels() {
        let shared = Arc::new(SessionShared::new());
        let mut pixels = vec![0x11u8, 0x22, 0x33, 0xff, 0x44, 0x55, 0x66, 0xff];
        // SAFETY: zero-initializing `rdpGdi` and `rdpContext` for unit-testing `capture_bmp`.
        let mut gdi_struct: freerdp_sys::rdpGdi = unsafe { std::mem::zeroed() };
        gdi_struct.width = 2;
        gdi_struct.height = 1;
        gdi_struct.stride = 8;
        gdi_struct.primary_buffer = pixels.as_mut_ptr();
        // SAFETY: zero-initializing `rdpContext`; only `gdi` is read by `capture_bmp`.
        let mut ctx_struct: rdpContext = unsafe { std::mem::zeroed() };
        ctx_struct.gdi = &mut gdi_struct;

        shared.lifecycle.set_ctx(&mut ctx_struct);
        shared.lifecycle.set_live(true);

        let gdi_guard = shared.gdi.lock().unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let reader = Arc::clone(&shared);
        let handle = thread::spawn(move || {
            started_tx.send(()).unwrap();
            let result = capture_bmp(&reader).map(|(_, _, data)| data);
            done_tx.send(result).unwrap();
        });

        started_rx.recv().unwrap();
        assert!(matches!(
            done_rx.recv_timeout(Duration::from_millis(50)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));

        let updated = vec![0xaa, 0xbb, 0xcc, 0xff, 0xdd, 0xee, 0x12, 0xff];
        pixels.copy_from_slice(&updated);
        drop(gdi_guard);

        let copied = done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(copied, Some(updated));
        handle.join().unwrap();
        shared.lifecycle.set_ctx(std::ptr::null_mut());
    }
}
