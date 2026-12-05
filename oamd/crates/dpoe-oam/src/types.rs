//! Addresses and identifiers.

use core::fmt;

/// A 48-bit MAC address.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct MacAddr(pub [u8; 6]);

impl MacAddr {
    /// The slow-protocols multicast address OAMPDUs are sent to.
    pub const SLOW_PROTOCOLS: Self = Self([0x01, 0x80, 0xC2, 0x00, 0x00, 0x02]);
    /// The all-zero address: not an identity.
    pub const ZERO: Self = Self([0; 6]);

    /// The address in the 6 bytes at `at`, or `None` past the end of `frame`.
    pub fn read(frame: &[u8], at: usize) -> Option<Self> {
        let b = frame.get(at..at.checked_add(6)?)?;
        Some(Self([b[0], b[1], b[2], b[3], b[4], b[5]]))
    }

    pub const fn octets(&self) -> &[u8; 6] {
        &self.0
    }

    /// True for an individual (not group) address.
    pub const fn is_unicast(&self) -> bool {
        self.0[0] & 0x01 == 0
    }

    /// Parse six hexadecimal bytes separated by `:` or `-`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut out = [0u8; 6];
        parse_hex_groups(text, &mut out)?;
        Some(Self(out))
    }
}

impl fmt::Display for MacAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = &self.0;
        write!(f, "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", b[0], b[1], b[2], b[3], b[4], b[5])
    }
}

/// An organizationally unique identifier.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Oui(pub [u8; 3]);

impl Oui {
    /// The OUI in the 3 bytes at `at`, or `None` past the end of `frame`.
    pub fn read(frame: &[u8], at: usize) -> Option<Self> {
        let b = frame.get(at..at.checked_add(3)?)?;
        Some(Self([b[0], b[1], b[2]]))
    }

    /// Parse three hexadecimal bytes separated by `:` or `-`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut out = [0u8; 3];
        parse_hex_groups(text, &mut out)?;
        Some(Self(out))
    }
}

impl fmt::Display for Oui {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02X}-{:02X}-{:02X}", self.0[0], self.0[1], self.0[2])
    }
}

fn parse_hex_groups(text: &str, out: &mut [u8]) -> Option<()> {
    let mut groups = text.split([':', '-']);
    for slot in out.iter_mut() {
        let g = groups.next()?;
        if g.len() != 2 || !g.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        *slot = u8::from_str_radix(g, 16).ok()?;
    }
    groups.next().is_none().then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::ToString;

    #[test]
    fn mac_text_round_trip() {
        let m = MacAddr::parse("00:00:5E:00:53:01").unwrap();
        assert_eq!(m, MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0x01]));
        assert_eq!(m.to_string(), "00:00:5e:00:53:01");
        assert_eq!(MacAddr::parse("00-00-5e-00-53-01"), Some(m));
        assert!(m.is_unicast());
        assert!(!MacAddr::SLOW_PROTOCOLS.is_unicast());
    }

    #[test]
    fn mac_text_rejects_malformed_input() {
        for bad in
            ["", "00:00:5E:00:53", "00:00:5E:00:53:01:02", "00:00:5E:00:53:0", "00:00:5E:00:53:zz", "+0:00:5E:00:53:01"]
        {
            assert_eq!(MacAddr::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn oui_text_round_trip() {
        let o = Oui::parse("00-10-00").unwrap();
        assert_eq!(o, Oui([0x00, 0x10, 0x00]));
        assert_eq!(o.to_string(), "00-10-00");
        assert_eq!(Oui::parse("00-10"), None);
    }

    #[test]
    fn reads_are_bounded() {
        assert_eq!(MacAddr::read(&[0; 5], 0), None);
        assert_eq!(MacAddr::read(&[0; 8], 3), None);
        assert_eq!(MacAddr::read(&[0; 8], usize::MAX), None);
        assert_eq!(Oui::read(&[1, 2, 3], 0), Some(Oui([1, 2, 3])));
        assert_eq!(Oui::read(&[1, 2, 3], 1), None);
    }
}
