use std::fs;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;

pub const DEFAULT_SCALE: i32 = 100;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read seat configuration: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse seat configuration JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid seat size {0:?}; expected <width>x<height>")]
    InvalidSize(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatConfig {
    #[serde(default, deserialize_with = "de_null_string")]
    pub user: String,
    #[serde(default, deserialize_with = "de_null_string")]
    pub monitor: String,
    #[serde(default, deserialize_with = "de_null_string")]
    pub size: String,
    #[serde(default = "default_scale", deserialize_with = "de_null_scale")]
    pub scale: i32,
    #[serde(default)]
    pub sound: Option<String>,
    #[serde(default, deserialize_with = "de_null_vec")]
    pub devices: Vec<String>,
    #[serde(default, deserialize_with = "de_null_string")]
    pub tune: String,
    #[serde(default)]
    pub hold: Option<String>,
    #[serde(default)]
    pub games: Option<Vec<String>>,
}

impl Default for SeatConfig {
    fn default() -> Self {
        Self {
            user: String::new(),
            monitor: String::new(),
            size: String::new(),
            scale: DEFAULT_SCALE,
            sound: None,
            devices: Vec::new(),
            tune: String::new(),
            hold: None,
            games: None,
        }
    }
}

impl SeatConfig {
    pub fn read(path: &Path) -> Result<Self, ConfigError> {
        let content = fs::read_to_string(path)?;
        Self::from_json_str(&content)
    }

    pub fn from_json_str(json: &str) -> Result<Self, ConfigError> {
        let raw = json.strip_prefix('\u{feff}').unwrap_or(json);
        Ok(serde_json::from_str(raw)?)
    }

    pub fn sound_or_empty(&self) -> &str {
        self.sound.as_deref().unwrap_or("")
    }

    /// Returns `true` unless `tune` contains a word-boundary match `\bear=0\b`.
    pub fn own_sound(&self) -> bool {
        const NEEDLE: &str = "ear=0";
        for (idx, matched) in self.tune.match_indices(NEEDLE) {
            let before = &self.tune[..idx];
            let after = &self.tune[idx + matched.len()..];
            let before_ok = !before.chars().next_back().is_some_and(is_word_char);
            let after_ok = !after.chars().next().is_some_and(is_word_char);
            if before_ok && after_ok {
                return false;
            }
        }
        true
    }

    /// Parses `<name>=<int>` from `tune` using C `atoi` semantics, returning `default` if absent.
    pub fn knob(&self, name: &str, default: i32) -> i32 {
        let key = format!("{name}=");
        let Some(pos) = self.tune.find(&key) else {
            return default;
        };
        c_atoi(&self.tune[pos + key.len()..])
    }

    /// Parses `"<width>x<height>"` into positive `(width, height)`.
    pub fn parse_size(&self) -> Result<(u32, u32), ConfigError> {
        let Some((w_raw, h_raw)) = self.size.split_once('x') else {
            return Err(ConfigError::InvalidSize(self.size.clone()));
        };
        if h_raw.contains('x') {
            return Err(ConfigError::InvalidSize(self.size.clone()));
        }
        let Ok(width) = w_raw.trim().parse::<u32>() else {
            return Err(ConfigError::InvalidSize(self.size.clone()));
        };
        let Ok(height) = h_raw.trim().parse::<u32>() else {
            return Err(ConfigError::InvalidSize(self.size.clone()));
        };
        if width == 0 || height == 0 {
            return Err(ConfigError::InvalidSize(self.size.clone()));
        }
        Ok((width, height))
    }
}

fn default_scale() -> i32 {
    DEFAULT_SCALE
}

fn de_null_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

fn de_null_scale<'de, D>(deserializer: D) -> Result<i32, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<i32>::deserialize(deserializer)?.unwrap_or(DEFAULT_SCALE))
}

fn de_null_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_default())
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn c_atoi(input: &str) -> i32 {
    let bytes = input.as_bytes();
    let mut i = 0;
    let is_ws = |b: u8| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c);
    while i < bytes.len() && is_ws(bytes[i]) {
        i += 1;
    }

    let mut negative = false;
    if i < bytes.len() {
        if bytes[i] == b'-' {
            negative = true;
            i += 1;
        } else if bytes[i] == b'+' {
            i += 1;
        }
    }

    let mut acc: i64 = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        let digit = i64::from(bytes[i] - b'0');
        acc = acc.saturating_mul(10).saturating_add(digit);
        if negative {
            if -acc <= i64::from(i32::MIN) {
                return i32::MIN;
            }
        } else if acc >= i64::from(i32::MAX) {
            return i32::MAX;
        }
        i += 1;
    }

    if negative {
        (-acc) as i32
    } else {
        acc as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_example_and_defaults() {
        let raw = r#"{
            "user": "Player2",
            "monitor": "ABC1234",
            "size": "2560x1440",
            "scale": 100,
            "sound": "Headphones",
            "devices": ["1234:0001", "1234:0002"],
            "tune": "gfx=1 ack=1"
        }"#;
        let cfg = SeatConfig::from_json_str(raw).unwrap();
        assert_eq!(cfg.user, "Player2");
        assert_eq!(cfg.monitor, "ABC1234");
        assert_eq!(cfg.size, "2560x1440");
        assert_eq!(cfg.scale, 100);
        assert_eq!(cfg.sound.as_deref(), Some("Headphones"));
        assert_eq!(cfg.devices, vec!["1234:0001", "1234:0002"]);
        assert_eq!(cfg.tune, "gfx=1 ack=1");
        assert_eq!(cfg.hold, None);
        assert_eq!(cfg.games, None);
        assert_eq!(cfg.parse_size().unwrap(), (2560, 1440));
    }

    #[test]
    fn accepts_null_and_missing_fields() {
        let raw = r#"{
            "user": "Player2",
            "monitor": "M1",
            "size": "1920x1080",
            "scale": null,
            "sound": null,
            "devices": null,
            "tune": null,
            "hold": null,
            "games": null
        }"#;
        let cfg = SeatConfig::from_json_str(raw).unwrap();
        assert_eq!(cfg.scale, 100);
        assert_eq!(cfg.tune, "");
        assert!(cfg.devices.is_empty());
        assert_eq!(cfg.sound_or_empty(), "");

        let minimal = SeatConfig::from_json_str("{}").unwrap();
        assert_eq!(minimal.scale, 100);
        assert_eq!(minimal.tune, "");
        assert!(minimal.devices.is_empty());
    }

    #[test]
    fn own_sound_respects_word_boundaries() {
        let mk = |tune: &str| SeatConfig {
            tune: tune.to_string(),
            ..SeatConfig::default()
        };

        assert!(mk("").own_sound());
        assert!(mk("gfx=1 ack=1").own_sound());
        assert!(mk("ear=1").own_sound());
        assert!(mk("near=0").own_sound());
        assert!(mk("ear=01").own_sound());
        assert!(mk("ear=00").own_sound());
        assert!(!mk("ear=0").own_sound());
        assert!(!mk("gfx=1 ear=0 ack=1").own_sound());
        assert!(!mk("near=0 ear=0").own_sound());
        assert!(!mk("ear=0;gfx=1").own_sound());
    }

    #[test]
    fn knob_matches_atoi_semantics() {
        let cfg = SeatConfig {
            tune: "gfx=1 ack=0 depth= 24 latency=120ms neg=-7 bad=xyz".to_string(),
            ..SeatConfig::default()
        };
        assert_eq!(cfg.knob("gfx", 0), 1);
        assert_eq!(cfg.knob("ack", 1), 0);
        assert_eq!(cfg.knob("depth", 32), 24);
        assert_eq!(cfg.knob("latency", 100), 120);
        assert_eq!(cfg.knob("neg", 0), -7);
        assert_eq!(cfg.knob("bad", 99), 0);
        assert_eq!(cfg.knob("see", 0), 0);
        assert_eq!(cfg.knob("thin", 1), 1);
        assert_eq!(cfg.knob("ear", 1), 1);
    }

    #[test]
    fn parse_size_validates_format() {
        let valid = SeatConfig {
            size: "3840x2160".to_string(),
            ..SeatConfig::default()
        };
        assert_eq!(valid.parse_size().unwrap(), (3840, 2160));

        for bad in [
            "", "1920", "1920x", "x1080", "0x1080", "1920x0", "1x2x3", "axb",
        ] {
            let cfg = SeatConfig {
                size: bad.to_string(),
                ..SeatConfig::default()
            };
            assert!(cfg.parse_size().is_err(), "expected error for {bad:?}");
        }
    }
}
