
//!
//! Thread layout (for N cameras):
//!
//!   [capture cam1] --channel--> [process cam1] --alerts--+
//!   [capture cam2] --channel--> [process cam2] --alerts--+--> [alert thread] --> Telegram
//!         |
//!         +--> shared latest frame --> [web server] --> one thread per browser viewer
//!   [janitor] deletes old recordings when the disk limit is reached

mod alert;
mod avi;
mod capture;
mod config;
mod janitor;
mod motion;
mod recorder;
mod state;
mod util;
mod web;

use alert::Alert;
use anyhow::Result;
use config::Config;
use recorder::Recorder;
use state::CamShared;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

fn main() -> Result<()> {
    let path = std::env::args().nth(1).unwrap_or_else(|| "cctv.conf".into());
    if !std::path::Path::new(&path).exists() {
        std::fs::write(&path, config::SAMPLE)?;
        println!("Created a sample settings file: {path}");
        println!("Edit it (add your phone cameras, set a password), then run again.");
        return Ok(());
    }
    let cfg = Arc::new(config::load(&path)?);
    std::fs::create_dir_all(&cfg.record_dir)?;
    log!("main", "{} camera(s), recordings in '{}'", cfg.cameras.len(), cfg.record_dir.display());

    // Ctrl+C -> set RUNNING=false -> every loop exits -> videos are closed properly.
    ctrlc::set_handler(|| {
        println!("\nCtrl+C: stopping, closing recordings...");
        util::RUNNING.store(false, Relaxed);
    })?;

    let (alert_tx, alert_rx) = sync_channel::<Alert>(16);
    {
        let (t, c, cd) = (cfg.telegram_token.clone(), cfg.telegram_chat_id.clone(), cfg.alert_cooldown_secs);
        thread::Builder::new()
            .name("alert".into())
            .spawn(move || alert::run(t, c, Duration::from_secs(cd), alert_rx))?;
    }

    let mut cams = Vec::new();
    let mut processors = Vec::new();
    for cam in &cfg.cameras {
        let shared = CamShared::new(&cam.name);
        cams.push(shared.clone());

        // Bounded channel = backpressure. If processing falls behind, frames are dropped.
        let (tx, rx) = sync_channel(8);
        let (c, s) = (cam.clone(), shared.clone());
        thread::Builder::new()
            .name(format!("cap-{}", cam.name))
            .spawn(move || capture::run(c, s, tx))?;

        let (cfg2, s, atx) = (cfg.clone(), shared.clone(), alert_tx.clone());
        processors.push(
            thread::Builder::new()
                .name(format!("proc-{}", cam.name))
                .spawn(move || process(cfg2, s, rx, atx))?,
        );
    }
    drop(alert_tx);

    let disk_used = Arc::new(AtomicU64::new(0));
    {
        let (root, max, used) = (cfg.record_dir.clone(), cfg.max_disk_bytes, disk_used.clone());
        thread::Builder::new().name("janitor".into()).spawn(move || janitor::run(root, max, used))?;
    }

    let web = web::Web::new(cfg.clone(), cams, disk_used);
    thread::Builder::new().name("web".into()).spawn(move || {
        if let Err(e) = web::serve(web) {
            log!("web", "cannot start web server: {e}");
        }
    })?;

    // Wait for processors: they finish after Ctrl+C, once recordings are closed.
    for p in processors {
        let _ = p.join();
    }
    log!("main", "bye");
    Ok(())
}

/// Processor thread for one camera: decode -> detect foreground -> record -> alert.
fn process(cfg: Arc<Config>, shared: Arc<CamShared>, rx: Receiver<capture::Frame>, alerts: SyncSender<Alert>) {
    let tag = format!("proc:{}", shared.name);
    let mut detector =
        motion::ObjectDetector::new(cfg.pixel_threshold, cfg.motion_percent, cfg.motion_frames);
    let mut recorder = Recorder::new(&shared.name, &cfg);

    loop {
        // Wake up at least every 500 ms so a dead camera still lets a
        // recording finish and Ctrl+C is noticed.
        let frame = match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(f) => f,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if !util::running() {
                    break;
                }
                if (!shared.connected.load(Relaxed) || !shared.record_enabled.load(Relaxed))
                    && recorder.is_recording()
                {
                    let _ = recorder.stop(); // camera died mid-event: save what we have
                    shared.recording.store(false, Relaxed);
                }
                continue;
            }
            Err(_) => break, // capture thread ended
        };

        let (gray, w, h) = match motion::small_gray(&frame.jpeg) {
            Ok(x) => x,
            Err(e) => {
                log!(tag, "bad frame skipped: {e}");
                continue;
            }
        };
        shared.width.store(w, Relaxed);
        shared.height.store(h, Relaxed);

        let object_present = detector.update(&gray);
        shared.motion.store(object_present, Relaxed);

        let recording_enabled = shared.record_enabled.load(Relaxed);
        match recorder.push(frame, object_present, recording_enabled, w, h) {
            Ok(Some(event)) => {
                shared.events.fetch_add(1, Relaxed);
                *shared.last_event.lock().unwrap() = event.when.clone();
                log!(
                    tag,
                    "foreground {:.1}% -> snapshot {}",
                    detector.last_score,
                    event.snapshot.display()
                );
                // try_send: if the alert queue is full, skip rather than block video.
                let _ = alerts.try_send(Alert { camera: shared.name.clone(), when: event.when, jpeg: event.jpeg });
            }
            Ok(None) => {}
            Err(e) => log!(tag, "recording error: {e}"),
        }
        shared.recording.store(recorder.is_recording(), Relaxed);
    }

    if let Err(e) = recorder.stop() {
        log!(tag, "could not close recording: {e}");
    }
    shared.recording.store(false, Relaxed);
}
