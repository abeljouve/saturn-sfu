//! Host side of the payloads.
//!
//! - [`isa`]: instruction decoder, histograms, instruction-set and store checks.
//! - [`dumprx`]: rebuilds memory ranges from the output of the `dump` payload.
//! - [`netrx`]: receiver of the network flash backup of `sfu-probe mtd`.
//! - [`xmodem`]: XMODEM-CRC sender for the U-Boot `loadx` command.

pub mod dumprx;
pub mod isa;
pub mod netrx;
pub mod xmodem;
