//! The keys agent (src/sync/keys-agent.js): cdeck's Keychain items for a process
//! that cannot reach them. A process in an SSH session can neither read nor write
//! the macOS Keychain, so, like ssh-agent, one process in the logged-in desktop
//! session (`cdeck sync keys`, run by a `LaunchAgent`) answers read, write and
//! remove of cdeck's own items over a Unix socket in the 0700 sync folder, and
//! exits after a minute with nothing to do. It never serves an item that is not
//! cdeck's: the default login's `Claude Code-credentials` is Claude Code's.
//!
//! Only macOS needs it: there, and only there, [`usable`] is true. On Linux and Windows a
//! process reaches the machine's store (the Secret Service on the user's bus, the
//! Credential Manager) from any session itself, so nothing asks the agent there.
//!
//! Protocol: one line of JSON in, one line out, then the server closes.
//! Request `{"op":"read"|"write"|"remove","service","account"?,"value"?}`; reply
//! `{"ok":true,"value"?}` or `{"ok":false,"error"}`.

use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::{Value, json};

#[cfg(any(unix, test))]
use crate::model::keychain::{self, OwnItem, SystemKeychain};

/// Set in the agent's own process: it uses the Keychain itself, never itself.
pub const AGENT_FLAG: &str = "CDECK_KEYS_AGENT";

/// Whether this process should ask the agent when the Keychain refuses it: on macOS, only
/// from an SSH session (where the refusal means "no desktop session here"), never in the agent.
#[must_use]
pub fn usable(env: &Env) -> bool {
    let set = |name: &str| env.get(name).is_some_and(|v| !v.is_empty());
    cfg!(target_os = "macos")
        && env.get(AGENT_FLAG).is_none()
        && (set("SSH_CONNECTION") || set("SSH_CLIENT") || set("SSH_TTY"))
}

/// One request: `{op, service, account, value?}` to `{ok, value?}` or `{ok: false, error}`.
#[cfg(any(unix, test))]
fn answer(line: &str, default_account: &str) -> Value {
    let run = || -> Result<Value, String> {
        let request: Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
        let text = |name: &str| request.get(name).and_then(Value::as_str);
        let service = text("service").unwrap_or_default();
        let item = OwnItem::new(service).map_err(|e| e.to_string())?;
        let account = text("account").unwrap_or(default_account);
        match text("op") {
            Some("read") => keychain::read(&SystemKeychain, &item, account)
                .map(|v| json!({ "ok": true, "value": v }))
                .map_err(|e| e.to_string()),
            Some("write") => {
                let value = text("value").ok_or("a write needs a value")?;
                keychain::write(&SystemKeychain, &item, account, value)
                    .map(|()| json!({ "ok": true }))
                    .map_err(|e| e.to_string())
            }
            Some("remove") => keychain::remove(&SystemKeychain, &item, account)
                .map(|had| json!({ "ok": true, "value": had }))
                .map_err(|e| e.to_string()),
            other => Err(format!("no operation {}", other.unwrap_or("null"))),
        }
    };
    run().unwrap_or_else(|error| json!({ "ok": false, "error": error }))
}

#[cfg(unix)]
mod socket {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use super::{Env, Home, Value, answer};
    use crate::sync::services::{self, Job};
    use crate::sync::state::sync_dir;

    /// How long the agent waits for a next request before it exits.
    pub const IDLE: Duration = Duration::from_secs(60);
    /// How long a client waits for an agent it started to answer.
    const START_WAIT: Duration = Duration::from_secs(8);

    pub fn socket_path(home: &Home) -> PathBuf {
        sync_dir(home).join("keys.sock")
    }

    /// Serve the Keychain on the socket until `idle` passes with no request.
    pub fn serve(home: &Home, env: &Env, idle: Duration) -> std::io::Result<()> {
        let path = socket_path(home);
        std::fs::create_dir_all(sync_dir(home))?;
        std::fs::set_permissions(sync_dir(home), std::fs::Permissions::from_mode(0o700))?;
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        tracing::info!(path = %path.display(), "keys agent listening");
        let account = crate::model::credentials::credential_account(env);
        let mut last = Instant::now();
        while last.elapsed() < idle {
            match listener.accept() {
                Ok((stream, _)) => {
                    last = Instant::now();
                    if let Err(error) = serve_one(&stream, &account) {
                        tracing::warn!(%error, "keys agent: a request failed");
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&path);
                    return Err(e);
                }
            }
        }
        let _ = std::fs::remove_file(&path);
        tracing::info!("keys agent stopped: idle");
        Ok(())
    }

    fn serve_one(stream: &UnixStream, account: &str) -> std::io::Result<()> {
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut line = String::new();
        // One line, at most 64 KiB: a client that sends more is not asking for a Keychain item.
        BufReader::new(stream.take(65_536)).read_line(&mut line)?;
        let mut reply = answer(line.trim_end(), account).to_string();
        reply.push('\n');
        (&mut &*stream).write_all(reply.as_bytes())
    }

    /// One request over the socket; starts the agent through its job when nothing answers.
    pub fn ask(home: &Home, request: &Value) -> Result<Value, String> {
        let path = socket_path(home);
        let deadline = Instant::now() + START_WAIT;
        let mut started = false;
        loop {
            match exchange(&path, request) {
                Ok(reply) => return Ok(reply),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                    ) && Instant::now() < deadline =>
                {
                    if !started {
                        started = true;
                        services::install(home, Job::Keys)
                            .map_err(|e| format!("the keys agent could not be started: {e}"))?;
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                Err(error) => return Err(format!("the keys agent did not answer ({error})")),
            }
        }
    }

    pub(super) fn exchange(path: &Path, request: &Value) -> std::io::Result<Value> {
        let mut stream = UnixStream::connect(path)?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        stream.write_all(format!("{request}\n").as_bytes())?;
        let mut reply = String::new();
        BufReader::new(stream).read_line(&mut reply)?;
        serde_json::from_str(reply.trim()).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "the keys agent gave no answer",
            )
        })
    }
}

/// Serve until idle (`cdeck sync keys`, the job's command).
#[cfg(unix)]
pub fn run_keys_agent(home: &Home, env: &Env) -> std::io::Result<()> {
    socket::serve(home, env, socket::IDLE)
}

/// Serve until idle (`cdeck sync keys`, the job's command).
#[cfg(not(unix))]
pub fn run_keys_agent(_home: &Home, _env: &Env) -> std::io::Result<()> {
    Err(std::io::Error::other(
        "the keys agent serves macOS SSH sessions only; nothing starts it here",
    ))
}

/// Where there are no Unix sockets there is no agent to ask; [`usable`] keeps callers off it.
#[cfg(not(unix))]
mod socket {
    use super::{Home, Value};

    pub fn ask(_home: &Home, _request: &Value) -> Result<Value, String> {
        Err("there is no keys agent on this system".into())
    }
}

/// Ask the agent for an item; `Ok(None)` for a read of nothing (and for a write or remove).
pub fn ask(
    home: &Home,
    env: &Env,
    op: &str,
    service: &str,
    account: &str,
    value: Option<&str>,
) -> Result<Option<Value>, String> {
    if !usable(env) {
        return Err(
            "this process does not ask the keys agent (not macOS, or not an SSH session)".into(),
        );
    }
    let mut request = json!({ "op": op, "service": service, "account": account });
    if let (Some(value), Some(map)) = (value, request.as_object_mut()) {
        map.insert("value".into(), Value::String(value.to_owned()));
    }
    let reply = socket::ask(home, &request)?;
    if reply.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(reply.get("value").filter(|v| !v.is_null()).cloned());
    }
    let why = reply
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("no reason");
    Err(format!("the keys agent refused: {why}"))
}

#[cfg(test)]
mod keys_agent_tests;
