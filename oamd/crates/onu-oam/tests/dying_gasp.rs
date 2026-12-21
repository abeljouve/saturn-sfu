//! The dying gasp frame: what the hardware is handed, when, and what is
//! left of it when the registration ends.

mod common;

use common::*;
use dpoe_oam::discovery::State;
use onu_oam::sim::{Call, SimPlatform};
use onu_oam::{Event, MpcpStatus, Permissions};

const ARMED: Permissions = Permissions::transmit_and_laser();

/// The DPoE dying gasp event of the unit, on a link whose discovery is
/// complete at both ends.
fn expected() -> Vec<u8> {
    let mut f = vec![0x01, 0x80, 0xC2, 0x00, 0x00, 0x02];
    f.extend_from_slice(&ONU_MAC.0);
    // EtherType, subtype; flags: local and remote stable, Critical Event,
    // Dying Gasp; code: Event Notification.
    f.extend_from_slice(&[0x88, 0x09, 0x03, 0x00, 0x56, 0x01]);
    // Sequence number.
    f.extend_from_slice(&[0x00, 0x00]);
    // Organization-specific event: length, DPoE OUI, dying gasp, raised.
    f.extend_from_slice(&[0xFE, 0x0E, 0x00, 0x10, 0x00, 0x41, 0x01]);
    f.extend_from_slice(&[0; 7]);
    f.resize(60, 0);
    f
}

fn gasps(b: &Bench) -> Vec<Option<usize>> {
    b.hw.calls
        .iter()
        .filter_map(|c| match c {
            Call::DyingGasp { link: 0, len } => Some(*len),
            _ => None,
        })
        .collect()
}

fn notes(b: &Bench, text: &str) -> usize {
    b.events.iter().filter(|e| matches!(e, Event::Note(n) if n.contains(text))).count()
}

fn in_service() -> Bench {
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    assert!(b.run_until(10_000, Bench::in_service));
    b
}

#[test]
fn the_frame_is_handed_over_once_the_discovery_is_complete() {
    let mut b = in_service();
    assert_eq!(b.onu.discovery_state(), State::SendAny);
    assert_eq!(gasps(&b), [Some(60)]);
    // After the registration, before any provisioning.
    let at = b.hw.calls.iter().position(|c| matches!(c, Call::DyingGasp { .. })).unwrap();
    assert_eq!(b.hw.calls[at - 1], Call::MpcpRegistration(true));
    // The same bytes are not handed over again.
    b.run_for(3_000);
    assert_eq!(gasps(&b), [Some(60)]);
    // Never sent by the agent itself.
    assert!(b.sent.iter().all(|f| f[17] != 0x01));
}

#[test]
fn the_frame_is_the_dpoe_dying_gasp_event() {
    let b = in_service();
    let frame = &b.hw.dying_gasp[&0];
    assert_eq!(frame, &expected());
    assert_eq!(frame.len(), 60);
    assert_eq!(frame[..6], [0x01, 0x80, 0xC2, 0x00, 0x00, 0x02]);
    assert_eq!(frame[6..12], ONU_MAC.0);
    assert_eq!(frame[12..15], [0x88, 0x09, 0x03]);
    let flags = u16::from_be_bytes([frame[15], frame[16]]);
    assert_eq!(flags & 0x0006, 0x0006, "critical event and dying gasp");
    assert_eq!(flags & 0x0078, 0x0050, "local and remote stable");
    assert_eq!(frame[17], 0x01);
}

#[test]
fn nothing_is_handed_over_without_the_right_to_transmit() {
    let mut hw = SimPlatform::new(Some(LLID));
    hw.forced_llid = Some(LLID);
    let mut b = Bench::with_hardware(gateway_config(), Permissions::LISTEN_ONLY, gateway_olt(), hw);
    b.run_for(5_000);
    assert_eq!(b.onu.mpcp(), MpcpStatus::Registered { llid: LLID });
    assert!(gasps(&b).is_empty() && b.hw.dying_gasp.is_empty());
}

#[test]
fn nothing_is_handed_over_before_the_discovery_is_complete() {
    let mut b = Bench::new(gateway_config(), ARMED, gateway_olt());
    // The MAC registers, but no OAMPDU of the OLT reaches the agent.
    b.downstream_up = false;
    b.run_for(3_000);
    assert!(matches!(b.onu.mpcp(), MpcpStatus::Registered { .. }));
    assert_ne!(b.onu.discovery_state(), State::SendAny);
    assert!(gasps(&b).is_empty());
}

#[test]
fn the_frame_is_dropped_with_the_provisioning() {
    // The OLT falls silent: the link is lost.
    let mut b = in_service();
    b.downstream_up = false;
    b.run_for(6_000);
    assert!(b.events.contains(&Event::LinkLost));
    assert_eq!(gasps(&b), [Some(60), None]);
    assert!(b.hw.dying_gasp.is_empty());

    // The agent stops.
    let mut b = in_service();
    b.onu.stop(&mut b.hw);
    assert_eq!(gasps(&b), [Some(60), None]);
    assert!(b.hw.dying_gasp.is_empty());
}

#[test]
fn a_new_registration_hands_the_frame_over_again() {
    let mut b = in_service();
    b.hw.olt_llid = None;
    b.run_for(200);
    assert_eq!(gasps(&b), [Some(60), None]);
    b.olt = olt_sim::Olt::new(gateway_olt());
    b.hw.olt_llid = Some(LLID + 1);
    assert!(b.run_until(10_000, Bench::in_service));
    assert_eq!(gasps(&b), [Some(60), None, Some(60)]);
    assert_eq!(b.hw.dying_gasp[&0], expected());
}

#[test]
fn a_platform_without_a_dying_gasp_is_tolerated() {
    let mut hw = SimPlatform::new(Some(LLID));
    hw.dying_gasp_support = false;
    let mut b = Bench::with_hardware(gateway_config(), ARMED, gateway_olt(), hw);
    assert!(b.run_until(10_000, Bench::in_service));
    assert_eq!(notes(&b, "dying gasp"), 1);
    assert!(!b.events.iter().any(|e| matches!(e, Event::Platform { operation: "set_dying_gasp", .. })));
    // Not asked again, not even for a new registration.
    b.hw.olt_llid = None;
    b.run_for(200);
    b.olt = olt_sim::Olt::new(gateway_olt());
    b.hw.olt_llid = Some(LLID);
    assert!(b.run_until(10_000, Bench::in_service));
    assert_eq!(notes(&b, "dying gasp"), 1);
    assert!(gasps(&b).is_empty());
}

#[test]
fn a_failure_is_reported_once_and_tried_again_at_the_next_change() {
    let mut hw = SimPlatform::new(Some(LLID));
    hw.failing.push("set_dying_gasp");
    let mut b = Bench::with_hardware(gateway_config(), ARMED, gateway_olt(), hw);
    assert!(b.run_until(10_000, Bench::in_service));
    let failures = |b: &Bench| {
        b.events.iter().filter(|e| matches!(e, Event::Platform { operation: "set_dying_gasp", .. })).count()
    };
    b.run_for(2_000);
    assert_eq!(failures(&b), 1);
    // Nothing was held, so nothing is dropped at the end of the registration.
    b.hw.failing.clear();
    b.hw.olt_llid = None;
    b.run_for(200);
    assert!(gasps(&b).is_empty());
    // A new registration is a new frame to hand over.
    b.olt = olt_sim::Olt::new(gateway_olt());
    b.hw.olt_llid = Some(LLID);
    assert!(b.run_until(10_000, Bench::in_service));
    assert_eq!(gasps(&b), [Some(60)]);
    assert_eq!(failures(&b), 1);
}
