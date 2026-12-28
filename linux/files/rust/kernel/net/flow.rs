// SPDX-License-Identifier: GPL-2.0

//! Flows handed to a network driver for hardware offload.
//!
//! A flow table that is asked to offload (`TC_SETUP_FT`) binds a block to
//! each of its devices, then gives the driver every flow it carries, one
//! direction at a time, as a rule: what identifies the frames of the flow
//! and what is done to them. This module turns that into calls of a driver,
//! [`Offload::flow_bind`] and [`Offload::flow_unbind`] when a table takes the
//! device and lets go of it, [`Offload::flow_replace`] and
//! [`Offload::flow_destroy`] for a flow, and gives a read-only view of a
//! rule. Several tables may hold a device at a time, as one does while
//! another is being replaced: a [`Table`] tells them apart.
//!
//! A table asks about each flow it gave, about once a second while the flow
//! nears its expiry: [`Offload::flow_stats`] tells whether the hardware saw
//! frames of it. A flow whose driver reports no use expires from its table
//! as an idle one does, is destroyed, and is offered again by the next frame
//! the stack sees.
//!
//! A flow that goes through an IP tunnel device comes as two rules. The one
//! of the direction that enters the tunnel has [`Action::TunnelEncap`] among
//! its actions, and its redirection names the device the outer packets leave
//! through. The one of the direction that leaves the tunnel matches the
//! inner packet, gives the outer header as [`Rule::enc_ipv6_addrs`] or
//! [`Rule::enc_ipv4_addrs`], and has [`Action::TunnelDecap`] among its
//! actions.
//!
//! C header: [`include/net/flow_offload.h`](srctree/include/net/flow_offload.h)

use crate::{bindings, error::*, net::dev, prelude::*, types::Opaque};
use core::ffi::{c_int, c_void};

/// A value of a flow and the bits of it that are compared.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Masked<T> {
    /// The value.
    pub key: T,
    /// Set bits are compared.
    pub mask: T,
}

/// The header a [`Action::Mangle`] rewrites.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Header {
    /// Ethernet.
    Eth,
    /// IPv4.
    Ip4,
    /// IPv6.
    Ip6,
    /// TCP.
    Tcp,
    /// UDP.
    Udp,
    /// Another one, by its C value.
    Other(u32),
}

/// The outer header a tunnel puts in front of a packet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TunnelHeader {
    /// IPv6, and IPv4 otherwise.
    pub v6: bool,
    /// Source address: the local end. An IPv4 address is the last four
    /// bytes, the others being zero.
    pub src: [u8; 16],
    /// Destination address: the far end.
    pub dst: [u8; 16],
    /// Time to live or hop limit; zero when the rule gives none.
    pub ttl: u8,
    /// The packet follows the outer header at once (IP in IP): the tunnel
    /// has no key, no transport header and no option.
    pub plain: bool,
}

/// What a driver knows of the use of a flow since it last told.
#[derive(Clone, Copy, Default, Debug)]
pub struct Stats {
    /// Frames the hardware forwarded.
    pub packets: u64,
    /// Their bytes.
    pub bytes: u64,
    /// How long ago, in milliseconds, the hardware saw the last frame of
    /// the flow. `None` when it saw none since the last report, or cannot
    /// tell.
    pub idle_ms: Option<u32>,
}

/// One thing a rule does to the frames of its flow.
pub enum Action<'a> {
    /// Rewrites up to four bytes at `offset` of a header: byte `i` takes
    /// `value[i]` where `mask[i]` is zero, and keeps the bits `mask[i]`
    /// has set.
    Mangle {
        /// The header.
        header: Header,
        /// Offset of the four bytes in the header.
        offset: u32,
        /// Bits kept.
        mask: [u8; 4],
        /// Bits written.
        value: [u8; 4],
    },
    /// Sends the frame out of this device.
    Redirect(&'a dev::Device),
    /// Adds a VLAN tag.
    VlanPush {
        /// VLAN identifier.
        vid: u16,
        /// Tag protocol, in host order.
        proto: u16,
    },
    /// Removes the outer VLAN tag.
    VlanPop,
    /// Recomputes checksums, which a device that rewrites addresses does
    /// anyway.
    Csum,
    /// Puts the packet in a tunnel.
    TunnelEncap(TunnelHeader),
    /// Takes the packet out of the tunnel whose outer header the match
    /// gives.
    TunnelDecap,
    /// Anything else, by its C value.
    Other(u32),
}

/// A rule: the match and the actions of one direction of a flow.
///
/// # Invariants
///
/// The wrapped `flow_rule` is valid, with its match and actions, for as long
/// as a reference to this type exists.
#[repr(transparent)]
pub struct Rule(Opaque<bindings::flow_rule>);

macro_rules! matched {
    ($self:ident, $key:ident, $fn:ident, $ty:ident) => {{
        if !$self.uses(bindings::$key) {
            return None;
        }
        let mut m = bindings::$ty {
            key: core::ptr::null_mut(),
            mask: core::ptr::null_mut(),
        };
        // SAFETY: valid rule by the type invariant; the key is in use, so
        // both pointers are set to data that lives as long as the rule.
        unsafe {
            bindings::$fn($self.0.get(), &mut m);
            (&*m.key, &*m.mask)
        }
    }};
}

impl Rule {
    /// # Safety
    ///
    /// `ptr` must point at a valid rule for the duration of `'a`.
    unsafe fn from_raw<'a>(ptr: *const bindings::flow_rule) -> &'a Self {
        // CAST: transparent wrapper.
        unsafe { &*ptr.cast::<Self>() }
    }

    fn uses(&self, key: bindings::flow_dissector_key_id) -> bool {
        // SAFETY: valid rule by the type invariant.
        unsafe { bindings::flow_rule_match_key(self.0.get(), key) }
    }

    /// Index of the device the frames come in through.
    pub fn ingress_ifindex(&self) -> Option<Masked<u32>> {
        let (k, m) = matched!(self, flow_dissector_key_id_FLOW_DISSECTOR_KEY_META,
            flow_rule_match_meta, flow_match_meta);
        Some(Masked {
            key: k.ingress_ifindex as u32,
            mask: m.ingress_ifindex as u32,
        })
    }

    /// EtherType of the network header, in host order.
    pub fn n_proto(&self) -> Option<Masked<u16>> {
        let (k, m) = matched!(self, flow_dissector_key_id_FLOW_DISSECTOR_KEY_BASIC,
            flow_rule_match_basic, flow_match_basic);
        Some(Masked {
            key: u16::from_be(k.n_proto),
            mask: u16::from_be(m.n_proto),
        })
    }

    /// Protocol of the transport header.
    pub fn ip_proto(&self) -> Option<Masked<u8>> {
        let (k, m) = matched!(self, flow_dissector_key_id_FLOW_DISSECTOR_KEY_BASIC,
            flow_rule_match_basic, flow_match_basic);
        Some(Masked {
            key: k.ip_proto,
            mask: m.ip_proto,
        })
    }

    /// IPv4 source and destination addresses.
    pub fn ipv4_addrs(&self) -> Option<Masked<([u8; 4], [u8; 4])>> {
        let (k, m) = matched!(self, flow_dissector_key_id_FLOW_DISSECTOR_KEY_IPV4_ADDRS,
            flow_rule_match_ipv4_addrs, flow_match_ipv4_addrs);
        // Both are stored in network order.
        Some(Masked {
            key: (k.src.to_ne_bytes(), k.dst.to_ne_bytes()),
            mask: (m.src.to_ne_bytes(), m.dst.to_ne_bytes()),
        })
    }

    /// IPv6 source and destination addresses.
    pub fn ipv6_addrs(&self) -> Option<Masked<([u8; 16], [u8; 16])>> {
        let (k, m) = matched!(self, flow_dissector_key_id_FLOW_DISSECTOR_KEY_IPV6_ADDRS,
            flow_rule_match_ipv6_addrs, flow_match_ipv6_addrs);
        // SAFETY: every view of the address union is plain bytes.
        unsafe {
            Some(Masked {
                key: (k.src.in6_u.u6_addr8, k.dst.in6_u.u6_addr8),
                mask: (m.src.in6_u.u6_addr8, m.dst.in6_u.u6_addr8),
            })
        }
    }

    /// Source and destination addresses of the outer header of a tunnel,
    /// IPv4.
    pub fn enc_ipv4_addrs(&self) -> Option<Masked<([u8; 4], [u8; 4])>> {
        let (k, m) = matched!(self, flow_dissector_key_id_FLOW_DISSECTOR_KEY_ENC_IPV4_ADDRS,
            flow_rule_match_enc_ipv4_addrs, flow_match_ipv4_addrs);
        // Both are stored in network order.
        Some(Masked {
            key: (k.src.to_ne_bytes(), k.dst.to_ne_bytes()),
            mask: (m.src.to_ne_bytes(), m.dst.to_ne_bytes()),
        })
    }

    /// Source and destination addresses of the outer header of a tunnel,
    /// IPv6.
    pub fn enc_ipv6_addrs(&self) -> Option<Masked<([u8; 16], [u8; 16])>> {
        let (k, m) = matched!(self, flow_dissector_key_id_FLOW_DISSECTOR_KEY_ENC_IPV6_ADDRS,
            flow_rule_match_enc_ipv6_addrs, flow_match_ipv6_addrs);
        // SAFETY: every view of the address union is plain bytes.
        unsafe {
            Some(Masked {
                key: (k.src.in6_u.u6_addr8, k.dst.in6_u.u6_addr8),
                mask: (m.src.in6_u.u6_addr8, m.dst.in6_u.u6_addr8),
            })
        }
    }

    /// Whether the rule matches the key of a tunnel, which an IP-in-IP
    /// tunnel does not have.
    pub fn enc_keyed(&self) -> bool {
        self.uses(bindings::flow_dissector_key_id_FLOW_DISSECTOR_KEY_ENC_KEYID)
    }

    /// Source and destination ports, in host order.
    pub fn ports(&self) -> Option<Masked<(u16, u16)>> {
        let (k, m) = matched!(self, flow_dissector_key_id_FLOW_DISSECTOR_KEY_PORTS,
            flow_rule_match_ports, flow_match_ports);
        // SAFETY: both views of the port union are plain integers.
        unsafe {
            Some(Masked {
                key: (
                    u16::from_be(k.__bindgen_anon_1.__bindgen_anon_1.src),
                    u16::from_be(k.__bindgen_anon_1.__bindgen_anon_1.dst),
                ),
                mask: (
                    u16::from_be(m.__bindgen_anon_1.__bindgen_anon_1.src),
                    u16::from_be(m.__bindgen_anon_1.__bindgen_anon_1.dst),
                ),
            })
        }
    }

    /// TCP flags, in host order.
    pub fn tcp_flags(&self) -> Option<Masked<u16>> {
        let (k, m) = matched!(self, flow_dissector_key_id_FLOW_DISSECTOR_KEY_TCP,
            flow_rule_match_tcp, flow_match_tcp);
        Some(Masked {
            key: u16::from_be(k.flags),
            mask: u16::from_be(m.flags),
        })
    }

    /// Identifier of the outer VLAN tag.
    pub fn vlan_id(&self) -> Option<Masked<u16>> {
        let (k, m) = matched!(self, flow_dissector_key_id_FLOW_DISSECTOR_KEY_VLAN,
            flow_rule_match_vlan, flow_match_vlan);
        // SAFETY: valid keys, as returned above.
        unsafe {
            Some(Masked {
                key: bindings::net_flow_vlan_id(k),
                mask: bindings::net_flow_vlan_id(m),
            })
        }
    }

    /// The actions, in the order they apply.
    pub fn actions(&self) -> Actions<'_> {
        Actions { rule: self, next: 0 }
    }
}

/// The actions of a [`Rule`].
pub struct Actions<'a> {
    rule: &'a Rule,
    next: u32,
}

impl<'a> Iterator for Actions<'a> {
    type Item = Action<'a>;

    fn next(&mut self) -> Option<Action<'a>> {
        // SAFETY: valid rule by the type invariant; the helper checks the
        // index.
        let entry = unsafe { bindings::net_flow_action_entry(self.rule.0.get(), self.next) };
        if entry.is_null() {
            return None;
        }
        self.next += 1;
        // SAFETY: a valid entry of the rule, which outlives `'a`.
        let id = unsafe { (*entry).id };
        // SAFETY: in each arm the view of the entry that its identifier
        // names is read. The device of a redirection is held by the rule,
        // and so is the tunnel of an encapsulation.
        Some(unsafe {
            match id {
                bindings::flow_action_id_FLOW_ACTION_MANGLE => {
                    let (mut htype, mut offset, mut mask, mut val) = (0, 0, 0, 0);
                    bindings::net_flow_action_mangle(
                        entry,
                        &mut htype,
                        &mut offset,
                        &mut mask,
                        &mut val,
                    );
                    let header = match htype {
                        bindings::flow_action_mangle_base_FLOW_ACT_MANGLE_HDR_TYPE_ETH => {
                            Header::Eth
                        }
                        bindings::flow_action_mangle_base_FLOW_ACT_MANGLE_HDR_TYPE_IP4 => {
                            Header::Ip4
                        }
                        bindings::flow_action_mangle_base_FLOW_ACT_MANGLE_HDR_TYPE_IP6 => {
                            Header::Ip6
                        }
                        bindings::flow_action_mangle_base_FLOW_ACT_MANGLE_HDR_TYPE_TCP => {
                            Header::Tcp
                        }
                        bindings::flow_action_mangle_base_FLOW_ACT_MANGLE_HDR_TYPE_UDP => {
                            Header::Udp
                        }
                        other => Header::Other(other),
                    };
                    // Mask and value are stored as the bytes of the frame.
                    Action::Mangle {
                        header,
                        offset,
                        mask: mask.to_ne_bytes(),
                        value: val.to_ne_bytes(),
                    }
                }
                bindings::flow_action_id_FLOW_ACTION_REDIRECT => Action::Redirect(
                    dev::Device::from_raw(bindings::net_flow_action_dev(entry)),
                ),
                bindings::flow_action_id_FLOW_ACTION_VLAN_PUSH => Action::VlanPush {
                    vid: bindings::net_flow_action_vlan_vid(entry),
                    proto: u16::from_be(bindings::net_flow_action_vlan_proto(entry)),
                },
                bindings::flow_action_id_FLOW_ACTION_VLAN_POP => Action::VlanPop,
                bindings::flow_action_id_FLOW_ACTION_CSUM => Action::Csum,
                bindings::flow_action_id_FLOW_ACTION_TUNNEL_ENCAP => {
                    let mut header = TunnelHeader {
                        v6: false,
                        src: [0; 16],
                        dst: [0; 16],
                        ttl: 0,
                        plain: false,
                    };
                    bindings::net_flow_action_tunnel(
                        entry,
                        &mut header.v6,
                        header.src.as_mut_ptr(),
                        header.dst.as_mut_ptr(),
                        &mut header.ttl,
                        &mut header.plain,
                    );
                    Action::TunnelEncap(header)
                }
                bindings::flow_action_id_FLOW_ACTION_TUNNEL_DECAP => Action::TunnelDecap,
                other => Action::Other(other),
            }
        })
    }
}

/// Names a flow table for as long as it holds a device of the driver. A
/// table that holds several devices has the same name on each.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Table(usize);

/// A network driver that takes the flows of a flow table in hardware.
///
/// The calls about a flow come from a work queue, those about a table from
/// whoever configures it; all may sleep.
pub trait Offload: dev::Driver {
    /// Flow table `table` takes the device, which other tables may hold
    /// already. An error refuses it; each success is undone by one
    /// [`Offload::flow_unbind`].
    fn flow_bind(_dev: &dev::Device, _data: &Self::Data, _table: Table) -> Result {
        Ok(())
    }

    /// Adds a flow of `table` under the name `cookie`, or gives again one
    /// that was added: a table does so when the stack sees a frame of a
    /// flow it gave. An error leaves the flow to the stack.
    fn flow_replace(
        dev: &dev::Device,
        data: &Self::Data,
        table: Table,
        cookie: u64,
        rule: &Rule,
    ) -> Result;

    /// Removes the flow added under `cookie`.
    fn flow_destroy(dev: &dev::Device, data: &Self::Data, cookie: u64) -> Result;

    /// Tells the use of the flow added under `cookie` since the last call.
    /// A driver that cannot tell leaves this out: its flows expire from
    /// their table as idle ones do.
    fn flow_stats(_dev: &dev::Device, _data: &Self::Data, _cookie: u64) -> Result<Stats> {
        Err(EOPNOTSUPP)
    }

    /// Flow table `table` lets go of the device. No call comes for the
    /// flows it still had there: the driver removes them, and keeps those
    /// of the other tables that hold the device.
    fn flow_unbind(dev: &dev::Device, data: &Self::Data, table: Table);
}

/// The `ndo_setup_tc` of a driver that implements [`Offload`]: to be given as
/// [`dev::Driver::SETUP_TC`].
pub const fn setup_tc<T: Offload>() -> dev::SetupTc {
    Some(setup_tc_cb::<T>)
}

unsafe extern "C" fn setup_tc_cb<T: Offload>(
    ndev: *mut bindings::net_device,
    ty: bindings::tc_setup_type,
    type_data: *mut c_void,
) -> c_int {
    if ty != bindings::tc_setup_type_TC_SETUP_FT {
        return EOPNOTSUPP.to_errno();
    }
    let request = type_data.cast::<bindings::flow_block_offload>();
    // SAFETY: for this type the data is a block offload request.
    let command = unsafe { (*request).command };
    let bind = command == bindings::flow_block_command_FLOW_BLOCK_BIND;
    let unbind = command == bindings::flow_block_command_FLOW_BLOCK_UNBIND;
    // SAFETY: a valid request; the address of its block is only a name.
    let table = Table(unsafe { (*request).block } as usize);
    // SAFETY: the callback of a registered device of driver `T`.
    let (dev, data) = unsafe { dev::dev_and_data::<T>(ndev) };
    if bind {
        if let Err(e) = T::flow_bind(dev, data, table) {
            return e.to_errno();
        }
    }
    // SAFETY: a valid request. The block is unbound before the device goes
    // away, so the device stays valid for the callback of the block.
    let r = unsafe { bindings::net_flow_block_setup(request, Some(block_cb::<T>), ndev) };
    // A table that was not bound after all, or one that goes.
    if (r != 0 && bind) || (r == 0 && unbind) {
        T::flow_unbind(dev, data, table);
    }
    r
}

unsafe extern "C" fn block_cb<T: Offload>(
    ty: bindings::tc_setup_type,
    type_data: *mut c_void,
    cb_priv: *mut c_void,
) -> c_int {
    if ty != bindings::tc_setup_type_TC_SETUP_CLSFLOWER {
        return EOPNOTSUPP.to_errno();
    }
    // SAFETY: the private pointer is what `net_flow_block_setup()` gave the
    // block when it was bound: the device, a registered device of driver
    // `T`, and the block, whose address is only a name.
    let (ndev, table) = unsafe {
        (
            bindings::net_flow_bound_dev(cb_priv),
            Table(bindings::net_flow_bound_block(cb_priv) as usize),
        )
    };
    // SAFETY: a registered device of driver `T`.
    let (dev, data) = unsafe { dev::dev_and_data::<T>(ndev) };
    let request = type_data.cast::<bindings::flow_cls_offload>();
    // SAFETY: for this type the data is a classifier offload request.
    let cls = unsafe { &*request };
    let cookie = cls.cookie as u64;
    let r = match cls.command {
        bindings::flow_cls_command_FLOW_CLS_REPLACE => {
            // SAFETY: a replace request carries a valid rule.
            let rule = unsafe { Rule::from_raw(cls.rule) };
            T::flow_replace(dev, data, table, cookie, rule)
        }
        bindings::flow_cls_command_FLOW_CLS_DESTROY => T::flow_destroy(dev, data, cookie),
        bindings::flow_cls_command_FLOW_CLS_STATS => {
            T::flow_stats(dev, data, cookie).map(|stats| {
                // SAFETY: a valid request, whose statistics the caller
                // reads when the callback returns.
                unsafe {
                    bindings::net_flow_stats_update(
                        request,
                        stats.packets,
                        stats.bytes,
                        stats.idle_ms.is_some(),
                        stats.idle_ms.unwrap_or(0),
                    )
                }
            })
        }
        _ => Err(EOPNOTSUPP),
    };
    match r {
        Ok(()) => 0,
        Err(e) => e.to_errno(),
    }
}
