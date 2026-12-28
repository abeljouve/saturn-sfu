// SPDX-License-Identifier: GPL-2.0-or-later

//! Accounting of the frames the layer-3 engine routes, by station of the
//! local network.
//!
//! The engine counts nothing per entry of its exact match table. It counts
//! the frames and the bytes that leave through each of its egress
//! interfaces, the first 64 of them one by one, which are all those the
//! driver uses. Two interfaces that say the same thing give the same frame:
//! which of them an entry names is free, and tells who its frames are
//! counted for.
//!
//! This file decides who an interface counts for and keeps the totals. It
//! touches no register, so that it can be checked on any machine:
//! `l3fe.rs` reads the counters and writes the interfaces.
//!
//! - A flow towards the local network counts for the station it is sent
//!   to, the destination address of its frames.
//! - A flow towards the network of the operator counts for the station it
//!   comes from, which its rule does not tell. The other direction of a
//!   connection does: it is sent to the same address, which is remembered
//!   as one of the station ([`Book::learn`]). Until it is known, an
//!   interface counts for the address ([`Party::Address`]); what it
//!   counted is then the station's.
//! - A station behind another router is that router.
//!
//! Interfaces are fewer than stations can be. The accounting takes all but
//! [`SPARE`] of them, and gives one back with the last flow that uses it. A
//! flow that gets none shares an interface: its frames are counted, for
//! nobody ([`Book::unattributed`]), and its station is marked, for good, as
//! one whose total is incomplete.
//!
//! A tunnel has one egress interface, so that the flows that enter it can
//! only be told apart by copies of the tunnel, each with its own: see
//! [`choose_copy`].

#[cfg(test)]
#[path = "stations_test.rs"]
mod test;

use core::ops::DerefMut;

/// Egress interfaces the engine counts one by one.
pub(crate) const SLOTS: usize = 64;
/// Stations remembered. The one unused for longest makes room for another.
pub(crate) const STATIONS: usize = 128;
/// Addresses remembered for each station, the last ones it was sent flows at.
const ADDRESSES: usize = 4;
/// Interfaces the accounting never takes: they are for the flows that count
/// for nobody, whatever these need.
pub(crate) const SPARE: usize = 8;

/// Tunnels the copies leave free for tunnels that go somewhere else.
pub(crate) const TUNNEL_SPARE: usize = 2;

/// Bytes of a frame, as the engine counts them, in front of its IP packet:
/// the Ethernet header, a tag, the outer header of an IPv4-in-IPv6 tunnel.
pub(crate) const ETH_BYTES: u32 = 14;
pub(crate) const TAG_BYTES: u32 = 4;
pub(crate) const TUNNEL_BYTES: u32 = 40;

/// Packets and the bytes of them, from the IP header on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Counts {
    pub(crate) bytes: u64,
    pub(crate) packets: u64,
}

impl Counts {
    pub(crate) const ZERO: Self = Self {
        bytes: 0,
        packets: 0,
    };

    pub(crate) fn add(&mut self, other: Counts) {
        self.bytes = self.bytes.wrapping_add(other.bytes);
        self.packets = self.packets.wrapping_add(other.packets);
    }

    /// Takes out what one report to a flow table may hold: the connection
    /// it is added to takes 32 bits of bytes and of packets at a time, and
    /// no bytes without a packet. The rest stays for the next report.
    pub(crate) fn take_report(&mut self) -> Counts {
        const MAX: u64 = u32::MAX as u64;
        if self.packets == 0 {
            return Counts::ZERO;
        }
        if self.bytes <= MAX && self.packets <= MAX {
            return core::mem::replace(self, Counts::ZERO);
        }
        // Bytes left over keep a packet for each report they take, or one
        // more. A division of 64 bits is not to be had in the kernel.
        let bytes = self.bytes.min(MAX);
        let left = self.bytes - bytes;
        let packets = match left {
            0 => self.packets.min(MAX),
            _ => self.packets.saturating_sub((left >> 32) + 2).clamp(1, MAX),
        };
        self.bytes = left;
        self.packets = (self.packets - packets).max(u64::from(left != 0));
        Counts { bytes, packets }
    }
}

/// The counters of an egress interface as the engine holds them: bytes of
/// frames without their FCS, frames to one station and to several.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Raw {
    pub(crate) bytes: u64,
    pub(crate) frames: [u32; 2],
}

/// The way of the frames of an interface.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Way {
    /// To a station of the local network.
    Down,
    /// From one.
    Up,
}

/// Who an interface counts for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Party {
    /// Anyone: it is shared, as every interface is without accounting.
    Nobody,
    /// This station.
    Station(usize),
    /// The station that has this address, not known yet.
    Address([u8; 16]),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Station {
    pub(crate) mac: [u8; 6],
    /// It was given a flow: the place is taken.
    pub(crate) known: bool,
    /// Some of its flows were counted for nobody, by way.
    pub(crate) partial: [bool; 2],
    /// Flows it has in the engine.
    pub(crate) flows: u32,
    /// By way.
    pub(crate) total: [Counts; 2],
    /// When it was last given a flow, in flows.
    last: u64,
    /// Its addresses, the last one first; zero for none.
    addresses: [[u8; 16]; ADDRESSES],
}

impl Station {
    pub(crate) const NONE: Self = Self {
        mac: [0; 6],
        known: false,
        partial: [false; 2],
        flows: 0,
        total: [Counts::ZERO; 2],
        last: 0,
        addresses: [[0; 16]; ADDRESSES],
    };
}

/// The accounting of one egress interface.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Slot {
    /// Used by a flow.
    pub(crate) used: bool,
    pub(crate) party: Party,
    pub(crate) way: Way,
    /// Bytes in front of the IP packet in each frame.
    overhead: u32,
    /// The counters when they were last read; none before a first reading.
    last: Option<Raw>,
    /// Counted for an address whose station is not known.
    held: Counts,
    /// The only flow that uses the interface, by its name: what the
    /// interface counts is then what the flow carries.
    pub(crate) sole: Option<u64>,
}

impl Slot {
    pub(crate) const FREE: Self = Self {
        used: false,
        party: Party::Nobody,
        way: Way::Down,
        overhead: 0,
        last: None,
        held: Counts::ZERO,
        sole: None,
    };
}

impl Slot {
    /// The counters as they were last read.
    pub(crate) fn raw(&self) -> Option<Raw> {
        self.last
    }
}

/// What to do for the egress interface of a flow.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Choice {
    /// Use this one, which is in use and does what the flow needs.
    Join(usize),
    /// The same, but it counts for somebody and has to count for nobody.
    Share(usize),
    /// Take this free one, to count for `Party`.
    Take(usize, Party),
    /// None is free and none does what the flow needs. Two do the same:
    /// the flows of the first go to the second, which counts for nobody
    /// from then on, and the first is free.
    Merge(usize, usize),
    /// Each does something else.
    Full,
}

/// Chooses the egress interface of a flow among those from `first` on.
/// `whats` tells what each does, `refs` how many flows use it, `slots` who
/// it counts for. The flow needs one that does `what`, and is to be counted
/// for `party`.
///
/// Whatever the accounting took, a flow is refused only where one that
/// shares every interface would refuse it: when each does something else.
pub(crate) fn choose<W: PartialEq>(
    first: usize,
    whats: &[W],
    refs: &[u16],
    slots: Option<&[Slot]>,
    what: &W,
    party: Party,
) -> Choice {
    let all = first..whats.len();
    let party_of = |i: usize| slots.map_or(Party::Nobody, |s| s[i].party);
    let same = |i: usize| refs[i] != 0 && whats[i] == *what;
    let free = all.clone().find(|&i| refs[i] == 0);
    if party != Party::Nobody {
        if let Some(i) = all.clone().find(|&i| same(i) && party_of(i) == party) {
            return Choice::Join(i);
        }
        let taken = all
            .clone()
            .filter(|&i| refs[i] != 0 && party_of(i) != Party::Nobody)
            .count();
        if let Some(i) = free.filter(|_| taken + SPARE < all.len()) {
            return Choice::Take(i, party);
        }
    }
    if let Some(i) = all
        .clone()
        .find(|&i| same(i) && party_of(i) == Party::Nobody)
    {
        return Choice::Join(i);
    }
    if let Some(i) = free {
        return Choice::Take(i, Party::Nobody);
    }
    if let Some(i) = all.clone().find(|&i| same(i)) {
        return Choice::Share(i);
    }
    for i in all.clone() {
        if let Some(j) = (first..i).find(|&j| whats[j] == whats[i]) {
            return Choice::Merge(i, j);
        }
    }
    Choice::Full
}

/// Chooses the copy of tunnel `of` that a flow counted for `party` enters:
/// the one that counts for it, else a free tunnel while enough are left,
/// with true for one that has to be written. None for the tunnel itself.
///
/// `copy_of` tells which tunnel each is a copy of, `used` which are set,
/// and `slots` who the interface of each counts for.
pub(crate) fn choose_copy(
    copy_of: &[Option<u32>],
    used: impl Fn(usize) -> bool,
    slots: &[Slot],
    of: u32,
    party: Party,
) -> Option<(usize, bool)> {
    if party == Party::Nobody {
        return None;
    }
    let all = 0..copy_of.len();
    if let Some(c) = all
        .clone()
        .find(|&c| copy_of[c] == Some(of) && slots[c].party == party)
    {
        return Some((c, false));
    }
    let mut free = all.filter(|&c| !used(c));
    let first = free.next()?;
    (free.count() >= TUNNEL_SPARE).then_some((first, true))
}

/// The totals, and who each interface counts for. `S` and `T` hold
/// [`STATIONS`] and [`SLOTS`] entries.
pub(crate) struct Book<S, T> {
    pub(crate) stations: S,
    pub(crate) slots: T,
    /// Counted for nobody, by way.
    pub(crate) unattributed: [Counts; 2],
    clock: u64,
}

impl<S, T> Book<S, T>
where
    S: DerefMut<Target = [Station]>,
    T: DerefMut<Target = [Slot]>,
{
    pub(crate) fn new(stations: S, slots: T) -> Self {
        Self {
            stations,
            slots,
            unattributed: [Counts::ZERO; 2],
            clock: 0,
        }
    }

    /// The place of station `mac`, which is given one if it has none: a
    /// free one, else that of the station without a flow that was given one
    /// the longest ago, whose totals join those of nobody. None when every
    /// station has flows.
    pub(crate) fn station(&mut self, mac: &[u8; 6]) -> Option<usize> {
        self.clock += 1;
        if let Some(i) = self.stations.iter().position(|s| s.known && s.mac == *mac) {
            self.stations[i].last = self.clock;
            return Some(i);
        }
        let i = match self.stations.iter().position(|s| !s.known) {
            Some(i) => i,
            None => {
                let slots = &self.slots;
                let (i, _) = self
                    .stations
                    .iter()
                    .enumerate()
                    .filter(|&(i, s)| {
                        s.flows == 0
                            && !slots.iter().any(|t| t.used && t.party == Party::Station(i))
                    })
                    .min_by_key(|(_, s)| s.last)?;
                for way in 0..2 {
                    self.unattributed[way].add(self.stations[i].total[way]);
                }
                i
            }
        };
        self.stations[i] = Station {
            mac: *mac,
            known: true,
            last: self.clock,
            ..Station::NONE
        };
        Some(i)
    }

    /// The station last sent a flow at `address`.
    pub(crate) fn station_at(&self, address: &[u8; 16]) -> Option<usize> {
        if *address == [0; 16] {
            return None;
        }
        self.stations
            .iter()
            .position(|s| s.known && s.addresses.contains(address))
    }

    /// Station `s` is sent a flow at `address`, which is its own and no
    /// other's from now on: what was counted for the address until its
    /// station was known is counted for the station.
    pub(crate) fn learn(&mut self, address: &[u8; 16], s: usize) {
        for (i, other) in self.stations.iter_mut().enumerate() {
            if i != s {
                for a in other.addresses.iter_mut().filter(|a| *a == address) {
                    *a = [0; 16];
                }
            }
        }
        let known = &mut self.stations[s].addresses;
        let at = known
            .iter()
            .position(|a| a == address)
            .unwrap_or(ADDRESSES - 1);
        known[at] = *address;
        known[..=at].rotate_right(1);
        for slot in self.slots.iter_mut() {
            if slot.used && slot.party == Party::Address(*address) {
                slot.party = Party::Station(s);
                let held = core::mem::replace(&mut slot.held, Counts::ZERO);
                self.stations[s].total[slot.way as usize].add(held);
            }
        }
    }

    /// Interface `i` is taken by a first flow, or found in use when the
    /// accounting starts. `now` is what its counters say, when they can be
    /// read.
    pub(crate) fn start(
        &mut self,
        i: usize,
        party: Party,
        way: Way,
        overhead: u32,
        now: Option<Raw>,
    ) {
        self.slots[i] = Slot {
            used: true,
            party,
            way,
            overhead,
            last: now,
            ..Slot::FREE
        };
    }

    /// Counts what went through interface `i` since the last reading of
    /// its counters, which say `now`, and tells it.
    pub(crate) fn advance(&mut self, i: usize, now: Raw) -> Counts {
        let slot = &mut self.slots[i];
        if !slot.used {
            return Counts::ZERO;
        }
        let Some(last) = slot.last.replace(now) else {
            return Counts::ZERO;
        };
        // 64 bits of bytes do not wrap: counters that went back were
        // cleared, and what they had counted cannot be told.
        let Some(bytes) = now.bytes.checked_sub(last.bytes) else {
            return Counts::ZERO;
        };
        let packets = u64::from(now.frames[0].wrapping_sub(last.frames[0]))
            + u64::from(now.frames[1].wrapping_sub(last.frames[1]));
        let delta = Counts {
            bytes: bytes.saturating_sub(packets * u64::from(slot.overhead)),
            packets,
        };
        let way = slot.way as usize;
        match slot.party {
            Party::Nobody => self.unattributed[way].add(delta),
            Party::Station(s) => self.stations[s].total[way].add(delta),
            Party::Address(_) => slot.held.add(delta),
        }
        delta
    }

    /// Interface `i`, whose counters were just read, counts for nobody from
    /// now on, and for no flow alone.
    pub(crate) fn share(&mut self, i: usize) {
        let slot = &mut self.slots[i];
        slot.party = Party::Nobody;
        slot.sole = None;
        let held = core::mem::replace(&mut slot.held, Counts::ZERO);
        self.unattributed[slot.way as usize].add(held);
    }

    /// The last flow of interface `i`, whose counters were just read, is
    /// gone.
    pub(crate) fn release(&mut self, i: usize) {
        self.share(i);
        self.slots[i] = Slot::FREE;
    }

    /// Station `s` has a flow on interface `i`: its total is not complete
    /// unless the interface counts for it.
    pub(crate) fn check(&mut self, s: usize, i: usize) {
        let slot = &self.slots[i];
        if slot.party != Party::Station(s) {
            self.stations[s].partial[slot.way as usize] = true;
        }
    }

    /// Everything counted, whoever for.
    #[cfg(test)]
    pub(crate) fn everything(&self) -> Counts {
        let mut sum = self.unattributed[0];
        sum.add(self.unattributed[1]);
        for s in self.stations.iter() {
            sum.add(s.total[0]);
            sum.add(s.total[1]);
        }
        for t in self.slots.iter() {
            sum.add(t.held);
        }
        sum
    }
}
