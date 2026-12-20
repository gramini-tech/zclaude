//! Routing a session through the daemon (cli.js `maybeRoute`, router/inject.js).
//!
//! The session keeps its own login: Claude Code sends it in `authorization` and
//! the router passes it to Anthropic untouched. What the session adds is the
//! router's address and two headers of zclaude's own through
//! `ANTHROPIC_CUSTOM_HEADERS`: the token that admits it and the profile it
//! started on, so the quota readings on its responses are filed under the right
//! account. Headers the person set already are kept, ours after them.
//! `ENABLE_TOOL_SEARCH` goes with them because a non-first-party base URL turns
//! MCP tool search off. Failing to find a router is never fatal: the launch
//! continues unrouted.

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use crate::model::cli;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::route_table::RouteTable;
use crate::model::router_state::{self, RouterState};
use serde_json::Value;

use crate::launch::conflicts;
use crate::launch::envs::{Vars, env_of};
use crate::model::pairs::Pairs;

/// The header a session carries the router's admission token in.
const TOKEN_HEADER: &str = "x-zclaude-token";
const HOST: &str = "127.0.0.1";
const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
const START_WAIT: Duration = Duration::from_secs(5);

/// What a routed session is given.
#[derive(Debug, Clone)]
pub struct Routing {
    pub inject: Pairs,
}

impl Routing {
    /// These are written into the `--settings` tier, which outranks every tier
    /// the conflict check reads, so a user settings file naming an endpoint is
    /// not a conflict here even though it looks like one.
    pub const OUTRANKED: [&'static str; 2] = ["ANTHROPIC_BASE_URL", "ANTHROPIC_CUSTOM_HEADERS"];
}

/// Whether new sessions are routed now (`enabled` in the route table).
#[must_use]
pub fn routing_on(home: &Home) -> bool {
    RouteTable::load(&home.route_table()).table.enabled
}

/// The custom headers the person already sends, from the environment and their
/// own user settings, kept and passed on beside the router's.
#[must_use]
pub fn own_custom_headers(vars: &Vars, cwd: &Path) -> Vec<String> {
    let mut plain = vars.clone();
    plain.insert("CLAUDE_CONFIG_DIR".to_owned(), String::new());
    let from_settings = conflicts::settings_tiers(&plain, cwd)
        .into_iter()
        .find(|t| t.tier == conflicts::Tier::User)
        .and_then(|t| {
            t.env
                .get("ANTHROPIC_CUSTOM_HEADERS")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    let mut lines: Vec<String> = Vec::new();
    for value in [vars.get("ANTHROPIC_CUSTOM_HEADERS").cloned(), from_settings]
        .into_iter()
        .flatten()
    {
        if value.trim().is_empty() {
            continue;
        }
        for line in value.split('\n').map(str::trim).filter(|l| !l.is_empty()) {
            if !lines.iter().any(|seen| seen == line) {
                lines.push(line.to_owned());
            }
        }
    }
    lines
}

/// The variables a session routed through `url` is started with. `own` are the
/// person's header lines; any `x-zclaude-` line among them is replaced by ours.
#[must_use]
pub fn routing_inject(url: &str, token: &str, profile: &str, own: &[String]) -> Pairs {
    let ours = [
        format!("{TOKEN_HEADER}: {token}"),
        format!("x-zclaude-profile: {profile}"),
    ];
    let headers: Vec<String> = own
        .iter()
        .filter(|line| !line.to_lowercase().starts_with("x-zclaude-"))
        .cloned()
        .chain(ours)
        .collect();
    let port = url.rsplit(':').next().unwrap_or_default();
    [
        ("ANTHROPIC_BASE_URL", url),
        ("ANTHROPIC_CUSTOM_HEADERS", headers.join("\n").as_str()),
        ("ZCLAUDE_ROUTER", port),
        ("ENABLE_TOOL_SEARCH", "true"),
    ]
    .into_iter()
    .collect()
}

#[must_use]
pub fn router_url(state: &RouterState) -> String {
    format!("http://{HOST}:{}", state.port)
}

/// Whether something at this port is a router (`/__zclaude/healthz` answers `{"ok":true}`).
#[must_use]
pub fn probe(port: u16) -> bool {
    let Ok(ip) = HOST.parse() else { return false };
    let address = SocketAddr::new(ip, port);
    let Ok(mut stream) = TcpStream::connect_timeout(&address, PROBE_TIMEOUT) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(PROBE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(PROBE_TIMEOUT));
    let request = format!(
        "GET /__zclaude/healthz HTTP/1.1\r\nHost: {HOST}:{port}\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    let (Some(start), Some(end)) = (reply.find('{'), reply.rfind('}')) else {
        return false;
    };
    reply.starts_with("HTTP/1.1 200")
        && serde_json::from_str::<Value>(reply.get(start..=end).unwrap_or_default())
            .is_ok_and(|body| body.get("ok") == Some(&Value::Bool(true)))
}

/// The machine's router, for a launch to point its session at, as `(url, token)`.
///
/// There is one: the daemon, which a service manager keeps running. When it is
/// not answering it is given a few seconds (a restart in progress); one that
/// still does not answer leaves the launch unrouted, which is how it ran before
/// any of this, rather than starting a private one whose affinity and log no
/// other session would share.
#[must_use]
pub fn ensure_router(home: &Home, env: &Env, wait: Duration) -> Option<(String, String)> {
    let answering = || {
        let state = RouterState::read(home)?;
        probe(state.port).then(|| (router_url(&state), state.token))
    };
    if let Some(found) = answering() {
        return Some(found);
    }
    // Node's launcher puts the service back when routing is on and the router is down.
    if !crate::service::system::ensure_daemon(home, env, wait) {
        tracing::warn!("the router is not answering; this session is not routed");
        return None;
    }
    answering()
}

/// The router's token: the one on disk, which every session carries for its whole life.
fn admission_token(home: &Home, state_token: String) -> String {
    router_state::router_token(home).unwrap_or(state_token)
}

/// Adopt the machine's router for this launch when routing is on; `None` goes unrouted.
#[must_use]
pub fn maybe_route(
    home: &Home,
    vars: &Vars,
    cwd: &Path,
    interactive: bool,
    profile: &str,
) -> Option<Routing> {
    let loaded = RouteTable::load(&home.route_table());
    if !loaded.table.enabled {
        return None;
    }
    if interactive {
        for warning in &loaded.warnings {
            cli::warn(warning);
        }
    }
    let Some((url, state_token)) = ensure_router(home, &env_of(vars), START_WAIT) else {
        cli::warn(
            "The router is not answering, so this session goes straight to Anthropic. `zclaude router status` says why.",
        );
        return None;
    };
    let token = admission_token(home, state_token);
    let inject = routing_inject(&url, &token, profile, &own_custom_headers(vars, cwd));
    tracing::info!(%url, "session routed");
    if interactive {
        cli::info(&format!("Routing through {url}."));
    }
    Some(Routing { inject })
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    #[test]
    fn the_inject_set_has_the_router_headers_after_the_persons_own() {
        let own = vec![
            "X-Mine: 1".to_owned(),
            "x-zclaude-token: stale".to_owned(),
            "x-zclaude-profile: old".to_owned(),
        ];
        let inject = routing_inject("http://127.0.0.1:34317", "zcr_t", "work", &own);
        assert_eq!(
            inject.get("ANTHROPIC_BASE_URL"),
            Some("http://127.0.0.1:34317")
        );
        assert_eq!(
            inject.get("ANTHROPIC_CUSTOM_HEADERS"),
            Some("X-Mine: 1\nx-zclaude-token: zcr_t\nx-zclaude-profile: work")
        );
        assert_eq!(inject.get("ZCLAUDE_ROUTER"), Some("34317"));
        assert_eq!(inject.get("ENABLE_TOOL_SEARCH"), Some("true"));
        let keys: Vec<_> = inject.iter().map(|(k, _)| k).collect();
        assert_eq!(
            keys,
            [
                "ANTHROPIC_BASE_URL",
                "ANTHROPIC_CUSTOM_HEADERS",
                "ZCLAUDE_ROUTER",
                "ENABLE_TOOL_SEARCH"
            ],
            "Node's order"
        );
    }

    #[test]
    fn own_headers_come_from_the_environment_and_the_users_settings_without_repeats() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".claude")).unwrap();
        std::fs::write(
            dir.path().join(".claude/settings.json"),
            r#"{"env":{"ANTHROPIC_CUSTOM_HEADERS":"A: 1\nB: 2"}}"#,
        )
        .unwrap();
        let vars: Vars = [
            ("HOME", dir.path().to_str().unwrap_or_default()),
            ("ANTHROPIC_CUSTOM_HEADERS", "B: 2\n\n C: 3 "),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
        assert_eq!(
            own_custom_headers(&vars, dir.path()),
            ["B: 2", "C: 3", "A: 1"]
        );
    }

    fn fake_router(body: &'static str) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(2).flatten() {
                let mut stream = stream;
                let mut buffer = [0u8; 512];
                let _ = stream.read(&mut buffer);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        port
    }

    #[test]
    fn only_a_router_that_says_ok_passes_the_probe() {
        assert!(probe(fake_router(r#"{"ok":true,"pid":1}"#)));
        assert!(!probe(fake_router(r#"{"ok":false}"#)));
        let closed = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert!(!probe(closed), "nothing listens there");
    }

    #[test]
    fn routing_is_off_without_a_route_table_and_ensure_gives_up_quietly() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        assert!(!routing_on(&home));
        assert!(maybe_route(&home, &Vars::new(), dir.path(), false, "work").is_none());
        assert!(ensure_router(&home, &Env::from_pairs([]), Duration::from_millis(10)).is_none());
    }
}
