// SPDX-License-Identifier: GPL-2.0-or-later

//! Where the headers of a received frame end.
//!
//! The head of a frame is copied to memory where its addresses are aligned
//! and the rest stays in the buffer the hardware filled. The stack joins the
//! segments of a stream best when that rest is the payload and nothing else.

#[cfg(test)]
#[path = "frame_test.rs"]
mod tests;

const ETH_P_IP: u16 = 0x0800;
const ETH_P_IPV6: u16 = 0x86dd;
const ETH_P_8021Q: u16 = 0x8100;
const PROTO_IPIP: u8 = 4;
const PROTO_TCP: u8 = 6;
const PROTO_UDP: u8 = 17;
const PROTO_IPV6: u8 = 41;

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

/// The length of the headers of the Ethernet frame that starts with `b`, up to
/// those of TCP or UDP, through one VLAN tag and one IP tunnel. `None` when
/// they are something else or go beyond `b`.
pub(crate) fn header_len(b: &[u8]) -> Option<usize> {
    let mut at = 14;
    let mut kind = be16(b, 12)?;
    if kind == ETH_P_8021Q {
        kind = be16(b, 16)?;
        at = 18;
    }
    let mut v6 = match kind {
        ETH_P_IP => false,
        ETH_P_IPV6 => true,
        _ => return None,
    };
    for _ in 0..2 {
        let proto = if v6 {
            let proto = *b.get(at + 6)?;
            at += 40;
            proto
        } else {
            let ihl = usize::from(*b.get(at)? & 0xf) * 4;
            // A later fragment has no header of the next protocol.
            if ihl < 20 || be16(b, at + 6)? & 0x3fff != 0 {
                return None;
            }
            let proto = *b.get(at + 9)?;
            at += ihl;
            proto
        };
        let len = match proto {
            PROTO_TCP => at + usize::from(*b.get(at + 12)? >> 4) * 4,
            PROTO_UDP => at + 8,
            PROTO_IPIP => {
                v6 = false;
                continue;
            }
            PROTO_IPV6 => {
                v6 = true;
                continue;
            }
            _ => return None,
        };
        return (len <= b.len()).then_some(len);
    }
    None
}
