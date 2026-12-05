//! Just enough DER (ASN.1 distinguished encoding rules) to read and write the
//! X.509 certificates of a Trusted Firmware-A firmware image package.
//!
//! Only definite-length, low-tag-number encodings appear in these
//! certificates, which is all this module handles. The reader is
//! bounds-checked; the writer emits the shortest length encoding, as DER
//! requires.

use crate::bail;
use crate::error::{Error, Result};

// Universal tags, plus the context-specific constructed tags used by X.509.
pub const BOOLEAN: u8 = 0x01;
pub const INTEGER: u8 = 0x02;
pub const BIT_STRING: u8 = 0x03;
pub const OCTET_STRING: u8 = 0x04;
pub const NULL: u8 = 0x05;
pub const OID: u8 = 0x06;
pub const UTF8_STRING: u8 = 0x0c;
pub const UTC_TIME: u8 = 0x17;
pub const SEQUENCE: u8 = 0x30;
pub const SET: u8 = 0x31;
/// Context-specific, constructed, tag number `n` (`[n]`).
pub const fn context(n: u8) -> u8 {
    0xa0 | n
}

/// One tag-length-value triple, borrowing the buffer it was read from.
#[derive(Debug, Clone, Copy)]
pub struct Tlv<'a> {
    pub tag: u8,
    /// Value bytes, without the tag and length.
    pub value: &'a [u8],
    /// Tag, length and value together, as they appear in the buffer.
    pub der: &'a [u8],
}

impl<'a> Tlv<'a> {
    /// Reads the triple at the start of `buf`.
    pub fn parse(buf: &'a [u8]) -> Result<Tlv<'a>> {
        let (tlv, rest) = Tlv::take(buf)?;
        if !rest.is_empty() {
            bail!("{} trailing bytes after a DER value", rest.len());
        }
        Ok(tlv)
    }

    /// Reads the triple at the start of `buf` and returns the bytes left over.
    pub fn take(buf: &'a [u8]) -> Result<(Tlv<'a>, &'a [u8])> {
        let &tag = buf.first().ok_or_else(|| Error::new("empty DER value"))?;
        if tag & 0x1f == 0x1f {
            bail!("high-tag-number DER tags are not supported");
        }
        let &first = buf
            .get(1)
            .ok_or_else(|| Error::new("truncated DER length"))?;
        let (len, header) = if first < 0x80 {
            (first as usize, 2)
        } else {
            let count = (first & 0x7f) as usize;
            if count == 0 || count > 4 {
                bail!("unsupported DER length of {count} bytes");
            }
            let mut len = 0usize;
            for i in 0..count {
                let &b = buf
                    .get(2 + i)
                    .ok_or_else(|| Error::new("truncated DER length"))?;
                len = (len << 8) | b as usize;
            }
            if len < 0x80 {
                bail!("DER length {len} is not in its shortest form");
            }
            (len, 2 + count)
        };
        let end = header
            .checked_add(len)
            .filter(|&e| e <= buf.len())
            .ok_or_else(|| Error::new("DER value runs past the end of the buffer"))?;
        Ok((
            Tlv {
                tag,
                value: &buf[header..end],
                der: &buf[..end],
            },
            &buf[end..],
        ))
    }

    /// Requires the tag to be `tag`, then returns the value.
    pub fn expect(&self, tag: u8) -> Result<&'a [u8]> {
        if self.tag != tag {
            bail!("expected DER tag 0x{tag:02x}, found 0x{:02x}", self.tag);
        }
        Ok(self.value)
    }

    /// Splits the value into its child triples.
    pub fn children(&self) -> Result<Vec<Tlv<'a>>> {
        let mut rest = self.value;
        let mut out = Vec::new();
        while !rest.is_empty() {
            let (tlv, tail) = Tlv::take(rest)?;
            out.push(tlv);
            rest = tail;
        }
        Ok(out)
    }

    /// Children, requiring the tag of this value to be `tag` first.
    pub fn children_of(&self, tag: u8) -> Result<Vec<Tlv<'a>>> {
        self.expect(tag)?;
        self.children()
    }
}

/// Encodes a tag, a length and a body into a DER triple.
pub fn encode(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 4);
    out.push(tag);
    let len = body.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let first = bytes
            .iter()
            .position(|&b| b != 0)
            .unwrap_or(bytes.len() - 1);
        let significant = &bytes[first..];
        out.push(0x80 | significant.len() as u8);
        out.extend_from_slice(significant);
    }
    out.extend_from_slice(body);
    out
}

/// Concatenates several DER triples, the common body of a SEQUENCE or SET.
pub fn concat(items: &[Vec<u8>]) -> Vec<u8> {
    items.iter().flatten().copied().collect()
}

pub fn sequence(items: &[Vec<u8>]) -> Vec<u8> {
    encode(SEQUENCE, &concat(items))
}

pub fn set(items: &[Vec<u8>]) -> Vec<u8> {
    encode(SET, &concat(items))
}

pub fn explicit(n: u8, body: &[u8]) -> Vec<u8> {
    encode(context(n), body)
}

pub fn boolean(value: bool) -> Vec<u8> {
    encode(BOOLEAN, &[if value { 0xff } else { 0x00 }])
}

pub fn null() -> Vec<u8> {
    encode(NULL, &[])
}

pub fn octet_string(body: &[u8]) -> Vec<u8> {
    encode(OCTET_STRING, body)
}

pub fn utf8_string(text: &str) -> Vec<u8> {
    encode(UTF8_STRING, text.as_bytes())
}

/// A BIT STRING with no unused bits, the only form these certificates use.
pub fn bit_string(body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(body.len() + 1);
    v.push(0);
    v.extend_from_slice(body);
    encode(BIT_STRING, &v)
}

/// A non-negative INTEGER from its big-endian magnitude, with the leading
/// zero that DER adds when the top bit would make the value look negative.
pub fn integer(magnitude: &[u8]) -> Vec<u8> {
    let first = magnitude
        .iter()
        .position(|&b| b != 0)
        .unwrap_or(magnitude.len());
    let trimmed = &magnitude[first.min(magnitude.len().saturating_sub(1))..];
    let mut body = Vec::with_capacity(trimmed.len() + 1);
    if trimmed.first().is_some_and(|&b| b & 0x80 != 0) {
        body.push(0);
    }
    body.extend_from_slice(trimmed);
    encode(INTEGER, &body)
}

/// Encodes a dotted object identifier.
pub fn oid(dotted: &str) -> Result<Vec<u8>> {
    let parts: Vec<u64> = dotted
        .split('.')
        .map(|p| {
            p.parse::<u64>()
                .map_err(|_| Error::new(format!("bad OID {dotted}")))
        })
        .collect::<Result<_>>()?;
    if parts.len() < 2 || parts[0] > 2 || (parts[0] < 2 && parts[1] >= 40) {
        bail!("bad OID {dotted}");
    }
    let mut body = vec![(parts[0] * 40 + parts[1]) as u8];
    for &value in &parts[2..] {
        let mut stack = [0u8; 10];
        let mut i = stack.len();
        i -= 1;
        stack[i] = (value & 0x7f) as u8;
        let mut v = value >> 7;
        while v != 0 {
            i -= 1;
            stack[i] = (v & 0x7f) as u8 | 0x80;
            v >>= 7;
        }
        body.extend_from_slice(&stack[i..]);
    }
    Ok(encode(OID, &body))
}

/// Decodes the body of an OID back to its dotted form.
pub fn oid_to_string(body: &[u8]) -> Result<String> {
    let &first = body.first().ok_or_else(|| Error::new("empty OID"))?;
    let (a, b) = if first < 80 {
        (first / 40, first % 40)
    } else {
        (2, first - 80)
    };
    let mut parts = vec![a.to_string(), b.to_string()];
    let mut value = 0u64;
    let mut pending = false;
    for &byte in &body[1..] {
        value = value
            .checked_shl(7)
            .map(|v| v | u64::from(byte & 0x7f))
            .ok_or_else(|| Error::new("OID arc overflow"))?;
        pending = true;
        if byte & 0x80 == 0 {
            parts.push(value.to_string());
            value = 0;
            pending = false;
        }
    }
    if pending {
        bail!("OID ends in the middle of an arc");
    }
    Ok(parts.join("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oid_decodes_back() {
        for dotted in [
            "1.2.840.113549.1.1.11",
            "1.3.6.1.4.1.4128.2100.1201",
            "2.5.29.14",
        ] {
            let encoded = oid(dotted).unwrap();
            assert_eq!(
                oid_to_string(Tlv::parse(&encoded).unwrap().value).unwrap(),
                dotted
            );
        }
    }

    #[test]
    fn reads_nested_values() {
        // SEQUENCE { INTEGER 1, OCTET STRING "ab" }
        let buf = sequence(&[integer(&[1]), octet_string(b"ab")]);
        let seq = Tlv::parse(&buf).unwrap();
        let items = seq.children_of(SEQUENCE).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].expect(INTEGER).unwrap(), &[1]);
        assert_eq!(items[1].expect(OCTET_STRING).unwrap(), b"ab");
    }

    #[test]
    fn long_form_lengths_round_trip() {
        let body = vec![0x41u8; 300];
        let der = octet_string(&body);
        assert_eq!(&der[..4], &[0x04, 0x82, 0x01, 0x2c]);
        assert_eq!(Tlv::parse(&der).unwrap().value, &body[..]);
    }

    #[test]
    fn integer_adds_sign_byte() {
        assert_eq!(integer(&[0x80]), vec![0x02, 0x02, 0x00, 0x80]);
        assert_eq!(integer(&[0x00, 0x7f]), vec![0x02, 0x01, 0x7f]);
        assert_eq!(integer(&[0x00]), vec![0x02, 0x01, 0x00]);
    }

    #[test]
    fn encodes_known_oids() {
        // sha256WithRSAEncryption and a TBBR extension OID.
        assert_eq!(
            oid("1.2.840.113549.1.1.11").unwrap(),
            vec![
                0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b
            ]
        );
        assert_eq!(
            oid("1.3.6.1.4.1.4128.2100.302").unwrap(),
            vec![
                0x06, 0x0b, 0x2b, 0x06, 0x01, 0x04, 0x01, 0xa0, 0x20, 0x90, 0x34, 0x82, 0x2e
            ]
        );
        assert_eq!(
            oid("1.3.6.1.4.1.4128.2100.1").unwrap(),
            vec![
                0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0xa0, 0x20, 0x90, 0x34, 0x01
            ]
        );
    }

    #[test]
    fn rejects_malformed_input() {
        assert!(Tlv::parse(&[0x30]).is_err());
        assert!(Tlv::parse(&[0x04, 0x05, 0x00]).is_err());
        assert!(Tlv::parse(&[0x04, 0x81, 0x01, 0x00]).is_err()); // non-minimal length
    }
}
