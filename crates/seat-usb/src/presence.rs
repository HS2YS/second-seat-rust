use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::GUID;
use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows::Win32::System::Power::{
    PowerSettingRegisterNotification, PowerSettingUnregisterNotification, SetThreadExecutionState,
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, HPOWERNOTIFY,
    POWERBROADCAST_SETTING,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT,
};
use windows::Win32::UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_POWERSETTINGCHANGE};

use crate::UsbError;

pub const CONSOLE_DISPLAY_STATE_GUID: GUID = GUID::from_values(
    0x6fe6_9556,
    0x704a,
    0x47a0,
    [0x8f, 0x24, 0xc2, 0x8d, 0x93, 0x6f, 0xda, 0x47],
);

static GLOBAL_DARK: AtomicBool = AtomicBool::new(false);
static LAST_POKE: Mutex<Option<Instant>> = Mutex::new(None);

/// Keeps the display awake while second-seat input arrives, matching `Presence` in `SeatLink.cs`.
///
/// Uses `PowerSettingRegisterNotification` with `DEVICE_NOTIFY_CALLBACK` (since
/// `PowerSettingRegisterNotification` only accepts service handles or callback subscribers) and
/// unregisters via `PowerSettingUnregisterNotification` on drop.
pub struct Presence {
    handle: HPOWERNOTIFY,
    _sub: Box<DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS>,
    dark: Arc<AtomicBool>,
}

// SAFETY: `PowerSettingUnregisterNotification` is thread-safe and synchronization around `dark`
// is atomic.
unsafe impl Send for Presence {}
// SAFETY: `Presence` exposes only thread-safe atomic reads and synchronized `poke`.
unsafe impl Sync for Presence {}

unsafe extern "system" fn power_callback(
    context: *const c_void,
    event_type: u32,
    setting: *const c_void,
) -> u32 {
    if event_type == PBT_POWERSETTINGCHANGE && !setting.is_null() {
        // SAFETY: `setting` points to a valid `POWERBROADCAST_SETTING` when `event_type ==
        // PBT_POWERSETTINGCHANGE`.
        let pbs = unsafe { &*(setting.cast::<POWERBROADCAST_SETTING>()) };
        if pbs.DataLength >= 4 {
            // SAFETY: `Data` begins at byte offset 20 (`GUID` 16 + `DataLength` 4) and has at
            // least 4 bytes when `DataLength >= 4`.
            let state = unsafe { setting.cast::<u8>().add(20).cast::<u32>().read_unaligned() };
            let is_dark = state == 0;
            GLOBAL_DARK.store(is_dark, Ordering::Release);
            if !context.is_null() {
                // SAFETY: `context` points to the `AtomicBool` owned by `Presence::dark`, kept
                // alive until after `PowerSettingUnregisterNotification` returns in `Drop`.
                let instance_dark = unsafe { &*(context.cast::<AtomicBool>()) };
                instance_dark.store(is_dark, Ordering::Release);
            }
        }
    }
    ERROR_SUCCESS.0
}

impl Presence {
    pub fn watch() -> Result<Self, UsbError> {
        let dark = Arc::new(AtomicBool::new(false));
        let mut sub = Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(power_callback),
            Context: Arc::as_ptr(&dark).cast_mut().cast(),
        });

        let mut raw_handle: *mut c_void = std::ptr::null_mut();
        let recipient = HANDLE((&raw mut *sub).cast());
        // SAFETY: `CONSOLE_DISPLAY_STATE_GUID` and `sub` are valid; `sub` remains heap-pinned in
        // `Presence` until after `PowerSettingUnregisterNotification` completes in `Drop`.
        let err = unsafe {
            PowerSettingRegisterNotification(
                &CONSOLE_DISPLAY_STATE_GUID,
                DEVICE_NOTIFY_CALLBACK,
                recipient,
                &mut raw_handle,
            )
        };
        if err != ERROR_SUCCESS || raw_handle.is_null() {
            return Err(UsbError::from_code(
                "PowerSettingRegisterNotification",
                err.0,
            ));
        }

        Ok(Self {
            handle: HPOWERNOTIFY(raw_handle as isize),
            _sub: sub,
            dark,
        })
    }

    pub fn is_dark(&self) -> bool {
        self.dark.load(Ordering::Acquire)
    }

    pub fn poke(&self) {
        poke_with_dark(self.is_dark());
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        if self.handle.0 != 0 {
            // SAFETY: `self.handle` was returned by `PowerSettingRegisterNotification`. Unregister
            // completes all in-flight callbacks before `_sub` and `dark` are dropped.
            unsafe {
                let _ = PowerSettingUnregisterNotification(self.handle);
            }
            self.handle = HPOWERNOTIFY::default();
        }
    }
}

pub fn poke() {
    poke_with_dark(GLOBAL_DARK.load(Ordering::Acquire));
}

pub fn seen() {
    poke();
}

pub fn should_poke(last: Option<Instant>, now: Instant, is_dark: bool) -> bool {
    let min_gap = Duration::from_millis(if is_dark { 1000 } else { 20_000 });
    match last {
        Some(prev) => now.saturating_duration_since(prev) >= min_gap,
        None => true,
    }
}

fn poke_with_dark(is_dark: bool) {
    let now = Instant::now();
    {
        let mut guard = LAST_POKE.lock().unwrap_or_else(|e| e.into_inner());
        if !should_poke(*guard, now, is_dark) {
            return;
        }
        *guard = Some(now);
    }

    // SAFETY: informs Windows that system and display are in use.
    unsafe {
        let _ = SetThreadExecutionState(ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
    }
    if !is_dark {
        return;
    }

    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    // SAFETY: `input` is a valid `INPUT` slice with exact struct size.
    unsafe {
        let _ = SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_respects_dark_and_lit_intervals() {
        let t0 = Instant::now();
        assert!(should_poke(None, t0, false));
        assert!(!should_poke(
            Some(t0),
            t0 + Duration::from_millis(999),
            true
        ));
        assert!(should_poke(
            Some(t0),
            t0 + Duration::from_millis(1000),
            true
        ));
        assert!(!should_poke(
            Some(t0),
            t0 + Duration::from_millis(19_999),
            false
        ));
        assert!(should_poke(
            Some(t0),
            t0 + Duration::from_millis(20_000),
            false
        ));
    }

    #[test]
    fn console_display_guid_matches_spec() {
        assert_eq!(
            CONSOLE_DISPLAY_STATE_GUID,
            GUID::from_u128(0x6fe6_9556_704a_47a0_8f24_c28d_936f_da47)
        );
    }
}
