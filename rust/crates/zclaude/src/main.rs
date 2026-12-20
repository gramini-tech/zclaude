//! zclaude in Rust. For now one command, the router: `zclaude router serve
//! [--port N]`, a drop-in for Node's `zclaude router serve` (same home, route
//! table, token, state file and ledger), so Node's launchers and CLI find it.

use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use zclaude_core::env::Env;
use zclaude_core::paths::Home;
use zclaude_core::route_table::RouteTable;
use zclaude_core::router_state::{self, RouterState};
use zclaude_router::server::{self, ANTHROPIC_BASE, Router};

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
        _ => bail!("usage: zclaude router serve [--port N]"),
    }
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
    let listener = match server::bind(port).await {
        Ok(listener) => listener,
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            let held = RouterState::read(&home).map_or_else(
                || "something that is not a zclaude router".to_owned(),
                |state| format!("a zclaude router (pid {})", state.pid),
            );
            bail!("port {port} is already held by {held}.");
        }
        Err(error) => return Err(error).context("could not listen on 127.0.0.1"),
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
    let served = tokio::spawn(server::serve(listener, Arc::new(router)));
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
        result = served => { result??; }
    }
    RouterState::remove(&home).context("could not remove the router state")?;
    tracing::info!("router stopped");
    Ok(())
}
