// SPDX-License-Identifier: GPL-2.0-or-later

//! Cortina Access CA8271x network interface, management path (Rust).
//!
//! Rust rewrite of `saturn_ni.c`, on the in-kernel network device
//! abstractions. It drives the same hardware the same way: one gigabit MAC
//! reached through the small packet memory (the XRAM) of the network interface
//! block, bypassing the forwarding engine. Every frame is copied word by word
//! through uncached memory and one frame is transmitted at a time. It is a
//! management interface, not a fast path.
//!
//! This rewrite runs the receive side with NAPI driven by a periodic timer
//! (polling mode). The register layout and frame format follow the Cortina
//! Access network driver of U-Boot, as the C version does.

use kernel::net::dev::{self, Device, PhyConn, Registration, Syscon, TxResult};
use kernel::net::napi::Napi;
use kernel::net::poll::PollTimer;
use kernel::net::skb::SkBuff;
use kernel::io::mem::{DevresIoMem, IoMem};
use kernel::io::Io;
use kernel::reset::Reset;
use kernel::sync::SpinLockIrq;
use kernel::time::{delay::fsleep, Delta};
use kernel::{bindings, device, new_spinlock_irq, platform, prelude::*};

// Global registers of the NI block.
const NI_INIT_DONE: usize = 0x004;
const NI_INIT_DONE_BIT: u32 = 1 << 1;
const NI_INTF_RST: usize = 0x008;
const NI_STATIC_CFG: usize = 0x00c;
const NI_STATIC_PORT_TO_CPU: u32 = 0xf; // GENMASK(3, 0)
const NI_STATIC_MIB_MODES: u32 = 0x3 << 16; // GENMASK(17, 16)
const NI_MAC_ADDR0: usize = 0x010;
const NI_MAC_ADDR1: usize = 0x014;

fn ni_intf_rst_port(p: u32) -> u32 {
    (1 << p) | (1 << (p + 5)) | (1 << (p + 10))
}

// Per-port registers of a gigabit MAC: base 0x3a0 + 0xa0 * port.
fn ni_port(p: u32) -> usize {
    0x3a0 + 0xa0 * p as usize
}
const PT_STATIC_CFG: usize = 0x00;
const PT_STATIC_INT_CFG: u32 = 0xf; // GENMASK(3, 0)
const PT_INT_CFG_GMII: u32 = 0;
const PT_INT_CFG_MII: u32 = 1;
const PT_STATIC_MAC_ADDR6: u32 = 0xff << 24; // GENMASK(31, 24)
const PT_GLB_CFG: usize = 0x04;
const PT_GLB_SPEED_10: u32 = 1 << 0;
const PT_GLB_HALF_DUPLEX: u32 = 1 << 1;
const PT_RXMAC_CFG: usize = 0x08;
const PT_RXMAC_RX_EN: u32 = 1 << 0;
const PT_TXMAC_CFG: usize = 0x14;
const PT_TXMAC_TX_EN: u32 = 1 << 0;

// XRAM control.
const XRAM_ADRCFG_RX: usize = 0xa80;
const XRAM_ADRCFG_TX: usize = 0xa84;
const XRAM_CFG: usize = 0xa88;
const XRAM_CFG_RX_DIS: u32 = 1 << 0;
const XRAM_CFG_TX_DIS: u32 = 1 << 9;
const XRAM_CFG_PROMISC: u32 = 0x3 << 14; // GENMASK(15, 14)
const XRAM_PROMISC_OWN: u32 = 0;
const XRAM_PROMISC_ALL: u32 = 3;
const XRAM_RX_RD_PTR: usize = 0xa8c;
const XRAM_RX_WR_PTR: usize = 0xa90;
const XRAM_TX_WR_PTR: usize = 0xaa4;
const XRAM_TX_RD_PTR: usize = 0xaa8;
const XRAM_PTR: u32 = 0x3ff; // GENMASK(9, 0)

const XRAM_RX_BASE: u32 = 0x000;
const XRAM_RX_TOP: u32 = 0x2ff;
const XRAM_TX_BASE: u32 = 0x300;
const XRAM_TX_TOP: u32 = 0x3ff;

// Frame header, word 1 of the first unit.
const XRAM_HDR_NEXT: u32 = 0x3ff; // GENMASK(9, 0)
const XRAM_HDR_BYTES_VALID_SHIFT: u32 = 10;
const XRAM_HDR_OWNER: u32 = 1 << 31;
const XRAM_HDR_INVALID: u32 = 0xffff_ffff;

// Receive status, word 0 of the second unit.
const XRAM_RXS_SIZE: u32 = 0x3fff; // GENMASK(13, 0)
const XRAM_RXS_VALID: u32 = 1 << 19;
const XRAM_RXS_DROP: u32 = 1 << 20;
const XRAM_RXS_RUNT: u32 = 1 << 21;
const XRAM_RXS_OVERSIZE: u32 = 1 << 22;
const XRAM_RXS_JUMBO: u32 = 1 << 23;
const XRAM_RXS_JABBER: u32 = 1 << 25;
const XRAM_RXS_CRC_ERROR: u32 = 1 << 26;
const XRAM_RXS_MULTICAST: u32 = 1 << 30;

// Pad drive control in the SoC control block.
const GLOBAL_IO_DRIVE: u32 = 0x54;
const GLOBAL_IO_DRIVE_GMAC: u32 = 0x1ff; // GENMASK(8, 0)
const GLOBAL_IO_DRIVE_GMAC_V: u32 = 0x89;

// Ethernet and link constants (ABI-stable).
const ETH_ZLEN: u32 = 60;
const ETH_FCS_LEN: u32 = 4;
const ETH_DATA_LEN: u32 = 1500;
const ETH_MIN_MTU: u32 = 68;
const VLAN_ETH_FRAME_LEN: u32 = 1518;
const SPEED_10: i32 = 10;
const SPEED_1000: i32 = 1000;
const SPEED_UNKNOWN: i32 = -1;
const DUPLEX_HALF: i32 = 0;
const DUPLEX_UNKNOWN: i32 = -1;

const IFF_PROMISC: u32 = 0x100;
const IFF_ALLMULTI: u32 = 0x200;

const NI_MAX_TX_LEN: u32 = 2032;
const NI_MAX_RX_LEN: u32 = VLAN_ETH_FRAME_LEN + ETH_FCS_LEN;
const NI_SIZE: usize = 0xb00;
const XRAM_SIZE: usize = 0x2000;
const POLL_MS: i64 = 10;
const TXBUF: usize = (NI_MAX_TX_LEN as usize + 24 + 3) & !3;

// Private statistic indices.
const RX_NOT_VALID: usize = 0;
const RX_DROP: usize = 1;
const RX_RUNT: usize = 2;
const RX_OVERSIZE: usize = 3;
const RX_JABBER: usize = 4;
const RX_CRC: usize = 5;
const RX_XRAM_ERROR: usize = 6;
const TX_BUSY: usize = 7;
const STAT_COUNT: usize = 8;

fn round_up(x: u32, a: u32) -> u32 {
    (x + a - 1) & !(a - 1)
}

fn xram_next(word: u32, base: u32, top: u32) -> u32 {
    if word == 2 * top + 1 {
        2 * base
    } else {
        word + 1
    }
}

fn rmw<const S: usize>(io: &IoMem<'_, S>, off: usize, clear: u32, set: u32) -> Result {
    let v = io.try_read32(off)?;
    io.try_write32((v & !clear) | set, off)
}

/// Mutable state, serialised by the spin lock.
struct State {
    link: i32,
    speed: i32,
    duplex: i32,
    tx_pending: bool,
    stats: [u64; STAT_COUNT],
    poll: Option<PollTimer>,
    txbuf: [u8; TXBUF],
}

/// Private data of one interface.
#[pin_data]
struct SaturnNiData {
    ni: DevresIoMem<NI_SIZE>,
    xram: DevresIoMem<XRAM_SIZE>,
    port: u32,
    phy: PhyConn,
    #[pin]
    napi: Napi,
    #[pin]
    state: SpinLockIrq<State>,
}

impl SaturnNiData {
    fn port_off(&self) -> usize {
        ni_port(self.port)
    }

    fn bump(&self, idx: usize) {
        self.state.lock().stats[idx] += 1;
    }

    fn xram_kick(&self, dis: u32) -> Result {
        let g = self.ni.try_access().ok_or(ENODEV)?;
        let ni = &*g;
        rmw(ni, XRAM_CFG, 0, dis)?;
        rmw(ni, XRAM_CFG, dis, 0)
    }

    fn mac_enable(&self, on: bool) -> Result {
        let g = self.ni.try_access().ok_or(ENODEV)?;
        let ni = &*g;
        let off = self.port_off();
        rmw(ni, off + PT_RXMAC_CFG, PT_RXMAC_RX_EN, if on { PT_RXMAC_RX_EN } else { 0 })?;
        rmw(ni, off + PT_TXMAC_CFG, PT_TXMAC_TX_EN, if on { PT_TXMAC_TX_EN } else { 0 })
    }

    fn tx_idle(&self) -> Result<bool> {
        let g = self.ni.try_access().ok_or(ENODEV)?;
        let ni = &*g;
        Ok((ni.try_read32(XRAM_TX_RD_PTR)? & XRAM_PTR) == (ni.try_read32(XRAM_TX_WR_PTR)? & XRAM_PTR))
    }

    fn set_mac_hw(&self, m: &[u8; 6]) -> Result {
        let g = self.ni.try_access().ok_or(ENODEV)?;
        let ni = &*g;
        ni.try_write32(
            (m[0] as u32) << 24 | (m[1] as u32) << 16 | (m[2] as u32) << 8 | m[3] as u32,
            NI_MAC_ADDR0,
        )?;
        ni.try_write32(m[4] as u32, NI_MAC_ADDR1)?;
        rmw(ni, self.port_off() + PT_STATIC_CFG, PT_STATIC_MAC_ADDR6, (m[5] as u32) << 24)
    }

    fn tx_done(&self, dev: &Device) {
        let mut st = self.state.lock();
        if st.tx_pending && self.tx_idle().unwrap_or(false) {
            st.tx_pending = false;
            drop(st);
            dev.wake_queue();
        }
    }

    fn rx_one(&self, dev: &Device, napi: &Napi) -> Result<bool> {
        let nig = self.ni.try_access().ok_or(ENODEV)?;
        let ni = &*nig;
        let xrg = self.xram.try_access().ok_or(ENODEV)?;
        let xr = &*xrg;

        let rd = ni.try_read32(XRAM_RX_RD_PTR)? & XRAM_PTR;
        let wr = ni.try_read32(XRAM_RX_WR_PTR)? & XRAM_PTR;
        if rd == wr {
            return Ok(false);
        }

        let hdr = xr.try_read32(4 * (2 * rd + 1) as usize)?;
        let next = hdr & XRAM_HDR_NEXT;
        if hdr == XRAM_HDR_INVALID || rd > XRAM_RX_TOP || next > XRAM_RX_TOP {
            self.bump(RX_XRAM_ERROR);
            dev.add_rx_errors(1);
            drop((nig, xrg));
            self.xram_kick(XRAM_CFG_RX_DIS)?;
            return Ok(false);
        }
        // The hardware is still writing this frame.
        if hdr & XRAM_HDR_OWNER != 0 {
            return Ok(false);
        }

        let mut word = xram_next(2 * rd + 1, XRAM_RX_BASE, XRAM_RX_TOP);
        let status = xr.try_read32(4 * word as usize)?;
        let size = status & XRAM_RXS_SIZE;

        let err = if status & XRAM_RXS_VALID == 0 {
            Some(RX_NOT_VALID)
        } else if status & XRAM_RXS_DROP != 0 {
            Some(RX_DROP)
        } else if status & XRAM_RXS_RUNT != 0 || size < ETH_ZLEN + ETH_FCS_LEN {
            Some(RX_RUNT)
        } else if status & (XRAM_RXS_OVERSIZE | XRAM_RXS_JUMBO) != 0 || size > NI_MAX_RX_LEN {
            Some(RX_OVERSIZE)
        } else if status & XRAM_RXS_JABBER != 0 {
            Some(RX_JABBER)
        } else if status & XRAM_RXS_CRC_ERROR != 0 {
            Some(RX_CRC)
        } else {
            None
        };

        if let Some(idx) = err {
            self.bump(idx);
            dev.add_rx_errors(1);
        } else {
            let len = (size - ETH_FCS_LEN) as usize;
            if let Some(mut skb) = napi.alloc_skb(round_up(len as u32, 4) as usize) {
                // The frame starts after the second word of the status unit.
                word = xram_next(word, XRAM_RX_BASE, XRAM_RX_TOP);
                let dst = skb.put(len);
                let mut i = 0usize;
                while i < len {
                    word = xram_next(word, XRAM_RX_BASE, XRAM_RX_TOP);
                    let v = xr.try_read32(4 * word as usize)?;
                    let n = core::cmp::min(4, len - i);
                    dst[i..i + n].copy_from_slice(&v.to_le_bytes()[..n]);
                    i += 4;
                }
                skb.eth_type_trans(dev);
                dev.add_rx_packets(1);
                dev.add_rx_bytes(len as u64);
                if status & XRAM_RXS_MULTICAST != 0 {
                    dev.add_multicast(1);
                }
                napi.gro_receive(skb);
            } else {
                dev.add_rx_dropped(1);
            }
        }

        // Moving the read pointer gives the space back to the hardware.
        ni.try_write32(next, XRAM_RX_RD_PTR)?;
        Ok(true)
    }

    fn start_xmit_inner(&self, dev: &Device, skb: SkBuff) -> Result<TxResult> {
        let slen = skb.as_ref().len();
        if slen > NI_MAX_TX_LEN {
            dev.add_tx_dropped(1);
            drop(skb);
            return Ok(TxResult::Ok);
        }

        let mut st = self.state.lock();

        // One frame at a time: the previous one must have left the XRAM.
        if !self.tx_idle()? {
            st.stats[TX_BUSY] += 1;
            st.tx_pending = true;
            drop(st);
            dev.stop_queue();
            return Ok(TxResult::Busy(skb));
        }

        // Layout after the header unit: a zero CPU tag, the frame padded so
        // that frame plus FCS fills whole units, the FCS.
        let len = core::cmp::max(slen, ETH_ZLEN);
        let len = round_up(len + ETH_FCS_LEN, 8) - ETH_FCS_LEN;
        let total = len + ETH_FCS_LEN;
        let ul = len as usize;
        let utotal = total as usize;

        st.txbuf[..8 + utotal].fill(0);
        skb.as_ref().copy_to_slice(0, &mut st.txbuf[8..8 + slen as usize])?;
        // SAFETY: `txbuf[8..8 + ul]` is a valid readable slice.
        let crc = !unsafe { bindings::ether_crc_le(len as i32, st.txbuf[8..].as_ptr()) };
        st.txbuf[8 + ul..8 + ul + 4].copy_from_slice(&crc.to_le_bytes());

        {
            let nig = self.ni.try_access().ok_or(ENODEV)?;
            let ni = &*nig;
            let xrg = self.xram.try_access().ok_or(ENODEV)?;
            let xr = &*xrg;

            let mut wr = ni.try_read32(XRAM_TX_WR_PTR)? & XRAM_PTR;
            if wr < XRAM_TX_BASE {
                wr = XRAM_TX_BASE;
            }
            let mut next = wr + (total + 15) / 8 + 1;
            if next > XRAM_TX_TOP {
                next = XRAM_TX_BASE + next - (XRAM_TX_TOP + 1);
            }

            let mut word = 2 * wr + 1;
            xr.try_write32(
                XRAM_HDR_OWNER | ((total % 8) << XRAM_HDR_BYTES_VALID_SHIFT) | next,
                4 * word as usize,
            )?;
            for i in 0..(8 + utotal) / 4 {
                word = xram_next(word, XRAM_TX_BASE, XRAM_TX_TOP);
                let b = &st.txbuf[4 * i..4 * i + 4];
                let v = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                xr.try_write32(v, 4 * word as usize)?;
            }
            // Moving the write pointer starts the transmission.
            ni.try_write32(next, XRAM_TX_WR_PTR)?;
        }

        dev.add_tx_packets(1);
        dev.add_tx_bytes(slen as u64);
        dev.trans_update();
        st.tx_pending = true;
        drop(st);
        dev.stop_queue();

        skb.consume();
        Ok(TxResult::Ok)
    }

    fn adjust_link_inner(&self) {
        let link = self.phy.link() as i32;
        let speed = self.phy.speed();
        let duplex = self.phy.duplex();

        {
            let st = self.state.lock();
            if link == st.link && speed == st.speed && duplex == st.duplex {
                return;
            }
        }
        {
            let mut st = self.state.lock();
            st.link = link;
            st.speed = speed;
            st.duplex = duplex;
        }

        let _ = self.mac_enable(false);
        if link != 0 {
            if let Ok(g) = self.ni.try_access().ok_or(ENODEV) {
                let ni = &*g;
                let off = self.port_off();
                let _ = rmw(
                    ni,
                    off + PT_STATIC_CFG,
                    PT_STATIC_INT_CFG,
                    if speed == SPEED_1000 { PT_INT_CFG_GMII } else { PT_INT_CFG_MII },
                );
                let _ = rmw(
                    ni,
                    off + PT_GLB_CFG,
                    PT_GLB_SPEED_10 | PT_GLB_HALF_DUPLEX,
                    (if speed == SPEED_10 { PT_GLB_SPEED_10 } else { 0 })
                        | (if duplex == DUPLEX_HALF { PT_GLB_HALF_DUPLEX } else { 0 }),
                );
            }
            let _ = self.mac_enable(true);
        }
        self.phy.print_status();
    }

    fn set_rx_mode_inner(&self, dev: &Device) {
        let all = dev.flags() & (IFF_PROMISC | IFF_ALLMULTI) != 0
            || !dev.mc_empty()
            || dev.uc_count() > 0;
        if let Some(g) = self.ni.try_access() {
            let ni = &*g;
            let _ = rmw(
                ni,
                XRAM_CFG,
                XRAM_CFG_PROMISC,
                (if all { XRAM_PROMISC_ALL } else { XRAM_PROMISC_OWN }) << 14,
            );
        }
    }
}

/// The driver: implements both the platform driver and the network driver.
struct SaturnNi;

kernel::of_device_table!(
    OF_TABLE,
    <SaturnNi as platform::Driver>::IdInfo,
    [(kernel::of::DeviceId::new(c"cortina,ca8271a-ni"), ())]
);

impl platform::Driver for SaturnNi {
    type IdInfo = ();
    type Data<'bound> = Registration<SaturnNi>;
    const OF_ID_TABLE: Option<kernel::of::IdTable<Self::IdInfo>> = Some(&OF_TABLE);

    fn probe<'bound>(
        pdev: &'bound platform::Device<device::Core<'_>>,
        _info: Option<&'bound Self::IdInfo>,
    ) -> impl PinInit<Self::Data<'bound>, Error> + 'bound {
        let dev = pdev.as_ref();
        let port = dev::read_dev_u32(dev, c"cortina,port", 3);

        Registration::<SaturnNi>::register_ether(dev, 1, 1, move |ndev: &Device| {
            if port != 3 && port != 4 {
                dev_err!(dev, "only ports 3 and 4 reach the CPU\n");
                return Err(EINVAL);
            }

            let ni_io = pdev.io_request_by_index(0).ok_or(ENODEV)?.iomap_sized::<NI_SIZE>()?;
            let xram_io = pdev.io_request_by_index(1).ok_or(ENODEV)?.iomap_sized::<XRAM_SIZE>()?;
            let reset = Reset::get_optional(dev, None)?;
            let syscon = Syscon::from_phandle(dev, c"cortina,syscon")?;

            hw_init(&ni_io, port, reset.as_ref(), syscon.as_ref())?;

            if !ndev.read_of_addr(dev)? {
                ndev.set_random_addr();
            }
            set_mac_hw_at(&ni_io, port, &ndev.dev_addr())?;

            let phy = ndev.connect_phy::<SaturnNi>(dev)?;
            phy.set_max_speed(SPEED_1000 as u32);
            phy.attached_info();

            // SAFETY: HZ is a positive constant.
            let hz = unsafe { bindings::config_hz() };
            ndev.set_watchdog_timeo(2 * hz);
            ndev.set_mtu_range(ETH_MIN_MTU, ETH_DATA_LEN);

            let ni = ni_io.into_devres()?;
            let xram = xram_io.into_devres()?;

            dev_info!(dev, "port {} through the XRAM, polled (Rust)\n", port);

            Ok(try_pin_init!(SaturnNiData {
                ni,
                xram,
                port,
                phy,
                napi <- Napi::new(),
                state <- new_spinlock_irq!(State {
                    link: 0,
                    speed: SPEED_UNKNOWN,
                    duplex: DUPLEX_UNKNOWN,
                    tx_pending: false,
                    stats: [0; STAT_COUNT],
                    poll: None,
                    txbuf: [0; TXBUF],
                }),
            }))
        })
    }
}

impl dev::Driver for SaturnNi {
    type Data = SaturnNiData;
    const DRIVER_NAME: &'static CStr = c"saturn-ni";
    const STAT_NAMES: &'static [&'static CStr] = &[
        c"rx_not_valid",
        c"rx_dropped_by_mac",
        c"rx_runt",
        c"rx_oversize",
        c"rx_jabber",
        c"rx_crc_errors",
        c"rx_xram_errors",
        c"tx_busy",
    ];

    fn napi(data: &Self::Data) -> &Napi {
        &data.napi
    }

    fn open(dev: &Device, data: &Self::Data) -> Result {
        {
            let g = data.ni.try_access().ok_or(ENODEV)?;
            let ni = &*g;
            ni.try_write32(XRAM_RX_TOP << 16 | XRAM_RX_BASE, XRAM_ADRCFG_RX)?;
            ni.try_write32(XRAM_TX_TOP << 16 | XRAM_TX_BASE, XRAM_ADRCFG_TX)?;
        }
        // The new bounds are taken when the paths are re-enabled.
        data.xram_kick(XRAM_CFG_RX_DIS | XRAM_CFG_TX_DIS)?;
        data.set_rx_mode_inner(dev);

        {
            let mut st = data.state.lock();
            st.link = 0;
            st.speed = SPEED_UNKNOWN;
            st.duplex = DUPLEX_UNKNOWN;
            st.tx_pending = false;
        }

        data.napi.enable();
        data.phy.start();
        dev.start_queue();

        let timer = PollTimer::start(&data.napi, Delta::from_millis(POLL_MS))?;
        data.state.lock().poll = Some(timer);
        Ok(())
    }

    fn stop(dev: &Device, data: &Self::Data) -> Result {
        dev.stop_queue();
        data.phy.stop();
        // Cancel the poll timer outside the lock (cancellation may sleep).
        let timer = data.state.lock().poll.take();
        drop(timer);
        data.napi.disable();
        data.mac_enable(false)?;
        {
            let g = data.ni.try_access().ok_or(ENODEV)?;
            rmw(&*g, XRAM_CFG, 0, XRAM_CFG_RX_DIS | XRAM_CFG_TX_DIS)?;
        }
        Ok(())
    }

    fn start_xmit(dev: &Device, data: &Self::Data, skb: SkBuff) -> TxResult {
        match data.start_xmit_inner(dev, skb) {
            Ok(r) => r,
            Err(_) => {
                dev.add_tx_errors(1);
                TxResult::Ok
            }
        }
    }

    fn set_rx_mode(dev: &Device, data: &Self::Data) {
        data.set_rx_mode_inner(dev);
    }

    fn set_mac_address(dev: &Device, data: &Self::Data) -> Result {
        data.set_mac_hw(&dev.dev_addr())
    }

    fn tx_timeout(dev: &Device, data: &Self::Data, _txqueue: u32) {
        dev.add_tx_errors(1);
        {
            let mut st = data.state.lock();
            let _ = data.xram_kick(XRAM_CFG_TX_DIS);
            st.tx_pending = false;
        }
        dev.wake_queue();
    }

    fn poll(dev: &Device, data: &Self::Data, napi: &Napi, budget: i32) -> i32 {
        data.tx_done(dev);

        let mut work = 0;
        while work < budget {
            match data.rx_one(dev, napi) {
                Ok(true) => work += 1,
                _ => break,
            }
        }

        if work < budget {
            let _ = napi.complete_done(work);
            // Polling mode: the periodic timer reschedules NAPI.
        }
        work
    }

    fn adjust_link(_dev: &Device, data: &Self::Data) {
        data.adjust_link_inner();
    }

    fn stat(data: &Self::Data, index: usize) -> u64 {
        data.state.lock().stats.get(index).copied().unwrap_or(0)
    }
}

/// Resets and configures the NI block for one port, during set-up.
fn hw_init(
    ni: &IoMem<'_, NI_SIZE>,
    port: u32,
    reset: Option<&Reset>,
    syscon: Option<&Syscon>,
) -> Result {
    if let Some(r) = reset {
        r.assert()?;
        r.deassert()?;
    }

    // Wait for the block's self-initialisation (100 us steps, up to 500 ms).
    let mut ready = false;
    for _ in 0..5000 {
        if ni.try_read32(NI_INIT_DONE)? & NI_INIT_DONE_BIT != 0 {
            ready = true;
            break;
        }
        fsleep(Delta::from_micros(100));
    }
    if !ready {
        return Err(ETIMEDOUT);
    }

    // Release the interface and the MAC of the port, route it to the CPU.
    rmw(ni, NI_INTF_RST, ni_intf_rst_port(port), 0)?;
    rmw(ni, NI_STATIC_CFG, NI_STATIC_PORT_TO_CPU, port | NI_STATIC_MIB_MODES)?;

    if let Some(s) = syscon {
        s.update_bits(GLOBAL_IO_DRIVE, GLOBAL_IO_DRIVE_GMAC, GLOBAL_IO_DRIVE_GMAC_V)?;
    }

    let off = ni_port(port);
    rmw(ni, off + PT_RXMAC_CFG, PT_RXMAC_RX_EN, 0)?;
    rmw(ni, off + PT_TXMAC_CFG, PT_TXMAC_TX_EN, 0)?;
    rmw(ni, XRAM_CFG, 0, XRAM_CFG_RX_DIS | XRAM_CFG_TX_DIS)
}

/// Writes the station address during set-up, before the data is placed.
fn set_mac_hw_at(ni: &IoMem<'_, NI_SIZE>, port: u32, m: &[u8; 6]) -> Result {
    ni.try_write32(
        (m[0] as u32) << 24 | (m[1] as u32) << 16 | (m[2] as u32) << 8 | m[3] as u32,
        NI_MAC_ADDR0,
    )?;
    ni.try_write32(m[4] as u32, NI_MAC_ADDR1)?;
    rmw(ni, ni_port(port) + PT_STATIC_CFG, PT_STATIC_MAC_ADDR6, (m[5] as u32) << 24)
}

kernel::module_platform_driver! {
    type: SaturnNi,
    name: "saturn_ni_rust",
    description: "Cortina Access CA8271x management Ethernet (Rust)",
    license: "GPL",
}
