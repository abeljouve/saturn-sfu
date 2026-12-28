// SPDX-License-Identifier: GPL-2.0-or-later

//! Gigabit PHY built into the Cortina Access CA8271x.
//!
//! The PHY (identifier `0x001cc900`) sits behind a memory-mapped window of
//! the SoC and has its own reset line. Once the line is released it needs an
//! unlock write and a short tuning sequence before it negotiates; the
//! bootloader does this when it uses the network, a kernel entered without
//! that has to do it itself. The standard software reset of register 0 must
//! not be used on this PHY, so the reset hook of the driver runs the
//! bring-up sequence instead. Link management is the generic clause 22 one.
//!
//! Register 31 selects the register page.

use kernel::{
    net::phy::{self, reg::C22, DeviceId, Driver},
    prelude::*,
    time::{delay::fsleep, Delta},
};

kernel::module_phy_driver! {
    drivers: [PhyCa8271],
    device_table: [
        DeviceId::new_with_driver::<PhyCa8271>()
    ],
    name: "ca8271_gphy",
    authors: ["Saturn SFU contributors"],
    description: "Cortina Access CA8271x built-in gigabit PHY",
    license: "GPL",
}

const PAGE_SELECT: C22 = C22::vendor_specific::<31>();
const REG16: C22 = C22::vendor_specific::<16>();
const REG18: C22 = C22::vendor_specific::<18>();
const REG19: C22 = C22::vendor_specific::<19>();
const REG20: C22 = C22::vendor_specific::<20>();
const REG22: C22 = C22::vendor_specific::<22>();
const REG24: C22 = C22::vendor_specific::<24>();

const PAGE_DEFAULT: u16 = 0x0a40;
const PAGE_UNLOCK: u16 = 0x0a46;
const PAGE_TUNING: u16 = 0x0bc6;
const PAGE_A42: u16 = 0x0a42;
const PAGE_A43: u16 = 0x0a43;
const PAGE_CLOCK_STATUS: u16 = 0x0c40;
const PAGE_CLOCK_FAULT: u16 = 0x0b90;

/// Auto-negotiation enabled, full duplex, 1000 Mbit/s.
const BMCR_INIT: u16 = 0x1140;

fn select_page(dev: &mut phy::Device, page: u16) -> Result {
    dev.write(PAGE_SELECT, page)
}

struct PhyCa8271;

#[vtable]
impl Driver for PhyCa8271 {
    const FLAGS: u32 = phy::flags::IS_INTERNAL;
    const NAME: &'static CStr = c"Cortina Access CA8271x gigabit PHY";
    const PHY_DEVICE_ID: DeviceId = DeviceId::new_with_model_mask(0x001c_c900);

    fn soft_reset(dev: &mut phy::Device) -> Result {
        // Unlock the PHY after its reset line has been released.
        select_page(dev, PAGE_UNLOCK)?;
        fsleep(Delta::from_millis(50));
        dev.write(REG20, 1)?;
        fsleep(Delta::from_millis(100));

        // Analog tuning.
        select_page(dev, PAGE_TUNING)?;
        dev.write(REG16, 0x0053)?;
        dev.write(REG18, 0x4003)?;
        dev.write(REG22, 0x7e01)?;

        select_page(dev, PAGE_A42)?;
        select_page(dev, PAGE_A43)?;
        let val = dev.read(REG24)?;
        dev.write(REG24, val & !0x0004)?;

        dev.write(C22::BMCR, BMCR_INIT)?;
        fsleep(Delta::from_millis(100));

        // Reading the fault register acknowledges a pending clock fault.
        select_page(dev, PAGE_CLOCK_STATUS)?;
        if dev.read(REG18)? & 0x0001 != 0 {
            select_page(dev, PAGE_CLOCK_FAULT)?;
            dev.read(REG19)?;
        }

        select_page(dev, PAGE_DEFAULT)
    }
}
