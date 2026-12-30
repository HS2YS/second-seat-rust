#![cfg_attr(not(test), windows_subsystem = "windows")]

#[cfg_attr(not(windows), allow(dead_code))]
mod account;
#[cfg_attr(not(windows), allow(dead_code))]
mod hardware;
#[cfg_attr(not(windows), allow(dead_code))]
mod install;
#[cfg_attr(not(windows), allow(dead_code))]
mod ui;

#[derive(Debug, Clone, PartialEq, Eq)]
enum SetupMode {
    Gui,
    QuietInstall { file: Option<String> },
    Remove { quiet: bool },
}

fn parse_args(args: &[String]) -> SetupMode {
    let quiet = args.iter().any(|a| a.eq_ignore_ascii_case("/quiet"));
    let remove = args.iter().any(|a| a.eq_ignore_ascii_case("/remove"));
    if !quiet && !remove {
        SetupMode::Gui
    } else if remove {
        SetupMode::Remove { quiet }
    } else {
        let file = args.iter().find(|a| !a.starts_with('/')).cloned();
        SetupMode::QuietInstall { file }
    }
}

#[cfg(windows)]
mod win_main {
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::Path;
    use std::process;

    use seat_win::to_wide;
    use serde_json::Value;
    use windows::core::{w, PCWSTR};
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDOK, MB_ICONWARNING, MB_OK, MB_OKCANCEL, MESSAGEBOX_STYLE,
    };

    use crate::install::{install, read_settings_file, remove, setup_log_path};
    use crate::{parse_args, ui, SetupMode};

    fn append_log(text: &str) {
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(setup_log_path())
        {
            let _ = f.write_all(text.as_bytes());
        }
    }

    fn show_box(text: &str, style: MESSAGEBOX_STYLE) -> i32 {
        let wide = to_wide(text);
        // SAFETY: `wide` is NUL-terminated UTF-16 and `w!("Second seat")` is a static wide literal.
        unsafe { MessageBoxW(None, PCWSTR(wide.as_ptr()), w!("Second seat"), style).0 }
    }

    pub(crate) fn run() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mode = parse_args(&args);
        let quiet = matches!(
            mode,
            SetupMode::QuietInstall { .. } | SetupMode::Remove { quiet: true }
        );
        let _ = fs::write(setup_log_path(), "");

        let outcome: Result<(), String> = (|| match &mode {
            SetupMode::Gui => ui::run(),
            SetupMode::Remove { quiet } => {
                if !quiet {
                    let answer = show_box(
                        "Remove Second seat? The Windows account of the second person \
                         and their files stay.",
                        MB_OKCANCEL,
                    );
                    if answer != IDOK.0 {
                        return Ok(());
                    }
                }
                remove()?;
                if !quiet {
                    show_box("Second seat is removed.", MB_OK);
                }
                append_log("removed");
                Ok(())
            }
            SetupMode::QuietInstall { file } => {
                if let Some(path_str) = file {
                    let path = Path::new(path_str);
                    let settings = read_settings_file(path)?;
                    let password = settings
                        .get("password")
                        .and_then(Value::as_str)
                        .ok_or_else(|| "missing password in settings file".to_string())?
                        .to_string();
                    install(Some(&settings), &password)?;
                    fs::remove_file(path).map_err(|e| e.to_string())?;
                } else {
                    install(None, "")?;
                }
                append_log("installed");
                Ok(())
            }
        })();

        if let Err(err) = outcome {
            append_log(&format!("FAILED {err}"));
            if !quiet {
                show_box(&err, MB_OK | MB_ICONWARNING);
            }
            process::exit(1);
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
    let _ = parse_args(&args);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn parses_setup_cli_modes() {
        assert_eq!(parse_args(&[]), SetupMode::Gui);
        assert_eq!(
            parse_args(&s(&["/quiet"])),
            SetupMode::QuietInstall { file: None }
        );
        assert_eq!(
            parse_args(&s(&["/quiet", r"C:\temp\seat.json"])),
            SetupMode::QuietInstall {
                file: Some(r"C:\temp\seat.json".to_string())
            }
        );
        assert_eq!(
            parse_args(&s(&["/remove"])),
            SetupMode::Remove { quiet: false }
        );
        assert_eq!(
            parse_args(&s(&["/remove", "/quiet"])),
            SetupMode::Remove { quiet: true }
        );
        assert_eq!(
            parse_args(&s(&["/QUIET", "/REMOVE"])),
            SetupMode::Remove { quiet: true }
        );
    }
}
