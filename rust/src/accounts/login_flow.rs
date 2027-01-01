//! The sign-ins that run in the daemon, as every client sees them: the address to open, the code to
//! type there, what the person pasted where the browser could not reach this machine, and what came
//! of it. Every change of state is announced on `api/events`, so a page follows it.
//!
//! One flow per name; starting another replaces it. A flow is never kept past the daemon.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::accounts::clock::Now;
use crate::accounts::oauth::issuer::bring;
use crate::model::api::{ApiError, announce};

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
    /// What came of it.
    result: Option<Value>,
}

struct Flow {
    id: u64,
    view: View,
    /// Set when the sign-in is to end.
    stop: Arc<AtomicBool>,
}

impl Flow {
    /// Hand it what the person pasted; `None` when it takes nothing.
    fn hand(&self, code: &str) -> Option<std::io::Result<()>> {
        Some(bring(self.view.url.as_ref()?, code))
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

/// The fleet's sign-in to Google.
pub const GOOGLE: &str = "fleet:google";

/// The kind of news that a sign-in of `name` is, and whose.
fn of_whom(name: &str) -> (&'static str, &str) {
    match name.strip_prefix(SERVER) {
        _ if name == GOOGLE => ("fleet", name),
        Some(server) => ("mcp", server),
        None => ("profiles", name),
    }
}

fn changed(name: &str, state: &str) {
    let (kind, name) = of_whom(name);
    announce(json!({ "kind": kind, "name": name, "login": state }));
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

/// A sign-in of `name` begins, in place of any before it, and ends when `stop` says so. Answers its
/// id and when it began.
pub(crate) fn open(name: &str, stop: Arc<AtomicBool>) -> (u64, i64) {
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
    with_flows(|flows| flows.insert(name.to_owned(), Flow { id, view, stop }));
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

/// A sign-in that ended without a login: why, and that nothing was changed.
pub(crate) fn ended(why: &str) -> Value {
    json!({ "ok": false, "why": why, "fix": "Start the sign-in again." })
}

/// `{step: "code", code}`: what the person pasted: the code of the browser's page, or the address
/// that the browser ended on, where it could not reach this machine.
pub fn paste(name: &str, code: &str) -> Result<Value, ApiError> {
    let code = code.trim();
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
        flow.stop.store(true, Ordering::Relaxed);
        changed(name, "cancelled");
    }
    json!({ "cancelled": had })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_refused_when_it_is_empty_or_not_one_line_or_no_sign_in_waits_for_it() {
        let empty = paste("never-started", "  ").unwrap_err();
        assert_eq!(empty.message, "Paste the code the browser showed.");
        let two_lines = paste("never-started", "abc\ndef").unwrap_err();
        assert_eq!(two_lines.message, "Paste the code the browser showed.");
        let nobody = paste("never-started", "abc#def").unwrap_err();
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
            let (id, _) = open(&name, Arc::default());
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
            assert_eq!(paste(&name, &given).unwrap(), json!({ "sent": true }));
            assert_eq!(wait.join().unwrap().unwrap(), "c-1");
        }
    }
}
