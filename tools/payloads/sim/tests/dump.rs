mod common;
use sfu_payload_host::dumprx::Collected;
use taroko_sim::*;

fn rom() -> Vec<u8> {
    (0..ROM_SIZE).map(rom_byte).collect()
}

#[test]
fn dump_rom_and_otp_presets() {
    let (addr, img) = common::image("dump");
    assert_eq!(addr, 0xa203_0000);
    let cfg = Config { ticks_per_char: 20, ..Config::default() };
    let r = run(&img, addr, &["rom", "otp"], cfg);
    assert_eq!(r.stop, Stop::Returned(0), "{}", &r.text()[r.text().len().saturating_sub(500)..]);
    assert!(r.regs_ok && r.vectors_restored);
    assert!(r.forbidden.is_empty(), "{:x?}", r.forbidden);
    // Only UART stores: no store at all outside TX_DATA.
    assert!(r.io_writes.iter().all(|&(_, a, _)| a == 0x1222_4158), "unexpected I/O store");
    let mut c = Collected::default();
    c.add_log(&r.uart);
    assert_eq!(c.rejected, 0);
    let rr = c.range(0xbfc0_0000, ROM_SIZE);
    assert!(rr.complete());
    assert_eq!(rr.end_check, Some(true));
    assert_eq!(rr.bytes, rom());
    let otp = c.range(0xba00_0000, 0x400);
    assert!(otp.complete());
    assert_eq!(otp.bytes, (0..0x400).map(otp_byte).collect::<Vec<_>>());
    common::save_histogram("dump", &r);
}

#[test]
fn dump_reports_bus_errors_and_continues() {
    let (addr, img) = common::image("dump");
    let cfg = Config { ticks_per_char: 20, bus_error: vec![(0x1e00_0020, 0x1e00_0040)], ..Config::default() };
    let r = run(&img, addr, &["be000000", "80"], cfg);
    let t = r.text();
    assert_eq!(r.stop, Stop::Returned(0x20), "{t}");
    assert!(r.vectors_restored && r.regs_ok);
    let mut c = Collected::default();
    c.add_log(&r.uart);
    let rr = c.range(0xbe00_0000, 0x80);
    assert!(rr.complete());
    assert_eq!(rr.unreadable, vec![(0xbe00_0020, 0x20)]);
    assert_eq!(rr.end_check, Some(true));
    assert!(t.contains("dump: 96 bytes read, 32 unreadable"));
}

#[test]
fn dump_stops_on_ctrl_c() {
    let (addr, img) = common::image("dump");
    let cfg = Config { ticks_per_char: 20, rx: vec![(200_000, 0x03)], ..Config::default() };
    let r = run(&img, addr, &["rom"], cfg);
    let t = r.text();
    assert_eq!(r.stop, Stop::Returned(0xdead_0201), "{t}");
    assert!(t.contains("interrupted"));
    let mut c = Collected::default();
    c.add_log(&r.uart);
    assert_eq!(c.aborted.len(), 1);
    let rr = c.range(0xbfc0_0000, ROM_SIZE);
    assert!(!rr.complete());
    // The retry command covers exactly what is missing.
    let args = rr.retry_args();
    assert_eq!(args.len(), 1);
    let parts: Vec<&str> = args[0].split(' ').collect();
    let r2 = run(&img, addr, &parts, Config { ticks_per_char: 20, ..Config::default() });
    assert_eq!(r2.stop, Stop::Returned(0));
    c.add_log(&r2.uart);
    let rr = c.range(0xbfc0_0000, ROM_SIZE);
    assert!(rr.complete());
    assert_eq!(rr.bytes, rom());
}

#[test]
fn dump_switches_baud_and_restores() {
    let (addr, img) = common::image("dump");
    let cfg = Config { ticks_per_char: 20, ..Config::default() };
    let r = run(&img, addr, &["global", "baud=921600"], cfg);
    assert_eq!(r.stop, Stop::Returned(0), "{}", r.text());
    let cfgs: Vec<u32> = r.io_writes.iter().filter(|w| w.1 == 0x1222_4148).map(|w| w.2).collect();
    assert_eq!(cfgs.len(), 2, "{cfgs:x?}");
    assert_eq!(cfgs[0] >> 8, 136, "divider for 921600 baud");
    assert_eq!(cfgs[1], ((125_000_000u32 / 115_200) << 8) | 0xe3, "restored");
    // Every record went out at the fast rate.
    let fast: Vec<u8> = r.uart_log.iter().filter(|l| l.2 >> 8 == 136).map(|l| l.1).collect();
    let mut c = Collected::default();
    c.add_log(&fast);
    assert!(c.range(0xbc10_0000, 0x200).complete());
}
