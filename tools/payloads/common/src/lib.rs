//! Wire formats shared by the on-board payloads and the host tool.
//!
//! `no_std` and allocation-free, so that the same code runs on the board
//! (bare metal and Linux user space) and on the host.
//!
//! - [`crc32`]: CRC-32/ISO-HDLC, the CRC of zlib, Ethernet and of the U-Boot
//!   `crc32` command, so a range can be cross-checked at the U-Boot prompt.
//! - [`sha256`]: SHA-256, for whole partitions of the network flash backup.
//! - [`dumpline`]: the line format of the serial memory dump.
//! - [`netdump`]: the frame format of the network flash backup.

#![cfg_attr(not(test), no_std)]

pub mod crc32;
pub mod dumpline;
pub mod netdump;
pub mod sha256;

/// Lower-case hexadecimal digits.
pub const HEX: &[u8; 16] = b"0123456789abcdef";

/// Value of an ASCII hexadecimal digit, either case.
pub const fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Parses a hexadecimal number, with or without a `0x` prefix. Rejects empty
/// strings, other characters and values that do not fit in 32 bits.
pub fn parse_hex_u32(s: &[u8]) -> Option<u32> {
    let s = match s {
        [b'0', b'x' | b'X', rest @ ..] => rest,
        _ => s,
    };
    if s.is_empty() || s.len() > 8 {
        return None;
    }
    let mut v: u32 = 0;
    for &c in s {
        v = (v << 4) | hex_val(c)? as u32;
    }
    Some(v)
}

/// Whether the physical address `phys` lies in a memory that must be read
/// one byte at a time. The data area of the one-time-programmable memory is
/// addressed by byte: a wider read returns the addressed byte on every byte
/// lane, not the bytes that follow it.
pub const fn byte_wide(phys: u32) -> bool {
    phys >= 0x1a00_0000 && phys < 0x1a00_0800
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_wide_ranges() {
        assert!(byte_wide(0x1a00_0000) && byte_wide(0x1a00_07ff));
        assert!(!byte_wide(0x1a00_0800) && !byte_wide(0x19ff_ffff) && !byte_wide(0x1807_fc00));
    }

    #[test]
    fn hex_parsing() {
        assert_eq!(parse_hex_u32(b"0xBFC00000"), Some(0xbfc0_0000));
        assert_eq!(parse_hex_u32(b"a2000000"), Some(0xa200_0000));
        assert_eq!(parse_hex_u32(b""), None);
        assert_eq!(parse_hex_u32(b"0x"), None);
        assert_eq!(parse_hex_u32(b"123456789"), None);
        assert_eq!(parse_hex_u32(b"12g"), None);
    }
}
