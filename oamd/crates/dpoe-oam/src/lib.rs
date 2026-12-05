//! Wire formats and state machines of the OAM channel of an EPON link.
//!
//! Everything here is a pure function of bytes and time: no socket, no
//! register, no clock. The crate builds without `std` (it needs `alloc`), so
//! the same code serves a Linux daemon, a bare-metal firmware and an OLT
//! simulator.
//!
//! - [`types`]: addresses and identifiers.
//! - [`pdu`]: the OAMPDU header (IEEE 802.3 clause 57).
//! - [`info`]: the TLVs of the Information OAMPDU.
//! - [`discovery`]: the OAM discovery state machine.
//! - [`dpoe`]: the DPoE extended OAM (organization-specific OAMPDUs under the
//!   DPoE OUI): variable containers, object contexts, the variable
//!   dictionary, Port Ingress Rules, queue configuration, key exchange and
//!   file transfer.
//! - [`operator`]: the framing of an operator's private OAM.
//! - [`module`]: the read of the optical module's memory, in the chip
//!   vendor's extended OAM.
//! - [`classify`]: what a received frame is.
//!
//! Both directions are implemented for every message, so that either end of
//! the link can be built and tested from this crate alone.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod classify;
pub mod discovery;
pub mod dpoe;
pub mod info;
pub mod module;
pub mod operator;
pub mod pdu;
pub mod types;

pub use classify::{Incoming, classify};
pub use types::{MacAddr, Oui};
