// SPDX-License-Identifier: GPL-2.0

//! A DMA buffer owned by a network driver.
//!
//! Two kinds: coherent memory, which the driver and the device may touch at
//! any time and which some architectures only reach without the cache, for
//! rings and descriptor FIFOs; and cached memory with an explicit hand-over
//! in one direction, for frame data, which is what makes copying a frame
//! cheap where coherent memory is uncached.
//!
//! Rings, descriptor FIFOs and bounce buffers of a network device live as long
//! as the device's private data, which sits inside the C `net_device` and has
//! no lifetime parameter. [`DmaBuf`] therefore keeps a reference to the device
//! it was allocated for instead of borrowing it, and frees the memory when it
//! is dropped. The driver must drop it before the device is unbound, which the
//! network device registration guarantees for anything stored in the private
//! data.
//!
//! All accessors are bounds-checked and take `&self`: the memory is shared
//! with the hardware, so the driver, not the type system, orders the accesses.

use crate::{bindings, device, error::*, prelude::*, sync::aref::ARef};
use core::ptr::NonNull;

/// How the memory of a [`DmaBuf`] is shared with the device.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// `dma_alloc_coherent()`.
    Coherent,
    /// `dma_alloc_noncoherent()`, the device reads what the driver wrote.
    ToDevice,
    /// `dma_alloc_noncoherent()`, the driver reads what the device wrote.
    FromDevice,
}

/// A zeroed DMA allocation.
///
/// # Invariants
///
/// `cpu` points at `size` bytes obtained for `dev` from the allocator `kind`
/// names, with bus address `dma`, until the value is dropped.
pub struct DmaBuf {
    dev: ARef<device::Device>,
    cpu: NonNull<u8>,
    dma: bindings::dma_addr_t,
    size: usize,
    kind: Kind,
}

// SAFETY: the buffer is plain memory; accesses are raw copies.
unsafe impl Send for DmaBuf {}
// SAFETY: as above; concurrent accesses are ordered by the driver's protocol
// with the hardware and never create references to the memory.
unsafe impl Sync for DmaBuf {}

impl DmaBuf {
    /// Allocates `size` zeroed bytes for `dev`.
    pub fn alloc(dev: &device::Device, size: usize) -> Result<Self> {
        let mut dma: bindings::dma_addr_t = 0;
        // SAFETY: valid device; `dma` is a valid out pointer.
        let cpu = unsafe { bindings::net_dma_alloc(dev.as_raw(), size, &mut dma) };
        let cpu = NonNull::new(cpu.cast::<u8>()).ok_or(ENOMEM)?;
        // SAFETY: `cpu` is valid for `size` bytes.
        unsafe { bindings::net_dma_zero(cpu.as_ptr().cast(), size) };
        Ok(Self {
            dev: dev.into(),
            cpu,
            dma,
            size,
            kind: Kind::Coherent,
        })
    }

    /// Allocates `size` bytes of cached memory for `dev`, for frame data that
    /// goes to the device (`to_device`) or comes from it.
    ///
    /// The device owns the buffer from here on. The driver hands a range
    /// over with [`DmaBuf::sync_for_device`] after it wrote it, or once it
    /// has read it and before the device may write there again, and takes
    /// it with [`DmaBuf::sync_for_cpu`] before it reads what the device
    /// wrote.
    pub fn alloc_cached(dev: &device::Device, size: usize, to_device: bool) -> Result<Self> {
        let mut dma: bindings::dma_addr_t = 0;
        // SAFETY: valid device; `dma` is a valid out pointer.
        let cpu =
            unsafe { bindings::net_dma_alloc_cached(dev.as_raw(), size, &mut dma, to_device) };
        let cpu = NonNull::new(cpu.cast::<u8>()).ok_or(ENOMEM)?;
        // SAFETY: `cpu` is valid for `size` bytes.
        unsafe { bindings::net_dma_zero(cpu.as_ptr().cast(), size) };
        let buf = Self {
            dev: dev.into(),
            cpu,
            dma,
            size,
            kind: if to_device {
                Kind::ToDevice
            } else {
                Kind::FromDevice
            },
        };
        buf.sync_for_device(0, size)?;
        Ok(buf)
    }

    /// Hands `len` bytes at `offset` over to the device. Nothing to do for
    /// coherent memory.
    pub fn sync_for_device(&self, offset: usize, len: usize) -> Result {
        self.check(offset, len)?;
        if self.kind != Kind::Coherent && len > 0 {
            // SAFETY: a live mapping of `dev` by the invariant, in bounds by
            // the check above.
            unsafe {
                bindings::net_dma_sync_for_device(
                    self.dev.as_raw(),
                    self.dma + offset as bindings::dma_addr_t,
                    len,
                    self.kind == Kind::ToDevice,
                )
            };
        }
        Ok(())
    }

    /// Takes `len` bytes at `offset` back from the device. Nothing to do for
    /// coherent memory.
    pub fn sync_for_cpu(&self, offset: usize, len: usize) -> Result {
        self.check(offset, len)?;
        if self.kind != Kind::Coherent && len > 0 {
            // SAFETY: as in `sync_for_device`.
            unsafe {
                bindings::net_dma_sync_for_cpu(
                    self.dev.as_raw(),
                    self.dma + offset as bindings::dma_addr_t,
                    len,
                    self.kind == Kind::ToDevice,
                )
            };
        }
        Ok(())
    }

    /// The size of the buffer, in bytes.
    pub fn size(&self) -> usize {
        self.size
    }

    /// The bus address of byte `offset`, for a device with 32-bit addressing.
    pub fn dma_addr32(&self, offset: usize) -> Result<u32> {
        if offset >= self.size {
            return Err(EINVAL);
        }
        u32::try_from(self.dma + offset as bindings::dma_addr_t).map_err(|_| ERANGE)
    }

    /// The offset in the buffer of bus address `addr`, if it falls inside.
    pub fn offset_of(&self, addr: u32) -> Option<usize> {
        let addr = addr as bindings::dma_addr_t;
        if addr >= self.dma && addr - self.dma < self.size as bindings::dma_addr_t {
            Some((addr - self.dma) as usize)
        } else {
            None
        }
    }

    fn check(&self, offset: usize, len: usize) -> Result {
        match offset.checked_add(len) {
            Some(end) if end <= self.size => Ok(()),
            _ => Err(EINVAL),
        }
    }

    /// Reads the little-endian word at `offset`.
    pub fn read32(&self, offset: usize) -> Result<u32> {
        self.check(offset, 4)?;
        let mut b = [0u8; 4];
        // SAFETY: in bounds by the check above; `b` is four writable bytes.
        unsafe {
            bindings::net_dma_copy(
                b.as_mut_ptr().cast(),
                self.cpu.as_ptr().add(offset).cast(),
                4,
            )
        };
        Ok(u32::from_le_bytes(b))
    }

    /// Writes the little-endian word `value` at `offset`.
    pub fn write32(&self, value: u32, offset: usize) -> Result {
        self.check(offset, 4)?;
        let b = value.to_le_bytes();
        // SAFETY: in bounds by the check above.
        unsafe {
            bindings::net_dma_copy(self.cpu.as_ptr().add(offset).cast(), b.as_ptr().cast(), 4)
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

    /// Copies `src` into the buffer at `offset`.
    pub fn copy_from(&self, offset: usize, src: &[u8]) -> Result {
        self.check(offset, src.len())?;
        // SAFETY: in bounds by the check above.
        unsafe {
            bindings::net_dma_copy(
                self.cpu.as_ptr().add(offset).cast(),
                src.as_ptr().cast(),
                src.len(),
            )
        };
        Ok(())
    }

    /// Zeroes `len` bytes at `offset`.
    pub fn zero(&self, offset: usize, len: usize) -> Result {
        self.check(offset, len)?;
        // SAFETY: in bounds by the check above.
        unsafe { bindings::net_dma_zero(self.cpu.as_ptr().add(offset).cast(), len) };
        Ok(())
    }

    /// Copies `len` bytes of a socket buffer, from `skb_offset`, into the
    /// buffer at `offset`.
    pub fn copy_from_skb(
        &self,
        offset: usize,
        skb: &crate::net::skb::SkBuffRef,
        skb_offset: u32,
        len: usize,
    ) -> Result {
        self.check(offset, len)?;
        // SAFETY: the destination is in bounds by the check above; the C
        // function checks the source range against the socket buffer.
        to_result(unsafe {
            bindings::skb_copy_bits(
                skb.as_raw(),
                skb_offset as i32,
                self.cpu.as_ptr().add(offset).cast(),
                len as i32,
            )
        })
    }
}

impl Drop for DmaBuf {
    fn drop(&mut self) {
        // SAFETY: by the invariant this is a live allocation of `dev`, from
        // the allocator `kind` names.
        unsafe {
            match self.kind {
                Kind::Coherent => bindings::net_dma_free(
                    self.dev.as_raw(),
                    self.size,
                    self.cpu.as_ptr().cast(),
                    self.dma,
                ),
                kind => bindings::net_dma_free_cached(
                    self.dev.as_raw(),
                    self.size,
                    self.cpu.as_ptr().cast(),
                    self.dma,
                    kind == Kind::ToDevice,
                ),
            }
        };
    }
}
