//! Alert thread: sends an object-appearance photo to your phone through a Telegram bot.
//!
//! It runs in its own thread with a queue, so a slow internet connection
//! never blocks video processing (same producer/consumer idea as before).

use crate::log;
use std::collections::HashMap;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct Alert {
    pub camera: String,
    pub when: String,
    pub jpeg: Arc<Vec<u8>>,
}

pub fn run(token: String, chat_id: String, cooldown: Duration, rx: Receiver<Alert>) {
    let enabled = !token.is_empty() && !chat_id.is_empty();
    if !enabled {
        log!("alert", "Telegram not configured: alerts only shown in this log");
    }
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(15)).build();
    let mut last_sent: HashMap<String, Instant> = HashMap::new();

    for a in rx {
        // Cooldown: one alert per camera per N seconds, so a person walking
        // around doesn't send 50 messages.
        if let Some(t) = last_sent.get(&a.camera) {
            if t.elapsed() < cooldown {
                continue;
            }
        }
        last_sent.insert(a.camera.clone(), Instant::now());
        log!("alert", "new foreground on '{}' at {}", a.camera, a.when);
        if !enabled {
            continue;
        }

        // Build a multipart/form-data body by hand (how browsers upload files).
        let boundary = "----phonecctv7d2a9c";
        let caption = format!("🚨 Motion on camera '{}' at {}", a.camera, a.when);
        let mut body = Vec::with_capacity(a.jpeg.len() + 512);
        for (name, value) in [("chat_id", chat_id.as_str()), ("caption", caption.as_str())] {
            body.extend_from_slice(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
            );
        }
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"photo\"; filename=\"object.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(&a.jpeg);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let url = format!("https://api.telegram.org/bot{token}/sendPhoto");
        match agent
            .post(&url)
            .set("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
            .send_bytes(&body)
        {
            Ok(_) => log!("alert", "Telegram photo sent"),
            Err(e) => log!("alert", "Telegram failed: {e}"),
        }
    }
}
