// SPDX-License-Identifier: GPL-2.0-or-later

//! Host tests of the accounting by station.
//!
//! Run with `rustc --edition 2021 --test stations.rs`.

extern crate std;

use super::*;
use std::{vec, vec::Vec};

type TestBook = Book<Vec<Station>, Vec<Slot>>;

fn book() -> TestBook {
    Book::new(vec![Station::NONE; STATIONS], vec![Slot::FREE; SLOTS])
}

fn raw(bytes: u64, frames: u32) -> Raw {
    Raw {
        bytes,
        frames: [frames, 0],
    }
}

fn counts(bytes: u64, packets: u64) -> Counts {
    Counts { bytes, packets }
}

fn mac(n: u16) -> [u8; 6] {
    let [a, b] = n.to_be_bytes();
    [0x00, 0x00, 0x5e, 0x00, a, b]
}

const A: Party = Party::Address([1; 16]);
const FIRST: usize = 1;
const IFS: usize = 48;

/// The interfaces of a driver that does what `choose` says, without the
/// hardware.
struct Model {
    whats: [u32; IFS],
    refs: [u16; IFS],
    book: TestBook,
    /// What each flow needs and the interface it has.
    flows: Vec<(u32, usize)>,
}

impl Model {
    fn new() -> Self {
        Self {
            whats: [0; IFS],
            refs: [0; IFS],
            book: book(),
            flows: Vec::new(),
        }
    }

    fn free(&self) -> usize {
        (FIRST..IFS).filter(|&i| self.refs[i] == 0).count()
    }

    fn add(&mut self, what: u32, party: Party) -> Option<usize> {
        let i = loop {
            match choose(
                FIRST,
                &self.whats,
                &self.refs,
                Some(&self.book.slots),
                &what,
                party,
            ) {
                Choice::Join(i) => break i,
                Choice::Share(i) => {
                    self.book.share(i);
                    break i;
                }
                Choice::Take(i, party) => {
                    self.whats[i] = what;
                    self.book.start(i, party, Way::Down, 0, Some(raw(0, 0)));
                    break i;
                }
                Choice::Merge(from, into) => {
                    assert_eq!(self.whats[from], self.whats[into]);
                    self.book.share(into);
                    for f in self.flows.iter_mut().filter(|f| f.1 == from) {
                        f.1 = into;
                    }
                    self.refs[into] += self.refs[from];
                    self.refs[from] = 0;
                    self.book.release(from);
                }
                Choice::Full => return None,
            }
        };
        self.refs[i] += 1;
        self.flows.push((what, i));
        Some(i)
    }

    fn remove(&mut self, n: usize) {
        let (_, i) = self.flows.remove(n);
        self.refs[i] -= 1;
        if self.refs[i] == 0 {
            self.book.release(i);
        }
    }

    /// Every flow has an interface that does what it needs.
    fn check(&self) {
        for &(what, i) in &self.flows {
            assert!(self.refs[i] != 0 && self.whats[i] == what);
        }
        for i in FIRST..IFS {
            assert_eq!(
                self.refs[i] as usize,
                self.flows.iter().filter(|f| f.1 == i).count()
            );
            assert_eq!(self.book.slots[i].used, self.refs[i] != 0);
        }
    }
}

#[test]
fn without_accounting_interfaces_are_shared() {
    let whats = [0, 7, 8, 0];
    assert_eq!(
        choose(1, &whats, &[0, 1, 1, 0], None, &8, Party::Nobody),
        Choice::Join(2)
    );
    assert_eq!(
        choose(1, &whats, &[0, 1, 0, 0], None, &8, Party::Nobody),
        Choice::Take(2, Party::Nobody)
    );
    assert_eq!(
        choose(1, &whats, &[0, 1, 1, 1], None, &9, Party::Nobody),
        Choice::Full
    );
}

#[test]
fn one_interface_per_station_and_stable() {
    let mut m = Model::new();
    let a = m.add(7, Party::Station(0)).unwrap();
    let b = m.add(7, Party::Station(1)).unwrap();
    assert_ne!(a, b);
    assert_eq!(m.add(7, Party::Station(0)), Some(a));
    // The other way does something else.
    let up = m.add(8, Party::Station(0)).unwrap();
    assert!(up != a && up != b);
    m.remove(0);
    assert_eq!(m.add(7, Party::Station(0)), Some(a));
    m.check();
}

#[test]
fn exhaustion_leaves_spare_interfaces_and_shares() {
    let mut m = Model::new();
    let mut taken = Vec::new();
    for s in 0..100 {
        taken.push(m.add(7, Party::Station(s)).unwrap());
    }
    // One of the spare interfaces is the shared one.
    assert_eq!(m.free(), SPARE - 1);
    let own = IFS - FIRST - SPARE;
    let shared = taken[own];
    assert!(taken[own..].iter().all(|&i| i == shared));
    assert_eq!(m.book.slots[shared].party, Party::Nobody);
    for (s, &i) in taken.iter().enumerate() {
        m.book.stations[s].known = true;
        m.book.check(s, i);
        assert_eq!(m.book.stations[s].partial, [s >= own, false]);
    }
    m.check();
    // An interface given back goes to the next one that asks.
    m.remove(0);
    m.remove(own);
    assert_eq!(m.add(7, Party::Station(99)), Some(taken[0]));
    m.check();
}

#[test]
fn accounting_never_refuses_a_flow() {
    // Interfaces that differ, as many as there are, come after the
    // accounting took all it may.
    let mut m = Model::new();
    for s in 0..60 {
        m.add(1000 + (s % 3) as u32, Party::Station(s)).unwrap();
    }
    for what in 0..(IFS - FIRST - 3) as u32 {
        assert!(m.add(what, Party::Nobody).is_some(), "what {what}");
        m.check();
    }
    // Every interface does something else now: there is no room without
    // accounting either, but for what one already does.
    assert_eq!(m.add(5000, Party::Nobody), None);
    assert!(m.add(1001, Party::Station(3)).is_some());
    m.check();
}

#[test]
fn random_flows_keep_an_interface_that_does_what_they_need() {
    let mut m = Model::new();
    let mut x = 0x1234_5678u32;
    let mut next = |n: u32| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x % n
    };
    for _ in 0..20_000 {
        if !m.flows.is_empty() && next(5) < 2 {
            let n = next(m.flows.len() as u32) as usize;
            m.remove(n);
        } else if m.flows.len() < 400 {
            let what = next(60);
            let party = match next(3) {
                0 => Party::Nobody,
                1 => Party::Station(next(40) as usize),
                _ => Party::Address([next(20) as u8; 16]),
            };
            let mut needed: Vec<u32> = m.flows.iter().map(|f| f.0).collect();
            needed.push(what);
            needed.sort();
            needed.dedup();
            // The bound of a driver that shares every interface.
            assert_eq!(m.add(what, party).is_some(), needed.len() <= IFS - FIRST);
        }
        m.check();
    }
}

#[test]
fn counts_are_ip_bytes_and_wrap() {
    let mut b = book();
    let s = b.station(&mac(1)).unwrap();
    b.start(
        3,
        Party::Station(s),
        Way::Down,
        ETH_BYTES + TAG_BYTES,
        Some(raw(5000, u32::MAX - 1)),
    );
    // Three full frames across the wrap of the frame counter.
    b.advance(3, raw(5000 + 3 * 1518, 1));
    assert_eq!(b.stations[s].total[0], counts(4500, 3));
    // Frames to several stations count as the others.
    b.advance(
        3,
        Raw {
            bytes: 5000 + 4 * 1518,
            frames: [1, 1],
        },
    );
    assert_eq!(b.stations[s].total[0], counts(6000, 4));
    // Nothing went through.
    b.advance(
        3,
        Raw {
            bytes: 5000 + 4 * 1518,
            frames: [1, 1],
        },
    );
    assert_eq!(b.stations[s].total[0], counts(6000, 4));
    // More than 32 bits of bytes between two readings.
    b.advance(
        3,
        Raw {
            bytes: 5000 + 4 * 1518 + (9u64 << 32),
            frames: [7_000_001, 1],
        },
    );
    assert_eq!(
        b.stations[s].total[0],
        counts(6000 + (9u64 << 32) - 7_000_000 * 18, 7_000_004)
    );
    assert_eq!(b.stations[s].total[1], Counts::ZERO);
}

#[test]
fn cleared_or_unread_counters_count_nothing() {
    let mut b = book();
    let s = b.station(&mac(1)).unwrap();
    b.start(3, Party::Station(s), Way::Up, 14, None);
    b.advance(3, raw(1 << 40, 77));
    assert_eq!(b.everything(), Counts::ZERO);
    assert_eq!(b.advance(3, raw((1 << 40) + 114, 78)), counts(100, 1));
    b.advance(3, raw(10, 1));
    assert_eq!(b.everything(), counts(100, 1));
    b.advance(3, raw(124, 2));
    // An interface nobody uses.
    b.advance(4, raw(1000, 1));
    assert_eq!(b.everything(), counts(200, 2));
    assert_eq!(b.slots[3].raw(), Some(raw(124, 2)));
    assert_eq!(b.slots[4].raw(), None);
    // A header alone, in its tunnel: nothing is counted below zero.
    b.start(
        5,
        Party::Nobody,
        Way::Up,
        ETH_BYTES + TAG_BYTES + TUNNEL_BYTES,
        Some(raw(0, 0)),
    );
    b.advance(5, raw(58 + 20, 1));
    b.advance(5, raw(58 + 20 + 30, 2));
    assert_eq!(b.unattributed[1], counts(20, 2));
}

#[test]
fn totals_survive_a_change_of_hands() {
    let mut b = book();
    let one = b.station(&mac(1)).unwrap();
    let two = b.station(&mac(2)).unwrap();
    b.start(5, Party::Station(one), Way::Down, 0, Some(raw(100, 1)));
    b.advance(5, raw(1100, 11));
    b.release(5);
    // The counters of the engine go on from where they were.
    b.start(5, Party::Station(two), Way::Down, 0, Some(raw(1100, 11)));
    b.advance(5, raw(1600, 16));
    b.release(5);
    assert_eq!(b.stations[one].total[0], counts(1000, 10));
    assert_eq!(b.stations[two].total[0], counts(500, 5));
    assert_eq!(b.unattributed, [Counts::ZERO; 2]);
}

#[test]
fn copies_of_a_tunnel_leave_some_free() {
    const N: usize = 16;
    let mut copy_of = [None; N];
    let mut used = [false; N];
    let mut slots = [Slot::FREE; N];
    used[2] = true;
    let choose = |copy_of: &[_], used: &[bool; N], slots: &[_], party| {
        choose_copy(copy_of, |c| used[c], slots, 2, party)
    };
    assert_eq!(choose(&copy_of, &used, &slots, Party::Nobody), None);
    let mut taken = 0;
    for s in 0..N {
        let Some((c, true)) = choose(&copy_of, &used, &slots, Party::Station(s)) else {
            break;
        };
        assert!(!used[c]);
        used[c] = true;
        copy_of[c] = Some(2);
        slots[c].party = Party::Station(s);
        taken += 1;
    }
    assert_eq!(taken, N - 1 - TUNNEL_SPARE);
    assert_eq!(used.iter().filter(|u| !**u).count(), TUNNEL_SPARE);
    assert_eq!(choose(&copy_of, &used, &slots, A), None);
    // The copy of a station is found again, for that tunnel alone.
    assert_eq!(
        choose(&copy_of, &used, &slots, Party::Station(1)),
        Some((1, false))
    );
    assert_eq!(
        choose_copy(&copy_of, |c| used[c], &slots, 3, Party::Station(1)),
        None
    );
}

#[test]
fn an_address_counts_for_its_station_once_known() {
    let mut b = book();
    b.start(2, A, Way::Up, 0, Some(raw(0, 0)));
    b.start(3, Party::Address([2; 16]), Way::Up, 0, Some(raw(0, 0)));
    b.advance(2, raw(300, 3));
    b.advance(3, raw(700, 7));
    let s = b.station(&mac(9)).unwrap();
    assert_eq!(b.stations[s].total[1], Counts::ZERO);
    b.learn(&[1; 16], s);
    assert_eq!(b.slots[2].party, Party::Station(s));
    assert_eq!(b.stations[s].total[1], counts(300, 3));
    b.advance(2, raw(400, 4));
    assert_eq!(b.stations[s].total[1], counts(400, 4));
    b.check(s, 2);
    assert_eq!(b.stations[s].partial, [false, false]);
    // The other one is never known.
    b.release(3);
    assert_eq!(b.unattributed[1], counts(700, 7));
    assert_eq!(b.everything(), counts(1100, 11));
}

#[test]
fn a_station_is_known_by_its_last_addresses() {
    let mut b = book();
    let one = b.station(&mac(1)).unwrap();
    let two = b.station(&mac(2)).unwrap();
    assert_eq!(b.station_at(&[0; 16]), None);
    for n in 1..=5 {
        b.learn(&[n; 16], one);
        // One that comes back is not forgotten first.
        b.learn(&[1; 16], one);
    }
    let known: Vec<bool> = (1..=6)
        .map(|n| b.station_at(&[n; 16]) == Some(one))
        .collect();
    assert_eq!(known, [true, false, true, true, true, false]);
    // An address goes from a station to another.
    b.learn(&[4; 16], two);
    assert_eq!(b.station_at(&[4; 16]), Some(two));
    b.learn(&[4; 16], one);
    assert_eq!(b.station_at(&[4; 16]), Some(one));
    assert_eq!(b.stations[two].addresses, [[0; 16]; ADDRESSES]);
}

#[test]
fn an_interface_that_has_to_be_shared_keeps_what_it_counted() {
    let mut b = book();
    let s = b.station(&mac(1)).unwrap();
    b.start(2, Party::Station(s), Way::Up, 0, Some(raw(0, 0)));
    b.advance(2, raw(300, 3));
    b.share(2);
    b.advance(2, raw(1000, 10));
    b.check(s, 2);
    assert_eq!(b.stations[s].total[1], counts(300, 3));
    assert_eq!(b.unattributed[1], counts(700, 7));
    assert_eq!(b.stations[s].partial, [false, true]);
}

#[test]
fn the_station_unused_for_longest_makes_room() {
    let mut b = book();
    for n in 0..STATIONS as u16 {
        let s = b.station(&mac(n)).unwrap();
        b.stations[s].flows = 1;
        b.stations[s].total[0] = counts(10, 1);
    }
    // All of them have flows.
    assert_eq!(b.station(&mac(500)), None);
    let (three, four, five) = (
        b.station(&mac(3)).unwrap(),
        b.station(&mac(4)).unwrap(),
        b.station(&mac(5)).unwrap(),
    );
    for s in [three, four, five] {
        b.stations[s].flows = 0;
    }
    // The oldest of the three has an interface that still counts for it,
    // the next one was just given a flow.
    b.start(7, Party::Station(three), Way::Down, 0, None);
    b.station(&mac(4));
    let s = b.station(&mac(500)).unwrap();
    assert_eq!(s, five);
    assert_eq!(b.stations[s].total, [Counts::ZERO; 2]);
    assert_eq!(b.stations[s].mac, mac(500));
    assert_eq!(b.unattributed[0], counts(10, 1));
    assert_eq!(b.everything().bytes, 10 * STATIONS as u64);
}

#[test]
fn a_report_fits_in_32_bits_and_loses_nothing() {
    for (bytes, packets) in [
        (0, 0),
        (1500, 1),
        (u32::MAX as u64, 3_000_000),
        (u32::MAX as u64 + 1, 3_000_000),
        (40 << 30, 30_000_000),
        (40 << 30, 1),
        (5 << 32, 6 << 32),
        (10, 6 << 32),
        (u64::MAX, u64::MAX),
    ] {
        let mut left = Counts { bytes, packets };
        let mut told = Counts::ZERO;
        for _ in 0..64 {
            let r = left.take_report();
            assert!(r.bytes <= u32::MAX as u64 && r.packets <= u32::MAX as u64);
            // Bytes are never told without a packet, nor left without one.
            assert!(r.bytes == 0 || r.packets != 0);
            assert!(left.bytes == 0 || left.packets != 0);
            told.add(r);
        }
        if bytes < 64 << 31 && packets < 64 << 31 {
            assert_eq!(left, Counts::ZERO);
            assert_eq!(told.bytes, bytes);
            // Fewer packets than reports is the one case that adds some.
            assert!(told.packets == packets || packets == 1);
        }
    }
}
