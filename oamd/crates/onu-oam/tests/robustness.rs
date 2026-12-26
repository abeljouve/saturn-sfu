//! Malformed input: truncated frames, corrupted bytes, containers cut
//! short, values out of range. Nothing panics, nothing malformed is applied,
//! and whatever is sent is a well-formed OAMPDU.

mod common;

use common::*;
use dpoe_oam::dpoe::key::KeyExchange;
use dpoe_oam::dpoe::object::Object;
use dpoe_oam::dpoe::{Dialect, ListWriter, Opcode, Payload, Statuses, Tlvs, Variable, branch, frame, status};
use dpoe_oam::pdu::{Flags, Header, MAX_FRAME, MIN_FRAME};
use onu_oam::sim::Call;
use onu_oam::{Event, Permissions};

const ARMED: Permissions = Permissions::transmit_and_laser();
const D: Dialect = Dialect { zero_width: dpoe_oam::dpoe::ZeroWidth::Bytes128 };

/// A small deterministic generator: the tests must not depend on a seed
/// that changes.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize
    }
}

/// Every distinct frame an OLT sends during a registration, file offer
/// included.
fn olt_frames() -> Vec<Vec<u8>> {
    let mut olt = gateway_olt();
    olt.push_file = true;
    let mut b = Bench::new(gateway_config(), ARMED, olt);
    assert!(b.run_until(10_000, Bench::in_service));
    let mut frames = b.heard.clone();
    frames.sort();
    frames.dedup();
    assert!(frames.len() >= 15);
    frames
}

fn in_service() -> Bench {
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::in_service));
    b
}

fn assert_well_formed(frames: &[Vec<u8>]) {
    for f in frames {
        assert!((MIN_FRAME..=MAX_FRAME).contains(&f.len()), "{} bytes", f.len());
        let h = Header::parse(f).expect("an OAMPDU");
        assert_eq!(h.source, ONU_MAC);
        assert_eq!(h.destination, dpoe_oam::MacAddr::SLOW_PROTOCOLS);
    }
}

fn set_frame(object: Object, fill: impl FnOnce(&mut ListWriter)) -> Vec<u8> {
    let mut w = ListWriter::for_frame(D);
    object.write(&mut w).unwrap();
    fill(&mut w);
    frame(OLT_MAC, Flags::STABLE, Opcode::SetRequest, &w.finish()).unwrap()
}

fn statuses(response: &[u8]) -> Vec<u8> {
    assert_eq!(response[21], 0x04);
    Statuses::new(&response[22..], D).map(|s| s.unwrap().1).collect()
}

#[test]
fn every_truncation_of_every_olt_frame_is_survived() {
    let mut b = in_service();
    for f in olt_frames() {
        for len in 0..=f.len() {
            let sent = b.inject(&f[..len]);
            assert_well_formed(&sent);
        }
    }
    assert!(!b.hw.calls.contains(&Call::Reset));
}

#[test]
fn random_corruption_is_survived() {
    let frames = olt_frames();
    let mut rng = Rng(0x5EED);
    let mut b = in_service();
    for _ in 0..30_000 {
        let mut f = frames[rng.next() % frames.len()].clone();
        for _ in 0..1 + rng.next() % 4 {
            let at = rng.next() % f.len();
            f[at] = rng.next() as u8;
        }
        if rng.next().is_multiple_of(4) {
            f.truncate(rng.next() % (f.len() + 1));
        }
        let sent = b.inject(&f);
        assert_well_formed(&sent);
        // Time passes too.
        if rng.next().is_multiple_of(16) {
            b.step();
        }
    }
    assert!(!b.hw.calls.contains(&Call::Reset));
    // No corrupted frame made the ONU accept a file.
    for f in &b.sent {
        if f[17] == 0xFE && f[18..22] == [0x00, 0x10, 0x00, 0x09] {
            assert_ne!(f[25], 0x00, "a file transfer acknowledged with success");
        }
    }
}

#[test]
fn random_bytes_are_survived() {
    let mut rng = Rng(7);
    let mut b = in_service();
    for _ in 0..5_000 {
        let len = rng.next() % 200;
        let mut f: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        // Half of them at least look like an organization-specific OAMPDU.
        if len >= 22 && rng.next().is_multiple_of(2) {
            f[..6].copy_from_slice(&[0x01, 0x80, 0xC2, 0x00, 0x00, 0x02]);
            f[6..12].copy_from_slice(&OLT_MAC.0);
            f[12..18].copy_from_slice(&[0x88, 0x09, 0x03, 0x00, 0x50, 0xFE]);
            f[18..21].copy_from_slice(&[0x00, 0x10, 0x00]);
            f[21] = (rng.next() % 12) as u8;
        }
        assert_well_formed(&b.inject(&f));
    }
}

#[test]
fn listen_only_survives_the_same_input_in_silence() {
    let frames = olt_frames();
    let mut rng = Rng(0xC0FFEE);
    let mut b = Bench::new(gateway_config(), Permissions::LISTEN_ONLY, gateway_olt());
    for _ in 0..10_000 {
        let mut f = frames[rng.next() % frames.len()].clone();
        let at = rng.next() % f.len();
        f[at] = rng.next() as u8;
        f.truncate(rng.next() % (f.len() + 1));
        assert!(b.inject(&f).is_empty());
    }
    assert_eq!(b.hw.calls.len(), 2);
    assert!(b.sent.is_empty());
}

#[test]
fn a_truncated_set_applies_only_its_whole_containers() {
    let mut b = in_service();
    let mut f = set_frame(Object::link(0), |w| {
        w.value(Variable::action(0x0602), &[0]).unwrap();
    });
    // A key expiry of two bytes with only one left before the end of the frame.
    f.truncate(22 + 5 + 5);
    f.extend([0xD7, 0x04, 0x01, 0x02, 0x00]);
    let sent = b.inject(&f);
    assert_eq!(statuses(&sent[0]), [status::OK]);
    let event = b.events.iter().find(|e| matches!(e, Event::Malformed { .. })).expect("no event");
    let text = event.to_string();
    // The log keeps what came, up to the byte that is missing.
    assert!(text.starts_with("malformed set request, ") && text.ends_with("d704010200"), "{text}");
    assert!(!b.onu.in_service());
}

#[test]
fn a_set_made_of_nothing_whole_is_not_answered() {
    let mut b = in_service();
    for body in [&[][..], &[0xD7], &[0xD7, 0x04, 0x02], &[0xD7, 0x04, 0x02, 0x01], &[0xD6, 0x00, 0x02, 0x01]] {
        let f = frame(OLT_MAC, Flags::STABLE, Opcode::SetRequest, body).unwrap();
        // The frame builder pads with zeros: cut the padding to cut the list.
        let cut = &f[..22 + body.len()];
        assert!(b.inject(cut).is_empty(), "{body:02X?}");
    }
    // The same for a Get.
    for body in [&[][..], &[0xD7], &[0xD7, 0x00]] {
        let f = frame(OLT_MAC, Flags::STABLE, Opcode::GetRequest, body).unwrap();
        assert!(b.inject(&f[..22 + body.len()]).is_empty(), "{body:02X?}");
    }
    assert!(b.onu.in_service());
}

#[test]
fn a_malformed_rule_is_refused_and_never_committed() {
    let mut b = in_service();
    let rules = b.hw.rules.len();
    let port = Object::user_port(0);
    // A clause whose value is shorter than its own length byte.
    let f = set_frame(port, |w| {
        w.value(Variable::attribute(0x0501), &[1, 5]).unwrap();
        w.value(Variable::attribute(0x0501), &[2, 8, 0, 20, 0, 1, 4, 0, 0]).unwrap();
        w.value(Variable::attribute(0x0501), &[3, 2]).unwrap();
        w.value(Variable::attribute(0x0501), &[0]).unwrap();
        w.code(Variable::action(0x0502), status::OK).unwrap();
    });
    let bad = status::BAD_PARAMETERS;
    // The bad clause drops the rule: what follows it has no rule to join.
    assert_eq!(statuses(&b.inject(&f)[0]), [status::OK, bad, bad, bad, bad]);
    // A commit without a rule, a rule without terminator, a precedence out
    // of range, an unknown part.
    for parts in [&[][..], &[&[1u8, 5][..], &[3, 2]], &[&[1, 16], &[0]], &[&[1, 5], &[9], &[0]]] {
        let f = set_frame(port, |w| {
            for part in parts {
                w.value(Variable::attribute(0x0501), part).unwrap();
            }
            w.code(Variable::action(0x0502), status::OK).unwrap();
        });
        assert_eq!(statuses(&b.inject(&f)[0]).last(), Some(&bad), "{parts:?}");
    }
    // A well-formed rule on an object that is not a port.
    let f = set_frame(Object::link(0), |w| {
        w.value(Variable::attribute(0x0501), &[1, 5]).unwrap();
        w.value(Variable::attribute(0x0501), &[0]).unwrap();
        w.code(Variable::action(0x0502), status::OK).unwrap();
    });
    assert_eq!(statuses(&b.inject(&f)[0]), [status::OK, status::OK, bad]);
    assert_eq!(b.hw.rules.len(), rules);
    assert_eq!(b.onu.rules().len(), rules);
    // The same well-formed rule on the port is taken, deleted, and the
    // port's rules cleared.
    let rule_then = |action: Variable| {
        set_frame(port, |w| {
            w.value(Variable::attribute(0x0501), &[1, 5]).unwrap();
            w.value(Variable::attribute(0x0501), &[0]).unwrap();
            w.code(action, status::OK).unwrap();
        })
    };
    assert_eq!(statuses(&b.inject(&rule_then(Variable::action(0x0502)))[0]), [status::OK; 3]);
    assert_eq!(b.hw.rules.len(), rules + 1);
    assert_eq!(statuses(&b.inject(&rule_then(Variable::action(0x0503)))[0]), [status::OK; 3]);
    assert_eq!(b.hw.rules.len(), rules);
    let clear = set_frame(port, |w| w.code(Variable::action(0x0501), status::OK).unwrap());
    assert_eq!(statuses(&b.inject(&clear)[0]), [status::OK]);
    assert_eq!(b.hw.rules.len(), rules - 2);
}

#[test]
fn values_out_of_range_are_refused_without_effect() {
    let mut b = in_service();
    let calls = b.hw.calls.len();
    let bad = status::BAD_PARAMETERS;
    let attr = Variable::attribute;
    let admin = Variable::new(branch::STD_ACTION, 0x0005);
    let cases: [(Object, Variable, &[u8], u8); 12] = [
        (Object::link(0), attr(0x0402), &[1], bad),
        (Object::link(0), attr(0x0402), &[3], bad),
        (Object::link(0), attr(0x0402), &[0, 2], bad),
        (Object::link(0), attr(0x0401), &[9], bad),
        (Object::link(0), attr(0x0401), &[0, 9], bad),
        (Object::link(0), attr(0x0401), &[0, 0, 60], bad),
        (Object::ONU, attr(0x010D), &[1, 2, 0x14], bad),
        (Object::link(0), attr(0x000B), &[0, 1, 0x80, 0], bad),
        (Object::link(0), attr(0x000B), &[2, 1, 0x80, 0], bad),
        (Object::user_port(0), admin, &[0, 0, 0, 3], bad),
        (Object::ONU, admin, &[0, 0, 0, 2], status::UNSUPPORTED),
        (Object::link(0), admin, &[0, 0, 0, 1], status::UNSUPPORTED),
    ];
    for (object, variable, value, want) in cases {
        let f = set_frame(object, |w| w.value(variable, value).unwrap());
        assert_eq!(statuses(&b.inject(&f)[0]), [want], "{variable} = {value:02X?} on {object}");
    }
    assert_eq!(b.hw.calls.len(), calls);
    assert!(b.onu.in_service());
}

#[test]
fn a_get_too_large_for_one_frame_is_answered_as_far_as_it_fits() {
    let mut b = in_service();
    let mut w = ListWriter::for_frame(D);
    for leaf in 0x7000..0x7000 + 480u16 {
        w.request(Variable::attribute(leaf)).unwrap();
    }
    let request = frame(OLT_MAC, Flags::STABLE, Opcode::GetRequest, &w.finish()).unwrap();
    let sent = b.inject(&request);
    assert_well_formed(&sent);
    let fit = ListWriter::FRAME_LIMIT / 4;
    // Header, OUI and opcode, the entries, the end marker.
    assert_eq!(sent[0].len(), 22 + 4 * fit + 1);
    let answered: Vec<_> = Tlvs::new(&sent[0][22..], D).map(Result::unwrap).collect();
    assert_eq!(answered.len(), fit);
    assert!(answered.iter().all(|t| t.payload == Payload::Code(status::UNSUPPORTED)));
}

#[test]
fn configured_values_without_an_encoding_are_not_sent() {
    let mut cfg = gateway_config();
    cfg.attributes.push((Variable::attribute(0x0011), Vec::new()));
    cfg.attributes.push((Variable::attribute(0x0013), vec![0x41; 129]));
    cfg.attributes.push((Variable::attribute(0x0014), vec![0x42; 128]));
    let mut b = Bench::new(cfg, ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::in_service));
    let mut w = ListWriter::for_frame(D);
    for leaf in [0x0011, 0x0013, 0x0014] {
        w.request(Variable::attribute(leaf)).unwrap();
    }
    let request = frame(OLT_MAC, Flags::STABLE, Opcode::GetRequest, &w.finish()).unwrap();
    let sent = b.inject(&request);
    let answered: Vec<_> = Tlvs::new(&sent[0][22..], D).map(Result::unwrap).collect();
    assert_eq!(answered[0].payload, Payload::Code(status::UNSUPPORTED));
    assert_eq!(answered[1].payload, Payload::Code(status::UNSUPPORTED));
    assert_eq!(answered[2].payload, Payload::Value(&[0x42; 128]));
    // 128 bytes travel under a width of zero.
    assert_eq!(answered[2].raw[3], 0);
}

#[test]
fn a_key_from_the_olt_and_unknown_opcodes_change_nothing() {
    let mut b = in_service();
    let calls = b.hw.calls.len();
    let key = KeyExchange { key_number: 1, key: vec![0x11; 16] }.frame(OLT_MAC, Flags::STABLE).unwrap();
    assert!(b.inject(&key).is_empty());
    for opcode in [0x00u8, 0x02, 0x04, 0x05, 0x06, 0x07, 0x0A, 0x0B, 0xFF] {
        let f = frame(OLT_MAC, Flags::STABLE, Opcode::from_byte(opcode), &[0xD7, 0x04, 0x02, 0x01, 0x00]).unwrap();
        assert!(b.inject(&f).is_empty(), "{opcode:#04x}");
    }
    assert_eq!(b.hw.calls.len(), calls);
    assert!(!b.hw.keys.contains_key(&(0, 1)));
    assert!(b.onu.in_service());
}
