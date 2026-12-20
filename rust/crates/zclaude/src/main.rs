//! zclaude in Rust. For now one command, the router: `zclaude router serve
//! [--port N]`, a drop-in for Node's `zclaude router serve` (same home, route
//! table, token, state file and ledger), so Node's launchers and CLI find it.

use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use zclaude_core::env::Env;
use zclaude_core::paths::Home;
use zclaude_core::route_table::RouteTable;
use zclaude_core::router_state::{self, RouterState};
use zclaude_router::attempt::Logins;
use zclaude_router::machine::Machine;
use zclaude_router::server::{self, ANTHROPIC_BASE, Router};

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

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("ZCLAUDE_LOG")
                .unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["router", "serve", rest @ ..] => serve(rest),
        ["router", "snapshot"] => snapshot(),
        ["open"] => open_app(false, false),
        ["open", "--print"] => open_app(true, false),
        ["open", "--lan"] => open_app(true, true),
        _ => bail!(
            "usage: zclaude open [--print | --lan] | zclaude router serve [--port N] | zclaude router snapshot"
        ),
    }
}

/// The management app: ask the running daemon for a one-time link (the router
/// token proves this is the command line), print it, and open it in the browser
/// unless `print_only`. The page itself lives in the daemon, never in this process.
fn open_app(print_only: bool, lan: bool) -> Result<()> {
    let env = Env::process();
    let home = Home::from_env(&env)?;
    let Some(state) = zclaude_core::router_state::RouterState::read(&home)
        .filter(|s| zclaude_core::router_state::pid_alive(s.pid))
    else {
        bail!("the zclaude daemon is not running (start it with `zclaude router on`)");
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
                Ok(url) => println!("{url}"),
                Err(error) => println!("{ip}: {error:#}"),
            }
        }
        println!(
            "(each link: one use, valid for 60 seconds; ZCLAUDE_LISTEN=local in ~/.zclaude/settings keeps the daemon on this machine)"
        );
        return Ok(());
    }
    let url = runtime.block_on(mint(&format!("127.0.0.1:{}", state.port), &state.token))?;
    println!("{url}");
    println!("(one use, valid for 60 seconds)");
    if !print_only {
        let opener = if cfg!(target_os = "macos") {
            vec!["open", url.as_str()]
        } else if cfg!(windows) {
            vec!["cmd", "/C", "start", "", url.as_str()]
        } else {
            vec!["xdg-open", url.as_str()]
        };
        let _ = std::process::Command::new(opener[0])
            .args(&opener[1..])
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
            body["error"].as_str().unwrap_or("unknown")
        );
    }
    body["url"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("the daemon's reply had no link"))
}

/// The names a peer from the network may call this machine: its host name,
/// `<host>.local` (Bonjour), and any listed in `ZCLAUDE_LISTEN_NAMES` (comma
/// separated, e.g. a Tailscale `MagicDNS` name). IP addresses need no listing.
fn own_names(configured: Option<&str>) -> Vec<String> {
    let host = zclaude_core::router_state::hostname().to_lowercase();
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
        println!(
            "account  {:<14} can take: {}",
            account.name,
            if account.eligible.is_empty() {
                "nothing".into()
            } else {
                account.eligible.join(", ")
            }
        );
    }
    for class in ["fable", "opus", "sonnet", "haiku"] {
        println!(
            "rank     {class:<7} {}",
            snap.ranked
                .get(class)
                .map_or_else(String::new, |r| r.join(" > "))
        );
    }
    println!("zai      {}", snap.zai.join(", "));
    for server in &snap.local {
        println!(
            "local    {} {} as {} (tools: {})",
            server.name, server.model, server.equivalent, server.tools
        );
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
    let settings = zclaude_core::settings::read(&home);
    let listen = server::Listen::from_setting(settings.get("ZCLAUDE_LISTEN").map(String::as_str));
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
    let mut router = Router::new(token.clone(), ANTHROPIC_BASE);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        router.body_cap = table.body_bytes as usize;
        router.upstream_timeout =
            std::time::Duration::from_millis(table.upstream_timeout_ms as u64);
    }
    router.home = Some(home.root().to_owned());
    router.names = own_names(settings.get("ZCLAUDE_LISTEN_NAMES").map(String::as_str));
    if listen == server::Listen::All {
        tracing::info!(names = ?router.names, "listening on every interface; other machines need the router token");
    }
    let machine = Arc::new(Machine::new(
        home.clone(),
        Env::process(),
        std::env::current_dir().unwrap_or_default(),
    ));
    router.logins = Box::new(Shared(Arc::clone(&machine)));
    router.control = Arc::new(zclaude_router::control::Control::with_app(
        Arc::clone(&machine) as Arc<dyn zclaude_router::control::App>,
    ));
    let state = RouterState {
        pid: std::process::id(),
        port: bound,
        token,
        host: router_state::hostname(),
        started_at_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0)),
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
