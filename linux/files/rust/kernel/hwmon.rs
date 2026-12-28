// SPDX-License-Identifier: GPL-2.0

//! Hardware monitoring devices.
//!
//! For the drivers of a chip that measures one temperature: the device shows
//! it as `temp1_input`, in millidegrees Celsius.
//!
//! C header: [`include/linux/hwmon.h`](srctree/include/linux/hwmon.h)

use crate::device::{Bound, Device};
use crate::error::{code::EOPNOTSUPP, from_err_ptr};
use crate::prelude::*;
use core::marker::PhantomData;
use core::ptr::NonNull;

/// A sensor that measures one temperature.
pub trait Temperature: Send + Sync {
    /// The temperature now, in millidegrees Celsius. May sleep.
    fn temperature(&self) -> Result<i32>;
}

/// The tables of the hardware monitoring core for a sensor of type `T`.
struct Tables<T: Temperature>(PhantomData<T>);

impl<T: Temperature> Tables<T> {
    const OPS: bindings::hwmon_ops = bindings::hwmon_ops {
        visible: 0o444,
        is_visible: None,
        read: Some(Self::read),
        read_string: None,
        write: None,
    };

    const TEMP_CONFIG: [u32; 2] = [1 << bindings::hwmon_temp_attributes_hwmon_temp_input, 0];

    const TEMP: bindings::hwmon_channel_info = bindings::hwmon_channel_info {
        type_: bindings::hwmon_sensor_types_hwmon_temp,
        config: &Self::TEMP_CONFIG as *const u32,
    };

    const INFO: [*const bindings::hwmon_channel_info; 2] = [&Self::TEMP, core::ptr::null()];

    const CHIP: bindings::hwmon_chip_info = bindings::hwmon_chip_info {
        ops: &Self::OPS,
        info: &Self::INFO as *const *const bindings::hwmon_channel_info,
    };

    /// # Safety
    ///
    /// Called by the hardware monitoring core for a device registered by
    /// [`Registration::new`], with a valid `val`.
    unsafe extern "C" fn read(
        dev: *mut bindings::device,
        type_: bindings::hwmon_sensor_types,
        attr: u32,
        _channel: c_int,
        val: *mut c_long,
    ) -> c_int {
        if type_ != bindings::hwmon_sensor_types_hwmon_temp
            || attr != bindings::hwmon_temp_attributes_hwmon_temp_input
        {
            return EOPNOTSUPP.to_errno();
        }
        // SAFETY: the driver data of the device is the sensor given to
        // `Registration::new`, which outlives the registration; the core
        // calls nothing once the device is unregistered.
        let sensor = unsafe { &*bindings::dev_get_drvdata(dev).cast::<T>() };
        match sensor.temperature() {
            Ok(value) => {
                // SAFETY: `val` is valid for a write, by the contract of the callback.
                unsafe { *val = value as c_long };
                0
            }
            Err(e) => e.to_errno(),
        }
    }
}

/// A registered hardware monitoring device, with its sensor. Dropping it
/// unregisters the device, then drops the sensor.
pub struct Registration<T: Temperature> {
    hwmon: NonNull<bindings::device>,
    _sensor: Pin<KBox<T>>,
}

// SAFETY: the device pointer is only used to unregister the device, and the
// sensor is `Send`.
unsafe impl<T: Temperature> Send for Registration<T> {}
// SAFETY: a shared reference gives access to nothing.
unsafe impl<T: Temperature> Sync for Registration<T> {}

impl<T: Temperature> Registration<T> {
    /// Registers a device named `name` below `parent`, which reads `sensor`.
    ///
    /// The name is the one user space finds the chip by: letters, digits and
    /// underscores.
    pub fn new(parent: &Device<Bound>, name: &'static CStr, sensor: T) -> Result<Self> {
        let sensor = KBox::pin(sensor, GFP_KERNEL)?;
        let data: *const T = &*sensor;
        // SAFETY: `parent` is a bound device, `name` and the tables are
        // static, and `data` points to the sensor, which lives in its box
        // until the device is unregistered, in `drop`.
        let hwmon = from_err_ptr(unsafe {
            bindings::hwmon_device_register_with_info(
                parent.as_raw(),
                name.as_char_ptr(),
                data.cast_mut().cast(),
                &Tables::<T>::CHIP,
                core::ptr::null_mut(),
            )
        })?;
        Ok(Self {
            hwmon: NonNull::new(hwmon).ok_or(EINVAL)?,
            _sensor: sensor,
        })
    }
}

impl<T: Temperature> Drop for Registration<T> {
    fn drop(&mut self) {
        // SAFETY: the device was registered by `new` and not unregistered
        // since. The sensor is dropped after this returns.
        unsafe { bindings::hwmon_device_unregister(self.hwmon.as_ptr()) };
    }
}
