//! Single-instance Mutex guard and Windows Named Pipe IPC (`\\.\pipe\stow-shelf-ipc`)
//! for routing CLI commands to the running Stow instance.

use crate::traits::PlatformError;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use stow_core::ipc::IpcCommand;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
    GENERIC_READ, GENERIC_WRITE, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, WPARAM,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW, PIPE_READMODE_BYTE,
    PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// Default Named Pipe endpoint used by the Stow daemon and CLI client.
pub const DEFAULT_PIPE_NAME: &str = r"\\.\pipe\stow-shelf-ipc";
const SINGLE_INSTANCE_MUTEX: PCWSTR = w!(r"Local\StowFloatingShelfSingleInstance");
const MAX_IPC_PAYLOAD_BYTES: usize = 1024 * 1024; // 1 MiB safety cap

/// Holds the per-session named Mutex ensuring only one Stow UI daemon runs at a time.
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl std::fmt::Debug for SingleInstanceGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SingleInstanceGuard").finish()
    }
}

impl SingleInstanceGuard {
    /// Attempts to acquire Stow's single-instance mutex.
    ///
    /// Returns `Ok(Some(guard))` if this process is the primary instance, or
    /// `Ok(None)` if another Stow instance is already running.
    pub fn try_acquire() -> Result<Option<Self>, PlatformError> {
        // SAFETY: Standard named mutex acquisition; handle closed on Drop or duplicate.
        unsafe {
            let handle = CreateMutexW(None, false, SINGLE_INSTANCE_MUTEX)
                .map_err(|e| PlatformError::Os(format!("CreateMutexW failed: {e}")))?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                return Ok(None);
            }
            Ok(Some(Self { handle }))
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        // SAFETY: Closing our owned mutex handle.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

/// Sends an [`IpcCommand`] to the running Stow instance over the default Named Pipe.
pub fn send_command(cmd: &IpcCommand) -> Result<(), PlatformError> {
    send_command_to(DEFAULT_PIPE_NAME, cmd)
}

/// Sends an [`IpcCommand`] to a specific Named Pipe path.
pub fn send_command_to(pipe_name: &str, cmd: &IpcCommand) -> Result<(), PlatformError> {
    let mut payload = serde_json::to_vec(cmd)
        .map_err(|e| PlatformError::Os(format!("Failed to serialize IPC command: {e}")))?;
    payload.push(b'\n');

    let wide = to_wide_nul(pipe_name);
    let handle = open_client_pipe(&wide)?;

    let write_res = write_all_handle(handle, &payload);
    if write_res.is_ok() {
        // Read server acknowledgment so the pipe stays open until server reads cleanly.
        let mut ack = [0u8; 8];
        let mut read = 0u32;
        // SAFETY: `handle` is valid and `ack` is stack-allocated.
        let _ = unsafe { ReadFile(handle, Some(&mut ack), Some(&mut read), None) };
    }

    // SAFETY: Closing client pipe handle.
    unsafe {
        let _ = CloseHandle(handle);
    }

    write_res
}

/// Background Windows Named Pipe IPC server that receives [`IpcCommand`] messages
/// and wakes the UI thread when commands are queued.
pub struct IpcPipeServer {
    pipe_name: String,
    shutdown: Arc<AtomicBool>,
    queue: Arc<Mutex<VecDeque<IpcCommand>>>,
    handle: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for IpcPipeServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IpcPipeServer")
            .field("pipe_name", &self.pipe_name)
            .finish()
    }
}

impl IpcPipeServer {
    /// Starts the Named Pipe server on [`DEFAULT_PIPE_NAME`] and posts
    /// `notify_msg` to `target_hwnd` whenever a CLI command arrives.
    pub fn start_for_hwnd(target_hwnd: HWND, notify_msg: u32) -> Result<Self, PlatformError> {
        let raw_hwnd = target_hwnd.0 as isize;
        Self::start_named(DEFAULT_PIPE_NAME.to_owned(), move || {
            let hwnd = HWND(raw_hwnd as *mut c_void);
            // SAFETY: Posting custom WM_APP notification to the live shelf HWND.
            let _ = unsafe { PostMessageW(hwnd, notify_msg, WPARAM(0), LPARAM(0)) };
        })
    }

    /// Starts a Named Pipe server on `pipe_name`, invoking `on_ready` after each
    /// received [`IpcCommand`] is pushed into the queue.
    pub fn start_named<F>(pipe_name: String, on_ready: F) -> Result<Self, PlatformError>
    where
        F: Fn() + Send + Sync + 'static,
    {
        let shutdown = Arc::new(AtomicBool::new(false));
        let queue: Arc<Mutex<VecDeque<IpcCommand>>> = Arc::new(Mutex::new(VecDeque::new()));

        let shutdown_bg = Arc::clone(&shutdown);
        let queue_bg = Arc::clone(&queue);
        let wake = Arc::new(on_ready);

        // Pre-create the first pipe instance synchronously so immediate clients
        // right after `start_named` returns will find the pipe ready.
        let wide_name = to_wide_nul(&pipe_name);
        let first_pipe = create_pipe_instance(&wide_name)?;
        let first_raw = first_pipe.0 as isize;

        let handle = std::thread::Builder::new()
            .name("stow-ipc-server".to_owned())
            .stack_size(256 * 1024)
            .spawn(move || {
                let pipe = HANDLE(first_raw as *mut c_void);

                // Reuse the same server pipe handle across sequential client
                // connections (`ConnectNamedPipe` -> read/ack -> `DisconnectNamedPipe`)
                // so the named pipe never vanishes from the kernel namespace between
                // rapid CLI invocations.
                while !shutdown_bg.load(Ordering::Acquire) {
                    // SAFETY: `pipe` is a valid server named pipe handle.
                    let connected = unsafe {
                        ConnectNamedPipe(pipe, None).is_ok()
                            || GetLastError() == ERROR_PIPE_CONNECTED
                    };

                    if shutdown_bg.load(Ordering::Acquire) {
                        // SAFETY: Disconnect dummy wakeup client before exiting.
                        unsafe {
                            let _ = DisconnectNamedPipe(pipe);
                        }
                        break;
                    }

                    if connected {
                        if let Some(cmd) = read_ipc_command(pipe) {
                            {
                                let mut guard = queue_bg
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                guard.push_back(cmd);
                            }
                            wake();
                            let _ = write_all_handle(pipe, b"OK\n");
                            // SAFETY: Flushes ack before disconnecting.
                            let _ = unsafe { FlushFileBuffers(pipe) };
                        }
                    }

                    // SAFETY: Disconnect client and keep `pipe` listening for the next client.
                    unsafe {
                        let _ = DisconnectNamedPipe(pipe);
                    }
                }

                // SAFETY: Close the server pipe handle once on shutdown.
                unsafe {
                    let _ = CloseHandle(pipe);
                }
            })
            .map_err(|e| {
                // SAFETY: Close pre-created pipe if thread spawn failed.
                unsafe {
                    let _ = CloseHandle(HANDLE(first_raw as *mut c_void));
                }
                PlatformError::Os(format!("Failed to spawn IPC server thread: {e}"))
            })?;

        Ok(Self {
            pipe_name,
            shutdown,
            queue,
            handle: Some(handle),
        })
    }

    /// Drains all queued [`IpcCommand`]s without blocking.
    pub fn drain_commands(&self) -> Vec<IpcCommand> {
        let mut guard = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.drain(..).collect()
    }
}

impl Drop for IpcPipeServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        // Perform a quick dummy client connection to unblock `ConnectNamedPipe`.
        let wide = to_wide_nul(&self.pipe_name);
        if let Ok(h) = open_client_pipe_once(&wide) {
            // SAFETY: Closing dummy wakeup handle immediately.
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn create_pipe_instance(wide_name: &[u16]) -> Result<HANDLE, PlatformError> {
    // SAFETY: `wide_name` is NUL-terminated UTF-16.
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide_name.as_ptr()),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            64 * 1024,
            0,
            None,
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_invalid() {
        return Err(PlatformError::Os(format!(
            "CreateNamedPipeW failed (error {})",
            // SAFETY: Thread-local Win32 error query.
            unsafe { GetLastError().0 }
        )));
    }
    Ok(handle)
}

fn open_client_pipe_once(wide_name: &[u16]) -> Result<HANDLE, PlatformError> {
    // SAFETY: `wide_name` is NUL-terminated UTF-16.
    unsafe {
        CreateFileW(
            PCWSTR(wide_name.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .map_err(|e| PlatformError::Os(format!("Failed to connect to IPC pipe: {e}")))
}

fn open_client_pipe(wide_name: &[u16]) -> Result<HANDLE, PlatformError> {
    for _ in 0..5 {
        match open_client_pipe_once(wide_name) {
            Ok(h) => return Ok(h),
            Err(err) => {
                // SAFETY: Checking if pipe was transiently busy between connections.
                if unsafe { GetLastError() } == ERROR_PIPE_BUSY {
                    // SAFETY: Waiting up to 1s for server to create the next pipe instance.
                    let _ = unsafe { WaitNamedPipeW(PCWSTR(wide_name.as_ptr()), 1000) };
                    continue;
                }
                return Err(err);
            }
        }
    }
    open_client_pipe_once(wide_name)
}

fn write_all_handle(handle: HANDLE, data: &[u8]) -> Result<(), PlatformError> {
    let mut offset = 0usize;
    while offset < data.len() {
        let mut written = 0u32;
        // SAFETY: Valid handle and slice bounds.
        unsafe { WriteFile(handle, Some(&data[offset..]), Some(&mut written), None) }
            .map_err(|e| PlatformError::Os(format!("IPC WriteFile failed: {e}")))?;
        if written == 0 {
            return Err(PlatformError::Os("IPC WriteFile wrote 0 bytes".to_owned()));
        }
        offset += written as usize;
    }
    Ok(())
}

fn read_ipc_command(pipe: HANDLE) -> Option<IpcCommand> {
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];

    loop {
        let mut read = 0u32;
        // SAFETY: `pipe` is a valid connected pipe handle and `buf` is stack-allocated.
        let ok = unsafe { ReadFile(pipe, Some(&mut buf), Some(&mut read), None) }.is_ok();
        if !ok || read == 0 {
            break;
        }
        data.extend_from_slice(&buf[..read as usize]);
        if data.contains(&b'\n') || data.len() >= MAX_IPC_PAYLOAD_BYTES {
            break;
        }
    }

    if data.is_empty() {
        return None;
    }
    let line = match data.iter().position(|&b| b == b'\n') {
        Some(pos) => &data[..pos],
        None => &data[..],
    };
    serde_json::from_slice::<IpcCommand>(line).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Condvar;
    use std::time::{Duration, Instant};

    #[test]
    fn named_pipe_round_trip_delivers_commands_and_shuts_down_cleanly() {
        let pipe_name = format!(r"\\.\pipe\stow-shelf-ipc-test-{}", std::process::id());
        let wake_count = Arc::new(AtomicUsize::new(0));
        let notify = Arc::new((Mutex::new(0usize), Condvar::new()));

        let wake_bg = Arc::clone(&wake_count);
        let notify_bg = Arc::clone(&notify);
        let server = IpcPipeServer::start_named(pipe_name.clone(), move || {
            wake_bg.fetch_add(1, Ordering::SeqCst);
            let (lock, cv) = &*notify_bg;
            let mut c = lock.lock().unwrap();
            *c += 1;
            cv.notify_all();
        })
        .expect("start test IPC server");

        let cmd1 = IpcCommand::AddPaths {
            paths: vec![PathBuf::from(r"C:\tmp\alpha.png")],
        };
        let cmd2 = IpcCommand::AddText {
            content: "hello via named pipe".to_owned(),
        };
        let cmd3 = IpcCommand::Toggle;

        send_command_to(&pipe_name, &cmd1).expect("send cmd1");
        send_command_to(&pipe_name, &cmd2).expect("send cmd2");
        send_command_to(&pipe_name, &cmd3).expect("send cmd3");

        let deadline = Instant::now() + Duration::from_secs(5);
        let (lock, cv) = &*notify;
        let mut guard = lock.lock().unwrap();
        while *guard < 3 {
            let rem = deadline.saturating_duration_since(Instant::now());
            assert!(!rem.is_zero(), "timed out waiting for IPC commands");
            let (g, _) = cv.wait_timeout(guard, rem).unwrap();
            guard = g;
        }
        drop(guard);

        let received = server.drain_commands();
        assert_eq!(received, vec![cmd1, cmd2, cmd3]);
        assert_eq!(wake_count.load(Ordering::SeqCst), 3);

        // Dropping `server` must unblock `ConnectNamedPipe` and exit cleanly.
        drop(server);
    }
}
