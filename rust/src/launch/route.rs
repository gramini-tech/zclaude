//! Routing a session through the daemon (cli.js `maybeRoute`, router/inject.js).
//!
//! The session keeps its own login: Claude Code sends it in `authorization` and
//! the router passes it to Anthropic untouched. What the session adds is the
//! router's address and two headers of cdeck's own through
//! `ANTHROPIC_CUSTOM_HEADERS`: the token that admits it and the profile it
//! started on, so the quota readings on its responses are filed under the right
//! account. Headers the person set already are kept, ours after them.
//! `ENABLE_TOOL_SEARCH` goes with them because a non-first-party base URL turns
//! MCP tool search off. Failing to find a router is never fatal: the launch
//! continues unrouted.
//!
//! Claude Code keeps what a subagent has read in the provider's cache for five minutes, unlike the
//! main conversation's hour. A subagent that waits longer for a build pays for its whole window
//! again, so a routed session asks for the hour there too, unless the person chose a time.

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

use crate::launch::conflicts::{self, SettingsTier};
use crate::launch::envs::{Vars, env_of};
use crate::model::pairs::Pairs;

/// The header a session carries the router's admission token in.
const TOKEN_HEADER: &str = "x-cdeck-token";
const HOST: &str = "127.0.0.1";
/// How long a subagent's window stays in the provider's cache, as a variable and as a setting.
const SUBAGENT_CACHE: &str = "CLAUDE_CODE_SUBAGENT_PROMPT_CACHE_TTL";
const SUBAGENT_CACHE_SETTING: &str = "subagentPromptCacheTtl";
/// Set by whoever wants five minutes everywhere.
const SHORT_CACHE: &str = "FORCE_PROMPT_CACHING_5M";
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

/// Set by a worker that starts Claude Code: the session it does so for.
pub const SESSION: &str = "CDECK_SESSION";
/// And what it asks for, where that is no turn of the session's own.
pub const WHY: &str = "CDECK_WHY";
/// The kind of session that its requests come from, where another one has started that session.
pub const AGENT: &str = "CDECK_AGENT";

/// What the person sends and sets already, in the environment or their own user settings, that
/// routing has to keep.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Own {
    /// Their custom headers.
    pub headers: Vec<String>,
    /// The session whose worker starts it.
    pub session: Option<String>,
    pub why: Option<String>,
    /// See [`AGENT`].
    pub agent: Option<String>,
    /// With a proxy set, Claude Code sends all it has through it, also what goes to this machine:
    /// the hosts to except, theirs and then the router's.
    pub no_proxy: Option<String>,
    /// They chose how long a subagent's window stays in the cache.
    pub has_cache_time: bool,
}

impl Own {
    /// What holds for every later start as well: whoever's worker this one is for is not theirs.
    #[must_use]
    pub fn lasting(self) -> Self {
        Self {
            session: None,
            why: None,
            agent: None,
            ..self
        }
    }
}

/// Every line of these values once.
fn lines(values: &[String]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for line in values.iter().flat_map(|v| v.split('\n')).map(str::trim) {
        if !line.is_empty() && !lines.iter().any(|seen| seen == line) {
            lines.push(line.to_owned());
        }
    }
    lines
}

/// Whether the person chose, anywhere, how long a subagent's window stays in the cache.
fn has_cache_time(vars: &Vars, tiers: &[SettingsTier]) -> bool {
    let names = [SUBAGENT_CACHE, SHORT_CACHE];
    let is_set = |tier: &SettingsTier| {
        tier.whole.get(SUBAGENT_CACHE_SETTING).is_some()
            || names.iter().any(|name| tier.env.contains_key(*name))
    };
    names.iter().any(|name| vars.contains_key(*name)) || tiers.iter().any(is_set)
}

#[must_use]
pub fn own(vars: &Vars, cwd: &Path) -> Own {
    let mut plain = vars.clone();
    plain.insert("CLAUDE_CONFIG_DIR".to_owned(), String::new());
    let tiers = conflicts::settings_tiers(&plain, cwd);
    let has_cache_time = has_cache_time(vars, &tiers);
    let settings = tiers
        .into_iter()
        .find(|t| t.tier == conflicts::Tier::User)
        .map(|t| t.env)
        .unwrap_or_default();
    let both = |name: &str| {
        let set = settings.get(name).and_then(Value::as_str);
        let all = [vars.get(name).cloned(), set.map(str::to_owned)];
        let said = |value: &String| !value.trim().is_empty();
        all.into_iter().flatten().filter(said).collect::<Vec<_>>()
    };
    let proxies = ["https_proxy", "HTTPS_PROXY", "http_proxy", "HTTP_PROXY"];
    let no_proxy = proxies.iter().any(|name| !both(name).is_empty()).then(|| {
        let mut hosts = [both("no_proxy"), both("NO_PROXY")].concat();
        hosts.push(HOST.to_owned());
        hosts.join(",")
    });
    Own {
        headers: lines(&both("ANTHROPIC_CUSTOM_HEADERS")),
        session: vars.get(SESSION).cloned(),
        why: vars.get(WHY).cloned(),
        agent: vars.get(AGENT).cloned(),
        no_proxy,
        has_cache_time,
    }
}

/// The variables a session routed through `url` is started with. Any `x-cdeck-` line among the
/// person's own headers is replaced by ours.
#[must_use]
pub fn routing_inject(url: &str, token: &str, profile: &str, own: &Own) -> Pairs {
    let ours = [
        format!("{TOKEN_HEADER}: {token}"),
        format!("x-cdeck-profile: {profile}"),
    ];
    let session = own.session.as_ref();
    let session = session.map(|id| format!("x-cdeck-session: {id}"));
    let why = own.why.as_ref().map(|why| format!("x-cdeck-why: {why}"));
    let agent = own.agent.as_ref();
    let agent = agent.map(|agent| format!("x-cdeck-agent: {agent}"));
    let headers: Vec<String> = own
        .headers
        .iter()
        .filter(|line| !line.to_lowercase().starts_with("x-cdeck-"))
        .cloned()
        .chain(ours)
        .chain(session)
        .chain(why)
        .chain(agent)
        .collect();
    let port = url.rsplit(':').next().unwrap_or_default();
    let mut pairs: Pairs = [
        ("ANTHROPIC_BASE_URL", url),
        ("ANTHROPIC_CUSTOM_HEADERS", headers.join("\n").as_str()),
        ("CDECK_ROUTER", port),
        ("ENABLE_TOOL_SEARCH", "true"),
    ]
    .into_iter()
    .collect();
    if !own.has_cache_time {
        pairs.set(SUBAGENT_CACHE, "1h");
    }
    if let Some(hosts) = &own.no_proxy {
        // The first is the one that is read when both are there.
        pairs.set("no_proxy", hosts);
        pairs.set("NO_PROXY", hosts);
    }
    pairs
}

#[must_use]
pub fn router_url(state: &RouterState) -> String {
    format!("http://{HOST}:{}", state.port)
}

/// Whether something at this port is a router (`/__cdeck/healthz` answers `{"ok":true}`).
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
        "GET /__cdeck/healthz HTTP/1.1\r\nHost: {HOST}:{port}\r\nConnection: close\r\n\r\n"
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
            "The router is not answering, so this session goes straight to Anthropic. `cdeck router status` says why.",
        );
        return None;
    };
    let token = admission_token(home, state_token);
    let inject = routing_inject(&url, &token, profile, &own(vars, cwd));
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
        let own = Own {
            headers: vec![
                "X-Mine: 1".to_owned(),
                "x-cdeck-token: stale".to_owned(),
                "x-cdeck-profile: old".to_owned(),
            ],
            ..Own::default()
        };
        let inject = routing_inject("http://127.0.0.1:34317", "zcr_t", "work", &own);
        assert_eq!(
            inject.get("ANTHROPIC_BASE_URL"),
            Some("http://127.0.0.1:34317")
        );
        assert_eq!(
            inject.get("ANTHROPIC_CUSTOM_HEADERS"),
            Some("X-Mine: 1\nx-cdeck-token: zcr_t\nx-cdeck-profile: work")
        );
        assert_eq!(inject.get("CDECK_ROUTER"), Some("34317"));
        assert_eq!(inject.get("ENABLE_TOOL_SEARCH"), Some("true"));
        let keys: Vec<_> = inject.iter().map(|(k, _)| k).collect();
        assert_eq!(
            keys,
            [
                "ANTHROPIC_BASE_URL",
                "ANTHROPIC_CUSTOM_HEADERS",
                "CDECK_ROUTER",
                "ENABLE_TOOL_SEARCH",
                "CLAUDE_CODE_SUBAGENT_PROMPT_CACHE_TTL"
            ]
        );
    }

    #[test]
    fn a_worker_s_start_says_for_which_session_and_what_for_and_no_later_one_does() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_str().unwrap();
        let vars: Vars = [
            ("HOME", home),
            (SESSION, "s1"),
            (WHY, "claim check"),
            (AGENT, "Explore"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .into();
        let own = own(&vars, dir.path());
        let headers = |own: &Own| {
            let inject = routing_inject("http://127.0.0.1:1", "t", "work", own);
            inject.get("ANTHROPIC_CUSTOM_HEADERS").unwrap().to_owned()
        };
        let said = headers(&own);
        assert!(
            said.ends_with(
                "\nx-cdeck-session: s1\nx-cdeck-why: claim check\nx-cdeck-agent: Explore"
            ),
            "{said}"
        );
        let later = headers(&own.lasting());
        assert!(
            !later.contains("s1") && !later.contains("Explore"),
            "{later}"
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
        let own = super::own(&vars, dir.path());
        assert_eq!(own.headers, ["B: 2", "C: 3", "A: 1"]);
        assert_eq!(own.no_proxy, None);
    }

    #[test]
    fn a_subagent_s_window_is_kept_for_an_hour_unless_the_person_chose_a_time() {
        let asked = |settings: &str, var: Option<&str>| {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join(".claude")).unwrap();
            std::fs::write(dir.path().join(".claude/settings.json"), settings).unwrap();
            let mut vars: Vars = [("HOME".to_owned(), dir.path().display().to_string())].into();
            vars.extend(var.map(|name| (name.to_owned(), "5m".to_owned())));
            routing_inject("http://127.0.0.1:1", "t", "work", &own(&vars, dir.path()))
                .get(SUBAGENT_CACHE)
                .map(str::to_owned)
        };
        assert_eq!(asked("{}", None).as_deref(), Some("1h"));
        for (settings, var) in [
            ("{}", Some(SUBAGENT_CACHE)),
            ("{}", Some(SHORT_CACHE)),
            (r#"{"subagentPromptCacheTtl":"5m"}"#, None),
            (r#"{"env":{"FORCE_PROMPT_CACHING_5M":"1"}}"#, None),
        ] {
            assert_eq!(asked(settings, var), None, "{settings} {var:?}");
        }
    }

    #[test]
    fn a_proxy_is_not_asked_for_the_router() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".claude")).unwrap();
        std::fs::write(
            dir.path().join(".claude/settings.json"),
            r#"{"env":{"HTTPS_PROXY":"http://proxy:8080"}}"#,
        )
        .unwrap();
        let vars: Vars = [
            ("HOME", dir.path().to_str().unwrap_or_default()),
            ("NO_PROXY", "intranet"),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
        let own = super::own(&vars, dir.path());
        let inject = routing_inject("http://127.0.0.1:1", "t", "work", &own);
        for name in ["no_proxy", "NO_PROXY"] {
            assert_eq!(inject.get(name), Some("intranet,127.0.0.1"));
        }
    }

    fn fake_router(body: &'static str) -> u16 {
        let (base, _) = crate::model::testkit::http_server(move |_| {
            crate::model::testkit::Answer::status(200, body)
        });
        base.rsplit(':').next().unwrap().parse().unwrap()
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

    /// On Windows `ensure` would install a task of the real account's.
    #[cfg(unix)]
    #[test]
    fn routing_is_off_without_a_route_table_and_ensure_gives_up_quietly() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let folder = dir.path().to_string_lossy();
        let env = Env::from_pairs([("HOME", &*folder)]);
        assert!(!routing_on(&home));
        assert!(maybe_route(&home, &Vars::new(), dir.path(), false, "work").is_none());
        assert!(ensure_router(&home, &env, Duration::from_millis(10)).is_none());
    }
}
