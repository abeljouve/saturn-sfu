//! One linker script per image.

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    for name in ["stub", "probe"] {
        println!("cargo:rustc-link-arg-bin={name}=-T{dir}/{name}.ld");
        println!("cargo:rustc-link-arg-bin={name}=--no-check-sections");
        println!("cargo:rerun-if-changed={name}.ld");
    }
}
