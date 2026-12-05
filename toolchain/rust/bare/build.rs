// Pick the linker script: board RAM layout, or a user-space layout for the
// qemu-mipsel test build.
fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let script = if std::env::var_os("CARGO_FEATURE_LINUX_USER").is_some() {
        "link-linux-user.ld"
    } else {
        "link-ram.ld"
    };
    println!("cargo:rustc-link-arg=-T{dir}/{script}");
    println!("cargo:rerun-if-changed={script}");
}
