//! The ONU side of the OAM dialogue with an OLT.
//!
//! [`Onu`] is a state machine: frames and time go in, frames to send and
//! [`Event`]s come out, and whatever the OLT asks of the hardware is carried
//! out through the [`Platform`] trait. Nothing here opens a socket or reads a
//! clock, so a whole registration is tested on any host against
//! [`sim::SimPlatform`].
//!
//! Two permissions, both off by default, bound what an [`Onu`] may do:
//!
//! - without the *transmit* permission it never returns a frame to send and
//!   never changes the hardware: it only describes what it hears;
//! - without the *laser* permission it never arms MPCP registration and never
//!   turns the transmitter on, and it forces both off when it starts.
//!
//! - [`platform`]: what the state machine needs from the hardware.
//! - [`classifier`]: Port Ingress Rules checked and translated for a
//!   classifier.
//! - [`config`]: identity, policy and permissions.
//! - [`event`]: what happened, for logs and tests.
//! - [`heard`]: what the OLT broadcasts, described for a log.
//! - [`onu`]: the state machine.
//! - [`sim`]: a simulated hardware.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod classifier;
pub mod config;
pub mod event;
pub mod heard;
pub mod onu;
pub mod platform;
pub mod sim;

pub use config::{Config, FileTransferPolicy, Permissions, Policy, ResetPolicy, UnhandledSet};
pub use event::Event;
pub use heard::Broadcasts;
pub use onu::{Onu, Output};
pub use platform::{EncryptionMode, Key, Laser, MpcpStatus, OpticalMonitor, Platform, PlatformError};
