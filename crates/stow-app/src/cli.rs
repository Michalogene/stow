//! Lightweight zero-dependency CLI parser for Stow.

use std::path::{Path, PathBuf};
use stow_core::ipc::IpcCommand;

/// Usage banner printed for `stow --help`.
pub const HELP_TEXT: &str = "\
Stow — Native floating Drag-and-Drop Shelf for Windows

USAGE:
    stow                        Start Stow (or toggle if already running)
    stow add <paths...>         Stage one or more files/folders on the shelf
    stow text <content...>      Stage a plain-text snippet on the shelf
    stow toggle                 Show or hide the floating shelf
    stow clear                  Remove all items from the shelf
    stow --help | -h            Print this help message
    stow --version | -V         Print version information";

/// Parsed CLI intent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAction {
    /// Start Stow daemon, or toggle visibility if an instance is already running.
    LaunchOrToggle,
    /// Execute an IPC command against the running instance (or start Stow directly).
    Command(IpcCommand),
    /// Print help text and exit.
    Help,
    /// Print version string and exit.
    Version,
}

/// Parses command-line arguments (excluding argv[0]), resolving relative paths
/// against `cwd`.
pub fn parse_args(args: &[String], cwd: &Path) -> Result<CliAction, String> {
    let Some((first, rest)) = args.split_first() else {
        return Ok(CliAction::LaunchOrToggle);
    };

    match first.as_str() {
        "-h" | "--help" | "help" => Ok(CliAction::Help),
        "-V" | "--version" | "version" => Ok(CliAction::Version),
        "add" => {
            if rest.is_empty() {
                return Err("Missing path argument(s). Usage: stow add <paths...>".to_owned());
            }
            let paths = rest
                .iter()
                .map(|raw| {
                    let p = PathBuf::from(raw);
                    if p.is_absolute() {
                        p
                    } else {
                        cwd.join(p)
                    }
                })
                .collect();
            Ok(CliAction::Command(IpcCommand::AddPaths { paths }))
        }
        "text" => {
            if rest.is_empty() {
                return Err("Missing text argument. Usage: stow text <content...>".to_owned());
            }
            Ok(CliAction::Command(IpcCommand::AddText {
                content: rest.join(" "),
            }))
        }
        "toggle" => {
            if !rest.is_empty() {
                return Err("Unexpected arguments for 'toggle'. Usage: stow toggle".to_owned());
            }
            Ok(CliAction::Command(IpcCommand::Toggle))
        }
        "clear" => {
            if !rest.is_empty() {
                return Err("Unexpected arguments for 'clear'. Usage: stow clear".to_owned());
            }
            Ok(CliAction::Command(IpcCommand::Clear))
        }
        other => Err(format!("Unknown command '{other}'.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_owned()).collect()
    }

    #[test]
    fn parses_empty_help_and_version() {
        let cwd = Path::new(r"C:\work");
        assert_eq!(parse_args(&[], cwd).unwrap(), CliAction::LaunchOrToggle);
        assert_eq!(parse_args(&s(&["--help"]), cwd).unwrap(), CliAction::Help);
        assert_eq!(parse_args(&s(&["-h"]), cwd).unwrap(), CliAction::Help);
        assert_eq!(
            parse_args(&s(&["--version"]), cwd).unwrap(),
            CliAction::Version
        );
    }

    #[test]
    fn parses_add_resolving_relative_paths() {
        let cwd = Path::new(r"C:\work");
        let parsed = parse_args(&s(&["add", "doc.pdf", r"D:\pics\cat.png"]), cwd).unwrap();
        assert_eq!(
            parsed,
            CliAction::Command(IpcCommand::AddPaths {
                paths: vec![
                    PathBuf::from(r"C:\work\doc.pdf"),
                    PathBuf::from(r"D:\pics\cat.png"),
                ]
            })
        );
    }

    #[test]
    fn parses_text_toggle_and_clear() {
        let cwd = Path::new(r"C:\work");
        assert_eq!(
            parse_args(&s(&["text", "hello", "stow"]), cwd).unwrap(),
            CliAction::Command(IpcCommand::AddText {
                content: "hello stow".to_owned(),
            })
        );
        assert_eq!(
            parse_args(&s(&["toggle"]), cwd).unwrap(),
            CliAction::Command(IpcCommand::Toggle)
        );
        assert_eq!(
            parse_args(&s(&["clear"]), cwd).unwrap(),
            CliAction::Command(IpcCommand::Clear)
        );
    }

    #[test]
    fn rejects_missing_args_and_unknown_commands() {
        let cwd = Path::new(r"C:\work");
        assert!(parse_args(&s(&["add"]), cwd).is_err());
        assert!(parse_args(&s(&["text"]), cwd).is_err());
        assert!(parse_args(&s(&["toggle", "extra"]), cwd).is_err());
        assert!(parse_args(&s(&["unknown"]), cwd).is_err());
    }
}
