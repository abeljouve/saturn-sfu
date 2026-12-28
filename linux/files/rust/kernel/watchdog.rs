// SPDX-License-Identifier: GPL-2.0

//! Watchdog devices.
//!
//! For the drivers of a watchdog that counts down in seconds and is fed by a
//! ping: the device shows as `/dev/watchdogN`, and as `/dev/watchdog` when it
//! is the first one.
//!
//! C header: [`include/linux/watchdog.h`](srctree/include/linux/watchdog.h)

use crate::device::{Bound, Device};
use crate::error::to_result;
use crate::prelude::*;
use crate::types::Opaque;
use core::marker::{PhantomData, PhantomPinned};

/// A watchdog.
pub trait Watchdog: Send + Sync {
    /// Name of the watchdog, shown to user space; at most 31 bytes.
    const IDENTITY: &'static [u8];
    /// Shortest timeout, in seconds.
    const MIN_TIMEOUT: u32;
    /// Longest timeout, in seconds.
    const MAX_TIMEOUT: u32;

    /// Starts the watchdog with a timeout of `timeout` seconds.
    fn start(&self, timeout: u32) -> Result;
    /// Stops the watchdog.
    fn stop(&self) -> Result;
    /// Restarts the countdown.
    fn ping(&self) -> Result;
    /// Sets the timeout to `timeout` seconds, running or not.
    fn set_timeout(&self, timeout: u32) -> Result;
}

/// The tables of the watchdog core for a watchdog of type `T`.
struct Tables<T: Watchdog>(PhantomData<T>);

impl<T: Watchdog> Tables<T> {
    const INFO: bindings::watchdog_info = bindings::watchdog_info {
        options: bindings::WDIOF_SETTIMEOUT
            | bindings::WDIOF_KEEPALIVEPING
            | bindings::WDIOF_MAGICCLOSE,
        firmware_version: 0,
        identity: Self::identity(),
    };

    const OPS: bindings::watchdog_ops = bindings::watchdog_ops {
        owner: core::ptr::null_mut(),
        start: Some(Self::start),
        stop: Some(Self::stop),
        ping: Some(Self::ping),
        status: None,
        set_timeout: Some(Self::set_timeout),
        set_pretimeout: None,
        get_timeleft: None,
        restart: None,
        ioctl: None,
    };

    const fn identity() -> [u8; 32] {
        assert!(T::IDENTITY.len() < 32);
        let mut identity = [0u8; 32];
        let mut i = 0;
        while i < T::IDENTITY.len() {
            identity[i] = T::IDENTITY[i];
            i += 1;
        }
        identity
    }

    /// # Safety
    ///
    /// `wdd` is a device registered by [`Registration::new`].
    unsafe fn data<'a>(wdd: *mut bindings::watchdog_device) -> &'a T {
        // SAFETY: the driver data of the device is the watchdog given to
        // `Registration::new`, which outlives the registration; the core
        // calls nothing once the device is unregistered.
        unsafe { &*(*wdd).driver_data.cast::<T>() }
    }

    /// # Safety
    ///
    /// Called by the watchdog core for a device registered by
    /// [`Registration::new`].
    unsafe extern "C" fn start(wdd: *mut bindings::watchdog_device) -> c_int {
        // SAFETY: by the contract of the callback.
        let (data, timeout) = unsafe { (Self::data(wdd), (*wdd).timeout) };
        match data.start(timeout) {
            Ok(()) => 0,
            Err(e) => e.to_errno(),
        }
    }

    /// # Safety
    ///
    /// As for [`Self::start`].
    unsafe extern "C" fn stop(wdd: *mut bindings::watchdog_device) -> c_int {
        // SAFETY: by the contract of the callback.
        match unsafe { Self::data(wdd) }.stop() {
            Ok(()) => 0,
            Err(e) => e.to_errno(),
        }
    }

    /// # Safety
    ///
    /// As for [`Self::start`].
    unsafe extern "C" fn ping(wdd: *mut bindings::watchdog_device) -> c_int {
        // SAFETY: by the contract of the callback.
        match unsafe { Self::data(wdd) }.ping() {
            Ok(()) => 0,
            Err(e) => e.to_errno(),
        }
    }

    /// # Safety
    ///
    /// As for [`Self::start`]; the core holds the lock of the device.
    unsafe extern "C" fn set_timeout(
        wdd: *mut bindings::watchdog_device,
        timeout: c_uint,
    ) -> c_int {
        // SAFETY: by the contract of the callback.
        match unsafe { Self::data(wdd) }.set_timeout(timeout) {
            Ok(()) => {
                // SAFETY: the core holds the lock of the device during the
                // call, and the timeout is the driver's to record.
                unsafe { (*wdd).timeout = timeout };
                0
            }
            Err(e) => e.to_errno(),
        }
    }
}

#[pin_data]
struct Inner<T: Watchdog> {
    wdd: Opaque<bindings::watchdog_device>,
    data: T,
    #[pin]
    _pin: PhantomPinned,
}

/// A registered watchdog device, with its watchdog. Dropping it unregisters
/// the device, then drops the watchdog.
pub struct Registration<T: Watchdog> {
    inner: Pin<KBox<Inner<T>>>,
}

// SAFETY: the device is only used to unregister it, and the watchdog is
// `Send`.
unsafe impl<T: Watchdog> Send for Registration<T> {}
// SAFETY: a shared reference gives access to nothing.
unsafe impl<T: Watchdog> Sync for Registration<T> {}

impl<T: Watchdog> Registration<T> {
    /// Registers a watchdog device below `parent`, which drives `data`, with
    /// a timeout of `timeout` seconds. `running` tells the core that the
    /// hardware already counts down, armed before the kernel: the core then
    /// feeds it until user space opens the device.
    pub fn new(parent: &Device<Bound>, data: T, timeout: u32, running: bool) -> Result<Self> {
        const {
            assert!(T::MIN_TIMEOUT >= 1 && T::MIN_TIMEOUT <= T::MAX_TIMEOUT);
        }
        if timeout < T::MIN_TIMEOUT || timeout > T::MAX_TIMEOUT {
            return Err(EINVAL);
        }
        let inner = KBox::pin_init(
            pin_init!(Inner {
                wdd: Opaque::zeroed(),
                data,
                _pin: PhantomPinned,
            }),
            GFP_KERNEL,
        )?;
        let wdd = inner.wdd.get();
        let mut status = 0;
        if running {
            status |= 1 << bindings::WDOG_HW_RUNNING;
        }
        if cfg!(CONFIG_WATCHDOG_NOWAYOUT) {
            status |= 1 << bindings::WDOG_NO_WAY_OUT;
        }
        // SAFETY: `wdd` is zeroed, valid and pinned in its box, which lives
        // until the device is unregistered, in `drop`; zero is valid for the
        // fields not set here. The tables are static, `parent` is bound, and
        // the driver data points to the watchdog, in the same box.
        to_result(unsafe {
            (*wdd).parent = parent.as_raw();
            (*wdd).info = &Tables::<T>::INFO;
            (*wdd).ops = &Tables::<T>::OPS;
            (*wdd).timeout = timeout;
            (*wdd).min_timeout = T::MIN_TIMEOUT;
            (*wdd).max_timeout = T::MAX_TIMEOUT;
            (*wdd).status = status;
            (*wdd).driver_data = (&inner.data as *const T).cast_mut().cast();
            bindings::watchdog_register_device(wdd)
        })?;
        Ok(Self { inner })
    }
}

impl<T: Watchdog> Drop for Registration<T> {
    fn drop(&mut self) {
        // SAFETY: the device was registered by `new` and not unregistered
        // since. The watchdog is dropped after this returns.
        unsafe { bindings::watchdog_unregister_device(self.inner.wdd.get()) };
    }
}
