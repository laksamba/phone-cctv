//! Disk janitor: keeps recordings under the size limit by deleting the
//! oldest files. A 24/7 system that fills the disk will crash the PC, so
//! this is not optional in a real product.

use crate::log;
use crate::util::running;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

pub struct FileInfo {
    pub path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
}

/// List all files in record_dir/<day>/ (two levels deep).
pub fn list_recordings(root: &Path) -> Vec<FileInfo> {
    let mut out = Vec::new();
    let Ok(days) = std::fs::read_dir(root) else { return out };
    for day in days.flatten() {
        if !day.path().is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(day.path()) else { continue };
        for f in files.flatten() {
            if let Ok(meta) = f.metadata() {
                if meta.is_file() {
                    out.push(FileInfo {
                        path: f.path(),
                        size: meta.len(),
                        modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    });
                }
            }
        }
    }
    out
}

pub fn run(root: PathBuf, max_bytes: u64, used: Arc<AtomicU64>) {
    while running() {
        let mut files = list_recordings(&root);
        let mut total: u64 = files.iter().map(|f| f.size).sum();

        if total > max_bytes {
            // Delete oldest first, down to 90% so we don't run every minute.
            files.sort_by_key(|f| f.modified);
            let target = max_bytes / 10 * 9;
            for f in &files {
                if total <= target {
                    break;
                }
                match std::fs::remove_file(&f.path) {
                    Ok(()) => {
                        total -= f.size;
                        log!("janitor", "deleted old {}", f.path.display());
                    }
                    Err(e) => log!("janitor", "cannot delete {}: {e}", f.path.display()),
                }
            }
            // Remove now-empty day folders (fails harmlessly if not empty).
            if let Ok(days) = std::fs::read_dir(&root) {
                for d in days.flatten() {
                    let _ = std::fs::remove_dir(d.path());
                }
            }
        }
        used.store(total, Relaxed);

        for _ in 0..300 {
            // check every 30 s, but react to Ctrl+C within 0.1 s
            if !running() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
