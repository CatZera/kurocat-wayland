//! Lightweight, zero-dependency CLI argument parser for the single-binary
//! `kurocat-wayland` executable (resident daemon + on-demand `--panel` `Panel Process`).

use std::path::PathBuf;

use thiserror::Error;

/// Parsed top-level execution mode for `kurocat-wayland`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppCommand {
    /// Default mode: run the lightweight Wayland resident daemon.
    RunDaemon { socket_path: Option<PathBuf> },
    /// `--panel` mode: run the on-demand `iced` `Panel Process` over Unix domain socket IPC.
    RunPanel { socket_path: Option<PathBuf> },
    /// `--help` / `-h`: print concise usage help and exit `0`.
    PrintHelp,
    /// `--version` / `-V`: print version string and exit `0`.
    PrintVersion,
}

/// Errors produced when parsing invalid command-line arguments.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CliError {
    #[error("missing file path after `--socket`")]
    MissingSocketValue,
    #[error("unrecognized argument `{0}` (try `kurocat-wayland --help`)")]
    UnknownArg(String),
}

/// Parse an argument iterator whose first element is the program name (`argv[0]`).
pub fn parse_args<I, S>(args: I) -> Result<AppCommand, CliError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut iter = args.into_iter().map(Into::into);
    // Skip argv[0] (executable path).
    let _ = iter.next();

    let mut panel_mode = false;
    let mut socket_path: Option<PathBuf> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(AppCommand::PrintHelp),
            "-V" | "--version" => return Ok(AppCommand::PrintVersion),
            "--panel" => {
                panel_mode = true;
            }
            "--socket" => {
                let raw = iter.next().ok_or(CliError::MissingSocketValue)?;
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(CliError::MissingSocketValue);
                }
                socket_path = Some(PathBuf::from(trimmed));
            }
            _ if arg.starts_with("--socket=") => {
                let val = arg.trim_start_matches("--socket=").trim();
                if val.is_empty() {
                    return Err(CliError::MissingSocketValue);
                }
                socket_path = Some(PathBuf::from(val));
            }
            _ => return Err(CliError::UnknownArg(arg)),
        }
    }

    if panel_mode {
        Ok(AppCommand::RunPanel { socket_path })
    } else {
        Ok(AppCommand::RunDaemon { socket_path })
    }
}

/// Single-line version banner (`kurocat-wayland <version>`).
pub fn version_text() -> String {
    format!("kurocat-wayland {}", env!("CARGO_PKG_VERSION"))
}

/// Concise CLI usage help text.
pub fn help_text() -> String {
    format!(
        "\
{version}
Pure-Rust Wayland-native desktop typing companion (100% official KuroCat Visit & Drop-In Profile compatible)

USAGE:
    kurocat-wayland [OPTIONS]

OPTIONS:
    --panel              Run the on-demand Settings & Visit Panel Process (exits when closed)
    --socket <PATH>      Override Unix domain IPC socket path (default: $XDG_RUNTIME_DIR/kurocat-wayland.sock)
    -h, --help           Print this help message and exit
    -V, --version        Print version information and exit

ENVIRONMENT:
    KUROCAT_DEV_PROFILE  Optional isolated profile suffix (~/.config/kuro-cat-pet-profile-<suffix>/)
    KUROCAT_VISIT_WS_URL Optional Visit relay WebSocket URL override (default: wss://kurocat.org/ws/visit)
    RUST_LOG             Optional log filter level (error, warn, info, debug, trace)
",
        version = version_text()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_daemon_and_panel_modes() {
        assert_eq!(
            parse_args(["kurocat-wayland"]),
            Ok(AppCommand::RunDaemon { socket_path: None })
        );
        assert_eq!(
            parse_args(["kurocat-wayland", "--panel"]),
            Ok(AppCommand::RunPanel { socket_path: None })
        );
        assert_eq!(
            parse_args([
                "kurocat-wayland",
                "--panel",
                "--socket",
                "/run/user/1000/kurocat-test.sock"
            ]),
            Ok(AppCommand::RunPanel {
                socket_path: Some(PathBuf::from("/run/user/1000/kurocat-test.sock")),
            })
        );
        assert_eq!(
            parse_args(["kurocat-wayland", "--socket=/tmp/custom.sock", "--panel"]),
            Ok(AppCommand::RunPanel {
                socket_path: Some(PathBuf::from("/tmp/custom.sock")),
            })
        );
        assert_eq!(
            parse_args(["kurocat-wayland", "--socket", "/tmp/daemon.sock"]),
            Ok(AppCommand::RunDaemon {
                socket_path: Some(PathBuf::from("/tmp/daemon.sock")),
            })
        );
    }

    #[test]
    fn parses_help_and_version_flags_with_priority() {
        assert_eq!(
            parse_args(["kurocat-wayland", "--help"]),
            Ok(AppCommand::PrintHelp)
        );
        assert_eq!(
            parse_args(["kurocat-wayland", "-h"]),
            Ok(AppCommand::PrintHelp)
        );
        assert_eq!(
            parse_args(["kurocat-wayland", "--panel", "--help"]),
            Ok(AppCommand::PrintHelp)
        );
        assert_eq!(
            parse_args(["kurocat-wayland", "--version"]),
            Ok(AppCommand::PrintVersion)
        );
        assert_eq!(
            parse_args(["kurocat-wayland", "-V"]),
            Ok(AppCommand::PrintVersion)
        );

        assert!(version_text().starts_with("kurocat-wayland "));
        assert!(help_text().contains("--panel"));
        assert!(help_text().contains("--socket <PATH>"));
    }

    #[test]
    fn rejects_missing_socket_path_and_unknown_flags() {
        assert_eq!(
            parse_args(["kurocat-wayland", "--socket"]),
            Err(CliError::MissingSocketValue)
        );
        assert_eq!(
            parse_args(["kurocat-wayland", "--socket="]),
            Err(CliError::MissingSocketValue)
        );
        assert_eq!(
            parse_args(["kurocat-wayland", "--socket", "   "]),
            Err(CliError::MissingSocketValue)
        );
        assert_eq!(
            parse_args(["kurocat-wayland", "--unknown-flag"]),
            Err(CliError::UnknownArg("--unknown-flag".to_string()))
        );
    }
}
