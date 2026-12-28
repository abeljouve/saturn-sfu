// SPDX-License-Identifier: GPL-2.0-or-later

//! The sampler of the transmit-detect line of the PON optical module.
//!
//! The optical module tells the SoC that it transmits on a line of its own
//! (bit 1 of the status of the optical module lines). A unit in service
//! lights its laser in bursts, inside its grants; a laser that stays on
//! jams the PON for every other subscriber, whatever the registers of the
//! MAC say. The line is the only witness of
//! the light itself: the diagnostics of a module report the power of its
//! bursts and keep the last value once it is dark.
//!
//! A high resolution timer reads the line about a thousand times a second,
//! at irregular intervals between 0.5 and 1.5 ms so that it cannot run in
//! step with the cycle of an OLT. A run of samples all found high that
//! lasts longer than a limit (`laser_watch_ms`, 3 s by default) is
//! reported to the state machine at once, from a work item, and at its
//! next tick in any case: the port trips, armed or not, with the module
//! supply cut and transmission locked until the next boot.
//!
//! The limit is long on purpose. The line stays high across grants that
//! follow one another, and the samples miss the short gaps of a busy
//! link, so that a unit under full upstream load shows runs of more than
//! a hundred samples all high; only a line that never comes down for
//! seconds tells a laser held on from one that is busy.
//!
//! The sampler is also a condition of transmission. The state machine asks
//! it whether it sampled the line in the last 50 ms: nothing is armed
//! otherwise, and an armed port whose sampler stops goes dark. With
//! `laser_watch_ms=0` the sampler never starts, and transmission can never
//! be armed.
//!
//! The file `pon_laser` of the driver in debugfs shows what the sampler
//! saw and takes three commands, to prove the watch without light:
//!
//! - `inject high`: the line is taken as high in every sample, as with a
//!   laser that stays on; `inject stall`: the sampler stops sampling;
//!   `inject off`: back to the line;
//! - `limit <ms>`: the time the line may stay high, 0 to 10000 ms; 0 trips
//!   on the first sample found high, which on a registered link proves the
//!   path from the line to the trip with a real burst.

use core::fmt;

use kernel::net::dev::Syscon;
use kernel::prelude::*;
use kernel::sync::atomic::{Atomic, Relaxed};
use kernel::sync::{Arc, ArcBorrow};
use kernel::time::hrtimer::{
    ArcHrTimerHandle, HrTimer, HrTimerCallback, HrTimerCallbackContext, HrTimerPointer,
    HrTimerRestart, RelativeMode,
};
use kernel::time::{Delta, Instant, Monotonic};
use kernel::uaccess::UserSliceReader;
use kernel::workqueue::{self, Work, WorkItem};
use kernel::{impl_has_hr_timer, impl_has_work, new_work};

use crate::epon_core::{
    LaserRun, LaserWatch, LASER_LIMIT_DEFAULT_MS, LASER_LIMIT_MAX_MS, LASER_WATCH_STALE_MS, OPT_STATUS_TX_DETECT,
    SOC_OPT_STATUS,
};

/// What the sampler is made to see.
const INJECT_NONE: u32 = 0;
/// The line, read as high in every sample.
const INJECT_HIGH: u32 = 1;
/// No sample at all.
const INJECT_STALL: u32 = 2;

/// Interval between two samples: the shortest, and the spread above it.
const PERIOD_MIN_US: u32 = 500;
const PERIOD_SPREAD_US: u32 = 1000;

/// Longest text one write to the file may bring.
const COMMAND_MAX: usize = 64;

#[pin_data]
pub(crate) struct LaserSampler {
    soc: Syscon,
    start: Instant<Monotonic>,
    /// The sampler is meant to run (`laser_watch_ms` is not zero).
    on: bool,
    limit_ms: Atomic<u32>,
    inject: Atomic<u32>,
    /// The current run of high samples ([`LaserRun`]). Written by the
    /// timer only.
    run_samples: Atomic<u32>,
    run_since: Atomic<u32>,
    /// Time of the last sample, in milliseconds since the start.
    last_ms: Atomic<u32>,
    /// Set by the first sample: nothing is watched before it.
    sampled: Atomic<u32>,
    /// Level of the line in the last sample.
    line: Atomic<u32>,
    samples: Atomic<u32>,
    high: Atomic<u32>,
    longest: Atomic<u32>,
    /// Runs that went beyond the limit.
    reports: Atomic<u32>,
    /// A run went beyond the limit since the state machine last asked.
    held_on: Atomic<u32>,
    seed: Atomic<u32>,
    stopped: Atomic<u32>,
    #[pin]
    timer: HrTimer<LaserSampler>,
    #[pin]
    work: Work<LaserSampler>,
}

impl_has_hr_timer! {
    impl HasHrTimer<Self> for LaserSampler {
        mode: RelativeMode<Monotonic>, field: self.timer
    }
}

impl_has_work! {
    impl HasWork<Self> for LaserSampler { self.work }
}

impl HrTimerCallback for LaserSampler {
    type Pointer<'a> = Arc<Self>;

    fn run(this: ArcBorrow<'_, Self>, mut ctx: HrTimerCallbackContext<'_, Self>) -> HrTimerRestart {
        if this.stopped.load(Relaxed) != 0 {
            return HrTimerRestart::NoRestart;
        }
        ctx.forward_now(Delta::from_micros(this.next_period_us().into()));
        if this.sample() {
            // At once, from process context: the state machine sleeps.
            let me: Arc<Self> = this.into();
            let _ = workqueue::system_highpri().enqueue(me);
        }
        HrTimerRestart::Restart
    }
}

impl WorkItem for LaserSampler {
    type Pointer = Arc<Self>;

    fn run(_this: Arc<Self>) {
        crate::pon::laser_check();
    }
}

impl LaserSampler {
    /// A sampler of the line of `soc` with a limit of `limit_ms`; none
    /// runs with a limit of zero.
    pub(crate) fn new(soc: Syscon, limit_ms: u32) -> Result<Arc<Self>> {
        Arc::pin_init(
            pin_init!(Self {
                soc,
                start: Instant::now(),
                on: limit_ms != 0,
                limit_ms: Atomic::new(limit_ms.min(LASER_LIMIT_MAX_MS)),
                inject: Atomic::new(INJECT_NONE),
                run_samples: Atomic::new(0),
                run_since: Atomic::new(0),
                last_ms: Atomic::new(0),
                sampled: Atomic::new(0),
                line: Atomic::new(0),
                samples: Atomic::new(0),
                high: Atomic::new(0),
                longest: Atomic::new(0),
                reports: Atomic::new(0),
                held_on: Atomic::new(0),
                seed: Atomic::new(0x2545_f491),
                stopped: Atomic::new(0),
                timer <- HrTimer::new(),
                work <- new_work!("saturn_ne::laser"),
            }),
            GFP_KERNEL,
        )
    }

    /// Starts sampling, unless the sampler is off. The timer runs until
    /// the handle is dropped.
    pub(crate) fn start_sampling(self: &Arc<Self>) -> Option<ArcHrTimerHandle<Self>> {
        if !self.on {
            return None;
        }
        self.last_ms.store(self.now_ms(), Relaxed);
        Some(HrTimerPointer::start(
            self.clone(),
            Delta::from_micros(PERIOD_MIN_US.into()),
        ))
    }

    /// No sample after this one.
    pub(crate) fn stop(&self) {
        self.stopped.store(1, Relaxed);
    }

    pub(crate) fn is_on(&self) -> bool {
        self.on
    }

    pub(crate) fn limit_ms(&self) -> u32 {
        self.limit_ms.load(Relaxed)
    }

    fn now_ms(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    /// The next interval: xorshift, enough to break any rhythm.
    fn next_period_us(&self) -> u32 {
        let mut x = self.seed.load(Relaxed);
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.seed.store(x, Relaxed);
        PERIOD_MIN_US + x % PERIOD_SPREAD_US
    }

    /// Takes one sample, in the interrupt of the timer. True when a run
    /// just went beyond the limit and nobody was told yet.
    fn sample(&self) -> bool {
        let inject = self.inject.load(Relaxed);
        if inject == INJECT_STALL || self.stopped.load(Relaxed) != 0 {
            return false;
        }
        // A read that fails is no sample: the watch then goes stale.
        let Ok(status) = self.soc.read(SOC_OPT_STATUS) else {
            return false;
        };
        let level = status & OPT_STATUS_TX_DETECT != 0;
        let high = level || inject == INJECT_HIGH;
        let now = self.now_ms();
        let mut run = LaserRun {
            samples: self.run_samples.load(Relaxed),
            since_ms: self.run_since.load(Relaxed),
        };
        let held = run.sample(high, now, self.limit_ms.load(Relaxed));
        self.run_samples.store(run.samples, Relaxed);
        self.run_since.store(run.since_ms, Relaxed);
        if run.samples > self.longest.load(Relaxed) {
            self.longest.store(run.samples, Relaxed);
        }
        self.samples.add(1, Relaxed);
        if high {
            self.high.add(1, Relaxed);
        }
        self.line.store(level.into(), Relaxed);
        self.last_ms.store(now, Relaxed);
        self.sampled.store(1, Relaxed);
        if held && self.held_on.xchg(1, Relaxed) == 0 {
            self.reports.add(1, Relaxed);
            return true;
        }
        false
    }

    /// Milliseconds since the last sample. The time of the sample is read
    /// first: a sample taken between the two reads makes the age negative,
    /// which is a fresh sample, not a stale one.
    fn age_ms(&self) -> i32 {
        let last = self.last_ms.load(Relaxed);
        self.now_ms().wrapping_sub(last) as i32
    }

    /// Whether the line is being watched now.
    fn alive(&self) -> bool {
        self.on
            && self.sampled.load(Relaxed) != 0
            && self.stopped.load(Relaxed) == 0
            && self.inject.load(Relaxed) != INJECT_STALL
            && self.age_ms() <= LASER_WATCH_STALE_MS as i32
    }

    /// For the state machine: whether the line is watched, and whether it
    /// was held high since the last call.
    pub(crate) fn report(&self) -> LaserWatch {
        LaserWatch {
            alive: self.alive(),
            held_on: self.held_on.xchg(0, Relaxed) != 0,
        }
    }

    /// The `pon_laser` file of debugfs.
    pub(crate) fn show(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = if !self.on {
            "off (laser_watch_ms=0): transmission cannot be armed"
        } else if self.alive() {
            "sampling"
        } else {
            "NOT SAMPLING: transmission cannot be armed"
        };
        writeln!(f, "watch: {}", state)?;
        writeln!(
            f,
            "limit: {} ms of the line high, then the port trips (default {} ms)",
            self.limit_ms(),
            LASER_LIMIT_DEFAULT_MS
        )?;
        writeln!(
            f,
            "injection: {}",
            match self.inject.load(Relaxed) {
                INJECT_HIGH => "the line is taken as high",
                INJECT_STALL => "sampling stopped",
                _ => "none",
            }
        )?;
        let samples = self.samples.load(Relaxed);
        let high = self.high.load(Relaxed);
        // In hundredths of a percent, in 32 bits (no 64-bit division here).
        let (mut h, mut n) = (high, samples);
        while h > u32::MAX / 10_000 {
            h >>= 1;
            n >>= 1;
        }
        let per_10k = if n == 0 { 0 } else { h * 10_000 / n };
        writeln!(
            f,
            "samples: {}, high: {} ({}.{:02} %), longest run: {}, current run: {}",
            samples,
            high,
            per_10k / 100,
            per_10k % 100,
            self.longest.load(Relaxed),
            self.run_samples.load(Relaxed)
        )?;
        writeln!(
            f,
            "line now: {}, last sample {} ms ago, runs beyond the limit: {}",
            if self.line.load(Relaxed) != 0 { "high" } else { "low" },
            self.age_ms().max(0),
            self.reports.load(Relaxed)
        )
    }

    /// A command written to the `pon_laser` file of debugfs.
    pub(crate) fn command(&self, reader: &mut UserSliceReader) -> Result {
        let mut text = [0u8; COMMAND_MAX];
        let text = text.get_mut(..reader.len()).ok_or(E2BIG)?;
        reader.read_slice(text)?;
        let text = core::str::from_utf8(text).map_err(|_| EINVAL)?;
        let mut words = text.split_ascii_whitespace();
        match (words.next(), words.next(), words.next()) {
            (Some("inject"), Some(what), None) => {
                let v = match what {
                    "high" => INJECT_HIGH,
                    "stall" => INJECT_STALL,
                    "off" => INJECT_NONE,
                    _ => return Err(EINVAL),
                };
                self.inject.store(v, Relaxed);
                pr_warn!("saturn_ne: pon: laser watch: injection {}\n", what);
                Ok(())
            }
            (Some("limit"), Some(ms), None) => {
                let ms: u32 = ms.parse().map_err(|_| EINVAL)?;
                if ms > LASER_LIMIT_MAX_MS {
                    return Err(ERANGE);
                }
                self.limit_ms.store(ms, Relaxed);
                pr_warn!("saturn_ne: pon: laser watch: limit {} ms\n", ms);
                Ok(())
            }
            _ => Err(EINVAL),
        }
    }
}
