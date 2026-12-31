//! Tailscale, where a machine has it: what the machine is called on that network, and having it
//! pass the console on under a name with a certificate.

use std::net::IpAddr;

use serde_json::Value;

use crate::model::cli::CliError;
use crate::model::runner::{Ran, Run};

/// The only part of the daemon that is passed on.
pub(crate) const PART: &str = "/__cdeck";
/// The ports that it serves `https` on; the first needs no number in the address.
const PORTS: [u16; 3] = [443, 8443, 10000];
const PLACES: [&str; 4] = [
    "tailscale",
    "/opt/homebrew/bin/tailscale",
    "/usr/local/bin/tailscale",
    "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
];
const HTTPS_PAGE: &str = "https://login.tailscale.com/admin/dns";

pub(crate) struct Tailscale<'a> {
    run: &'a dyn Run,
    program: &'static str,
    /// What `tailscale status` says.
    status: Value,
}

fn why(ran: &Ran) -> &str {
    [ran.stderr.trim(), ran.stdout.trim()]
        .into_iter()
        .find(|said| !said.is_empty())
        .unwrap_or("it did not say why")
}

impl<'a> Tailscale<'a> {
    /// The one that is installed here.
    pub fn find(run: &'a dyn Run) -> Option<Self> {
        PLACES.into_iter().find_map(|program| {
            let said = run.run(program, &["status", "--json"], None);
            Some(Self {
                run,
                program,
                status: serde_json::from_str(&said.stdout).ok()?,
            })
        })
    }

    /// This machine's name on the network.
    pub fn name(&self) -> Option<String> {
        let name = self.status.pointer("/Self/DNSName")?.as_str()?;
        Some(name.trim_end_matches('.').to_owned()).filter(|name| !name.is_empty())
    }

    /// The addresses of each other machine on it that is awake, the usual one first.
    pub fn neighbours(&self) -> Vec<Vec<IpAddr>> {
        let peers = self.status.get("Peer").and_then(Value::as_object);
        let awake = peers.into_iter().flatten().map(|(_, peer)| peer);
        let awake = awake.filter(|peer| peer.get("Online") == Some(&Value::Bool(true)));
        let ips = |peer: &Value| {
            let ips = peer.get("TailscaleIPs")?.as_array()?.iter();
            Some(ips.filter_map(|ip| ip.as_str()?.parse().ok()).collect())
        };
        awake.filter_map(ips).collect()
    }

    fn call(&self, args: &[&str]) -> Ran {
        self.run.run(self.program, args, None)
    }

    fn serves(&self) -> Value {
        let said = self.call(&["serve", "status", "--json"]);
        serde_json::from_str(&said.stdout).unwrap_or_default()
    }

    /// Pass the console of the daemon on `daemon` on, unless it is already: the address it has then.
    pub fn serve(&self, daemon: u16) -> Result<String, CliError> {
        if self.status.get("BackendState").and_then(Value::as_str) != Some("Running") {
            return Err(
                CliError::usage("Tailscale is installed here and not connected.")
                    .with_hint("`tailscale up` connects it."),
            );
        }
        let name = self
            .status
            .get("CertDomains")
            .and_then(Value::as_array)
            .and_then(|names| names.first()?.as_str())
            .ok_or_else(|| {
                CliError::usage(
                    "Your Tailscale network gives its machines no https certificates yet.",
                )
                .with_hint(format!(
                    "Turn on \"HTTPS Certificates\" once, at the end of {HTTPS_PAGE} (the names of machines that use it become public in the certificate logs), then run this again."
                ))
            })?;
        let serves = self.serves();
        let target = format!("http://127.0.0.1:{daemon}{PART}");
        let place = |port: u16| format!("{name}:{port}");
        let port = PORTS
            .into_iter()
            .find(|port| is_free(&serves, &place(*port), *port))
            .ok_or_else(|| {
                CliError::usage("Every https port of Tailscale here is taken by something else.")
                    .with_hint("`tailscale serve status` shows what is served.")
            })?;
        if handler(&serves, &place(port)) != Some(target.as_str()) {
            let [https, path] = flags(&port.to_string());
            let ran = self.call(&["serve", "--bg", &https, &path, &target]);
            if !ran.ok {
                let why = why(&ran);
                return Err(CliError::usage(format!(
                    "Tailscale did not take the page: {why}"
                ))
                .with_hint(
                    "On Linux, `sudo tailscale set --operator=$USER` lets you do this without root.",
                ));
            }
        }
        Ok(match port {
            443 => format!("https://{name}"),
            port => format!("https://{name}:{port}"),
        })
    }

    /// Pass it on no more. `None`: it did not; else why it still does.
    pub fn serve_no_more(&self) -> Option<Result<(), String>> {
        let serves = self.serves();
        let places = serves.get("Web").and_then(Value::as_object);
        let ours = places
            .into_iter()
            .flatten()
            .filter(|(place, _)| handler(&serves, place).is_some());
        let mut done = None;
        for (place, _) in ours {
            let [https, path] = flags(place.rsplit(':').next().unwrap_or_default());
            let ran = self.call(&["serve", &https, &path, "off"]);
            if !ran.ok {
                return Some(Err(why(&ran).to_owned()));
            }
            done = Some(Ok(()));
        }
        done
    }
}

/// Which part of which port.
fn flags(port: &str) -> [String; 2] {
    [format!("--https={port}"), format!("--set-path={PART}")]
}

/// What is passed on for the console at `place`, a name with its port.
fn handler<'a>(serves: &'a Value, place: &str) -> Option<&'a str> {
    let at = serves.get("Web")?.get(place)?.get("Handlers")?;
    at.get(PART)?.get("Proxy")?.as_str()
}

/// Whether the console can have `port`: nothing else speaks on it but `https`, and it is not open
/// to the whole internet (Tailscale's Funnel).
fn is_free(serves: &Value, place: &str, port: u16) -> bool {
    let is_public =
        serves.get("AllowFunnel").and_then(|open| open.get(place)) == Some(&Value::Bool(true));
    let speaks_https = serves
        .get("TCP")
        .and_then(|ports| ports.get(port.to_string()))
        .is_none_or(|one| one.get("HTTPS") == Some(&Value::Bool(true)));
    !is_public && speaks_https
}
