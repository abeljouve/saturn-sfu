//! The whole provisioning sequence of a line, replayed by the simulated OLT
//! against the ONU state machine, and the answers that end a registration.

mod common;

use common::*;
use dpoe_oam::dpoe::object::Object;
use dpoe_oam::dpoe::{Variable, status};
use dpoe_oam::operator::{Answer, kind};
use olt_sim::{Reason, Verdict};
use onu_oam::sim::Call;
use onu_oam::{EncryptionMode, Event, Laser, MpcpStatus, Permissions};

const ARMED: Permissions = Permissions::transmit_and_laser();

#[test]
fn a_gateway_identity_is_provisioned_into_service() {
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::settled));
    assert_eq!(*b.olt.verdict(), Verdict::InService);
    // The whole dialogue lasts well under the few seconds of a real line.
    assert!(b.now < 1_000, "{} ms", b.now);
    assert_eq!(
        b.olt.completed(),
        [
            "capability get",
            "capability get",
            "capability get",
            "capability get",
            "capability get",
            "operator probe",
            "encryption",
            "queue configuration",
            "user port disabled",
            "user-port rules",
            "report threshold",
            "PON-port rules",
            "user port enabled",
            "operator gate",
            "enable user traffic",
        ]
    );
    // What the OLT read.
    assert_eq!(b.olt.attribute(Variable::attribute(0x0006)), Some(&b"XXXXXXXXXXXXXXXX"[..]));
    assert_eq!(b.olt.attribute(Variable::attribute(0x0012)), Some(MODEL));
    assert_eq!(b.olt.attribute(Variable::attribute(0x0015)), Some(BUNDLE));
    assert!(b.olt.probe_answered());
    // What the hardware was asked, in order.
    let user_port = Object::user_port(0);
    let pon_port = Object::network_port(0);
    assert_eq!(
        b.hw.calls,
        [
            Call::Laser(Laser::On),
            Call::MpcpRegistration(true),
            Call::DyingGasp { link: 0, len: Some(60) },
            Call::Encryption { link: 0, mode: EncryptionMode::Downstream10G },
            Call::InstallKey { link: 0, key_number: 0 },
            Call::QueueConfig,
            Call::UserPort { port: 0, enabled: false },
            Call::AddRule { port: user_port, vlans: vec![835] },
            Call::AddRule { port: user_port, vlans: vec![836] },
            Call::ReportThresholds { link: 0, first: Some(0x8000) },
            Call::AddRule { port: pon_port, vlans: vec![835] },
            Call::AddRule { port: pon_port, vlans: vec![836] },
            Call::UserPort { port: 0, enabled: true },
            Call::UserTraffic { link: 0, enabled: true },
        ]
    );
    assert!(b.hw.traffic_open(0));
    assert!(b.onu.in_service());
    assert_eq!(b.onu.rules().len(), 4);
    assert_eq!(b.hw.queue_config.as_ref().map(|q| q.links[0].clone()), Some(vec![0x14, 0x5A]));
    // One key, drawn by the ONU, known to both ends.
    assert_eq!(b.olt.key_exchanges(), 1);
    assert_eq!(b.olt.active_key(), Some(0));
    assert_eq!(b.olt.key(0), b.hw.keys.get(&(0, 0)).map(|k| &k[..]));
    // Every answer came from the ONU's own address.
    assert!(b.sent.iter().all(|f| f[6..12] == ONU_MAC.0 && f.len() >= 60));
}

#[test]
fn the_key_is_sent_right_after_the_encryption_set_is_answered() {
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::in_service));
    // DPoE frames only: opcode at offset 21.
    let opcodes: Vec<u8> =
        b.sent.iter().filter(|f| f[17] == 0xFE && f[18..21] == [0x00, 0x10, 0x00]).map(|f| f[21]).collect();
    let key = opcodes.iter().position(|&op| op == 0x08).unwrap();
    // Five Get Responses, the Set Response to the encryption step, the key.
    assert_eq!(&opcodes[..=key], &[2, 2, 2, 2, 2, 4, 8]);
    assert_eq!(opcodes.iter().filter(|&&op| op == 0x08).count(), 1);
}

#[test]
fn another_identity_is_provisioned_without_the_operator_oam() {
    let mut cfg = gateway_config();
    cfg.attributes.retain(|(v, _)| v.leaf != 0x0012 && v.leaf != 0x0015);
    cfg.operator_oui = None;
    let mut b = Bench::new(cfg, ARMED, olt_sim::OltConfig::new(OLT_MAC, None));
    assert!(b.run_until(10_000, Bench::settled));
    assert_eq!(*b.olt.verdict(), Verdict::InService);
    assert!(!b.olt.completed().contains(&"operator gate"));
}

#[test]
fn a_missing_model_number_ends_the_registration() {
    for leaf in [0x0012u16, 0x0015] {
        let mut cfg = gateway_config();
        cfg.attributes.retain(|(v, _)| v.leaf != leaf);
        let mut b = Bench::new(cfg, ARMED, gateway_olt());
        assert!(b.run_until(10_000, Bench::settled));
        assert_eq!(*b.olt.verdict(), Verdict::Deregistered(Reason::CapabilityMissing(Variable::attribute(leaf))));
        // The ONU answered, with the "unsupported" code.
        assert!(b.events.contains(&Event::Get {
            object: Object::ONU,
            variable: Variable::attribute(leaf),
            status: status::UNSUPPORTED,
            placeholder: false,
            first: true
        }));
        // The MAC loses its registration; nothing was provisioned.
        b.run_for(200);
        assert_eq!(b.onu.mpcp(), MpcpStatus::Unregistered);
        assert!(!b.hw.traffic_open(0));
    }
}

#[test]
fn a_set_the_hardware_cannot_apply_ends_the_registration() {
    for (failing, step, variable) in [
        ("set_user_port", "user port disabled", Variable::new(0x09, 0x0005)),
        ("add_rule", "user-port rules", Variable::action(0x0502)),
        ("set_user_traffic", "enable user traffic", Variable::action(0x0601)),
    ] {
        let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
        b.hw.failing.push(failing);
        assert!(b.run_until(10_000, Bench::settled));
        assert_eq!(
            *b.olt.verdict(),
            Verdict::Deregistered(Reason::SetRefused { step, variable, status: status::HARDWARE_FAILURE }),
            "{failing}"
        );
        assert!(!b.hw.traffic_open(0));
    }
}

#[test]
fn the_bring_up_policy_acknowledges_what_was_not_applied() {
    let mut cfg = gateway_config();
    cfg.policy.acknowledge_unapplied = true;
    let mut b = Bench::new(cfg, ARMED, gateway_olt());
    b.hw.failing.extend(["set_user_port", "add_rule", "set_report_thresholds", "set_queue_config"]);
    assert!(b.run_until(10_000, Bench::settled));
    assert_eq!(*b.olt.verdict(), Verdict::InService);
    assert!(b.hw.rules.is_empty());
    assert!(b.events.iter().any(|e| matches!(e, Event::Platform { operation: "add_rule", .. })));
}

#[test]
fn an_unanswered_gate_ends_the_registration_two_seconds_later() {
    let mut cfg = gateway_config();
    cfg.operator_answers.set(kind::GATE, Answer::None);
    let mut b = Bench::new(cfg, ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::settled));
    assert_eq!(*b.olt.verdict(), Verdict::Deregistered(Reason::GateUnanswered));
    assert!((2_000..3_000).contains(&b.now), "{} ms", b.now);
    // Fully provisioned, user port enabled, but the data path never opened.
    assert_eq!(b.olt.completed().last(), Some(&"user port enabled"));
    assert!(!b.hw.calls.contains(&Call::UserTraffic { link: 0, enabled: true }));
}

#[test]
fn any_other_answer_to_the_gate_ends_the_registration() {
    for answer in [Answer::Echo, Answer::ResponseWith(vec![0, 0, 0, 2]), Answer::ResponseWith(vec![])] {
        let mut cfg = gateway_config();
        cfg.operator_answers.set(kind::GATE, answer.clone());
        let mut b = Bench::new(cfg, ARMED, gateway_olt());
        assert!(b.run_until(10_000, Bench::settled));
        assert_eq!(*b.olt.verdict(), Verdict::Deregistered(Reason::GateRefused), "{answer:?}");
        assert!(b.now < 1_000);
    }
}

#[test]
fn an_unanswered_probe_only_delays_the_provisioning() {
    let mut cfg = gateway_config();
    cfg.operator_answers.set(kind::PROBE, Answer::None);
    let mut b = Bench::new(cfg, ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::settled));
    assert_eq!(*b.olt.verdict(), Verdict::InService);
    assert!(!b.olt.probe_answered());
    assert!((3_800..5_000).contains(&b.now), "{} ms", b.now);
}

#[test]
fn broadcast_operator_messages_are_never_answered() {
    use dpoe_oam::operator::Message;
    use dpoe_oam::pdu::Flags;
    let mut cfg = gateway_config();
    // Even a table that answers everything stays silent on a broadcast.
    cfg.operator_answers.default = Answer::Response;
    let mut b = Bench::new(cfg, ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::in_service));
    for k in [kind::OLT_NAME, kind::IDLE, kind::MAC_LIST, kind::GATE] {
        let frame =
            Message { kind: k, response: false, body: b"olt-1\0" }.frame(OLT_MAC, Flags::NONE, OPERATOR).unwrap();
        assert!(b.inject(&frame).is_empty(), "{k:#x}");
    }
    assert!(b.events.contains(&Event::Operator {
        kind: kind::OLT_NAME,
        response: false,
        addressed: false,
        answered: false
    }));
    // Addressed to the link, an unknown type follows the table's default.
    let frame = Message { kind: 0x77, response: false, body: &[] }.frame(OLT_MAC, Flags::STABLE, OPERATOR).unwrap();
    assert_eq!(b.inject(&frame).len(), 1);
    // A response is never answered.
    let frame = Message { kind: 0x77, response: true, body: &[] }.frame(OLT_MAC, Flags::STABLE, OPERATOR).unwrap();
    assert!(b.inject(&frame).is_empty());
}

#[test]
fn the_key_is_renewed_at_each_expiry_in_the_other_slot() {
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::in_service));
    let first = b.olt.key(0).unwrap().to_vec();
    // Nothing happens before the expiry.
    b.run_for(599_000);
    assert_eq!(b.olt.key_exchanges(), 1);
    b.run_for(2_000);
    assert_eq!((b.olt.key_exchanges(), b.olt.active_key()), (2, Some(1)));
    let second = b.olt.key(1).unwrap().to_vec();
    assert_ne!(first, second);
    // The old key stays installed while the OLT changes over.
    assert_eq!(b.hw.keys.get(&(0, 0)).map(|k| k.to_vec()), Some(first.clone()));
    b.run_for(600_000);
    assert_eq!((b.olt.key_exchanges(), b.olt.active_key()), (3, Some(0)));
    let third = b.olt.key(0).unwrap().to_vec();
    assert!(third != first && third != second);
    let slots: Vec<u8> =
        b.hw.calls
            .iter()
            .filter_map(|c| match c {
                Call::InstallKey { key_number, .. } => Some(*key_number),
                _ => None,
            })
            .collect();
    assert_eq!(slots, [0, 1, 0]);
    // Traffic was never interrupted.
    assert!(b.in_service() && b.hw.traffic_open(0));
}

#[test]
fn the_slots_alternate_even_when_the_hardware_cannot_tell_which_is_in_use() {
    let mut olt = gateway_olt();
    olt.key_expiry_s = 60;
    let mut b = Bench::new(gateway_config(), ARMED, olt);
    assert!(b.run_until(10_000, Bench::in_service));
    for _ in 0..3 * 6_100 {
        b.step();
        b.hw.rx_key = None;
    }
    assert_eq!(b.olt.key_exchanges(), 4);
    assert_eq!(b.olt.active_key(), Some(1));
}

#[test]
fn a_key_expiry_below_ten_seconds_is_refused() {
    let mut olt = gateway_olt();
    olt.key_expiry_s = 5;
    let mut b = Bench::new(gateway_config(), ARMED, olt);
    assert!(b.run_until(10_000, Bench::settled));
    assert_eq!(
        *b.olt.verdict(),
        Verdict::Deregistered(Reason::SetRefused {
            step: "encryption",
            variable: Variable::attribute(0x0401),
            status: status::BAD_PARAMETERS
        })
    );
}

#[test]
fn a_key_that_cannot_be_installed_is_not_sent_until_it_can() {
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    b.hw.failing.push("install_key");
    assert!(b.run_until(10_000, Bench::in_service));
    // The OLT does not wait for a key: the link is in service without one.
    assert_eq!(b.olt.key_exchanges(), 0);
    b.run_for(3_000);
    assert_eq!(b.olt.key_exchanges(), 0);
    assert!(b.events.iter().any(|e| matches!(e, Event::Platform { operation: "install_key", .. })));
    b.hw.failing.clear();
    b.run_for(1_100);
    assert_eq!(b.olt.key_exchanges(), 1);
    assert_eq!(b.olt.key(0), b.hw.keys.get(&(0, 0)).map(|k| &k[..]));
}

#[test]
fn a_deregistration_closes_the_data_path_and_a_new_registration_starts_clean() {
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::in_service));
    // The OLT deregisters the link: the MAC reports it.
    b.hw.olt_llid = None;
    let before = b.hw.calls.len();
    let out = b.onu.poll(b.now + 100, &mut b.hw);
    assert!(out.frames.is_empty());
    assert!(out.events.contains(&Event::Mpcp(MpcpStatus::Unregistered)));
    assert_eq!(
        b.hw.calls[before..],
        [
            Call::UserTraffic { link: 0, enabled: false },
            Call::UserPort { port: 0, enabled: false },
            Call::ClearRules { port: Object::user_port(0) },
            Call::ClearRules { port: Object::network_port(0) },
            Call::Encryption { link: 0, mode: EncryptionMode::None },
            Call::DyingGasp { link: 0, len: None },
        ]
    );
    assert!(!b.onu.in_service() && b.onu.rules().is_empty() && b.hw.keys.is_empty());
    assert!(b.hw.dying_gasp.is_empty());
    // Registration stays armed: the MAC registers again, with a fresh OLT
    // dialogue and a fresh key.
    b.now += 100;
    b.olt = olt_sim::Olt::new(gateway_olt());
    b.hw.olt_llid = Some(LLID + 1);
    assert!(b.run_until(10_000, Bench::in_service));
    assert_eq!(b.onu.mpcp(), MpcpStatus::Registered { llid: LLID + 1 });
    assert_eq!(b.onu.key_exchanges(), 1);
    assert_eq!(b.onu.rules().len(), 4);
}

#[test]
fn a_silent_olt_is_lost_after_five_seconds() {
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::in_service));
    b.downstream_up = false;
    b.run_for(4_000);
    assert!(b.onu.in_service());
    b.run_for(1_200);
    assert!(b.events.contains(&Event::LinkLost));
    assert!(!b.onu.in_service() && !b.hw.traffic_open(0));
    // Passive again: nothing is sent until the OLT is heard.
    let sent = b.sent.len();
    b.run_for(3_000);
    assert_eq!(b.sent.len(), sent);
}

#[test]
fn service_reads_are_answered() {
    use dpoe_oam::dpoe::{Dialect, ListWriter, Opcode, Payload, Tlvs, frame};
    use dpoe_oam::pdu::Flags;
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::in_service));
    b.hw.optical = Some(onu_oam::OpticalMonitor {
        temperature: 0x2A71,
        supply_voltage: 0x7FAB,
        tx_bias: 1,
        tx_power: 2,
        rx_power: 3,
    });
    let mut w = ListWriter::for_frame(Dialect::default());
    Object::link(0).write(&mut w).unwrap();
    for leaf in [0x000C, 0x0401, 0x0402, 0x000B] {
        w.request(Variable::attribute(leaf)).unwrap();
    }
    Object::ONU.write(&mut w).unwrap();
    for leaf in [0x0002, 0x010D, 0x0013] {
        w.request(Variable::attribute(leaf)).unwrap();
    }
    Object::network_port(0).write(&mut w).unwrap();
    for v in [
        Variable::attribute(0x021D),
        Variable::attribute(0x0221),
        Variable::attribute(0x0201),
        Variable::new(0x07, 0x0008),
    ] {
        w.request(v).unwrap();
    }
    let request = frame(OLT_MAC, Flags::STABLE, Opcode::GetRequest, &w.finish()).unwrap();
    let answers = b.inject(&request);
    assert_eq!(answers.len(), 1);
    let answer = &answers[0];
    assert_eq!(answer[21], 0x02);
    let values: Vec<(Variable, Payload<'_>)> = Tlvs::new(&answer[22..], Dialect::default())
        .map(|t| t.unwrap())
        .filter(|t| !t.variable.is_object())
        .map(|t| (t.variable, t.payload))
        .collect();
    let v = |leaf| Variable::attribute(leaf);
    assert_eq!(
        values,
        [
            (v(0x000C), Payload::Value(&[1])),
            (v(0x0401), Payload::Value(&[0x02, 0x58])),
            (v(0x0402), Payload::Value(&[2])),
            (v(0x000B), Payload::Value(&[1, 1, 0x80, 0x00])),
            (v(0x0002), Payload::Value(&ONU_MAC.0)),
            (v(0x010D), Payload::Value(&[1, 2, 0x14, 0x5A, 1, 2, 0x0A, 0x0A])),
            (v(0x0013), Payload::Code(status::UNSUPPORTED)),
            (v(0x021D), Payload::Value(&[0, 0, 0, 0, 0, 0, 0x2A, 0x71])),
            (v(0x0221), Payload::Value(&[0, 0, 0, 0, 0, 0, 0, 3])),
            (v(0x0201), Payload::Value(&[0; 8])),
            (Variable::new(0x07, 0x0008), Payload::Value(&[0; 8])),
        ]
    );
}
