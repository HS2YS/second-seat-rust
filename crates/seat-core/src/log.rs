use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::Mutex;
#[cfg(not(windows))]
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateTimeParts {
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub millis: u16,
}

impl DateTimeParts {
    pub fn from_unix_millis(unix_millis: u64) -> Self {
        let millis = (unix_millis % 1000) as u16;
        let total_secs = unix_millis / 1000;
        let secs_of_day = total_secs % 86_400;
        let hour = (secs_of_day / 3600) as u8;
        let minute = ((secs_of_day % 3600) / 60) as u8;
        let second = (secs_of_day % 60) as u8;
        let days = (total_secs / 86_400) as i64;
        let (month, day) = civil_month_day_from_unix_days(days);
        Self {
            month,
            day,
            hour,
            minute,
            second,
            millis,
        }
    }

    pub fn format_service_prefix(self) -> String {
        let (d, mo, h, mi, s, ms) = (
            self.day,
            self.month,
            self.hour,
            self.minute,
            self.second,
            self.millis,
        );
        format!("{d:02}.{mo:02} {h:02}:{mi:02}:{s:02}.{ms:03} ")
    }

    pub fn format_worker_prefix(self) -> String {
        let (h, mi, s, ms) = (self.hour, self.minute, self.second, self.millis);
        format!("{h:02}:{mi:02}:{s:02}.{ms:03} ")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogStyle {
    /// `dd.MM HH:mm:ss.fff <text>\r\n` (`service.log`)
    Service,
    /// `HH:mm:ss.fff <text>\n` (`link.log`, `seatview` logs)
    WorkerLf,
    /// `HH:mm:ss.fff <text>\r\n` (`input-<vid>-<pid>.log`)
    WorkerCrLf,
}

pub fn format_line(parts: DateTimeParts, style: LogStyle, text: &str) -> String {
    match style {
        LogStyle::Service => format!("{}{}\r\n", parts.format_service_prefix(), text),
        LogStyle::WorkerLf => format!("{}{}\n", parts.format_worker_prefix(), text),
        LogStyle::WorkerCrLf => format!("{}{}\r\n", parts.format_worker_prefix(), text),
    }
}

pub fn now_parts() -> DateTimeParts {
    platform_time::now_parts()
}

pub struct Logger {
    file: Mutex<File>,
    style: LogStyle,
}

impl Logger {
    pub fn open_append(path: &Path, style: LogStyle) -> io::Result<Self> {
        ensure_parent_dir(path)?;
        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_SHARE_READ: u32 = 0x0000_0001;
            const FILE_SHARE_WRITE: u32 = 0x0000_0002;
            opts.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        }
        let file = opts.open(path)?;
        Ok(Self {
            file: Mutex::new(file),
            style,
        })
    }

    pub fn open_truncate(path: &Path, style: LogStyle) -> io::Result<Self> {
        ensure_parent_dir(path)?;
        let mut opts = OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_SHARE_READ: u32 = 0x0000_0001;
            opts.share_mode(FILE_SHARE_READ);
        }
        let file = opts.open(path)?;
        Ok(Self {
            file: Mutex::new(file),
            style,
        })
    }

    pub fn log(&self, text: &str) -> io::Result<()> {
        let line = format_line(now_parts(), self.style, text);
        let mut guard = self.file.lock().unwrap_or_else(|e| e.into_inner());
        guard.write_all(line.as_bytes())?;
        guard.flush()
    }
}

pub fn append_service_line(path: &Path, text: &str) -> io::Result<()> {
    let logger = Logger::open_append(path, LogStyle::Service)?;
    logger.log(text)
}

fn ensure_parent_dir(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    Ok(())
}

fn civil_month_day_from_unix_days(days: i64) -> (u8, u8) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u8;
    (month, day)
}

#[cfg(windows)]
mod platform_time {
    #[repr(C)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    extern "system" {
        fn GetLocalTime(lp_system_time: *mut SystemTime);
    }

    pub fn now_parts() -> super::DateTimeParts {
        let mut st = SystemTime {
            year: 0,
            month: 0,
            day_of_week: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            milliseconds: 0,
        };
        // SAFETY: `st` is a valid, properly aligned `SYSTEMTIME` struct on the stack.
        unsafe { GetLocalTime(&mut st) };
        super::DateTimeParts {
            month: st.month as u8,
            day: st.day as u8,
            hour: st.hour as u8,
            minute: st.minute as u8,
            second: st.second as u8,
            millis: st.milliseconds,
        }
    }
}

#[cfg(not(windows))]
mod platform_time {
    use super::{DateTimeParts, SystemTime, UNIX_EPOCH};

    pub fn now_parts() -> DateTimeParts {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        DateTimeParts::from_unix_millis(millis)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::thread;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let name = format!("seat-core-log-{label}-{}-{n}", std::process::id());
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
    fn formats_timestamps_exactly() {
        // 1970-01-01T00:00:00.007Z
        let epoch = DateTimeParts::from_unix_millis(7);
        assert_eq!(epoch.month, 1);
        assert_eq!(epoch.day, 1);
        assert_eq!(epoch.hour, 0);
        assert_eq!(epoch.minute, 0);
        assert_eq!(epoch.second, 0);
        assert_eq!(epoch.millis, 7);
        let svc_line = format_line(epoch, LogStyle::Service, "started");
        assert_eq!(svc_line, "01.01 00:00:00.007 started\r\n");
        let lf_line = format_line(epoch, LogStyle::WorkerLf, "shown");
        assert_eq!(lf_line, "00:00:00.007 shown\n");
        let crlf_line = format_line(epoch, LogStyle::WorkerCrLf, "key");
        assert_eq!(crlf_line, "00:00:00.007 key\r\n");

        // 2024-02-29T14:05:09.123Z (19782 days since 1970-01-01)
        let leap_ms = (19_782 * 86_400 + 14 * 3600 + 5 * 60 + 9) * 1000 + 123;
        let leap = DateTimeParts::from_unix_millis(leap_ms);
        assert_eq!(leap.month, 2);
        assert_eq!(leap.day, 29);
        assert_eq!(leap.hour, 14);
        assert_eq!(leap.minute, 5);
        assert_eq!(leap.second, 9);
        assert_eq!(leap.millis, 123);
        let leap_line = format_line(leap, LogStyle::Service, "open");
        assert_eq!(leap_line, "29.02 14:05:09.123 open\r\n");
    }

    #[test]
    fn logger_append_truncate_and_concurrency() {
        let dir = TempDir::new("logger");
        let service_log = dir.0.join("service.log");
        append_service_line(&service_log, "first").unwrap();
        append_service_line(&service_log, "second").unwrap();
        let content = fs::read_to_string(&service_log).unwrap();
        let lines: Vec<&str> = content.split("\r\n").filter(|s| !s.is_empty()).collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with(" first"));
        assert!(lines[1].ends_with(" second"));

        let worker_log = dir.0.join("link.log");
        {
            let logger = Logger::open_truncate(&worker_log, LogStyle::WorkerLf).unwrap();
            logger.log("old").unwrap();
        }
        let logger = Arc::new(Logger::open_truncate(&worker_log, LogStyle::WorkerLf).unwrap());
        let mut handles = Vec::new();
        for i in 0..4 {
            let l = Arc::clone(&logger);
            handles.push(thread::spawn(move || {
                l.log(&format!("msg {i}")).unwrap();
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let worker_content = fs::read_to_string(&worker_log).unwrap();
        assert!(!worker_content.contains("old"));
        assert_eq!(worker_content.lines().count(), 4);
    }
}
