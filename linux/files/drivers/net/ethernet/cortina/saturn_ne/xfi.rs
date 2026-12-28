// SPDX-License-Identifier: GPL-2.0-or-later

//! One XFI port: the 10G MAC, its PCS and its serdes.
//!
//! The line rate is a property of the whole chain. Changing it holds the MAC
//! stopped, resets the PCS, selects the PCS mode, writes the analog settings
//! of the serdes for that rate, recalibrates, pulses the PCS reset and latches
//! the speed code. There is no negotiation at 10 Gbit/s: the rate is whatever
//! the module in the cage needs, and phylink asks for it.
//!
//! The analog settings are board and silicon tuning data: a list of register
//! writes for each rate. The driver does not carry them. It takes them from
//! the port node of the device tree or from a firmware file, as pairs of
//! 32-bit values (offset in the serdes page of the port, value), applied in
//! order. Without a list the serdes keeps whatever settings it has, which may
//! or may not give a link.

use kernel::prelude::*;
use kernel::time::{delay::fsleep, Delta};

use crate::engine::Engine;
use crate::regs::*;

/// A line rate of the serdes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rate {
    /// 1.25 GBd, 1000BASE-X.
    G1,
    /// 10.3125 GBd, 10GBASE-R.
    G10,
}

impl Rate {
    /// Speed code of the PCS.
    fn code(self) -> u32 {
        match self {
            Rate::G1 => 2,
            Rate::G10 => 3,
        }
    }

    /// Final value of the link speed control: the 1G PCS enabled, or held
    /// in reset at 10 Gbit/s.
    fn linkspdctl(self) -> u32 {
        match self {
            Rate::G1 => PCS_LINKSPDCTL_1G,
            Rate::G10 => PCS_LINKSPDCTL_PCS1G_RESET,
        }
    }

    /// Enable of the 1G PCS alone, without its reset.
    fn pcs1g_enable(self) -> u32 {
        match self {
            Rate::G1 => PCS_LINKSPDCTL_1G,
            Rate::G10 => 0,
        }
    }

    fn misc(self) -> u32 {
        match self {
            Rate::G1 => XGE_MISC_LOWRATE,
            Rate::G10 => XGE_MISC_10G,
        }
    }

    /// Link speed in Mbit/s.
    pub(crate) fn speed(self) -> i32 {
        match self {
            Rate::G1 => 1000,
            Rate::G10 => 10000,
        }
    }

    /// The rate to try when this one finds no link.
    pub(crate) fn other(self) -> Self {
        match self {
            Rate::G1 => Rate::G10,
            Rate::G10 => Rate::G1,
        }
    }
}

fn ms(n: i64) {
    fsleep(Delta::from_millis(n));
}

/// Checks a list of serdes writes: pairs of (offset, value), offsets being
/// word-aligned and inside the serdes page.
pub(crate) fn table_valid(table: &[u32]) -> bool {
    table.len() % 2 == 0
        && table
            .chunks_exact(2)
            .all(|e| e[0] % 4 == 0 && e[0] < SERDES_SIZE)
}

/// Holds the MAC of XFI port `x` in reset, or releases it.
pub(crate) fn mac_enable(ne: &Engine, x: u32, on: bool) -> Result {
    let stop = XGE_CMN_RX_RESET | XGE_CMN_TX_RESET;
    ne.wr(
        xge(x) + XGE_CMN_CONFIG,
        if on {
            XGE_CMN_IN_SERVICE
        } else {
            XGE_CMN_IN_SERVICE | stop
        },
    )
}

/// One-time configuration of the MAC of XFI port `x`.
pub(crate) fn mac_init(ne: &Engine, x: u32) -> Result {
    mac_enable(ne, x, false)?;
    // Drop runts and frames with a bad FCS, do not check the length field
    // (the port carries tagged and untagged frames of any type), take every
    // destination address: the forwarding engine decides.
    ne.rmw(
        xge(x) + XGE_RX_CONFIG,
        XGE_RX_LEN_CHK_EN | XGE_RX_LEN_CHK_EN_PAD,
        XGE_RX_PROMISC | XGE_RX_DROP_SHORT | XGE_RX_FCS_CHK_EN,
    )?;
    ne.wr(xge(x) + XGE_FRAME_LEN_MAX, NI_MAX_PKT)
}

/// Writes the station address of the MAC of XFI port `x`.
pub(crate) fn mac_set_addr(ne: &Engine, x: u32, m: &[u8; 6]) -> Result {
    for i in 0..3 {
        ne.wr(
            xge(x) + XGE_MAC_ADDR0 + 4 * i,
            (m[2 * i] as u32) << 8 | m[2 * i + 1] as u32,
        )?;
    }
    Ok(())
}

/// Programs XFI port `x` for `rate`, with the analog settings of `table`.
/// Leaves the MAC stopped. Sleeps, for about 150 ms plus 1 ms per table
/// entry.
pub(crate) fn set_rate(ne: &Engine, x: u32, rate: Rate, table: &[u32]) -> Result {
    let (mac, pcs, sds) = (xge(x), pcs(x), serdes(x));
    let pcs_rst = ni_xfi_pcs_rst(x);

    // PCS out of reset, MAC held in reset, receiver of the lane off.
    ne.rmw(NI_INTF_RST, pcs_rst, 0)?;
    ms(1);
    mac_enable(ne, x, false)?;
    ms(1);
    ne.rmw(sds + SERDES_RG_104, SERDES_RG_104_RX_EN, 0)?;
    ms(1);

    ne.wr(pcs + PCS_SERDES_LINES, PCS_LINES_TAKEN)?;
    ms(5);
    ne.wr(pcs + PCS_SERDES_LINES, PCS_LINES_OOB_RELEASED)?;
    ms(5);

    // Mode of the MAC and of the PCS: a pulse on the reset of the 1G PCS
    // with the 1G enable in its final state. The registers of the 1G PCS
    // only answer while it is enabled and out of reset: an access at any
    // other time stalls the bus, so its mode register is left alone at
    // 10 Gbit/s.
    ne.wr(mac + XGE_MISC_CONFIG, rate.misc())?;
    ne.wr(
        pcs + PCS_LINKSPDCTL,
        rate.pcs1g_enable() | PCS_LINKSPDCTL_PCS1G_RESET,
    )?;
    ms(30);
    ne.wr(pcs + PCS_LINKSPDCTL, rate.pcs1g_enable())?;
    if rate == Rate::G1 {
        ne.wr(pcs + PCS_MODE_45C, 0)?;
    }
    ms(10);

    // Analog settings. Two registers of the list take time to settle, and
    // the receiver enable stays clear until the end.
    for e in table.chunks_exact(2) {
        let (off, val) = (e[0] as usize, e[1]);
        match off {
            SERDES_RG_104 => {
                ne.wr(sds + off, val & SERDES_RG_104_TABLE_MASK)?;
                ms(30);
            }
            SERDES_RG_134 => {
                ne.wr(sds + off, val)?;
                ms(if rate == Rate::G10 { 20 } else { 10 });
            }
            _ => {
                ne.wr(sds + off, val)?;
                ms(1);
            }
        }
    }

    // Equalisers on, one after the other, then the receiver.
    ne.wr(sds + SERDES_RG_134, SERDES_RG_134_DFE)?;
    ms(1);
    ne.wr(sds + SERDES_RG_134, SERDES_RG_134_DFE_LEQ)?;
    ms(1);
    ne.rmw(sds + SERDES_RG_104, 0, SERDES_RG_104_RX_EN)?;
    ms(1);

    // Pulse the PCS reset, select the mode again and have the speed code
    // taken.
    ne.rmw(NI_INTF_RST, 0, pcs_rst)?;
    ms(1);
    ne.rmw(NI_INTF_RST, pcs_rst, 0)?;
    ms(1);
    ne.rmw(pcs + PCS_SXG_INTR_CFG, 0, PCS_SXG_INTR_CFG_B31)?;
    ne.wr(pcs + PCS_LINKSPDCTL, rate.linkspdctl())?;
    if rate == Rate::G1 {
        ne.wr(pcs + PCS_MODE_45C, 0)?;
    }
    ne.rmw(
        pcs + PCS_SPEED_CTRL,
        PCS_SPEED_CODE | PCS_SPEED_AN_COMPLETE,
        rate.code(),
    )?;
    ms(1);
    ne.rmw(pcs + PCS_SPEED_CTRL, 0, PCS_SPEED_AN_COMPLETE)?;
    ms(1);

    ne.rmw(sds + SERDES_RG_028, SERDES_RG_028_CLK_AMP_EN, 0)?;
    ms(1);
    Ok(())
}

/// Raw status word `which` of XFI port `x` for the statistics: lane status
/// of the serdes, status of the 10G PCS, status of the 1G PCS. A word of a
/// block that is in reset reads as zero here, without touching it: the 1G
/// PCS does not answer on the bus then.
pub(crate) fn status(ne: &Engine, x: u32, which: usize) -> Result<u32> {
    if ne.rd(NI_INTF_RST)? & ni_xfi_pcs_rst(x) != 0 {
        return Ok(0);
    }
    let pcs = pcs(x);
    let ctl = ne.rd(pcs + PCS_LINKSPDCTL)?;
    let pcs1g = ctl & PCS_LINKSPDCTL_1G != 0 && ctl & PCS_LINKSPDCTL_PCS1G_RESET == 0;
    match which {
        0 => ne.rd(serdes(x) + SERDES_RG_STATUS),
        1 => ne.rd(pcs + PCS_STATUS_10G),
        2 if pcs1g => ne.rd(pcs + PCS_STATUS_1G),
        _ => Ok(0),
    }
}

/// Whether the PCS of XFI port `x` reports a link, at the rate it is
/// programmed for.
pub(crate) fn link(ne: &Engine, x: u32) -> Result<bool> {
    if ne.rd(NI_INTF_RST)? & ni_xfi_pcs_rst(x) != 0 {
        return Ok(false);
    }
    let pcs = pcs(x);
    let ctl = ne.rd(pcs + PCS_LINKSPDCTL)?;
    Ok(if ctl & PCS_LINKSPDCTL_1G != 0 {
        ctl & PCS_LINKSPDCTL_PCS1G_RESET == 0
            && ne.rd(pcs + PCS_STATUS_1G)? & PCS_STATUS_1G_LINK != 0
    } else {
        ne.rd(pcs + PCS_STATUS_10G)? & PCS_STATUS_10G_LINK != 0
    })
}
