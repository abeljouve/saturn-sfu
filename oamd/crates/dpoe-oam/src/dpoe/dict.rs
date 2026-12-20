//! The dictionary of DPoE variables: what a branch and leaf name, and
//! whether the variable can be read, written or invoked.
//!
//! The leaves are grouped by their high byte: `00` the ONU itself, `01`
//! bridging, `02` statistics, `03` alarms, `04` security, `05` frame
//! processing, `06` service level. The names are descriptive; those of the
//! per-size frame counters (`0203` to `0211`) are indicative only and are to
//! be checked against the DPoE OAM specification before anything relies on
//! them.

use super::{Variable, branch};

/// What can be done with a variable.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    /// Get only.
    Read,
    /// Get and Set.
    ReadWrite,
    /// Set only: invoking it does something.
    Action,
}

/// One variable of the dictionary.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Entry {
    pub variable: Variable,
    pub name: &'static str,
    pub access: Access,
}

const fn attr(leaf: u16, name: &'static str, access: Access) -> Entry {
    Entry { variable: Variable::new(branch::ATTRIBUTE, leaf), name, access }
}

const fn action(leaf: u16, name: &'static str) -> Entry {
    Entry { variable: Variable::new(branch::ACTION, leaf), name, access: Access::Action }
}

const fn std_attr(leaf: u16, name: &'static str) -> Entry {
    Entry { variable: Variable::new(branch::STD_ATTRIBUTE, leaf), name, access: Access::Read }
}

const fn std_action(leaf: u16, name: &'static str) -> Entry {
    Entry { variable: Variable::new(branch::STD_ACTION, leaf), name, access: Access::Action }
}

use Access::{Read, ReadWrite};

/// Every variable known, in no particular order.
pub static ENTRIES: &[Entry] = &[
    // The ONU.
    attr(0x0002, "ONU ID", Read),
    attr(0x0003, "firmware information", Read),
    attr(0x0004, "chip information", Read),
    attr(0x0005, "date of manufacture", Read),
    attr(0x0006, "manufacturer information", Read),
    attr(0x0007, "maximum logical links", Read),
    attr(0x0008, "number of network ports", Read),
    attr(0x0009, "number of user ports", Read),
    attr(0x000A, "packet buffer", Read),
    attr(0x000B, "report thresholds", ReadWrite),
    attr(0x000C, "logical link forwarding state", Read),
    attr(0x000D, "OAM frame rate", ReadWrite),
    attr(0x000E, "manufacturer organization name", Read),
    attr(0x000F, "firmware manufacturing time varying controls", ReadWrite),
    attr(0x0010, "port type", Read),
    attr(0x0011, "vendor name", Read),
    attr(0x0012, "model number", Read),
    attr(0x0013, "hardware version", Read),
    attr(0x0014, "EPON mode", Read),
    attr(0x0015, "software bundle", Read),
    action(0x0001, "reset ONU"),
    // Bridging.
    attr(0x0101, "dynamic learning table size", Read),
    attr(0x0102, "dynamic address age limit", ReadWrite),
    attr(0x0103, "dynamic MAC table", Read),
    attr(0x0104, "static MAC table", Read),
    attr(0x0105, "user port auto-negotiation", ReadWrite),
    attr(0x0106, "source address admission control", ReadWrite),
    attr(0x0107, "MAC learning minimum guarantee", ReadWrite),
    attr(0x0108, "MAC learning maximum allowed", ReadWrite),
    attr(0x0109, "MAC learning aggregate limit", ReadWrite),
    attr(0x010A, "length error discard", ReadWrite),
    attr(0x010B, "flood unknown", ReadWrite),
    attr(0x010C, "local switching", ReadWrite),
    attr(0x010D, "link and queue configuration", ReadWrite),
    attr(0x010E, "firmware file name", Read),
    attr(0x010F, "MAC table full behavior", ReadWrite),
    attr(0x0110, "multicast link", Read),
    action(0x0101, "clear dynamic MAC table"),
    action(0x0102, "add dynamic MAC address"),
    action(0x0103, "delete dynamic MAC address"),
    action(0x0104, "clear static MAC table"),
    action(0x0105, "add static MAC address"),
    action(0x0106, "delete static MAC address"),
    action(0x0107, "configure multicast link"),
    // Statistics.
    attr(0x0201, "frames received", Read),
    attr(0x0202, "frames transmitted", Read),
    attr(0x0203, "frames received too short", Read),
    attr(0x0204, "frames received, 64 bytes", Read),
    attr(0x0205, "frames received, 65 to 127 bytes", Read),
    attr(0x0206, "frames received, 128 to 255 bytes", Read),
    attr(0x0207, "frames received, 256 to 511 bytes", Read),
    attr(0x0208, "frames received, 512 to 1023 bytes", Read),
    attr(0x0209, "frames received, 1024 to 1518 bytes", Read),
    attr(0x020A, "frames received, 1519 bytes and more", Read),
    attr(0x020B, "frames transmitted, 64 bytes", Read),
    attr(0x020C, "frames transmitted, 65 to 127 bytes", Read),
    attr(0x020D, "frames transmitted, 128 to 255 bytes", Read),
    attr(0x020E, "frames transmitted, 256 to 511 bytes", Read),
    attr(0x020F, "frames transmitted, 512 to 1023 bytes", Read),
    attr(0x0210, "frames transmitted, 1024 to 1518 bytes", Read),
    attr(0x0211, "frames transmitted, 1519 bytes and more", Read),
    attr(0x0212, "queue delay threshold", ReadWrite),
    attr(0x0213, "queue delay", Read),
    attr(0x0214, "frames dropped", Read),
    attr(0x0215, "bytes dropped", Read),
    attr(0x0216, "bytes delayed", Read),
    attr(0x0217, "transmit bytes unused", Read),
    attr(0x021D, "optical monitoring: temperature", Read),
    attr(0x021E, "optical monitoring: supply voltage", Read),
    attr(0x021F, "optical monitoring: transmit bias", Read),
    attr(0x0220, "optical monitoring: transmit power", Read),
    attr(0x0221, "optical monitoring: receive power", Read),
    attr(0x022F, "control frames received", Read),
    attr(0x0230, "control frames transmitted", Read),
    attr(0x0231, "control frames discarded", Read),
    attr(0x0232, "control bytes received", Read),
    attr(0x0233, "control bytes transmitted", Read),
    attr(0x0234, "control bytes discarded", Read),
    action(0x0201, "clear counters"),
    // Alarms.
    attr(0x0301, "port statistic threshold", ReadWrite),
    attr(0x0302, "link statistic threshold", ReadWrite),
    action(0x0301, "retrieve current alarm summary"),
    // Security.
    attr(0x0401, "encryption key expiry time", ReadWrite),
    attr(0x0402, "encryption mode", ReadWrite),
    // Frame processing.
    attr(0x0501, "port ingress rule", ReadWrite),
    attr(0x0502, "custom field", ReadWrite),
    attr(0x0503, "C-VLAN TPID", ReadWrite),
    attr(0x0504, "S-VLAN TPID", ReadWrite),
    attr(0x0505, "IP multicast forwarding rule configuration", ReadWrite),
    action(0x0501, "clear port ingress rules"),
    action(0x0502, "add port ingress rule"),
    action(0x0503, "delete port ingress rule"),
    // Service level.
    attr(0x0601, "broadcast rate limit", ReadWrite),
    attr(0x0604, "queue committed information rate", ReadWrite),
    attr(0x0605, "FEC mode", ReadWrite),
    attr(0x0606, "queue excess information rate", ReadWrite),
    attr(0x0607, "queue color marking", ReadWrite),
    attr(0x0608, "queue rate limiter capabilities", Read),
    attr(0x0609, "coupling flag", ReadWrite),
    action(0x0601, "enable user traffic"),
    action(0x0602, "disable user traffic"),
    action(0x0603, "loopback enable"),
    action(0x0604, "loopback disable"),
    action(0x0605, "laser transmit power off"),
    // IEEE 802.3 clause 30.
    std_attr(0x0002, "frames transmitted OK"),
    std_attr(0x0005, "frames received OK"),
    std_attr(0x0006, "frame check sequence errors"),
    std_attr(0x0008, "bytes transmitted OK"),
    std_attr(0x000E, "bytes received OK"),
    std_attr(0x0012, "multicast frames transmitted OK"),
    std_attr(0x0124, "MPCP control frames transmitted"),
    std_attr(0x0125, "MPCP control frames received"),
    std_attr(PHY_ADMIN_STATE, "PHY administrative state"),
    std_action(0x0005, "PHY administrative control"),
    std_action(0x000B, "restart auto-negotiation"),
    std_action(0x000C, "auto-negotiation administrative control"),
];

/// The leaf of the clause 30 attribute that reads back what the action
/// `09/0005` (PHY administrative control) set.
pub const PHY_ADMIN_STATE: u16 = 0x0025;

/// The dictionary entry of `v`, if it is known.
pub fn lookup(v: Variable) -> Option<&'static Entry> {
    ENTRIES.iter().find(|e| e.variable == v)
}

/// The name of `v`, or `"unknown"`.
pub fn name(v: Variable) -> &'static str {
    lookup(v).map_or("unknown", |e| e.name)
}

/// The leaves of the statistics group that are plain counters.
pub const fn is_counter(v: Variable) -> bool {
    match (v.branch, v.leaf) {
        (branch::STD_ATTRIBUTE, PHY_ADMIN_STATE) => false,
        (branch::STD_ATTRIBUTE, _) => true,
        (branch::ATTRIBUTE, 0x0201..=0x0211 | 0x0213..=0x0217 | 0x022F..=0x0234) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_are_unique() {
        for (i, a) in ENTRIES.iter().enumerate() {
            for b in &ENTRIES[i + 1..] {
                assert_ne!(a.variable, b.variable, "{} / {}", a.name, b.name);
            }
        }
    }

    #[test]
    fn lookups() {
        assert_eq!(name(Variable::attribute(0x0006)), "manufacturer information");
        assert_eq!(lookup(Variable::action(0x0601)).map(|e| e.access), Some(Access::Action));
        assert_eq!(lookup(Variable::attribute(0x0402)).map(|e| e.access), Some(Access::ReadWrite));
        assert_eq!(name(Variable::new(0x09, 0x0005)), "PHY administrative control");
        assert_eq!(name(Variable::attribute(0x7777)), "unknown");
        assert!(is_counter(Variable::attribute(0x0201)));
        assert!(is_counter(Variable::new(0x07, 0x0008)));
        assert!(!is_counter(Variable::attribute(0x0212)));
        assert!(!is_counter(Variable::attribute(0x021D)));
        assert!(!is_counter(Variable::new(0x07, PHY_ADMIN_STATE)));
        assert_eq!(name(Variable::new(0x07, 0x0025)), "PHY administrative state");
    }

    #[test]
    fn actions_are_on_action_branches() {
        for e in ENTRIES {
            let on_action_branch = matches!(e.variable.branch, branch::ACTION | branch::STD_ACTION);
            assert_eq!(e.access == Access::Action, on_action_branch, "{}", e.name);
        }
    }
}
