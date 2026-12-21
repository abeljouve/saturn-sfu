//! `smpprobe` on the two-core model of the bench ([`Smp`]).
//!
//! What these tests establish: the program of each step runs to its end on
//! both cores and returns to U-Boot; the second core starts from the stub the
//! first core writes, at the reset vector entry 7 sends to the SRAM or to the
//! DRAM; every exchange through the mailbox in DRAM completes; the first core
//! gives up with the documented code when the second core does not answer;
//! and on every path the second core is back in reset, its translation unit,
//! the SRAM, the semaphores, the enables and the RAM vectors are as found,
//! and no store falls outside the documented list. What the silicon does at
//! each step (which vector, which pending bit, whether a link survives) is
//! what the program measures, not what these tests check: the bench answers
//! with its own assumptions.

mod common;
use taroko_sim::*;

const SLOT: u32 = 0xa200_0000;

fn config() -> Config {
    Config { ticks_per_char: 4, max_insns: 400_000_000, smp: Some(Smp::default()), ..Config::default() }
}

/// Physical addresses the program may store to by I/O, outside memory.
fn allowed_io(a: u32) -> bool {
    matches!(a, 0x1222_4158 | 0x1222_4148 | 0x1222_4150)
        || a == 0x1c10_0028
        || (0x1c10_1200..0x1c10_1210).contains(&a)
        || [0x1c10_0070, 0x1c10_00a4, 0x1c10_0078, 0x1c10_00ac, 0x1c10_007c, 0x1c10_00b0, 0x1c10_0080, 0x1c10_00b4]
            .contains(&a)
        || [0x1c10_01c4, 0x1c10_01c8].contains(&a)
        || (0x1c11_0000..0x1c11_00c0).contains(&a)
        || (0x1c11_00f8..0x1c11_0110).contains(&a)
        || [0x1222_4004, 0x1222_4008, 0x1222_400c, 0x1222_4010, 0x1222_4018].contains(&a)
}

fn go(args: &[&str], cfg: Config) -> Run {
    let (addr, img) = common::image("smpprobe");
    assert_eq!(addr, SLOT);
    let r = run(&img, addr, args, cfg);
    println!("{}", r.text());
    r
}

/// Everything the program changed is as it found it.
fn restored(r: &Run) {
    let t = r.text();
    assert!(r.regs_ok, "U-Boot registers not restored\n{t}");
    assert!(r.vectors_restored, "RAM vectors not restored");
    assert_eq!(r.status_after, UBOOT_STATUS);
    assert!(r.forbidden.is_empty(), "forbidden stores {:x?}", r.forbidden);
    assert!(r.tlb.iter().all(|&e| e == (0, 0)), "TLB of the first core not restored");
    let s = r.smp.as_ref().unwrap();
    assert_eq!(s.block_reset, 0x4f29_002f, "GLOBAL+0x28 not restored");
    assert_eq!(s.atu_entry7, ATU_RESET[7], "entry 7 not restored");
    assert_eq!(s.atu_en, 0x9f);
    assert!(s.sram_restored, "SRAM not restored");
    assert!(s.sem_free, "a semaphore left taken");
    assert_eq!(s.enables, [[0; 3]; 3], "enables not restored");
    for &(_, a, _) in &r.io_writes {
        assert!(allowed_io(a), "I/O store to {a:#x}");
    }
}

fn ok(args: &[&str]) -> Run {
    let r = go(args, config());
    let t = r.text();
    assert_eq!(r.stop, Stop::Returned(0), "{t}");
    assert!(t.contains("second core back in reset: GLOBAL+0x28 0x4f29002f, everything restored"), "{t}");
    restored(&r);
    let s = r.smp.as_ref().unwrap();
    assert_eq!(s.released, 1);
    assert!(s.core1_insns > 100);
    r
}

#[test]
fn usage() {
    for args in [&[][..], &["nope"], &["view", "at=1000"], &["sem", "sem=0"], &["sem", "sem=48"], &["llsc", "n=0"], &["boot", "x"]] {
        let r = go(args, config());
        assert_eq!(r.stop, Stop::Returned(0xdead_0500), "{args:?}");
        assert!(r.io_writes.iter().all(|w| w.1 == 0x1222_4158), "{args:?}");
        assert_eq!(r.smp.as_ref().unwrap().released, 0);
    }
}

#[test]
fn regs() {
    let r = go(&["regs"], config());
    let t = r.text();
    assert_eq!(r.stop, Stop::Returned(0), "{t}");
    assert!(t.contains("entry 7: 1fc0/fffe -> 4204"), "{t}");
    assert!(t.contains("entry 0: 1800/f800 -> 4000  enabled"), "{t}");
    restored(&r);
    let s = r.smp.as_ref().unwrap();
    assert_eq!(s.released, 0);
    // Only the read pulses of the translation unit and its reset bit.
    for &(_, a, _) in &r.io_writes {
        assert!(matches!(a, 0x1222_4158 | 0x1c10_0028 | 0x1c10_1200), "{a:#x}");
    }
}

#[test]
fn boot_sram() {
    let r = ok(&["boot"]);
    let t = r.text();
    assert!(t.contains("entry 7 set 1fc0/fff0 -> 4000 (SRAM 0x18000000)"), "{t}");
    assert!(t.contains("stub: 0x534d5030 PRId 0x0001dc02 Status 0x00400000 Cause 0x08000000 Count 0x00000000"), "{t}");
    assert!(t.contains("second core: PRId 0x0001dc02"), "{t}");
    assert!(t.contains("returned 0x0000600d"), "{t}");
    common::save_histogram("smpprobe", &r);
}

#[test]
fn boot_ddr() {
    let r = ok(&["boot", "vec=ddr"]);
    let t = r.text();
    assert!(t.contains("entry 7 set 1fc0/fff0 -> 0210 (DRAM 0x02100000)"), "{t}");
    assert!(t.contains("stub: 0x534d5030 PRId 0x0001dc02"), "{t}");
}

#[test]
fn second_core_silent() {
    let mut cfg = config();
    cfg.smp.as_mut().unwrap().stalled = true;
    let r = go(&["boot"], cfg);
    let t = r.text();
    assert_eq!(r.stop, Stop::Returned(0xdead_0502), "{t}");
    assert!(t.contains("did not reach its program"), "{t}");
    restored(&r);
}

#[test]
fn view() {
    let r = ok(&["view", "at=3000000"]);
    let t = r.text();
    assert!(t.contains("16 of 16 points the same"), "{t}");
    assert!(t.contains("first core writes, second reads: 0x02103000 same, 0x03000000 same"), "{t}");
    assert!(t.contains("second core writes, first reads: 0x02103004 same, 0x03000004 same"), "{t}");
    // The reset vector window of the second core holds the stub.
    assert!(t.contains("reset vector 0x1fc00000   0x1fc00000  first 31201000  second 3c1abfc0  different"), "{t}");
    assert_eq!(t.matches("different").count(), 1, "{t}");
}

#[test]
fn exc() {
    let r = ok(&["exc", "ram"]);
    let t = r.text();
    assert!(t.contains("exceptions: 0 unexpected result(s)"), "{t}");
    assert!(t.contains("bev-general (0xbfc00180), Bp"), "{t}");
    assert!(t.contains("bev-utlb (0xbfc00100), TLBL"), "{t}");
    assert!(t.contains("ram-general (0x80000080), Bp"), "{t}");
    assert!(t.contains("ram-utlb (0x80000000), TLBL"), "{t}");
}

#[test]
fn tlb() {
    let r = ok(&["tlb"]);
    let t = r.text();
    assert!(t.contains("TLB: 0 unexpected result(s)"), "{t}");
    assert!(t.contains("64 entries not zero"), "{t}");
    assert!(t.contains("ok (separate TLBs)"), "{t}");
}

#[test]
fn timer() {
    let r = ok(&["timer", "ram"]);
    let t = r.text();
    assert!(t.contains("spinning: bev-general (0xbfc00180)"), "{t}");
    assert!(t.contains("spinning: ram-general (0x80000080)"), "{t}");
    assert!(t.contains("in wait:  bev-general"), "{t}");
    assert!(!t.contains("no interrupt in 10 ms"), "{t}");
}

#[test]
fn cache() {
    let r = ok(&["cache"]);
    let t = r.text();
    // The bench has no data cache; its translated code stands for an
    // instruction cache that does not snoop.
    assert!(t.contains("5. code rewritten by the first core, run cached by the second: 1, rewritten 2: 1, after Hit_Invalidate_I 2; rewritten 3: 2, after CCTL 0x2 3"), "{t}");
}

/// `attr=`, `aru=`, `awu=`: both windows set before the release, taken away after.
#[test]
fn cache_ace() {
    let r = go(&["cache", "attr=7ff0022", "aru=80", "awu=80"], config());
    let t = r.text();
    assert_eq!(r.stop, Stop::Returned(0), "{t}");
    assert!(t.contains("ace: window 0210/fffe -> 0210, attributes 0x07ff0022 0x00000080 0x00000080"), "{t}");
    assert!(
        t.contains("read back, first core entry 5: 0x00000210 0x0000fffe 0x00000210 0x07ff0022 0x00000080 0x00000080 , second core entry 6: 0x00000210 0x0000fffe 0x00000210 0x07ff0022 0x00000080 0x00000080 , enable masks bf df"),
        "{t}"
    );
    assert!(t.contains("second core back in reset: GLOBAL+0x28 0x4f29002f, everything restored"), "{t}");
    let s = r.smp.as_ref().unwrap();
    assert_eq!(s.atu0_en, 0x9f, "first core's enable mask not restored");
    assert_eq!(s.atu0_entry5, [0; 6], "first core's entry 5 not cleared");
    assert_eq!(s.atu_entry6, [0; 6], "second core's entry 6 not cleared");
    for &(_, a, _) in &r.io_writes {
        assert!(allowed_io(a) || (0x1c10_1100..0x1c10_111c).contains(&a) || (0x1c10_1210..0x1c10_121c).contains(&a), "I/O store to {a:#x}");
    }
}

#[test]
fn ace_refused_values() {
    for bad in ["attr=17ff0022", "aru=4000", "awu=80x", "attr=8"] {
        let r = go(&["cache", bad], config());
        assert_eq!(r.stop, Stop::Returned(0xdead_0500), "{bad}: {}", r.text());
        assert_eq!(r.smp.as_ref().unwrap().released, 0);
    }
}

/// `cohere`: the page mapped on both cores and taken away again. The bench
/// has no data cache: every read is fresh and the total exact.
#[test]
fn cohere() {
    let r = ok(&["cohere", "cca=a0", "n=2000"]);
    let t = r.text();
    assert!(t.contains("1. 0x11111111 0x22222222 0x22222222"), "{t}");
    // No link is modelled through the TLB: the total is not checked.
    assert!(t.contains("4. 2000 "), "{t}");
    assert!(t.contains("first core: entry 63 and registers restored\r\n") || t.contains("first core: entry 63 and registers restored\n"), "{t}");
}

#[test]
fn llsc() {
    let r = ok(&["llsc", "n=300"]);
    let t = r.text();
    assert!(t.contains("total 600 = exact"), "{t}");
    assert!(!t.contains("GAVE UP"), "{t}");
}

#[test]
fn sem() {
    let r = ok(&["sem", "sem=9", "n=200"]);
    let t = r.text();
    assert!(t.contains("as assumed"), "{t}");
    assert!(t.contains("total 400 = exact"), "{t}");
}

#[test]
fn ipi() {
    let r = ok(&["ipi"]);
    let t = r.text();
    assert!(t.contains("no interrupt taken in 5 ms"), "{t}");
    assert!(t.contains("round trip (0x1c110108 polled by the second core, 0x1c1100fc by the first)"), "{t}");
}

#[test]
fn ipi_route() {
    let r = ok(&["ipi", "route"]);
    let t = r.text();
    assert!(t.contains("INTERRUPT TAKEN: lexra-vectored (INTVEC) (0x00000016)"), "{t}");
}

#[test]
fn perirq() {
    let r = ok(&["perirq"]);
    let t = r.text();
    assert!(t.contains("second core INTERRUPT TAKEN: bev-general (0xbfc00180) Cause 0x00000800"), "{t}");
}
