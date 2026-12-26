//! The control interface of the kernel's EPON MAC driver: generic netlink
//! family `saturn-epon`.
//!
//! The driver keeps the transmitter of the PON gated. It only lets go for
//! the owner of a *session* that unlocked transmission by naming the unit,
//! on a kernel built for it and a board whose description allows it; and it
//! takes everything back when the owner stops sending commands or its
//! socket goes away. [`Client`] is the owner's side of that contract:
//! commands as methods, kernel refusals as [`Refusal`]s.
//!
//! [`Transport`] carries the datagrams: a netlink socket on Linux
//! ([`socket::Netlink`]), or [`sim::Kernel`], which follows the same rules
//! in memory for tests.

use crate::genl::{self, Message, Request};
use std::fmt;
use std::io;

pub const FAMILY: &str = "saturn-epon";
const VERSION: u8 = 2;

pub mod cmd {
    pub const GET_STATUS: u8 = 1;
    pub const GET_STATS: u8 = 2;
    pub const SESSION_OPEN: u8 = 3;
    pub const KEEPALIVE: u8 = 4;
    pub const SESSION_CLOSE: u8 = 5;
    pub const SET_REGISTRATION: u8 = 6;
    pub const SET_LASER: u8 = 7;
    pub const SET_KEY: u8 = 8;
    pub const SET_ENCRYPTION: u8 = 9;
    pub const SET_TRAFFIC: u8 = 10;
    pub const SET_FEC: u8 = 12;
    pub const SET_REPORT_THRESHOLDS: u8 = 13;
    pub const SET_DYING_GASP: u8 = 14;
}

pub mod attr {
    pub const UP: u16 = 1;
    pub const LINK: u16 = 2;
    pub const SIGNAL: u16 = 3;
    pub const SERDES: u16 = 4;
    pub const AUDIT: u16 = 5;
    pub const TRIPPED: u16 = 6;
    pub const SESSION: u16 = 7;
    pub const UNLOCKED: u16 = 8;
    pub const ARMED: u16 = 9;
    pub const LASER: u16 = 10;
    pub const REGISTERED: u16 = 11;
    pub const LLID: u16 = 12;
    pub const OLT_MAC: u16 = 13;
    pub const ENCRYPTED: u16 = 14;
    pub const TRAFFIC: u16 = 15;
    pub const TX_BUILT: u16 = 16;
    pub const TX_ALLOWED: u16 = 17;
    pub const TIMEOUT_MS: u16 = 18;
    pub const UNLOCK_MAC: u16 = 19;
    pub const INDEX: u16 = 20;
    pub const ENABLE: u16 = 21;
    pub const KEY_NUMBER: u16 = 22;
    pub const KEY: u16 = 23;
    pub const STATS: u16 = 26;
    pub const BOARD_GATES: u16 = 27;
    pub const MODULE: u16 = 28;
    pub const DETECTOR: u16 = 29;
    pub const FEC_UP: u16 = 30;
    pub const FEC_DOWN: u16 = 31;
    pub const THRESHOLDS: u16 = 32;
    pub const UP_QUEUES: u16 = 33;
    pub const DYING_GASP: u16 = 34;
}

/// Queue sets a REPORT frame can hold, each with its threshold.
pub const QUEUE_SETS: usize = 4;

/// The lengths of a dying gasp frame the driver accepts, without FCS: an
/// OAMPDU header at least, one minimum frame and its tag at most.
pub const DYING_GASP_LEN: std::ops::RangeInclusive<usize> = 18..=64;

/// Names of the words of the statistics, in order.
pub const STAT_NAMES: [&str; 29] = [
    "serdes_status",
    "mac_status",
    "link_10g",
    "mpcp_local_time",
    "mpcp_rx_frames",
    "ctrl_rx_frames",
    "ctrl_tx_frames",
    "downstream_good",
    "downstream_errors",
    "fec_good",
    "fec_errors",
    "fec_corrected",
    "fec_uncorrected",
    "port_rx_0",
    "port_rx_1",
    "port_tx_0",
    "port_tx_1",
    "llid0_rx_0",
    "llid0_rx_1",
    "llid0_tx_0",
    "llid0_tx_1",
    "llid0_rx_encrypted",
    "tx_bursts",
    "mpcp_tx_frames",
    "module_pins",
    "module_events",
    "mpcp_rx_unknown",
    "grant_drop_0",
    "grant_drop_1",
];

/// Names of the transmit gates, by bit of the audit word, in the order the
/// driver closes them; then, from bit 24, what the hardware did while gated.
pub const GATE_NAMES: [(u32, &str); 23] = [
    (0, "burst-enable and TX_DISABLE output enables"),
    (1, "optical transmitter power"),
    (2, "optical power-down pin"),
    (3, "serdes burst-enable output enable"),
    (4, "continuous laser and laser polarity"),
    (5, "1G transmitter"),
    (6, "10G transmitter"),
    (7, "10G PCS test modes and laser polarity"),
    (8, "Ethernet mode"),
    (9, "serdes test modes and continuous emission"),
    (10, "serdes pattern generator"),
    (11, "serdes transmitter test modes"),
    (12, "serdes burst-enable stage"),
    (13, "registration start"),
    (14, "registration permit"),
    (15, "offline map"),
    (24, "MAC sent an MPCP frame while gated"),
    (25, "registered without being asked to"),
    (26, "an upstream burst was built while gated"),
    (27, "the MPCP engine sent a frame while gated"),
    (28, "the SoC saw the laser stay on"),
    (29, "the forwarding engine routes to the PON otherwise than allowed"),
    (30, "the transmit-detect line of the optical module stayed high"),
];

/// What the driver did with the supply of the optical module.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Module {
    /// The driver has no line to it: the module may be powered.
    #[default]
    NoLine,
    /// Held off: the board description does not state that the module is
    /// dark while the outputs of the SoC are released, or the port is down.
    HeldOff,
    On,
    /// Cut after something was found wrong.
    Cut,
}

impl Module {
    fn parse(v: u8) -> Self {
        match v {
            1 => Self::HeldOff,
            2 => Self::On,
            3 => Self::Cut,
            _ => Self::NoLine,
        }
    }
}

impl fmt::Display for Module {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoLine => "not controlled by the driver (may be powered)",
            Self::HeldOff => "held off",
            Self::On => "on",
            Self::Cut => "cut",
        })
    }
}

/// The detector of the SoC for a laser that stays on.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Detector {
    #[default]
    Off,
    /// It fires with the module without supply: it does not watch the laser.
    Unusable,
    Watching,
}

impl Detector {
    fn parse(v: u8) -> Self {
        match v {
            1 => Self::Unusable,
            2 => Self::Watching,
            _ => Self::Off,
        }
    }
}

impl fmt::Display for Detector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Off => "off",
            Self::Unusable => "not usable on this board",
            Self::Watching => "watching",
        })
    }
}

// The errno values the driver answers with. Their numbers depend on the
// architecture.
#[cfg(unix)]
use libc::{EACCES, EADDRNOTAVAIL, EBUSY, EINVAL, EIO, ENETDOWN, ENOTCONN, EOPNOTSUPP, EPERM, EPROTO, ESHUTDOWN};
#[cfg(not(unix))]
mod errno {
    pub const EPERM: i32 = 1;
    pub const EIO: i32 = 5;
    pub const EACCES: i32 = 13;
    pub const EBUSY: i32 = 16;
    pub const EINVAL: i32 = 22;
    pub const EPROTO: i32 = 71;
    pub const EOPNOTSUPP: i32 = 95;
    pub const ENETDOWN: i32 = 100;
    pub const ENOTCONN: i32 = 107;
    pub const ESHUTDOWN: i32 = 108;
    pub const EADDRNOTAVAIL: i32 = 99;
}
#[cfg(not(unix))]
use errno::*;

/// Why the driver refused a command.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// The kernel is built without transmit support.
    NotBuilt,
    /// The board description does not allow transmission.
    Board,
    /// No session, or it expired: the dead man's switch fired.
    NoSession,
    /// Another owner holds the session.
    Busy,
    /// The session did not unlock transmission.
    Locked,
    /// The unlock named another unit.
    WrongUnit,
    /// A transmit gate was found open without cause: locked until reboot.
    Tripped,
    /// The receiver is not synchronised.
    NoLink,
    /// The port is not in a state that allows the command.
    State,
    Invalid,
    /// The hardware did not do it.
    Hardware,
    /// The caller lacks the privilege, or another errno.
    Other(i32),
}

impl Refusal {
    pub fn from_errno(errno: i32) -> Self {
        match errno {
            EOPNOTSUPP => Self::NotBuilt,
            EACCES => Self::Board,
            ENOTCONN => Self::NoSession,
            EBUSY => Self::Busy,
            EPERM => Self::Locked,
            EADDRNOTAVAIL => Self::WrongUnit,
            ESHUTDOWN => Self::Tripped,
            ENETDOWN => Self::NoLink,
            EPROTO => Self::State,
            EINVAL => Self::Invalid,
            EIO => Self::Hardware,
            other => Self::Other(other),
        }
    }

    pub fn errno(self) -> i32 {
        match self {
            Self::NotBuilt => EOPNOTSUPP,
            Self::Board => EACCES,
            Self::NoSession => ENOTCONN,
            Self::Busy => EBUSY,
            Self::Locked => EPERM,
            Self::WrongUnit => EADDRNOTAVAIL,
            Self::Tripped => ESHUTDOWN,
            Self::NoLink => ENETDOWN,
            Self::State => EPROTO,
            Self::Invalid => EINVAL,
            Self::Hardware => EIO,
            Self::Other(e) => e,
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotBuilt => f.write_str("the kernel is built without transmit support"),
            Self::Board => f.write_str("the device tree does not allow transmission"),
            Self::NoSession => f.write_str("no control session (expired or never opened)"),
            Self::Busy => f.write_str("the control session belongs to another process"),
            Self::Locked => f.write_str("the session did not unlock transmission, or the privilege is missing"),
            Self::WrongUnit => f.write_str("the unlock names another unit"),
            Self::Tripped => f.write_str("a transmit gate was found open without cause: locked until reboot"),
            Self::NoLink => f.write_str("the receiver is not synchronised"),
            Self::State => f.write_str("the port is not in a state that allows it"),
            Self::Invalid => f.write_str("invalid argument"),
            Self::Hardware => f.write_str("the hardware did not complete the operation"),
            Self::Other(e) => write!(f, "errno {e}"),
        }
    }
}

/// What went wrong with a command.
#[derive(Debug)]
pub enum Error {
    /// The driver said no.
    Refused(Refusal),
    /// The socket, or a reply that makes no sense.
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(r) => r.fmt(f),
            Self::Io(e) => e.fmt(f),
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// The state of the PON port, as the driver reports it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Status {
    pub up: bool,
    pub link: bool,
    pub signal: bool,
    pub serdes: u32,
    /// Transmit gates open now, one bit each.
    pub audit: u32,
    /// Gates found open without cause since boot.
    pub tripped: u32,
    /// Netlink port of the session owner, 0 when there is none.
    pub session: u32,
    pub unlocked: bool,
    pub armed: bool,
    pub laser: bool,
    pub registered: bool,
    pub llid: u16,
    pub olt: [u8; 6],
    pub encrypted: u32,
    pub traffic: u32,
    pub tx_built: bool,
    pub tx_allowed: bool,
    /// Gates that hold nothing by themselves: an output enable releases a
    /// signal, and a dedicated pin may not reach the optical module. The
    /// driver closes them and counts them for nothing.
    pub board_gates: u32,
    pub module: Module,
    pub detector: Detector,
    /// The upstream FEC encoder and the downstream FEC decoder.
    pub fec_up: bool,
    pub fec_down: bool,
    /// Upstream queues of an LLID index; 0 from a driver that does not
    /// set the upstream path up.
    pub up_queues: u8,
}

impl Status {
    fn parse(m: &Message<'_>) -> Self {
        let flag = |a| m.attr_u8(a).unwrap_or(0) != 0;
        let word = |a| m.attr_u32(a).unwrap_or(0);
        let mut olt = [0; 6];
        if let Some(b) = m.attr(attr::OLT_MAC).and_then(|b| b.get(..6)) {
            olt.copy_from_slice(b);
        }
        Self {
            up: flag(attr::UP),
            link: flag(attr::LINK),
            signal: flag(attr::SIGNAL),
            serdes: word(attr::SERDES),
            audit: word(attr::AUDIT),
            tripped: word(attr::TRIPPED),
            session: word(attr::SESSION),
            unlocked: flag(attr::UNLOCKED),
            armed: flag(attr::ARMED),
            laser: flag(attr::LASER),
            registered: flag(attr::REGISTERED),
            llid: m.attr_u16(attr::LLID).unwrap_or(0),
            olt,
            encrypted: word(attr::ENCRYPTED),
            traffic: word(attr::TRAFFIC),
            tx_built: flag(attr::TX_BUILT),
            tx_allowed: flag(attr::TX_ALLOWED),
            board_gates: word(attr::BOARD_GATES),
            module: Module::parse(m.attr_u8(attr::MODULE).unwrap_or(0)),
            detector: Detector::parse(m.attr_u8(attr::DETECTOR).unwrap_or(0)),
            fec_up: flag(attr::FEC_UP),
            fec_down: flag(attr::FEC_DOWN),
            up_queues: m.attr_u8(attr::UP_QUEUES).unwrap_or(0),
        }
    }

    /// The transmitter is gated at every level, as far as the driver can
    /// read its registers back. That is a statement about the SoC: whether
    /// the optical module is dark with it also depends on the board, see
    /// [`Status::board_gates`] and [`Status::module`].
    pub fn dark(&self) -> bool {
        self.audit == 0 && !self.armed && !self.laser && self.traffic == 0
    }
}

/// Carries netlink datagrams to the kernel and back.
pub trait Transport: fmt::Debug {
    fn send(&mut self, datagram: &[u8]) -> io::Result<()>;
    /// The next datagram from the kernel.
    fn receive(&mut self) -> io::Result<Vec<u8>>;
}

impl Transport for Box<dyn Transport> {
    fn send(&mut self, datagram: &[u8]) -> io::Result<()> {
        (**self).send(datagram)
    }

    fn receive(&mut self) -> io::Result<Vec<u8>> {
        (**self).receive()
    }
}

/// A connection to the driver.
#[derive(Debug)]
pub struct Client<T> {
    transport: T,
    family: u16,
    seq: u32,
}

impl<T: Transport> Client<T> {
    /// Finds the family. Fails when the kernel has no EPON driver.
    pub fn connect(transport: T) -> Result<Self, Error> {
        let mut client = Self { transport, family: genl::GENL_ID_CTRL, seq: 0 };
        let mut name = FAMILY.as_bytes().to_vec();
        name.push(0);
        let request = client.request(genl::CTRL_CMD_GETFAMILY).bytes(genl::CTRL_ATTR_FAMILY_NAME, &name);
        let family = client
            .exchange(request, |m| m.attr_u16(genl::CTRL_ATTR_FAMILY_ID))?
            .flatten()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no saturn-epon family in this kernel"))?;
        client.family = family;
        Ok(client)
    }

    fn request(&mut self, cmd: u8) -> Request {
        self.seq = self.seq.wrapping_add(1);
        Request::new(self.family, self.seq, cmd, VERSION)
    }

    /// Sends a request and waits for its status. `read` is given the reply
    /// message, when there is one.
    fn exchange<R>(&mut self, request: Request, read: impl Fn(&Message<'_>) -> R) -> Result<Option<R>, Error> {
        let seq = self.seq;
        self.transport.send(&request.finish())?;
        let mut reply = None;
        loop {
            let datagram = self.transport.receive()?;
            for m in genl::messages(&datagram) {
                if m.seq != seq {
                    continue;
                }
                match m.error() {
                    Some(0) => return Ok(reply),
                    Some(errno) => return Err(Error::Refused(Refusal::from_errno(errno))),
                    None => reply = Some(read(&m)),
                }
            }
        }
    }

    fn command(&mut self, request: Request) -> Result<(), Error> {
        self.exchange(request, |_| ()).map(|_| ())
    }

    pub fn status(&mut self) -> Result<Status, Error> {
        let request = self.request(cmd::GET_STATUS);
        self.exchange(request, Status::parse)?
            .ok_or_else(|| Error::Io(io::Error::new(io::ErrorKind::InvalidData, "no status in the reply")))
    }

    /// The counters, in the order of [`STAT_NAMES`].
    pub fn stats(&mut self) -> Result<Vec<u32>, Error> {
        let request = self.request(cmd::GET_STATS);
        let words = self.exchange(request, |m| {
            m.attr(attr::STATS)
                .unwrap_or(&[])
                .as_chunks::<4>()
                .0
                .iter()
                .map(|w| u32::from_ne_bytes(*w))
                .collect::<Vec<u32>>()
        })?;
        Ok(words.unwrap_or_default())
    }

    /// Opens the session of this connection. `unlock` asks for the right to
    /// transmit by naming the unit; when the driver cannot grant it, the
    /// session is not opened at all.
    pub fn open(&mut self, timeout_ms: Option<u32>, unlock: Option<[u8; 6]>) -> Result<(), Error> {
        let mut request = self.request(cmd::SESSION_OPEN);
        if let Some(t) = timeout_ms {
            request = request.u32(attr::TIMEOUT_MS, t);
        }
        if let Some(mac) = unlock {
            request = request.bytes(attr::UNLOCK_MAC, &mac);
        }
        self.command(request)
    }

    /// Tells the driver that the owner of the session is alive.
    pub fn keepalive(&mut self) -> Result<(), Error> {
        let request = self.request(cmd::KEEPALIVE);
        self.command(request)
    }

    pub fn close(&mut self) -> Result<(), Error> {
        let request = self.request(cmd::SESSION_CLOSE);
        self.command(request)
    }

    fn set(&mut self, cmd: u8, index: u8, enable: bool) -> Result<(), Error> {
        let request = self.request(cmd).u8(attr::INDEX, index).u8(attr::ENABLE, enable.into());
        self.command(request)
    }

    /// Arms or takes back the MPCP registration of an LLID index.
    pub fn set_registration(&mut self, index: u8, armed: bool) -> Result<(), Error> {
        self.set(cmd::SET_REGISTRATION, index, armed)
    }

    /// Holds the transmitter off, or lets it burst inside its grants.
    pub fn set_laser(&mut self, on: bool) -> Result<(), Error> {
        self.set(cmd::SET_LASER, 0, on)
    }

    /// Loads a downstream key, in the byte order of the key exchange
    /// message.
    pub fn set_key(&mut self, index: u8, number: u8, key: &[u8; 16]) -> Result<(), Error> {
        let request =
            self.request(cmd::SET_KEY).u8(attr::INDEX, index).u8(attr::KEY_NUMBER, number).bytes(attr::KEY, key);
        self.command(request)
    }

    pub fn set_encryption(&mut self, index: u8, on: bool) -> Result<(), Error> {
        self.set(cmd::SET_ENCRYPTION, index, on)
    }

    pub fn set_traffic(&mut self, index: u8, open: bool) -> Result<(), Error> {
        self.set(cmd::SET_TRAFFIC, index, open)
    }

    /// Switches the upstream FEC encoder, the downstream FEC decoder, or
    /// both. The driver only switches the encoder on for a registered link.
    pub fn set_fec(&mut self, up: Option<bool>, down: Option<bool>) -> Result<(), Error> {
        let mut request = self.request(cmd::SET_FEC);
        if let Some(on) = up {
            request = request.u8(attr::FEC_UP, on.into());
        }
        if let Some(on) = down {
            request = request.u8(attr::FEC_DOWN, on.into());
        }
        self.command(request)
    }

    /// Sets the thresholds of the queue sets of the REPORT frames of a
    /// registered LLID index, from the first set; at most [`QUEUE_SETS`].
    pub fn set_report_thresholds(&mut self, index: u8, thresholds: &[u16]) -> Result<(), Error> {
        let words: Vec<u8> = thresholds.iter().flat_map(|t| t.to_ne_bytes()).collect();
        let request = self.request(cmd::SET_REPORT_THRESHOLDS).u8(attr::INDEX, index).bytes(attr::THRESHOLDS, &words);
        self.command(request)
    }

    /// Hands the driver the frame it sends on the LLID index when the
    /// supply of the unit fails: an OAMPDU of [`DYING_GASP_LEN`] bytes,
    /// without FCS, to the slow-protocols address. `None` clears it. The
    /// driver sends it only while the index may transmit, and forgets it
    /// when the session ends. A driver without the command answers
    /// [`Refusal::NotBuilt`].
    pub fn set_dying_gasp(&mut self, index: u8, frame: Option<&[u8]>) -> Result<(), Error> {
        let mut request = self.request(cmd::SET_DYING_GASP).u8(attr::INDEX, index);
        if let Some(frame) = frame {
            request = request.bytes(attr::DYING_GASP, frame);
        }
        self.command(request)
    }

    pub fn transport(&mut self) -> &mut T {
        &mut self.transport
    }
}

/// The netlink socket.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub mod socket {
    use super::Transport;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    /// A generic netlink socket. The kernel knows the session by it:
    /// closing it, or dying with it open, ends the session.
    #[derive(Debug)]
    pub struct Netlink {
        fd: OwnedFd,
    }

    impl Netlink {
        pub fn open() -> io::Result<Self> {
            // SAFETY: plain system calls on a descriptor this function owns.
            unsafe {
                let raw = libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, libc::NETLINK_GENERIC);
                if raw < 0 {
                    return Err(io::Error::last_os_error());
                }
                let fd = OwnedFd::from_raw_fd(raw);
                let mut addr: libc::sockaddr_nl = std::mem::zeroed();
                addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
                let len = std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t;
                if libc::bind(fd.as_raw_fd(), (&raw const addr).cast::<libc::sockaddr>(), len) < 0 {
                    return Err(io::Error::last_os_error());
                }
                // A kernel that does not answer must not hang its caller.
                let timeout = libc::timeval { tv_sec: 2, tv_usec: 0 };
                libc::setsockopt(
                    fd.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_RCVTIMEO,
                    (&raw const timeout).cast::<libc::c_void>(),
                    std::mem::size_of::<libc::timeval>() as libc::socklen_t,
                );
                Ok(Self { fd })
            }
        }
    }

    impl Transport for Netlink {
        fn send(&mut self, datagram: &[u8]) -> io::Result<()> {
            // SAFETY: the buffer is valid for its length.
            let n =
                unsafe { libc::send(self.fd.as_raw_fd(), datagram.as_ptr().cast::<libc::c_void>(), datagram.len(), 0) };
            if n < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
        }

        fn receive(&mut self) -> io::Result<Vec<u8>> {
            let mut buf = vec![0u8; 8192];
            // SAFETY: the buffer is valid for its length.
            let n = unsafe { libc::recv(self.fd.as_raw_fd(), buf.as_mut_ptr().cast::<libc::c_void>(), buf.len(), 0) };
            if n < 0 {
                return Err(io::Error::last_os_error());
            }
            buf.truncate(n as usize);
            Ok(buf)
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub mod socket {
    use super::Transport;
    use std::io;

    /// Generic netlink only exists on Linux.
    #[derive(Debug)]
    pub struct Netlink(());

    impl Netlink {
        pub fn open() -> io::Result<Self> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "netlink needs Linux"))
        }
    }

    impl Transport for Netlink {
        fn send(&mut self, _datagram: &[u8]) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }

        fn receive(&mut self) -> io::Result<Vec<u8>> {
            Err(io::ErrorKind::Unsupported.into())
        }
    }
}

/// A kernel in memory: the rules of the driver's control interface, without
/// the driver. For tests of what sits above it.
pub mod sim {
    use super::{Refusal, Transport, attr, cmd};
    use crate::genl::{self, Reply};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io;
    use std::rc::Rc;

    const FAMILY_ID: u16 = 0x1d;
    /// The netlink port the simulated kernel gives its only client.
    pub const PORT: u32 = 4242;

    /// What the simulated kernel is, and what happened to it.
    #[derive(Clone, Debug)]
    pub struct State {
        /// The kernel has the driver at all.
        pub present: bool,
        pub tx_built: bool,
        pub tx_allowed: bool,
        pub mac: [u8; 6],
        pub link: bool,
        /// An OLT answers on the fibre.
        pub olt: bool,
        /// Milliseconds, moved by the test.
        pub now: u64,
        pub session: Option<(u32, u64, u64, bool)>,
        pub armed: bool,
        pub laser: bool,
        pub registered: bool,
        pub encrypted: u32,
        pub traffic: u32,
        pub tripped: u32,
        /// The upstream FEC encoder and the downstream FEC decoder.
        pub fec_up: bool,
        pub fec_down: bool,
        /// Thresholds of the queue sets of the REPORT frames.
        pub thresholds: [u16; super::QUEUE_SETS],
        /// Keys loaded, by (index, number).
        pub keys: Vec<(u8, u8, [u8; 16])>,
        /// Every command received, with its outcome.
        pub journal: Vec<(u8, Result<(), Refusal>)>,
        /// The laser could have fired at some point.
        pub lit: bool,
        /// The session of another process holds the port.
        pub foreign_session: bool,
        /// The driver knows the dying gasp command; an older one does not.
        pub dying_gasp_command: bool,
        /// The dying gasp frame held for LLID index 0.
        pub dying_gasp: Option<Vec<u8>>,
    }

    impl Default for State {
        fn default() -> Self {
            Self {
                present: true,
                tx_built: false,
                tx_allowed: false,
                mac: [0x00, 0x00, 0x5e, 0x00, 0x53, 0x01],
                link: true,
                olt: true,
                now: 0,
                session: None,
                armed: false,
                laser: false,
                registered: false,
                encrypted: 0,
                traffic: 0,
                tripped: 0,
                fec_up: false,
                fec_down: true,
                thresholds: [0x8000; super::QUEUE_SETS],
                keys: Vec::new(),
                journal: Vec::new(),
                lit: false,
                foreign_session: false,
                dying_gasp_command: true,
                dying_gasp: None,
            }
        }
    }

    impl State {
        /// Nothing a session could have opened is open.
        pub fn dark(&self) -> bool {
            !self.armed && !self.laser && !self.registered && self.traffic == 0
        }

        fn go_dark(&mut self) {
            self.armed = false;
            self.laser = false;
            self.registered = false;
            self.traffic = 0;
            self.encrypted = 0;
            self.keys.clear();
            self.fec_up = false;
            self.fec_down = true;
            self.thresholds = [0x8000; super::QUEUE_SETS];
        }

        /// The session ends, whatever ended it.
        fn end_session(&mut self) {
            self.session = None;
            self.go_dark();
            self.dying_gasp = None;
        }

        /// Time passes: the dead man's switch, the OLT.
        pub fn advance(&mut self, ms: u64) {
            self.now += ms;
            if let Some((_, last, timeout, _)) = self.session
                && self.now - last > timeout
            {
                self.end_session();
            }
            if self.armed && self.laser && self.link && self.olt {
                self.registered = true;
            }
            if self.armed && self.laser {
                self.lit = true;
            }
        }

        /// The process that owns the session dies: its socket is released.
        pub fn release(&mut self) {
            if self.session.is_some() {
                self.end_session();
            }
        }

        fn session(&mut self) -> Result<bool, Refusal> {
            self.advance(0);
            if self.foreign_session {
                return Err(Refusal::Busy);
            }
            let Some((owner, _, timeout, unlocked)) = self.session else {
                return Err(Refusal::NoSession);
            };
            self.session = Some((owner, self.now, timeout, unlocked));
            Ok(unlocked)
        }

        fn may_transmit(&mut self) -> Result<(), Refusal> {
            let unlocked = self.session()?;
            if !self.tx_built {
                return Err(Refusal::NotBuilt);
            }
            if !self.tx_allowed {
                return Err(Refusal::Board);
            }
            if self.tripped != 0 {
                return Err(Refusal::Tripped);
            }
            if !unlocked {
                return Err(Refusal::Locked);
            }
            Ok(())
        }

        fn run(&mut self, m: &genl::Message<'_>) -> Result<(), Refusal> {
            let index = m.attr_u8(attr::INDEX).unwrap_or(0);
            let enable = m.attr_u8(attr::ENABLE).unwrap_or(0) != 0;
            match m.cmd().unwrap_or(0) {
                cmd::SESSION_OPEN => {
                    self.advance(0);
                    if self.foreign_session {
                        return Err(Refusal::Busy);
                    }
                    if self.tripped != 0 {
                        return Err(Refusal::Tripped);
                    }
                    if matches!(self.session, Some((_, _, _, true))) || self.armed {
                        return Err(Refusal::State);
                    }
                    let timeout = m.attr_u32(attr::TIMEOUT_MS).unwrap_or(3000);
                    if !(500..=10_000).contains(&timeout) {
                        return Err(Refusal::Invalid);
                    }
                    let unlocked = match m.attr(attr::UNLOCK_MAC) {
                        None => false,
                        Some(_) if !self.tx_built => return Err(Refusal::NotBuilt),
                        Some(_) if !self.tx_allowed => return Err(Refusal::Board),
                        Some(mac) if mac != self.mac => return Err(Refusal::WrongUnit),
                        Some(_) => true,
                    };
                    self.session = Some((PORT, self.now, timeout.into(), unlocked));
                    Ok(())
                }
                cmd::KEEPALIVE => self.session().map(|_| ()),
                cmd::SESSION_CLOSE => {
                    self.session()?;
                    self.end_session();
                    Ok(())
                }
                cmd::SET_REGISTRATION if enable => {
                    self.may_transmit()?;
                    if index != 0 {
                        return Err(Refusal::Invalid);
                    }
                    if self.armed {
                        return Err(Refusal::State);
                    }
                    if !self.link {
                        return Err(Refusal::NoLink);
                    }
                    self.armed = true;
                    self.laser = true;
                    Ok(())
                }
                cmd::SET_REGISTRATION => {
                    self.session()?;
                    self.go_dark();
                    Ok(())
                }
                cmd::SET_LASER if enable => {
                    self.may_transmit()?;
                    if !self.armed {
                        return Err(Refusal::State);
                    }
                    self.laser = true;
                    Ok(())
                }
                cmd::SET_LASER => {
                    self.session()?;
                    self.laser = false;
                    Ok(())
                }
                cmd::SET_KEY => {
                    self.session()?;
                    let number = m.attr_u8(attr::KEY_NUMBER).ok_or(Refusal::Invalid)?;
                    let key: [u8; 16] = m.attr(attr::KEY).and_then(|k| k.try_into().ok()).ok_or(Refusal::Invalid)?;
                    if number > 1 {
                        return Err(Refusal::Invalid);
                    }
                    if !self.registered {
                        return Err(Refusal::State);
                    }
                    self.keys.retain(|k| (k.0, k.1) != (index, number));
                    self.keys.push((index, number, key));
                    Ok(())
                }
                cmd::SET_ENCRYPTION => {
                    self.session()?;
                    if enable && !self.registered {
                        return Err(Refusal::State);
                    }
                    if enable {
                        self.encrypted |= 1 << index;
                    } else {
                        self.encrypted &= !(1 << index);
                        self.keys.retain(|k| k.0 != index);
                    }
                    Ok(())
                }
                cmd::SET_TRAFFIC if enable => {
                    self.may_transmit()?;
                    if !self.registered {
                        return Err(Refusal::State);
                    }
                    self.traffic |= 1 << index;
                    Ok(())
                }
                cmd::SET_TRAFFIC => {
                    self.session()?;
                    self.traffic &= !(1 << index);
                    Ok(())
                }
                cmd::SET_FEC => {
                    self.session()?;
                    let up = m.attr_u8(attr::FEC_UP).map(|v| v != 0);
                    let down = m.attr_u8(attr::FEC_DOWN).map(|v| v != 0);
                    if up.is_none() && down.is_none() {
                        return Err(Refusal::Invalid);
                    }
                    if up == Some(true) {
                        if !self.tx_built {
                            return Err(Refusal::NotBuilt);
                        }
                        if !self.registered {
                            return Err(Refusal::State);
                        }
                    }
                    self.fec_up = up.unwrap_or(self.fec_up);
                    self.fec_down = down.unwrap_or(self.fec_down);
                    Ok(())
                }
                cmd::SET_REPORT_THRESHOLDS => {
                    self.session()?;
                    let words = m.attr(attr::THRESHOLDS).ok_or(Refusal::Invalid)?;
                    let (words, rest) = words.as_chunks::<2>();
                    if words.is_empty() || words.len() > super::QUEUE_SETS || !rest.is_empty() {
                        return Err(Refusal::Invalid);
                    }
                    if !self.tx_built {
                        return Err(Refusal::NotBuilt);
                    }
                    if !self.registered || index != 0 {
                        return Err(Refusal::State);
                    }
                    for (t, w) in self.thresholds.iter_mut().zip(words) {
                        *t = u16::from_ne_bytes(*w);
                    }
                    Ok(())
                }
                cmd::SET_DYING_GASP if self.dying_gasp_command => {
                    self.session()?;
                    if index != 0 {
                        return Err(Refusal::Invalid);
                    }
                    let Some(frame) = m.attr(attr::DYING_GASP) else {
                        self.dying_gasp = None;
                        return Ok(());
                    };
                    let oampdu = frame.get(..6) == Some(&[0x01, 0x80, 0xc2, 0x00, 0x00, 0x02][..])
                        && frame.get(12..15) == Some(&[0x88, 0x09, 0x03][..]);
                    if !super::DYING_GASP_LEN.contains(&frame.len()) || !oampdu {
                        return Err(Refusal::Invalid);
                    }
                    self.dying_gasp = Some(frame.to_vec());
                    Ok(())
                }
                _ => Err(Refusal::NotBuilt),
            }
        }

        fn status(&mut self, seq: u32) -> Vec<u8> {
            self.advance(0);
            Reply::new(FAMILY_ID, seq, PORT, cmd::GET_STATUS)
                .u8(attr::UP, 1)
                .u8(attr::LINK, self.link.into())
                .u8(attr::SIGNAL, self.link.into())
                .u32(attr::SERDES, if self.link { 0x9c00 } else { 0x5c01 })
                .u32(attr::AUDIT, 0)
                .u32(attr::TRIPPED, self.tripped)
                .u32(attr::SESSION, self.session.map_or(0, |s| s.0))
                .u8(attr::UNLOCKED, self.session.is_some_and(|s| s.3).into())
                .u8(attr::ARMED, self.armed.into())
                .u8(attr::LASER, self.laser.into())
                .u8(attr::REGISTERED, self.registered.into())
                .u16(attr::LLID, if self.registered { 0x1234 } else { 0 })
                .bytes(attr::OLT_MAC, &[0x00, 0x00, 0x5e, 0x00, 0x53, 0xfe])
                .u32(attr::ENCRYPTED, self.encrypted)
                .u32(attr::TRAFFIC, self.traffic)
                .u8(attr::TX_BUILT, self.tx_built.into())
                .u8(attr::TX_ALLOWED, self.tx_allowed.into())
                .u32(attr::BOARD_GATES, 0xf)
                .u8(attr::MODULE, 1)
                .u8(attr::DETECTOR, 2)
                .u8(attr::FEC_UP, self.fec_up.into())
                .u8(attr::FEC_DOWN, self.fec_down.into())
                .u8(attr::UP_QUEUES, 8)
                .finish()
        }
    }

    /// The transport end of a simulated kernel. The state is shared, so
    /// that a test can look at it and move its clock. Dropping the
    /// transport releases the socket, as the death of its owner would.
    #[derive(Debug, Default)]
    pub struct Kernel {
        pub state: Rc<RefCell<State>>,
        out: VecDeque<Vec<u8>>,
    }

    impl Kernel {
        pub fn new(state: State) -> Self {
            Self { state: Rc::new(RefCell::new(state)), out: VecDeque::new() }
        }
    }

    impl Drop for Kernel {
        fn drop(&mut self) {
            self.state.borrow_mut().release();
        }
    }

    impl Transport for Kernel {
        fn send(&mut self, datagram: &[u8]) -> io::Result<()> {
            let mut st = self.state.borrow_mut();
            for m in genl::messages(datagram) {
                let mut out = Vec::new();
                let errno = if m.kind == genl::GENL_ID_CTRL {
                    if st.present {
                        out = Reply::new(genl::GENL_ID_CTRL, m.seq, PORT, 1)
                            .u16(genl::CTRL_ATTR_FAMILY_ID, FAMILY_ID)
                            .finish();
                        0
                    } else {
                        2
                    }
                } else if m.kind != FAMILY_ID {
                    2
                } else if m.cmd() == Some(cmd::GET_STATUS) {
                    out = st.status(m.seq);
                    0
                } else if m.cmd() == Some(cmd::GET_STATS) {
                    out = Reply::new(FAMILY_ID, m.seq, PORT, cmd::GET_STATS)
                        .bytes(attr::STATS, &[0; 4 * super::STAT_NAMES.len()])
                        .finish();
                    0
                } else {
                    let result = st.run(&m);
                    st.journal.push((m.cmd().unwrap_or(0), result));
                    result.err().map_or(0, Refusal::errno)
                };
                out.extend_from_slice(&Reply::status(m.seq, PORT, errno));
                self.out.push_back(out);
            }
            Ok(())
        }

        fn receive(&mut self) -> io::Result<Vec<u8>> {
            self.out.pop_front().ok_or_else(|| io::ErrorKind::WouldBlock.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sim::{Kernel, State};
    use super::*;

    const MAC: [u8; 6] = [0x00, 0x00, 0x5e, 0x00, 0x53, 0x01];

    fn client(state: State) -> (Client<Kernel>, std::rc::Rc<std::cell::RefCell<State>>) {
        let kernel = Kernel::new(state);
        let shared = kernel.state.clone();
        (Client::connect(kernel).unwrap(), shared)
    }

    fn refused<T: std::fmt::Debug>(r: Result<T, Error>) -> Refusal {
        match r {
            Err(Error::Refused(r)) => r,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_kernel_without_the_driver_is_reported() {
        let kernel = Kernel::new(State { present: false, ..State::default() });
        assert!(Client::connect(kernel).is_err());
    }

    #[test]
    fn the_status_can_be_read_without_a_session() {
        let (mut c, _) = client(State::default());
        let st = c.status().unwrap();
        assert!(st.up && st.link && st.dark());
        assert!(!st.tx_built && !st.tx_allowed && st.session == 0);
        assert_eq!(c.stats().unwrap().len(), STAT_NAMES.len());
    }

    #[test]
    fn what_depends_on_the_board_is_reported_apart() {
        let (mut c, _) = client(State::default());
        let st = c.status().unwrap();
        // Closed gates say nothing of the four that hold nothing alone.
        assert!(st.dark() && st.board_gates == 0xf);
        assert_eq!((st.module, st.detector), (Module::HeldOff, Detector::Watching));
        assert!(GATE_NAMES.iter().take(4).all(|g| st.board_gates & (1 << g.0) != 0));
        assert_eq!(Module::parse(3), Module::Cut);
        assert_eq!(Detector::parse(1), Detector::Unusable);
    }

    #[test]
    fn errno_values_map_both_ways() {
        for r in [
            Refusal::NotBuilt,
            Refusal::Board,
            Refusal::NoSession,
            Refusal::Busy,
            Refusal::Locked,
            Refusal::WrongUnit,
            Refusal::Tripped,
            Refusal::NoLink,
            Refusal::State,
            Refusal::Invalid,
            Refusal::Hardware,
            Refusal::Other(12),
        ] {
            assert_eq!(Refusal::from_errno(r.errno()), r);
            assert!(!r.to_string().is_empty());
        }
    }

    #[test]
    fn a_listen_only_kernel_refuses_everything_that_opens() {
        let (mut c, shared) = client(State { tx_allowed: true, ..State::default() });
        assert_eq!(refused(c.set_registration(0, true)), Refusal::NoSession);
        assert_eq!(refused(c.open(None, Some(MAC))), Refusal::NotBuilt);
        c.open(None, None).unwrap();
        assert_eq!(refused(c.set_registration(0, true)), Refusal::NotBuilt);
        assert_eq!(refused(c.set_laser(true)), Refusal::NotBuilt);
        assert_eq!(refused(c.set_traffic(0, true)), Refusal::NotBuilt);
        c.set_laser(false).unwrap();
        c.set_registration(0, false).unwrap();
        // Nothing of the upstream path either; the decoder of the receiver
        // can be switched.
        assert_eq!(refused(c.set_fec(Some(true), None)), Refusal::NotBuilt);
        assert_eq!(refused(c.set_report_thresholds(0, &[1])), Refusal::NotBuilt);
        c.set_fec(Some(false), Some(false)).unwrap();
        assert!(!c.status().unwrap().fec_down);
        assert!(shared.borrow().dark() && !shared.borrow().lit);
    }

    #[test]
    fn fec_and_report_thresholds_belong_to_a_registered_link() {
        let (mut c, shared) = client(State { tx_built: true, tx_allowed: true, ..State::default() });
        assert_eq!(refused(c.set_fec(Some(true), None)), Refusal::NoSession);
        c.open(Some(1000), Some(MAC)).unwrap();
        assert_eq!(refused(c.set_fec(Some(true), None)), Refusal::State);
        assert_eq!(refused(c.set_report_thresholds(0, &[1])), Refusal::State);
        assert_eq!(refused(c.set_fec(None, None)), Refusal::Invalid);
        c.set_registration(0, true).unwrap();
        shared.borrow_mut().advance(100);
        c.set_fec(Some(true), Some(true)).unwrap();
        let st = c.status().unwrap();
        assert!(st.fec_up && st.fec_down && st.up_queues == 8);
        assert_eq!(refused(c.set_report_thresholds(0, &[])), Refusal::Invalid);
        assert_eq!(refused(c.set_report_thresholds(0, &[1, 2, 3, 4, 5])), Refusal::Invalid);
        assert_eq!(refused(c.set_report_thresholds(1, &[1])), Refusal::State);
        c.set_report_thresholds(0, &[0x1234, 0x00ff]).unwrap();
        assert_eq!(shared.borrow().thresholds, [0x1234, 0x00ff, 0x8000, 0x8000]);
        // The end of the session takes both back.
        c.close().unwrap();
        let st = c.status().unwrap();
        assert!(!st.fec_up && st.fec_down);
        assert_eq!(shared.borrow().thresholds, [0x8000; 4]);
    }

    /// A minimal Event Notification OAMPDU with the Dying Gasp flag.
    fn gasp(len: usize) -> Vec<u8> {
        let mut f = vec![0u8; len.max(18)];
        f[..6].copy_from_slice(&[0x01, 0x80, 0xc2, 0x00, 0x00, 0x02]);
        f[6..12].copy_from_slice(&MAC);
        f[12..18].copy_from_slice(&[0x88, 0x09, 0x03, 0x00, 0x06, 0x01]);
        f.truncate(len);
        f
    }

    #[test]
    fn the_dying_gasp_frame_is_checked_and_held_for_the_session() {
        let (mut c, shared) = client(State::default());
        assert_eq!(refused(c.set_dying_gasp(0, Some(&gasp(60)))), Refusal::NoSession);
        // A configuring session is enough: the frame is only held.
        c.open(Some(1000), None).unwrap();
        assert_eq!(refused(c.set_dying_gasp(0, Some(&gasp(17)))), Refusal::Invalid);
        assert_eq!(refused(c.set_dying_gasp(0, Some(&gasp(65)))), Refusal::Invalid);
        assert_eq!(refused(c.set_dying_gasp(1, Some(&gasp(60)))), Refusal::Invalid);
        let mut other = gasp(60);
        other[0] = 0x00;
        assert_eq!(refused(c.set_dying_gasp(0, Some(&other))), Refusal::Invalid);
        let mut other = gasp(60);
        other[14] = 0x01;
        assert_eq!(refused(c.set_dying_gasp(0, Some(&other))), Refusal::Invalid);
        assert_eq!(shared.borrow().dying_gasp, None);
        // The shortest and the longest frames are taken whole.
        c.set_dying_gasp(0, Some(&gasp(18))).unwrap();
        c.set_dying_gasp(0, Some(&gasp(64))).unwrap();
        assert_eq!(shared.borrow().dying_gasp, Some(gasp(64)));
        c.set_dying_gasp(0, None).unwrap();
        assert_eq!(shared.borrow().dying_gasp, None);
        // The end of the session forgets it, as the death of its owner does.
        c.set_dying_gasp(0, Some(&gasp(60))).unwrap();
        c.close().unwrap();
        assert_eq!(shared.borrow().dying_gasp, None);
        c.open(Some(1000), None).unwrap();
        c.set_dying_gasp(0, Some(&gasp(60))).unwrap();
        drop(c);
        assert_eq!(shared.borrow().dying_gasp, None);
    }

    #[test]
    fn an_older_driver_does_not_know_the_dying_gasp() {
        let (mut c, shared) = client(State { dying_gasp_command: false, ..State::default() });
        c.open(Some(1000), None).unwrap();
        assert_eq!(refused(c.set_dying_gasp(0, Some(&gasp(60)))), Refusal::NotBuilt);
        assert_eq!(refused(c.set_dying_gasp(0, None)), Refusal::NotBuilt);
        assert_eq!(shared.borrow().dying_gasp, None);
        // The session goes on.
        c.keepalive().unwrap();
    }

    #[test]
    fn the_unlock_must_name_the_unit() {
        let (mut c, shared) = client(State { tx_built: true, tx_allowed: true, ..State::default() });
        assert_eq!(refused(c.open(None, Some([2, 0, 0, 0, 0, 1]))), Refusal::WrongUnit);
        assert_eq!(c.status().unwrap().session, 0);
        assert_eq!(refused(c.open(Some(100), None)), Refusal::Invalid);
        c.open(Some(1000), None).unwrap();
        assert_eq!(refused(c.set_registration(0, true)), Refusal::Locked);
        c.open(Some(1000), Some(MAC)).unwrap();
        c.set_registration(0, true).unwrap();
        shared.borrow_mut().advance(100);
        let st = c.status().unwrap();
        assert!(st.unlocked && st.armed && st.laser && st.registered && st.llid == 0x1234);
        c.set_key(0, 1, &[7; 16]).unwrap();
        c.set_encryption(0, true).unwrap();
        c.set_traffic(0, true).unwrap();
        assert_eq!(shared.borrow().keys, [(0, 1, [7; 16])]);
        c.close().unwrap();
        assert!(shared.borrow().dark() && shared.borrow().keys.is_empty());
    }

    #[test]
    fn silence_and_death_both_end_dark() {
        let (mut c, shared) = client(State { tx_built: true, tx_allowed: true, ..State::default() });
        c.open(Some(1000), Some(MAC)).unwrap();
        c.set_registration(0, true).unwrap();
        shared.borrow_mut().advance(900);
        c.keepalive().unwrap();
        shared.borrow_mut().advance(900);
        assert!(c.status().unwrap().registered);
        shared.borrow_mut().advance(101);
        assert!(shared.borrow().dark());
        assert_eq!(refused(c.keepalive()), Refusal::NoSession);

        c.open(Some(1000), Some(MAC)).unwrap();
        c.set_registration(0, true).unwrap();
        drop(c);
        assert!(shared.borrow().dark() && shared.borrow().session.is_none());
    }
}
