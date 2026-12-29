use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use seat_win::handle::OwnedHandle;
use seat_win::{from_wide, from_wide_ptr, registry, to_wide};
use windows::core::{GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DiInstallDevice, SetupDiBuildDriverInfoList, SetupDiCreateDevRegKeyW,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInterfaces,
    SetupDiEnumDriverInfoW, SetupDiGetClassDevsW, SetupDiGetDeviceInstallParamsW,
    SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceInterfaceDetailW, SetupDiGetDriverInfoDetailW,
    SetupDiOpenDevRegKey, SetupDiSetDeviceInstallParamsW, SetupDiSetDeviceRegistryPropertyW,
    DICS_FLAG_GLOBAL, DIGCF_ALLCLASSES, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
    DIINSTALLDEVICE_FLAGS, DIREG_DEV, DI_ENUMSINGLEINF, DI_FLAGSEX_ALLOWEXCLUDEDDRVS, HDEVINFO,
    SPDIT_COMPATDRIVER, SPDRP_CLASSGUID, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA, SP_DEVINSTALL_PARAMS_W,
    SP_DRVINFO_DATA_V2_W, SP_DRVINFO_DETAIL_DATA_W,
};
use windows::Win32::Foundation::{
    BOOL, ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, FALSE, GENERIC_READ,
    GENERIC_WRITE, HWND,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, REG_MULTI_SZ,
};

use crate::UsbError;

pub const DOOR_GUID: GUID = GUID::from_values(
    0x5ea7_0001,
    0x2212,
    0x4a1e,
    [0x9c, 0x35, 0x0d, 0x15, 0xea, 0x5e, 0x5e, 0xa7],
);

pub const USB_CLASS_GUID: GUID = GUID::from_values(
    0x88ba_e032,
    0x5a81,
    0x49f0,
    [0xbc, 0x3d, 0xa4, 0xff, 0x13, 0x82, 0x16, 0xd6],
);

const KEY_READ_WRITE: u32 = 0x0002_001f;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct DevInfoSet(HDEVINFO);

impl DevInfoSet {
    fn open(
        class_guid: Option<&GUID>,
        enumerator: Option<&str>,
        flags: windows::Win32::Devices::DeviceAndDriverInstallation::SETUP_DI_GET_CLASS_DEVS_FLAGS,
    ) -> Result<Self, UsbError> {
        let enum_w = enumerator.map(to_wide);
        let enum_ptr = enum_w
            .as_ref()
            .map_or(PCWSTR::null(), |w| PCWSTR(w.as_ptr()));
        // SAFETY: `class_guid` and `enum_ptr` remain valid for the duration of the call;
        // the returned `HDEVINFO` is freed in `Drop`.
        let raw = unsafe {
            SetupDiGetClassDevsW(class_guid.map(|g| g as *const GUID), enum_ptr, None, flags)
        }
        .map_err(|e| UsbError::api("SetupDiGetClassDevsW", e))?;
        if raw.is_invalid() {
            return Err(UsbError::last("SetupDiGetClassDevsW"));
        }
        Ok(Self(raw))
    }

    fn as_raw(&self) -> HDEVINFO {
        self.0
    }
}

impl Drop for DevInfoSet {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an owned `HDEVINFO` returned by `SetupDiGetClassDevsW`.
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
}

struct RegKeyGuard(HKEY);

impl RegKeyGuard {
    fn as_raw(&self) -> HKEY {
        self.0
    }
}

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an open registry key handle owned by this guard.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn format_braced_guid(g: &GUID) -> String {
    format!(
        "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

pub(crate) fn prefix(vid_pid: &str) -> Result<String, UsbError> {
    let mut parts = vid_pid.split(':');
    let Some(vid) = parts.next() else {
        return Err(UsbError::msg(format!("invalid device id '{vid_pid}'")));
    };
    let Some(pid) = parts.next() else {
        return Err(UsbError::msg(format!("invalid device id '{vid_pid}'")));
    };
    if vid.is_empty() || pid.is_empty() || parts.next().is_some() {
        return Err(UsbError::msg(format!("invalid device id '{vid_pid}'")));
    }
    Ok(format!(
        "VID_{}&PID_{}",
        vid.to_ascii_uppercase(),
        pid.to_ascii_uppercase()
    ))
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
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

fn device_instance_id(set: HDEVINFO, node: &SP_DEVINFO_DATA) -> Option<String> {
    let mut buf = vec![0u16; 512];
    let mut needed = 0u32;
    // SAFETY: `set` and `node` are valid; `buf` is a mutable UTF-16 slice.
    let res = unsafe { SetupDiGetDeviceInstanceIdW(set, node, Some(&mut buf), Some(&mut needed)) };
    match res {
        Ok(()) => Some(from_wide(&buf)),
        Err(e) if e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() && needed > 0 => {
            buf.resize(needed as usize, 0);
            // SAFETY: `buf` was resized to `needed` UTF-16 code units.
            unsafe { SetupDiGetDeviceInstanceIdW(set, node, Some(&mut buf), Some(&mut needed)) }
                .ok()?;
            Some(from_wide(&buf))
        }
        Err(_) => None,
    }
}

fn find_in_set(set: HDEVINFO, vid_pid: &str) -> Result<Vec<(SP_DEVINFO_DATA, String)>, UsbError> {
    let needle = format!("USB\\{}\\", prefix(vid_pid)?);
    let mut found = Vec::new();
    let mut index = 0u32;

    loop {
        let mut node = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: `set` is valid and `node.cbSize` is initialized.
        match unsafe { SetupDiEnumDeviceInfo(set, index, &mut node) } {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_NO_MORE_ITEMS.to_hresult() => break,
            Err(_) => break,
        }
        if let Some(full) = device_instance_id(set, &node) {
            if full.len() >= needle.len() && full[..needle.len()].eq_ignore_ascii_case(&needle) {
                found.push((node, full));
            }
        }
        index = index.saturating_add(1);
    }

    Ok(found)
}

/// Returns present USB device instance IDs matching `vid_pid` (`"VID:PID"`).
pub fn find(vid_pid: &str) -> Result<Vec<String>, UsbError> {
    let set = DevInfoSet::open(None, Some("USB"), DIGCF_PRESENT | DIGCF_ALLCLASSES)?;
    let list = find_in_set(set.as_raw(), vid_pid)?;
    Ok(list.into_iter().map(|(_, id)| id).collect())
}

/// Returns the number of present USB devices matching `vid_pid`.
pub fn count(vid_pid: &str) -> Result<usize, UsbError> {
    Ok(find(vid_pid)?.len())
}

pub fn service_name(instance: &str) -> String {
    let key_path = format!(r"SYSTEM\CurrentControlSet\Enum\{instance}");
    registry::read_string(HKEY_LOCAL_MACHINE, &key_path, "Service")
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn set_class(set: HDEVINFO, node: &mut SP_DEVINFO_DATA, cls: &GUID) -> Result<(), UsbError> {
    let g = format_braced_guid(cls);
    let wide = to_wide(&g);
    let bytes: Vec<u8> = wide.iter().flat_map(|w| w.to_le_bytes()).collect();
    // SAFETY: `set`, `node`, and NUL-terminated UTF-16 `bytes` are valid for the call.
    unsafe { SetupDiSetDeviceRegistryPropertyW(set, node, SPDRP_CLASSGUID, Some(&bytes)) }
        .map_err(|e| UsbError::api("device class", e))
}

fn windows_dir() -> PathBuf {
    std::env::var_os("WINDIR")
        .or_else(|| std::env::var_os("SystemRoot"))
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
}

fn driver_section_name(
    set: HDEVINFO,
    node: &SP_DEVINFO_DATA,
    driver: &SP_DRVINFO_DATA_V2_W,
) -> String {
    // 8192 bytes, 8-byte aligned for `SP_DRVINFO_DETAIL_DATA_W`.
    let mut buf = vec![0u64; 1024];
    let ptr = buf.as_mut_ptr().cast::<SP_DRVINFO_DETAIL_DATA_W>();
    let base_size = std::mem::size_of::<SP_DRVINFO_DETAIL_DATA_W>() as u32;
    let total_size = (buf.len() * std::mem::size_of::<u64>()) as u32;
    // SAFETY: `buf` is 8-byte aligned and larger than `SP_DRVINFO_DETAIL_DATA_W`.
    unsafe {
        (*ptr).cbSize = base_size;
        let _ = SetupDiGetDriverInfoDetailW(
            set,
            Some(&raw const *node),
            driver,
            Some(ptr),
            total_size,
            None,
        );
        from_wide(&(*ptr).SectionName)
    }
}

fn choose_winusb_driver(
    set: HDEVINFO,
    node: &mut SP_DEVINFO_DATA,
) -> Result<SP_DRVINFO_DATA_V2_W, UsbError> {
    let mut params = SP_DEVINSTALL_PARAMS_W {
        cbSize: std::mem::size_of::<SP_DEVINSTALL_PARAMS_W>() as u32,
        ..Default::default()
    };
    // SAFETY: `set` and `node` are valid; `params.cbSize` is initialized.
    unsafe { SetupDiGetDeviceInstallParamsW(set, Some(&raw const *node), &mut params) }
        .map_err(|e| UsbError::api("install params", e))?;

    params.Flags |= DI_ENUMSINGLEINF;
    params.FlagsEx |= DI_FLAGSEX_ALLOWEXCLUDEDDRVS;
    let inf_path = windows_dir().join("INF").join("winusb.inf");
    let inf_w = to_wide(&inf_path.to_string_lossy());
    params.DriverPath.fill(0);
    let copy_len = inf_w.len().min(params.DriverPath.len());
    params.DriverPath[..copy_len].copy_from_slice(&inf_w[..copy_len]);
    if copy_len == params.DriverPath.len() {
        params.DriverPath[params.DriverPath.len() - 1] = 0;
    }

    // SAFETY: `params` has valid `cbSize` and NUL-terminated `DriverPath`.
    unsafe { SetupDiSetDeviceInstallParamsW(set, Some(&raw const *node), &params) }
        .map_err(|e| UsbError::api("single inf", e))?;
    // SAFETY: `set` and `node` are valid.
    unsafe { SetupDiBuildDriverInfoList(set, Some(&raw mut *node), SPDIT_COMPATDRIVER) }
        .map_err(|e| UsbError::api("driver list", e))?;

    let mut index = 0u32;
    loop {
        let mut driver = SP_DRVINFO_DATA_V2_W {
            cbSize: std::mem::size_of::<SP_DRVINFO_DATA_V2_W>() as u32,
            ..Default::default()
        };
        // SAFETY: `driver.cbSize` is initialized.
        let enum_res = unsafe {
            SetupDiEnumDriverInfoW(
                set,
                Some(&raw const *node),
                SPDIT_COMPATDRIVER,
                index,
                &mut driver,
            )
        };
        match enum_res {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_NO_MORE_ITEMS.to_hresult() => break,
            Err(_) => break,
        }
        if driver_section_name(set, node, &driver).eq_ignore_ascii_case("WINUSB") {
            return Ok(driver);
        }
        index = index.saturating_add(1);
    }

    Err(UsbError::msg("WinUSB is not in winusb.inf"))
}

fn run_pnputil(args: &[&str]) -> Result<(), UsbError> {
    use std::os::windows::process::CommandExt;

    let pnputil = windows_dir().join("System32").join("pnputil.exe");
    let mut child = Command::new(&pnputil)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| UsbError::msg(format!("pnputil {}: {e}", args.join(" "))))?;

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(_status) = child.try_wait()? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(UsbError::msg(format!("pnputil {}", args.join(" "))));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn wait_until<F>(seconds: u64, mut ready: F) -> Result<bool, UsbError>
where
    F: FnMut() -> Result<bool, UsbError>,
{
    for _ in 0..(seconds * 10) {
        if ready()? {
            return Ok(true);
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(false)
}

fn set_device_interface_guids(set: HDEVINFO, node: &SP_DEVINFO_DATA) -> Result<(), UsbError> {
    let scope = DICS_FLAG_GLOBAL.0;
    // SAFETY: opens the device hardware registry key (`DIREG_DEV`).
    let key_raw = match unsafe {
        SetupDiOpenDevRegKey(set, node, scope, 0, DIREG_DEV, KEY_READ_WRITE)
    } {
        Ok(k) if !k.is_invalid() => k,
        _ => {
            // SAFETY: falls back to creating the device hardware registry key.
            unsafe {
                SetupDiCreateDevRegKeyW(
                    set,
                    node,
                    scope,
                    0,
                    DIREG_DEV,
                    std::ptr::null(),
                    PCWSTR::null(),
                )
            }
            .map_err(|e| UsbError::api("SetupDiCreateDevRegKeyW", e))?
        }
    };
    let key = RegKeyGuard(key_raw);

    let name_w = to_wide("DeviceInterfaceGUIDs");
    let guid_str = format_braced_guid(&DOOR_GUID);
    let mut multi: Vec<u16> = guid_str.encode_utf16().collect();
    multi.push(0);
    multi.push(0);
    let bytes: Vec<u8> = multi.iter().flat_map(|w| w.to_le_bytes()).collect();

    // SAFETY: `key` is valid, `name_w` is NUL-terminated, and `bytes` is a `REG_MULTI_SZ` buffer.
    let err = unsafe {
        RegSetValueExW(
            key.as_raw(),
            PCWSTR(name_w.as_ptr()),
            0,
            REG_MULTI_SZ,
            Some(&bytes),
        )
    };
    if err != ERROR_SUCCESS {
        return Err(UsbError::from_code(
            "RegSetValueExW(DeviceInterfaceGUIDs)",
            err.0,
        ));
    }
    Ok(())
}

fn install_winusb(set: HDEVINFO, node: &mut SP_DEVINFO_DATA) -> Result<(), UsbError> {
    let driver = choose_winusb_driver(set, node)?;
    let mut reboot: BOOL = FALSE;
    // SAFETY: `set`, `node`, and `driver` are valid; `reboot` is a valid out-pointer.
    unsafe {
        DiInstallDevice(
            HWND::default(),
            set,
            node,
            Some(&raw const driver),
            DIINSTALLDEVICE_FLAGS(0),
            Some(&mut reboot),
        )
    }
    .map_err(|e| UsbError::api("DiInstallDevice", e))?;
    if reboot.as_bool() {
        return Err(UsbError::msg("Windows wants a reboot"));
    }
    Ok(())
}

fn find_single_instance(vid_pid: &str) -> Result<String, UsbError> {
    let set = DevInfoSet::open(None, Some("USB"), DIGCF_PRESENT | DIGCF_ALLCLASSES)?;
    let mut found = find_in_set(set.as_raw(), vid_pid)?;
    if found.len() != 1 {
        return Err(UsbError::msg(format!(
            "found {} devices, need exactly one",
            found.len()
        )));
    }
    Ok(found.remove(0).1)
}

/// Switches the USB device identified by `vid_pid` to the WinUSB driver with `DOOR_GUID`.
pub fn take(vid_pid: &str) -> Result<(), UsbError> {
    let instance = {
        let set = DevInfoSet::open(None, Some("USB"), DIGCF_PRESENT | DIGCF_ALLCLASSES)?;
        let mut found = find_in_set(set.as_raw(), vid_pid)?;
        if found.len() != 1 {
            return Err(UsbError::msg(format!(
                "found {} devices, need exactly one",
                found.len()
            )));
        }
        let (mut node, name) = found.remove(0);
        let was = node.ClassGuid;
        set_class(set.as_raw(), &mut node, &USB_CLASS_GUID)?;

        if let Err(err) = install_winusb(set.as_raw(), &mut node) {
            let _ = set_class(set.as_raw(), &mut node, &was);
            return Err(err);
        }

        set_device_interface_guids(set.as_raw(), &node)?;
        name
    };

    run_pnputil(&["/restart-device", &instance])?;

    if !wait_until(8, || Ok(device_interface_path(vid_pid)?.is_some()))? {
        return Err(UsbError::msg(format!(
            "device did not open its door, service {}",
            service_name(&instance)
        )));
    }
    Ok(())
}

/// Returns the USB device identified by `vid_pid` back to its stock Windows driver.
pub fn give(vid_pid: &str) -> Result<(), UsbError> {
    let mut instance = None;
    let mut last_err = None;
    let _ = wait_until(5, || match find_single_instance(vid_pid) {
        Ok(name) => {
            instance = Some(name);
            Ok(true)
        }
        Err(e) => {
            last_err = Some(e);
            Ok(false)
        }
    })?;

    let Some(instance) = instance else {
        return Err(last_err.unwrap_or_else(|| UsbError::msg("device not found")));
    };

    if !service_name(&instance).eq_ignore_ascii_case("WINUSB") {
        return Ok(());
    }

    run_pnputil(&["/remove-device", &instance])?;
    run_pnputil(&["/scan-devices"])?;

    if !wait_until(10, || {
        let s = service_name(&instance);
        Ok(!s.is_empty() && !s.eq_ignore_ascii_case("WINUSB"))
    })? {
        return Err(UsbError::msg(format!(
            "Windows did not take the device back, service '{}'",
            service_name(&instance)
        )));
    }
    Ok(())
}

/// Resolves the WinUSB device interface path (`DOOR_GUID`) for `vid_pid`.
pub fn device_interface_path(vid_pid: &str) -> Result<Option<String>, UsbError> {
    let needle = prefix(vid_pid)?;
    let set = DevInfoSet::open(
        Some(&DOOR_GUID),
        None,
        DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
    )?;

    // 2048 bytes, 8-byte aligned for `SP_DEVICE_INTERFACE_DETAIL_DATA_W`.
    let mut detail_buf = vec![0u64; 256];
    let detail_ptr = detail_buf
        .as_mut_ptr()
        .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
    let base_size = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
    let total_size = (detail_buf.len() * std::mem::size_of::<u64>()) as u32;

    let mut index = 0u32;
    loop {
        let mut opening = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: `set` is valid and `opening.cbSize` is initialized.
        match unsafe {
            SetupDiEnumDeviceInterfaces(set.as_raw(), None, &DOOR_GUID, index, &mut opening)
        } {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_NO_MORE_ITEMS.to_hresult() => break,
            Err(_) => break,
        }
        index = index.saturating_add(1);

        // SAFETY: `detail_buf` is 8-byte aligned and 2048 bytes long.
        unsafe {
            (*detail_ptr).cbSize = base_size;
            if SetupDiGetDeviceInterfaceDetailW(
                set.as_raw(),
                &opening,
                Some(detail_ptr),
                total_size,
                None,
                None,
            )
            .is_err()
            {
                continue;
            }
            let path_ptr = (&raw const (*detail_ptr).DevicePath).cast::<u16>();
            let path = from_wide_ptr(PCWSTR(path_ptr));
            if contains_ignore_ascii_case(&path, &needle) {
                return Ok(Some(path));
            }
        }
    }

    Ok(None)
}

/// Opens an overlapped handle to the WinUSB device interface for `vid_pid`.
pub fn open_device(vid_pid: &str) -> Result<OwnedHandle, UsbError> {
    let path =
        device_interface_path(vid_pid)?.ok_or_else(|| UsbError::msg("device is not here"))?;
    let path_w = to_wide(&path);
    // SAFETY: `path_w` is NUL-terminated.
    let raw = unsafe {
        CreateFileW(
            PCWSTR(path_w.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            None,
        )
    }
    .map_err(|e| UsbError::api("open", e))?;
    // SAFETY: `raw` is an owned file handle returned by `CreateFileW`.
    unsafe { OwnedHandle::from_raw(raw) }.ok_or_else(|| UsbError::last("open"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_formats_uppercase() {
        assert_eq!(prefix("1a2b:00ff").unwrap(), "VID_1A2B&PID_00FF");
        assert!(prefix("1a2b").is_err());
        assert!(prefix("1a2b:00ff:extra").is_err());
        assert!(prefix(":00ff").is_err());
    }

    #[test]
    fn guids_format_braced_lowercase() {
        assert_eq!(
            format_braced_guid(&DOOR_GUID),
            "{5ea70001-2212-4a1e-9c35-0d15ea5e5ea7}"
        );
        assert_eq!(
            format_braced_guid(&USB_CLASS_GUID),
            "{88bae032-5a81-49f0-bc3d-a4ff138216d6}"
        );
    }
}
