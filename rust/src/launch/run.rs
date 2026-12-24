//! Running claude (claude.js `runClaude`): the child inherits the terminal,
//! the parent waits and passes the exit code through, and the session is
//! recorded for the router and the console for as long as it runs. A person's
//! terminal session runs under the bar instead ([`host_seed`], the host), with
//! everything the plain launch gives the child.
//!
//! The parent ignores SIGINT and SIGTERM while the child runs: the terminal
//! delivers those to the whole foreground process group, so claude handles
//! them itself. `forward_signals` is for a parent that signals cdeck alone,
//! such as an editor stopping the process it started: the signal is passed to
//! claude instead of ignored, or claude would outlive the session it belonged to.
//! Recording the session never delays the child and never fails a launch.

#[cfg(unix)]
use std::os::unix::process::ExitStatusExt as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::model::cli::{self, CliError, exit};
use crate::model::paths::Home;
use crate::model::router_state::hostname;
use crate::model::sessions::{SessionRecord, start_token};

use crate::harness::seat::{self, Hands, Seat, Taken};
use crate::launch::envs::{Vars, env_of};
use crate::launch::relay::{self, Wanted};

const INSTALL_HINT: &str = "Install Claude Code first:\n  curl -fsSL https://claude.ai/install.sh | bash\n  or: npm install -g @anthropic-ai/claude-code\nIf it is installed somewhere unusual, set CDECK_CLAUDE_BIN=/path/to/claude.";

/// What the session list will show for this run.
#[derive(Debug, Clone)]
pub struct SessionSeed {
    pub profile: String,
    pub account: Option<String>,
    pub account_key: Option<String>,
    pub config_dir: String,
    pub cwd: String,
    pub routed: bool,
}

#[derive(Default)]
pub struct RunOptions {
    pub session: Option<SessionSeed>,
    pub forward_signals: bool,
    /// Stand between claude and the editor, to move the session at a turn boundary.
    pub relay: Option<Wanted>,
    /// The launch is a person's session, never an editor's wrapper: claude may
    /// run under the bar (see [`host_seed`]).
    pub host: bool,
}

/// A random version 4 UUID, as the session id.
fn session_id() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        bytes.copy_from_slice(&now.to_le_bytes());
    }
    if let Some(b) = bytes.get_mut(6) {
        *b = (*b & 0x0f) | 0x40;
    }
    if let Some(b) = bytes.get_mut(8) {
        *b = (*b & 0x3f) | 0x80;
    }
    let hex = crate::model::paths::hex(&bytes);
    let part = |from: usize, to: usize| hex.get(from..to).unwrap_or_default().to_owned();
    format!(
        "{}-{}-{}-{}-{}",
        part(0, 8),
        part(8, 12),
        part(12, 16),
        part(16, 20),
        part(20, 32)
    )
}

/// Record the running child; `None` when it could not be (a session that cannot
/// be recorded still runs, it just does not show up in the list).
fn track(home: &Home, seed: &SessionSeed, pid: u32) -> Option<String> {
    let record = SessionRecord {
        id: session_id(),
        host: hostname(),
        started_at_ms: crate::model::time::now_ms().unsigned_abs(),
        profile: seed.profile.clone(),
        account: seed.account.clone(),
        account_key: seed.account_key.clone(),
        config_dir: seed.config_dir.clone(),
        cwd: seed.cwd.clone(),
        routed: seed.routed,
        pid,
        start_token: start_token(pid),
    };
    match record.write(home) {
        Ok(()) => Some(record.id),
        Err(error) => {
            tracing::warn!(%error, "session not recorded");
            None
        }
    }
}

#[cfg(unix)]
#[path = "signals_unix.rs"]
mod signals;
#[cfg(not(unix))]
#[path = "signals_other.rs"]
mod signals;
use signals::SignalGuard;

/// An exit status as a shell reports it: the code, or 128 plus the signal.
#[must_use]
pub fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    let signal = status.signal().map(|s| 128 + s);
    #[cfg(not(unix))]
    let signal = None;
    status.code().or(signal).unwrap_or(1)
}

fn spawn(bin: &Path, args: &[String], env: &Vars, relayed: bool) -> Result<Child, CliError> {
    let mut command = Command::new(bin);
    command.args(args).env_clear().envs(env);
    if relayed {
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
    }
    command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            CliError::new(
                exit::NO_CLAUDE,
                format!(
                    "claude disappeared from {} before it could start.",
                    bin.display()
                ),
            )
            .with_hint(INSTALL_HINT)
        } else {
            CliError::new(exit::NO_CLAUDE, format!("Could not start claude: {error}"))
        }
    })
}

/// Run claude with inherited stdio and return its exit code. `on_spawn` is
/// called once it is running, for a caller that must know whether a failure
/// came before claude started or after.
pub fn run_claude(
    home: &Home,
    bin: &Path,
    args: &[String],
    env: &Vars,
    options: RunOptions,
    on_spawn: impl FnOnce(),
) -> Result<i32, CliError> {
    tracing::info!(bin = %bin.display(), ?args, "spawning claude");
    let relayed = options.relay.is_some();
    let exited = Arc::new(AtomicBool::new(false));
    let guard = SignalGuard::new(options.forward_signals, &exited);
    let mut on_spawn = Some(on_spawn);
    let hosted = host_seed(&options, env, crate::host::terminals());
    let mut seat = options
        .session
        .as_ref()
        .filter(|_| relayed || hosted.is_some())
        .and_then(|session| seat_for(home, env, &session.profile));
    let (at_deck, with) = seated(seat.as_ref(), args, env);
    if let Some(seed) = hosted
        && let Some(session) = options.session.clone()
    {
        tracing::info!(profile = %seed.profile, "claude under the bar");
        let spawned = Arc::new(AtomicBool::new(false));
        let started = Arc::clone(&spawned);
        let mut taken = None;
        let ran = run_hosted(home, &session, bin, &at_deck, &with, |pid, typist| {
            started.store(true, Ordering::Relaxed);
            guard.spawned(pid);
            taken = seat.take().and_then(|seat| take(seat, Arc::new(typist)));
            if let Some(on_spawn) = on_spawn.take() {
                on_spawn();
            }
        });
        if let Some(taken) = taken {
            taken.leave();
        }
        match ran {
            Ok(code) => return Ok(code),
            Err(error) if spawned.load(Ordering::Relaxed) => return Err(error),
            Err(error) => {
                tracing::warn!(%error, "the bar could not start; claude runs on the terminal as it is");
                cli::warn(&format!(
                    "cdeck: {}. Claude Code starts without the bar.",
                    error.message
                ));
            }
        }
    }
    let mut child = if relayed {
        spawn(bin, &at_deck, &with, true)?
    } else {
        spawn(bin, args, env, false)?
    };
    guard.spawned(child.id());
    if let Some(on_spawn) = on_spawn.take() {
        on_spawn();
    }
    let taken = options.relay.and_then(|wanted| {
        let hands = relay::start(&mut child, wanted, &exited);
        take(seat?, hands)
    });
    let tracked = options
        .session
        .as_ref()
        .and_then(|seed| track(home, seed, child.id()));
    let status = child.wait();
    exited.store(true, Ordering::Relaxed);
    drop(guard);
    if let Some(taken) = taken {
        taken.leave();
    }
    if let Some(id) = tracked {
        let _ = SessionRecord::forget(home, &id);
    }
    let code = status.map(exit_code).map_err(|error| {
        CliError::new(
            exit::NO_CLAUDE,
            format!("Could not wait for claude: {error}"),
        )
    })?;
    tracing::info!(code, "claude exited");
    Ok(code)
}

/// A place at the deck for this session. Without one it runs as it always did.
fn seat_for(home: &Home, env: &Vars, profile: &str) -> Option<Seat> {
    std::env::current_exe()
        .and_then(|program| Seat::new(home, &env_of(env), &program, profile))
        .inspect_err(|error| tracing::warn!(%error, "this session is not on the deck"))
        .ok()
}

fn take(seat: Seat, hands: Arc<dyn Hands>) -> Option<Taken> {
    seat.take(hands)
        .inspect_err(|error| tracing::warn!(%error, "this session is not on the deck"))
        .ok()
}

/// The arguments and the environment with what the seat needs.
fn seated(seat: Option<&Seat>, args: &[String], env: &Vars) -> (Vec<String>, Vars) {
    let mut env = env.clone();
    env.extend(seat.map(Seat::var));
    let ahead = seat.map(Seat::args).into_iter().flatten();
    (ahead.chain(args.iter().cloned()).collect(), env)
}

/// The seed for a launch under the bar: none unless the launch is a person's
/// session (`host`), `CDECK_NO_BAR` is not set, there is a terminal on both
/// ends, and the session's account is known (the bar never guesses one).
fn host_seed(options: &RunOptions, env: &Vars, terminals: bool) -> Option<crate::host::Seed> {
    if !crate::host::wanted(options.host, env_of(env).flag("CDECK_NO_BAR"), terminals) {
        return None;
    }
    options.session.as_ref().map(|session| crate::host::Seed {
        profile: session.profile.clone(),
        routed: session.routed,
    })
}

/// Claude under the bar (the host): started by the host in a pseudo-terminal with
/// the same environment plus `CDECK_HOST=1`, recorded for as long as it runs,
/// its exit code passed through. The signal handling is the plain launch's:
/// handlers before the spawn, SIGINT and SIGTERM left to claude.
fn run_hosted(
    home: &Home,
    session: &SessionSeed,
    bin: &Path,
    args: &[String],
    env: &Vars,
    mut on_spawn: impl FnMut(u32, crate::host::session::Typist),
) -> Result<i32, CliError> {
    let mut child_env = env.clone();
    child_env.insert("CDECK_HOST".to_owned(), "1".to_owned());
    let command: Vec<String> = std::iter::once(bin.to_string_lossy().into_owned())
        .chain(args.iter().cloned())
        .collect();
    let recorded = Arc::new(std::sync::Mutex::new(None));
    let into = Arc::clone(&recorded);
    let (home, session) = (home.clone(), session.clone());
    let kept = home.clone();
    let code = crate::host::session::run(
        crate::host::session::Launch {
            command: &command,
            env: &child_env,
            seed: crate::host::Seed {
                profile: session.profile.clone(),
                routed: session.routed,
            },
            home: home.clone(),
            input: seat::input,
        },
        |pid, typist| {
            *into
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = track(&home, &session, pid);
            on_spawn(pid, typist);
        },
    )
    .map_err(|error| CliError::internal(format!("the bar could not start: {error:#}")))?;
    if let Some(id) = recorded
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        let _ = SessionRecord::forget(&kept, &id);
    }
    Ok(code)
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use crate::model::sessions::read_sessions;

    use super::*;

    fn script(dir: &Path, body: &str) -> std::path::PathBuf {
        let path = dir.join("claude");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn seed(routed: bool) -> SessionSeed {
        SessionSeed {
            profile: "work".into(),
            account: Some("me@x".into()),
            account_key: Some("a/o".into()),
            config_dir: "/c".into(),
            cwd: "/w".into(),
            routed,
        }
    }

    #[test]
    fn the_childs_exit_code_passes_through_and_its_session_is_recorded_while_it_runs() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("home"));
        let marker = dir.path().join("seen");
        let bin = script(
            dir.path(),
            &format!(
                "ls '{}' > '{}'; exit 7",
                home.sessions().display(),
                marker.display()
            ),
        );
        let code = run_claude(
            &home,
            &bin,
            &[],
            &Vars::new(),
            RunOptions {
                session: Some(seed(true)),
                ..RunOptions::default()
            },
            || {},
        )
        .unwrap();
        assert_eq!(code, 7);
        assert!(
            read_sessions(&home).is_empty(),
            "the record goes with the child"
        );
        // The record is written after the spawn; the child may have listed the directory first, so
        // assert on the record's contents through a second, slower child.
        let slow = script(
            dir.path(),
            &format!(
                "sleep 0.4; cp '{}'/*.json '{}'",
                home.sessions().display(),
                dir.path().join("copy.json").display()
            ),
        );
        run_claude(
            &home,
            &slow,
            &[],
            &Vars::new(),
            RunOptions {
                session: Some(seed(true)),
                ..RunOptions::default()
            },
            || {},
        )
        .unwrap();
        let copy = std::fs::read_to_string(dir.path().join("copy.json")).unwrap();
        let value: serde_json::Value = serde_json::from_str(&copy).unwrap();
        assert_eq!(
            value.get("profile").and_then(serde_json::Value::as_str),
            Some("work")
        );
        assert_eq!(value.get("routed"), Some(&serde_json::Value::Bool(true)));
        assert!(value.get("startToken").is_some());
    }

    #[test]
    fn a_child_killed_by_a_signal_reports_128_plus_it_and_the_environment_is_exactly_the_given_one()
    {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("home"));
        let bin = script(dir.path(), "kill -TERM $$");
        assert_eq!(
            run_claude(&home, &bin, &[], &Vars::new(), RunOptions::default(), || {}).unwrap(),
            143
        );
        let out = dir.path().join("env.txt");
        let bin = script(
            dir.path(),
            &format!("echo \"$ONLY|$HOME|$*\" > '{}'", out.display()),
        );
        let env: Vars = [("ONLY".to_owned(), "yes".to_owned())]
            .into_iter()
            .collect();
        run_claude(
            &home,
            &bin,
            &["a b".to_owned(), "--c".to_owned()],
            &env,
            RunOptions::default(),
            || {},
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(out).unwrap().trim(), "yes||a b --c");
    }

    #[test]
    fn handlers_set_before_the_spawn_leave_the_child_its_own_signals() {
        // cdeck's handlers are in place before claude starts; exec resets handlers, so
        // claude still dies of an interrupt it does not catch (130), in either mode.
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("home"));
        let bin = script(dir.path(), "kill -INT $$; sleep 1; exit 0");
        for forward_signals in [false, true] {
            let options = RunOptions {
                forward_signals,
                ..RunOptions::default()
            };
            assert_eq!(
                run_claude(&home, &bin, &[], &Vars::new(), options, || {}).unwrap(),
                130,
                "forward_signals: {forward_signals}"
            );
        }
    }

    #[test]
    fn a_missing_binary_is_the_no_claude_error_and_on_spawn_does_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let mut spawned = false;
        let error = run_claude(
            &home,
            &dir.path().join("gone"),
            &[],
            &Vars::new(),
            RunOptions::default(),
            || spawned = true,
        )
        .unwrap_err();
        assert_eq!(error.code, exit::NO_CLAUDE);
        assert!(error.hint.is_some());
        assert!(!spawned);
    }

    fn options(host: bool, session: Option<SessionSeed>) -> RunOptions {
        RunOptions {
            session,
            host,
            ..RunOptions::default()
        }
    }

    #[test]
    fn the_bar_runs_for_a_terminal_session_that_may_have_it_and_knows_its_account() {
        let handed = crate::host::Seed {
            profile: "work".into(),
            routed: true,
        };
        assert_eq!(
            host_seed(&options(true, Some(seed(true))), &Vars::new(), true),
            Some(handed.clone()),
            "the profile and the routing the session started with are handed to the bar"
        );
        assert_eq!(
            host_seed(&options(false, Some(seed(true))), &Vars::new(), true),
            None,
            "an editor's wrapper never runs under the bar"
        );
        assert_eq!(
            host_seed(&options(true, Some(seed(true))), &Vars::new(), false),
            None,
            "no terminal on both ends: the plain launch"
        );
        assert_eq!(
            host_seed(&options(true, None), &Vars::new(), true),
            None,
            "no account known (claude as the environment has it): the bar would guess"
        );
        for opted_out in ["1", "true", "yes", " on "] {
            let env: Vars = [("CDECK_NO_BAR".to_owned(), opted_out.to_owned())]
                .into_iter()
                .collect();
            assert_eq!(
                host_seed(&options(true, Some(seed(true))), &env, true),
                None,
                "CDECK_NO_BAR={opted_out:?}"
            );
        }
    }

    #[test]
    fn without_a_terminal_claude_runs_on_the_terminal_as_before_even_when_the_launch_allows_the_bar()
     {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("home"));
        let bin = script(dir.path(), "exit 7");
        let code = run_claude(
            &home,
            &bin,
            &[],
            &Vars::new(),
            options(true, Some(seed(false))),
            || {},
        )
        .unwrap();
        assert_eq!(code, 7, "a test has no terminal: the plain path, untouched");
    }

    #[test]
    fn session_ids_are_version_4_uuids() {
        let id = session_id();
        assert_eq!(id.len(), 36);
        assert_eq!(id.chars().nth(14), Some('4'));
        assert_ne!(id, session_id());
    }
}
