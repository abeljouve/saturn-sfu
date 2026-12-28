// SPDX-License-Identifier: GPL-2.0-or-later

//! One front port as a network device.
//!
//! Every front port owns one CPU port of the queue manager (its eight receive
//! FIFOs and its interrupt) and one transmit queue of the CPU transmit DMA.
//!
//! Receive: the hardware stores a frame in one or more 2 KiB buffers taken
//! from the shared pools and pushes one descriptor per buffer in a FIFO. The
//! driver copies the headers of the frame into a socket buffer, where the
//! addresses of the packet are aligned, gives the buffer itself to the stack
//! for the payload, and a new buffer to the pool. A short frame is copied
//! whole and its buffer goes back at once. Transmit: a descriptor names a
//! 16-byte header block that carries the CPU tag, and one more each piece of
//! the frame, which the hardware reads where the stack put it. A short frame,
//! and one the hardware could not read there, is copied into a slot of a
//! bounce area behind its header block.
//!
//! Nothing tells that the hardware is done with a frame it sent but its read
//! pointer. The frames that are over are freed when the next one is sent and
//! at each poll, and a timer asks for a poll soon after a frame was queued:
//! the receive interrupt of a port says nothing of its transmissions, and
//! that of a PON port never fires.
//!
//! A port is an XFI port, or one LLID index of the PON. The latter receives
//! what the PON MAC hands to the forwarding engine as logical port
//! 0x20 + index, and only transmits when the control state of the PON says
//! that this index is registered with the transmitter released: until then
//! every frame the stack sends is dropped and counted. Until the user
//! traffic of the index is opened as well, only the OAM frames of the link
//! (slow protocols) are transmitted.
//!
//! The tag of a received frame names its source port. A frame is not always
//! found in the FIFOs of the CPU port of that port: the frames of the PON
//! come out of those of CPU port 0. The port that polls a frame of a logical
//! PON port hands it to the device of that port, provided that device is
//! up; a PON port therefore receives for as long as the port that owns CPU
//! port 0 is up. A frame of any other port found in the FIFOs of a CPU port
//! that is not its own is a copy made by flooding, and is dropped.

use kernel::device::property::FwNode;
use kernel::net::dev::{
    self, Device, LinkOps, NapiIrq, Registration, RxTarget, SetupTc, TxResult,
};
use kernel::net::dmabuf::DmaBuf;
use kernel::net::flow::{self, Rule};
use kernel::net::frag::Frag;
use kernel::net::napi::Napi;
use kernel::net::phylink::{self, Caps, Interface, LinkState, Phylink};
use kernel::net::poll::{PollOnce, PollTimer};
use kernel::net::skb::{SkBuff, TxFrame, TX_PIECES};
use kernel::prelude::*;
use kernel::sync::aref::ARef;
use kernel::sync::atomic::Relaxed;
use kernel::sync::{new_spinlock_irq, Arc, SpinLockIrq};
use kernel::time::{delay::fsleep, Delta, Instant, Monotonic};
use kernel::{bindings, device};

use crate::engine::{Engine, Pairing, BUF_SIZE, FIFO_BYTES, HEAD_ROOM, VOQS};
use crate::frame;
use crate::l3fe::Owner;
use crate::offload;
use crate::pon::Ctl;
use crate::regs::*;
use crate::watch::{Fault, Watch};
use crate::xfi::{self, Rate};

const ETH_ZLEN: usize = 60;
const ETH_HLEN: usize = 14;
const VLAN_HLEN: usize = 4;
const ETH_FCS_LEN: usize = 4;
const ETH_MIN_MTU: u32 = 68;

/// Transmit ring: 1024 descriptors, one for the header block of a frame and
/// one per piece of the frame.
const TX_RING_ORDER: u32 = 10;
const TX_RING: u32 = 1 << TX_RING_ORDER;
/// Frames in flight at most, each with a slot of the bounce area.
const TX_SLOTS: u32 = 64;
// The ring never fills up.
const _: () = assert!(TX_SLOTS * (1 + TX_PIECES as u32) < TX_RING);
/// Frames up to this long are copied: it costs less than what it saves.
const COPY_MAX: usize = 256;
/// What is copied of a longer frame it receives, at most: the headers.
const RX_HEAD: usize = 128;
/// Room left in front of a received frame for the headers of a tunnel, a VLAN
/// tag and the internal header of the PON.
const RX_FRONT: usize = 64;
/// When to look for frames that are over after one was queued: soon when the
/// queue is stopped, else in time to give the memory back.
const TX_LOOK_STOPPED_US: i64 = 100;
const TX_LOOK_US: i64 = 1000;
/// Time a port that goes down gives the frames it queued.
const TX_FINISH_MS: u32 = 20;
/// Slots are a whole number of this.
const TX_SLOT_UNIT: usize = 2048;
/// Offset of the frame in its slot, after the header block.
const TX_DATA: usize = 64;

/// Largest frame, without FCS, for an MTU: a full packet with two VLAN tags.
/// The port sends nothing longer and drops anything longer it receives.
const fn max_frame(mtu: u32) -> usize {
    mtu as usize + ETH_HLEN + 2 * VLAN_HLEN
}

/// Size of a slot of the transmit bounce area for frames of MTU `mtu`: the
/// header block, the internal header of the PON and the frame.
const fn tx_slot_size(mtu: u32) -> usize {
    (TX_DATA + PON_HEADER + max_frame(mtu)).div_ceil(TX_SLOT_UNIT) * TX_SLOT_UNIT
}

/// Largest MTU of a port by default: that of the longest frame that fits in
/// one 2 KiB slot of the transmit bounce area behind the internal header of
/// the PON.
///
/// Every limit of the hardware on the way of a frame is far above (12000
/// bytes in the network interface block and the 10G MACs, 12288 in the
/// EPON MACs), but the receive buffers and those of the forwarding pool are
/// 2 KiB: a frame of this size still fits in one of them with its CPU tag,
/// its CPU header, the internal header of the PON and an FCS, so that no
/// frame of any port is ever spread over several buffers.
const MAX_MTU_ONE_BUFFER: u32 =
    (TX_SLOT_UNIT - TX_DATA - PON_HEADER - ETH_HLEN - 2 * VLAN_HLEN) as u32;
const _: () = assert!(tx_slot_size(MAX_MTU_ONE_BUFFER) == TX_SLOT_UNIT);
const _: () = assert!(
    HEAD_ROOM + 8 + 8 + PON_HEADER + max_frame(MAX_MTU_ONE_BUFFER) + ETH_FCS_LEN <= BUF_SIZE
);
/// Largest MTU the `max_mtu` parameter may ask for. Beyond the one above,
/// a frame takes several buffers of the queue manager: the driver gathers
/// them on receive, as the format of the receive descriptors allows, but no
/// path of the engine has yet been seen to carry such a frame.
const MAX_MTU_LIMIT: u32 = 9000;
const _: () = assert!(max_rx(MAX_MTU_LIMIT) <= NI_MAX_PKT as usize);
/// The MTU of a port until it is changed.
pub(crate) const DEFAULT_MTU: u32 = 1500;
const _: () = assert!(max_rx(DEFAULT_MTU) == 1526);
const _: () = assert!(tx_slot_size(DEFAULT_MTU) == TX_SLOT_UNIT);

/// The largest MTU of the ports: the `max_mtu` parameter, within bounds.
fn max_mtu() -> u32 {
    let asked = crate::module_parameters::max_mtu.value();
    asked.clamp(DEFAULT_MTU, MAX_MTU_LIMIT)
}

/// Largest frame accepted on receive for an MTU: room for a trailing FCS,
/// should the hardware count it in the length.
const fn max_rx(mtu: u32) -> usize {
    max_frame(mtu) + ETH_FCS_LEN
}

/// Period of the timer that polls beside the interrupt, and without it.
const POLL_SAFETY_MS: i64 = 100;
const POLL_ONLY_MS: i64 = 10;

/// Buffers waiting for the hardware to take them back.
const RET_MAX: usize = 32;

/// Bytes of the first buffer of a frame read before its length is known:
/// the CPU tag, the CPU header and the internal header of the PON.
const RX_PEEK: usize = 32;

/// Time a rate is given to find a link before the port says why it has none
/// and the other one is tried. The two differ so that a far end that searches the same way does not stay in
/// step.
const SEARCH_10G_MS: i64 = 4000;
const SEARCH_1G_MS: i64 = 3000;

// Private statistics.
const RX_NO_SOP: usize = 0;
const RX_BAD_ADDR: usize = 1;
const RX_BAD_TAG: usize = 2;
const RX_OTHER_PORT: usize = 3;
const RX_TOO_LONG: usize = 4;
const RX_TRUNCATED: usize = 5;
const RX_BUF_LOST: usize = 6;
const TX_RING_FULL: usize = 7;
const IRQS: usize = 8;
const TX_DARK: usize = 9;
const RX_INTERNAL_HEADER: usize = 10;
const RX_HANDED_OVER: usize = 11;
const TX_USER_CLOSED: usize = 12;
const TX_TOO_LONG: usize = 13;
const GASP_IRQS: usize = 14;
const GASP_SENT: usize = 15;
const RX_NO_MEMORY: usize = 16;
const SW_STATS: usize = 17;

/// Copies of the dying gasp frame queued when the supply fails.
const GASP_COPIES: usize = 3;

/// Internal header the PON controllers put in front of control frames:
/// two addresses with a fixed prefix, an internal EtherType, two spare bytes.
const PON_HEADER: usize = 16;
const PON_HEADER_PREFIX: [u8; 3] = [0x00, 0x13, 0x25];
const PON_HEADER_TYPE_HI: u8 = 0xff;
const PON_HEADER_TYPE_TX: u8 = 0xf0;
/// EtherType of the slow protocols, which carry the OAM of the link.
const ETH_P_SLOW: [u8; 2] = [0x88, 0x09];

/// The internal header in front of a frame for LLID index `index`.
fn pon_header(index: u32) -> [u8; PON_HEADER] {
    let p = PON_HEADER_PREFIX;
    [
        p[0], p[1], p[2], 0, 0, index as u8 & 0x3f,
        p[0], p[1], p[2], 0, 0, 1,
        PON_HEADER_TYPE_HI, PON_HEADER_TYPE_TX, 0, 0,
    ]
}

/// What a port is.
pub(crate) enum Kind {
    /// XFI port of this index.
    Xfi(u32),
    /// LLID index of the PON.
    Pon { index: u32, ctl: Arc<Ctl> },
}

/// Counters of the engine shown beside the port's own.
const ENGINE_STATS: &[(usize, bool)] = &[
    (L2FE_NI2PP_CNT, false),
    (L2FE_PE2TM_CNT, false),
    (QM_RX_PKT_CNT, false),
    (QM_TX_PKT_CNT, false),
    (QM_NO_BUF_DROP_CNT, false),
    (QM_FE_DROP_CNT, false),
    (L2TM_QM_FREE_CNT, false),
    // Drop causes of the forwarding engine.
    (3, true),
    (8, true),
    (15, true),
    (16, true),
    (17, true),
    (18, true),
    (21, true),
    (22, true),
    (27, true),
];

/// A frame of the transmit ring the hardware may not be done with.
struct TxSlot {
    /// Its descriptors.
    descs: u32,
    /// The frame, unless it was copied.
    frame: Option<TxFrame>,
}

struct State {
    stats: [u64; SW_STATS],
    irq: Option<NapiIrq>,
    gasp: Option<NapiIrq>,
    poll: Option<PollTimer>,
    /// Next free descriptor of the transmit ring.
    tx_wr: u32,
    /// First descriptor of the oldest frame of `tx_slots`.
    tx_rd: u32,
    /// Frames queued and frames over, since ever: the slot of a frame is its
    /// number modulo `TX_SLOTS`.
    tx_head: u32,
    tx_tail: u32,
    tx_slots: KVec<TxSlot>,
    tx_stopped: bool,
    /// Asks for a poll after a transmission, and whether it is about to.
    tx_look: Option<PollOnce>,
    tx_looking: bool,
    ret: [u32; RET_MAX],
    ret_n: usize,
    rate: Option<Rate>,
    /// The wait for the link at that rate.
    watch: Watch,
    warned_no_table: bool,
}

/// Private data of one port.
#[pin_data]
pub(crate) struct PortData {
    dev: ARef<device::Device>,
    ne: Arc<Engine>,
    /// Logical port number in the forwarding engine.
    port: u32,
    kind: Kind,
    /// CPU port (and transmit queue) serving this port.
    cpu: u32,
    irq: Option<u32>,
    /// Interrupt line of the loss of the supply, on the PON link port.
    gasp_irq: Option<u32>,
    rx_fifo: DmaBuf,
    tx_ring: DmaBuf,
    tx_buf: DmaBuf,
    /// Size of a slot of `tx_buf`.
    tx_slot: usize,
    /// The largest MTU of the port.
    max_mtu: u32,
    serdes_10g: KVec<u32>,
    serdes_1g: KVec<u32>,
    /// Origin of the times of the link watch.
    epoch: Instant<Monotonic>,
    #[pin]
    napi: Napi,
    #[pin]
    phylink: Phylink<Port>,
    #[pin]
    state: SpinLockIrq<State>,
}

/// What a port needs from its node and from the platform device.
pub(crate) struct PortConfig {
    pub(crate) fwnode: ARef<FwNode>,
    pub(crate) kind: Kind,
    /// Name and station address, when they do not come from the node.
    pub(crate) name: Option<kernel::str::CString>,
    pub(crate) addr: Option<[u8; 6]>,
    pub(crate) port: u32,
    pub(crate) cpu: u32,
    pub(crate) irq: Option<u32>,
    pub(crate) gasp_irq: Option<u32>,
    pub(crate) serdes_10g: KVec<u32>,
    pub(crate) serdes_1g: KVec<u32>,
}

impl PortData {
    fn bump(&self, idx: usize) {
        self.state.lock().stats[idx] += 1;
    }

    fn txq(&self) -> usize {
        lso_vp(0) + 8 * self.cpu as usize
    }

    // ---- Receive ----

    /// Gives a buffer back to its pool, or keeps it for the next poll.
    fn give_back(&self, addr: u32, eqid: u32) {
        if let Ok(true) = self.ne.push_buffer(self.cpu, addr, eqid) {
            return;
        }
        let mut st = self.state.lock();
        if st.ret_n < RET_MAX {
            let n = st.ret_n;
            st.ret[n] = (addr & RXD_ADDR) | (eqid & RXD_EQID);
            st.ret_n += 1;
        } else {
            st.stats[RX_BUF_LOST] += 1;
        }
    }

    fn flush_returns(&self) {
        loop {
            let word = {
                let st = self.state.lock();
                if st.ret_n == 0 {
                    return;
                }
                st.ret[st.ret_n - 1]
            };
            match self
                .ne
                .push_buffer(self.cpu, word & RXD_ADDR, word & RXD_EQID)
            {
                Ok(true) => self.state.lock().ret_n -= 1,
                _ => return,
            }
        }
    }

    /// Takes the next descriptor of FIFO `v`, if there is one.
    fn next_desc(&self, v: usize) -> Result<Option<u32>> {
        let i = 4 * (8 * self.cpu as usize + v);
        let rd = self.ne.rd(QM_FIFO_RDPTR + i)? & QM_FIFO_PTR;
        let wr = self.ne.rd(QM_FIFO_WRPTR + i)? & QM_FIFO_PTR;
        if rd == wr {
            return Ok(None);
        }
        let rd = rd as usize % FIFO_BYTES;
        let desc = self.rx_fifo.read32(FIFO_BYTES * v + rd)?;
        self.ne
            .wr(QM_FIFO_RDPTR + i, ((rd + 4) % FIFO_BYTES) as u32)?;
        Ok(Some(desc))
    }

    /// Receives one frame from FIFO `v`. Returns false when the FIFO is
    /// empty. With `deliver` unset the frame is dropped and its buffers
    /// returned: this drains the FIFO.
    fn rx_one(&self, dev: &Device, napi: &Napi, v: usize, deliver: bool) -> Result<bool> {
        let Some(mut desc) = self.next_desc(v)? else {
            return Ok(false);
        };

        let mut skb: Option<SkBuff> = None;
        let mut want = 0usize;
        let mut got = 0usize;
        let mut first = true;
        let mut bad: Option<usize> = None;
        // The device of another port, when the frame came from that port.
        let mut other: Option<RxTarget> = None;

        loop {
            let addr = desc & RXD_ADDR;
            match self.ne.rx.take(addr) {
                None => bad = bad.or(Some(RX_BAD_ADDR)),
                Some(mut buf) => {
                    let mut data = HEAD_ROOM;
                    // What was read of this buffer, to hand it back.
                    let mut end = data;
                    buf.sync_for_cpu(0, BUF_SIZE)?;
                    if first {
                        end = data + RX_PEEK;
                        if desc & RXD_SOP == 0 {
                            bad = bad.or(Some(RX_NO_SOP));
                        } else {
                            // The CPU tag: two big-endian words.
                            let mut tag = [0u8; 8];
                            buf.copy_to(data, &mut tag)?;
                            let w0 = u32::from_be_bytes([tag[0], tag[1], tag[2], tag[3]]);
                            let w1 = u32::from_be_bytes([tag[4], tag[5], tag[6], tag[7]]);
                            data += 8;
                            want = ((w1 >> TAG1_PKT_SIZE_SHIFT) & TAG1_PKT_SIZE) as usize;
                            if w0 & TAG0_CPU_FLG != 0 {
                                // An 8-byte CPU header follows, counted in
                                // the size.
                                data += 8;
                                want = want.saturating_sub(8);
                            }
                            let ldpid = (w1 >> TAG1_LDPID_SHIFT) & TAG1_PORT;
                            let lspid = (w1 >> TAG1_LSPID_SHIFT) & TAG1_PORT;
                            if lspid != self.port && deliver && Self::from_pon(lspid) {
                                other = self.ne.rx_target(lspid);
                            }
                            if ldpid != PORT_CPU0 + self.cpu || want < 14 {
                                bad = bad.or(Some(RX_BAD_TAG));
                            } else if lspid != self.port && other.is_none() {
                                // A copy made by flooding, or a frame of
                                // the PON without a port that is up.
                                bad = bad.or(Some(RX_OTHER_PORT));
                            } else if Self::internal_header(lspid, &buf, data)? {
                                data += PON_HEADER;
                                want = want.saturating_sub(PON_HEADER);
                                self.bump(RX_INTERNAL_HEADER);
                                if deliver {
                                    skb = self.rx_skb(napi, want);
                                }
                            } else if want > max_rx(other.as_ref().map_or(dev.mtu(), |o| o.mtu())) {
                                bad = bad.or(Some(RX_TOO_LONG));
                            } else if deliver {
                                skb = self.rx_skb(napi, want);
                            }
                        }
                    }
                    if bad.is_none() {
                        if let Some(skb) = skb.as_mut() {
                            let n = core::cmp::min(want - got, BUF_SIZE - data);
                            let copied = self.rx_copy(skb, &buf, data, n, want, first)?;
                            end = core::cmp::max(end, data + copied);
                            if copied < n {
                                // The rest stays where it is, and the pool
                                // gets a new buffer in place of this one.
                                match self.ne.rx.alloc() {
                                    Ok(new) => {
                                        let old = core::mem::replace(&mut buf, new);
                                        end = 0;
                                        match old.attach(skb, data + copied, n - copied) {
                                            Ok(()) => self.ne.rx_given.add(1, Relaxed),
                                            Err(_) => bad = Some(RX_TRUNCATED),
                                        }
                                    }
                                    Err(_) => bad = Some(RX_NO_MEMORY),
                                }
                            }
                            got += n;
                        }
                    }
                    // The cache keeps nothing of a buffer the hardware owns.
                    buf.sync_for_device(0, core::cmp::min(end, BUF_SIZE))?;
                    let addr = self.ne.rx.lend(buf)?;
                    self.give_back(addr, desc & RXD_EQID);
                }
            }
            first = false;
            if desc & RXD_EOP != 0 {
                break;
            }
            // The rest of the frame, or only its FCS, is in further buffers.
            match self.next_desc(v)? {
                Some(d) => desc = d,
                None => {
                    bad = bad.or(Some(RX_TRUNCATED));
                    break;
                }
            }
        }

        if !deliver {
            return Ok(true);
        }
        match (bad, skb, other) {
            (None, Some(mut skb), None) if got == want => {
                skb.eth_type_trans(dev);
                dev.add_rx_packets(1);
                dev.add_rx_bytes(got as u64);
                napi.gro_receive(skb);
            }
            (None, Some(skb), Some(other)) if got == want => {
                self.bump(RX_HANDED_OVER);
                other.receive(skb);
            }
            (None, Some(_), other) => {
                self.bump(RX_TRUNCATED);
                match other {
                    Some(other) => other.rx_error(),
                    None => dev.add_rx_errors(1),
                }
            }
            (None, None, Some(other)) => other.rx_dropped(),
            (None, None, None) => dev.add_rx_dropped(1),
            (Some(idx), _, _) => {
                self.bump(idx);
                dev.add_rx_errors(1);
            }
        }
        Ok(true)
    }

    /// Whether a frame of `len` bytes is copied whole.
    fn copied_whole(&self, len: usize) -> bool {
        len <= COPY_MAX || self.ne.copies()
    }

    /// A socket buffer for what is copied of a frame of `want` bytes.
    fn rx_skb(&self, napi: &Napi, want: usize) -> Option<SkBuff> {
        let len = if self.copied_whole(want) { want } else { RX_HEAD };
        napi.alloc_skb_with_front(len, RX_FRONT)
    }

    /// Copies what has to be of the `n` bytes at `data` of `buf`, a part of a
    /// frame of `want` bytes, and returns how many: all of them for a frame
    /// that is copied whole, else the headers, in the first buffer.
    fn rx_copy(
        &self,
        skb: &mut SkBuff,
        buf: &Frag<'_>,
        data: usize,
        n: usize,
        want: usize,
        first: bool,
    ) -> Result<usize> {
        // The answer of `rx_skb`: the room is what it allocated.
        if skb.tailroom() >= want - skb.as_ref().len() as usize {
            buf.copy_to(data, skb.put(n))?;
            return Ok(n);
        }
        if !first {
            return Ok(0);
        }
        let len = core::cmp::min(n, RX_HEAD);
        let head = skb.put(len);
        buf.copy_to(data, head)?;
        let headers = frame::header_len(head).unwrap_or(len);
        skb.trim(headers);
        Ok(headers)
    }

    /// Whether `lspid` is a logical PON port.
    fn from_pon(lspid: u32) -> bool {
        (PORT_PON_LLID0..PORT_COUNT).contains(&lspid)
    }

    /// Whether a frame received from logical port `lspid` is one of the PON
    /// that starts with the internal header of the PON controllers.
    fn internal_header(lspid: u32, buf: &Frag<'_>, data: usize) -> Result<bool> {
        if !Self::from_pon(lspid) {
            return Ok(false);
        }
        let mut h = [0u8; 14];
        buf.copy_to(data, &mut h)?;
        Ok(h[..3] == PON_HEADER_PREFIX && h[6..9] == PON_HEADER_PREFIX && h[12] == PON_HEADER_TYPE_HI)
    }

    /// The LLID index this port may transmit on right now. An XFI port
    /// always may; `Some(None)` is its answer.
    fn tx_gate(&self) -> Option<Option<u32>> {
        match &self.kind {
            Kind::Xfi(_) => Some(None),
            Kind::Pon { index, ctl } => match ctl.tx_index() {
                Some(i) if i == *index => Some(Some(i)),
                _ => None,
            },
        }
    }

    /// Whether this port may transmit this frame right now, given that it
    /// may transmit at all: anything on an XFI port and on a PON port whose
    /// user traffic is open, else only the OAM of the link.
    fn tx_allowed(&self, skb: &SkBuff) -> bool {
        let Kind::Pon { ctl, .. } = &self.kind else {
            return true;
        };
        if ctl.tx_user() {
            return true;
        }
        let mut ty = [0u8; 2];
        skb.as_ref().copy_to_slice(12, &mut ty).is_ok() && ty == ETH_P_SLOW
    }

    /// Empties the receive FIFOs, giving every buffer back.
    fn drain(&self, dev: &Device) {
        for v in 0..VOQS {
            for _ in 0..FIFO_BYTES {
                match self.rx_one(dev, &self.napi, v, false) {
                    Ok(true) => {}
                    _ => break,
                }
            }
        }
        self.flush_returns();
    }

    // ---- Transmit ----

    /// Frees the frames the hardware is done with. Returns whether some are
    /// left in the ring.
    fn tx_free(&self) -> Result<bool> {
        const BATCH: usize = 4;
        loop {
            // Freed outside the lock.
            let mut over: [Option<TxFrame>; BATCH] = [const { None }; BATCH];
            let mut n = 0;
            let left = {
                let mut st = self.state.lock();
                if st.tx_head != st.tx_tail {
                    let rd = self.ne.rd(self.txq() + LSO_VP_TXQ_RDPTR)? & (TX_RING - 1);
                    while n < BATCH && st.tx_head != st.tx_tail {
                        let i = (st.tx_tail % TX_SLOTS) as usize;
                        let descs = st.tx_slots[i].descs;
                        if rd.wrapping_sub(st.tx_rd) & (TX_RING - 1) < descs {
                            break;
                        }
                        over[n] = st.tx_slots[i].frame.take();
                        n += 1;
                        st.tx_rd = (st.tx_rd + descs) % TX_RING;
                        st.tx_tail = st.tx_tail.wrapping_add(1);
                    }
                }
                st.tx_head != st.tx_tail
            };
            if n < BATCH {
                return Ok(left);
            }
        }
    }

    fn xmit(&self, dev: &Device, mut skb: SkBuff) -> Result<TxResult> {
        let len = skb.as_ref().len() as usize;
        if len > max_frame(dev.mtu()) || len > max_frame(self.max_mtu) {
            self.bump(TX_TOO_LONG);
            dev.add_tx_dropped(1);
            return Ok(TxResult::Ok);
        }
        // A PON port whose transmitter is gated sends nothing: the frame
        // must not even wait in an upstream queue.
        let Some(llid) = self.tx_gate() else {
            self.bump(TX_DARK);
            dev.add_tx_dropped(1);
            return Ok(TxResult::Ok);
        };
        if !self.tx_allowed(&skb) {
            self.bump(TX_USER_CLOSED);
            dev.add_tx_dropped(1);
            return Ok(TxResult::Ok);
        }
        self.tx_free()?;
        {
            let mut st = self.state.lock();
            if !Self::tx_room(&mut st) {
                self.tx_hold(dev, &mut st);
                return Ok(TxResult::Busy(skb));
            }
        }

        // The end of a transmission is not told at once: nobody waits for it.
        skb.orphan();
        let header = llid.map(pon_header);
        let header: &[u8] = header.as_ref().map_or(&[], |h| h);
        let queued = if self.copied_whole(len) {
            self.tx_copy(llid, len, |buf, at| buf.copy_from_skb(at, skb.as_ref(), 0, len))
        } else {
            match skb.map(&self.dev, header) {
                Ok(frame) => {
                    self.ne.tx_direct.add(1, Relaxed);
                    self.tx_direct(llid, len, frame)
                }
                Err(skb) => {
                    self.ne.tx_copied.add(1, Relaxed);
                    self.tx_copy(llid, len, |buf, at| buf.copy_from_skb(at, skb.as_ref(), 0, len))
                }
            }
        }?;
        if queued {
            dev.add_tx_packets(1);
            dev.add_tx_bytes(len as u64);
            dev.trans_update();
        } else {
            // The dying gasp took the room.
            dev.add_tx_dropped(1);
        }

        let mut st = self.state.lock();
        if st.tx_head.wrapping_sub(st.tx_tail) >= TX_SLOTS - 1 {
            self.tx_hold(dev, &mut st);
        } else if !st.tx_looking {
            self.tx_look(&mut st, TX_LOOK_US);
        }
        Ok(TxResult::Ok)
    }

    /// Whether one more frame can be queued.
    fn tx_room(st: &mut State) -> bool {
        st.tx_head.wrapping_sub(st.tx_tail) < TX_SLOTS - 1
    }

    /// Stops the queue until some frames are over.
    fn tx_hold(&self, dev: &Device, st: &mut State) {
        st.stats[TX_RING_FULL] += 1;
        st.tx_stopped = true;
        dev.stop_queue();
        self.tx_look(st, TX_LOOK_STOPPED_US);
    }

    /// Asks for a poll in `us` microseconds.
    fn tx_look(&self, st: &mut State, us: i64) {
        if let Some(timer) = &st.tx_look {
            timer.again(Delta::from_micros(us));
            st.tx_looking = true;
        }
    }

    /// Queues one frame of `len` bytes, which `copy` writes into the
    /// transmit buffer at the offset it is given, towards LLID index `llid`
    /// on a PON port. Returns false, and queues nothing, when the ring is
    /// full. Callable in interrupt context.
    fn tx_copy(
        &self,
        llid: Option<u32>,
        len: usize,
        copy: impl FnOnce(&DmaBuf, usize) -> Result,
    ) -> Result<bool> {
        let mut st = self.state.lock();
        if !Self::tx_room(&mut st) {
            return Ok(false);
        }
        let header = llid.map(pon_header);
        let header: &[u8] = header.as_ref().map_or(&[], |h| h);
        let flen = core::cmp::max(len, ETH_ZLEN) + header.len();
        let slot = self.tx_header_block(&st, llid, flen)?;
        let at = slot + TX_DATA;
        self.tx_buf.copy_from(at, header)?;
        copy(&self.tx_buf, at + header.len())?;
        let end = header.len() + len;
        if flen > end {
            self.tx_buf.zero(at + end, flen - end)?;
        }
        self.tx_buf.sync_for_device(slot, TX_DATA + flen)?;
        self.tx_desc(&st, 1, self.tx_buf.dma_addr32(at)?, TXD_LAST | (flen as u32) << 8)?;
        self.tx_start(&mut st, 2, None)?;
        Ok(true)
    }

    /// Queues `frame`, of `len` bytes behind the internal header of the PON
    /// it starts with on a PON port. Returns false, and drops it, when the
    /// ring is full.
    fn tx_direct(&self, llid: Option<u32>, len: usize, frame: TxFrame) -> Result<bool> {
        let mut st = self.state.lock();
        if !Self::tx_room(&mut st) {
            return Ok(false);
        }
        let flen = len + if llid.is_some() { PON_HEADER } else { 0 };
        let slot = self.tx_header_block(&st, llid, flen)?;
        self.tx_buf.sync_for_device(slot, TX_DATA)?;
        let n = frame.pieces().len() as u32;
        for (i, (addr, len)) in (1..).zip(frame.pieces()) {
            let last = if i == n { TXD_LAST } else { 0 };
            let addr = u32::try_from(addr).map_err(|_| ERANGE)?;
            self.tx_desc(&st, i, addr, last | len << 8)?;
        }
        self.tx_start(&mut st, 1 + n, Some(frame))?;
        Ok(true)
    }

    /// Writes the header block of the next frame, of `flen` bytes, in its
    /// slot, whose offset is returned, and the descriptor that names it.
    fn tx_header_block(&self, st: &State, llid: Option<u32>, flen: usize) -> Result<usize> {
        // Header block: two segmentation words (none asked for, frame
        // length), then the CPU tag. The tag names this port as the egress
        // port and bypasses the forwarding decision.
        let slot = (st.tx_head % TX_SLOTS) as usize * self.tx_slot;
        let tag1 = self.port << TAG1_LDPID_SHIFT
            | (PORT_CPU0 + self.cpu) << TAG1_LSPID_SHIFT
            | (flen as u32) << TAG1_PKT_SIZE_SHIFT
            | TAG1_FE_BYPASS;
        // Towards the PON the tag also names the upstream queue, and the
        // frame is preceded by the internal header that carries the LLID
        // index to the upstream controller.
        let tag0 = match llid {
            Some(i) => (8 * i + PON_CONTROL_QUEUE) << TAG0_PON_FLOW_SHIFT | TAG0_PON_FLOW_VALID,
            None => 0,
        };
        self.tx_buf.write32(0, slot)?;
        self.tx_buf.write32(flen as u32, slot + 4)?;
        self.tx_buf.write32(tag0, slot + 8)?;
        self.tx_buf.write32(tag1, slot + 12)?;
        self.tx_desc(st, 0, self.tx_buf.dma_addr32(slot)?, TXD_HEADER_BLOCK)?;
        Ok(slot)
    }

    /// Writes descriptor `i` of the next frame.
    fn tx_desc(&self, st: &State, i: u32, addr: u32, word: u32) -> Result {
        let d = 8 * ((st.tx_wr + i) % TX_RING) as usize;
        self.tx_ring.write32(addr, d)?;
        self.tx_ring.write32(word, d + 4)
    }

    /// Hands the next frame, of `descs` descriptors, to the hardware: moving
    /// the write pointer starts the transmission.
    fn tx_start(&self, st: &mut State, descs: u32, frame: Option<TxFrame>) -> Result {
        let wr = (st.tx_wr + descs) % TX_RING;
        self.ne.wr(self.txq() + LSO_VP_TXQ_WRPTR, wr)?;
        let i = (st.tx_head % TX_SLOTS) as usize;
        st.tx_slots[i] = TxSlot { descs, frame };
        st.tx_head = st.tx_head.wrapping_add(1);
        st.tx_wr = wr;
        Ok(())
    }

    /// The supply of the unit fails: queue the dying gasp frame the OAM
    /// daemon left, a few copies, if this port may transmit. Hard interrupt
    /// context; the time left is a few milliseconds.
    fn dying_gasp(&self) {
        let sent = self.gasp_queue();
        {
            let mut st = self.state.lock();
            st.stats[GASP_IRQS] += 1;
            st.stats[GASP_SENT] += sent;
        }
        pr_emerg!("pon: supply lost, {} dying gasp frames queued\n", sent);
    }

    /// Queues the copies of the dying gasp frame; returns how many.
    fn gasp_queue(&self) -> u64 {
        let Kind::Pon { ctl, .. } = &self.kind else {
            return 0;
        };
        let Some(Some(index)) = self.tx_gate() else {
            return 0;
        };
        let mut frame = [0u8; crate::pon::GASP_MAX];
        let len = ctl.dying_gasp(index, &mut frame);
        if len == 0 {
            return 0;
        }
        // Slots of frames that are over but not freed yet.
        let _ = self.tx_free();
        let mut sent = 0;
        for _ in 0..GASP_COPIES {
            match self.tx_copy(Some(index), len, |buf, at| buf.copy_from(at, &frame[..len])) {
                Ok(true) => sent += 1,
                _ => break,
            }
        }
        sent
    }

    /// Frees the frames that are over, restarts a queue that was stopped once
    /// half of the slots are free, and comes back for what is left.
    fn tx_reclaim(&self, dev: &Device) {
        let left = self.tx_free().unwrap_or(false);
        let mut st = self.state.lock();
        st.tx_looking = false;
        let wake = st.tx_stopped && st.tx_head.wrapping_sub(st.tx_tail) <= TX_SLOTS / 2;
        if wake {
            st.tx_stopped = false;
        }
        if left {
            let us = if st.tx_stopped { TX_LOOK_STOPPED_US } else { TX_LOOK_US };
            self.tx_look(&mut st, us);
        }
        drop(st);
        if wake {
            dev.wake_queue();
        }
    }

    /// Aligns the software write pointer with the hardware read pointer,
    /// dropping whatever was queued.
    fn tx_resync(&self) -> Result {
        loop {
            let frame = {
                let mut st = self.state.lock();
                if st.tx_head == st.tx_tail {
                    let rd = self.ne.rd(self.txq() + LSO_VP_TXQ_RDPTR)? & (TX_RING - 1);
                    st.tx_wr = rd;
                    st.tx_rd = rd;
                    st.tx_stopped = false;
                    return self.ne.wr(self.txq() + LSO_VP_TXQ_WRPTR, rd);
                }
                let i = (st.tx_tail % TX_SLOTS) as usize;
                st.tx_tail = st.tx_tail.wrapping_add(1);
                st.tx_slots[i].frame.take()
            };
            drop(frame);
        }
    }

    /// Waits for the hardware to be done with what was queued, a few
    /// milliseconds at most, then drops the rest.
    fn tx_finish(&self) {
        for _ in 0..TX_FINISH_MS {
            if !self.tx_free().unwrap_or(false) {
                break;
            }
            fsleep(Delta::from_millis(1));
        }
        let _ = self.tx_resync();
    }

    fn now_ms(&self) -> i64 {
        self.epoch.elapsed().as_millis()
    }

    /// Says why the port has no link at `rate`, once for each wait.
    fn tell(&self, rate: Rate, fault: Fault) {
        if !self.state.lock().watch.tell(fault) {
            return;
        }
        let (port, speed) = (self.port, rate.speed());
        match fault {
            Fault::NoClock => dev_warn!(
                self.dev,
                "port {}: at {} Mbit/s the clock of the serdes is not ready\n",
                port,
                speed
            ),
            Fault::NoSignal => dev_info!(
                self.dev,
                "port {}: no link at {} Mbit/s, no signal received\n",
                port,
                speed
            ),
            Fault::NoLock => dev_warn!(
                self.dev,
                "port {}: no link at {} Mbit/s, a signal is received but the PCS does not lock on it\n",
                port,
                speed
            ),
        }
    }

    fn table(&self, rate: Rate) -> &[u32] {
        match rate {
            Rate::G1 => &self.serdes_1g,
            Rate::G10 => &self.serdes_10g,
        }
    }
}

/// The network driver of a port.
pub(crate) struct Port;

impl Port {
    /// Creates and registers the network device of one port.
    pub(crate) fn register(
        dev: &device::Device,
        ne: Arc<Engine>,
        cfg: PortConfig,
    ) -> Result<Registration<Port>> {
        Registration::<Port>::register_ether(dev, 1, 1, move |ndev: &Device| {
            let PortConfig {
                fwnode,
                kind,
                name,
                addr,
                port,
                cpu,
                irq,
                gasp_irq,
                serdes_10g,
                serdes_1g,
            } = cfg;

            if let Some(name) = name.or_else(|| {
                fwnode
                    .property_read::<kernel::str::CString>(c"label")
                    .optional()
            }) {
                ndev.set_name(&name);
            }
            if let Some(addr) = addr {
                ndev.set_addr(&addr);
            } else if !ndev.read_fwnode_addr(&fwnode)? {
                ndev.set_random_addr();
            }
            ndev.set_gather(match &kind {
                Kind::Xfi(_) => 0,
                Kind::Pon { .. } => PON_HEADER as u32,
            });
            let max_mtu = max_mtu();
            ndev.set_mtu_range(ETH_MIN_MTU, max_mtu);
            // SAFETY: HZ is a positive constant.
            ndev.set_watchdog_timeo(5 * unsafe { bindings::config_hz() });

            let rx_fifo = DmaBuf::alloc(dev, VOQS * FIFO_BYTES)?;
            let tx_ring = DmaBuf::alloc(dev, 8 * TX_RING as usize)?;
            let tx_slot = tx_slot_size(max_mtu);
            let tx_buf = DmaBuf::alloc_cached(dev, TX_SLOTS as usize * tx_slot, true)?;

            let mut tx_slots = KVec::with_capacity(TX_SLOTS as usize, GFP_KERNEL)?;
            for _ in 0..TX_SLOTS {
                tx_slots.push(TxSlot { descs: 0, frame: None }, GFP_KERNEL)?;
            }
            let parent: ARef<device::Device> = dev.into();

            ne.rx_irq_enable(cpu, false);
            ne.cpu_enable(cpu, false);
            ne.set_rx_fifos(cpu, rx_fifo.dma_addr32(0)?)?;
            ne.set_tx_ring(0, cpu, tx_ring.dma_addr32(0)?, TX_RING_ORDER)?;
            let phylink = match &kind {
                Kind::Xfi(x) => {
                    xfi::mac_init(&ne, *x)?;
                    xfi::mac_set_addr(&ne, *x, &ndev.dev_addr())?;
                    ne.add_port(port, cpu, Pairing::Lan)?;
                    Phylink::new(
                        ndev,
                        fwnode,
                        Caps::FD_10000.or(Caps::FD_1000),
                        &[Interface::BASER_10G, Interface::BASEX_1000],
                    )
                }
                // The PON MAC was brought up, receive only, before its
                // ports exist. The engine pairs the port one way.
                Kind::Pon { .. } => {
                    ne.add_port(port, cpu, Pairing::WanReceiveOnly)?;
                    Phylink::new(ndev, fwnode, Caps::FD_10000, &[Interface::BASER_10G])
                }
            };

            dev_info!(
                dev,
                "port {}: CPU port {}, {}, analog settings: 10G {}, 1G {}\n",
                port,
                cpu,
                if irq.is_some() {
                    "interrupt driven"
                } else {
                    "polled"
                },
                serdes_10g.len() / 2,
                serdes_1g.len() / 2
            );
            if max_mtu > MAX_MTU_ONE_BUFFER {
                dev_warn!(
                    dev,
                    "port {}: MTU up to {}: frames above an MTU of {} take several buffers, which no path of the engine has been seen to carry\n",
                    port,
                    max_mtu,
                    MAX_MTU_ONE_BUFFER
                );
            }

            Ok(try_pin_init!(PortData {
                dev: parent,
                ne,
                port,
                kind,
                cpu,
                irq,
                gasp_irq,
                rx_fifo,
                tx_ring,
                tx_buf,
                tx_slot,
                max_mtu,
                serdes_10g,
                serdes_1g,
                epoch: Instant::now(),
                napi <- Napi::new(),
                phylink <- phylink,
                state <- new_spinlock_irq!(State {
                    stats: [0; SW_STATS],
                    irq: None,
                    gasp: None,
                    poll: None,
                    tx_wr: 0,
                    tx_rd: 0,
                    tx_head: 0,
                    tx_tail: 0,
                    tx_slots,
                    tx_stopped: false,
                    tx_look: None,
                    tx_looking: false,
                    ret: [0; RET_MAX],
                    ret_n: 0,
                    rate: None,
                    watch: Watch::new(),
                    warned_no_table: false,
                }),
            }))
        })
    }
}

impl dev::Driver for Port {
    type Data = PortData;
    const DRIVER_NAME: &'static CStr = c"saturn-ne";
    const LINK_OPS: LinkOps = phylink::link_ops::<Self>();
    const SETUP_TC: SetupTc = flow::setup_tc::<Self>();
    const STAT_NAMES: &'static [&'static CStr] = &[
        c"rx_no_sop",
        c"rx_bad_buffer_address",
        c"rx_bad_tag",
        c"rx_other_port",
        c"rx_too_long",
        c"rx_truncated",
        c"rx_buffers_lost",
        c"tx_ring_full",
        c"interrupts",
        c"tx_dropped_gated",
        c"rx_internal_header",
        c"rx_handed_to_other_port",
        c"tx_dropped_user_traffic_closed",
        c"tx_too_long",
        c"dying_gasp_interrupts",
        c"dying_gasp_frames_queued",
        c"rx_no_memory",
        c"engine_rx_frames",
        c"engine_to_tm_frames",
        c"cpu_queue_rx_frames",
        c"cpu_queue_tx_frames",
        c"cpu_queue_no_buffer_drops",
        c"cpu_queue_engine_drops",
        c"tm_free_buffers",
        c"drop_port_blocked",
        c"drop_unknown_vlan",
        c"drop_unknown_destination",
        c"drop_not_in_rx_vlan",
        c"drop_not_in_port_members",
        c"drop_not_in_tx_vlan",
        c"drop_loopback",
        c"drop_egress_blocked",
        c"drop_flood_to_source",
        c"serdes_status",
        c"pcs_status_10g",
        c"pcs_status_1g",
    ];

    fn napi(data: &Self::Data) -> &Napi {
        &data.napi
    }

    fn open(dev: &Device, data: &Self::Data) -> Result {
        data.tx_resync()?;
        data.drain(dev);
        data.phylink.connect()?;

        let irq = match data.irq {
            Some(n) => dev.request_irq::<Port>(n, c"saturn-ne-rx").ok(),
            None => None,
        };
        let period = if irq.is_some() {
            POLL_SAFETY_MS
        } else {
            POLL_ONLY_MS
        };
        let timer = match PollTimer::start(&data.napi, Delta::from_millis(period)) {
            Ok(t) => t,
            Err(e) => {
                drop(irq);
                data.phylink.stop();
                return Err(e);
            }
        };
        let look = match PollOnce::start(&data.napi, Delta::from_micros(TX_LOOK_US)) {
            Ok(t) => t,
            Err(e) => {
                drop(timer);
                drop(irq);
                data.phylink.stop();
                return Err(e);
            }
        };
        // The loss of the supply, on the port that carries the link.
        let gasp = data
            .gasp_irq
            .and_then(|n| dev.request_irq::<Port>(n, c"saturn-ne-gasp").ok());
        data.napi.enable();
        {
            let mut st = data.state.lock();
            st.irq = irq;
            st.gasp = gasp;
            st.poll = Some(timer);
            st.tx_look = Some(look);
            st.tx_looking = true;
        }
        data.ne.rx_claim(data.port, dev);

        data.ne.cpu_enable(data.cpu, true);
        data.ne.rx_irq_enable(data.cpu, true);
        data.phylink.start();
        dev.start_queue();
        Ok(())
    }

    fn stop(dev: &Device, data: &Self::Data) -> Result {
        data.ne.rx_release(data.port);
        dev.stop_queue();
        data.phylink.stop();
        data.ne.rx_irq_enable(data.cpu, false);
        data.ne.cpu_enable(data.cpu, false);
        // Release the interrupt and the timer outside the lock: both wait.
        let (irq, timer, gasp, look) = {
            let mut st = data.state.lock();
            (st.irq.take(), st.poll.take(), st.gasp.take(), st.tx_look.take())
        };
        drop(gasp);
        drop(irq);
        drop(timer);
        drop(look);
        data.napi.disable();
        data.tx_finish();
        data.drain(dev);
        Ok(())
    }

    fn start_xmit(dev: &Device, data: &Self::Data, skb: SkBuff) -> TxResult {
        match data.xmit(dev, skb) {
            Ok(r) => r,
            Err(_) => {
                dev.add_tx_errors(1);
                TxResult::Ok
            }
        }
    }

    fn set_rx_mode(_dev: &Device, _data: &Self::Data) {
        // Every frame of the port reaches the CPU port; the stack filters.
    }

    fn set_mac_address(dev: &Device, data: &Self::Data) -> Result {
        match &data.kind {
            Kind::Xfi(x) => xfi::mac_set_addr(&data.ne, *x, &dev.dev_addr()),
            // The link registers with the address of its device; the
            // broadcast channel only receives.
            Kind::Pon { index: 0, ctl } => ctl.set_station(&dev.dev_addr()),
            Kind::Pon { .. } => Ok(()),
        }
    }

    fn tx_timeout(dev: &Device, data: &Self::Data, _txqueue: u32) {
        dev.add_tx_errors(1);
        let _ = data.tx_resync();
        dev.wake_queue();
    }

    /// Nothing of the port depends on its MTU but the two bounds of this
    /// driver, which read it frame by frame: the MACs and the network
    /// interface block take frames far longer, and the buffers do not
    /// change. It may therefore change while the port is up. The layer-3
    /// engine learns it first, as it checks the length of what it routes.
    fn change_mtu(dev: &Device, data: &Self::Data, mtu: u32) -> Result {
        data.ne.l3_set_port_mtu(data.port, mtu)?;
        dev.set_mtu(mtu);
        Ok(())
    }

    fn irq_line(dev: &Device, data: &Self::Data, irq: u32) -> bool {
        if data.gasp_irq == Some(irq) {
            data.dying_gasp();
            return true;
        }
        Self::irq(dev, data)
    }

    fn irq(_dev: &Device, data: &Self::Data) -> bool {
        // The source stays masked until the poll has emptied the FIFOs.
        data.ne.rx_irq_enable(data.cpu, false);
        data.state.lock().stats[IRQS] += 1;
        data.napi.schedule();
        true
    }

    fn poll(dev: &Device, data: &Self::Data, napi: &Napi, budget: i32) -> i32 {
        data.tx_reclaim(dev);
        data.flush_returns();

        let mut work = 0;
        'voqs: for v in (0..VOQS).rev() {
            loop {
                if work >= budget {
                    break 'voqs;
                }
                match data.rx_one(dev, napi, v, true) {
                    Ok(true) => work += 1,
                    _ => break,
                }
            }
        }

        if work < budget && napi.complete_done(work) {
            data.ne.rx_irq_enable(data.cpu, true);
        }
        work
    }

    fn stat(data: &Self::Data, index: usize) -> u64 {
        if index < SW_STATS {
            return data.state.lock().stats[index];
        }
        let index = index - SW_STATS;
        if let Some(&(what, is_cause)) = ENGINE_STATS.get(index) {
            return if is_cause {
                data.ne.drop_count(what as u32)
            } else {
                data.ne.counter(what)
            } as u64;
        }
        // The PON has its own counters, read through its control interface.
        let Kind::Xfi(x) = data.kind else {
            return 0;
        };
        xfi::status(&data.ne, x, index - ENGINE_STATS.len()).unwrap_or(0) as u64
    }
}

/// Flows of a flow table bound to the device, routed by the layer-3 engine:
/// the frames of the front port go through it for as long as a table holds
/// one of the ports it routes.
///
/// A table that holds several of these ports binds each of them, and gives
/// each of them every flow: a port takes the flows that come in through it,
/// and answers for any flow of the engine when asked about its use.
///
/// Several tables may hold a port at a time: the flows a table gave through
/// a port go when it lets go of that port, and those of the others stay.
impl flow::Offload for Port {
    fn flow_bind(_dev: &Device, data: &Self::Data, _table: flow::Table) -> Result {
        if !data.ne.l3_routes(data.port) {
            return Err(EOPNOTSUPP);
        }
        data.ne.l3_table_bind()
    }

    fn flow_replace(
        dev: &Device,
        data: &Self::Data,
        table: flow::Table,
        cookie: u64,
        rule: &Rule,
    ) -> Result {
        if !data.ne.l3_routes(data.port) || !data.ne.l3_path() {
            return Err(EOPNOTSUPP);
        }
        let (spec, via) = offload::spec(dev, &data.ne, data.port, rule)?;
        let owner = Owner { table, port: data.port };
        data.ne.l3_flow_set(owner, cookie, &spec, via.as_ref())
    }

    fn flow_destroy(_dev: &Device, data: &Self::Data, cookie: u64) -> Result {
        data.ne.l3_flow_del(cookie)
    }

    fn flow_stats(_dev: &Device, data: &Self::Data, cookie: u64) -> Result<flow::Stats> {
        data.ne.l3_flow_stats(cookie)
    }

    fn flow_unbind(_dev: &Device, data: &Self::Data, table: flow::Table) {
        data.ne.l3_table_unbind(Owner { table, port: data.port });
    }
}

impl phylink::Mac for Port {
    fn phylink(data: &Self::Data) -> &Phylink<Self> {
        &data.phylink
    }

    fn pcs_config(dev: &Device, data: &Self::Data, interface: Interface) -> Result {
        let Kind::Xfi(x) = data.kind else {
            return Ok(());
        };
        let rate = if interface == Interface::BASER_10G {
            Rate::G10
        } else if interface == Interface::BASEX_1000 {
            Rate::G1
        } else {
            return Err(EINVAL);
        };
        let table = data.table(rate);
        if table.is_empty() {
            let mut st = data.state.lock();
            if !st.warned_no_table {
                st.warned_no_table = true;
                drop(st);
                netdev_warn(dev, rate);
            }
        }
        let clock = xfi::set_rate(&data.ne, x, rate, table)?;
        // Neither rate negotiates the other one. Asked for 10GBASE-R, the
        // port also tries 1000BASE-X when no link comes: a far end that
        // runs the same cable or fibre at the lower rate is found that way.
        // Asked for 1000BASE-X, it stays there.
        {
            let mut st = data.state.lock();
            st.rate = Some(rate);
            st.watch.start(data.now_ms(), rate == Rate::G10);
        }
        if !clock {
            data.tell(rate, Fault::NoClock);
        }
        Ok(())
    }

    fn pcs_get_state(_dev: &Device, data: &Self::Data, _interface: Interface) -> LinkState {
        let x = match &data.kind {
            Kind::Xfi(x) => *x,
            Kind::Pon { ctl, .. } => {
                let link = ctl.link();
                return LinkState {
                    link,
                    an_complete: link,
                    speed: 10000,
                };
            }
        };
        let Some(rate) = data.state.lock().rate else {
            return LinkState {
                link: false,
                an_complete: false,
                speed: 0,
            };
        };
        let link = xfi::link(&data.ne, x).unwrap_or(false);
        let wait = match rate {
            Rate::G10 => SEARCH_10G_MS,
            Rate::G1 => SEARCH_1G_MS,
        };
        let (over, search) = {
            let mut st = data.state.lock();
            let over = st.watch.poll(data.now_ms(), link, wait);
            (over, st.watch.searches())
        };
        if over {
            if let Ok(fault) = xfi::fault(&data.ne, x) {
                data.tell(rate, fault);
            }
        }
        // Programming the serdes sleeps: done outside the lock. The link is
        // reported down for this poll, and read at the new rate at the next.
        if over && search {
            let next = rate.other();
            if let Ok(clock) = xfi::set_rate(&data.ne, x, next, data.table(next)) {
                {
                    let mut st = data.state.lock();
                    st.rate = Some(next);
                    st.watch.switched(data.now_ms());
                }
                if !clock {
                    data.tell(next, Fault::NoClock);
                }
            }
        }
        LinkState {
            link,
            an_complete: link,
            speed: rate.speed(),
        }
    }

    fn mac_link_down(_dev: &Device, data: &Self::Data, _interface: Interface) {
        if let Kind::Xfi(x) = data.kind {
            let _ = xfi::mac_enable(&data.ne, x, false);
        }
    }

    fn mac_link_up(_dev: &Device, data: &Self::Data, _interface: Interface, _speed: i32) {
        // Nothing starts the transmitter of the PON MAC from here.
        if let Kind::Xfi(x) = data.kind {
            let _ = xfi::mac_enable(&data.ne, x, true);
        }
    }
}

fn netdev_warn(_dev: &Device, rate: Rate) {
    pr_warn!(
        "no serdes analog settings for {} Mbit/s, keeping the current ones\n",
        rate.speed()
    );
}
