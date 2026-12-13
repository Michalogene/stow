use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static NEXT_SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

/// Manages Stow's per-session temporary directory for generated action outputs
/// (ZIPs, WebPs, stripped images, merged PDFs) and materialized virtual drops.
#[derive(Debug)]
pub struct TempWorkspace {
    root: PathBuf,
    session_dir: PathBuf,
}

impl TempWorkspace {
    /// Creates a new session workspace under `<base>/Stow/session-<pid>-<ts>`.
    pub fn new_in(base: &Path) -> io::Result<Self> {
        let root = base.join("Stow");
        std::fs::create_dir_all(&root)?;

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let pid = std::process::id();
        let seq = NEXT_SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
        let session_dir = root.join(format!("session-{pid}-{ts}-{seq}"));
        std::fs::create_dir_all(&session_dir)?;

        Ok(Self { root, session_dir })
    }

    /// Creates a session workspace under the OS temp directory.
    pub fn new_system() -> io::Result<Self> {
        Self::new_in(&std::env::temp_dir())
    }

    pub fn session_dir(&self) -> &Path {
        &self.session_dir
    }

    /// Removes stale `session-*` directories older than `max_age`.
    pub fn sweep_stale(&self, max_age: Duration) -> io::Result<usize> {
        let now = SystemTime::now();
        let mut removed = 0;

        for entry in std::fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();
            if path == self.session_dir || !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.starts_with("session-") {
                continue;
            }
            let is_stale = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|m| now.duration_since(m).ok())
                .is_some_and(|age| age >= max_age);

            if is_stale && std::fs::remove_dir_all(&path).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Cleans up this session's temporary directory.
    pub fn cleanup(&self) -> io::Result<()> {
        if self.session_dir.exists() {
            std::fs::remove_dir_all(&self.session_dir)?;
        }
        Ok(())
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_and_cleans_up_session_dir() {
        let base = std::env::temp_dir().join(format!("stow-test-{}", std::process::id()));
        let session_path;
        {
            let ws = TempWorkspace::new_in(&base).expect("create workspace");
            session_path = ws.session_dir().to_path_buf();
            assert!(session_path.exists());
        }
        assert!(!session_path.exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
