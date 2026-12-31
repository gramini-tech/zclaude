//! Which machines there are and how to reach them, as the fleet's store has them.

use serde_json::Value;

use super::key::Public;
use crate::fleet::entries::{Entries, Kind};
use crate::fleet::members::Member;
use crate::fleet::store::{Store, Trouble};
use crate::model::paths::Home;
use crate::model::route_table::RouteTable;
use crate::model::router_state::{RouterState, hostname};
use crate::model::store::{self, Read};
use crate::router::listen::Listen;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub machine: String,
    pub is: Member,
}

impl Peer {
    #[must_use]
    pub fn key(&self) -> &Public {
        &self.is.line
    }
}

/// This machine and the others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Book {
    pub me: Peer,
    pub peers: Vec<Peer>,
}

impl Book {
    /// The machines of the fleet, of which this one is `me`.
    #[must_use]
    pub fn of(entries: &Entries, me: &str) -> Option<Self> {
        let all = entries.members().into_iter();
        let all = all.map(|(machine, is)| Peer { machine, is });
        let (mut mine, mut peers): (Vec<Peer>, Vec<Peer>) = all.partition(|p| p.machine == me);
        peers.sort_by(|a, b| (&a.is.label, &a.machine).cmp(&(&b.is.label, &b.machine)));
        let me = mine.pop()?;
        Some(Self { me, peers })
    }

    /// The machine called `name`: by its id, or by a label that only one has.
    #[must_use]
    pub fn named(&self, name: &str) -> Option<&Peer> {
        let all = || std::iter::once(&self.me).chain(&self.peers);
        all().find(|peer| peer.machine == name).or_else(|| {
            let mut called = all().filter(|peer| is_called(&peer.is.label, name));
            called.next().filter(|_| called.next().is_none())
        })
    }
}

/// Whether a machine with this label is meant by `name`: all of it, or up to its first dot.
fn is_called(label: &str, name: &str) -> bool {
    label.eq_ignore_ascii_case(name)
        || label
            .split('.')
            .next()
            .is_some_and(|short| short.eq_ignore_ascii_case(name))
}

/// The names this machine answers to besides its addresses: its host name, `<host>.local`, and
/// what `CDECK_LISTEN_NAMES` lists.
#[must_use]
pub fn own_names(configured: Option<&str>) -> Vec<String> {
    let host = hostname().to_lowercase();
    let short = host.split('.').next().unwrap_or(&host).to_owned();
    let mut names = vec![host.clone(), format!("{short}.local"), short];
    names.extend(
        configured
            .unwrap_or_default()
            .split(',')
            .map(|n| n.trim().to_lowercase())
            .filter(|n| !n.is_empty()),
    );
    names.sort();
    names.dedup();
    names
}

/// This machine's IPv4 addresses on every network it is on (LAN, VPN).
#[must_use]
pub fn networks() -> Vec<std::net::Ipv4Addr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_link_local() => Some(ip),
            _ => None,
        })
        .collect()
}

/// Where another machine may dial this one's daemon: its addresses on every network it is on, and
/// the names that others can look up. None when the daemon listens to this machine alone.
#[must_use]
pub fn addresses(home: &Home) -> Vec<String> {
    let settings = crate::model::settings::read(home);
    if Listen::from_setting(settings.get("CDECK_LISTEN")) == Listen::Local {
        return Vec::new();
    }
    let mut all: Vec<String> = networks().iter().map(ToString::to_string).collect();
    all.sort();
    all.extend(
        own_names(settings.get("CDECK_LISTEN_NAMES"))
            .into_iter()
            .filter(|name| name.contains('.')),
    );
    all.dedup();
    all
}

/// The port its daemon will have. Read only: a missing table stays missing.
pub(super) fn port_of(home: &Home) -> u16 {
    let written = match store::read_json(&home.route_table()) {
        Read::Json(table) => table.get("port").and_then(Value::as_u64),
        _ => None,
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let usual = RouteTable::default().port as u16;
    written
        .and_then(|port| u16::try_from(port).ok())
        .unwrap_or(usual)
}

/// This machine as the others should know it, on the network that it is on now.
#[must_use]
pub fn myself(home: &Home, before: Member) -> Member {
    let port = RouterState::read(home).map(|state| state.port);
    Member {
        label: hostname(),
        addresses: addresses(home),
        port: port.unwrap_or_else(|| {
            Some(before.port)
                .filter(|p| *p > 0)
                .unwrap_or_else(|| port_of(home))
        }),
        ..before
    }
}

/// Write this machine down anew where the network, its port or its name changed.
pub fn write_down(home: &Home, store: &Store) -> Result<(), Trouble> {
    let key = Kind::Member.of(&*store.keys.id);
    store.change(|entries| {
        let before = entries.member(&store.keys.id);
        let now = before.map(|before| myself(home, before));
        let now = now.and_then(|now| serde_json::to_value(now).ok());
        now.map(|now| (key, Some(now))).into_iter().collect()
    })?;
    Ok(())
}
