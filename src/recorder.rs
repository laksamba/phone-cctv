//! Event recorder with pre-event recording.
//!
//! Trick used by real CCTV: keep the last few seconds in a RING BUFFER in
//! memory all the time. When foreground appears, write those seconds first,
//! so the video shows what happened just *before* the object was detected.
//!
//! State machine:
//!   Idle  --foreground-->  Recording  --no foreground for post_seconds-->  Idle

use crate::avi::AviWriter;
use crate::capture::Frame;
use crate::config::Config;
use anyhow::{Context, Result};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct Event {
    pub snapshot: PathBuf,
    pub jpeg: Arc<Vec<u8>>,
    pub when: String,
}

struct Active {
    avi: AviWriter,
    started: Instant,
    first_at: Instant,
    last_at: Instant,
    last_motion: Instant,
}

pub struct Recorder {
    cam: String,
    dir: PathBuf,
    pre: Duration,
    post: Duration,
    max_len: Duration,
    ring: VecDeque<Frame>,
    active: Option<Active>,
}

impl Recorder {
    pub fn new(cam: &str, cfg: &Config) -> Self {
        Recorder {
            cam: cam.to_string(),
            dir: cfg.record_dir.clone(),
            pre: Duration::from_secs_f64(cfg.pre_seconds),
            post: Duration::from_secs_f64(cfg.post_seconds),
            max_len: Duration::from_secs_f64(cfg.max_event_seconds),
            ring: VecDeque::new(),
            active: None,
        }
    }

    pub fn is_recording(&self) -> bool {
        self.active.is_some()
    }

    /// Feed every frame. Returns Some(Event) when a NEW recording starts.
    pub fn push(
        &mut self,
        frame: Frame,
        foreground: bool,
        enabled: bool,
        w: u32,
        h: u32,
    ) -> Result<Option<Event>> {
        if !enabled {
            self.stop()?;
            self.ring.clear();
            return Ok(None);
        }

        let now = frame.at;
        let mut new_event = None;

        if self.active.is_none() && foreground {
            new_event = Some(self.start(&frame, w, h)?);
        }

        if let Some(a) = &mut self.active {
            a.avi.write_frame(&frame.jpeg)?;
            a.last_at = now;
            if foreground {
                a.last_motion = now;
            }
            let calm = now.duration_since(a.last_motion) > self.post;
            let too_long = now.duration_since(a.started) > self.max_len;
            if calm || too_long {
                self.stop()?;
            }
        } else {
            // Idle: remember recent frames, forget ones older than `pre`.
            self.ring.push_back(frame);
            while let Some(f) = self.ring.front() {
                if now.duration_since(f.at) > self.pre {
                    self.ring.pop_front();
                } else {
                    break;
                }
            }
        }
        Ok(new_event)
    }

    fn start(&mut self, trigger: &Frame, w: u32, h: u32) -> Result<Event> {
        let day = trigger.wall.format("%Y-%m-%d").to_string();
        let stamp = trigger.wall.format("%Y-%m-%d_%H-%M-%S").to_string();
        let dir = self.dir.join(&day);
        std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;

        let base = format!("{}_{}", self.cam, stamp);
        let video = dir.join(format!("{base}.avi"));
        let snapshot = dir.join(format!("{base}.jpg"));
        std::fs::write(&snapshot, trigger.jpeg.as_slice())?;

        let mut avi = AviWriter::create(&video, w, h)?;
        let first_at = self.ring.front().map(|f| f.at).unwrap_or(trigger.at);
        // Write the pre-motion seconds first.
        for f in self.ring.drain(..) {
            avi.write_frame(&f.jpeg)?;
        }
        crate::log!(format!("rec:{}", self.cam), "recording started -> {}", video.display());

        self.active = Some(Active {
            avi,
            started: trigger.at,
            first_at,
            last_at: trigger.at,
            last_motion: trigger.at,
        });
        Ok(Event { snapshot, jpeg: trigger.jpeg.clone(), when: trigger.wall.format("%Y-%m-%d %H:%M:%S").to_string() })
    }

    /// Close the current recording (if any). Real fps is computed from
    /// timestamps, so the video plays at the true speed.
    pub fn stop(&mut self) -> Result<()> {
        if let Some(a) = self.active.take() {
            let frames = a.avi.frames();
            let secs = a.last_at.duration_since(a.first_at).as_secs_f64();
            let fps = if frames > 1 && secs > 0.0 { (frames - 1) as f64 / secs } else { 25.0 };
            let path = a.avi.finish(fps)?;
            crate::log!(
                format!("rec:{}", self.cam),
                "recording saved: {} ({} frames, {:.1}s, {:.1} fps)",
                path.display(), frames, secs, fps
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Local;
    use std::time::SystemTime;

    fn frame(at: Instant) -> Frame {
        Frame {
            at,
            wall: Local::now(),
            jpeg: Arc::new(vec![0xFF, 0xD8, 0xFF, 0xD9]),
        }
    }

    #[test]
    fn recording_toggle_suppresses_triggers_and_stops_active_recording() {
        let unique = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "phone-cctv-recorder-{}-{unique}",
            std::process::id()
        ));
        let mut cfg = Config::default();
        cfg.record_dir = dir.clone();
        let mut recorder = Recorder::new("test", &cfg);
        let start = Instant::now();

        assert!(recorder.push(frame(start), true, false, 640, 480).unwrap().is_none());
        assert!(!recorder.is_recording());
        assert!(!dir.exists());

        assert!(recorder
            .push(frame(start + Duration::from_secs(1)), true, true, 640, 480)
            .unwrap()
            .is_some());
        assert!(recorder.is_recording());

        assert!(recorder
            .push(frame(start + Duration::from_secs(2)), true, false, 640, 480)
            .unwrap()
            .is_none());
        assert!(!recorder.is_recording());

        std::fs::remove_dir_all(dir).unwrap();
    }
}
