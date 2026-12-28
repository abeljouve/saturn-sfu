// SPDX-License-Identifier: GPL-2.0-or-later

//! Text commands for the layer-3 engine, for whoever routes by hand: the
//! path of the front port, the layout of the actions, tunnels and flows.
//!
//! One command per line, made of words:
//!
//! ```text
//! path l3|cpu
//! layout wide|narrow|<groups> [wide]
//! ageing <seconds>
//! tunnel <n> local <address> remote <address> [hoplimit <n>] [vlan <vid>]
//!     [over port|pon]
//! tunnel <n> off
//! add dst <address> [src <address> proto tcp|udp|<n> [sport <n> dport <n>]]
//!     [nh <mac>] [sa <mac>] [vlan <vid>|none | tunnel <n>]
//!     [snat <address>] [snat-port <n>] [dnat <address>] [dnat-port <n>]
//!     [from port|pon] [to port|pon|cpu] [age <n>]
//! del dst <address> [src <address> proto tcp|udp|<n> [sport <n> dport <n>]]
//! flush
//! pon-queue <n>
//! mtu <bytes>|auto
//! accounting on|off
//! accounting tunnels on|off
//! ```
//!
//! A flow without `src` matches every frame for the destination address; with
//! it, the frames of one connection that come in through the front port, or
//! through any port with `from pon`, and not the segments that open or end
//! a TCP connection. `nh` is the station the frames are
//! sent to and `sa` the address they are sent from. `vlan <vid>` gives them
//! that one tag, whether they came with one or not, and `vlan none` sends
//! them without a tag; without either they keep the tags they came with.
//! They leave through the front port unless `to cpu` sends them, rewritten,
//! to the CPU port, which shows what the hardware did to them and takes a
//! layout with a destination, or `to pon` sends them to the first LLID index
//! of the PON.
//! A flow to the PON carries frames only while the PON has its user traffic
//! open: until then they are discarded. `pon-queue` chooses, among the
//! upstream queues 0 to 6 of the index, the one these frames are given;
//! queue 7 is that of every frame the CPU sends, the OAM of the link among
//! them, and is refused. A tunnel `over pon` is one whose outer frames go
//! to and come from the PON. The key of an entry does not hold the port a
//! frame comes in through: an entry `to pon` also sends back to the PON
//! what comes from it for the same key.
//!
//! `mtu` sets what the packet editor checks the length of routed packets
//! against, in place of the largest MTU of the ports it follows otherwise
//! (`auto`): a way to find out whether it checks them at all.
//!
//! `layout wide` is the table of 1024 entries with the layout the driver
//! starts with, `layout narrow` the table of 2048 entries with a layout
//! that routes and translates nothing. `age` gives an entry another age
//! than the static one, 15: the engine then lets it die when no frame
//! matches it, and the report shows the age it has. `ageing` sets the
//! period of the table from a duration, of which one step of an age is an
//! eighteenth or so.
//!
//! `accounting` turns the accounting by station on, from zero, or off:
//! `l3fe_counters` shows the totals. It does what the parameter
//! `flow_accounting` does at start. The flows that are in the engine at that
//! time count for no station; `flush` first makes a flow table give them
//! again. `accounting tunnels` lets it, or not, copy the tunnels that flows
//! enter to tell the stations apart there, as `tunnel_accounting` does.
//!
//! None of this is needed for the flows of a flow table, which sends the
//! frames of the port through the engine while it holds the port and
//! brings the tunnels its flows go through. `path` overrides it either
//! way, and a tunnel set here stays until `tunnel <n> off`.

use kernel::prelude::*;

use crate::engine::Engine;
use crate::l3fe::{FlowSpec, Out, Tunnel};
use crate::l3fe_core::{
    v4, Exit, Rewrite, Tuple, GROUPS_ROUTE, GROUPS_ROUTE_NARROW, MASK_FLOW, MASK_FLOW_PORT,
    MASK_ROUTE,
};
use crate::regs::{HL_AGE_STATIC, PORT_CPU0, PORT_PON_LLID0};

type Words<'a> = core::str::SplitAsciiWhitespace<'a>;

fn number(word: Option<&str>) -> Result<u32> {
    let w = word.ok_or(EINVAL)?;
    match w.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16),
        None => w.parse(),
    }
    .map_err(|_| EINVAL)
}

fn port(word: Option<&str>) -> Result<u16> {
    u16::try_from(number(word)?).map_err(|_| EINVAL)
}

/// An address as the 16 bytes of a tuple, and whether it is IPv6.
fn address(word: Option<&str>) -> Result<([u8; 16], bool)> {
    match word.ok_or(EINVAL)?.parse().map_err(|_| EINVAL)? {
        core::net::IpAddr::V4(a) => Ok((v4(a.octets()), false)),
        core::net::IpAddr::V6(a) => Ok((a.octets(), true)),
    }
}

fn address6(word: Option<&str>) -> Result<[u8; 16]> {
    match address(word)? {
        (a, true) => Ok(a),
        _ => Err(EINVAL),
    }
}

fn mac(word: Option<&str>) -> Result<[u8; 6]> {
    let mut m = [0u8; 6];
    let mut bytes = word.ok_or(EINVAL)?.split(':');
    for b in m.iter_mut() {
        *b = u8::from_str_radix(bytes.next().ok_or(EINVAL)?, 16).map_err(|_| EINVAL)?;
    }
    match bytes.next() {
        None => Ok(m),
        Some(_) => Err(EINVAL),
    }
}

fn flow(ne: &Engine, mut words: Words<'_>) -> Result<FlowSpec> {
    let (front, cpu) = ne.l3_port().ok_or(EOPNOTSUPP)?;
    let mut dst = None;
    let mut src = None;
    let mut tuple = Tuple {
        v6: false,
        dst: [0; 16],
        src: [0; 16],
        proto: 0,
        sport: 0,
        dport: 0,
        port: front,
    };
    let mut from_pon = false;
    let mut rewrite = Rewrite::to(Exit::Port(front));
    let mut out = Out::Unchanged;
    let mut age = HL_AGE_STATIC;
    while let Some(key) = words.next() {
        let value = words.next();
        match key {
            "age" => age = number(value)?,
            "dst" => dst = Some(address(value)?),
            "src" => src = Some(address(value)?),
            "proto" => {
                tuple.proto = match value {
                    Some("tcp") => 6,
                    Some("udp") => 17,
                    _ => u8::try_from(number(value)?).map_err(|_| EINVAL)?,
                }
            }
            "sport" => tuple.sport = port(value)?,
            "dport" => tuple.dport = port(value)?,
            "nh" => rewrite.mac_da = Some(mac(value)?),
            "sa" => rewrite.mac_sa = Some(mac(value)?),
            "vlan" => {
                out = match value {
                    Some("none") => Out::Untagged,
                    _ => Out::Vlan(port(value)?),
                }
            }
            "tunnel" => out = Out::Tunnel(number(value)?),
            "snat" => match address(value)? {
                (a, v6) => {
                    rewrite.snat_ip = Some([a[12], a[13], a[14], a[15]]);
                    if v6 {
                        let mut hi = [0; 12];
                        hi.copy_from_slice(&a[..12]);
                        rewrite.sa_hi = Some(hi);
                    }
                }
            },
            "snat-port" => rewrite.snat_port = Some(port(value)?),
            "dnat" => match address(value)? {
                (a, v6) => {
                    rewrite.dnat_ip = Some([a[12], a[13], a[14], a[15]]);
                    if v6 {
                        let mut hi = [0; 12];
                        hi.copy_from_slice(&a[..12]);
                        rewrite.da_hi = Some(hi);
                    }
                }
            },
            "dnat-port" => rewrite.dnat_port = Some(port(value)?),
            "from" => {
                from_pon = match value {
                    Some("port") => false,
                    Some("pon") => true,
                    _ => return Err(EINVAL),
                }
            }
            "to" => {
                rewrite.exit = match value {
                    Some("port") => Exit::Port(front),
                    Some("pon") => Exit::Port(PORT_PON_LLID0),
                    Some("cpu") => Exit::Cpu(PORT_CPU0 + cpu),
                    _ => return Err(EINVAL),
                }
            }
            _ => return Err(EINVAL),
        }
    }
    let (dst, v6) = dst.ok_or(EINVAL)?;
    tuple.dst = dst;
    tuple.v6 = v6;
    let mask = match src {
        None => MASK_ROUTE,
        Some((src, src_v6)) if src_v6 == v6 => {
            tuple.src = src;
            if from_pon {
                MASK_FLOW
            } else {
                MASK_FLOW_PORT
            }
        }
        Some(_) => return Err(EINVAL),
    };
    // An address is written back in the family of the flow.
    if (rewrite.sa_hi.is_some() || rewrite.da_hi.is_some()) && !v6 {
        return Err(EINVAL);
    }
    Ok(FlowSpec {
        mask,
        tuple,
        rewrite,
        out,
        age,
    })
}

fn tunnel(ne: &Engine, mut words: Words<'_>) -> Result {
    let (front, _) = ne.l3_port().ok_or(EOPNOTSUPP)?;
    let n = number(words.next())?;
    let mut local = None;
    let mut remote = None;
    let mut hop_limit = 64;
    let mut vid = None;
    let mut over = front;
    while let Some(key) = words.next() {
        match key {
            "off" => return ne.l3_set_tunnel(n, None),
            "over" => {
                over = match words.next() {
                    Some("port") => front,
                    Some("pon") => PORT_PON_LLID0,
                    _ => return Err(EINVAL),
                }
            }
            "local" => local = Some(address6(words.next())?),
            "remote" => remote = Some(address6(words.next())?),
            "hoplimit" => hop_limit = u8::try_from(number(words.next())?).map_err(|_| EINVAL)?,
            "vlan" => vid = Some(port(words.next())?),
            _ => return Err(EINVAL),
        }
    }
    let (local, remote) = local.zip(remote).ok_or(EINVAL)?;
    ne.l3_set_tunnel(
        n,
        Some(Tunnel {
            local,
            remote,
            hop_limit,
            vid,
            port: over,
        }),
    )
}

/// Runs one command.
pub(crate) fn command(ne: &Engine, line: &str) -> Result {
    let mut words = line.split_ascii_whitespace();
    match words.next().ok_or(EINVAL)? {
        "path" => match words.next() {
            Some("l3") => ne.l3_set_path(true),
            Some("cpu") => ne.l3_set_path(false),
            _ => Err(EINVAL),
        },
        "layout" => match (words.next(), words.next()) {
            (Some("wide"), None) => ne.l3_configure(GROUPS_ROUTE, true),
            (Some("narrow"), None) => ne.l3_configure(GROUPS_ROUTE_NARROW, false),
            (groups, None) => ne.l3_configure(number(groups)?, false),
            (groups, Some("wide")) => ne.l3_configure(number(groups)?, true),
            _ => Err(EINVAL),
        },
        "ageing" => ne.l3_set_age_period(number(words.next())?),
        "tunnel" => tunnel(ne, words),
        "add" => ne.l3_flow_add(0, &flow(ne, words)?),
        "del" => {
            let spec = flow(ne, words)?;
            ne.l3_flow_del_key(spec.mask, &spec.tuple)
        }
        "flush" => ne.l3_flush(true),
        "pon-queue" => ne.set_pon_queue(number(words.next())?),
        "mtu" => match words.next() {
            Some("auto") => ne.l3_set_editor_mtu(None),
            word => ne.l3_set_editor_mtu(Some(number(word)?)),
        },
        "accounting" => match words.next() {
            Some("on") => ne.l3_set_accounting(true),
            Some("off") => ne.l3_set_accounting(false),
            Some("tunnels") => {
                ne.l3_set_tunnel_accounting(match words.next() {
                    Some("on") => true,
                    Some("off") => false,
                    _ => return Err(EINVAL),
                });
                Ok(())
            }
            _ => Err(EINVAL),
        },
        _ => Err(EINVAL),
    }
}
