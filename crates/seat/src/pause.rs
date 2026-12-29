use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use seat_core::config::SeatConfig;
use seat_core::protocol::Phase;

pub const HOLD_REASON: &str = "Seat: a game is running in the second seat";
pub const PATIENCE: Duration = Duration::from_secs(180);

pub fn normalize_game_names(games: &[String]) -> Vec<String> {
    games
        .iter()
        .map(|g| {
            Path::new(g)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(g)
                .to_string()
        })
        .collect()
}

#[derive(Debug, Default)]
pub struct PauseTracker {
    played: Option<Instant>,
}

impl PauseTracker {
    pub fn look<F>(&mut self, phase: Option<Phase>, seat: &SeatConfig, now: Instant, is_playing: F)
    where
        F: FnOnce(&[String]) -> bool,
    {
        let Some(phase) = phase else {
            return;
        };
        if phase == Phase::Opening {
            return;
        }
        let Some(hold) = seat.hold.as_deref().filter(|s| !s.is_empty()) else {
            return;
        };
        let Some(games) = seat.games.as_deref() else {
            return;
        };

        let hold_path = Path::new(hold);
        let Some(parent) = hold_path.parent().filter(|p| !p.as_os_str().is_empty()) else {
            return;
        };
        if !parent.is_dir() {
            return;
        }

        if phase == Phase::Open && is_playing(games) {
            self.played = Some(now);
            if !hold_path.exists() {
                if let Ok(mut file) = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(hold_path)
                {
                    let _ = file.write_all(HOLD_REASON.as_bytes());
                }
            }
        } else if phase != Phase::Open
            || self
                .played
                .is_none_or(|p| now.saturating_duration_since(p) > PATIENCE)
        {
            if let Ok(content) = fs::read_to_string(hold_path) {
                if content == HOLD_REASON {
                    let _ = remove_if_not_missing(hold_path);
                }
            }
        }
    }
}

fn remove_if_not_missing(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(windows)]
mod win_pause {
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use seat_core::config::SeatConfig;
    use seat_core::protocol::Phase;
    use seat_win::data_dir;
    use seat_win::session::{any_process_running_outside, current_session_id};

    use super::{normalize_game_names, PauseTracker};

    const INITIAL_DELAY: Duration = Duration::from_millis(1000);
    const POLL_INTERVAL: Duration = Duration::from_millis(5000);

    pub struct SeatPause {
        stop: Arc<(Mutex<bool>, Condvar)>,
        worker: Option<JoinHandle<()>>,
    }

    impl SeatPause {
        pub fn start<F>(phase: F) -> Self
        where
            F: Fn() -> Option<Phase> + Send + 'static,
        {
            let stop = Arc::new((Mutex::new(false), Condvar::new()));
            let stop_ref = Arc::clone(&stop);
            let worker = thread::spawn(move || {
                let mut tracker = PauseTracker::default();
                let mut wait = INITIAL_DELAY;
                let config_path = data_dir().join("seat.json");

                loop {
                    {
                        let (lock, cv) = &*stop_ref;
                        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                        if *guard {
                            break;
                        }
                        let (after, _) = cv
                            .wait_timeout(guard, wait)
                            .unwrap_or_else(|e| e.into_inner());
                        if *after {
                            break;
                        }
                    }

                    wait = POLL_INTERVAL;
                    if let Ok(seat) = SeatConfig::read(&config_path) {
                        let mine = current_session_id();
                        tracker.look(phase(), &seat, Instant::now(), |games| {
                            let normalized = normalize_game_names(games);
                            any_process_running_outside(&normalized, &[mine, 0]).unwrap_or(false)
                        });
                    }
                }
            });

            Self {
                stop,
                worker: Some(worker),
            }
        }

        pub fn stop(&mut self) {
            {
                let (lock, cv) = &*self.stop;
                let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                *guard = true;
                cv.notify_all();
            }
            if let Some(handle) = self.worker.take() {
                let _ = handle.join();
            }
        }
    }

    impl Drop for SeatPause {
        fn drop(&mut self) {
            self.stop();
        }
    }
}

#[cfg(windows)]
pub use win_pause::SeatPause;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("seat-pause-{label}-{}-{n}", std::process::id()));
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
    fn normalizes_game_names() {
        let names = vec![
            "Wow.exe".to_string(),
            "Factorio".to_string(),
            "sub/Game.EXE".to_string(),
        ];
        assert_eq!(
            normalize_game_names(&names),
            vec!["Wow", "Factorio", "Game"]
        );
    }

    #[test]
    fn pause_tracker_manages_hold_file_and_patience() {
        let dir = TempDir::new("hold");
        let hold_path = dir.0.join("hold.txt");
        let seat = SeatConfig {
            hold: Some(hold_path.to_string_lossy().into_owned()),
            games: Some(vec!["Wow.exe".to_string()]),
            ..SeatConfig::default()
        };

        let t0 = Instant::now();
        let mut tracker = PauseTracker::default();

        // Unknown / Opening are ignored even if hold exists.
        tracker.look(None, &seat, t0, |_| true);
        assert!(!hold_path.exists());
        tracker.look(Some(Phase::Opening), &seat, t0, |_| true);
        assert!(!hold_path.exists());

        // Open + playing creates hold file.
        tracker.look(Some(Phase::Open), &seat, t0, |_| true);
        assert_eq!(fs::read_to_string(&hold_path).unwrap(), HOLD_REASON);

        // Within 3 minutes of last played, hold remains.
        tracker.look(
            Some(Phase::Open),
            &seat,
            t0 + Duration::from_secs(180),
            |_| false,
        );
        assert!(hold_path.exists());

        // Past 3 minutes, hold is removed.
        tracker.look(
            Some(Phase::Open),
            &seat,
            t0 + Duration::from_secs(181),
            |_| false,
        );
        assert!(!hold_path.exists());

        // Closing/Closed removes hold immediately.
        tracker.look(
            Some(Phase::Open),
            &seat,
            t0 + Duration::from_secs(200),
            |_| true,
        );
        assert!(hold_path.exists());
        tracker.look(
            Some(Phase::Closed),
            &seat,
            t0 + Duration::from_secs(201),
            |_| true,
        );
        assert!(!hold_path.exists());

        // Foreign hold file content is never deleted.
        fs::write(&hold_path, "someone else").unwrap();
        tracker.look(
            Some(Phase::Closed),
            &seat,
            t0 + Duration::from_secs(202),
            |_| false,
        );
        assert_eq!(fs::read_to_string(&hold_path).unwrap(), "someone else");
    }
}
