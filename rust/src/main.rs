//! zclaude in Rust: one binary for the daemon (`zclaude router serve`, which
//! routes and serves the console and the API) and the command line, whose
//! commands each belong to one area crate and reach the machine's state
//! through the daemon's API.

use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use serde_json::json;
use zclaude::model::api::{Call, Client, Ctx, Reply};
use zclaude::model::cli::{self, CliError, Outcome, Parsed};
use zclaude::model::env::Env;
use zclaude::model::logger;

/// This build's version, as the run log's header and `--version` print it.
const VERSION: &str = env!("CARGO_PKG_VERSION");
use zclaude::model::paths::Home;
use zclaude::model::route_table::RouteTable;
use zclaude::model::router_state::{self, RouterState};
use zclaude::router::attempt::Logins;
use zclaude::router::machine::Machine;
use zclaude::router::server::{self, ANTHROPIC_BASE, Router};

/// The machine's logins shared between the router's requests and its refresher.
struct Shared(Arc<Machine>);

impl Logins for Shared {
    fn token(&self, profile: &str) -> Result<String, String> {
        self.0.token(profile)
    }
    fn zai_key(&self, profile: Option<&str>) -> Result<String, String> {
        self.0.zai_key(profile)
    }
    fn zai_model(&self, selector: &str) -> Option<String> {
        self.0.zai_model(selector)
    }
    fn zai_base(&self) -> String {
        self.0.zai_base()
    }
    fn observe(&self, owner: Option<&str>, headers: &reqwest::header::HeaderMap) {
        self.0.observe(owner, headers);
    }
}

/// Every 2 s the route table when its file changed (Node's watchConfig), every 30 s the
/// accounts snapshot, every 6 h the Z.ai model list; a request reads only what these found.
async fn refresh(router: Arc<Router>, machine: Arc<Machine>, home: Home) {
    let client = reqwest::Client::new();
    let mut table_mtime = None;
    let mut tick: u64 = 0;
    loop {
        let mtime = std::fs::metadata(home.route_table())
            .and_then(|m| m.modified())
            .ok();
        if mtime != table_mtime {
            table_mtime = mtime;
            let loaded = RouteTable::load(&home.route_table());
            router
                .routing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .table = loaded.table;
        }
        if tick.is_multiple_of(15) {
            router
                .routing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .affinity
                .save(&home.router_dir().join("affinity.json"));
            let machine = Arc::clone(&machine);
            if let Ok(snapshot) = tokio::task::spawn_blocking(move || machine.snapshot()).await {
                router
                    .routing
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .snapshot = snapshot;
            }
        }
        if tick.is_multiple_of(10_800) {
            machine.refresh_zai_models(&client).await;
        }
        tick += 1;
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}

fn main() -> std::process::ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let daemon = matches!(argv.first().map(String::as_str), Some("router"))
        && matches!(argv.get(1).map(String::as_str), Some("serve" | "snapshot"));
    if argv.first().map(String::as_str) == Some("host") {
        return zclaude::host::main(argv.get(1..).unwrap_or_default());
    }
    let env = Env::process();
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
        let _log = logger::init(
            &env,
            &logger::Options::for_command(&parsed, &env, &argv, VERSION),
        );
        run_command(&parsed, &env)
    }) {
        Ok(code) => code,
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

/// One command, sent to the area that owns it.
fn run_command(parsed: &Parsed, env: &Env) -> Outcome {
    cli::set_levels(parsed.flag("quiet"), parsed.flag("verbose"));
    match parsed.command.as_str() {
        "launch" | "exec" => zclaude::launch::command(parsed, env),
        "account" => zclaude::accounts::command(parsed, env),
        "use" | "pin" | "mode" | "off" | "on" | "usage" | "sessions" => {
            zclaude::ops::command(parsed, env)
        }
        "sync" => zclaude::sync::command(parsed, env),
        "setup" if parsed.arg(0) == Some("shims") => zclaude::launch::command(parsed, env),
        "setup" if parsed.arg(0) == Some("editor") => zclaude::admin::command(parsed, env),
        "router" | "setup" => zclaude::service::command(parsed, env),
        // The renewal schedule runs this with the daemon possibly down: in process, under the lock.
        "self" if parsed.arg(0) == Some("renew") => zclaude::service::renew_now(parsed, env),
        "self" | "help" | "version" => zclaude::admin::command(parsed, env),
        "open" => open_app(parsed.flag("print"), parsed.flag("lan"))
            .map(|()| cli::exit::OK)
            .map_err(|e| CliError::internal(format!("{e:#}"))),
        "api" => legacy_api(parsed, env),
        other => Err(CliError::usage(format!(
            "`zclaude {other}` is not a command."
        ))),
    }
}

/// `text` safe inside a query string's value (unreserved bytes kept, the rest percent-encoded).
fn query_value(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// The daemon's side of the one API: overview from the machine layer, every
/// other call to the area that owns its path.
struct Daemon {
    machine: Arc<Machine>,
    home: Home,
    env: Env,
}

impl zclaude::router::control::App for Daemon {
    fn overview(&self) -> serde_json::Value {
        self.machine.overview()
    }

    fn call(&self, call: &Call, emit: &(dyn Fn(serde_json::Value) + Send + Sync)) -> Option<Reply> {
        let ctx = Ctx {
            home: &self.home,
            env: &self.env,
            emit,
        };
        zclaude::ops::api(&ctx, call)
            .or_else(|| zclaude::accounts::api(&ctx, call))
            .or_else(|| zclaude::launch::api(&ctx, call))
            .or_else(|| zclaude::service::api(&ctx, call))
            .or_else(|| zclaude::admin::api(&ctx, call))
            .or_else(|| zclaude::sync::api(&ctx, call))
    }
}

/// `zclaude api <verb>`: the verbs the editor extension spoke to Node, each now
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
        "use" => ("POST", "use".into(), Some(named)),
        // A pin is for a folder: the caller's, never the daemon's working directory.
        "pin" => (
            "POST",
            "pin".into(),
            Some(json!({ "name": name, "dir": here })),
        ),
        "unpin" => ("DELETE", format!("pin?dir={}", query_value(&here)), None),
        "shims" => ("POST", "setup/shims".into(), None),
        "router-on" => (
            "POST",
            "router/on".into(),
            Some(json!({ "balanced": parsed.flag("balanced") })),
        ),
        "router-off" => ("POST", "router/off".into(), None),
        "sync" => ("GET", "sync".into(), None),
        "sync-now" => ("POST", "sync/now".into(), None),
        "sync-off" => ("POST", "sync/off".into(), None),
        "sync-approve" => ("POST", "sync/approve".into(), Some(named)),
        "sync-deny" => ("POST", "sync/deny".into(), Some(named)),
        "sync-on" | "sync-login" => return zclaude::sync::command(parsed, env),
        "remove" => ("DELETE", format!("profiles/{name}"), None),
        "off" => ("POST", "off".into(), None),
        "on" => ("POST", "on".into(), None),
        "mode" => ("GET", "mode".into(), None),
        "mode-set" => (
            "PUT",
            "mode".into(),
            Some(serde_json::json!({ "mode": name })),
        ),
        _ => {
            return Err(CliError::usage(format!(
                "`zclaude api {verb}` is not a verb."
            )));
        }
    };
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    let value = Client::connect(&home)?.call(method, &path, body.as_ref())?;
    cli::print_json(&value);
    Ok(cli::exit::OK)
}

/// The management app: ask the running daemon for a one-time link (the router
/// token proves this is the command line), print it, and open it in the browser
/// unless `print_only`. The page itself lives in the daemon, never in this process.
fn open_app(print_only: bool, lan: bool) -> Result<()> {
    let env = Env::process();
    let home = Home::from_env(&env)?;
    let Some(state) = zclaude::model::router_state::RouterState::read(&home)
        .filter(|s| zclaude::model::router_state::pid_alive(s.pid))
    else {
        bail!(
            "the zclaude daemon is not running (start it with `zclaude setup services`, or `zclaude router serve` in a terminal)"
        );
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    if lan {
        // One link per address (each is one use): the daemon names the address it was asked on.
        let addresses = network_addresses();
        if addresses.is_empty() {
            bail!("this machine has no LAN or VPN address");
        }
        for ip in addresses {
            match runtime.block_on(mint(&format!("{ip}:{}", state.port), &state.token)) {
                Ok(url) => cli::out(&url),
                Err(error) => cli::out(&format!("{ip}: {error:#}")),
            }
        }
        cli::out(
            "(each link: one use, valid for 60 seconds; ZCLAUDE_LISTEN=local in ~/.zclaude/settings keeps the daemon on this machine)",
        );
        return Ok(());
    }
    let url = runtime.block_on(mint(&format!("127.0.0.1:{}", state.port), &state.token))?;
    cli::out(&url);
    cli::out("(one use, valid for 60 seconds)");
    if !print_only {
        let (program, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
            ("open", &[])
        } else if cfg!(windows) {
            ("cmd", &["/C", "start", ""])
        } else {
            ("xdg-open", &[])
        };
        let _ = std::process::Command::new(program)
            .args(args)
            .arg(&url)
            .status();
    }
    Ok(())
}

/// A one-time console link from the daemon at `host`, proving the command line with the router token.
async fn mint(host: &str, token: &str) -> Result<String> {
    let response = reqwest::Client::new()
        .post(format!("http://{host}/__zclaude/ticket"))
        .bearer_auth(token)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await?;
    let status = response.status();
    let body: serde_json::Value = response.json().await?;
    if !status.is_success() {
        bail!(
            "the daemon refused a link: {}",
            body.get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown")
        );
    }
    body.get("url")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("the daemon's reply had no link"))
}

/// The names a peer from the network may call this machine: its host name,
/// `<host>.local` (Bonjour), and any listed in `ZCLAUDE_LISTEN_NAMES` (comma
/// separated, e.g. a Tailscale `MagicDNS` name). IP addresses need no listing.
fn own_names(configured: Option<&str>) -> Vec<String> {
    let host = zclaude::model::router_state::hostname().to_lowercase();
    let short = host.split('.').next().unwrap_or(&host).to_owned();
    let mut names = vec![host.clone(), format!("{short}.local"), short];
    names.extend(
        configured
            .unwrap_or_default()
            .split(',')
            .map(|n| n.trim().to_lowercase())
            .filter(|n| !n.is_empty()),
    );
    names.sort();
    names.dedup();
    names
}

/// This machine's IPv4 addresses other than loopback (LAN, VPN), for `open --lan`.
fn network_addresses() -> Vec<std::net::Ipv4Addr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_link_local() => Some(ip),
            _ => None,
        })
        .collect()
}

/// What the router's machine layer sees, read only: accounts with the classes each can take,
/// the ranking per class, Z.ai profiles and local servers. Nothing is written.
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
                account.eligible.join(", ")
            }
        ));
    }
    for class in ["fable", "opus", "sonnet", "haiku"] {
        cli::out(&format!(
            "rank     {class:<7} {}",
            snap.ranked
                .get(class)
                .map_or_else(String::new, |r| r.join(" > "))
        ));
    }
    cli::out(&format!("zai      {}", snap.zai.join(", ")));
    for server in &snap.local {
        cli::out(&format!(
            "local    {} {} as {} (tools: {})",
            server.name, server.model, server.equivalent, server.tools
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
        _ => bail!("usage: zclaude router serve [--port N]"),
    };
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run(home, &loaded.table, port))
}

async fn run(home: Home, table: &RouteTable, port: u16) -> Result<()> {
    let settings = zclaude::model::settings::read(&home);
    let listen = server::Listen::from_setting(settings.get("ZCLAUDE_LISTEN"));
    let listener = match server::bind(port, listen).await {
        Ok(listener) => listener,
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            let held = RouterState::read(&home).map_or_else(
                || "something that is not a zclaude router".to_owned(),
                |state| format!("a zclaude router (pid {})", state.pid),
            );
            bail!("port {port} is already held by {held}.");
        }
        Err(error) => return Err(error).context(format!("could not listen ({listen:?})")),
    };
    let bound = listener.local_addr()?.port();
    let token =
        router_state::router_token(&home).context("could not read or make the router token")?;
    // ZCLAUDE_UPSTREAM_ANTHROPIC points the daemon at another Anthropic endpoint (gate 10's
    // fake upstream, a recording proxy); unset, the real API.
    let upstream = Env::process()
        .pick("ZCLAUDE_UPSTREAM_ANTHROPIC")
        .unwrap_or(ANTHROPIC_BASE)
        .to_owned();
    if upstream != ANTHROPIC_BASE {
        tracing::warn!(%upstream, "Anthropic requests go to an override, not the real API");
    }
    let mut router = Router::new(token.clone(), &upstream);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        router.body_cap = table.body_bytes as usize;
        router.upstream_timeout =
            std::time::Duration::from_millis(table.upstream_timeout_ms as u64);
    }
    router.home = Some(home.root().to_owned());
    router.names = own_names(settings.get("ZCLAUDE_LISTEN_NAMES"));
    if listen == server::Listen::All {
        tracing::info!(names = ?router.names, "listening on every interface; other machines need the router token");
    }
    let machine = Arc::new(Machine::new(
        home.clone(),
        Env::process(),
        std::env::current_dir().unwrap_or_default(),
    ));
    router.logins = Box::new(Shared(Arc::clone(&machine)));
    router.control = Arc::new(zclaude::router::control::Control::with_app(Arc::new(
        Daemon {
            machine: Arc::clone(&machine),
            home: home.clone(),
            env: Env::process(),
        },
    )));
    let state = RouterState {
        pid: std::process::id(),
        port: bound,
        token,
        host: router_state::hostname(),
        started_at_ms: zclaude::model::time::now_ms().unsigned_abs(),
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
    // Every sharing profile follows the global settings and links from file events.
    let _following = zclaude::accounts::follow::start(home.clone(), &Env::process());
    let router = Arc::new(router);
    let keep = Arc::clone(&router);
    tokio::spawn(refresh(Arc::clone(&router), machine, home.clone()));
    let served = tokio::spawn(server::serve(listener, router));
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
        result = served => { result??; }
    }
    keep.routing
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .affinity
        .save(&home.router_dir().join("affinity.json"));
    RouterState::remove(&home).context("could not remove the router state")?;
    tracing::info!("router stopped");
    Ok(())
}
