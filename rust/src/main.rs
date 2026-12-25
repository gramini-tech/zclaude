//! cdeck in Rust: one binary for the daemon (`cdeck router serve`, which
//! routes and serves the console and the API) and the command line, whose
//! commands each belong to one area crate and reach the machine's state
//! through the daemon's API.

use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use cdeck::model::api::{Call, Client, Ctx, Reply, query_value};
use cdeck::model::cli::{self, CliError, Outcome, Parsed};
use cdeck::model::env::Env;
use cdeck::model::logger;
use serde_json::json;

/// This build's version, as the run log's header and `--version` print it.
const VERSION: &str = env!("CARGO_PKG_VERSION");
use cdeck::model::paths::Home;
use cdeck::model::route_table::RouteTable;
use cdeck::model::router_state::{self, RouterState};
use cdeck::router::machine::Machine;
use cdeck::router::server::{self, ANTHROPIC_BASE, Router};
use cdeck::router::sessions::{self, Sessions};

fn main() -> std::process::ExitCode {
    // On Windows a `claude.exe` or `claude-vscode-wrapper.exe` in the shim directory is this
    // binary under another name: it only forwards to the cdeck beside it.
    #[cfg(windows)]
    if let Some(shim) = cdeck::launch::started_as_shim() {
        return cdeck::launch::forward_as_shim(
            shim,
            &std::env::args_os().skip(1).collect::<Vec<_>>(),
        );
    }
    // A session's command calls a tool: nothing else is read first.
    if cdeck::native::z::is_meant(std::env::args_os().next().as_deref()) {
        return cdeck::native::z::main(&std::env::args_os().skip(1).collect::<Vec<_>>());
    }
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let daemon = matches!(argv.first().map(String::as_str), Some("router"))
        && matches!(argv.get(1).map(String::as_str), Some("serve" | "snapshot"));
    if argv.first().map(String::as_str) == Some("host") {
        return cdeck::host::main(argv.get(1..).unwrap_or_default());
    }
    // What Claude Code runs at each event of a session that is on the deck.
    if argv.first().map(String::as_str) == Some("hook") {
        return cdeck::harness::seat::hook();
    }
    if argv.first().map(String::as_str) == Some("keep") {
        return cdeck::native::keep::main(&std::env::args_os().skip(2).collect::<Vec<_>>());
    }
    #[cfg(unix)]
    if argv.first().map(String::as_str) == Some(cdeck::session::container::roots::VERB) {
        let rest: Vec<_> = std::env::args_os().skip(2).collect();
        return cdeck::session::container::roots::main(&rest);
    }
    if argv.first().map(String::as_str) == Some("fence") {
        return cdeck::native::fence::main(&std::env::args_os().skip(2).collect::<Vec<_>>());
    }
    let env = Env::process();
    if let Some(code) = process_of_ours(&argv, &env) {
        return code;
    }
    // The MCP server owns stdout for protocol: no banner, no run log on it.
    if argv.first().map(String::as_str) == Some("mcp") && argv.len() == 1 {
        return cdeck::mcp::serve_stdio(&env);
    }
    if daemon {
        // The daemon's run log, with its events also on stderr (launchd keeps that stream).
        let _log = logger::init(
            &env,
            &logger::Options {
                argv: argv.clone(),
                version: VERSION.to_owned(),
                stderr: Some(tracing::Level::INFO),
                ..logger::Options::default()
            },
        );
        let rest: Vec<&str> = argv.iter().skip(2).map(String::as_str).collect();
        let ran = if argv.get(1).map(String::as_str) == Some("serve") {
            serve(&rest)
        } else {
            snapshot()
        };
        return match ran {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                cli::error(&format!("{error:#}"));
                std::process::ExitCode::FAILURE
            }
        };
    }
    let code = match cli::parse(&argv).and_then(|parsed| {
        // A prompt belongs in its session's log and in no other.
        let words = if parsed.command == "run" {
            1
        } else {
            argv.len()
        };
        let shown = argv.get(..words).unwrap_or_default();
        let _log = logger::init(
            &env,
            &logger::Options::for_command(&parsed, &env, shown, VERSION),
        );
        run_command(&parsed, &env)
    }) {
        Ok(code) => code,
        // Ctrl-C at a prompt: a newline and 130, as Node did; the message goes to the log only.
        Err(error) if error.code == cli::exit::INTERRUPTED => {
            tracing::info!(message = %error.message, "interrupted");
            eprintln!();
            error.code
        }
        Err(error) => {
            cli::error(&error.message);
            if let Some(hint) = &error.hint {
                cli::info(hint);
            }
            error.code
        }
    };
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// What the daemon starts: a session's worker, and a run of the house.
fn process_of_ours(argv: &[String], env: &Env) -> Option<std::process::ExitCode> {
    let run: Box<dyn Fn() -> std::process::ExitCode> = match argv {
        [first, id, rest @ ..] if first == "session" => {
            Box::new(move || cdeck::session::worker::main(id, rest == ["--inside"], env))
        }
        [first, run, root] if first == "house" && run == "--run" => {
            Box::new(move || cdeck::house::start::main(std::path::Path::new(root), env))
        }
        _ => return None,
    };
    let _log = logger::init(
        env,
        &logger::Options {
            argv: argv.to_vec(),
            version: VERSION.to_owned(),
            ..logger::Options::default()
        },
    );
    Some(run())
}

/// One command, sent to the area that owns it.
fn run_command(parsed: &Parsed, env: &Env) -> Outcome {
    cli::set_levels(parsed.flag("quiet"), parsed.flag("verbose"));
    match parsed.command.as_str() {
        "launch" | "exec" => cdeck::launch::command(parsed, env),
        "account" => cdeck::accounts::command(parsed, env),
        "use" | "pin" | "mode" | "off" | "on" | "usage" | "stats" | "sessions" | "machines"
        | "run" | "box" | "move" | "house" | "remember" | "rules" => {
            cdeck::ops::command(parsed, env)
        }
        "attach" => cdeck::deck::run::attach(parsed, env),
        "acp" => cdeck::acp::command(parsed, env),
        "sync" => cdeck::sync::command(parsed, env),
        "setup" if parsed.arg(0) == Some("shims") => cdeck::launch::command(parsed, env),
        "setup" if parsed.arg(0) == Some("mcp") => cdeck::mcp::command(parsed, env),
        "setup" if parsed.arg(0) == Some("editor") && parsed.flag("acp") => {
            cdeck::acp::setup::command(parsed, env)
        }
        "setup" if parsed.arg(0) == Some("editor") => cdeck::admin::command(parsed, env),
        "router" | "setup" => cdeck::service::command(parsed, env),
        // The renewal schedule runs this with the daemon possibly down: in process, under the lock.
        "self" if parsed.arg(0) == Some("renew") => cdeck::service::renew_now(parsed, env),
        "self" | "help" | "version" => cdeck::admin::command(parsed, env),
        "open" => cdeck::host::open_app(parsed.flag("print"), parsed.flag("lan"))
            .map(|()| cli::exit::OK)
            .map_err(|e| CliError::internal(format!("{e:#}"))),
        "api" => legacy_api(parsed, env),
        other => Err(CliError::usage(format!(
            "`cdeck {other}` is not a command."
        ))),
    }
}

/// The daemon's side of the one API: overview from the machine layer, every
/// other call to the area that owns its path.
struct Daemon {
    machine: Arc<Machine>,
    home: Home,
    env: Env,
}

impl cdeck::router::control::App for Daemon {
    fn overview(&self) -> serde_json::Value {
        self.machine.overview()
    }

    fn call(&self, call: &Call, emit: &(dyn Fn(serde_json::Value) + Send + Sync)) -> Option<Reply> {
        let ctx = Ctx {
            home: &self.home,
            env: &self.env,
            emit,
        };
        cdeck::answer(&ctx, call)
    }
}

/// One typed call of the daemon's API, its reply printed as JSON.
fn typed(env: &Env, call: impl FnOnce(&Client) -> cdeck::model::api::Reply) -> Outcome {
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    let value = call(&Client::connect(&home)?)?;
    cli::print_json(&value);
    Ok(cli::exit::OK)
}

/// `cdeck api <verb>`: the verbs the editor extension spoke to Node, each now
/// one call of the daemon's API, printed as JSON. Kept until the extension
/// calls the API itself (sync's editor channel stays a local command).
fn legacy_api(parsed: &Parsed, env: &Env) -> Outcome {
    let verb = parsed.arg(0).unwrap_or_default();
    let name = parsed.arg(1).unwrap_or_default();
    let named = json!({ "name": name });
    let here = std::env::current_dir()
        .map_err(|e| CliError::internal(format!("no working folder: {e}")))?
        .to_string_lossy()
        .into_owned();
    let (method, path, body): (&str, String, Option<serde_json::Value>) = match verb {
        "accounts" => ("GET", "profiles".into(), None),
        "best" => ("GET", "best".into(), None),
        "sessions" => ("GET", "sessions".into(), None),
        "state" => ("GET", "use".into(), None),
        "router" => ("GET", "router".into(), None),
        "use" => return typed(env, |client| client.use_account(name)),
        // A pin is for a folder: the caller's, never the daemon's working directory.
        "pin" => (
            "POST",
            "pin".into(),
            Some(json!({ "name": name, "dir": here })),
        ),
        "unpin" => ("DELETE", format!("pin?dir={}", query_value(&here)), None),
        "shims" => ("POST", "setup/shims".into(), None),
        "router-on" => return typed(env, |client| client.routing_on(parsed.flag("balanced"))),
        "router-off" => return typed(env, Client::routing_off),
        "sync" => ("GET", "sync".into(), None),
        "sync-now" => ("POST", "sync/now".into(), None),
        "sync-off" => ("POST", "sync/off".into(), None),
        "sync-approve" => ("POST", "sync/approve".into(), Some(named)),
        "sync-deny" => ("POST", "sync/deny".into(), Some(named)),
        "sync-on" | "sync-login" => return cdeck::sync::command(parsed, env),
        "remove" => ("DELETE", format!("profiles/{name}"), None),
        "off" => return typed(env, Client::kill_switch_off),
        "on" => return typed(env, Client::kill_switch_on),
        "mode" => ("GET", "mode".into(), None),
        "mode-set" => (
            "PUT",
            "mode".into(),
            Some(serde_json::json!({ "mode": name })),
        ),
        _ => {
            return Err(CliError::usage(format!(
                "`cdeck api {verb}` is not a verb."
            )));
        }
    };
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    let value = Client::connect(&home)?.call(method, &path, body.as_ref())?;
    cli::print_json(&value);
    Ok(cli::exit::OK)
}

// `cdeck open` (the console's one-time link) lives with the host: host/console.rs.

/// What the router's machine layer sees, read only: accounts with the tiers each can take,
/// the ranking per tier, Z.ai profiles and local servers. Nothing is written.
fn snapshot() -> Result<()> {
    let env = Env::process();
    let home = Home::from_env(&env)?;
    let machine = Machine::new(home, env, std::env::current_dir().unwrap_or_default());
    let snap = machine.snapshot();
    for account in &snap.accounts {
        cli::out(&format!(
            "account  {:<14} can take: {}",
            account.name,
            if account.eligible.is_empty() {
                "nothing".into()
            } else {
                account
                    .eligible
                    .iter()
                    .map(|t| t.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ));
    }
    for tier in cdeck::model::tiers::Tier::ALL {
        cli::out(&format!(
            "rank     {tier:<7} {}",
            snap.ranked
                .get(&tier)
                .map_or_else(String::new, |r| r.join(" > "))
        ));
    }
    cli::out(&format!("zai      {}", snap.zai.join(", ")));
    for profile in &snap.models {
        cli::out(&format!(
            "models   {} ({}), models: {}",
            profile.name,
            profile.identity,
            profile
                .models
                .iter()
                .map(|(id, tier)| tier.map_or_else(|| id.clone(), |t| format!("{id} {t}")))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    cli::out(&format!("harness  {}", snap.harness.join(", ")));
    for server in &snap.local {
        cli::out(&format!(
            "local    {} {} as {} (tools: {})",
            server.name, server.model, server.serves, server.tools
        ));
    }
    Ok(())
}

fn serve(rest: &[&str]) -> Result<()> {
    let env = Env::process();
    let home = Home::from_env(&env)?;
    let loaded = RouteTable::load(&home.route_table());
    for warning in &loaded.warnings {
        tracing::warn!("{warning}");
    }
    let port = match rest {
        ["--port", port] => port.parse::<u16>().context("--port takes a number")?,
        [] => {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let port = loaded.table.port as u16;
            port
        }
        _ => bail!("usage: cdeck router serve [--port N]"),
    };
    cdeck::former::adopt::finish_secrets(
        &home,
        &Env::process(),
        &cdeck::model::keychain::SystemKeychain,
    );
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run(home, &loaded.table, port))
}

async fn listen_on(
    home: &Home,
    port: u16,
    listen: server::Listen,
) -> Result<tokio::net::TcpListener> {
    match server::bind(port, listen).await {
        Ok(listener) => Ok(listener),
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            let held = RouterState::read(home).map_or_else(
                || "something that is not a cdeck router".to_owned(),
                |state| format!("a cdeck router (pid {})", state.pid),
            );
            bail!("port {port} is already held by {held}.");
        }
        Err(error) => Err(error).context(format!("could not listen ({listen:?})")),
    }
}

/// The sessions of this machine: their workers are this program too, and dial this daemon.
fn sessions_of(home: &Home, router: &Router, port: u16) -> Result<Arc<Sessions>> {
    let feed = Arc::clone(&router.control);
    let program = std::env::current_exe().context("could not find this program")?;
    let daemon = format!("http://127.0.0.1:{port}");
    let sessions = Arc::new(Sessions::new(
        home.clone(),
        Env::process(),
        router.token.clone(),
        sessions::spawn_worker(daemon.clone(), program.clone()),
        Box::new(move |event| feed.events.emit(event)),
    ));
    let (home, for_house) = (home.clone(), Arc::clone(&sessions));
    std::thread::spawn(move || {
        cdeck::house::start::keep(&home, &Env::process(), &daemon, &program, &for_house);
    });
    Ok(sessions)
}

/// Where Anthropic requests go. `CDECK_UPSTREAM_ANTHROPIC` names another endpoint (gate 10's fake
/// upstream, a recording proxy); unset, the real API.
fn upstream() -> String {
    let named = Env::process()
        .pick("CDECK_UPSTREAM_ANTHROPIC")
        .unwrap_or(ANTHROPIC_BASE)
        .to_owned();
    if named != ANTHROPIC_BASE {
        tracing::warn!(upstream = %named, "Anthropic requests go to an override, not the real API");
    }
    named
}

/// The router with its lines to the other machines, which are kept from here on.
fn with_links(mut router: Router, home: &Home) -> Arc<Router> {
    let links = Arc::new(cdeck::link::Links::new(
        home.clone(),
        Env::process(),
        cdeck::link::Pace::USUAL,
    ));
    router.links = Some(Arc::clone(&links));
    let router = Arc::new(router);
    tokio::spawn(cdeck::link::keeper::keep(links, Arc::clone(&router)));
    tokio::spawn(cdeck::phone::watch(Arc::clone(&router)));
    router
}

async fn run(home: Home, table: &RouteTable, port: u16) -> Result<()> {
    let settings = cdeck::model::settings::read(&home);
    let listen = server::Listen::from_setting(settings.get("CDECK_LISTEN"));
    let listener = listen_on(&home, port, listen).await?;
    let bound = listener.local_addr()?.port();
    let token =
        router_state::router_token(&home).context("could not read or make the router token")?;
    let upstream = upstream();
    if let Err(error) = cdeck::former::ledger::take_in(home.root()) {
        tracing::warn!(%error, "the old ledger was not taken over");
    }
    let mut router = Router::new(token.clone(), &upstream);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        router.body_cap = table.body_bytes as usize;
        let silence = std::time::Duration::from_millis(table.upstream_timeout_ms as u64);
        router.allow_silence(silence);
    }
    router.home = Some(home.root().to_owned());
    router.tiers = cdeck::model::tiers::Tiers::load(&home);
    router.names = cdeck::link::book::own_names(settings.get("CDECK_LISTEN_NAMES"));
    if listen == server::Listen::All {
        tracing::info!(names = ?router.names, "listening on every interface; other machines need the router token");
    }
    let machine = Arc::new(Machine::new(
        home.clone(),
        Env::process(),
        std::env::current_dir().unwrap_or_default(),
    ));
    router.logins = Arc::<Machine>::clone(&machine);
    router.control = Arc::new(cdeck::router::control::Control::with_app(
        Arc::new(Daemon {
            machine: Arc::clone(&machine),
            home: home.clone(),
            env: Env::process(),
        }),
        &home,
    ));
    let feed = Arc::clone(&router.control);
    cdeck::model::api::set_announcer(move |event| feed.events.emit(event));
    let sessions = sessions_of(&home, &router, bound)?;
    router.harness = Some(Arc::new(cdeck::router::harness::Host::new(
        home.clone(),
        std::env::current_dir().unwrap_or_default(),
        Arc::clone(&sessions),
    )));
    router.sessions = Some(sessions);
    let state = RouterState {
        pid: std::process::id(),
        port: bound,
        token,
        host: router_state::hostname(),
        started_at_ms: cdeck::model::time::now_ms().unsigned_abs(),
    };
    state
        .write(&home)
        .context("could not write the router state")?;
    tracing::info!(port = bound, "Routing on http://127.0.0.1:{bound}.");
    router
        .routing
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .affinity
        .load(
            &home.router_dir().join("affinity.json"),
            state.started_at_ms,
        );
    let router = with_links(router, &home);
    let keep_router = Arc::clone(&router);
    let _following = cdeck::router::ranker::start(&router, machine, &home);
    let sessions = router.sessions.clone();
    // For workers in containers, where a container can reach a socket of this machine.
    #[cfg(target_os = "linux")]
    tokio::spawn({
        let (socket, router) = (home.socket(), Arc::clone(&router));
        async move {
            if let Err(error) = server::serve_workers(&socket, router).await {
                tracing::error!(socket = %socket.display(), %error, "sessions in containers cannot work");
            }
        }
    });
    let served = tokio::spawn(server::serve(listener, router));
    // They dial this daemon, so it answers first.
    std::thread::spawn(move || sessions.as_ref().map(Sessions::resume));
    let mut terminate = Terminate::new()?;
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        () = terminate.recv() => {}
        result = served => { result??; }
    }
    keep_router
        .routing
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .affinity
        .save(&home.router_dir().join("affinity.json"));
    RouterState::remove(&home).context("could not remove the router state")?;
    tracing::info!("router stopped");
    Ok(())
}

/// The request to end the daemon that is not Ctrl-C: SIGTERM (what `launchctl` and
/// `systemctl stop` send), or on Windows the console's break and close events.
struct Terminate {
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
    #[cfg(windows)]
    brk: tokio::signal::windows::CtrlBreak,
    #[cfg(windows)]
    close: tokio::signal::windows::CtrlClose,
}

impl Terminate {
    #[cfg(unix)]
    fn new() -> std::io::Result<Self> {
        let term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        Ok(Self { term })
    }

    #[cfg(windows)]
    fn new() -> std::io::Result<Self> {
        Ok(Self {
            brk: tokio::signal::windows::ctrl_break()?,
            close: tokio::signal::windows::ctrl_close()?,
        })
    }

    #[cfg(unix)]
    async fn recv(&mut self) {
        self.term.recv().await;
    }

    #[cfg(windows)]
    async fn recv(&mut self) {
        tokio::select! {
            _ = self.brk.recv() => {}
            _ = self.close.recv() => {}
        }
    }
}
