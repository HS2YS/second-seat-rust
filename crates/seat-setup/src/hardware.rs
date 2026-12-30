#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub name: String,
    pub value: String,
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub scale: i32,
}

impl Choice {
    pub fn display_off(chosen: &str) -> Self {
        Self {
            name: format!("{chosen} (off)"),
            value: chosen.to_string(),
            path: chosen.to_string(),
            width: 1920,
            height: 1080,
            scale: 100,
        }
    }
}

pub fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|win| win.eq_ignore_ascii_case(n))
}

/// Extracts uppercase `VID:PID` from a device path, or `None` if not a USB device.
pub fn usb_id(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    const NEEDLE_LEN: usize = 17; // "VID_XXXX&PID_YYYY"
    if bytes.len() < NEEDLE_LEN {
        return None;
    }
    for i in 0..=bytes.len() - NEEDLE_LEN {
        let win = &bytes[i..i + NEEDLE_LEN];
        if win[0..4].eq_ignore_ascii_case(b"VID_")
            && win[4..8].iter().all(u8::is_ascii_hexdigit)
            && win[8..13].eq_ignore_ascii_case(b"&PID_")
            && win[13..17].iter().all(u8::is_ascii_hexdigit)
        {
            let vid = std::str::from_utf8(&win[4..8]).ok()?.to_ascii_uppercase();
            let pid = std::str::from_utf8(&win[13..17]).ok()?.to_ascii_uppercase();
            return Some(format!("{vid}:{pid}"));
        }
    }
    None
}

pub fn monitor_choice_from_instance(
    parts: (&str, &str, &str),
    duplicate_model: bool,
    edid: Option<&[u8]>,
) -> Choice {
    let path = format!("{}#{}#", parts.1, parts.2);
    let value = if duplicate_model {
        path.clone()
    } else {
        parts.1.to_string()
    };
    let mut choice = Choice {
        name: parts.1.to_string(),
        value,
        path,
        width: 1920,
        height: 1080,
        scale: 100,
    };
    if let Some(bytes) = edid {
        let info = seat_core::edid::parse_edid(bytes);
        if let (Some(w), Some(h)) = (info.width, info.height) {
            if w > 0 && h > 0 {
                choice.width = w;
                choice.height = h;
            }
        }
        if let Some(edid_name) = info.name {
            choice.name = format!("{edid_name} ({})", choice.name);
        }
    }
    if choice.height >= 2160 {
        choice.scale = 150;
    }
    choice
}

#[cfg(windows)]
mod win_hw {
    use std::mem::size_of;

    use seat_win::handle::OwnedHandle;
    use seat_win::{from_wide, to_wide};
    use windows::core::{GUID, PCWSTR};
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
        SetupDiGetDeviceInstanceIdW, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA,
    };
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Devices::HumanInterfaceDevice::HidD_GetProductString;
    use windows::Win32::Foundation::{
        BOOL, BOOLEAN, ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE,
        LPARAM, RECT, RPC_E_CHANGED_MODE, S_FALSE, S_OK, TRUE,
    };
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, DISPLAY_DEVICEW, HDC, HMONITOR,
        MONITORINFOEXW,
    };
    use windows::Win32::Media::Audio::{
        eRender, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
        STGM_READ,
    };
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE,
        REG_BINARY, REG_VALUE_TYPE,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::Input::{GetRawInputDeviceInfoW, RIDI_DEVICENAME};

    use super::{contains_ignore_ascii_case, monitor_choice_from_instance, Choice};

    const GUID_DEVCLASS_MONITOR: GUID = GUID::from_values(
        0x4d36_e96e,
        0xe325,
        0x11ce,
        [0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18],
    );
    const EDD_GET_DEVICE_INTERFACE_NAME: u32 = 1;
    const MONITORINFOF_PRIMARY: u32 = 1;

    trait IntoBool {
        fn into_bool(self) -> bool;
    }

    impl IntoBool for bool {
        fn into_bool(self) -> bool {
            self
        }
    }

    impl IntoBool for BOOLEAN {
        fn into_bool(self) -> bool {
            self.as_bool()
        }
    }

    struct ComGuard(bool);

    impl ComGuard {
        fn enter() -> Self {
            // SAFETY: initializes COM STA on this thread if not already initialized.
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let should_uninit = hr == S_OK || hr == S_FALSE;
            let _ = hr == RPC_E_CHANGED_MODE;
            Self(should_uninit)
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: balances `CoInitializeEx` when this guard initialized COM.
                unsafe { CoUninitialize() };
            }
        }
    }

    struct DevInfoSet(HDEVINFO);

    impl Drop for DevInfoSet {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` was returned by `SetupDiGetClassDevsW`.
                unsafe {
                    let _ = SetupDiDestroyDeviceInfoList(self.0);
                }
            }
        }
    }

    struct RegKeyGuard(HKEY);

    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is an open registry key handle.
                unsafe {
                    let _ = RegCloseKey(self.0);
                }
            }
        }
    }

    struct ScreenInfo {
        rect: RECT,
        device_id: String,
        hmonitor: HMONITOR,
        primary: bool,
    }

    unsafe extern "system" fn enum_monitor_cb(
        hmonitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        // SAFETY: `lparam` points to `Vec<ScreenInfo>` passed by `enumerate_screens`.
        let list = unsafe { &mut *(lparam.0 as *mut Vec<ScreenInfo>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: `info.monitorInfo` is the first field of `MONITORINFOEXW`.
        if unsafe { GetMonitorInfoW(hmonitor, &raw mut info.monitorInfo) }.as_bool() {
            let mut dd = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            // SAFETY: `info.szDevice` is NUL-terminated UTF-16; `dd.cb` is initialized.
            let device_id = if unsafe {
                EnumDisplayDevicesW(
                    PCWSTR(info.szDevice.as_ptr()),
                    0,
                    &mut dd,
                    EDD_GET_DEVICE_INTERFACE_NAME,
                )
            }
            .as_bool()
            {
                from_wide(&dd.DeviceID)
            } else {
                String::new()
            };
            list.push(ScreenInfo {
                rect: info.monitorInfo.rcMonitor,
                device_id,
                hmonitor,
                primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
            });
        }
        TRUE
    }

    fn enumerate_screens() -> Vec<ScreenInfo> {
        let mut list = Vec::new();
        // SAFETY: `list` outlives the synchronous `EnumDisplayMonitors` call.
        unsafe {
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(enum_monitor_cb),
                LPARAM((&raw mut list) as isize),
            );
        }
        list
    }

    fn device_instance_id(set: HDEVINFO, node: &SP_DEVINFO_DATA) -> Option<String> {
        let mut buf = vec![0u16; 512];
        let mut needed = 0u32;
        // SAFETY: `set` and `node` are valid; `buf` is a writable UTF-16 slice.
        let res =
            unsafe { SetupDiGetDeviceInstanceIdW(set, node, Some(&mut buf), Some(&mut needed)) };
        match res {
            Ok(()) => Some(from_wide(&buf)),
            Err(e) if e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() && needed > 0 => {
                buf.resize(needed as usize, 0);
                // SAFETY: `buf` has length `needed`.
                unsafe {
                    SetupDiGetDeviceInstanceIdW(set, node, Some(&mut buf), Some(&mut needed))
                }
                .ok()?;
                Some(from_wide(&buf))
            }
            Err(_) => None,
        }
    }

    fn read_edid(instance_id: &str) -> Option<Vec<u8>> {
        let subkey = format!(r"SYSTEM\CurrentControlSet\Enum\{instance_id}\Device Parameters");
        let subkey_w = to_wide(&subkey);
        let mut key = HKEY::default();
        // SAFETY: `subkey_w` is NUL-terminated; `key` receives the opened handle.
        let err = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(subkey_w.as_ptr()),
                0,
                KEY_QUERY_VALUE,
                &mut key,
            )
        };
        if err != ERROR_SUCCESS {
            return None;
        }
        let _guard = RegKeyGuard(key);

        let name_w = to_wide("EDID");
        let mut val_type = REG_VALUE_TYPE::default();
        let mut size = 0u32;
        // SAFETY: queries required EDID byte count.
        let err = unsafe {
            RegQueryValueExW(
                key,
                PCWSTR(name_w.as_ptr()),
                None,
                Some(&mut val_type),
                None,
                Some(&mut size),
            )
        };
        if err != ERROR_SUCCESS || val_type != REG_BINARY || size < 128 {
            return None;
        }

        let mut data = vec![0u8; size as usize];
        // SAFETY: `data` is sized to `size` bytes.
        let err = unsafe {
            RegQueryValueExW(
                key,
                PCWSTR(name_w.as_ptr()),
                None,
                Some(&mut val_type),
                Some(data.as_mut_ptr()),
                Some(&mut size),
            )
        };
        if err != ERROR_SUCCESS {
            return None;
        }
        data.truncate(size as usize);
        Some(data)
    }

    pub fn sounds() -> Vec<Choice> {
        let _com = ComGuard::enter();
        let mut list = Vec::new();
        // SAFETY: creates Core Audio device enumerator and reads friendly names of active render
        // endpoints.
        unsafe {
            if let Ok(enumerator) =
                CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
            {
                if let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
                {
                    let count = collection.GetCount().unwrap_or(0);
                    for i in 0..count {
                        let Ok(dev) = collection.Item(i) else {
                            continue;
                        };
                        let Ok(store) = dev.OpenPropertyStore(STGM_READ) else {
                            continue;
                        };
                        let Ok(prop) = store.GetValue(&PKEY_Device_FriendlyName) else {
                            continue;
                        };
                        let name = prop.to_string();
                        if !name.is_empty() {
                            list.push(Choice {
                                name: name.clone(),
                                value: name,
                                path: String::new(),
                                width: 0,
                                height: 0,
                                scale: 100,
                            });
                        }
                    }
                }
            }
        }
        list.sort_by(|a, b| a.name.cmp(&b.name));
        list.push(Choice {
            name: "The default output of this PC".to_string(),
            value: String::new(),
            path: String::new(),
            width: 0,
            height: 0,
            scale: 100,
        });
        list
    }

    pub fn spare_monitors() -> Vec<Choice> {
        let mut instances = Vec::<Vec<String>>::new();
        // SAFETY: enumerates present monitor device nodes via SetupAPI.
        if let Ok(raw) = unsafe {
            SetupDiGetClassDevsW(
                Some(&GUID_DEVCLASS_MONITOR),
                PCWSTR::null(),
                None,
                DIGCF_PRESENT,
            )
        } {
            if !raw.is_invalid() {
                let set = DevInfoSet(raw);
                let mut idx = 0u32;
                loop {
                    let mut node = SP_DEVINFO_DATA {
                        cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                        ..Default::default()
                    };
                    // SAFETY: `set.0` is valid and `node.cbSize` is initialized.
                    match unsafe { SetupDiEnumDeviceInfo(set.0, idx, &mut node) } {
                        Ok(()) => {}
                        Err(e) if e.code() == ERROR_NO_MORE_ITEMS.to_hresult() => break,
                        Err(_) => break,
                    }
                    idx = idx.saturating_add(1);
                    if let Some(id) = device_instance_id(set.0, &node) {
                        let parts: Vec<String> = id.split('\\').map(str::to_string).collect();
                        if parts.len() == 3 {
                            instances.push(parts);
                        }
                    }
                }
            }
        }

        let screens = enumerate_screens();
        let main_id = screens
            .iter()
            .find(|s| s.primary)
            .map_or("", |s| s.device_id.as_str());

        let mut choices = Vec::new();
        for parts in &instances {
            let duplicate = instances
                .iter()
                .filter(|other| other[1] == parts[1])
                .count()
                > 1;
            let full_id = parts.join("\\");
            let edid = read_edid(&full_id);
            let mut c = monitor_choice_from_instance(
                (&parts[0], &parts[1], &parts[2]),
                duplicate,
                edid.as_deref(),
            );

            if let Some(screen) = screens
                .iter()
                .find(|s| contains_ignore_ascii_case(&s.device_id, &c.path))
            {
                let w = (screen.rect.right - screen.rect.left).max(0) as u32;
                let h = (screen.rect.bottom - screen.rect.top).max(0) as u32;
                if w > 0 && h > 0 {
                    c.width = w;
                    c.height = h;
                }
                let mut dpi_x = 0u32;
                let mut dpi_y = 0u32;
                // SAFETY: `screen.hmonitor` is a valid monitor handle from `EnumDisplayMonitors`.
                if unsafe {
                    GetDpiForMonitor(screen.hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y)
                }
                .is_ok()
                {
                    c.scale = (dpi_x * 100 / 96) as i32;
                }
            }

            if !contains_ignore_ascii_case(main_id, &c.path) {
                choices.push(c);
            }
        }

        choices.sort_by(|a, b| a.name.cmp(&b.name));
        choices
    }

    pub fn monitor_rect_for(choice: &Choice) -> Option<RECT> {
        enumerate_screens()
            .into_iter()
            .find(|s| contains_ignore_ascii_case(&s.device_id, &choice.path))
            .map(|s| s.rect)
    }

    pub fn input_path(device: HANDLE) -> String {
        if device.0.is_null() {
            return String::new();
        }
        let mut size = 512u32;
        let mut buf = vec![0u16; size as usize];
        // SAFETY: `buf` is a writable UTF-16 buffer of `size` code units.
        let got = unsafe {
            GetRawInputDeviceInfoW(
                device,
                RIDI_DEVICENAME,
                Some(buf.as_mut_ptr().cast()),
                &mut size,
            )
        };
        if got != u32::MAX {
            return from_wide(&buf);
        }
        if size > 512 {
            buf.resize(size as usize, 0);
            // SAFETY: `buf` was resized to the required `size` code units.
            let got2 = unsafe {
                GetRawInputDeviceInfoW(
                    device,
                    RIDI_DEVICENAME,
                    Some(buf.as_mut_ptr().cast()),
                    &mut size,
                )
            };
            if got2 != u32::MAX {
                return from_wide(&buf);
            }
        }
        String::new()
    }

    pub fn product_name(path: &str) -> String {
        if path.is_empty() {
            return String::new();
        }
        let path_w = to_wide(path);
        // SAFETY: opens device path with zero desired access (metadata query only).
        let Ok(raw) = (unsafe {
            CreateFileW(
                PCWSTR(path_w.as_ptr()),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }) else {
            return String::new();
        };
        // SAFETY: `raw` is an owned file handle returned by `CreateFileW`.
        let Some(handle) = (unsafe { OwnedHandle::from_raw(raw) }) else {
            return String::new();
        };
        let mut buf = [0u16; 128];
        let byte_len = std::mem::size_of_val(&buf) as u32;
        // SAFETY: `handle` is open and `buf` is `byte_len` bytes long.
        let ok =
            unsafe { HidD_GetProductString(handle.as_raw(), buf.as_mut_ptr().cast(), byte_len) };
        if ok.into_bool() {
            from_wide(&buf).trim().to_string()
        } else {
            String::new()
        }
    }

    pub fn is_valid_usb_single_check_count(id: &str) -> usize {
        seat_usb::driver::count(id).unwrap_or(0)
    }
}

#[cfg(windows)]
pub use win_hw::{
    input_path, is_valid_usb_single_check_count, monitor_rect_for, product_name, sounds,
    spare_monitors,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_usb_vid_pid_case_insensitively() {
        assert_eq!(
            usb_id(r"\\?\HID#VID_046d&PID_c534&MI_01#7&1234abcd&0&0000#{4d1e55b2}"),
            Some("046D:C534".to_string())
        );
        assert_eq!(
            usb_id(r"\\?\USB#vid_1a2b&pid_00ff#12345"),
            Some("1A2B:00FF".to_string())
        );
        assert_eq!(usb_id(r"\\?\BTHLEDevice#{00001812-0000-1000}"), None);
        assert_eq!(usb_id(r"\\?\HID#VID_123&PID_0001#1"), None);
        assert_eq!(usb_id(""), None);
    }

    #[test]
    fn builds_monitor_choice_with_edid_and_duplicate_handling() {
        let mut edid = vec![0u8; 128];
        // Preferred timing at 54: 3840x2160 (0xF00 x 0x870)
        edid[54] = 0x10;
        edid[55] = 0x01;
        edid[56] = 0x00;
        edid[58] = 0xf0;
        edid[59] = 0x70;
        edid[61] = 0x80;
        // Monitor name at 90
        edid[93] = 0xfc;
        edid[95..108].copy_from_slice(b"Dell U2723QE\n");

        let single = monitor_choice_from_instance(
            ("DISPLAY", "DELA1B2", "4&abc&0&UID256"),
            false,
            Some(&edid),
        );
        assert_eq!(single.name, "Dell U2723QE (DELA1B2)");
        assert_eq!(single.value, "DELA1B2");
        assert_eq!(single.path, "DELA1B2#4&abc&0&UID256#");
        assert_eq!(
            (single.width, single.height, single.scale),
            (3840, 2160, 150)
        );

        let dup =
            monitor_choice_from_instance(("DISPLAY", "DELA1B2", "4&abc&0&UID257"), true, None);
        assert_eq!(dup.name, "DELA1B2");
        assert_eq!(dup.value, "DELA1B2#4&abc&0&UID257#");
        assert_eq!((dup.width, dup.height, dup.scale), (1920, 1080, 100));
    }
}
