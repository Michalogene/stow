use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Commands sent from CLI invocations to the running Stow instance over IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum IpcCommand {
    AddPaths { paths: Vec<PathBuf> },
    AddText { content: String },
    Toggle,
    Clear,
}
