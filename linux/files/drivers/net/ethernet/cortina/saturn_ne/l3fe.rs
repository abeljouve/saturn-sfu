// SPDX-License-Identifier: GPL-2.0-or-later

//! The layer-3 engine: routing between front ports without the CPU.
//!
//! The engine sits beside the layer-2 engine, which hands it frames as it
//! would to a port. A frame goes through a first stage that gives it a
//! profile, a classifier, and an exact match table; an entry of that table
//! rewrites the frame (both addresses, time to live, IPv4 addresses and
//! ports) and names an egress interface, which gives the frame its VLAN
//! tag, possibly an IPv4-in-IPv6 tunnel, and its port; the queue manager
//! then sends it out of that front port from the forwarding pool. A frame
//! no entry matches goes to CPU port 0 unchanged, with the front port as
//! its source: the CPU path then works as if the engine were not there.
//!
//! The frames of the PON reach the engine without the layer-2 engine: the
//! network interface block hands it what its WAN port receives, flow table
//! or not, and they take the WAN profile of the first stage. An entry sends
//! them out of the front port like any other frame. The other way round, a
//! frame routed to the PON does not leave the engine for the queue
//! manager: its egress interface names [`PORT_PON_FWD`], which the network
//! interface block hands back to the layer-2 engine, and what becomes of it
//! there is not this file's to decide ([`Engine::set_pon_forward`]): the
//! upstream queues of the LLID index while the PON lets user traffic
//! through, a sink the rest of the time. A flow to the PON can therefore be
//! given at any time; it carries frames only while the PON allows it.
//!
//! The classifier has one rule per tunnel, among the rules of the profile
//! of the port the tunnel is set over: a frame from the far end of a tunnel
//! to its local end loses its outer header there, and is looked up in the
//! same table by its inner packet, with a profile of its own. When no entry
//! matches, it goes to the CPU as it came, still in its tunnel. A frame to
//! the local end from anyone else keeps its header and goes to the stack,
//! which drops it.
//!
//! [`Engine::l3_init`] programs the engine from its reset state. Nothing
//! reaches it until the layer-2 engine sends it the frames of the front
//! port, which can be undone at any time: a flow table that takes the port
//! does it ([`Engine::l3_table_bind`]) and the last one that goes undoes it,
//! and so does [`Engine::l3_set_path`] for whoever routes by hand. Several
//! tables may hold the port at a time, as one does while another is being
//! replaced: each flow goes with the table that gave it.
//!
//! A flow of a flow table that goes through an IPv4-in-IPv6 tunnel brings
//! the tunnel with it: the first such flow, of either direction, takes a
//! free tunnel of the engine and its classifier rule, and the last one that
//! goes gives them back. The accounting may give each station a copy of the
//! tunnel, which is a tunnel and its egress interface without a classifier
//! rule: frames enter it, and none is taken out by it. A copy gives way to a
//! tunnel that goes somewhere else.
//!
//! Entries age. Each has an age of four bits that the engine takes down by
//! one every period of the table, and brings back to its start when a frame
//! matches the entry; at zero the entry no longer matches. An entry with
//! the top age never ages: flows added by hand are so. A flow of a flow
//! table starts with the age below, and the age read back tells the table
//! whether the flow is in use ([`Engine::l3_flow_stats`]); a flow the
//! engine let die is made valid again when the table gives it again.
//!
//! Formats are in `l3fe_core.rs`. This file owns the table: it is the only
//! writer, and keeps in memory what it wrote.
//!
//! Limits:
//!
//! - which fields an action holds is a setting of the whole table (its
//!   layout), and the table holds either 2048 entries with actions of 192
//!   bits or 1024 with actions of 384 bits. A translated IPv4 flow needs
//!   more than 192 bits beside both addresses of the frame and the egress
//!   interface: the driver starts with the table of 1024 entries and one
//!   layout that carries everything it routes;
//! - an entry never asks for the removal of a tunnel header, and never
//!   sends to a CPU port a frame the classifier took out of its tunnel: a
//!   malformed frame delivered to a CPU port can stop the queue manager;
//! - only the first LLID index of the PON is routed to;
//! - nothing tells the sender of a packet too large for a tunnel: the
//!   system limits the size of what it routes there, by the MSS of TCP for
//!   one;
//! - the packet editor has four MTUs and no fragmentation. No egress
//!   interface and no action names one of them; the driver gives all four
//!   the largest MTU of the ports, so that whichever may apply never drops
//!   what a port is allowed to carry. A packet too long for its egress
//!   port is therefore not caught here;
//! - a bucket of the table has 16 ways and its overflow is not used: a
//!   seventeenth flow of a bucket stays with the CPU;
//! - the engine counts neither the frames nor the bytes of an entry: a flow
//!   table learns that a flow is in use, not how much. It counts those of
//!   each egress interface: with the accounting on, flows that could share
//!   one get one per station of the local network (`stations.rs`), and are
//!   moved together when an interface is needed for something else. What a
//!   flow that is alone on its interface carries is then known too, and
//!   told to its table;
//! - the age of an entry shares its word with those of seven others of its
//!   bucket, and is written by reading that word and writing it back: an
//!   age the engine changes in between is set back by one period at most.

use core::fmt;

use kernel::net::flow;
use kernel::prelude::*;
use kernel::time::{Delta, Instant, Monotonic};

use crate::engine::Engine;
use crate::l3fe_core::*;
use crate::port::DEFAULT_MTU;
use crate::regs::*;
use crate::stations::{
    choose, choose_copy, Book, Choice, Counts, Party, Raw, Slot, Station, Way, ETH_BYTES, SLOTS,
    STATIONS, TAG_BYTES, TUNNEL_BYTES,
};

/// Profile of the exact match table every frame is looked up with.
const HASH_PROFILE: usize = 0;
/// Profile of the packets taken out of a tunnel: flows only, and the first
/// default action, which keeps the frame as it came.
const HASH_PROFILE_TUNNEL: usize = 2;
/// Next header of an IPv6 frame that carries an IPv4 packet.
const IPPROTO_IPIP: u8 = 4;
/// Buckets of the table at its largest.
const BUCKETS: usize = 128;
/// First egress interface handed out. Interface 0 is never used, so that
/// no entry names it by accident.
const IF_FIRST: usize = 1;
/// The accounting reads every counter at least this often while a flow
/// table asks about its flows: frames are counted on 32 bits, which take
/// more than four minutes to wrap at the rate of the port.
const COUNT_PERIOD: Delta = Delta::from_secs(60);

// Every interface the driver uses, tunnels among them, has its counters.
const _: () = assert!((EGRESS_IFS + TUNNELS) as usize <= SLOTS);

/// The port profiles of the first stage: WAN side, LAN side, and the two
/// the destination map names for frames the engine gets back.
const PROFILES: [PortProfile; PORT_PROFILES] = [
    PortProfile { lspid: PORT_L3_WAN, default_ldpid: PORT_L3_LAN, classifier: 0, special_set: 0 },
    PortProfile { lspid: PORT_L3_LAN, default_ldpid: PORT_L3_WAN, classifier: 1, special_set: 1 },
    PortProfile { lspid: PORT_L3_WAN, default_ldpid: PORT_L3_LAN, classifier: 0, special_set: 0 },
    PortProfile { lspid: 0x1a, default_ldpid: PORT_L3_LAN, classifier: 0, special_set: 1 },
];

/// The tag a routed frame leaves with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Out {
    /// The one it came with, if any.
    Unchanged,
    /// This VLAN, in place of the tag it came with or added to a frame
    /// that came without one.
    Vlan(u16),
    /// No tag, whether it came with one or not.
    Untagged,
    /// Inside this tunnel.
    Tunnel(u32),
}

/// A flow to route in hardware.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FlowSpec {
    /// [`MASK_ROUTE`], [`MASK_FLOW`] or [`MASK_FLOW_PORT`].
    pub(crate) mask: u32,
    pub(crate) tuple: Tuple,
    /// The egress interface is chosen here, from `out`.
    pub(crate) rewrite: Rewrite,
    pub(crate) out: Out,
    /// Age the entry starts with: [`HL_AGE_STATIC`] for one that stays
    /// until it is removed, [`HL_AGE_START`] for one the engine lets die
    /// when no frame matches it.
    pub(crate) age: u32,
}

impl FlowSpec {
    /// Whether this is a flow, which a packet taken out of a tunnel may
    /// match, sent to a CPU port.
    fn to_cpu_flow(&self) -> bool {
        is_flow(self.mask) && matches!(self.rewrite.exit, Exit::Cpu(_))
    }
}

/// The tunnel a flow goes through, for a flow that brings its tunnel.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Via {
    pub(crate) tunnel: Tunnel,
    /// The flow enters the tunnel; it comes out of it otherwise.
    pub(crate) enter: bool,
}

/// Who gave a flow: a flow table, through one of the ports it holds.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Owner {
    pub(crate) table: flow::Table,
    pub(crate) port: u32,
}

/// The end of a flow that is in the local network.
#[derive(Clone, Copy)]
struct Side {
    way: Way,
    /// Its address there.
    address: [u8; 16],
    /// Its station, which only a flow towards it tells.
    mac: Option<[u8; 6]>,
}

impl Side {
    /// None for a flow whose frames the CPU gets.
    fn of(spec: &FlowSpec) -> Option<Self> {
        let r = &spec.rewrite;
        if matches!(r.exit, Exit::Cpu(_)) {
            return None;
        }
        let way = way_of(spec);
        if way == Way::Up {
            return Some(Self { way, address: spec.tuple.src, mac: None });
        }
        let mut address = spec.tuple.dst;
        if let Some(hi) = &r.da_hi {
            address[..12].copy_from_slice(hi);
        }
        if let Some(low) = &r.dnat_ip {
            address[12..].copy_from_slice(low);
        }
        Some(Self { way, address, mac: r.mac_da })
    }
}

/// The way of the frames of a flow: those that enter a tunnel or go to the
/// PON leave the local network, whatever leaves by the front port is taken
/// to go to it. The router of a network of the operator behind the front
/// port is therefore a station like any other.
fn way_of(spec: &FlowSpec) -> Way {
    match (spec.out, spec.rewrite.exit) {
        (Out::Tunnel(_), _) => Way::Up,
        (_, Exit::Port(port)) if is_pon(port) => Way::Up,
        _ => Way::Down,
    }
}

struct Flow {
    /// Name given by whoever added the flow; 0 for none.
    cookie: u64,
    /// The flow table it belongs to; none for a flow added by hand.
    owner: Option<Owner>,
    /// What was asked for.
    asked: (FlowSpec, Option<Via>),
    /// What was written: the tunnel and the egress interface are chosen.
    spec: FlowSpec,
    hash: Hash,
    way: u32,
    /// Egress interface taken for the flow.
    interface: Option<usize>,
    /// Tunnel the flow needs, in either direction.
    tunnel: Option<u32>,
    /// Age last read for the statistics.
    seen_age: u32,
    /// Its end in the local network, for a flow of a flow table.
    side: Option<Side>,
    /// The station it is counted for, once known.
    station: Option<usize>,
    /// What it is known to have carried and its table was not told.
    carried: Counts,
}

/// What an egress interface of the driver does.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Interface {
    tag: Tag,
    ldpid: Option<u32>,
}

impl Interface {
    fn words(&self) -> [u32; EGRESS_IF_WORDS] {
        egress_if(self.tag, self.ldpid)
    }

    /// Bytes the engine counts in front of the IP packet.
    fn overhead(&self) -> u32 {
        ETH_BYTES + if matches!(self.tag, Tag::Vlan(_)) { TAG_BYTES } else { 0 }
    }
}

/// An IPv4-in-IPv6 tunnel.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tunnel {
    pub(crate) local: [u8; 16],
    pub(crate) remote: [u8; 16],
    pub(crate) hop_limit: u8,
    /// VLAN of the outer frame.
    pub(crate) vid: Option<u16>,
    /// Port the tunnel is set over: its frames leave through it and come
    /// in through it.
    pub(crate) port: u32,
}

impl Tunnel {
    /// Whether `other` has the same ends on the same network.
    fn same_ends(&self, other: &Tunnel) -> bool {
        self.local == other.local
            && self.remote == other.remote
            && self.vid == other.vid
            && self.port == other.port
    }

    /// Bytes the engine counts in front of the inner packet.
    fn overhead(&self) -> u32 {
        ETH_BYTES + TUNNEL_BYTES + if self.vid.is_some() { TAG_BYTES } else { 0 }
    }
}

/// The accounting by station, with what it needs of memory.
pub(crate) type Accounts = Book<KVVec<Station>, KVec<Slot>>;

/// What the driver knows of the engine.
pub(crate) struct State {
    /// The engine answered and is programmed.
    ready: bool,
    /// The frames of the front port go through it.
    path: bool,
    /// They were asked to by hand, and not only by a flow table.
    path_asked: bool,
    /// Flow tables that hold the front port.
    tables: u32,
    /// Groups the actions of the entries are made of.
    groups: u32,
    /// 1024 entries with actions of 384 bits, instead of 2048 of 192.
    wide: bool,
    /// Ways in use, by bucket.
    ways: [u16; BUCKETS],
    flows: KVec<Flow>,
    /// The egress interfaces handed out and the flows that use each.
    interfaces: [Interface; EGRESS_IFS as usize],
    if_refs: [u16; EGRESS_IFS as usize],
    tunnels: [Option<Tunnel>; TUNNELS as usize],
    /// Tunnels whose every table entry was written: no flow uses another.
    tunnel_whole: [bool; TUNNELS as usize],
    /// Tunnels that came with a flow and go with the last one.
    tunnel_brought: [bool; TUNNELS as usize],
    /// The tunnel each is a copy of, for the accounting.
    tunnel_copy: [Option<u32>; TUNNELS as usize],
    /// The accounting may copy tunnels.
    copies: bool,
    /// MTU of each port, by logical port, once it has been changed.
    port_mtus: [u16; PORT_COUNT as usize],
    /// What the packet editor checks against when set by hand.
    mtu_pinned: Option<u32>,
    /// The accounting by station, while it is on.
    accounts: Option<Accounts>,
    /// When every counter was last read for it.
    counted: Option<Instant<Monotonic>>,
}

impl State {
    pub(crate) const fn new() -> Self {
        Self {
            ready: false,
            path: false,
            path_asked: false,
            tables: 0,
            groups: GROUPS_ROUTE,
            wide: true,
            ways: [0; BUCKETS],
            flows: KVec::new(),
            interfaces: [Interface { tag: Tag::Kept, ldpid: None }; EGRESS_IFS as usize],
            if_refs: [0; EGRESS_IFS as usize],
            tunnels: [None; TUNNELS as usize],
            tunnel_whole: [false; TUNNELS as usize],
            tunnel_brought: [false; TUNNELS as usize],
            tunnel_copy: [None; TUNNELS as usize],
            copies: false,
            port_mtus: [0; PORT_COUNT as usize],
            mtu_pinned: None,
            accounts: None,
            counted: None,
        }
    }

    /// What the packet editor checks routed packets against: the value
    /// set by hand, else the largest MTU of the ports, and never less than
    /// the 1500 the editor has at reset: with every port at its default,
    /// the editor keeps its reset value.
    fn editor_mtu(&self) -> u32 {
        self.mtu_pinned.unwrap_or_else(|| {
            let ports = self.port_mtus.iter().map(|&m| m as u32).max().unwrap_or(0);
            core::cmp::max(DEFAULT_MTU, ports)
        })
    }

    fn action_room(&self) -> usize {
        if self.wide {
            384
        } else {
            192
        }
    }

    /// Whether the action names the front port. The egress interface does
    /// otherwise.
    fn action_has_destination(&self) -> bool {
        self.groups & GROUP_DESTINATION != 0
    }

    /// The egress interface for a flow that needs one that does `what`,
    /// counted for `party`, and what has to be done to have it.
    fn interface(&self, what: &Interface, party: Party) -> Result<(usize, Choice)> {
        let slots = self.accounts.as_ref().map(|a| &a.slots[..EGRESS_IFS as usize]);
        let choice = choose(IF_FIRST, &self.interfaces, &self.if_refs, slots, what, party);
        match choice {
            Choice::Join(i) | Choice::Share(i) | Choice::Take(i, _) | Choice::Merge(i, _) => {
                Ok((i, choice))
            }
            Choice::Full => Err(ENOSPC),
        }
    }

    /// The tunnel for a flow that enters tunnel `n`, counted for `party`:
    /// `n` or a copy of it, with true for a copy that has to be written.
    fn tunnel_for(&self, n: u32, party: Party) -> (u32, bool) {
        match &self.accounts {
            Some(a) if self.copies => choose_copy(
                &self.tunnel_copy,
                |c| self.tunnels[c].is_some(),
                &a.slots[EGRESS_IFS as usize..],
                n,
                party,
            )
            .map_or((n, false), |(c, new)| (c as u32, new)),
            _ => (n, false),
        }
    }

    /// Who the frames of a flow with this end are counted for, and the
    /// station when it is known: the one the flow is sent to, or the one
    /// that was sent flows at the address this one comes from.
    fn party(&mut self, side: Option<&Side>) -> (Party, Option<usize>) {
        let (Some(accounts), Some(side)) = (&mut self.accounts, side) else {
            return (Party::Nobody, None);
        };
        let station = match &side.mac {
            Some(mac) => accounts.station(mac),
            None => accounts.station_at(&side.address),
        };
        let party = match station {
            Some(s) => Party::Station(s),
            None if side.way == Way::Up => Party::Address(side.address),
            None => Party::Nobody,
        };
        (party, station)
    }

    /// Notes that flow `pos` is one of station `s`.
    fn attribute(&mut self, pos: usize, s: usize) {
        let Some(accounts) = &mut self.accounts else {
            return;
        };
        let f = &mut self.flows[pos];
        f.station = Some(s);
        accounts.stations[s].flows += 1;
        match f.spec.rewrite.egress_if {
            Some(i) => accounts.check(s, i as usize),
            None => accounts.stations[s].partial[way_of(&f.spec) as usize] = true,
        }
    }

    /// Flow `pos`, when it is sent to a station, tells the station of an
    /// address: the flows from that address are flows of that station.
    fn learn(&mut self, pos: usize) {
        let f = &self.flows[pos];
        let (Some(s), Some(Side { address, mac: Some(_), .. })) = (f.station, f.side) else {
            return;
        };
        if let Some(accounts) = &mut self.accounts {
            accounts.learn(&address, s);
        }
        for pos in 0..self.flows.len() {
            let f = &self.flows[pos];
            if f.station.is_none()
                && f.side.is_some_and(|s| s.way == Way::Up && s.address == address)
            {
                self.attribute(pos, s);
            }
        }
    }

    /// Bytes the engine counts in front of the IP packets of interface `i`.
    fn overhead(&self, i: usize) -> u32 {
        match i.checked_sub(EGRESS_IFS as usize) {
            None => self.interfaces[i].overhead(),
            Some(n) => self.tunnels[n].map_or(0, |t| t.overhead()),
        }
    }

    fn tunnel_in_use(&self, n: u32) -> bool {
        self.flows
            .iter()
            .any(|f| f.tunnel == Some(n) || f.spec.out == Out::Tunnel(n))
    }
}

/// Whether `port` is a logical port of the PON.
pub(crate) fn is_pon(port: u32) -> bool {
    (PORT_PON_LLID0..PORT_COUNT).contains(&port)
}

// What the formats name the PON by is what the driver names it by:
// `destination` and `written` never let an entry name the PON past the
// switch of the layer-2 engine.
const _: () = assert!(
    DEST_PON_MAC == PORT_PON
        && DEST_PON_LLID0 == PORT_PON_LLID0
        && DEST_PON_LAST == PORT_COUNT - 1
        && DEST_PON_FWD == PORT_PON_FWD
);

/// The destination the engine names to send a frame out of `port`.
fn dest(port: u32) -> Result<u32> {
    destination(port).ok_or(EOPNOTSUPP)
}

/// `r` as the engine is told it, exit by its destination.
fn rewrite(r: &Rewrite) -> Result<Rewrite> {
    written(r).ok_or(EOPNOTSUPP)
}

/// Profile of the first stage that the frames received on `port` take, and
/// the destination of its classifier results.
fn profile_of(port: u32) -> (u32, u32) {
    if port == PORT_PON || is_pon(port) {
        (PROFILE_WAN, PORT_L3_LAN)
    } else {
        (PROFILE_LAN, PORT_L3_WAN)
    }
}

/// Age of way `way` among the two words of a bucket.
fn age(words: &[u32; 2], way: u32) -> u32 {
    (words[(way / 8) as usize] >> (4 * (way % 8))) & 0xf
}

fn set_age(words: &mut [u32; 2], way: u32, age: u32) {
    let shift = 4 * (way % 8);
    let w = &mut words[(way / 8) as usize];
    *w = (*w & !(0xf << shift)) | age << shift;
}

impl Engine {
    /// Whether the layer-3 engine may be accessed: out of reset and
    /// powered. Any access to its registers stalls the bus otherwise.
    fn l3_alive(&self) -> Result {
        let soc = self.soc.as_ref().ok_or(ENODEV)?;
        if soc.read(SOC_BLOCK_RESET)? & SOC_BLOCK_RESET_L3FE != 0
            || soc.read(SOC_CONFIG)? & SOC_CONFIG_L3FE_PD != 0
        {
            return Err(ENODEV);
        }
        Ok(())
    }

    // ---- Memories of the exact match table ----
    //
    // `mem` is the memory, with `HL_SECOND_HALF` for the second half of a
    // wide entry.

    fn hl_write(&self, mem: u32, index: u32, words: &[u32]) -> Result {
        for (i, w) in words.iter().enumerate() {
            self.wr(L3FE_HL_DATA0 - 4 * i, *w)?;
        }
        self.wr(L3FE_HL_ACCESS, TBL_START | TBL_WRITE | mem | index)?;
        self.tbl_wait(L3FE_HL_ACCESS)
    }

    fn hl_read(&self, mem: u32, index: u32, words: &mut [u32]) -> Result {
        self.wr(L3FE_HL_ACCESS, TBL_START | mem | index)?;
        self.tbl_wait(L3FE_HL_ACCESS)?;
        for (i, w) in words.iter_mut().enumerate() {
            *w = self.rd(L3FE_HL_DATA0 - 4 * i)?;
        }
        Ok(())
    }

    // ---- Initialisation ----

    /// Programs the layer-3 engine from its reset state: every frame it is
    /// handed then goes to CPU port 0 unchanged. Without this, or when it
    /// fails, the engine is left alone and nothing may be sent through it.
    pub(crate) fn l3_init(&self) -> Result {
        let mut st = self.l3.lock();
        st.ready = false;
        self.l3_alive()?;
        self.l3_init_stg0()?;
        self.l3_init_classifier()?;
        self.l3_init_hash(st.groups, st.wide)?;
        self.l3_mtu_write(st.editor_mtu())?;
        st.ready = true;
        Ok(())
    }

    fn l3_init_stg0(&self) -> Result {
        self.rmw(L3FE_STG0_CTRL, stg0::CLEAR, stg0::set(PORT_PON))?;
        self.wr(
            L3FE_STG0_DEST_MAP,
            stg0::dest_map([(PORT_PON, PROFILE_WAN), (PORT_L3_LAN, PROFILE_LAN), (PORT_L3_WAN, 2)], 3),
        )?;
        for (p, profile) in PROFILES.iter().enumerate() {
            for (i, w) in profile.words().iter().enumerate() {
                self.wr(l3fe_stg0_profile(p) + 4 * i, *w)?;
            }
        }
        // The PON and its logical ports are the WAN side.
        for port in 0..PORT_COUNT {
            self.tbl_write(L3FE_STG0_PROFILE_IDX, port, &[profile_of(port).0])?;
        }
        self.wr(L3FE_REG_0D4, l3fe_reg_0d4(PORT_PON))?;
        self.wr(L3FE_REG_0F4, L3FE_REG_0F4_VALUE)?;
        self.wr(L3FE_REG_0F8, L3FE_REG_0F8_VALUE)
    }

    /// No rule: every frame takes the result of its profile, which sends it
    /// to the exact match table. Each profile has two such results, the
    /// second of which stays empty.
    fn l3_init_classifier(&self) -> Result {
        for (profile, ldpid) in [profile_of(PORT_PON), profile_of(0)] {
            let index = l3fe_cls_default(profile);
            self.tbl_write(
                L3FE_CLS_FIB,
                index,
                &classifier_default(ldpid, HASH_PROFILE as u32),
            )?;
            self.tbl_write(L3FE_CLS_FIB, index + 1, &[0; CLS_WORDS])?;
        }
        Ok(())
    }

    /// Empties the exact match table and programs its key masks, its
    /// default actions and the profile.
    fn l3_init_hash(&self, groups: u32, wide: bool) -> Result {
        self.wr(L3FE_HL_MEM_INIT, L3FE_HL_MEM_INIT_START)?;
        let mut polls = 0;
        while self.rd(L3FE_HL_MEM_INIT)? & L3FE_HL_MEM_INIT_START != 0 {
            polls += 1;
            if polls > TBL_POLLS {
                pr_err!("the exact match table does not clear its memories\n");
                return Err(ETIMEDOUT);
            }
        }
        self.wr(L3FE_HL_SIZE, if wide { 0 } else { L3FE_HL_SIZE_2048 })?;
        self.wr(L3FE_HL_AGE_PERIOD, L3FE_HL_AGE_PERIOD_FLOWS)?;

        // A default action is 384 bits whatever the size of the table, and
        // takes the same words in both halves. The first sends to CPU port
        // 0 the frames no entry matches.
        let defaults = [
            (GROUPS_GENERIC, action_to_cpu(PORT_CPU0)),
            (GROUPS_TYPE1, [0; ACTION_WORDS]),
            (GROUPS_GENERIC, action_keep()),
        ];
        for (i, (groups, words)) in defaults.iter().enumerate() {
            self.hl_write(HL_MEM_DEFAULT_ACTION, i as u32, &words[..6])?;
            self.hl_write(HL_MEM_DEFAULT_ACTION | HL_SECOND_HALF, i as u32, &words[..6])?;
            self.wr(l3fe_hl_default_groups(i), *groups)?;
        }
        for (i, mask) in MASKS.iter().enumerate() {
            let words = mask.words();
            self.hl_write(HL_MEM_KEY_MASK, i as u32, &words[..4])?;
            self.hl_write(HL_MEM_KEY_MASK | HL_SECOND_HALF, i as u32, &words[4..])?;
        }

        self.wr(l3fe_hl_profile_groups(HASH_PROFILE), groups)?;
        self.wr(l3fe_hl_profile_groups_type1(HASH_PROFILE), GROUPS_TYPE1)?;
        let [a, b, c, d, e, f, g, h] = MASK_ORDER;
        self.wr(l3fe_hl_profile_masks_lo(HASH_PROFILE), u32::from_le_bytes([a, b, c, d]))?;
        self.wr(l3fe_hl_profile_masks_hi(HASH_PROFILE), u32::from_le_bytes([e, f, g, h]))?;
        self.wr(
            l3fe_hl_profile_ctrl(HASH_PROFILE),
            l3fe_hl_profile_ctrl_value(KEY_MASKS as u32, [0, 0, 1, 1]),
        )?;
        self.wr(L3FE_HL_PROFILE14_GROUPS, GROUPS_GENERIC)?;
        self.wr(L3FE_HL_REG_E84, L3FE_HL_REG_E84_VALUE)?;
        self.wr(L3FE_HL_REG_E88, L3FE_HL_REG_E88_VALUE)?;

        // Packets taken out of a tunnel: the same actions, the masks of
        // flows.
        self.wr(l3fe_hl_profile_groups(HASH_PROFILE_TUNNEL), groups)?;
        self.wr(l3fe_hl_profile_groups_type1(HASH_PROFILE_TUNNEL), GROUPS_TYPE1)?;
        self.wr(l3fe_hl_profile_masks_lo(HASH_PROFILE_TUNNEL), u32::from_le_bytes(MASK_ORDER_TUNNEL))?;
        self.wr(l3fe_hl_profile_masks_hi(HASH_PROFILE_TUNNEL), 0)?;
        self.wr(
            l3fe_hl_profile_ctrl(HASH_PROFILE_TUNNEL),
            l3fe_hl_profile_ctrl_value(2, [0, 0, 1, 1]),
        )
    }

    // ---- Path ----

    fn l3_path_write(&self, st: &mut State, on: bool) -> Result {
        if on {
            if !st.ready {
                return Err(ENODEV);
            }
            self.l3_alive()?;
        }
        self.set_l3_path(on)?;
        st.path = on;
        Ok(())
    }

    /// Sends the frames of the front port through the layer-3 engine, or
    /// straight to the CPU port again, whatever flow tables hold the port.
    /// Flows stay in the table either way.
    pub(crate) fn l3_set_path(&self, on: bool) -> Result {
        let mut st = self.l3.lock();
        self.l3_path_write(&mut st, on)?;
        st.path_asked = on;
        Ok(())
    }

    /// A flow table takes one of the ports the engine routes: the frames
    /// of the front port go through the layer-3 engine from the first one
    /// on. A table that holds two ports counts twice.
    pub(crate) fn l3_table_bind(&self) -> Result {
        let mut st = self.l3.lock();
        if st.tables == 0 && !st.path {
            self.l3_path_write(&mut st, true)?;
        }
        st.tables += 1;
        Ok(())
    }

    /// A flow table lets go of a port: the flows it gave through that port
    /// go, those of the other tables stay. With the last table go the
    /// flows that were added under a name, and the frames of the front port
    /// go straight to the CPU port again unless they were sent through the
    /// engine by hand.
    pub(crate) fn l3_table_unbind(&self, owner: Owner) {
        let mut st = self.l3.lock();
        while let Some(pos) = st.flows.iter().rposition(|f| f.owner == Some(owner)) {
            if let Err(e) = self.l3_flow_remove(&mut st, pos) {
                pr_warn!("flows of a flow table left in the layer-3 engine ({:?})\n", e);
                break;
            }
        }
        st.tables = st.tables.saturating_sub(1);
        if st.tables != 0 {
            return;
        }
        if let Err(e) = self.l3_flush_locked(&mut st, false) {
            pr_warn!("flows of the flow table left in the layer-3 engine ({:?})\n", e);
        }
        if st.path && !st.path_asked {
            if let Err(e) = self.l3_path_write(&mut st, false) {
                pr_warn!("frames still go through the layer-3 engine ({:?})\n", e);
            }
        }
    }

    /// Egress interface of tunnel `n`: the VLAN of the outer frame, and the
    /// port when the actions do not name it.
    fn l3_write_tunnel_if(&self, st: &State, n: u32) -> Result {
        let words = match &st.tunnels[n as usize] {
            None => [0; EGRESS_IF_WORDS],
            Some(t) => Interface {
                tag: match t.vid {
                    Some(vid) => Tag::Vlan(vid.into()),
                    None => Tag::Kept,
                },
                ldpid: match st.action_has_destination() {
                    true => None,
                    false => Some(dest(t.port)?),
                },
            }
            .words(),
        };
        self.tbl_write(L3FE_EGRESS_IF, EGRESS_IFS + n, &words)
    }

    /// Chooses the fields an action holds and the size of the table. Only
    /// while the table is empty: the layout is not a property of an entry.
    pub(crate) fn l3_configure(&self, groups: u32, wide: bool) -> Result {
        /// Groups whose fields are known.
        const KNOWN: u32 = 0xced7e;
        let mut st = self.l3.lock();
        if !st.flows.is_empty() {
            return Err(EBUSY);
        }
        if groups & !KNOWN != 0
            || groups & GROUPS_REQUIRED != GROUPS_REQUIRED
            || action_bits(groups) > if wide { 384 } else { 192 }
        {
            return Err(EINVAL);
        }
        if st.ready {
            self.l3_alive()?;
            st.ready = false;
            self.l3_init_hash(groups, wide)?;
            st.ready = true;
        }
        st.groups = groups;
        st.wide = wide;
        st.ways = [0; BUCKETS];
        if st.ready {
            for n in 0..TUNNELS {
                if st.tunnels[n as usize].is_some() {
                    self.l3_write_tunnel_if(&st, n)?;
                }
            }
        }
        Ok(())
    }

    // ---- MTU ----

    fn l3_mtu_write(&self, mtu: u32) -> Result {
        for reg in L3FE_PE_MTU {
            self.rmw(reg, L3FE_PE_MTU_FIELDS, l3fe_pe_mtu(mtu))?;
        }
        Ok(())
    }

    /// Port `port` takes MTU `mtu`: the packet editor follows the largest
    /// MTU of the ports, so that what a port may send is never dropped for
    /// its length on the way. An engine that is not ready learns it at its
    /// initialisation. Nothing is recorded when the editor cannot be
    /// written.
    pub(crate) fn l3_set_port_mtu(&self, port: u32, mtu: u32) -> Result {
        let i = port as usize;
        let mtu16 = u16::try_from(mtu).map_err(|_| EINVAL)?;
        if i >= PORT_COUNT as usize || mtu > L3FE_PE_MTU_MAX {
            return Err(EINVAL);
        }
        let mut st = self.l3.lock();
        let old = st.port_mtus[i];
        st.port_mtus[i] = mtu16;
        if st.ready && st.mtu_pinned.is_none() && self.l3_alive().is_ok() {
            if let Err(e) = self.l3_mtu_write(st.editor_mtu()) {
                st.port_mtus[i] = old;
                return Err(e);
            }
        }
        Ok(())
    }

    /// Sets by hand what the packet editor checks routed packets against,
    /// or with `None` lets it follow the ports again.
    pub(crate) fn l3_set_editor_mtu(&self, mtu: Option<u32>) -> Result {
        if mtu.is_some_and(|m| m == 0 || m > L3FE_PE_MTU_MAX) {
            return Err(EINVAL);
        }
        let mut st = self.l3.lock();
        if !st.ready {
            return Err(ENODEV);
        }
        self.l3_alive()?;
        let old = st.mtu_pinned;
        st.mtu_pinned = mtu;
        if let Err(e) = self.l3_mtu_write(st.editor_mtu()) {
            st.mtu_pinned = old;
            return Err(e);
        }
        Ok(())
    }

    /// Sets the period of the ageing of entries, in seconds.
    pub(crate) fn l3_set_age_period(&self, seconds: u32) -> Result {
        let st = self.l3.lock();
        if !st.ready {
            return Err(ENODEV);
        }
        if seconds == 0 || seconds > L3FE_HL_AGE_PERIOD_MAX / L3FE_HL_AGE_PERIOD_SECOND {
            return Err(EINVAL);
        }
        self.l3_alive()?;
        self.wr(L3FE_HL_AGE_PERIOD, seconds * L3FE_HL_AGE_PERIOD_SECOND)
    }

    // ---- Tunnels ----

    /// Describes IPv4-in-IPv6 tunnel `n`, or removes it.
    pub(crate) fn l3_set_tunnel(&self, n: u32, tunnel: Option<Tunnel>) -> Result {
        let mut st = self.l3.lock();
        if n >= TUNNELS {
            return Err(EINVAL);
        }
        self.l3_tunnel_uncopy(&mut st, n)?;
        self.l3_tunnel_write(&mut st, n, tunnel)?;
        st.tunnel_brought[n as usize] = false;
        Ok(())
    }

    /// Writes tunnel `n` with its egress interface and its classifier
    /// rule, or removes them.
    fn l3_tunnel_write(&self, st: &mut State, n: u32, tunnel: Option<Tunnel>) -> Result {
        if !st.ready {
            return Err(ENODEV);
        }
        if st.tunnel_in_use(n) || (tunnel.is_some() && st.flows.iter().any(|f| f.spec.to_cpu_flow())) {
            return Err(EBUSY);
        }
        if tunnel.is_some_and(|t| !self.l3_routes(t.port)) {
            return Err(EOPNOTSUPP);
        }
        self.l3_alive()?;
        self.l3_count_end(st, (EGRESS_IFS + n) as usize);
        st.tunnel_whole[n as usize] = false;
        // The rule that takes the frames of the tunnel out of it is among
        // those of the profile that the frames of the port of the tunnel
        // get: two entries each, which the sixteen tunnels fill. A rule
        // goes away key first, and comes results first; of its key, the
        // entry that makes it valid goes first and comes last.
        let rule_of = |t: &Tunnel| profile_of(t.port).0 * L3FE_CLS_RULES_PER_PROFILE + 2 * n;
        if let Some(old) = &st.tunnels[n as usize] {
            let rule = rule_of(old);
            let fib = l3fe_cls_rule_fib(rule);
            self.tbl_write(L3FE_CLS_KEY, rule, &[0; CLS_KEY_WORDS])?;
            self.tbl_write(L3FE_CLS_KEY, rule + 1, &[0; CLS_KEY_WORDS])?;
            self.tbl_write(L3FE_CLS_FIB, fib, &[0; CLS_WORDS])?;
            self.tbl_write(L3FE_CLS_FIB, fib + 1, &[0; CLS_WORDS])?;
        }
        let words = match &tunnel {
            Some(t) => crate::l3fe_core::tunnel(&t.local, &t.remote, t.hop_limit),
            None => [0; TUNNEL_WORDS],
        };
        self.tbl_write(L3FE_TUNNEL, n, &words)?;
        st.tunnels[n as usize] = tunnel;
        self.l3_write_tunnel_if(st, n)?;
        if let Some(t) = &st.tunnels[n as usize] {
            let rule = rule_of(t);
            let fib = l3fe_cls_rule_fib(rule);
            self.tbl_write(
                L3FE_CLS_FIB,
                fib,
                &classifier_removal(profile_of(t.port).1, HASH_PROFILE_TUNNEL as u32, EGRESS_IFS + n),
            )?;
            self.tbl_write(L3FE_CLS_FIB, fib + 1, &[0; CLS_WORDS])?;
            let key = classifier_key_tunnel(&t.local, &t.remote, IPPROTO_IPIP);
            self.tbl_write(L3FE_CLS_KEY, rule + 1, &key[1])?;
            self.tbl_write(L3FE_CLS_KEY, rule, &key[0])?;
            st.tunnel_whole[n as usize] = true;
        }
        Ok(())
    }

    /// Makes tunnel `c` a copy of tunnel `of`, or with `None` removes the
    /// copy. The classifier has no rule for it.
    fn l3_tunnel_copy(&self, st: &mut State, c: u32, of: Option<u32>) -> Result {
        self.l3_alive()?;
        self.l3_count_end(st, (EGRESS_IFS + c) as usize);
        let tunnel = of.and_then(|n| st.tunnels[n as usize]);
        let words = match &tunnel {
            Some(t) => crate::l3fe_core::tunnel(&t.local, &t.remote, t.hop_limit),
            None => [0; TUNNEL_WORDS],
        };
        // Set down first: whatever fails below, it is known as a copy, and
        // is removed as one.
        if of.is_some() {
            st.tunnel_copy[c as usize] = of;
            st.tunnels[c as usize] = tunnel;
        }
        self.tbl_write(L3FE_TUNNEL, c, &words)?;
        st.tunnels[c as usize] = tunnel;
        self.l3_write_tunnel_if(st, c)?;
        st.tunnel_copy[c as usize] = of;
        Ok(())
    }

    /// Frees tunnel `c` when it is a copy: its flows enter the tunnel it
    /// copies, and count for nobody.
    fn l3_tunnel_uncopy(&self, st: &mut State, c: u32) -> Result {
        let Some(of) = st.tunnel_copy[c as usize] else {
            return Ok(());
        };
        self.l3_alive()?;
        let to = (EGRESS_IFS + of) as usize;
        let now = self.l3_counters(to).ok();
        let overhead = st.overhead(to);
        self.l3_count_shared(st, to);
        if let Some(accounts) = &mut st.accounts {
            if !accounts.slots[to].used {
                accounts.start(to, Party::Nobody, Way::Up, overhead, now);
            }
        }
        for pos in 0..st.flows.len() {
            if st.flows[pos].spec.out != Out::Tunnel(c) {
                continue;
            }
            self.l3_flow_move(st, pos, EGRESS_IFS + of)?;
            st.flows[pos].spec.out = Out::Tunnel(of);
            if let (Some(accounts), Some(s)) = (&mut st.accounts, st.flows[pos].station) {
                accounts.check(s, to);
            }
        }
        self.l3_tunnel_copy(st, c, None)
    }

    // ---- Accounting ----

    /// What the engine counted on egress interface `i`: bytes of the
    /// frames, frames to one station, frames to several. Reading clears
    /// nothing.
    fn l3_counters(&self, i: usize) -> Result<Raw> {
        let mut w = [0u32; L3FE_PE_TX_IFID_CNT_WORDS];
        self.tbl_read(L3FE_PE_TX_IFID_CNT, i as u32, &mut w)?;
        Ok(Raw {
            bytes: u64::from(w[1]) << 32 | u64::from(w[0]),
            frames: [w[2], w[3]],
        })
    }

    /// Brings the totals up to date with what went through interface `i`,
    /// and tells whether they are. Counters that cannot be read are read
    /// the next time.
    fn l3_count(&self, st: &mut State, i: usize) -> bool {
        if let Some(accounts) = &mut st.accounts {
            if accounts.slots[i].used {
                if let Ok(now) = self.l3_counters(i) {
                    let delta = accounts.advance(i, now);
                    let sole = accounts.slots[i].sole;
                    if let Some(f) = st.flows.iter_mut().find(|f| sole == Some(f.cookie)) {
                        f.carried.add(delta);
                    }
                    return true;
                }
            }
        }
        false
    }

    fn l3_count_all(&self, st: &mut State) {
        if st.accounts.is_some() && st.ready && self.l3_alive().is_ok() {
            for i in 0..SLOTS {
                self.l3_count(st, i);
            }
            st.counted = Some(Instant::now());
        }
    }

    /// Interface `i` lost its last flow, or the tunnel it goes with.
    fn l3_count_end(&self, st: &mut State, i: usize) {
        self.l3_count(st, i);
        if let Some(accounts) = &mut st.accounts {
            accounts.release(i);
        }
    }

    /// Interface `i` counts for nobody from now on.
    fn l3_count_shared(&self, st: &mut State, i: usize) {
        self.l3_count(st, i);
        if let Some(accounts) = &mut st.accounts {
            accounts.share(i);
            for f in st.flows.iter().filter(|f| f.spec.rewrite.egress_if == Some(i as u32)) {
                if let Some(s) = f.station {
                    accounts.check(s, i);
                }
            }
        }
    }

    /// Lets the accounting copy tunnels, or not: the copies there are stay
    /// until their flows go.
    pub(crate) fn l3_set_tunnel_accounting(&self, on: bool) {
        self.l3.lock().copies = on;
    }

    /// Notes whether a single flow uses interface `i`, once one is gone.
    fn l3_count_sole(&self, st: &mut State, i: usize) {
        let mut users = st.flows.iter().filter(|f| f.spec.rewrite.egress_if == Some(i as u32));
        let (Some(f), None) = (users.next(), users.next()) else {
            return;
        };
        let cookie = f.cookie;
        // What went through until now is not that flow's alone.
        if !self.l3_count(st, i) {
            return;
        }
        if let Some(accounts) = &mut st.accounts {
            accounts.slots[i].sole = (cookie != 0).then_some(cookie);
        }
    }

    /// Turns the accounting by station on, from zero, or off. Flows that
    /// are in the engine stay as they are: they count for nobody, and their
    /// stations have incomplete totals.
    pub(crate) fn l3_set_accounting(&self, on: bool) -> Result {
        let mut st = self.l3.lock();
        let st = &mut *st;
        if on == st.accounts.is_some() {
            return Ok(());
        }
        st.counted = None;
        for f in st.flows.iter_mut() {
            f.station = None;
        }
        if !on {
            st.accounts = None;
            return Ok(());
        }
        let mut accounts = Book::new(
            KVVec::from_elem(Station::NONE, STATIONS, GFP_KERNEL)?,
            KVec::from_elem(Slot::FREE, SLOTS, GFP_KERNEL)?,
        );
        let readable = st.ready && self.l3_alive().is_ok();
        for f in st.flows.iter() {
            let Some(i) = f.spec.rewrite.egress_if.map(|i| i as usize) else {
                continue;
            };
            if !accounts.slots[i].used {
                let now = if readable { self.l3_counters(i).ok() } else { None };
                accounts.start(i, Party::Nobody, way_of(&f.spec), st.overhead(i), now);
            }
        }
        st.accounts = Some(accounts);
        for pos in 0..st.flows.len() {
            if st.flows[pos].station.is_some() {
                continue;
            }
            let side = st.flows[pos].side;
            if let Some(s) = st.party(side.as_ref()).1 {
                st.attribute(pos, s);
                st.learn(pos);
            }
        }
        Ok(())
    }

    /// Hands the accounting to `f`, up to date; None when it is off.
    pub(crate) fn l3_accounts<R>(&self, f: impl FnOnce(Option<&Accounts>) -> R) -> R {
        let mut st = self.l3.lock();
        self.l3_count_all(&mut st);
        f(st.accounts.as_ref())
    }

    /// Makes flow `pos` use egress interface `to`, which gives its frames
    /// what the one it has gives them. Its entry is not valid while it is
    /// rewritten: the frames that come then go through the CPU.
    fn l3_flow_move(&self, st: &mut State, pos: usize, to: u32) -> Result {
        let (hash, way, mut spec) = {
            let f = &st.flows[pos];
            (f.hash, f.way, f.spec)
        };
        spec.rewrite.egress_if = Some(to);
        let action =
            route_action(st.groups, spec.mask, &rewrite(&spec.rewrite.fit(st.groups))?)
                .map_err(|_| EOPNOTSUPP)?;
        let mut ages = [0u32; 2];
        self.hl_read(HL_MEM_AGE, hash.bucket, &mut ages)?;
        let now = age(&ages, way);
        // An entry the engine let die is written when it is revived.
        if now != 0 {
            set_age(&mut ages, way, 0);
            self.hl_write(HL_MEM_AGE, hash.bucket, &ages)?;
            self.l3_entry_write(st.wide, &hash, way, &action, now)?;
        }
        st.flows[pos].spec = spec;
        Ok(())
    }

    /// Moves the flows of interface `from` to interface `into`, which does
    /// the same, and frees the first.
    fn l3_interface_merge(&self, st: &mut State, from: usize, into: usize) -> Result {
        self.l3_count_shared(st, into);
        for pos in 0..st.flows.len() {
            if st.flows[pos].interface != Some(from) {
                continue;
            }
            self.l3_flow_move(st, pos, into as u32)?;
            st.flows[pos].interface = Some(into);
            st.if_refs[from] -= 1;
            st.if_refs[into] += 1;
            if let (Some(accounts), Some(s)) = (&mut st.accounts, st.flows[pos].station) {
                accounts.check(s, into);
            }
        }
        self.l3_count_end(st, from);
        Ok(())
    }

    // ---- Flows ----

    /// Adds a flow under the name `cookie`.
    ///
    /// `EOPNOTSUPP` says that the hardware, or what is established of it,
    /// cannot carry the flow; `EEXIST` that the table holds a flow it could
    /// not tell from this one; `ENOSPC` that its bucket is full.
    pub(crate) fn l3_flow_add(&self, cookie: u64, spec: &FlowSpec) -> Result {
        let mut st = self.l3.lock();
        self.l3_flow_insert(&mut st, None, cookie, (*spec, None), spec, None)
    }

    /// Adds the flow of the flow table of `owner` under the name `cookie`,
    /// or takes it again when the table gives a flow it already gave: one
    /// the engine let die is then made valid again, and one that changed is
    /// replaced.
    ///
    /// With `via` the flow goes through that tunnel, which is one the
    /// engine already has or takes a free one, and `spec.out` is not read
    /// for a flow that enters it.
    pub(crate) fn l3_flow_set(
        &self,
        owner: Owner,
        cookie: u64,
        spec: &FlowSpec,
        via: Option<&Via>,
    ) -> Result {
        let mut st = self.l3.lock();
        let asked = (*spec, via.copied());
        if let Some(pos) = st.flows.iter().position(|f| f.cookie == cookie) {
            if st.flows[pos].asked == asked {
                st.flows[pos].owner = Some(owner);
                return self.l3_flow_revive(&mut st, pos);
            }
            self.l3_flow_remove(&mut st, pos)?;
        }
        let owner = Some(owner);
        let Some(via) = via else {
            return self.l3_flow_insert(&mut st, owner, cookie, asked, spec, None);
        };

        let found = (0..TUNNELS).find(|&n| {
            st.tunnel_copy[n as usize].is_none()
                && st.tunnels[n as usize].is_some_and(|t| t.same_ends(&via.tunnel))
        });
        let n = match found {
            Some(n) if st.tunnel_whole[n as usize] => n,
            // Left by a write that failed: no flow uses it.
            Some(n) => {
                self.l3_tunnel_write(&mut st, n, Some(via.tunnel))?;
                st.tunnel_brought[n as usize] = true;
                n
            }
            None => {
                let free = |n: &u32| st.tunnels[*n as usize].is_none();
                let copy = |n: &u32| st.tunnel_copy[*n as usize].is_some();
                let n = (0..TUNNELS)
                    .find(free)
                    .or_else(|| (0..TUNNELS).find(copy))
                    .ok_or(ENOSPC)?;
                self.l3_tunnel_uncopy(&mut st, n)?;
                self.l3_tunnel_write(&mut st, n, Some(via.tunnel))?;
                st.tunnel_brought[n as usize] = true;
                n
            }
        };
        let mut spec = *spec;
        if via.enter {
            spec.out = Out::Tunnel(n);
        }
        let r = self.l3_flow_insert(&mut st, owner, cookie, asked, &spec, Some(n));
        if r.is_err() {
            self.l3_tunnel_release(&mut st, n);
        }
        r
    }

    /// Gives back tunnel `n` when it came with a flow and no flow needs it,
    /// and before it the copies of it that no flow enters.
    fn l3_tunnel_release(&self, st: &mut State, n: u32) {
        for c in 0..TUNNELS {
            if st.tunnel_copy[c as usize] == Some(n) && !st.tunnel_in_use(c) {
                if let Err(e) = self.l3_tunnel_copy(st, c, None) {
                    pr_warn!("copy {} of a tunnel left in the layer-3 engine ({:?})\n", c, e);
                }
            }
        }
        if st.tunnel_brought[n as usize] && !st.tunnel_in_use(n) {
            if let Err(e) = self.l3_tunnel_write(st, n, None) {
                pr_warn!("tunnel {} left in the layer-3 engine ({:?})\n", n, e);
            }
            st.tunnel_brought[n as usize] = st.tunnels[n as usize].is_some();
        }
    }

    /// Writes an entry: the signature, the action, then the age, which
    /// makes the entry valid.
    fn l3_entry_write(
        &self,
        wide: bool,
        hash: &Hash,
        way: u32,
        action: &[u32; ACTION_WORDS],
        start: u32,
    ) -> Result {
        let index = hash.bucket * WAYS + way;
        self.hl_write(HL_MEM_HASH, index, &[hash.signature])?;
        self.hl_write(HL_MEM_ACTION, index, &action[..6])?;
        if wide {
            self.hl_write(HL_MEM_ACTION | HL_SECOND_HALF, index, &action[6..])?;
        }
        let mut ages = [0u32; 2];
        self.hl_read(HL_MEM_AGE, hash.bucket, &mut ages)?;
        set_age(&mut ages, way, start);
        self.hl_write(HL_MEM_AGE, hash.bucket, &ages)
    }

    /// Makes the entry of flow `pos` valid again if the engine let it die,
    /// by writing it as it was.
    fn l3_flow_revive(&self, st: &mut State, pos: usize) -> Result {
        let (hash, way, spec) = {
            let f = &st.flows[pos];
            (f.hash, f.way, f.spec)
        };
        self.l3_alive()?;
        let mut ages = [0u32; 2];
        self.hl_read(HL_MEM_AGE, hash.bucket, &mut ages)?;
        if age(&ages, way) != 0 {
            return Ok(());
        }
        let action =
            route_action(st.groups, spec.mask, &rewrite(&spec.rewrite.fit(st.groups))?)
                .map_err(|_| EOPNOTSUPP)?;
        self.l3_entry_write(st.wide, &hash, way, &action, spec.age)?;
        st.flows[pos].seen_age = spec.age;
        Ok(())
    }

    /// Writes the entry of a flow and records it. `tunnel` is the tunnel
    /// the flow needs.
    fn l3_flow_insert(
        &self,
        st: &mut State,
        owner: Option<Owner>,
        cookie: u64,
        asked: (FlowSpec, Option<Via>),
        spec: &FlowSpec,
        tunnel: Option<u32>,
    ) -> Result {
        if !st.ready {
            return Err(ENODEV);
        }
        if spec.mask != MASK_ROUTE && !is_flow(spec.mask) {
            return Err(EOPNOTSUPP);
        }
        if spec.age == 0 || spec.age > HL_AGE_STATIC {
            return Err(EINVAL);
        }
        // Frames to a front port are stored in the forwarding pool; no
        // port is routed to but those the engine serves.
        if let Exit::Port(port) = spec.rewrite.exit {
            if self.fwd_buffers() == 0 || !self.l3_routes(port) {
                return Err(EOPNOTSUPP);
            }
        }
        // A packet taken out of a tunnel is looked up among the flows, and
        // must not reach a CPU port.
        if spec.to_cpu_flow() && st.tunnels.iter().any(|t| t.is_some()) {
            return Err(EOPNOTSUPP);
        }

        let hash = hash(spec.mask, &spec.tuple, st.wide);
        if st.flows.iter().any(|f| f.hash == hash) {
            return Err(EEXIST);
        }

        // The egress interface: the one of the tunnel, else one that gives
        // the frame its tag, and its port when the action cannot.
        let by_interface = match spec.rewrite.exit {
            Exit::Port(port) if !st.action_has_destination() => Some(dest(port)?),
            _ => None,
        };
        let side = owner.and_then(|_| Side::of(spec));
        let (party, station) = st.party(side.as_ref());
        let mut rewrite = spec.rewrite;
        let mut out = spec.out;
        let mut copy = None;
        let mut interface = None;
        rewrite.egress_if = match spec.out {
            Out::Tunnel(n) => {
                if n >= TUNNELS || !st.tunnel_whole[n as usize] {
                    return Err(ENOENT);
                }
                let (c, new) = st.tunnel_for(n, party);
                if new {
                    copy = Some((c, n));
                }
                out = Out::Tunnel(c);
                Some(EGRESS_IFS + c)
            }
            Out::Vlan(vid) if vid == 0 || vid > 4094 => return Err(EINVAL),
            out => {
                let what = Interface {
                    tag: match out {
                        Out::Vlan(vid) => Tag::Vlan(vid.into()),
                        Out::Untagged => Tag::Untagged,
                        _ => Tag::Kept,
                    },
                    ldpid: by_interface,
                };
                if what.tag == Tag::Kept && what.ldpid.is_none() {
                    None
                } else {
                    let (i, choice) = st.interface(&what, party)?;
                    interface = Some((i, what, choice));
                    Some(i as u32)
                }
            }
        };
        let action = route_action(st.groups, spec.mask, &self::rewrite(&rewrite.fit(st.groups))?).map_err(|missing| {
            pr_debug!("flow needs action groups {:#x} beside {:#x}\n", missing, st.groups);
            EOPNOTSUPP
        })?;
        st.flows.reserve(1, GFP_KERNEL)?;

        self.l3_alive()?;
        let bucket = hash.bucket;
        let mut ages = [0u32; 2];
        self.hl_read(HL_MEM_AGE, bucket, &mut ages)?;
        let way = (0..WAYS)
            .find(|&w| st.ways[bucket as usize] >> w & 1 == 0 && age(&ages, w) == 0)
            .ok_or(ENOSPC)?;

        // Who the interface counts for when this flow is its first.
        let mut counts_for = Party::Nobody;
        if let Some((i, what, choice)) = &interface {
            match *choice {
                Choice::Take(_, party) => counts_for = party,
                Choice::Merge(from, into) => self.l3_interface_merge(st, from, into)?,
                Choice::Share(i) => self.l3_count_shared(st, i),
                Choice::Join(_) | Choice::Full => {}
            }
            if matches!(choice, Choice::Take(..) | Choice::Merge(..)) {
                self.tbl_write(L3FE_EGRESS_IF, *i as u32, &what.words())?;
            }
        }
        if let Some((c, of)) = copy {
            self.l3_tunnel_copy(st, c, Some(of))?;
            counts_for = party;
        }
        // Its counters go on from where the flows before left them.
        let first = match (&st.accounts, rewrite.egress_if) {
            (Some(a), Some(i)) if !a.slots[i as usize].used => {
                Some((i as usize, self.l3_counters(i as usize).ok()))
            }
            // The flow that was alone there no longer is.
            (Some(a), Some(i)) if a.slots[i as usize].sole.is_some() => {
                self.l3_count(st, i as usize);
                if let Some(accounts) = &mut st.accounts {
                    accounts.slots[i as usize].sole = None;
                }
                None
            }
            _ => None,
        };
        self.l3_entry_write(st.wide, &hash, way, &action, spec.age)?;

        st.ways[bucket as usize] |= 1 << way;
        let interface = interface.map(|(i, what, _)| {
            st.interfaces[i] = what;
            st.if_refs[i] += 1;
            i
        });
        if let Some((i, now)) = first {
            let overhead = st.overhead(i);
            if let Some(accounts) = &mut st.accounts {
                accounts.start(i, counts_for, way_of(spec), overhead, now);
                accounts.slots[i].sole = (cookie != 0).then_some(cookie);
            }
        }
        let flow = Flow {
            cookie,
            owner,
            asked,
            spec: FlowSpec { rewrite, out, ..*spec },
            hash,
            way,
            interface,
            tunnel,
            seen_age: spec.age,
            side,
            station: None,
            carried: Counts::ZERO,
        };
        // Room was reserved above.
        st.flows.push_within_capacity(flow).map_err(|_| ENOMEM)?;
        if let Some(s) = station {
            let pos = st.flows.len() - 1;
            st.attribute(pos, s);
            st.learn(pos);
        }
        Ok(())
    }

    /// Removes flow `pos` of the list: its age goes to zero. A tunnel that
    /// came with a flow goes with the last flow that needs it.
    fn l3_flow_remove(&self, st: &mut State, pos: usize) -> Result {
        let (bucket, way, interface, tunnel) = {
            let f = &st.flows[pos];
            (f.hash.bucket, f.way, f.interface, f.tunnel)
        };
        self.l3_alive()?;
        let mut ages = [0u32; 2];
        self.hl_read(HL_MEM_AGE, bucket, &mut ages)?;
        set_age(&mut ages, way, 0);
        self.hl_write(HL_MEM_AGE, bucket, &ages)?;
        st.ways[bucket as usize] &= !(1 << way);
        if let Some(i) = interface {
            st.if_refs[i] -= 1;
            if st.if_refs[i] == 0 {
                self.l3_count_end(st, i);
                // No entry names it, and it is written before one does: the
                // flow is gone whether it is cleared or not.
                if let Err(e) = self.tbl_write(L3FE_EGRESS_IF, i as u32, &[0; EGRESS_IF_WORDS]) {
                    pr_warn!("egress interface {} not cleared ({:?})\n", i, e);
                }
            }
        }
        let flow = st.flows.remove(pos).map_err(|_| EINVAL)?;
        if let (Some(accounts), Some(s)) = (&mut st.accounts, flow.station) {
            let station = &mut accounts.stations[s];
            station.flows = station.flows.saturating_sub(1);
        }
        if let (Some(_), Some(i)) = (&st.accounts, flow.spec.rewrite.egress_if) {
            self.l3_count_sole(st, i as usize);
        }
        if let Some(n) = tunnel {
            self.l3_tunnel_release(st, n);
        }
        Ok(())
    }

    /// Tells whether the engine saw frames of the flow added under
    /// `cookie` since the last call: `Some` with how long ago at most, in
    /// milliseconds. What it carried is told when the engine counted it
    /// apart, which it does not for a flow that shares its egress interface.
    ///
    /// The age of the entry is at its start within one period of a frame
    /// that matched it, and above the age last read when a frame matched
    /// it since then, whatever the period.
    pub(crate) fn l3_flow_stats(&self, cookie: u64) -> Result<flow::Stats> {
        if cookie == 0 {
            return Err(ENOENT);
        }
        let mut st = self.l3.lock();
        let pos = st.flows.iter().position(|f| f.cookie == cookie).ok_or(ENOENT)?;
        let (bucket, way, start, seen) = {
            let f = &st.flows[pos];
            (f.hash.bucket, f.way, f.spec.age, f.seen_age)
        };
        if start == HL_AGE_STATIC {
            return Ok(flow::Stats::default());
        }
        self.l3_alive()?;
        let mut ages = [0u32; 2];
        self.hl_read(HL_MEM_AGE, bucket, &mut ages)?;
        let now = age(&ages, way);
        st.flows[pos].seen_age = now;
        if st.accounts.is_some() && st.counted.is_none_or(|t| t.elapsed() > COUNT_PERIOD) {
            self.l3_count_all(&mut st);
        }
        if let Some(i) = st.flows[pos].spec.rewrite.egress_if.map(|i| i as usize) {
            if st.accounts.as_ref().is_some_and(|a| a.slots[i].sole == Some(cookie)) {
                self.l3_count(&mut st, i);
            }
        }
        let Counts { bytes, packets } = st.flows[pos].carried.take_report();
        Ok(flow::Stats {
            packets,
            bytes,
            idle_ms: (now != 0 && (now >= start || now > seen)).then_some(0),
        })
    }

    /// Removes the flow added under `cookie`, which is not 0.
    pub(crate) fn l3_flow_del(&self, cookie: u64) -> Result {
        if cookie == 0 {
            return Err(ENOENT);
        }
        let mut st = self.l3.lock();
        let pos = st.flows.iter().position(|f| f.cookie == cookie).ok_or(ENOENT)?;
        self.l3_flow_remove(&mut st, pos)
    }

    /// Removes the flow of this key.
    pub(crate) fn l3_flow_del_key(&self, mask: u32, tuple: &Tuple) -> Result {
        let mut st = self.l3.lock();
        let hash = hash(mask, tuple, st.wide);
        let pos = st.flows.iter().position(|f| f.hash == hash).ok_or(ENOENT)?;
        self.l3_flow_remove(&mut st, pos)
    }

    /// Whether the frames of the front port go through the engine.
    pub(crate) fn l3_path(&self) -> bool {
        self.l3.lock().path
    }

    /// Removes every flow, or with `all` unset those that were added under
    /// a name: the flows of a flow table, not those added by hand.
    pub(crate) fn l3_flush(&self, all: bool) -> Result {
        let mut st = self.l3.lock();
        self.l3_flush_locked(&mut st, all)
    }

    fn l3_flush_locked(&self, st: &mut State, all: bool) -> Result {
        while let Some(pos) = st.flows.iter().rposition(|f| all || f.cookie != 0) {
            self.l3_flow_remove(st, pos)?;
        }
        Ok(())
    }

    // ---- Reports ----

    /// Writes the state of the engine and its flows.
    pub(crate) fn l3_show(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let st = self.l3.lock();
        writeln!(
            f,
            "engine {}, path {}, flow tables {}",
            if st.ready { "ready" } else { "unavailable" },
            if st.path { "l3" } else { "cpu" },
            st.tables
        )?;
        writeln!(
            f,
            "layout groups {:#x} ({} of {} bits), {} entries",
            st.groups,
            action_bits(st.groups),
            st.action_room(),
            if st.wide { 1024 } else { 2048 }
        )?;
        writeln!(f, "forwarding pool {} buffers", self.fwd_buffers())?;
        write!(
            f,
            "editor mtu {} ({})",
            st.editor_mtu(),
            if st.mtu_pinned.is_some() { "set by hand" } else { "largest of the ports" }
        )?;
        if st.ready && self.l3_alive().is_ok() {
            write!(f, ", registers")?;
            for reg in L3FE_PE_MTU {
                write!(f, " {:#010x}", self.rd(reg).unwrap_or(0))?;
            }
        }
        writeln!(f)?;
        if self.l3_routes(PORT_PON_LLID0) {
            let (open, queue) = self.pon_forward();
            write!(f, "pon ")?;
            match open {
                Some(index) => write!(f, "open to LLID index {}, upstream queue {}", index, queue)?,
                None => write!(f, "closed (user traffic not open), upstream queue {}", queue)?,
            }
            // The first entry of the switch as read back; all of them are
            // in the pon_tables file.
            match self.pon_tables() {
                Ok(t) => writeln!(f, ", entry {:#x}", t.dpb[0])?,
                Err(_) => writeln!(f)?,
            }
        }
        for (n, t) in st.tunnels.iter().enumerate() {
            if let Some(t) = t {
                write!(
                    f,
                    "tunnel {} local {} remote {} hoplimit {}",
                    n,
                    Addr(&t.local, true),
                    Addr(&t.remote, true),
                    t.hop_limit
                )?;
                if let Some(vid) = t.vid {
                    write!(f, " vlan {}", vid)?;
                }
                if is_pon(t.port) {
                    write!(f, " port pon")?;
                }
                write!(f, " interface {}", EGRESS_IFS + n as u32)?;
                if let Some(of) = st.tunnel_copy[n] {
                    write!(f, " copy-of {}", of)?;
                }
                if st.tunnel_brought[n] {
                    write!(f, " flows {}", st.flows.iter().filter(|f| f.tunnel == Some(n as u32)).count())?;
                }
                writeln!(f)?;
            }
        }
        for i in IF_FIRST..EGRESS_IFS as usize {
            if st.if_refs[i] != 0 {
                write!(f, "interface {}", i)?;
                match st.interfaces[i].tag {
                    Tag::Kept => {}
                    Tag::Untagged => write!(f, " vlan none")?,
                    Tag::Vlan(vid) => write!(f, " vlan {}", vid)?,
                }
                match st.interfaces[i].ldpid {
                    Some(PORT_PON_FWD) => write!(f, " port pon")?,
                    Some(port) => write!(f, " port {}", port)?,
                    None => {}
                }
                writeln!(f, " flows {}", st.if_refs[i])?;
            }
        }
        let readable = st.ready && self.l3_alive().is_ok();
        for flow in st.flows.iter() {
            let t = &flow.spec.tuple;
            let r = &flow.spec.rewrite;
            write!(f, "flow {} dst {}", flow.hash.bucket * WAYS + flow.way, Addr(&t.dst, t.v6))?;
            if is_flow(flow.spec.mask) {
                write!(
                    f,
                    " src {} proto {} sport {} dport {}",
                    Addr(&t.src, t.v6),
                    t.proto,
                    t.sport,
                    t.dport
                )?;
            }
            if let Some(m) = &r.mac_da {
                write!(
                    f,
                    " nh {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                    m[0], m[1], m[2], m[3], m[4], m[5]
                )?;
            }
            if let Some(m) = &r.mac_sa {
                write!(
                    f,
                    " sa {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                    m[0], m[1], m[2], m[3], m[4], m[5]
                )?;
            }
            match flow.spec.out {
                Out::Unchanged => {}
                Out::Vlan(vid) => write!(f, " vlan {}", vid)?,
                Out::Untagged => write!(f, " vlan none")?,
                Out::Tunnel(n) => write!(f, " tunnel {}", n)?,
            }
            if let (Some(n), false) = (flow.tunnel, matches!(flow.spec.out, Out::Tunnel(_))) {
                write!(f, " from-tunnel {}", n)?;
            }
            if let Some(ip) = &r.snat_ip {
                write!(f, " snat {}", Addr(&v4(*ip), false))?;
            }
            if let Some(hi) = &r.sa_hi {
                write!(f, " sa-hi {:02x?}", hi)?;
            }
            if let Some(hi) = &r.da_hi {
                write!(f, " da-hi {:02x?}", hi)?;
            }
            if let Some(port) = r.snat_port {
                write!(f, " snat-port {}", port)?;
            }
            if let Some(ip) = &r.dnat_ip {
                write!(f, " dnat {}", Addr(&v4(*ip), false))?;
            }
            if let Some(port) = r.dnat_port {
                write!(f, " dnat-port {}", port)?;
            }
            match r.exit {
                Exit::Port(p) if is_pon(p) => write!(f, " to pon")?,
                Exit::Port(p) => write!(f, " to port {}", p)?,
                Exit::Cpu(p) => write!(f, " to cpu {}", p - PORT_CPU0)?,
            }
            if flow.cookie != 0 {
                write!(f, " cookie {:#x}", flow.cookie)?;
            }
            // What the table holds now.
            let mut ages = [0u32; 2];
            if readable && self.hl_read(HL_MEM_AGE, flow.hash.bucket, &mut ages).is_ok() {
                write!(f, " age {}", age(&ages, flow.way))?;
            }
            writeln!(f)?;
        }
        Ok(())
    }

    /// Writes the counters that tell where routed frames are lost.
    pub(crate) fn l3_show_counters(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut st = self.l3.lock();
        writeln!(f, "queue manager: {} frames in, {} out, {} dropped for lack of a buffer, {} dropped by the engines",
            self.counter(QM_RX_PKT_CNT),
            self.counter(QM_TX_PKT_CNT),
            self.counter(QM_NO_BUF_DROP_CNT),
            self.counter(QM_FE_DROP_CNT)
        )?;
        let m = qm_eq_monitor(crate::engine::FWD_POOL);
        writeln!(
            f,
            "forwarding pool: {:#010x} {:#010x} {:#010x}",
            self.counter(m),
            self.counter(m + 4),
            self.counter(m + 8)
        )?;
        if !st.ready || self.l3_alive().is_err() {
            return writeln!(f, "layer-3 engine unavailable");
        }
        for cause in 0..L3FE_DROP_CAUSES {
            let n = self
                .wr(L3FE_DROP_PKT, TBL_START | cause)
                .and_then(|()| self.tbl_wait(L3FE_DROP_PKT))
                .and_then(|()| self.rd(L3FE_DROP_PKT_LO))
                .unwrap_or(0);
            if n != 0 {
                writeln!(f, "layer-3 drop cause {}: {} frames", cause, n)?;
            }
        }
        self.l3_count_all(&mut st);
        self.l3_show_accounts(&st, f)
    }

    /// Writes the totals by station, then who each interface counts for
    /// and its counters as the engine holds them.
    fn l3_show_accounts(&self, st: &State, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const WAYS: [&str; 2] = ["to", "from"];
        let Some(accounts) = &st.accounts else {
            return writeln!(f, "accounting by station off");
        };
        let totals = |f: &mut fmt::Formatter<'_>, total: &[Counts; 2]| {
            for (way, n) in WAYS.iter().zip(total) {
                write!(f, " {} {} bytes {} packets", way, n.bytes, n.packets)?;
            }
            Ok(())
        };
        writeln!(f, "accounting by station: bytes of the IP packets routed by the engine")?;
        for s in accounts.stations.iter().filter(|s| s.known) {
            write!(f, "station {} flows {}", Mac(&s.mac), s.flows)?;
            totals(f, &s.total)?;
            for (way, _) in WAYS.iter().zip(s.partial).filter(|(_, partial)| *partial) {
                write!(f, " incomplete-{}", way)?;
            }
            writeln!(f)?;
        }
        write!(f, "no station")?;
        totals(f, &accounts.unattributed)?;
        writeln!(f)?;
        for (i, slot) in accounts.slots.iter().enumerate().filter(|(_, s)| s.used) {
            write!(f, "interface {} counts {} ", i, WAYS[slot.way as usize])?;
            match slot.party {
                Party::Nobody => write!(f, "anyone")?,
                Party::Station(s) => write!(f, "station {}", Mac(&accounts.stations[s].mac))?,
                Party::Address(a) => write!(f, "address {}", Addr(&a, a[..12] != [0; 12]))?,
            }
            match slot.raw() {
                Some(raw) => writeln!(f, ": {} bytes {}+{} frames", raw.bytes, raw.frames[0], raw.frames[1])?,
                None => writeln!(f, ": not read")?,
            }
        }
        Ok(())
    }
}

/// The address of a station, for display.
struct Mac<'a>(&'a [u8; 6]);

impl fmt::Display for Mac<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let m = self.0;
        write!(f, "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
    }
}

/// An address of a [`Tuple`], for display.
struct Addr<'a>(&'a [u8; 16], bool);

impl fmt::Display for Addr<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let a = self.0;
        if self.1 {
            fmt::Display::fmt(&core::net::Ipv6Addr::from(*a), f)
        } else {
            write!(f, "{}.{}.{}.{}", a[12], a[13], a[14], a[15])
        }
    }
}
