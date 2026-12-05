mod common;
use taroko_sim::*;

#[test]
fn cpuinfo_on_the_taroko_model() {
    let (addr, img) = common::image("cpuinfo");
    assert_eq!(addr, 0xa201_0000);
    let cfg = Config { ticks_per_char: 200, ..Config::default() };
    let r = run(&img, addr, &[], cfg);
    let t = r.text();
    println!("{t}");
    println!("{}", r.histogram());
    assert_eq!(r.stop, Stop::Returned(0), "{t}");
    assert!(r.regs_ok);
    assert!(r.vectors_restored);
    assert_eq!(r.status_after, UBOOT_STATUS);
    assert!(r.forbidden.is_empty(), "{:x?}", r.forbidden);
    assert!(t.contains("$15 PRId      0x0000dc02"), "PRId");
    assert!(t.contains("$ 8 TLPTR        0x7f001000"), "TLPTR");
    assert!(t.contains("exception model: R3000"));
    assert!(t.contains("  64 entries (index wraps; entries restored)"), "TLB");
    assert!(r.tlb.iter().all(|&e| e == (0, 0)), "TLB not restored: {:x?}", r.tlb);
    assert_eq!(r.entryhi, 0, "EntryHi not restored");
    // Count rate: one tick per instruction, 200 ticks per character at
    // 115200 baud -> 2304 kHz.
    let rate = t.lines().find(|l| l.contains("Count rate")).unwrap();
    let khz: u32 = rate.split_whitespace().nth(2).unwrap().parse().unwrap();
    assert!((2280..=2330).contains(&khz), "{rate}");
    assert!(t.contains("cached loop of 3 instructions: 3.0"));
    assert!(t.contains("data cache no knee"));
    assert!(t.contains("JTAG_ID     0xbc100000  0x0a17c8f3"));
    assert!(t.contains("STRAP       0xbc100034  0x00008888"));
    let rom0 = u32::from_le_bytes([rom_byte(0), rom_byte(1), rom_byte(2), rom_byte(3)]);
    let l = t.lines().find(|l| l.starts_with("  boot ROM 0x1fc00000")).unwrap();
    assert!(l.ends_with(&format!("{:#010x}", rom0)), "ROM landmark: {l}");
    let l = t.lines().find(|l| l.starts_with("  boot SRAM 0x18055000")).unwrap();
    let w = 0x55000u32;
    let sram = u32::from_le_bytes([sram_byte(w), sram_byte(w + 1), sram_byte(w + 2), sram_byte(w + 3)]);
    assert!(l.ends_with(&format!("{sram:#010x}")), "SRAM landmark: {l}");
    assert!(t.lines().any(|l| l.starts_with("  chip revision") && l.ends_with("trap DBE")));
    common::save_histogram("cpuinfo", &r);
}

#[test]
fn cpuinfo_quick_on_a_mips32r2_core() {
    let (addr, img) = common::image("cpuinfo");
    let cfg = Config { isa: IsaModel::Mips32r2, ..Config::default() };
    let r = run(&img, addr, &["quick"], cfg);
    let t = r.text();
    assert_eq!(r.stop, Stop::Returned(0), "{t}");
    assert!(r.regs_ok && r.vectors_restored);
    assert!(t.contains("exception model: MIPS32"));
    assert!(t.contains("$ 8 TLPTR        trap RI"));
}
