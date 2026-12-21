# SPDX-License-Identifier: GPL-2.0-only
#
# The pages of the PON line service in LuCI: state of the line, optical
# module, counters, history of the connection, and the settings of
# /etc/config/pon. Plain files: nothing is compiled.

include $(TOPDIR)/rules.mk

PKG_NAME:=luci-app-pon
PKG_VERSION:=0.1.0
PKG_RELEASE:=1

include $(INCLUDE_DIR)/package.mk

define Package/luci-app-pon
  SECTION:=luci
  CATEGORY:=LuCI
  SUBMENU:=3. Applications
  TITLE:=LuCI pages of the PON line service
  DEPENDS:=+luci-base +oamd
  PKGARCH:=all
endef

define Package/luci-app-pon/description
  State, optical module, counters and history of the PON line, and the
  settings of the service that runs it.
endef

define Build/Compile
endef

define Package/luci-app-pon/install
	$(INSTALL_DIR) $(1)/usr/share/luci/menu.d $(1)/usr/share/rpcd/acl.d
	$(INSTALL_DIR) $(1)/www/luci-static/resources/view/pon
	$(INSTALL_DATA) ./root/usr/share/luci/menu.d/luci-app-pon.json $(1)/usr/share/luci/menu.d/
	$(INSTALL_DATA) ./root/usr/share/rpcd/acl.d/luci-app-pon.json $(1)/usr/share/rpcd/acl.d/
	$(INSTALL_DATA) ./htdocs/luci-static/resources/view/pon/*.js $(1)/www/luci-static/resources/view/pon/
endef

$(eval $(call BuildPackage,luci-app-pon))
