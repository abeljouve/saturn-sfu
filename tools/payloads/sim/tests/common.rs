//! Helpers shared by the payload tests.

#![allow(dead_code)]

use std::path::PathBuf;

pub fn elf(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../onboard/target/mipsel-taroko-none/release")
        .join(name);
    std::fs::read(&p).unwrap_or_else(|_| panic!("{} missing: run ./build.sh first", p.display()))
}

pub fn image(name: &str) -> (u32, Vec<u8>) {
    taroko_sim::load_elf(&elf(name))
}

/// Writes the executed-instruction histogram of a run when `SFU_HIST_DIR`
/// is set (`build.sh` does).
pub fn save_histogram(name: &str, run: &taroko_sim::Run) {
    if let Some(dir) = std::env::var_os("SFU_HIST_DIR") {
        let p = std::path::Path::new(&dir).join(format!("{name}.executed.txt"));
        std::fs::write(p, format!("{name}, run in the simulator (Taroko model)\n{}", run.histogram())).unwrap();
    }
}
