fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg-bin=bl2=-T{dir}/bl2.ld");
    println!("cargo:rerun-if-changed=bl2.ld");
}
