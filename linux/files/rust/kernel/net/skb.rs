// SPDX-License-Identifier: GPL-2.0

//! Socket buffers (`struct sk_buff`), the part a simple MAC driver needs.
//!
//! This is deliberately narrow: enough to receive frames into a freshly
//! allocated buffer and to read the bytes of a buffer handed to transmit. It
//! does not model the fast path, cloning, fragments or the many header
//! offsets; richer uses are out of scope here, as they are for the netlink
//! socket buffer wrapper.
//!
//! An [`SkBuff`] created by [`crate::net::napi::Napi::alloc_skb`] is owned:
//! dropping it frees the buffer. Handing it to the stack with
//! [`crate::net::napi::Napi::gro_receive`] consumes it. A buffer the stack
//! hands to a transmit callback is borrowed ([`SkBuffRef`]) and must not be
//! freed by the driver.

use crate::net::dev::Device;
use crate::prelude::*;
use core::ptr::NonNull;

/// An owned socket buffer, typically allocated on the receive path.
///
/// # Invariants
///
/// `self.0` owns a valid `struct sk_buff` until the value is consumed.
pub struct SkBuff(NonNull<bindings::sk_buff>);

// SAFETY: ownership of an unsubmitted `sk_buff` may move between threads.
unsafe impl Send for SkBuff {}

impl SkBuff {
    /// Builds an owned buffer from a raw, owned pointer.
    ///
    /// # Safety
    ///
    /// `ptr` must be non-null and own a valid `struct sk_buff`.
    pub(crate) unsafe fn from_owned(ptr: *mut bindings::sk_buff) -> Self {
        // SAFETY: guaranteed non-null and owned by the caller.
        Self(unsafe { NonNull::new_unchecked(ptr) })
    }

    pub(crate) fn as_raw(&self) -> *mut bindings::sk_buff {
        self.0.as_ptr()
    }

    /// Consumes the value without running its destructor, returning the raw
    /// pointer for a C function that takes ownership.
    pub(crate) fn into_raw(self) -> *mut bindings::sk_buff {
        let ptr = self.0.as_ptr();
        core::mem::forget(self);
        ptr
    }

    /// A borrowed view, for reading the buffer's bytes and length.
    pub fn as_ref(&self) -> &SkBuffRef {
        // SAFETY: the owned buffer is valid for the borrow.
        unsafe { SkBuffRef::from_raw(self.as_raw()) }
    }

    /// Consumes the buffer on the transmit success path (counts as delivered,
    /// not dropped).
    pub fn consume(self) {
        // SAFETY: owns a valid, unconsumed buffer; relinquished by `into_raw`.
        unsafe { bindings::dev_consume_skb_any(self.into_raw()) };
    }

    /// Extends the buffer by `len` bytes and returns the new region as a
    /// writable slice for the driver to fill.
    pub fn put(&mut self, len: usize) -> &mut [u8] {
        // SAFETY: the buffer is valid and has room (the caller allocated at
        // least `len` bytes of tailroom); `skb_put` returns a pointer to the
        // `len`-byte region it just reserved.
        let p = unsafe { bindings::skb_put(self.as_raw(), len as u32) };
        // SAFETY: `p` points at `len` valid, writable, driver-owned bytes.
        unsafe { core::slice::from_raw_parts_mut(p.cast::<u8>(), len) }
    }

    /// Classifies the frame and sets its protocol, as the receive path must do
    /// before handing the buffer to the stack.
    pub fn eth_type_trans(&mut self, dev: &Device) {
        // SAFETY: the buffer and the device are valid; `eth_type_trans` pulls
        // the Ethernet header and returns the protocol to record.
        let proto = unsafe { bindings::eth_type_trans(self.as_raw(), dev.as_raw()) };
        // SAFETY: valid buffer.
        unsafe { bindings::skb_set_protocol(self.as_raw(), proto) };
    }
}

impl Drop for SkBuff {
    fn drop(&mut self) {
        // SAFETY: by the invariant this owns a valid, unconsumed buffer; the
        // helper frees it safely from any context.
        unsafe { bindings::dev_kfree_skb_any(self.0.as_ptr()) };
    }
}

/// A borrowed view of a socket buffer the stack still owns (transmit path).
///
/// # Invariants
///
/// `self.0` is a valid `struct sk_buff` for the lifetime of the borrow.
#[repr(transparent)]
pub struct SkBuffRef(bindings::sk_buff);

impl SkBuffRef {
    /// Creates a borrowed view from a raw pointer.
    ///
    /// # Safety
    ///
    /// `ptr` must point at a valid `struct sk_buff` for the duration of `'a`.
    pub(crate) unsafe fn from_raw<'a>(ptr: *mut bindings::sk_buff) -> &'a Self {
        // CAST: transparent wrapper around `sk_buff`.
        unsafe { &*ptr.cast::<Self>() }
    }

    pub(crate) fn as_raw(&self) -> *mut bindings::sk_buff {
        core::ptr::from_ref(&self.0).cast_mut()
    }

    /// The length of the buffer's data, in bytes.
    pub fn len(&self) -> u32 {
        // SAFETY: valid buffer by the invariant.
        unsafe { bindings::skb_len(self.as_raw()) }
    }

    /// Whether the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Copies `dst.len()` bytes starting at `offset` into `dst`.
    ///
    /// Returns an error if the range is not fully within the buffer.
    pub fn copy_to_slice(&self, offset: u32, dst: &mut [u8]) -> Result {
        // SAFETY: `dst` is writable for `dst.len()` bytes and the C function
        // reads only within the buffer, reporting an out-of-range copy.
        let ret = unsafe {
            bindings::skb_copy_bits(
                self.as_raw(),
                offset as i32,
                dst.as_mut_ptr().cast(),
                dst.len() as i32,
            )
        };
        crate::error::to_result(ret)
    }
}
