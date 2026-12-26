//! `cdeck sync add <ssh-host> [--no-login]`: join a machine reached over SSH to the vault and sign
//! its Claude accounts in, all from here.
//!
//! The other machine runs `cdeck sync on --editor --callback-port <p>` over SSH, with a tunnel for
//! that port: Google's page opens in the browser here and its return reaches the other machine
//! through the tunnel. Each step comes back as a JSON line (see `ask`). The join code is read over
//! this SSH session, and that is what lets this machine approve the request without asking.
//!
//! The other machine's stdin is closed from the start: nothing is ever typed there. A Google account
//! without a vault asks for a new passphrase, and that ends the join, so no second vault is made.

use std::io::{BufRead as _, BufReader};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::Value;

use crate::model::cli::{CliError, Outcome, Stream, Style, exit, info, paint, success};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::proc;
use crate::sync::commands;
use crate::sync::crypto::show_code;

/// What starts cdeck on the other machine, first match wins: where it is installed (a Unix shell
/// over SSH reads no profile, so it is often not on the PATH there), then by name (Windows).
const THERE: [&str; 2] = ["\"$HOME/.cdeck/bin/cdeck\"", "cdeck"];
const INSTALL: &str = "curl -fsSL https://gramini-tech.github.io/zclaude/install | bash";
/// Long enough to type a password or accept a new host key.
const FIRST_ANSWER: Duration = Duration::from_secs(120);
/// How long a request may take to show in the vault after the machine said it was made.
const LOOKS: u32 = 20;
const BETWEEN_LOOKS: Duration = Duration::from_millis(1500);

/// `ssh` to one machine.
struct Ssh<'a> {
    program: &'a str,
    host: &'a str,
}

/// The other machine as it answered: how cdeck is started there, and its `sync status`.
#[derive(Debug)]
struct There {
    cdeck: &'static str,
    status: Value,
}

/// The vault's side of a join, on this machine.
trait Vault {
    fn requests(&self) -> Result<Vec<Value>, CliError>;
    fn grant(&self, machine: &str, request: &str) -> Result<String, CliError>;
    fn refuse(&self, machine: &str) -> Result<bool, CliError>;
}

struct Live<'a> {
    home: &'a Home,
    env: &'a Env,
}

impl Vault for Live<'_> {
    fn requests(&self) -> Result<Vec<Value>, CliError> {
        commands::requests(self.home, self.env)
    }

    fn grant(&self, machine: &str, request: &str) -> Result<String, CliError> {
        commands::grant(self.home, self.env, machine, request)
    }

    fn refuse(&self, machine: &str) -> Result<bool, CliError> {
        commands::refuse(self.home, self.env, machine)
    }
}

pub fn command(home: &Home, env: &Env, names: &[String], no_login: bool) -> Outcome {
    let [host] = names else {
        return Err(CliError::usage("Which machine?")
            .with_hint("cdeck sync add <host>, as you would `ssh` to it."));
    };
    if host.is_empty() || host.starts_with('-') {
        return Err(CliError::usage(format!(
            "\"{host}\" is not a machine's name."
        )));
    }
    let record = crate::sync::state::read(home, &crate::model::router_state::hostname())
        .map_err(|e| CliError::internal(e.to_string()))?;
    let Some(email) = record.email.as_deref().filter(|_| record.is_on()) else {
        return Err(CliError::usage("Sync is off on this machine.")
            .with_hint("`cdeck sync on` first; then this machine can let others in."));
    };
    let ssh = Ssh {
        program: "ssh",
        host,
    };
    let there = find(&ssh)?;
    let machine = if let Some(id) = already_in(&there.status, host, &record.machine, email)? {
        info(&format!("{host} syncs already."));
        id
    } else {
        info(&format!(
            "Joining {host} over SSH. Google's sign-in opens in the browser here; sign in as {email}."
        ));
        let open = |url: &str| {
            crate::ui::browser::show(url, None);
            info(&format!(
                "If no browser opened, visit: {}",
                paint(url, Style::Cyan, Stream::Stderr)
            ));
        };
        let done = join(&ssh, there.cdeck, email, &open, &Live { home, env })?;
        success(&format!(
            "{} is syncing.",
            text(&done, "label").unwrap_or(host)
        ));
        text(&done, "machine").unwrap_or(host).to_owned()
    };
    if no_login {
        return Ok(exit::OK);
    }
    crate::sync::login_cmd::command(home, env, &[machine], false, false)
}

fn text<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    value.get(name).and_then(Value::as_str)
}

/// The other machine's cdeck and what it says of sync there.
fn find(ssh: &Ssh<'_>) -> Result<There, CliError> {
    let host = ssh.host;
    let mut said = String::new();
    for cdeck in THERE {
        let ran = proc::run(
            Command::new(ssh.program)
                .args([
                    "-o",
                    "ConnectTimeout=15",
                    "-o",
                    "LogLevel=ERROR",
                    "--",
                    host,
                ])
                .arg(format!("{cdeck} sync status --json")),
            None,
            FIRST_ANSWER,
        )
        .map_err(|e| CliError::usage(format!("`ssh` could not start: {e}")))?;
        // 255 is ssh's own: no such host, no answer, or not let in.
        if ran.timed_out || ran.code == Some(255) {
            let why = if ran.timed_out {
                "it did not answer in time".to_owned()
            } else {
                ran.text()
            };
            return Err(
                CliError::new(exit::NETWORK, format!("{host} was not reached: {why}"))
                    .with_hint(format!("`ssh {host}` has to work first.")),
            );
        }
        // A login shell may print a greeting before it.
        let json = ran.stdout.find('{').and_then(|at| ran.stdout.get(at..));
        if let Some(status) = json.and_then(|j| serde_json::from_str(j).ok()) {
            return Ok(There { cdeck, status });
        }
        said = ran.text();
    }
    Err(
        CliError::usage(format!("cdeck did not answer on {host}: {said}")).with_hint(format!(
            "Install it there first. On macOS or Linux: {INSTALL}"
        )),
    )
}

/// The machine's id when it is in this vault already; an error when it must not be joined.
fn already_in(
    status: &Value,
    host: &str,
    this_machine: &str,
    email: &str,
) -> Result<Option<String>, CliError> {
    let id = status.pointer("/machine/id").and_then(Value::as_str);
    if id == Some(this_machine) {
        return Err(CliError::usage(format!("{host} is this machine.")));
    }
    if status.get("enabled").and_then(Value::as_bool) != Some(true) {
        return Ok(None);
    }
    match text(status, "email") {
        Some(theirs) if !theirs.eq_ignore_ascii_case(email) => Err(CliError::usage(format!(
            "{host} syncs as {theirs}, and this machine as {email}."
        ))
        .with_hint(format!(
            "To move it to this vault, run `cdeck sync off` on {host} first."
        ))),
        _ => Ok(id.map(str::to_owned)),
    }
}

/// A port that is free here now, for the tunnel.
fn free_port() -> Result<u16, CliError> {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .map_err(|e| CliError::internal(format!("no free port for the sign-in: {e}")))
}

/// Run `sync on` there and follow its steps; its last one (`done`) says which machine joined.
fn join(
    ssh: &Ssh<'_>,
    cdeck: &str,
    email: &str,
    open: &dyn Fn(&str),
    vault: &dyn Vault,
) -> Result<Value, CliError> {
    let host = ssh.host;
    let port = free_port()?;
    let mut child = Command::new(ssh.program)
        // A connection of its own: a shared one would keep the tunnel after this ends.
        .args(["-o", "ControlMaster=no", "-o", "ControlPath=none"])
        .args(["-o", "ExitOnForwardFailure=yes", "-o", "LogLevel=ERROR"])
        .args([
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=4",
        ])
        .args(["-L", &format!("127.0.0.1:{port}:127.0.0.1:{port}")])
        .args(["--", host])
        .arg(format!("{cdeck} sync on --editor --callback-port {port}"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        // What it says to a person appears here as it is.
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| CliError::usage(format!("`ssh` could not start: {e}")))?;
    let followed = child.stdout.take().map_or(Ok(None), |out| {
        follow(BufReader::new(out).lines(), host, email, open, vault)
    });
    if followed.is_err() {
        let _ = child.kill();
    }
    let ended = child.wait();
    if let Some(done) = followed? {
        return Ok(done);
    }
    let code = ended.ok().and_then(|status| status.code());
    Err(if code == Some(255) {
        CliError::new(
            exit::NETWORK,
            format!("The connection to {host} ended before it joined."),
        )
    } else {
        CliError::usage(format!("cdeck on {host} stopped before it joined."))
    }
    .with_hint(format!("Try again: cdeck sync add {host}")))
}

fn follow(
    lines: impl Iterator<Item = std::io::Result<String>>,
    host: &str,
    email: &str,
    open: &dyn Fn(&str),
    vault: &dyn Vault,
) -> Result<Option<Value>, CliError> {
    let mut done = None;
    for line in lines.map_while(Result::ok) {
        let Ok(event) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match text(&event, "event") {
            Some("open") => open(&sign_in_page(&event, host)?),
            Some("signed-in") => same_account(text(&event, "email"), host, email)?,
            Some("passphrase") => {
                return Err(CliError::usage(format!(
                    "The Google account {host} signed in with holds no vault, so there is nothing to join."
                ))
                .with_hint(format!("Run it again and sign in as {email}.")));
            }
            Some("join") => let_in(&event, vault, &std::thread::sleep)?,
            Some("done") => done = Some(event),
            _ => {}
        }
    }
    Ok(done)
}

/// The page to open. It comes from another machine, so only a web page is opened, never a file or a program.
fn sign_in_page(event: &Value, host: &str) -> Result<String, CliError> {
    text(event, "url")
        .and_then(|url| url::Url::parse(url).ok())
        .filter(|url| url.scheme() == "https")
        .map(String::from)
        .ok_or_else(|| CliError::usage(format!("{host} sent a sign-in page that is not one.")))
}

/// Another Google account has another vault, or none.
fn same_account(theirs: Option<&str>, host: &str, email: &str) -> Result<(), CliError> {
    match theirs {
        Some(theirs) if !theirs.eq_ignore_ascii_case(email) => Err(CliError::usage(format!(
            "{host} signed in to Google as {theirs}, but this machine syncs as {email}."
        ))
        .with_hint("Run it again and choose that account.")),
        _ => Ok(()),
    }
}

/// Approve the machine's request once it is in the vault, and only if it shows the code the machine
/// gave over SSH: with another code it is somebody else's request, and it is refused.
fn let_in(joining: &Value, vault: &dyn Vault, sleep: &dyn Fn(Duration)) -> Result<(), CliError> {
    let (Some(machine), Some(code)) = (text(joining, "machine"), text(joining, "code")) else {
        return Err(CliError::internal("the request to join names no machine"));
    };
    let label = text(joining, "label").unwrap_or(machine);
    for look in 0..LOOKS {
        if look > 0 {
            sleep(BETWEEN_LOOKS);
        }
        let waiting = vault.requests()?;
        let Some(request) = waiting.iter().find(|r| text(r, "machine") == Some(machine)) else {
            continue;
        };
        if text(request, "code") != Some(code) {
            vault.refuse(machine)?;
            return Err(CliError::usage(format!(
                "The request in the vault does not show {label}'s code, so it was refused."
            )));
        }
        let request_id = text(request, "requestId").unwrap_or_default();
        return match vault.grant(machine, request_id)?.as_str() {
            "granted" | "already" => {
                info(&format!("Approved {label} (code {}).", show_code(code)));
                Ok(())
            }
            why => Err(CliError::usage(format!(
                "{label}'s request could not be approved ({why})."
            ))),
        };
    }
    Err(CliError::usage(format!(
        "{label}'s request to join never reached the vault."
    )))
}

#[cfg(test)]
mod add_tests;
