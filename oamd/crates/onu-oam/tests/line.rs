//! The dialogue of a live line, rebuilt with neutral identities: the frames
//! an OLT sends, in its order, and for each the answer an OLT has taken from
//! an ONU it put in service, byte for byte. The OLT's flags and its Local
//! Information TLV (OAM version 2) are those of the line.

mod common;

use common::*;
use dpoe_oam::dpoe::{self, Opcode};
use dpoe_oam::module;
use dpoe_oam::pdu::{self, Code, Flags, Header};
use onu_oam::sim::SimPlatform;
use onu_oam::{Config, Onu, OpticalMonitor, Permissions};

fn hex(s: &str) -> Vec<u8> {
    let digits: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    digits.chunks(2).map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap()).collect()
}

/// The OLT's Local Information TLV: OAM version 2, revision 4, state 6,
/// active with link events, largest OAMPDU 1536; neutral OUI and vendor word.
const OLT_LOCAL: &str = "01 10 02 0004 06 0B 0600 00005E 00000000";
/// The DPoE organization TLV the OLT adds until discovery is complete.
const OLT_DPOE_TLV: &str = "FE 07 001000 0024";

struct Line {
    onu: Onu,
    hw: SimPlatform,
    now: u64,
}

impl Line {
    /// A registered ONU, allowed to answer, after the OLT's discovery.
    fn up(cfg: Config) -> Self {
        let mut hw = SimPlatform::new(None);
        hw.forced_llid = Some(LLID);
        let mut line = Self { onu: Onu::new(cfg, Permissions::transmit()), hw, now: 0 };
        line.onu.start(0, &mut line.hw);
        line.wait(100);
        let mut sent = Vec::new();
        let mut onu_local: Option<Vec<u8>> = None;
        for olt_flags in [0x0008u16, 0x0028, 0x0030, 0x0050] {
            let mut data = hex(OLT_LOCAL);
            if let Some(local) = &onu_local {
                data.extend_from_slice(local);
                data[16] = 0x02;
            }
            if olt_flags != 0x0050 {
                data.extend(hex(OLT_DPOE_TLV));
            }
            data.push(0);
            let frame = pdu::build(&Header::new(OLT_MAC, Flags(olt_flags), Code::Information), &data).unwrap();
            let info = line.olt(&frame).into_iter().find(|f| f[17] == 0x00).expect("an Information OAMPDU");
            sent.push(u16::from_be_bytes([info[15], info[16]]));
            onu_local = Some(info[18..34].to_vec());
            line.wait(800);
        }
        assert_eq!(sent, [0x0028, 0x0030, 0x0050, 0x0050]);
        line
    }

    fn wait(&mut self, ms: u64) {
        let end = self.now + ms;
        while self.now < end {
            self.now += 10;
            self.onu.poll(self.now, &mut self.hw);
        }
    }

    /// Hand a frame of the OLT to the ONU; what it sends back.
    fn olt(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        self.onu.on_frame(self.now, frame, &mut self.hw).frames
    }

    /// A DPoE request and the list of its one answer, past the opcode,
    /// padding included. A key exchange sent along is not an answer.
    fn dpoe(&mut self, opcode: Opcode, list: &str) -> Vec<u8> {
        let frame = dpoe::frame(OLT_MAC, Flags::STABLE, opcode, &hex(list)).unwrap();
        let response = opcode.byte() + 1;
        let answers: Vec<Vec<u8>> = self
            .olt(&frame)
            .into_iter()
            .filter(|f| f[17] == 0xFE && f[18..22] == [0x00, 0x10, 0x00, response])
            .collect();
        assert_eq!(answers.len(), 1, "one answer to {list}");
        let answer = &answers[0];
        assert_eq!(&answer[6..12], ONU_MAC.octets());
        assert_eq!(u16::from_be_bytes([answer[15], answer[16]]), 0x0050);
        answer[22..].to_vec()
    }

    /// An operator message and the bytes after the OUI of the answer.
    fn operator(&mut self, message: &str) -> Vec<u8> {
        let frame = pdu::build_organization(OLT_MAC, Flags::STABLE, OPERATOR, &hex(message)).unwrap();
        let answers = self.olt(&frame);
        assert_eq!(answers.len(), 1);
        answers[0][21..].to_vec()
    }
}

/// True when `got` is `want` followed by padding only.
fn same(got: &[u8], want: &[u8]) -> bool {
    got.len() >= want.len() && got[..want.len()] == *want && got[want.len()..].iter().all(|&b| b == 0)
}

/// Assert that `got` is the list `want`, padding aside.
#[track_caller]
fn check(got: Vec<u8>, want: &[u8], what: &str) {
    assert!(same(&got, want), "{what}:\n got  {got:02X?}\n want {want:02X?}");
}

const ZEROS: &str = "08 0000000000000000";

#[test]
fn a_live_line_is_answered_as_an_olt_accepted() {
    let mut line = Line::up(gateway_config());
    let get = |line: &mut Line, list: &str| line.dpoe(Opcode::GetRequest, list);
    let set = |line: &mut Line, list: &str| line.dpoe(Opcode::SetRequest, list);

    // Capability reads.
    for (leaf, value) in [
        ("0006", hex("10 58585858585858585858585858585858")),
        ("0003", hex("0C 000000000000000000000000")),
        ("000E", [&[7u8][..], b"example"].concat()),
        ("0012", [&[7u8][..], MODEL].concat()),
        ("0015", [&[10u8][..], BUNDLE].concat()),
    ] {
        let mut want = hex(&format!("D6 0000 01 00 D7 {leaf}"));
        want.extend(value);
        want.push(0);
        check(get(&mut line, &format!("D6 0000 01 00 D7 {leaf} 00")), &want, leaf);
    }
    // The operator's first message: sent back as it came.
    let probe = "7E91FA1F 00000002 0000 0000";
    check(line.operator(probe), &hex(probe), "probe");

    // Provisioning. The Sets end with `00`, then the OLT's padding.
    let steps = [
        ("D7 0402 01 02 D7 0401 02 0258 00", "D7 0402 80 D7 0401 80 00".to_string()),
        ("D6 0000 01 00 D7 010D 08 0102145A 01020A0A 00 000080", "D6 0000 01 00 D7 010D 80 00".into()),
        ("D6 0003 01 00 09 0005 04 00000001 00 000080", "D6 0003 01 00 09 0005 80 00".into()),
        (
            "D6 0003 01 00 D7 0501 02 0109 D7 0501 0B 0208001400010400000343 D7 0501 02 0302 \
             D7 0501 06 030300020000 D7 0501 01 00 D9 0502 80 D7 0501 02 010A \
             D7 0501 0B 0208001400010400000344 D7 0501 02 0302 D7 0501 06 030300020001 D7 0501 01 00 \
             D9 0502 80 00 000080",
            format!("D6 0003 01 00 {0} D9 0502 80 {0} D9 0502 80 00", "D7 0501 80 ".repeat(5)),
        ),
        ("D6 0002 01 00 D7 000B 04 0101 8000 00 000080", "D6 0002 01 00 D7 000B 80 00".into()),
        (
            "D6 0001 01 00 D7 0501 02 0109 D7 0501 0B 0208001400010400000343 D7 0501 0A 03040800000081 00E000 \
             D7 0501 04 03080800 D7 0501 06 0305 08001400 D7 0501 06 030300030000 D7 0501 02 0302 \
             D7 0501 01 00 D9 0502 80 D7 0501 02 010A D7 0501 0B 0208001400010400000344 D7 0501 02 0302 \
             D7 0501 06 030300030001 D7 0501 01 00 D9 0502 80 00 000080",
            format!("D6 0001 01 00 {} D9 0502 80 {} D9 0502 80 00", "D7 0501 80 ".repeat(8), "D7 0501 80 ".repeat(5)),
        ),
        ("D6 0003 01 00 09 0005 04 00000002 00 000080", "D6 0003 01 00 09 0005 80 00".into()),
    ];
    for (request, answer) in steps {
        check(set(&mut line, request), &hex(&answer), request);
    }
    assert_eq!(line.onu.key_exchanges(), 1);
    assert_eq!(line.onu.rules().len(), 4);

    // The operator's second message: answered with the response bit.
    let gate = "7E91FA1F 00000010 0004 0000 00000001";
    check(line.operator(gate), &hex("7E91FA1F 80000010 0004 0000 00000001"), "gate");

    check(set(&mut line, "D6 0002 01 00 D9 0601 80 00 000080"), &hex("D6 0002 01 00 D9 0601 80 00"), "D9/0601");
    assert!(line.onu.in_service());

    // The reads of a link in service. A platform with neither counters nor
    // optical measurements answers zeros, never "unsupported".
    line.wait(800);
    check(get(&mut line, "D6 0002 01 00 D7 000C 00"), &hex("D6 0002 01 00 D7 000C 01 01 00"), "D7/000C");
    assert_eq!(
        get(&mut line, "D6 0003 01 00 D7 0201 D7 0202 07 0006 07 0008 07 000E 07 0012 00"),
        hex(&format!(
            "D6 0003 01 00 D7 0201 {ZEROS} D7 0202 {ZEROS} 07 0006 {ZEROS} 07 0008 {ZEROS} 07 000E {ZEROS} \
             07 0012 {ZEROS} 00"
        ))
    );
    let pon = "D6 0001 01 00 D7 0201 D7 0202 07 0006 07 0124 07 0125 D7 021D D7 021E D7 021F D7 0220 D7 0221 00";
    let counters =
        format!("D6 0001 01 00 D7 0201 {ZEROS} D7 0202 {ZEROS} 07 0006 {ZEROS} 07 0124 {ZEROS} 07 0125 {ZEROS}");
    assert_eq!(
        get(&mut line, pon),
        hex(&format!("{counters} D7 021D {ZEROS} D7 021E {ZEROS} D7 021F {ZEROS} D7 0220 {ZEROS} D7 0221 {ZEROS} 00"))
    );
    for queue in ["0002 00 00", "0002 00 01", "0003 00 00", "0003 00 01"] {
        check(
            get(&mut line, &format!("D6 0004 04 {queue} D7 0213 D7 0214 00")),
            &hex(&format!("D6 0004 04 {queue} D7 0213 {ZEROS} D7 0214 {ZEROS} 00")),
            queue,
        );
    }
    // The module's diagnostic words, once the platform has them: each in the
    // last two bytes of eight.
    line.hw.optical =
        Some(OpticalMonitor { temperature: 0x2A71, supply_voltage: 0x7FAB, tx_bias: 1, tx_power: 2, rx_power: 3 });
    assert_eq!(
        get(&mut line, pon),
        hex(&format!(
            "{counters} D7 021D 08 0000000000002A71 D7 021E 08 0000000000007FAB D7 021F 08 0000000000000001 \
             D7 0220 08 0000000000000002 D7 0221 08 0000000000000003 00"
        ))
    );
}

#[test]
fn without_the_zero_policy_missing_measurements_are_unsupported() {
    let mut cfg = gateway_config();
    cfg.policy.zero_missing_counters = false;
    let mut line = Line::up(cfg);
    check(
        line.dpoe(Opcode::GetRequest, "D6 0001 01 00 D7 0201 D7 021D 00"),
        &hex("D6 0001 01 00 D7 0201 A1 D7 021D A1 00"),
        "unsupported",
    );
}

/// The reads of the optical module an OLT makes of an ONU that presents a
/// module's identity: 16 bytes of the first page at a time.
#[test]
fn reads_of_the_optical_module() {
    let mut line = Line::up(gateway_config());
    let read = |line: &mut Line, address: u32| {
        let request = module::ReadRequest { selector: module::SELECTOR_FIRST_PAGE, address, length: 16 };
        let frame = pdu::build_organization(OLT_MAC, Flags::STABLE, module::OUI, &request.encode()).unwrap();
        let answers = line.olt(&frame);
        assert_eq!(answers.len(), 1);
        assert_eq!(&answers[0][18..21], &module::OUI.0);
        answers[0][21..].to_vec()
    };
    // Without access to the module: a failed read, answered all the same.
    check(read(&mut line, 0x28), &hex("14 01 06 00000028"), "failed read");
    let mut page = [0u8; 256];
    for (i, b) in page.iter_mut().enumerate() {
        *b = i as u8;
    }
    line.hw.module_memory = Some(page);
    let mut want = hex("14 00 06 00000014 00000010");
    want.extend(0x14u8..0x24);
    assert_eq!(&read(&mut line, 0x14)[..want.len()], &want[..]);
    // Past the page: failed.
    check(read(&mut line, 0xF8), &hex("14 01 06 000000F8"), "read past the page");
    // Another message of the chip vendor is not answered.
    let other = pdu::build_organization(OLT_MAC, Flags::STABLE, module::OUI, &hex("01 0000")).unwrap();
    assert!(line.olt(&other).is_empty());
    // Nothing is sent while listening only.
    let mut hw = SimPlatform::new(None);
    hw.forced_llid = Some(LLID);
    let mut quiet = Onu::new(gateway_config(), Permissions::LISTEN_ONLY);
    quiet.start(0, &mut hw);
    quiet.poll(200, &mut hw);
    let request = module::ReadRequest { selector: 6, address: 0, length: 16 };
    let frame = pdu::build_organization(OLT_MAC, Flags::STABLE, module::OUI, &request.encode()).unwrap();
    assert!(quiet.on_frame(300, &frame, &mut hw).frames.is_empty());
}

/// The rules of the line, as the OLT sends them, read back container for
/// container; the user port's state read back as `09/0005` set it; a rule
/// that names a queue the line does not have refused before the hardware.
#[test]
fn the_provisioning_of_a_line_is_read_back_as_it_was_set() {
    let mut line = Line::up(gateway_config());
    let get = |line: &mut Line, list: &str| line.dpoe(Opcode::GetRequest, list);
    let set = |line: &mut Line, list: &str| line.dpoe(Opcode::SetRequest, list);
    let user = "D7 0501 02 0109 D7 0501 0B 0208001400010400000343 D7 0501 02 0302 D7 0501 06 030300020000 \
                D7 0501 01 00 D9 0502 80 D7 0501 02 010A D7 0501 0B 0208001400010400000344 D7 0501 02 0302 \
                D7 0501 06 030300020001 D7 0501 01 00 D9 0502 80";
    let pon = "D7 0501 02 0109 D7 0501 0B 0208001400010400000343 D7 0501 0A 03040800000081 00E000 \
               D7 0501 04 03080800 D7 0501 06 0305 08001400 D7 0501 06 030300030000 D7 0501 02 0302 \
               D7 0501 01 00 D9 0502 80 D7 0501 02 010A D7 0501 0B 0208001400010400000344 D7 0501 02 0302 \
               D7 0501 06 030300030001 D7 0501 01 00 D9 0502 80";
    // Before any rule: one terminator per port.
    check(get(&mut line, "D6 0003 01 00 D7 0501 00"), &hex("D6 0003 01 00 D7 0501 01 00 00"), "no rule");
    // Before any queue configuration, nothing to check the queues against.
    set(&mut line, "D6 0000 01 00 D7 010D 08 0102145A 01020A0A 00");
    // The user port: enabled until the OLT says otherwise.
    let admin = |line: &mut Line| get(line, "D6 0003 01 00 07 0025 00");
    check(admin(&mut line), &hex("D6 0003 01 00 07 0025 04 00000002 00"), "admin");
    set(&mut line, "D6 0003 01 00 09 0005 04 00000001 00");
    check(admin(&mut line), &hex("D6 0003 01 00 07 0025 04 00000001 00"), "admin disabled");
    set(&mut line, &format!("D6 0003 01 00 {user} 00"));
    set(&mut line, &format!("D6 0001 01 00 {pon} 00"));
    set(&mut line, "D6 0003 01 00 09 0005 04 00000002 00");
    check(admin(&mut line), &hex("D6 0003 01 00 07 0025 04 00000002 00"), "admin enabled");
    // The rules, with the commits taken out, are what a Get gives back.
    let containers = |list: &str| list.replace("D9 0502 80", "");
    check(
        get(&mut line, "D6 0003 01 00 D7 0501 00"),
        &hex(&format!("D6 0003 01 00 {} 00", containers(user))),
        "user-port rules",
    );
    check(
        get(&mut line, "D6 0001 01 00 D7 0501 00"),
        &hex(&format!("D6 0001 01 00 {} 00", containers(pon))),
        "PON-port rules",
    );
    // A rule to the third queue of a link that has two: bad parameters, and
    // the rules stay as they were.
    let third = "D7 0501 02 010B D7 0501 0B 0208001400010400000345 D7 0501 06 030300020002 D7 0501 01 00 D9 0502 80";
    check(
        set(&mut line, &format!("D6 0003 01 00 {third} 00")),
        &hex("D6 0003 01 00 D7 0501 80 D7 0501 80 D7 0501 80 D7 0501 80 D9 0502 86 00"),
        "third queue",
    );
    assert_eq!(line.onu.rules().len(), 4);
    assert_eq!(line.hw.rules.len(), 4);
    // Cleared: back to one terminator.
    check(set(&mut line, "D6 0003 01 00 D9 0501 80 00"), &hex("D6 0003 01 00 D9 0501 80 00"), "clear");
    check(get(&mut line, "D6 0003 01 00 D7 0501 00"), &hex("D6 0003 01 00 D7 0501 01 00 00"), "cleared");
    assert_eq!(line.hw.rules.len(), 2);
}
