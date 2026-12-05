//! The daemon proper: the guards that decide what it may do, and the loop
//! that carries frames between the socket and the state machine.
//!
//! Two independent guards stand between the daemon and the fibre:
//!
//! 1. Nothing is sent without the `--transmit` flag. The state machine is
//!    then built listen-only, and the [`TxGate`] in front of the socket is
//!    closed as well: either one alone keeps the daemon silent.
//! 2. The transmitter is not armed without the `--arm-laser` flag *and* a
//!    permit file, named by the configuration, that holds the MAC address of
//!    the unit. The file is meant to live on a volatile file system, so
//!    that a restart of the unit always comes back dark.

use crate::config::{PlatformKind, Settings};
use crate::log::{Logger, dump};
use crate::packet::FrameIo;
use crate::platform::{Bench, Detached, Hardware};
use dpoe_oam::MacAddr;
use onu_oam::{Onu, Output, Permissions};
use std::io;
use std::path::Path;

/// What the command line allows.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Options {
    pub transmit: bool,
    pub arm_laser: bool,
}

/// Check the laser permit: a file whose content is the MAC address of this
/// unit.
pub fn check_laser_permit(path: &Path, mac: MacAddr) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("laser permit {}: {e}", path.display()))?;
    match MacAddr::parse(text.trim()) {
        Some(permitted) if permitted == mac => Ok(()),
        Some(_) => Err(format!("laser permit {} names another unit", path.display())),
        None => Err(format!("laser permit {} does not hold a MAC address", path.display())),
    }
}

/// What the daemon may do, from the command line and the configuration.
/// Anything short of every condition being met is an error, never a silent
/// downgrade: a daemon asked to transmit either does or does not start.
pub fn permissions(settings: &Settings, options: Options) -> Result<Permissions, String> {
    if !options.transmit {
        if options.arm_laser {
            return Err("--arm-laser needs --transmit".into());
        }
        return Ok(Permissions::LISTEN_ONLY);
    }
    if settings.platform == PlatformKind::None {
        return Err("--transmit needs a platform: no driver binding exists yet, \
                    and [platform] kind = \"bench\" is for a bench without optics"
            .into());
    }
    if !options.arm_laser {
        return Ok(Permissions::transmit());
    }
    let Some(permit) = &settings.laser_permit else {
        return Err("--arm-laser needs [safety] laser_permit in the configuration".into());
    };
    check_laser_permit(permit, settings.onu.mac)?;
    if settings.platform == PlatformKind::Bench {
        return Err("--arm-laser: the bench platform has no transmitter to arm".into());
    }
    Ok(Permissions::transmit_and_laser())
}

/// The hardware the configuration names.
pub fn hardware(kind: PlatformKind) -> Hardware {
    match kind {
        PlatformKind::None => Hardware::Detached(Detached),
        PlatformKind::Bench => Hardware::Bench(Bench::default()),
    }
}

/// The last check before the socket: closed unless the daemon was started
/// with the transmit flag.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TxGate {
    open: bool,
}

impl TxGate {
    pub fn new(options: Options) -> Self {
        Self { open: options.transmit }
    }

    pub fn send(&self, io: &mut impl FrameIo, frame: &[u8]) -> io::Result<()> {
        if !self.open {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "listen-only: frame withheld"));
        }
        io.send(frame)
    }
}

/// The state machine, its hardware and its socket.
#[derive(Debug)]
pub struct Daemon<IO> {
    pub onu: Onu,
    pub hardware: Hardware,
    pub io: IO,
    gate: TxGate,
    log: Logger,
    /// Frames handed to the socket.
    pub sent: u64,
    /// Frames the gate refused. Not zero means a defect in the state
    /// machine, caught by the gate.
    pub withheld: u64,
}

impl<IO: FrameIo> Daemon<IO> {
    pub fn new(onu: Onu, hardware: Hardware, io: IO, gate: TxGate, log: Logger) -> Self {
        Self { onu, hardware, io, gate, log, sent: 0, withheld: 0 }
    }

    fn emit(&mut self, out: Output) {
        for line in self.hardware.take_trace() {
            self.log.debug(&format!("platform: {line}"));
        }
        for event in &out.events {
            self.log.log(event.level(), &event.to_string());
        }
        for frame in &out.frames {
            match self.gate.send(&mut self.io, frame) {
                Ok(()) => {
                    self.sent += 1;
                    if self.log.frames {
                        self.log.debug(&format!("tx {}", dump(frame)));
                    }
                }
                Err(e) => {
                    self.withheld += 1;
                    self.log.warning(&format!("frame not sent: {e}"));
                }
            }
        }
    }

    pub fn start(&mut self, now: u64) {
        let out = self.onu.start(now, &mut self.hardware);
        self.emit(out);
    }

    /// One turn of the loop: wait for a frame until the next deadline,
    /// handle it, run the timers.
    pub fn turn(&mut self, clock: &dyn Fn() -> u64) -> io::Result<()> {
        let now = clock();
        let wait = self.onu.deadline().map_or(1_000, |at| at.saturating_sub(now)).clamp(1, 1_000);
        let mut buf = [0u8; 2048];
        if let Some(n) = self.io.receive(&mut buf, wait)? {
            let frame = &buf[..n.min(buf.len())];
            if self.log.frames {
                self.log.debug(&format!("rx {}", dump(frame)));
            }
            let out = self.onu.on_frame(clock(), frame, &mut self.hardware);
            self.emit(out);
        }
        let out = self.onu.poll(clock(), &mut self.hardware);
        self.emit(out);
        Ok(())
    }

    pub fn stop(&mut self) {
        let out = self.onu.stop(&mut self.hardware);
        self.emit(out);
    }
}

/// Run the daemon on its packet socket until a signal stops it.
pub fn run(settings: &Settings, options: Options) -> Result<(), String> {
    use crate::packet::{PacketSocket, signals};
    let permissions = permissions(settings, options)?;
    let log = Logger::new(settings.log_level, settings.log_frames);
    for warning in &settings.warnings {
        log.warning(warning);
    }
    let socket =
        PacketSocket::open(&settings.interface).map_err(|e| format!("interface {}: {e}", settings.interface))?;
    if let Some(e) = socket.group_error() {
        log.warning(&format!("could not join the slow-protocols group on {}: {e}", settings.interface));
    }
    log.info(&format!("listening on {} as {}", settings.interface, settings.onu.mac));
    signals::install();
    let onu = Onu::new(settings.onu.clone(), permissions);
    let mut daemon = Daemon::new(onu, hardware(settings.platform), socket, TxGate::new(options), log);
    let clock = move || log.now_ms();
    daemon.start(clock());
    let mut outcome = Ok(());
    while !signals::stop_requested() {
        if let Err(e) = daemon.turn(&clock) {
            outcome = Err(format!("socket: {e}"));
            break;
        }
    }
    daemon.stop();
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpoe_oam::Oui;
    use olt_sim::{Olt, OltConfig, Verdict};
    use onu_oam::event::Level;
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    const CONFIG: &str = "
[daemon]
interface = \"eth0\"
[identity]
mac = \"00:00:5E:00:53:01\"
info_oui = \"00-00-5E\"
[operator]
oui = \"00-00-5E\"
[operator.answers]
\"0x2\" = \"echo\"
\"0x10\" = \"response\"
[attributes]
\"D7/0006\" = \"ascii:XXXXXXXXXXXXXXXX\"
\"D7/0003\" = \"hex:000000000000000000000000\"
\"D7/000E\" = \"ascii:example\"
\"D7/0012\" = \"ascii:MODEL-X\"
\"D7/0015\" = \"ascii:bundle-0.0\"
[platform]
kind = \"bench\"
";
    const OLT_MAC: MacAddr = MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0xFE]);
    const ONU_MAC: MacAddr = MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0x01]);

    /// The simulated OLT behind the socket, on a clock that moves forward
    /// each time the daemon waits.
    struct Wire {
        olt: Olt,
        now: Rc<Cell<u64>>,
        queue: VecDeque<Vec<u8>>,
        sent: Vec<Vec<u8>>,
    }

    impl FrameIo for Wire {
        fn receive(&mut self, buf: &mut [u8], timeout_ms: u64) -> io::Result<Option<usize>> {
            if self.queue.is_empty() {
                self.now.set(self.now.get() + timeout_ms.min(10));
                self.queue.extend(self.olt.poll(self.now.get()));
            }
            Ok(self.queue.pop_front().map(|f| {
                buf[..f.len()].copy_from_slice(&f);
                f.len()
            }))
        }

        fn send(&mut self, frame: &[u8]) -> io::Result<()> {
            self.olt.on_frame(self.now.get(), frame);
            self.sent.push(frame.to_vec());
            Ok(())
        }
    }

    fn daemon(text: &str, options: Options, permissions: Permissions) -> (Daemon<Wire>, Rc<Cell<u64>>) {
        let settings = Settings::from_text(text).unwrap();
        let now = Rc::new(Cell::new(0));
        let mut olt = Olt::new(OltConfig::new(OLT_MAC, Some(Oui([0x00, 0x00, 0x5E]))));
        olt.start(0);
        let wire = Wire { olt, now: now.clone(), queue: VecDeque::new(), sent: Vec::new() };
        let log = Logger::new(Level::Warning, false);
        let onu = Onu::new(settings.onu.clone(), permissions);
        (Daemon::new(onu, hardware(settings.platform), wire, TxGate::new(options), log), now)
    }

    fn run_for(daemon: &mut Daemon<Wire>, now: &Rc<Cell<u64>>, ms: u64) {
        let clock = {
            let now = now.clone();
            move || now.get()
        };
        daemon.start(clock());
        while now.get() < ms {
            daemon.turn(&clock).unwrap();
        }
    }

    #[test]
    fn the_loop_provisions_a_bench_link_into_service() {
        let options = Options { transmit: true, arm_laser: false };
        let settings = Settings::from_text(CONFIG).unwrap();
        let permissions = permissions(&settings, options).unwrap();
        assert_eq!(permissions, Permissions::transmit());
        let (mut d, now) = daemon(CONFIG, options, permissions);
        run_for(&mut d, &now, 2_000);
        assert_eq!(*d.io.olt.verdict(), Verdict::InService);
        assert!(d.onu.in_service());
        assert_eq!(d.io.olt.key_exchanges(), 1);
        assert_eq!((d.sent as usize, d.withheld), (d.io.sent.len(), 0));
        d.stop();
        assert!(!d.onu.in_service());
    }

    #[test]
    fn without_the_transmit_flag_nothing_reaches_the_socket() {
        let options = Options::default();
        let settings = Settings::from_text(CONFIG).unwrap();
        let permissions = permissions(&settings, options).unwrap();
        assert_eq!(permissions, Permissions::LISTEN_ONLY);
        let (mut d, now) = daemon(CONFIG, options, permissions);
        run_for(&mut d, &now, 10_000);
        assert!(d.io.sent.is_empty());
        assert_eq!((d.sent, d.withheld), (0, 0));
        assert!(matches!(d.io.olt.verdict(), Verdict::Deregistered(_)));
    }

    /// The second line of the transmit guard: a state machine wrongly built
    /// with the right to transmit is still silenced at the socket.
    #[test]
    fn the_gate_alone_keeps_the_daemon_silent() {
        let (mut d, now) = daemon(CONFIG, Options::default(), Permissions::transmit());
        run_for(&mut d, &now, 3_000);
        assert!(d.io.sent.is_empty());
        assert_eq!(d.sent, 0);
        assert!(d.withheld > 0);
    }

    #[test]
    fn the_command_line_guards() {
        let bench = Settings::from_text(CONFIG).unwrap();
        let detached = Settings::from_text(&CONFIG.replace("kind = \"bench\"", "kind = \"none\"")).unwrap();
        let listen = Options::default();
        let transmit = Options { transmit: true, arm_laser: false };
        let laser = Options { transmit: true, arm_laser: true };
        let laser_alone = Options { transmit: false, arm_laser: true };
        assert_eq!(permissions(&detached, listen), Ok(Permissions::LISTEN_ONLY));
        assert_eq!(permissions(&bench, listen), Ok(Permissions::LISTEN_ONLY));
        assert!(permissions(&detached, transmit).unwrap_err().contains("needs a platform"));
        assert_eq!(permissions(&bench, transmit), Ok(Permissions::transmit()));
        assert!(permissions(&bench, laser_alone).unwrap_err().contains("needs --transmit"));
        // The flag without a permit file configured.
        assert!(permissions(&bench, laser).unwrap_err().contains("laser_permit"));
    }

    #[test]
    fn the_laser_permit_must_name_this_unit() {
        let dir = std::env::temp_dir().join(format!("oamd-permit-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("laser-permit");
        let _ = std::fs::remove_file(&path);
        assert!(check_laser_permit(&path, ONU_MAC).unwrap_err().contains("laser permit"));
        std::fs::write(&path, "yes\n").unwrap();
        assert!(check_laser_permit(&path, ONU_MAC).unwrap_err().contains("does not hold a MAC address"));
        std::fs::write(&path, "00:00:5e:00:53:02\n").unwrap();
        assert!(check_laser_permit(&path, ONU_MAC).unwrap_err().contains("another unit"));
        std::fs::write(&path, " 00:00:5E:00:53:01\n").unwrap();
        assert_eq!(check_laser_permit(&path, ONU_MAC), Ok(()));

        // With a valid permit the flags are still refused on a platform
        // that has no transmitter, and never downgraded silently.
        let text = format!("{CONFIG}[safety]\nlaser_permit = \"{}\"\n", path.display());
        let settings = Settings::from_text(&text).unwrap();
        let laser = Options { transmit: true, arm_laser: true };
        assert!(permissions(&settings, laser).unwrap_err().contains("no transmitter"));
        std::fs::write(&path, "00:00:5e:00:53:02\n").unwrap();
        assert!(permissions(&settings, laser).unwrap_err().contains("another unit"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
