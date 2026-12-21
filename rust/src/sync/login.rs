//! `sync login <machine> [account...]`: sign another machine's Claude accounts in from this
//! machine's browser (src/sync/remote-login.js, src/sync-commands.js `signInMachine`). Each
//! account in turn: its sign-in opens here, the login is checked against the profile's account
//! and organisation, sealed to that machine and left in the vault; then this waits a little for
//! the machine to pick them up.

use std::time::Duration;

use crate::model::env::Env;
use crate::model::paths::Home;
use crate::providers::{SignIn, driver};

use crate::model::time::now_ms;
use crate::sync::devices::Device;
use crate::sync::drive::Drive;
use crate::sync::error::{Result, SyncError};
use crate::sync::local::Local;
use crate::sync::mint::{CONSENT_TIMEOUT, Endpoints, MintAccount, MintUx, Minted, mint_logins};
use crate::sync::ops::vault_devices;
use crate::sync::remote_login::{Route, login_name, seal_login, send_login};
use crate::sync::state;

/// How long `sync login` waits for the other machine to pick its logins up (it wakes every 30 s).
pub const PICKUP_WAIT: Duration = Duration::from_secs(90);
const PICKUP_POLL: Duration = Duration::from_secs(5);

/// The machine a name means: its label, its id, or the start of either. The name you reach it by
/// over SSH (`mini`, `mini.gramini.lan`) is often not the name it syncs under (`vrmacmini.local`):
/// a part of the label that only one machine has is enough.
#[must_use]
pub fn machine_named<'a>(devices: &'a [Device], wanted: &str) -> Option<&'a Device> {
    let lower = wanted.to_lowercase();
    let part = lower.split('.').next().unwrap_or_default();
    let containing: Vec<&Device> = if part.is_empty() {
        Vec::new()
    } else {
        devices
            .iter()
            .filter(|d| d.label.to_lowercase().contains(part))
            .collect()
    };
    devices
        .iter()
        .find(|d| d.machine == wanted || d.label.to_lowercase() == lower)
        .or_else(|| {
            devices.iter().find(|d| {
                d.machine.starts_with(wanted) || d.label.to_lowercase().starts_with(&lower)
            })
        })
        .or_else(|| {
            containing
                .first()
                .copied()
                .filter(|_| containing.len() == 1)
        })
}

/// What the person is told while the batch runs.
#[allow(clippy::type_complexity)]
pub struct LoginUx<'a> {
    pub on_page: &'a (dyn Fn(&str, &[(String, String)], &[String], &[AccountView]) + Sync),
    pub on_sent: &'a (dyn Fn(&str, usize, usize, &str) + Sync),
    pub on_wrong: &'a (dyn Fn(&str, &str) + Sync),
    pub on_waiting: &'a (dyn Fn(&str) + Sync),
    pub sleep: &'a (dyn Fn(Duration) + Sync),
    pub wait: Duration,
    pub timeout: Duration,
    /// How long the page stays up after the batch ends.
    pub linger: Duration,
    /// Claude's endpoints (a test's stand-ins); the real ones when `None`.
    pub endpoints: Option<Endpoints>,
}

/// An account of the batch, as it is shown.
#[derive(Debug, Clone)]
pub struct AccountView {
    pub name: String,
    pub who: String,
}

/// How the batch ended.
#[derive(Debug, Default)]
pub struct LoginReport {
    pub machine: String,
    pub total: usize,
    pub installed: Vec<String>,
    pub waiting: Vec<String>,
    pub failed: Vec<(String, String)>,
}

/// This machine's own IPv4 addresses on the network.
#[must_use]
pub fn own_addresses() -> Vec<String> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            std::net::IpAddr::V4(ip) if !ip.is_loopback() => Some(ip.to_string()),
            _ => None,
        })
        .collect()
}

/// This machine's name on the VPN (tailscale's `MagicDNS`), or `None`.
fn vpn_name() -> Option<String> {
    [
        "tailscale",
        "/opt/homebrew/bin/tailscale",
        "/usr/local/bin/tailscale",
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    ]
    .into_iter()
    .find_map(|command| {
        let out = std::process::Command::new(command)
            .args(["status", "--json"])
            .output()
            .ok()?;
        let value: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
        let name = value
            .pointer("/Self/DNSName")?
            .as_str()?
            .trim_end_matches('.')
            .to_owned();
        (!name.is_empty()).then_some(name)
    })
}

/// Every name another device may reach this machine by: its VPN name first, then its host name and addresses.
fn lan_hosts(addresses: &[String]) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    for host in vpn_name()
        .into_iter()
        .chain(std::iter::once(crate::model::router_state::hostname()))
        .chain(addresses.iter().cloned())
    {
        if !host.is_empty() && !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    hosts
}

/// The Claude accounts to sign in: the ones named, or every profile here whose driver
/// declares Claude Code's own browser sign-in.
fn accounts_to_sign(local: &Local<'_>, names: &[String]) -> Result<Vec<MintAccount>> {
    let registry = local.registry();
    let claude: Vec<_> = registry
        .profiles
        .iter()
        .filter(|p| {
            driver(p.provider)
                .auth()
                .first()
                .is_some_and(|scheme| scheme.sign_in.contains(&SignIn::ClaudeCodeBrowser))
        })
        .collect();
    let chosen: Vec<_> = if names.is_empty() {
        claude.clone()
    } else {
        let mut picked = Vec::new();
        for name in names {
            let found = claude.iter().find(|p| &p.name == name).ok_or_else(|| {
                SyncError::local(format!(
                    "\"{name}\" is not a Claude profile here. One of: {}.",
                    claude
                        .iter()
                        .map(|p| p.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })?;
            picked.push(*found);
        }
        picked
    };
    Ok(chosen
        .into_iter()
        .map(|p| {
            let binding = p.account().cloned();
            MintAccount {
                name: p.name.clone(),
                email: binding.as_ref().and_then(|b| b.email.clone()),
                organization: binding.as_ref().and_then(|b| b.organization.clone()),
                binding,
            }
        })
        .collect())
}

/// Sign the target machine's accounts in. Needs a live Claude account at the browser.
pub fn sign_in_machine(
    home: &Home,
    env: &Env,
    wanted: Option<&str>,
    names: &[String],
    replace: bool,
    ux: &LoginUx<'_>,
) -> Result<LoginReport> {
    let record = state::read(home, &crate::model::router_state::hostname())?;
    if !record.is_on() {
        return Err(SyncError::local(
            "Sync is off on this machine. `zclaude sync on` first.",
        ));
    }
    let (connection, devices) = vault_devices(home, env)?;
    sign_in_with(
        home,
        env,
        &connection.drive,
        &devices,
        wanted,
        names,
        replace,
        ux,
    )
}

/// [`sign_in_machine`] on a given Drive and the machines it records.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn sign_in_with(
    home: &Home,
    env: &Env,
    drive: &dyn Drive,
    devices: &[Device],
    wanted: Option<&str>,
    names: &[String],
    replace: bool,
    ux: &LoginUx<'_>,
) -> Result<LoginReport> {
    let record = state::read(home, &crate::model::router_state::hostname())?;
    let offer = if devices.is_empty() {
        "No other machine syncs yet: run `zclaude sync on` there first.".to_owned()
    } else {
        format!(
            "One of: {}.",
            devices
                .iter()
                .map(|d| d.label.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let wanted = wanted.ok_or_else(|| SyncError::local(format!("Which machine? {offer}")))?;
    let target = machine_named(devices, wanted)
        .ok_or_else(|| SyncError::local(format!("No machine called \"{wanted}\" syncs. {offer}")))?
        .clone();
    let local = Local::new(home, env);
    let chosen = accounts_to_sign(&local, names)?;
    // Only a profile bound to an account can be signed in elsewhere: there is nothing to check any other against.
    let (accounts, unbound): (Vec<_>, Vec<_>) =
        chosen.into_iter().partition(|a| a.binding.is_some());
    let total = accounts.len() + unbound.len();
    let mut failed: Vec<(String, String)> = unbound
        .iter()
        .map(|a| {
            (
                a.name.clone(),
                format!(
                    "not bound to an account yet; `zclaude account login {}` here first",
                    a.name
                ),
            )
        })
        .collect();
    let views: Vec<AccountView> = accounts
        .iter()
        .map(|a| AccountView {
            name: a.name.clone(),
            who: crate::sync::mint_pages::named(a.email.as_deref(), a.organization.as_deref()),
        })
        .collect();
    let count = accounts.len();
    let sent = std::sync::Mutex::new(Vec::<String>::new());
    let addresses = own_addresses();
    let hosts = lan_hosts(&addresses);
    let settled = |name: &str, minted: &Minted| -> Result<()> {
        let route = Route {
            machine: &target.machine,
            public_key: &target.public_key,
            profile: name,
            from: &record.machine,
            replace,
        };
        send_login(
            drive,
            &seal_login(&minted.blob, &minted.owner, &route, now_ms())?,
            None,
        )?;
        let mut done = sent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        done.push(name.to_owned());
        (ux.on_sent)(name, done.len() - 1, count, &target.label);
        Ok(())
    };
    let page = |page: &str, links: &[(String, String)], lan: &[String]| {
        (ux.on_page)(page, links, lan, &views);
    };
    let results = mint_logins(
        accounts,
        &target.label,
        addresses,
        &hosts,
        &MintUx {
            on_page: &page,
            on_settled: &settled,
            on_wrong: ux.on_wrong,
            timeout: ux.timeout,
            linger: ux.linger,
            endpoints: ux.endpoints.clone(),
        },
    )?;
    failed.extend(
        results
            .into_iter()
            .filter_map(|(name, why)| why.map(|w| (name, w))),
    );
    let sent = sent
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let waiting = await_pickup(drive, &target, &sent, ux)?;
    let installed = sent
        .iter()
        .filter(|n| !waiting.contains(n))
        .cloned()
        .collect();
    Ok(LoginReport {
        machine: target.label,
        total,
        installed,
        waiting,
        failed,
    })
}

/// Wait for the machine to take its logins out of the vault; the names still there when time runs out.
fn await_pickup(
    drive: &dyn Drive,
    target: &Device,
    sent: &[String],
    ux: &LoginUx<'_>,
) -> Result<Vec<String>> {
    let mut waiting = sent.to_vec();
    if waiting.is_empty() {
        return Ok(waiting);
    }
    (ux.on_waiting)(&target.label);
    let mut waited = Duration::ZERO;
    while !waiting.is_empty() && waited < ux.wait {
        (ux.sleep)(PICKUP_POLL);
        waited += PICKUP_POLL;
        let names: Vec<String> = drive.list()?.into_iter().map(|f| f.name).collect();
        waiting.retain(|name| names.contains(&login_name(&target.machine, name)));
    }
    Ok(waiting)
}

/// The default timeout of a batch with nobody on its pages.
pub const IDLE_TIMEOUT: Duration = CONSENT_TIMEOUT;

#[cfg(test)]
mod login_tests;
