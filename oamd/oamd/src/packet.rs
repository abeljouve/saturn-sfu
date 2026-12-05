//! The packet socket OAMPDUs travel through, and the signals that stop the
//! daemon. The only module that calls into the C library.
#![allow(unsafe_code)]

use std::io;

/// Where the daemon's frames come from and go to.
pub trait FrameIo {
    /// Wait up to `timeout_ms` for a frame. Returns its length in `buf`, or
    /// `None` when the time ran out or a signal arrived first.
    fn receive(&mut self, buf: &mut [u8], timeout_ms: u64) -> io::Result<Option<usize>>;

    /// Send one frame, from its destination address, without FCS.
    fn send(&mut self, frame: &[u8]) -> io::Result<()>;
}

#[cfg(target_os = "linux")]
mod imp {
    use super::FrameIo;
    use std::ffi::CString;
    use std::io;
    use std::mem::size_of;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    /// EtherType of the slow protocols: the only frames the socket receives.
    const ETH_P_SLOW: u16 = 0x8809;

    /// A raw socket bound to one interface and to the slow-protocols
    /// EtherType.
    #[derive(Debug)]
    pub struct PacketSocket {
        fd: OwnedFd,
        group_error: Option<io::Error>,
    }

    fn check(rc: libc::c_int) -> io::Result<()> {
        if rc < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    impl PacketSocket {
        pub fn open(interface: &str) -> io::Result<Self> {
            let name = CString::new(interface)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "interface name with a NUL byte"))?;
            let protocol = ETH_P_SLOW.to_be();
            // SAFETY: a system call without pointer arguments.
            let raw = unsafe {
                libc::socket(libc::AF_PACKET, libc::SOCK_RAW | libc::SOCK_CLOEXEC, libc::c_int::from(protocol))
            };
            check(raw)?;
            // SAFETY: `raw` is a descriptor just opened, owned by nothing else.
            let fd = unsafe { OwnedFd::from_raw_fd(raw) };
            // SAFETY: `name` is a NUL-terminated string that outlives the call.
            let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
            if index == 0 {
                return Err(io::Error::last_os_error());
            }
            let index = libc::c_int::try_from(index)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "interface index out of range"))?;

            // SAFETY: `sockaddr_ll` is plain data, valid when zeroed.
            let mut addr: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
            addr.sll_family = libc::AF_PACKET as libc::c_ushort;
            addr.sll_protocol = protocol;
            addr.sll_ifindex = index;
            // SAFETY: `addr` is a valid `sockaddr_ll` of the length given.
            check(unsafe {
                libc::bind(
                    fd.as_raw_fd(),
                    (&raw const addr).cast::<libc::sockaddr>(),
                    size_of::<libc::sockaddr_ll>() as libc::socklen_t,
                )
            })?;

            // Ask the interface for the slow-protocols group address. A
            // refusal is kept, not returned: the socket still works on an
            // interface that does not filter group addresses.
            // SAFETY: `packet_mreq` is plain data, valid when zeroed.
            let mut group: libc::packet_mreq = unsafe { std::mem::zeroed() };
            group.mr_ifindex = index;
            group.mr_type = libc::PACKET_MR_MULTICAST as libc::c_ushort;
            group.mr_alen = 6;
            group.mr_address[..6].copy_from_slice(&[0x01, 0x80, 0xC2, 0x00, 0x00, 0x02]);
            // SAFETY: `group` is a valid `packet_mreq` of the length given.
            let group_error = check(unsafe {
                libc::setsockopt(
                    fd.as_raw_fd(),
                    libc::SOL_PACKET,
                    libc::PACKET_ADD_MEMBERSHIP,
                    (&raw const group).cast::<libc::c_void>(),
                    size_of::<libc::packet_mreq>() as libc::socklen_t,
                )
            })
            .err();
            Ok(Self { fd, group_error })
        }

        /// Why the interface could not be asked for the slow-protocols group
        /// address, if it could not.
        pub fn group_error(&self) -> Option<&io::Error> {
            self.group_error.as_ref()
        }
    }

    impl FrameIo for PacketSocket {
        fn receive(&mut self, buf: &mut [u8], timeout_ms: u64) -> io::Result<Option<usize>> {
            let mut poll = libc::pollfd { fd: self.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            let timeout = libc::c_int::try_from(timeout_ms).unwrap_or(libc::c_int::MAX);
            // SAFETY: `poll` is one valid `pollfd`.
            let ready = unsafe { libc::poll(&raw mut poll, 1, timeout) };
            if ready == 0 {
                return Ok(None);
            }
            let interrupted = |e: io::Error| match e.kind() {
                io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock => Ok(None),
                _ => Err(e),
            };
            if ready < 0 {
                return interrupted(io::Error::last_os_error());
            }
            // SAFETY: `sockaddr_ll` is plain data, valid when zeroed.
            let mut from: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
            let mut from_len = size_of::<libc::sockaddr_ll>() as libc::socklen_t;
            // SAFETY: `buf` is writable for `buf.len()` bytes; `from` and
            // `from_len` describe a valid address buffer.
            let n = unsafe {
                libc::recvfrom(
                    self.fd.as_raw_fd(),
                    buf.as_mut_ptr().cast::<libc::c_void>(),
                    buf.len(),
                    libc::MSG_DONTWAIT,
                    (&raw mut from).cast::<libc::sockaddr>(),
                    &raw mut from_len,
                )
            };
            if n < 0 {
                return interrupted(io::Error::last_os_error());
            }
            // The socket also sees what this host sends on the interface.
            if from.sll_pkttype == libc::PACKET_OUTGOING {
                return Ok(None);
            }
            Ok(Some(n as usize))
        }

        fn send(&mut self, frame: &[u8]) -> io::Result<()> {
            // SAFETY: `frame` is readable for `frame.len()` bytes.
            let n = unsafe { libc::send(self.fd.as_raw_fd(), frame.as_ptr().cast::<libc::c_void>(), frame.len(), 0) };
            if n < 0 {
                return Err(io::Error::last_os_error());
            }
            if n as usize != frame.len() {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "frame sent in part"));
            }
            Ok(())
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::FrameIo;
    use std::io;

    /// Packet sockets exist on Linux only: on another system the daemon can
    /// check a configuration and replay frames, not run.
    #[derive(Debug)]
    pub struct PacketSocket {
        _never: std::convert::Infallible,
    }

    impl PacketSocket {
        pub fn open(_interface: &str) -> io::Result<Self> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "packet sockets need Linux"))
        }

        pub fn group_error(&self) -> Option<&io::Error> {
            match self._never {}
        }
    }

    impl FrameIo for PacketSocket {
        fn receive(&mut self, _buf: &mut [u8], _timeout_ms: u64) -> io::Result<Option<usize>> {
            match self._never {}
        }

        fn send(&mut self, _frame: &[u8]) -> io::Result<()> {
            match self._never {}
        }
    }
}

pub use imp::PacketSocket;

/// Termination signals, turned into a flag the main loop reads.
pub mod signals {
    use std::sync::atomic::{AtomicBool, Ordering};

    static STOP: AtomicBool = AtomicBool::new(false);

    /// True once the daemon was asked to stop.
    pub fn stop_requested() -> bool {
        STOP.load(Ordering::SeqCst)
    }

    #[cfg(unix)]
    extern "C" fn on_signal(_signal: libc::c_int) {
        STOP.store(true, Ordering::SeqCst);
    }

    /// Catch the interrupt and termination signals.
    #[cfg(unix)]
    pub fn install() {
        let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
        // SAFETY: the handler only stores to an atomic, which is safe in a
        // signal handler.
        unsafe {
            libc::signal(libc::SIGINT, handler);
            libc::signal(libc::SIGTERM, handler);
        }
    }

    #[cfg(not(unix))]
    pub fn install() {}
}
