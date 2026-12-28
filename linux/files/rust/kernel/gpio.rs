// SPDX-License-Identifier: GPL-2.0

//! GPIO lines, consumer side.
//!
//! The minimum a driver needs to own an output line described in the
//! firmware node of one of its ports: get it in a known state, drive it,
//! release it.
//!
//! C header: [`include/linux/gpio/consumer.h`](srctree/include/linux/gpio/consumer.h)

use crate::device::property::FwNode;
use crate::error::{from_err_ptr, code::ENOENT};
use crate::prelude::*;
use core::ptr::NonNull;

/// An output line. Dropping it releases the line.
///
/// # Invariants
///
/// `self.0` is a valid descriptor obtained from `fwnode_gpiod_get_index()`.
pub struct Output(NonNull<bindings::gpio_desc>);

// SAFETY: a descriptor may be used and released from any thread; the GPIO
// core serialises accesses to the line.
unsafe impl Send for Output {}
// SAFETY: as above.
unsafe impl Sync for Output {}

impl Output {
    /// Looks up the line `<con_id>-gpios` of `node` and drives it to
    /// `asserted`, as the logical value: the polarity of the firmware
    /// description applies. Returns `Ok(None)` when the node has no such
    /// line.
    pub fn get_optional(
        node: &FwNode,
        con_id: &CStr,
        asserted: bool,
        label: &CStr,
    ) -> Result<Option<Self>> {
        let flags = if asserted {
            bindings::gpiod_flags_GPIOD_OUT_HIGH
        } else {
            bindings::gpiod_flags_GPIOD_OUT_LOW
        };
        // SAFETY: valid node and NUL-terminated strings; the result is a
        // descriptor or an error pointer.
        let desc = unsafe {
            bindings::fwnode_gpiod_get_index(
                node.as_raw(),
                con_id.as_char_ptr(),
                0,
                flags,
                label.as_char_ptr(),
            )
        };
        match from_err_ptr(desc) {
            Ok(desc) => Ok(NonNull::new(desc).map(Output)),
            Err(e) if e == ENOENT => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Drives the line to its logical value `asserted`. May sleep.
    pub fn set(&self, asserted: bool) {
        // SAFETY: valid descriptor by the invariant.
        unsafe { bindings::gpiod_set_value_cansleep(self.0.as_ptr(), i32::from(asserted)) };
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        // SAFETY: valid descriptor by the invariant, released once.
        unsafe { bindings::gpiod_put(self.0.as_ptr()) };
    }
}
