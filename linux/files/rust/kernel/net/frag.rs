// SPDX-License-Identifier: GPL-2.0

//! Receive buffers that change hands: page fragments the device fills and the
//! stack keeps.
//!
//! A driver that copies what it receives can work with one
//! [`DmaBuf`](crate::net::dmabuf::DmaBuf). One that gives the stack the memory
//! the device wrote needs a new buffer for each one it gives away. A
//! [`FragPool`] allocates them one by one, all of one size, and knows which
//! ones the device holds: an address the device reports is only taken for a
//! buffer when it is one that was lent to it.
//!
//! A buffer is a [`Frag`] while the driver holds it. [`FragPool::lend`] turns
//! it into a bus address for the device, [`FragPool::take`] turns that address
//! back into the buffer, and [`Frag::attach`] gives it to a socket buffer.

use crate::net::skb::SkBuff;
use crate::prelude::*;
use crate::sync::{aref::ARef, new_spinlock_irq, SpinLockIrq};
use crate::{bindings, device};
use core::ptr::NonNull;

/// One buffer in the hands of the device.
#[derive(Clone, Copy)]
struct Lent {
    dma: u32,
    cpu: *mut u8,
}

/// No buffer. The bus address of a page fragment is never 0.
const EMPTY: Lent = Lent {
    dma: 0,
    cpu: core::ptr::null_mut(),
};

/// The buffers the device holds, by bus address: open addressing, at most
/// half full.
struct Table {
    slots: KVec<Lent>,
    used: usize,
}

// SAFETY: the pointers are page fragments the table owns; they are tied to no
// thread.
unsafe impl Send for Table {}

impl Table {
    fn home(&self, dma: u32) -> usize {
        // Buffers are at least 128 bytes apart. The high bits of the product
        // are the ones that depend on the whole key.
        let h = (dma >> 7).wrapping_mul(0x9e37_79b1) >> 16;
        h as usize & (self.slots.len() - 1)
    }

    fn insert(&mut self, b: Lent) -> Result {
        if b.dma == 0 || self.used >= self.slots.len() / 2 {
            return Err(ENOSPC);
        }
        let mask = self.slots.len() - 1;
        let mut i = self.home(b.dma);
        while self.slots[i].dma != 0 {
            if self.slots[i].dma == b.dma {
                return Err(EEXIST);
            }
            i = (i + 1) & mask;
        }
        self.slots[i] = b;
        self.used += 1;
        Ok(())
    }

    fn remove(&mut self, dma: u32) -> Option<Lent> {
        if dma == 0 {
            return None;
        }
        let mask = self.slots.len() - 1;
        let mut i = self.home(dma);
        while self.slots[i].dma != dma {
            if self.slots[i].dma == 0 {
                return None;
            }
            i = (i + 1) & mask;
        }
        let found = self.slots[i];
        self.used -= 1;
        // Close the gap: whatever follows and may sit at or before it moves
        // back, so that no search stops short.
        let mut gap = i;
        let mut j = (i + 1) & mask;
        while self.slots[j].dma != 0 {
            let home = self.home(self.slots[j].dma);
            if (j.wrapping_sub(home) & mask) >= (j.wrapping_sub(gap) & mask) {
                self.slots[gap] = self.slots[j];
                gap = j;
            }
            j = (j + 1) & mask;
        }
        self.slots[gap] = EMPTY;
        Some(found)
    }
}

/// Receive buffers of one size for one device.
#[pin_data(PinnedDrop)]
pub struct FragPool {
    dev: ARef<device::Device>,
    size: usize,
    align: usize,
    #[pin]
    table: SpinLockIrq<Table>,
}

impl FragPool {
    /// Prepares a pool of buffers of `size` bytes, aligned on `align`, a power
    /// of two of 128 or more, of which the device holds at most `lent`.
    pub fn new(
        dev: &device::Device,
        size: usize,
        align: usize,
        lent: usize,
    ) -> Result<impl PinInit<Self>> {
        if !align.is_power_of_two() || align < 128 || size == 0 || lent == 0 {
            return Err(EINVAL);
        }
        let slots = KVec::from_elem(EMPTY, (2 * lent).next_power_of_two(), GFP_KERNEL)?;
        let dev: ARef<device::Device> = dev.into();
        Ok(pin_init!(Self {
            dev,
            size,
            align,
            table <- new_spinlock_irq!(Table { slots, used: 0 }),
        }))
    }

    /// The size of a buffer, in bytes.
    pub fn size(&self) -> usize {
        self.size
    }

    /// Allocates a buffer the device may write. Does not sleep. Not for hard
    /// interrupt context.
    pub fn alloc(&self) -> Result<Frag<'_>> {
        let mut dma: bindings::dma_addr_t = 0;
        // SAFETY: valid device; `dma` is a valid out pointer.
        let cpu = unsafe {
            bindings::net_frag_alloc(self.dev.as_raw(), self.size, self.align as u32, &mut dma)
        };
        let cpu = NonNull::new(cpu.cast::<u8>()).ok_or(ENOMEM)?;
        // INVARIANT: a fragment of `size` bytes that was just mapped.
        let frag = Frag {
            pool: self,
            cpu,
            dma,
        };
        u32::try_from(dma).map_err(|_| ERANGE)?;
        Ok(frag)
    }

    /// Lends a buffer to the device: gives the bus address to write to it.
    /// Whatever the driver read of the buffer was handed back before
    /// ([`Frag::sync_for_device`]).
    pub fn lend(&self, frag: Frag<'_>) -> Result<u32> {
        if !core::ptr::eq(self, frag.pool) {
            return Err(EINVAL);
        }
        let dma = frag.dma as u32;
        self.table.lock().insert(Lent {
            dma,
            cpu: frag.cpu.as_ptr(),
        })?;
        // The table owns it now.
        core::mem::forget(frag);
        Ok(dma)
    }

    /// Takes back the buffer at bus address `dma`, if the device had it.
    pub fn take(&self, dma: u32) -> Option<Frag<'_>> {
        let b = self.table.lock().remove(dma)?;
        // INVARIANT: the table only holds what `lend` was given.
        Some(Frag {
            pool: self,
            cpu: NonNull::new(b.cpu)?,
            dma: b.dma.into(),
        })
    }
}

#[pinned_drop]
impl PinnedDrop for FragPool {
    fn drop(self: Pin<&mut Self>) {
        // The device was stopped before: nothing writes to these any more.
        let t = self.table.lock();
        for b in t.slots.iter().filter(|b| b.dma != 0) {
            // SAFETY: a mapped fragment of `size` bytes the table owns.
            unsafe {
                bindings::net_frag_unmap(self.dev.as_raw(), b.dma.into(), self.size);
                bindings::skb_free_frag(b.cpu.cast());
            }
        }
    }
}

/// A receive buffer in the hands of the driver. Freed when dropped.
///
/// # Invariants
///
/// `cpu` is a page fragment of the size of `pool`, mapped for its device at
/// `dma`, with one reference to its page that this value owns.
pub struct Frag<'a> {
    pool: &'a FragPool,
    cpu: NonNull<u8>,
    dma: bindings::dma_addr_t,
}

impl Frag<'_> {
    fn check(&self, offset: usize, len: usize) -> Result {
        match offset.checked_add(len) {
            Some(end) if end <= self.pool.size => Ok(()),
            _ => Err(EINVAL),
        }
    }

    /// Takes `len` bytes at `offset` back from the device, before a read.
    pub fn sync_for_cpu(&self, offset: usize, len: usize) -> Result {
        self.check(offset, len)?;
        if len == 0 {
            return Ok(());
        }
        // SAFETY: a live mapping by the invariant, in bounds.
        unsafe {
            bindings::net_dma_sync_for_cpu(
                self.pool.dev.as_raw(),
                self.dma + offset as bindings::dma_addr_t,
                len,
                false,
            )
        };
        Ok(())
    }

    /// Hands `len` bytes at `offset`, which were read, over to the device.
    pub fn sync_for_device(&self, offset: usize, len: usize) -> Result {
        self.check(offset, len)?;
        if len == 0 {
            return Ok(());
        }
        // SAFETY: as in `sync_for_cpu`.
        unsafe {
            bindings::net_dma_sync_for_device(
                self.pool.dev.as_raw(),
                self.dma + offset as bindings::dma_addr_t,
                len,
                false,
            )
        };
        Ok(())
    }

    /// Copies `dst.len()` bytes starting at `offset` out of the buffer.
    pub fn copy_to(&self, offset: usize, dst: &mut [u8]) -> Result {
        self.check(offset, dst.len())?;
        // SAFETY: in bounds by the check above; `dst` is writable.
        unsafe {
            bindings::net_dma_copy(
                dst.as_mut_ptr().cast(),
                self.cpu.as_ptr().add(offset).cast(),
                dst.len(),
            )
        };
        Ok(())
    }

    /// Gives the buffer to `skb`, whose data goes on with the `len` bytes at
    /// `offset`. The range was taken back from the device before.
    pub fn attach(self, skb: &mut SkBuff, offset: usize, len: usize) -> Result {
        self.check(offset, len)?;
        // SAFETY: a mapped fragment, in bounds, whose reference goes to the
        // socket buffer when the function returns true.
        let taken = unsafe {
            bindings::net_frag_unmap_attach(
                self.pool.dev.as_raw(),
                skb.as_raw(),
                self.cpu.as_ptr().cast(),
                self.dma,
                self.pool.size,
                offset,
                len,
            )
        };
        if !taken {
            return Err(ENOSPC);
        }
        core::mem::forget(self);
        Ok(())
    }
}

impl Drop for Frag<'_> {
    fn drop(&mut self) {
        // SAFETY: a mapped fragment this value owns.
        unsafe {
            bindings::net_frag_unmap(self.pool.dev.as_raw(), self.dma, self.pool.size);
            bindings::skb_free_frag(self.cpu.as_ptr().cast());
        }
    }
}
