//! fakecam: a pretend phone camera for testing without a phone.
//! Serves an MJPEG stream like the IP Webcam app does.
//! Every 12 seconds a box moves across the picture for 3 seconds (= motion).
//!
//! Run:  cargo run --release --bin fakecam -- 8081
//! Then: open http://127.0.0.1:8081/video in a browser

use image::codecs::jpeg::JpegEncoder;
use image::{Rgb, RgbImage};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

const W: u32 = 640;
const H: u32 = 480;
const FPS: u64 = 25;

fn main() {
    let port = std::env::args().nth(1).unwrap_or_else(|| "8081".into());
    let listener = TcpListener::bind(format!("0.0.0.0:{port}")).expect("cannot bind port");
    println!("fakecam: streaming on http://127.0.0.1:{port}/video  (Ctrl+C to stop)");
    let start = Instant::now();
    for conn in listener.incoming().flatten() {
        std::thread::spawn(move || {
            let _ = client(conn, start);
        });
    }
}

fn client(mut s: TcpStream, start: Instant) -> std::io::Result<()> {
    let mut buf = [0u8; 2048];
    let _ = s.read(&mut buf)?; // ignore the request details
    s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=--BoundaryString\r\n\r\n")?;
    let frame_time = Duration::from_millis(1000 / FPS);
    let mut next = Instant::now();
    loop {
        let jpeg = render(start.elapsed().as_secs_f64());
        let head = format!("--BoundaryString\r\nContent-type: image/jpeg\r\nContent-Length: {}\r\n\r\n", jpeg.len());
        s.write_all(head.as_bytes())?;
        s.write_all(&jpeg)?;
        s.write_all(b"\r\n")?;
        next += frame_time;
        if let Some(wait) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
    }
}

fn render(t: f64) -> Vec<u8> {
    // Static "room": a soft gradient with a few fixed shapes.
    let mut img = RgbImage::from_fn(W, H, |x, y| {
        let v = 60 + (y * 60 / H) as u8;
        let mut p = Rgb([v, v + 5, v + 15]);
        if (80..200).contains(&x) && (260..440).contains(&y) {
            p = Rgb([120, 90, 60]); // "door"
        }
        if (420..580).contains(&x) && (320..420).contains(&y) {
            p = Rgb([70, 110, 80]); // "table"
        }
        p
    });

    // Motion: every 12 s, a box crosses the room for 3 s.
    let phase = t % 12.0;
    if phase < 3.0 {
        let bx = (phase / 3.0 * (W as f64 - 100.0)) as u32;
        for y in 180..380 {
            for x in bx..(bx + 90).min(W) {
                img.put_pixel(x, y, Rgb([220, 200, 180]));
            }
        }
    }

    // Small clock bar at the top so you can see the stream is live.
    let bar = ((t % 1.0) * W as f64) as u32;
    for y in 0..6 {
        for x in 0..bar {
            img.put_pixel(x, y, Rgb([88, 166, 255]));
        }
    }

    let mut out = Vec::with_capacity(40_000);
    JpegEncoder::new_with_quality(&mut out, 70).encode_image(&img).unwrap();
    out
}
