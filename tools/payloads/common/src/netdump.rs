//! Frame format of the network flash backup.
//!
//! The board connects to the host over TCP and sends a sequence of frames.
//! Every frame is a 16-byte header followed by its payload:
//!
//! | Offset | Size | Field |
//! | --- | --- | --- |
//! | 0 | 4 | [`MAGIC`] |
//! | 4 | 4 | frame type, [`FrameType`] |
//! | 8 | 4 | payload length |
//! | 12 | 4 | CRC-32 of the payload |
//!
//! All integers are little-endian. TCP already protects the transfer; the
//! per-frame CRC and the per-partition SHA-256 check the whole path, from the
//! buffer the board read to the file the host wrote.

/// `SFUB` in memory order.
pub const MAGIC: u32 = u32::from_le_bytes(*b"SFUB");
pub const HEADER_LEN: usize = 16;
/// Largest payload a receiver must accept.
pub const MAX_PAYLOAD: usize = 8 + 128 * 1024;
/// Data bytes per [`FrameType::Data`] frame sent by the board.
pub const CHUNK: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum FrameType {
    /// Free text: tool version and kernel identification.
    Hello = 1,
    /// `index, size, erasesize, writesize, oobsize, mtd_type, offset, name...`
    /// (seven u32 then the name bytes). `offset` is `u32::MAX` when unknown.
    PartBegin = 2,
    /// `index, offset, data...`
    Data = 3,
    /// `index, offset`: the erase block at `offset` is marked bad.
    BadBlock = 4,
    /// `index, offset, length, corrected, failed`: the read of this range
    /// increased the ECC counters of the device by these amounts.
    Ecc = 5,
    /// `index, offset, length, errno`: the read of this range failed; the
    /// range is absent from the backup.
    ReadError = 6,
    /// `index, size, crc32, sha256[32]` of the bytes sent for the partition,
    /// in offset order.
    PartEnd = 7,
    /// End of the backup: `partitions`.
    End = 8,
}

impl FrameType {
    pub fn from_u32(v: u32) -> Option<Self> {
        Some(match v {
            1 => Self::Hello,
            2 => Self::PartBegin,
            3 => Self::Data,
            4 => Self::BadBlock,
            5 => Self::Ecc,
            6 => Self::ReadError,
            7 => Self::PartEnd,
            8 => Self::End,
            _ => return None,
        })
    }
}

/// Builds a frame header.
pub fn header(t: FrameType, payload: &[u8]) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    h[0..4].copy_from_slice(&MAGIC.to_le_bytes());
    h[4..8].copy_from_slice(&(t as u32).to_le_bytes());
    h[8..12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    h[12..16].copy_from_slice(&crate::crc32::crc32(payload).to_le_bytes());
    h
}

/// Builds a header for a payload given in two parts (fixed fields, then
/// data), without copying them together.
pub fn header2(t: FrameType, a: &[u8], b: &[u8]) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    let mut c = crate::crc32::Crc32::new();
    c.update(a);
    c.update(b);
    h[0..4].copy_from_slice(&MAGIC.to_le_bytes());
    h[4..8].copy_from_slice(&(t as u32).to_le_bytes());
    h[8..12].copy_from_slice(&((a.len() + b.len()) as u32).to_le_bytes());
    h[12..16].copy_from_slice(&c.finish().to_le_bytes());
    h
}

/// A decoded header: type (raw), payload length, payload CRC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub frame_type: u32,
    pub len: u32,
    pub crc: u32,
}

pub fn parse_header(h: &[u8; HEADER_LEN]) -> Option<Header> {
    let w = |i: usize| u32::from_le_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]);
    if w(0) != MAGIC {
        return None;
    }
    Some(Header { frame_type: w(4), len: w(8), crc: w(12) })
}

/// Little-endian u32 at word index `i` of a payload.
pub fn word(p: &[u8], i: usize) -> Option<u32> {
    let b = p.get(4 * i..4 * i + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_round_trip() {
        let p = [1u8, 2, 3, 4, 5];
        let h = header(FrameType::Data, &p);
        let d = parse_header(&h).unwrap();
        assert_eq!(d.frame_type, 3);
        assert_eq!(d.len, 5);
        assert_eq!(d.crc, crate::crc32::crc32(&p));
        assert_eq!(header2(FrameType::Data, &p[..2], &p[2..]), h);
        assert_eq!(FrameType::from_u32(7), Some(FrameType::PartEnd));
    }
}
