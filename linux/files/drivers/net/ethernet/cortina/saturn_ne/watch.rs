// SPDX-License-Identifier: GPL-2.0-or-later

//! The wait for the link of a front port: when a rate has had its time, and
//! what is said of a link that does not come.
//!
//! Nothing here touches the hardware. Times are in milliseconds, from any
//! origin.

#[cfg(test)]
#[path = "watch_test.rs"]
mod tests;

/// Longest time between two polls of a port that is being polled. After a
/// longer silence, as while the cage is empty, the wait starts again.
const SILENCE_MS: i64 = 3000;

/// Why a port has no link, as far as its serdes tells.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Fault {
    /// The clock of the lane is not ready.
    NoClock,
    /// The receiver sees no signal.
    NoSignal,
    /// The receiver sees a signal, the PCS does not lock on it.
    NoLock,
}

impl Fault {
    /// What the two status bits of the serdes say of a port without a link.
    pub(crate) fn of(clock_ready: bool, idle: bool) -> Self {
        if !clock_ready {
            Fault::NoClock
        } else if idle {
            Fault::NoSignal
        } else {
            Fault::NoLock
        }
    }
}

/// The wait of one port.
pub(crate) struct Watch {
    /// Whether the port searches the rate of the far end.
    search: bool,
    /// When the current rate was programmed, or last had a link.
    since: i64,
    /// Last poll.
    polled: i64,
    /// Faults already told of this wait, one bit each: a port left without a
    /// cable says it once, whatever rates it tries.
    told: u8,
}

impl Watch {
    pub(crate) const fn new() -> Self {
        Self {
            search: false,
            since: 0,
            polled: 0,
            told: 0,
        }
    }

    /// The rate asked for is programmed; `search` if the other one may be
    /// tried after it.
    pub(crate) fn start(&mut self, now: i64, search: bool) {
        *self = Self {
            search,
            since: now,
            polled: now,
            told: 0,
        };
    }

    /// The other rate is programmed.
    pub(crate) fn switched(&mut self, now: i64) {
        self.since = now;
        self.polled = now;
    }

    /// One poll of the link. Whether the current rate has had `wait` without
    /// one.
    pub(crate) fn poll(&mut self, now: i64, link: bool, wait: i64) -> bool {
        if link || now - self.polled > SILENCE_MS {
            self.since = now;
            self.told = 0;
        }
        self.polled = now;
        now - self.since >= wait
    }

    /// Whether the other rate is to be tried once this one has had its time.
    pub(crate) fn searches(&self) -> bool {
        self.search
    }

    /// Whether `fault` is still to be told; it is not afterwards.
    pub(crate) fn tell(&mut self, fault: Fault) -> bool {
        let bit = 1 << fault as u8;
        let new = self.told & bit == 0;
        self.told |= bit;
        new
    }
}
