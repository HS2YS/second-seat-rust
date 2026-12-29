use std::mem::size_of;

use seat_win::from_wide;
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig, SetDisplayConfig,
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_PATH_SOURCE_INFO, DISPLAYCONFIG_PIXELFORMAT_32BPP,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_SOURCE_MODE, DISPLAYCONFIG_TARGET_DEVICE_NAME,
    DISPLAYCONFIG_TARGET_PREFERRED_MODE, QDC_ALL_PATHS, QDC_ONLY_ACTIVE_PATHS,
    QUERY_DISPLAY_CONFIG_FLAGS, SDC_ALLOW_CHANGES, SDC_APPLY, SDC_USE_DATABASE_CURRENT,
    SDC_USE_SUPPLIED_DISPLAY_CONFIG,
};
use windows::Win32::Foundation::{
    BOOL, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, FALSE, LPARAM, LUID, POINTL, RECT, TRUE,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};

use crate::win_app::{contains_ignore_case, note};

const APART: i32 = 0;
const NOT_FOUND: i32 = 3;
const REFUSED: i32 = 4;
const DISPLAYCONFIG_PATH_ACTIVE: u32 = 0x0000_0001;
const DISPLAYCONFIG_PATH_MODE_IDX_INVALID: u32 = 0xffff_ffff;

struct WantedMonitor<'a> {
    name: &'a str,
    at: RECT,
}

unsafe extern "system" fn enum_monitor_cb(
    monitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    out: LPARAM,
) -> BOOL {
    // SAFETY: `out` points to a valid `WantedMonitor` passed by `monitor_rect`.
    let wanted = unsafe { &mut *(out.0 as *mut WantedMonitor<'_>) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `info.monitorInfo` is the first field of `MONITORINFOEXW` with `cbSize` set to the
    // full `MONITORINFOEXW` size.
    if unsafe { GetMonitorInfoW(monitor, &raw mut info.monitorInfo) }.as_bool()
        && from_wide(&info.szDevice) == wanted.name
    {
        wanted.at = info.monitorInfo.rcMonitor;
        return FALSE;
    }
    TRUE
}

pub(crate) fn monitor_rect(name: &str) -> RECT {
    let mut wanted = WantedMonitor {
        name,
        at: RECT::default(),
    };
    // SAFETY: `enum_monitor_cb` receives a pointer to `wanted` which outlives the synchronous
    // `EnumDisplayMonitors` call.
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_cb),
            LPARAM((&raw mut wanted) as isize),
        );
    }
    wanted.at
}

struct Layout {
    paths: Vec<DISPLAYCONFIG_PATH_INFO>,
    modes: Vec<DISPLAYCONFIG_MODE_INFO>,
}

impl Layout {
    fn query(which: QUERY_DISPLAY_CONFIG_FLAGS) -> Self {
        let mut paths = Vec::new();
        let mut modes = Vec::new();
        loop {
            let mut p = 0u32;
            let mut m = 0u32;
            // SAFETY: queries buffer sizes for display config paths and modes.
            let size_err = unsafe { GetDisplayConfigBufferSizes(which, &mut p, &mut m) };
            if size_err != ERROR_SUCCESS {
                paths.clear();
                modes.clear();
                break;
            }
            paths.resize(p as usize, DISPLAYCONFIG_PATH_INFO::default());
            modes.resize(m as usize, DISPLAYCONFIG_MODE_INFO::default());
            // SAFETY: `paths` and `modes` are sized according to `GetDisplayConfigBufferSizes`.
            let r = unsafe {
                QueryDisplayConfig(
                    which,
                    &mut p,
                    paths.as_mut_ptr(),
                    &mut m,
                    modes.as_mut_ptr(),
                    None,
                )
            };
            if r == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            if r == ERROR_SUCCESS {
                paths.truncate(p as usize);
                modes.truncate(m as usize);
            } else {
                paths.clear();
                modes.clear();
            }
            break;
        }
        Self { paths, modes }
    }
}

fn get_source_name(card: LUID, id: u32) -> String {
    let mut pkt = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
            size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
            adapterId: card,
            id,
        },
        ..Default::default()
    };
    // SAFETY: `pkt.header` is the first field of `DISPLAYCONFIG_SOURCE_DEVICE_NAME` with matching
    // `type` and `size`.
    unsafe {
        let _ = DisplayConfigGetDeviceInfo(&raw mut pkt.header);
    }
    from_wide(&pkt.viewGdiDeviceName)
}

fn get_target_path(card: LUID, id: u32) -> String {
    let mut pkt = DISPLAYCONFIG_TARGET_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
            adapterId: card,
            id,
        },
        ..Default::default()
    };
    // SAFETY: `pkt.header` is the first field of `DISPLAYCONFIG_TARGET_DEVICE_NAME` with matching
    // `type` and `size`.
    unsafe {
        let _ = DisplayConfigGetDeviceInfo(&raw mut pkt.header);
    }
    from_wide(&pkt.monitorDevicePath)
}

fn get_preferred_mode(card: LUID, id: u32) -> DISPLAYCONFIG_TARGET_PREFERRED_MODE {
    // SAFETY: `DISPLAYCONFIG_TARGET_PREFERRED_MODE` is a plain C struct valid when zeroed.
    let mut pkt: DISPLAYCONFIG_TARGET_PREFERRED_MODE = unsafe { std::mem::zeroed() };
    pkt.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE,
        size: size_of::<DISPLAYCONFIG_TARGET_PREFERRED_MODE>() as u32,
        adapterId: card,
        id,
    };
    // SAFETY: `pkt.header` is the first field of `DISPLAYCONFIG_TARGET_PREFERRED_MODE` with
    // matching `type` and `size`.
    unsafe {
        let _ = DisplayConfigGetDeviceInfo(&raw mut pkt.header);
    }
    pkt
}

fn same_source(a: &DISPLAYCONFIG_PATH_SOURCE_INFO, b: &DISPLAYCONFIG_PATH_SOURCE_INFO) -> bool {
    a.id == b.id
        && a.adapterId.LowPart == b.adapterId.LowPart
        && a.adapterId.HighPart == b.adapterId.HighPart
}

fn screen_of(p: &DISPLAYCONFIG_PATH_INFO) -> String {
    get_source_name(p.sourceInfo.adapterId, p.sourceInfo.id)
}

fn shows(p: &DISPLAYCONFIG_PATH_INFO, wanted: &str) -> bool {
    let model = get_target_path(p.targetInfo.adapterId, p.targetInfo.id);
    screen_of(p) == wanted || contains_ignore_case(&model, wanted)
}

pub(crate) fn set_apart(wanted: &str) -> i32 {
    let mut now = Layout::query(QDC_ONLY_ACTIVE_PATHS);
    let all = Layout::query(QDC_ALL_PATHS);
    let mut others = Vec::new();
    let mut own = Vec::new();

    for p in now.paths {
        if shows(&p, wanted) {
            own.push(p);
        } else {
            others.push(p);
        }
    }

    if own.len() > 1 || others.is_empty() {
        note(&format!(
            "{wanted}: {} monitors, others: {}",
            own.len(),
            others.len()
        ));
        return NOT_FOUND;
    }

    let is_taken =
        |s: &DISPLAYCONFIG_PATH_SOURCE_INFO| others.iter().any(|p| same_source(&p.sourceInfo, s));

    // SAFETY: reading `own[0].sourceInfo.Anonymous.modeInfoIdx` on active non-virtual path.
    let own_taken = !own.is_empty() && is_taken(&own[0].sourceInfo);
    if own.is_empty() || own_taken {
        let Some(&free) = all.paths.iter().find(|p| {
            p.targetInfo.targetAvailable.as_bool() && !is_taken(&p.sourceInfo) && shows(p, wanted)
        }) else {
            note(&format!("{wanted}: no monitor or no free screen"));
            return NOT_FOUND;
        };

        let best = get_preferred_mode(free.targetInfo.adapterId, free.targetInfo.id);
        let mut mode = DISPLAYCONFIG_MODE_INFO {
            infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
            id: free.sourceInfo.id,
            adapterId: free.sourceInfo.adapterId,
            ..Default::default()
        };
        // SAFETY: `mode.infoType` is `DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE`.
        unsafe {
            mode.Anonymous.sourceMode = DISPLAYCONFIG_SOURCE_MODE {
                width: best.width,
                height: best.height,
                pixelFormat: DISPLAYCONFIG_PIXELFORMAT_32BPP,
                position: POINTL::default(),
            };
        }

        let mut new_path = free;
        new_path.flags = DISPLAYCONFIG_PATH_ACTIVE;
        new_path.sourceInfo.Anonymous.modeInfoIdx = now.modes.len() as u32;
        new_path.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
        now.modes.push(mode);
        own.clear();
        own.push(new_path);
    }

    let mut corner = POINTL { x: i32::MIN, y: 0 };
    for p in &others {
        // SAFETY: active paths in `others` carry source `modeInfoIdx` in `Anonymous`.
        let idx = unsafe { p.sourceInfo.Anonymous.modeInfoIdx } as usize;
        let Some(mode) = now.modes.get(idx) else {
            continue;
        };
        // SAFETY: `mode` is the source mode referenced by `p.sourceInfo`.
        let s = unsafe { mode.Anonymous.sourceMode };
        let right = s.position.x + s.width as i32;
        let bottom = s.position.y + s.height as i32;
        if right > corner.x || (right == corner.x && bottom > corner.y) {
            corner = POINTL {
                x: right,
                y: bottom,
            };
        }
    }

    // SAFETY: `own[0]` has a valid `sourceInfo.Anonymous.modeInfoIdx`.
    let own_idx = unsafe { own[0].sourceInfo.Anonymous.modeInfoIdx } as usize;
    if let Some(mode) = now.modes.get_mut(own_idx) {
        // SAFETY: `mode` is a source mode (`DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE`).
        unsafe {
            mode.Anonymous.sourceMode.position = corner;
        }
    }
    others.push(own[0]);

    // SAFETY: `others` and `now.modes` are valid CCD arrays for `SetDisplayConfig`.
    let r = unsafe {
        SetDisplayConfig(
            Some(&others),
            Some(&now.modes),
            SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES,
        )
    };
    note(&format!(
        "{wanted} apart at {},{} as {}: {r}",
        corner.x,
        corner.y,
        screen_of(&own[0])
    ));
    if r != 0 {
        REFUSED
    } else {
        APART
    }
}

pub(crate) fn screen_for(wanted: &str) -> String {
    let now = Layout::query(QDC_ONLY_ACTIVE_PATHS);
    for p in &now.paths {
        if shows(p, wanted) {
            return screen_of(p);
        }
    }
    String::new()
}

pub(crate) fn put_back() {
    // SAFETY: restores display configuration from the current Windows database.
    let r = unsafe { SetDisplayConfig(None, None, SDC_APPLY | SDC_USE_DATABASE_CURRENT) };
    note(&format!("layout back: {r}"));
}
