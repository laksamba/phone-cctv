//! A tiny MJPEG-in-AVI writer, written by hand.
//!
//! Systems lesson: a video file is just bytes in an agreed layout.
//! AVI is a RIFF file: nested "chunks", each = 4-letter ID + 4-byte size + data.
//!
//! RIFF 'AVI '
//!  ├─ LIST 'hdrl'            (headers)
//!  │   ├─ avih               (main header: size, frame count, fps)
//!  │   └─ LIST 'strl'
//!  │       ├─ strh           (stream header: video, MJPG, rate)
//!  │       └─ strf           (BITMAPINFOHEADER: width, height, codec)
//!  ├─ LIST 'movi'            (the frames)
//!  │   ├─ 00dc <jpeg bytes>
//!  │   ├─ 00dc <jpeg bytes> ...
//!  └─ idx1                   (index: where each frame is, for seeking)
//!
//! We don't know the frame count or real fps until the end, so we write the
//! header with zeros first, then jump back (seek) and rewrite it in finish().

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const HEADER_LEN: u32 = 224; // bytes before the first frame chunk
const MOVI_FOURCC_POS: u32 = 220; // idx1 offsets are counted from here

pub struct AviWriter {
    out: BufWriter<File>,
    path: PathBuf,
    width: u32,
    height: u32,
    index: Vec<(u32, u32)>, // (offset from 'movi', size) of each frame
    pos: u32,               // current file position
    max_frame: u32,
}

impl AviWriter {
    pub fn create(path: &Path, width: u32, height: u32) -> std::io::Result<Self> {
        let file = File::create(path)?;
        let mut w = AviWriter {
            out: BufWriter::with_capacity(512 * 1024, file),
            path: path.to_path_buf(),
            width,
            height,
            index: Vec::new(),
            pos: 0,
            max_frame: 0,
        };
        w.write_header(25.0, 0, 0)?; // placeholder, fixed in finish()
        w.pos = HEADER_LEN;
        Ok(w)
    }

    pub fn frames(&self) -> usize {
        self.index.len()
    }

    pub fn write_frame(&mut self, jpeg: &[u8]) -> std::io::Result<()> {
        let size = jpeg.len() as u32;
        self.out.write_all(b"00dc")?;
        self.out.write_all(&size.to_le_bytes())?;
        self.out.write_all(jpeg)?;
        let mut written = 8 + size;
        if size % 2 == 1 {
            self.out.write_all(&[0])?; // RIFF chunks must be 2-byte aligned
            written += 1;
        }
        self.index.push((self.pos - MOVI_FOURCC_POS, size));
        self.pos += written;
        self.max_frame = self.max_frame.max(size);
        Ok(())
    }

    /// Write the index, then go back and write the real header values.
    pub fn finish(mut self, fps: f64) -> std::io::Result<PathBuf> {
        let movi_end = self.pos;
        self.out.write_all(b"idx1")?;
        self.out.write_all(&(self.index.len() as u32 * 16).to_le_bytes())?;
        for &(offset, size) in &self.index {
            self.out.write_all(b"00dc")?;
            self.out.write_all(&0x10u32.to_le_bytes())?; // AVIIF_KEYFRAME: every MJPEG frame is a keyframe
            self.out.write_all(&offset.to_le_bytes())?;
            self.out.write_all(&size.to_le_bytes())?;
        }
        let file_len = movi_end + 8 + self.index.len() as u32 * 16;

        self.out.seek(SeekFrom::Start(0))?;
        let frames = self.index.len() as u32;
        self.write_header(fps, frames, file_len)?;
        // patch 'movi' LIST size
        self.out.seek(SeekFrom::Start(216))?;
        self.out.write_all(&(movi_end - MOVI_FOURCC_POS).to_le_bytes())?;
        self.out.flush()?;
        Ok(self.path)
    }

    fn write_header(&mut self, fps: f64, frames: u32, file_len: u32) -> std::io::Result<()> {
        let fps = if fps.is_finite() && fps > 0.5 { fps } else { 25.0 };
        let rate = (fps * 1000.0).round() as u32; // fps as rate/scale = rate/1000
        let usec_per_frame = (1_000_000.0 / fps).round() as u32;
        let (w, h) = (self.width, self.height);
        let buf = self.max_frame.max(1);

        let mut b: Vec<u8> = Vec::with_capacity(HEADER_LEN as usize);
        let u32le = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_le_bytes());
        let u16le = |b: &mut Vec<u8>, v: u16| b.extend_from_slice(&v.to_le_bytes());

        b.extend_from_slice(b"RIFF");
        u32le(&mut b, file_len.saturating_sub(8));
        b.extend_from_slice(b"AVI ");

        b.extend_from_slice(b"LIST");
        u32le(&mut b, 192); // hdrl size
        b.extend_from_slice(b"hdrl");

        b.extend_from_slice(b"avih");
        u32le(&mut b, 56);
        u32le(&mut b, usec_per_frame);
        u32le(&mut b, (buf as f64 * fps) as u32); // max bytes per second
        u32le(&mut b, 0); // padding granularity
        u32le(&mut b, 0x10); // AVIF_HASINDEX
        u32le(&mut b, frames);
        u32le(&mut b, 0); // initial frames
        u32le(&mut b, 1); // streams
        u32le(&mut b, buf); // suggested buffer size
        u32le(&mut b, w);
        u32le(&mut b, h);
        for _ in 0..4 {
            u32le(&mut b, 0); // reserved
        }

        b.extend_from_slice(b"LIST");
        u32le(&mut b, 116); // strl size
        b.extend_from_slice(b"strl");

        b.extend_from_slice(b"strh");
        u32le(&mut b, 56);
        b.extend_from_slice(b"vids");
        b.extend_from_slice(b"MJPG");
        u32le(&mut b, 0); // flags
        u16le(&mut b, 0); // priority
        u16le(&mut b, 0); // language
        u32le(&mut b, 0); // initial frames
        u32le(&mut b, 1000); // scale
        u32le(&mut b, rate); // rate  (fps = rate / scale)
        u32le(&mut b, 0); // start
        u32le(&mut b, frames); // length
        u32le(&mut b, buf);
        u32le(&mut b, u32::MAX); // quality (-1 = default)
        u32le(&mut b, 0); // sample size
        for v in [0u16, 0, w as u16, h as u16] {
            u16le(&mut b, v); // rcFrame
        }

        b.extend_from_slice(b"strf");
        u32le(&mut b, 40);
        u32le(&mut b, 40); // biSize
        u32le(&mut b, w);
        u32le(&mut b, h);
        u16le(&mut b, 1); // planes
        u16le(&mut b, 24); // bit count
        b.extend_from_slice(b"MJPG");
        u32le(&mut b, w * h * 3);
        for _ in 0..4 {
            u32le(&mut b, 0);
        }

        b.extend_from_slice(b"LIST");
        u32le(&mut b, 0); // movi size, patched in finish()
        b.extend_from_slice(b"movi");

        debug_assert_eq!(b.len() as u32, HEADER_LEN);
        self.out.write_all(&b)
    }
}
