//! Which machines there are and how to reach them: what the vault says, and this machine's copy
//! of it.
//!
//! The vault's folder can be written by whoever holds the Google sign-in, so what a line trusts
//! is sealed with the vault's key: `link-<machine>.json` with a machine's key and addresses,
//! which that machine writes, and `gone-<machine>.json` for one that was removed, which any
//! other writes. A round of sync puts what they say into `sync/links.json`, and the daemon reads
//! only that. A key that was removed once is remembered here, whatever becomes of the file.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::key::{Own, Public};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::route_table::RouteTable;
use crate::model::router_state::{RouterState, hostname};
use crate::model::store::{self, Read};
use crate::router::server::Listen;
use crate::sync::crypto::{DeviceKey, Key, Sealed, open, seal};
use crate::sync::drive::{Drive, DriveFile, body_of, put};
use crate::sync::error::{Result, SyncError};

const LINK: &str = "link-";
const GONE: &str = "gone-";

/// A machine as it wrote itself down.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    pub machine: String,
    pub label: String,
    /// The public half of its key ([`Public::to_text`]).
    pub key: String,
    /// Where its daemon can be dialled; empty when it listens to itself alone.
    pub addresses: Vec<String>,
    pub port: u16,
    #[serde(default)]
    pub joined_ms: i64,
}

/// A machine that was removed: neither its id nor its key is taken again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gone {
    pub machine: String,
    pub key: Option<String>,
}

/// This machine and the others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Book {
    pub me: Peer,
    pub peers: Vec<Peer>,
    #[serde(default)]
    pub gone: Vec<Gone>,
}

impl Book {
    /// The machine called `name`: by its id, or by a label that only one has.
    #[must_use]
    pub fn named(&self, name: &str) -> Option<&Peer> {
        let all = || std::iter::once(&self.me).chain(&self.peers);
        all().find(|peer| peer.machine == name).or_else(|| {
            let mut called = all().filter(|peer| is_called(&peer.label, name));
            called.next().filter(|_| called.next().is_none())
        })
    }

    #[must_use]
    pub fn read(home: &Home) -> Option<Self> {
        match store::read_json(&path(home)) {
            Read::Json(value) => serde_json::from_value(value).ok(),
            _ => None,
        }
    }

    fn write(&self, home: &Home) -> Result<()> {
        store::write_json_atomic(&path(home), self, 0o600)
            .map_err(|e| SyncError::local(format!("could not write the list of machines: {e}")))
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

#[must_use]
pub fn path(home: &Home) -> PathBuf {
    crate::sync::state::sync_dir(home).join("links.json")
}

/// Forget the other machines: what `sync off` leaves.
pub fn forget(home: &Home) {
    let _ = std::fs::remove_file(path(home));
}

/// The files of a machine that leaves the vault.
#[must_use]
pub fn names_of(machine: &str) -> [String; 2] {
    [
        format!("{LINK}{machine}.json"),
        format!("{GONE}{machine}.json"),
    ]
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

/// This machine, as a round of sync knows it.
pub struct Here<'a> {
    pub home: &'a Home,
    pub env: &'a Env,
    pub machine: &'a str,
    pub label: &'a str,
    pub device: &'a DeviceKey,
    pub vault_key: &'a Key,
}

impl Here<'_> {
    fn write_down(&self, before: Option<&Peer>) -> Result<Peer> {
        let own = Own::of(self.device).map_err(SyncError::local)?;
        let port = RouterState::read(self.home).map_or_else(
            || before.map_or_else(|| port_of(self.home), |peer| peer.port),
            |state| state.port,
        );
        Ok(Peer {
            machine: self.machine.to_owned(),
            label: self.label.to_owned(),
            key: own.public.to_text(),
            addresses: addresses(self.home),
            port,
            joined_ms: before.map_or(0, |peer| peer.joined_ms),
        })
    }
}

/// The port its daemon will have. Read only: a missing table stays missing.
fn port_of(home: &Home) -> u16 {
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

/// What a sealed file of the vault says; `None` when this vault's key did not seal it under
/// that name.
fn opened(drive: &dyn Drive, file: &DriveFile, key: &Key) -> Option<Value> {
    let body = body_of(drive, file)?;
    let text = open(key, &Sealed::from_value(body.get("sealed")), &file.name).ok()?;
    serde_json::from_slice(&text).ok()
}

fn put_sealed(
    drive: &dyn Drive,
    files: &[DriveFile],
    name: &str,
    what: &impl Serialize,
    key: &Key,
) -> Result<()> {
    let text = serde_json::to_vec(what).map_err(|e| SyncError::local(e.to_string()))?;
    let body = json!({ "v": 1, "sealed": seal(key, &text, name)?.to_value() });
    put(drive, files, name, &body.to_string())
}

/// Whose file this is, by its name.
fn machine_of<'a>(file: &'a DriveFile, kind: &str) -> Option<&'a str> {
    file.name.strip_prefix(kind)?.strip_suffix(".json")
}

fn gone_in(drive: &dyn Drive, files: &[DriveFile], key: &Key) -> Vec<Gone> {
    files
        .iter()
        .filter_map(|file| Some((machine_of(file, GONE)?, file)))
        .filter_map(|(machine, file)| {
            let gone: Gone = serde_json::from_value(opened(drive, file, key)?).ok()?;
            (gone.machine == machine).then_some(gone)
        })
        .collect()
}

/// Whether another machine removed this one from the vault.
#[must_use]
pub fn was_removed(drive: &dyn Drive, files: &[DriveFile], machine: &str, key: &Key) -> bool {
    let [_, name] = names_of(machine);
    let mine: Vec<DriveFile> = files.iter().filter(|f| f.name == name).cloned().collect();
    !gone_in(drive, &mine, key).is_empty()
}

/// Write this machine down where that changed, and take in what the others wrote. `former`: the
/// ids it had before, whose files go.
pub fn exchange(
    drive: &dyn Drive,
    files: &[DriveFile],
    here: &Here<'_>,
    former: &[String],
) -> Result<()> {
    let before = Book::read(here.home);
    let mut written: Vec<Peer> = Vec::new();
    for file in files {
        let Some(machine) = machine_of(file, LINK) else {
            continue;
        };
        if former.iter().any(|id| id == machine) {
            let _ = drive.remove(&file.id);
            continue;
        }
        let peer = opened(drive, file, here.vault_key)
            .and_then(|value| serde_json::from_value::<Peer>(value).ok())
            .filter(|peer| peer.machine == machine && Public::from_text(&peer.key).is_some());
        if let Some(peer) = peer {
            written.push(peer);
        } else {
            tracing::warn!(file = %file.name, "a machine's record is not this vault's");
        }
    }
    let me = here.write_down(before.as_ref().map(|book| &book.me))?;
    if !written.contains(&me) {
        let [name, _] = names_of(here.machine);
        put_sealed(drive, files, &name, &me, here.vault_key)?;
    }
    let mut gone = before.as_ref().map_or_else(Vec::new, |b| b.gone.clone());
    for one in gone_in(drive, files, here.vault_key) {
        if !gone.contains(&one) {
            gone.push(one);
        }
    }
    let is_gone = |peer: &Peer| {
        gone.iter()
            .any(|g| g.machine == peer.machine || g.key.as_ref() == Some(&peer.key))
    };
    let mut peers: Vec<Peer> = written
        .into_iter()
        .filter(|peer| peer.machine != me.machine && peer.key != me.key && !is_gone(peer))
        .collect();
    peers.sort_by(|a, b| (&a.label, &a.machine).cmp(&(&b.label, &b.machine)));
    let book = Book { me, peers, gone };
    if before.as_ref() != Some(&book) {
        book.write(here.home)?;
    }
    Ok(())
}

/// Remove a machine from the vault: its records go, and what says that it is gone comes in their
/// place, sealed, so that every other machine stops talking to it at its next round.
pub fn remove(
    drive: &dyn Drive,
    files: &[DriveFile],
    home: &Home,
    vault_key: &Key,
    machine: &str,
) -> Result<()> {
    let [link, name] = names_of(machine);
    let mut book = Book::read(home);
    let known = book
        .as_ref()
        .and_then(|book| book.peers.iter().find(|p| p.machine == machine));
    let key = known.map(|p| p.key.clone()).or_else(|| {
        let file = files.iter().find(|f| f.name == link)?;
        let peer: Peer = serde_json::from_value(opened(drive, file, vault_key)?).ok()?;
        Some(peer.key)
    });
    let gone = Gone {
        machine: machine.to_owned(),
        key,
    };
    put_sealed(drive, files, &name, &gone, vault_key)?;
    if let Some(book) = &mut book {
        book.peers.retain(|p| p.machine != machine);
        book.gone.push(gone);
        book.write(home)?;
    }
    let device = crate::sync::devices::device_name(machine);
    for file in files.iter().filter(|f| f.name == link || f.name == device) {
        drive.remove(&file.id)?;
    }
    Ok(())
}
