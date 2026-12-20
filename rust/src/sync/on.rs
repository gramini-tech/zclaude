//! `zclaude sync on`: sign in with Google, join the vault, and turn sync on. The first machine
//! creates the vault and sets a recovery passphrase once; every other one is approved by a
//! machine already syncing. With `--editor` each step is one JSON line on stdout and the
//! passphrase comes back on stdin (see `ask`); the extension's legacy `api sync-on` is this.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::model::api::Client;
use crate::model::cli::{
    CliError, Outcome, Stream, Style, exit, info, interactive, paint, success, warn,
};
use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::{Value, json};

use crate::model::time::now_ms;
use crate::sync::ask::{EditorAsk, TerminalAsk, say};
use crate::sync::crypto::encode_key;
use crate::sync::devices::{Me, REQUEST_TTL_MS, device_key, publish_device};
use crate::sync::error::SyncError;
use crate::sync::google::{Auth, HttpDrive, SignInUx, load_client, sign_in};
use crate::sync::secrets::{Secret, Secrets};
use crate::sync::state;
use crate::sync::terminal::Input;
use crate::sync::vault::{Ask, How, Joining, Why, obtain_vault_key};

const PRIVACY: &str = "Gramini runs no server for sync. Your profiles are encrypted here and kept in a private zclaude folder in your own Google Drive: https://gramini.com/privacy/zclaude";

/// Open an address in the person's browser; where there is no browser, they read it from the terminal.
pub fn open_url(url: &str) {
    let spawned = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
    if let Ok(mut child) = spawned {
        std::thread::spawn(move || child.wait());
    }
}

fn cyan(text: &str) -> String {
    paint(text, Style::Cyan, Stream::Stderr)
}

/// What to tell the person about the sign-in page, by browser or pasted address.
fn where_to_open(url: &str, remote: bool) -> String {
    if remote {
        format!(
            "Open this in any browser and allow access: {}\nThe browser then shows an address starting http://127.0.0.1 that does not load; paste that address here.",
            cyan(url)
        )
    } else {
        format!("If no browser opened, visit: {}", cyan(url))
    }
}

fn into_cli(error: SyncError) -> CliError {
    CliError::from(error)
}

/// Sleep in small steps until `ms` pass or `stop` is set; whether the full time passed.
fn nap(ms: u64, stop: &AtomicBool) -> bool {
    let mut left = ms;
    while left > 0 {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let chunk = left.min(100);
        std::thread::sleep(Duration::from_millis(chunk));
        left -= chunk;
    }
    !stop.load(Ordering::Relaxed)
}

pub fn command(home: &Home, env: &Env, port: Option<&str>, remote: bool, editor: bool) -> Outcome {
    if !interactive() && !editor {
        return Err(CliError::usage(
            "`zclaude sync on` signs in through your browser and may ask for the recovery passphrase, so it needs a terminal.",
        ));
    }
    info(PRIVACY);
    let port: u16 = port.and_then(|p| p.parse().ok()).unwrap_or(0);
    let signed = sign_in_step(home, env, port, remote, editor)?;
    let secrets = Secrets { home, env };
    let stored = json!({ "refreshToken": signed.refresh_token, "email": signed.email }).to_string();
    secrets
        .write(Secret::Google, &stored)
        .map_err(|e| into_cli(e.into()))?;
    success(&format!(
        "Signed in to Google as {}.",
        signed.email.as_deref().unwrap_or("your account")
    ));
    if editor {
        say(&json!({ "event": "signed-in", "email": signed.email }));
    }
    let auth = Auth::new(
        signed.refresh_token.clone(),
        load_client(home, env).map_err(into_cli)?,
    );
    let drive = HttpDrive::new(auth).map_err(into_cli)?;
    let record = state::read(home, &crate::model::router_state::hostname())
        .map_err(|e| into_cli(e.into()))?;
    let device = device_key(&secrets).map_err(into_cli)?;
    let me = Me {
        machine: record.machine.clone(),
        label: record.label.clone(),
        public_key: device.public_key.clone(),
    };
    let held = secrets.read(Secret::Vault).ok().flatten();
    let opened = join_vault(&drive, &me, &device, held.as_deref(), editor)?;
    let (key, how) = match opened.key {
        Ok(found) => found,
        Err(Why::Aborted) => return Err(CliError::new(exit::INTERRUPTED, "Cancelled.")),
        Err(Why::Expired) => {
            return Err(CliError::usage(format!(
                "Nobody approved this machine in {} minutes. Run `zclaude sync on` to ask again.",
                REQUEST_TTL_MS / 60_000
            )));
        }
        Err(Why::Refused) => {
            return Err(CliError::usage(
                "The request to join was refused or withdrawn; run `zclaude sync on` to ask again.",
            ));
        }
    };
    success(match how {
        How::Created => "Vault created in your Drive's zclaude folder.",
        How::Approved => "Approved: this machine has the vault key.",
        How::Recovered => "The recovery passphrase opened the vault.",
        How::Kept => "This machine already held this vault's key.",
    });
    if !opened.existed && how != How::Created {
        info(
            "Another machine created the vault a moment before this one; the recovery passphrase is the one set there.",
        );
    }
    secrets
        .write(Secret::Vault, &encode_key(&key))
        .map_err(|e| into_cli(e.into()))?;
    publish_device(&drive, &me, now_ms()).map_err(into_cli)?;
    finish(home, env, signed.email.as_deref(), how, &me, editor)
}

fn sign_in_step(
    home: &Home,
    env: &Env,
    port: u16,
    remote: bool,
    editor: bool,
) -> Result<crate::sync::google::SignedIn, CliError> {
    if !editor && !remote {
        info("Opening Google sign-in in your browser…");
    }
    let stop_paste = Arc::new(AtomicBool::new(false));
    let on_url = |url: &str| {
        if editor {
            say(&json!({ "event": "open", "url": url }));
        } else {
            if !remote {
                open_url(url);
            }
            info(&where_to_open(url, remote));
        }
    };
    let paste: Option<Box<dyn FnOnce() -> Option<String> + Send>> =
        (remote && !editor).then(|| {
            let stop = Arc::clone(&stop_paste);
            Box::new(move || {
                info("Paste the http://127.0.0.1... address from the browser:");
                Input::new().line(&stop)
            }) as Box<dyn FnOnce() -> Option<String> + Send>
        });
    let signed = sign_in(
        home,
        env,
        SignInUx {
            on_url: &on_url,
            paste,
            return_to: if editor && port == 0 {
                "VS Code"
            } else {
                "the terminal"
            },
            port,
            timeout: Duration::from_secs(300),
        },
    );
    stop_paste.store(true, Ordering::Relaxed);
    signed.map_err(into_cli)
}

fn join_vault(
    drive: &HttpDrive,
    me: &Me,
    device: &crate::sync::crypto::DeviceKey,
    held: Option<&str>,
    editor: bool,
) -> Result<crate::sync::vault::Obtained, CliError> {
    // Ctrl-C while waiting for the approval withdraws the request.
    let abort = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&abort);
    let _ = ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed));
    let mut ask: Box<dyn Ask> = if editor {
        Box::new(EditorAsk::default())
    } else {
        Box::new(TerminalAsk::default())
    };
    let now = now_ms;
    obtain_vault_key(
        drive,
        ask.as_mut(),
        &Joining {
            stored: held,
            me,
            device,
            abort: &abort,
            now: &now,
            sleep: &nap,
        },
    )
    .map_err(into_cli)
}

/// The end: a new session, the first round and the watch job, through the daemon (or here when it is down).
fn finish(home: &Home, env: &Env, email: Option<&str>, how: How, me: &Me, editor: bool) -> Outcome {
    let body = json!({ "email": email });
    let reply: Value = if let Ok(client) = Client::connect(home) {
        client.post("sync/on", &body)?
    } else {
        let enabled = crate::sync::ops::enable(home, env, email).map_err(into_cli)?;
        let round = match &enabled.outcome {
            Ok(outcome) => crate::sync::api::outcome_value(outcome),
            Err(error) => json!({ "error": error.to_string() }),
        };
        json!({ "service": enabled.service.is_ok(), "detail": enabled.service.err(), "round": round })
    };
    if reply.get("service").and_then(Value::as_bool) == Some(true) {
        info(
            "A background service keeps this machine in step from now on, checking every 30 seconds; `zclaude sync now` runs a round at once.",
        );
    } else {
        let detail = reply
            .get("detail")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        warn(&format!(
            "Sync could not install its background service ({detail}); run `zclaude sync now` to sync by hand."
        ));
    }
    if let Some(error) = reply.pointer("/round/error").and_then(Value::as_str) {
        return Err(CliError::internal(error));
    }
    crate::sync::commands::report_round(reply.get("round").unwrap_or(&Value::Null));
    if editor {
        say(&json!({
            "event": "done",
            "how": match how { How::Created => "created", How::Approved => "approved", How::Recovered => "recovered", How::Kept => "kept" },
            "email": email,
            "service": reply.get("service").and_then(Value::as_bool).unwrap_or(false),
            "machine": me.machine,
            "label": me.label,
        }));
    }
    Ok(exit::OK)
}
