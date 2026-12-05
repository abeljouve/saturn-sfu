//! Static hello for the Taroko target: prints the kernel it runs on and
//! checks that a second thread gets its own thread-local storage.

use std::cell::Cell;

thread_local!(static ID: Cell<u32> = const { Cell::new(1) });

fn main() {
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let other = std::thread::spawn(|| {
        ID.set(2);
        ID.get()
    })
    .join()
    .unwrap();
    println!(
        "hello from Rust on {} {} (Linux {}), thread-local {} / {}",
        std::env::consts::ARCH,
        std::env::consts::OS,
        release.trim(),
        ID.get(),
        other
    );
}
