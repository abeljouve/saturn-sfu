// SPDX-License-Identifier: GPL-2.0

//! NAPI: the receive-side polling context of a network device.
//!
//! A [`Napi`] is embedded in a driver's private data and registered with the
//! device by the [`Registration`](crate::net::dev::Registration). The poll
//! method of [`crate::net::dev::Driver`] runs in its context. The handle is
//! also what the interrupt handler or a timer uses to schedule polling.

use crate::net::skb::SkBuff;
use crate::prelude::*;
use crate::types::Opaque;

/// A NAPI context (`struct napi_struct`).
///
/// # Invariants
///
/// Once registered, the inner `napi_struct` is valid and its `dev` back
/// pointer refers to the owning network device.
#[repr(transparent)]
#[pin_data]
pub struct Napi {
    #[pin]
    inner: Opaque<bindings::napi_struct>,
}

// SAFETY: the NAPI handle is only used to schedule polling and move buffers,
// operations the C side makes safe from the contexts the driver uses them in.
unsafe impl Sync for Napi {}
unsafe impl Send for Napi {}

impl Napi {
    /// Creates a zeroed NAPI context to embed in private data.
    ///
    /// It is initialised when the device registration adds it to the device.
    pub fn new() -> impl PinInit<Self> {
        pin_init!(Self {
            inner <- Opaque::ffi_init(|slot: *mut bindings::napi_struct| {
                // SAFETY: `slot` is valid for one `napi_struct`; starting it
                // zeroed is a sound initial state before `netif_napi_add`.
                unsafe { core::ptr::write_bytes(slot, 0, 1) };
            }),
        })
    }

    pub(crate) fn raw(&self) -> *mut bindings::napi_struct {
        self.inner.get()
    }

    /// Borrows a NAPI context from a raw pointer.
    ///
    /// # Safety
    ///
    /// `ptr` must point at a valid, registered `napi_struct` for `'a`.
    pub(crate) unsafe fn from_raw<'a>(ptr: *mut bindings::napi_struct) -> &'a Self {
        // CAST: transparent wrapper around `napi_struct`.
        unsafe { &*ptr.cast::<Self>() }
    }

    /// Enables polling on this context.
    pub fn enable(&self) {
        // SAFETY: valid registered context by the invariant.
        unsafe { bindings::napi_enable(self.raw()) };
    }

    /// Disables polling on this context, waiting for it to go quiet.
    pub fn disable(&self) {
        // SAFETY: valid registered context by the invariant.
        unsafe { bindings::napi_disable(self.raw()) };
    }

    /// Schedules polling.
    pub fn schedule(&self) {
        // SAFETY: valid registered context by the invariant.
        unsafe { bindings::napi_schedule(self.raw()) };
    }

    /// Marks polling complete after `work_done` packets.
    ///
    /// Returns true if polling was turned off and interrupts may be re-armed.
    pub fn complete_done(&self, work_done: i32) -> bool {
        // SAFETY: valid registered context by the invariant.
        unsafe { bindings::napi_complete_done(self.raw(), work_done) }
    }

    /// Allocates a receive buffer with `len` bytes of room.
    pub fn alloc_skb(&self, len: usize) -> Option<SkBuff> {
        // SAFETY: valid context; the allocation may fail and return null.
        let ptr = unsafe { bindings::napi_alloc_skb(self.raw(), len as u32) };
        if ptr.is_null() {
            None
        } else {
            // SAFETY: non-null, freshly allocated, owned buffer.
            Some(unsafe { SkBuff::from_owned(ptr) })
        }
    }

    /// Allocates a receive buffer with `len` bytes of room, and `front` more
    /// before its data for what is put in front of the frame on its way out.
    pub fn alloc_skb_with_front(&self, len: usize, front: usize) -> Option<SkBuff> {
        let skb = self.alloc_skb(len + front)?;
        // SAFETY: an empty buffer with that much room.
        unsafe { bindings::skb_reserve(skb.as_raw(), front as i32) };
        Some(skb)
    }

    /// Hands a received buffer to the stack. This consumes the buffer.
    pub fn gro_receive(&self, skb: SkBuff) {
        // SAFETY: valid context; `napi_gro_receive` takes ownership of the
        // buffer, which `into_raw` relinquishes.
        unsafe { bindings::napi_gro_receive(self.raw(), skb.into_raw()) };
    }
}
