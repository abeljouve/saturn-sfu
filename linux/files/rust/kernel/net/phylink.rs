// SPDX-License-Identifier: GPL-2.0

//! phylink, for a MAC whose PCS is part of the same device.
//!
//! phylink manages the link of a MAC that has no fixed PHY: a serdes port
//! facing an SFP cage, a fixed link, a PHY that can change interface mode. A
//! driver embeds a [`Phylink`] in the private data of its network device and
//! implements [`Mac`]; phylink then calls back when the interface mode must
//! be programmed and when the link comes up or goes down, and polls the PCS
//! for the link state.
//!
//! This models one MAC with one built-in PCS, which is what a simple serdes
//! port needs. A separate PCS device, several PCS per MAC, pause and EEE
//! negotiation are out of scope.
//!
//! C header: [`include/linux/phylink.h`](srctree/include/linux/phylink.h).

use crate::net::dev::{self, Device, LinkOps};
use crate::{
    bindings, device::property::FwNode, error::*, prelude::*, sync::aref::ARef, types::Opaque,
};
use core::marker::PhantomData;

/// An interface mode (`phy_interface_t`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Interface(bindings::phy_interface_t);

impl Interface {
    /// 1000BASE-X.
    pub const BASEX_1000: Self = Self(bindings::phy_interface_t_PHY_INTERFACE_MODE_1000BASEX);
    /// 2500BASE-X.
    pub const BASEX_2500: Self = Self(bindings::phy_interface_t_PHY_INTERFACE_MODE_2500BASEX);
    /// SGMII.
    pub const SGMII: Self = Self(bindings::phy_interface_t_PHY_INTERFACE_MODE_SGMII);
    /// 10GBASE-R.
    pub const BASER_10G: Self = Self(bindings::phy_interface_t_PHY_INTERFACE_MODE_10GBASER);

    /// The interface mode a firmware node asks for (`phy-mode`), if any.
    pub fn from_fwnode(fwnode: &FwNode) -> Option<Self> {
        // SAFETY: valid firmware node.
        let mode = unsafe { bindings::phylink_fwnode_interface(fwnode.as_raw()) };
        if mode < 0 {
            None
        } else {
            Some(Self(mode as bindings::phy_interface_t))
        }
    }
}

/// MAC speed capabilities (`MAC_*`), full duplex only.
#[derive(Clone, Copy)]
pub struct Caps(c_ulong);

impl Caps {
    /// 1 Gbit/s.
    pub const FD_1000: Self = Self(bindings::MAC_1000FD as c_ulong);
    /// 2.5 Gbit/s.
    pub const FD_2500: Self = Self(bindings::MAC_2500FD as c_ulong);
    /// 10 Gbit/s.
    pub const FD_10000: Self = Self(bindings::MAC_10000FD as c_ulong);

    /// The union of two capability sets.
    pub const fn or(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// The link state a PCS reports.
#[derive(Clone, Copy)]
pub struct LinkState {
    /// The PCS has a link.
    pub link: bool,
    /// In-band negotiation, where there is one, has completed.
    pub an_complete: bool,
    /// Speed in Mbit/s, meaningful when `link` is set.
    pub speed: i32,
}

/// A MAC (and its PCS) managed by phylink.
pub trait Mac: dev::Driver {
    /// Returns the phylink instance embedded in the private data.
    fn phylink(data: &Self::Data) -> &Phylink<Self>;

    /// Programs the PCS and serdes for `interface`. Called in process
    /// context with the link down; may sleep.
    fn pcs_config(dev: &Device, data: &Self::Data, interface: Interface) -> Result;

    /// Reads the link state of the PCS for `interface`. May sleep.
    fn pcs_get_state(dev: &Device, data: &Self::Data, interface: Interface) -> LinkState;

    /// Stops the MAC: the link went down.
    fn mac_link_down(dev: &Device, data: &Self::Data, interface: Interface);

    /// Starts the MAC: the link is up at `speed` Mbit/s, full duplex.
    fn mac_link_up(dev: &Device, data: &Self::Data, interface: Interface, speed: i32);
}

#[repr(C)]
struct Inner {
    config: bindings::phylink_config,
    pcs: bindings::phylink_pcs,
    pl: *mut bindings::phylink,
}

/// A phylink instance, embedded in the private data of a network device.
///
/// # Invariants
///
/// After initialisation `inner.pl` is a valid phylink instance created for
/// `inner.config`, until dropped.
#[pin_data(PinnedDrop)]
pub struct Phylink<T: Mac> {
    #[pin]
    inner: Opaque<Inner>,
    /// The node the instance was created from, kept for the PHY lookup.
    fwnode: ARef<FwNode>,
    _p: PhantomData<T>,
}

// SAFETY: phylink serialises its own state; the handle only forwards calls.
unsafe impl<T: Mac> Send for Phylink<T> {}
unsafe impl<T: Mac> Sync for Phylink<T> {}

impl<T: Mac> Phylink<T> {
    /// Creates the phylink instance of `dev`, described by `fwnode` (the node
    /// carrying `phy-mode`, `managed`, `fixed-link` and `sfp`).
    ///
    /// `interfaces` lists what the MAC and its PCS can do; the first one is
    /// used when the node does not name a mode. The returned initialiser must
    /// initialise a field of the private data of `dev`.
    pub fn new(
        dev: &Device,
        fwnode: ARef<FwNode>,
        caps: Caps,
        interfaces: &'static [Interface],
    ) -> impl PinInit<Self, Error> {
        let ndev = dev.as_raw();
        let node = fwnode.clone();
        try_pin_init!(Self {
            inner <- Opaque::try_ffi_init(move |slot: *mut Inner| {
                let fwnode = node;
                let first = interfaces.first().ok_or(EINVAL)?;
                let iface = Interface::from_fwnode(&fwnode).unwrap_or(*first);
                // SAFETY: `slot` is valid for writes; the helpers initialise
                // the configuration and the PCS in place. `ndev` is the
                // device this private data belongs to, by the contract of
                // `new`.
                unsafe {
                    let config = &raw mut (*slot).config;
                    let pcs = &raw mut (*slot).pcs;
                    bindings::phylink_config_init(config, ndev, caps.0);
                    bindings::phylink_pcs_init(pcs, &Adapter::<T>::PCS_OPS, true);
                    for i in interfaces {
                        bindings::phylink_add_interface(config, pcs, i.0);
                    }
                    (&raw mut (*slot).pl).write(core::ptr::null_mut());
                    let pl = from_err_ptr(bindings::phylink_create(
                        config,
                        fwnode.as_raw(),
                        iface.0,
                        &Adapter::<T>::MAC_OPS,
                    ))?;
                    (&raw mut (*slot).pl).write(pl);
                }
                Ok::<(), Error>(())
            }),
            fwnode,
            _p: PhantomData,
        })
    }

    fn pl(&self) -> *mut bindings::phylink {
        // SAFETY: initialised by `new`, never changed afterwards.
        unsafe { (*self.inner.get()).pl }
    }

    /// Connects the PHY the firmware node refers to, if there is one. Called
    /// when the interface is brought up, before [`Phylink::start`].
    pub fn connect(&self) -> Result {
        // SAFETY: valid phylink instance and firmware node.
        to_result(unsafe {
            bindings::phylink_fwnode_phy_connect(self.pl(), self.fwnode.as_raw(), 0)
        })
    }

    /// Starts link management. Called when the interface is brought up.
    pub fn start(&self) {
        // SAFETY: valid phylink instance; the caller holds the RTNL lock, as
        // `ndo_open` does.
        unsafe { bindings::phylink_start(self.pl()) };
    }

    /// Stops link management and disconnects the PHY. Called when the
    /// interface is brought down.
    pub fn stop(&self) {
        // SAFETY: as in `start`.
        unsafe {
            bindings::phylink_stop(self.pl());
            bindings::phylink_disconnect_phy(self.pl());
        }
    }
}

#[pinned_drop]
impl<T: Mac> PinnedDrop for Phylink<T> {
    fn drop(self: Pin<&mut Self>) {
        let pl = self.pl();
        if !pl.is_null() {
            // SAFETY: valid instance by the invariant; the device has been
            // unregistered (or was never registered) at this point.
            unsafe { bindings::phylink_destroy(pl) };
        }
    }
}

/// The link-management entry points of a device managed by phylink, for
/// [`dev::Driver::LINK_OPS`].
pub const fn link_ops<T: Mac>() -> LinkOps {
    LinkOps {
        get_link_ksettings: Some(Adapter::<T>::get_link_ksettings_cb),
        set_link_ksettings: Some(Adapter::<T>::set_link_ksettings_cb),
        nway_reset: Some(Adapter::<T>::nway_reset_cb),
        eth_ioctl: Some(Adapter::<T>::ioctl_cb),
    }
}

struct Adapter<T: Mac>(PhantomData<T>);

impl<T: Mac> Adapter<T> {
    /// # Safety
    ///
    /// `config` must be the configuration of a live [`Phylink<T>`] whose
    /// device has live private data.
    unsafe fn ctx<'a>(config: *mut bindings::phylink_config) -> (&'a Device, &'a T::Data) {
        // SAFETY: the configuration names the network device it belongs to,
        // which holds live private data by the contract.
        unsafe { dev::dev_and_data::<T>(bindings::phylink_config_netdev(config)) }
    }

    /// # Safety
    ///
    /// `pcs` must be the PCS of a live [`Phylink<T>`].
    unsafe fn config_of(pcs: *mut bindings::phylink_pcs) -> *mut bindings::phylink_config {
        // SAFETY: the PCS is the `pcs` field of an `Inner`.
        let inner = unsafe { pcs.byte_sub(core::mem::offset_of!(Inner, pcs)) }.cast::<Inner>();
        // SAFETY: `inner` is valid by the contract.
        unsafe { &raw mut (*inner).config }
    }

    unsafe extern "C" fn mac_select_pcs_cb(
        config: *mut bindings::phylink_config,
        _interface: bindings::phy_interface_t,
    ) -> *mut bindings::phylink_pcs {
        // SAFETY: `config` is the first field of an `Inner`. This callback
        // may run while the private data is still being built, so it does
        // not look at it.
        unsafe { &raw mut (*config.cast::<Inner>()).pcs }
    }

    unsafe extern "C" fn mac_config_cb(
        _config: *mut bindings::phylink_config,
        _mode: c_uint,
        _state: *const bindings::phylink_link_state,
    ) {
    }

    unsafe extern "C" fn mac_link_down_cb(
        config: *mut bindings::phylink_config,
        _mode: c_uint,
        interface: bindings::phy_interface_t,
    ) {
        // SAFETY: called by phylink for a started instance.
        let (dev, data) = unsafe { Self::ctx(config) };
        T::mac_link_down(dev, data, Interface(interface));
    }

    unsafe extern "C" fn mac_link_up_cb(
        config: *mut bindings::phylink_config,
        _phy: *mut bindings::phy_device,
        _mode: c_uint,
        interface: bindings::phy_interface_t,
        speed: c_int,
        _duplex: c_int,
        _tx_pause: bool,
        _rx_pause: bool,
    ) {
        // SAFETY: called by phylink for a started instance.
        let (dev, data) = unsafe { Self::ctx(config) };
        T::mac_link_up(dev, data, Interface(interface), speed);
    }

    unsafe extern "C" fn pcs_get_state_cb(
        pcs: *mut bindings::phylink_pcs,
        _neg_mode: c_uint,
        state: *mut bindings::phylink_link_state,
    ) {
        // SAFETY: called by phylink for a started instance.
        let (dev, data) = unsafe { Self::ctx(Self::config_of(pcs)) };
        // SAFETY: `state` is valid for the duration of the call.
        let interface = Interface(unsafe { bindings::phylink_state_interface(state) });
        let s = T::pcs_get_state(dev, data, interface);
        // SAFETY: as above.
        unsafe {
            bindings::phylink_state_set(
                state,
                s.link,
                s.an_complete,
                s.speed,
                bindings::DUPLEX_FULL as c_int,
            )
        };
    }

    unsafe extern "C" fn pcs_config_cb(
        pcs: *mut bindings::phylink_pcs,
        _neg_mode: c_uint,
        interface: bindings::phy_interface_t,
        _advertising: *const c_ulong,
        _permit_pause_to_mac: bool,
    ) -> c_int {
        from_result(|| {
            // SAFETY: called by phylink for a started instance.
            let (dev, data) = unsafe { Self::ctx(Self::config_of(pcs)) };
            T::pcs_config(dev, data, Interface(interface))?;
            Ok(0)
        })
    }

    unsafe extern "C" fn pcs_an_restart_cb(_pcs: *mut bindings::phylink_pcs) {}

    /// # Safety
    ///
    /// `ndev` must be a registered device of driver `T`.
    unsafe fn pl_of(ndev: *mut bindings::net_device) -> *mut bindings::phylink {
        // SAFETY: by the contract.
        let (_, data) = unsafe { dev::dev_and_data::<T>(ndev) };
        T::phylink(data).pl()
    }

    unsafe extern "C" fn get_link_ksettings_cb(
        ndev: *mut bindings::net_device,
        cmd: *mut bindings::ethtool_link_ksettings,
    ) -> c_int {
        // SAFETY: registered device; valid settings pointer from the core.
        unsafe { bindings::phylink_ethtool_ksettings_get(Self::pl_of(ndev), cmd) }
    }

    unsafe extern "C" fn set_link_ksettings_cb(
        ndev: *mut bindings::net_device,
        cmd: *const bindings::ethtool_link_ksettings,
    ) -> c_int {
        // SAFETY: as above.
        unsafe { bindings::phylink_ethtool_ksettings_set(Self::pl_of(ndev), cmd) }
    }

    unsafe extern "C" fn nway_reset_cb(ndev: *mut bindings::net_device) -> c_int {
        // SAFETY: as above.
        unsafe { bindings::phylink_ethtool_nway_reset(Self::pl_of(ndev)) }
    }

    unsafe extern "C" fn ioctl_cb(
        ndev: *mut bindings::net_device,
        ifr: *mut bindings::ifreq,
        cmd: c_int,
    ) -> c_int {
        // SAFETY: as above.
        unsafe { bindings::phylink_mii_ioctl(Self::pl_of(ndev), ifr, cmd) }
    }

    const MAC_OPS: bindings::phylink_mac_ops = bindings::phylink_mac_ops {
        mac_select_pcs: Some(Self::mac_select_pcs_cb),
        mac_config: Some(Self::mac_config_cb),
        mac_link_down: Some(Self::mac_link_down_cb),
        mac_link_up: Some(Self::mac_link_up_cb),
        // SAFETY: zero-initialises the remaining optional callbacks to `None`.
        ..unsafe { core::mem::MaybeUninit::<bindings::phylink_mac_ops>::zeroed().assume_init() }
    };

    const PCS_OPS: bindings::phylink_pcs_ops = bindings::phylink_pcs_ops {
        pcs_get_state: Some(Self::pcs_get_state_cb),
        pcs_config: Some(Self::pcs_config_cb),
        pcs_an_restart: Some(Self::pcs_an_restart_cb),
        // SAFETY: zero-initialises the remaining optional callbacks to `None`.
        ..unsafe { core::mem::MaybeUninit::<bindings::phylink_pcs_ops>::zeroed().assume_init() }
    };
}
