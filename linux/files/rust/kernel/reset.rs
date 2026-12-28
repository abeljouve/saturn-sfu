// SPDX-License-Identifier: GPL-2.0

//! Reset controllers, consumer side.
//!
//! A thin wrapper over the device-managed reset-control API: enough for a
//! driver to pulse or hold the reset line of its block. The control is owned
//! by the device (obtained through `devm`), so this handle does not release it
//! on drop.
//!
//! C header: [`include/linux/reset.h`](srctree/include/linux/reset.h).

use crate::{bindings, device, error::*, prelude::*};
use core::ptr::NonNull;

/// A handle to one reset line of a device.
///
/// # Invariants
///
/// `self.0` is a valid `reset_control` owned by the device it came from.
pub struct Reset(NonNull<bindings::reset_control>);

// SAFETY: the reset-control API is safe to call from any thread.
unsafe impl Send for Reset {}
unsafe impl Sync for Reset {}

impl Reset {
    /// Gets the optional exclusive reset line `id` (or the only one, for
    /// `None`) of `dev`.
    ///
    /// Returns `Ok(None)` when the device has no such reset.
    pub fn get_optional(dev: &device::Device, id: Option<&CStr>) -> Result<Option<Self>> {
        let id = id.map_or(core::ptr::null(), |s| s.as_char_ptr());
        // SAFETY: valid device; `id` is null or a valid C string. The call
        // returns null when absent or an error pointer on failure.
        let rstc =
            unsafe { bindings::reset_control_get_optional_exclusive(dev.as_raw(), id) };
        let rstc = from_err_ptr(rstc)?;
        Ok(NonNull::new(rstc).map(Reset))
    }

    /// Asserts (holds) the reset.
    pub fn assert(&self) -> Result {
        // SAFETY: valid reset control by the invariant.
        to_result(unsafe { bindings::reset_control_assert(self.0.as_ptr()) })
    }

    /// Deasserts (releases) the reset.
    pub fn deassert(&self) -> Result {
        // SAFETY: valid reset control by the invariant.
        to_result(unsafe { bindings::reset_control_deassert(self.0.as_ptr()) })
    }
}
