// SPDX-License-Identifier: GPL-2.0-or-later

use super::header_len;

fn eth(tag: bool, kind: u16) -> Vec<u8> {
    let mut f = vec![0u8; 12];
    if tag {
        f.extend([0x81, 0x00, 0x03, 0x44]);
    }
    f.extend(kind.to_be_bytes());
    f
}

fn ip4(proto: u8, options: usize, fragment: u16) -> Vec<u8> {
    let mut h = vec![0u8; 20 + options];
    h[0] = 0x45 + (options / 4) as u8;
    h[6..8].copy_from_slice(&fragment.to_be_bytes());
    h[9] = proto;
    h
}

fn ip6(proto: u8) -> Vec<u8> {
    let mut h = vec![0u8; 40];
    h[0] = 0x60;
    h[6] = proto;
    h
}

fn tcp(options: usize) -> Vec<u8> {
    let mut h = vec![0u8; 20 + options];
    h[12] = ((5 + options / 4) << 4) as u8;
    h
}

fn frame(parts: &[Vec<u8>]) -> (Vec<u8>, usize) {
    let mut f = parts.concat();
    let n = f.len();
    f.resize(128, 0xff);
    (f, n)
}

#[test]
fn streams() {
    for parts in [
        vec![eth(false, 0x0800), ip4(6, 0, 0x4000), tcp(12)],
        vec![eth(true, 0x0800), ip4(6, 8, 0), tcp(0)],
        vec![eth(false, 0x86dd), ip6(6), tcp(12)],
        vec![eth(true, 0x86dd), ip6(17), vec![0; 8]],
        vec![eth(true, 0x86dd), ip6(4), ip4(6, 0, 0), tcp(12)],
        vec![eth(false, 0x0800), ip4(41, 0, 0), ip6(17), vec![0; 8]],
    ] {
        let (f, n) = frame(&parts);
        assert_eq!(header_len(&f), Some(n));
    }
}

#[test]
fn others() {
    // ARP, an extension header, fragments, a tunnel in a tunnel in a tunnel.
    for parts in [
        vec![eth(false, 0x0806)],
        vec![eth(true, 0x8809)],
        vec![eth(false, 0x86dd), ip6(44)],
        vec![eth(false, 0x0800), ip4(6, 0, 0x2000), tcp(0)],
        vec![eth(false, 0x0800), ip4(17, 0, 0x00b9)],
        vec![eth(false, 0x86dd), ip6(41), ip6(4), ip4(6, 0, 0), tcp(0)],
    ] {
        assert_eq!(header_len(&frame(&parts).0), None);
    }
    let mut short_ihl = ip4(6, 0, 0);
    short_ihl[0] = 0x44;
    assert_eq!(header_len(&frame(&[eth(false, 0x0800), short_ihl, tcp(0)]).0), None);
}

#[test]
fn never_beyond_the_bytes_given() {
    let (f, n) = frame(&[eth(true, 0x86dd), ip6(4), ip4(6, 0, 0), tcp(40)]);
    for cut in 0..f.len() {
        match header_len(&f[..cut]) {
            Some(len) => assert!(len == n && len <= cut),
            None => assert!(cut < n),
        }
    }
    // Whatever the bytes are.
    let mut x = 1u32;
    for _ in 0..200_000 {
        let b: Vec<u8> = (0..64)
            .map(|_| {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (x >> 16) as u8
            })
            .collect();
        for kind in [[0x08, 0x00], [0x86, 0xdd]] {
            let mut b = b.clone();
            b[12..14].copy_from_slice(&kind);
            assert!(header_len(&b).is_none_or(|n| n <= b.len()));
        }
    }
}
