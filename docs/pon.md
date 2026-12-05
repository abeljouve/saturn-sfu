# PON and OAM

How the vendor firmware of the F-MDONU05A behaves on a 10G-EPON line run with DPoE OAM. The hardware side (MAC, MPCP, encryption engine) is in [network.md](network.md#epon-mac).

The reference unit has never been connected to a fibre. Everything here is **found by static analysis of the vendor userspace and kernel modules**. Line-side behaviour and timings observed on another ONU of the same operator are described on the [hack-gpon Free/Iliad page](https://hack-gpon.org/epon/free_iliad/); where this firmware and those observations differ, it is said below.

## Processes

- The kernel modules run the MAC, MPCP and the decryption engine.
- One userspace process, `ca-app`, carries all of the OAM. It captures slow-protocol frames (EtherType `0x8809`) on `eth0`, dispatches them by OUI, and sends its answers on `eth0`. It sets the registration, the encryption keys and the forwarding rules through an ioctl interface to the kernel.
- The configuration file generated at boot selects DPoE OAM, registration right after boot, user traffic only after the OLT enables it, AES-CTR encryption and an OLT type specific to the operator.

## ONU state machine

1. **Boot.** The init script reads the serial data, writes the configuration (MAC address, PON MAC mode chosen from the PON module EEPROM) and loads the modules.
2. **MPCP discovery and registration.** Done by the MAC on its own: discovery GATE, REGISTER_REQ, REGISTER, REGISTER_ACK. Registration is armed at boot.
3. **OAM discovery (IEEE 802.3 clause 57).** `ca-app` exchanges Information OAMPDUs; local and remote states go from evaluating to stable. On completion it marks the link discovered and prepares encryption for the LLID. Keepalives follow. On a link loss it disables the user port and clears its state.
4. **DPoE provisioning.** Capability Get requests, then Set requests for encryption, queues, classification rules, report threshold and user port, and finally the **Enable User Traffic** action, which opens the data path.
5. **Deregistration.** If the LLID of index 0 is deregistered, the ONU resets itself.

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

The firmware implements a large part of the DPoE object model; the leaves below are those of the handler table, grouped by context.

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

The leaves in bold are those the operator's OLT uses on the other ONU described on the parent page. All of them are present. The encoding of classification rules and queue configurations has not been decoded.

An OAM Set can also switch the laser off for an interval.

## Operator-specific OAM

OUI `00-07-CB`. After the OUI comes a 4-byte magic `7E 91 FA 1F`, a 4-byte type and a 2-byte length, then the body. The answer echoes the type with its top bit set.

| Type | Behaviour |
| --- | --- |
| 1 | No answer |
| 2 | Generic answer, body `00 00 00 02` |
| 3 | Returns the raw EEPROM of the PON module |
| `0x10001` | Sends a signal to a tunnel daemon (SRv6), which the bank 0 system does not configure |
| Any other | Generic answer, body `00 00 00 02` |

The other ONU of the operator is seen answering type `0x10` with body `00 00 00 01`. This firmware tests `0x10001`, not `0x10`, and answers any unknown type with `00 00 00 02`. Which types the OLT sends to this model, and which answer it expects before enabling traffic, is not determined.

## Downstream encryption

- AES-CTR, 128-bit keys, downstream only.
- **The ONU chooses the key.** When the encryption timer expires, the firmware draws a new key from the C library `random()`, writes it into the hardware security association table with an alternating key number, then sends it upstream in a DPoE key exchange (opcode `0x08`): `<key number> 0x10 <16 key bytes>`. The timer period is the expiry time set by the OLT (D7/0401).
- The firmware also accepts a key sent by the OLT. The operator's OLT is not known to use that direction.
- The chosen encryption mode is kept in a file of the RAM filesystem.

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
> The OLT can push a new firmware image to an ONU running the vendor firmware as soon as it registers. Dump the flash before connecting an unmodified unit to a live fibre.

- **Transfer.** A DPoE file transfer: write request, numbered data blocks, end of file. The file name sent by the OLT is logged and never compared. The data goes to a 50 MiB RAM filesystem. The only check during the transfer is the block number.
- **Write.** At the end of the transfer, a script verifies the image tag (structure, CRC, RSA 4096 signature with the same key as U-Boot), erases `image1`, writes it, and verifies it again from the flash.
- **What is not checked.** No version or anti-rollback check, no model or image name check: any image signed with that key is accepted, an older one included.
- **Result.** The script's exit status is ignored and the commit step does nothing: the OLT always receives success.
- **Switch.** Nothing switches banks in software. On the next reset, presumably requested by the OLT, U-Boot tries bank 1 first. There is no boot counter: a signed bank 1 that fails is booted again at every start.
- **Protection.** GPIO7 held low keeps U-Boot on bank 0. `image0`, `ssb`, `uboot-env` and `fbxserial` are read-only for Linux in normal mode, and no code of bank 0 writes them. What the service image written to bank 1 does on its first boot is not known.

## Laser and safety on a shared PON

> [!CAUTION]
> Upstream transmission on a PON is a burst within a window granted by the OLT. A burst outside its window corrupts the upstream of every subscriber on the same tree.

- The vendor firmware arms MPCP registration at boot: the laser transmits as soon as a discovery GATE is received.
- The MAC drives the burst enable of the module; the OLT can also switch the laser off through OAM.
- The PON module is powered by a GPIO set at boot; the user port module is powered only in the service bank or in factory mode.
- A replacement firmware should start in listen-only mode: registration not armed, laser gated, until transmission is deliberately allowed. It should also refuse the DPoE file transfer and the reset requests of the OLT while it is under development.

## Open questions

- Operator OAM types sent to this model (`0x10` or `0x10001`) and the expected answers.
- Encoding of the classification rules (D7/0501, D9/0502) and of the queue configuration (D7/010D).
- Path of branch `0x09` in the Set handler.
- Whether the OLT tolerates a key that is never renewed.
- Content and behaviour of the service image pushed to bank 1.
