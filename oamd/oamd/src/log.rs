//! Logging to standard error.
//!
//! Each line carries the time since the daemon started, never the time of
//! day: a log can be shared without telling when it was taken.

use onu_oam::event::Level;
use std::time::Instant;

#[derive(Clone, Copy, Debug)]
pub struct Logger {
    start: Instant,
    level: Level,
    /// Dump every frame received and sent.
    pub frames: bool,
}

impl Logger {
    pub fn new(level: Level, frames: bool) -> Self {
        Self { start: Instant::now(), level, frames }
    }

    /// Milliseconds since the logger was created: the daemon's clock.
    pub fn now_ms(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    pub fn log(&self, level: Level, message: &str) {
        if level < self.level {
            return;
        }
        let tag = match level {
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warning => "warning",
        };
        let ms = self.now_ms();
        eprintln!("[{:6}.{:03}] {tag}: {message}", ms / 1000, ms % 1000);
    }

    pub fn debug(&self, message: &str) {
        self.log(Level::Debug, message);
    }

    pub fn info(&self, message: &str) {
        self.log(Level::Info, message);
    }

    pub fn warning(&self, message: &str) {
        self.log(Level::Warning, message);
    }
}

/// A frame as hexadecimal text. The key of a Key Exchange message is never
/// printed.
pub fn dump(frame: &[u8]) -> String {
    use std::fmt::Write;
    const KEY_EXCHANGE: [u8; 5] = [0xFE, 0x00, 0x10, 0x00, 0x08];
    let shown = if frame.get(17..22) == Some(&KEY_EXCHANGE[..]) { &frame[..frame.len().min(24)] } else { frame };
    let mut text = String::with_capacity(2 * shown.len() + 32);
    for b in shown {
        let _ = write!(text, "{b:02x}");
    }
    if shown.len() < frame.len() {
        let _ = write!(text, " <{} bytes withheld>", frame.len() - shown.len());
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpoe_oam::MacAddr;
    use dpoe_oam::dpoe::key::KeyExchange;
    use dpoe_oam::pdu::Flags;

    #[test]
    fn a_key_is_never_dumped() {
        let onu = MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0x01]);
        let frame = KeyExchange { key_number: 1, key: vec![0xAB; 16] }.frame(onu, Flags::STABLE).unwrap();
        let text = dump(&frame);
        assert!(!text.contains("abab"), "{text}");
        assert!(text.ends_with("<36 bytes withheld>"), "{text}");
        // The key number and the key length are shown.
        assert!(text.contains("fe001000080110 "), "{text}");
    }

    #[test]
    fn other_frames_are_dumped_whole() {
        assert_eq!(dump(&[0x01, 0x80, 0xC2]), "0180c2");
        assert_eq!(dump(&[]), "");
    }
}
