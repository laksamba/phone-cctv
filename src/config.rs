//! Reads the `cctv.conf` settings file.
//! Format: one `key = value` per line, `#` starts a comment.

use crate::util::is_safe_name;
use anyhow::{bail, Context, Result};
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct CameraConfig {
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub listen: String,
    pub user: String,
    pub password: String,
    pub record_dir: PathBuf,
    pub max_disk_bytes: u64,
    pub pre_seconds: f64,
    pub post_seconds: f64,
    pub max_event_seconds: f64,
    pub pixel_threshold: u8,
    pub motion_percent: f64,
    pub motion_frames: u32,
    pub telegram_token: String,
    pub telegram_chat_id: String,
    pub alert_cooldown_secs: u64,
    pub cameras: Vec<CameraConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            listen: "0.0.0.0:8000".into(),
            user: "admin".into(),
            password: String::new(),
            record_dir: "recordings".into(),
            max_disk_bytes: 5 * 1024 * 1024 * 1024,
            pre_seconds: 3.0,
            post_seconds: 5.0,
            max_event_seconds: 300.0,
            pixel_threshold: 25,
            motion_percent: 1.5,
            motion_frames: 2,
            telegram_token: String::new(),
            telegram_chat_id: String::new(),
            alert_cooldown_secs: 60,
            cameras: Vec::new(),
        }
    }
}

pub const SAMPLE: &str = r#"# ---------------- phone-cctv settings ----------------
# Lines starting with # are comments.

# Web dashboard address. 0.0.0.0 = reachable from other devices on your Wi-Fi.
listen = 0.0.0.0:8000

# Dashboard login. Leave password empty to disable login (NOT recommended).
user = admin
password = changeme

# Where recordings go, and the maximum disk space they may use (GB).
record_dir = recordings
max_disk_gb = 5

# Seconds of video kept BEFORE an object appears, and AFTER it leaves.
pre_seconds = 3
post_seconds = 5
max_event_seconds = 300

# Foreground detection sensitivity (legacy setting names retained):
#  pixel_threshold: how different a pixel must be from the background (0-255)
#  motion_percent : minimum % of the picture that must differ from background
#  motion_frames  : how many frames in a row must show foreground
pixel_threshold = 25
motion_percent = 1.5
motion_frames = 2

# Optional Telegram alerts (leave empty to disable). See README.
telegram_token =
telegram_chat_id =
alert_cooldown_seconds = 60

# Cameras: camera = <name> <mjpeg url>
# Name: letters, numbers, - and _ only.
# IP Webcam app URL looks like http://192.168.1.7:8080/video
# With a login set in IP Webcam:  http://user:pass@192.168.1.7:8080/video
# Test camera (run: cargo run --release --bin fakecam):
camera = test http://127.0.0.1:8081/video
#camera = door http://192.168.1.7:8080/video
"#;

pub fn load(path: &str) -> Result<Config> {
    let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {path}"))?;
    let mut cfg = Config::default();

    for (i, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            bail!("{path} line {}: expected `key = value`", i + 1);
        };
        let (key, value) = (key.trim(), value.trim());
        let num = |v: &str| -> Result<f64> {
            v.parse::<f64>().with_context(|| format!("{path} line {}: `{key}` needs a number", i + 1))
        };

        match key {
            "listen" => cfg.listen = value.into(),
            "user" => cfg.user = value.into(),
            "password" => cfg.password = value.into(),
            "record_dir" => cfg.record_dir = value.into(),
            "max_disk_gb" => cfg.max_disk_bytes = (num(value)? * 1024.0 * 1024.0 * 1024.0) as u64,
            "pre_seconds" => cfg.pre_seconds = num(value)?,
            "post_seconds" => cfg.post_seconds = num(value)?,
            "max_event_seconds" => cfg.max_event_seconds = num(value)?,
            "pixel_threshold" => cfg.pixel_threshold = num(value)?.clamp(1.0, 255.0) as u8,
            "motion_percent" => cfg.motion_percent = num(value)?,
            "motion_frames" => cfg.motion_frames = num(value)?.max(1.0) as u32,
            "telegram_token" => cfg.telegram_token = value.into(),
            "telegram_chat_id" => cfg.telegram_chat_id = value.into(),
            "alert_cooldown_seconds" => cfg.alert_cooldown_secs = num(value)? as u64,
            "camera" => {
                let mut parts = value.split_whitespace();
                let (Some(name), Some(url)) = (parts.next(), parts.next()) else {
                    bail!("{path} line {}: use `camera = <name> <url>`", i + 1);
                };
                if !is_safe_name(name) || name.contains('.') {
                    bail!("{path} line {}: camera name `{name}` may only use letters, numbers, - and _", i + 1);
                }
                if cfg.cameras.iter().any(|c| c.name == name) {
                    bail!("{path} line {}: camera name `{name}` used twice", i + 1);
                }
                if !url.starts_with("http://") {
                    bail!("{path} line {}: camera url must start with http://", i + 1);
                }
                cfg.cameras.push(CameraConfig { name: name.into(), url: url.into() });
            }
            other => bail!("{path} line {}: unknown setting `{other}`", i + 1),
        }
    }

    if cfg.cameras.is_empty() {
        bail!("{path}: add at least one `camera = <name> <url>` line");
    }
    Ok(cfg)
}
