# SPDX-License-Identifier: GPL-2.0-only
#
# Round-trip times to a few targets, measured by fping and stored by
# collectd in RRD files, where luci-app-statistics draws them and the ubus
# object "latency" reads them. Scripts only: nothing is compiled.

include $(TOPDIR)/rules.mk

PKG_NAME:=latency
PKG_VERSION:=0.1.0
PKG_RELEASE:=1

include $(INCLUDE_DIR)/package.mk

define Package/latency
  SECTION:=net
  CATEGORY:=Network
  TITLE:=History of the round-trip times to the gateway and beyond
  DEPENDS:=+fping +rpcd +collectd +collectd-mod-exec +luci-app-statistics
  PKGARCH:=all
endef

define Package/latency/description
  Pings each target of /etc/config/latency once a second and records the
  minimum, mean and maximum round-trip time and the losses of every ten
  seconds. A target is an address, or the gateway of an interface, looked
  up when that interface changes.
endef

define Package/latency/conffiles
/etc/config/latency
endef

define Build/Compile
endef

define Package/latency/install
	$(INSTALL_DIR) $(1)/etc/config $(1)/etc/init.d $(1)/etc/uci-defaults
	$(INSTALL_DIR) $(1)/etc/hotplug.d/ntp $(1)/usr/libexec/rpcd
	$(INSTALL_CONF) ./files/latency.config $(1)/etc/config/latency
	$(INSTALL_BIN) ./files/latency.init $(1)/etc/init.d/latency
	$(INSTALL_BIN) ./files/latency.defaults $(1)/etc/uci-defaults/60-latency
	$(INSTALL_DATA) ./files/latency.ntp $(1)/etc/hotplug.d/ntp/60-latency
	$(INSTALL_BIN) ./files/latency-probe $(1)/usr/libexec/latency-probe
	$(INSTALL_BIN) ./files/latency.rpcd $(1)/usr/libexec/rpcd/latency
endef

$(eval $(call BuildPackage,latency))
