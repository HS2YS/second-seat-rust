#![cfg_attr(not(test), windows_subsystem = "windows")]

#[cfg_attr(not(windows), allow(dead_code))]
mod door;
#[cfg_attr(not(windows), allow(dead_code))]
mod pause;
#[cfg_attr(not(windows), allow(dead_code))]
mod service;
#[cfg_attr(not(windows), allow(dead_code))]
mod tray;

#[derive(Debug, Clone, PartialEq, Eq)]
enum SeatMode {
    Service { owner_sid: String },
    Link { pipe_name: String, logs_dir: String },
    Tray,
}

fn parse_args(args: &[String]) -> Result<SeatMode, &'static str> {
    match args.first().map(String::as_str) {
        Some("service") => {
            let owner_sid = args
                .get(1)
                .filter(|s| !s.is_empty())
                .ok_or("missing owner SID for service mode")?;
            Ok(SeatMode::Service {
                owner_sid: owner_sid.clone(),
            })
        }
        Some("link") => {
            let pipe_name = args
                .get(1)
                .filter(|s| !s.is_empty())
                .ok_or("missing pipe name for link mode")?;
            let logs_dir = args
                .get(2)
                .filter(|s| !s.is_empty())
                .ok_or("missing logs directory for link mode")?;
            Ok(SeatMode::Link {
                pipe_name: pipe_name.clone(),
                logs_dir: logs_dir.clone(),
            })
        }
        _ => Ok(SeatMode::Tray),
    }
}

#[cfg(windows)]
mod win_main {
    use std::path::Path;
    use std::process;

    use crate::{parse_args, service, tray, SeatMode};

    pub(crate) fn run() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mode = match parse_args(&args) {
            Ok(mode) => mode,
            Err(_) => process::exit(2),
        };

        match mode {
            SeatMode::Service { owner_sid } => {
                if service::run_service(&owner_sid).is_err() {
                    process::exit(1);
                }
            }
            SeatMode::Link {
                pipe_name,
                logs_dir,
            } => {
                if seat_rdp::link_worker::run(&pipe_name, Path::new(&logs_dir)).is_err() {
                    process::exit(1);
                }
            }
            SeatMode::Tray => {
                tray::run();
            }
        }
    }
}

#[cfg(windows)]
fn main() {
    win_main::run();
}

#[cfg(not(windows))]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if parse_args(&args).is_err() {
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn parses_cli_modes_matching_csharp_entrypoint() {
        assert_eq!(parse_args(&[]), Ok(SeatMode::Tray));
        assert_eq!(parse_args(&s(&["tray"])), Ok(SeatMode::Tray));
        assert_eq!(
            parse_args(&s(&["service", "S-1-5-21-1-2-3-1000"])),
            Ok(SeatMode::Service {
                owner_sid: "S-1-5-21-1-2-3-1000".to_string()
            })
        );
        assert_eq!(
            parse_args(&s(&["link", "seat-link-abc", r"C:\ProgramData\Seat\log"])),
            Ok(SeatMode::Link {
                pipe_name: "seat-link-abc".to_string(),
                logs_dir: r"C:\ProgramData\Seat\log".to_string(),
            })
        );
        assert!(parse_args(&s(&["service"])).is_err());
        assert!(parse_args(&s(&["link", "pipe"])).is_err());
    }
}
