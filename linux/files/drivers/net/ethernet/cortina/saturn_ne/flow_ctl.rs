// SPDX-License-Identifier: GPL-2.0-or-later

//! What the layer-3 engine routed for each station of the local network,
//! for user space: the generic netlink family `saturn-flow`
//! (`include/uapi/linux/saturn_flow.h`).
//!
//! The family has one command, which reads. Nothing can be set through it.
//! It takes `CAP_NET_ADMIN`, as listing the connections of the system does:
//! the answer names the stations of the network.
//!
//! The answer brings the totals up to date by reading the counters of the
//! interfaces in use, 64 at most, and is meant to be asked for every few
//! seconds.

use kernel::net::netlink::{self, Command, Family, MulticastGroup, Policy, Request};
use kernel::prelude::*;
use kernel::sync::{Arc, SetOnce};
use kernel::ModuleMetadata;

use crate::engine::Engine;
use crate::stations::{Counts, Station, Way, STATIONS};

const CMD_GET_STATIONS: u8 = 1;

const A_ENABLED: u16 = 1;
const A_STATION: u16 = 2;
const A_UNATTRIBUTED: u16 = 3;

/// Bytes of `struct saturn_flow_counts` and `struct saturn_flow_station`.
const COUNTS_SIZE: usize = 32;
const STATION_SIZE: usize = 48;

/// Room for the header, the attributes of every station and the others.
const ANSWER_SIZE: usize = 128 + (STATIONS + 1) * (4 + STATION_SIZE);

static POLICY: [Policy; 1] = [Policy::unused()];
static COMMANDS: [Command; 1] = [Command::new::<Reader>(CMD_GET_STATIONS, true)];
static GROUPS: [MulticastGroup; 0] = [];

static FAMILY: Family = Family::const_new_with_commands(
    &<crate::LocalModule as ModuleMetadata>::THIS_MODULE,
    b"saturn-flow\0",
    1,
    &GROUPS,
    &COMMANDS,
    &POLICY,
);

/// The engine of the SoC, which has one.
static ENGINE: SetOnce<Arc<Engine>> = SetOnce::new();

/// `struct saturn_flow_counts`.
fn counts(total: &[Counts; 2]) -> [u8; COUNTS_SIZE] {
    let (down, up) = (&total[Way::Down as usize], &total[Way::Up as usize]);
    let mut b = [0; COUNTS_SIZE];
    let words = [down.bytes, down.packets, up.bytes, up.packets];
    for (i, w) in words.iter().enumerate() {
        b[8 * i..][..8].copy_from_slice(&w.to_ne_bytes());
    }
    b
}

/// `struct saturn_flow_station`.
fn station(s: &Station) -> [u8; STATION_SIZE] {
    let mut b = [0; STATION_SIZE];
    b[..COUNTS_SIZE].copy_from_slice(&counts(&s.total));
    b[32..36].copy_from_slice(&s.flows.to_ne_bytes());
    b[36..42].copy_from_slice(&s.mac);
    b[42] = u8::from(s.partial[Way::Down as usize]) | u8::from(s.partial[Way::Up as usize]) << 1;
    b
}

struct Reader;

impl netlink::Handler for Reader {
    fn doit(req: &Request<'_>) -> Result {
        let engine = ENGINE.as_ref().ok_or(ENODEV)?;
        let mut msg = req.answer(&FAMILY, ANSWER_SIZE)?;
        engine.l3_accounts(|accounts| -> Result {
            msg.put_u8(A_ENABLED.into(), accounts.is_some().into())?;
            let Some(accounts) = accounts else {
                return Ok(());
            };
            msg.put_bytes(A_UNATTRIBUTED.into(), &counts(&accounts.unattributed))?;
            for s in accounts.stations.iter().filter(|s| s.known) {
                msg.put_bytes(A_STATION.into(), &station(s))?;
            }
            Ok(())
        })?;
        msg.reply(req)
    }
}

/// Lets user space read the accounting of `engine`, for as long as what is
/// returned is kept.
pub(crate) fn register(engine: &Arc<Engine>) -> Result<netlink::Registration> {
    if !ENGINE.populate(engine.clone()) {
        return Err(EBUSY);
    }
    FAMILY.register()
}
