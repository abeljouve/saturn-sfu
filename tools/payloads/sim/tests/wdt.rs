mod common;
use taroko_sim::*;

const TPC: u64 = 100; // Count rate = 100 * 11520 = 1.152 MHz in the bench

fn cfg() -> Config {
    Config { ticks_per_char: TPC, wdt_timeout: Some(TPC * 11520 * 16 / 10), ..Config::default() }
}

fn gpio_writes(r: &Run) -> Vec<(u32, u32)> {
    r.io_writes.iter().filter(|w| w.1 != 0x1222_4158).map(|w| (w.1, w.2)).collect()
}

#[test]
fn status_is_read_only() {
    let (addr, img) = common::image("wdt");
    assert_eq!(addr, 0xa204_0000);
    let r = run(&img, addr, &[], cfg());
    let t = r.text();
    println!("{t}");
    assert_eq!(r.stop, Stop::Returned(0));
    assert!(gpio_writes(&r).is_empty(), "{:x?}", gpio_writes(&r));
    assert!(t.contains("GPIO3: given to the GPIO controller, input"));
    assert!(t.contains("internal watchdog: disabled"));
    assert!(r.regs_ok && r.vectors_restored);
}

#[test]
fn destructive_modes_need_confirmation() {
    let (addr, img) = common::image("wdt");
    let r = run(&img, addr, &["bite"], cfg());
    assert_eq!(r.stop, Stop::Returned(0xdead_0301));
    assert!(gpio_writes(&r).is_empty());
}

#[test]
fn kick_keeps_the_board_alive_and_restores_gpio3() {
    let (addr, img) = common::image("wdt");
    let r = run(&img, addr, &["kick", "3"], cfg());
    let t = r.text();
    assert_eq!(r.stop, Stop::Returned(0), "{t}");
    assert!(t.contains("no reset while toggling; GPIO3 restored"));
    assert!(r.wdt_edges >= 50, "{} edges", r.wdt_edges);
    // Only bit 3 of CFG and OUT changes, and both end as they started.
    let w = gpio_writes(&r);
    assert!(w.iter().all(|&(a, v)| (a == 0x1222_4280 || a == 0x1222_4284) && (v & !8 == 0 || v & !8 == 0xffff_fff7)));
    let last_cfg = w.iter().rev().find(|x| x.0 == 0x1222_4280).unwrap().1;
    assert_eq!(last_cfg, 0xffff_ffff, "GPIO3 back to input");
    common::save_histogram("wdt", &r);
}

#[test]
fn bite_measures_the_reset_delay() {
    let (addr, img) = common::image("wdt");
    let r = run(&img, addr, &["bite", "reset", "5"], cfg());
    let t = r.text();
    let Stop::Reset(_) = r.stop else { panic!("{:?}\n{t}", r.stop) };
    let last: u32 = t
        .lines()
        .filter_map(|l| l.strip_prefix("t="))
        .last()
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // The bench watchdog fires 1600 ms after the last edge; the last edge
    // is up to 50 ms before t=0.
    assert!((1500..=1620).contains(&last), "last t={last}\n{t}");
}

#[test]
fn float_after_activity_disables_the_bench_watchdog() {
    let (addr, img) = common::image("wdt");
    let r = run(&img, addr, &["float", "reset", "3"], cfg());
    let t = r.text();
    assert_eq!(r.stop, Stop::Returned(0xdead_0300), "{t}");
    assert!(t.contains("no reset within 3 s; GPIO3 restored"));
}
