#![cfg_attr(not(test), windows_subsystem = "windows")]

#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod display;
#[cfg(windows)]
mod pointer;
#[cfg(windows)]
mod sound;
#[cfg(windows)]
mod viewer;

#[cfg(windows)]
mod win_app {
    use std::path::PathBuf;
    use std::process;
    use std::sync::OnceLock;

    use seat_core::log::{LogStyle, Logger};
    use seat_win::from_wide;
    use seat_win::handle::{OwnedHandle, SecDescGuard};
    use windows::core::{w, Interface, PCWSTR};
    use windows::Win32::Foundation::{E_FAIL, FALSE, HMODULE};
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIFactory1,
    };
    use windows::Win32::Media::Multimedia::{timeBeginPeriod, timeEndPeriod};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows::Win32::System::SystemInformation::GetTickCount64;
    use windows::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, SetPriorityClass, HIGH_PRIORITY_CLASS,
    };
    use windows::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, PeekMessageW, MSG, PM_REMOVE};

    use crate::{capture, display, sound, viewer};

    pub(crate) const FRAME_NAME: PCWSTR = w!(r"Global\SeatViewFrame");
    pub(crate) const READY_NAME: PCWSTR = w!(r"Global\SeatViewReady");
    pub(crate) const RENEWED_NAME: PCWSTR = w!(r"Global\SeatViewRenewed");
    const ANY_SEAT_SDDL: PCWSTR = w!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)(A;;GA;;;IU)");

    static LOG: OnceLock<Logger> = OnceLock::new();

    pub(crate) fn note(text: &str) {
        if let Some(logger) = LOG.get() {
            let _ = logger.log(text);
        }
    }

    pub(crate) struct AnySeat {
        _guard: SecDescGuard,
        pub(crate) sa: SECURITY_ATTRIBUTES,
    }

    impl AnySeat {
        pub(crate) fn new() -> windows::core::Result<Self> {
            let mut sd = PSECURITY_DESCRIPTOR::default();
            // SAFETY: `ANY_SEAT_SDDL` is a static NUL-terminated UTF-16 string; `sd` is freed by
            // `SecDescGuard`.
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    ANY_SEAT_SDDL,
                    SDDL_REVISION_1,
                    &mut sd,
                    None,
                )?;
            }
            // SAFETY: `sd` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
            let guard = unsafe { SecDescGuard::from_raw(sd) }
                .ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: guard.as_raw().0,
                bInheritHandle: FALSE,
            };
            Ok(Self { _guard: guard, sa })
        }
    }

    pub(crate) fn signal_event(
        name: PCWSTR,
        sa: &SECURITY_ATTRIBUTES,
    ) -> windows::core::Result<OwnedHandle> {
        // SAFETY: `sa` and `name` are valid for the duration of the call; returned handle is owned.
        let raw = unsafe { CreateEventW(Some(sa), false, false, name)? };
        // SAFETY: `raw` is a newly created event handle.
        unsafe { OwnedHandle::from_raw(raw) }
            .ok_or_else(|| windows::core::Error::from(E_FAIL))
    }

    pub(crate) struct Meter {
        name: &'static str,
        due: u64,
        pub(crate) moved: i32,
        pub(crate) skipped: i32,
    }

    impl Meter {
        pub(crate) fn new(name: &'static str) -> Self {
            // SAFETY: `GetTickCount64` has no preconditions.
            let now = unsafe { GetTickCount64() };
            Self {
                name,
                due: now.saturating_add(1000),
                moved: 0,
                skipped: 0,
            }
        }

        pub(crate) fn tick(&mut self) {
            // SAFETY: `GetTickCount64` has no preconditions.
            let now = unsafe { GetTickCount64() };
            if now >= self.due {
                note(&format!(
                    "{} {} skipped {}",
                    self.name, self.moved, self.skipped
                ));
                self.moved = 0;
                self.skipped = 0;
                self.due = now.saturating_add(1000);
            }
        }
    }

    pub(crate) fn pump() {
        let mut msg = MSG::default();
        // SAFETY: standard thread message pump.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
    }

    pub(crate) fn each_adapter<F>(mut use_fn: F) -> windows::core::Result<bool>
    where
        F: FnMut(&IDXGIAdapter1) -> bool,
    {
        // SAFETY: `CreateDXGIFactory1` creates a DXGI factory COM object.
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
        for i in 0.. {
            // SAFETY: enumerating adapter index `i`.
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(i) }) else {
                break;
            };
            if use_fn(&adapter) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn device_on(adapter: &IDXGIAdapter1) -> windows::core::Result<ID3D11Device> {
        let dxgi_adapter: IDXGIAdapter = adapter.cast()?;
        let mut dev = None;
        // SAFETY: `dxgi_adapter` is a valid DXGI adapter.
        unsafe {
            D3D11CreateDevice(
                &dxgi_adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                None,
            )?;
        }
        dev.ok_or_else(|| windows::core::Error::from(E_FAIL))
    }

    pub(crate) fn describe(what: &str, adapter: &IDXGIAdapter1) {
        // SAFETY: `GetDesc1` writes into a zeroed `DXGI_ADAPTER_DESC1`.
        if let Ok(desc) = unsafe { adapter.GetDesc1() } {
            let name = from_wide(&desc.Description);
            note(&format!(
                "{what} on {name} luid {:x}",
                desc.AdapterLuid.LowPart
            ));
        }
    }

    pub(crate) fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
        if needle.is_empty() {
            return false;
        }
        haystack.to_lowercase().contains(&needle.to_lowercase())
    }

    pub(crate) fn parse_c_int(s: &str) -> i32 {
        let trimmed = s.trim_start();
        let mut chars = trimmed.chars().peekable();
        let sign: i64 = match chars.peek().copied() {
            Some('-') => {
                chars.next();
                -1
            }
            Some('+') => {
                chars.next();
                1
            }
            _ => 1,
        };
        let mut acc: i64 = 0;
        for ch in chars {
            if let Some(d) = ch.to_digit(10) {
                acc = acc.saturating_mul(10).saturating_add(i64::from(d));
                if acc > i64::from(i32::MAX) + 1 {
                    break;
                }
            } else {
                break;
            }
        }
        (sign * acc).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    }

    struct TimerPeriodGuard;

    impl Drop for TimerPeriodGuard {
        fn drop(&mut self) {
            // SAFETY: balances `timeBeginPeriod(1)` called at startup.
            unsafe {
                let _ = timeEndPeriod(1);
            }
        }
    }

    pub(crate) fn run() -> i32 {
        // SAFETY: configures Per-Monitor V2 DPI awareness, 1ms timer resolution, and high process
        // priority at entrypoint.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = timeBeginPeriod(1);
            let _ = SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
        }
        let _timer_guard = TimerPeriodGuard;

        let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
        if args.len() < 4 {
            return 2;
        }

        let log_path = PathBuf::from(&args[2]);
        let Ok(logger) = Logger::open_truncate(&log_path, LogStyle::WorkerLf) else {
            return 2;
        };
        let _ = LOG.set(logger);

        let secs_raw = args[3].to_string_lossy();
        let secs = (i64::from(parse_c_int(&secs_raw)) as u64).wrapping_mul(1000);
        // SAFETY: `GetTickCount64` has no preconditions.
        let end = unsafe { GetTickCount64() }.wrapping_add(secs);

        let what = args[1].to_string_lossy();
        let where_arg = args
            .get(4)
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();

        let res: windows::core::Result<Option<i32>> = match what.as_ref() {
            "send" => capture::send(end).map(|()| None),
            "show" => viewer::show(end, &where_arg).map(|()| None),
            "hear" => {
                sound::hear(end, &where_arg);
                Ok(None)
            }
            "speak" => {
                sound::speak(end, &where_arg);
                Ok(None)
            }
            "apart" => return display::set_apart(&where_arg),
            "back" => {
                display::put_back();
                Ok(None)
            }
            _ => return 2,
        };

        match res {
            Ok(Some(code)) => code,
            Ok(None) => {
                note("finished");
                0
            }
            Err(err) => {
                let code = err.code().0;
                let msg = err.message();
                note(&format!("error {code:08x} {msg}"));
                1
            }
        }
    }

    pub(crate) fn main() {
        process::exit(run());
    }
}

#[cfg(windows)]
fn main() {
    win_app::main();
}

#[cfg(not(windows))]
fn main() {}

#[cfg(all(test, windows))]
mod tests {
    use super::win_app::{contains_ignore_case, parse_c_int};

    #[test]
    fn atoi_and_case_insensitive_match() {
        assert_eq!(parse_c_int("15"), 15);
        assert_eq!(parse_c_int("  +30s"), 30);
        assert_eq!(parse_c_int("-5"), -5);
        assert_eq!(parse_c_int("abc"), 0);
        assert!(contains_ignore_case("Monitor\\AOC2790\\UID1", "aoc2790"));
        assert!(!contains_ignore_case("Headphones", ""));
        assert!(!contains_ignore_case("", ""));
        assert!(!contains_ignore_case("Speakers", "Headphones"));
    }
}
