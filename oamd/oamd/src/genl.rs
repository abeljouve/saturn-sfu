//! Generic netlink messages: just enough to talk to one kernel family.
//!
//! Pure functions of bytes, in the byte order of the machine as netlink
//! wants. The socket is elsewhere ([`crate::epon`]).

/// `NLMSG_ERROR`: an acknowledgment (error 0) or the errno of a request.
pub const NLMSG_ERROR: u16 = 2;
/// The controller family, which resolves family names.
pub const GENL_ID_CTRL: u16 = 16;
pub const CTRL_CMD_GETFAMILY: u8 = 3;
pub const CTRL_ATTR_FAMILY_ID: u16 = 1;
pub const CTRL_ATTR_FAMILY_NAME: u16 = 2;

const NLM_F_REQUEST: u16 = 1;
const NLM_F_ACK: u16 = 4;
const NLMSG_HDRLEN: usize = 16;
const GENL_HDRLEN: usize = 4;
const NLA_HDRLEN: usize = 4;
/// Flags a kernel may set in an attribute type.
const NLA_TYPE_MASK: u16 = 0x3fff;

fn align(n: usize) -> usize {
    (n + 3) & !3
}

/// A request under construction.
#[derive(Clone, Debug)]
pub struct Request {
    buf: Vec<u8>,
}

impl Request {
    /// A request for command `cmd` of `family`, to be acknowledged.
    pub fn new(family: u16, seq: u32, cmd: u8, version: u8) -> Self {
        let mut buf = Vec::with_capacity(64);
        buf.extend_from_slice(&0u32.to_ne_bytes());
        buf.extend_from_slice(&family.to_ne_bytes());
        buf.extend_from_slice(&(NLM_F_REQUEST | NLM_F_ACK).to_ne_bytes());
        buf.extend_from_slice(&seq.to_ne_bytes());
        buf.extend_from_slice(&0u32.to_ne_bytes());
        buf.extend_from_slice(&[cmd, version, 0, 0]);
        Self { buf }
    }

    pub fn bytes(mut self, kind: u16, payload: &[u8]) -> Self {
        let len = (NLA_HDRLEN + payload.len()) as u16;
        self.buf.extend_from_slice(&len.to_ne_bytes());
        self.buf.extend_from_slice(&kind.to_ne_bytes());
        self.buf.extend_from_slice(payload);
        self.buf.resize(align(self.buf.len()), 0);
        self
    }

    pub fn u8(self, kind: u16, value: u8) -> Self {
        self.bytes(kind, &[value])
    }

    pub fn u32(self, kind: u16, value: u32) -> Self {
        self.bytes(kind, &value.to_ne_bytes())
    }

    /// The datagram to send.
    pub fn finish(mut self) -> Vec<u8> {
        let len = self.buf.len() as u32;
        self.buf[..4].copy_from_slice(&len.to_ne_bytes());
        self.buf
    }
}

/// One message of a received datagram.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Message<'a> {
    pub kind: u16,
    pub seq: u32,
    /// The sender of the request, as the kernel saw it.
    pub port: u32,
    /// What follows the netlink header.
    pub payload: &'a [u8],
}

impl<'a> Message<'a> {
    /// The errno of an `NLMSG_ERROR` message: 0 for an acknowledgment.
    pub fn error(&self) -> Option<i32> {
        if self.kind != NLMSG_ERROR {
            return None;
        }
        Some(-i32::from_ne_bytes(self.payload.get(..4)?.try_into().ok()?))
    }

    /// The command of a generic netlink message.
    pub fn cmd(&self) -> Option<u8> {
        self.payload.first().copied()
    }

    /// The attributes of a generic netlink message.
    pub fn attrs(&self) -> Attrs<'a> {
        Attrs { rest: self.payload.get(GENL_HDRLEN..).unwrap_or(&[]) }
    }

    /// The payload of the first attribute of type `kind`.
    pub fn attr(&self, kind: u16) -> Option<&'a [u8]> {
        self.attrs().find(|a| a.0 == kind).map(|a| a.1)
    }

    pub fn attr_u8(&self, kind: u16) -> Option<u8> {
        self.attr(kind)?.first().copied()
    }

    pub fn attr_u16(&self, kind: u16) -> Option<u16> {
        Some(u16::from_ne_bytes(self.attr(kind)?.get(..2)?.try_into().ok()?))
    }

    pub fn attr_u32(&self, kind: u16) -> Option<u32> {
        Some(u32::from_ne_bytes(self.attr(kind)?.get(..4)?.try_into().ok()?))
    }
}

/// The messages of a datagram. Stops at the first malformed one.
#[derive(Clone, Debug)]
pub struct Messages<'a> {
    rest: &'a [u8],
}

pub fn messages(datagram: &[u8]) -> Messages<'_> {
    Messages { rest: datagram }
}

impl<'a> Iterator for Messages<'a> {
    type Item = Message<'a>;

    fn next(&mut self) -> Option<Message<'a>> {
        let header = self.rest.get(..NLMSG_HDRLEN)?;
        let len = u32::from_ne_bytes(header[..4].try_into().ok()?) as usize;
        if len < NLMSG_HDRLEN || len > self.rest.len() {
            self.rest = &[];
            return None;
        }
        let message = Message {
            kind: u16::from_ne_bytes(header[4..6].try_into().ok()?),
            seq: u32::from_ne_bytes(header[8..12].try_into().ok()?),
            port: u32::from_ne_bytes(header[12..16].try_into().ok()?),
            payload: &self.rest[NLMSG_HDRLEN..len],
        };
        self.rest = self.rest.get(align(len)..).unwrap_or(&[]);
        Some(message)
    }
}

/// The attributes of a message, as (type, payload).
#[derive(Clone, Debug)]
pub struct Attrs<'a> {
    rest: &'a [u8],
}

impl<'a> Iterator for Attrs<'a> {
    type Item = (u16, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let header = self.rest.get(..NLA_HDRLEN)?;
        let len = u16::from_ne_bytes(header[..2].try_into().ok()?) as usize;
        let kind = u16::from_ne_bytes(header[2..4].try_into().ok()?) & NLA_TYPE_MASK;
        if len < NLA_HDRLEN || len > self.rest.len() {
            self.rest = &[];
            return None;
        }
        let payload = &self.rest[NLA_HDRLEN..len];
        self.rest = self.rest.get(align(len)..).unwrap_or(&[]);
        Some((kind, payload))
    }
}

/// A reply under construction: what a kernel, or its stand-in, sends back.
#[derive(Clone, Debug)]
pub struct Reply {
    buf: Vec<u8>,
}

impl Reply {
    /// A message of `family` answering request `seq` of `port`.
    pub fn new(family: u16, seq: u32, port: u32, cmd: u8) -> Self {
        let mut buf = Vec::with_capacity(128);
        buf.extend_from_slice(&0u32.to_ne_bytes());
        buf.extend_from_slice(&family.to_ne_bytes());
        buf.extend_from_slice(&0u16.to_ne_bytes());
        buf.extend_from_slice(&seq.to_ne_bytes());
        buf.extend_from_slice(&port.to_ne_bytes());
        buf.extend_from_slice(&[cmd, 1, 0, 0]);
        Self { buf }
    }

    /// The status of request `seq`: 0 acknowledges it.
    pub fn status(seq: u32, port: u32, errno: i32) -> Vec<u8> {
        let mut buf = Vec::with_capacity(36);
        buf.extend_from_slice(&36u32.to_ne_bytes());
        buf.extend_from_slice(&NLMSG_ERROR.to_ne_bytes());
        buf.extend_from_slice(&0u16.to_ne_bytes());
        buf.extend_from_slice(&seq.to_ne_bytes());
        buf.extend_from_slice(&port.to_ne_bytes());
        buf.extend_from_slice(&(-errno).to_ne_bytes());
        // The header of the request it answers.
        buf.extend_from_slice(&[0; 16]);
        buf
    }

    pub fn bytes(mut self, kind: u16, payload: &[u8]) -> Self {
        let len = (NLA_HDRLEN + payload.len()) as u16;
        self.buf.extend_from_slice(&len.to_ne_bytes());
        self.buf.extend_from_slice(&kind.to_ne_bytes());
        self.buf.extend_from_slice(payload);
        self.buf.resize(align(self.buf.len()), 0);
        self
    }

    pub fn u8(self, kind: u16, value: u8) -> Self {
        self.bytes(kind, &[value])
    }

    pub fn u16(self, kind: u16, value: u16) -> Self {
        self.bytes(kind, &value.to_ne_bytes())
    }

    pub fn u32(self, kind: u16, value: u32) -> Self {
        self.bytes(kind, &value.to_ne_bytes())
    }

    pub fn finish(mut self) -> Vec<u8> {
        let len = self.buf.len() as u32;
        self.buf[..4].copy_from_slice(&len.to_ne_bytes());
        self.buf
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_laid_out_as_netlink_wants() {
        let d = Request::new(0x1c, 7, 3, 1).u8(20, 0).bytes(19, &[1, 2, 3, 4, 5, 6]).u32(18, 3000).finish();
        assert_eq!(d.len(), 16 + 4 + 8 + 12 + 8);
        assert_eq!(u32::from_ne_bytes(d[..4].try_into().unwrap()) as usize, d.len());
        assert_eq!(u16::from_ne_bytes(d[4..6].try_into().unwrap()), 0x1c);
        assert_eq!(u16::from_ne_bytes(d[6..8].try_into().unwrap()), 5);
        assert_eq!(&d[16..20], &[3, 1, 0, 0]);
        // A one-byte attribute, padded.
        assert_eq!(u16::from_ne_bytes(d[20..22].try_into().unwrap()), 5);
        assert_eq!(u16::from_ne_bytes(d[22..24].try_into().unwrap()), 20);
        assert_eq!(&d[24..28], &[0; 4]);
        let m = messages(&d).next().unwrap();
        assert_eq!((m.kind, m.seq, m.cmd()), (0x1c, 7, Some(3)));
        assert_eq!(m.attr_u8(20), Some(0));
        assert_eq!(m.attr(19), Some(&[1, 2, 3, 4, 5, 6][..]));
        assert_eq!(m.attr_u32(18), Some(3000));
        assert_eq!(m.attr(1), None);
    }

    #[test]
    fn a_datagram_may_hold_a_reply_and_its_acknowledgment() {
        let mut d = Reply::new(0x1c, 9, 42, 1).u8(1, 1).u16(12, 0x1234).u32(4, 0x9c00).finish();
        d.extend_from_slice(&Reply::status(9, 42, 0));
        let all: Vec<_> = messages(&d).collect();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].attr_u16(12), Some(0x1234));
        assert_eq!(all[0].error(), None);
        assert_eq!(all[1].error(), Some(0));
        assert_eq!(messages(&Reply::status(1, 1, 16)).next().unwrap().error(), Some(16));
    }

    #[test]
    fn malformed_input_ends_the_iteration() {
        let d = Reply::new(0x1c, 9, 42, 1).u32(4, 1).finish();
        for cut in 0..d.len() {
            // Never panics, never yields a message longer than the input.
            for m in messages(&d[..cut]) {
                let _ = m.attrs().count();
            }
        }
        let mut bad = d.clone();
        bad[20] = 200; // attribute longer than the message
        assert_eq!(messages(&bad).next().unwrap().attrs().count(), 0);
        bad[0] = 3; // message shorter than its header
        assert_eq!(messages(&bad).count(), 0);
    }
}
