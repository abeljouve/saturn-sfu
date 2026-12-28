// SPDX-License-Identifier: GPL-2.0-or-later

//! Watchdog of the peripheral block of the Cortina Access Saturn SFU
//! (CA8271x).
//!
//! The watchdog counts milliseconds of the peripheral clock and resets the
//! chip when it reaches zero, with the scope that a configuration word of the
//! SoC control block gives to a watchdog reset: the driver sets the subsystems,
//! every block, the remap logic and the external reset output, as the boot
//! loader does, and leaves the other bits of the word as they are.
//!
//! The boot loader may start the kernel with the watchdog already running, to
//! count the starts that nobody confirms: the driver then keeps it running and
//! tells the watchdog core, which feeds it until user space takes it over.

use kernel::{
    device::Core,
    io::{mem::IoMem, Io},
    of, platform,
    prelude::*,
    watchdog,
};

const WDT_CTRL: usize = 0x00;
const WDT_PS: usize = 0x04;
const WDT_DIV: usize = 0x08;
const WDT_LD: usize = 0x0c;
const WDT_LOADE: usize = 0x10;
const WDT_SIZE: usize = 0x24;

const CTRL_EN: u32 = 1 << 0;
/// Reset the chip on expiry.
const CTRL_RSTEN: u32 = 1 << 1;
const CTRL_CLK_SEL: u32 = 1 << 2;
/// Reload the counter from `WDT_LD`.
const LOADE_UPD: u32 = 1 << 0;
/// Reload the prescaler.
const LOADE_UPD_PS: u32 = 1 << 1;

/// Scope of a watchdog reset, in the configuration word: the subsystems
/// (bit 4), every block (6), the remap logic (7), the external reset output
/// (8).
const RESET_SCOPE: u32 = (1 << 4) | (1 << 6) | (1 << 7) | (1 << 8);

/// Rate of the peripheral clock.
const PERIPHERAL_HZ: u32 = 125_000_000;

const DEFAULT_TIMEOUT: u32 = 30;
const MAX_TIMEOUT: u32 = 3600;

struct SaturnWdt<'bound> {
    wdt: IoMem<'bound, WDT_SIZE>,
    config: IoMem<'bound, 4>,
}

impl SaturnWdt<'_> {
    fn load(&self, timeout: u32) {
        let wdt = &self.wdt;
        // One count per millisecond.
        wdt.write32(PERIPHERAL_HZ / 1000, WDT_PS);
        wdt.write32(1, WDT_DIV);
        wdt.write32(timeout * 1000, WDT_LD);
        wdt.write32(LOADE_UPD | LOADE_UPD_PS, WDT_LOADE);
    }

    fn running(&self) -> bool {
        self.wdt.read32(WDT_CTRL) & CTRL_EN != 0
    }
}

impl watchdog::Watchdog for SaturnWdt<'_> {
    const IDENTITY: &'static [u8] = b"Saturn SFU watchdog";
    const MIN_TIMEOUT: u32 = 1;
    const MAX_TIMEOUT: u32 = MAX_TIMEOUT;

    fn start(&self, timeout: u32) -> Result {
        self.load(timeout);
        let config = self.config.read32(0);
        self.config.write32(config | RESET_SCOPE, 0);
        self.wdt
            .write32(CTRL_EN | CTRL_RSTEN | CTRL_CLK_SEL, WDT_CTRL);
        Ok(())
    }

    fn stop(&self) -> Result {
        self.wdt.write32(0, WDT_CTRL);
        Ok(())
    }

    fn ping(&self) -> Result {
        self.wdt.write32(LOADE_UPD, WDT_LOADE);
        Ok(())
    }

    fn set_timeout(&self, timeout: u32) -> Result {
        self.load(timeout);
        Ok(())
    }
}

kernel::of_device_table!(
    OF_TABLE,
    <SaturnWdtDriver as platform::Driver>::IdInfo,
    [(of::DeviceId::new(c"cortina,ca8271a-wdt"), ())]
);

struct SaturnWdtDriver;

impl platform::Driver for SaturnWdtDriver {
    type IdInfo = ();
    type Data<'bound> = watchdog::Registration<SaturnWdt<'bound>>;
    const OF_ID_TABLE: Option<of::IdTable<Self::IdInfo>> = Some(&OF_TABLE);

    fn probe<'bound>(
        pdev: &'bound platform::Device<Core<'_>>,
        _info: Option<&'bound Self::IdInfo>,
    ) -> impl PinInit<Self::Data<'bound>, Error> + 'bound {
        let dev = pdev.as_ref();
        let wdt = pdev
            .io_request_by_index(0)
            .ok_or(ENODEV)?
            .iomap_sized::<WDT_SIZE>()?;
        // The configuration word belongs to the SoC control block, which
        // another driver maps too: not mapped for exclusive use.
        let config = pdev
            .io_request_by_index(1)
            .ok_or(ENODEV)?
            .iomap_sized::<4>()?;
        let data = SaturnWdt { wdt, config };

        let running = data.running();
        if running {
            // Armed by the boot loader: keep it running, with our timeout.
            data.load(DEFAULT_TIMEOUT);
            dev_info!(dev, "running at start, fed until user space opens it\n");
        }
        watchdog::Registration::new(dev, data, DEFAULT_TIMEOUT, running)
    }
}

kernel::module_platform_driver! {
    type: SaturnWdtDriver,
    name: "saturn_wdt",
    description: "Cortina Access Saturn SFU watchdog (Rust)",
    license: "GPL v2",
}
