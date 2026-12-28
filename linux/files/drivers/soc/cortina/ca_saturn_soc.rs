// SPDX-License-Identifier: GPL-2.0-or-later

//! SoC identification and die temperature for the Cortina Access Saturn SFU
//! (CA8271x).
//!
//! Rust counterpart of `ca-saturn-soc.c`: a platform driver that maps the SoC
//! control block and reports the chip identification register (only one of
//! the two is built). With hardware monitoring in the kernel it also starts
//! the temperature sensor of the die, which lives in the same block, and
//! shows it as the `temp1_input` of a monitoring device.
//!
//! The sensor converts by itself once it is out of reset and gives degrees
//! Celsius, in a signed fixed-point word with ten fractional bits. Its two
//! calibration words are not documented; the ones written here are those the
//! vendor driver programs, and with the reset values the sensor of a board
//! reads about ten degrees higher.
//!
//! With nvmem in the kernel it also shows the fuses of the block, read only,
//! as the nvmem device `ca8271-efuse`: 16 words, each the OR of a group and of
//! the group that duplicates it. The controller programs a fuse, for good,
//! when bit 11 of its command is set, and nothing else guards it: the driver
//! only ever writes a read command or zero.

use kernel::{
    device::Core,
    io::{mem::IoMem, Io},
    of, platform,
    prelude::*,
};

/// Chip identification register of the SoC control block.
const SOC_JTAG_ID: usize = 0x00;

/// Calibration words of the temperature sensor.
const TMS_REG_A: usize = 0x17c;
const TMS_REG_B: usize = 0x180;
/// Control of the sensor.
const TMS_REG_C: usize = 0x184;
/// The temperature: bits 18:0, signed, in 1/1024 degree Celsius.
const TMS_TEMP_DATA: usize = 0x188;

/// Command of the fuse controller.
const FUSE_CONTROL: usize = 0x190;
/// Bit 0: the command has completed.
const FUSE_RESULT: usize = 0x194;
/// The group read by the last command.
const FUSE_VALUE: usize = 0x198;
/// What the driver maps of the block.
const SOC_SIZE: usize = 0x1a4;

/// Group of 32 fuses, bits 4:0 of the command.
const FUSE_GROUP: u32 = 0x1f;
/// Programs a fuse. Never written by this driver.
const FUSE_DO_PROGRAM: u32 = 1 << 11;
/// Reads the group into `FUSE_VALUE`.
const FUSE_DO_READ: u32 = 1 << 12;
/// Words of the memory; groups 16 to 31 duplicate groups 0 to 15.
const FUSE_WORDS: u32 = 16;
/// Polls of `FUSE_RESULT`, 10 µs apart, before a read is given up.
const FUSE_TRIES: u32 = 100;

/// The command that reads `group`: the read bit and the group, nothing else.
const fn fuse_read_command(group: u32) -> u32 {
    FUSE_DO_READ | (group & FUSE_GROUP)
}

// No group, however large, gives a command with another bit, and the
// program bit above all.
const _: () = {
    let mut group = 0;
    while group < 256 {
        let command = fuse_read_command(group);
        assert!(command & !(FUSE_DO_READ | FUSE_GROUP) == 0);
        assert!(command & FUSE_DO_PROGRAM == 0);
        group += 1;
    }
};

const TMS_CALIBRATION_A: u32 = 0x07f8_0000;
const TMS_CALIBRATION_B: u32 = 0x0037_4000;

/// Out of reset when set.
const TMS_C_RSTB: u32 = 1 << 0;
const TMS_C_BIAS_DEM: u32 = 1 << 2;
/// Powered.
const TMS_C_POWER: u32 = 1 << 3;
/// Chopper.
const TMS_C_CHOP: u32 = 1 << 4;
/// Hold delay (bits 9:8), oversampling ratio (bits 18:16) and chopper
/// frequency (bits 27:24), as the reset leaves them.
const TMS_C_TIMING: u32 = (1 << 8) | (1 << 16) | (1 << 24);
/// Time the sensor takes to give its first conversion.
const TMS_SETTLE_MS: i64 = 300;

/// The temperature in millidegrees Celsius, from the word of the sensor.
/// Negative temperatures are taken as two's complement: none was seen.
const fn millicelsius(data: u32) -> i32 {
    let raw = (data & 0x7_ffff) as i32;
    let signed = if raw & 0x4_0000 != 0 {
        raw - 0x8_0000
    } else {
        raw
    };
    signed * 1000 / 1024
}

const _: () = assert!(millicelsius(0x0000_dc44) == 55_066);
const _: () = assert!(millicelsius(0x0000_0400) == 1_000);
const _: () = assert!(millicelsius(0x0007_fc00) == -1_000);
const _: () = assert!(millicelsius(0xfff8_0000) == 0);

#[cfg(CONFIG_HWMON = "y")]
mod sensor {
    use super::*;
    use kernel::hwmon;
    use kernel::time::{delay::fsleep, Delta};

    pub(super) struct Sensor<'bound> {
        io: IoMem<'bound, SOC_SIZE>,
    }

    impl hwmon::Temperature for Sensor<'_> {
        fn temperature(&self) -> Result<i32> {
            Ok(millicelsius((&self.io).read32(TMS_TEMP_DATA)))
        }
    }

    pub(super) type Registration<'bound> = hwmon::Registration<Sensor<'bound>>;

    /// Starts the sensor and registers its monitoring device.
    pub(super) fn start<'bound>(
        pdev: &'bound platform::Device<Core<'_>>,
        io: IoMem<'bound, SOC_SIZE>,
    ) -> Result<Registration<'bound>> {
        let on = TMS_C_TIMING | TMS_C_POWER | TMS_C_BIAS_DEM;
        // Held in reset while the calibration changes, then released.
        (&io).write32(on, TMS_REG_C);
        (&io).write32(TMS_CALIBRATION_A, TMS_REG_A);
        (&io).write32(TMS_CALIBRATION_B, TMS_REG_B);
        (&io).write32(on, TMS_REG_C);
        (&io).write32(on | TMS_C_CHOP | TMS_C_RSTB, TMS_REG_C);
        fsleep(Delta::from_millis(TMS_SETTLE_MS));
        let now = millicelsius((&io).read32(TMS_TEMP_DATA));
        dev_info!(
            pdev.as_ref(),
            "die temperature {}.{} degrees Celsius\n",
            now / 1000,
            (now % 1000).unsigned_abs() / 100
        );
        hwmon::Registration::new(pdev.as_ref(), c"ca8271_soc", Sensor { io })
    }
}

#[cfg(CONFIG_NVMEM = "y")]
mod fuses {
    use super::*;
    use kernel::new_mutex;
    use kernel::nvmem;
    use kernel::sync::Mutex;
    use kernel::time::{delay::fsleep, Delta};

    #[pin_data]
    pub(super) struct Fuses<'bound> {
        io: IoMem<'bound, SOC_SIZE>,
        /// One command at a time.
        #[pin]
        lock: Mutex<()>,
    }

    impl Fuses<'_> {
        /// Reads one group. The caller holds the lock.
        fn group(&self, group: u32) -> Result<u32> {
            let io = &self.io;
            let command = fuse_read_command(group);
            // Checked again where it is written.
            if command & !(FUSE_DO_READ | FUSE_GROUP) != 0 {
                return Err(EINVAL);
            }
            if io.read32(FUSE_CONTROL) != 0 {
                return Err(EBUSY);
            }
            io.write32(command, FUSE_CONTROL);
            let mut done = false;
            for _ in 0..FUSE_TRIES {
                if io.read32(FUSE_RESULT) & 1 != 0 {
                    done = true;
                    break;
                }
                fsleep(Delta::from_micros(10));
            }
            let value = io.read32(FUSE_VALUE);
            io.write32(0, FUSE_CONTROL);
            if done {
                Ok(value)
            } else {
                Err(ETIMEDOUT)
            }
        }
    }

    impl nvmem::ReadOnly for Fuses<'_> {
        const SIZE: usize = FUSE_WORDS as usize * 4;

        fn read(&self, offset: usize, buf: &mut [u8]) -> Result {
            let _guard = self.lock.lock();
            let first = (offset / 4) as u32;
            for (word, bytes) in (first..).zip(buf.chunks_exact_mut(4)) {
                let value = self.group(word)? | self.group(word + FUSE_WORDS)?;
                bytes.copy_from_slice(&value.to_le_bytes());
            }
            Ok(())
        }
    }

    pub(super) type Registration<'bound> = nvmem::Registration<Fuses<'bound>>;

    /// Registers the fuses as a read-only nvmem device.
    pub(super) fn start<'bound>(
        pdev: &'bound platform::Device<Core<'_>>,
        io: IoMem<'bound, SOC_SIZE>,
    ) -> Result<Registration<'bound>> {
        nvmem::Registration::new(
            pdev.as_ref(),
            c"ca8271-efuse",
            try_pin_init!(Fuses {
                io,
                lock <- new_mutex!(()),
            }),
        )
    }
}

struct CaSaturnSoc<'bound> {
    #[cfg(CONFIG_HWMON = "y")]
    _temperature: Option<sensor::Registration<'bound>>,
    #[cfg(CONFIG_NVMEM = "y")]
    _fuses: Option<fuses::Registration<'bound>>,
    _bound: core::marker::PhantomData<&'bound ()>,
}

kernel::of_device_table!(
    OF_TABLE,
    <CaSaturnSoc<'static> as platform::Driver>::IdInfo,
    [(of::DeviceId::new(c"cortina,ca8271a-soc"), ())]
);

impl platform::Driver for CaSaturnSoc<'static> {
    type IdInfo = ();
    type Data<'bound> = CaSaturnSoc<'bound>;
    const OF_ID_TABLE: Option<of::IdTable<Self::IdInfo>> = Some(&OF_TABLE);

    fn probe<'bound>(
        pdev: &'bound platform::Device<Core<'_>>,
        _info: Option<&'bound Self::IdInfo>,
    ) -> impl PinInit<Self::Data<'bound>, Error> + 'bound {
        let dev = pdev.as_ref();

        // Map the SoC control block (device-tree reg 0) and read the chip id.
        let request = pdev.io_request_by_index(0).ok_or(ENODEV)?;
        let iomem = request.iomap_sized::<SOC_SIZE>()?;
        let id = (&iomem).read32(SOC_JTAG_ID);

        dev_info!(
            dev,
            "Cortina Access Saturn SFU: vendor {:#05x}, chip {:#06x} (Rust)\n",
            id & 0xfff,
            (id >> 12) & 0xffff
        );

        // The identification stands without the sensor and the fuses, which
        // each get a mapping of their own (the block is not mapped for
        // exclusive use).
        #[cfg(CONFIG_HWMON = "y")]
        let _temperature = sensor::start(pdev, iomem)
            .inspect_err(|e| dev_warn!(dev, "no die temperature: {:?}\n", e))
            .ok();
        #[cfg(not(CONFIG_HWMON = "y"))]
        drop(iomem);

        #[cfg(CONFIG_NVMEM = "y")]
        let _fuses = pdev
            .io_request_by_index(0)
            .ok_or(ENODEV)
            .and_then(|request| request.iomap_sized::<SOC_SIZE>())
            .and_then(|io| fuses::start(pdev, io))
            .inspect_err(|e| dev_warn!(dev, "no fuses: {:?}\n", e))
            .ok();

        Ok(CaSaturnSoc {
            #[cfg(CONFIG_HWMON = "y")]
            _temperature,
            #[cfg(CONFIG_NVMEM = "y")]
            _fuses,
            _bound: core::marker::PhantomData,
        })
    }
}

kernel::module_platform_driver! {
    type: CaSaturnSoc<'static>,
    name: "ca_saturn_soc",
    description: "Cortina Access Saturn SFU SoC identification, die temperature and fuses (Rust)",
    license: "GPL v2",
}
