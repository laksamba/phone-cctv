//! Capture thread: connects to a phone's MJPEG stream, cuts the byte
//! stream into JPEG frames and hands them to the processor thread.

use crate::config::CameraConfig;
use crate::state::CamShared;
use crate::util::{base64, running};
use crate::log;
use std::io::Read;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// One frame travelling through the pipeline.
pub struct Frame {
    pub at: Instant,                       // monotonic time (for measuring)
    pub wall: chrono::DateTime<chrono::Local>, // clock time (for file names)
    pub jpeg: Arc<Vec<u8>>,                // shared, never copied
}

const SOI: [u8; 2] = [0xFF, 0xD8]; // JPEG "start of image"
const EOI: [u8; 2] = [0xFF, 0xD9]; // JPEG "end of image"
const MAX_BUFFER: usize = 8 * 1024 * 1024; // safety limit: 8 MB

/// Turns a raw byte stream into separate JPEG frames.
///
/// Improvement over the first version: we remember where we stopped
/// searching (`pos`), so bytes are scanned only once instead of again
/// and again on every read.
pub struct JpegSplitter {
    buf: Vec<u8>,
    pos: usize,
    soi: Option<usize>,
}

impl JpegSplitter {
    pub fn new() -> Self {
        JpegSplitter { buf: Vec::with_capacity(256 * 1024), pos: 0, soi: None }
    }

    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
        // Protect memory: a broken stream must not make us grow forever.
        if self.buf.len() > MAX_BUFFER {
            self.buf.clear();
            self.pos = 0;
            self.soi = None;
        }
    }

    pub fn next_frame(&mut self) -> Option<Vec<u8>> {
        loop {
            match self.soi {
                None => match find(&self.buf[self.pos..], &SOI) {
                    Some(i) => {
                        self.soi = Some(self.pos + i);
                        self.pos += i + 2;
                    }
                    None => {
                        // No start marker: throw away junk, keep the last byte
                        // (it might be the 0xFF of a marker split across reads).
                        let keep_from = self.buf.len().saturating_sub(1);
                        self.buf.drain(..keep_from);
                        self.pos = 0;
                        return None;
                    }
                },
                Some(start) => match find(&self.buf[self.pos..], &EOI) {
                    Some(i) => {
                        let end = self.pos + i + 2;
                        let frame = self.buf[start..end].to_vec();
                        self.buf.drain(..end);
                        self.pos = 0;
                        self.soi = None;
                        return Some(frame);
                    }
                    None => {
                        self.pos = self.buf.len().saturating_sub(1);
                        return None;
                    }
                },
            }
        }
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Splits "http://user:pass@host/path" into ("http://host/path", Some(auth header)).
fn split_credentials(url: &str) -> (String, Option<String>) {
    let rest = &url["http://".len()..];
    let host_end = rest.find('/').unwrap_or(rest.len());
    if let Some(at) = rest[..host_end].rfind('@') {
        let creds = &rest[..at];
        let clean = format!("http://{}", &rest[at + 1..]);
        (clean, Some(format!("Basic {}", base64(creds.as_bytes()))))
    } else {
        (url.to_string(), None)
    }
}

pub fn run(cam: CameraConfig, shared: Arc<CamShared>, tx: SyncSender<Frame>) {
    let tag = format!("cap:{}", cam.name);
    let (url, auth) = split_credentials(&cam.url);
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(3))
        .timeout_read(Duration::from_secs(3))
        .build();

    let mut seq = 0u64;
    let mut backoff = Duration::from_secs(1);

    'outer: while running() {
        log!(tag, "connecting to {url}");
        let mut req = agent.get(&url);
        if let Some(a) = &auth {
            req = req.set("Authorization", a);
        }
        let mut reader = match req.call() {
            Ok(resp) => resp.into_reader(),
            Err(e) => {
                log!(tag, "connect failed: {e} (retry in {}s)", backoff.as_secs());
                shared.reconnects.fetch_add(1, Relaxed);
                sleep_while_running(backoff);
                // Exponential backoff: wait longer each failure, max 30 s.
                backoff = (backoff * 2).min(Duration::from_secs(30));
                continue;
            }
        };
        log!(tag, "connected");
        shared.connected.store(true, Relaxed);
        backoff = Duration::from_secs(1);

        let mut splitter = JpegSplitter::new();
        let mut chunk = vec![0u8; 64 * 1024];
        let mut window_start = Instant::now();
        let mut window_frames = 0u32;

        while running() {
            let n = match reader.read(&mut chunk) {
                Ok(0) => {
                    log!(tag, "stream closed by phone");
                    break;
                }
                Ok(n) => n,
                Err(e) => {
                    log!(tag, "read error: {e}");
                    break;
                }
            };
            shared.bytes.fetch_add(n as u64, Relaxed);
            splitter.push(&chunk[..n]);

            while let Some(jpeg) = splitter.next_frame() {
                seq += 1;
                let jpeg = Arc::new(jpeg);
                shared.frames.fetch_add(1, Relaxed);
                // Live view gets the frame immediately, even if processing is slow.
                shared.publish(seq, jpeg.clone());

                window_frames += 1;
                let el = window_start.elapsed();
                if el >= Duration::from_secs(2) {
                    let fps = window_frames as f64 / el.as_secs_f64();
                    shared.fps_x100.store((fps * 100.0) as u64, Relaxed);
                    window_start = Instant::now();
                    window_frames = 0;
                }

                let frame = Frame { at: Instant::now(), wall: chrono::Local::now(), jpeg };
                match tx.try_send(frame) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_)) => {
                        shared.dropped.fetch_add(1, Relaxed);
                    }
                    Err(TrySendError::Disconnected(_)) => break 'outer,
                }
            }
        }

        shared.connected.store(false, Relaxed);
        shared.fps_x100.store(0, Relaxed);
        if running() {
            shared.reconnects.fetch_add(1, Relaxed);
            sleep_while_running(Duration::from_secs(1));
        }
    }
    shared.connected.store(false, Relaxed);
    log!(tag, "stopped");
    // `tx` is dropped here -> processor's loop ends -> recording is closed.
}

fn sleep_while_running(d: Duration) {
    let end = Instant::now() + d;
    while running() && Instant::now() < end {
        thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_frames_across_reads() {
        let f1 = [0xFF, 0xD8, 1, 2, 3, 0xFF, 0xD9];
        let f2 = [0xFF, 0xD8, 9, 0xFF, 0xD9];
        let mut stream = b"--boundary\r\n".to_vec();
        stream.extend_from_slice(&f1);
        stream.extend_from_slice(b"\r\n--boundary\r\n");
        stream.extend_from_slice(&f2);

        let mut s = JpegSplitter::new();
        let mut out = Vec::new();
        for byte in stream.chunks(1) {
            // worst case: 1 byte per read
            s.push(byte);
            while let Some(f) = s.next_frame() {
                out.push(f);
            }
        }
        assert_eq!(out, vec![f1.to_vec(), f2.to_vec()]);
    }

    #[test]
    fn credentials() {
        let (u, a) = split_credentials("http://bob:pw@10.0.0.2:8080/video");
        assert_eq!(u, "http://10.0.0.2:8080/video");
        assert_eq!(a.unwrap(), format!("Basic {}", base64(b"bob:pw")));
        let (u, a) = split_credentials("http://10.0.0.2:8080/video");
        assert_eq!(u, "http://10.0.0.2:8080/video");
        assert!(a.is_none());
    }
}
