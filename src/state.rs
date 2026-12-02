//! State shared between threads for one camera.
//!
//! Many threads touch this at once (capture, processor, every web viewer),
//! so each field is either an atomic (lock-free number) or behind a Mutex.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub struct CamShared {
    pub name: String,

    /// Newest JPEG + its sequence number. Web viewers wait on `new_frame`.
    latest: Mutex<(u64, Option<Arc<Vec<u8>>>)>,
    new_frame: Condvar,

    pub connected: AtomicBool,
    pub frames: AtomicU64,
    pub dropped: AtomicU64,
    pub reconnects: AtomicU64,
    pub bytes: AtomicU64,
    pub fps_x100: AtomicU64,
    pub width: AtomicU32,
    pub height: AtomicU32,
    pub motion: AtomicBool,
    pub record_enabled: AtomicBool,
    pub recording: AtomicBool,
    pub events: AtomicU64,
    pub last_event: Mutex<String>,
}

impl CamShared {
    pub fn new(name: &str) -> Arc<Self> {
        Arc::new(CamShared {
            name: name.to_string(),
            latest: Mutex::new((0, None)),
            new_frame: Condvar::new(),
            connected: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            reconnects: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            fps_x100: AtomicU64::new(0),
            width: AtomicU32::new(0),
            height: AtomicU32::new(0),
            motion: AtomicBool::new(false),
            record_enabled: AtomicBool::new(false),
            recording: AtomicBool::new(false),
            events: AtomicU64::new(0),
            last_event: Mutex::new(String::new()),
        })
    }

    /// Called by the capture thread for every frame. Wakes up all viewers.
    /// We store an Arc, so 10 viewers share ONE copy of the JPEG (no copying).
    pub fn publish(&self, seq: u64, jpeg: Arc<Vec<u8>>) {
        let mut g = self.latest.lock().unwrap();
        *g = (seq, Some(jpeg));
        drop(g); // release the lock before waking others
        self.new_frame.notify_all();
    }

    pub fn latest(&self) -> Option<(u64, Arc<Vec<u8>>)> {
        let g = self.latest.lock().unwrap();
        g.1.clone().map(|j| (g.0, j))
    }

    /// Block until a frame newer than `after` exists (or timeout).
    /// A Condvar lets the thread sleep without burning CPU.
    pub fn wait_newer(&self, after: u64, timeout: Duration) -> Option<(u64, Arc<Vec<u8>>)> {
        let g = self.latest.lock().unwrap();
        let (g, _) = self
            .new_frame
            .wait_timeout_while(g, timeout, |s| s.0 <= after)
            .unwrap();
        if g.0 > after {
            g.1.clone().map(|j| (g.0, j))
        } else {
            None
        }
    }

    pub fn fps(&self) -> f64 {
        self.fps_x100.load(Relaxed) as f64 / 100.0
    }
}
