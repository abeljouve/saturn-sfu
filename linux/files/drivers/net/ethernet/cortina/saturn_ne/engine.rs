// SPDX-License-Identifier: GPL-2.0-or-later

//! The part of the network engine every port shares: register access, the
//! tables of the forwarding engine, the traffic manager, the buffer pools of
//! the CPU queue manager and the global state of the CPU transmit DMA.
//!
//! After reset the forwarding engine drops every frame: all its port and VLAN
//! tables read zero and nothing is flooded. [`Engine::init`] programs the
//! minimum that lets a frame travel between a front port and a CPU port:
//!
//! - the pipeline length and the receive multiplexer of the network interface
//!   block, the output demultiplexer of the layer-3 engine;
//! - the internal buffers and the egress scheduler of the traffic manager;
//! - the identity map from physical to logical source port, the map from
//!   logical destination port to traffic-manager port;
//! - forwarding of frames whose VLAN is unknown (no VLAN is ever created), to
//!   a flooding group;
//! - no address learning: every frame is flooded to the members of the group
//!   that the membership map of its source port allows.
//!
//! [`Engine::add_port`] then pairs one front port with one CPU port: both are
//! put in the flooding group and each is only allowed to reach the other.
//! Frames sent by the CPU carry a tag that names the egress port and bypass
//! the forwarding decision.
//!
//! A received frame is not always found in the FIFOs of the CPU port its
//! source port is paired with. The frames of the PON do not go through the
//! layer-2 engine at all: the network interface block hands what its WAN
//! port receives straight to the layer-3 engine, which sends what it does
//! not route to CPU port 0. The engine therefore keeps the network device of
//! every port that is up, by logical port, so that the port that polls a
//! frame can hand it to the device of its source port. The logical PON
//! ports are for the same reason no target of the flooding group.
//!
//! Towards the PON the layer-2 engine has two switches, both closed until
//! the control state of the PON opens them and closed again whenever the
//! port goes dark:
//!
//! - the route of the logical port of an LLID index, to the PON MAC or to a
//!   sink ([`Engine::set_pon_egress`]): closed, nothing reaches the upstream
//!   queues of the index, whoever sent it;
//! - what becomes of the frames the layer-3 engine routes to the PON
//!   ([`Engine::set_pon_forward`]). The layer-3 engine does not name the
//!   logical port: it names [`PORT_PON_FWD`], which is no port, and hands
//!   the frame back to the layer-2 engine. There a table looked up by the
//!   destination a frame comes in with gives it the logical port of the
//!   index, or the sink, and makes it skip the forwarding decision. The
//!   frames the CPU sends do not go through that table. The logical port
//!   is an egress port of the layer-2 engine only while this switch is
//!   open: closed, its egress entry is left empty, as nothing but the tag
//!   of a frame of the CPU needs it.
//!
//! Both are written in full whatever happens to one of their entries, then
//! read back, and the control state of the PON reads them back again at
//! every audit ([`Engine::pon_tables`]): it alone decides what a write that
//! did not take means. Every access to these tables, the reports of debugfs
//! included, is made under the same lock, so that no two accesses share the
//! access registers of a table at once.
//!
//! The queue manager also carries the frames the layer-3 engine sends from
//! one front port to another, which never reach the CPU. Those need a
//! buffer pool of their own, managed by the hardware: stored in the pools of
//! the CPU ports, which software refills, such frames leave with the right
//! length and a stale body as soon as they follow one another closely.

use kernel::device;
use kernel::io::mem::DevresIoMem;
use kernel::io::Io;
use kernel::net::dev::{Device, RxTarget, Syscon};
use kernel::net::dmabuf::DmaBuf;
use kernel::net::frag::FragPool;
use kernel::prelude::*;
use kernel::sync::atomic::{Atomic, Relaxed};
use kernel::sync::{new_mutex, new_spinlock_irq, Mutex, SpinLockIrq};
use kernel::time::{delay::fsleep, Delta};

use crate::epon_core::switch::{self, Tables as PonTables};
use crate::l3fe;
use crate::regs::*;

/// Buffers per pool. Two pools feed the CPU ports.
pub(crate) const POOL_BUFS: usize = 256;
/// Size of one receive buffer.
pub(crate) const BUF_SIZE: usize = 2048;
/// The descriptors and the push registers leave out the low bits of an address.
const BUF_ALIGN: usize = 128;
/// Bytes the hardware leaves unused at the start of every buffer.
pub(crate) const HEAD_ROOM: usize = 32;
const POOLS: usize = 2;
/// First buffer identifier of each pool.
const POOL_BID_START: [u32; POOLS] = [256, 1024];
/// Pool of the frames forwarded between front ports, the pool profile that
/// names it and its first buffer identifier.
pub(crate) const FWD_POOL: u32 = 4;
const FWD_POOL_PROFILE: usize = 2;
const FWD_POOL_BID_START: u32 = 2000;
/// Largest number of buffers the forwarding pool may be given.
const FWD_POOL_MAX: usize = 8192;
/// Buffer identifiers the queue manager has in all.
const BID_COUNT: u32 = 0x4000;

// No two pools may share a buffer identifier.
const _: () = {
    assert!(POOL_BID_START[0] + POOL_BUFS as u32 <= POOL_BID_START[1]);
    assert!(POOL_BID_START[1] + POOL_BUFS as u32 <= FWD_POOL_BID_START);
    assert!(FWD_POOL_BID_START + FWD_POOL_MAX as u32 <= BID_COUNT);
};
/// Receive FIFOs of one CPU port: eight queues of 128 descriptors.
pub(crate) const FIFO_BYTES: usize = 512;
pub(crate) const VOQS: usize = 8;
/// Multicast group used to flood frames of unknown VLAN.
const FLOOD_GROUP: u32 = 1;
/// Replication entry of the layer-3 engine as a flooding target: the one
/// after those of CPU port 0.
const L3_MC_ENTRY: u32 = 2;
/// Port count of the CPU side of the queue manager.
const CPU_PORTS: u32 = 8;

/// Sleeps for `n` milliseconds.
pub(crate) fn sleep_ms(n: i64) {
    fsleep(Delta::from_millis(n));
}

/// Two-bit selector of the layer-3 output demultiplexer for 16 logical ports
/// starting at `first`: the CPU queue manager for the front ports and the CPU
/// ports, the layer-2 engine for everything else.
const fn demux_word(first: u32) -> u32 {
    let mut w = 0;
    let mut i = 0;
    while i < 16 {
        let p = first + i;
        let to_qm = p <= 6 || (p >= 16 && p <= 23) || p == 29 || p == 31;
        if !to_qm {
            w |= 2 << (2 * i);
        }
        i += 1;
    }
    w
}

/// Traffic-manager port of the sink: what is sent there goes nowhere.
const PDPID_SINK: u32 = 0xf;

/// Traffic-manager port of logical destination port `ldpid`. The logical PON
/// ports go to the sink until [`Engine::set_pon_egress`] opens them, and so
/// does the destination that stands for them in the layer-3 engine, should
/// a frame ever keep it.
const fn pdpid(ldpid: u32) -> u32 {
    match ldpid {
        0..=7 => ldpid,
        8..=0xf => 0xc,
        0x10..=0x17 => 9,
        0x18 => 0xa,
        0x19 => 0xd,
        0x1a => 0xc,
        0x1b => 0xb,
        0x1d => 9,
        PORT_PON_FWD | 0x1e..=0x3f => PDPID_SINK,
        _ => 0,
    }
}

/// Upstream queue, among the eight of an LLID index, of the frames the
/// layer-3 engine routes to the PON: the lowest priority, which leaves the
/// frames of the link their own.
const PON_FWD_QUEUE: u32 = 0;
/// Entries of the table of behaviours by destination that one destination
/// has: one per class.
const DPB_CLASSES: u32 = 8;
/// Sets of the map from logical to traffic-manager port: with and without
/// the deep-buffer flag, each twice.
const ARB_SETS: u32 = 4;
/// LLID indexes of the PON, each with its logical port.
pub(crate) const PON_INDEXES: u32 = 32;

/// Faults the bench kernel can inject into the switches towards the PON
/// ([`Engine::set_pon_faults`]): writes to the table of behaviours by
/// destination, to the routes, and every read back, are not made and fail.
pub(crate) const FAULT_FORWARD: u32 = 1 << 0;
pub(crate) const FAULT_EGRESS: u32 = 1 << 1;
pub(crate) const FAULT_READ: u32 = 1 << 2;

/// Entry of the table of behaviours by destination for the frames routed
/// to the PON: to upstream queue `queue` of LLID index `index`, or to the
/// sink.
const fn pon_forward_word(to: Option<(u32, u32)>) -> u32 {
    match to {
        Some((index, queue)) => {
            DPB_BYPASS | (PORT_PON_LLID0 + (index & 0x1f)) << DPB_LDPID_SHIFT | (queue & DPB_COS)
        }
        None => DPB_BYPASS | PORT_SINK << DPB_LDPID_SHIFT,
    }
}

/// How a front port is paired with its CPU port.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pairing {
    /// Both ways.
    Lan,
    /// From the port to the CPU only: nothing the forwarding engine decides
    /// can leave through the port, which is on the WAN side.
    WanReceiveOnly,
}

/// Membership identifier of a logical port: its bit in the 16-bit member maps
/// of the VLAN tables.
const fn membership_id(port: u32) -> u32 {
    match port {
        0..=7 => port,
        0x10 => 8,
        0x11 => 9,
        0x13 => 0xa,
        0x14..=0x17 => port - 0x14 + 0xb,
        0x18 | 0x19 => 0xf,
        0x20..=0x3f => 7,
        _ => 0,
    }
}

/// Software view of the flooding group.
struct L2State {
    /// Replication entries in use, one bit each.
    mce_vec: u64,
    /// Membership identifiers of the members.
    member_mask: u32,
    /// Front ports paired both ways so far.
    lans: u32,
    /// The front port paired both ways, with its CPU port, when there is
    /// exactly one.
    lan: Option<(u32, u32)>,
    /// Logical ports paired one way, one bit each.
    wans: u64,
    /// LLID index whose logical port takes the frames the layer-3 engine
    /// routes to the PON, and the upstream queue they are given.
    pon_forward: Option<u32>,
    pon_queue: u32,
    /// LLID indexes whose route the PON last asked open, one bit each.
    pon_egress: u32,
    /// Faults injected, bench kernel only.
    pon_faults: u32,
}

// The words the control state of the PON judges the tables by are those
// the driver writes.
const _: () = {
    assert!(switch::ROUTE_OPEN == PORT_PON && switch::ROUTE_SINK == PDPID_SINK);
    assert!(switch::INDEXES == PON_INDEXES as usize && switch::SETS == ARB_SETS as usize);
    assert!(switch::CLASSES == DPB_CLASSES as usize);
    assert!(switch::BYPASS == DPB_BYPASS && switch::LDPID == DPB_LDPID && switch::CLASS == DPB_COS);
    assert!(switch::LDPID_SHIFT == DPB_LDPID_SHIFT);
    assert!(switch::LLID0 == PORT_PON_LLID0 && switch::SINK == PORT_SINK);
    assert!(switch::EGRESS_OPEN == ELPB_WAN);
    assert!(pon_forward_word(None) == switch::word(None));
    assert!(pon_forward_word(Some((0, 3))) == switch::word(Some((0, 3))));
};

/// The shared part of the network engine.
#[pin_data]
pub(crate) struct Engine {
    io: DevresIoMem<NE_SIZE>,
    /// The system controller, which tells whether the layer-3 engine may be
    /// accessed at all.
    pub(crate) soc: Option<Syscon>,
    /// The buffers of the pools that feed the CPU ports. The hardware takes
    /// any address, so that a buffer given to the stack is replaced by a new
    /// one.
    #[pin]
    pub(crate) rx: FragPool,
    /// Frames of the CPU ports are copied, both ways, as asked for in
    /// debugfs: to compare, or to do without the rest.
    copy_frames: Atomic<u32>,
    /// Frames received by giving their buffer to the stack, frames sent from
    /// where the stack had them, and long frames sent by a copy.
    pub(crate) rx_given: Atomic<u32>,
    pub(crate) tx_direct: Atomic<u32>,
    pub(crate) tx_copied: Atomic<u32>,
    /// Memory of the forwarding pool. The hardware alone reads and writes
    /// it.
    fwd_pool: Option<DmaBuf>,
    /// Serialises read-modify-write of the queue manager registers that hold
    /// one field per CPU port.
    #[pin]
    qm_lock: SpinLockIrq<()>,
    #[pin]
    l2: Mutex<L2State>,
    /// Network devices of the ports that are up, by logical port.
    #[pin]
    rx_targets: SpinLockIrq<[Option<RxTarget>; PORT_COUNT as usize]>,
    /// State of the layer-3 engine. Taken before `l2`.
    #[pin]
    pub(crate) l3: Mutex<l3fe::State>,
}

impl Engine {
    /// `fwd_buffers` is the size of the forwarding pool, in buffers; with
    /// none, or when that much contiguous memory cannot be had, the engine
    /// works without the pool and forwards nothing between front ports.
    pub(crate) fn new(
        dev: &device::Device,
        io: DevresIoMem<NE_SIZE>,
        soc: Option<Syscon>,
        fwd_buffers: usize,
    ) -> Result<impl PinInit<Self, Error>> {
        let rx = FragPool::new(dev, BUF_SIZE, BUF_ALIGN, POOLS * POOL_BUFS)?;
        let fwd_buffers = core::cmp::min(fwd_buffers, FWD_POOL_MAX);
        let fwd_pool = if fwd_buffers == 0 {
            None
        } else {
            match DmaBuf::alloc_cached(dev, fwd_buffers * BUF_SIZE, false) {
                // The pool takes the address of its memory in units of 128
                // bytes.
                Ok(buf) if buf.dma_addr32(0).is_ok_and(|a| a & !QM_EQ_CFG0_ADDR == 0) => Some(buf),
                _ => {
                    dev_warn!(
                        dev,
                        "no memory for a forwarding pool of {} buffers: nothing is forwarded between front ports\n",
                        fwd_buffers
                    );
                    None
                }
            }
        };
        Ok(try_pin_init!(Self {
            io,
            soc,
            rx <- rx,
            copy_frames: Atomic::new(0),
            rx_given: Atomic::new(0),
            tx_direct: Atomic::new(0),
            tx_copied: Atomic::new(0),
            fwd_pool,
            qm_lock <- new_spinlock_irq!(()),
            l2 <- new_mutex!(L2State {
                mce_vec: 0,
                member_mask: 0,
                lans: 0,
                lan: None,
                wans: 0,
                pon_forward: None,
                pon_queue: PON_FWD_QUEUE,
                pon_egress: 0,
                pon_faults: 0,
            }),
            rx_targets <- new_spinlock_irq!([const { None }; PORT_COUNT as usize]),
            l3 <- new_mutex!(l3fe::State::new()),
        }))
    }

    /// Buffers of the forwarding pool.
    pub(crate) fn fwd_buffers(&self) -> usize {
        self.fwd_pool.as_ref().map_or(0, |p| p.size() / BUF_SIZE)
    }

    // ---- Register access ----

    pub(crate) fn rd(&self, off: usize) -> Result<u32> {
        let g = self.io.try_access().ok_or(ENODEV)?;
        (*g).try_read32(off)
    }

    pub(crate) fn wr(&self, off: usize, v: u32) -> Result {
        let g = self.io.try_access().ok_or(ENODEV)?;
        (*g).try_write32(v, off)
    }

    /// Clears the bits of `clear`, then sets those of `set`.
    pub(crate) fn rmw(&self, off: usize, clear: u32, set: u32) -> Result {
        let g = self.io.try_access().ok_or(ENODEV)?;
        let v = (*g).try_read32(off)?;
        (*g).try_write32((v & !clear) | set, off)
    }

    /// Waits for `mask` to read as set in `off`, sleeping between polls.
    fn wait_set(&self, off: usize, mask: u32, tries: u32) -> Result {
        for _ in 0..tries {
            if self.rd(off)? & mask != 0 {
                return Ok(());
            }
            fsleep(Delta::from_micros(100));
        }
        pr_err!("block not ready: {:#x} & {:#x} stays clear\n", off, mask);
        Err(ETIMEDOUT)
    }

    // ---- Indirect tables ----
    //
    // An access register is followed by the data words of one entry, most
    // significant word first.

    pub(crate) fn tbl_wait(&self, cmd: usize) -> Result {
        for _ in 0..TBL_POLLS {
            if self.rd(cmd)? & TBL_START == 0 {
                return Ok(());
            }
        }
        pr_err!("table access at {:#x} does not complete\n", cmd);
        Err(ETIMEDOUT)
    }

    pub(crate) fn tbl_write(&self, cmd: usize, index: u32, words: &[u32]) -> Result {
        let n = words.len();
        for (i, w) in words.iter().enumerate() {
            self.wr(cmd + 4 * (n - i), *w)?;
        }
        self.wr(cmd, TBL_START | TBL_WRITE | index)?;
        self.tbl_wait(cmd)
    }

    pub(crate) fn tbl_read(&self, cmd: usize, index: u32, words: &mut [u32]) -> Result {
        self.wr(cmd, TBL_START | index)?;
        self.tbl_wait(cmd)?;
        let n = words.len();
        for (i, w) in words.iter_mut().enumerate() {
            *w = self.rd(cmd + 4 * (n - i))?;
        }
        Ok(())
    }

    /// Reads entry `index`, lets `f` change it and writes it back, so that
    /// fields this driver does not know keep their value.
    fn tbl_update<const N: usize>(
        &self,
        cmd: usize,
        index: u32,
        f: impl FnOnce(&mut [u32; N]),
    ) -> Result {
        let mut words = [0u32; N];
        self.tbl_read(cmd, index, &mut words)?;
        f(&mut words);
        self.tbl_write(cmd, index, &words)
    }

    // ---- Initialisation ----

    /// Brings the engine from reset to a state where ports can be added.
    /// Sleeps.
    pub(crate) fn init(&self) -> Result {
        self.wait_set(NI_INIT_DONE, NI_INIT_DONE_BIT, 5000)?;
        self.init_ni()?;
        self.init_l2tm()?;
        self.init_l2fe()?;
        self.init_qm()?;
        self.init_lso()?;
        self.fill_pools()
    }

    fn init_ni(&self) -> Result {
        // Receive multiplexer: the delay to the next start of packet, which
        // is the pipeline length the forwarding engine must agree with (10
        // is also the reset value). The top four bits are a debug select;
        // they take the number of the PON port as on the software in
        // service, which designates no port.
        self.rmw(NI_RXMUX_CTRL, 0xffff_0000, PORT_PON << 28 | 10 << 16)?;
        self.rmw(
            L2FE_PIPELINE_CFG,
            L2FE_PIPELINE_CYCLES,
            10 << 1 | L2FE_PIPELINE_1P_IF_POP,
        )?;
        for n in 0..4 {
            self.rmw(
                NI_RXMUX_FC_THRESHOLD + 4 * n,
                mask(18, 10) | mask(8, 0),
                0x82 << 10 | 10,
            )?;
        }

        // Output of the layer-3 engine, normal and deep-queue sets.
        for (i, first) in [48, 32, 16, 0].into_iter().enumerate() {
            self.wr(NI_L3FE_DEMUX_48_63 + 4 * i, demux_word(first))?;
            self.wr(NI_L3FE_DQ_DEMUX_48_63 + 4 * i, demux_word(first))?;
        }
        self.wr(NI_INTERNAL_PORT_ID_CFG, 0x7e)?;
        self.rmw(NI_REG_1F8, mask(19, 14), 0x21 << 14)?;

        // No gigabit port on the management FIFO, counters in their default
        // mode.
        self.rmw(NI_STATIC_CFG, 0x0703_000f, 0x0200_000f)?;

        // Release the port interfaces. The XFI PCS resets are driven again
        // when a rate is programmed.
        self.wr(NI_INTF_RST, 0)?;

        self.rmw(
            NI_PKT_LEN_CFG,
            mask(25, 16) | mask(13, 0),
            NI_MIN_PKT << 16 | NI_MAX_PKT,
        )?;
        sleep_ms(1);
        self.rmw(NI_PKT_STORE_CFG, mask(13, 0), NI_MAX_PKT)?;

        // The replication vectors are the one table known not to come up
        // cleared.
        for i in 0..NI_MCE_ENTRIES {
            self.tbl_write(NI_MCE, i, &[0, 0])?;
        }
        Ok(())
    }

    fn init_l2tm(&self) -> Result {
        // Internal buffers: the second pool only, 29 private buffers per
        // port.
        self.wr(L2TM_QM_EQ_CFG, bit(31) | 29 << 20 | 8 << 16)?;
        self.wr(L2TM_QM_PRVT_PROFILE, 29)?;
        self.wr(L2TM_QM_THRESHOLD, 0x4000 << 16 | bit(15) | 0x21)?;

        // Egress scheduler: every port but 14, eight queues each. Writing
        // the queue enables alone clears the speed field of the same word
        // (4 at reset), as the software in service does.
        self.wr(L2TM_ES_CTRL, 0x8000_bfff)?;
        for i in 0..15 {
            self.wr(L2TM_ES_PORT_VOQ_ENA + 0xc * i, 0xff)?;
        }
        self.rmw(L2TM_REG_010, 0, bit(31))?;
        // Policers, shapers and tail drop stay off: their thresholds are not
        // programmed.
        self.rmw(L2TM_REG_418, 0, bit(31))
    }

    fn init_l2fe(&self) -> Result {
        for p in 0..PORT_COUNT {
            self.tbl_write(L2FE_IPPB, p, &[p])?;
            self.tbl_write(L2FE_MMSHP_CHK_ID_MAP, p, &[membership_id(p)])?;
            // Nothing may be reached until a port pair is added.
            self.tbl_write(L2FE_PORT_MMSHP_CHK, p, &[0, 0])?;
        }
        // Both halves of the map, with and without the deep-buffer flag: no
        // destination is diverted to the deep queues, which are not set up.
        for i in 0..256 {
            self.tbl_write(L2FE_ARB_PDPID_MAP, i, &[pdpid(i & 0x3f)])?;
        }
        // What the layer-3 engine routes to the PON goes to the sink until
        // the PON opens it. The pattern is the reset value: the table is
        // looked up for the destinations 0x18 to 0x1f.
        self.rmw(L2FE_DPB_CTRL, DPB_CTRL_PATTERN, PORT_PON_FWD >> 3)?;
        for class in 0..DPB_CLASSES {
            self.tbl_write(L2FE_DPB, (PORT_PON_FWD & 7) << 3 | class, &[pon_forward_word(None)])?;
        }
        self.rmw(
            L2FE_ARB_CTRL,
            ARB_CTRL_USE_HDR_A_DBUF_EN | ARB_CTRL_PORT7_EMPTY_WAIT,
            ARB_CTRL_DBUF_SEL | 0x12 << 26 | ARB_CTRL_KEEP_O_LSPID_FOR_MC,
        )?;

        for cmd in L2FE_VLAN_FIB {
            for i in 0..VLAN_FIB_ENTRIES {
                self.tbl_update::<4>(cmd, i, |w| w[2] |= VLAN_FIB2_STP_FORWARD)?;
            }
        }

        // Frames whose VLAN has no entry, which is all of them, are checked
        // against the member maps and flooded to one group.
        self.rmw(L2FE_VLAN_MODE_CFG, 0, bit(0))?;
        for i in 0..4 {
            self.wr(L2FE_TX_TPID + 4 * i, 0x8100)?;
        }
        self.rmw(L2FE_MEMSHIP_CFG, 0, bit(1) | bit(0))?;
        self.wr(L2FE_RX_UNKNOWN_VLAN_CFG, FLOOD_GROUP << 16 | bit(15))?;
        self.rmw(L2FE_TX_UNKNOWN_VLAN_CFG, mask(15, 0), bit(15))?;
        self.rmw(L2FE_TX_UNKNOWN_VLAN_STP_CFG, 0, bit(0))?;
        self.rmw(L2FE_VLAN_FWD_CFG, 0, L2FE_UNKNOWN_VLAN_FWD_ENA)?;

        // Address table: ageing and limits as usual, learning off. Events
        // that would need the CPU go to CPU port 0.
        self.wr(L2FE_FDB_CTRL, FDB_CTRL_VENDOR | FDB_CTRL_LRN_DIS)?;
        self.wr(L2FE_FDB_AGING_CFG, 0xef6 << 19 | 300)?;
        self.wr(L2FE_LEARN_CFG, 0x45)?;
        self.wr(L2FE_FDB_SW_AGING_START, 2)?;
        self.rmw(
            L2FE_SA_LEARN_FWD_CFG,
            mask(8, 0),
            bit(29) | 7 << 6 | PORT_CPU0,
        )?;
        self.rmw(
            L2FE_SA_LIMIT_FWD_CFG,
            mask(26, 25) | mask(21, 16) | mask(10, 9) | mask(5, 0),
            PORT_CPU0 << 16 | PORT_CPU0,
        )?;

        // One enable bit per stage, set once the tables are in place.
        self.rmw(L2FE_REG_1D4, 0, bit(4))?;
        self.rmw(L2FE_REG_74C, 0, bit(4))?;
        self.rmw(L2FE_MEMSHIP_CFG, 0, bit(4))?;
        self.rmw(L3FE_REG_0AC, 0, bit(31))?;
        self.rmw(L2FE_REG_700, 0, bit(8))
    }

    fn init_qm(&self) -> Result {
        self.wait_set(QM_INIT_STATUS, QM_INIT_DONE, 10_000)?;
        self.rmw(QM_RMU0_CTRL, QM_RMU0_RX_EN, 0)?;

        // Pool profile 0 (pools 0 and 1) for every CPU port, 32 bytes of head
        // room in each buffer.
        self.wr(qm_eq_profile(0), 0x10)?;
        for p in QM_DEST_PORTS_CPU {
            self.wr(QM_DEST_PORT_EQ_CFG + 4 * p, 0)?;
            self.rmw(
                QM_PORT_HEAD_ROOM + 4 * p,
                mask(21, 16) | mask(5, 0),
                (HEAD_ROOM as u32 / 16) << 16 | HEAD_ROOM as u32 / 16,
            )?;
        }
        let refill = (POOL_BUFS as u32 - 16) / 8;
        for e in 0..POOLS {
            let eq = qm_eq(e as u32);
            self.wr(eq + QM_EQ_CFG0, QM_EQ_CFG0_EN)?;
            self.wr(
                eq + QM_EQ_CFG1,
                (POOL_BUFS as u32) << QM_EQ_CFG1_COUNT_SHIFT | POOL_BID_START[e],
            )?;
            self.wr(
                eq + QM_EQ_CFG2,
                refill << 8 | QM_EQ_CFG2_CPU_EQ | QM_EQ_CFG2_SIZE_2048,
            )?;
            self.wr(eq + QM_EQ_CFG3, QM_EQ_CFG3_AXI)?;
            self.wr(eq + QM_EQ_CFG4, 0)?;
        }
        // The forwarding pool, for the destination ports that lead to the
        // front ports: the hardware cuts the memory into buffers itself.
        if let Some(pool) = &self.fwd_pool {
            self.wr(qm_eq_profile(FWD_POOL_PROFILE), FWD_POOL << 4 | FWD_POOL)?;
            for p in QM_DEST_PORTS_FRONT {
                self.wr(QM_DEST_PORT_EQ_CFG + 4 * p, FWD_POOL_PROFILE as u32)?;
            }
            let eq = qm_eq(FWD_POOL);
            self.wr(eq + QM_EQ_CFG0, pool.dma_addr32(0)? | QM_EQ_CFG0_EN)?;
            self.wr(
                eq + QM_EQ_CFG1,
                (self.fwd_buffers() as u32) << QM_EQ_CFG1_COUNT_SHIFT | FWD_POOL_BID_START,
            )?;
            self.wr(eq + QM_EQ_CFG2, QM_EQ_CFG2_SIZE_2048)?;
            self.wr(eq + QM_EQ_CFG3, QM_EQ_CFG3_AXI)?;
            self.wr(eq + QM_EQ_CFG4, 0)?;
        }
        // Take the pool configuration.
        self.wr(QM_LOAD_KEY, QM_LOAD_KEY_VALUE)?;
        self.wr(QM_EQ_LOAD, 0xffff)?;
        self.wr(QM_EQ_LOAD, 0)?;
        self.wr(QM_LOAD_KEY, 0)?;
        self.rmw(QM_GLB, bit(13) | bit(11), 0xff)?;

        // No interrupt until a port is opened.
        self.wr(QM_EPP_INT_EN, 0)?;
        self.wr(QM_EPP_INT_EN + 4, 0)?;
        self.wr(QM_REFILL_INT_EN, 0)?;

        // Descriptor FIFOs: one profile, 128 descriptors per queue.
        self.wr(QM_REG_4EC, 0)?;
        self.rmw(QM_EPP_FIFO_PROFILE, !0xe000_00f0, 0x20f2)?;
        for p in 0..CPU_PORTS as usize {
            self.rmw(QM_CPU_EPP_CFG + 4 * p, mask(2, 0), 0)?;
            for v in 0..VOQS {
                self.wr(QM_EPP_FIFO_CFG + 0x20 * p + 4 * v, 0)?;
            }
        }
        for n in 0..QM_ES_VOQ_ENA_COUNT {
            self.wr(QM_ES_VOQ_ENA + 4 * n, 0xff)?;
        }

        // Buffer manager: not used, left in its idle configuration.
        self.rmw(FBM_CTRL, 0, bit(10))?;
        self.wr(FBM_REG_00C, 0)?;
        self.wr(FBM_REG_010, 0)?;
        self.wr(FBM_REG_004, 0x6_0100)?;

        // Scheduler on, no CPU port served yet; receive on.
        self.wr(QM_ES_CTRL, QM_ES_ENABLE)?;
        self.rmw(QM_RMU0_CTRL, 0, QM_RMU0_RX_EN)
    }

    fn init_lso(&self) -> Result {
        for vp in 0..2 {
            self.wr(lso_vp(vp) + LSO_VP_CONTROL, 0xff)?;
        }
        self.rmw(LSO_AXIM2_CONFIG, mask(10, 8), 0x7aff)?;
        self.wr(LSO_AXI_USER_SEL0, 0x55_5555)?;
        for i in 0..4 {
            self.wr(LSO_AXI_USER_PAT + 4 * i, 0x0200_8080)?;
        }
        self.rmw(LSO_SS_CTRL, 0, bit(31))?;
        self.wr(LSO_CTRL, 0x2d)?;
        for n in 0..8 {
            self.wr(LSO_REG_E04 + 0x10 * n, 0x3003)?;
        }
        for vp in 0..2 {
            let v = lso_vp(vp);
            self.wr(v + LSO_VP_REG_060, 3)?;
            self.wr(v + LSO_VP_REG_06C, 0x01ff_ffff)?;
            self.wr(v + LSO_VP_REG_074, 1)?;
        }
        Ok(())
    }

    /// Number of buffers pool `e` asks for. The hardware stops asking
    /// (the flag of the counter clears) while a few slots are still free:
    /// that reads as no room, not as a failure.
    fn pool_room(&self, e: usize) -> Result<u32> {
        for _ in 0..100 {
            let v = self.rd(QM_INACTIVE_BID + 4 * e)?;
            if v & QM_INACTIVE_BID_VALID != 0 {
                return Ok(v & QM_INACTIVE_BID_COUNT);
            }
        }
        Ok(0)
    }

    /// Hands the buffers of both pools to the hardware, eight at a time for
    /// as long as it asks for more. It stops asking a few buffers short of
    /// the size of the pool.
    fn fill_pools(&self) -> Result {
        for e in 0..POOLS {
            let mut room = 0;
            for i in 0..POOL_BUFS {
                if i % 8 == 0 {
                    room = self.pool_room(e)?;
                }
                if room == 0 {
                    if i == 0 {
                        pr_err!("buffer pool {} takes no buffer\n", e);
                        return Err(ENOSPC);
                    }
                    break;
                }
                let addr = self.rx.lend(self.rx.alloc()?)?;
                if !self.push_buffer(0, addr, e as u32)? {
                    pr_err!("buffer pool {} does not take buffers\n", e);
                    return Err(ETIMEDOUT);
                }
                room -= 1;
            }
        }
        Ok(())
    }

    // ---- Buffers ----

    /// Gives an empty buffer back to pool `eqid` through the push register of
    /// CPU port `cpu`. Returns false when the hardware is not ready to take
    /// it; the caller keeps it and tries again later.
    pub(crate) fn push_buffer(&self, cpu: u32, addr: u32, eqid: u32) -> Result<bool> {
        let p = 8 * cpu as usize;
        for _ in 0..100 {
            if self.rd(QM_PUSH_STATUS + p)? & QM_PUSH_READY != 0 {
                self.wr(QM_PUSH + p, (addr & RXD_ADDR) | (eqid & RXD_EQID))?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether the frames of the CPU ports are to be copied.
    pub(crate) fn copies(&self) -> bool {
        self.copy_frames.load(Relaxed) != 0
    }

    /// The `cpu_path` file of debugfs.
    pub(crate) fn cpu_path_show(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        writeln!(f, "frames: {}", if self.copies() { "copied" } else { "in place" })?;
        writeln!(f, "received in place: {}", self.rx_given.load(Relaxed))?;
        writeln!(f, "sent in place: {}", self.tx_direct.load(Relaxed))?;
        writeln!(f, "long frames sent by a copy: {}", self.tx_copied.load(Relaxed))
    }

    /// `copy` copies every frame, `in-place` only the short ones.
    pub(crate) fn cpu_path_set(&self, line: &str) -> Result {
        let copy = match line.trim() {
            "copy" => 1,
            "in-place" => 0,
            _ => return Err(EINVAL),
        };
        self.copy_frames.store(copy, Relaxed);
        Ok(())
    }

    // ---- Ports ----

    /// Pairs front port `port` with CPU port `cpu`: frames received on one
    /// are flooded to the other and to nothing else. Paired one way, the
    /// port is opened and nothing is flooded to it or to its CPU port.
    pub(crate) fn add_port(&self, port: u32, cpu: u32, pairing: Pairing) -> Result {
        let wan = pairing == Pairing::WanReceiveOnly;
        let cpu_port = PORT_CPU0 + cpu;
        let mut l2 = self.l2.lock();

        self.tbl_update::<{ L2FE_ILPB_WORDS }>(L2FE_ILPB, port, |w| {
            w[1] = (w[1] & !(ILPB1_STP_MODE | ILPB1_STATION_MOVE_EN)) | ILPB1_STP_FORWARD;
            if wan {
                w[4] |= ILPB4_WAN_IND;
            }
        })?;
        self.tbl_update::<{ L2FE_ILPB_WORDS }>(L2FE_ILPB, cpu_port, |w| {
            w[1] = (w[1] & !(ILPB1_STP_MODE | ILPB1_STATION_MOVE_EN)) | ILPB1_STP_FORWARD_NO_LEARN;
        })?;
        if !wan {
            self.tbl_write(L2FE_ELPB, port, &[ELPB_LAN])?;
        }
        self.tbl_write(L2FE_ELPB, cpu_port, &[ELPB_LAN])?;

        // Each side may only reach the other; a receive-only port is
        // reached by nothing.
        self.tbl_write(L2FE_PORT_MMSHP_CHK, port, &[1 << cpu_port, 0])?;
        if wan {
            self.tbl_write(L2FE_PORT_MMSHP_CHK, cpu_port, &[0, 0])?;
        } else if port < 32 {
            self.tbl_write(L2FE_PORT_MMSHP_CHK, cpu_port, &[1 << port, 0])?;
        } else {
            self.tbl_write(L2FE_PORT_MMSHP_CHK, cpu_port, &[0, 1 << (port - 32)])?;
        }

        // Two replication targets, then the group vector and the member maps.
        // A port paired one way brings none: nothing is flooded to it, and
        // its own frames are not flooded. Its CPU port as a target would
        // only get a copy of every frame of the other ports, which the
        // member map of their source port does not hold back.
        if !wan {
            for (i, ldpid) in [port, cpu_port].into_iter().enumerate() {
                let entry = 2 * cpu + i as u32;
                let w3 = ldpid << 4 | MC_FIB3_COS1 | MC_FIB3_COS_CMD | MC_FIB3_KEEP_O_LSPID;
                self.tbl_write(L2FE_ARB_MC_FIB, entry, &[0, 0, 0, w3])?;
                l2.mce_vec |= 1 << entry;
            }
        }
        l2.member_mask |= 1 << membership_id(port) | 1 << membership_id(cpu_port);
        if wan {
            l2.wans |= 1 << port;
        } else {
            l2.lans += 1;
            l2.lan = if l2.lans == 1 { Some((port, cpu)) } else { None };
        }
        self.tbl_write(
            NI_MCE,
            FLOOD_GROUP,
            &[(l2.mce_vec & 0xffff_ffff) as u32, (l2.mce_vec >> 32) as u32],
        )?;
        let members = l2.member_mask | bit(15);
        self.wr(L2FE_RX_UNKNOWN_VLAN_CFG, FLOOD_GROUP << 16 | members)?;
        self.rmw(L2FE_TX_UNKNOWN_VLAN_CFG, mask(15, 0), members)
    }

    /// The front port whose frames can be sent through the layer-3 engine,
    /// with its CPU port: the only port of the engine paired both ways, with
    /// CPU port 0. The flooding group is shared by every such port and the
    /// layer-3 engine hands what it does not forward to CPU port 0, so that
    /// two of them could not be told apart. The ports paired one way do not
    /// count: their frames are not flooded.
    pub(crate) fn l3_port(&self) -> Option<(u32, u32)> {
        self.l2.lock().lan.filter(|&(_, cpu)| cpu == 0)
    }

    /// Whether the layer-3 engine can route the frames of logical port
    /// `port`, and route frames to it: the front port of [`Engine::l3_port`]
    /// and, beside it, the logical port of the first LLID index of the PON.
    pub(crate) fn l3_routes(&self, port: u32) -> bool {
        let l2 = self.l2.lock();
        match l2.lan.filter(|&(_, cpu)| cpu == 0) {
            Some((lan, _)) => port == lan || (port == PORT_PON_LLID0 && l2.wans >> port & 1 != 0),
            None => false,
        }
    }

    /// The logical port whose device is `dev`, when that device is up.
    pub(crate) fn port_of(&self, dev: &Device) -> Option<u32> {
        let targets = self.rx_targets.lock();
        (0..PORT_COUNT).find(|&p| targets[p as usize].as_ref().is_some_and(|t| t.is(dev)))
    }

    /// Sends the frames received on the front port through the layer-3
    /// engine (`on`), or straight to its CPU port.
    ///
    /// The layer-3 engine becomes a flooding target, and the only one: the
    /// member map of the source port does not keep a flooded frame away from
    /// the CPU port, which would get every frame twice. What the layer-3
    /// engine does not forward reaches the CPU port by its default action,
    /// with the front port as its source.
    pub(crate) fn set_l3_path(&self, on: bool) -> Result {
        let l2 = self.l2.lock();
        let (port, cpu) = l2.lan.filter(|&(_, cpu)| cpu == 0).ok_or(EOPNOTSUPP)?;
        let cpu_port = PORT_CPU0 + cpu;
        let vec = |v: u64| [(v & 0xffff_ffff) as u32, (v >> 32) as u32];
        let reach = |p: u32| [1u32 << p, 0];
        if !on {
            self.tbl_write(L2FE_PORT_MMSHP_CHK, port, &reach(cpu_port))?;
            self.tbl_write(NI_MCE, FLOOD_GROUP, &vec(l2.mce_vec))?;
            for p in [PORT_L3_LAN, PORT_L3_WAN] {
                self.tbl_write(L2FE_PORT_MMSHP_CHK, p, &[0, 0])?;
            }
            return Ok(());
        }
        // Frames the layer-3 engine hands back to the layer-2 engine are
        // forwarded without learning, and may only reach the front port.
        for p in [PORT_L3_LAN, PORT_L3_WAN] {
            self.tbl_write(L2FE_ELPB, p, &[ELPB_LAN])?;
        }
        for p in [PORT_L3_WAN, PORT_L3_LAN] {
            self.tbl_update::<{ L2FE_ILPB_WORDS }>(L2FE_ILPB, p, |w| {
                w[1] = (w[1] & !(ILPB1_STP_MODE | ILPB1_STATION_MOVE_EN | ILPB1_SA_MOVE_DIS_FWD))
                    | ILPB1_STP_FORWARD_NO_LEARN;
            })?;
        }
        let w3 = PORT_L3_LAN << 4 | MC_FIB3_COS1 | MC_FIB3_COS_CMD | MC_FIB3_KEEP_O_LSPID;
        self.tbl_write(L2FE_ARB_MC_FIB, L3_MC_ENTRY, &[0, 0, 0, w3])?;
        for p in [PORT_L3_LAN, PORT_L3_WAN] {
            self.tbl_write(L2FE_PORT_MMSHP_CHK, p, &reach(port))?;
        }
        self.tbl_write(L2FE_PORT_MMSHP_CHK, port, &reach(PORT_L3_LAN))?;
        self.tbl_write(NI_MCE, FLOOD_GROUP, &vec(1 << L3_MC_ENTRY))
    }

    /// Writes an entry of a switch towards the PON, unless a fault is
    /// injected there.
    fn pon_write(&self, l2: &L2State, fault: u32, cmd: usize, index: u32, word: u32) -> Result {
        if l2.pon_faults & fault != 0 {
            return Err(ETIMEDOUT);
        }
        self.tbl_write(cmd, index, &[word])
    }

    /// Reads an entry of a switch towards the PON back.
    fn pon_read(&self, l2: &L2State, cmd: usize, index: u32) -> Result<u32> {
        if l2.pon_faults & FAULT_READ != 0 {
            return Err(ETIMEDOUT);
        }
        let mut w = [0u32; 1];
        self.tbl_read(cmd, index, &mut w)?;
        Ok(w[0])
    }

    /// Writes `word` to entries `index` of table `cmd`, every one of them
    /// whatever becomes of the others, then reads them back. `EIO` when one
    /// does not read back `word`, or the error of the read.
    fn pon_write_all(
        &self,
        l2: &L2State,
        fault: u32,
        cmd: usize,
        index: impl Iterator<Item = u32> + Clone,
        word: u32,
    ) -> Result {
        for i in index.clone() {
            let _ = self.pon_write(l2, fault, cmd, i, word);
        }
        for i in index {
            if self.pon_read(l2, cmd, i)? != word {
                return Err(EIO);
            }
        }
        Ok(())
    }

    /// Routes the logical PON port of LLID index `index` to the PON MAC
    /// (`open`) or back to the sink, in every set of the map, and reads the
    /// route back.
    pub(crate) fn set_pon_egress(&self, index: u32, open: bool) -> Result {
        let mut l2 = self.l2.lock();
        let index = index % PON_INDEXES;
        let ldpid = PORT_PON_LLID0 + index;
        let to = if open { PORT_PON } else { PDPID_SINK };
        if open {
            l2.pon_egress |= 1 << index;
        } else {
            l2.pon_egress &= !(1 << index);
        }
        let entries = (0..ARB_SETS).map(|set| 64 * set + ldpid);
        self.pon_write_all(&l2, FAULT_EGRESS, L2FE_ARB_PDPID_MAP, entries, to)
    }

    /// Writes what becomes of the frames the layer-3 engine routes to the
    /// PON, and reads it back: every class of [`PORT_PON_FWD`] to one
    /// upstream queue of LLID index `to.0`, or to the sink.
    fn write_pon_forward(&self, l2: &L2State, to: Option<(u32, u32)>) -> Result {
        let entries = (0..DPB_CLASSES).map(|class| (PORT_PON_FWD & 7) << 3 | class);
        self.pon_write_all(l2, FAULT_FORWARD, L2FE_DPB, entries, pon_forward_word(to))
    }

    /// Lets the frames the layer-3 engine routes to the PON reach the
    /// logical port of LLID index `index` (`open`), or sends them to the
    /// sink, and reads the switch back. Only the first index can be
    /// opened. This is not the route of the logical port, which
    /// [`Engine::set_pon_egress`] opens on its own conditions: a frame
    /// leaves when both are open.
    ///
    /// Closing writes everything the switch is made of, whatever the
    /// state recorded and whatever happens to one entry: every class of
    /// the table, the egress entry of the port, and the route of
    /// [`PORT_PON_FWD`] itself, which no write of the driver ever opens.
    pub(crate) fn set_pon_forward(&self, index: u32, open: bool) -> Result {
        let mut l2 = self.l2.lock();
        let index = index % PON_INDEXES;
        let ldpid = PORT_PON_LLID0 + index;
        if open {
            if index != 0 {
                return Err(EOPNOTSUPP);
            }
            // The egress port first, the frames last. Recorded at once: a
            // failure half way is followed by the caller closing again.
            l2.pon_forward = Some(index);
            let port = self.pon_write_all(&l2, FAULT_FORWARD, L2FE_ELPB, [ldpid].into_iter(), ELPB_WAN);
            let frames = self.write_pon_forward(&l2, Some((index, l2.pon_queue)));
            return port.and(frames);
        }
        l2.pon_forward = None;
        // The frames first, then the egress port, then the route of the
        // destination; each even if the one before failed.
        let frames = self.write_pon_forward(&l2, None);
        let port = self.pon_write_all(&l2, FAULT_FORWARD, L2FE_ELPB, [ldpid].into_iter(), 0);
        let fwd = (0..ARB_SETS).map(|set| 64 * set + PORT_PON_FWD);
        let route = self.pon_write_all(&l2, FAULT_FORWARD, L2FE_ARB_PDPID_MAP, fwd, PDPID_SINK);
        frames.and(port).and(route)
    }

    /// Chooses the upstream queue of the frames routed to the PON. The
    /// queue of the frames of the CPU, the OAM of the link among them, is
    /// not one: routed frames there could hold the OAM back until the OLT
    /// takes the registration back.
    pub(crate) fn set_pon_queue(&self, queue: u32) -> Result {
        if queue >= DPB_CLASSES || queue == PON_CONTROL_QUEUE {
            return Err(EINVAL);
        }
        let mut l2 = self.l2.lock();
        l2.pon_queue = queue;
        match l2.pon_forward {
            Some(index) => self.write_pon_forward(&l2, Some((index, queue))),
            None => Ok(()),
        }
    }

    /// The LLID index the frames routed to the PON are let through to, and
    /// the upstream queue they are given.
    pub(crate) fn pon_forward(&self) -> (Option<u32>, u32) {
        let l2 = self.l2.lock();
        (l2.pon_forward, l2.pon_queue)
    }

    /// Reads every entry of the switches towards the PON back, under the
    /// lock of their writes.
    pub(crate) fn pon_tables(&self) -> Result<PonTables> {
        let l2 = self.l2.lock();
        self.pon_tables_locked(&l2)
    }

    fn pon_tables_locked(&self, l2: &L2State) -> Result<PonTables> {
        // Every word is read over.
        let mut t = PonTables::CLOSED;
        for set in 0..ARB_SETS {
            for i in 0..PON_INDEXES {
                t.route[i as usize][set as usize] =
                    self.pon_read(l2, L2FE_ARB_PDPID_MAP, 64 * set + PORT_PON_LLID0 + i)?;
            }
            t.route_fwd[set as usize] = self.pon_read(l2, L2FE_ARB_PDPID_MAP, 64 * set + PORT_PON_FWD)?;
        }
        for class in 0..DPB_CLASSES {
            t.dpb[class as usize] = self.pon_read(l2, L2FE_DPB, (PORT_PON_FWD & 7) << 3 | class)?;
        }
        for i in 0..PON_INDEXES {
            t.elpb[i as usize] = self.pon_read(l2, L2FE_ELPB, PORT_PON_LLID0 + i)?;
        }
        Ok(t)
    }

    /// Writes the report of the switches towards the PON: what the PON
    /// last asked, then every entry as read back, then how the control
    /// state of the PON judges them.
    pub(crate) fn pon_show(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let l2 = self.l2.lock();
        write!(f, "asked: routes {:#010x}, switch ", l2.pon_egress)?;
        match l2.pon_forward {
            Some(i) => write!(f, "open to LLID index {}", i)?,
            None => write!(f, "closed")?,
        }
        writeln!(f, ", upstream queue {}, faults {:#x}", l2.pon_queue, l2.pon_faults)?;
        let t = match self.pon_tables_locked(&l2) {
            Ok(t) => t,
            Err(e) => return writeln!(f, "unreadable ({:?})", e),
        };
        drop(l2);
        for (i, sets) in t.route.iter().enumerate() {
            writeln!(
                f,
                "route {:#04x}: {:#x} {:#x} {:#x} {:#x}",
                PORT_PON_LLID0 + i as u32,
                sets[0],
                sets[1],
                sets[2],
                sets[3]
            )?;
        }
        let r = &t.route_fwd;
        writeln!(f, "route {:#04x}: {:#x} {:#x} {:#x} {:#x}", PORT_PON_FWD, r[0], r[1], r[2], r[3])?;
        write!(f, "dpb {:#04x}..{:#04x}:", (PORT_PON_FWD & 7) << 3, ((PORT_PON_FWD & 7) << 3) + DPB_CLASSES - 1)?;
        for w in t.dpb.iter() {
            write!(f, " {:#x}", w)?;
        }
        writeln!(f)?;
        for (i, e) in t.elpb.iter().enumerate() {
            if *e != 0 || i == 0 {
                writeln!(f, "elpb {:#04x}: {:#010x}", PORT_PON_LLID0 + i as u32, e)?;
            }
        }
        let v = t.routes();
        writeln!(
            f,
            "read: routes {:#010x}, switch {:#010x}, stray {}",
            v.egress,
            v.forward,
            if v.stray { "yes" } else { "no" }
        )
    }

    /// Injects faults into the switches towards the PON, or none: for the
    /// bench kernel, whose PON has no fibre.
    #[cfg(CONFIG_CORTINA_SATURN_NE_FAULTS)]
    pub(crate) fn set_pon_faults(&self, faults: u32) -> Result {
        if faults & !(FAULT_FORWARD | FAULT_EGRESS | FAULT_READ) != 0 {
            return Err(EINVAL);
        }
        self.l2.lock().pon_faults = faults;
        Ok(())
    }

    /// Opens entry `class` of the switch of the routed frames to upstream
    /// queue 0 of LLID index 0 behind the back of the control state of the
    /// PON, as a write from outside the driver would, but under the lock
    /// of the writes, so that no write of the driver can undo it before the
    /// audit reads it. For the bench kernel, to show that the audit catches
    /// it.
    #[cfg(CONFIG_CORTINA_SATURN_NE_FAULTS)]
    pub(crate) fn pon_stray(&self, class: u32) -> Result {
        if class >= DPB_CLASSES {
            return Err(EINVAL);
        }
        let _l2 = self.l2.lock();
        self.tbl_write(L2FE_DPB, (PORT_PON_FWD & 7) << 3 | class, &[pon_forward_word(Some((0, 0)))])
    }

    /// Makes `dev` the device that gets the frames received from logical
    /// port `port`, whichever port polls them.
    pub(crate) fn rx_claim(&self, port: u32, dev: &Device) {
        let target = RxTarget::new(dev);
        let old = match self.rx_targets.lock().get_mut(port as usize) {
            Some(slot) => slot.replace(target),
            None => Some(target),
        };
        drop(old);
    }

    /// Forgets the device of logical port `port`: its frames are dropped
    /// from now on. Must be called before the device goes away.
    pub(crate) fn rx_release(&self, port: u32) {
        let old = self
            .rx_targets
            .lock()
            .get_mut(port as usize)
            .and_then(|slot| slot.take());
        drop(old);
    }

    /// The device that gets the frames received from logical port `port`.
    pub(crate) fn rx_target(&self, port: u32) -> Option<RxTarget> {
        self.rx_targets.lock().get(port as usize)?.clone()
    }

    /// Points the eight receive FIFOs of CPU port `cpu` at `base`.
    pub(crate) fn set_rx_fifos(&self, cpu: u32, base: u32) -> Result {
        for v in 0..VOQS {
            let i = 8 * cpu as usize + v;
            self.wr(QM_FIFO_PADDR_START + 4 * i, base + (FIFO_BYTES * v) as u32)?;
        }
        Ok(())
    }

    /// Enables or disables the receive interrupt of CPU port `cpu`.
    pub(crate) fn rx_irq_enable(&self, cpu: u32, on: bool) {
        let off = QM_EPP_INT_EN + 4 * (cpu as usize / 4);
        let field = 0xff << (8 * (cpu % 4));
        let _g = self.qm_lock.lock();
        let _ = self.rmw(off, field, if on { field } else { 0 });
    }

    /// Lets the queue manager serve CPU port `cpu`, or stops it.
    pub(crate) fn cpu_enable(&self, cpu: u32, on: bool) {
        let _g = self.qm_lock.lock();
        let _ = self.rmw(QM_ES_CTRL, bit(cpu), if on { bit(cpu) } else { 0 });
    }

    /// Declares the descriptor ring of transmit queue `q` of virtual port
    /// `vp`: `1 << order` descriptors at `base`.
    pub(crate) fn set_tx_ring(&self, vp: u32, q: u32, base: u32, order: u32) -> Result {
        let v = lso_vp(vp);
        self.wr(v + LSO_VP_TXQ_DATA0, (base & !0xf) | order)?;
        self.wr(v + LSO_VP_TXQ_DATA1, 0)?;
        self.wr(v + LSO_VP_TXQ_ACCESS, TBL_START | TBL_WRITE | q)?;
        self.tbl_wait(v + LSO_VP_TXQ_ACCESS)
    }

    // ---- Diagnostics ----

    /// Frames the forwarding engine dropped for `cause`.
    pub(crate) fn drop_count(&self, cause: u32) -> u32 {
        let mut w = [0u32; 1];
        match self.tbl_read(L2FE_PE_DROP_STTS, cause, &mut w) {
            Ok(()) => w[0],
            Err(_) => 0,
        }
    }

    pub(crate) fn counter(&self, off: usize) -> u32 {
        self.rd(off).unwrap_or(0)
    }
}
