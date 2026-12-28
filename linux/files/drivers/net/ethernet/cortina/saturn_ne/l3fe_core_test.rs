// SPDX-License-Identifier: GPL-2.0-or-later

//! Host tests of the formats of the layer-3 engine.
//!
//! Run with `rustc --edition 2021 --test l3fe_core.rs`.
//!
//! The reference values are those of an independent implementation of the
//! same formats, the one whose entries were seen to route and translate
//! frames on a board: the first hash, the action `ACT_ROUTE_FINAL` and the
//! egress interface `IF_836_PORT5` are those of such an entry. The default
//! actions, the classifier results, the port profiles and the first two key
//! masks are the words the software in service writes.

extern crate std;

use super::*;

const MASK_WORDS_REF: [[u32; 7]; 5] = [
    [0xffffffff, 0x027fffff, 0xff3ff000, 0xffffffff, 0xfff8007f, 0xffffffff, 0xfdffffff],
    [0xffffffff, 0x027fffff, 0xff3ff002, 0xffffffff, 0xfff8007f, 0xffffffff, 0xfdffffff],
    [0xffffffff, 0x027fffff, 0xff3ff002, 0xffffffff, 0xffffffff, 0xffffffff, 0xfdffffff],
    // As the engine was seen to take it: with the three flag bits clear,
    // a frame with FIN, SYN or RST set leaves the entry alone.
    [0x000003f1, 0x027ff000, 0xff3fd402, 0xffffffff, 0xffffffff, 0xffffffff, 0xfdffffff],
    [0x000003f1, 0x027ff000, 0xff3fd402, 0xffffffff, 0xffffffff, 0xffffffff, 0xfcffffff],
];
// (mask, v6, dst, src, proto, sport, dport, signature, bucket, bucket of the wide table)
const HASHES: &[(u32, bool, [u8; 16], [u8; 16], u8, u16, u16, u32, u32, u32)] = &[
    (2, true, [32, 1, 13, 184, 240, 13, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1], [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, 0, 0, 0xeade2585, 34, 34),
    (2, true, [32, 1, 13, 184, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2], [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, 0, 0, 0xc2bb115d, 57, 57),
    (2, false, [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 10, 71, 2, 2], [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, 0, 0, 0x90af1cb3, 69, 5),
    (2, false, [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 198, 51, 100, 1], [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, 0, 0, 0x9f20931a, 115, 51),
    (3, true, [32, 1, 13, 184, 240, 13, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1], [32, 1, 13, 184, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2], 6, 40000, 5201, 0x6e188799, 70, 6),
    (3, true, [32, 1, 13, 184, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2], [32, 1, 13, 184, 240, 13, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1], 6, 5201, 40000, 0x1fda0ed4, 33, 33),
    (3, true, [32, 1, 13, 184, 240, 13, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1], [32, 1, 13, 184, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2], 17, 53124, 53, 0x4bfeaeff, 103, 39),
    (3, false, [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 198, 51, 100, 1], [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 192, 168, 101, 2], 6, 51234, 443, 0xdf90d6bb, 44, 44),
    (3, false, [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 198, 51, 100, 1], [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 192, 168, 101, 2], 17, 1, 65535, 0x9c13d2d1, 120, 56),
    (3, true, [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255], [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255], 255, 65535, 65535, 0xf5bc7ae7, 67, 3),
];
const ACT_ROUTE_GENERIC: [u32; 12] = [0x00580007, 0x40000000, 0x00000260, 0x00000000, 0x00200ae0, 0x00000f80, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000];
const ACT_ROUTE_CPU: [u32; 12] = [0x00500007, 0x40000000, 0x00000000, 0x00000000, 0x002020e0, 0x00000f80, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000];
const ACT_FLOW_ROUTE: [u32; 12] = [0x00380007, 0x40000000, 0x000000a0, 0x08c08000, 0xe0000c00, 0x00000003, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000];
const ACT_ROUTE_FINAL: [u32; 12] = [0x00380007, 0x40000000, 0x000000a0, 0x04c08000, 0xe0000800, 0x00000003, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000];
const ACT_NAPT_IF: [u32; 12] = [0xc41f3883, 0x001f2c01, 0x00000160, 0x81810000, 0xc0001801, 0x00000007, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000];
const ACT_SNAT_TUNNEL: [u32; 12] = [0x9600e20f, 0x00b0000f, 0x80000000, 0xc000c0c0, 0x00004015, 0x0000001f, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000];
const ACT_SNAT_PORT: [u32; 12] = [0xc41f3883, 0x001f2c01, 0x00000140, 0xb8010000, 0xe0000c02, 0x00000003, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000];
const ACT_FULL_V6: [u32; 12] = [0x00000000, 0x00000000, 0x00000000, 0x03800070, 0x00000000, 0x00000a04, 0x4c080000, 0x0000c000, 0x0000003e, 0x00000000, 0x00000000, 0x00000000];
const ACT_FULL_UP: [u32; 12] = [0x71020000, 0x00000002, 0xb00710a8, 0x0380007c, 0x00000000, 0x00000a04, 0x0c080000, 0x0000c00c, 0x0000003e, 0x00000000, 0x00000000, 0x00000000];
const ACT_FULL_DOWN: [u32; 12] = [0x00019045, 0x05432814, 0x00000006, 0x03800070, 0x00000000, 0x00000a04, 0x8c080000, 0x0000c000, 0x0000003e, 0x00000000, 0x00000000, 0x00000000];
const ACT_WIDE: [u32; 12] = [0x71079045, 0x05432816, 0xb007107e, 0x0580007c, 0x00000000, 0x00060604, 0x000300ae, 0x000000f8, 0x00000000, 0x00000000, 0x00000000, 0x00000000];
const ACT_TO_CPU: [u32; 12] = [0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x000020e0, 0x00000f8e, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000];
const ACT_KEEP: [u32; 12] = [0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000006, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000];
const CLS_WAN: [u32; 7] = [0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x19500000, 0x0ffc0000, 0x000003ff];
const CLS_LAN: [u32; 7] = [0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x18500000, 0x0ffc0000, 0x000003ff];
const CLS_LAN_VENDOR: [u32; 7] = [0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x18500000, 0x1ffc0000, 0x000003ff];
const PROFILES_REF: [[u32; 3]; 4] = [
    [0x00000000, 0x000003c0, 0x18100190],
    [0x00000000, 0x000007c0, 0x19180180],
    [0x00000000, 0x000003c0, 0x18100190],
    [0x00000000, 0x000003c0, 0x1a180190],
];
const IF_836: [u32; 3] = [0x00010000, 0x0020d100, 0x00000000];
const IF_836_PORT5: [u32; 3] = [0x00010000, 0x0020d100, 0x01600000];
const IF_101: [u32; 3] = [0x00010000, 0x00201940, 0x00000000];
const TUNNEL_REF: [u32; 10] = [0x20400001, 0x00000100, 0x00000000, 0xff000000, 0x010db8ff, 0x00000220, 0x00000000, 0x36000000, 0x010db808, 0x00000020];
const CLS_REMOVAL: [u32; 7] = [0x00000000, 0x60000000, 0x00001800, 0x00000000, 0x18500000, 0x2ffc2800, 0x000003ff];
const CLS_KEY_REMOVAL: [[u32; 11]; 2] = [
    [
        0xffffffff, 0x03ffffff, 0x00000012, 0x00000000, 0x41b00000, 0x00086dc0, 0x00001401,
        0x00000000, 0xf0000000, 0x10db8fff, 0x00390200,
    ],
    [
        0xfffffe08, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff,
        0xffffffff, 0x07ffffff, 0x00000000, 0x00000000,
    ],
];

const MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 0x02];
const ROUTER: [u8; 6] = [0x02, 0, 0, 0, 0, 0x01];

#[test]
fn key_masks() {
    for (i, m) in MASKS.iter().enumerate() {
        assert_eq!(m.words(), MASK_WORDS_REF[i], "mask {i}");
    }
}

#[test]
fn hashes() {
    for &(mask, v6, dst, src, proto, sport, dport, signature, bucket, wide) in HASHES {
        let t = Tuple { v6, dst, src, proto, sport, dport, port: 5 };
        assert_eq!(hash(mask, &t, false), Hash { signature, bucket }, "{t:?}");
        assert_eq!(hash(mask, &t, true), Hash { signature, bucket: wide }, "{t:?}");
    }
}

#[test]
fn route_mask_ignores_the_flow_fields() {
    let a = Tuple { v6: true, dst: HASHES[0].2, src: [0; 16], proto: 0, sport: 0, dport: 0, port: 5 };
    let b = Tuple { src: [9; 16], proto: 6, sport: 1, dport: 2, ..a };
    assert_eq!(hash(MASK_ROUTE, &a, false), hash(MASK_ROUTE, &b, false));
    assert_ne!(hash(MASK_FLOW, &a, false), hash(MASK_FLOW, &b, false));
}

#[test]
fn ipv4_address() {
    assert_eq!(v4([10, 71, 2, 2]), HASHES[2].2);
}

/// The layout of the driver without the upper part of an IPv6 source
/// address: the one the reference actions below were taken with.
const GROUPS_ROUTE_LOW: u32 = GROUPS_ROUTE & !GROUP_IP_SA_HI;

fn routed(egress_if: Option<u32>, exit: Exit) -> Rewrite {
    Rewrite { mac_da: Some(MAC), egress_if, ..Rewrite::to(exit) }
}

#[test]
fn actions() {
    assert_eq!(
        route_action(GROUPS_GENERIC, 2, &routed(Some(1), Exit::Port(5))),
        Ok(ACT_ROUTE_GENERIC)
    );
    assert_eq!(route_action(GROUPS_GENERIC, 2, &routed(None, Exit::Cpu(0x10))), Ok(ACT_ROUTE_CPU));
    // The layouts of the driver: the router as source, no destination.
    let from_router = |egress_if| Rewrite { mac_sa: Some(ROUTER), ..routed(egress_if, Exit::Port(5)) };
    assert_eq!(route_action(GROUPS_ROUTE_NARROW, 2, &from_router(Some(1))), Ok(ACT_ROUTE_FINAL));
    assert_eq!(route_action(GROUPS_ROUTE_NARROW, 3, &from_router(Some(2))), Ok(ACT_FLOW_ROUTE));
    assert_eq!(route_action(GROUPS_ROUTE_LOW, 3, &from_router(Some(1))), Ok(ACT_FULL_V6));
    let up = Rewrite {
        snat_ip: Some([203, 0, 113, 10]),
        snat_port: Some(40000),
        ..from_router(Some(48))
    };
    assert_eq!(route_action(GROUPS_ROUTE_LOW, 3, &up), Ok(ACT_FULL_UP));
    let down = Rewrite {
        dnat_ip: Some([192, 168, 101, 2]),
        dnat_port: Some(51234),
        ..from_router(Some(2))
    };
    assert_eq!(route_action(GROUPS_ROUTE_LOW, 3, &down), Ok(ACT_FULL_DOWN));
    let snat = Rewrite { snat_ip: Some([203, 0, 113, 7]), ..routed(Some(48), Exit::Port(5)) };
    assert_eq!(route_action(0xc2920, 2, &snat), Ok(ACT_SNAT_TUNNEL));
    let napt = Rewrite {
        snat_ip: Some([203, 0, 113, 7]),
        snat_port: Some(40001),
        ..routed(None, Exit::Port(5))
    };
    assert_eq!(route_action(0xc0924, 3, &napt), Ok(ACT_SNAT_PORT));
    let napt_if = Rewrite { egress_if: Some(48), ..napt };
    assert_eq!(route_action(0x82924, 3, &napt_if), Ok(ACT_NAPT_IF));
    let both = Rewrite {
        dnat_ip: Some([192, 168, 101, 2]),
        dnat_port: Some(51234),
        egress_if: Some(48),
        ..napt
    };
    assert_eq!(route_action(0xc292e, 3, &both), Ok(ACT_WIDE));
}

#[test]
fn action_sizes() {
    assert_eq!(action_bits(GROUPS_GENERIC), 187);
    assert_eq!(action_bits(GROUPS_ROUTE_LOW), 277);
    assert_eq!(action_bits(GROUPS_ROUTE), 374);
    assert_eq!(action_bits(GROUPS_ROUTE_NARROW), 177);
    assert_eq!(action_bits(0xc0924), 177);
    // Source address and port of an IPv4 flow, next hop and egress
    // interface fit the 192 bits of an action of the 2048-entry table once
    // the destination is left to the interface; the source address of the
    // frame on top of them does not.
    assert_eq!(action_bits(0xc2924), 197);
    assert_eq!(action_bits(0x82924), 178);
    assert_eq!(action_bits(0x82d24), 227);
    assert_eq!(GROUPS_ROUTE & GROUPS_REQUIRED, GROUPS_REQUIRED);
}

#[test]
fn a_field_outside_the_layout_is_refused() {
    let napt = Rewrite {
        snat_ip: Some([203, 0, 113, 7]),
        snat_port: Some(40001),
        ..routed(Some(1), Exit::Port(5))
    };
    // No address translation in the narrow layout.
    assert_eq!(route_action(GROUPS_ROUTE_NARROW, 3, &napt), Err(1 << 2 | 1 << 5));
    // No source port in this one.
    assert_eq!(route_action(0xc2920, 3, &napt), Err(1 << 2));
    // Neither address nor port, nor egress interface without group 13.
    assert_eq!(route_action(0xc0900, 3, &napt), Err(1 << 2 | 1 << 5 | 1 << 13));
    let mac_sa = Rewrite { mac_sa: Some(MAC), ..routed(None, Exit::Port(5)) };
    assert_eq!(route_action(0xc2920, 3, &mac_sa), Err(1 << 10));
    // A CPU port is named by the action or not at all.
    assert_eq!(route_action(GROUPS_ROUTE_LOW, 2, &routed(Some(1), Exit::Cpu(0x10))), Err(1 << 18));
    assert_eq!(route_action(GROUPS_ROUTE_NARROW, 2, &routed(None, Exit::Cpu(0x10))), Err(1 << 18));
}

#[test]
fn defaults() {
    assert_eq!(action_to_cpu(0x10), ACT_TO_CPU);
    assert_eq!(action_keep(), ACT_KEEP);
    assert_eq!(classifier_default(0x19, 0), CLS_WAN);
    assert_eq!(classifier_default(0x18, 0), CLS_LAN);
    assert_eq!(classifier_default(0x18, 1), CLS_LAN_VENDOR);
    // The rule that takes a tunnel out of its outer header, as a board
    // was seen to apply it: interface 48, lookup profile 2, and only for
    // the packets that come from the far end to the local one.
    assert_eq!(classifier_removal(0x18, 2, 48), CLS_REMOVAL);
    let local = [0x20, 0x01, 0x0d, 0xb8, 0x08, 0x36, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
    let remote = [0x20, 0x01, 0x0d, 0xb8, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    assert_eq!(classifier_key_tunnel(&local, &remote, 4), CLS_KEY_REMOVAL);
}

#[test]
fn first_stage() {
    let p = [
        PortProfile { lspid: 0x18, default_ldpid: 0x19, classifier: 0, special_set: 0 },
        PortProfile { lspid: 0x19, default_ldpid: 0x18, classifier: 1, special_set: 1 },
        PortProfile { lspid: 0x18, default_ldpid: 0x19, classifier: 0, special_set: 0 },
        PortProfile { lspid: 0x1a, default_ldpid: 0x19, classifier: 0, special_set: 1 },
    ];
    for (i, p) in p.iter().enumerate() {
        assert_eq!(p.words(), PROFILES_REF[i], "profile {i}");
    }
    assert_eq!(stg0::dest_map([(7, 0), (0x19, 1), (0x18, 2)], 3), 0x0398_5907);
    // From the reset value of the control word.
    assert_eq!((0x0004_7c7e & !stg0::CLEAR) | stg0::set(7), 0x000c_787d);
}

#[test]
fn egress() {
    assert_eq!(egress_if(Tag::Vlan(836), None), IF_836);
    assert_eq!(egress_if(Tag::Vlan(101), None), IF_101);
    assert_eq!(egress_if(Tag::Vlan(836), Some(5)), IF_836_PORT5);
    assert_eq!(egress_if(Tag::Kept, None), [0; 3]);
    // No tag: the VLAN fields valid, a count of zero, no identifier.
    let e = Bits::<EGRESS_IF_WORDS>(egress_if(Tag::Untagged, Some(5)));
    assert_eq!(e.get(16), 1);
    assert_eq!((0..2).fold(0, |v, i| v | e.get(53 + i) << i), 0);
    assert_eq!((0..12).fold(0, |v, i| v | e.get(38 + i) << i), 0);
    assert_eq!(egress_if(Tag::Untagged, Some(5)), [0x0001_0000, 0, 0x0160_0000]);
    // A tag and no tag differ only in the count and the identifier.
    let (a, b) = (egress_if(Tag::Vlan(836), Some(5)), egress_if(Tag::Untagged, Some(5)));
    assert_eq!([a[0] ^ b[0], a[1] ^ b[1], a[2] ^ b[2]], [0, IF_836[1], 0]);
    let local = [0x20, 0x01, 0x0d, 0xb8, 0x08, 0x36, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
    let remote = [0x20, 0x01, 0x0d, 0xb8, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    assert_eq!(tunnel(&local, &remote, 64), TUNNEL_REF);
}

#[test]
fn nothing_routed_names_the_pon_but_through_the_switch_of_the_layer_2_engine() {
    let forbidden = |d: u32| d == DEST_PON_MAC || (DEST_PON_LLID0..=DEST_PON_LAST).contains(&d) || d > 0x3f;
    for port in 0..=0x1ffu32 {
        for exit in [Exit::Port(port), Exit::Cpu(port)] {
            let Some(w) = written(&routed(Some(1), exit)) else {
                continue;
            };
            let (Exit::Port(d) | Exit::Cpu(d)) = w.exit;
            assert!(!forbidden(d), "{exit:?} written as {d:#x}");
            // In the action, when the layout names the destination.
            let a = route_action(GROUPS_GENERIC, 2, &w).unwrap();
            let b = Bits::<ACTION_WORDS>(a);
            let lo = action_bits(GROUPS_GENERIC & ((1 << act::LDPID.group) - 1)) + act::LDPID.lo as usize;
            let ldpid = (0..act::LDPID.width as usize).fold(0, |v, i| v | b.get(lo + i) << i);
            assert!(!forbidden(ldpid), "{exit:?}: action names {ldpid:#x}");
        }
        // In an egress interface.
        if let Some(d) = destination(port) {
            let e = Bits::<EGRESS_IF_WORDS>(egress_if(Tag::Kept, Some(d)));
            let ldpid = (0..6).fold(0, |v, i| v | e.get(86 + i) << i);
            assert!(!forbidden(ldpid), "port {port:#x}: interface names {ldpid:#x}");
        }
    }
    // The ports that are routed to keep their way out.
    assert_eq!(destination(DEST_PON_LLID0), Some(DEST_PON_FWD));
    assert_eq!(destination(5), Some(5));
    assert_eq!(destination(6), Some(6));
    assert_eq!(written(&routed(None, Exit::Cpu(0x10))).map(|r| r.exit), Some(Exit::Cpu(0x10)));
    assert_eq!(destination(DEST_PON_MAC), None);
    assert_eq!(destination(DEST_PON_LLID0 + 1), None);
}

/// Bit `i` of an action.
fn bit(words: &[u32; ACTION_WORDS], i: usize) -> u32 {
    words[i / 32] >> (i % 32) & 1
}

#[test]
fn flow_written_back() {
    // An IPv6 flow whose action writes back its addresses and ports.
    let src: [u8; 16] = [0x20, 0x01, 0x0d, 0xb8, 0xf0, 0x0d, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    let mut hi = [0; 12];
    hi.copy_from_slice(&src[..12]);
    let r = Rewrite {
        mac_sa: Some(ROUTER),
        snat_ip: Some([src[12], src[13], src[14], src[15]]),
        sa_hi: Some(hi),
        snat_port: Some(5201),
        dnat_ip: Some([0, 0, 0, 2]),
        da_hi: Some([0x20, 0x01, 0x0d, 0xb8, 0x10, 0, 0, 1, 0, 0, 0, 0]),
        dnat_port: Some(51234),
        ..routed(Some(1), Exit::Port(5))
    };
    // The layout has no room for the upper part of the destination address.
    assert_eq!(route_action(GROUPS_ROUTE, 3, &r), Err(GROUP_IP_DA_HI));
    let fitted = r.fit(GROUPS_ROUTE);
    assert_eq!(fitted.da_hi, None);
    assert_eq!(fitted.sa_hi, r.sa_hi);
    let wide = route_action(GROUPS_ROUTE, 3, &fitted).unwrap();
    // Without the group of the upper part, the same action in the layout
    // the reference actions were taken with.
    let low = route_action(GROUPS_ROUTE_LOW, 3, &r.fit(GROUPS_ROUTE_LOW)).unwrap();
    // Group 6 comes after groups 1, 2, 3 and 5: what is below it does not
    // move, what is above it moves up by its 97 bits.
    let at = action_bits(GROUPS_ROUTE & 0x3f);
    for i in 0..at {
        assert_eq!(bit(&wide, i), bit(&low, i), "bit {i}");
    }
    for i in at..277 {
        assert_eq!(bit(&wide, i + 97), bit(&low, i), "bit {i}");
    }
    // The group itself: a valid bit, then the 96 bits, first byte on top.
    assert_eq!(bit(&wide, at), 1);
    for i in 0..96 {
        let byte = hi[11 - i / 8];
        assert_eq!(bit(&wide, at + 1 + i), (byte >> (i % 8) & 1) as u32, "address bit {i}");
    }
}

#[test]
fn port_of_a_flow() {
    let a = Tuple { v6: true, dst: HASHES[0].2, src: [9; 16], proto: 6, sport: 1, dport: 2, port: 5 };
    let b = Tuple { port: 0x20, ..a };
    // Only the mask of flows of one port tells the port.
    assert_eq!(hash(MASK_FLOW, &a, true), hash(MASK_FLOW, &b, true));
    assert_ne!(hash(MASK_FLOW_PORT, &a, true), hash(MASK_FLOW_PORT, &b, true));
    assert_ne!(hash(MASK_FLOW_PORT, &a, true), hash(MASK_FLOW, &a, true));
    assert!(is_flow(MASK_FLOW) && is_flow(MASK_FLOW_PORT) && !is_flow(MASK_ROUTE));
}
