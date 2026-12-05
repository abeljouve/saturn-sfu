//! Line format of the serial memory dump.
//!
//! Every record is one line of printable ASCII:
//!
//! ```text
//! <body> <crc>\r\n
//! ```
//!
//! where `<crc>` is the CRC-32 of the bytes of `<body>`, in eight lower-case
//! hexadecimal digits. A record whose CRC does not match is discarded by the
//! receiver, which then knows the range it covered is missing. Records can be
//! mixed with any other console output: the receiver only considers lines
//! whose body starts with one of the record markers below and whose CRC is
//! right.
//!
//! | Body | Meaning |
//! | --- | --- |
//! | `#R <start> <len>` | a range starts |
//! | `:<addr> <hex bytes>` | up to [`LINE_BYTES`] bytes read at `<addr>` |
//! | `!<addr> <len> <cause> <epc>` | `<len>` bytes at `<addr>` could not be read: the read raised an exception |
//! | `#E <start> <len> <crc> <bad>` | a range ends; `<crc>` is the CRC-32 of the readable bytes of the range in address order, `<bad>` the number of unreadable bytes |
//! | `#A <addr>` | the dump was interrupted from the console before `<addr>` |
//!
//! Numbers are hexadecimal, eight digits. Bytes are in memory order: a word
//! read at `<addr>` is printed as the four bytes at `<addr>`..`<addr>+3`, so
//! on this little-endian CPU the word `0x0080a820` prints as `20a88000`.

use crate::crc32::crc32;
use crate::{HEX, hex_val};

/// Bytes per data line.
pub const LINE_BYTES: usize = 32;

/// Longest record, terminator included.
pub const MAX_LINE: usize = 1 + 8 + 1 + 2 * LINE_BYTES + 1 + 8 + 2;

/// A record, decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record<'a> {
    RangeStart { start: u32, len: u32 },
    /// `data` is the hexadecimal text; use [`decode_hex`] to get the bytes.
    Data { addr: u32, hex: &'a [u8] },
    Unreadable { addr: u32, len: u32, cause: u32, epc: u32 },
    RangeEnd { start: u32, len: u32, crc: u32, bad: u32 },
    Aborted { addr: u32 },
}

/// Writer of records into a caller-supplied line buffer.
pub struct LineBuf {
    buf: [u8; MAX_LINE],
    len: usize,
}

impl LineBuf {
    pub const fn new() -> Self {
        LineBuf { buf: [0; MAX_LINE], len: 0 }
    }

    fn push(&mut self, c: u8) {
        self.buf[self.len] = c;
        self.len += 1;
    }

    fn hex32(&mut self, v: u32) {
        for i in (0..8).rev() {
            self.push(HEX[((v >> (4 * i)) & 15) as usize]);
        }
    }

    fn finish(&mut self) -> &[u8] {
        let crc = crc32(&self.buf[..self.len]);
        self.push(b' ');
        self.hex32(crc);
        self.push(b'\r');
        self.push(b'\n');
        &self.buf[..self.len]
    }

    pub fn range_start(&mut self, start: u32, len: u32) -> &[u8] {
        self.len = 0;
        self.push(b'#');
        self.push(b'R');
        self.push(b' ');
        self.hex32(start);
        self.push(b' ');
        self.hex32(len);
        self.finish()
    }

    /// `data` must not exceed [`LINE_BYTES`].
    pub fn data(&mut self, addr: u32, data: &[u8]) -> &[u8] {
        self.len = 0;
        self.push(b':');
        self.hex32(addr);
        self.push(b' ');
        for &b in &data[..data.len().min(LINE_BYTES)] {
            self.push(HEX[(b >> 4) as usize]);
            self.push(HEX[(b & 15) as usize]);
        }
        self.finish()
    }

    pub fn unreadable(&mut self, addr: u32, len: u32, cause: u32, epc: u32) -> &[u8] {
        self.len = 0;
        self.push(b'!');
        self.hex32(addr);
        for v in [len, cause, epc] {
            self.push(b' ');
            self.hex32(v);
        }
        self.finish()
    }

    pub fn range_end(&mut self, start: u32, len: u32, crc: u32, bad: u32) -> &[u8] {
        self.len = 0;
        self.push(b'#');
        self.push(b'E');
        for v in [start, len, crc, bad] {
            self.push(b' ');
            self.hex32(v);
        }
        self.finish()
    }

    pub fn aborted(&mut self, addr: u32) -> &[u8] {
        self.len = 0;
        self.push(b'#');
        self.push(b'A');
        self.push(b' ');
        self.hex32(addr);
        self.finish()
    }
}

impl Default for LineBuf {
    fn default() -> Self {
        Self::new()
    }
}

fn h32(s: &[u8]) -> Option<u32> {
    if s.len() != 8 {
        return None;
    }
    let mut v = 0u32;
    for &c in s {
        v = (v << 4) | hex_val(c)? as u32;
    }
    Some(v)
}

/// Splits `s` on single spaces into exactly `N` fields.
fn fields<const N: usize>(s: &[u8]) -> Option<[&[u8]; N]> {
    let mut out: [&[u8]; N] = [&[]; N];
    let mut it = s.split(|&c| c == b' ');
    for slot in out.iter_mut() {
        *slot = it.next()?;
    }
    if it.next().is_some() {
        return None;
    }
    Some(out)
}

/// Decodes one line. Leading noise before the record marker (for instance a
/// console prompt or a stray character) is skipped; the terminator may be
/// `\n`, `\r\n` or absent. Returns `None` for anything that is not a record
/// with a correct CRC.
pub fn parse_line(line: &[u8]) -> Option<Record<'_>> {
    let mut line = line;
    while let [rest @ .., b'\r' | b'\n'] = line {
        line = rest;
    }
    // The record starts at one of the marker characters; console noise
    // before it may itself contain one (`Oscar# `), so try each.
    let mut from = 0;
    loop {
        let start = from + line[from..].iter().position(|&c| c == b':' || c == b'!' || c == b'#')?;
        if let Some(r) = parse_body(&line[start..]) {
            return Some(r);
        }
        from = start + 1;
    }
}

fn parse_body(line: &[u8]) -> Option<Record<'_>> {
    if line.len() < 10 || line[line.len() - 9] != b' ' {
        return None;
    }
    let (body, crc) = line.split_at(line.len() - 9);
    if h32(&crc[1..])? != crc32(body) {
        return None;
    }
    match body {
        [b':', rest @ ..] => {
            let [a, hex] = fields::<2>(rest)?;
            if hex.len() % 2 != 0 || hex.len() > 2 * LINE_BYTES || hex.is_empty() {
                return None;
            }
            if hex.iter().any(|&c| hex_val(c).is_none()) {
                return None;
            }
            Some(Record::Data { addr: h32(a)?, hex })
        }
        [b'!', rest @ ..] => {
            let [a, l, c, e] = fields::<4>(rest)?;
            Some(Record::Unreadable { addr: h32(a)?, len: h32(l)?, cause: h32(c)?, epc: h32(e)? })
        }
        [b'#', b'R', b' ', rest @ ..] => {
            let [s, l] = fields::<2>(rest)?;
            Some(Record::RangeStart { start: h32(s)?, len: h32(l)? })
        }
        [b'#', b'E', b' ', rest @ ..] => {
            let [s, l, c, b] = fields::<4>(rest)?;
            Some(Record::RangeEnd { start: h32(s)?, len: h32(l)?, crc: h32(c)?, bad: h32(b)? })
        }
        [b'#', b'A', b' ', rest @ ..] => {
            let [a] = fields::<1>(rest)?;
            Some(Record::Aborted { addr: h32(a)? })
        }
        _ => None,
    }
}

/// Decodes the hexadecimal text of a data record into `out`; returns the
/// number of bytes.
pub fn decode_hex(hex: &[u8], out: &mut [u8; LINE_BYTES]) -> usize {
    let n = hex.len() / 2;
    for i in 0..n {
        out[i] = (hex_val(hex[2 * i]).unwrap_or(0) << 4) | hex_val(hex[2 * i + 1]).unwrap_or(0);
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut lb = LineBuf::new();
        let data: [u8; 32] = core::array::from_fn(|i| i as u8 * 7);
        let line = lb.data(0xbfc0_0020, &data).to_vec();
        match parse_line(&line).unwrap() {
            Record::Data { addr, hex } => {
                assert_eq!(addr, 0xbfc0_0020);
                let mut out = [0u8; LINE_BYTES];
                assert_eq!(decode_hex(hex, &mut out), 32);
                assert_eq!(out, data);
            }
            r => panic!("{r:?}"),
        }
        let l = lb.range_end(1, 2, 3, 4).to_vec();
        assert_eq!(parse_line(&l), Some(Record::RangeEnd { start: 1, len: 2, crc: 3, bad: 4 }));
        let l = lb.unreadable(0x10, 0x20, 0x1c, 0xa203_0100).to_vec();
        assert_eq!(parse_line(&l), Some(Record::Unreadable { addr: 0x10, len: 0x20, cause: 0x1c, epc: 0xa203_0100 }));
        let l = lb.aborted(0x40).to_vec();
        assert_eq!(parse_line(&l), Some(Record::Aborted { addr: 0x40 }));
    }

    #[test]
    fn corruption_is_rejected() {
        let mut lb = LineBuf::new();
        let line = lb.data(0x1000, &[1, 2, 3, 4]).to_vec();
        for i in 0..line.len() - 2 {
            for bit in 0..7 {
                let mut bad = line.clone();
                bad[i] ^= 1 << bit;
                if let Some(r) = parse_line(&bad) {
                    // A case flip of a hexadecimal letter of the CRC keeps
                    // its value: the record is unchanged, which is fine.
                    assert_eq!(Some(r.clone()), parse_line(&line), "corrupted line accepted at {i}/{bit}: {r:?}");
                }
            }
        }
        // Prefix noise is tolerated.
        let mut noisy = b"Oscar# ".to_vec();
        noisy.extend_from_slice(&line);
        assert!(parse_line(&noisy).is_some());
    }
}
