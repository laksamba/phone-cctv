//! A small HTTP/1.1 server written directly on TCP sockets (no framework),
//! so you can see what a web server really does:
//!   read bytes -> parse request line + headers -> check login -> route -> write bytes
//!
//! Routes:
//!   GET /                         dashboard page
//!   GET /api/status               JSON status of all cameras
//!   GET /api/recordings           JSON list of saved files
//!   GET /cam/<name>/stream        live MJPEG video
//!   GET /cam/<name>/snapshot.jpg  newest frame
//!   GET /rec/<day>/<file>         download a recording

use crate::config::Config;
use crate::janitor::list_recordings;
use crate::state::CamShared;
use crate::util::{base64, ct_eq, is_safe_name, running};
use crate::log;
use anyhow::Result;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

const DASHBOARD: &str = include_str!("dashboard.html");
const MAX_CONNECTIONS: usize = 32;

pub struct Web {
    pub cfg: Arc<Config>,
    pub cams: Vec<Arc<CamShared>>,
    pub disk_used: Arc<AtomicU64>,
    pub started: Instant,
    expected_auth: Option<String>,
    active: AtomicUsize,
}

impl Web {
    pub fn new(cfg: Arc<Config>, cams: Vec<Arc<CamShared>>, disk_used: Arc<AtomicU64>) -> Arc<Self> {
        let expected_auth = (!cfg.password.is_empty())
            .then(|| format!("Basic {}", base64(format!("{}:{}", cfg.user, cfg.password).as_bytes())));
        Arc::new(Web { cfg, cams, disk_used, started: Instant::now(), expected_auth, active: AtomicUsize::new(0) })
    }
}

pub fn serve(web: Arc<Web>) -> Result<()> {
    let listener = TcpListener::bind(&web.cfg.listen)?;
    log!("web", "dashboard on http://{}  (from other devices use this PC's IP)", web.cfg.listen);
    if web.expected_auth.is_none() {
        log!("web", "WARNING: no password set - anyone on your network can watch");
    }
    for conn in listener.incoming() {
        let Ok(stream) = conn else { continue };
        // Limit connections: each one is a thread, and threads cost memory.
        if web.active.load(Relaxed) >= MAX_CONNECTIONS {
            let _ = respond(stream, "503 Service Unavailable", "text/plain", b"too many connections");
            continue;
        }
        web.active.fetch_add(1, Relaxed);
        let web = web.clone();
        std::thread::spawn(move || {
            let _ = handle(&web, stream);
            web.active.fetch_sub(1, Relaxed);
        });
    }
    Ok(())
}

struct Request {
    method: String,
    path: String,
    auth: Option<String>,
}

fn read_request(s: &mut TcpStream) -> Result<Option<Request>> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    // Read until the blank line that ends the headers.
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 16 * 1024 {
            return Ok(None); // headers too big: refuse (protects memory)
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.split("\r\n");
    let mut first = lines.next().unwrap_or("").split_whitespace();
    let (method, target) = (first.next().unwrap_or(""), first.next().unwrap_or("/"));
    if method != "GET" && method != "POST" {
        return Ok(None);
    }
    let mut auth = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("authorization") {
                auth = Some(v.trim().to_string());
            }
        }
    }
    let path = target.split('?').next().unwrap_or("/").to_string();
    Ok(Some(Request { method: method.into(), path, auth }))
}

fn handle(web: &Web, mut s: TcpStream) -> Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    s.set_write_timeout(Some(Duration::from_secs(10)))?;
    let Some(req) = read_request(&mut s)? else { return Ok(()) };

    if let Some(expected) = &web.expected_auth {
        let ok = req.auth.as_deref().map(|a| ct_eq(a.as_bytes(), expected.as_bytes())).unwrap_or(false);
        if !ok {
            let msg = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"phone-cctv\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            s.write_all(msg.as_bytes())?;
            return Ok(());
        }
    }

    let parts: Vec<&str> = req.path.trim_matches('/').split('/').collect();
    match parts.as_slice() {
        ["api", "cameras", name, "recording", action] => {
            if req.method != "POST" {
                return respond(s, "405 Method Not Allowed", "text/plain", b"use POST");
            }
            let Some(cam) = find_cam(web, name) else {
                return respond(s, "404 Not Found", "text/plain", b"no such camera");
            };
            let enabled = match *action {
                "on" => true,
                "off" => false,
                _ => return respond(s, "404 Not Found", "text/plain", b"unknown action"),
            };
            cam.record_enabled.store(enabled, Relaxed);
            respond(
                s,
                "200 OK",
                "application/json",
                format!(r#"{{"record_enabled":{enabled}}}"#).as_bytes(),
            )
        }
        [""] => respond(s, "200 OK", "text/html; charset=utf-8", DASHBOARD.as_bytes()),
        ["api", "status"] => respond(s, "200 OK", "application/json", status_json(web).as_bytes()),
        ["api", "recordings"] => respond(s, "200 OK", "application/json", recordings_json(web).as_bytes()),
        ["cam", name, "stream"] => match find_cam(web, name) {
            Some(cam) => stream_mjpeg(s, &cam),
            None => respond(s, "404 Not Found", "text/plain", b"no such camera"),
        },
        ["cam", name, "snapshot.jpg"] => match find_cam(web, name).and_then(|c| c.latest()) {
            Some((_, jpeg)) => respond(s, "200 OK", "image/jpeg", &jpeg),
            None => respond(s, "404 Not Found", "text/plain", b"no frame yet"),
        },
        ["rec", day, file] => serve_recording(web, s, day, file),
        _ => respond(s, "404 Not Found", "text/plain", b"not found"),
    }
}

fn find_cam(web: &Web, name: &str) -> Option<Arc<CamShared>> {
    web.cams.iter().find(|c| c.name == name).cloned()
}

fn respond(mut s: TcpStream, status: &str, ctype: &str, body: &[u8]) -> Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes())?;
    s.write_all(body)?;
    Ok(())
}

/// Live video for browsers: "multipart/x-mixed-replace" means
/// "here comes a picture, then another that replaces it, forever".
fn stream_mjpeg(mut s: TcpStream, cam: &CamShared) -> Result<()> {
    s.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=frame\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
    )?;
    let mut last = 0u64;
    while running() {
        // Sleep until a new frame arrives (no busy-waiting).
        let Some((seq, jpeg)) = cam.wait_newer(last, Duration::from_secs(2)) else { continue };
        last = seq;
        let head = format!("--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n", jpeg.len());
        s.write_all(head.as_bytes())?; // error = viewer closed the tab -> thread ends
        s.write_all(&jpeg)?;
        s.write_all(b"\r\n")?;
    }
    Ok(())
}

fn serve_recording(web: &Web, mut s: TcpStream, day: &str, file: &str) -> Result<()> {
    // SECURITY: never put user input straight into a file path.
    // "/rec/../../Windows/win.ini" would otherwise read any file on the PC.
    if !is_safe_name(day) || !is_safe_name(file) || day.contains("..") || file.contains("..") {
        return respond(s, "400 Bad Request", "text/plain", b"bad name");
    }
    let path = web.cfg.record_dir.join(day).join(file);
    let ctype = if file.ends_with(".jpg") { "image/jpeg" } else { "video/x-msvideo" };
    let Ok(mut f) = std::fs::File::open(&path) else {
        return respond(s, "404 Not Found", "text/plain", b"not found");
    };
    let len = f.metadata()?.len();
    let disp = if file.ends_with(".avi") { format!("Content-Disposition: attachment; filename=\"{file}\"\r\n") } else { String::new() };
    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {len}\r\n{disp}Connection: close\r\n\r\n");
    s.write_all(head.as_bytes())?;
    std::io::copy(&mut f, &mut s)?; // streams the file in chunks, not all in RAM
    Ok(())
}

fn status_json(web: &Web) -> String {
    let cams: Vec<String> = web
        .cams
        .iter()
        .map(|c| {
            let last = c.last_event.lock().unwrap().clone();
            format!(
                r#"{{"name":"{}","connected":{},"fps":{:.1},"frames":{},"dropped":{},"reconnects":{},"mb":{:.1},"width":{},"height":{},"motion":{},"record_enabled":{},"recording":{},"events":{},"last_event":"{}"}}"#,
                c.name,
                c.connected.load(Relaxed),
                c.fps(),
                c.frames.load(Relaxed),
                c.dropped.load(Relaxed),
                c.reconnects.load(Relaxed),
                c.bytes.load(Relaxed) as f64 / 1e6,
                c.width.load(Relaxed),
                c.height.load(Relaxed),
                c.motion.load(Relaxed),
                c.record_enabled.load(Relaxed),
                c.recording.load(Relaxed),
                c.events.load(Relaxed),
                last,
            )
        })
        .collect();
    format!(
        r#"{{"uptime":{},"disk_used":{},"disk_max":{},"cameras":[{}]}}"#,
        web.started.elapsed().as_secs(),
        web.disk_used.load(Relaxed),
        web.cfg.max_disk_bytes,
        cams.join(",")
    )
}

fn recordings_json(web: &Web) -> String {
    let mut files: Vec<_> = list_recordings(&web.cfg.record_dir)
        .into_iter()
        .filter(|f| f.path.extension().map(|e| e == "avi").unwrap_or(false))
        .collect();
    files.sort_by(|a, b| b.modified.cmp(&a.modified)); // newest first
    let items: Vec<String> = files
        .iter()
        .take(100)
        .filter_map(|f| {
            let file = f.path.file_name()?.to_str()?;
            let day = f.path.parent()?.file_name()?.to_str()?;
            if !is_safe_name(file) || !is_safe_name(day) {
                return None; // also keeps the JSON safe (no quotes or backslashes)
            }
            let t = f.modified.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            Some(format!(r#"{{"day":"{day}","file":"{file}","size":{},"time":{t}}}"#, f.size))
        })
        .collect();
    format!("[{}]", items.join(","))
}
