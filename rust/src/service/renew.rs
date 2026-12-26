//! Keeping each profile's login alive (Node's renew/job.js).
//!
//! A profile not launched for a while goes stale twice over: its access token
//! lasts hours, and the refresh token behind it carries an expiry about a month
//! out. A run refreshes the first before it lapses, which also keeps the
//! lineage moving. It runs unattended, so it is timid:
//!
//! - it refreshes only what is about to expire; a profile in use is refreshed
//!   by Claude Code itself;
//! - it works one profile at a time, under the machine-wide credentials lock;
//! - a dead lineage is set aside until a new sign-in, and the run goes on: it says
//!   nothing about the others, which would lapse waiting for the next run;
//! - it never mints a token for a login something else holds (lineage.rs);
//! - a Keychain that will not answer stops the run, not a retry loop.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use crate::model::cli::{self, CliError, Outcome, Parsed};
use crate::model::env::Env;
use crate::model::lock::{Lock, Policy};
use crate::model::paths::Home;
use serde_json::{Value, json};

use crate::harness::processes::system_ps;
use crate::model::renew_state::{RenewState, fingerprint};
use crate::model::time::{iso_ms, now_js};
use crate::service::defs::RENEW_INTERVAL_MS;
use crate::service::keychain::SystemKeychain;
use crate::service::lineage::{Machine, Refreshed, TOKEN_URL};

/// Refresh anything expiring inside this window; leave the rest alone.
pub const HORIZON_MS: f64 = 2.0 * 60.0 * 60.0 * 1000.0;
/// How often the daemon looks whether a run is due. By the clock on the wall, so that a machine
/// that slept through a run has it within this time of waking.
const LOOK: Duration = Duration::from_mins(5);

/// What one profile's turn came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Fresh {
        expires_in_ms: f64,
    },
    Renewed {
        rotated: bool,
        written: Vec<String>,
    },
    NoLogin,
    /// A session or the default login holds the lineage: left alone.
    InUse(String),
    /// Another profile on the same account was just renewed and the fan-out wrote this one too.
    Shared,
    Quarantined,
    Dead(Option<String>),
    Unreachable(Option<String>),
    KeychainUnreadable(String),
    NotStored(String),
}

impl Step {
    /// Node's `state_` word, which `renew.json` and `--json` carry.
    #[must_use]
    pub const fn state(&self) -> &'static str {
        match self {
            Self::Fresh { .. } => "fresh",
            Self::Renewed { .. } => "renewed",
            Self::NoLogin => "no-login",
            Self::InUse(_) => "in-use",
            Self::Shared => "in-step",
            Self::Quarantined => "quarantined",
            Self::Dead(_) => "dead",
            Self::Unreachable(_) => "unreachable",
            Self::KeychainUnreadable(_) => "keychain-unreadable",
            Self::NotStored(_) => "not-stored",
        }
    }

    /// One line per profile, for `cdeck setup` and the run's own output.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Fresh { expires_in_ms } => {
                format!("still fresh for {:.1}h", expires_in_ms / 3_600_000.0)
            }
            Self::Renewed { rotated: true, .. } => "renewed (the refresh token rotated)".into(),
            Self::Renewed { .. } => "renewed".into(),
            Self::NoLogin => "no login stored".into(),
            Self::InUse(why) => format!("left alone ({why})"),
            Self::Shared => "already renewed, with another profile on the same account".into(),
            Self::Quarantined => "needs signing in again; not retried".into(),
            Self::Dead(detail) => format!(
                "needs signing in again: the refresh token was rejected ({})",
                detail.as_deref().unwrap_or("invalid_grant")
            ),
            Self::Unreachable(detail) => format!(
                "could not be reached ({})",
                detail.as_deref().unwrap_or("network")
            ),
            Self::KeychainUnreadable(why) => format!("the Keychain would not answer ({why})"),
            Self::NotStored(why) => format!("the new token could not be stored ({why})"),
        }
    }
}

/// One profile's line of a run.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub profile: String,
    pub step: Step,
}

/// A whole run.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub entries: Vec<Entry>,
    /// Why the run ended early.
    pub stopped: Option<String>,
    pub rotates: Option<bool>,
}

impl Step {
    /// The fields beyond the state that a `--json` row carries.
    fn detail_fields(&self) -> Vec<(String, Value)> {
        let field = |name: &str, value: Value| (name.to_owned(), value);
        match self {
            Self::Fresh { expires_in_ms } => vec![field("expiresInMs", (*expires_in_ms).into())],
            Self::Renewed { rotated, written } => {
                vec![
                    field("rotated", (*rotated).into()),
                    field("written", json!(written)),
                ]
            }
            Self::InUse(d) | Self::KeychainUnreadable(d) | Self::NotStored(d) => {
                vec![field("detail", d.clone().into())]
            }
            Self::Dead(d) | Self::Unreachable(d) => vec![field("detail", json!(d))],
            Self::NoLogin | Self::Shared | Self::Quarantined => Vec::new(),
        }
    }
}

impl Report {
    #[must_use]
    pub fn to_value(&self) -> Value {
        let results: Vec<Value> = self
            .entries
            .iter()
            .map(|e| {
                let mut row = serde_json::Map::new();
                row.insert("profile".into(), e.profile.clone().into());
                row.insert("state".into(), e.step.state().into());
                row.extend(e.step.detail_fields());
                Value::Object(row)
            })
            .collect();
        json!({ "results": results, "stopped": self.stopped, "rotates": self.rotates })
    }
}

/// How a run is asked.
pub struct Options {
    /// Refresh whatever its expiry (and past a quarantine).
    pub force: bool,
    pub horizon_ms: f64,
    pub now_ms: f64,
}

/// The refresh-and-quarantine decision for one profile, inside the credentials lock.
fn renew_one(
    machine: &Machine<'_>,
    profile: &(String, String),
    options: &Options,
    state: &RenewState,
    done: &BTreeSet<String>,
) -> (Step, Option<RenewState>, Option<String>) {
    let (name, dir) = profile;
    if done.contains(name) {
        return (Step::Shared, None, None);
    }
    let store = machine.profile_store(name, dir);
    if let Some(why) = &store.unreadable {
        // Nothing else in this run will fare better: stop and say so once.
        return (
            Step::KeychainUnreadable(why.clone()),
            None,
            Some(why.clone()),
        );
    }
    let Some(login) = &store.login else {
        return (Step::NoLogin, None, None);
    };
    let print = login.refresh_token.as_deref().and_then(fingerprint);
    if !options.force && state.is_quarantined(name, print.as_deref()) {
        return (Step::Quarantined, None, None);
    }
    if !options.force
        && let Some(at) = login.expires_at_ms
        && at - options.now_ms > options.horizon_ms
    {
        return (
            Step::Fresh {
                expires_in_ms: at - options.now_ms,
            },
            None,
            None,
        );
    }
    let refreshed = machine.refresh_lineage(print.as_deref(), &store, options.now_ms);
    finish(name, refreshed, print.as_deref(), options, state)
}

fn finish(
    name: &str,
    refreshed: Refreshed,
    print: Option<&str>,
    options: &Options,
    state: &RenewState,
) -> (Step, Option<RenewState>, Option<String>) {
    match refreshed {
        Refreshed::NotOurs(why) => (Step::InUse(why), None, None),
        Refreshed::Dead(detail) => {
            let mut next = state.clone();
            next.quarantined.insert(
                name.to_owned(),
                json!({ "fingerprint": print, "at": crate::model::time::iso_js(options.now_ms), "detail": detail }),
            );
            tracing::warn!(profile = name, %detail, "refresh lineage is dead");
            (Step::Dead(Some(detail)), Some(next), None)
        }
        Refreshed::Transient(detail) => (Step::Unreachable(Some(detail)), None, None),
        Refreshed::Ok { failed, .. } if !failed.is_empty() => {
            // The new token exists on the server but not everywhere the old one lived. Say it
            // loudly and stop: those stores hold a token the server has retired.
            let where_ = failed
                .iter()
                .map(|(s, _)| s.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            tracing::error!(profile = name, %where_, "refreshed token could not be stored");
            let detail = format!("the new token could not be stored for {where_}");
            (Step::NotStored(detail.clone()), None, Some(detail))
        }
        Refreshed::Ok {
            rotated, written, ..
        } => {
            tracing::info!(profile = name, rotated, ?written, "profile renewed");
            (
                Step::Renewed { rotated, written },
                Some(state.clone().without_profile(name)),
                None,
            )
        }
    }
}

/// One pass over every Anthropic profile.
pub fn run(machine: &Machine<'_>, options: &Options) -> Result<Report, String> {
    let profiles = machine.anthropic_profiles();
    let mut state = RenewState::read(machine.home);
    let mut entries = Vec::new();
    let mut stopped = None;
    let mut done = BTreeSet::new();
    for profile in &profiles {
        // Held across the read, the refresh and the write-back of this one profile, so a usage
        // lookup or the daemon cannot refresh the same login in between.
        let lock = Lock::acquire(&machine.home.credentials_lock(), Policy::CREDENTIALS)
            .map_err(|e| e.to_string())?;
        let (step, updated, halt) = renew_one(machine, profile, options, &state, &done);
        drop(lock);
        if let Step::Renewed { written, .. } = &step {
            done.extend(written.iter().cloned());
        }
        entries.push(Entry {
            profile: profile.0.clone(),
            step,
        });
        state = updated.unwrap_or(state);
        if halt.is_some() {
            stopped = halt;
            break;
        }
    }
    let at = crate::model::time::iso_js(options.now_ms);
    state.last_run = Some(at.clone());
    state.results = entries
        .iter()
        .map(|e| {
            (
                e.profile.clone(),
                json!({ "state": e.step.state(), "at": at }),
            )
        })
        .collect();
    if entries
        .iter()
        .any(|e| matches!(e.step, Step::Renewed { rotated: true, .. }))
    {
        state.rotates = Some(true);
    } else if entries
        .iter()
        .any(|e| matches!(e.step, Step::Renewed { .. }))
    {
        state.rotates = state.rotates.or(Some(false));
    }
    state.write(machine.home).map_err(|e| e.to_string())?;
    tracing::info!(checked = entries.len(), ?stopped, "run finished");
    Ok(Report {
        entries,
        stopped,
        rotates: state.rotates,
    })
}

/// A run against the real machine: the Keychain, `ps`, Anthropic's token endpoint.
pub fn run_now(home: &Home, env: &Env, force: bool) -> Result<Report, String> {
    let keychain = SystemKeychain::new(env);
    let machine = Machine {
        home,
        env,
        keychain: &keychain,
        ps: &system_ps,
        token_url: TOKEN_URL,
        cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")),
    };
    run(
        &machine,
        &Options {
            force,
            horizon_ms: HORIZON_MS,
            now_ms: now_js(),
        },
    )
}

/// Whether a run is due: none in the last hour, or the last one could not reach the server. A
/// time to come is a clock that was set back, and says nothing.
#[must_use]
pub fn is_due(state: &RenewState, now_ms: f64) -> bool {
    let last = state.last_run.as_deref().and_then(iso_ms);
    let unreached = Step::Unreachable(None).state();
    let is_unreached = |result: &Value| result["state"] == unreached;
    last.is_none_or(|at| !(0.0..RENEW_INTERVAL_MS).contains(&(now_ms - at)))
        || state.results.values().any(is_unreached)
}

/// The daemon's own renewal, for as long as it runs. A schedule of the system's that ran in the
/// meantime counts, so the two never do the work twice.
pub fn keep(home: &Home, env: &Env) {
    loop {
        if is_due(&RenewState::read(home), now_js()) {
            match run_now(home, env, false) {
                Ok(_) => crate::model::api::announce(json!({ "kind": "renewal" })),
                Err(error) => tracing::warn!(%error, "the logins could not be renewed"),
            }
        }
        std::thread::sleep(LOOK);
    }
}

/// `cdeck self renew [--force] [--json]`: what the renewal schedule runs. It
/// runs in this process, not through the daemon: the schedule must keep logins
/// alive while the daemon is down, and the credentials lock is what keeps it
/// the only refresher.
pub fn renew_now(parsed: &Parsed, env: &Env) -> Outcome {
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    let report = run_now(&home, env, parsed.flag("force")).map_err(CliError::internal)?;
    if parsed.flag("json") {
        cli::print_json(&report.to_value());
        return Ok(cli::exit::OK);
    }
    if report.entries.is_empty() {
        cli::info("No Anthropic profiles to keep alive.");
        return Ok(cli::exit::OK);
    }
    let width = report
        .entries
        .iter()
        .map(|e| e.profile.len())
        .max()
        .unwrap_or(0);
    for entry in &report.entries {
        cli::out(&format!(
            "{:<width$}  {}",
            entry.profile,
            entry.step.describe()
        ));
    }
    if let Some(why) = &report.stopped {
        cli::warn(&format!("Stopped early: {why}"));
    }
    Ok(cli::exit::OK)
}
