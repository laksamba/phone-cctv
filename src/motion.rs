//! Foreground detection: compare a tiny grey version of each frame with an
//! adapting background and count how many pixels differ from the scene.

use anyhow::Result;
use image::codecs::jpeg::JpegDecoder;
use image::{imageops, DynamicImage, ImageDecoder};

/// Every frame is shrunk to this size before comparing.
/// 64x48 = 3072 pixels instead of 345,600 for 720x480: ~100x less work,
/// and shrinking also blurs away camera noise.
pub const SMALL_W: u32 = 64;
pub const SMALL_H: u32 = 48;

/// Decode a JPEG into a small greyscale picture.
/// Returns (small grey pixels, original width, original height).
pub fn small_gray(jpeg: &[u8]) -> Result<(Vec<u8>, u32, u32)> {
    let mut dec = JpegDecoder::new(jpeg)?;
    let (w, h) = dec.dimensions();
    // JPEG trick: the decoder can skip detail and decode at 1/2, 1/4 or 1/8
    // size directly. Much faster than decoding full size and shrinking.
    dec.scale((SMALL_W * 2) as u16, (SMALL_H * 2) as u16)?;
    let img = DynamicImage::from_decoder(dec)?.to_luma8();
    let small = imageops::resize(&img, SMALL_W, SMALL_H, imageops::FilterType::Triangle);
    Ok((small.into_raw(), w, h))
}

pub struct ObjectDetector {
    background: Option<Vec<f32>>,
    pixel_threshold: u8,
    percent: f64,
    need_frames: u32,
    hits: u32,
    warmup: u32,
    visible: bool,
    pub last_score: f64,
}

impl ObjectDetector {
    pub fn new(pixel_threshold: u8, percent: f64, need_frames: u32) -> Self {
        ObjectDetector {
            background: None,
            pixel_threshold,
            percent,
            need_frames,
            hits: 0,
            warmup: 15, // ignore the first frames while the camera adjusts exposure
            visible: false,
            last_score: 0.0,
        }
    }

    /// Feed one small grey frame. Returns true while foreground is present.
    pub fn update(&mut self, gray: &[u8]) -> bool {
        const BACKGROUND_RATE: f32 = 0.005;
        const EXIT_RATIO: f64 = 0.5;

        if self.background.as_ref().map(|b| b.len()) != Some(gray.len()) {
            self.background = Some(gray.iter().map(|&p| p as f32).collect());
            self.last_score = 0.0;
            return false;
        }

        let background = self
            .background
            .as_mut()
            .expect("background initialized above");
        let mut changed = 0;
        for (bg, &pixel) in background.iter_mut().zip(gray) {
            let foreground = (*bg - pixel as f32).abs() > self.pixel_threshold as f32;
            if foreground {
                changed += 1;
            }
            // Slowly absorb persistent scene changes so stationary objects do
            // not keep the camera in an event forever.
            *bg += BACKGROUND_RATE * (pixel as f32 - *bg);
        }
        let score = changed as f64 * 100.0 / gray.len() as f64;
        self.last_score = score;

        if self.warmup > 0 {
            self.warmup -= 1;
            return false;
        }

        // Keep an event active with a lower threshold than the one required
        // to start it, preventing the foreground edge from flickering.
        if self.visible {
            if score < self.percent * EXIT_RATIO {
                self.hits = 0;
                self.visible = false;
            }
            return self.visible;
        }

        // Require several frames in a row to filter one-frame glitches.
        if score >= self.percent {
            self.hits = (self.hits + 1).min(self.need_frames);
        } else {
            self.hits = 0;
        }
        self.visible = self.hits >= self.need_frames;
        self.visible
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_new_foreground_and_ignores_initial_scene() {
        let mut d = ObjectDetector::new(25, 1.5, 2);
        let still = vec![100u8; 3072];
        for _ in 0..20 {
            assert!(!d.update(&still));
        }

        let mut foreground = still.clone();
        foreground.iter_mut().take(300).for_each(|p| *p = 200);
        assert!(!d.update(&foreground));
        assert!(d.update(&foreground));
        assert!(d.update(&foreground));
    }

    #[test]
    fn eventually_adapts_to_a_persistent_foreground() {
        let mut d = ObjectDetector::new(25, 1.5, 2);
        let still = vec![100u8; 3072];
        for _ in 0..20 {
            d.update(&still);
        }

        let mut foreground = still.clone();
        foreground.iter_mut().take(300).for_each(|p| *p = 200);
        for _ in 0..2 {
            d.update(&foreground);
        }
        assert!(d.visible);

        for _ in 0..1000 {
            d.update(&foreground);
        }
        assert!(!d.visible);
    }
}
