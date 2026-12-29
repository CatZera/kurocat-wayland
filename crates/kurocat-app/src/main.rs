//! Single-binary entry point for `kurocat-wayland` (resident Wayland daemon and
//! on-demand `--panel` `Panel Process`).

mod audio;
mod cli;
mod daemon;
mod tray;

use std::process::ExitCode;
use std::str::FromStr;

use tracing::level_filters::LevelFilter;

use crate::cli::{help_text, parse_args, version_text, AppCommand};

fn init_tracing() {
    let max_level = std::env::var("RUST_LOG")
        .ok()
        .and_then(|raw| {
            // Support simple level ("debug") or target-qualified ("kurocat=debug") without regex bloat.
            let token = raw
                .split(',')
                .next()
                .unwrap_or("info")
                .rsplit('=')
                .next()
                .unwrap_or("info")
                .trim();
            LevelFilter::from_str(token).ok()
        })
        .unwrap_or(LevelFilter::INFO);

    let _ = tracing_subscriber::fmt()
        .with_max_level(max_level)
        .with_target(false)
        .compact()
        .try_init();
}

fn main() -> ExitCode {
    let command = match parse_args(std::env::args()) {
        Ok(cmd) => cmd,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(2);
        }
    };

    match command {
        AppCommand::PrintHelp => {
            print!("{}", help_text());
            ExitCode::SUCCESS
        }
        AppCommand::PrintVersion => {
            println!("{}", version_text());
            ExitCode::SUCCESS
        }
        AppCommand::RunPanel {
            socket_path,
            initial_tab,
        } => {
            init_tracing();
            match kurocat_panel::run_panel_process_with_tab(socket_path, initial_tab) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("kurocat-wayland --panel error: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        AppCommand::RunDaemon { socket_path } => {
            init_tracing();
            match daemon::run_daemon(socket_path) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("kurocat-wayland error: {err}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}
