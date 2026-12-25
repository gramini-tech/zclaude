//! `cdeck exec [--wrapper] -- <claude args>`: what the shims run (cli.js
//! `cmdExec`). Not for people; `cdeck <profile>` is.
//!
//! The account comes from [`resolve_account`]: a config directory the
//! environment already names (a pinned shell, or a claude started by another
//! claude) is left exactly as it is; otherwise a folder pin, then the active
//! account. Nothing reaches stdout but claude's own output, because an editor
//! speaks to claude over it, and nothing prompts. Every editor session and
//! every plain `claude` starts here, so a cdeck defect must never be the
//! reason claude does not start: before claude is running, an error is said
//! and claude starts as the environment has it; after, it is claude's own.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use crate::accounts::settings_sync::without_injected_settings;
use crate::model::active::{Accounts, DEFAULT_ACCOUNT};
use crate::model::cli::{self, CliError, Outcome, Parsed};
use crate::model::env::Env;
use crate::model::kill_switch::is_off;
use crate::model::paths::Home;
use crate::model::router_state::RouterState;
use crate::model::settings::permission_mode;

use crate::launch::claude_bin::{is_executable_file, is_shim, require_claude};
use crate::launch::envs::{Vars, process_vars};
use crate::launch::layered::{self, ModelFlags};
use crate::launch::profiles::{Choice, ChoiceKind, find_profile, list_profiles};
use crate::launch::relay::Wanted;
use crate::launch::route::{maybe_route, routing_on};
use crate::launch::run::{RunOptions, run_claude};
use crate::launch::start::{Ctx, Request, RoutingPlan, launch_profile, resolve_auto};
use crate::launch::table_build::refresh_launch_table;

/// Where the account a claude gets came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    /// A config directory already in the environment: a pinned shell, or a claude started by a claude.
    Inherited,
    Pin,
    Active,
}

/// The account a claude starting in `cwd` gets, and why. A config directory
/// already in the environment wins over both choices: a session tree stays on
/// the account its root was started on.
fn resolve_account(vars: &Vars, home: &Home, cwd: &Path) -> (Source, Option<String>) {
    if vars
        .get("CLAUDE_CONFIG_DIR")
        .is_some_and(|v| !v.trim().is_empty())
    {
        return (Source::Inherited, None);
    }
    let accounts = Accounts::read(home, cwd);
    match accounts.pin_for(cwd) {
        Some((_, account)) => (Source::Pin, Some(account.to_owned())),
        None => (Source::Active, Some(accounts.active)),
    }
}

/// How many times `exec` may call itself before it is a loop (a shim set as `CDECK_CLAUDE_BIN`).
const MAX_DEPTH: u32 = 8;

/// The launch table's refresh, started once claude is running so it never
/// delays that launch; the next plain `claude` then starts without cdeck.
#[derive(Clone, Default)]
struct Refresh(Arc<Mutex<Option<JoinHandle<()>>>>);

impl Refresh {
    fn start(&self, home: Home, vars: Vars, cwd: PathBuf) {
        let job = std::thread::spawn(move || {
            let now = crate::model::time::now_ms().unsigned_abs();
            if let Err(error) = refresh_launch_table(&home, &vars, &cwd, now) {
                tracing::warn!(%error, "launch table not written");
            }
        });
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(job);
    }

    fn finish(&self) {
        if let Some(job) = self.0.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ = job.join();
        }
    }
}

pub fn cmd_exec(parsed: &Parsed, env: &Env) -> Outcome {
    cli::set_levels(true, false);
    let vars = process_vars();
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    let cwd = std::env::current_dir()?;
    let mut args = parsed.passthrough.clone();
    // The editor passes its bundled claude first. Taken only when it is an
    // executable that is not one of the shims, or a loop would follow.
    let editor_bin = args.first().map(PathBuf::from).filter(|first| {
        parsed.flag("wrapper") && is_executable_file(first) && !is_shim(first, &home)
    });
    let bin = match editor_bin {
        Some(bin) => {
            args.remove(0);
            bin
        }
        None => require_claude(&crate::launch::envs::env_of(&vars), &home)?,
    };
    let args = without_injected_settings(&args);
    let depth = vars
        .get("CDECK_EXEC_DEPTH")
        .and_then(|d| d.parse::<u32>().ok())
        .unwrap_or(0)
        + 1;
    if depth > MAX_DEPTH {
        return Err(CliError::usage(
            "cdeck exec is calling itself; is a shim set as CDECK_CLAUDE_BIN?",
        ));
    }
    let mut base = vars.clone();
    base.insert("CDECK_EXEC_DEPTH".to_owned(), depth.to_string());
    let forward_signals = !std::io::IsTerminal::is_terminal(&std::io::stdin());
    // The kill switch: claude as the environment has it, which is the default
    // login unless the shell chose otherwise itself.
    if is_off(&home) {
        tracing::info!("cdeck is off; claude started untouched");
        return untouched(&home, &bin, &args, &base, forward_signals);
    }
    let spawned = Arc::new(AtomicBool::new(false));
    let refresh = Refresh::default();
    let on_spawn = {
        let (spawned, refresh, home, vars, cwd) = (
            Arc::clone(&spawned),
            refresh.clone(),
            home.clone(),
            vars.clone(),
            cwd.clone(),
        );
        move || {
            spawned.store(true, Ordering::Relaxed);
            refresh.start(home, vars, cwd);
        }
    };
    let ran = exec_on_account(
        &Exec {
            home: &home,
            env,
            vars: &vars,
            base: &base,
            cwd: &cwd,
            bin: &bin,
            args: &args,
            forward_signals,
            wrapper: parsed.flag("wrapper"),
            host: !parsed.flag("wrapper"),
        },
        on_spawn,
    );
    refresh.finish();
    match ran {
        Err(error) if !spawned.load(Ordering::Relaxed) => {
            cli::warn(&format!(
                "cdeck: {}. Starting claude without cdeck's account choice.",
                error.message
            ));
            tracing::error!(%error, "account choice failed; claude started as the environment has it");
            untouched(&home, &bin, &args, &base, forward_signals)
        }
        other => other,
    }
}

fn untouched(
    home: &Home,
    bin: &Path,
    args: &[String],
    env: &Vars,
    forward_signals: bool,
) -> Outcome {
    run_claude(
        home,
        bin,
        args,
        env,
        RunOptions {
            forward_signals,
            ..RunOptions::default()
        },
        || {},
    )
}

struct Exec<'a> {
    home: &'a Home,
    env: &'a Env,
    vars: &'a Vars,
    /// The environment the child starts from: ours plus the depth counter.
    base: &'a Vars,
    cwd: &'a Path,
    bin: &'a Path,
    args: &'a [String],
    forward_signals: bool,
    wrapper: bool,
    /// A terminal session of a person's (not the editor's wrapper): claude may run under the bar.
    host: bool,
}

fn exec_on_account(exec: &Exec<'_>, on_spawn: impl FnOnce()) -> Outcome {
    let (source, resolved) = resolve_account(exec.vars, exec.home, exec.cwd);
    tracing::info!(?source, account = ?resolved, wrapper = exec.wrapper, "account resolved");
    if source == Source::Inherited {
        return run_claude(
            exec.home,
            exec.bin,
            exec.args,
            exec.base,
            RunOptions {
                forward_signals: exec.forward_signals,
                ..RunOptions::default()
            },
            on_spawn,
        );
    }
    let account = resolved.unwrap_or_else(|| DEFAULT_ACCOUNT.to_owned());
    let (choices, _) = list_profiles(exec.home, exec.vars);
    let profile = pick_account(exec, &choices, &account, source);
    let layered = layered::load(exec.cwd, exec.home);
    // An editor session speaks stream-json and can be moved to a new account at
    // a turn boundary (relay.rs); a terminal session belongs to its tty.
    let editor = exec.wrapper && exec.args.iter().any(|a| a == "stream-json");
    // What this session was started with: its account, whether routing was on,
    // and the permission mode. A change to any of them moves it at its next
    // turn boundary, and so does its router going away: a session pointed at a
    // router that is gone can only fail until it is restarted.
    let routed_at_start = routing_on(exec.home);
    let mode_at_start = permission_mode(exec.home);
    let routing = if profile.is_zai() {
        None
    } else {
        maybe_route(exec.home, exec.vars, exec.cwd, false, &profile.id)
    };
    let relay = editor.then(|| {
        wanted(
            exec,
            account,
            routing.is_some(),
            routed_at_start,
            mode_at_start,
        )
    });
    let ctx = Ctx {
        home: exec.home,
        vars: exec.base,
        env: exec.env,
        cwd: exec.cwd,
        interactive: false,
    };
    let request = Request {
        bin: exec.bin.to_owned(),
        profile: &profile,
        claude_input: exec.args.to_vec(),
        models: ModelFlags::default(),
        layered: &layered,
        lenient: true,
        forward_signals: exec.forward_signals,
        relay,
        host: exec.host,
    };
    launch_profile(&ctx, request, RoutingPlan::Given(routing), on_spawn)
}

/// The profile an account name stands for; one that is missing or holds no login falls back to the default login.
fn pick_account(exec: &Exec<'_>, choices: &[Choice], account: &str, source: Source) -> Choice {
    let found = find_profile(choices, account).filter(|c| c.has_login());
    let default_login = || {
        choices
            .iter()
            .find(|c| matches!(c.kind, ChoiceKind::DefaultLogin))
            .cloned()
            .unwrap_or(Choice {
                id: DEFAULT_ACCOUNT.to_owned(),
                description: String::new(),
                kind: ChoiceKind::DefaultLogin,
                harness: None,
            })
    };
    let Some(found) = found else {
        let which = if source == Source::Pin {
            "pin"
        } else {
            "active"
        };
        cli::warn(&format!(
            "cdeck: the {which} account \"{account}\" no longer exists; starting your default login."
        ));
        return default_login();
    };
    if matches!(found.kind, ChoiceKind::Auto) {
        return resolve_auto(exec.home, false, choices);
    }
    found.clone()
}

/// The relay's question: should this session now be on another account?
fn wanted(
    exec: &Exec<'_>,
    account: String,
    routed: bool,
    routed_at_start: bool,
    mode_at_start: &'static str,
) -> Wanted {
    let (home, vars, cwd) = (exec.home.clone(), exec.vars.clone(), exec.cwd.to_owned());
    Box::new(move || {
        let (source, now) = resolve_account(&vars, &home, &cwd);
        if source == Source::Inherited {
            return false;
        }
        if is_off(&home) {
            return true;
        }
        if routed && RouterState::read(&home).is_none() {
            tracing::warn!(
                "the router this session used is gone; moving it at the next turn boundary"
            );
            return true;
        }
        if permission_mode(&home) != mode_at_start {
            return true;
        }
        now.as_deref() != Some(account.as_str()) || routing_on(&home) != routed_at_start
    })
}

#[cfg(test)]
#[cfg(unix)]
#[path = "exec_tests.rs"]
mod exec_tests;
