use std::path::Path;
use std::thread;
use std::time::Duration;

use seat_win::from_wide;
use seat_win::handle::OwnedHandle;
use windows::core::{Interface, PWSTR};
use windows::Win32::Foundation::{E_FAIL, HWND, S_OK};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11RenderTargetView, ID3D11Texture2D,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX,
    D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    IDXGIKeyedMutex, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource1, DXGI_ERROR_NOT_FOUND,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_DESC, DXGI_OUTDUPL_FRAME_INFO, DXGI_SHARED_RESOURCE_READ,
    DXGI_SHARED_RESOURCE_WRITE,
};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, SetEvent, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetClassNameW, GetMessageW, GetWindowThreadProcessId,
    EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, MSG,
    OBJID_WINDOW, WINEVENT_OUTOFCONTEXT,
};

use crate::pointer::Pointer;
use crate::win_app::{
    describe, device_on, each_adapter, note, signal_event, AnySeat, Meter, FRAME_NAME, READY_NAME,
    RENEWED_NAME,
};

const PACE: u64 = 8;

unsafe extern "system" fn front_event_proc(
    _hook: HWINEVENTHOOK,
    what: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if hwnd.0.is_null() || id_object != OBJID_WINDOW.0 {
        return;
    }
    let mut kind = [0u16; 80];
    // SAFETY: `kind` is a valid mutable UTF-16 buffer.
    let klen = unsafe { GetClassNameW(hwnd, &mut kind) }.max(0) as usize;
    let kind_str = from_wide(&kind[..klen.min(kind.len())]);

    let mut pid = 0u32;
    // SAFETY: `pid` is a valid out-pointer.
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }

    let mut exe_name = String::from("?");
    if pid != 0 {
        // SAFETY: `OpenProcess` handle is immediately wrapped in `OwnedHandle`.
        if let Ok(raw_proc) = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        {
            // SAFETY: `raw_proc` is an owned process handle.
            if let Some(proc_handle) = unsafe { OwnedHandle::from_raw(raw_proc) } {
                let mut path = [0u16; 260];
                let mut len = path.len() as u32;
                // SAFETY: `path` has `len` UTF-16 elements.
                if unsafe {
                    QueryFullProcessImageNameW(
                        proc_handle.as_raw(),
                        PROCESS_NAME_WIN32,
                        PWSTR(path.as_mut_ptr()),
                        &mut len,
                    )
                }
                .is_ok()
                {
                    let full = from_wide(&path[..(len as usize).min(path.len())]);
                    exe_name = Path::new(&full)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(&full)
                        .to_string();
                }
            }
        }
    }

    let label = if what == EVENT_SYSTEM_FOREGROUND {
        "front"
    } else if what == EVENT_SYSTEM_MINIMIZESTART {
        "minimized"
    } else {
        "restored"
    };
    note(&format!("{label} {exe_name} [{kind_str}]"));
}

fn watch_front() {
    thread::spawn(|| {
        // SAFETY: installs out-of-context WinEvent hooks and pumps messages on this thread.
        unsafe {
            let _ = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(front_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            );
            let _ = SetWinEventHook(
                EVENT_SYSTEM_MINIMIZESTART,
                EVENT_SYSTEM_MINIMIZEEND,
                None,
                Some(front_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            );
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                DispatchMessageW(&msg);
            }
        }
    });
}

fn duplicate() -> windows::core::Result<(ID3D11Device, IDXGIOutputDuplication)> {
    let mut found: Option<(ID3D11Device, IDXGIOutputDuplication)> = None;
    let mut last_err: Option<windows::core::Error> = None;

    each_adapter(|adapter| {
        // SAFETY: enumerating output 0 on `adapter`.
        let Ok(output) = (unsafe { adapter.EnumOutputs(0) }) else {
            return false;
        };
        let dev = match device_on(adapter) {
            Ok(d) => d,
            Err(e) => {
                last_err = Some(e);
                return false;
            }
        };
        let Ok(output1) = output.cast::<IDXGIOutput1>() else {
            return false;
        };
        // SAFETY: `dev` was created on `adapter` and `output1` belongs to `adapter`.
        match unsafe { output1.DuplicateOutput(&dev) } {
            Ok(dup) => {
                describe("desktop", adapter);
                found = Some((dev, dup));
                true
            }
            Err(e) => {
                last_err = Some(e);
                false
            }
        }
    })?;

    if let Some(pair) = found {
        Ok(pair)
    } else {
        Err(last_err.unwrap_or_else(|| windows::core::Error::from(DXGI_ERROR_NOT_FOUND)))
    }
}

#[allow(clippy::too_many_arguments)]
fn publish_frame(
    key: &IDXGIKeyedMutex,
    ctx: &ID3D11DeviceContext,
    shared: &ID3D11Texture2D,
    clean: &ID3D11Texture2D,
    target: &ID3D11RenderTargetView,
    pointer: &Pointer,
    width: u32,
    height: u32,
    ready: &OwnedHandle,
    meter: &mut Meter,
) -> windows::core::Result<()> {
    // SAFETY: `key` is a valid `IDXGIKeyedMutex`; raw vtable call preserves `WAIT_TIMEOUT`.
    let got = unsafe { (key.vtable().AcquireSync)(key.as_raw(), 0, 8) };
    if got != S_OK {
        meter.skipped += 1;
        return Ok(());
    }
    // SAFETY: keyed mutex `0` is acquired for this block.
    unsafe {
        ctx.CopyResource(shared, clean);
        pointer.draw(target, width as f32, height as f32);
        key.ReleaseSync(0)?;
        ctx.Flush();
        SetEvent(ready.as_raw())?;
    }
    meter.moved += 1;
    Ok(())
}

fn send_session(
    end: u64,
    owner: &AnySeat,
    ready: &OwnedHandle,
    renewed: &OwnedHandle,
    meter: &mut Meter,
) -> windows::core::Result<()> {
    let (dev, dup) = loop {
        match duplicate() {
            Ok(pair) => break pair,
            Err(err) => {
                // SAFETY: `GetTickCount64` has no preconditions.
                if unsafe { GetTickCount64() } < end {
                    thread::sleep(Duration::from_millis(100));
                } else {
                    return Err(err);
                }
            }
        }
    };

    let mut ctx_opt: Option<ID3D11DeviceContext> = None;
    // SAFETY: `dev` is a valid `ID3D11Device`.
    unsafe { dev.GetImmediateContext(&mut ctx_opt) };
    let ctx = ctx_opt.ok_or_else(|| windows::core::Error::from(E_FAIL))?;

    let mut od = DXGI_OUTDUPL_DESC::default();
    // SAFETY: `od` receives the desktop duplication descriptor.
    unsafe { dup.GetDesc(&mut od) };

    let td = D3D11_TEXTURE2D_DESC {
        Width: od.ModeDesc.Width,
        Height: od.ModeDesc.Height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0,
        CPUAccessFlags: 0,
        MiscFlags: (D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX | D3D11_RESOURCE_MISC_SHARED_NTHANDLE)
            .0,
    };
    let mut shared = None;
    // SAFETY: `td` is a valid shared keyed-mutex texture description.
    unsafe { dev.CreateTexture2D(&td, None, Some(&mut shared))? };
    let shared = shared.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
    let key: IDXGIKeyedMutex = shared.cast()?;

    let mut plain = td;
    plain.MiscFlags = 0;
    let mut clean = None;
    // SAFETY: `plain` is a valid non-shared texture description.
    unsafe { dev.CreateTexture2D(&plain, None, Some(&mut clean))? };
    let clean = clean.ok_or_else(|| windows::core::Error::from(E_FAIL))?;

    let mut target = None;
    // SAFETY: `shared` has `D3D11_BIND_RENDER_TARGET`.
    unsafe { dev.CreateRenderTargetView(&shared, None, Some(&mut target))? };
    let target = target.ok_or_else(|| windows::core::Error::from(E_FAIL))?;

    let mut pointer = Pointer::new(&dev, &ctx)?;
    let res1: IDXGIResource1 = shared.cast()?;
    let access = DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0;
    // SAFETY: `owner.sa` is valid and `FRAME_NAME` is NUL-terminated.
    let raw_shared_handle =
        unsafe { res1.CreateSharedHandle(Some(&owner.sa), access, FRAME_NAME)? };
    // SAFETY: `raw_shared_handle` is an owned NT handle returned by `CreateSharedHandle`.
    let _shared_handle = unsafe { OwnedHandle::from_raw(raw_shared_handle) }
        .ok_or_else(|| windows::core::Error::from(E_FAIL))?;

    // SAFETY: `renewed` is a valid auto-reset event handle.
    unsafe { SetEvent(renewed.as_raw())? };
    note(&format!(
        "sharing {}x{} format {}",
        td.Width, td.Height, od.ModeDesc.Format.0
    ));

    let mut stale = false;
    let mut published = 0u64;

    // SAFETY: `GetTickCount64` has no preconditions.
    while unsafe { GetTickCount64() } < end {
        meter.tick();
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut frame = None;
        let timeout = if stale { PACE as u32 } else { 200 };
        // SAFETY: `AcquireNextFrame` acquires the next desktop duplication frame or times out.
        let res = unsafe { dup.AcquireNextFrame(timeout, &mut info, &mut frame) };
        if let Err(err) = res {
            if err.code() == DXGI_ERROR_WAIT_TIMEOUT {
                if stale {
                    // SAFETY: `GetTickCount64` has no preconditions.
                    published = unsafe { GetTickCount64() };
                    stale = false;
                    publish_frame(
                        &key, &ctx, &shared, &clean, &target, &pointer, td.Width, td.Height, ready,
                        meter,
                    )?;
                }
                continue;
            }
            return Err(err);
        }

        pointer.follow(&dup, &info)?;
        let drawn = info.LastPresentTime != 0;
        if drawn {
            if let Some(frame_res) = frame {
                let tex: ID3D11Texture2D = frame_res.cast()?;
                // SAFETY: `clean` and `tex` have identical dimensions and format.
                unsafe { ctx.CopyResource(&clean, &tex) };
            }
        }
        // SAFETY: releases the acquired duplication frame.
        unsafe { dup.ReleaseFrame()? };
        stale |= info.LastMouseUpdateTime != 0;
        // SAFETY: `GetTickCount64` has no preconditions.
        let now = unsafe { GetTickCount64() };
        if drawn || (stale && now.saturating_sub(published) >= PACE) {
            published = now;
            stale = false;
            publish_frame(
                &key, &ctx, &shared, &clean, &target, &pointer, td.Width, td.Height, ready, meter,
            )?;
        }
    }

    Ok(())
}

pub(crate) fn send(end: u64) -> windows::core::Result<()> {
    watch_front();
    let owner = AnySeat::new()?;
    let ready = signal_event(READY_NAME, &owner.sa)?;
    let renewed = signal_event(RENEWED_NAME, &owner.sa)?;
    let mut meter = Meter::new("sent");

    // SAFETY: `GetTickCount64` has no preconditions.
    while unsafe { GetTickCount64() } < end {
        if let Err(err) = send_session(end, &owner, &ready, &renewed, &mut meter) {
            note(&format!(
                "desktop lost {:08x}, starting over",
                err.code().0
            ));
            thread::sleep(Duration::from_millis(200));
        }
    }

    Ok(())
}
