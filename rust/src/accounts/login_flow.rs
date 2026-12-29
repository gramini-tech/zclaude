//! A sign-in the daemon runs for a client that has no terminal (the console).
//! The command line runs Claude Code's `auth login` itself and brackets it with
//! `begin` and `finish`; here the daemon does the same on a thread: it holds the
//! snapshot, starts `claude auth login`, reads the address Claude Code prints,
//! lets the person paste the code when the browser cannot reach this machine,
//! and judges the result with the same `finish` the command line calls. Every
//! change of state is announced on `api/events`, so the page follows it.
//!
//! One flow per profile; starting another replaces it. A flow is never kept
//! past the daemon, and a snapshot of a flow that did not finish is dropped.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::model::api::{ApiError, Call, Ctx, announce};
use crate::model::registry::Profile;
use serde_json::{Value, json};

use crate::accounts::api::{api_error, io_error};
use crate::accounts::api_login::{finish, hold, take};
use crate::accounts::binding::snapshot_login;
use crate::accounts::clock::Now;
use crate::accounts::oauth::issuer::bring;
use crate::accounts::support;

/// A sign-in that is still waiting after this long is ended (Claude Code's own wait is shorter).
const GIVE_UP: Duration = Duration::from_mins(10);
const POLL: Duration = Duration::from_millis(200);
/// How long `claude auth logout` may take.
const LOGOUT_WAIT: Duration = Duration::from_secs(30);
/// A pasted code is a short token; anything longer is not one.
const CODE_MAX: usize = 4096;

/// What the page is told of a flow.
#[derive(Clone)]
struct View {
    /// `waiting` (for the browser or a pasted code), `judging`, or `done`.
    state: &'static str,
    url: Option<String>,
    /// The short code the person types at that address, where a sign-in works by one.
    user_code: Option<String>,
    started_at_ms: i64,
    /// What `finish` said, or why the sign-in ended without one.
    result: Option<Value>,
}

/// What a sign-in is made of while it runs.
pub(crate) enum Running {
    /// Claude Code's own `auth login`, and where a pasted code goes.
    Claude {
        stdin: Option<ChildStdin>,
        child: Arc<Mutex<Child>>,
    },
    /// One of cdeck's own (`accounts::oauth_flow`), which stops when this says so.
    Ours(Arc<AtomicBool>),
}

struct Flow {
    id: u64,
    view: View,
    running: Running,
}

impl Flow {
    /// Hand it what the person pasted; `None` when it takes nothing.
    fn hand(&mut self, code: &str) -> Option<std::io::Result<()>> {
        match &mut self.running {
            Running::Claude { stdin, .. } => {
                let stdin = stdin.as_mut()?;
                Some(writeln!(stdin, "{code}").and_then(|()| stdin.flush()))
            }
            Running::Ours(_) => Some(bring(self.view.url.as_ref()?, code)),
        }
    }
}

static FLOWS: Mutex<Option<HashMap<String, Flow>>> = Mutex::new(None);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn with_flows<T>(work: impl FnOnce(&mut HashMap<String, Flow>) -> T) -> T {
    let mut guard = FLOWS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    work(guard.get_or_insert_with(HashMap::new))
}

/// What the name of a sign-in to an MCP server begins with; no account's name has a colon.
pub(crate) const SERVER: &str = "mcp:";

fn changed(name: &str, state: &str) {
    let (kind, name) = match name.strip_prefix(SERVER) {
        Some(server) => ("mcp", server),
        None => ("profiles", name),
    };
    announce(json!({ "kind": kind, "name": name, "login": state }));
}

fn kill(child: &Mutex<Child>) {
    let mut child = child
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _ = child.kill();
    let _ = child.wait();
}

/// The flow of `name` as the login read shows it, or `None`.
#[must_use]
pub fn view(name: &str) -> Option<Value> {
    with_flows(|flows| {
        flows.get(name).map(|flow| {
            json!({
                "state": flow.view.state,
                "url": flow.view.url,
                "userCode": flow.view.user_code,
                "startedAtMs": flow.view.started_at_ms,
                "result": flow.view.result,
            })
        })
    })
}

/// Change the flow `id` of `name`, if it is still the current one.
fn update(name: &str, id: u64, change: impl FnOnce(&mut Flow)) -> bool {
    with_flows(|flows| {
        flows
            .get_mut(name)
            .filter(|flow| flow.id == id)
            .is_some_and(|flow| {
                change(flow);
                true
            })
    })
}

/// A sign-in of `name` begins, in place of any before it. Answers its id and when it began.
pub(crate) fn open(name: &str, running: Running) -> (u64, i64) {
    cancel(name);
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    let started_at_ms = Now::real().ms;
    let view = View {
        state: "waiting",
        url: None,
        user_code: None,
        started_at_ms,
        result: None,
    };
    with_flows(|flows| flows.insert(name.to_owned(), Flow { id, view, running }));
    changed(name, "waiting");
    (id, started_at_ms)
}

/// What the person has to open, and the code to type there where there is one.
pub(crate) fn shown(name: &str, id: u64, url: &str, user_code: Option<&str>) {
    let known = update(name, id, |flow| {
        flow.view.url = Some(url.to_owned());
        flow.view.user_code = user_code.map(str::to_owned);
    });
    if known {
        changed(name, "waiting");
    }
}

/// The person is through; what they signed in to is looked at. False when this sign-in was
/// cancelled or replaced meanwhile: there is nothing to judge.
pub(crate) fn judging(name: &str, id: u64) -> bool {
    let known = update(name, id, |flow| {
        flow.view.state = "judging";
        if let Running::Claude { stdin, .. } = &mut flow.running {
            *stdin = None;
        }
    });
    if known {
        changed(name, "judging");
    }
    known
}

/// The end of a sign-in, with what came of it.
pub(crate) fn done(name: &str, id: u64, result: Value) {
    update(name, id, |flow| {
        flow.view.state = "done";
        flow.view.result = Some(result);
    });
    changed(name, "done");
}

/// `POST profiles/{name}/login {step: "start", sso?, console?, email?}`.
pub fn start(ctx: &Ctx<'_>, call: &Call, profile: &Profile) -> Result<Value, ApiError> {
    let bin = crate::accounts::claude_bin::require(ctx.env).map_err(api_error)?;
    let dir = profile.dir().unwrap_or_default().to_owned();
    cancel(&profile.name);
    let security = crate::model::credentials::SystemSecurity;
    let now = Now::real();
    let snapshot = snapshot_login(&dir, ctx.env, &security).map_err(|e| io_error(&e))?;
    let handle = hold(snapshot, now);
    let mut args = vec!["auth".to_owned(), "login".to_owned()];
    if call.flag("sso") {
        args.push("--sso".into());
    }
    if call.flag("console") {
        args.push("--console".into());
    }
    if let Some(email) = call.field("email").map(str::trim).filter(|e| !e.is_empty()) {
        args.push("--email".into());
        args.push(email.to_owned());
    }
    let mut command = crate::accounts::claude_bin::profile_command(&bin, &dir, &[]);
    command
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = take(&handle);
            return Err(ApiError::internal(format!(
                "Could not start claude: {error}"
            )));
        }
    };
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let child = Arc::new(Mutex::new(child));
    let running = Running::Claude {
        stdin,
        child: Arc::clone(&child),
    };
    let (id, started_at_ms) = open(&profile.name, running);
    let name = profile.name.clone();
    if let Some(stdout) = stdout {
        let name = name.clone();
        std::thread::spawn(move || read_address(&name, id, stdout));
    }
    let (home, env) = (ctx.home.clone(), ctx.env.clone());
    let judged = profile.clone();
    std::thread::spawn(move || wait(&home, &env, &judged, id, &child, &handle));
    Ok(json!({ "state": "waiting", "startedAtMs": started_at_ms }))
}

/// The address Claude Code prints for the browser is the first line that is a link.
fn read_address(name: &str, id: u64, stdout: std::process::ChildStdout) {
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        let line = line.trim();
        if line.starts_with("https://") {
            shown(name, id, line, None);
        }
    }
}

/// End of the child: judge the login it left, or say why it ended without one.
fn wait(
    home: &crate::model::paths::Home,
    env: &crate::model::env::Env,
    profile: &Profile,
    id: u64,
    child: &Mutex<Child>,
    handle: &str,
) {
    let started = Instant::now();
    let code = loop {
        let status = child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .try_wait();
        match status {
            Ok(Some(status)) => break Some(status.code().unwrap_or(1)),
            Ok(None) if started.elapsed() < GIVE_UP => std::thread::sleep(POLL),
            _ => {
                kill(child);
                break None;
            }
        }
    };
    let name = profile.name.as_str();
    // Cancelled or replaced while it waited: nothing to judge.
    if !judging(name, id) {
        let _ = take(handle);
        return;
    }
    let result = match code {
        Some(0) => judge(home, env, profile, handle),
        Some(code) => {
            let _ = take(handle);
            ended(&format!("`claude auth login` ended with {code}."))
        }
        None => {
            let _ = take(handle);
            ended("The sign-in was not finished in 10 minutes.")
        }
    };
    done(name, id, result);
}

/// A sign-in that ended without a login: why, and that nothing was changed.
pub(crate) fn ended(why: &str) -> Value {
    json!({ "ok": false, "why": why, "fix": "Start the sign-in again.", "restored": true })
}

fn judge(
    home: &crate::model::paths::Home,
    env: &crate::model::env::Env,
    profile: &Profile,
    handle: &str,
) -> Value {
    let Some(snapshot) = take(handle) else {
        return ended("The daemon no longer holds that sign-in.");
    };
    let emit = |event: Value| announce(event);
    let ctx = Ctx {
        home,
        env,
        emit: &emit,
    };
    let security = crate::model::credentials::SystemSecurity;
    let kc = support::keychain();
    let asked = Call::new("POST", "login", Value::Null);
    match finish(
        &ctx,
        &asked,
        profile,
        &snapshot,
        &security,
        &kc,
        Now::real(),
    ) {
        Ok(value) => value,
        Err(error) => ended(&error.message),
    }
}

/// `{step: "code", code}`: what the person pasted: the code of the browser's page, or the address
/// that the browser ended on, where it could not reach this machine.
pub fn paste(name: &str, call: &Call) -> Result<Value, ApiError> {
    let code = call.field("code").map(str::trim).unwrap_or_default();
    if code.is_empty() || code.len() > CODE_MAX || code.contains(['\n', '\r']) {
        return Err(ApiError::invalid("Paste the code the browser showed."));
    }
    let wrote = with_flows(|flows| {
        let flow = flows.get_mut(name)?;
        (flow.view.state == "waiting").then(|| flow.hand(code))?
    });
    let nobody = ApiError::conflict("No sign-in is waiting for a code.")
        .with_hint("Start the sign-in again.");
    wrote.ok_or(nobody)?.map_err(|error| {
        ApiError::invalid(format!("The code did not reach the sign-in: {error}"))
    })?;
    Ok(json!({ "sent": true }))
}

/// `{step: "cancel"}`: end a flow that waits, or drop one that is done.
pub fn cancel(name: &str) -> Value {
    let removed = with_flows(|flows| flows.remove(name));
    let had = removed.is_some();
    if let Some(flow) = removed {
        match &flow.running {
            Running::Claude { child, .. } => kill(child),
            Running::Ours(stop) => stop.store(true, Ordering::Relaxed),
        }
        changed(name, "cancelled");
    }
    json!({ "cancelled": had })
}

/// `{step: "logout"}`: Claude Code's own `auth logout` on the profile's login, then the shadow copy goes.
pub fn logout(ctx: &Ctx<'_>, profile: &Profile) -> Result<Value, ApiError> {
    let bin = crate::accounts::claude_bin::require(ctx.env).map_err(api_error)?;
    let dir = profile.dir().unwrap_or_default().to_owned();
    cancel(&profile.name);
    let mut command = crate::accounts::claude_bin::profile_command(&bin, &dir, &[]);
    command
        .args(["auth", "logout"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|e| ApiError::internal(format!("Could not start claude: {e}")))?;
    let started = Instant::now();
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(1),
            Ok(None) if started.elapsed() < LOGOUT_WAIT => std::thread::sleep(POLL),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ApiError::internal("`claude auth logout` did not finish."));
            }
        }
    };
    if code != 0 {
        return Err(ApiError::internal(format!(
            "`claude auth logout` ended with {code}."
        )));
    }
    let kc = support::keychain();
    crate::accounts::shadow::forget(ctx.home, &dir, ctx.env, &kc);
    (ctx.emit)(json!({ "kind": "profiles", "name": profile.name }));
    Ok(json!({ "name": profile.name, "signedOut": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pasted(name: &str, code: &str) -> Result<Value, ApiError> {
        paste(
            name,
            &Call::new("POST", "login", json!({ "step": "code", "code": code })),
        )
    }

    #[test]
    fn a_code_is_refused_when_it_is_empty_or_not_one_line_or_no_sign_in_waits_for_it() {
        let empty = pasted("never-started", "  ").unwrap_err();
        assert_eq!(empty.message, "Paste the code the browser showed.");
        let two_lines = pasted("never-started", "abc\ndef").unwrap_err();
        assert_eq!(two_lines.message, "Paste the code the browser showed.");
        let nobody = pasted("never-started", "abc#def").unwrap_err();
        assert_eq!(nobody.message, "No sign-in is waiting for a code.");
        assert_eq!(view("never-started"), None);
        assert_eq!(cancel("never-started"), json!({ "cancelled": false }));
    }

    #[test]
    fn an_address_from_another_machine_s_browser_ends_the_sign_in_that_waits_here() {
        use crate::accounts::oauth::browser::Flow as Waiting;
        use crate::accounts::oauth::{Options, Port};
        for is_whole in [true, false] {
            let waiting = Waiting::start(Port::Free, "/back", "Somebody").unwrap();
            let url = waiting
                .url("https://sign.example/in", "c", "", &[])
                .unwrap();
            let (back, state) = (waiting.redirect.clone(), waiting.state.clone());
            let name = format!("pasted-{is_whole}");
            let (id, _) = open(&name, Running::Ours(Arc::default()));
            shown(&name, id, &url, None);
            let wait = std::thread::spawn(move || {
                let options = Options::default();
                waiting.wait(&options, &|| false, |back| Ok(back.code.clone()))
            });
            let given = if is_whole {
                format!("{back}?state={state}&code=c-1")
            } else {
                "c-1".to_owned()
            };
            assert_eq!(pasted(&name, &given).unwrap(), json!({ "sent": true }));
            assert_eq!(wait.join().unwrap().unwrap(), "c-1");
        }
    }
}
