//! Bounds-checked accessors over byte slices.

use crate::bail;
use crate::error::Result;

/// Returns `buf[off..off + len]`, or an error when the range is out of bounds.
pub fn slice(buf: &[u8], off: usize, len: usize) -> Result<&[u8]> {
    match off.checked_add(len).and_then(|end| buf.get(off..end)) {
        Some(s) => Ok(s),
        None => bail!(
            "range 0x{off:x}+0x{len:x} is outside of a 0x{:x}-byte buffer",
            buf.len()
        ),
    }
}

fn array<const N: usize>(buf: &[u8], off: usize) -> Result<[u8; N]> {
    let mut out = [0u8; N];
    out.copy_from_slice(slice(buf, off, N)?);
    Ok(out)
}

pub fn be16(buf: &[u8], off: usize) -> Result<u16> {
    Ok(u16::from_be_bytes(array(buf, off)?))
}

pub fn be32(buf: &[u8], off: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(array(buf, off)?))
}

pub fn le32(buf: &[u8], off: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(array(buf, off)?))
}

pub fn le64(buf: &[u8], off: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(array(buf, off)?))
}

/// Decodes the bytes that precede the first NUL as text.
pub fn cstr(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// True when every byte is 0xFF, the state of erased flash.
pub fn is_blank(buf: &[u8]) -> bool {
    buf.iter().all(|&b| b == 0xff)
}

/// Length of the buffer once the trailing 0xFF bytes are removed.
pub fn used_len(buf: &[u8]) -> usize {
    buf.iter().rposition(|&b| b != 0xff).map_or(0, |p| p + 1)
}
