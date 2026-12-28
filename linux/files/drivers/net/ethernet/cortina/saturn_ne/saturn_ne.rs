// SPDX-License-Identifier: GPL-2.0-or-later

//! Cortina Access CA8271x network engine: front ports through the forwarding
//! engine.
//!
//! The 10G ports and the PON MAC of the CA8271x ("Saturn SFU") only exchange
//! frames with the CPU through the forwarding engine of the SoC: a frame
//! received on a front port is classified, queued by the traffic manager and
//! handed to a CPU port of the queue manager, which stores it in memory
//! buffers; the CPU sends through a DMA engine, with a tag that names the
//! egress port. This driver sets that path up and gives every front port
//! described in the device tree a network device.
//!
//! Each front port is paired with a CPU port of its own and isolated from the
//! other front ports: the devices behave as independent interfaces. The
//! pairing is the only forwarding rule programmed, so that a later change can
//! let the hardware bridge two front ports while the CPU ports keep carrying
//! the traffic of the device itself.
//!
//! Two kinds of front ports are handled. The XFI ports (logical ports 5 and
//! 6) are a 10G MAC with a PCS and a serdes that run 10GBASE-R or 1000BASE-X,
//! managed by phylink. The PON port (7) is a 10G-EPON MAC: it is brought up
//! receive only, with its transmitter gated, and appears as one network
//! device per LLID index in use, the link and the broadcast channel; see
//! `epon_core.rs` for the rules that keep it silent and `pon.rs` for its
//! control interface.
//!
//! The layer-3 engine of the SoC can route between the VLANs of one front
//! port without the CPU: see `l3fe.rs`. It is programmed at probe and left
//! out of the path of every frame. A flow table that offloads to the port
//! puts it in for as long as it holds the port; `l3_path=1` on the command
//! line of the kernel, or the `l3fe` file of the driver in debugfs, does so
//! for whoever routes by hand. With `flow_accounting=1` the driver counts
//! what the engine routes by station of the local network: see
//! `stations.rs`, and `flow_ctl.rs` for how user space reads it.
//!
//! The register descriptions this driver follows are those of the open
//! CA8271A register map; the frame formats on the CPU side (receive
//! descriptor, CPU tag, transmit descriptor and header block) are described
//! there too.

use kernel::debugfs;
use kernel::device::property::FwNode;
use kernel::io::mem::DevresIoMem;
use kernel::net::dev::{Registration, Syscon};
use kernel::net::netlink;
use kernel::prelude::*;
use kernel::reset::Reset;
use kernel::sync::aref::ARef;
use kernel::sync::Arc;
use kernel::time::{delay::fsleep, Delta};
use kernel::uaccess::UserSliceReader;
use kernel::{device, platform};

mod engine;
mod epon_core;
mod flow_ctl;
mod frame;
mod l3fe;
mod l3fe_core;
mod l3fe_ctl;
mod laser;
mod offload;
mod pon;
mod port;
mod regs;
mod stations;
mod watch;
mod xfi;

use engine::Engine;
use epon_core::{Config, Mode, EPON_SIZE, NO_STATION};
use laser::LaserSampler;
use pon::{Ctl, PonControl, PonHw};
use port::{Kind, Port, PortConfig};
use regs::{NE_SIZE, PORT_PON, PORT_PON_LLID0};

/// Block resets of the engine, in release order.
const RESETS: [&CStr; 7] = [c"ni", c"l2fe", c"l2tm", c"l3fe", c"tqm", c"dma", c"fbm"];

/// The files of the driver in debugfs.
struct Debug {
    _l3fe: Pin<KBox<debugfs::File<Arc<Engine>>>>,
    _counters: Pin<KBox<debugfs::File<Arc<Engine>>>>,
    _pon: Pin<KBox<debugfs::File<Arc<Engine>>>>,
    _cpu: Pin<KBox<debugfs::File<Arc<Engine>>>>,
    _laser: Option<Pin<KBox<debugfs::File<Arc<LaserSampler>>>>>,
    _dir: debugfs::Dir,
}

/// Takes `fault <none|forward|egress|read>...` on a bench kernel whose PON
/// has no fibre: the switches towards the PON then refuse those writes, or
/// every read back, until `fault none`. `stray <class>` opens one entry of
/// the switch of the routed frames behind the back of the control state,
/// for its audit to catch.
#[cfg(CONFIG_CORTINA_SATURN_NE_FAULTS)]
fn pon_fault(ne: &Engine, line: &str) -> Result {
    let mut words = line.split_ascii_whitespace();
    let stray = match words.next() {
        Some("fault") => false,
        Some("stray") => true,
        _ => return Err(EINVAL),
    };
    // Never with light on the receiver, nor when it cannot be told.
    let dark = pon::ctl().map_or(false, |c| !c.signal());
    if stray {
        let class = match (words.next().map(|w| w.parse::<u32>()), words.next()) {
            (Some(Ok(class)), None) => class,
            _ => return Err(EINVAL),
        };
        if !dark {
            pr_warn!("pon_tables: stray entry refused, the PON may have a fibre\n");
            return Err(EPERM);
        }
        pr_warn!("pon_tables: class {} of the switch towards the PON opened from outside the state\n", class);
        return ne.pon_stray(class);
    }
    let mut faults = 0;
    for w in words {
        faults |= match w {
            "none" => 0,
            "forward" => engine::FAULT_FORWARD,
            "egress" => engine::FAULT_EGRESS,
            "read" => engine::FAULT_READ,
            _ => return Err(EINVAL),
        };
    }
    if faults != 0 && !dark {
        pr_warn!("pon_tables: fault refused, the PON may have a fibre\n");
        return Err(EPERM);
    }
    pr_warn!("pon_tables: faults {:#x} injected into the switches towards the PON\n", faults);
    ne.set_pon_faults(faults)
}

#[cfg(not(CONFIG_CORTINA_SATURN_NE_FAULTS))]
fn pon_fault(_ne: &Engine, _line: &str) -> Result {
    Err(EPERM)
}

/// Longest text one write to the command file may bring.
const COMMAND_MAX: usize = 512;

impl Debug {
    /// `l3fe` shows the state of the layer-3 engine and takes the commands
    /// of `l3fe_ctl.rs`; `l3fe_counters` tells where routed frames are lost.
    /// `cpu_path` tells whether the frames of the CPU ports are copied, and
    /// how many were not; it takes `copy` and `in-place`.
    /// `pon_laser` shows the sampler of the transmit-detect line of the PON
    /// optical module and takes its test commands (`laser.rs`).
    fn new(engine: &Arc<Engine>, laser: Option<&Arc<LaserSampler>>) -> Result<Self> {
        let dir = debugfs::Dir::new(c"saturn_ne");
        let l3fe = KBox::pin_init(
            dir.read_write_callback_file(
                c"l3fe",
                engine.clone(),
                &|ne: &Arc<Engine>, f: &mut kernel::fmt::Formatter<'_>| ne.l3_show(f),
                &|ne: &Arc<Engine>, reader: &mut UserSliceReader| {
                    let mut text = [0u8; COMMAND_MAX];
                    let text = text.get_mut(..reader.len()).ok_or(E2BIG)?;
                    reader.read_slice(text)?;
                    let text = core::str::from_utf8(text).map_err(|_| EINVAL)?;
                    for line in text.lines().filter(|l| !l.trim().is_empty()) {
                        l3fe_ctl::command(ne, line)?;
                    }
                    Ok(())
                },
            ),
            GFP_KERNEL,
        )?;
        let counters = KBox::pin_init(
            dir.read_callback_file(
                c"l3fe_counters",
                engine.clone(),
                &|ne: &Arc<Engine>, f: &mut kernel::fmt::Formatter<'_>| ne.l3_show_counters(f),
            ),
            GFP_KERNEL,
        )?;
        // The switches towards the PON as the engine holds them, read
        // under the lock of their writes: the only way to read them while
        // the driver runs.
        let pon = KBox::pin_init(
            dir.read_write_callback_file(
                c"pon_tables",
                engine.clone(),
                &|ne: &Arc<Engine>, f: &mut kernel::fmt::Formatter<'_>| ne.pon_show(f),
                &|ne: &Arc<Engine>, reader: &mut UserSliceReader| {
                    let mut text = [0u8; COMMAND_MAX];
                    let text = text.get_mut(..reader.len()).ok_or(E2BIG)?;
                    reader.read_slice(text)?;
                    let text = core::str::from_utf8(text).map_err(|_| EINVAL)?;
                    for line in text.lines().filter(|l| !l.trim().is_empty()) {
                        pon_fault(ne, line)?;
                    }
                    Ok(())
                },
            ),
            GFP_KERNEL,
        )?;
        let cpu = KBox::pin_init(
            dir.read_write_callback_file(
                c"cpu_path",
                engine.clone(),
                &|ne: &Arc<Engine>, f: &mut kernel::fmt::Formatter<'_>| ne.cpu_path_show(f),
                &|ne: &Arc<Engine>, reader: &mut UserSliceReader| {
                    let mut text = [0u8; 16];
                    let text = text.get_mut(..reader.len()).ok_or(E2BIG)?;
                    reader.read_slice(text)?;
                    ne.cpu_path_set(core::str::from_utf8(text).map_err(|_| EINVAL)?)
                },
            ),
            GFP_KERNEL,
        )?;
        let laser = match laser {
            Some(l) => Some(KBox::pin_init(
                dir.read_write_callback_file(
                    c"pon_laser",
                    l.clone(),
                    &|l: &Arc<LaserSampler>, f: &mut kernel::fmt::Formatter<'_>| l.show(f),
                    &|l: &Arc<LaserSampler>, reader: &mut UserSliceReader| l.command(reader),
                ),
                GFP_KERNEL,
            )?),
            None => None,
        };
        Ok(Self {
            _l3fe: l3fe,
            _counters: counters,
            _pon: pon,
            _cpu: cpu,
            _laser: laser,
            _dir: dir,
        })
    }
}

/// A bound network engine. The ports go first, then the control of the PON,
/// which closes it.
struct SaturnNe {
    _debug: Debug,
    _flows: Option<netlink::Registration>,
    _ports: KVec<Registration<Port>>,
    _pon: Option<PonControl>,
    _engine: Arc<Engine>,
}

struct SaturnNeDriver;

kernel::of_device_table!(
    OF_TABLE,
    <SaturnNeDriver as platform::Driver>::IdInfo,
    [(kernel::of::DeviceId::new(c"cortina,ca8271a-ne"), ())]
);

/// Reads the list of serdes writes for one rate of XFI port `x`: from the
/// port node, else from a firmware file, else none.
fn serdes_table(
    dev: &device::Device,
    node: &FwNode,
    property: &CStr,
    x: u32,
    mode: &str,
) -> Result<KVec<u32>> {
    settings(dev, node, property, fmt!("cortina/ca8271a-xfi{}-{}.bin", x, mode), xfi::table_valid)
}

/// Reads a list of serdes writes, as pairs of offset and value: from the
/// property `property` of `node`, else from the firmware file `file`, else
/// none.
fn settings(
    dev: &device::Device,
    node: &FwNode,
    property: &CStr,
    file: core::fmt::Arguments<'_>,
    valid: fn(&[u32]) -> bool,
) -> Result<KVec<u32>> {
    if let Ok(n) = node.property_count_elem::<u32>(property) {
        let t = node
            .property_read_array_vec::<u32>(property, n)?
            .required_by(dev)?;
        if !valid(&t) {
            dev_err!(dev, "{}: malformed list of serdes settings\n", property);
            return Err(EINVAL);
        }
        return Ok(t);
    }
    settings_fw(dev, file, valid)
}

#[cfg(CONFIG_RUST_FW_LOADER_ABSTRACTIONS)]
fn settings_fw(
    dev: &device::Device,
    file: core::fmt::Arguments<'_>,
    valid: fn(&[u32]) -> bool,
) -> Result<KVec<u32>> {
    use kernel::firmware::Firmware;
    use kernel::str::CString;

    let mut t = KVec::new();
    let name = CString::try_from_fmt(file)?;
    let Ok(fw) = Firmware::request_nowarn(&name, dev) else {
        return Ok(t);
    };
    for w in fw.data().chunks_exact(4) {
        t.push(u32::from_le_bytes([w[0], w[1], w[2], w[3]]), GFP_KERNEL)?;
    }
    if fw.data().len() % 8 != 0 || !valid(&t) {
        dev_err!(dev, "{}: malformed list of serdes settings\n", &*name);
        return Err(EINVAL);
    }
    Ok(t)
}

#[cfg(not(CONFIG_RUST_FW_LOADER_ABSTRACTIONS))]
fn settings_fw(
    _dev: &device::Device,
    _file: core::fmt::Arguments<'_>,
    _valid: fn(&[u32]) -> bool,
) -> Result<KVec<u32>> {
    Ok(KVec::new())
}

/// What the node of the PON port says of the board.
fn pon_config(dev: &device::Device, node: &FwNode) -> Result<Config> {
    let mode = match node
        .property_read::<kernel::str::CString>(c"cortina,pon-mode")
        .optional()
    {
        None => Mode::Down10Up1,
        Some(m) if m.to_bytes() == b"10g-1g" => Mode::Down10Up1,
        Some(m) if m.to_bytes() == b"10g-10g" => Mode::Sym10,
        Some(_) => {
            dev_err!(dev, "pon: unknown cortina,pon-mode\n");
            return Err(EINVAL);
        }
    };
    // The polarity of the burst enable is board wiring between the serdes
    // and the optical module: there is no safe guess. It is a two-bit
    // select; a description written for a one-bit polarity is refused
    // rather than read as another value of the select.
    if node.property_present(c"cortina,burst-polarity") {
        dev_err!(
            dev,
            "pon: cortina,burst-polarity is not read any more: give the two-bit polarity select of the burst-enable output as cortina,burst-enable-select\n"
        );
        return Err(EINVAL);
    }
    let burst_select = match node
        .property_read::<u32>(c"cortina,burst-enable-select")
        .optional()
    {
        Some(p) if p <= 3 => p as u8,
        _ => {
            dev_err!(dev, "pon: cortina,burst-enable-select (0 to 3) is required\n");
            return Err(EINVAL);
        }
    };
    // What the pull resistors of the board and of the module do to the
    // lines the SoC releases cannot be read from a register: the board
    // description must say it, from a measurement.
    let dark_when_released = node.property_read_bool(c"cortina,pon-dark-when-released");
    let detector = !node.property_read_bool(c"cortina,pon-no-laser-detector");
    let broadcast_index = node
        .property_read::<u32>(c"cortina,broadcast-llid-index")
        .or(31);
    if !(1..32).contains(&broadcast_index) {
        return Err(EINVAL);
    }
    let tx_allowed = node.property_read_bool(c"cortina,pon-tx-allowed");
    let mac = match node.property_count_elem::<u8>(c"local-mac-address") {
        Ok(6) => {
            let a = node
                .property_read_array_vec::<u8>(c"local-mac-address", 6)?
                .required_by(dev)?;
            Some([a[0], a[1], a[2], a[3], a[4], a[5]])
        }
        // Enough to listen. Nothing is transmitted before the device of the
        // link is given the address of the unit.
        _ => None,
    };
    if mac.is_some_and(|m| m[0] & 1 != 0 || m == [0; 6]) {
        return Err(EINVAL);
    }
    if tx_allowed && mac.is_none() {
        dev_info!(
            dev,
            "pon: no station address in the device tree: the link registers with the one its network device is given\n"
        );
    }
    Ok(Config {
        mode,
        mac,
        burst_select,
        dark_when_released,
        detector,
        broadcast_index: broadcast_index as u8,
        tx_allowed,
    })
}

/// Brings the PON MAC up, receive only, and gives the link and the
/// broadcast channel a network device each. A PON that cannot be brought up
/// is left dark and does not prevent the other ports from working.
fn pon_probe(
    pdev: &platform::Device<device::Core<'_>>,
    engine: &Arc<Engine>,
    node: ARef<FwNode>,
    ports: &mut KVec<Registration<Port>>,
) -> Result<Option<PonControl>> {
    let dev: &device::Device = pdev.as_ref();

    // The registers first: from here on the transmitter is gated, whatever
    // the rest decides.
    let Some(io) = pdev.io_request_by_index(1) else {
        dev_err!(dev, "pon: no register range for the EPON MAC\n");
        return Err(ENODEV);
    };
    let io: DevresIoMem<EPON_SIZE> = io.iomap_sized::<EPON_SIZE>()?.into_devres()?;
    let Some(soc) = Syscon::from_phandle(dev, c"cortina,syscon")? else {
        dev_err!(dev, "pon: cortina,syscon is required\n");
        return Err(ENODEV);
    };
    let mut hw = PonHw::take(&node, io, soc, engine.clone())?;
    // The watch on the light, with its own handle on the register map: it
    // samples from the interrupt of a timer. Without it nothing is armed.
    let limit = module_parameters::laser_watch_ms.value();
    match Syscon::from_phandle(dev, c"cortina,syscon")
        .and_then(|soc| soc.ok_or(ENODEV))
        .and_then(|soc| LaserSampler::new(soc, limit))
    {
        Ok(laser) => hw.set_laser(laser),
        Err(e) => dev_err!(dev, "pon: no laser watch ({:?}): transmission cannot be armed\n", e),
    }

    let config = pon_config(dev, &node)?;
    let select = config.burst_select;
    let mac = config.mac;
    let broadcast = u32::from(config.broadcast_index);
    let mode = match config.mode {
        Mode::Down10Up1 => "10g-1g",
        Mode::Sym10 => "10g-10g",
    };
    let profile = settings(
        dev,
        &node,
        c"cortina,serdes-epon",
        fmt!("cortina/ca8271a-pon-epon-{}.bin", mode),
        |list| list.len() % 2 == 0,
    )?;
    if let Err(e) = epon_core::profile_check(&profile, select) {
        dev_err!(
            dev,
            "pon: list of serdes settings refused ({:?}): only analog registers and the bits that have a role there, the first control registers, no test, override or forcing bit, and the burst-enable output as the driver programs it\n",
            e
        );
        return Err(EINVAL);
    }
    if profile.is_empty() {
        dev_warn!(dev, "pon: no serdes analog settings, keeping the current ones\n");
    }
    let (control, up) = Ctl::start(dev, hw, config, profile)?;
    if !up {
        return Ok(Some(control));
    }

    let label = node
        .property_read::<kernel::str::CString>(c"label")
        .optional();
    let label = label.as_deref().and_then(|l| l.to_str().ok()).unwrap_or("pon");
    for (index, suffix) in [(0, ""), (broadcast, "-bc")] {
        let cpu = ports.len() as u32;
        if cpu >= 8 {
            break;
        }
        let cfg = PortConfig {
            serdes_10g: KVec::new(),
            serdes_1g: KVec::new(),
            irq: pdev.optional_irq_by_index(cpu).ok().map(|r| r.irq()),
            // The dying gasp goes out on the link, not the broadcast channel.
            gasp_irq: if index == 0 {
                pdev.optional_irq_by_name(c"dying-gasp").ok().map(|r| r.irq())
            } else {
                None
            },
            fwnode: node.clone(),
            kind: Kind::Pon {
                index,
                ctl: control.ctl().clone(),
            },
            name: Some(kernel::str::CString::try_from_fmt(fmt!("{}{}", label, suffix))?),
            addr: Some(mac.unwrap_or(NO_STATION)),
            port: PORT_PON_LLID0 + index,
            cpu,
        };
        ports.push(Port::register(dev, engine.clone(), cfg)?, GFP_KERNEL)?;
    }
    Ok(Some(control))
}

fn probe(pdev: &platform::Device<device::Core<'_>>) -> Result<SaturnNe> {
    let dev: &device::Device = pdev.as_ref();

    // Start from the reset state of every block: the driver relies on tables
    // that read zero and on empty buffer pools.
    let mut resets = KVec::new();
    for name in RESETS {
        if let Some(r) = Reset::get_optional(dev, Some(name))? {
            resets.push(r, GFP_KERNEL)?;
        }
    }
    for r in resets.iter().rev() {
        r.assert()?;
    }
    fsleep(Delta::from_millis(1));
    for r in resets.iter() {
        r.deassert()?;
        fsleep(Delta::from_millis(1));
    }

    let io = pdev
        .io_request_by_index(0)
        .ok_or(ENODEV)?
        .iomap_sized::<NE_SIZE>()?
        .into_devres()?;
    let soc = Syscon::from_phandle(dev, c"cortina,syscon")?;
    let fwd_buffers = module_parameters::fwd_buffers.value() as usize;
    let engine = Arc::pin_init(Engine::new(dev, io, soc, fwd_buffers)?, GFP_KERNEL)?;
    engine.init().inspect_err(|e| {
        dev_err!(dev, "engine initialisation failed: {:?}\n", e);
    })?;
    // The CPU path does not need the layer-3 engine.
    match engine.l3_init() {
        Ok(()) => dev_info!(
            dev,
            "layer-3 engine ready, forwarding pool of {} buffers\n",
            engine.fwd_buffers()
        ),
        Err(e) => dev_warn!(dev, "layer-3 engine not available ({:?})\n", e),
    }

    // Routing does not need the accounting either.
    engine.l3_set_tunnel_accounting(module_parameters::tunnel_accounting.value());
    if module_parameters::flow_accounting.value() {
        if let Err(e) = engine.l3_set_accounting(true) {
            dev_warn!(dev, "routed frames are not counted by station ({:?})\n", e);
        }
    }

    let flows = flow_ctl::register(&engine)
        .inspect_err(|e| dev_warn!(dev, "no interface to the accounting ({:?})\n", e))
        .ok();

    let mut ports = KVec::new();
    let mut pon = None;
    let root = dev.fwnode().ok_or(ENODEV)?;
    let Some(list) = root.get_child_by_name(c"ethernet-ports") else {
        dev_warn!(dev, "no port described\n");
        return Ok(SaturnNe {
            _debug: Debug::new(&engine, None)?,
            _flows: flows,
            _ports: ports,
            _pon: pon,
            _engine: engine,
        });
    };
    for node in list.children() {
        let port: u32 = node.property_read(c"reg").required_by(dev)?;
        if port == PORT_PON {
            if pon.is_none() {
                match pon_probe(pdev, &engine, node, &mut ports) {
                    Ok(control) => pon = control,
                    Err(e) => dev_err!(
                        dev,
                        "pon: not started ({:?}), transmitter gated, module without supply\n",
                        e
                    ),
                }
            }
            continue;
        }
        if port != 5 && port != 6 {
            dev_warn!(dev, "port {}: not a front port of this driver\n", port);
            continue;
        }
        // CPU ports and their interrupts are handed out in node order.
        let cpu = ports.len() as u32;
        if cpu >= 8 {
            break;
        }
        let x = port - 5;
        let cfg = PortConfig {
            serdes_10g: serdes_table(dev, &node, c"cortina,serdes-10gbase-r", x, "10gbase-r")?,
            serdes_1g: serdes_table(dev, &node, c"cortina,serdes-1000base-x", x, "1000base-x")?,
            irq: pdev.optional_irq_by_index(cpu).ok().map(|r| r.irq()),
            gasp_irq: None,
            fwnode: node,
            kind: Kind::Xfi(x),
            name: None,
            addr: None,
            port,
            cpu,
        };
        ports.push(Port::register(dev, engine.clone(), cfg)?, GFP_KERNEL)?;
    }

    if module_parameters::l3_path.value() {
        if let Err(e) = engine.l3_set_path(true) {
            dev_warn!(dev, "frames are not sent through the layer-3 engine ({:?})\n", e);
        }
    }

    Ok(SaturnNe {
        _debug: Debug::new(&engine, pon.as_ref().and_then(|p| p.laser()))?,
        _flows: flows,
        _ports: ports,
        _pon: pon,
        _engine: engine,
    })
}

impl platform::Driver for SaturnNeDriver {
    type IdInfo = ();
    type Data<'bound> = SaturnNe;
    const OF_ID_TABLE: Option<kernel::of::IdTable<Self::IdInfo>> = Some(&OF_TABLE);

    fn probe<'bound>(
        pdev: &'bound platform::Device<device::Core<'_>>,
        _info: Option<&'bound Self::IdInfo>,
    ) -> impl PinInit<Self::Data<'bound>, Error> + 'bound {
        probe(pdev)
    }
}

kernel::module_platform_driver! {
    type: SaturnNeDriver,
    name: "saturn_ne",
    description: "Cortina Access CA8271x network engine ports",
    license: "GPL",
    params: {
        fwd_buffers: u32 {
            default: 1024,
            description: "Buffers of 2048 bytes for the frames forwarded between front ports; 0 for none",
        },
        l3_path: bool {
            default: false,
            description: "Send the frames of the front port through the layer-3 engine",
        },
        flow_accounting: bool {
            default: false,
            description: "Count the frames the layer-3 engine routes by station of the local network",
        },
        tunnel_accounting: bool {
            default: false,
            description: "With flow_accounting, copy a tunnel for each station that sends through it, to count these frames too",
        },
        max_mtu: u32 {
            default: 1946,
            description: "Largest MTU of the ports, from 1500 to 9000; above 1946 a frame takes several buffers of the queue manager, which is not tried on hardware",
        },
        laser_watch_ms: u32 {
            default: 3000,
            description: "Time the transmit-detect line of the PON optical module may stay high before the port trips, at most 10000; 0: no watch, and transmission can never be armed",
        },
    },
}
