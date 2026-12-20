//! The provisioning sequence as measured on a live line, played by the
//! simulated OLT, every Set read back by a Get: the ONU must answer from the
//! state it is in, and must not need the bring-up policy that acknowledges
//! what the hardware did not do.

mod common;

use common::*;
use dpoe_oam::dpoe::object::Object;
use dpoe_oam::dpoe::{Variable, status};
use olt_sim::{OltConfig, Reason, Verdict};
use onu_oam::sim::Call;
use onu_oam::{Config, Event, Permissions};

const ARMED: Permissions = Permissions::transmit_and_laser();

fn measured_olt() -> OltConfig {
    OltConfig::measured(OLT_MAC, Some(OPERATOR))
}

fn rules(b: &Bench) -> Vec<(String, bool)> {
    b.events
        .iter()
        .filter_map(|e| match e {
            Event::Rule { description, enforced } => Some((description.clone(), *enforced)),
            _ => None,
        })
        .collect()
}

fn platform_failures(b: &Bench) -> Vec<&'static str> {
    b.events
        .iter()
        .filter_map(|e| match e {
            Event::Platform { operation, .. } => Some(*operation),
            _ => None,
        })
        .collect()
}

#[test]
fn the_measured_sequence_is_provisioned_and_read_back() {
    let cfg = gateway_config();
    assert!(!cfg.policy.acknowledge_unapplied && !cfg.policy.accept_unenforced_rules);
    let mut b = Bench::new(cfg, ARMED, measured_olt());
    assert!(b.run_until(10_000, Bench::settled));
    assert_eq!(*b.olt.verdict(), Verdict::InService);
    assert_eq!(
        b.olt.completed(),
        [
            "capability get",
            "capability get",
            "capability get",
            "capability get",
            "capability get",
            "capability get",
            "operator probe",
            "encryption",
            "read back: encryption",
            "queue configuration",
            "read back: queue configuration",
            "user port disabled",
            "read back: user port disabled",
            "user-port rules",
            "read back: user-port rules",
            "report threshold",
            "read back: report threshold",
            "PON-port rules",
            "read back: PON-port rules",
            "user port enabled",
            "read back: user port enabled",
            "operator gate",
            "enable user traffic",
            "read back: user traffic",
        ]
    );
    // Applied, in the order of the line.
    let user_port = Object::user_port(0);
    let pon_port = Object::network_port(0);
    let provisioning: Vec<&Call> = b.hw.calls.iter().skip_while(|c| **c != Call::QueueConfig).collect();
    assert_eq!(
        provisioning,
        [
            &Call::QueueConfig,
            &Call::UserPort { port: 0, enabled: false },
            &Call::AddRule { port: user_port, vlans: vec![835] },
            &Call::AddRule { port: user_port, vlans: vec![836] },
            &Call::ReportThresholds { link: 0, first: Some(0x8000) },
            &Call::AddRule { port: pon_port, vlans: vec![835] },
            &Call::AddRule { port: pon_port, vlans: vec![836] },
            &Call::UserPort { port: 0, enabled: true },
            &Call::UserTraffic { link: 0, enabled: true },
        ]
    );
    // Each rule translated, and enforced by this hardware.
    assert_eq!(
        rules(&b),
        [
            ("user-port 0 ingress, precedence 9: C-VLAN 835, forward to queue 0 of link 0".to_string(), true),
            ("user-port 0 ingress, precedence 10: C-VLAN 836, forward to queue 1 of link 0".to_string(), true),
            (
                "pon-port 0 ingress, precedence 9: C-VLAN 835, replace C-tag 0 with TPID 0x8100 PCP 7 DEI 0 VID \
                 from the frame, forward to queue 0 of user-port 0"
                    .to_string(),
                true
            ),
            ("pon-port 0 ingress, precedence 10: C-VLAN 836, forward to queue 1 of user-port 0".to_string(), true),
        ]
    );
    assert!(platform_failures(&b).is_empty());
}

/// A forwarding engine without a classifier: the rules end the registration,
/// unless the policy accepts rules that are valid but not enforced. That
/// policy covers nothing else.
#[test]
fn rules_without_a_classifier() {
    let run = |cfg: Config, failing: Option<&'static str>| {
        let mut b = Bench::new(cfg, ARMED, measured_olt());
        b.hw.classifier = false;
        b.hw.failing.extend(failing);
        assert!(b.run_until(10_000, Bench::settled));
        b
    };
    let b = run(gateway_config(), None);
    assert_eq!(
        *b.olt.verdict(),
        Verdict::Deregistered(Reason::SetRefused {
            step: "user-port rules",
            variable: Variable::action(0x0502),
            status: status::HARDWARE_FAILURE
        })
    );
    // Both rules of the Set were tried; none is kept.
    assert_eq!(platform_failures(&b), ["add_rule", "add_rule"]);
    assert!(b.onu.rules().is_empty());

    let mut cfg = gateway_config();
    cfg.policy.accept_unenforced_rules = true;
    let b = run(cfg.clone(), None);
    assert_eq!(*b.olt.verdict(), Verdict::InService);
    assert!(b.hw.rules.is_empty());
    // Kept, read back, and said not to be enforced.
    assert_eq!(b.onu.rules().len(), 4);
    assert!(rules(&b).iter().all(|(_, enforced)| !enforced));
    assert_eq!(rules(&b).len(), 4);
    assert!(platform_failures(&b).is_empty());

    // The user port is not a rule.
    let b = run(cfg, Some("set_user_port"));
    assert_eq!(
        *b.olt.verdict(),
        Verdict::Deregistered(Reason::SetRefused {
            step: "user port disabled",
            variable: Variable::new(0x09, 0x0005),
            status: status::HARDWARE_FAILURE
        })
    );
}

/// A rule that sends frames to a queue the OLT did not configure is refused
/// as bad parameters, and the hardware never sees it.
#[test]
fn a_rule_outside_the_queue_configuration_is_refused_before_the_hardware() {
    let mut olt = measured_olt();
    // One queue per link: the second upstream rule names queue 1.
    olt.queue_config.links = vec![vec![0x14]];
    let mut b = Bench::new(gateway_config(), ARMED, olt);
    assert!(b.run_until(10_000, Bench::settled));
    assert_eq!(
        *b.olt.verdict(),
        Verdict::Deregistered(Reason::SetRefused {
            step: "user-port rules",
            variable: Variable::action(0x0502),
            status: status::BAD_PARAMETERS
        })
    );
    let added: Vec<&Call> = b.hw.calls.iter().filter(|c| matches!(c, Call::AddRule { .. })).collect();
    assert_eq!(added, [&Call::AddRule { port: Object::user_port(0), vlans: vec![835] }]);
}

/// Under the bring-up policy, what was acknowledged is read back as set,
/// even though the hardware did not do it: the policy says so, and the
/// warnings of the log are the only trace.
#[test]
fn the_bring_up_policy_reads_back_what_it_acknowledged() {
    let mut cfg = gateway_config();
    cfg.policy.acknowledge_unapplied = true;
    let mut b = Bench::new(cfg, ARMED, measured_olt());
    b.hw.failing.extend(["set_user_port", "add_rule"]);
    assert!(b.run_until(10_000, Bench::settled));
    assert_eq!(*b.olt.verdict(), Verdict::InService);
    assert!(b.hw.rules.is_empty());
    assert_eq!(b.onu.rules().len(), 4);
    assert!(platform_failures(&b).contains(&"set_user_port"));
}
