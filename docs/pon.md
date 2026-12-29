# PON and OAM

How the vendor firmware of the F-MDONU05A behaves on a 10G-EPON line run with DPoE OAM, and what is known of the operator's OLT. The hardware side (MAC, MPCP block, encryption core, SerDes) is in [network.md](network.md#epon-mac), the registers in [`regs/ca8271a/epon.json`](../regs/ca8271a/epon.json).

The vendor firmware of the reference unit has never run on a fibre. Three kinds of evidence are used:

- **static**: found by analysis of the vendor userspace and kernel modules of this unit;
- **line**: observed on the operator's live line with another ONU of the same operator, from the OAM frames its firmware logged (partly truncated frames; there is no capture on the fibre itself). Timings are approximate. Part of it is published on the [hack-gpon Free/Iliad page](https://hack-gpon.org/epon/free_iliad/). Where this firmware and the line differ, it is said below;
- **unit**: measured on the operator's live line with the reference unit running the kernel driver and the OAM daemon of this repository, under the identity of the operator's gateway, the gateway itself disconnected.

## Processes

**static**

- The kernel module runs the MAC, the MPCP block and the decryption engine, and arms the registration.
- One userspace process, `ca-app`, carries all of the OAM through the vendor OAM library. It registers the OAM packet type with the kernel driver; the driver classifies every received frame (EtherType `0x8809`, destination `01:80:C2:00:00:02`, subtype 3) and passes OAM frames over netlink, with the LLID index. Answers go back through an ioctl that names the LLID index. `ca-app` also contains a packet capture on `eth0`, but it filters on internal EtherTypes of the network engine and nothing calls it.
- `ca-app` sets the registration, the encryption keys and the forwarding rules through the same ioctl interface.
- The configuration file generated at boot selects DPoE OAM, registration right after boot, user traffic only after the OLT enables it, AES-CTR encryption and an OLT type specific to the operator.

## ONU state machine

1. **Boot.** The init script reads the serial data, writes the configuration (MAC address, PON MAC mode chosen from the PON module EEPROM) and loads the modules.
2. **MPCP discovery and registration.** Done by the MPCP block once the registration is armed; see below.
3. **OAM discovery (IEEE 802.3 clause 57).** Information OAMPDUs; local and remote states go from evaluating to stable. On completion the link is marked discovered and encryption is prepared for the LLID. Keepalives follow. On a link loss the user port is disabled and the state cleared.
4. **DPoE provisioning.** Capability Get requests, then Set requests for encryption, queues, classification rules, report threshold and user port, and finally the **Enable User Traffic** action, which opens the data path.
5. **Deregistration.** If the LLID of index 0 is deregistered, the ONU resets itself.

## Registration

**static**

- At the end of its initialisation the kernel driver allows transmission and sets the MPCP register permit, but arms no LLID index.
- The OAM library asks for the registration of index 0 through the kernel API, because the configuration says "register after boot". The request goes into a waiting list.
- Every second, while the list is not empty and the PCS is synchronised, the driver writes the index into the MPCP block and raises its start bit. From then on the MPCP block answers the next discovery GATE by itself: this is the first moment the ONU transmits.
- On the "registration changed" interrupt, the driver compares the registration bitmap with its copy, reads the assigned LLID from the LLID table, copies the OLT address to the PCS, and sends an event to userspace: index, LLID, state, cause.
- On a deregistration of index 0 it also resets the 10G encryption core. Causes known to the driver: time drift, deregistration by the OLT, local deregistration, re-register flag, MPCP timeout, GATE timeout, software.
- **The kernel re-arms on its own.** With the operator's configuration, a deregistered index goes back into the waiting list and is armed again at the next second, without any request from userspace.

## DPoE extended OAM

Frames: destination `01:80:C2:00:00:02`, EtherType `0x8809`, subtype `0x03`, code `0xFE`, then a 3-byte OUI. The firmware registers three OUIs:

| OUI | Protocol |
| --- | --- |
| `00-10-00` | DPoE |
| `00-0D-B6` | Teknovus/Broadcom extensions |
| `00-07-CB` | Operator-specific OAM, see below |

DPoE opcodes handled: `0x01` Get request (answered by `0x02`), `0x03` Set request (answered by `0x04`), `0x08` key exchange, and a file transfer used for firmware updates. Unknown opcodes are ignored.

TLV format: a Get request lists `<branch> <leaf(2)>`; the answer is `<branch> <leaf> <length> <value>`. A Set request lists `<branch> <leaf> <length> <value>`; the answer is `<branch> <leaf> <status>`. Status `0x80` is success, `0xa1` invalid object, `0xa3` failure. Branch `0xD6` sets the object context (0 ONU, 1 PON, 2 LLID, 3 UNI, 4 queue, 5 multicast LLID); `0xD7` is an attribute, `0xD9` an action.

### Attributes and actions implemented

**static.** The firmware implements a large part of the DPoE object model; the leaves below are those of the handler table, grouped by context.

| Group | Branch/leaf | Name | Get | Set |
| --- | --- | --- | --- | --- |
| ONU | D7/0002 | ONU ID | yes | |
| | D7/0003 | Firmware information (fixed placeholder values) | yes | |
| | D7/0004, 0005 | Chip information, manufacturing data | yes | |
| | **D7/0006** | Manufacturer information | yes | |
| | D7/0007 to 000A | Maximum LLIDs, PON count, UNI count, packet buffer | yes | |
| | **D7/000B** | Report threshold | yes | yes |
| | D7/000C, 000D | LLID forwarding state, frame rate | yes | 000D |
| | D7/000E, 000F | Manufacturer organisation name, firmware manufacturing time | yes | 000F |
| | D7/0010, 0011 | Port type, vendor name | yes | |
| | **D7/0012** | Model number | yes | |
| | D7/0013, 0014 | Hardware version, EPON mode | yes | |
| | **D7/0015** | Software bundle | yes | |
| | D9/0001 | Reset ONU | | yes |
| Bridge | D7/0101 to 0110 | MAC tables, aging, address limits, flooding, local switching, **LLID queue configuration (010D)**, multicast LLID | yes | most |
| | D9/0101 to 0108 | Clear, add and delete dynamic and static MAC entries, multicast LLID, learning | | yes |
| Statistics | D7/0201 to 0234 | Ethernet counters, queue delay, optical monitoring (temperature, supply, bias, TX and RX power), L2CP counters | yes | reset |
| Alarm | D7/0302 | Alarm threshold | yes | yes |
| Encryption | **D7/0401** | Key expiry time, seconds, 10 s minimum | yes | yes |
| | **D7/0402** | Encryption mode | yes | yes |
| Classification | **D7/0501**, 0502 | Rule configuration, custom rule configuration | yes | yes |
| | D7/0503 to 0505 | C-VLAN TPID, S-VLAN TPID, rule forwarding | yes | yes |
| | D9/0501, **0502**, 0503 | Clear, add, delete rule | | yes |
| Queues and traffic | D7/0601, 0604 to 0609 | Broadcast limit, queue CIR and EIR, marking, limiter capability, FEC mode, coupling flag | yes | yes |
| | **D9/0601**, 0602 | Enable, disable user traffic | | yes |
| User port | 09/0005 | User port enable, handled outside the table | | yes |

The leaves in bold are those the operator's OLT uses. All of them are present. An OAM Set can also switch the laser off for an interval.

### What the OLT does on the line

**line**

- **Discovery.** The OLT speaks first. Its Local Information TLV announces **OAM version 2**, a 1536-byte maximum OAMPDU and active mode. Until discovery completes it adds a DPoE organisation TLV (OUI `00-10-00`); the ONU that gets service answers with one in its first Information only. The OLT's flags go `0008`, `0028`, `0030`, `0050`; the accepted ONU answers `0028`, `0028`, `0050`. An ONU that requires version 1 from its peer never reaches the stable state on this line.
- **Provisioning order.** About 20 ms after the OLT's first `0050` Information: six capability Gets (D7/0006, 0003, 000E, 0012, 0015, then 0006 again), operator OAM type 2, a Set of D7/0402 = 2 and D7/0401 = 600 s without object context, D7/010D, 09/0005 = 1, the rules of the user port, D7/000B, the rules of the PON port, 09/0005 = 2, operator OAM type `0x10`, then D9/0601. Information OAMPDUs keep coming about once per second.
- **Rules.** The classification rules work on C-VLANs 835 and 836, which go to queues 0 and 1 of the link upstream; downstream, VLAN 835 gets priority 7.
- **Identity strings** are accepted at their exact length, without padding.
- **Strictness.** Any status other than `0x80` to one of these Sets is followed by a deregistration within about 10 ms. After D9/0601 the OLT reads the link state, the user port counters and the PON port counters and optical monitoring every few seconds; on another ONU, answering "unsupported" (`0xa1`) to these reads leads to a deregistration about 8 s after D9/0601, while answering zeros keeps the link up for hours.

The daemon in [`oamd/`](../oamd/README.md) follows this sequence. Run against a simulation of the OLT that replays these exchanges, each of its answers is identical byte for byte to the one the OLT accepted, identities aside.

**unit**

- **The sequence above holds.** The OLT registers the unit within a second of its arming, and the provisioning runs in the order given, down to D9/0601, in 5 to 10 s. Afterwards it reads counters and optical monitoring, and D7/000C every 5 s.
- **Discovery.** The OLT accepts an ONU that answers with the flags `0028` then `0030` and carries the DPoE organisation TLV in every Information, not only in the first.
- **An ONU that answers no OAM at all** stays registered for at least half a minute.
- **09/0005.** A failure status to this Set is followed by a deregistration 0.1 s later, as for the other Sets. Answering it with `0x80` without acting on the user port is accepted.
- **Thresholds.** D7/000B sets a REPORT threshold of `0x8000`.
- **Service.** A provisioned link that asks for nothing receives nothing but OAM. On the gateway's VLAN 836 the operator answers with router advertisements, DHCPv6 (one address and a delegated prefix) and its IPv4-in-IPv6 tunnel.
- **Time.** The OLT distributes no time: over five minutes of a session, no PTP frame, no 802.1AS synchronisation message (organisation-specific slow protocol) and no time field in the OAM, on the link or on the broadcast channel. What the MAC handles by itself (MPCP) does not reach the CPU and is not covered.
- **Broadcast channel.** About five frames per second: operator OAM of types 1 (a name of the OLT), 4 and 5 (a list of station addresses), broadcasts of VLAN 835, and the multicast of the service VLAN, the unsolicited router advertisements of the operator among them.

What the driver and the daemon do with it, and the rates reached, is in [linux/README.md](../linux/README.md#on-a-line).

## Operator-specific OAM

OUI `00-07-CB`. After the OUI comes a 4-byte magic `7E 91 FA 1F`, a 4-byte type and a 2-byte length, then the body. The answer echoes the type with its top bit set.

What this firmware does (**static**):

| Type | Behaviour |
| --- | --- |
| 1 | No answer |
| 2 | Generic answer, body `00 00 00 02` |
| 3 | Returns the raw EEPROM of the PON module |
| `0x10001` | Sends a signal to a tunnel daemon (SRv6), which the bank 0 system does not configure |
| Any other | Generic answer, body `00 00 00 02` |

What the OLT expects (**line**, under the identity of the operator's gateway):

- Broadcasts of types 1, 4 and 5 carry zero OAM flags and are never answered.
- Type 2 is answered by an echo.
- Type `0x10` must be answered with the response bit, a length of 4 and the body `00 00 00 01`; D9/0601 follows 10 ms later. Every other answer tried was followed by a deregistration within 10 ms; no answer, by one after about 2 s.
- Under the module's own identity, the OLT sends no operator OAM, but reads the memory of the optical module seven times through OUI `00-0D-B6` (opcode `0x13`, answered by `0x14`).

This firmware tests `0x10001`, not `0x10`, and answers unknown types with a body the OLT refuses under the gateway identity. Which of the two behaviours the OLT applies to the identity this firmware presents is not known.

## Downstream encryption

**static** unless marked.

- AES-CTR, 128-bit keys, downstream only.
- **The ONU chooses the key.** When the encryption timer expires, the firmware draws a new key from the C library `random()`, writes it into the hardware with an alternating key number, then sends it upstream in a DPoE key exchange (opcode `0x08`): `<key number> 0x10 <16 key bytes>`. The timer period is the expiry time set by the OLT (D7/0401).
- **Hardware interface.** One security association per LLID index in the 10G encryption core, with two key slots, chosen by the key number. The key is written into the transmit and the receive tables, although the upstream is not encrypted. The active key number is a field of the association, written in both tables; presumably the key number carried by each downstream frame selects the slot, so that both keys coexist during a change. Per-LLID counters of encrypted and unencrypted frames show whether a new key is in use without reading it.
- The firmware also accepts a key sent by the OLT.
- **line:** the OLT sets mode 2 with a 600 s expiry, never sends a key, accepts a renewal every 600 s or every 60 s, switches to the new key within 0.9 s, and tolerates the absence of renewal for more than three periods.
- **unit:** downstream frames are decrypted by the hardware with the key of the first exchange; a renewal at the 600 s expiry loads the other slot and traffic goes on across it.

## Identity presented to the OLT

| Attribute | Source |
| --- | --- |
| MPCP MAC address | First MAC address of the serial data |
| D7/0006 manufacturer information | Built by the init script from the serial data fields (type, version, manufacturer, year, week, number) |
| D7/0012 model number | Set by the init script from the bundle field of the serial data. The script maps the board family it calls `oscar`, the host name of this firmware, to `F-MDCONU5A`; other values give other models, and `CA8271-SFU-EVB` is the default |
| D7/0015 software bundle | Name of the booted image tag, for example `oscar-bank0-...` |
| D7/0003 firmware information | Fixed placeholder values |

A replacement firmware that wants the service of the original ONU has to present the same three strings, built from the serial data and an image name.

## Firmware updates pushed by the OLT

> [!WARNING]
> The OLT can push a new firmware image to an ONU running the vendor firmware as soon as it registers. On the line, it has been seen to rewrite the flash of another ONU running its original firmware within seconds of registration. Dump the flash before connecting an unmodified unit to a live fibre.

**static**

- **Transfer.** A DPoE file transfer: write request, numbered data blocks, end of file. The file name sent by the OLT is logged and never compared. The data goes to a 50 MiB RAM filesystem. The only check during the transfer is the block number.
- **Write.** At the end of the transfer, a script verifies the image tag (structure, CRC, RSA 4096 signature with the same key as U-Boot), erases `image1`, writes it, and verifies it again from the flash.
- **What is not checked.** No version or anti-rollback check, no model or image name check: any image signed with that key is accepted, an older one included.
- **Result.** The script's exit status is ignored and the commit step does nothing: the OLT always receives success.
- **Switch.** Nothing switches banks in software. On the next reset, presumably requested by the OLT, U-Boot tries bank 1 first. There is no boot counter: a signed bank 1 that fails is booted again at every start.
- **Protection.** GPIO7 held low keeps U-Boot on bank 0. `image0`, `ssb`, `uboot-env` and `fbxserial` are read-only for Linux in normal mode, and no code of bank 0 writes them. What the service image written to bank 1 does on its first boot is not known.
- The factory mode keeps the PON module powered and the registration armed: this path stays open in factory mode too ([firmware.md](firmware.md#factory-mode)).

## Laser and safety on a shared PON

> [!CAUTION]
> Upstream transmission on a PON is a burst within a window granted by the OLT. A burst outside its window, or continuous light, corrupts the upstream of every subscriber on the same tree.
>
> **No hardware switch independent of the SoC registers is known to keep the PON laser off.** Before connecting a fibre to a unit running anything but the vendor firmware, measure with an optical power meter or a photodiode, on a bench fibre and never on the line, that no light comes out in the configuration that is meant to be dark.

### What can make the ONU transmit

Three kinds of switch stand between the SoC and the fibre. They are not equivalent, and only the first kind is a restraint that the SoC holds by itself.

**Logic inside the SoC.** While these are closed the SoC requests no burst. They form two levels, the transmitter and MPCP, and each level is sufficient alone.

| Level | Register | What is held |
| --- | --- | --- |
| Transmitter | EPON+0x014 | Laser always on and laser polarity, both clear. A set always-on bit or an inverted polarity is continuous light |
| Transmitter | EPON+0x834 | 1G MAC transmit enable and burst polarity, clear |
| Transmitter | EPON+0x1004 | 10G MAC enable, loopback and burst test bits, clear |
| Transmitter | EPON+0x130c | 10G PCS test modes clear, laser polarity bit set as the vendor driver leaves it in service |
| Transmitter | GLOBAL+0x004 bit 18 | Ethernet mode on the PON SerDes, clear |
| Transmitter | PON SerDes +0x218 | Pattern generator, loopbacks and the continuous output of the SerDes, clear |
| Transmitter | PON SerDes +0x21c | Pattern generator control, clear |
| Transmitter | PON SerDes +0x08c | Test and forcing bits of the transmitter, clear |
| Transmitter | PON SerDes +0x090 | Burst output stage and a two-bit polarity select. The meaning of the four values is not known; this board uses 2, the reset value. A wrong select holds the laser on while transmitting |
| MPCP | EPON+0x200c bit 0 | MPCP start, never raised |
| MPCP | EPON+0x2024 | Permits cleared, granting disabled, no registration at initialisation, no direct registration |
| MPCP | EPON+0x20e0 | Every LLID index offline |

**Output enables.** Three bits (EPON+0x180 bits 0 and 1, GLOBAL+0x9004 bit 4) do not hold a level: they enable the output buffer of the burst, transmit-disable and burst-enable pins. Closing them releases the pin, and the level it then takes is set by the board, not by the SoC.

**Pins that may not reach the module.** The optical power disable (EPON+0x180 bits 5:4) and the optical module power-down (GLOBAL+0x010) drive dedicated pins. Whether they are routed to the cage on this board is not established. No GPIO drives the TX_DISABLE pin of the module.

> [!WARNING]
> With every switch closed, the burst and transmit-disable lines are released, not driven. **No register guarantees darkness.** Whether the laser is dark in that state depends on the pull resistors of the board and has to be measured, module unpowered: the resting level of the burst and TX_DISABLE lines at the cage, then the optical output on a bench fibre.

The last restraint is the module supply, GPIO 10. Low, nothing is transmitted and nothing is received. **unit:** the pin reaches the board only once bit 10 of GPIO_MUX_0 gives it to the GPIO block; before that, driving it changes nothing and it reads low.

At the end of its initialisation the vendor driver opens the transmitter level and drives the outputs. **Only the MPCP block holds transmission back** until the OAM library arms the registration, and the kernel re-arms it after every deregistration.

Other sources of light: the dying gasp frame, sent on the power-fail interrupt of GPIO 1 (see [Dying gasp](#dying-gasp)); the continuous modes of the MAC and of the SerDes; the pattern generator of the SerDes; mode 7, Ethernet on the PON SerDes. A free driver should refuse all of them.

A stuck-laser detector exists in the global block (enable at GLOBAL+0x010, thresholds at +0x014, events at +0x018). What it samples is not established, so it can serve as an observer but not as a guarantee. **unit:** armed as an observer, it does not fire while the unit is registered and transmits in its grants.

**unit:** the one positive witness of the laser is the transmit-detect output of the optical module, which reaches the SoC (bit 1 of the optical module pins, GLOBAL+0x020). It is high only during bursts: an idle registered unit shows it high in 0.15 to 0.25 % of the samples taken, a registered unit with the upstream saturated in up to 93 %, with runs of up to 133 samples at about a thousand samples a second, and it is never high once the port is dark again. The digital diagnostics of the module are no witness: they report the bias current and the power of a burst, not an average, and keep the last burst's values after transmission has stopped. A watchdog on the laser has to sample the pin.

The driver in [`linux/`](../linux/README.md#laser-watch) has that watchdog. It samples the pin about a thousand times a second at irregular intervals, so as not to run in step with the cycle of an OLT, and trips the port when the pin stays high longer than a limit, 3 s by default, since a busy link in order shows runs of more than a hundred samples all high; it is also a condition of transmission, so that a port whose sampler stops goes dark and cannot be armed again. A trip closes every switch above and cuts the module supply right after, before it closes the switches of the network engine towards the PON (many indirect accesses, each of which may time out), then takes the port down and locks transmission until the next boot. **unit:** with the limit set to 0, the port trips at the next burst, about 50 ms after the change, with the module supply cut.

The network engine holds two more switches, in front of the MAC rather than inside it ([network.md](network.md#epon-mac)): the route of the logical port of an LLID index to the PON MAC, open while the index is registered, and the switch of the frames the layer-3 engine routes to the PON, open only while user traffic is. They decide what reaches the upstream queues, not whether the laser lights, so they are not counted among the restraints above. The driver writes every entry of both in full, reads them back, and audits them at every tick: an entry open where the driver did not open it, or that cannot be read, trips the port like an open gate. Reading these tables with `devmem` while the driver runs is unsafe: they are reached through indirect access registers, and such a read can make a write of the driver put the old value back.

### Listening without transmitting

Derived from the code and from the register layout, then followed on a board and on the line (**unit**). Close every switch above before any other write to the EPON block, and read each field back; keep the SerDes switches closed before its analogue profile is written, and filter that profile so that it cannot raise a test or forcing bit; bring up the SerDes and open the MAC receiver only; leave decryption off; use the interrupts for observation only, with nothing that re-arms. Power the module last, and only on a board where the released lines have been measured to keep the laser dark. Then watch the transmit counters (MPCP frames of the MAC at EPON+0x12a4, bursts built by the upstream controller at EPON+0x0058, frames of the MPCP state machine at EPON+0x2104, registration state at EPON+0x2014) and cut the module supply on the first count. The clear bit of a counter must be pulsed, not held: held, it can pin the counter at zero.

The synchronisation, the MPCP time, the broadcast GATE counters and the broadcast frames (operator OAM types 1, 4 and 5, in clear) can then be observed (**unit**: all of them are, with the transmit counters still and the transmit-detect pin low throughout). One more step is needed for the 10G receiver to synchronise once light arrives: see [network.md](network.md#bring-up). Unicast frames of other ONUs are dropped by the LLID filter and stay encrypted.

The driver in [`linux/`](../linux/README.md) follows this sequence. Its published device tree keeps the module unpowered until a property stating the measurement is added.

A replacement firmware should also refuse the DPoE file transfer and the reset requests of the OLT while it is under development. The daemon in [`oamd/`](../oamd/README.md) starts listen-only, needs a command-line flag to transmit OAM, and two more conditions (a flag and a permit file naming the unit) to arm the registration and the laser.

### Dying gasp

When its supply fails, an ONU tells the OLT with a dying gasp: an Event Notification OAMPDU whose flags carry Dying Gasp and Critical Event, with a DPoE organization-specific event (OUI 00-10-00, event code 0x41, raised). GPIO 1 falls when the supply fails and the board runs a few milliseconds more (measured: of the order of 15 ms or less at a bench supply, [hardware.md](hardware.md#gpio)).

The vendor firmware builds the frame once, at the end of the first OAM discovery after its driver loads, and never refreshes it; its kernel sends one copy, from the interrupt, whatever the state of the link, through a destination port derived from the LLID value rather than from the LLID index. Whether that frame reaches an OLT is not established.

Here the OAM daemon builds the frame with the current flags of the discovery and hands it to the driver once the link is registered, the discovery complete and transmission allowed, again when its bytes change, and clears it when the provisioning is dropped. The driver keeps it for the session that sent it, refuses anything but an OAMPDU of at most 64 bytes, and on the falling edge of GPIO 1 queues three copies on the OAM path of the link, only while that LLID index may transmit; the console then shows `supply lost, N dying gasp frames queued`. The frames still leave only in a grant of the OLT. **Not measured on a line**: whether the OLT receives and records it.

## Other PON standards and other modules

The SoC is not limited to EPON, and the PON optics sit in a cage, so the board is not tied to one operator by its hardware. **Only 10G/1G-EPON is supported by the code of this repository and has been tried.** The rest of this section says what the hardware appears to allow, not what works.

**static**: the vendor driver has a mode for each of the standards below, with the register blocks to match ([network.md](network.md#modes)), and the vendor firmware ships a PON SerDes profile for each family of line rates. The same SoC is used in XGS-PON units of other vendors, such as the Nokia XS-010X-Q ONT.

| Standard | Downstream / upstream of the SerDes profiles (Gbit/s) | State here |
| --- | --- | --- |
| 10G/1G-EPON | 10.3125 / 1.25 | In service |
| 10G/10G-EPON | 10.3125 / 10.3125 | Not tried |
| 1G-EPON | 1.25 / 1.25 | Not tried |
| XGS-PON | 9.95328 / 9.95328 | No driver |
| XG-PON | 9.95328 / 2.48832 | No driver |
| GPON | 2.48832 / 1.24416 | No driver |
| Ethernet, no PON MAC | 10.3125 / 10.3125 | No driver |

There are two ways to use them, depending on what the module contains.

**A bare optical transceiver**, like the bundled one. The SoC is the ONU: the transceiver has to match the wavelengths, the rates and the burst timing of the standard, and the SoC MAC has to speak it. For the GPON family this means a driver for the XG-PON and GPON blocks, then PLOAM activation and an OMCI daemon in place of the MPCP and OAM ones. None of it is written.

**An ONU stick**, a module that contains its own PON MAC and presents Ethernet to its host. The stick deals with the standard and the operator, and this board is only the router behind it. No PON protocol has to be written, but the cage of the PON side is wired to the PON SerDes, which then has to run in its Ethernet mode (mode 7). The driver of this repository does not implement that mode and keeps it closed, since with a bare transceiver it means continuous light. Putting the stick in the user port cage, which already carries Ethernet, only moves the question: the LAN then needs the other cage.

Not determined for either way:

- whether the Ethernet mode of the PON SerDes works on this board;
- whether the supply and the cooling of the cage suit a stick, which draws more than a transceiver;
- how a stick interprets the pins of the cage that carry the burst signals of the SoC. A stick also drives its own laser, so none of the switches described [above](#what-can-make-the-onu-transmit) holds it dark, except the module supply.

## Open questions

- Which operator OAM behaviour (gateway or module identity) the OLT applies to the identity this firmware presents.
- Whether the MPCP block stays silent while its start bit is clear, with the permits set: to measure optically, without an OLT.
- The occupancy of the transmit-detect pin over hours of saturated upstream traffic. Runs of 10 to 30 s show it high in 93 % of the samples, in runs of up to 133 ms, far under the 3 s limit of the driver's laser watch.
- Whether the OLT requires the DPoE organisation TLV at all, and the longest delay it accepts for the first key after the encryption Set.
- What the OLT expects the ONU to do on 09/0005 and with the rules it sets, beyond the status of the answer.
- Byte order of the key expected by the encryption core, and whether the downstream key number selects the slot on its own.
- Path of branch `0x09` in the Set handler.
- Content and behaviour of the service image pushed to bank 1.
