use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;

pub const FRAMES_KEY_PATH: &str = r"SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations";
pub const FRAMES_VALUE_NAME: &str = "DWMFRAMEINTERVAL";
pub const FRAMES_WANTED_VALUE: i32 = 15;

pub const PROMPTS_KEY_PATH: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
pub const PROMPTS_VALUE_NAME: &str = "PromptOnSecureDesktop";
pub const PROMPTS_WANTED_VALUE: i32 = 0;

pub const BOOT_ID_KEY_PATH: &str =
    r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters";
pub const BOOT_ID_VALUE_NAME: &str = "BootId";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WantedSetting {
    pub path: &'static str,
    pub name: &'static str,
    pub value: i32,
}

pub const WANTED_KEYS: [WantedSetting; 2] = [
    WantedSetting {
        path: FRAMES_KEY_PATH,
        name: FRAMES_VALUE_NAME,
        value: FRAMES_WANTED_VALUE,
    },
    WantedSetting {
        path: PROMPTS_KEY_PATH,
        name: PROMPTS_VALUE_NAME,
        value: PROMPTS_WANTED_VALUE,
    },
];

#[derive(Debug, Error)]
pub enum StateError {
    #[error("state I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("state JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setting {
    pub path: String,
    pub name: String,
    pub value: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changed {
    #[serde(default, deserialize_with = "de_null_vec")]
    pub devices: Vec<String>,
    #[serde(default, deserialize_with = "de_null_vec")]
    pub settings: Vec<Setting>,
    #[serde(default)]
    pub children: bool,
    #[serde(default)]
    pub boot: i32,
    #[serde(default)]
    pub session: u32,
    #[serde(default)]
    pub owner: u32,
}

impl Changed {
    pub fn read(path: &Path) -> Result<Option<Self>, StateError> {
        let content = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(StateError::Io(e)),
        };
        let raw = content.strip_prefix('\u{feff}').unwrap_or(&content);
        Ok(Some(serde_json::from_str(raw)?))
    }

    /// Atomically writes `self` to `path` via `<path>.new`, `sync_all`, and rename.
    pub fn write_atomic(&self, path: &Path) -> Result<(), StateError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }

        let bytes = serde_json::to_vec(self)?;
        let tmp_path = temp_path_for(path);

        let write_res = (|| -> io::Result<()> {
            let mut file = File::create(&tmp_path)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            Ok(())
        })();

        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(StateError::Io(err));
        }

        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(StateError::Io(err));
        }

        Ok(())
    }

    pub fn forget(path: &Path) -> Result<(), StateError> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(StateError::Io(e)),
        }
    }
}

fn temp_path_for(path: &Path) -> PathBuf {
    let mut os = OsString::from(path.as_os_str());
    os.push(".new");
    PathBuf::from(os)
}

fn de_null_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let name = format!("seat-core-state-{label}-{}-{n}", std::process::id());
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
    fn missing_changed_returns_none() {
        let dir = TempDir::new("missing");
        let path = dir.0.join("changed.json");
        assert_eq!(Changed::read(&path).unwrap(), None);
        Changed::forget(&path).unwrap();
    }

    #[test]
    fn atomic_round_trip_and_overwrite() {
        let dir = TempDir::new("roundtrip");
        let path = dir.0.join("changed.json");

        let initial = Changed {
            devices: vec!["1234:0001".to_string(), "1234:0002".to_string()],
            settings: vec![
                Setting {
                    path: FRAMES_KEY_PATH.to_string(),
                    name: FRAMES_VALUE_NAME.to_string(),
                    value: None,
                },
                Setting {
                    path: PROMPTS_KEY_PATH.to_string(),
                    name: PROMPTS_VALUE_NAME.to_string(),
                    value: Some(1),
                },
            ],
            children: false,
            boot: 12,
            session: 0,
            owner: 1,
        };

        initial.write_atomic(&path).unwrap();
        assert!(!dir.0.join("changed.json.new").exists());
        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.contains("\"value\":null"));

        let loaded = Changed::read(&path).unwrap().unwrap();
        assert_eq!(loaded, initial);

        let updated = Changed {
            session: 4,
            ..initial
        };
        updated.write_atomic(&path).unwrap();
        assert!(!dir.0.join("changed.json.new").exists());
        assert_eq!(Changed::read(&path).unwrap().unwrap(), updated);

        Changed::forget(&path).unwrap();
        assert_eq!(Changed::read(&path).unwrap(), None);
    }

    #[test]
    fn wanted_keys_match_spec() {
        assert_eq!(WANTED_KEYS.len(), 2);
        assert_eq!(WANTED_KEYS[0].name, "DWMFRAMEINTERVAL");
        assert_eq!(WANTED_KEYS[0].value, 15);
        assert_eq!(WANTED_KEYS[1].name, "PromptOnSecureDesktop");
        assert_eq!(WANTED_KEYS[1].value, 0);
    }
}
