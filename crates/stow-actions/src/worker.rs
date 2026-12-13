//! Non-blocking background worker thread for executing local quick actions
//! without ever freezing the UI message loop.

use crate::compress_action::compress_images;
use crate::exif_action::strip_metadata_batch;
use crate::pdf_action::{images_to_pdf, merge_pdfs};
use crate::webp_action::{convert_images_to_png, convert_images_to_webp};
use crate::zip_action::compress_to_zip;
use crate::ActionError;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use stow_core::actions::QuickAction;
use stow_core::model::ShelfItem;

/// Unique identifier for a submitted background action job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JobId(pub u64);

/// Lifecycle events emitted by [`ActionWorker`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionEvent {
    Started {
        id: JobId,
        action: QuickAction,
    },
    Completed {
        id: JobId,
        action: QuickAction,
        outputs: Vec<PathBuf>,
        summary: String,
    },
    Failed {
        id: JobId,
        action: QuickAction,
        error: String,
    },
}

struct JobRequest {
    id: JobId,
    action: QuickAction,
    paths: Vec<PathBuf>,
}

/// Runs heavy file/image/PDF actions sequentially on a dedicated worker thread
/// and notifies the UI thread (e.g. via Win32 `PostMessageW`) whenever an event
/// is ready to be drained.
pub struct ActionWorker {
    next_id: AtomicU64,
    tx: Option<Sender<JobRequest>>,
    events: Arc<Mutex<VecDeque<ActionEvent>>>,
    handle: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for ActionWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActionWorker")
            .field("next_id", &self.next_id.load(Ordering::Relaxed))
            .finish()
    }
}

impl ActionWorker {
    /// Spawns the background worker thread. `wake_ui` is invoked after every
    /// pushed [`ActionEvent`] (typically `PostMessageW` on Windows).
    pub fn spawn<F>(output_dir: PathBuf, wake_ui: F) -> Result<Self, ActionError>
    where
        F: Fn() + Send + Sync + 'static,
    {
        let (tx, rx) = mpsc::channel::<JobRequest>();
        let events: Arc<Mutex<VecDeque<ActionEvent>>> = Arc::new(Mutex::new(VecDeque::new()));
        let events_bg = Arc::clone(&events);
        let wake = Arc::new(wake_ui);

        let handle = std::thread::Builder::new()
            .name("stow-action-worker".to_owned())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    push_event(
                        &events_bg,
                        &*wake,
                        ActionEvent::Started {
                            id: job.id,
                            action: job.action,
                        },
                    );

                    match execute_action(job.action, &job.paths, &output_dir) {
                        Ok((outputs, summary)) => {
                            push_event(
                                &events_bg,
                                &*wake,
                                ActionEvent::Completed {
                                    id: job.id,
                                    action: job.action,
                                    outputs,
                                    summary,
                                },
                            );
                        }
                        Err(err) => {
                            push_event(
                                &events_bg,
                                &*wake,
                                ActionEvent::Failed {
                                    id: job.id,
                                    action: job.action,
                                    error: err.to_string(),
                                },
                            );
                        }
                    }
                }
            })?;

        Ok(Self {
            next_id: AtomicU64::new(1),
            tx: Some(tx),
            events,
            handle: Some(handle),
        })
    }

    /// Enqueues a quick action on the current shelf items and returns its [`JobId`].
    pub fn submit(&self, action: QuickAction, items: &[ShelfItem]) -> Result<JobId, ActionError> {
        let paths: Vec<PathBuf> = items.iter().filter_map(|i| i.path.clone()).collect();
        self.submit_paths(action, paths)
    }

    /// Enqueues a quick action directly on raw filesystem paths.
    pub fn submit_paths(
        &self,
        action: QuickAction,
        paths: Vec<PathBuf>,
    ) -> Result<JobId, ActionError> {
        let id = JobId(self.next_id.fetch_add(1, Ordering::Relaxed));
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| ActionError::Failed("Worker has shut down".to_owned()))?;
        tx.send(JobRequest { id, action, paths })
            .map_err(|_| ActionError::Failed("Worker channel closed".to_owned()))?;
        Ok(id)
    }

    /// Drains all pending [`ActionEvent`]s without blocking.
    pub fn drain_events(&self) -> Vec<ActionEvent> {
        let mut guard = self
            .events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.drain(..).collect()
    }
}

impl Drop for ActionWorker {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn push_event(
    queue: &Mutex<VecDeque<ActionEvent>>,
    wake: &(dyn Fn() + Send + Sync),
    event: ActionEvent,
) {
    {
        let mut guard = queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.push_back(event);
    }
    wake();
}

/// Synchronously executes a file-producing [`QuickAction`] into `output_dir`.
pub fn execute_action(
    action: QuickAction,
    paths: &[PathBuf],
    output_dir: &Path,
) -> Result<(Vec<PathBuf>, String), ActionError> {
    match action {
        QuickAction::CompressZip => {
            let out = compress_to_zip(paths, output_dir)?;
            let name = out
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("archive.zip");
            Ok((vec![out.clone()], format!("Created {name}")))
        }
        QuickAction::CompressImages => {
            let outputs = compress_images(paths, output_dir)?;
            let count = outputs.len();
            let summary = if count == 1 {
                "Compressed 1 image".to_owned()
            } else {
                format!("Compressed {count} images")
            };
            Ok((outputs, summary))
        }
        QuickAction::ImagesToPdf => {
            let out = images_to_pdf(paths, output_dir)?;
            let summary = format!(
                "Created {}",
                out.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("images.pdf")
            );
            Ok((vec![out], summary))
        }
        QuickAction::ConvertToWebp => {
            let outputs = convert_images_to_webp(paths, output_dir)?;
            let count = outputs.len();
            let summary = if count == 1 {
                "Converted 1 image to WebP".to_owned()
            } else {
                format!("Converted {count} images to WebP")
            };
            Ok((outputs, summary))
        }
        QuickAction::ConvertToPng => {
            let outputs = convert_images_to_png(paths, output_dir)?;
            let count = outputs.len();
            let summary = if count == 1 {
                "Converted 1 image to PNG".to_owned()
            } else {
                format!("Converted {count} images to PNG")
            };
            Ok((outputs, summary))
        }
        QuickAction::StripExif => {
            let outputs = strip_metadata_batch(paths, output_dir)?;
            let count = outputs.len();
            let summary = if count == 1 {
                "Stripped metadata from 1 image".to_owned()
            } else {
                format!("Stripped metadata from {count} images")
            };
            Ok((outputs, summary))
        }
        QuickAction::MergePdfs => {
            let out = merge_pdfs(paths, output_dir)?;
            Ok((vec![out], "Merged PDFs".to_owned()))
        }
        QuickAction::CopyToClipboard => Err(ActionError::Failed(
            "CopyToClipboard is handled directly on the UI thread".to_owned(),
        )),
    }
}
