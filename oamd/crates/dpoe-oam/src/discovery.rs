//! OAM discovery (IEEE 802.3 clause 57.3.2.1).
//!
//! The state machine of one end of the link. It is driven by three inputs,
//! the state of the underlying link, the OAMPDUs received and the time, and
//! produces the Information OAMPDUs to send and the flags of every other
//! OAMPDU.
//!
//! ```text
//!   FAULT --link up--> ACTIVE_SEND_LOCAL (active mode)
//!                      PASSIVE_WAIT      (passive mode: silent)
//!     -- remote Information received --> SEND_LOCAL_REMOTE    (evaluating)
//!     -- remote settings accepted     --> SEND_LOCAL_REMOTE_OK (stable)
//!     -- remote reports itself stable --> SEND_ANY             (complete)
//!   any state -- nothing received for 5 s --> FAULT
//! ```
//!
//! Time is a count of milliseconds from an origin the caller chooses.
//!
//! One Information OAMPDU is sent in each of the sending states: the local
//! end leaves `SEND_LOCAL_REMOTE` on the first Information OAMPDU received
//! after entering it, so the peer always sees the evaluating state once.
//!
//! The peer's settings are always found satisfactory, whatever OAM version
//! its Local Information TLV announces: an OLT may announce a version other
//! than 1 (2, for one), and an ONU that waited for 1 would never become
//! stable.

use crate::info::{self, Info};
use crate::pdu::{Code, Flags, Pdu};
use crate::types::Oui;
use alloc::vec::Vec;

/// Which end starts the exchange.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Sends Information OAMPDUs as soon as the link is up (an OLT).
    Active,
    /// Stays silent until the peer has been heard (an ONU).
    Passive,
}

/// The states of clause 57.3.2.1.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Fault,
    ActiveSendLocal,
    PassiveWait,
    SendLocalRemote,
    SendLocalRemoteOk,
    SendAny,
}

/// The settings of one end.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Config {
    pub mode: Mode,
    /// The Local Information TLV. Its active-mode bit follows `mode`.
    pub local: Info,
    /// Organization specific TLVs appended to every Information OAMPDU.
    pub organization_tlvs: Vec<(Oui, Vec<u8>)>,
    /// Longest silence between two Information OAMPDUs sent.
    pub pdu_period_ms: u64,
    /// Silence of the peer after which the link is declared lost.
    pub lost_link_ms: u64,
}

impl Config {
    /// The timers of the standard: one OAMPDU per second, link lost after 5 s.
    pub const PDU_PERIOD_MS: u64 = 1_000;
    pub const LOST_LINK_MS: u64 = 5_000;

    /// A configuration with the standard timers and no organization TLV.
    pub fn new(mode: Mode, oui: Oui, vendor_info: [u8; 4]) -> Self {
        Self {
            mode,
            local: Info {
                version: info::OAM_VERSION,
                revision: 0,
                state: 0,
                oam_config: info::oam_config::VARIABLE_RETRIEVAL,
                pdu_config: 1518,
                oui,
                vendor_info,
            },
            organization_tlvs: Vec::new(),
            pdu_period_ms: Self::PDU_PERIOD_MS,
            lost_link_ms: Self::LOST_LINK_MS,
        }
    }
}

/// What [`Discovery::poll`] asks of the caller.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Poll {
    /// The peer has been silent for too long: discovery has started over.
    pub lost: bool,
    /// The flags and data of an Information OAMPDU to send now.
    pub information: Option<(Flags, Vec<u8>)>,
}

/// The discovery state machine of one end.
#[derive(Clone, Debug)]
pub struct Discovery {
    cfg: Config,
    state: State,
    /// The peer's Local Information TLV and the flags that came with it.
    remote: Option<(Info, Flags)>,
    last_rx: u64,
    last_tx: Option<u64>,
    /// An Information OAMPDU is due without waiting for the period.
    pending: bool,
}

impl Discovery {
    pub fn new(mut cfg: Config) -> Self {
        match cfg.mode {
            Mode::Active => cfg.local.oam_config |= info::oam_config::ACTIVE,
            Mode::Passive => cfg.local.oam_config &= !info::oam_config::ACTIVE,
        }
        Self { cfg, state: State::Fault, remote: None, last_rx: 0, last_tx: None, pending: false }
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// True once both ends are stable: any OAMPDU may be exchanged.
    pub fn is_complete(&self) -> bool {
        self.state == State::SendAny
    }

    /// The peer's Local Information TLV, once received.
    pub fn remote(&self) -> Option<&Info> {
        self.remote.as_ref().map(|(i, _)| i)
    }

    /// The underlying link came up: discovery starts.
    pub fn link_up(&mut self, now: u64) {
        if self.state != State::Fault {
            return;
        }
        self.restart(now);
    }

    /// The underlying link went down: everything learnt is forgotten.
    pub fn link_down(&mut self) {
        self.state = State::Fault;
        self.remote = None;
        self.pending = false;
        self.last_tx = None;
    }

    fn restart(&mut self, now: u64) {
        self.remote = None;
        self.last_rx = now;
        self.last_tx = None;
        match self.cfg.mode {
            Mode::Active => {
                self.state = State::ActiveSendLocal;
                self.pending = true;
            }
            Mode::Passive => {
                self.state = State::PassiveWait;
                self.pending = false;
            }
        }
    }

    /// An OAMPDU was received. Returns `true` when the state changed.
    pub fn on_pdu(&mut self, now: u64, pdu: &Pdu<'_>) -> bool {
        if self.state == State::Fault {
            return false;
        }
        self.last_rx = now;
        if pdu.header.code != Code::Information {
            // A peer that already sends other OAMPDUs as stable has completed
            // its side. Other flags are not taken from them: an OLT sends its
            // broadcasts with flags 0, whatever the state of each link.
            let Some((_, flags)) = &mut self.remote else {
                return false;
            };
            if !pdu.header.flags.local_stable() {
                return false;
            }
            let changed = *flags != pdu.header.flags;
            *flags = pdu.header.flags;
            let before = self.state;
            if self.state == State::SendLocalRemoteOk && flags.local_stable() {
                self.state = State::SendAny;
            }
            self.pending |= changed || self.state != before;
            return self.state != before;
        }
        let Some(remote) = info::local_info(pdu.data) else {
            return false;
        };
        let before = self.state;
        let previous = self.remote.replace((remote, pdu.header.flags));
        if previous != self.remote {
            self.pending = true;
        }
        self.state = match self.state {
            State::ActiveSendLocal | State::PassiveWait => State::SendLocalRemote,
            // The peer's settings are not judged: see the module's comment.
            _ if pdu.header.flags.local_stable() => State::SendAny,
            _ => State::SendLocalRemoteOk,
        };
        if self.state != before {
            self.pending = true;
        }
        self.state != before
    }

    /// The flags of an OAMPDU sent now.
    pub fn flags(&self) -> Flags {
        let local = match self.state {
            State::SendLocalRemoteOk | State::SendAny => Flags::LOCAL_STABLE,
            _ => Flags::LOCAL_EVALUATING,
        };
        let remote = self.remote.map_or(0, |(_, flags)| flags.as_remote_bits());
        Flags(local | remote)
    }

    /// The data of an Information OAMPDU sent now: the Local Information
    /// TLV, the Remote one once the peer is known, the organization TLVs.
    pub fn information_data(&self) -> Vec<u8> {
        let mut data = Vec::with_capacity(48);
        self.cfg.local.write(info::TYPE_LOCAL, &mut data);
        if let Some((remote, _)) = &self.remote {
            remote.write(info::TYPE_REMOTE, &mut data);
        }
        for (oui, value) in &self.cfg.organization_tlvs {
            info::write_organization(*oui, value, &mut data);
        }
        data.push(info::TYPE_END);
        data
    }

    fn sends(&self) -> bool {
        !matches!(self.state, State::Fault | State::PassiveWait)
    }

    /// Run the timers. To be called at least at every [`Self::deadline`].
    pub fn poll(&mut self, now: u64) -> Poll {
        let mut out = Poll::default();
        if self.state == State::Fault {
            return out;
        }
        if now.saturating_sub(self.last_rx) >= self.cfg.lost_link_ms {
            // FAULT is left at once: the underlying link is still up.
            let had_peer = self.remote.is_some();
            self.restart(now);
            out.lost = had_peer;
        }
        if self.sends() {
            let due = self.last_tx.is_none_or(|t| now.saturating_sub(t) >= self.cfg.pdu_period_ms);
            if self.pending || due {
                out.information = Some((self.flags(), self.information_data()));
                self.last_tx = Some(now);
                self.pending = false;
            }
        }
        out
    }

    /// When [`Self::poll`] next has something to do, if ever.
    pub fn deadline(&self) -> Option<u64> {
        if self.state == State::Fault {
            return None;
        }
        let lost = self.last_rx.saturating_add(self.cfg.lost_link_ms);
        if !self.sends() {
            return Some(lost);
        }
        let send = match (self.pending, self.last_tx) {
            (true, _) | (_, None) => 0,
            (false, Some(t)) => t.saturating_add(self.cfg.pdu_period_ms),
        };
        Some(lost.min(send))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dpoe::testutil::hex;
    use crate::pdu::{self, Header};
    use crate::types::MacAddr;

    const OLT: MacAddr = MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0xFE]);
    const ONU: MacAddr = MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0x01]);

    fn end(mode: Mode) -> Discovery {
        Discovery::new(Config::new(mode, Oui([0x00, 0x00, 0x5E]), [0; 4]))
    }

    /// Carry what `from` has to send, if anything, to `to`. Returns the
    /// flags sent.
    fn carry(now: u64, from: &mut Discovery, source: MacAddr, to: &mut Discovery) -> Option<Flags> {
        let (flags, data) = from.poll(now).information?;
        let frame = pdu::build(&Header::new(source, flags, Code::Information), &data).unwrap();
        to.on_pdu(now, &Pdu::parse(&frame).unwrap());
        Some(flags)
    }

    #[test]
    fn a_passive_end_is_silent_until_it_hears_the_peer() {
        let mut onu = end(Mode::Passive);
        assert_eq!(onu.poll(0), Poll::default());
        onu.link_up(0);
        assert_eq!(onu.state(), State::PassiveWait);
        for t in [0, 1_000, 4_999] {
            assert_eq!(onu.poll(t).information, None);
        }
    }

    /// The flags an ONU and an OLT exchange: the OLT goes evaluating,
    /// stable, then stable with the remote stable.
    #[test]
    fn two_ends_converge() {
        let mut olt = end(Mode::Active);
        let mut onu = end(Mode::Passive);
        olt.link_up(0);
        onu.link_up(0);
        let mut olt_flags = Vec::new();
        let mut onu_flags = Vec::new();
        for now in (0..100).step_by(10) {
            if let Some(f) = carry(now, &mut olt, OLT, &mut onu) {
                olt_flags.push(f.0);
            }
            if let Some(f) = carry(now, &mut onu, ONU, &mut olt) {
                onu_flags.push(f.0);
            }
        }
        assert_eq!(olt_flags, [0x0008, 0x0028, 0x0050, 0x0050]);
        assert_eq!(onu_flags, [0x0028, 0x0030, 0x0050]);
        assert!(olt.is_complete() && onu.is_complete());
        assert_eq!(onu.remote().map(Info::is_active), Some(true));
        assert_eq!(olt.remote().map(Info::is_active), Some(false));
    }

    #[test]
    fn information_is_repeated_every_period() {
        let mut olt = end(Mode::Active);
        let mut onu = end(Mode::Passive);
        olt.link_up(0);
        onu.link_up(0);
        for now in (0..100).step_by(10) {
            carry(now, &mut olt, OLT, &mut onu);
            carry(now, &mut onu, ONU, &mut olt);
        }
        // Nothing new to say: silent until the period has run.
        assert_eq!(onu.poll(500).information, None);
        let sent_at = onu.deadline().unwrap();
        assert!((1_000..1_100).contains(&sent_at), "{sent_at}");
        let (flags, data) = onu.poll(sent_at).information.unwrap();
        assert_eq!(flags, Flags::STABLE);
        // Local TLV, Remote TLV, end.
        assert_eq!(data.len(), 33);
        assert_eq!((data[0], data[16], data[32]), (info::TYPE_LOCAL, info::TYPE_REMOTE, info::TYPE_END));
    }

    #[test]
    fn a_silent_peer_is_lost_after_five_seconds() {
        let mut olt = end(Mode::Active);
        let mut onu = end(Mode::Passive);
        olt.link_up(0);
        onu.link_up(0);
        for now in (0..100).step_by(10) {
            carry(now, &mut olt, OLT, &mut onu);
            carry(now, &mut onu, ONU, &mut olt);
        }
        assert!(onu.is_complete());
        let p = onu.poll(4_000);
        assert!(!p.lost && p.information.is_some());
        let p = onu.poll(5_100);
        assert!(p.lost);
        assert_eq!(p.information, None);
        assert_eq!(onu.state(), State::PassiveWait);
        assert_eq!(onu.remote(), None);
        // Losing a peer that was never heard is not reported.
        assert!(!onu.poll(10_200).lost);
    }

    /// An OLT whose Local Information TLV announces OAM version 2, with the
    /// DPoE organization TLV while it evaluates, going through the flags
    /// `0008`, `0028`, `0030`, `0050`. The ONU follows it to the end.
    #[test]
    fn a_peer_announcing_oam_version_2_is_followed_to_completion() {
        let olt_local = hex("01 10 02 0004 06 0B 0600 00005E 00000000");
        let mut onu = end(Mode::Passive);
        onu.link_up(0);
        let mut sent = Vec::new();
        for (t, olt_flags, remote) in
            [(0, 0x0008, false), (800, 0x0028, true), (1_600, 0x0030, true), (2_400, 0x0050, true)]
        {
            let mut data = olt_local.clone();
            if remote {
                data.extend_from_slice(&onu.information_data()[..16]);
                data[16] = info::TYPE_REMOTE;
            }
            if olt_flags != 0x0050 {
                data.extend_from_slice(&hex("FE 07 001000 0024"));
            }
            data.push(info::TYPE_END);
            let frame = pdu::build(&Header::new(OLT, Flags(olt_flags), Code::Information), &data).unwrap();
            onu.on_pdu(t, &Pdu::parse(&frame).unwrap());
            let (flags, data) = onu.poll(t).information.unwrap();
            // The Remote Information TLV is the OLT's own, byte for byte.
            assert_eq!(data[16], info::TYPE_REMOTE);
            assert_eq!(data[17..32], olt_local[1..]);
            sent.push(flags.0);
        }
        assert_eq!(sent, [0x0028, 0x0030, 0x0050, 0x0050]);
        assert!(onu.is_complete());
        assert_eq!(onu.remote().map(|i| (i.version, i.revision, i.pdu_config)), Some((2, 4, 0x0600)));
    }

    #[test]
    fn other_pdus_keep_the_link_alive_without_changing_the_state() {
        let mut olt = end(Mode::Active);
        let mut onu = end(Mode::Passive);
        olt.link_up(0);
        onu.link_up(0);
        for now in (0..100).step_by(10) {
            carry(now, &mut olt, OLT, &mut onu);
            carry(now, &mut onu, ONU, &mut olt);
        }
        let other = pdu::build(&Header::new(OLT, Flags::STABLE, Code::OrganizationSpecific), &[0, 0x10, 0, 1]).unwrap();
        assert!(!onu.on_pdu(4_900, &Pdu::parse(&other).unwrap()));
        assert!(!onu.poll(9_000).lost);
        // An Information OAMPDU without a Local Information TLV teaches nothing.
        let empty = pdu::build(&Header::new(OLT, Flags(0), Code::Information), &[]).unwrap();
        assert!(!onu.on_pdu(9_000, &Pdu::parse(&empty).unwrap()));
        assert!(onu.is_complete());
    }

    /// A peer that sends an extended OAMPDU as stable before any Information
    /// OAMPDU says so has completed its side: the answer goes out stable.
    #[test]
    fn the_flags_of_any_oampdu_complete_discovery() {
        let mut onu = end(Mode::Passive);
        onu.link_up(0);
        let olt = Config::new(Mode::Active, Oui([0, 0, 0x5E]), [0; 4]).local;
        let mut data = Vec::new();
        olt.write(info::TYPE_LOCAL, &mut data);
        for (t, flags) in [(0, 0x0008), (800, 0x0048)] {
            let frame = pdu::build(&Header::new(OLT, Flags(flags), Code::Information), &data).unwrap();
            onu.on_pdu(t, &Pdu::parse(&frame).unwrap());
            onu.poll(t);
        }
        assert_eq!((onu.state(), onu.flags()), (State::SendLocalRemoteOk, Flags(0x0030)));
        let get = pdu::build(&Header::new(OLT, Flags::STABLE, Code::OrganizationSpecific), &[0, 0x10, 0, 1]).unwrap();
        assert!(onu.on_pdu(900, &Pdu::parse(&get).unwrap()));
        assert_eq!((onu.state(), onu.flags()), (State::SendAny, Flags::STABLE));
        assert_eq!(onu.poll(900).information.map(|(f, _)| f), Some(Flags::STABLE));
        // Before the peer has described itself, flags alone teach nothing.
        let mut fresh = end(Mode::Passive);
        fresh.link_up(0);
        assert!(!fresh.on_pdu(0, &Pdu::parse(&get).unwrap()));
        assert_eq!(fresh.state(), State::PassiveWait);
    }

    #[test]
    fn link_down_stops_everything() {
        let mut olt = end(Mode::Active);
        olt.link_up(0);
        assert!(olt.poll(0).information.is_some());
        olt.link_down();
        assert_eq!(olt.state(), State::Fault);
        assert_eq!(olt.poll(10_000), Poll::default());
        assert_eq!(olt.deadline(), None);
        let frame = pdu::build(&Header::new(ONU, Flags(0), Code::Information), &[]).unwrap();
        assert!(!olt.on_pdu(0, &Pdu::parse(&frame).unwrap()));
    }
}
