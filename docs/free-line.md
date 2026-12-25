# On a Free line

What to set for a unit running the images of this repository to replace the Freebox on a 10G-EPON line of Free, in France. The unit is then the ONU and the router of the line, and the user port is the LAN.

Everything here was **measured on one line**, whose gateway is a Freebox v8 (Freebox Pop). Other Freebox models are expected to work the same way with their own values; none was tried.

> [!WARNING]
> Use only the identity of the equipment of your own subscription, and **unplug the Freebox from the fibre first**: two devices with the same identity must never be on the fibre together.

## What the line asks for

The OLT serves the equipment it knows for the subscription, which is the Freebox. The unit registers with the MAC address of the Freebox and answers with its serial number, not with its own. With an address the line does not know, the OLT registers the unit, sends it nothing and drops it after a few seconds.

| Value | Where it comes from |
| --- | --- |
| MAC address | **Yours**: the label under the Freebox, or the web interface of the Freebox |
| Serial number | **Yours**: same places. 16 characters, without spaces or dashes |
| Model, versions, vendor word | The same for every Freebox of one model and firmware: [below](#identity) |
| VLAN 836, operator OAM, answers to the OLT | The same on every line: already set in the images |
| IPv6 address and prefix | Given by the line, over DHCPv6: nothing to set |
| IPv4 | Given by the line for a shared address; to set for a full one: [below](#ipv4) |

## Identity

In the web interface of the unit, `http://192.168.1.1`, *Network → PON line → Settings*. The options are those of `/etc/config/pon`:

| Setting | Option | Value |
| --- | --- | --- |
| MAC address | `identity.mac` | The one of your Freebox |
| OUI of the Local Information TLV | `identity.info_oui` | `00-0D-B6` |
| Vendor word of the Local Information TLV | `identity.info_vendor` | `0x20000001` |
| Values, `D7/0006` | `attributes.value` | `ascii:` and the serial number of your Freebox |
| Values, `D7/0003` (firmware information) | | `hex:f3 27 c8 73 71 f8 03 29 3f be 2a 30` |
| Values, `D7/000E` (version string) | | `ascii:v2.60` |
| Values, `D7/0012` (model) | | `ascii:Freebox v8 (r1)` |
| Values, `D7/0015` (software version) | | `ascii:4.13.5` |

The last four are those of a Freebox v8 running version 4.13.5. The OLT ends the registration when `D7/0012` or `D7/0015` is not answered; whether it compares their content with anything is not known. On another model, the model and version shown by its web interface are the ones to try first.

The same from a shell on the unit, with the two values to replace:

```sh
MAC=00:00:5E:00:53:42
SERIAL=XXXXXXXXXXXXXXXX

uci set pon.identity.mac="$MAC"
uci set pon.identity.info_oui='00-0D-B6'
uci set pon.identity.info_vendor='0x20000001'
uci -q delete pon.attributes.value
uci add_list pon.attributes.value="D7/0006=ascii:$SERIAL"
uci add_list pon.attributes.value='D7/0003=hex:f3 27 c8 73 71 f8 03 29 3f be 2a 30'
uci add_list pon.attributes.value='D7/000E=ascii:v2.60'
uci add_list pon.attributes.value='D7/0012=ascii:Freebox v8 (r1)'
uci add_list pon.attributes.value='D7/0015=ascii:4.13.5'
uci commit pon
reload_config
```

Leave the other sections as they are. The WAN uses the same MAC address, as it must: the network of the operator answers no other on VLAN 836.

## IPv4

There is no DHCP for IPv4 on the line: IPv4 travels in an IPv6 tunnel to a relay of the operator. Which case applies depends on the subscription.

**Shared address.** The DHCPv6 server of the line announces the relay, an address and the range of ports that goes with it. OpenWrt brings the tunnel up from it by itself, as the interface `wan6_4`. Nothing to set. The tunnel was seen coming up with the right relay; traffic through it was not measured.

**Full address** (all the ports, needed to open 80 or 443). The announcement still carries a shared address, so the tunnel is set by hand. Three values:

| Value | Where it comes from |
| --- | --- |
| `IPV4` | The IPv4 address of the line, in the web interface of the Freebox |
| `RELAY` | Read on the unit, once `wan6_4` is up: `RULE_1_BR` in `/tmp/map-wan6_4.rules` |
| `LOCAL6` | Same file: `RULE_1_IPV6ADDR`, an address of your prefix |

```sh
IPV4=203.0.113.10
RELAY=2001:db8:ffff::1
LOCAL6=2001:db8:1000::1

uci set network.wan6.iface_map='0'
uci set network.wan=interface
uci set network.wan.proto='map'
uci set network.wan.maptype='lw4o6'
uci set network.wan.peeraddr="$RELAY"
uci set network.wan.ipaddr="$IPV4"
uci set network.wan.ip4prefixlen='32'
uci set network.wan.ip6prefix="$LOCAL6"
uci set network.wan.ip6prefixlen='128'
uci set network.wan.psidlen='0'
uci set network.wan.offset='0'
uci set network.wan.tunlink='wan6'
uci set network.wan.mtu='1500'
uci set network.wan.encaplimit='ignore'
uci set network.wan.auto='0'
uci commit network
reload_config
/etc/init.d/pon restart
```

`iface_map='0'` keeps the shared tunnel from coming up next to this one.

## Checking

*Network → PON line → Status*, or `pon-line status`, goes through *registering*, then *in service* within some ten seconds, and `wan6` is up about twenty seconds after the start. `logread -e pon-line` tells the reason of a failure:

| Seen | Likely cause |
| --- | --- |
| Waits for the settings of the line | No MAC address given |
| Registered, no user traffic, dropped after some seconds | An address the line does not know |
| Dropped during the provisioning | A value of [Identity](#identity) missing or refused |
| In service, no `wan6` | Another MAC address on the WAN device |
| IPv6 works, no IPv4 | The tunnel: `RELAY`, `LOCAL6`, or an address that is not the one of the line |

## On the bare Linux

The same identity goes in `/etc/saturn/line/oamd.toml`, under `[identity]` and `[attributes]` (`"D7/0012" = "ascii:Freebox v8 (r1)"`), then `saturn-line start`. Its router is a plain one: it does not ask for a delegated prefix and has no IPv4 tunnel ([linux/README.md](../linux/README.md#settings-of-a-line)). For a whole home router, use OpenWrt.

What happens on the wire is described in [pon.md](pon.md).
