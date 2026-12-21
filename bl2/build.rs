//! Linker script: the image at 0x98055000, where the boot ROM loads it, or
//! at 0x98000000 for the `sram-load` build, sent over the console to a
//! serial loader that runs at 0x98055000.
fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let out = std::env::var("OUT_DIR").unwrap();
    let origin = if std::env::var_os("CARGO_FEATURE_SRAM_LOAD").is_some() {
        "0x98000000"
    } else {
        "0x98055000"
    };
    let script = std::fs::read_to_string(format!("{dir}/bl2.ld")).unwrap();
    let script = script.replace("ORIGIN = 0x98055000", &format!("ORIGIN = {origin}"));
    std::fs::write(format!("{out}/bl2.ld"), script).unwrap();
    println!("cargo:rustc-link-arg-bin=bl2=-T{out}/bl2.ld");
    println!("cargo:rerun-if-changed=bl2.ld");
}
