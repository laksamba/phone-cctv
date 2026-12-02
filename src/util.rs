//! Small helpers shared by every module.

use std::sync::atomic::{AtomicBool, Ordering};

/// Global "keep running" flag. Ctrl+C sets it to false and every
/// thread checks it in its loop, so the program shuts down cleanly.
pub static RUNNING: AtomicBool = AtomicBool::new(true);

pub fn running() -> bool {
    RUNNING.load(Ordering::Relaxed)
}

/// Print a log line with the current time and the module name.
#[macro_export]
macro_rules! log {
    ($tag:expr, $($arg:tt)*) => {
        println!("{} [{}] {}", chrono::Local::now().format("%H:%M:%S"), $tag, format!($($arg)*))
    };
}

/// Standard Base64 encoder (needed for HTTP Basic auth headers).
/// Base64 turns every 3 bytes (24 bits) into 4 characters of 6 bits each.
pub fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(T[(n >> 18 & 63) as usize] as char);
        out.push(T[(n >> 12 & 63) as usize] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6 & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[(n & 63) as usize] as char } else { '=' });
    }
    out
}

/// Compare two byte strings in constant time, so an attacker can't guess a
/// password one character at a time by measuring how fast we reply.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Only allow safe characters in names used for files and URLs.
/// This blocks tricks like "../../windows" (path traversal).
pub fn is_safe_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s != "."
        && s != ".."
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn base64_works() {
        assert_eq!(base64(b"admin:pass"), "YWRtaW46cGFzcw==");
        assert_eq!(base64(b"abc"), "YWJj");
        assert_eq!(base64(b"ab"), "YWI=");
    }
    #[test]
    fn safe_names() {
        assert!(is_safe_name("door_cam-1"));
        assert!(!is_safe_name(".."));
        assert!(!is_safe_name("a/b"));
        assert!(!is_safe_name("a\\b"));
    }
}
