// SPDX-License-Identifier: GPL-2.0

//! A periodic timer that schedules NAPI polling.
//!
//! This is what drives a driver that runs without receive interrupts (or as a
//! safety net beside them): a monotonic timer that, at each tick, schedules the
//! device's NAPI context. It is built on the in-kernel high-resolution timer.
//!
//! [`PollOnce`] schedules it once, after a delay the driver gives each time:
//! for a device without an interrupt at the end of a transmission.

use crate::net::napi::Napi;
use crate::prelude::*;
use crate::sync::{Arc, ArcBorrow};
use crate::time::hrtimer::{
    HasHrTimer, HrTimer, HrTimerCallback, HrTimerCallbackContext, HrTimerPointer, HrTimerRestart, RelativeMode,
};
use crate::time::{Delta, Monotonic};
use crate::{bindings, impl_has_hr_timer};
use core::ptr::NonNull;

#[pin_data]
struct PollState {
    #[pin]
    timer: HrTimer<Self>,
    napi: NonNull<bindings::napi_struct>,
    /// `None`: one shot.
    interval: Option<Delta>,
}

// SAFETY: the stored NAPI pointer is only used to schedule polling, which is
// safe from any context; the owning device keeps the context alive while the
// timer runs.
unsafe impl Send for PollState {}
unsafe impl Sync for PollState {}

impl PollState {
    fn new(napi: NonNull<bindings::napi_struct>, interval: Option<Delta>) -> impl PinInit<Self> {
        pin_init!(Self {
            timer <- HrTimer::new(),
            napi,
            interval,
        })
    }
}

impl HrTimerCallback for PollState {
    type Pointer<'a> = Arc<Self>;

    fn run(this: ArcBorrow<'_, Self>, mut ctx: HrTimerCallbackContext<'_, Self>) -> HrTimerRestart {
        let restart = match this.interval {
            // Advance the expiry so the timer re-arms one interval from now;
            // returning Restart without forwarding would fire immediately.
            Some(interval) => {
                ctx.forward_now(interval);
                HrTimerRestart::Restart
            }
            None => HrTimerRestart::NoRestart,
        };
        // SAFETY: the NAPI context is valid while the timer runs.
        unsafe { bindings::napi_schedule(this.napi.as_ptr()) };
        restart
    }
}

impl_has_hr_timer! {
    impl HasHrTimer<Self> for PollState {
        mode: RelativeMode<Monotonic>, field: self.timer
    }
}

/// A running poll timer. Dropping it stops the timer.
pub struct PollTimer {
    _handle: <Arc<PollState> as HrTimerPointer>::TimerHandle,
}

impl PollTimer {
    /// Starts a timer that schedules `napi` every `interval`.
    pub fn start(napi: &Napi, interval: Delta) -> Result<Self> {
        let napi = NonNull::new(napi.raw()).ok_or(EINVAL)?;
        let state = Arc::pin_init(PollState::new(napi, Some(interval)), GFP_KERNEL)?;
        let handle = state.start(interval);
        Ok(PollTimer { _handle: handle })
    }
}

/// A timer that schedules polling once each time it is asked to. Dropping it
/// stops the timer.
pub struct PollOnce {
    handle: <Arc<PollState> as HrTimerPointer>::TimerHandle,
    state: Arc<PollState>,
}

impl PollOnce {
    /// Makes a timer for `napi`, which schedules it a first time after
    /// `delay`.
    pub fn start(napi: &Napi, delay: Delta) -> Result<Self> {
        let napi = NonNull::new(napi.raw()).ok_or(EINVAL)?;
        let state = Arc::pin_init(PollState::new(napi, None), GFP_KERNEL)?;
        let handle = state.clone().start(delay);
        Ok(PollOnce { handle, state })
    }

    /// Schedules polling after `delay`, in place of the time it was going to
    /// be, if it was. From any context but the timer itself.
    pub fn again(&self, delay: Delta) {
        let _ = &self.handle;
        // SAFETY: `state` holds an initialised timer in an `Arc`, which
        // outlives the timer: `handle` cancels it when it is dropped.
        unsafe { <PollState as HasHrTimer<PollState>>::start(Arc::as_ptr(&self.state), delay) };
    }
}
