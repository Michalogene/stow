//! Stow — Native floating Drag-and-Drop Shelf for Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod app;
mod cli;
#[cfg(windows)]
mod ui;

use cli::{parse_args, CliAction, HELP_TEXT};

#[cfg(windows)]
fn attach_parent_console_if_needed() {
    use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    // SAFETY: Best-effort attach to parent terminal so CLI output (`--help`,
    // `--version`, errors) appears in PowerShell/cmd even when built with the
    // `windows` GUI subsystem; ignored cleanly if launched from Explorer.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn main() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let cwd = std::env::current_dir().unwrap_or_default();

    #[cfg(windows)]
    if !raw_args.is_empty() {
        attach_parent_console_if_needed();
    }

    let action = match parse_args(&raw_args, &cwd) {
        Ok(action) => action,
        Err(msg) => {
            eprintln!("Error: {msg}\n\n{HELP_TEXT}");
            std::process::exit(2);
        }
    };

    match action {
        CliAction::Help => {
            println!("{HELP_TEXT}");
            return;
        }
        CliAction::Version => {
            println!("stow {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        CliAction::LaunchOrToggle | CliAction::Command(_) => {}
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    #[cfg(windows)]
    {
        use stow_core::ipc::IpcCommand;
        use stow_platform::windows::ipc_pipe::{send_command, SingleInstanceGuard};

        let initial_command = match action {
            CliAction::LaunchOrToggle => None,
            CliAction::Command(cmd) => Some(cmd),
            CliAction::Help | CliAction::Version => unreachable!(),
        };

        // If a subcommand was provided, route it to the running instance first.
        if let Some(cmd) = &initial_command {
            if send_command(cmd).is_ok() {
                return;
            }
        }

        // Acquire the single-instance mutex; if another instance already holds it,
        // forward the command (or `Toggle` for bare `stow`) over the Named Pipe.
        match SingleInstanceGuard::try_acquire() {
            Ok(Some(instance_guard)) => {
                if let Err(err) = app::run(instance_guard, initial_command) {
                    tracing::error!("Stow exited with error: {err}");
                    std::process::exit(1);
                }
            }
            Ok(None) => {
                let forwarded = initial_command.unwrap_or(IpcCommand::Toggle);
                if let Err(err) = send_command(&forwarded) {
                    tracing::error!("Stow is already running, but IPC delivery failed: {err}");
                    std::process::exit(1);
                }
            }
            Err(err) => {
                tracing::error!("Failed to acquire single-instance lock: {err}");
                std::process::exit(1);
            }
        }
    }

    #[cfg(not(windows))]
    {
        tracing::error!("Stow UI currently targets Windows.");
        std::process::exit(1);
    }
}
