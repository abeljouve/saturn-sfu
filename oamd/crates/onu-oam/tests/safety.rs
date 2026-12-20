//! The guards: listen-only by default, the laser behind its own permission,
//! pushed updates and reset requests refused.

mod common;

use common::*;
use dpoe_oam::dpoe::file::{FileTransfer, response};
use dpoe_oam::dpoe::object::Object;
use dpoe_oam::dpoe::{Dialect, ListWriter, Opcode, Statuses, Variable, frame, status};
use dpoe_oam::pdu::Flags;
use olt_sim::{FileOutcome, Verdict};
use onu_oam::sim::{Call, SimPlatform};
use onu_oam::{Event, FileTransferPolicy, Laser, MpcpStatus, Onu, Permissions, ResetPolicy};

const ARMED: Permissions = Permissions::transmit_and_laser();

/// A Set Request of one container on the ONU object.
fn set_request(variable: Variable, value: &[u8]) -> Vec<u8> {
    let mut w = ListWriter::for_frame(Dialect::default());
    Object::ONU.write(&mut w).unwrap();
    if value.is_empty() {
        w.code(variable, status::OK).unwrap();
    } else {
        w.value(variable, value).unwrap();
    }
    frame(OLT_MAC, Flags::STABLE, Opcode::SetRequest, &w.finish()).unwrap()
}

/// The statuses of a Set Response frame.
fn statuses(response: &[u8]) -> Vec<(Variable, u8)> {
    assert_eq!(response[21], 0x04);
    Statuses::new(&response[22..], Dialect::default()).map(Result::unwrap).collect()
}

#[test]
fn the_default_permissions_are_listen_only() {
    let p = Permissions::default();
    assert_eq!(p, Permissions::LISTEN_ONLY);
    assert!(!p.may_transmit() && !p.may_fire_laser());
    assert!(Permissions::transmit().may_transmit() && !Permissions::transmit().may_fire_laser());
    assert!(ARMED.may_transmit() && ARMED.may_fire_laser());
}

#[test]
fn listen_only_sends_nothing_and_forces_the_transmitter_off() {
    let mut b = Bench::new(gateway_config(), Permissions::LISTEN_ONLY, gateway_olt());
    // The OLT plays its whole dialogue; the ONU overhears it.
    b.olt_speaks_anyway = true;
    b.run_for(10_000);
    assert!(b.heard.len() > 5);
    assert!(b.sent.is_empty());
    assert_eq!(b.hw.calls, [Call::MpcpRegistration(false), Call::Laser(Laser::Off)]);
    assert!(!b.hw.may_emit_light());
    assert_eq!(b.onu.mpcp(), MpcpStatus::Unregistered);
    assert!(b.events.contains(&Event::Started { transmit: false, laser: false }));
    // What was overheard is described.
    assert!(
        b.events
            .iter()
            .any(|e| matches!(e, Event::Heard { from, what } if *from == OLT_MAC && what.starts_with("information")))
    );
}

#[test]
fn listen_only_holds_even_on_a_mac_that_is_registered() {
    let mut hw = SimPlatform::new(Some(LLID));
    hw.forced_llid = Some(LLID);
    let mut b = Bench::with_hardware(gateway_config(), Permissions::LISTEN_ONLY, gateway_olt(), hw);
    b.run_for(1_000);
    assert_eq!(b.onu.mpcp(), MpcpStatus::Registered { llid: LLID });
    b.run_for(9_000);
    assert!(b.heard.len() > 5);
    assert!(b.sent.is_empty());
    assert_eq!(b.hw.calls, [Call::MpcpRegistration(false), Call::Laser(Laser::Off)]);
    // The OLT, unanswered, gives up.
    assert!(matches!(b.olt.verdict(), Verdict::Deregistered(_)));
    // Stopping changes nothing but repeats the forcing off.
    let out = b.onu.stop(&mut b.hw);
    assert!(out.frames.is_empty());
    assert_eq!(b.hw.calls[2..], [Call::MpcpRegistration(false), Call::Laser(Laser::Off)]);
}

#[test]
fn transmitting_without_the_laser_permission_never_arms_the_transmitter() {
    // A bench without optics: the link is up by other means.
    let mut hw = SimPlatform::new(None);
    hw.forced_llid = Some(LLID);
    let mut b = Bench::with_hardware(gateway_config(), Permissions::transmit(), gateway_olt(), hw);
    assert!(b.run_until(10_000, Bench::settled));
    assert_eq!(*b.olt.verdict(), Verdict::InService);
    assert_eq!(b.hw.calls[..2], [Call::MpcpRegistration(false), Call::Laser(Laser::Off)]);
    assert!(!b.hw.calls.contains(&Call::MpcpRegistration(true)));
    assert!(!b.hw.calls.contains(&Call::Laser(Laser::On)));
    assert!(!b.hw.may_emit_light());
    // The OLT asks for the transmitter back on: acknowledged, not done.
    let answers = b.inject(&set_request(Variable::action(0x0605), &[0, 0]));
    assert_eq!(statuses(&answers[0]), [(Variable::action(0x0605), status::OK)]);
    assert!(b.events.contains(&Event::LaserRequest { laser: Laser::On, applied: false }));
    assert!(!b.hw.calls.contains(&Call::Laser(Laser::On)));
}

#[test]
fn without_the_laser_permission_the_mac_never_registers_on_a_live_fibre() {
    let mut b = Bench::new(gateway_config(), Permissions::transmit(), gateway_olt());
    b.run_for(5_000);
    assert_eq!(b.onu.mpcp(), MpcpStatus::Unregistered);
    assert_eq!(*b.olt.verdict(), Verdict::Idle);
    assert!(b.sent.is_empty());
    assert_eq!(b.hw.calls, [Call::MpcpRegistration(false), Call::Laser(Laser::Off)]);
}

#[test]
fn the_laser_permission_arms_registration_at_start_and_stop_disarms_it() {
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    assert_eq!(b.hw.calls, [Call::Laser(Laser::On), Call::MpcpRegistration(true)]);
    assert!(b.run_until(10_000, Bench::in_service));
    let before = b.hw.calls.len();
    let out = b.onu.stop(&mut b.hw);
    assert!(out.events.contains(&Event::Stopped));
    assert_eq!(b.hw.calls[before..before + 2], [Call::MpcpRegistration(false), Call::Laser(Laser::Off)]);
    assert!(!b.hw.may_emit_light() && !b.hw.traffic_open(0));
    assert!(b.hw.keys.is_empty() && b.hw.rules.is_empty());
    // Stopped: frames and time have no effect any more.
    let calls = b.hw.calls.len();
    let request = set_request(Variable::action(0x0601), &[]);
    assert!(b.onu.on_frame(b.now, &request, &mut b.hw).frames.is_empty());
    assert!(b.onu.poll(b.now + 10_000, &mut b.hw).frames.is_empty());
    assert_eq!(b.hw.calls.len(), calls);
    assert_eq!(b.onu.deadline(), None);
}

#[test]
fn a_transmitter_that_cannot_be_turned_on_is_not_armed() {
    let mut hw = SimPlatform::new(Some(LLID));
    hw.failing.push("set_laser");
    let mut onu = Onu::new(gateway_config(), ARMED);
    let out = onu.start(0, &mut hw);
    assert!(out.events.contains(&Event::Platform { operation: "set_laser", error: onu_oam::PlatformError::Failed }));
    assert!(hw.calls.is_empty());
    assert!(!hw.registration_armed);
}

#[test]
fn the_olt_can_always_turn_the_transmitter_off() {
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::in_service));
    let answers = b.inject(&set_request(Variable::action(0x0605), &[0x00, 0x1E]));
    assert_eq!(statuses(&answers[0]), [(Variable::action(0x0605), status::OK)]);
    assert_eq!(b.hw.laser, Laser::OffFor(30));
    b.inject(&set_request(Variable::action(0x0605), &[0xFF, 0xFF]));
    assert_eq!(b.hw.laser, Laser::Off);
    assert!(b.events.contains(&Event::LaserRequest { laser: Laser::Off, applied: true }));
    // Back on, since this agent holds the laser permission.
    b.inject(&set_request(Variable::action(0x0605), &[0, 0]));
    assert_eq!(b.hw.laser, Laser::On);
}

#[test]
fn a_pushed_file_is_refused_and_provisioning_goes_on() {
    let mut olt = gateway_olt();
    olt.push_file = true;
    let mut b = Bench::new(gateway_config(), ARMED, olt);
    assert!(b.run_until(10_000, Bench::settled));
    assert_eq!(b.olt.file_outcome(), FileOutcome::Refused(response::NO_ACCESS));
    assert_eq!(*b.olt.verdict(), Verdict::InService);
    assert!(b.events.iter().any(
        |e| matches!(e, Event::FileTransferRefused { what, code: Some(response::NO_ACCESS) } if what.contains("image"))
    ));
}

#[test]
fn a_silent_file_policy_does_not_answer_the_offer() {
    let mut cfg = gateway_config();
    cfg.policy.file_transfer = FileTransferPolicy::Silent;
    let mut olt = gateway_olt();
    olt.push_file = true;
    let mut b = Bench::new(cfg, ARMED, olt);
    assert!(b.run_until(10_000, Bench::settled));
    assert_eq!(b.olt.file_outcome(), FileOutcome::Ignored);
    assert_eq!(*b.olt.verdict(), Verdict::InService);
    assert!(b.events.iter().any(|e| matches!(e, Event::FileTransferRefused { code: None, .. })));
}

#[test]
fn no_policy_accepts_a_file() {
    let mut cfg = gateway_config();
    // Even the success code, configured as the refusal, is not sent.
    cfg.policy.file_transfer = FileTransferPolicy::Refuse(response::OK);
    let mut olt = gateway_olt();
    olt.push_file = true;
    let mut b = Bench::new(cfg, ARMED, olt);
    assert!(b.run_until(10_000, Bench::settled));
    assert_eq!(b.olt.file_outcome(), FileOutcome::Refused(response::NO_ACCESS));
}

#[test]
fn data_blocks_are_refused_one_by_one_up_to_a_rate() {
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::in_service));
    // Start of a fresh second.
    b.run_for(1_000 - b.now % 1_000);
    let mut refusals = Vec::new();
    for block in 1..=25u16 {
        let data = FileTransfer::Data { block, data: &[0x5A; 1000] }.frame(OLT_MAC, Flags::STABLE).unwrap();
        refusals.extend(b.inject(&data));
    }
    assert_eq!(refusals.len(), 10);
    for (i, f) in refusals.iter().enumerate() {
        assert_eq!(
            FileTransfer::parse(&f[22..]),
            Ok(FileTransfer::Ack { block: i as u16 + 1, code: response::NO_ACCESS })
        );
    }
    // An acknowledgment from the OLT means nothing to an ONU that sends no file.
    let ack = FileTransfer::Ack { block: 0, code: response::OK }.frame(OLT_MAC, Flags::STABLE).unwrap();
    assert!(b.inject(&ack).is_empty());
    // The link is untouched.
    assert!(b.onu.in_service());
}

#[test]
fn a_reset_request_is_refused_by_default() {
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::in_service));
    let answers = b.inject(&set_request(Variable::action(0x0001), &[]));
    assert_eq!(statuses(&answers[0]), [(Variable::action(0x0001), status::UNSUPPORTED)]);
    assert!(b.events.contains(&Event::ResetRequest { honored: false }));
    assert!(!b.hw.calls.contains(&Call::Reset));
    assert!(b.onu.in_service());
}

#[test]
fn the_reset_policies() {
    for (policy, want_status, want_reset) in [
        (ResetPolicy::AcknowledgeOnly, status::OK, false),
        (ResetPolicy::Honor, status::OK, true),
        (ResetPolicy::Refuse(status::SYSTEM_BUSY), status::SYSTEM_BUSY, false),
        // A refusal status that is not a code is replaced.
        (ResetPolicy::Refuse(0x05), status::UNDETERMINED, false),
    ] {
        let mut cfg = gateway_config();
        cfg.policy.reset = policy;
        let mut b = Bench::new(cfg, ARMED, gateway_olt());
        assert!(b.run_until(10_000, Bench::in_service));
        let answers = b.inject(&set_request(Variable::action(0x0001), &[]));
        assert_eq!(statuses(&answers[0]), [(Variable::action(0x0001), want_status)], "{policy:?}");
        assert_eq!(b.hw.calls.contains(&Call::Reset), want_reset, "{policy:?}");
    }
}

#[test]
fn frames_of_this_onu_or_for_another_station_are_ignored() {
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::in_service));
    let calls = b.hw.calls.len();
    // Its own frame, looped back by the interface.
    let mut own = set_request(Variable::action(0x0602), &[]);
    own[6..12].copy_from_slice(&ONU_MAC.0);
    assert!(b.inject(&own).is_empty());
    // A unicast frame for another station.
    let mut other = set_request(Variable::action(0x0602), &[]);
    other[..6].copy_from_slice(&[0x00, 0x00, 0x5E, 0x00, 0x53, 0x77]);
    assert!(b.inject(&other).is_empty());
    // Not a slow protocol at all.
    let mut ip = set_request(Variable::action(0x0602), &[]);
    ip[12..14].copy_from_slice(&[0x08, 0x00]);
    assert!(b.inject(&ip).is_empty());
    assert_eq!(b.hw.calls.len(), calls);
    assert!(b.onu.in_service());
    // The same request, addressed to the ONU itself, is carried out.
    let mut unicast = set_request(Variable::action(0x0602), &[]);
    unicast[..6].copy_from_slice(&ONU_MAC.0);
    assert_eq!(b.inject(&unicast).len(), 1);
    assert!(!b.onu.in_service());
}

#[test]
fn nothing_happens_before_start() {
    let mut hw = SimPlatform::new(Some(LLID));
    let mut onu = Onu::new(gateway_config(), ARMED);
    let request = set_request(Variable::action(0x0601), &[]);
    let out = onu.on_frame(0, &request, &mut hw);
    assert!(out.frames.is_empty() && out.events.is_empty());
    let out = onu.poll(1_000, &mut hw);
    assert!(out.frames.is_empty() && out.events.is_empty());
    assert!(hw.calls.is_empty());
    assert_eq!(onu.deadline(), None);
    assert!(onu.stop(&mut hw).events.is_empty());
}

#[test]
fn the_fec_mode_is_applied_and_read_back() {
    let fec = Variable::attribute(0x0605);
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::in_service));
    // Downstream, then upstream.
    let answers = b.inject(&set_request(fec, &[1, 0]));
    assert_eq!(statuses(&answers[0]), [(fec, status::OK)]);
    assert_eq!(b.hw.calls.last(), Some(&Call::Fec { link: 0, downstream: true, upstream: false }));
    let answers = b.inject(&set_request(fec, &[1, 1]));
    assert_eq!(statuses(&answers[0]), [(fec, status::OK)]);
    assert_eq!(b.hw.fec[&0], (true, true));
    // Anything else is not a mode.
    let calls = b.hw.calls.len();
    for bad in [&[1u8][..], &[2, 0], &[0, 7], &[]] {
        let answers = b.inject(&set_request(fec, bad));
        assert_eq!(statuses(&answers[0]), [(fec, status::BAD_PARAMETERS)], "{bad:?}");
    }
    assert_eq!(b.hw.calls.len(), calls);
    // A hardware that fails to apply it says so.
    b.hw.failing.push("set_fec");
    let answers = b.inject(&set_request(fec, &[0, 0]));
    assert_eq!(statuses(&answers[0]), [(fec, status::HARDWARE_FAILURE)]);
    assert_eq!(b.hw.fec[&0], (true, true));
}

#[test]
fn unknown_and_unhandled_variables() {
    use onu_oam::UnhandledSet;
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::in_service));
    let calls = b.hw.calls.len();
    // Settable in the dictionary, not acted upon: acknowledged without effect.
    let answers = b.inject(&set_request(Variable::attribute(0x000D), &[1]));
    assert_eq!(statuses(&answers[0]), [(Variable::attribute(0x000D), status::OK)]);
    // Read-only and unknown variables cannot be set.
    let answers = b.inject(&set_request(Variable::attribute(0x0006), &[1]));
    assert_eq!(statuses(&answers[0]), [(Variable::attribute(0x0006), status::UNSUPPORTED)]);
    let answers = b.inject(&set_request(Variable::attribute(0x7777), &[1]));
    assert_eq!(statuses(&answers[0]), [(Variable::attribute(0x7777), status::UNSUPPORTED)]);
    assert_eq!(b.hw.calls.len(), calls);

    let mut cfg = gateway_config();
    cfg.policy.unhandled_set = UnhandledSet::Unsupported;
    let mut b = Bench::new(cfg, ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::in_service));
    let answers = b.inject(&set_request(Variable::attribute(0x000D), &[1]));
    assert_eq!(statuses(&answers[0]), [(Variable::attribute(0x000D), status::UNSUPPORTED)]);
}
