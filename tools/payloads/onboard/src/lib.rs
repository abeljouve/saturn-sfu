//! Payloads for the CA8271A: bare-metal programs started from the U-Boot
//! prompt, and a static Linux program for the vendor system.
//!
//! The code only uses the instruction set of the vendor firmware (MIPS I,
//! `movn`/`movz`, and coprocessor 0 moves), except the instructions under
//! test of [`isa`], which live in their own section. `sfu-payload isa`
//! checks every image.

#![no_std]
#![feature(asm_experimental_arch)]

pub mod isa;
pub mod out;
pub mod regs;

#[cfg(feature = "bare")]
pub mod bare;

#[cfg(feature = "user")]
pub mod user;
