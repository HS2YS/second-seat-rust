use seat_core::state::{Setting, BOOT_ID_KEY_PATH, BOOT_ID_VALUE_NAME, WANTED_KEYS};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD,
    REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};

use crate::{from_wide, to_wide, WinError};

struct RegKeyGuard(HKEY);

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

pub fn read_dword(hkey_root: HKEY, subkey: &str, name: &str) -> Result<Option<u32>, WinError> {
    let subkey_w = to_wide(subkey);
    let name_w = to_wide(name);
    let mut key = HKEY::default();

    // SAFETY: `subkey_w` is NUL-terminated; `key` receives the opened handle.
    let err = unsafe {
        RegOpenKeyExW(
            hkey_root,
            PCWSTR(subkey_w.as_ptr()),
            None,
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if err == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if err != ERROR_SUCCESS {
        return Err(WinError::from_code(
            format!("RegOpenKeyExW({subkey})"),
            err.0,
        ));
    }
    let _guard = RegKeyGuard(key);

    let mut val_type = REG_VALUE_TYPE::default();
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: `name_w` is NUL-terminated; `value` has `size` bytes of storage.
    let err = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name_w.as_ptr()),
            None,
            Some(&mut val_type),
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    if err == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if err != ERROR_SUCCESS {
        return Err(WinError::from_code(
            format!("RegQueryValueExW({subkey}\\{name})"),
            err.0,
        ));
    }
    if val_type != REG_DWORD {
        return Err(WinError::msg(format!(
            "Registry value {subkey}\\{name} is not REG_DWORD"
        )));
    }
    Ok(Some(value))
}

pub fn write_dword(hkey_root: HKEY, subkey: &str, name: &str, value: u32) -> Result<(), WinError> {
    let subkey_w = to_wide(subkey);
    let name_w = to_wide(name);
    let mut key = HKEY::default();

    // SAFETY: `subkey_w` is NUL-terminated; `key` receives the created/opened handle.
    let err = unsafe {
        RegCreateKeyExW(
            hkey_root,
            PCWSTR(subkey_w.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
    };
    if err != ERROR_SUCCESS {
        return Err(WinError::from_code(
            format!("RegCreateKeyExW({subkey})"),
            err.0,
        ));
    }
    let _guard = RegKeyGuard(key);

    let bytes = value.to_le_bytes();
    // SAFETY: `name_w` is NUL-terminated and `bytes` is a 4-byte `REG_DWORD`.
    let err = unsafe { RegSetValueExW(key, PCWSTR(name_w.as_ptr()), 0, REG_DWORD, Some(&bytes)) };
    if err != ERROR_SUCCESS {
        return Err(WinError::from_code(
            format!("RegSetValueExW({subkey}\\{name})"),
            err.0,
        ));
    }
    Ok(())
}

pub fn delete_value(hkey_root: HKEY, subkey: &str, name: &str) -> Result<(), WinError> {
    let subkey_w = to_wide(subkey);
    let name_w = to_wide(name);
    let mut key = HKEY::default();

    // SAFETY: `subkey_w` is NUL-terminated; `key` receives the opened handle.
    let err = unsafe {
        RegOpenKeyExW(
            hkey_root,
            PCWSTR(subkey_w.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut key,
        )
    };
    if err == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if err != ERROR_SUCCESS {
        return Err(WinError::from_code(
            format!("RegOpenKeyExW({subkey})"),
            err.0,
        ));
    }
    let _guard = RegKeyGuard(key);

    // SAFETY: `name_w` is NUL-terminated.
    let err = unsafe { RegDeleteValueW(key, PCWSTR(name_w.as_ptr())) };
    if err != ERROR_SUCCESS && err != ERROR_FILE_NOT_FOUND {
        return Err(WinError::from_code(
            format!("RegDeleteValueW({subkey}\\{name})"),
            err.0,
        ));
    }
    Ok(())
}

pub fn read_string(hkey_root: HKEY, subkey: &str, name: &str) -> Result<Option<String>, WinError> {
    let subkey_w = to_wide(subkey);
    let name_w = to_wide(name);
    let mut key = HKEY::default();

    // SAFETY: `subkey_w` is NUL-terminated; `key` receives the opened handle.
    let err = unsafe {
        RegOpenKeyExW(
            hkey_root,
            PCWSTR(subkey_w.as_ptr()),
            None,
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if err == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if err != ERROR_SUCCESS {
        return Err(WinError::from_code(
            format!("RegOpenKeyExW({subkey})"),
            err.0,
        ));
    }
    let _guard = RegKeyGuard(key);

    let mut val_type = REG_VALUE_TYPE::default();
    let mut size = 0u32;
    // SAFETY: `name_w` is NUL-terminated; passing `None` for buffer queries required size.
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
    if err == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if err != ERROR_SUCCESS {
        return Err(WinError::from_code(
            format!("RegQueryValueExW({subkey}\\{name})"),
            err.0,
        ));
    }
    if val_type != REG_SZ {
        return Err(WinError::msg(format!(
            "Registry value {subkey}\\{name} is not REG_SZ"
        )));
    }
    if size == 0 {
        return Ok(Some(String::new()));
    }

    let u16_len = (size as usize).div_ceil(2) + 1;
    let mut buf = vec![0u16; u16_len];
    let mut actual_size = (buf.len() * 2) as u32;
    // SAFETY: `buf` is at least `size` bytes long and aligned for UTF-16.
    let err = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name_w.as_ptr()),
            None,
            Some(&mut val_type),
            Some(buf.as_mut_ptr().cast()),
            Some(&mut actual_size),
        )
    };
    if err == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if err != ERROR_SUCCESS {
        return Err(WinError::from_code(
            format!("RegQueryValueExW({subkey}\\{name})"),
            err.0,
        ));
    }
    let words = (actual_size as usize / 2).min(buf.len());
    Ok(Some(from_wide(&buf[..words])))
}

pub fn write_string(
    hkey_root: HKEY,
    subkey: &str,
    name: &str,
    value: &str,
) -> Result<(), WinError> {
    let subkey_w = to_wide(subkey);
    let name_w = to_wide(name);
    let mut key = HKEY::default();

    // SAFETY: `subkey_w` is NUL-terminated; `key` receives the created/opened handle.
    let err = unsafe {
        RegCreateKeyExW(
            hkey_root,
            PCWSTR(subkey_w.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
    };
    if err != ERROR_SUCCESS {
        return Err(WinError::from_code(
            format!("RegCreateKeyExW({subkey})"),
            err.0,
        ));
    }
    let _guard = RegKeyGuard(key);

    let wide = to_wide(value);
    let bytes: Vec<u8> = wide.iter().flat_map(|w| w.to_le_bytes()).collect();
    // SAFETY: `name_w` is NUL-terminated and `bytes` is a NUL-terminated UTF-16 string.
    let err = unsafe { RegSetValueExW(key, PCWSTR(name_w.as_ptr()), 0, REG_SZ, Some(&bytes)) };
    if err != ERROR_SUCCESS {
        return Err(WinError::from_code(
            format!("RegSetValueExW({subkey}\\{name})"),
            err.0,
        ));
    }
    Ok(())
}

pub fn delete_tree(hkey_root: HKEY, subkey: &str) -> Result<(), WinError> {
    let subkey_w = to_wide(subkey);
    // SAFETY: `subkey_w` is NUL-terminated.
    let err = unsafe { RegDeleteTreeW(hkey_root, PCWSTR(subkey_w.as_ptr())) };
    if err != ERROR_SUCCESS && err != ERROR_FILE_NOT_FOUND {
        return Err(WinError::from_code(
            format!("RegDeleteTreeW({subkey})"),
            err.0,
        ));
    }
    Ok(())
}

pub fn boot_id() -> i32 {
    read_dword(HKEY_LOCAL_MACHINE, BOOT_ID_KEY_PATH, BOOT_ID_VALUE_NAME)
        .ok()
        .flatten()
        .unwrap_or(0) as i32
}

/// Captures the current values of `WANTED_KEYS` before persisting `changed.json`.
pub fn snapshot_wanted() -> Result<Vec<Setting>, WinError> {
    let mut settings = Vec::with_capacity(WANTED_KEYS.len());
    for wanted in WANTED_KEYS {
        let value = read_dword(HKEY_LOCAL_MACHINE, wanted.path, wanted.name)?.map(|v| v as i32);
        settings.push(Setting {
            path: wanted.path.to_string(),
            name: wanted.name.to_string(),
            value,
        });
    }
    Ok(settings)
}

/// Writes the target values of `WANTED_KEYS` (must be called after persisting `changed.json`).
pub fn apply_wanted() -> Result<(), WinError> {
    for wanted in WANTED_KEYS {
        write_dword(
            HKEY_LOCAL_MACHINE,
            wanted.path,
            wanted.name,
            wanted.value as u32,
        )?;
    }
    Ok(())
}

/// Restores registry values captured in `changed.json`.
pub fn restore_settings(settings: &[Setting]) -> Result<(), WinError> {
    for s in settings {
        match s.value {
            Some(v) => write_dword(HKEY_LOCAL_MACHINE, &s.path, &s.name, v as u32)?,
            None => delete_value(HKEY_LOCAL_MACHINE, &s.path, &s.name)?,
        }
    }
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn boot_id_reads_cleanly() {
        let _id = boot_id();
    }
}
