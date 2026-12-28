// SPDX-License-Identifier: GPL-2.0

//! Non-volatile memory providers.
//!
//! For the drivers of a small memory that can only be read, such as a bank
//! of fuses: the memory shows as `/sys/bus/nvmem/devices/<name>/nvmem`,
//! readable by root only.
//!
//! C header: [`include/linux/nvmem-provider.h`](srctree/include/linux/nvmem-provider.h)

use crate::device::{Bound, Device};
use crate::error::from_err_ptr;
use crate::prelude::*;
use core::ptr::NonNull;

/// A memory that can only be read, in words of four bytes.
pub trait ReadOnly: Send + Sync {
    /// Size of the memory in bytes, a multiple of four.
    const SIZE: usize;

    /// Fills `buf` with the bytes at `offset`. The offset and the length are
    /// multiples of four and stay within [`Self::SIZE`]. May sleep.
    fn read(&self, offset: usize, buf: &mut [u8]) -> Result;
}

/// # Safety
///
/// Called by the nvmem core for a device registered by [`Registration::new`],
/// with `val` valid for a write of `bytes` bytes.
unsafe extern "C" fn read<T: ReadOnly>(
    data: *mut c_void,
    offset: c_uint,
    val: *mut c_void,
    bytes: usize,
) -> c_int {
    let offset = offset as usize;
    if offset % 4 != 0 || bytes % 4 != 0 || offset > T::SIZE || bytes > T::SIZE - offset {
        return EINVAL.to_errno();
    }
    // SAFETY: `data` is the memory given to `Registration::new`, which
    // outlives the registration; the core calls nothing once the device is
    // unregistered.
    let memory = unsafe { &*data.cast::<T>() };
    // SAFETY: `val` is valid for a write of `bytes` bytes, by the contract of
    // the callback, and nothing else refers to it during the call.
    let buf = unsafe { core::slice::from_raw_parts_mut(val.cast::<u8>(), bytes) };
    match memory.read(offset, buf) {
        Ok(()) => 0,
        Err(e) => e.to_errno(),
    }
}

/// A registered nvmem device, with its memory. Dropping it unregisters the
/// device, then drops the memory.
pub struct Registration<T: ReadOnly> {
    nvmem: NonNull<bindings::nvmem_device>,
    _memory: Pin<KBox<T>>,
}

// SAFETY: the device pointer is only used to unregister the device, and the
// memory is `Send`.
unsafe impl<T: ReadOnly> Send for Registration<T> {}
// SAFETY: a shared reference gives access to nothing.
unsafe impl<T: ReadOnly> Sync for Registration<T> {}

impl<T: ReadOnly> Registration<T> {
    /// Registers a read-only device named `name` below `parent`, which reads
    /// `memory`. The core gives the device that name, without a number.
    pub fn new(
        parent: &Device<Bound>,
        name: &'static CStr,
        memory: impl PinInit<T, Error>,
    ) -> Result<Self> {
        const { assert!(T::SIZE % 4 == 0 && T::SIZE <= c_int::MAX as usize) };
        let memory = KBox::pin_init(memory, GFP_KERNEL)?;
        let data: *const T = &*memory;
        // SAFETY: every field of `nvmem_config` is an integer, a boolean, an
        // optional callback or a pointer, for which zero is valid and means
        // "not given".
        let mut config: bindings::nvmem_config = unsafe { core::mem::zeroed() };
        config.dev = parent.as_raw();
        config.name = name.as_char_ptr();
        // NVMEM_DEVID_NONE: the name alone.
        config.id = -1;
        config.type_ = bindings::nvmem_type_NVMEM_TYPE_OTP;
        config.read_only = true;
        config.root_only = true;
        config.reg_read = Some(read::<T>);
        config.size = T::SIZE as c_int;
        config.word_size = 4;
        config.stride = 4;
        config.priv_ = data.cast_mut().cast();
        // SAFETY: `parent` is a bound device, `name` is static, the core
        // copies what it keeps of `config`, and `data` points to the memory,
        // which lives in its box until the device is unregistered, in `drop`.
        let nvmem = from_err_ptr(unsafe { bindings::nvmem_register(&config) })?;
        Ok(Self {
            nvmem: NonNull::new(nvmem).ok_or(EINVAL)?,
            _memory: memory,
        })
    }
}

impl<T: ReadOnly> Drop for Registration<T> {
    fn drop(&mut self) {
        // SAFETY: the device was registered by `new` and not unregistered
        // since. The memory is dropped after this returns.
        unsafe { bindings::nvmem_unregister(self.nvmem.as_ptr()) };
    }
}
