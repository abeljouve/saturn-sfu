// SPDX-License-Identifier: GPL-2.0-or-later

//! Formats of the layer-3 engine of the CA8271x: port profiles of its first
//! stage, results of its classifier, keys, key masks and hash of its exact
//! match table, actions, egress interfaces and tunnels.
//!
//! Nothing here touches a register: every function turns a description into
//! the words a table takes, so that the formats can be checked on any
//! machine.
//!
//! The exact match table is a hash table of 16-way buckets. A frame is
//! looked up once per key mask of its profile: the mask says which fields of
//! the 736-bit key take part, the masked key is hashed twice, one hash picks
//! the bucket and the other is the signature stored in the entry. An entry
//! carries an action: a concatenation of field groups, which groups being a
//! property of the profile and not of the entry.
//!
//! A tunnel that ends here is taken out of its outer header by a rule of
//! the classifier, before that lookup.
//!
//! What is established on hardware and what is only read from the register
//! descriptions is told field by field: a field marked *unverified* has its
//! position from the descriptions, and no frame has yet shown its effect.

#[cfg(test)]
#[path = "l3fe_core_test.rs"]
mod test;

/// A string of bits held in 32-bit words, bit 0 being bit 0 of word 0.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bits<const N: usize>(pub(crate) [u32; N]);

impl<const N: usize> Bits<N> {
    pub(crate) const fn new() -> Self {
        Self([0; N])
    }

    /// Writes the low `width` bits of `v` (32 at most) from bit `lo` up.
    pub(crate) const fn set(&mut self, lo: usize, width: usize, v: u32) {
        let mut i = 0;
        while i < width {
            let b = lo + i;
            let m = 1u32 << (b % 32);
            if i < 32 && (v >> i) & 1 != 0 {
                self.0[b / 32] |= m;
            } else {
                self.0[b / 32] &= !m;
            }
            i += 1;
        }
    }

    pub(crate) const fn get(&self, bit: usize) -> u32 {
        (self.0[bit / 32] >> (bit % 32)) & 1
    }

    /// Writes `bytes` as one big-endian number whose least significant bit
    /// lands on bit `lo`: addresses are stored that way, first byte on top.
    pub(crate) const fn set_be(&mut self, lo: usize, bytes: &[u8]) {
        let n = bytes.len();
        let mut i = 0;
        while i < n {
            self.set(lo + 8 * i, 8, bytes[n - 1 - i] as u32);
            i += 1;
        }
    }
}

// ---- First stage: port profiles ----

/// Control word of the first stage: what the driver imposes, the other
/// fields keeping their reset value.
pub(crate) mod stg0 {
    /// Profile chosen from the table indexed by the source port.
    pub(crate) const LPB_IDX_MODE: u32 = 1 << 0;
    pub(crate) const MAC_FLTR_FAIL_MRU_CHK_EN: u32 = 1 << 1;
    pub(crate) const MRU_FAIL_L2_LKUP_DIS: u32 = 1 << 2;
    pub(crate) const OTHER_MAC_KEEP_LSPID: u32 = 1 << 3;
    pub(crate) const WAN_LSPID: u32 = 0x3f << 4;
    pub(crate) const USE_LSPID_OVWR_O_LSPID: u32 = 1 << 10;
    /// A frame keeps the source port it entered with instead of taking the
    /// one of its profile: the CPU port driver and the layer-2 engine then
    /// still see the front port.
    pub(crate) const KEEP_LSPID_UNCHANGE: u32 = 1 << 19;

    pub(crate) const CLEAR: u32 =
        MAC_FLTR_FAIL_MRU_CHK_EN | WAN_LSPID | USE_LSPID_OVWR_O_LSPID;

    pub(crate) const fn set(wan_port: u32) -> u32 {
        LPB_IDX_MODE
            | MRU_FAIL_L2_LKUP_DIS
            | OTHER_MAC_KEEP_LSPID
            | (wan_port << 4) & WAN_LSPID
            | KEEP_LSPID_UNCHANGE
    }

    /// Map from destination port to profile: three destinations with their
    /// profile, then the profile of every other destination.
    pub(crate) const fn dest_map(map: [(u32, u32); 3], other: u32) -> u32 {
        let mut v = other << 24;
        let mut i = 0;
        while i < 3 {
            v |= (map[i].0 | map[i].1 << 6) << (8 * i);
            i += 1;
        }
        v
    }
}

/// Number of port profiles of the first stage.
pub(crate) const PORT_PROFILES: usize = 4;
/// Profile of the frames that come from the WAN side, and of those from the
/// LAN side.
pub(crate) const PROFILE_WAN: u32 = 0;
pub(crate) const PROFILE_LAN: u32 = 1;

/// A port profile of the first stage: 96 bits, bits 31:0 in the first word.
pub(crate) struct PortProfile {
    /// Source port given to the frame, unless the first stage keeps the one
    /// it has.
    pub(crate) lspid: u32,
    /// Destination of a frame nothing else decides for.
    pub(crate) default_ldpid: u32,
    /// Profile of the classifier.
    pub(crate) classifier: u32,
    /// Set of special packet rules.
    pub(crate) special_set: u32,
}

impl PortProfile {
    pub(crate) const fn words(&self) -> [u32; 3] {
        let mut b = Bits::<3>::new();
        // No layer-2 lookup in the last table.
        b.set(38, 4, 15);
        b.set(42, 4, self.classifier);
        b.set(68, 6, self.default_ldpid);
        b.set(83, 1, self.special_set);
        // Special packets detected.
        b.set(84, 1, 1);
        b.set(88, 6, self.lspid);
        b.0
    }
}

// ---- Actions ----

/// Size in bits of the twenty field groups an action is made of.
pub(crate) const GROUP_BITS: [u16; 20] = [
    150, 17, 17, 33, 97, 33, 97, 18, 20, 39, 49, 49, 20, 20, 20, 20, 22, 43, 19, 39,
];

/// Words of the widest action: 384 bits.
pub(crate) const ACTION_WORDS: usize = 12;

/// One field of an action: a group, and bits inside the group.
#[derive(Clone, Copy)]
pub(crate) struct Field {
    group: u8,
    lo: u8,
    width: u8,
}

const fn field(group: u8, lo: u8, width: u8) -> Field {
    Field { group, lo, width }
}

/// The fields of the groups the driver uses.
pub(crate) mod act {
    use super::{field, Field};

    // Group 1: new destination port of the transport header.
    pub(crate) const L4_DP_VLD: Field = field(1, 0, 1);
    pub(crate) const L4_DP: Field = field(1, 1, 16);
    // Group 2: new source port of the transport header.
    pub(crate) const L4_SP_VLD: Field = field(2, 0, 1);
    pub(crate) const L4_SP: Field = field(2, 1, 16);
    // Group 3: new IPv4 destination address.
    pub(crate) const IP_DA_VLD: Field = field(3, 0, 1);
    pub(crate) const IP_DA: Field = field(3, 1, 32);
    // Group 5: new IPv4 source address.
    /// The 96 bits above them of an IPv6 destination address.
    pub(crate) const IP_DA_HI_VLD: Field = field(4, 0, 1);
    pub(crate) const IP_DA_HI: Field = field(4, 1, 96);
    pub(crate) const IP_SA_VLD: Field = field(5, 0, 1);
    pub(crate) const IP_SA: Field = field(5, 1, 32);
    /// The 96 bits above them of an IPv6 source address.
    pub(crate) const IP_SA_HI_VLD: Field = field(6, 0, 1);
    pub(crate) const IP_SA_HI: Field = field(6, 1, 96);
    // Group 8: time to live and what follows the lookup.
    pub(crate) const IP_TTL_VLD: Field = field(8, 0, 1);
    pub(crate) const IP_TTL_ZERO_DISCARD_EN: Field = field(8, 1, 1);
    /// 1 decrements.
    pub(crate) const IP_TTL_CMD: Field = field(8, 2, 2);
    pub(crate) const L3_EGRESS_IF_VLD: Field = field(8, 19, 1);
    // Group 10: new source address of the frame.
    pub(crate) const MAC_SA_VLD: Field = field(10, 0, 1);
    pub(crate) const MAC_SA: Field = field(10, 1, 48);
    // Group 11: new destination address of the frame.
    pub(crate) const MAC_DA_VLD: Field = field(11, 0, 1);
    pub(crate) const MAC_DA: Field = field(11, 1, 48);
    // Group 13: metadata word 1, which names the egress interface.
    pub(crate) const MDATA_W_VLD_1: Field = field(13, 0, 4);
    pub(crate) const MDATA_W_1: Field = field(13, 4, 16);
    // Group 18: destination.
    pub(crate) const DPID_VLD: Field = field(18, 4, 1);
    /// The destination wins over the one of later stages.
    pub(crate) const DPID_PRI: Field = field(18, 5, 1);
    pub(crate) const PERMIT: Field = field(18, 6, 1);
    pub(crate) const LDPID: Field = field(18, 8, 10);
    // Group 19: control of the stages that follow.
    /// Key mask the entry was stored under, checked against the frame.
    pub(crate) const CHK_MSK_PTR: Field = field(19, 0, 6);
    // Removal of an outer header. Unverified.
    pub(crate) const POP_L3_VLD: Field = field(19, 8, 1);
    pub(crate) const POP_L3_EN: Field = field(19, 10, 1);
    pub(crate) const KEEP_ORIG_PKT_VLD: Field = field(19, 13, 1);
    pub(crate) const KEEP_ORIG_PKT: Field = field(19, 14, 1);
    pub(crate) const STAGE3_CTRL_VLD: Field = field(19, 15, 1);
    pub(crate) const STAGE3_CTRL: Field = field(19, 16, 1);
    pub(crate) const STAGE2_CTRL_VLD: Field = field(19, 17, 1);
    pub(crate) const STAGE2_CTRL: Field = field(19, 18, 1);
    pub(crate) const T5_CTRL_VLD: Field = field(19, 19, 1);
    pub(crate) const T5_CTRL: Field = field(19, 20, 4);
    pub(crate) const T4_CTRL_VLD: Field = field(19, 24, 1);
    pub(crate) const T4_CTRL: Field = field(19, 25, 4);
    pub(crate) const T3_CTRL_VLD: Field = field(19, 29, 1);
    pub(crate) const T3_CTRL: Field = field(19, 30, 4);
    pub(crate) const T2_CTRL_VLD: Field = field(19, 34, 1);
    pub(crate) const T2_CTRL: Field = field(19, 35, 4);
}

/// Group of the destination. A layout without it leaves the destination
/// to the egress interface.
pub(crate) const GROUP_DESTINATION: u32 = 1 << 18;
/// The groups of the upper 96 bits of an IPv6 address.
pub(crate) const GROUP_IP_DA_HI: u32 = 1 << 4;
pub(crate) const GROUP_IP_SA_HI: u32 = 1 << 6;
/// Groups of the action of a routed flow that every layout must hold: time
/// to live and control.
pub(crate) const GROUPS_REQUIRED: u32 = 1 << 8 | 1 << 19;
/// Layout of the software in service for routing: time to live, destination
/// address of the frame, three metadata words, destination, control.
pub(crate) const GROUPS_GENERIC: u32 = 0xce900;
/// Layout of the second action type of the software in service.
pub(crate) const GROUPS_TYPE1: u32 = 0x74200;
/// Layout this driver routes with: both ports, both addresses of an IPv4
/// packet or the source address and the last 32 bits of the destination
/// address of an IPv6 one, time to live, both addresses of the frame, the
/// egress interface, control. The egress interface names the port. Its 374
/// bits take the wide actions of the table of 1024 entries, and leave no
/// room for the upper part of an IPv6 destination address.
pub(crate) const GROUPS_ROUTE: u32 = 0x82d6e;
/// The same without address translation, which fits the 192 bits of an
/// action of the table of 2048 entries.
pub(crate) const GROUPS_ROUTE_NARROW: u32 = 0x82d00;
/// Layout of a classifier result of format 0.
const GROUPS_CLS_FORMAT0: u32 = 0xf2300;

/// Size in bits of an action made of `groups`.
pub(crate) const fn action_bits(groups: u32) -> usize {
    let mut n = 0;
    let mut g = 0;
    while g < 20 {
        if groups >> g & 1 != 0 {
            n += GROUP_BITS[g] as usize;
        }
        g += 1;
    }
    n
}

/// An action under construction for a given layout.
pub(crate) struct Action {
    groups: u32,
    bits: Bits<ACTION_WORDS>,
    /// Groups a field was set in although the layout lacks them.
    missing: u32,
}

impl Action {
    pub(crate) const fn new(groups: u32) -> Self {
        Self {
            groups,
            bits: Bits::new(),
            missing: 0,
        }
    }

    /// First bit of group `g`: groups follow one another from bit 0, in
    /// ascending order.
    const fn offset(&mut self, g: u8) -> Option<usize> {
        if self.groups >> g & 1 == 0 {
            self.missing |= 1 << g;
            return None;
        }
        Some(action_bits(self.groups & ((1 << g) - 1)))
    }

    pub(crate) const fn set(&mut self, f: Field, v: u32) {
        if let Some(base) = self.offset(f.group) {
            self.bits.set(base + f.lo as usize, f.width as usize, v);
        }
    }

    /// Sets an address field, first byte most significant.
    pub(crate) const fn set_be(&mut self, f: Field, bytes: &[u8]) {
        if let Some(base) = self.offset(f.group) {
            self.bits.set_be(base + f.lo as usize, bytes);
        }
    }

    /// Groups that were needed and are not in the layout.
    pub(crate) const fn missing(&self) -> u32 {
        self.missing
    }

    pub(crate) const fn words(&self) -> [u32; ACTION_WORDS] {
        self.bits.0
    }
}

/// Action of a frame no entry matches: to CPU port `cpu_ldpid`, unchanged.
pub(crate) const fn action_to_cpu(cpu_ldpid: u32) -> [u32; ACTION_WORDS] {
    let mut a = Action::new(GROUPS_GENERIC);
    a.set(act::DPID_VLD, 1);
    a.set(act::DPID_PRI, 1);
    a.set(act::PERMIT, 1);
    a.set(act::LDPID, cpu_ldpid);
    a.set(act::KEEP_ORIG_PKT_VLD, 1);
    a.set(act::KEEP_ORIG_PKT, 1);
    a.set(act::STAGE3_CTRL_VLD, 1);
    a.set(act::T5_CTRL_VLD, 1);
    a.set(act::T5_CTRL, 15);
    a.words()
}

/// Action that only keeps the frame as it came.
pub(crate) const fn action_keep() -> [u32; ACTION_WORDS] {
    let mut a = Action::new(GROUPS_GENERIC);
    a.set(act::KEEP_ORIG_PKT_VLD, 1);
    a.set(act::KEEP_ORIG_PKT, 1);
    a.words()
}

/// Words of a classifier result.
pub(crate) const CLS_WORDS: usize = 7;

/// Result of the classifier for a frame no rule matches: destination
/// `ldpid`, both later stages on, exact match lookup with profile
/// `hash_profile`, no other table.
pub(crate) const fn classifier_default(ldpid: u32, hash_profile: u32) -> [u32; CLS_WORDS] {
    classifier_result(ldpid, hash_profile, None)
}

/// Result of the classifier for the frames of a tunnel that ends here: the
/// same as [`classifier_default`], and the outer header is removed before
/// the exact match lookup, which then sees the inner packet. `ingress_if`
/// is the interface of the tunnel, 48 and up.
///
/// The removal belongs here and nowhere else: asked by an entry of the
/// exact match table it comes after the lookup and yields a frame whose
/// length is wrong.
pub(crate) const fn classifier_removal(
    ldpid: u32,
    hash_profile: u32,
    ingress_if: u32,
) -> [u32; CLS_WORDS] {
    classifier_result(ldpid, hash_profile, Some(ingress_if))
}

const fn classifier_result(ldpid: u32, hash_profile: u32, removal: Option<u32>) -> [u32; CLS_WORDS] {
    let mut a = Action::new(GROUPS_CLS_FORMAT0);
    if let Some(ingress_if) = removal {
        a.set(act::POP_L3_VLD, 1);
        a.set(act::POP_L3_EN, 1);
        // The ingress interface is the top byte of the metadata word, of
        // which this field holds bits 31:16: its two upper nibbles.
        a.set(act::MDATA_W_VLD_1, 0xc);
        a.set(act::MDATA_W_1, ingress_if << 8);
    }
    a.set(act::DPID_VLD, 1);
    a.set(act::PERMIT, 1);
    a.set(act::LDPID, ldpid);
    a.set(act::STAGE3_CTRL_VLD, 1);
    a.set(act::STAGE3_CTRL, 1);
    a.set(act::STAGE2_CTRL_VLD, 1);
    a.set(act::STAGE2_CTRL, 1);
    a.set(act::T5_CTRL_VLD, 1);
    a.set(act::T5_CTRL, 15);
    a.set(act::T4_CTRL_VLD, 1);
    a.set(act::T4_CTRL, hash_profile);
    a.set(act::T3_CTRL_VLD, 1);
    a.set(act::T3_CTRL, 15);
    a.set(act::T2_CTRL_VLD, 1);
    a.set(act::T2_CTRL, 15);
    let w = a.words();
    let mut out = [0; CLS_WORDS];
    let mut i = 0;
    while i < CLS_WORDS {
        out[i] = w[i];
        i += 1;
    }
    out
}

/// Where a routed frame leaves the engine.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Exit {
    /// Rewritten, to a CPU port: what the hardware did can be captured.
    Cpu(u32),
    /// Out of a front port, without the CPU.
    Port(u32),
}

/// What the engine does to the frames of a flow.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Rewrite {
    /// Destination address of the frame: the next hop.
    pub(crate) mac_da: Option<[u8; 6]>,
    /// Source address of the frame: the router.
    pub(crate) mac_sa: Option<[u8; 6]>,
    /// Egress interface: a VLAN, or 48 and up for a tunnel.
    pub(crate) egress_if: Option<u32>,
    /// Source address the packet leaves with: the whole of an IPv4
    /// address, the last 32 bits of an IPv6 one.
    pub(crate) snat_ip: Option<[u8; 4]>,
    /// The first 96 bits of an IPv6 source address.
    pub(crate) sa_hi: Option<[u8; 12]>,
    pub(crate) snat_port: Option<u16>,
    /// Destination address the packet leaves with, likewise.
    pub(crate) dnat_ip: Option<[u8; 4]>,
    pub(crate) da_hi: Option<[u8; 12]>,
    pub(crate) dnat_port: Option<u16>,
    pub(crate) exit: Exit,
}

impl Rewrite {
    pub(crate) const fn to(exit: Exit) -> Self {
        Self {
            mac_da: None,
            mac_sa: None,
            egress_if: None,
            snat_ip: None,
            sa_hi: None,
            snat_port: None,
            dnat_ip: None,
            da_hi: None,
            dnat_port: None,
            exit,
        }
    }

    /// `self` without the upper part of an IPv6 address where a layout
    /// made of `groups` has no room for it.
    pub(crate) const fn fit(&self, groups: u32) -> Self {
        let mut r = *self;
        if groups & GROUP_IP_SA_HI == 0 {
            r.sa_hi = None;
        }
        if groups & GROUP_IP_DA_HI == 0 {
            r.da_hi = None;
        }
        r
    }
}

// ---- Destinations ----

/// The PON MAC, the logical ports of the LLID indexes of the PON, and the
/// destination that stands for the first of these in this engine: values of
/// the register map, checked against those of the driver where both meet.
pub(crate) const DEST_PON_MAC: u32 = 7;
pub(crate) const DEST_PON_LLID0: u32 = 0x20;
pub(crate) const DEST_PON_LAST: u32 = 0x3f;
pub(crate) const DEST_PON_FWD: u32 = 0x1c;

/// The destination the engine names to send a frame out of logical port
/// `port`: the port itself, or, for the first LLID index of the PON, the
/// destination that the layer-2 engine turns into that port only while
/// the PON lets user traffic through. None for the PON MAC, for any other
/// logical port of the PON and for what is no port: a frame that named one
/// of them would reach the PON past that switch.
pub(crate) const fn destination(port: u32) -> Option<u32> {
    match port {
        DEST_PON_LLID0 => Some(DEST_PON_FWD),
        DEST_PON_MAC => None,
        p if p >= DEST_PON_LLID0 => None,
        p => Some(p),
    }
}

/// `r` as the engine is told it: the exit by its destination. None when
/// the exit has none.
pub(crate) const fn written(r: &Rewrite) -> Option<Rewrite> {
    let exit = match r.exit {
        Exit::Port(port) => match destination(port) {
            Some(d) => Exit::Port(d),
            None => return None,
        },
        Exit::Cpu(port) => match destination(port) {
            Some(d) if d == port => Exit::Cpu(port),
            _ => return None,
        },
    };
    Some(Rewrite { exit, ..*r })
}

/// Action of an entry stored under key mask `mask_index`, for a profile
/// whose actions are made of `groups`. `Err` gives the groups the rewrite
/// needs and the layout lacks.
///
/// A front port is named by the action when the layout has room for a
/// destination; when it has none, the egress interface of the flow must
/// name it. A CPU port is always named by the action.
pub(crate) fn route_action(
    groups: u32,
    mask_index: u32,
    r: &Rewrite,
) -> Result<[u32; ACTION_WORDS], u32> {
    let mut a = Action::new(groups);
    a.set(act::IP_TTL_VLD, 1);
    a.set(act::IP_TTL_ZERO_DISCARD_EN, 1);
    a.set(act::IP_TTL_CMD, 1);
    a.set(act::CHK_MSK_PTR, mask_index);
    a.set(act::T5_CTRL_VLD, 1);
    a.set(act::T5_CTRL, 15);
    if let Some(mac) = &r.mac_da {
        a.set(act::MAC_DA_VLD, 1);
        a.set_be(act::MAC_DA, mac);
    }
    if let Some(mac) = &r.mac_sa {
        a.set(act::MAC_SA_VLD, 1);
        a.set_be(act::MAC_SA, mac);
    }
    if let Some(n) = r.egress_if {
        a.set(act::L3_EGRESS_IF_VLD, 1);
        a.set(act::MDATA_W_VLD_1, 3);
        a.set(act::MDATA_W_1, n);
    }
    if let Some(ip) = &r.snat_ip {
        a.set(act::IP_SA_VLD, 1);
        a.set_be(act::IP_SA, ip);
    }
    if let Some(hi) = &r.sa_hi {
        a.set(act::IP_SA_HI_VLD, 1);
        a.set_be(act::IP_SA_HI, hi);
    }
    if let Some(hi) = &r.da_hi {
        a.set(act::IP_DA_HI_VLD, 1);
        a.set_be(act::IP_DA_HI, hi);
    }
    if let Some(port) = r.snat_port {
        a.set(act::L4_SP_VLD, 1);
        a.set(act::L4_SP, port as u32);
    }
    if let Some(ip) = &r.dnat_ip {
        a.set(act::IP_DA_VLD, 1);
        a.set_be(act::IP_DA, ip);
    }
    if let Some(port) = r.dnat_port {
        a.set(act::L4_DP_VLD, 1);
        a.set(act::L4_DP, port as u32);
    }
    let (Exit::Cpu(ldpid) | Exit::Port(ldpid)) = r.exit;
    if matches!(r.exit, Exit::Cpu(_)) || groups & GROUP_DESTINATION != 0 {
        a.set(act::DPID_VLD, 1);
        a.set(act::DPID_PRI, 1);
        a.set(act::PERMIT, 1);
        a.set(act::LDPID, ldpid);
    }
    match a.missing() {
        0 => Ok(a.words()),
        m => Err(m),
    }
}

// ---- Keys ----

const KEY_BITS: usize = 736;
const KEY_WORDS: usize = KEY_BITS / 32;

// Fields of the key the driver fills: first bit and width.
const KEY_L4_DP: usize = 10;
const KEY_L4_SP: usize = 26;
const KEY_IP_DA: usize = 123;
const KEY_IP_SA: usize = 251;
const KEY_IP_PROTOCOL: usize = 382;
/// Set for IPv6.
const KEY_IP_VER: usize = 398;
const KEY_IP_VLD: usize = 399;
/// Index of the key mask the lookup is made with.
/// Logical port the frame came in through.
const KEY_LSPID: usize = 712;
const KEY_HKEY_ID: usize = 718;

/// Words of a key mask: 224 bits.
pub(crate) const MASK_WORDS: usize = 7;

// Fields of a key mask. A set bit leaves the field out, except where told.
/// Bitwise, 16 bits and a 17th without effect.
/// Bitwise, the flags of a TCP header from FIN up: FIN, SYN, RST.
const MASK_TCP_FLAGS: usize = 1;
const MASK_L4_DP: usize = 10;
const MASK_L4_SP: usize = 27;
/// Two bits, 2 to compare the time to live: cleared, it is left out.
const MASK_IP_TTL: usize = 55;
/// Nine bits: length of the prefix compared, 128 for the whole address
/// (which is 32 bits for IPv4), 0 for none.
const MASK_IP_DA: usize = 58;
const MASK_IP_SA: usize = 67;
const MASK_IP_PROTOCOL: usize = 77;
const MASK_IP_VER: usize = 86;
const MASK_IP_VLD: usize = 87;
/// Bitwise, 64 bits of metadata.
const MASK_MDATA: usize = 135;
const MASK_LSPID: usize = 216;
const MASK_HKEY_ID: usize = 217;

/// What a key mask compares, besides the IP version, the presence of an IP
/// header and the index of the mask itself, which every mask compares.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct KeyMask {
    /// The whole destination address.
    pub(crate) da: bool,
    /// The whole source address. Unverified as a key field.
    pub(crate) sa: bool,
    /// The protocol and both ports of the transport header. Unverified as
    /// key fields.
    pub(crate) l4: bool,
    /// The low twelve bits of the metadata, as the masks of the software in
    /// service do.
    pub(crate) mdata: bool,
    /// The FIN, SYN and RST flags of a TCP header, which an entry wants
    /// clear: a segment that opens or ends a connection matches none.
    pub(crate) tcp_end: bool,
    /// The logical port the frame came in through.
    pub(crate) port: bool,
}

impl KeyMask {
    pub(crate) const fn words(&self) -> [u32; MASK_WORDS] {
        let mut b = Bits::<MASK_WORDS>([!0; MASK_WORDS]);
        b.set(MASK_IP_TTL, 2, 0);
        b.set(MASK_IP_DA, 9, if self.da { 128 } else { 0 });
        b.set(MASK_IP_SA, 9, if self.sa { 128 } else { 0 });
        b.set(MASK_IP_VER, 1, 0);
        b.set(MASK_IP_VLD, 1, 0);
        b.set(MASK_HKEY_ID, 1, 0);
        if self.l4 {
            b.set(MASK_IP_PROTOCOL, 1, 0);
            b.set(MASK_L4_DP, 17, 0);
            b.set(MASK_L4_SP, 17, 0);
        }
        if self.mdata {
            b.set(MASK_MDATA, 12, 0);
        }
        if self.tcp_end {
            b.set(MASK_TCP_FLAGS, 3, 0);
        }
        if self.port {
            b.set(MASK_LSPID, 1, 0);
        }
        b.0
    }
}

/// Number of key masks the driver programs.
pub(crate) const KEY_MASKS: usize = 5;
/// Index of the mask of routes: destination address only.
pub(crate) const MASK_ROUTE: u32 = 2;
/// Index of the mask of flows whatever port they come in through: both
/// addresses, protocol and ports, and no flag that opens or ends a TCP
/// connection.
pub(crate) const MASK_FLOW: u32 = 3;
/// Index of the mask of flows that come in through one port: the same, and
/// the port.
pub(crate) const MASK_FLOW_PORT: u32 = 4;

/// Whether `mask` is one of the masks of flows.
pub(crate) const fn is_flow(mask: u32) -> bool {
    mask == MASK_FLOW || mask == MASK_FLOW_PORT
}

/// The key masks. The first two are those of the software in service
/// (gateway and neighbour); they compare metadata nothing sets here and no
/// entry of the driver uses them.
pub(crate) const MASKS: [KeyMask; KEY_MASKS] = [
    KeyMask { da: false, sa: false, l4: false, mdata: true, tcp_end: false, port: false },
    KeyMask { da: true, sa: false, l4: false, mdata: true, tcp_end: false, port: false },
    KeyMask { da: true, sa: false, l4: false, mdata: false, tcp_end: false, port: false },
    KeyMask { da: true, sa: true, l4: true, mdata: false, tcp_end: true, port: false },
    KeyMask { da: true, sa: true, l4: true, mdata: false, tcp_end: true, port: true },
];
/// Order in which a lookup tries the masks, one byte each: the first four,
/// then the next four.
pub(crate) const MASK_ORDER: [u8; 8] = [1, 2, 0, 3, 4, 0, 0, 0];
/// The masks a packet taken out of a tunnel is looked up with, likewise.
pub(crate) const MASK_ORDER_TUNNEL: [u8; 4] = [4, 3, 0, 0];

/// What identifies the frames of an entry. Addresses are 16 bytes; an IPv4
/// address is the last four, the others being zero.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Tuple {
    pub(crate) v6: bool,
    pub(crate) dst: [u8; 16],
    /// With the three fields below, only compared by the masks of flows.
    pub(crate) src: [u8; 16],
    pub(crate) proto: u8,
    pub(crate) sport: u16,
    pub(crate) dport: u16,
    /// Logical port the frames come in through, only compared by
    /// [`MASK_FLOW_PORT`].
    pub(crate) port: u32,
}

/// An IPv4 address as the 16 bytes of a [`Tuple`].
pub(crate) const fn v4(a: [u8; 4]) -> [u8; 16] {
    let mut b = [0; 16];
    b[12] = a[0];
    b[13] = a[1];
    b[14] = a[2];
    b[15] = a[3];
    b
}

/// The key of `t` as the engine hashes it for key mask `mask_index`: fields
/// the mask leaves out are zero.
fn masked_key(mask_index: u32, t: &Tuple) -> Bits<KEY_WORDS> {
    let m = &MASKS[mask_index as usize];
    let mut k = Bits::<KEY_WORDS>::new();
    k.set(KEY_IP_VER, 1, t.v6 as u32);
    k.set(KEY_IP_VLD, 1, 1);
    k.set(KEY_HKEY_ID, 6, mask_index);
    if m.da {
        k.set_be(KEY_IP_DA, &t.dst);
    }
    if m.sa {
        k.set_be(KEY_IP_SA, &t.src);
    }
    if m.l4 {
        k.set(KEY_IP_PROTOCOL, 8, t.proto as u32);
        k.set(KEY_L4_DP, 16, t.dport as u32);
        k.set(KEY_L4_SP, 16, t.sport as u32);
    }
    // The flags a mask compares are zero in the key.
    if m.port {
        k.set(KEY_LSPID, 6, t.port);
    }
    k
}

/// CRC of the key taken from its last bit to its first, most significant
/// bit first, from an initial value of all ones, without final inversion.
fn crc(key: &Bits<KEY_WORDS>, poly: u32, width: u32) -> u32 {
    let top = 1u32 << (width - 1);
    let full = !0u32 >> (32 - width);
    let mut crc = full;
    for i in (0..KEY_BITS).rev() {
        let feedback = (crc & top != 0) != (key.get(i) != 0);
        crc = (crc << 1) & full;
        if feedback {
            crc ^= poly;
        }
    }
    crc
}

/// Ways of a bucket.
pub(crate) const WAYS: u32 = 16;

/// Where an entry goes and what it is recognised by.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Hash {
    /// Stored in the entry: CRC-32 of the masked key.
    pub(crate) signature: u32,
    /// Bucket, from a CRC-16 of the masked key: 128 of them when the table
    /// holds 2048 entries, 64 when it holds 1024 entries with wide actions.
    pub(crate) bucket: u32,
}

/// Hashes `t` for key mask `mask_index`.
pub(crate) fn hash(mask_index: u32, t: &Tuple, wide: bool) -> Hash {
    let k = masked_key(mask_index, t);
    let index = crc(&k, 0x1021, 16);
    Hash {
        signature: crc(&k, 0x04c1_1db7, 32),
        bucket: (index >> 9) & if wide { 0x3f } else { 0x7f },
    }
}

// ---- Classifier rules ----

/// Words of a classifier key.
pub(crate) const CLS_KEY_WORDS: usize = 11;

/// Key of the classifier rule of a tunnel: IPv6 frames from the whole
/// address `src` to the whole address `dst` whose next header is
/// `next_header`. The key is of the full type, which takes two entries of
/// the table: the addresses in the first, with what says how the pair is
/// read, the other fields in the second. A field that is not compared has
/// its mask bit and its value bits set.
///
/// The short IPv6 key takes one entry and holds one address, with a bit
/// that says which address of the frame it is compared with. It does not
/// do: on the destination alone a packet is taken out of the tunnel
/// whoever sent it, on the source alone whoever it is for.
pub(crate) const fn classifier_key_tunnel(
    dst: &[u8; 16],
    src: &[u8; 16],
    next_header: u8,
) -> [[u32; CLS_KEY_WORDS]; 2] {
    let mut a = Bits::<CLS_KEY_WORDS>::new();
    // Nothing compared: the 332 bits of the entry at one.
    let mut i = 0;
    while i < 328 {
        a.set(i, 8, 0xff);
        i += 8;
    }
    a.set(328, 4, 0xf);
    // Each address with the number of its bits that are compared.
    a.set(58, 9, 128);
    a.set_be(67, dst);
    a.set(195, 9, 128);
    a.set_be(204, src);
    // Priority 8, first kind of result, key type 6, one valid key.
    a.set(333, 4, 8);
    a.set(337, 1, 0);
    a.set(338, 3, 6);
    a.set(341, 4, 1);

    let mut b = Bits::<CLS_KEY_WORDS>::new();
    // The second entry holds 283 bits of key and nothing else.
    let mut i = 0;
    while i < 280 {
        b.set(i, 8, 0xff);
        i += 8;
    }
    b.set(280, 3, 7);
    // Next header.
    b.set(0, 1, 0);
    b.set(1, 8, next_header as u32);
    [a.0, b.0]
}

// ---- Egress interfaces and tunnels ----

/// Words of an egress interface.
pub(crate) const EGRESS_IF_WORDS: usize = 3;
/// Egress interfaces that are plain interfaces; the sixteen that follow are
/// the tunnels.
pub(crate) const EGRESS_IFS: u32 = 48;
pub(crate) const TUNNELS: u32 = 16;

/// The VLAN tags an egress interface gives a frame.
///
/// With its VLAN fields valid, an interface does not edit the tags a frame
/// came with: it gives the number of tags the frame leaves with, zero to
/// two, and each of them, which is the way the action of the exact match
/// table describes a tag as well.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Tag {
    /// VLAN fields not valid: the tags the frame came with, if any.
    Kept,
    /// No tag. Unverified: no frame was seen to lose its tag this way.
    Untagged,
    /// This one VLAN, of the first tag protocol of the engine (0x8100).
    /// Seen to replace the tag of a frame; given to a frame that came
    /// without one, unverified.
    Vlan(u32),
}

/// An egress interface: the tags of the frame, and with `ldpid` the port
/// it leaves through. An interface that only names a port is unverified.
pub(crate) const fn egress_if(tag: Tag, ldpid: Option<u32>) -> [u32; EGRESS_IF_WORDS] {
    let mut b = Bits::<EGRESS_IF_WORDS>::new();
    match tag {
        Tag::Kept => {}
        Tag::Untagged => {
            // VLAN fields valid, no tag.
            b.set(16, 1, 1);
            b.set(53, 2, 0);
        }
        Tag::Vlan(vid) => {
            b.set(16, 1, 1);
            // Top tag: identifier, protocol code.
            b.set(38, 12, vid);
            b.set(50, 3, 0);
            // One tag.
            b.set(53, 2, 1);
        }
    }
    if let Some(port) = ldpid {
        b.set(85, 1, 1);
        b.set(86, 6, port);
    }
    b.0
}

/// Words of a tunnel.
pub(crate) const TUNNEL_WORDS: usize = 10;

/// IPv4-in-IPv6 tunnel from `local` to `remote`, outer hop limit
/// `hop_limit`.
pub(crate) const fn tunnel(local: &[u8; 16], remote: &[u8; 16], hop_limit: u8) -> [u32; TUNNEL_WORDS] {
    let mut b = Bits::<TUNNEL_WORDS>::new();
    // Valid.
    b.set(0, 1, 1);
    // Hop limit given here and not copied from the inner header.
    b.set(22, 1, 1);
    b.set(23, 8, hop_limit as u32);
    b.set_be(40, remote);
    b.set_be(168, local);
    b.0
}
