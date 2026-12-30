#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{self, Write};

const TALLY_LOG_CAP: i32 = 3;
const DEFAULT_SECONDS: i32 = 15;
const TONE_SAMPLE_RATE: usize = 48_000;
const TONE_HZ: f64 = 440.0;
const TONE_AMPLITUDE: f64 = 900.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seen {
    at: i64,
    x: i32,
    absolute: bool,
    device: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FooterReport {
    cursor_x: i32,
    cursor_y: i32,
    screen_w: i32,
    screen_h: i32,
    dpi: u32,
    frequency: i64,
}

#[derive(Debug, Default)]
struct EyeSummary {
    tally: BTreeMap<String, i32>,
    rel_x: i32,
    rel_y: i32,
    seen: Vec<Seen>,
    typed: String,
}

impl EyeSummary {
    fn record_count<W: Write>(&mut self, out: Option<&mut W>, timestamp: &str, what: &str) {
        let entry = self.tally.entry(what.to_string()).or_insert(0);
        let prev = *entry;
        *entry = prev.saturating_add(1);
        if prev >= TALLY_LOG_CAP {
            return;
        }
        if let Some(writer) = out {
            let _ = writeln!(writer, "{timestamp} {what}");
            let _ = writer.flush();
        }
    }

    fn write_footer<W: Write>(&self, writer: &mut W, report: FooterReport) -> io::Result<()> {
        writeln!(
            writer,
            "cursor {},{}; relative total {},{}",
            report.cursor_x, report.cursor_y, self.rel_x, self.rel_y
        )?;
        for (key, count) in &self.tally {
            writeln!(writer, "{count:>6} {key}")?;
        }
        writeln!(
            writer,
            "screen {}x{} dpi {}",
            report.screen_w, report.screen_h, report.dpi
        )?;
        writeln!(writer, "typed {}", self.typed)?;
        writeln!(writer, "frequency {}", report.frequency)?;
        for entry in &self.seen {
            writeln!(
                writer,
                "seen {} {} {} {}",
                entry.at,
                entry.x,
                i32::from(entry.absolute),
                i32::from(entry.device)
            )?;
        }
        writeln!(writer, "end")
    }
}

fn parse_c_atoi(s: &str) -> i32 {
    let trimmed = s.trim_start();
    let mut chars = trimmed.chars().peekable();
    let sign = match chars.peek().copied() {
        Some('-') => {
            chars.next();
            -1i64
        }
        Some('+') => {
            chars.next();
            1i64
        }
        _ => 1i64,
    };
    let mut acc = 0i64;
    for ch in chars {
        if let Some(d) = ch.to_digit(10) {
            acc = acc.saturating_mul(10).saturating_add(i64::from(d));
        } else {
            break;
        }
    }
    (acc * sign).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

fn parse_seconds(arg: Option<&str>) -> i32 {
    arg.map_or(DEFAULT_SECONDS, parse_c_atoi)
}

fn format_hook_mouse(is_move: bool, injected: bool) -> String {
    let kind = if is_move { "move" } else { "button/wheel" };
    let src = if injected { " INJECTED" } else { " real" };
    format!("hook mouse {kind}{src}")
}

fn format_hook_key(vk_code: u32, scan_code: u32, injected: bool) -> String {
    let src = if injected { " INJECTED" } else { " real" };
    format!("hook key vk {vk_code:02x} scan {scan_code:02x}{src}")
}

fn append_typed_key(typed: &mut String, vk: usize, ctrl: bool, shift: bool) {
    if ctrl {
        typed.push('^');
    }
    if shift {
        typed.push('+');
    }
    if (b'A' as usize..=b'Z' as usize).contains(&vk) {
        typed.push(vk as u8 as char);
    } else {
        let _ = write!(typed, "<{:02x}>", vk as i32);
    }
}

fn append_mouse_wheel(typed: &mut String, delta: i16) {
    typed.push_str(if delta > 0 {
        "<wheel up>"
    } else {
        "<wheel down>"
    });
}

fn append_mouse_button(typed: &mut String, button: i32) {
    let _ = write!(typed, "<button {button}>");
}

fn generate_tone_samples() -> Vec<i16> {
    let mut wave = vec![0i16; TONE_SAMPLE_RATE * 2];
    for i in 0..TONE_SAMPLE_RATE {
        let sample = (TONE_AMPLITUDE
            * (i as f64 * std::f64::consts::TAU * TONE_HZ / TONE_SAMPLE_RATE as f64).sin())
            as i16;
        wave[2 * i] = sample;
        wave[2 * i + 1] = sample;
    }
    wave
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io::Write;
    use std::mem::size_of;
    use std::sync::{Mutex, OnceLock};
    use std::thread;

    use windows::core::s;
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, FillRect, GdiFlush, GetDC, GetStockObject,
        SelectObject, BITMAPINFO, BITMAPINFOHEADER, BLACK_BRUSH, DIB_RGB_COLORS, HBRUSH, HGDIOBJ,
        SRCCOPY, WHITE_BRUSH,
    };
    use windows::Win32::Media::Audio::{
        waveOutOpen, waveOutPrepareHeader, waveOutWrite, CALLBACK_NULL, HWAVEOUT, WAVEFORMATEX,
        WAVEHDR, WAVE_MAPPER, WHDR_BEGINLOOP, WHDR_ENDLOOP,
    };
    use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
    use windows::Win32::System::LibraryLoader::GetModuleHandleA;
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows::Win32::System::SystemInformation::{GetLocalTime, GetTickCount64};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::HiDpi::{
        GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, SetFocus, VK_CONTROL, VK_SHIFT,
    };
    use windows::Win32::UI::Input::{
        GetRawInputData, GetRawInputDeviceInfoA, RegisterRawInputDevices, HRAWINPUT, RAWINPUT,
        RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_INPUTSINK, RIDI_DEVICENAME, RID_INPUT,
        RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, CreateWindowExA, DefWindowProcA, DispatchMessageA, GetCursorPos,
        GetMessageA, GetSystemMetrics, PeekMessageA, RegisterClassA, SetCursorPos,
        SetForegroundWindow, SetTimer, SetWindowsHookExA, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
        LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, PM_REMOVE, SM_CXSCREEN, SM_CYSCREEN, SM_REMOTESESSION,
        WH_KEYBOARD_LL, WH_MOUSE_LL, WM_INPUT, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MBUTTONDOWN,
        WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_XBUTTONDOWN, WNDCLASSA,
        WS_EX_NOACTIVATE, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
    };

    use super::{
        append_mouse_button, append_mouse_wheel, append_typed_key, format_hook_key,
        format_hook_mouse, generate_tone_samples, parse_seconds, EyeSummary, FooterReport, Seen,
    };

    const MOUSE_MOVE_ABSOLUTE_FLAG: u16 = 0x0001;
    const WAVE_FORMAT_PCM_TAG: u16 = 1;
    const BI_RGB_COMPRESSION: u32 = 0;

    struct State {
        out: Option<File>,
        summary: EyeSummary,
    }

    static STATE: OnceLock<Mutex<State>> = OnceLock::new();

    #[derive(Clone, Copy)]
    struct SendHwnd(HWND);

    // SAFETY: Win32 `HWND` handles can be passed to another thread for `GetDC` / `BitBlt`.
    unsafe impl Send for SendHwnd {}

    fn qpc_now() -> i64 {
        let mut c = 0i64;
        // SAFETY: `c` is a valid aligned `i64` out-pointer.
        unsafe {
            let _ = QueryPerformanceCounter(&mut c);
        }
        c
    }

    fn local_timestamp() -> String {
        // SAFETY: `GetLocalTime` returns the current local `SYSTEMTIME`.
        let t = unsafe { GetLocalTime() };
        format!(
            "{:02}:{:02}:{:02}.{:03}",
            t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
        )
    }

    fn count(what: &str) {
        let Some(mutex) = STATE.get() else {
            return;
        };
        let ts = local_timestamp();
        let mut guard = mutex.lock().unwrap_or_else(|e| e.into_inner());
        let State { out, summary } = &mut *guard;
        summary.record_count(out.as_mut(), &ts, what);
    }

    fn device_name(h: windows::Win32::Foundation::HANDLE) -> String {
        if h.0.is_null() {
            return "no device".to_string();
        }
        let mut buf = [0u8; 512];
        let mut n = buf.len() as u32;
        // SAFETY: `buf` is a writable byte buffer of `n` bytes.
        let got = unsafe {
            GetRawInputDeviceInfoA(h, RIDI_DEVICENAME, Some(buf.as_mut_ptr().cast()), &mut n)
        };
        if got == u32::MAX {
            return String::new();
        }
        let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..len]).into_owned()
    }

    unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        if code >= 0 && l.0 != 0 {
            // SAFETY: when `code >= 0`, `l` points to a valid `MSLLHOOKSTRUCT`.
            let m = unsafe { *(l.0 as *const MSLLHOOKSTRUCT) };
            let is_move = w.0 == WM_MOUSEMOVE as usize;
            let injected = (m.flags & LLMHF_INJECTED) != 0;
            count(&format_hook_mouse(is_move, injected));
        }
        // SAFETY: forwards hook processing to the next hook in the chain.
        unsafe { CallNextHookEx(None, code, w, l) }
    }

    unsafe extern "system" fn key_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        if code >= 0 && l.0 != 0 {
            // SAFETY: when `code >= 0`, `l` points to a valid `KBDLLHOOKSTRUCT`.
            let k = unsafe { *(l.0 as *const KBDLLHOOKSTRUCT) };
            let injected = (k.flags.0 & LLKHF_INJECTED.0) != 0;
            count(&format_hook_key(k.vkCode, k.scanCode, injected));
        }
        // SAFETY: forwards hook processing to the next hook in the chain.
        unsafe { CallNextHookEx(None, code, w, l) }
    }

    unsafe extern "system" fn wnd_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == WM_INPUT {
            let mut r = RAWINPUT::default();
            let mut n = size_of::<RAWINPUT>() as u32;
            let header_size = size_of::<RAWINPUTHEADER>() as u32;
            // SAFETY: `l` holds an `HRAWINPUT` handle; `r` has size `n`.
            let got = unsafe {
                GetRawInputData(
                    HRAWINPUT(l.0 as *mut c_void),
                    RID_INPUT,
                    Some((&raw mut r).cast()),
                    &mut n,
                    header_size,
                )
            };
            if got != u32::MAX {
                let from = device_name(r.header.hDevice);
                if r.header.dwType == RIM_TYPEMOUSE.0 {
                    // SAFETY: `dwType == RIM_TYPEMOUSE` selects `r.data.mouse`.
                    let m = unsafe { r.data.mouse };
                    let absolute = (m.usFlags.0 & MOUSE_MOVE_ABSOLUTE_FLAG) != 0;
                    if m.lLastX != 0 || m.lLastY != 0 {
                        let at = qpc_now();
                        if let Some(mutex) = STATE.get() {
                            let ts = local_timestamp();
                            let mut guard = mutex.lock().unwrap_or_else(|e| e.into_inner());
                            guard.summary.seen.push(Seen {
                                at,
                                x: m.lLastX,
                                absolute,
                                device: !r.header.hDevice.0.is_null(),
                            });
                            let label = format!(
                                "raw mouse {}{from}",
                                if absolute { "ABSOLUTE " } else { "relative " }
                            );
                            let State { out, summary } = &mut *guard;
                            summary.record_count(out.as_mut(), &ts, &label);
                            if !absolute {
                                summary.rel_x = summary.rel_x.saturating_add(m.lLastX);
                                summary.rel_y = summary.rel_y.saturating_add(m.lLastY);
                            }
                        }
                    }
                    // SAFETY: `usButtonFlags` is a valid `u16` field in `RAWMOUSE_0_0`.
                    let button_flags = unsafe { m.Anonymous.Anonymous.usButtonFlags };
                    if button_flags != 0 {
                        count(&format!("raw mouse button {from}"));
                    }
                } else if r.header.dwType == RIM_TYPEKEYBOARD.0 {
                    count(&format!("raw key {from}"));
                }
            }
        }

        if (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN)
            && w.0 != usize::from(VK_SHIFT.0)
            && w.0 != usize::from(VK_CONTROL.0)
        {
            // SAFETY: queries current thread modifier key state.
            let ctrl = unsafe { GetKeyState(i32::from(VK_CONTROL.0)) } < 0;
            // SAFETY: queries current thread modifier key state.
            let shift = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0;
            if let Some(mutex) = STATE.get() {
                let mut guard = mutex.lock().unwrap_or_else(|e| e.into_inner());
                append_typed_key(&mut guard.summary.typed, w.0, ctrl, shift);
            }
        }

        if msg == WM_MOUSEWHEEL {
            let delta = ((w.0 >> 16) & 0xffff) as u16 as i16;
            if let Some(mutex) = STATE.get() {
                let mut guard = mutex.lock().unwrap_or_else(|e| e.into_inner());
                append_mouse_wheel(&mut guard.summary.typed, delta);
            }
        }

        if msg == WM_LBUTTONDOWN
            || msg == WM_RBUTTONDOWN
            || msg == WM_MBUTTONDOWN
            || msg == WM_XBUTTONDOWN
        {
            let button = match msg {
                WM_LBUTTONDOWN => 1,
                WM_RBUTTONDOWN => 2,
                WM_MBUTTONDOWN => 3,
                _ => 3 + (((w.0 >> 16) & 0xffff) as i32),
            };
            if let Some(mutex) = STATE.get() {
                let mut guard = mutex.lock().unwrap_or_else(|e| e.into_inner());
                append_mouse_button(&mut guard.summary.typed, button);
            }
        }

        // SAFETY: delegates unhandled window messages to default Win32 handler.
        unsafe { DefWindowProcA(h, msg, w, l) }
    }

    fn dance() {
        // SAFETY: creates a topmost non-activating GDI test window on this worker thread.
        let created = unsafe {
            CreateWindowExA(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                s!("Eye"),
                s!("dance"),
                WS_POPUP | WS_VISIBLE,
                60,
                60,
                900,
                120,
                None,
                None,
                None,
                None,
            )
        };
        let Ok(w) = created else {
            return;
        };
        // SAFETY: `w` is a valid window created on this thread.
        let dc = unsafe { GetDC(w) };
        if dc.0.is_null() {
            return;
        }
        // SAFETY: stock brushes are global GDI objects that do not need deletion.
        let white = unsafe { HBRUSH(GetStockObject(WHITE_BRUSH).0) };
        // SAFETY: stock brushes are global GDI objects that do not need deletion.
        let black = unsafe { HBRUSH(GetStockObject(BLACK_BRUSH).0) };
        let mut x = 0i32;
        loop {
            let mut m = MSG::default();
            // SAFETY: pumps messages for this thread's `dance` window.
            while unsafe { PeekMessageA(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
                // SAFETY: `m` was populated by `PeekMessageA`.
                unsafe {
                    let _ = DispatchMessageA(&m);
                }
            }
            let all = RECT {
                left: 0,
                top: 0,
                right: 900,
                bottom: 120,
            };
            let bar = RECT {
                left: x,
                top: 0,
                right: x + 60,
                bottom: 120,
            };
            // SAFETY: `dc`, `all`, `bar`, `white`, and `black` are valid GDI handles/rects.
            unsafe {
                FillRect(dc, &all, white);
                FillRect(dc, &bar, black);
                let _ = GdiFlush();
                let _ = DwmFlush();
            }
            x = (x + 12) % 900;
        }
    }

    fn scenery(window: SendHwnd) {
        // SAFETY: queries primary screen dimensions.
        let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        if w <= 0 || h <= 0 {
            return;
        }
        // SAFETY: `window.0` is the live main window; creates a compatible memory DC.
        let (dc, world) = unsafe {
            let dc = GetDC(window.0);
            if dc.0.is_null() {
                return;
            }
            let world = CreateCompatibleDC(dc);
            (dc, world)
        };
        if world.0.is_null() {
            return;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: 2 * h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB_COMPRESSION,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        // SAFETY: `bmi` describes a valid 32-bpp DIB section of `w x (2 * h)` pixels.
        let created_dib = unsafe { CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) };
        let Ok(dib) = created_dib else {
            return;
        };
        if bits.is_null() {
            return;
        }
        // SAFETY: selects the DIB into `world` and fills its `w * 2 * h` pixel buffer.
        unsafe {
            let _ = SelectObject(world, HGDIOBJ(dib.0));
        }
        let pixel_count = (w as usize) * (2 * h as usize);
        // SAFETY: `CreateDIBSection` allocated `w * 2 * h * 4` writable bytes at `bits`.
        let pixels = unsafe { std::slice::from_raw_parts_mut(bits.cast::<u32>(), pixel_count) };
        let mut rng = 0x1234_5678_9abc_def0u64;
        for y in 0..(2 * h) {
            for x in 0..w {
                rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let noise = ((rng >> 32) as u32) & 0x3f_3f3f;
                let r = ((x * 255 / w) as u32) << 16;
                let g = ((y * 255 / 2 / h) as u32) << 8;
                pixels[(y as usize) * (w as usize) + (x as usize)] = r + g + noise;
            }
        }
        let mut y = 0i32;
        loop {
            // SAFETY: blits `w x h` slice from `world` to `dc` and syncs with DWM.
            unsafe {
                let _ = BitBlt(dc, 0, 0, w, h, world, 0, y, SRCCOPY);
                let _ = GdiFlush();
                let _ = DwmFlush();
            }
            y = (y + 7) % h;
        }
    }

    fn tone() {
        let samples = generate_tone_samples();
        let bytes_len = (samples.len() * size_of::<i16>()) as u32;
        let leaked_wave: &'static mut [i16] = Box::leak(samples.into_boxed_slice());

        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM_TAG,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 192_000,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut out_handle = HWAVEOUT::default();
        // SAFETY: opens default `WAVE_MAPPER` device with valid 48kHz stereo PCM format.
        let open_err = unsafe {
            waveOutOpen(
                Some(&raw mut out_handle),
                WAVE_MAPPER,
                &fmt,
                0,
                0,
                CALLBACK_NULL,
            )
        };
        if open_err != 0 {
            count("no sound");
            return;
        }

        let hdr = Box::leak(Box::new(WAVEHDR {
            lpData: windows::core::PSTR(leaked_wave.as_mut_ptr().cast::<u8>()),
            dwBufferLength: bytes_len,
            dwLoops: 0xffff,
            dwFlags: WHDR_BEGINLOOP | WHDR_ENDLOOP,
            ..Default::default()
        }));
        let hdr_size = size_of::<WAVEHDR>() as u32;
        // SAFETY: `out_handle` is open and `hdr` + `leaked_wave` live for process lifetime.
        unsafe {
            let _ = waveOutPrepareHeader(out_handle, hdr, hdr_size);
            hdr.dwFlags |= WHDR_BEGINLOOP | WHDR_ENDLOOP;
            let _ = waveOutWrite(out_handle, hdr, hdr_size);
        }
        count("tone");
    }

    pub fn run() {
        let args: Vec<String> = std::env::args().collect();
        if args.len() < 2 {
            return;
        }
        // SAFETY: sets DPI awareness and 1 ms timer resolution at process startup.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = timeBeginPeriod(1);
        }

        let Ok(mut file) = File::create(&args[1]) else {
            // SAFETY: balances `timeBeginPeriod(1)` before early exit.
            unsafe {
                let _ = timeEndPeriod(1);
            }
            return;
        };

        let seconds = parse_seconds(args.get(2).map(String::as_str));
        let mut session = 0u32;
        // SAFETY: queries current process ID and session ID.
        unsafe {
            let _ = ProcessIdToSessionId(GetCurrentProcessId(), &mut session);
        }
        // SAFETY: queries remote session metric.
        let remote = unsafe { GetSystemMetrics(SM_REMOTESESSION) };
        let _ = writeln!(file, "session {session}, remote {remote}");
        let _ = file.flush();

        let _ = STATE.set(Mutex::new(State {
            out: Some(file),
            summary: EyeSummary::default(),
        }));

        // SAFETY: retrieves current module handle for window class and hooks.
        let hmod = unsafe { GetModuleHandleA(None) }.unwrap_or_default();
        let hinst = HINSTANCE(hmod.0);
        let wc = WNDCLASSA {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            lpszClassName: s!("Eye"),
            ..Default::default()
        };
        // SAFETY: registers `"Eye"` window class on this thread.
        unsafe {
            RegisterClassA(&wc);
        }
        // SAFETY: queries screen metrics and creates fullscreen topmost window.
        let w = unsafe {
            CreateWindowExA(
                WS_EX_TOPMOST,
                s!("Eye"),
                s!("eye"),
                WS_POPUP | WS_VISIBLE,
                0,
                0,
                GetSystemMetrics(SM_CXSCREEN),
                GetSystemMetrics(SM_CYSCREEN),
                None,
                None,
                hinst,
                None,
            )
        };
        let Ok(w) = w else {
            // SAFETY: balances `timeBeginPeriod(1)` on window creation failure.
            unsafe {
                let _ = timeEndPeriod(1);
            }
            return;
        };

        // SAFETY: brings the fullscreen eye window to foreground and focus.
        unsafe {
            let _ = SetForegroundWindow(w);
            let _ = SetFocus(w);
        }

        if args.len() > 3 {
            let send_w = SendHwnd(w);
            thread::spawn(move || scenery(send_w));
            thread::spawn(tone);
        } else {
            thread::spawn(dance);
        }

        // SAFETY: centers cursor, registers background raw input, installs LL hooks, starts timer.
        unsafe {
            let mid_x = GetSystemMetrics(SM_CXSCREEN) / 2;
            let mid_y = GetSystemMetrics(SM_CYSCREEN) / 2;
            let _ = SetCursorPos(mid_x, mid_y);

            let rid = [
                RAWINPUTDEVICE {
                    usUsagePage: 1,
                    usUsage: 2,
                    dwFlags: RIDEV_INPUTSINK,
                    hwndTarget: w,
                },
                RAWINPUTDEVICE {
                    usUsagePage: 1,
                    usUsage: 6,
                    dwFlags: RIDEV_INPUTSINK,
                    hwndTarget: w,
                },
            ];
            let _ = RegisterRawInputDevices(&rid, size_of::<RAWINPUTDEVICE>() as u32);
            let _ = SetWindowsHookExA(WH_MOUSE_LL, Some(mouse_hook), hinst, 0);
            let _ = SetWindowsHookExA(WH_KEYBOARD_LL, Some(key_hook), hinst, 0);
            let _ = SetTimer(w, 1, 200, None);
        }

        let mut p = POINT::default();
        // SAFETY: reads initial cursor position.
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        if let Some(mutex) = STATE.get() {
            let mut guard = mutex.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(out) = guard.out.as_mut() {
                let _ = writeln!(out, "cursor {},{}", p.x, p.y);
                let _ = out.flush();
            }
        }

        let duration_ms = u64::try_from(seconds).unwrap_or(0).saturating_mul(1000);
        // SAFETY: computes deadline in 64-bit tick milliseconds.
        let end = unsafe { GetTickCount64() }.saturating_add(duration_ms);
        let mut msg = MSG::default();
        // SAFETY: pumps thread messages until `end` deadline or `WM_QUIT`/error.
        while unsafe { GetTickCount64() } < end
            && unsafe { GetMessageA(&mut msg, None, 0, 0) }.0 > 0
        {
            // SAFETY: `msg` was retrieved by `GetMessageA`.
            unsafe {
                let _ = DispatchMessageA(&msg);
            }
        }

        // SAFETY: reads final cursor position, screen metrics, DPI, and QPC frequency.
        let (cx, cy, dpi, freq) = unsafe {
            let _ = GetCursorPos(&mut p);
            let mut freq = 0i64;
            let _ = QueryPerformanceFrequency(&mut freq);
            (
                GetSystemMetrics(SM_CXSCREEN),
                GetSystemMetrics(SM_CYSCREEN),
                GetDpiForSystem(),
                freq,
            )
        };

        if let Some(mutex) = STATE.get() {
            let mut guard = mutex.lock().unwrap_or_else(|e| e.into_inner());
            let State { out, summary } = &mut *guard;
            if let Some(mut writer) = out.take() {
                let report = FooterReport {
                    cursor_x: p.x,
                    cursor_y: p.y,
                    screen_w: cx,
                    screen_h: cy,
                    dpi,
                    frequency: freq,
                };
                let _ = summary.write_footer(&mut writer, report);
                let _ = writer.flush();
            }
        }

        // SAFETY: restores timer resolution before exiting.
        unsafe {
            let _ = timeEndPeriod(1);
        }
    }
}

#[cfg(windows)]
fn main() {
    win::run();
}

#[cfg(not(windows))]
fn main() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_seconds_with_c_atoi_semantics() {
        assert_eq!(parse_seconds(None), 15);
        assert_eq!(parse_seconds(Some("30")), 30);
        assert_eq!(parse_seconds(Some("  +12abc")), 12);
        assert_eq!(parse_seconds(Some("-5")), -5);
        assert_eq!(parse_seconds(Some("invalid")), 0);
    }

    #[test]
    fn count_logs_first_three_and_tallies_all() {
        let mut summary = EyeSummary::default();
        let mut buf = Vec::new();
        for i in 0..5 {
            summary.record_count(Some(&mut buf), "12:00:00.000", "raw key devA");
            if i == 0 {
                summary.record_count(Some(&mut buf), "12:00:00.001", "tone");
            }
        }
        let log = String::from_utf8(buf).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(
            lines,
            vec![
                "12:00:00.000 raw key devA",
                "12:00:00.001 tone",
                "12:00:00.000 raw key devA",
                "12:00:00.000 raw key devA",
            ]
        );
        assert_eq!(summary.tally.get("raw key devA"), Some(&5));
        assert_eq!(summary.tally.get("tone"), Some(&1));
    }

    #[test]
    fn formats_hooks_and_typed_events() {
        assert_eq!(format_hook_mouse(true, true), "hook mouse move INJECTED");
        assert_eq!(
            format_hook_mouse(false, false),
            "hook mouse button/wheel real"
        );
        assert_eq!(
            format_hook_key(0x41, 0x1e, false),
            "hook key vk 41 scan 1e real"
        );
        assert_eq!(
            format_hook_key(0x0d, 0x1c, true),
            "hook key vk 0d scan 1c INJECTED"
        );

        let mut typed = String::new();
        append_typed_key(&mut typed, b'A' as usize, true, false);
        append_typed_key(&mut typed, b'Z' as usize, false, true);
        append_typed_key(&mut typed, 0x0d, false, false);
        append_mouse_wheel(&mut typed, 120);
        append_mouse_wheel(&mut typed, -120);
        append_mouse_button(&mut typed, 1);
        append_mouse_button(&mut typed, 4);
        assert_eq!(typed, "^A+Z<0d><wheel up><wheel down><button 1><button 4>");
    }

    #[test]
    fn writes_footer_in_exact_format() {
        let mut summary = EyeSummary {
            rel_x: 15,
            rel_y: -8,
            typed: "AB<button 1>".to_string(),
            ..Default::default()
        };
        summary.tally.insert("b".to_string(), 2);
        summary.tally.insert("a".to_string(), 10);
        summary.seen.push(Seen {
            at: 123_456,
            x: -5,
            absolute: false,
            device: true,
        });

        let report = FooterReport {
            cursor_x: 960,
            cursor_y: 540,
            screen_w: 1920,
            screen_h: 1080,
            dpi: 96,
            frequency: 10_000_000,
        };
        let mut out = Vec::new();
        summary.write_footer(&mut out, report).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(
            text,
            "cursor 960,540; relative total 15,-8\n\
             \x20\x20\x20\x2010 a\n\
             \x20\x20\x20\x20\x202 b\n\
             screen 1920x1080 dpi 96\n\
             typed AB<button 1>\n\
             frequency 10000000\n\
             seen 123456 -5 0 1\n\
             end\n"
        );
    }

    #[test]
    fn tone_samples_match_stereo_440hz_pcm() {
        let wave = generate_tone_samples();
        assert_eq!(wave.len(), TONE_SAMPLE_RATE * 2);
        assert_eq!(wave[0], 0);
        assert_eq!(wave[1], 0);
        assert_eq!(wave[20], wave[21]);
        assert!(wave.iter().any(|&s| s > 800));
        assert!(wave.iter().any(|&s| s < -800));
    }
}
