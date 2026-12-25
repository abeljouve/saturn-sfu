# SPDX-License-Identifier: GPL-2.0-only
#
# The Cargo workspace of oamd is in src/, where install.sh puts it. Its one
# external crate, libc, is downloaded from crates.io and vendored, so that
# cargo builds offline.

include $(TOPDIR)/rules.mk

PKG_NAME:=oamd
PKG_VERSION:=0.1.0
PKG_RELEASE:=1

# The version and checksum of libc in src/Cargo.lock
LIBC_CRATE_VERSION:=0.2.191
LIBC_CRATE_HASH:=65cd87c9a6d60536580b316ad985726104730a5151c99845f2490428ef91240a

PKG_BUILD_PARALLEL:=1

include $(INCLUDE_DIR)/package.mk
include $(INCLUDE_DIR)/rust-package.mk

MAKE_PATH:=oamd

define Download/libc-crate
  FILE:=libc-$(LIBC_CRATE_VERSION).crate
  URL:=https://static.crates.io/crates/libc
  HASH:=$(LIBC_CRATE_HASH)
endef
$(eval $(call Download,libc-crate))

define Package/oamd
  SECTION:=net
  CATEGORY:=Network
  TITLE:=OAM daemon of an EPON ONU
  DEPENDS:=$(RUST_PKG_DEPENDS) +tc-tiny +kmod-sched-core +kmod-sched-flower
endef

define Package/oamd/description
  oamd answers the OLT on the OAM channel of an EPON port, and ponctl
  drives the control interface of the EPON MAC driver by hand.
endef

define Package/oamd/conffiles
/etc/config/pon
endef

# The vendor directory and its source replacement, as in the vendor
# tarballs of scripts/gen-cargo-vendor-tarball.sh
define Build/Prepare
	$(Build/Prepare/Default)
	$(INSTALL_DIR) $(PKG_BUILD_DIR)/vendor $(PKG_BUILD_DIR)/.cargo
	$(TAR) -C $(PKG_BUILD_DIR)/vendor -xzf $(DL_DIR)/libc-$(LIBC_CRATE_VERSION).crate
	printf '{"files":{},"package":"%s"}' $(LIBC_CRATE_HASH) \
		> $(PKG_BUILD_DIR)/vendor/libc-$(LIBC_CRATE_VERSION)/.cargo-checksum.json
	printf '[source.crates-io]\nreplace-with = "vendored-sources"\n\n[source.vendored-sources]\ndirectory = "vendor"\n' \
		> $(PKG_BUILD_DIR)/.cargo/config.toml
endef

define Build/Compile
	$(call Build/Compile/Cargo,,--bin oamd --example ponctl)
endef

define Package/oamd/install
	$(INSTALL_DIR) $(1)/usr/sbin $(1)/etc/init.d $(1)/etc/config $(1)/lib/upgrade/keep.d
	$(INSTALL_DIR) $(1)/etc/uci-defaults
	$(INSTALL_DATA) ./files/pon.defaults $(1)/etc/uci-defaults/50-pon
	$(INSTALL_BIN) $(PKG_INSTALL_DIR)/bin/oamd $(1)/usr/sbin/
	$(INSTALL_BIN) $(PKG_INSTALL_DIR)/bin/ponctl $(1)/usr/sbin/
	$(INSTALL_BIN) ./files/pon-line $(1)/usr/sbin/
	$(INSTALL_BIN) ./files/pon.init $(1)/etc/init.d/pon
	$(INSTALL_CONF) ./files/pon.config $(1)/etc/config/pon
	$(INSTALL_DATA) ./files/pon.keep $(1)/lib/upgrade/keep.d/oamd
endef

$(eval $(call BuildPackage,oamd))
