// SPDX-License-Identifier: GPL-2.0-or-later

//! Flows of a flow table, as the layer-3 engine can route them.
//!
//! A flow table that offloads gives each direction of a connection as a
//! rule: the frames of one transport connection that come in through a
//! device, and a list of rewrites that ends with the device they leave
//! through. [`spec`] reads a rule as a flow of the engine, or refuses it;
//! a refused flow stays with the stack, and so does the other direction of
//! a connection when only one can be carried.
//!
//! What is carried: TCP and UDP over IPv4 and IPv6, between VLANs of the
//! front port or between its untagged networks, or between the front port
//! and the PON, with both addresses of the frame rewritten and, for IPv4,
//! the addresses and ports a NAT changes. A frame may come with one VLAN
//! tag or none and leave with one or none: the egress interface of a flow
//! gives the frame the tag it leaves with, or no tag, and does not depend
//! on the tag it came with.
//!
//! The engine recognises an entry by a signature of its key and not by the
//! key itself, and a signature can be met by a frame of other addresses and
//! ports, on purpose. The action of every flow therefore writes the
//! addresses and the ports its packets leave with, changed by a NAT or
//! not: both ports, both IPv4 addresses, the IPv6 source address and the
//! last 32 bits of the IPv6 destination address, which is all the layout
//! holds. A frame that meets the signature of a flow leaves as a packet
//! of that flow, and reaches nothing the flow does not.
//!
//! An IPv4 flow may go through an IPv4-in-IPv6 tunnel device set over one
//! of these ports. The rule of the direction that enters the tunnel carries
//! its outer header as an encapsulation, and the tag the rule adds is the
//! one of the outer frame. The rule of the direction that leaves it matches the inner
//! packet, gives the outer addresses and the VLAN the outer frame comes
//! with, and asks for the decapsulation. Either rule names the tunnel by
//! its two ends and its VLAN ([`Via`]), and the engine keeps one tunnel for
//! all the flows that name it.
//!
//! A rule for TCP only wants the segments without the FIN and RST flags,
//! so that the stack sees a connection end: the key masks of flows compare
//! the FIN, SYN and RST flags, which an entry wants clear, and such a
//! segment goes to the stack as a frame no entry matches.
//!
//! What a rule asks and the engine does not do:
//!
//! - the VLAN a frame comes with is not part of the key. The port it comes
//!   in through is: a frame of the PON does not match a flow of the front
//!   port, nor a frame of the front port a flow of the PON, whose frames
//!   the engine sees come in through the logical port of their LLID index.
//!   A flow from the PON back to the PON is refused;
//! - a tunnel device gives its outer packets a hop limit the rule does not
//!   tell: the engine writes [`HOP_LIMIT`].

use kernel::net::dev::Device;
use kernel::net::flow::{Action, Header, Masked, Rule};
use kernel::prelude::*;

use crate::engine::Engine;
use crate::l3fe::{is_pon, FlowSpec, Out, Tunnel, Via};
use crate::l3fe_core::{v4, Exit, Rewrite, Tuple, MASK_FLOW_PORT};
use crate::regs::HL_AGE_START;

/// Hop limit of the outer packets of a tunnel, when the rule gives none:
/// the one a tunnel device has unless it is told another.
const HOP_LIMIT: u8 = 64;
/// Bits of a VLAN identifier.
const VID_MASK: u16 = 0xfff;

const ETH_P_IP: u16 = 0x0800;
const ETH_P_IPV6: u16 = 0x86dd;
const ETH_P_8021Q: u16 = 0x8100;
const IPPROTO_TCP: u8 = 6;
const IPPROTO_UDP: u8 = 17;

/// A value compared in full.
fn exact<T: PartialEq>(m: Option<Masked<T>>, all: T) -> Result<T> {
    match m {
        Some(m) if m.mask == all => Ok(m.key),
        _ => Err(EOPNOTSUPP),
    }
}

/// Bytes of a header that a rule rewrites.
struct Patch<const N: usize> {
    bytes: [u8; N],
    set: [bool; N],
}

impl<const N: usize> Patch<N> {
    fn new() -> Self {
        Self {
            bytes: [0; N],
            set: [false; N],
        }
    }

    /// Takes a rewrite of four bytes at `offset`, of which only whole bytes
    /// may be written.
    fn mangle(&mut self, offset: u32, mask: &[u8; 4], value: &[u8; 4]) -> Result {
        for i in 0..4 {
            match mask[i] {
                0xff => {}
                0 => {
                    let at = offset as usize + i;
                    *self.bytes.get_mut(at).ok_or(EOPNOTSUPP)? = value[i];
                    self.set[at] = true;
                }
                _ => return Err(EOPNOTSUPP),
            }
        }
        Ok(())
    }

    /// The `M` bytes at `at` when all of them are rewritten, nothing when
    /// none is.
    fn field<const M: usize>(&self, at: usize) -> Result<Option<[u8; M]>> {
        let set = &self.set[at..at + M];
        if set.iter().all(|s| !s) {
            return Ok(None);
        }
        if !set.iter().all(|s| *s) {
            return Err(EOPNOTSUPP);
        }
        let mut out = [0; M];
        out.copy_from_slice(&self.bytes[at..at + M]);
        Ok(Some(out))
    }

    /// Whether anything is rewritten outside `fields`, given as offset and
    /// length.
    fn other_than(&self, fields: &[(usize, usize)]) -> bool {
        self.set
            .iter()
            .enumerate()
            .any(|(i, s)| *s && !fields.iter().any(|&(at, n)| i >= at && i < at + n))
    }
}

/// Reads `rule`, given to the device `dev` of port `front` of engine `ne`,
/// as a flow of the layer-3 engine and the tunnel it goes through, if any.
pub(crate) fn spec(
    dev: &Device,
    ne: &Engine,
    front: u32,
    rule: &Rule,
) -> Result<(FlowSpec, Option<Via>)> {
    // Every device of a flow table is offered every flow: only those that
    // come in through this port are for this engine.
    if exact(rule.ingress_ifindex(), u32::MAX)? != dev.ifindex() {
        return Err(EOPNOTSUPP);
    }
    let v6 = match exact(rule.n_proto(), u16::MAX)? {
        ETH_P_IP => false,
        ETH_P_IPV6 => true,
        _ => return Err(EOPNOTSUPP),
    };
    let proto = exact(rule.ip_proto(), u8::MAX)?;
    if proto != IPPROTO_TCP && proto != IPPROTO_UDP {
        return Err(EOPNOTSUPP);
    }
    let (src, dst) = if v6 {
        exact(rule.ipv6_addrs(), ([0xff; 16], [0xff; 16]))?
    } else {
        let (src, dst) = exact(rule.ipv4_addrs(), ([0xff; 4], [0xff; 4]))?;
        (v4(src), v4(dst))
    };
    let (sport, dport) = exact(rule.ports(), (u16::MAX, u16::MAX))?;

    let mut eth = Patch::<12>::new();
    let mut ip4 = Patch::<20>::new();
    let mut ports = Patch::<4>::new();
    let mut pop = false;
    let mut out = Out::Unchanged;
    let mut exit = None;
    let mut encap = None;
    let mut decap = false;
    for action in rule.actions() {
        match action {
            Action::Mangle { header, offset, mask, value } => match header {
                Header::Eth => eth.mangle(offset, &mask, &value)?,
                Header::Ip4 if !v6 => ip4.mangle(offset, &mask, &value)?,
                Header::Tcp | Header::Udp if !v6 => ports.mangle(offset, &mask, &value)?,
                _ => return Err(EOPNOTSUPP),
            },
            Action::VlanPop if !pop => pop = true,
            Action::VlanPush { vid, proto: ETH_P_8021Q } if out == Out::Unchanged => {
                out = Out::Vlan(vid)
            }
            // Back out of the port they came from, or out of another port
            // the engine routes to, whose device is up.
            Action::Redirect(to) if exit.is_none() => {
                exit = Some(if to.ifindex() == dev.ifindex() {
                    front
                } else {
                    ne.port_of(to).filter(|&p| ne.l3_routes(p)).ok_or(EOPNOTSUPP)?
                });
            }
            Action::Csum => {}
            Action::TunnelEncap(header) if encap.is_none() => encap = Some(header),
            Action::TunnelDecap => decap = true,
            _ => return Err(EOPNOTSUPP),
        }
    }
    let exit = exit.ok_or(EOPNOTSUPP)?;
    // The key of an entry does not hold the port a frame comes in through:
    // a flow from the PON back to the PON would send back to it whatever
    // the PON brings with the same addresses and ports, past the stack.
    if is_pon(front) && is_pon(exit) {
        return Err(EOPNOTSUPP);
    }
    // The tag the frame leaves with: the one the rule pushes, whether it
    // pops the tag the frame came with or the frame came without one; no
    // tag when the rule pops one and pushes none.
    if pop && out == Out::Unchanged {
        out = Out::Untagged;
    }

    // The only tunnel is IPv4 in IPv6, without a key, entered or left.
    if rule.enc_keyed() || rule.enc_ipv4_addrs().is_some() {
        return Err(EOPNOTSUPP);
    }
    let via = match (encap, decap, rule.enc_ipv6_addrs()) {
        (None, false, None) => None,
        (Some(header), false, None) if !v6 && header.v6 && header.plain => {
            // The tag the rule adds is the one of the outer frame. A tunnel
            // without one keeps the tag a frame came with: a frame that
            // comes with one cannot enter it.
            let vid = match out {
                Out::Vlan(vid) => Some(vid),
                Out::Untagged => return Err(EOPNOTSUPP),
                _ => None,
            };
            out = Out::Unchanged;
            Some(Via {
                tunnel: Tunnel {
                    local: header.src,
                    remote: header.dst,
                    hop_limit: if header.ttl != 0 { header.ttl } else { HOP_LIMIT },
                    vid,
                    // The tunnel is set over the port its frames leave by.
                    port: exit,
                },
                enter: true,
            })
        }
        (None, true, Some(outer)) if !v6 => {
            let (remote, local) = exact(Some(outer), ([0xff; 16], [0xff; 16]))?;
            // The tag the outer frame comes with, which the rule removes.
            let vid = match rule.vlan_id() {
                Some(m) if pop => Some(exact(Some(m), VID_MASK)?),
                None if !pop => None,
                _ => return Err(EOPNOTSUPP),
            };
            Some(Via {
                tunnel: Tunnel {
                    local,
                    remote,
                    hop_limit: HOP_LIMIT,
                    vid,
                    port: front,
                },
                enter: false,
            })
        }
        _ => return Err(EOPNOTSUPP),
    };

    // A router changes both addresses of the frame; of the IPv4 header,
    // only the addresses; of the transport header, only the ports.
    let mac_da = eth.field::<6>(0)?.ok_or(EOPNOTSUPP)?;
    let mac_sa = eth.field::<6>(6)?.ok_or(EOPNOTSUPP)?;
    if ip4.other_than(&[(12, 4), (16, 4)]) {
        return Err(EOPNOTSUPP);
    }
    let tuple = Tuple {
        v6,
        dst,
        src,
        proto,
        sport,
        dport,
        port: front,
    };
    // The engine recognises an entry by a signature of its key, not by the
    // key: a frame with other addresses or ports and the same signature is
    // taken for the flow. The action therefore writes the addresses and
    // the ports the packets of the flow leave with, changed or not, so that
    // whatever follows the entry leaves as a packet of the flow.
    let low = |a: &[u8; 16]| [a[12], a[13], a[14], a[15]];
    let high = |a: &[u8; 16]| {
        let mut hi = [0; 12];
        hi.copy_from_slice(&a[..12]);
        hi
    };
    let snat_ip = Some(ip4.field::<4>(12)?.unwrap_or(low(&src)));
    let dnat_ip = Some(ip4.field::<4>(16)?.unwrap_or(low(&dst)));
    let (sa_hi, da_hi) = if v6 { (Some(high(&src)), Some(high(&dst))) } else { (None, None) };
    let snat_port = Some(ports.field::<2>(0)?.map(u16::from_be_bytes).unwrap_or(sport));
    let dnat_port = Some(ports.field::<2>(2)?.map(u16::from_be_bytes).unwrap_or(dport));
    let spec = FlowSpec {
        // A flow is told from a frame that comes in through another port
        // by the port: the front port, or the logical port of the LLID
        // index for the PON.
        mask: MASK_FLOW_PORT,
        tuple,
        rewrite: Rewrite {
            mac_da: Some(mac_da),
            mac_sa: Some(mac_sa),
            snat_ip,
            sa_hi,
            snat_port,
            dnat_ip,
            da_hi,
            dnat_port,
            ..Rewrite::to(Exit::Port(exit))
        },
        out,
        // The age tells the flow table whether the flow is in use.
        age: HL_AGE_START,
    };
    Ok((spec, via))
}
