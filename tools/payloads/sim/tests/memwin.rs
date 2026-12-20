mod common;
use taroko_sim::*;

/// Word stored at physical `a` in the pages the tests fill: distinct per
/// address, never zero.
fn word(a: u32) -> u32 {
    a.wrapping_mul(0x9e37_79b1) ^ 0x00c0_ffee
}

fn page(a: u32) -> (u32, Vec<u8>) {
    (a, (0..0x400u32).flat_map(|k| word(a + 4 * k).to_le_bytes()).collect())
}

const AT: u32 = 0x0600_0000;
const AT_WORD: u32 = 0x1234_5678;
/// TLB found at entry: a page of the program's first choice held by entry 5,
/// a few other entries, entry 63 (the one borrowed) as the R3000 flush of
/// Linux leaves it.
fn tlb() -> Vec<(u32, u32)> {
    let mut t = vec![(0u32, 0u32); 64];
    t[5] = (0x7f00_0040, 0x0012_3200);
    t[6] = (0x0001_0000, 0x0045_6000);
    t[63] = (0x8003_f000, 0);
    t
}

/// The DRAM aliased at 0x20000000; at 0x30000000 the DRAM with address bit
/// 11 flipped, except 0x38000000-0x38ffffff, which raises bus errors;
/// nothing above 0x40000000.
fn config() -> Config {
    let mut init: Vec<(u32, Vec<u8>)> = (0..16u32).map(|k| page(k << 24)).collect();
    init.push(page(AT + 0x1000));
    init.push((AT, AT_WORD.to_le_bytes().to_vec()));
    Config {
        ticks_per_char: 20,
        windows: vec![
            (0x3800_0000, 0x3900_0000, Window::BusError),
            (0x2000_0000, 0x3000_0000, Window::Dram { base: 0, xor: 0 }),
            (0x3000_0000, 0x4000_0000, Window::Dram { base: 0, xor: 0x800 }),
        ],
        tlb: tlb(),
        dram_init: init,
        log_dram_stores: true,
        read_back: vec![AT],
        ..Config::default()
    }
}

/// Every DRAM store lies in the RAM vectors, the program's slot, the U-Boot
/// stack below its pointer, or the given words.
fn stores_confined(r: &Run, extra: &[u32]) {
    let sp = UBOOT_SP & 0x1fff_ffff;
    for &(a, n) in &r.dram_stores {
        let ok = a + n <= 0x200
            || (0x0200_0000..0x0201_0000).contains(&a)
            || (sp - 0x1_0000..sp).contains(&a)
            || extra.contains(&a);
        assert!(ok, "store of {n} bytes at {a:#x}");
    }
}

fn restored(r: &Run) {
    assert!(r.regs_ok, "U-Boot registers not restored");
    assert!(r.vectors_restored);
    assert_eq!(r.status_after, UBOOT_STATUS);
    assert!(r.forbidden.is_empty(), "{:x?}", r.forbidden);
    assert_eq!(r.tlb, tlb(), "TLB not restored");
    assert_eq!((r.index, r.entryhi, r.entrylo, r.context, r.epc), (0, 0, 0, 0, 0), "CP0 not restored");
    assert_eq!(r.mapped_cached, 0, "access through a cacheable mapping");
}

#[test]
fn memwin_read_only_scan() {
    let (addr, img) = common::image("memwin");
    assert_eq!(addr, 0xa200_0000);
    let r = run(&img, addr, &[], config());
    let t = r.text();
    println!("{t}");
    assert_eq!(r.stop, Stop::Returned(0), "{t}");
    restored(&r);
    assert!(r.mapped_writes.is_empty(), "{:x?}", r.mapped_writes);
    assert!(r.mapped_reads > 100);
    stores_confined(&r, &[]);
    assert_eq!(r.read_back, vec![AT_WORD]);
    assert!(t.contains("self-test: entry 63 maps 7e000000 to 02000000 (EntryLo N V G): same words as KSEG1"), "{t}");
    assert!(t.contains("20000000-2f000000    16 point(s)  same words as the DDR"));
    assert!(t.contains("30000000-37000000     8 point(s)  the DDR words at the address modulo 256 MiB xor 00000800"));
    assert!(t.contains("38000000-38000000     1 point(s)  exception DBE"));
    assert!(t.contains("39000000-3f000000     7 point(s)  the DDR words at the address modulo 256 MiB xor 00000800"));
    let l = t.lines().find(|l| l.starts_with("  31000000")).unwrap();
    let w: Vec<String> = (0..4).map(|k| format!("{:08x}", word(0x0100_0800 + 4 * k))).collect();
    assert!(l.contains(&w.join(" ")), "{l}");
    assert!(l.contains("; = ddr 01000800 (xor 00000800)"), "{l}");
    let l = t.lines().find(|l| l.starts_with("  38000000")).unwrap();
    assert!(l.contains("  38000000  word 0: fault DBE cause=0000001c"), "{l}");
    assert!(t.contains("TLB entry 63 written back (8003f000 00000000): read back equal"));
    assert!(!t.contains("alias test"));
}

#[test]
fn memwin_write_tests() {
    let (addr, img) = common::image("memwin");
    let r = run(&img, addr, &["write"], config());
    let t = r.text();
    println!("{t}");
    assert_eq!(r.stop, Stop::Returned(0), "{t}");
    restored(&r);
    assert_eq!(r.read_back, vec![AT_WORD], "DDR word not restored");
    stores_confined(&r, &[AT]);
    // Stores through the TLB: the pattern, then the original word, both at
    // the alias of the test word.
    assert_eq!(r.mapped_writes, vec![(0x2600_0000, AT_WORD ^ 0xa5a5_5a5a), (0x2600_0000, AT_WORD)]);
    assert!(t.contains("KSEG1 reads 12345678, alias reads 12345678"), "{t}");
    assert!(t.contains(&format!("KSEG1 write {:08x}, alias reads {:08x}: same memory", AT_WORD ^ 0x5a5a_a5a5, AT_WORD ^ 0x5a5a_a5a5)));
    assert!(t.contains(&format!("alias write {:08x}, KSEG1 reads {:08x}: same memory", AT_WORD ^ 0xa5a5_5a5a, AT_WORD ^ 0xa5a5_5a5a)));
    assert!(t.contains("restored 12345678 through the alias and KSEG1: KSEG1 reads 12345678, alias reads 12345678"));
    let hits: Vec<&str> = t.lines().filter(|l| l.contains("follows the patterns")).collect();
    assert_eq!(hits.len(), 1, "{t}");
    assert!(hits[0].starts_with("  36000800  ") && hits[0].ends_with("(xor 00000800)"), "{}", hits[0]);
    assert!(t.contains("26 candidate(s) unchanged by the patterns"), "{t}");
    common::save_histogram("memwin", &r);
}

#[test]
fn memwin_reports_faults_beyond_the_windows() {
    let (addr, img) = common::image("memwin");
    let r = run(&img, addr, &["from=3f000000", "to=7fffffff", "step=8000000", "words=2"], config());
    let t = r.text();
    assert_eq!(r.stop, Stop::Returned(0), "{t}");
    restored(&r);
    assert!(t.contains("3f000000-3f000000     1 point(s)  the DDR words at the address modulo 256 MiB xor 00000800"), "{t}");
    assert!(t.contains("47000000-7f000000     8 point(s)  exception DBE"), "{t}");
}

#[test]
fn memwin_refuses_unsafe_arguments() {
    let (addr, img) = common::image("memwin");
    for args in [&["write", "at=1000000"][..], &["at=a0000000"], &["from=1c000000"], &["to=80000000"], &["step=0"], &["bogus"]] {
        let r = run(&img, addr, args, config());
        assert_eq!(r.stop, Stop::Returned(0xdead_0300), "{args:?}");
        assert!(r.mapped_reads == 0 && r.mapped_writes.is_empty());
        assert!(r.text().contains("usage:"));
    }
}

#[test]
fn memwin_stops_on_the_mips32_exception_model() {
    let (addr, img) = common::image("memwin");
    let r = run(&img, addr, &[], Config { isa: IsaModel::Mips32r2, ..config() });
    let t = r.text();
    assert_eq!(r.stop, Stop::Returned(0xdead_0301), "{t}");
    assert!(r.regs_ok && r.vectors_restored);
    assert_eq!(r.mapped_reads, 0);
    assert!(t.contains("not the R3000 exception model"));
}
