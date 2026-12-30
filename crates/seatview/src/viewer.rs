use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::thread;
use std::time::Duration;

use seat_win::from_wide;
use seat_win::handle::OwnedHandle;
use windows::core::{w, Interface, HRESULT};
use windows::Win32::Foundation::{
    BOOL, HWND, LPARAM, LRESULT, POINT, RECT, S_OK, TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11Device1, ID3D11Texture2D, D3D11_TEXTURE2D_DESC,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXCLUDED_FROM_PEEK,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGIDevice, IDXGIDevice1, IDXGIFactory2, IDXGIKeyedMutex, IDXGISwapChain1,
    DXGI_PRESENT, DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{
    EqualRect, GetMonitorInfoW, IntersectRect, IsRectEmpty, MonitorFromPoint, PtInRect,
    MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::SetEvent;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClassNameW, GetCursorPos, GetWindow, GetWindowRect,
    IsWindowVisible, MsgWaitForMultipleObjects, RegisterClassW, SetCursorPos, SetWindowPos,
    ShowWindow, EVENT_OBJECT_REORDER, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND, GW_HWNDPREV,
    HWND_TOPMOST, QS_ALLINPUT, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_SHOWNOACTIVATE,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOPMOST,
    WS_POPUP,
};

use crate::display::{monitor_rect, screen_for};
use crate::win_app::{
    describe, device_on, each_adapter, note, pump, signal_event, AnySeat, Meter, FRAME_NAME,
    READY_NAME, RENEWED_NAME,
};

#[derive(Default)]
struct Herd {
    last: POINT,
    known: bool,
}

impl Herd {
    fn check(&mut self, seat: &RECT) {
        let mut now = POINT::default();
        // SAFETY: `now` is a valid out-pointer.
        if unsafe { GetCursorPos(&mut now) }.is_err() {
            return;
        }
        // SAFETY: `seat` is a valid `RECT`.
        if !unsafe { PtInRect(seat, now) }.as_bool() {
            self.last = now;
            self.known = true;
            return;
        }
        if !self.known {
            let mut main = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: queries primary monitor rect for initial fallback position.
            unsafe {
                let mon = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
                let _ = GetMonitorInfoW(mon, &mut main);
            }
            self.last = POINT {
                x: (main.rcMonitor.left + main.rcMonitor.right) / 2,
                y: (main.rcMonitor.top + main.rcMonitor.bottom) / 2,
            };
        }
        // SAFETY: moves cursor back off the seat monitor.
        unsafe {
            let _ = SetCursorPos(self.last.x, self.last.y);
        }
        note(&format!(
            "cursor back from {},{} to {},{}",
            now.x, now.y, self.last.x, self.last.y
        ));
    }
}

static SEAT_HWND: AtomicIsize = AtomicIsize::new(0);

struct Uncovered {
    hooks: [HWINEVENTHOOK; 3],
}

impl Uncovered {
    fn watch(event: u32) -> HWINEVENTHOOK {
        // SAFETY: installs an out-of-context WinEvent hook skipping our own process.
        unsafe {
            SetWinEventHook(
                event,
                event,
                None,
                Some(Self::changed),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        }
    }

    fn new(hwnd: HWND) -> Self {
        SEAT_HWND.store(hwnd.0 as isize, Ordering::Release);
        Self {
            hooks: [
                Self::watch(EVENT_OBJECT_SHOW),
                Self::watch(EVENT_SYSTEM_FOREGROUND),
                Self::watch(EVENT_OBJECT_REORDER),
            ],
        }
    }

    unsafe extern "system" fn changed(
        _hook: HWINEVENTHOOK,
        _event: u32,
        _hwnd: HWND,
        _id_object: i32,
        _id_child: i32,
        _thread: u32,
        _time: u32,
    ) {
        let raw = SEAT_HWND.load(Ordering::Acquire);
        if raw == 0 {
            return;
        }
        let seat = HWND(raw as *mut c_void);
        if let Some(over) = Self::cover(seat) {
            let mut name = [0u16; 64];
            // SAFETY: `name` is a valid mutable UTF-16 buffer.
            let len = unsafe { GetClassNameW(over, &mut name) }.max(0) as usize;
            let cls = from_wide(&name[..len.min(name.len())]);
            note(&format!("covered by {cls}"));
            Self::raise(seat);
        }
    }

    fn cover(seat: HWND) -> Option<HWND> {
        let mut mine = RECT::default();
        // SAFETY: `mine` is a valid `RECT` out-pointer.
        unsafe { GetWindowRect(seat, &mut mine) }.ok()?;
        // SAFETY: walks windows above `seat` in Z-order.
        let mut cur = unsafe { GetWindow(seat, GW_HWNDPREV) }.ok();
        while let Some(w) = cur {
            if w.0.is_null() {
                break;
            }
            let mut cloaked = 0u32;
            // SAFETY: queries `DWMWA_CLOAKED` into `cloaked`.
            let _ = unsafe {
                DwmGetWindowAttribute(
                    w,
                    DWMWA_CLOAKED,
                    (&raw mut cloaked).cast(),
                    size_of::<u32>() as u32,
                )
            };
            let mut theirs = RECT::default();
            let mut both = RECT::default();
            // SAFETY: checks window visibility, bounds, and intersection with `mine`.
            let covered = unsafe {
                IsWindowVisible(w).as_bool()
                    && cloaked == 0
                    && GetWindowRect(w, &mut theirs).is_ok()
                    && IntersectRect(&mut both, &mine, &theirs).as_bool()
            };
            if covered {
                return Some(w);
            }
            // SAFETY: advances to previous window in Z-order.
            cur = unsafe { GetWindow(w, GW_HWNDPREV) }.ok();
        }
        None
    }

    fn raise(seat: HWND) {
        // SAFETY: re-asserts `HWND_TOPMOST` without activating or moving `seat`.
        unsafe {
            let _ = SetWindowPos(
                seat,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

impl Drop for Uncovered {
    fn drop(&mut self) {
        SEAT_HWND.store(0, Ordering::Release);
        for hook in self.hooks {
            if !hook.is_invalid() {
                // SAFETY: `hook` was returned by `SetWinEventHook`.
                unsafe {
                    let _ = UnhookWinEvent(hook);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn show_session(
    end: u64,
    w: HWND,
    screen: &str,
    r: &mut RECT,
    placed: &mut u64,
    wait: &[windows::Win32::Foundation::HANDLE; 2],
    ready: &OwnedHandle,
    meter: &mut Meter,
    herd: &mut Herd,
) -> windows::core::Result<bool> {
    let mut found: Option<(ID3D11Device, ID3D11Texture2D)> = None;
    loop {
        let _ = each_adapter(|adapter| {
            let Ok(d) = device_on(adapter) else {
                return false;
            };
            let Ok(d1) = d.cast::<ID3D11Device1>() else {
                return false;
            };
            let access = DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0;
            // SAFETY: attempts to open `Global\SeatViewFrame` on this D3D11 device.
            let Ok(tex) = (unsafe { d1.OpenSharedResourceByName(FRAME_NAME, access) }) else {
                return false;
            };
            describe("view", adapter);
            found = Some((d, tex));
            true
        });

        // SAFETY: `GetTickCount64` has no preconditions.
        if found.is_some() || unsafe { GetTickCount64() } >= end {
            break;
        }
        pump();
        herd.check(r);
        thread::sleep(Duration::from_millis(100));
    }

    let Some((dev, shared)) = found else {
        return Ok(true);
    };

    let key: IDXGIKeyedMutex = shared.cast()?;
    // SAFETY: `dev` is a valid `ID3D11Device`.
    let ctx = unsafe { dev.GetImmediateContext()? };

    let mut td = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: `td` receives the shared texture descriptor.
    unsafe { shared.GetDesc(&mut td) };
    note(&format!(
        "showing {}x{} at {},{}",
        td.Width, td.Height, r.left, r.top
    ));

    let dxgi_dev: IDXGIDevice = dev.cast()?;
    // SAFETY: retrieves adapter and parent `IDXGIFactory2`.
    let ad: IDXGIAdapter = unsafe { dxgi_dev.GetAdapter()? };
    // SAFETY: retrieves parent `IDXGIFactory2`.
    let factory: IDXGIFactory2 = unsafe { ad.GetParent()? };

    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: td.Width,
        Height: td.Height,
        Format: td.Format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 3,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        ..Default::default()
    };
    // SAFETY: creates a flip-discard swap chain targeting window `w`.
    let sc: IDXGISwapChain1 =
        unsafe { factory.CreateSwapChainForHwnd(&dev, w, &desc, None, None)? };
    let dxgi_dev1: IDXGIDevice1 = dev.cast()?;
    // SAFETY: limits queued frames to 1 for minimal latency.
    unsafe { dxgi_dev1.SetMaximumFrameLatency(1)? };
    // SAFETY: signals `Global\SeatViewReady`.
    unsafe { SetEvent(ready.as_raw())? };

    // SAFETY: `GetTickCount64` has no preconditions.
    while unsafe { GetTickCount64() } < end {
        // SAFETY: waits up to 50ms for `renewed`, `ready`, or window messages.
        let what = unsafe { MsgWaitForMultipleObjects(Some(wait), false, 50, QS_ALLINPUT) };
        pump();
        herd.check(r);
        meter.tick();

        // SAFETY: `GetTickCount64` has no preconditions.
        let now_tick = unsafe { GetTickCount64() };
        if now_tick.saturating_sub(*placed) > 1000 {
            *placed = now_tick;
            let now_rect = monitor_rect(screen);
            // SAFETY: checks whether the target monitor moved or resized.
            let changed =
                unsafe { !IsRectEmpty(&now_rect).as_bool() && !EqualRect(&now_rect, r).as_bool() };
            if changed {
                *r = now_rect;
                // SAFETY: repositions viewer window to match updated monitor bounds.
                unsafe {
                    let _ = SetWindowPos(
                        w,
                        HWND_TOPMOST,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOACTIVATE,
                    );
                }
                note(&format!("monitor moved to {},{}", r.left, r.top));
            }
        }

        if what.0 == WAIT_OBJECT_0.0 {
            break;
        }
        if what.0 != WAIT_OBJECT_0.0 + 1 {
            continue;
        }

        // SAFETY: raw vtable call preserves `WAIT_TIMEOUT` (`0x102`).
        let got = unsafe { (key.vtable().AcquireSync)(key.as_raw(), 0, 8) };
        if got == HRESULT(WAIT_TIMEOUT.0 as i32) {
            meter.skipped += 1;
            continue;
        }
        if got != S_OK {
            break;
        }

        // SAFETY: acquires swap chain backbuffer 0, copies shared frame, releases keyed mutex,
        // and presents immediately.
        unsafe {
            let bb: ID3D11Texture2D = sc.GetBuffer(0)?;
            ctx.CopyResource(&bb, &shared);
            key.ReleaseSync(0)?;
            sc.Present(0, DXGI_PRESENT(0)).ok()?;
        }
        meter.moved += 1;
    }

    // SAFETY: clears device state and flushes before releasing/reopening swap chain.
    unsafe {
        ctx.ClearState();
        ctx.Flush();
    }
    Ok(false)
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: delegates unhandled window messages to default Win32 handler.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

pub(crate) fn show(end: u64, wanted: &str) -> windows::core::Result<()> {
    let screen = screen_for(wanted);
    let mut r = monitor_rect(&screen);
    let mut placed = 0u64;
    // SAFETY: `r` is a valid `RECT`.
    if unsafe { IsRectEmpty(&r) }.as_bool() {
        note(&format!("error: no monitor {screen}"));
        return Ok(());
    }

    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        lpszClassName: w!("SeatView"),
        ..Default::default()
    };
    // SAFETY: registers window class `SeatView`.
    unsafe {
        let _ = RegisterClassW(&wc);
    }

    // SAFETY: creates topmost no-activate popup window covering monitor `r`.
    let w = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            w!("SeatView"),
            w!("Seat view"),
            WS_POPUP,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            None,
            None,
            None,
            None,
        )?
    };
    let stay = TRUE;
    // SAFETY: excludes the seat viewer window from Aero Peek.
    unsafe {
        let _ = DwmSetWindowAttribute(
            w,
            DWMWA_EXCLUDED_FROM_PEEK,
            (&raw const stay).cast(),
            size_of::<BOOL>() as u32,
        );
        let _ = ShowWindow(w, SW_SHOWNOACTIVATE);
    }

    let _uncovered = Uncovered::new(w);
    let owner = AnySeat::new()?;
    let ready = signal_event(READY_NAME, &owner.sa)?;
    let renewed = signal_event(RENEWED_NAME, &owner.sa)?;
    let wait = [renewed.as_raw(), ready.as_raw()];
    let mut meter = Meter::new("shown");
    let mut herd = Herd::default();

    // SAFETY: `GetTickCount64` has no preconditions.
    while unsafe { GetTickCount64() } < end {
        match show_session(
            end,
            w,
            &screen,
            &mut r,
            &mut placed,
            &wait,
            &ready,
            &mut meter,
            &mut herd,
        ) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(err) => {
                note(&format!("view lost {:08x}, starting over", err.code().0));
                thread::sleep(Duration::from_millis(200));
            }
        }
    }

    Ok(())
}
