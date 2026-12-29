use std::fs::{self, File};
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use zip::ZipArchive;

pub fn setup_log_path() -> PathBuf {
    std::env::temp_dir().join("second-seat-setup.log")
}

pub fn default_settings() -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("tune".to_string(), Value::String("gfx=1 ack=1".to_string()));
    map
}

pub fn parse_settings_str(raw: &str) -> Result<Map<String, Value>, String> {
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let val: Value = serde_json::from_str(trimmed).map_err(|e| e.to_string())?;
    match val {
        Value::Object(map) => Ok(map),
        _ => Err("settings JSON must be an object".to_string()),
    }
}

pub fn read_settings_file(path: &Path) -> Result<Map<String, Value>, String> {
    let raw = fs::read_to_string(path).map_err(|e| e.to_string())?;
    parse_settings_str(&raw)
}

pub fn format_seat_json(settings: &Map<String, Value>) -> String {
    let mut lines = Vec::new();
    for (k, v) in settings {
        if k == "password" {
            continue;
        }
        let k_json = serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_string());
        let v_json = serde_json::to_string(v).unwrap_or_else(|_| "null".to_string());
        lines.push(format!("  {k_json}: {v_json}"));
    }
    format!("{{\r\n{}\r\n}}\r\n", lines.join(",\r\n"))
}

pub fn deduplicate_devices(first: &str, second: &str) -> Vec<String> {
    if first == second {
        vec![first.to_string()]
    } else {
        vec![first.to_string(), second.to_string()]
    }
}

pub fn unpack_zip_bytes_with_delete<F>(
    bytes: &[u8],
    dest: &Path,
    mut delete_file: F,
) -> Result<(), String>
where
    F: FnMut(&Path) -> io::Result<()>,
{
    fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let entries = fs::read_dir(dest).map_err(|e| e.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_file() {
            delete_file(&path).map_err(|e| e.to_string())?;
        }
    }

    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let Some(file_name) = Path::new(entry.name()).file_name() else {
            continue;
        };
        if file_name.is_empty() {
            continue;
        }
        let out_path = dest.join(file_name);
        let mut out_file = File::create(&out_path).map_err(|e| e.to_string())?;
        io::copy(&mut entry, &mut out_file).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(windows)]
mod win_install {
    use std::fs;
    use std::io;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::thread;
    use std::time::Duration;

    use seat_core::state::Changed;
    use seat_win::acl::{
        allow_network_service_modify, allow_sid_modify, allow_users_modify,
        protect_dir_system_admins_users_rx, protect_secret_file,
    };
    use seat_win::handle::OwnedHandle;
    use seat_win::scm::stop_service_and_wait;
    use seat_win::{
        crash_dir, data_dir, dpapi, from_wide, log_dir, program_dir, registry, to_wide, to_wide_os,
    };
    use serde_json::{Map, Value};
    use windows::core::{w, PCWSTR, PWSTR};
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
    use windows::Win32::System::Com::CoCreateGuid;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_QUERY_VALUE,
    };
    use windows::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, StartServiceW, SC_HANDLE,
        SC_MANAGER_CONNECT, SERVICES_ACTIVE_DATABASE, SERVICE_QUERY_STATUS, SERVICE_START,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
        WaitForSingleObject, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    };

    use crate::account;

    use super::{
        default_settings, format_seat_json, read_settings_file, unpack_zip_bytes_with_delete,
    };

    const DUMPS_KEY: &str =
        r"SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\svchost.exe";
    const PROGRAMS_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\SecondSeat";
    const AUTOSTART_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    #[cfg(feature = "embed-dist")]
    const EMBEDDED_DIST: Option<&[u8]> =
        Some(include_bytes!(concat!(env!("OUT_DIR"), "/dist.zip")));
    #[cfg(not(feature = "embed-dist"))]
    const EMBEDDED_DIST: Option<&[u8]> = None;

    struct ScHandleGuard(SC_HANDLE);

    impl Drop for ScHandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is an owned SCM or service handle.
                unsafe {
                    let _ = CloseServiceHandle(self.0);
                }
            }
        }
    }

    fn windows_dir() -> PathBuf {
        std::env::var_os("WINDIR")
            .or_else(|| std::env::var_os("SystemRoot"))
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
    }

    fn bin_dir() -> PathBuf {
        program_dir()
    }

    fn kept_path() -> PathBuf {
        bin_dir().join("Setup.exe")
    }

    fn settings_path() -> PathBuf {
        data_dir().join("seat.json")
    }

    fn secret_path() -> PathBuf {
        data_dir().join("secret")
    }

    pub fn installed() -> bool {
        // SAFETY: opens local SCM with `SC_MANAGER_CONNECT`.
        let Ok(scm_raw) = (unsafe {
            OpenSCManagerW(PCWSTR::null(), SERVICES_ACTIVE_DATABASE, SC_MANAGER_CONNECT)
        }) else {
            return false;
        };
        let scm = ScHandleGuard(scm_raw);
        // SAFETY: checks whether `"Seat"` service exists.
        let Ok(svc_raw) = (unsafe { OpenServiceW(scm.0, w!("Seat"), SERVICE_QUERY_STATUS) }) else {
            return false;
        };
        let _svc = ScHandleGuard(svc_raw);
        true
    }

    pub fn current_settings() -> Map<String, Value> {
        let path = settings_path();
        if path.exists() {
            if let Ok(map) = read_settings_file(&path) {
                return map;
            }
        }
        default_settings()
    }

    pub fn knows_password() -> bool {
        secret_path().exists()
    }

    fn start_seat_service() -> Result<(), String> {
        // SAFETY: opens local SCM with `SC_MANAGER_CONNECT`.
        let scm_raw =
            unsafe { OpenSCManagerW(PCWSTR::null(), SERVICES_ACTIVE_DATABASE, SC_MANAGER_CONNECT) }
                .map_err(|e| format!("OpenSCManagerW: {e}"))?;
        let scm = ScHandleGuard(scm_raw);
        // SAFETY: opens `"Seat"` service to start it.
        let svc_raw = unsafe { OpenServiceW(scm.0, w!("Seat"), SERVICE_START) }
            .map_err(|e| format!("OpenServiceW(Seat): {e}"))?;
        let svc = ScHandleGuard(svc_raw);
        // SAFETY: starts `"Seat"` service.
        unsafe { StartServiceW(svc.0, None) }.map_err(|e| format!("StartServiceW(Seat): {e}"))
    }

    fn run_sc(raw_args: &str) -> Result<(), String> {
        let sc = windows_dir().join("System32").join("sc.exe");
        let out = Command::new(sc)
            .raw_arg(raw_args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("sc.exe {raw_args}: {e}"))?;
        if !out.status.success() {
            let verb = raw_args.split_whitespace().next().unwrap_or("sc");
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let detail = if stdout.is_empty() { stderr } else { stdout };
            return Err(format!("sc.exe {verb}: {detail}"));
        }
        Ok(())
    }

    fn patiently<F>(mut work: F) -> io::Result<()>
    where
        F: FnMut() -> io::Result<()>,
    {
        for attempt in 0..=20 {
            match work() {
                Ok(()) => return Ok(()),
                Err(err)
                    if attempt < 20
                        && matches!(
                            err.kind(),
                            io::ErrorKind::PermissionDenied | io::ErrorKind::Other
                        ) =>
                {
                    thread::sleep(Duration::from_millis(250));
                }
                Err(err)
                    if attempt < 20 && err.raw_os_error().is_some_and(|c| c == 32 || c == 5) =>
                {
                    // ERROR_SHARING_VIOLATION (32) or ERROR_ACCESS_DENIED (5)
                    thread::sleep(Duration::from_millis(250));
                }
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }

    fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
        haystack.len() >= prefix.len() && haystack[..prefix.len()].eq_ignore_ascii_case(prefix)
    }

    fn kill_processes_in_dir(names: &[&str], dir: &Path) {
        let dir_str = dir.to_string_lossy();
        // SAFETY: `GetCurrentProcessId` takes no pointers.
        let self_pid = unsafe { GetCurrentProcessId() };
        // SAFETY: snapshots running processes.
        let Ok(raw_snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
            return;
        };
        // SAFETY: `raw_snap` is an owned snapshot handle.
        let Some(snap) = (unsafe { OwnedHandle::from_raw(raw_snap) }) else {
            return;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        // SAFETY: `entry.dwSize` is initialized.
        if unsafe { Process32FirstW(snap.as_raw(), &mut entry) }.is_err() {
            return;
        }
        loop {
            let pid = entry.th32ProcessID;
            if pid != 0 && pid != self_pid {
                let exe = from_wide(&entry.szExeFile);
                if names.iter().any(|n| exe.eq_ignore_ascii_case(n)) {
                    let access =
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE;
                    // SAFETY: opens target process to verify its module path and terminate if it
                    // resides under `dir`.
                    if let Ok(raw_proc) = unsafe { OpenProcess(access, false, pid) } {
                        // SAFETY: `raw_proc` is an owned process handle.
                        if let Some(proc_handle) = unsafe { OwnedHandle::from_raw(raw_proc) } {
                            let mut path_buf = [0u16; 1024];
                            let mut len = path_buf.len() as u32;
                            // SAFETY: queries full executable image path.
                            if unsafe {
                                QueryFullProcessImageNameW(
                                    proc_handle.as_raw(),
                                    PROCESS_NAME_FORMAT(0),
                                    PWSTR(path_buf.as_mut_ptr()),
                                    &mut len,
                                )
                            }
                            .is_ok()
                            {
                                let image_path = from_wide(&path_buf[..len as usize]);
                                if starts_with_ignore_ascii_case(&image_path, &dir_str) {
                                    // SAFETY: terminates process running from
                                    // `C:\Program Files\Seat`.
                                    unsafe {
                                        let _ = TerminateProcess(proc_handle.as_raw(), 1);
                                        let _ = WaitForSingleObject(proc_handle.as_raw(), 10_000);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // SAFETY: continues process enumeration.
            if unsafe { Process32NextW(snap.as_raw(), &mut entry) }.is_err() {
                break;
            }
        }
    }

    fn quiet(bin: &Path, data: &Path) -> Result<(), String> {
        if Changed::read(&data.join("changed.json"))
            .map_err(|e| e.to_string())?
            .is_some()
        {
            return Err(
                "The second seat is open. Close it from the tray icon and try again.".to_string(),
            );
        }
        stop_service_and_wait("Seat", Duration::from_secs(30)).map_err(|e| e.to_string())?;
        kill_processes_in_dir(&["Seat.exe", "seatview.exe"], bin);
        Ok(())
    }

    fn unpack(bin: &Path) -> Result<(), String> {
        let Some(bytes) = EMBEDDED_DIST else {
            return Ok(());
        };
        unpack_zip_bytes_with_delete(bytes, bin, |path| patiently(|| fs::remove_file(path)))
    }

    fn save(
        settings: &Map<String, Value>,
        password: &str,
        owner_sid: &str,
        data: &Path,
    ) -> Result<(), String> {
        if !password.is_empty() {
            let secret = data.join("secret");
            let _ = fs::remove_file(&secret);
            let cipher = dpapi::protect_machine(password.as_bytes()).map_err(|e| e.to_string())?;
            fs::write(&secret, []).map_err(|e| e.to_string())?;
            protect_secret_file(&secret).map_err(|e| e.to_string())?;
            fs::write(&secret, cipher).map_err(|e| e.to_string())?;
        }
        let settings_file = data.join("seat.json");
        fs::write(&settings_file, format_seat_json(settings)).map_err(|e| e.to_string())?;
        allow_sid_modify(&settings_file, owner_sid).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn reg_key_exists(root: HKEY, subkey: &str) -> bool {
        let subkey_w = to_wide(subkey);
        let mut key = HKEY::default();
        // SAFETY: checks whether registry key exists.
        let err = unsafe {
            RegOpenKeyExW(
                root,
                PCWSTR(subkey_w.as_ptr()),
                0,
                KEY_QUERY_VALUE,
                &mut key,
            )
        };
        if err == ERROR_SUCCESS {
            // SAFETY: `key` was opened by `RegOpenKeyExW`.
            unsafe {
                let _ = RegCloseKey(key);
            }
            true
        } else {
            false
        }
    }

    fn dir_size_kb(dir: &Path) -> u32 {
        let total_bytes: u64 = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.metadata().ok())
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .sum();
        (total_bytes / 1024).min(u64::from(u32::MAX)) as u32
    }

    pub fn install(settings: Option<&Map<String, Value>>, password: &str) -> Result<(), String> {
        let owner = account::at_the_screen()?;
        if settings.is_none() && !settings_path().exists() {
            return Err("Nothing is installed yet, settings are needed.".to_string());
        }
        if let Some(cfg) = settings {
            if !password.is_empty() {
                let user = cfg.get("user").and_then(Value::as_str).unwrap_or("");
                account::ready(user, password, &owner)?;
            }
        }

        let bin = bin_dir();
        let data = data_dir();
        let log = log_dir();
        let crash = crash_dir();
        let kept = kept_path();

        quiet(&bin, &data)?;
        unpack(&bin)?;

        fs::create_dir_all(&log).map_err(|e| e.to_string())?;
        protect_dir_system_admins_users_rx(&data).map_err(|e| e.to_string())?;
        allow_users_modify(&log).map_err(|e| e.to_string())?;

        fs::create_dir_all(&crash).map_err(|e| e.to_string())?;
        allow_network_service_modify(&crash).map_err(|e| e.to_string())?;

        if let Some(cfg) = settings {
            save(cfg, password, &owner, &data)?;
        }

        if !reg_key_exists(HKEY_LOCAL_MACHINE, DUMPS_KEY) {
            registry::write_string(
                HKEY_LOCAL_MACHINE,
                DUMPS_KEY,
                "DumpFolder",
                &crash.to_string_lossy(),
            )
            .map_err(|e| e.to_string())?;
            registry::write_dword(HKEY_LOCAL_MACHINE, DUMPS_KEY, "DumpType", 2)
                .map_err(|e| e.to_string())?;
            registry::write_dword(HKEY_LOCAL_MACHINE, DUMPS_KEY, "DumpCount", 2)
                .map_err(|e| e.to_string())?;
        }

        let exe = bin.join("Seat.exe");
        let exe_str = exe.to_string_lossy();
        let verb = if installed() { "config" } else { "create" };
        let svc_args = format!(
            "{verb} Seat binPath= \"\\\"{exe_str}\\\" service {owner}\" \
             start= auto DisplayName= \"Second seat\""
        );
        run_sc(&svc_args)?;
        run_sc("failure Seat reset= 86400 actions= restart/2000/restart/5000/restart/30000")?;

        let run_key = format!("{owner}\\{AUTOSTART_SUBKEY}");
        registry::write_string(HKEY_USERS, &run_key, "Seat", &format!("\"{exe_str}\""))
            .map_err(|e| e.to_string())?;

        let kept_str = kept.to_string_lossy();
        let prog_entries = [
            ("DisplayName", "Second seat".to_string()),
            ("DisplayVersion", env!("CARGO_PKG_VERSION").to_string()),
            ("DisplayIcon", exe_str.to_string()),
            ("Publisher", "second-seat contributors".to_string()),
            (
                "URLInfoAbout",
                "https://github.com/cziberpv/second-seat".to_string(),
            ),
            ("ModifyPath", format!("\"{kept_str}\"")),
            ("UninstallString", format!("\"{kept_str}\" /remove")),
            (
                "QuietUninstallString",
                format!("\"{kept_str}\" /remove /quiet"),
            ),
        ];
        for (name, val) in prog_entries {
            registry::write_string(HKEY_LOCAL_MACHINE, PROGRAMS_KEY, name, &val)
                .map_err(|e| e.to_string())?;
        }
        registry::write_dword(HKEY_LOCAL_MACHINE, PROGRAMS_KEY, "NoRepair", 1)
            .map_err(|e| e.to_string())?;
        registry::write_dword(
            HKEY_LOCAL_MACHINE,
            PROGRAMS_KEY,
            "EstimatedSize",
            dir_size_kb(&bin),
        )
        .map_err(|e| e.to_string())?;

        start_seat_service()?;
        Command::new("explorer.exe")
            .raw_arg(format!("\"{exe_str}\""))
            .spawn()
            .map_err(|e| format!("explorer.exe: {e}"))?;
        Ok(())
    }

    fn step_out(kept: &Path) -> Result<(), String> {
        let Ok(me) = std::env::current_exe() else {
            return Ok(());
        };
        let me_str = me.to_string_lossy();
        let kept_str = kept.to_string_lossy();
        if !me_str.eq_ignore_ascii_case(&kept_str) {
            return Ok(());
        }
        // SAFETY: generates a unique filename for temporary relocation.
        let guid = unsafe { CoCreateGuid() }.map_err(|e| format!("CoCreateGuid: {e}"))?;
        let tmp_name = format!("seat-setup-{:08x}.tmp", guid.data1);
        let aside = windows_dir().join("Temp").join(tmp_name);
        fs::rename(&me, &aside).map_err(|e| e.to_string())?;
        let aside_w = to_wide_os(aside.as_os_str());
        // SAFETY: schedules `aside` for deletion on next reboot.
        let _ = unsafe {
            MoveFileExW(
                PCWSTR(aside_w.as_ptr()),
                PCWSTR::null(),
                MOVEFILE_DELAY_UNTIL_REBOOT,
            )
        };
        Ok(())
    }

    pub fn remove() -> Result<(), String> {
        let owner = account::at_the_screen()?;
        let bin = bin_dir();
        let data = data_dir();
        let crash = crash_dir();
        let kept = kept_path();

        quiet(&bin, &data)?;
        if installed() {
            run_sc("delete Seat")?;
        }

        let dump_folder = registry::read_string(HKEY_LOCAL_MACHINE, DUMPS_KEY, "DumpFolder")
            .ok()
            .flatten();
        if dump_folder.as_deref() == Some(&*crash.to_string_lossy()) {
            let _ = registry::delete_tree(HKEY_LOCAL_MACHINE, DUMPS_KEY);
        }

        let run_key = format!("{owner}\\{AUTOSTART_SUBKEY}");
        let _ = registry::delete_value(HKEY_USERS, &run_key, "Seat");
        let _ = registry::delete_tree(HKEY_LOCAL_MACHINE, PROGRAMS_KEY);
        step_out(&kept)?;

        for folder in [&bin, &data] {
            if folder.exists() {
                patiently(|| fs::remove_dir_all(folder)).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
pub use win_install::{current_settings, install, installed, knows_password, remove};

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let name = format!("seat-setup-test-{label}-{}-{n}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn formats_seat_json_and_strips_password() {
        let input = r#"{
            "user": "Player2",
            "password": "secret-password",
            "monitor": "ABC1234",
            "size": "2560x1440",
            "scale": 100,
            "sound": "",
            "devices": ["1234:0001", "1234:0002"],
            "tune": "gfx=1 ack=1"
        }"#;
        let map = parse_settings_str(input).unwrap();
        let out = format_seat_json(&map);
        assert!(!out.contains("password"));
        assert!(!out.contains("secret-password"));
        assert!(out.contains("\r\n"));
        assert!(out.contains("  \"user\": \"Player2\""));
        assert!(out.contains("  \"devices\": [\"1234:0001\",\"1234:0002\"]"));
    }

    #[test]
    fn deduplicates_devices_preserving_order() {
        assert_eq!(
            deduplicate_devices("1234:0001", "1234:0001"),
            vec!["1234:0001"]
        );
        assert_eq!(
            deduplicate_devices("1234:0001", "1234:0002"),
            vec!["1234:0001", "1234:0002"]
        );
    }

    #[test]
    fn unpacks_zip_and_replaces_existing_files() {
        let dir = TempDir::new("unpack");
        fs::write(dir.0.join("stale.dll"), b"old").unwrap();

        let mut buf = Cursor::new(Vec::new());
        {
            let mut zw = ZipWriter::new(&mut buf);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            zw.start_file("Seat.exe", opts).unwrap();
            zw.write_all(b"seat-bin").unwrap();
            zw.start_file("freerdp3.dll", opts).unwrap();
            zw.write_all(b"freerdp-dll").unwrap();
            zw.finish().unwrap();
        }

        unpack_zip_bytes_with_delete(&buf.into_inner(), &dir.0, |p| fs::remove_file(p)).unwrap();
        assert!(!dir.0.join("stale.dll").exists());
        assert_eq!(fs::read(dir.0.join("Seat.exe")).unwrap(), b"seat-bin");
        assert_eq!(
            fs::read(dir.0.join("freerdp3.dll")).unwrap(),
            b"freerdp-dll"
        );
    }
}
