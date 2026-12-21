//! DDR3 of this board: one 2 Gbit x16 chip on a 16-bit bus, 800 MHz.
//!
//! The register sequence is not written yet: this stage stops here unless
//! it is built with the `assume-ddr` feature, for emulators where the DDR is
//! simply present.

pub fn init() -> Result<(), &'static str> {
    if cfg!(feature = "assume-ddr") {
        crate::console::println!("DDR: assumed present (emulation build)");
        Ok(())
    } else {
        Err("initialisation not written yet")
    }
}
