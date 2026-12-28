# oamd

The OAM daemon of an EPON ONU, in Rust. It speaks the ONU side of what an OLT
does over the OAM channel of a 10G-EPON line managed with DPoE:

- OAM discovery and keep-alive (IEEE 802.3 clause 57);
- the DPoE extended OAM: capability reads, provisioning Sets (encryption,
  queues, classification rules, report thresholds, user port, user traffic);
- the downstream key exchange: the ONU draws the AES-128 keys, installs them
  and sends them upstream, at each key expiry;
- an operator's private OAM, answered from a table in the configuration;
- the reads of the optical module's memory in the EPON chip vendor's OAM;
- pushed firmware updates and reset requests, which it refuses.

MPCP (discovery, registration, GATE and REPORT) is not here: it belongs to the
EPON MAC and its driver. The daemon reaches the hardware through one trait,
[`Platform`](crates/onu-oam/src/platform.rs). One implementation binds it to
the EPON MAC driver of a kernel (`[platform] kind = "kernel"`, the control
interface `saturn-epon`); the others are stand-ins, to listen or to run the
whole dialogue on a bench.

## Safety

A PON is shared: an ONU that transmits outside its grants disturbs every
subscriber on the splitter. The daemon therefore starts **listen-only** and
needs two independent decisions to go further; the OLT can take the second
one back.

| Guard | Without it |
| --- | --- |
| `--transmit` on the command line | No OAMPDU is sent and the hardware is not configured. The state machine is built without the right to transmit, and the socket refuses frames on its own: either check alone keeps the daemon silent. |
| `--arm-laser` on the command line **and** a permit file holding the MAC address of the unit (`[safety] laser_permit`) | MPCP registration is never armed and the transmitter is forced off at start. Kept on a volatile file system, the permit does not survive a restart: the unit comes back dark. |

| No hold file (`[safety] laser_hold`) | The OLT turned the transmitter off for good (`D9/0605`, `0xFFFF`): the daemon wrote the file, and `--arm-laser` is refused while it exists. Kept on storage that outlasts a restart and a loss of power, it keeps the unit dark until the OLT turns the transmitter back on in a session that still stands, or until someone removes the file. |

A missing condition is an error at start, never a silent downgrade. On exit
the daemon disarms registration, turns the transmitter off and closes the data
path.

On the kernel platform these guards are the outer ones. The driver keeps the
transmitter gated on its own, and has conditions of its own to let go: a
kernel built for transmission, a device tree that allows it, and a control
session opened with the MAC address of the unit. The daemon opens no session
to listen, a plain one with `--transmit`, and asks for the unlock only with
`--arm-laser`; a driver that refuses stops the daemon at start. The session
is kept alive from the main loop and ends with the process: a daemon that
hangs or dies loses it, and the driver gates the transmitter and undoes what
the daemon had set up.

Whatever the configuration, a file pushed by the OLT is never stored: there is
no policy that accepts one. A reset request is refused by default.

Only arm the laser on a line of your own subscription, and never with two
devices of the same subscription on the fibre: unplug the operator's gateway
first.

## Layout

| Path | Content |
| --- | --- |
| `crates/dpoe-oam` | Wire formats and state machines: OAMPDU header, Information TLVs, discovery, DPoE containers, object contexts, variable dictionary, Port Ingress Rules, queue configuration, key exchange, file transfer, operator OAM, optical module read. `no_std` with `alloc`, no I/O, both directions of every message. |
| `crates/onu-oam` | The ONU state machine over the `Platform` trait, its permissions and policy, the translation of Port Ingress Rules into what a classifier does, and a simulated hardware. `no_std` with `alloc`, no I/O. |
| `crates/olt-sim` | A minimal OLT for tests: discovery, the provisioning sequence (as published, or as measured on a line), the reactions of an OLT to wrong answers, and on request a read-back of every Set. |
| `oamd` | The Linux daemon: packet socket, configuration file, logging, guards, replay of recorded frames, the client of the kernel's EPON control interface and a kernel in memory to test against. |
| `oamd/examples/ponctl.rs` | The control interface by hand: status, counters, and scripted sessions. |
| `oamd.example.toml` | A commented configuration. |

`dpoe-oam` knows nothing of the hardware or of the daemon and can be used on
its own, by an ONU firmware, an OLT simulator or a dissector.

## Build and test

```sh
cargo test
cargo clippy --all-targets
cargo build --release
```

The tests need no hardware and no privilege. They cover the codecs against
frame layouts, the full provisioning sequence replayed by the simulated OLT
(including the answers that make an OLT deregister an ONU and the key
rotation), the sequence of a live line with every Set read back by a Get,
the checks and the translation of classification rules, the guards, and
malformed input (truncations and corruption of every frame of a
registration). The kernel platform is tested against a
kernel in memory that follows the rules of the driver's control interface:
a link brought into service under an unlocked session, a listening daemon
that sends the kernel nothing, a kernel that refuses to transmit, and a
daemon that hangs or dies.

The only external dependency is `libc`, for the packet socket. The code builds
on any host; the daemon itself runs on Linux. Built for a little-endian MIPS II
soft-float musl target with size optimization, the static binary is about
0.6 MB.

## Use

```
oamd [options]

  -c, --config <file>   configuration file (default: /etc/oamd.toml)
      --check           read the configuration, print what it amounts to, exit
      --replay <file>   print what the daemon would answer to recorded frames
      --transmit        allow sending OAMPDUs
      --arm-laser       allow arming MPCP registration
```

Start from [`oamd.example.toml`](oamd.example.toml). Everything that identifies
a unit comes from the configuration: the MAC address, the Local Information
TLV, and each attribute value an OLT reads. Nothing is compiled in, and the
example holds placeholders only.

Listen on a line and log what the OLT sends. With the kernel platform the
link is the interface `pon`, the broadcast channel is `pon-bc`:

```sh
oamd -c oamd.toml
```

`level = "info"` keeps what changes the state of the unit (registration,
discovery, sets, keys, rules, commands to the transmitter), and the first read
of each variable in a registration: an OLT polls its counters for as long as
the link lives, and the reads that follow are only logged at `debug`. The value
answered to a read is never logged, since some identify the unit; a counter
answered zero because the platform does not measure it is marked as such.

What the ONU does not do is a warning: a read refused, a set that changed
nothing (even when the policy answers it with a success), a pushed file, a
reset request, a message nothing acts upon. The value of the set and the first
64 bytes of the message are in the line. A message repeated with the same
content is a warning once per registration, then `debug`; so are the messages
of one kind past the sixteenth content, since one may carry a counter.

With `broadcast_interface`, the daemon also listens to the broadcast channel,
where an OLT speaks to every unit at once, and logs each message it hears
there the first time: those it knows at `info`, the others as warnings with
their first 64 bytes. It never sends anything on that channel, and the content
of a key message is not logged.

The kernel platform implements the registration state, arming, the
transmitter, the downstream keys, encryption, FEC, report thresholds, user
traffic and the user port's administrative state. The driver gives a link a
fixed set of upstream queues: a queue configuration that fits them is
accepted and its sizes are not applied; one that does not fit is a failure.
The hardware has one threshold per queue set and four sets: the values of
`D7/000B` are taken in the order of the container.

The driver has no gate of its own for the user port: a disabled user port
holds the user traffic of the link closed (upstream frames other than OAM are
dropped, and the forwarding engine routes nothing to the PON), and enabling
it opens the traffic again if the OLT has enabled it. A new registration
starts with the user port enabled.

Classification rules belong to the forwarding engine, whose driver has no
classifier interface: the kernel platform answers them "unsupported". The
state machine checks each rule first and translates it
([`classifier`](crates/onu-oam/src/classifier.rs)): direction, conditions,
verdict, queue, tag edits. A rule that cannot mean anything (bits beyond its
field, two verdicts, a queue of the wrong side or outside the queue
configuration) is answered "bad parameters" before the hardware sees it.
With `[policy] accept_unenforced_rules`, a rule that is valid and translated
but that the platform cannot enforce is acknowledged, kept, read back, and
logged as not enforced; every other Set is still answered from what the
hardware did.

`ponctl` shows what the driver reports and runs sessions by hand:

```sh
cargo run --release -p oamd --example ponctl -- status
cargo run --release -p oamd --example ponctl -- json
cargo run --release -p oamd --example ponctl -- hold 30 <pid of oamd>
cargo run --release -p oamd --example ponctl -- run open key=0 close
```

Check what an OLT's frames would be answered, without sending anything. The
input is one frame per line in hexadecimal, from the destination address and
without FCS; a line may start with `@<milliseconds>`:

```sh
oamd -c oamd.toml --replay frames.txt
```

Run the whole dialogue on a bench without optics, against the simulated OLT on
the other end of an Ethernet segment (`[platform] kind = "bench"`):

```sh
oamd -c bench.toml --transmit
cargo run --release -p oamd --example olt -- <interface>
```

## What an OLT gets

| Request | Answer |
| --- | --- |
| Information OAMPDU | Discovery in passive mode; an Information OAMPDU at each state change and once per second. The OLT's settings are not judged: an OLT may announce OAM version 2. Five seconds of silence from the OLT drop the provisioning and close the data path. |
| Get | The configured value of the variable, else what the daemon knows (ONU ID, link forwarding state, key expiry, encryption mode, report thresholds, queue configuration, FEC, the rules of a port, the administrative state of a user port, optical monitoring, counters), else "unsupported". A Get after a Set gives back what the Set set. Counters and optical measurements the platform does not provide are answered zero by default: an OLT reads them from a link in service and drops a link that answers them "unsupported". |
| Set `D7/0402`, `D7/0401` | Encryption mode none or 10G downstream; key expiry 0 or at least 10 s. A key is installed, then sent, right after the response, and again at each expiry in the other slot. |
| Set `D7/010D`, `D7/000B` | Parsed, handed to the platform, answered with success only if the platform applied it. |
| Set `D7/0501` with `D9/0502`, `D9/0501`, `D9/0503` | Assembled, checked against itself and the queue configuration, translated, handed to the platform; answered with success only if the platform applied it, or by policy if it cannot enforce a valid rule. A Get of `D7/0501` on a port answers its rules, each as the containers it came as; a port without rules answers one terminator. |
| Set `09/0005`, `D9/0601`, `D9/0602` | The user port's administrative state (1 disabled, 2 enabled; read back as `07/0025`); the data path of the link opened or closed. |
| Set `D7/0605` | FEC of the link, one byte for the downstream and one for the upstream, 0 or 1 each. Handed to the platform; a platform that has no say in its FEC makes it one of the "other settable variables". |
| Set `D9/0605` | The transmitter held off, always; back on only with the laser permission. Off for good (`0xFFFF`) is written to the hold file, off for a duration is not. |
| Set `D9/0001` | Refused by default. |
| Other settable variables | Acknowledged without effect, or "unsupported", by policy. |
| Key Exchange from the OLT | Ignored: the ONU supplies the keys. |
| File Transfer | Refused with an error acknowledgment, or ignored, by policy. |
| Operator OAM | Answered from the table of the configuration, for requests addressed to the link only. Broadcasts are never answered. |
| Optical module read (OUI `00-0D-B6`) | The bytes the platform reads from the module's first page, or a failed read. |
| Loss of supply | A dying gasp: an Event Notification OAMPDU with the Dying Gasp and Critical Event flags and the DPoE dying gasp event (`00-10-00`, code `0x41`), built with the current discovery flags and handed to the platform once the link is registered and the discovery complete; the kernel driver sends it when the supply fails ([pon.md](../docs/pon.md#dying-gasp)). A platform that cannot hold it is noted once. |

## Not established

The following choices rest on the published DPoE specifications or on
descriptions of a live line, and are not confirmed by this daemon on a line:

- the Local Information TLV an OLT expects, and whether it wants organization
  specific TLVs in the Information OAMPDU;
- the operator OAM answers of the example configuration, which are those an
  OLT accepts from another ONU model;
- the widths of attribute values (identity strings, counters, optical
  monitoring);
- the response code that best ends a pushed file transfer, and what an OLT
  does after a refused reset;
- the unit of the duration in `D9/0605`;
- the value an OLT writes to `D7/0605`, and which of the values of `D7/000B`
  it means for each queue set when a set has more than one;
- the meaning of the Set and Copy results of a rule relative to the Insert or
  Replace that uses them: they are gathered per tag whatever their order;
- the encoding of `07/0025` (four bytes, 1 or 2, as `09/0005` is written);
- which hardware queue a queue number of the OLT stands for.

Each of them is a setting or a table entry, not code.
