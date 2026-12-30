use std::fmt;
use std::str::FromStr;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const DOOR_PIPE_NAME: &str = "seat";
pub const LINK_PIPE_PREFIX: &str = "seat-link-";
pub const SOUND_PIPE_NAME: &str = "SeatSound";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    Closed,
    Opening,
    Open,
    Closing,
    Failed,
}

impl Phase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "Closed",
            Self::Opening => "Opening",
            Self::Open => "Open",
            Self::Closing => "Closing",
            Self::Failed => "Failed",
        }
    }
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsePhaseError(String);

impl fmt::Display for ParsePhaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown phase: {:?}", self.0)
    }
}

impl std::error::Error for ParsePhaseError {}

impl FromStr for Phase {
    type Err = ParsePhaseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "Closed" => Ok(Self::Closed),
            "Opening" => Ok(Self::Opening),
            "Open" => Ok(Self::Open),
            "Closing" => Ok(Self::Closing),
            "Failed" => Ok(Self::Failed),
            _ => Err(ParsePhaseError(s.to_string())),
        }
    }
}

struct BoardState {
    line: String,
    version: u64,
}

pub struct Board {
    state: Mutex<BoardState>,
    changed: Condvar,
}

impl Default for Board {
    fn default() -> Self {
        Self::new()
    }
}

impl Board {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(BoardState {
                line: format!("{}|", Phase::Closed),
                version: 1,
            }),
            changed: Condvar::new(),
        }
    }

    pub fn show(&self, phase: Phase, text: &str) {
        let sanitized: String = text
            .chars()
            .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
            .collect();
        let next_line = format!("{phase}|{sanitized}");

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.line = next_line;
        guard.version = guard.version.wrapping_add(1);
        self.changed.notify_all();
    }

    pub fn current(&self) -> (u64, String) {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (guard.version, guard.line.clone())
    }

    pub fn wait_since(&self, seen: u64, timeout: Duration) -> Option<(u64, String)> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.version == seen {
            if let Some(deadline) = Instant::now().checked_add(timeout) {
                while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                    if remaining.is_zero() {
                        break;
                    }
                    let (next_guard, wait_res) = self
                        .changed
                        .wait_timeout(guard, remaining)
                        .unwrap_or_else(|e| e.into_inner());
                    guard = next_guard;
                    if guard.version != seen || wait_res.timed_out() {
                        break;
                    }
                }
            } else {
                while guard.version == seen {
                    guard = self.changed.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
            }
        }

        if guard.version == seen {
            None
        } else {
            Some((guard.version, guard.line.clone()))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoorCommand {
    Open,
    Close,
    See,
    Test { load: Option<u16> },
}

impl DoorCommand {
    /// Parses commands accepted by `\\.\pipe\seat` (`open`, `close`, `see`, `test`, `test load N`).
    pub fn parse(cmd: &str) -> Option<Self> {
        match cmd {
            "open" => Some(Self::Open),
            "close" => Some(Self::Close),
            "see" => Some(Self::See),
            "test" => Some(Self::Test { load: None }),
            _ => {
                let digits = cmd.strip_prefix("test load ")?;
                if (1..=4).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) {
                    let load = digits.parse::<u16>().ok()?;
                    Some(Self::Test { load: Some(load) })
                } else {
                    None
                }
            }
        }
    }
}

pub fn is_valid_door_command(cmd: &str) -> bool {
    DoorCommand::parse(cmd).is_some()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkOrder {
    pub user: String,
    pub password: String,
    pub size: String,
    pub scale: i32,
    pub sound: String,
    pub tune: String,
}

impl LinkOrder {
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    pub fn from_json(line: &str) -> Result<Self, serde_json::Error> {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        serde_json::from_str(trimmed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkEvent {
    Session(u32),
    Error(String),
    Lost,
}

impl LinkEvent {
    pub fn format(&self) -> String {
        match self {
            Self::Session(id) => format!("session {id}"),
            Self::Error(msg) => format!("error {msg}"),
            Self::Lost => "lost".to_string(),
        }
    }

    pub fn parse(line: &str) -> Option<Self> {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if let Some(rest) = trimmed.strip_prefix("session ") {
            let id = rest.parse::<u32>().ok()?;
            Some(Self::Session(id))
        } else if let Some(rest) = trimmed.strip_prefix("error ") {
            Some(Self::Error(rest.to_string()))
        } else if trimmed.starts_with("lost") {
            Some(Self::Lost)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkCommand {
    Unlock,
    Devices(Vec<String>),
    See,
    Stir(u32),
    Rehearse,
}

impl LinkCommand {
    pub fn format(&self) -> String {
        match self {
            Self::Unlock => "unlock".to_string(),
            Self::Devices(ids) => {
                if ids.is_empty() {
                    "devices".to_string()
                } else {
                    format!("devices {}", ids.join(" "))
                }
            }
            Self::See => "see".to_string(),
            Self::Stir(seconds) => format!("stir {seconds}"),
            Self::Rehearse => "rehearse".to_string(),
        }
    }

    pub fn parse(line: &str) -> Option<Self> {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed == "unlock" {
            Some(Self::Unlock)
        } else if trimmed == "see" {
            Some(Self::See)
        } else if trimmed == "rehearse" {
            Some(Self::Rehearse)
        } else if trimmed == "devices" {
            Some(Self::Devices(Vec::new()))
        } else if let Some(rest) = trimmed.strip_prefix("devices ") {
            let ids = rest
                .split(' ')
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            Some(Self::Devices(ids))
        } else if let Some(rest) = trimmed.strip_prefix("stir ") {
            let seconds = rest.parse::<u32>().ok()?;
            Some(Self::Stir(seconds))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{mpsc, Arc};
    use std::thread;

    #[test]
    fn phase_display_and_parse() {
        for phase in [
            Phase::Closed,
            Phase::Opening,
            Phase::Open,
            Phase::Closing,
            Phase::Failed,
        ] {
            let s = phase.to_string();
            assert_eq!(s.parse::<Phase>().unwrap(), phase);
        }
        assert!("Unknown".parse::<Phase>().is_err());
    }

    #[test]
    fn board_sanitizes_newlines_and_tracks_version() {
        let board = Board::new();
        assert_eq!(board.current(), (1, "Closed|".to_string()));
        assert_eq!(
            board.wait_since(0, Duration::ZERO),
            Some((1, "Closed|".to_string()))
        );
        assert_eq!(board.wait_since(1, Duration::from_millis(5)), None);

        board.show(Phase::Failed, "line1\r\nline2\nline3");
        let current = board.current();
        assert_eq!(current, (2, "Failed|line1  line2 line3".to_string()));
    }

    #[test]
    fn board_wakes_waiter_on_update() {
        let board = Arc::new(Board::new());
        let (tx, rx) = mpsc::channel();
        let waiter_board = Arc::clone(&board);

        let handle = thread::spawn(move || {
            tx.send(()).unwrap();
            waiter_board.wait_since(1, Duration::from_secs(5))
        });

        rx.recv().unwrap();
        thread::sleep(Duration::from_millis(20));
        board.show(Phase::Open, "since 12:34");

        let result = handle.join().unwrap();
        assert_eq!(result, Some((2, "Open|since 12:34".to_string())));
    }

    #[test]
    fn door_command_validation_matches_regex() {
        assert_eq!(DoorCommand::parse("open"), Some(DoorCommand::Open));
        assert_eq!(DoorCommand::parse("close"), Some(DoorCommand::Close));
        assert_eq!(DoorCommand::parse("see"), Some(DoorCommand::See));
        let test_plain = DoorCommand::parse("test");
        assert_eq!(test_plain, Some(DoorCommand::Test { load: None }));
        let test_zero = DoorCommand::parse("test load 0");
        assert_eq!(test_zero, Some(DoorCommand::Test { load: Some(0) }));
        let test_max = DoorCommand::parse("test load 9999");
        assert_eq!(test_max, Some(DoorCommand::Test { load: Some(9999) }));

        for invalid in [
            "",
            "open ",
            " open",
            "test ",
            "test load",
            "test load ",
            "test load 12345",
            "test load -1",
            "test load abc",
            "test  load 1",
            "hello",
        ] {
            assert!(
                !is_valid_door_command(invalid),
                "unexpectedly valid: {invalid:?}"
            );
        }
    }

    #[test]
    fn link_messages_round_trip() {
        let order = LinkOrder {
            user: "Player2".to_string(),
            password: "pw".to_string(),
            size: "1920x1080".to_string(),
            scale: 125,
            sound: String::new(),
            tune: "gfx=1 ack=1".to_string(),
        };
        let line = format!("{}\n", order.to_json().unwrap());
        assert_eq!(LinkOrder::from_json(&line).unwrap(), order);

        for ev in [
            LinkEvent::Session(7),
            LinkEvent::Error("Windows did not let Player2 in, code 0002000c".to_string()),
            LinkEvent::Lost,
        ] {
            assert_eq!(LinkEvent::parse(&format!("{}\n", ev.format())), Some(ev));
        }
        assert_eq!(LinkEvent::parse("unknown"), None);

        for cmd in [
            LinkCommand::Unlock,
            LinkCommand::Devices(vec!["1234:0001".to_string(), "1234:0002".to_string()]),
            LinkCommand::Devices(Vec::new()),
            LinkCommand::See,
            LinkCommand::Stir(30),
            LinkCommand::Rehearse,
        ] {
            assert_eq!(
                LinkCommand::parse(&format!("{}\r\n", cmd.format())),
                Some(cmd)
            );
        }
        assert_eq!(LinkCommand::parse("stir nope"), None);
    }
}
