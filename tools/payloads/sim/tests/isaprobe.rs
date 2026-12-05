mod common;
use taroko_sim::*;

fn line<'a>(text: &'a str, name: &str) -> &'a str {
    text.lines().find(|l| l.starts_with(name)).unwrap_or_else(|| panic!("no line for {name}\n{text}"))
}

#[test]
fn isaprobe_on_the_taroko_model() {
    let (addr, img) = common::image("isaprobe");
    assert_eq!(addr, 0xa202_0000);
    let r = run(&img, addr, &[], Config::default());
    let t = r.text();
    println!("{t}");
    println!("{}", r.histogram());
    assert!(matches!(r.stop, Stop::Returned(_)), "{:?}", r.stop);
    assert!(r.regs_ok);
    assert!(r.vectors_restored);
    assert_eq!(r.status_after, UBOOT_STATUS);
    assert!(r.forbidden.is_empty(), "{:x?}", r.forbidden);
    assert!(t.contains("exception model: R3000"));
    assert!(line(&t, "break ").contains("  OK"));
    assert!(line(&t, "syscall ").contains("  OK"));
    assert!(line(&t, "rfe ").contains("0x0000003c  0x0000003c  OK"));
    assert!(line(&t, "movn ").ends_with("OK"));
    assert!(line(&t, "ll/sc ").contains("OK  (mem 42)"));
    assert!(line(&t, "load interlock").ends_with("OK"));
    assert!(line(&t, "lwl/lwr").ends_with("OK"));
    assert!(line(&t, "mul ").contains("RI"));
    assert!(line(&t, "beql").contains("RI"));
    assert!(line(&t, "teq ").contains("RI          0x00000000  Tr"));
    assert!(line(&t, "cfc1").contains("CpU"));
    assert!(line(&t, "mflxc0 $8 ").contains("OK?"));
    assert!(line(&t, "absr").contains("RI"));
    assert!(line(&t, "MIPS16").contains("AdEL"));
    assert!(t.contains("vectors and Status restored"));
    common::save_histogram("isaprobe", &r);
}

#[test]
fn isaprobe_on_a_mips32r2_core() {
    let (addr, img) = common::image("isaprobe");
    let cfg = Config { isa: IsaModel::Mips32r2, ..Config::default() };
    let r = run(&img, addr, &[], cfg);
    let t = r.text();
    println!("{t}");
    assert!(matches!(r.stop, Stop::Returned(_)), "{:?}", r.stop);
    assert!(r.regs_ok);
    assert!(r.vectors_restored);
    assert!(t.contains("exception model: MIPS32"));
    assert!(line(&t, "rfe ").contains("skipped"));
    for ok in ["mul ", "clz ", "madd ", "ext ", "wsbh ", "seb ", "rotr ", "beql", "bnel", "teq ", "teqi"] {
        assert!(line(&t, ok).contains("  OK"), "{ok}: {}", line(&t, ok));
    }
    assert!(line(&t, "mflxc0 $8 ").contains("RI"));
}
