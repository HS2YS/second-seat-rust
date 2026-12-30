use seat_core::protocol::Phase;

pub const ICON_SIZE: usize = 32;

const COLOR_QUIET: u32 = 0xFF8C_8C8C;
const COLOR_OPEN: u32 = 0xFF2E_BE5A;
const COLOR_FAILED: u32 = 0xFFE1_463C;
const COLOR_BUSY: u32 = 0xFFF0_AA1E;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayUiState {
    pub phase: Phase,
    pub lit: bool,
    pub known: bool,
    pub state_text: String,
    pub tooltip: String,
    pub act_text: &'static str,
    pub act_enabled: bool,
    pub blink_enabled: bool,
}

impl Default for TrayUiState {
    fn default() -> Self {
        let mut s = Self {
            phase: Phase::Closed,
            lit: true,
            known: false,
            state_text: String::new(),
            tooltip: String::new(),
            act_text: "Open",
            act_enabled: true,
            blink_enabled: false,
        };
        let _ = s.show(Phase::Failed, "The service is not responding");
        s
    }
}

impl TrayUiState {
    pub fn apply_connected(&mut self, now: Phase, text: &str) -> bool {
        let fell = self.show(now, text);
        self.known = true;
        fell
    }

    pub fn apply_disconnected(&mut self) {
        self.known = false;
        let _ = self.show(Phase::Failed, "The service is not responding");
    }

    pub fn show(&mut self, now: Phase, text: &str) -> bool {
        let fell = now == Phase::Failed && self.phase != Phase::Failed && self.known;
        self.phase = now;
        let name = match now {
            Phase::Open => "open",
            Phase::Opening => "opening",
            Phase::Closing => "closing",
            Phase::Failed => "failed",
            Phase::Closed => "closed",
        };
        self.state_text = if text.is_empty() {
            format!("Second seat {name}")
        } else if now == Phase::Open {
            format!("Second seat {name} {text}")
        } else {
            format!("Second seat {name}: {text}")
        };
        self.tooltip = truncate_tooltip(&self.state_text);
        self.act_text = match now {
            Phase::Open => "Close",
            Phase::Opening => "Cancel",
            Phase::Failed => "Try again",
            Phase::Closed | Phase::Closing => "Open",
        };
        self.act_enabled = now != Phase::Closing;
        self.blink_enabled = now == Phase::Opening || now == Phase::Closing;
        self.lit = true;
        fell
    }

    pub fn toggle_blink(&mut self) {
        self.lit = !self.lit;
    }

    pub fn click_command(&self) -> &'static str {
        if self.phase == Phase::Closed || self.phase == Phase::Failed {
            "open"
        } else {
            "close"
        }
    }
}

pub fn truncate_tooltip(text: &str) -> String {
    if text.chars().count() < 64 {
        text.to_string()
    } else {
        let prefix: String = text.chars().take(62).collect();
        format!("{prefix}…")
    }
}

pub fn parse_pipe_line(line: &str) -> Option<(Phase, String)> {
    let (phase_raw, text) = line.split_once('|')?;
    let phase = phase_raw.parse::<Phase>().ok()?;
    Some((phase, text.to_string()))
}

pub fn render_tray_icon(phase: Phase, lit: bool) -> [u32; ICON_SIZE * ICON_SIZE] {
    let mut pixels = [0u32; ICON_SIZE * ICON_SIZE];
    let busy = phase == Phase::Opening || phase == Phase::Closing;
    let own = match phase {
        Phase::Open => COLOR_OPEN,
        Phase::Failed => COLOR_FAILED,
        _ if busy && lit => COLOR_BUSY,
        _ => COLOR_QUIET,
    };

    draw_monitor(&mut pixels, 1, COLOR_QUIET, false);
    draw_monitor(&mut pixels, 17, own, phase != Phase::Closed);
    pixels
}

fn draw_monitor(pixels: &mut [u32; ICON_SIZE * ICON_SIZE], x: usize, color: u32, filled: bool) {
    // Screen box: [x, x+14) x [6, 20), 3px border when unfilled.
    for row in 6..20 {
        for col in x..(x + 14) {
            let inside_hole =
                !filled && (9..17).contains(&row) && ((x + 3)..(x + 11)).contains(&col);
            if !inside_hole {
                pixels[row * ICON_SIZE + col] = color;
            }
        }
    }
    // Stand stem: [x+5, x+9) x [20, 24)
    for row in 20..24 {
        for col in (x + 5)..(x + 9) {
            pixels[row * ICON_SIZE + col] = color;
        }
    }
    // Stand base: [x+2, x+12) x [24, 27)
    for row in 24..27 {
        for col in (x + 2)..(x + 12) {
            pixels[row * ICON_SIZE + col] = color;
        }
    }
}

pub fn build_and_mask(pixels: &[u32; ICON_SIZE * ICON_SIZE]) -> [u8; ICON_SIZE * 4] {
    let mut mask = [0u8; ICON_SIZE * 4];
    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let alpha = pixels[y * ICON_SIZE + x] >> 24;
            if alpha == 0 {
                mask[y * 4 + (x / 8)] |= 1 << (7 - (x % 8));
            }
        }
    }
    mask
}

#[cfg(windows)]
mod win_tray {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use seat_core::protocol::{Phase, DOOR_PIPE_NAME};
    use seat_win::handle::OwnedHandle;
    use seat_win::pipes::{connect_named_pipe_client, read_line, write_line};
    use seat_win::to_wide;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{
        GetLastError, ERROR_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, POINT, TRUE, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, BITMAPINFO,
        BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_WARNING, NIM_ADD,
        NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DispatchMessageW, GetCursorPos, GetMessageW, KillTimer,
        LoadIconW, LoadImageW, PostMessageW, PostQuitMessage, RegisterClassW,
        RegisterWindowMessageW, SetForegroundWindow, SetTimer, TrackPopupMenu, TranslateMessage,
        HICON, ICONINFO, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTSIZE, MF_GRAYED, MF_SEPARATOR,
        MF_STRING, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WM_APP,
        WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_TIMER,
        WNDCLASSW, WS_OVERLAPPED,
    };

    use crate::pause::SeatPause;

    use super::{build_and_mask, parse_pipe_line, render_tray_icon, TrayUiState, ICON_SIZE};

    const WM_TRAY: u32 = WM_APP + 1;
    const WM_PIPE_STATE: u32 = WM_APP + 2;
    const TIMER_BLINK: usize = 1;
    const BLINK_INTERVAL_MS: u32 = 450;
    const ID_MENU_STATE: usize = 1001;
    const ID_MENU_ACT: usize = 1002;
    const TRAY_ICON_UID: u32 = 1;
    const PIPE_CONNECT_TIMEOUT_MS: u32 = 3000;
    const PIPE_RETRY_MS: u64 = 2000;

    static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

    #[derive(Clone, Copy)]
    struct SendHwnd(HWND);

    // SAFETY: `PostMessageW` is thread-safe for posting messages to a window on another thread.
    unsafe impl Send for SendHwnd {}
    // SAFETY: `SendHwnd` only wraps a Win32 `HWND` for thread-safe `PostMessageW`.
    unsafe impl Sync for SendHwnd {}

    struct TrayUpdate {
        known: bool,
        phase: Phase,
        text: String,
    }

    struct DcGuard(HDC);

    impl Drop for DcGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() && !self.0 .0.is_null() {
                // SAFETY: `self.0` is an owned memory DC from `CreateCompatibleDC`.
                unsafe {
                    let _ = DeleteDC(self.0);
                }
            }
        }
    }

    struct BitmapGuard(HBITMAP);

    impl Drop for BitmapGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() && !self.0 .0.is_null() {
                // SAFETY: `self.0` is an owned GDI bitmap handle.
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(self.0 .0));
                }
            }
        }
    }

    struct IconSlot {
        handle: HICON,
        owned: bool,
    }

    impl IconSlot {
        fn empty() -> Self {
            Self {
                handle: HICON::default(),
                owned: false,
            }
        }

        fn replace(&mut self, next: HICON, owned: bool) {
            self.destroy();
            self.handle = next;
            self.owned = owned;
        }

        fn destroy(&mut self) {
            if self.owned && !self.handle.is_invalid() && !self.handle.0.is_null() {
                // SAFETY: `self.handle` was created by `CreateIconIndirect` or `LoadImageW`.
                unsafe {
                    let _ = DestroyIcon(self.handle);
                }
            }
            self.handle = HICON::default();
            self.owned = false;
        }
    }

    impl Drop for IconSlot {
        fn drop(&mut self) {
            self.destroy();
        }
    }

    struct TrayRuntime {
        hwnd: HWND,
        ui: TrayUiState,
        icon: IconSlot,
        fallback_icon: HICON,
        shared_phase: Arc<AtomicU8>,
        service_pipe: Arc<Mutex<Option<Arc<OwnedHandle>>>>,
        updates: Arc<Mutex<VecDeque<TrayUpdate>>>,
    }

    thread_local! {
        static TRAY: RefCell<Option<TrayRuntime>> = const { RefCell::new(None) };
    }

    fn encode_known_phase(known: bool, phase: Phase) -> u8 {
        if !known {
            return 0;
        }
        match phase {
            Phase::Closed => 1,
            Phase::Opening => 2,
            Phase::Open => 3,
            Phase::Closing => 4,
            Phase::Failed => 5,
        }
    }

    fn decode_known_phase(code: u8) -> Option<Phase> {
        match code {
            1 => Some(Phase::Closed),
            2 => Some(Phase::Opening),
            3 => Some(Phase::Open),
            4 => Some(Phase::Closing),
            5 => Some(Phase::Failed),
            _ => None,
        }
    }

    fn load_fallback_icon(hinst: HINSTANCE) -> HICON {
        // SAFETY: attempts to load resource ID 1 (`assets/seat.ico`).
        if let Ok(handle) = unsafe {
            LoadImageW(
                hinst,
                PCWSTR(std::ptr::without_provenance::<u16>(1)),
                IMAGE_ICON,
                0,
                0,
                LR_DEFAULTSIZE,
            )
        } {
            if !handle.is_invalid() && !handle.0.is_null() {
                return HICON(handle.0);
            }
        }
        // SAFETY: falls back to shared stock application icon.
        unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default()
    }

    fn create_tray_icon(phase: Phase, lit: bool) -> Option<HICON> {
        let pixels = render_tray_icon(phase, lit);
        let mask_bits = build_and_mask(&pixels);

        // SAFETY: `CreateCompatibleDC(None)` creates a screen-compatible memory DC.
        let dc_raw = unsafe { CreateCompatibleDC(None) };
        if dc_raw.is_invalid() || dc_raw.0.is_null() {
            return None;
        }
        let dc = DcGuard(dc_raw);

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: ICON_SIZE as i32,
                biHeight: -(ICON_SIZE as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0, // BI_RGB
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut c_void = std::ptr::null_mut();
        // SAFETY: `dc` and `bmi` describe a valid 32x32 top-down BGRA DIB section.
        let color_raw =
            unsafe { CreateDIBSection(dc.0, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?;
        if bits.is_null() {
            let _ = BitmapGuard(color_raw);
            return None;
        }
        let color_bmp = BitmapGuard(color_raw);

        // SAFETY: `CreateDIBSection` allocated `ICON_SIZE * ICON_SIZE * 4` writable bytes.
        let dst =
            unsafe { std::slice::from_raw_parts_mut(bits.cast::<u32>(), ICON_SIZE * ICON_SIZE) };
        dst.copy_from_slice(&pixels);

        // SAFETY: `mask_bits` holds 128 bytes for a 32x32 1-bpp monochrome AND mask.
        let mask_raw = unsafe {
            CreateBitmap(
                ICON_SIZE as i32,
                ICON_SIZE as i32,
                1,
                1,
                Some(mask_bits.as_ptr().cast()),
            )
        };
        if mask_raw.is_invalid() || mask_raw.0.is_null() {
            return None;
        }
        let mask_bmp = BitmapGuard(mask_raw);

        let info = ICONINFO {
            fIcon: TRUE,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp.0,
            hbmColor: color_bmp.0,
        };
        // SAFETY: `info` references valid GDI bitmaps owned by `mask_bmp` and `color_bmp`.
        unsafe { CreateIconIndirect(&info) }.ok()
    }

    fn copy_wide_fixed<const N: usize>(dst: &mut [u16; N], s: &str) {
        dst.fill(0);
        if N == 0 {
            return;
        }
        let mut idx = 0;
        for unit in s.encode_utf16() {
            if idx + 1 >= N {
                break;
            }
            dst[idx] = unit;
            idx += 1;
        }
        dst[idx] = 0;
    }

    fn make_nid(hwnd: HWND, icon: HICON, tip: &str, balloon: Option<&str>) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_UID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: icon,
            ..Default::default()
        };
        copy_wide_fixed(&mut nid.szTip, tip);
        if let Some(body) = balloon {
            nid.uFlags |= NIF_INFO;
            nid.Anonymous.uTimeout = 15_000;
            nid.dwInfoFlags = NIIF_WARNING;
            copy_wide_fixed(&mut nid.szInfoTitle, "Second seat");
            copy_wide_fixed(&mut nid.szInfo, body);
        }
        nid
    }

    fn sync_timer(hwnd: HWND, enabled: bool) {
        if enabled {
            // SAFETY: starts or resets the 450 ms blink timer on `hwnd`.
            unsafe {
                let _ = SetTimer(hwnd, TIMER_BLINK, BLINK_INTERVAL_MS, None);
            }
        } else {
            // SAFETY: stops the blink timer if running; errors if not set are harmless.
            unsafe {
                let _ = KillTimer(hwnd, TIMER_BLINK);
            }
        }
    }

    fn refresh_icon_and_notify(balloon: Option<&str>, add: bool) {
        let maybe_nid = TRAY.with(|cell| {
            let mut slot = cell.borrow_mut();
            let rt = slot.as_mut()?;
            let mut old = IconSlot::empty();
            if let Some(fresh) = create_tray_icon(rt.ui.phase, rt.ui.lit) {
                old.handle = rt.icon.handle;
                old.owned = rt.icon.owned;
                rt.icon.handle = fresh;
                rt.icon.owned = true;
            } else if rt.icon.handle.0.is_null() {
                rt.icon.replace(rt.fallback_icon, false);
            }
            let nid = make_nid(rt.hwnd, rt.icon.handle, &rt.ui.tooltip, balloon);
            let hwnd = rt.hwnd;
            let blink = rt.ui.blink_enabled;
            Some((hwnd, blink, nid, old))
        });

        if let Some((hwnd, blink, nid, _old_icon)) = maybe_nid {
            sync_timer(hwnd, blink);
            let msg = if add { NIM_ADD } else { NIM_MODIFY };
            // SAFETY: `nid` is a populated `NOTIFYICONDATAW` whose `hIcon` stays valid across call.
            unsafe {
                let _ = Shell_NotifyIconW(msg, &nid);
            }
            // `_old_icon` drops here after `Shell_NotifyIconW` no longer references it.
        }
    }

    fn process_pipe_updates() {
        loop {
            let next = TRAY.with(|cell| {
                let slot = cell.borrow();
                let rt = slot.as_ref()?;
                let mut guard = rt.updates.lock().unwrap_or_else(|e| e.into_inner());
                guard.pop_front()
            });
            let Some(update) = next else {
                break;
            };

            let balloon = TRAY.with(|cell| {
                let mut slot = cell.borrow_mut();
                let rt = slot.as_mut()?;
                let fell = if update.known {
                    rt.ui.apply_connected(update.phase, &update.text)
                } else {
                    rt.ui.apply_disconnected();
                    false
                };
                rt.shared_phase.store(
                    encode_known_phase(rt.ui.known, rt.ui.phase),
                    Ordering::Release,
                );
                if fell {
                    Some(update.text)
                } else {
                    None
                }
            });
            refresh_icon_and_notify(balloon.as_deref(), false);
        }
    }

    fn show_context_menu(hwnd: HWND) {
        let snapshot = TRAY.with(|cell| {
            let slot = cell.borrow();
            let rt = slot.as_ref()?;
            Some((rt.ui.state_text.clone(), rt.ui.act_text, rt.ui.act_enabled))
        });
        let Some((state_text, act_text, act_enabled)) = snapshot else {
            return;
        };

        // SAFETY: creates a Win32 popup menu destroyed before returning.
        let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
            return;
        };
        let state_w = to_wide(&state_text);
        let act_w = to_wide(act_text);
        let act_flags = if act_enabled {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        };

        // SAFETY: `menu` is a valid `HMENU`; wide buffers stay alive through `AppendMenuW`.
        unsafe {
            let _ = AppendMenuW(
                menu,
                MF_STRING | MF_GRAYED,
                ID_MENU_STATE,
                PCWSTR(state_w.as_ptr()),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, act_flags, ID_MENU_ACT, PCWSTR(act_w.as_ptr()));
        }

        let mut pt = POINT::default();
        // SAFETY: brings `hwnd` to foreground so `TrackPopupMenu` dismisses on outside click.
        unsafe {
            let _ = SetForegroundWindow(hwnd);
            let _ = GetCursorPos(&mut pt);
            let _ = TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
            let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
        }
    }

    fn send_act_command() {
        let cmd_and_pipe = TRAY.with(|cell| {
            let slot = cell.borrow();
            let rt = slot.as_ref()?;
            let cmd = rt.ui.click_command();
            let pipe = rt
                .service_pipe
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            Some((cmd, pipe))
        });

        if let Some((cmd, Some(pipe))) = cmd_and_pipe {
            let _ = write_line(&pipe, cmd);
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_TRAY => {
                let kind = (lparam.0 as u32) & 0xffff;
                if kind == WM_LBUTTONUP || kind == WM_RBUTTONUP || kind == WM_CONTEXTMENU {
                    show_context_menu(hwnd);
                }
                LRESULT(0)
            }
            WM_PIPE_STATE => {
                process_pipe_updates();
                LRESULT(0)
            }
            WM_TIMER => {
                if wparam.0 == TIMER_BLINK {
                    TRAY.with(|cell| {
                        if let Some(rt) = cell.borrow_mut().as_mut() {
                            rt.ui.toggle_blink();
                        }
                    });
                    refresh_icon_and_notify(None, false);
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = wparam.0 & 0xffff;
                if id == ID_MENU_ACT {
                    send_act_command();
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                sync_timer(hwnd, false);
                let nid = NOTIFYICONDATAW {
                    cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: hwnd,
                    uID: TRAY_ICON_UID,
                    ..Default::default()
                };
                // SAFETY: removes the notification icon before window destruction completes.
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                }
                TRAY.with(|cell| {
                    if let Some(mut rt) = cell.borrow_mut().take() {
                        rt.icon.destroy();
                    }
                });
                // SAFETY: posts `WM_QUIT` to exit the message loop.
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => {
                let taskbar_created = TASKBAR_CREATED.load(Ordering::Acquire);
                if taskbar_created != 0 && msg == taskbar_created {
                    refresh_icon_and_notify(None, true);
                    return LRESULT(0);
                }
                // SAFETY: forwards unhandled messages to default Win32 window procedure.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
    }

    fn post_update(
        target: SendHwnd,
        updates: &Mutex<VecDeque<TrayUpdate>>,
        known: bool,
        phase: Phase,
        text: String,
    ) {
        {
            let mut q = updates.lock().unwrap_or_else(|e| e.into_inner());
            q.push_back(TrayUpdate { known, phase, text });
        }
        // SAFETY: `target.0` is valid while the tray window message loop is active.
        unsafe {
            let _ = PostMessageW(target.0, WM_PIPE_STATE, WPARAM(0), LPARAM(0));
        }
    }

    fn listen_loop(
        target: SendHwnd,
        stopping: Arc<AtomicBool>,
        service_pipe: Arc<Mutex<Option<Arc<OwnedHandle>>>>,
        updates: Arc<Mutex<VecDeque<TrayUpdate>>>,
    ) {
        while !stopping.load(Ordering::Acquire) {
            if let Ok(raw_pipe) = connect_named_pipe_client(DOOR_PIPE_NAME, PIPE_CONNECT_TIMEOUT_MS)
            {
                let pipe = Arc::new(raw_pipe);
                *service_pipe.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&pipe));
                while !stopping.load(Ordering::Acquire) {
                    match read_line(&pipe) {
                        Ok(Some(line)) => {
                            if let Some((phase, text)) = parse_pipe_line(&line) {
                                post_update(target, &updates, true, phase, text);
                            }
                        }
                        Ok(None) | Err(_) => break,
                    }
                }
            }

            *service_pipe.lock().unwrap_or_else(|e| e.into_inner()) = None;
            if stopping.load(Ordering::Acquire) {
                break;
            }
            post_update(
                target,
                &updates,
                false,
                Phase::Failed,
                "The service is not responding".to_string(),
            );
            thread::sleep(Duration::from_millis(PIPE_RETRY_MS));
        }
    }

    struct ListenerGuard {
        stopping: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl Drop for ListenerGuard {
        fn drop(&mut self) {
            self.stopping.store(true, Ordering::Release);
            let _ = self.handle.take();
        }
    }

    pub fn run() {
        // SAFETY: creates or opens the single-instance tray mutex.
        let Ok(raw_mutex) = (unsafe { CreateMutexW(None, true, w!(r"Local\SeatTray")) }) else {
            return;
        };
        // SAFETY: checks `GetLastError` immediately after `CreateMutexW`.
        let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        // SAFETY: `raw_mutex` is an owned mutex handle.
        let Some(_single_instance) = (unsafe { OwnedHandle::from_raw(raw_mutex) }) else {
            return;
        };
        if already_exists {
            return;
        }

        // SAFETY: enables per-monitor DPI v2 awareness before creating Win32 UI elements.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }

        // SAFETY: retrieves current module handle.
        let hmod = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
        let hinst = HINSTANCE(hmod.0);
        let fallback_icon = load_fallback_icon(hinst);
        let class_name = w!("SeatTrayWindow");

        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            hIcon: fallback_icon,
            lpszClassName: class_name,
            ..Default::default()
        };
        // SAFETY: registers the hidden tray window class.
        if unsafe { RegisterClassW(&wc) } == 0 {
            return;
        }

        // SAFETY: registers the shell broadcast sent after Explorer restarts.
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        TASKBAR_CREATED.store(taskbar_created, Ordering::Release);

        // SAFETY: creates the hidden top-level message window for `Shell_NotifyIconW`.
        let Ok(hwnd) = (unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class_name,
                w!("Second seat"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                hinst,
                None,
            )
        }) else {
            return;
        };

        let shared_phase = Arc::new(AtomicU8::new(0));
        let service_pipe = Arc::new(Mutex::new(None));
        let updates = Arc::new(Mutex::new(VecDeque::new()));

        TRAY.with(|cell| {
            *cell.borrow_mut() = Some(TrayRuntime {
                hwnd,
                ui: TrayUiState::default(),
                icon: IconSlot::empty(),
                fallback_icon,
                shared_phase: Arc::clone(&shared_phase),
                service_pipe: Arc::clone(&service_pipe),
                updates: Arc::clone(&updates),
            });
        });

        refresh_icon_and_notify(None, true);

        let pause_phase = Arc::clone(&shared_phase);
        let mut pause =
            SeatPause::start(move || decode_known_phase(pause_phase.load(Ordering::Acquire)));

        let stopping = Arc::new(AtomicBool::new(false));
        let target = SendHwnd(hwnd);
        let listener_stop = Arc::clone(&stopping);
        let listener = thread::spawn(move || {
            listen_loop(target, listener_stop, service_pipe, updates);
        });
        let _listener_guard = ListenerGuard {
            stopping,
            handle: Some(listener),
        };

        let mut msg = MSG::default();
        // SAFETY: standard Win32 message loop until `WM_QUIT`.
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
            // SAFETY: translates and dispatches thread window messages.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        pause.stop();
        TRAY.with(|cell| {
            *cell.borrow_mut() = None;
        });
    }
}

#[cfg(windows)]
pub use win_tray::run;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_state_formats_text_tooltip_and_balloon_triggers() {
        let mut ui = TrayUiState::default();
        assert_eq!(ui.phase, Phase::Failed);
        assert!(!ui.known);
        assert_eq!(
            ui.state_text,
            "Second seat failed: The service is not responding"
        );
        assert_eq!(ui.act_text, "Try again");
        assert!(ui.act_enabled);
        assert_eq!(ui.click_command(), "open");

        // Connecting with Closed clears failure and marks known.
        assert!(!ui.apply_connected(Phase::Closed, ""));
        assert!(ui.known);
        assert_eq!(ui.state_text, "Second seat closed");
        assert_eq!(ui.act_text, "Open");
        assert!(!ui.blink_enabled);

        // Opening enables blink and Cancel.
        assert!(!ui.apply_connected(Phase::Opening, "Looking for the monitor"));
        assert_eq!(
            ui.state_text,
            "Second seat opening: Looking for the monitor"
        );
        assert_eq!(ui.act_text, "Cancel");
        assert!(ui.blink_enabled);
        assert_eq!(ui.click_command(), "close");

        // Open formats without colon and disables blink.
        assert!(!ui.apply_connected(Phase::Open, "since 14:05"));
        assert_eq!(ui.state_text, "Second seat open since 14:05");
        assert_eq!(ui.act_text, "Close");
        assert!(!ui.blink_enabled);
        assert_eq!(ui.click_command(), "close");

        // Transition into Failed while known triggers balloon.
        assert!(ui.apply_connected(Phase::Failed, "Monitor AOC2790 not found"));
        assert_eq!(ui.act_text, "Try again");

        // Repeated Failed does not re-trigger balloon.
        assert!(!ui.apply_connected(Phase::Failed, "Monitor AOC2790 not found"));

        // Closing disables action button and enables blink.
        assert!(!ui.apply_connected(Phase::Closing, ""));
        assert_eq!(ui.state_text, "Second seat closing");
        assert!(!ui.act_enabled);
        assert!(ui.blink_enabled);

        // Disconnecting clears known without balloon.
        ui.apply_disconnected();
        assert!(!ui.known);
    }

    #[test]
    fn tooltip_truncates_at_63_chars_with_ellipsis() {
        let short = "Second seat open since 12:34";
        assert_eq!(truncate_tooltip(short), short);

        let exact_63 = "a".repeat(63);
        assert_eq!(truncate_tooltip(&exact_63), exact_63);

        let long = "a".repeat(64);
        let truncated = truncate_tooltip(&long);
        assert_eq!(truncated.chars().count(), 63);
        assert!(truncated.ends_with('…'));
    }

    #[test]
    fn parses_pipe_lines() {
        assert_eq!(
            parse_pipe_line("Open|since 12:00"),
            Some((Phase::Open, "since 12:00".to_string()))
        );
        assert_eq!(
            parse_pipe_line("Closed|"),
            Some((Phase::Closed, String::new()))
        );
        assert_eq!(parse_pipe_line("NoPipe"), None);
        assert_eq!(parse_pipe_line("Bogus|x"), None);
    }

    #[test]
    fn renders_dual_monitor_icon_pixels_and_mask() {
        let closed = render_tray_icon(Phase::Closed, true);
        // Left monitor outline at (1, 6) is quiet gray; interior (4, 10) is transparent.
        assert_eq!(closed[6 * ICON_SIZE + 1], COLOR_QUIET);
        assert_eq!(closed[10 * ICON_SIZE + 4], 0);
        // Right monitor at (17, 6) is outline when Closed: border quiet, interior transparent.
        assert_eq!(closed[6 * ICON_SIZE + 17], COLOR_QUIET);
        assert_eq!(closed[10 * ICON_SIZE + 20], 0);

        let open = render_tray_icon(Phase::Open, true);
        // Right monitor interior is filled green when Open.
        assert_eq!(open[10 * ICON_SIZE + 20], COLOR_OPEN);

        let opening_lit = render_tray_icon(Phase::Opening, true);
        assert_eq!(opening_lit[10 * ICON_SIZE + 20], COLOR_BUSY);
        let opening_dim = render_tray_icon(Phase::Opening, false);
        assert_eq!(opening_dim[10 * ICON_SIZE + 20], COLOR_QUIET);

        let mask = build_and_mask(&closed);
        // (0, 0) is transparent -> mask bit 7 of byte 0 is 1.
        assert_ne!(mask[0] & 0x80, 0);
        // (1, 6) is opaque -> mask bit 6 of row 6 byte 0 is 0.
        assert_eq!(mask[6 * 4] & 0x40, 0);
    }
}
