//! XMODEM-CRC sender, for the U-Boot `loadx <addr>` command.
//!
//! `loadx` prints a banner and then polls with `C` once per second. A `C`
//! inside the banner must not start the transfer: the real poll arrives
//! alone, after a quiet period, so only a `C` preceded by at least 150 ms of
//! silence counts.

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

const SOH: u8 = 0x01;
const EOT: u8 = 0x04;
const ACK: u8 = 0x06;
const NAK: u8 = 0x15;
const CAN: u8 = 0x18;
const POLL: u8 = b'C';
const BLOCK: usize = 128;
const RETRIES: usize = 10;
const QUIET: Duration = Duration::from_millis(150);

/// CRC-16/XMODEM.
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

/// A byte channel with a read timeout.
pub trait Link: Read + Write {
    fn set_timeout(&mut self, t: Duration) -> io::Result<()>;
}

impl Link for Box<dyn serialport::SerialPort> {
    fn set_timeout(&mut self, t: Duration) -> io::Result<()> {
        serialport::SerialPort::set_timeout(self.as_mut(), t).map_err(io::Error::other)
    }
}

fn read_byte(l: &mut dyn Link, t: Duration) -> Option<u8> {
    l.set_timeout(t).ok()?;
    let mut b = [0u8; 1];
    match l.read(&mut b) {
        Ok(1) => Some(b[0]),
        _ => None,
    }
}

/// Builds the frame of block `n` (1-based, wraps at 256).
pub fn frame(n: u8, chunk: &[u8]) -> [u8; 3 + BLOCK + 2] {
    let mut data = [0x1au8; BLOCK];
    data[..chunk.len()].copy_from_slice(chunk);
    let mut f = [0u8; 3 + BLOCK + 2];
    f[0] = SOH;
    f[1] = n;
    f[2] = !n;
    f[3..3 + BLOCK].copy_from_slice(&data);
    let c = crc16(&data);
    f[3 + BLOCK] = (c >> 8) as u8;
    f[4 + BLOCK] = c as u8;
    f
}

/// Sends `payload`. Bytes received before the transfer starts (the U-Boot
/// banner) are copied to `echo`.
pub fn send(l: &mut dyn Link, payload: &[u8], echo: &mut dyn Write) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut last = Instant::now();
    loop {
        if Instant::now() > deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "no XMODEM poll from the receiver (is loadx running?)"));
        }
        match read_byte(l, Duration::from_millis(50)) {
            Some(b) => {
                let quiet = last.elapsed();
                last = Instant::now();
                if b == POLL && quiet >= QUIET {
                    break;
                }
                echo.write_all(&[b])?;
            }
            None => {}
        }
    }
    let blocks = payload.len().div_ceil(BLOCK).max(1);
    let mut n: u8 = 1;
    for k in 0..blocks {
        let chunk = &payload[(k * BLOCK).min(payload.len())..((k + 1) * BLOCK).min(payload.len())];
        let f = frame(n, chunk);
        let mut tries = 0;
        loop {
            l.write_all(&f)?;
            l.flush()?;
            match read_byte(l, Duration::from_secs(10)) {
                Some(ACK) => break,
                Some(CAN) => return Err(io::Error::other("receiver cancelled the transfer")),
                // NAK, noise or silence: send the block again.
                Some(NAK) | Some(_) | None => {
                    tries += 1;
                    if tries >= RETRIES {
                        return Err(io::Error::other(format!("block {} not acknowledged", k + 1)));
                    }
                }
            }
        }
        n = n.wrapping_add(1);
    }
    for _ in 0..RETRIES {
        l.write_all(&[EOT])?;
        l.flush()?;
        if read_byte(l, Duration::from_secs(5)) == Some(ACK) {
            return Ok(());
        }
    }
    Err(io::Error::other("end of transfer not acknowledged"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// A receiver that polls, then checks and acknowledges each frame,
    /// NAKing the first copy of block 2.
    struct Rx {
        to_host: VecDeque<u8>,
        from_host: Vec<u8>,
        got: Vec<u8>,
        naked: bool,
        done: bool,
    }

    impl Read for Rx {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.to_host.pop_front() {
                Some(b) => {
                    buf[0] = b;
                    Ok(1)
                }
                None => {
                    std::thread::sleep(Duration::from_millis(1));
                    Err(io::ErrorKind::TimedOut.into())
                }
            }
        }
    }

    impl Write for Rx {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.from_host.extend_from_slice(b);
            loop {
                match self.from_host.first() {
                    Some(&EOT) => {
                        self.from_host.remove(0);
                        self.to_host.push_back(ACK);
                        self.done = true;
                    }
                    Some(&SOH) if self.from_host.len() >= 133 => {
                        let f: Vec<u8> = self.from_host.drain(..133).collect();
                        let ok = f[1] == !f[2] && crc16(&f[3..131]) == u16::from_be_bytes([f[131], f[132]]);
                        if f[1] == 2 && !self.naked {
                            self.naked = true;
                            self.to_host.push_back(NAK);
                        } else if ok {
                            self.got.extend_from_slice(&f[3..131]);
                            self.to_host.push_back(ACK);
                        } else {
                            self.to_host.push_back(NAK);
                        }
                    }
                    _ => break,
                }
            }
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Link for Rx {
        fn set_timeout(&mut self, _: Duration) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn transfer_with_a_retry() {
        let payload: Vec<u8> = (0..1000u32).map(|i| i as u8).collect();
        let rx = Rx {
            // A `C` inside the banner must not start the transfer.
            to_host: b"## Ready for binary (xmodem) download to 0xA2000000 at 115200 bps... (C)\r\n".iter().copied().collect(),
            from_host: Vec::new(),
            got: Vec::new(),
            naked: false,
            done: false,
        };
        let mut echo = Vec::new();
        // Feed: banner, then nothing for 200 ms, then the poll.
        let banner_len = rx.to_host.len();
        let mut l = Delayed { inner: rx, poll_after: banner_len, sent: 0, quiet_until: None };
        send(&mut l, &payload, &mut echo).unwrap();
        assert!(l.inner.done);
        assert_eq!(&l.inner.got[..1000], &payload[..]);
        assert!(l.inner.got[1000..].iter().all(|&b| b == 0x1a));
        assert!(String::from_utf8_lossy(&echo).contains("Ready for binary"));
    }

    /// Wraps the receiver to produce the poll after a quiet period.
    struct Delayed {
        inner: Rx,
        poll_after: usize,
        sent: usize,
        quiet_until: Option<Instant>,
    }

    impl Read for Delayed {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.sent == self.poll_after {
                let until = *self.quiet_until.get_or_insert(Instant::now() + Duration::from_millis(200));
                if Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(5));
                    return Err(io::ErrorKind::TimedOut.into());
                }
                self.sent += 1;
                buf[0] = POLL;
                return Ok(1);
            }
            let r = self.inner.read(buf);
            if let Ok(1) = r {
                if self.sent < self.poll_after {
                    self.sent += 1;
                }
            }
            r
        }
    }

    impl Write for Delayed {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.inner.write(b)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Link for Delayed {
        fn set_timeout(&mut self, _: Duration) -> io::Result<()> {
            Ok(())
        }
    }
}
