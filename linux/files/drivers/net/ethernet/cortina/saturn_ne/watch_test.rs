// SPDX-License-Identifier: GPL-2.0-or-later

use super::{Fault, Watch, SILENCE_MS};

const WAIT: i64 = 4000;

/// Polls every second from `from` until the wait is over.
fn over_after(w: &mut Watch, from: i64) -> i64 {
    (1..100)
        .map(|n| n * 1000)
        .find(|t| w.poll(from + t, false, WAIT))
        .unwrap()
}

#[test]
fn a_rate_has_its_whole_time() {
    let mut w = Watch::new();
    w.start(50_000, true);
    assert_eq!(over_after(&mut w, 50_000), WAIT);
    assert!(w.searches());
    w.switched(54_200);
    assert_eq!(over_after(&mut w, 54_200), WAIT);
}

#[test]
fn a_link_starts_the_wait_again() {
    let mut w = Watch::new();
    w.start(0, true);
    assert!(!w.poll(3000, true, WAIT));
    for t in 4..100 {
        assert!(!w.poll(t * 1000, true, WAIT));
    }
    assert_eq!(over_after(&mut w, 99_000), WAIT);
}

#[test]
fn a_port_that_was_not_polled_starts_again() {
    let mut w = Watch::new();
    w.start(0, true);
    assert!(!w.poll(1000, true, WAIT));
    // The module is out for a minute: the first poll after it is no verdict.
    assert!(!w.poll(61_000, false, WAIT));
    assert_eq!(over_after(&mut w, 61_000), WAIT);
    // A poll that comes a little late is not a silence.
    let mut w = Watch::new();
    w.start(0, false);
    assert!(!w.poll(SILENCE_MS, false, WAIT));
    assert!(w.poll(WAIT, false, WAIT));
}

#[test]
fn a_rate_that_stays_is_judged_too() {
    let mut w = Watch::new();
    w.start(0, false);
    assert_eq!(over_after(&mut w, 0), WAIT);
    assert!(!w.searches());
    assert!(w.poll(WAIT + 1000, false, WAIT));
}

#[test]
fn each_fault_is_told_once_until_a_link() {
    let mut w = Watch::new();
    w.start(0, true);
    assert!(w.tell(Fault::NoSignal));
    // A day without a cable, one rate after the other.
    for n in 1..20_000 {
        w.switched(n * 4000);
        w.poll(n * 4000 + 1000, false, WAIT);
        assert!(!w.tell(Fault::NoSignal));
    }
    assert!(w.tell(Fault::NoLock));
    assert!(!w.tell(Fault::NoLock));
    assert!(w.tell(Fault::NoClock));
    w.poll(80_001_000, true, WAIT);
    assert!(w.tell(Fault::NoSignal));
}

#[test]
fn the_faults() {
    assert_eq!(Fault::of(false, true), Fault::NoClock);
    assert_eq!(Fault::of(false, false), Fault::NoClock);
    assert_eq!(Fault::of(true, true), Fault::NoSignal);
    assert_eq!(Fault::of(true, false), Fault::NoLock);
}
