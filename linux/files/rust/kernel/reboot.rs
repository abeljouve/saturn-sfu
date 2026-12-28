// SPDX-License-Identifier: GPL-2.0

//! Notification of a restart, halt or power-off of the machine.
//!
//! For the drivers that must leave their hardware in a known state when the
//! system goes down without unbinding them.
//!
//! C header: [`include/linux/reboot.h`](srctree/include/linux/reboot.h)

use crate::error::to_result;
use crate::prelude::*;
use crate::types::Opaque;

/// What to do when the machine goes down.
pub trait Handler {
    /// The system is about to restart, halt or power off. May sleep.
    fn going_down();
}

/// A reboot notifier.
#[repr(transparent)]
pub struct Notifier {
    block: Opaque<bindings::notifier_block>,
}

// SAFETY: the notifier chain serialises its own use of the block.
unsafe impl Sync for Notifier {}

impl Notifier {
    /// Creates a notifier that calls `T::going_down`.
    ///
    /// Intended to be used from const context only.
    pub const fn const_new<T: Handler>() -> Self {
        let mut block: bindings::notifier_block = pin_init::zeroed();
        block.notifier_call = Some(Self::call::<T>);
        Self {
            block: Opaque::new(block),
        }
    }

    unsafe extern "C" fn call<T: Handler>(
        _block: *mut bindings::notifier_block,
        _event: c_ulong,
        _data: *mut c_void,
    ) -> c_int {
        T::going_down();
        bindings::NOTIFY_DONE as c_int
    }

    /// Registers the notifier.
    pub fn register(&'static self) -> Result<Registration> {
        // SAFETY: the block is static and holds a valid callback.
        to_result(unsafe { bindings::register_reboot_notifier(self.block.get()) })?;
        Ok(Registration { notifier: self })
    }
}

/// A registered [`Notifier`]. Dropping it unregisters the notifier.
pub struct Registration {
    notifier: &'static Notifier,
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: the block was registered by `Notifier::register`.
        unsafe { bindings::unregister_reboot_notifier(self.notifier.block.get()) };
    }
}
