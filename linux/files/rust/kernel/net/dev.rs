// SPDX-License-Identifier: GPL-2.0

//! Network devices, enough for a simple management-class MAC driver.
//!
//! This models the slice of `struct net_device` such a driver needs: a device
//! that is allocated with private data, configured, registered, and torn down,
//! with the usual `ndo_*` callbacks, basic `ethtool` support, NAPI receive and
//! a PHY attached through phylib. It is intentionally small; it is not a
//! general network-device abstraction.
//!
//! The private data `T::Data` lives inside the C `net_device` (its private
//! area). It is pinned there for the life of the device and dropped, together
//! with the device, when the [`Registration`] is dropped.

use crate::net::napi::Napi;
use crate::net::skb::SkBuff;
use crate::{
    bindings, device,
    error::*,
    prelude::*,
    types::{Opaque, ScopeGuard},
};
use core::marker::PhantomData;
use core::ptr::NonNull;

/// Result of a transmit callback.
pub enum TxResult {
    /// The frame was accepted (and its buffer consumed by the driver).
    Ok,
    /// The device is busy; the buffer is handed back to the stack unchanged.
    Busy(SkBuff),
}

/// A network device (`struct net_device`).
///
/// # Invariants
///
/// A shared reference asserts the device is valid and that its methods are
/// safe to call in the current context.
#[repr(transparent)]
pub struct Device(Opaque<bindings::net_device>);

impl Device {
    /// # Safety
    ///
    /// `ptr` must point at a valid `net_device` for the duration of `'a`.
    pub(crate) unsafe fn from_raw<'a>(ptr: *mut bindings::net_device) -> &'a Self {
        // CAST: transparent wrapper.
        unsafe { &*ptr.cast::<Self>() }
    }

    pub(crate) fn as_raw(&self) -> *mut bindings::net_device {
        self.0.get()
    }

    /// The index of the device.
    pub fn ifindex(&self) -> u32 {
        // SAFETY: valid device; the index does not change while it is
        // registered.
        unsafe { (*self.as_raw()).ifindex as u32 }
    }

    /// Starts the transmit queue.
    pub fn start_queue(&self) {
        // SAFETY: valid device.
        unsafe { bindings::netif_start_queue(self.as_raw()) };
    }

    /// Stops the transmit queue.
    pub fn stop_queue(&self) {
        // SAFETY: valid device.
        unsafe { bindings::netif_stop_queue(self.as_raw()) };
    }

    /// Wakes the transmit queue.
    pub fn wake_queue(&self) {
        // SAFETY: valid device.
        unsafe { bindings::netif_wake_queue(self.as_raw()) };
    }

    /// Records a transmit for the watchdog.
    pub fn trans_update(&self) {
        // SAFETY: valid device.
        unsafe { bindings::netif_trans_update(self.as_raw()) };
    }

    /// The current MTU. It may change at any time, under the RTNL lock:
    /// read it where it is used, not once for good.
    pub fn mtu(&self) -> u32 {
        // SAFETY: valid device.
        unsafe { bindings::netdev_mtu(self.as_raw()) }
    }

    /// Sets the MTU. Only [`Driver::change_mtu`] calls this, once the core
    /// has checked the value against the range of the device.
    pub fn set_mtu(&self, mtu: u32) {
        // SAFETY: valid device.
        unsafe { bindings::netdev_set_mtu(self.as_raw(), mtu) };
    }

    /// The device flags (`IFF_*`).
    pub fn flags(&self) -> u32 {
        // SAFETY: valid device.
        unsafe { bindings::netdev_flags(self.as_raw()) }
    }

    /// Whether the multicast list is empty.
    pub fn mc_empty(&self) -> bool {
        // SAFETY: valid device.
        unsafe { bindings::netdev_mc_empty(self.as_raw()) }
    }

    /// The number of unicast filter entries.
    pub fn uc_count(&self) -> i32 {
        // SAFETY: valid device.
        unsafe { bindings::netdev_uc_count(self.as_raw()) }
    }

    /// The current station address (six bytes).
    pub fn dev_addr(&self) -> [u8; 6] {
        // SAFETY: valid device; `dev_addr` points at six readable bytes.
        let p = unsafe { bindings::netdev_dev_addr(self.as_raw()) };
        let mut a = [0u8; 6];
        // SAFETY: `p` is valid for six bytes.
        unsafe { core::ptr::copy_nonoverlapping(p, a.as_mut_ptr(), 6) };
        a
    }

    /// Sets the station address.
    pub fn set_addr(&self, addr: &[u8; 6]) {
        // SAFETY: valid device, six readable bytes.
        unsafe { bindings::eth_hw_addr_set(self.as_raw(), addr.as_ptr()) };
    }

    /// Sets a random station address.
    pub fn set_random_addr(&self) {
        // SAFETY: valid device.
        unsafe { bindings::eth_hw_addr_random(self.as_raw()) };
    }

    /// Reads the station address from the device tree, if present.
    ///
    /// Returns `Ok(true)` if one was found and set.
    pub fn read_of_addr(&self, dev: &device::Device) -> Result<bool> {
        // SAFETY: valid device and node pointer.
        let np = unsafe { bindings::dev_of_node(dev.as_raw()) };
        // SAFETY: both pointers valid; the call sets the address on success.
        let ret = unsafe { bindings::of_get_ethdev_address(np, self.as_raw()) };
        match ret {
            0 => Ok(true),
            // Propagate a deferral; treat any other failure as "no address",
            // leaving the caller to assign a random one, as the C driver does.
            e if e == -(bindings::EPROBE_DEFER as i32) => Err(Error::from_errno(e)),
            _ => Ok(false),
        }
    }

    /// Sets the interface name, before registration. A `%d` in the name is
    /// replaced by a unit number at registration.
    pub fn set_name(&self, name: &CStr) {
        // SAFETY: valid, not yet registered device; NUL-terminated name.
        unsafe { bindings::netdev_set_name(self.as_raw(), name.as_char_ptr()) };
    }

    /// Reads the station address from a firmware node (a port node of a
    /// multi-port device), if present.
    ///
    /// Returns `Ok(true)` if one was found and set.
    pub fn read_fwnode_addr(&self, fwnode: &device::property::FwNode) -> Result<bool> {
        // SAFETY: valid device and firmware node; the call sets the address
        // on success.
        let ret =
            unsafe { bindings::fwnode_get_ethdev_address(fwnode.as_raw(), self.as_raw()) };
        match ret {
            0 => Ok(true),
            e if e == -(bindings::EPROBE_DEFER as i32) => Err(Error::from_errno(e)),
            _ => Ok(false),
        }
    }

    /// Requests interrupt line `irq` for this device, with [`Driver::irq`] as
    /// the handler. Meant to be called when the interface is brought up, with
    /// the returned handle dropped when it is brought down.
    pub fn request_irq<T: Driver>(&self, irq: u32, name: &'static CStr) -> Result<NapiIrq> {
        // SAFETY: valid device whose private data is live (the device is
        // registered); the handler has the C signature and receives the
        // device back as its cookie.
        to_result(unsafe {
            bindings::netdev_request_irq(
                irq,
                Some(Adapter::<T>::irq_cb),
                name.as_char_ptr(),
                self.as_raw(),
            )
        })?;
        // SAFETY: `as_raw` never returns null.
        Ok(NapiIrq {
            irq,
            ndev: unsafe { NonNull::new_unchecked(self.as_raw()) },
        })
    }

    /// Sets the minimum and maximum MTU.
    pub fn set_mtu_range(&self, min: u32, max: u32) {
        // SAFETY: valid device.
        unsafe { bindings::netdev_set_mtu_range(self.as_raw(), min, max) };
    }

    /// Says that the device gathers a frame from several pieces and wants
    /// `headroom` bytes of room in front of it. Before the registration.
    pub fn set_gather(&self, headroom: u32) {
        // SAFETY: valid device.
        unsafe { bindings::netdev_set_gather(self.as_raw(), headroom) };
    }

    /// Sets the transmit watchdog timeout, in jiffies.
    pub fn set_watchdog_timeo(&self, timeo: i32) {
        // SAFETY: valid device.
        unsafe { bindings::netdev_set_watchdog_timeo(self.as_raw(), timeo) };
    }

    /// Statistics counters updated on the fast paths.
    pub fn add_rx_packets(&self, n: u64) {
        // SAFETY: valid device.
        unsafe { bindings::netdev_add_rx_packets(self.as_raw(), n as _) };
    }
    /// See [`Device::add_rx_packets`].
    pub fn add_rx_bytes(&self, n: u64) {
        unsafe { bindings::netdev_add_rx_bytes(self.as_raw(), n as _) };
    }
    /// See [`Device::add_rx_packets`].
    pub fn add_rx_errors(&self, n: u64) {
        unsafe { bindings::netdev_add_rx_errors(self.as_raw(), n as _) };
    }
    /// See [`Device::add_rx_packets`].
    pub fn add_rx_dropped(&self, n: u64) {
        unsafe { bindings::netdev_add_rx_dropped(self.as_raw(), n as _) };
    }
    /// See [`Device::add_rx_packets`].
    pub fn add_multicast(&self, n: u64) {
        unsafe { bindings::netdev_add_multicast(self.as_raw(), n as _) };
    }
    /// See [`Device::add_rx_packets`].
    pub fn add_tx_packets(&self, n: u64) {
        unsafe { bindings::netdev_add_tx_packets(self.as_raw(), n as _) };
    }
    /// See [`Device::add_rx_packets`].
    pub fn add_tx_bytes(&self, n: u64) {
        unsafe { bindings::netdev_add_tx_bytes(self.as_raw(), n as _) };
    }
    /// See [`Device::add_rx_packets`].
    pub fn add_tx_dropped(&self, n: u64) {
        unsafe { bindings::netdev_add_tx_dropped(self.as_raw(), n as _) };
    }
    /// See [`Device::add_rx_packets`].
    pub fn add_tx_errors(&self, n: u64) {
        unsafe { bindings::netdev_add_tx_errors(self.as_raw(), n as _) };
    }

    /// Connects the PHY referenced by the device tree, with `T::adjust_link`
    /// as the link-change callback. Must be called during set-up.
    pub fn connect_phy<T: Driver>(&self, dev: &device::Device) -> Result<PhyConn> {
        // SAFETY: valid device; node pointer may be null (handled by the call).
        let np = unsafe { bindings::dev_of_node(dev.as_raw()) };
        // SAFETY: valid net_device and node; the handler has the C signature.
        let phy = unsafe {
            bindings::of_phy_get_and_connect(
                self.as_raw(),
                np,
                Some(Adapter::<T>::adjust_link_cb),
            )
        };
        let phy = NonNull::new(phy).ok_or(EPROBE_DEFER)?;
        Ok(PhyConn(phy))
    }
}

/// A device that frames received by another device can be handed to.
///
/// Some hardware delivers the frames of several network devices through one
/// receive path, served by the NAPI context of one of them. The driver keeps
/// one of these per device, takes it when the device is brought up and drops
/// it when the device is brought down: unregistering a device waits for every
/// one of them to be dropped.
///
/// # Invariants
///
/// `self.0` is a valid `net_device` on which this value holds a reference.
pub struct RxTarget(NonNull<bindings::net_device>);

// SAFETY: the reference count and the receive entry point of the stack may
// be used from any thread; the statistics are plain counters.
unsafe impl Send for RxTarget {}
// SAFETY: as above.
unsafe impl Sync for RxTarget {}

impl RxTarget {
    /// Takes a reference on `dev`.
    pub fn new(dev: &Device) -> Self {
        // SAFETY: valid device, by the invariant of `Device`.
        unsafe { bindings::dev_hold(dev.as_raw()) };
        // INVARIANT: a reference was just taken.
        Self(NonNull::from(dev).cast())
    }

    fn dev(&self) -> &Device {
        // SAFETY: valid for as long as the reference is held.
        unsafe { Device::from_raw(self.0.as_ptr()) }
    }

    /// Whether this is `dev`.
    pub fn is(&self, dev: &Device) -> bool {
        self.0.as_ptr() == dev.as_raw()
    }

    /// Hands the stack a frame received for this device, and counts it. The
    /// frame is processed before this returns: it is not kept for
    /// aggregation in the NAPI context of the caller.
    ///
    /// Must be called from a NAPI poll. The counters are updated without a
    /// lock, like those of the frames the device receives itself.
    pub fn receive(&self, mut skb: SkBuff) {
        let dev = self.dev();
        let len = skb.as_ref().len() as u64;
        skb.eth_type_trans(dev);
        dev.add_rx_packets(1);
        dev.add_rx_bytes(len);
        // SAFETY: called with bottom halves disabled; the stack takes
        // ownership of the buffer, which `into_raw` relinquishes.
        unsafe { bindings::netif_receive_skb(skb.into_raw()) };
    }

    /// The current MTU of this device.
    pub fn mtu(&self) -> u32 {
        self.dev().mtu()
    }

    /// Counts a frame for this device that was received with an error.
    pub fn rx_error(&self) {
        self.dev().add_rx_errors(1);
    }

    /// Counts a frame for this device that was dropped.
    pub fn rx_dropped(&self) {
        self.dev().add_rx_dropped(1);
    }
}

impl Clone for RxTarget {
    fn clone(&self) -> Self {
        Self::new(self.dev())
    }
}

impl Drop for RxTarget {
    fn drop(&mut self) {
        // SAFETY: gives back the reference this value holds.
        unsafe { bindings::dev_put(self.0.as_ptr()) };
    }
}

/// A PHY connected to this device through phylib.
///
/// Dropping it disconnects the PHY.
///
/// # Invariants
///
/// `self.0` is a connected `phy_device` until dropped.
pub struct PhyConn(NonNull<bindings::phy_device>);

// SAFETY: the connection is only touched from the device's own serialised
// contexts (open/stop and the link callback).
unsafe impl Send for PhyConn {}
unsafe impl Sync for PhyConn {}

impl PhyConn {
    /// Caps the advertised speed.
    pub fn set_max_speed(&self, speed: u32) {
        // SAFETY: connected PHY.
        unsafe { bindings::phy_set_max_speed(self.0.as_ptr(), speed) };
    }

    /// Prints the attachment summary.
    pub fn attached_info(&self) {
        // SAFETY: connected PHY.
        unsafe { bindings::phy_attached_info(self.0.as_ptr()) };
    }

    /// Starts the PHY state machine.
    pub fn start(&self) {
        // SAFETY: connected PHY.
        unsafe { bindings::phy_start(self.0.as_ptr()) };
    }

    /// Stops the PHY state machine.
    pub fn stop(&self) {
        // SAFETY: connected PHY.
        unsafe { bindings::phy_stop(self.0.as_ptr()) };
    }

    /// Prints the current link status.
    pub fn print_status(&self) {
        // SAFETY: connected PHY.
        unsafe { bindings::phy_print_status(self.0.as_ptr()) };
    }

    /// Whether the link is up.
    pub fn link(&self) -> bool {
        // SAFETY: connected PHY.
        unsafe { bindings::phydev_link(self.0.as_ptr()) != 0 }
    }

    /// The negotiated speed, in Mbit/s (or a negative unknown marker).
    pub fn speed(&self) -> i32 {
        // SAFETY: connected PHY.
        unsafe { bindings::phydev_speed(self.0.as_ptr()) }
    }

    /// The negotiated duplex (`DUPLEX_*`).
    pub fn duplex(&self) -> i32 {
        // SAFETY: connected PHY.
        unsafe { bindings::phydev_duplex(self.0.as_ptr()) }
    }
}

impl Drop for PhyConn {
    fn drop(&mut self) {
        // SAFETY: connected PHY by the invariant.
        unsafe { bindings::phy_disconnect(self.0.as_ptr()) };
    }
}

/// Reads a `u32` device-tree property of `dev`, returning `default` if absent.
pub fn read_dev_u32(dev: &device::Device, name: &CStr, default: u32) -> u32 {
    // SAFETY: valid device and NUL-terminated name.
    unsafe { bindings::dev_read_u32_or(dev.as_raw(), name.as_char_ptr(), default) }
}

/// A handle to a system-controller register map referenced from the device
/// tree, for the few shared registers a MAC must touch (such as pad drive).
///
/// # Invariants
///
/// `self.0` is a valid `regmap` managed by its provider.
pub struct Syscon(NonNull<bindings::regmap>);

// SAFETY: `regmap` serialises its own accesses.
unsafe impl Send for Syscon {}
unsafe impl Sync for Syscon {}

impl Syscon {
    /// Looks up the register map named by `property` in the device's node.
    ///
    /// Returns `Ok(None)` when the property is absent.
    pub fn from_phandle(dev: &device::Device, property: &CStr) -> Result<Option<Self>> {
        // SAFETY: valid device; the node pointer may be null (handled below).
        let np = unsafe { bindings::dev_of_node(dev.as_raw()) };
        // SAFETY: valid node and property string; returns null when absent or
        // an error pointer on failure.
        let map = unsafe {
            bindings::syscon_regmap_lookup_by_phandle_optional(np, property.as_char_ptr())
        };
        let map = from_err_ptr(map)?;
        Ok(NonNull::new(map).map(Syscon))
    }

    /// Updates the bits of `reg` selected by `mask` to `val`.
    pub fn update_bits(&self, reg: u32, mask: u32, val: u32) -> Result {
        // SAFETY: valid register map by the invariant.
        to_result(unsafe { bindings::regmap_update_bits(self.0.as_ptr(), reg, mask, val) })
    }

    /// Reads register `reg`.
    pub fn read(&self, reg: u32) -> Result<u32> {
        let mut val = 0;
        // SAFETY: valid register map by the invariant, valid pointer to the result.
        to_result(unsafe { bindings::regmap_read(self.0.as_ptr(), reg, &mut val) })?;
        Ok(val)
    }

    /// Writes register `reg`.
    pub fn write(&self, reg: u32, val: u32) -> Result {
        // SAFETY: valid register map by the invariant.
        to_result(unsafe { bindings::regmap_write(self.0.as_ptr(), reg, val) })
    }
}

/// An interrupt line requested with [`Device::request_irq`].
///
/// Dropping it releases the line, waiting for a running handler. This may
/// sleep.
///
/// # Invariants
///
/// `irq` is requested with `ndev` as its cookie until dropped.
pub struct NapiIrq {
    irq: u32,
    ndev: NonNull<bindings::net_device>,
}

// SAFETY: releasing an interrupt line is safe from any thread.
unsafe impl Send for NapiIrq {}
unsafe impl Sync for NapiIrq {}

impl Drop for NapiIrq {
    fn drop(&mut self) {
        // SAFETY: requested with this cookie by the invariant.
        unsafe { bindings::netdev_free_irq(self.irq, self.ndev.as_ptr()) };
    }
}

/// The link-management entry points of a device: the `ethtool` link settings
/// and the MII ioctl. They are plain C callbacks so that the layer managing
/// the link (phylib, phylink) can provide them.
pub struct LinkOps {
    /// `ethtool_ops::get_link_ksettings`.
    pub get_link_ksettings: Option<
        unsafe extern "C" fn(
            *mut bindings::net_device,
            *mut bindings::ethtool_link_ksettings,
        ) -> c_int,
    >,
    /// `ethtool_ops::set_link_ksettings`.
    pub set_link_ksettings: Option<
        unsafe extern "C" fn(
            *mut bindings::net_device,
            *const bindings::ethtool_link_ksettings,
        ) -> c_int,
    >,
    /// `ethtool_ops::nway_reset`.
    pub nway_reset: Option<unsafe extern "C" fn(*mut bindings::net_device) -> c_int>,
    /// `net_device_ops::ndo_eth_ioctl`.
    pub eth_ioctl: Option<
        unsafe extern "C" fn(*mut bindings::net_device, *mut bindings::ifreq, c_int) -> c_int,
    >,
}

impl LinkOps {
    /// The link is managed by phylib, through [`Device::connect_phy`].
    pub const PHYLIB: Self = Self {
        get_link_ksettings: Some(bindings::phy_ethtool_get_link_ksettings),
        set_link_ksettings: Some(bindings::phy_ethtool_set_link_ksettings),
        nway_reset: Some(bindings::phy_ethtool_nway_reset),
        eth_ioctl: Some(bindings::phy_do_ioctl_running),
    };
}

/// `net_device_ops::ndo_setup_tc`, a plain C callback so that the layer that
/// handles a kind of offload can provide it: see [`crate::net::flow`].
pub type SetupTc = Option<
    unsafe extern "C" fn(*mut bindings::net_device, bindings::tc_setup_type, *mut c_void) -> c_int,
>;

/// A driver for a network device.
pub trait Driver: Sized {
    /// Private data stored inside the device.
    type Data: Send + Sync;

    /// The driver name reported by `ethtool -i`.
    const DRIVER_NAME: &'static CStr;

    /// Names of the private statistics, in the order [`Driver::stat`] uses.
    const STAT_NAMES: &'static [&'static CStr] = &[];

    /// Who manages the link. phylib by default.
    const LINK_OPS: LinkOps = LinkOps::PHYLIB;

    /// Offload entry point; none unless the driver takes flows in hardware.
    const SETUP_TC: SetupTc = None;

    /// Returns the NAPI context embedded in the private data.
    fn napi(data: &Self::Data) -> &Napi;

    /// Brings the interface up.
    fn open(dev: &Device, data: &Self::Data) -> Result;

    /// Brings the interface down.
    fn stop(dev: &Device, data: &Self::Data) -> Result;

    /// Transmits one frame.
    fn start_xmit(dev: &Device, data: &Self::Data, skb: SkBuff) -> TxResult;

    /// Applies the receive-filter mode.
    fn set_rx_mode(dev: &Device, data: &Self::Data);

    /// Applies a station address already written to the device by the core,
    /// which puts the former one back when this fails.
    fn set_mac_address(dev: &Device, data: &Self::Data) -> Result;

    /// Handles a transmit timeout.
    fn tx_timeout(dev: &Device, data: &Self::Data, txqueue: u32);

    /// Changes the MTU to `mtu`, which the core has already checked against
    /// the range of the device, whether the device is up or not. The
    /// default only stores it, as the core does for a device without this
    /// callback; a driver that has hardware to follow does that first, and
    /// stores the value with [`Device::set_mtu`] once it is in force.
    fn change_mtu(dev: &Device, data: &Self::Data, mtu: u32) -> Result {
        let _ = data;
        dev.set_mtu(mtu);
        Ok(())
    }

    /// Polls for received frames and completed transmits.
    fn poll(dev: &Device, data: &Self::Data, napi: &Napi, budget: i32) -> i32;

    /// Reacts to a link change reported by phylib.
    fn adjust_link(dev: &Device, data: &Self::Data) {
        let _ = (dev, data);
    }

    /// Handles an interrupt requested with [`Device::request_irq`], in hard
    /// interrupt context: typically masks the source in the device and
    /// schedules NAPI. Returns whether the interrupt was for this device.
    fn irq(dev: &Device, data: &Self::Data) -> bool {
        let _ = (dev, data);
        false
    }

    /// The handler of interrupt line `irq`, for a device that requested
    /// several with [`Device::request_irq`]. By default [`Driver::irq`].
    fn irq_line(dev: &Device, data: &Self::Data, irq: u32) -> bool {
        let _ = irq;
        Self::irq(dev, data)
    }

    /// Reads the private statistic at `index`.
    fn stat(data: &Self::Data, index: usize) -> u64 {
        let _ = (data, index);
        0
    }
}

/// Returns the device and the private data behind a raw `net_device`.
///
/// # Safety
///
/// `ndev` must be a valid device registered for driver `T`, whose private
/// area holds a live `T::Data`, for the duration of `'a`.
pub(crate) unsafe fn dev_and_data<'a, T: Driver>(
    ndev: *mut bindings::net_device,
) -> (&'a Device, &'a T::Data) {
    // SAFETY: by the contract of this function.
    unsafe { (Device::from_raw(ndev), Adapter::<T>::data(ndev)) }
}

/// Dispatches C callbacks to a [`Driver`].
struct Adapter<T: Driver>(PhantomData<T>);

impl<T: Driver> Adapter<T> {
    /// Returns a reference to the private data of `ndev`.
    ///
    /// # Safety
    ///
    /// `ndev` must be a valid device whose private area holds a live `T::Data`.
    unsafe fn data<'a>(ndev: *mut bindings::net_device) -> &'a T::Data {
        // SAFETY: by the contract the private area holds a live `T::Data`.
        unsafe { &*(bindings::netdev_priv(ndev).cast::<T::Data>()) }
    }

    unsafe extern "C" fn open_cb(ndev: *mut bindings::net_device) -> c_int {
        from_result(|| {
            // SAFETY: the core passes a valid device with live private data.
            let (dev, data) = unsafe { (Device::from_raw(ndev), Self::data(ndev)) };
            T::open(dev, data)?;
            Ok(0)
        })
    }

    unsafe extern "C" fn stop_cb(ndev: *mut bindings::net_device) -> c_int {
        from_result(|| {
            // SAFETY: as above.
            let (dev, data) = unsafe { (Device::from_raw(ndev), Self::data(ndev)) };
            T::stop(dev, data)?;
            Ok(0)
        })
    }

    unsafe extern "C" fn start_xmit_cb(
        skb: *mut bindings::sk_buff,
        ndev: *mut bindings::net_device,
    ) -> bindings::netdev_tx_t {
        // SAFETY: the core passes a valid device with live private data.
        let (dev, data) = unsafe { (Device::from_raw(ndev), Self::data(ndev)) };
        // SAFETY: the core transfers ownership of `skb` to this callback.
        let skb = unsafe { SkBuff::from_owned(skb) };
        match T::start_xmit(dev, data, skb) {
            TxResult::Ok => bindings::netdev_tx_NETDEV_TX_OK,
            TxResult::Busy(skb) => {
                // Hand the buffer back to the stack without freeing it.
                let _ = skb.into_raw();
                bindings::netdev_tx_NETDEV_TX_BUSY
            }
        }
    }

    unsafe extern "C" fn set_rx_mode_cb(ndev: *mut bindings::net_device) {
        // SAFETY: as above.
        let (dev, data) = unsafe { (Device::from_raw(ndev), Self::data(ndev)) };
        T::set_rx_mode(dev, data);
    }

    unsafe extern "C" fn set_mac_address_cb(
        ndev: *mut bindings::net_device,
        addr: *mut c_void,
    ) -> c_int {
        from_result(|| {
            // SAFETY: as above.
            let (dev, data) = unsafe { (Device::from_raw(ndev), Self::data(ndev)) };
            let old = dev.dev_addr();
            // Let the core validate and store the address first.
            // SAFETY: valid device and sockaddr pointer from the core.
            to_result(unsafe { bindings::eth_mac_addr(ndev, addr) })?;
            // A device that cannot take the address keeps the one it had.
            T::set_mac_address(dev, data).inspect_err(|_| dev.set_addr(&old))?;
            Ok(0)
        })
    }

    unsafe extern "C" fn change_mtu_cb(ndev: *mut bindings::net_device, mtu: c_int) -> c_int {
        from_result(|| {
            // SAFETY: as above.
            let (dev, data) = unsafe { (Device::from_raw(ndev), Self::data(ndev)) };
            // The core has checked `mtu` against the range of the device,
            // which starts above zero.
            T::change_mtu(dev, data, u32::try_from(mtu).map_err(|_| EINVAL)?)?;
            Ok(0)
        })
    }

    unsafe extern "C" fn tx_timeout_cb(ndev: *mut bindings::net_device, txqueue: c_uint) {
        // SAFETY: as above.
        let (dev, data) = unsafe { (Device::from_raw(ndev), Self::data(ndev)) };
        T::tx_timeout(dev, data, txqueue);
    }

    unsafe extern "C" fn poll_cb(napi: *mut bindings::napi_struct, budget: c_int) -> c_int {
        // SAFETY: a registered NAPI context whose `dev` is the owning device.
        let ndev = unsafe { bindings::napi_dev(napi) };
        // SAFETY: valid device with live private data; valid NAPI context.
        let (dev, data, napi) = unsafe {
            (
                Device::from_raw(ndev),
                Self::data(ndev),
                Napi::from_raw(napi),
            )
        };
        T::poll(dev, data, napi, budget)
    }

    unsafe extern "C" fn irq_cb(irq: c_int, cookie: *mut c_void) -> bindings::irqreturn_t {
        let ndev = cookie.cast::<bindings::net_device>();
        // SAFETY: the cookie is the device the line was requested for, which
        // is registered with live private data until the line is released.
        let (dev, data) = unsafe { (Device::from_raw(ndev), Self::data(ndev)) };
        if T::irq_line(dev, data, irq as u32) {
            bindings::irqreturn_t(bindings::irqreturn::IRQ_HANDLED.0)
        } else {
            bindings::irqreturn_t(bindings::irqreturn::IRQ_NONE.0)
        }
    }

    unsafe extern "C" fn adjust_link_cb(ndev: *mut bindings::net_device) {
        // SAFETY: as above.
        let (dev, data) = unsafe { (Device::from_raw(ndev), Self::data(ndev)) };
        T::adjust_link(dev, data);
    }

    // ethtool: private statistics.

    unsafe extern "C" fn get_drvinfo_cb(
        _ndev: *mut bindings::net_device,
        info: *mut bindings::ethtool_drvinfo,
    ) {
        // SAFETY: valid info pointer; the name is a NUL-terminated C string.
        unsafe {
            bindings::ethtool_drvinfo_set_driver(info, T::DRIVER_NAME.as_char_ptr());
        }
    }

    unsafe extern "C" fn get_sset_count_cb(
        _ndev: *mut bindings::net_device,
        sset: c_int,
    ) -> c_int {
        if sset == bindings::ethtool_stringset_ETH_SS_STATS as c_int {
            T::STAT_NAMES.len() as c_int
        } else {
            -(bindings::EOPNOTSUPP as c_int)
        }
    }

    unsafe extern "C" fn get_strings_cb(
        _ndev: *mut bindings::net_device,
        sset: u32,
        data: *mut u8,
    ) {
        if sset != bindings::ethtool_stringset_ETH_SS_STATS {
            return;
        }
        let slot = bindings::ETH_GSTRING_LEN as usize;
        for (i, name) in T::STAT_NAMES.iter().enumerate() {
            let bytes = name.to_bytes();
            let n = bytes.len().min(slot - 1);
            // SAFETY: the core provides `len * ETH_GSTRING_LEN` writable bytes;
            // slot `i` is within it and we write at most `slot` bytes.
            unsafe {
                let dst = data.add(i * slot);
                core::ptr::write_bytes(dst, 0, slot);
                core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, n);
            }
        }
    }

    unsafe extern "C" fn get_ethtool_stats_cb(
        ndev: *mut bindings::net_device,
        _stats: *mut bindings::ethtool_stats,
        data: *mut u64,
    ) {
        // SAFETY: valid device with live private data.
        let d = unsafe { Self::data(ndev) };
        for i in 0..T::STAT_NAMES.len() {
            // SAFETY: the core provides `STAT_NAMES.len()` writable u64 slots.
            unsafe { *data.add(i) = T::stat(d, i) };
        }
    }

    const NET_DEVICE_OPS: bindings::net_device_ops = bindings::net_device_ops {
        ndo_open: Some(Self::open_cb),
        ndo_stop: Some(Self::stop_cb),
        ndo_start_xmit: Some(Self::start_xmit_cb),
        ndo_set_rx_mode: Some(Self::set_rx_mode_cb),
        ndo_set_mac_address: Some(Self::set_mac_address_cb),
        ndo_validate_addr: Some(bindings::eth_validate_addr),
        ndo_tx_timeout: Some(Self::tx_timeout_cb),
        ndo_change_mtu: Some(Self::change_mtu_cb),
        ndo_eth_ioctl: T::LINK_OPS.eth_ioctl,
        ndo_setup_tc: T::SETUP_TC,
        // SAFETY: zero-initialises the remaining optional callbacks to `None`.
        ..unsafe { core::mem::MaybeUninit::<bindings::net_device_ops>::zeroed().assume_init() }
    };

    const ETHTOOL_OPS: bindings::ethtool_ops = bindings::ethtool_ops {
        get_drvinfo: Some(Self::get_drvinfo_cb),
        get_link: Some(bindings::ethtool_op_get_link),
        get_link_ksettings: T::LINK_OPS.get_link_ksettings,
        set_link_ksettings: T::LINK_OPS.set_link_ksettings,
        nway_reset: T::LINK_OPS.nway_reset,
        get_sset_count: Some(Self::get_sset_count_cb),
        get_strings: Some(Self::get_strings_cb),
        get_ethtool_stats: Some(Self::get_ethtool_stats_cb),
        // SAFETY: zero-initialises the remaining fields.
        ..unsafe { core::mem::MaybeUninit::<bindings::ethtool_ops>::zeroed().assume_init() }
    };
}

/// A registered network device owning its private data.
///
/// # Invariants
///
/// `self.ndev` is a registered `net_device` whose private area holds a live
/// `T::Data`, until this value is dropped.
pub struct Registration<T: Driver> {
    ndev: NonNull<bindings::net_device>,
    _p: PhantomData<T>,
}

// SAFETY: teardown may run on any thread; the device serialises its own use.
unsafe impl<T: Driver> Send for Registration<T> {}
unsafe impl<T: Driver> Sync for Registration<T> {}

impl<T: Driver> Registration<T> {
    /// Allocates an Ethernet device with room for `T::Data`, builds the data
    /// with `make` (which may use the device for set-up such as mapping
    /// registers, reading the MAC address and connecting the PHY), adds its
    /// NAPI context and registers the device.
    pub fn register_ether<I, F>(
        parent: &device::Device,
        txqs: u32,
        rxqs: u32,
        make: F,
    ) -> Result<Self>
    where
        F: FnOnce(&Device) -> Result<I>,
        I: PinInit<T::Data, Error>,
    {
        // SAFETY: standard allocation of an Ethernet device with private area.
        let ndev = unsafe {
            bindings::alloc_etherdev_mqs(
                core::mem::size_of::<T::Data>().try_into()?,
                txqs,
                rxqs,
            )
        };
        let ndev = NonNull::new(ndev).ok_or(ENOMEM)?;
        // Free the device if anything below fails before data is placed.
        let free = ScopeGuard::new(|| {
            // SAFETY: freshly allocated, unregistered device.
            unsafe { bindings::free_netdev(ndev.as_ptr()) };
        });

        // SAFETY: valid device and parent.
        unsafe { bindings::SET_NETDEV_DEV(ndev.as_ptr(), parent.as_raw()) };
        // SAFETY: valid device; the ops tables live for the program's life.
        unsafe {
            bindings::netdev_set_ops(ndev.as_ptr(), &Adapter::<T>::NET_DEVICE_OPS);
            bindings::netdev_set_ethtool_ops(ndev.as_ptr(), &Adapter::<T>::ETHTOOL_OPS);
        }

        // SAFETY: valid device for the borrow.
        let dev = unsafe { Device::from_raw(ndev.as_ptr()) };
        let init = make(dev)?;
        // SAFETY: the private area is valid, sized for and aligned to `T::Data`
        // and not yet initialised; on error nothing is placed.
        unsafe {
            pin_init::raw_try_init(
                bindings::netdev_priv(ndev.as_ptr()).cast::<T::Data>(),
                init,
            )?;
        }
        // From here the data is live; on failure drop it before freeing.
        let drop_data = ScopeGuard::new(|| {
            // SAFETY: the private area holds a live `T::Data`.
            unsafe {
                core::ptr::drop_in_place(
                    bindings::netdev_priv(ndev.as_ptr()).cast::<T::Data>(),
                );
            }
        });

        // Add the NAPI context now that the data (which holds it) is placed.
        // SAFETY: valid device and NAPI context living in the private data.
        unsafe {
            let data = &*(bindings::netdev_priv(ndev.as_ptr()).cast::<T::Data>());
            bindings::netif_napi_add(
                ndev.as_ptr(),
                T::napi(data).raw(),
                Some(Adapter::<T>::poll_cb),
            );
        }

        // SAFETY: fully configured device.
        to_result(unsafe { bindings::register_netdev(ndev.as_ptr()) }).inspect_err(|_| {
            // SAFETY: NAPI was added above and the device is not registered.
            unsafe {
                bindings::netif_napi_del(T::napi(&*(bindings::netdev_priv(ndev.as_ptr())
                    .cast::<T::Data>()))
                    .raw());
            }
        })?;

        drop_data.dismiss();
        free.dismiss();
        Ok(Registration {
            ndev,
            _p: PhantomData,
        })
    }

    /// The device.
    pub fn device(&self) -> &Device {
        // SAFETY: valid registered device by the invariant.
        unsafe { Device::from_raw(self.ndev.as_ptr()) }
    }
}

impl<T: Driver> Drop for Registration<T> {
    fn drop(&mut self) {
        let ndev = self.ndev.as_ptr();
        // SAFETY: registered device; this also calls `ndo_stop` if it is up.
        unsafe { bindings::unregister_netdev(ndev) };
        // SAFETY: the private area holds a live `T::Data` with the NAPI context.
        unsafe {
            let priv_ptr = bindings::netdev_priv(ndev).cast::<T::Data>();
            bindings::netif_napi_del(T::napi(&*priv_ptr).raw());
            core::ptr::drop_in_place(priv_ptr);
            bindings::free_netdev(ndev);
        }
    }
}
