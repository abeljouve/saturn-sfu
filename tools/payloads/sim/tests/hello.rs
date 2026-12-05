mod common;
use taroko_sim::*;

#[test]
fn hello_returns_to_uboot() {
    let (addr, img) = common::image("hello");
    assert_eq!(addr, 0xa200_0000);
    let r = run(&img, addr, &["one", "two"], Config::default());
    let text = r.text();
    println!("{text}");
    assert_eq!(r.stop, Stop::Returned(0x600d), "{text}");
    assert!(text.contains("hello from the payload at a2000000"));
    assert!(text.contains("arguments: 2"));
    assert!(text.contains("1: two"));
    assert!(text.contains("Status 0x10400000"));
    assert!(r.regs_ok, "U-Boot registers not restored");
    assert!(r.vectors_restored);
    assert!(r.forbidden.is_empty(), "{:x?}", r.forbidden);
    assert_eq!(r.status_after, UBOOT_STATUS);
    common::save_histogram("hello", &r);
}
