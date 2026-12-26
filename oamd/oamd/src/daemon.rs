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
//!
//! A third one belongs to the OLT. When it turns the transmitter off for
//! good, the daemon writes a hold file, named by the configuration and
//! meant to live on storage that outlasts a restart and a loss of power.
//! While that file exists `--arm-laser` is refused: the unit stays dark
//! until the OLT turns the transmitter back on, in a session that still
//! stands, or until someone removes the file.

use crate::config::{PlatformKind, Settings};
use crate::epon::Transport;
use crate::epon::socket::Netlink;
use crate::log::{Logger, dump};
use crate::packet::FrameIo;
use crate::platform::{Bench, Detached, Hardware, Kernel};
use dpoe_oam::MacAddr;
use onu_oam::{Broadcasts, Event, Laser, Onu, Output, Permissions};
use std::io;
use std::io::Write;
use std::path::{Path, PathBuf};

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

/// Whether a hold file is there. A file that cannot be told absent counts
/// as there: a doubt keeps the unit dark.
pub fn laser_held(path: &Path) -> bool {
    !matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

/// Write the hold file, and wait until it is on its storage.
pub fn hold_laser(path: &Path) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::fs::File::create(path)?;
    file.write_all(b"The OLT turned the transmitter of this unit off for good.\n")?;
    file.sync_all()?;
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// Remove the hold file. One that is not there is no error.
pub fn release_laser(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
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
        return Err("--transmit needs a platform: [platform] kind = \"kernel\" for the EPON MAC \
                    of the unit, \"bench\" for a bench without optics"
            .into());
    }
    if !options.arm_laser {
        return Ok(Permissions::transmit());
    }
    let Some(permit) = &settings.laser_permit else {
        return Err("--arm-laser needs [safety] laser_permit in the configuration".into());
    };
    check_laser_permit(permit, settings.onu.mac)?;
    if let Some(hold) = settings.laser_hold.as_deref().filter(|hold| laser_held(hold)) {
        return Err(format!(
            "--arm-laser: the OLT turned the transmitter off for good; it stays off while {} exists",
            hold.display()
        ));
    }
    if settings.platform == PlatformKind::Bench {
        return Err("--arm-laser: the bench platform has no transmitter to arm".into());
    }
    // On the kernel platform this is not the last word: the driver has its
    // own conditions, checked when the control session is opened.
    Ok(Permissions::transmit_and_laser())
}

/// The hardware the configuration names, bound with the rights of
/// `permissions`.
pub fn hardware(settings: &Settings, permissions: Permissions) -> Result<Hardware, String> {
    Ok(match settings.platform {
        PlatformKind::None => Hardware::Detached(Detached),
        PlatformKind::Bench => Hardware::Bench(Bench::default()),
        PlatformKind::Kernel => {
            let socket: Box<dyn Transport> = Box::new(Netlink::open().map_err(|e| format!("netlink: {e}"))?);
            Hardware::Kernel(Kernel::open(socket, permissions, settings.onu.mac.0)?)
        }
    })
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
    /// Where an order of the OLT to turn the transmitter off for good is
    /// kept.
    hold: Option<PathBuf>,
    /// Frames handed to the socket.
    pub sent: u64,
    /// Frames the gate refused. Not zero means a defect in the state
    /// machine, caught by the gate.
    pub withheld: u64,
}

impl<IO: FrameIo> Daemon<IO> {
    pub fn new(onu: Onu, hardware: Hardware, io: IO, gate: TxGate, log: Logger) -> Self {
        Self { onu, hardware, io, gate, log, hold: None, sent: 0, withheld: 0 }
    }

    /// Keep the orders of the OLT on the transmitter in the file `hold`.
    pub fn with_hold(mut self, hold: Option<PathBuf>) -> Self {
        self.hold = hold;
        self
    }

    /// An order of the OLT that outlasts the session: off for good is
    /// written down whether the hardware obeyed or not, and forgotten only
    /// when the OLT turns the transmitter back on and the hardware did. An
    /// order for a duration ends with the session.
    fn keep(&self, event: &Event) {
        let Some(hold) = &self.hold else { return };
        match event {
            Event::LaserRequest { laser: Laser::Off, .. } => match hold_laser(hold) {
                Ok(()) => self.log.warning(&format!(
                    "transmitter off for good by order of the OLT: kept in {}, no session is armed while it exists",
                    hold.display()
                )),
                Err(e) => self.log.warning(&format!(
                    "transmitter off for good by order of the OLT, NOT kept in {}: {e}",
                    hold.display()
                )),
            },
            Event::LaserRequest { laser: Laser::On, applied: true } if laser_held(hold) => match release_laser(hold) {
                Ok(()) => {
                    self.log.warning(&format!("transmitter back on by order of the OLT: {} removed", hold.display()))
                }
                Err(e) => self
                    .log
                    .warning(&format!("transmitter back on by order of the OLT, {} not removed: {e}", hold.display())),
            },
            _ => {}
        }
    }

    fn emit(&mut self, out: Output) {
        for line in self.hardware.take_trace() {
            self.log.debug(&format!("platform: {line}"));
        }
        for event in &out.events {
            self.log.log(event.level(), &event.to_string());
            self.keep(event);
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

/// Describe in the log what comes down the broadcast channel, from a thread
/// of its own that has nothing to send with. A channel that cannot be
/// listened to is a warning: the link does not need it.
fn listen_to_broadcasts(settings: &Settings, log: Logger) {
    use crate::packet::{PacketSocket, signals};
    let Some(interface) = settings.broadcast_interface.clone() else { return };
    let mut socket = match PacketSocket::open(&interface) {
        Ok(socket) => socket,
        Err(e) => return log.warning(&format!("broadcast channel {interface} not listened to: {e}")),
    };
    let mut broadcasts = Broadcasts::new(settings.onu.operator_oui, settings.onu.dialect);
    let listen = move || {
        while !signals::stop_requested() {
            if let Err(e) = hear(&mut socket, &mut broadcasts, &log) {
                // An interface that goes down says so once per outage.
                log.warning(&format!("broadcast channel {interface}: {e}"));
                std::thread::sleep(std::time::Duration::from_secs(10));
            }
        }
    };
    if let Err(e) = std::thread::Builder::new().name("broadcasts".into()).stack_size(64 << 10).spawn(listen) {
        log.warning(&format!("broadcast channel not listened to: {e}"));
    }
}

/// Wait up to a second for one frame of the broadcast channel and log it.
fn hear(io: &mut impl FrameIo, broadcasts: &mut Broadcasts, log: &Logger) -> io::Result<()> {
    let mut buf = [0u8; 2048];
    if let Some(n) = io.receive(&mut buf, 1_000)? {
        let frame = &buf[..n.min(buf.len())];
        if log.frames {
            log.debug(&format!("rx broadcast {}", dump(frame)));
        }
        let event = broadcasts.on_frame(frame);
        log.log(event.level(), &event.to_string());
    }
    Ok(())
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
    let hardware = hardware(settings, permissions)?;
    listen_to_broadcasts(settings, log);
    let onu = Onu::new(settings.onu.clone(), permissions);
    let mut daemon =
        Daemon::new(onu, hardware, socket, TxGate::new(options), log).with_hold(settings.laser_hold.clone());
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
    use dpoe_oam::dpoe::{Variable, status};
    use olt_sim::{Olt, OltConfig, Reason, Verdict};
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
        (Daemon::new(onu, hardware(&settings, permissions).unwrap(), wire, TxGate::new(options), log), now)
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

    #[test]
    fn an_order_of_the_olt_to_stay_dark_outlasts_the_daemon() {
        let dir = std::env::temp_dir().join(format!("oamd-hold-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let permit = dir.join("laser-permit");
        // In a directory that does not exist yet.
        let hold = dir.join("state").join("laser-hold");
        std::fs::write(&permit, "00:00:5E:00:53:01\n").unwrap();
        let text =
            format!("{CONFIG}[safety]\nlaser_permit = \"{}\"\nlaser_hold = \"{}\"\n", permit.display(), hold.display());
        let settings = Settings::from_text(&text).unwrap();
        let transmit = Options { transmit: true, arm_laser: false };
        let laser = Options { transmit: true, arm_laser: true };
        // Nothing held: the refusal is the one of the bench platform.
        assert!(permissions(&settings, laser).unwrap_err().contains("no transmitter"));

        let (d, _) = daemon(&text, transmit, Permissions::transmit());
        let mut d = d.with_hold(settings.laser_hold.clone());
        let order =
            |laser, applied| Output { events: vec![Event::LaserRequest { laser, applied }], ..Output::default() };
        // Off for a duration ends with the session.
        d.emit(order(Laser::OffFor(30), true));
        assert!(!laser_held(&hold));
        // Off for good is kept, even when the hardware did not obey.
        d.emit(order(Laser::Off, false));
        assert!(laser_held(&hold));
        assert!(permissions(&settings, laser).unwrap_err().contains("off for good"));
        // Listening and answering need no transmitter of their own will.
        assert_eq!(permissions(&settings, transmit), Ok(Permissions::transmit()));
        assert_eq!(permissions(&settings, Options::default()), Ok(Permissions::LISTEN_ONLY));
        // Another daemon, later: the order still stands.
        drop(d);
        let (d, _) = daemon(&text, transmit, Permissions::transmit());
        let mut d = d.with_hold(settings.laser_hold.clone());
        assert!(permissions(&settings, laser).unwrap_err().contains("off for good"));
        // Back on only once the hardware did it.
        d.emit(order(Laser::On, false));
        assert!(laser_held(&hold));
        d.emit(order(Laser::On, true));
        assert!(!laser_held(&hold));
        assert!(permissions(&settings, laser).unwrap_err().contains("no transmitter"));

        // A daemon that was given no file keeps nothing.
        let (mut d, _) = daemon(&text, transmit, Permissions::transmit());
        d.emit(order(Laser::Off, true));
        assert!(!laser_held(&hold));
        // A hold that cannot be read as absent holds.
        assert!(laser_held(&permit.join("below-a-file")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // ---- The kernel platform, against a simulated kernel ----

    use crate::epon::{Refusal, cmd, sim};
    use std::cell::RefCell;

    type Shared = Rc<RefCell<sim::State>>;
    type KernelBench = (Daemon<Wire>, Rc<Cell<u64>>, Shared);

    /// The kernel platform, with the policy that lets valid classification
    /// rules be kept although the driver cannot enforce them: every other
    /// Set is answered from what the driver did.
    fn kernel_config() -> String {
        kernel_config_with("accept_unenforced_rules = true")
    }

    fn kernel_config_with(policy: &str) -> String {
        format!("{}[policy]\n{policy}\n", CONFIG.replace("kind = \"bench\"", "kind = \"kernel\""))
    }

    fn tx_kernel() -> sim::State {
        sim::State { tx_built: true, tx_allowed: true, ..sim::State::default() }
    }

    fn kernel_daemon(state: sim::State, options: Options, permissions: Permissions) -> Result<KernelBench, String> {
        let olt = OltConfig::measured(OLT_MAC, Some(Oui([0x00, 0x00, 0x5E])));
        kernel_daemon_with(state, options, permissions, &kernel_config(), olt)
    }

    fn kernel_daemon_with(
        state: sim::State,
        options: Options,
        permissions: Permissions,
        config: &str,
        olt: OltConfig,
    ) -> Result<KernelBench, String> {
        let settings = Settings::from_text(config).unwrap();
        let kernel = sim::Kernel::new(state);
        let shared = kernel.state.clone();
        let transport: Box<dyn Transport> = Box::new(kernel);
        let hardware = Hardware::Kernel(Kernel::open(transport, permissions, settings.onu.mac.0)?);
        let now = Rc::new(Cell::new(0));
        let mut olt = Olt::new(olt);
        olt.start(0);
        let wire = Wire { olt, now: now.clone(), queue: VecDeque::new(), sent: Vec::new() };
        let log = Logger::new(Level::Warning, false);
        let onu = Onu::new(settings.onu.clone(), permissions);
        Ok((Daemon::new(onu, hardware, wire, TxGate::new(options), log), now, shared))
    }

    /// Runs the loop until `until`, the kernel's clock following the
    /// daemon's.
    fn run_kernel(d: &mut Daemon<Wire>, now: &Rc<Cell<u64>>, shared: &Shared, until: u64) {
        let clock = {
            let now = now.clone();
            move || now.get()
        };
        let mut last = now.get();
        while now.get() < until {
            d.turn(&clock).unwrap();
            shared.borrow_mut().advance(now.get() - last);
            last = now.get();
        }
    }

    const ARMED: Options = Options { transmit: true, arm_laser: true };

    #[test]
    fn the_kernel_platform_brings_a_link_into_service_under_an_unlocked_session() {
        let (mut d, now, shared) = kernel_daemon(tx_kernel(), ARMED, Permissions::transmit_and_laser()).unwrap();
        d.start(0);
        run_kernel(&mut d, &now, &shared, 3_000);
        assert_eq!(*d.io.olt.verdict(), Verdict::InService);
        assert!(d.onu.in_service());
        {
            let k = shared.borrow();
            assert!(k.armed && k.laser && k.registered);
            assert!(matches!(k.session, Some((_, _, _, true))));
            assert_eq!((k.traffic, k.encrypted), (1, 1));
            // The key the OLT was sent is the one the kernel was given.
            let number = d.io.olt.active_key().unwrap();
            let loaded = k.keys.iter().find(|key| key.1 == number).unwrap();
            assert_eq!(d.io.olt.key(number).unwrap(), &loaded.2[..]);
        }
        // Stopping the daemon takes everything back, in the kernel too.
        d.stop();
        assert!(shared.borrow().dark());
        assert!(!shared.borrow().keys.iter().any(|_| true));
    }

    #[test]
    fn a_listening_daemon_sends_the_kernel_no_command() {
        let (mut d, now, shared) = kernel_daemon(tx_kernel(), Options::default(), Permissions::LISTEN_ONLY).unwrap();
        d.start(0);
        run_kernel(&mut d, &now, &shared, 5_000);
        d.stop();
        let k = shared.borrow();
        assert!(k.journal.is_empty(), "{:?}", k.journal);
        assert!(k.session.is_none() && k.dark() && !k.lit);
        assert!(d.io.sent.is_empty());
    }

    #[test]
    fn a_daemon_without_the_laser_right_never_arms_the_kernel() {
        let transmit = Options { transmit: true, arm_laser: false };
        let (mut d, now, shared) = kernel_daemon(tx_kernel(), transmit, Permissions::transmit()).unwrap();
        d.start(0);
        run_kernel(&mut d, &now, &shared, 5_000);
        let k = shared.borrow();
        assert!(matches!(k.session, Some((_, _, _, false))));
        assert!(k.dark() && !k.lit);
        // It forced the dark state at start, and asked for nothing else
        // that could open a gate.
        assert_eq!(
            k.journal[..3],
            [(cmd::SESSION_OPEN, Ok(())), (cmd::SET_REGISTRATION, Ok(())), (cmd::SET_LASER, Ok(()))]
        );
        assert!(k.journal.iter().all(|(_, result)| result.is_ok()));
        assert!(!d.onu.in_service());
    }

    #[test]
    fn a_kernel_that_will_not_transmit_stops_the_daemon_at_start() {
        let open =
            |state: sim::State| kernel_daemon(state, ARMED, Permissions::transmit_and_laser()).map(|_| ()).unwrap_err();
        assert!(open(sim::State::default()).contains("built without transmit support"));
        assert!(open(sim::State { tx_built: true, ..sim::State::default() }).contains("device tree"));
        assert!(open(sim::State { mac: [2, 0, 0, 0, 0, 9], ..tx_kernel() }).contains("another unit"));
        assert!(open(sim::State { tripped: 1, ..tx_kernel() }).contains("locked until reboot"));
        assert!(open(sim::State { foreign_session: true, ..tx_kernel() }).contains("another process"));
        assert!(open(sim::State { present: false, ..tx_kernel() }).contains("EPON driver"));
    }

    #[test]
    fn a_daemon_that_hangs_loses_its_session_and_does_not_get_it_back() {
        let (mut d, now, shared) = kernel_daemon(tx_kernel(), ARMED, Permissions::transmit_and_laser()).unwrap();
        d.start(0);
        run_kernel(&mut d, &now, &shared, 3_000);
        assert!(d.onu.in_service() && shared.borrow().registered);
        // The loop stops turning for longer than the session allows.
        shared.borrow_mut().advance(u64::from(crate::platform::SESSION_TIMEOUT_MS) + 1);
        assert!(shared.borrow().dark() && shared.borrow().session.is_none());
        // It wakes up: the link is gone, and nothing it asks is granted.
        let before = shared.borrow().journal.len();
        run_kernel(&mut d, &now, &shared, 10_000);
        assert!(!d.onu.in_service());
        let k = shared.borrow();
        assert!(k.dark() && k.session.is_none());
        assert_eq!(k.journal[before], (cmd::KEEPALIVE, Err(Refusal::NoSession)));
        assert!(k.journal[before..].iter().all(|(_, result)| result.is_err()));
    }

    #[test]
    fn a_daemon_that_dies_leaves_the_kernel_dark() {
        let (mut d, now, shared) = kernel_daemon(tx_kernel(), ARMED, Permissions::transmit_and_laser()).unwrap();
        d.start(0);
        run_kernel(&mut d, &now, &shared, 3_000);
        assert!(shared.borrow().registered && shared.borrow().traffic == 1);
        // No stop(): the process is gone and its socket with it.
        drop(d);
        let k = shared.borrow();
        assert!(k.dark() && k.session.is_none() && k.keys.is_empty());
    }

    /// The sequence of a live line, every Set read back, on the kernel
    /// platform and without the bring-up policy: the user port is applied
    /// through the user traffic gate, the rules are checked and kept.
    #[test]
    fn the_measured_line_is_provisioned_without_acknowledging_what_was_not_done() {
        let settings = Settings::from_text(&kernel_config()).unwrap();
        assert!(!settings.onu.policy.acknowledge_unapplied);
        let (mut d, now, shared) = kernel_daemon(tx_kernel(), ARMED, Permissions::transmit_and_laser()).unwrap();
        d.start(0);
        run_kernel(&mut d, &now, &shared, 3_000);
        assert_eq!(*d.io.olt.verdict(), Verdict::InService, "{:?}", d.io.olt.completed());
        assert!(d.io.olt.completed().contains(&"read back: PON-port rules"));
        assert_eq!(d.onu.rules().len(), 4);
        let k = shared.borrow();
        assert_eq!((k.traffic, k.encrypted), (1, 1));
        // The traffic was opened once, by the enable after the port came
        // back, and every command the daemon sent was granted.
        let traffic: Vec<_> = k.journal.iter().filter(|(c, _)| *c == cmd::SET_TRAFFIC).collect();
        assert_eq!(traffic, [&(cmd::SET_TRAFFIC, Ok(()))]);
        assert!(k.journal.iter().all(|(_, result)| result.is_ok()), "{:?}", k.journal);
    }

    #[test]
    fn without_a_policy_for_them_the_rules_end_the_registration() {
        let olt = OltConfig::measured(OLT_MAC, Some(Oui([0x00, 0x00, 0x5E])));
        let config = kernel_config_with("zero_missing_counters = true");
        let (mut d, now, shared) =
            kernel_daemon_with(tx_kernel(), ARMED, Permissions::transmit_and_laser(), &config, olt).unwrap();
        d.start(0);
        run_kernel(&mut d, &now, &shared, 3_000);
        assert_eq!(
            *d.io.olt.verdict(),
            Verdict::Deregistered(Reason::SetRefused {
                step: "user-port rules",
                variable: Variable::action(0x0502),
                status: status::HARDWARE_FAILURE,
            })
        );
        // The user port was applied: the OLT got as far as the rules.
        assert!(d.io.olt.completed().contains(&"read back: user port disabled"));
        assert_eq!(shared.borrow().traffic, 0);
    }

    /// The configuration of the first sessions on a line still works.
    #[test]
    fn the_bring_up_policy_still_reaches_service() {
        for olt in [
            OltConfig::new(OLT_MAC, Some(Oui([0x00, 0x00, 0x5E]))),
            OltConfig::measured(OLT_MAC, Some(Oui([0x00, 0x00, 0x5E]))),
        ] {
            let config = kernel_config_with("acknowledge_unapplied = true");
            let (mut d, now, shared) =
                kernel_daemon_with(tx_kernel(), ARMED, Permissions::transmit_and_laser(), &config, olt).unwrap();
            d.start(0);
            run_kernel(&mut d, &now, &shared, 3_000);
            assert_eq!(*d.io.olt.verdict(), Verdict::InService);
            assert_eq!(shared.borrow().traffic, 1);
        }
    }

    #[test]
    fn the_kernel_platform_is_accepted_with_the_laser_flags() {
        let dir = std::env::temp_dir().join(format!("oamd-kernel-permit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("laser-permit");
        std::fs::write(&path, "00:00:5E:00:53:01\n").unwrap();
        let text = format!("{}[safety]\nlaser_permit = \"{}\"\n", kernel_config(), path.display());
        let settings = Settings::from_text(&text).unwrap();
        assert_eq!(permissions(&settings, ARMED), Ok(Permissions::transmit_and_laser()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
