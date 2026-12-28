//! `oamd`: the OAM daemon of an EPON ONU.
//!
//! It answers the OLT's OAM on a packet socket: discovery, the DPoE
//! provisioning dialogue, the downstream key exchange, the operator's
//! private OAM. It starts listen-only; see [`daemon`] for the guards.
//!
//! - [`config`] reads the configuration file;
//! - [`daemon`] holds the guards and the main loop;
//! - [`packet`] is the packet socket, and the signals that stop the daemon;
//! - [`platform`] binds the state machine to the kernel's EPON MAC driver,
//!   or to a stand-in;
//! - [`epon`] is the control interface of that driver, over [`genl`];
//! - [`replay`] replays recorded frames;
//! - [`report`] tells the state of the line as JSON;
//! - [`log`] writes the log.

pub mod config;
pub mod daemon;
pub mod epon;
pub mod genl;
pub mod log;
pub mod packet;
pub mod platform;
pub mod replay;
pub mod report;
