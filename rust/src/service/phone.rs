//! `cdeck setup phone`: the deck on a phone. A phone installs a page and lets it notify only over
//! `https`, which needs a name and a certificate for it. Tailscale gives both to every machine of
//! a private network and passes what comes on to the daemon; any other proxy that does so is named
//! by its address. What only a person can do is said, and the next run goes on from there.

use serde_json::{Value, json};

use crate::link::tailscale::{PART, Tailscale};
use crate::model::api::{ApiError, Client, reason};
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::paths::Home;
use crate::model::runner::Run;
use crate::model::web;

/// The daemon, as this command asks it.
pub(super) trait Daemon {
    fn port(&self) -> u16;
    fn ask(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, ApiError>;
    /// Whether the daemon behind `front` answers; `Err` says what came instead.
    fn answers_at(&self, front: &str) -> Result<(), String>;
}

impl Daemon for Client {
    fn port(&self) -> u16 {
        Self::port(self)
    }

    fn ask(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, ApiError> {
        self.call(method, path, body)
    }

    fn answers_at(&self, front: &str) -> Result<(), String> {
        // The first request to a new name waits for its certificate.
        let client = web::waiting()
            .timeout(std::time::Duration::from_secs(40))
            .build()
            .map_err(|e| reason(&e))?;
        let answer = client.get(format!("{front}{PART}/healthz")).send();
        let answer = answer.map_err(|e| reason(&e))?;
        let status = answer.status();
        let is = answer.json::<Value>().unwrap_or_default();
        if is.get("port").and_then(Value::as_u64) == Some(self.port().into()) {
            Ok(())
        } else {
            Err(format!("something else answers there ({status})"))
        }
    }
}

/// `setup phone [<https address>]`, `setup phone [<device>] --remove`.
pub(super) fn run(home: &Home, run: &dyn Run, parsed: &Parsed) -> Outcome {
    let daemon = Client::connect(home)?;
    let lines = if parsed.flag("remove") {
        remove(&daemon, run, parsed.arg(1))?
    } else {
        set_up(&daemon, run, parsed.arg(1))?
    };
    for line in lines {
        cli::out(&line);
    }
    Ok(exit::OK)
}

fn set_up(
    daemon: &dyn Daemon,
    run: &dyn Run,
    address: Option<&str>,
) -> Result<Vec<String>, CliError> {
    let front = match address {
        Some(address) => address.to_owned(),
        None => match Tailscale::find(run) {
            Some(tailscale) => tailscale.serve(daemon.port())?,
            // One of your own was named before.
            None => front_of(daemon)?.ok_or_else(|| {
                CliError::usage(
                    "A phone needs an https address for this machine, and there is none yet.",
                )
                .with_hint(
                    "Install Tailscale here and on the phone (https://tailscale.com/download), or name the address of a proxy of your own that leads to this daemon: `cdeck setup phone https://deck.example.net`.",
                )
            })?,
        },
    };
    let kept = daemon.ask("PUT", "devices/front", Some(&json!({ "front": front })))?;
    let front = kept.get("front").and_then(Value::as_str).unwrap_or(&front);
    let reached = daemon.answers_at(front);
    let code = daemon.ask("POST", "devices/code", None)?;
    let code = code.get("code").and_then(Value::as_str).unwrap_or_default();
    let (left, right) = code.split_at_checked(4).unwrap_or((code, ""));
    let mut lines = vec![
        format!("Open on the phone  {front}{PART}/app"),
        format!("and type the code  {left}-{right}"),
        String::new(),
        "On an iPhone or iPad add the page to the Home Screen first, and type the code there."
            .to_owned(),
        "Then turn notices on under Settings, Phones and notices.".to_owned(),
        "The code is for one device and good for 10 minutes; run this again for the next one."
            .to_owned(),
    ];
    if let Err(why) = reached {
        lines.push(format!(
            "This machine itself could not open that address: {why}. Try it on the phone all the same."
        ));
    }
    let devices = daemon.ask("GET", "devices", None)?;
    let names = names_of(&devices);
    if !names.is_empty() {
        lines.push(format!(
            "Signed in: {}. `cdeck setup phone <name> --remove` signs one out.",
            names.join(", ")
        ));
    }
    Ok(lines)
}

fn front_of(daemon: &dyn Daemon) -> Result<Option<String>, CliError> {
    let is = daemon.ask("GET", "devices", None)?;
    Ok(is.get("front").and_then(Value::as_str).map(str::to_owned))
}

fn names_of(devices: &Value) -> Vec<&str> {
    let all = devices.get("devices").and_then(Value::as_array);
    all.into_iter()
        .flatten()
        .filter_map(|one| one.get("name")?.as_str())
        .collect()
}

/// Sign one device out, or all of them; with all of them the address goes too.
fn remove(daemon: &dyn Daemon, run: &dyn Run, name: Option<&str>) -> Result<Vec<String>, CliError> {
    if let Some(name) = name {
        let path = format!("devices/{}", crate::model::js::encode_uri_component(name));
        daemon.ask("DELETE", &path, None)?;
        return Ok(vec![format!("{name} is signed out.")]);
    }
    let gone = daemon.ask("DELETE", "devices", None)?;
    let gone = gone.get("removed").and_then(Value::as_u64);
    daemon.ask("PUT", "devices/front", Some(&json!({ "front": null })))?;
    let mut lines = vec![match gone.unwrap_or_default() {
        1 => "One device is signed out.".to_owned(),
        gone => format!("{gone} devices are signed out."),
    }];
    lines.extend(take_back(run));
    Ok(lines)
}

/// Tailscale passes the page on no more, where it did: what to say of that.
pub(super) fn take_back(run: &dyn Run) -> Option<String> {
    Some(match Tailscale::find(run)?.serve_no_more()? {
        Ok(()) => "Tailscale no longer passes the page on.".to_owned(),
        Err(why) => format!(
            "Tailscale still passes the page on ({why}). `tailscale serve status` shows it."
        ),
    })
}

#[cfg(test)]
#[path = "phone_tests.rs"]
mod tests;
