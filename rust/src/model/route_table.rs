//! `router.json`: which account or provider answers each tier of work, read
//! and written as Node's router/config.js does. Reading never fails: anything
//! wrong is a warning and a default. Writing gives Node's exact bytes, because
//! sync, the CLI, the local page and the router all write this one file.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::model::js;
use crate::model::store::{self, Read};
use crate::model::tiers::Tier;

mod v2;

pub const CONFIG_VERSION: u64 = 3;
/// The version whose routes were keyed by Claude family word, converted on read by [`v2`].
const CLASS_KEYED_VERSION: u64 = 2;
/// Claude Code aborts a silent stream after 300 s; a hold past this is a request already given up on.
pub const MAX_HOLD_MS: f64 = 240_000.0;

/// Node's default `_readme`, which every write puts back (the loaded config never carries the file's own).
const README: &[&str] = &[
    "cdeck router \u{2014} which account or provider answers each tier of work.",
    "",
    "Tiers: T1 is fable, T2 opus, T3 sonnet, T4 haiku; T5 is below haiku. The default: the main agent (T1, T2)",
    "goes to Anthropic with your session's own login, passed through untouched. T3 and T4 work, which is what",
    "subagents and helpers ask for, goes to the alternates first: your own model servers (`cdeck account add",
    "<name> --provider local`), then each Z.ai profile's GLM model (latest for T3, latest:fast for T4 and",
    "below); and back to your own login when none of them can take the request (too large, needs tools they",
    "lack, or unreachable).",
    "",
    "targets: somewhere a request can go, named once and referenced by the routes below. Kinds: session",
    "(your session's own login), anthropic (a profile's login, read by cdeck; `profile: auto` is the",
    "account whose room runs out first), zai (a Z.ai profile, with a model selector) and alternates (every local",
    "model server that serves the tier, then every Z.ai profile).",
    "",
    "routes: one ordered list of targets per tier; the first that can take a request wins.",
    "",
    "anthropic: sticky (default) or balanced. Sticky keeps each session on its own account. Balanced spreads",
    "the session targets across all your Anthropic accounts by the room each has left, which means cdeck",
    "reads and injects their logins.",
    "",
    "hold: what to do when nothing in the chain can take the request. The ceiling is capped in code at",
    "240s, inside Claude Code's own 300s stream watchdog.",
];

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// The session's own login, passed through.
    Session,
    /// Every local server that serves the tier, then every Z.ai profile.
    Alternates,
    Zai {
        zai_profile: Option<String>,
        model: String,
    },
    /// A profile's login read by cdeck; `profile` is a name or `auto`.
    /// `model_key` says whether the record carries a `model` key at all:
    /// the built-in `any` does not, one read from the file does (`null` when unset).
    Anthropic {
        profile: String,
        model: Option<String>,
        model_key: bool,
    },
}

impl Target {
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Alternates => "alternates",
            Self::Zai { .. } => "zai",
            Self::Anthropic { .. } => "anthropic",
        }
    }

    /// Node's `readTarget` (config.js:126-140).
    fn read(name: &str, entry: &Value, warnings: &mut Vec<String>) -> Option<Self> {
        let text = |field: &str| {
            entry
                .get(field)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
        };
        match entry.get("kind").and_then(Value::as_str) {
            Some("session") => Some(Self::Session),
            Some("alternates") => Some(Self::Alternates),
            Some("zai") => Some(Self::Zai {
                zai_profile: text("zaiProfile"),
                model: text("model").unwrap_or_else(|| "latest".into()),
            }),
            Some("anthropic") => Some(Self::Anthropic {
                profile: text("profile").unwrap_or_else(|| "auto".into()),
                model: text("model"),
                model_key: true,
            }),
            _ => {
                warnings.push(format!(
                    "target \"{name}\" has no usable kind, so it was dropped."
                ));
                None
            }
        }
    }

    fn to_value(&self) -> Value {
        let opt = |v: &Option<String>| v.clone().map_or(Value::Null, Value::from);
        match self {
            Self::Session | Self::Alternates => json!({ "kind": self.kind() }),
            Self::Zai { zai_profile, model } => {
                json!({ "kind": "zai", "zaiProfile": opt(zai_profile), "model": model })
            }
            Self::Anthropic {
                profile,
                model,
                model_key,
            } => {
                let mut out = Map::new();
                out.insert("kind".into(), "anthropic".into());
                out.insert("profile".into(), profile.clone().into());
                if *model_key {
                    out.insert("model".into(), opt(model));
                }
                Value::Object(out)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnthropicMode {
    /// Each session stays on its own account.
    Sticky,
    /// The main agent is spread across all Anthropic accounts by room.
    Balanced,
}

/// The table with every default filled in, as Node's `loadRouterConfig` returns it.
/// Numbers stay `f64` because Node keeps a clamped fraction as it is.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteTable {
    pub enabled: bool,
    pub anthropic: AnthropicMode,
    pub port: f64,
    /// Defaults first in their order, then the file's own, as an object spread orders them.
    pub targets: Vec<(String, Target)>,
    /// One ordered list of target names per tier, T1 first.
    pub routes: Vec<(Tier, Vec<String>)>,
    pub affinity_enabled: bool,
    pub affinity_ttl_ms: f64,
    pub hold_enabled: bool,
    pub hold_ceiling_ms: f64,
    pub hold_poll_ms: f64,
    pub body_bytes: f64,
    pub upstream_timeout_ms: f64,
    pub burst_max_attempts: f64,
    pub burst_max_wait_ms: f64,
    pub burst_quota_threshold_ms: f64,
}

/// The daemon's port where none is written. Windows hands its own loopback address on to what
/// listens in its Linux subsystem, so a daemon in there has a port beside that of Windows.
const fn usual_port(is_in_wsl: bool) -> f64 {
    if is_in_wsl { 34_318.0 } else { 34_317.0 }
}

/// Whether this Linux is Windows' subsystem: its kernel says so (`6.18.58.1-microsoft-standard-WSL2`).
#[must_use]
pub fn is_in_wsl() -> bool {
    static IS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *IS.get_or_init(|| {
        cfg!(target_os = "linux")
            && std::fs::read_to_string("/proc/sys/kernel/osrelease")
                .is_ok_and(|kernel| kernel.contains("microsoft"))
    })
}

impl Default for RouteTable {
    fn default() -> Self {
        let route = |to: &[&str]| to.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        Self {
            enabled: false,
            anthropic: AnthropicMode::Sticky,
            port: usual_port(is_in_wsl()),
            targets: default_targets(),
            routes: vec![
                (Tier::T1, route(&["session"])),
                (Tier::T2, route(&["session"])),
                (Tier::T3, route(&["alternates", "session"])),
                (Tier::T4, route(&["alternates", "session"])),
                (Tier::T5, route(&["alternates", "session"])),
            ],
            affinity_enabled: true,
            affinity_ttl_ms: 300_000.0,
            hold_enabled: true,
            hold_ceiling_ms: 240_000.0,
            hold_poll_ms: 5000.0,
            body_bytes: 67_108_864.0,
            upstream_timeout_ms: 600_000.0,
            burst_max_attempts: 2.0,
            burst_max_wait_ms: 10_000.0,
            burst_quota_threshold_ms: 60_000.0,
        }
    }
}

fn default_targets() -> Vec<(String, Target)> {
    vec![
        ("session".into(), Target::Session),
        ("alternates".into(), Target::Alternates),
        (
            "any".into(),
            Target::Anthropic {
                profile: "auto".into(),
                model: None,
                model_key: false,
            },
        ),
    ]
}

/// What a read found.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub table: RouteTable,
    pub exists: bool,
    /// True when the file was read without a single warning (or is simply absent).
    pub ok: bool,
    pub warnings: Vec<String>,
}

const KNOWN_KEYS: [&str; 11] = [
    "_readme",
    "version",
    "enabled",
    "anthropic",
    "port",
    "targets",
    "routes",
    "affinity",
    "hold",
    "limits",
    "burst",
];

impl RouteTable {
    /// Node's `loadRouterConfig` (config.js:199-246): never fails, never blocks a launch.
    #[must_use]
    pub fn load(path: &Path) -> Loaded {
        let shown = path.display();
        let defaults = |exists: bool, ok: bool, warning: Option<String>| Loaded {
            table: Self::default(),
            exists,
            ok,
            warnings: warning.into_iter().collect(),
        };
        let mut raw = match store::read_json(path) {
            Read::Missing => return defaults(false, true, None),
            Read::Unreadable(why) => {
                return defaults(
                    true,
                    false,
                    Some(format!(
                        "{shown} is not valid JSON, so the built-in defaults are in use: {why}"
                    )),
                );
            }
            Read::Json(Value::Object(raw)) => raw,
            Read::Json(_) => {
                return defaults(
                    true,
                    false,
                    Some(format!(
                        "{shown} is not an object, so the built-in defaults are in use."
                    )),
                );
            }
        };
        let converted = version_is(&raw, CLASS_KEYED_VERSION);
        if converted {
            v2::convert(&mut raw);
        }
        if !(version_is(&raw, CONFIG_VERSION) || converted) {
            let found = match raw.get("version") {
                None | Some(Value::Null) => "none".to_owned(),
                Some(Value::String(s)) => s.clone(),
                Some(Value::Number(n)) => n.as_f64().map_or_else(|| n.to_string(), js_text),
                Some(other) => other.to_string(),
            };
            return defaults(
                true,
                false,
                Some(format!(
                    "{shown} is version {found}, not {CONFIG_VERSION}, so the built-in defaults are in use. `cdeck router config --init` writes a current one."
                )),
            );
        }
        let mut warnings = Vec::new();
        let mut targets = default_targets();
        for (name, entry) in raw
            .get("targets")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            if name.starts_with('_') {
                continue;
            }
            if let Some(target) = Target::read(name, entry, &mut warnings) {
                match targets.iter_mut().find(|(n, _)| n == name) {
                    Some(slot) => slot.1 = target,
                    None => targets.push((name.clone(), target)),
                }
            }
        }
        let mut table = Self {
            targets,
            ..Self::default()
        };
        read_routes(raw.get("routes"), &mut table, &mut warnings);
        for key in raw.keys().filter(|k| !KNOWN_KEYS.contains(&k.as_str())) {
            warnings.push(format!(
                "{key} is not a setting the router knows, so it was ignored."
            ));
        }
        table.enabled = raw.get("enabled") == Some(&Value::Bool(true));
        table.anthropic = match raw.get("anthropic").and_then(Value::as_str) {
            Some("balanced") => AnthropicMode::Balanced,
            _ => AnthropicMode::Sticky,
        };
        read_numbers(&raw, &mut table, &mut warnings);
        if converted && let Err(error) = store::write_json_atomic(path, &table.to_value(), 0o600) {
            tracing::warn!(%error, "the converted route table was not written back");
        }
        let ok = warnings.is_empty();
        Loaded {
            table,
            exists: true,
            ok,
            warnings,
        }
    }

    #[must_use]
    pub fn target(&self, name: &str) -> Option<&Target> {
        self.targets.iter().find(|(n, _)| n == name).map(|(_, t)| t)
    }

    #[must_use]
    pub fn route(&self, tier: Tier) -> &[String] {
        self.routes
            .iter()
            .find(|(t, _)| *t == tier)
            .map_or(&[], |(_, to)| to.as_slice())
    }

    /// The file as Node's `writeRouterConfig` writes a loaded table.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let targets: Map<String, Value> = self
            .targets
            .iter()
            .map(|(n, t)| (n.clone(), t.to_value()))
            .collect();
        let routes: Map<String, Value> = self
            .routes
            .iter()
            .map(|(t, to)| (t.as_str().to_owned(), json!({ "to": to })))
            .collect();
        let n = js::number_value;
        json!({
            "_readme": README,
            "version": CONFIG_VERSION,
            "enabled": self.enabled,
            "anthropic": match self.anthropic { AnthropicMode::Sticky => "sticky", AnthropicMode::Balanced => "balanced" },
            "port": n(self.port),
            "targets": targets,
            "routes": routes,
            "affinity": { "enabled": self.affinity_enabled, "ttlMs": n(self.affinity_ttl_ms) },
            "hold": { "enabled": self.hold_enabled, "ceilingMs": n(self.hold_ceiling_ms), "pollMs": n(self.hold_poll_ms) },
            "limits": { "bodyBytes": n(self.body_bytes), "upstreamTimeoutMs": n(self.upstream_timeout_ms) },
            "burst": {
                "maxAttempts": n(self.burst_max_attempts),
                "maxWaitMs": n(self.burst_max_wait_ms),
                "quotaThresholdMs": n(self.burst_quota_threshold_ms),
            },
        })
    }

    /// Write a table received whole (sync's value, Node's `writeRouterConfig`): `_readme`
    /// first, the default one when the value has none, then the rest as given.
    pub fn write_value(
        home: &crate::model::paths::Home,
        value: &Map<String, Value>,
    ) -> std::io::Result<()> {
        let readme = value
            .get("_readme")
            .cloned()
            .or_else(|| Self::default().to_value().get("_readme").cloned())
            .unwrap_or(Value::Null);
        let mut body = Map::new();
        body.insert("_readme".into(), readme);
        body.extend(
            value
                .iter()
                .filter(|(k, _)| *k != "_readme")
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        store::write_json_atomic(&home.route_table(), &Value::Object(body), 0o600)?;
        crate::model::launch::invalidate_launch_table(home)
    }

    /// Write the table (0600, atomic) and drop the launch table built from it, as Node does.
    pub fn write(&self, home: &crate::model::paths::Home) -> std::io::Result<()> {
        store::write_json_atomic(&home.route_table(), &self.to_value(), 0o600)?;
        crate::model::launch::invalidate_launch_table(home)
    }
}

/// `raw.version === n`: a JSON 3.0 is the number 3 in JavaScript too.
#[allow(clippy::float_cmp, clippy::cast_precision_loss)]
fn version_is(raw: &Map<String, Value>, version: u64) -> bool {
    raw.get("version").and_then(Value::as_f64) == Some(version as f64)
}

/// Node's `readNumbers`: every clamped numeric setting, with a warning per clamp.
fn read_numbers(raw: &Map<String, Value>, table: &mut RouteTable, warnings: &mut Vec<String>) {
    let mut num = |value: Option<&Value>, min: f64, max: f64, fallback: f64, key: &str| {
        bounded(value, min, max, fallback, key, warnings)
    };
    let block = |name: &str| raw.get(name);
    let field = |name: &str, f: &str| block(name).and_then(|b| b.get(f));
    let d = RouteTable::default();
    table.port = num(raw.get("port"), 1024.0, 65_535.0, d.port, "port");
    table.affinity_enabled = field("affinity", "enabled") != Some(&Value::Bool(false));
    table.affinity_ttl_ms = num(
        field("affinity", "ttlMs"),
        0.0,
        3_600_000.0,
        d.affinity_ttl_ms,
        "affinity.ttlMs",
    );
    table.hold_enabled = field("hold", "enabled") != Some(&Value::Bool(false));
    table.hold_ceiling_ms = num(
        field("hold", "ceilingMs"),
        0.0,
        MAX_HOLD_MS,
        d.hold_ceiling_ms,
        "hold.ceilingMs",
    );
    table.hold_poll_ms = num(
        field("hold", "pollMs"),
        500.0,
        60_000.0,
        d.hold_poll_ms,
        "hold.pollMs",
    );
    table.body_bytes = num(
        field("limits", "bodyBytes"),
        1_048_576.0,
        536_870_912.0,
        d.body_bytes,
        "limits.bodyBytes",
    );
    table.upstream_timeout_ms = num(
        field("limits", "upstreamTimeoutMs"),
        10_000.0,
        3_600_000.0,
        d.upstream_timeout_ms,
        "limits.upstreamTimeoutMs",
    );
    table.burst_max_attempts = num(
        field("burst", "maxAttempts"),
        0.0,
        5.0,
        d.burst_max_attempts,
        "burst.maxAttempts",
    );
    table.burst_max_wait_ms = num(
        field("burst", "maxWaitMs"),
        0.0,
        60_000.0,
        d.burst_max_wait_ms,
        "burst.maxWaitMs",
    );
    table.burst_quota_threshold_ms = num(
        field("burst", "quotaThresholdMs"),
        1000.0,
        600_000.0,
        d.burst_quota_threshold_ms,
        "burst.quotaThresholdMs",
    );
}

/// Node's `readRoutes` (config.js:153-176), keyed by tier.
fn read_routes(raw: Option<&Value>, table: &mut RouteTable, warnings: &mut Vec<String>) {
    for tier in Tier::ALL {
        let Some(listed) = raw
            .and_then(|r| r.get(tier.as_str()))
            .and_then(|r| r.get("to"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        let mut kept = Vec::new();
        for name in listed.iter().filter_map(Value::as_str) {
            if table.target(name).is_some() {
                kept.push(name.to_owned());
            } else {
                warnings.push(format!(
                    "route \"{tier}\" names target \"{name}\", which does not exist."
                ));
            }
        }
        if kept.is_empty() {
            warnings.push(format!(
                "route \"{tier}\" has no usable target left, so the default is used."
            ));
        } else if let Some(slot) = table.routes.iter_mut().find(|(t, _)| *t == tier) {
            slot.1 = kept;
        }
    }
    for key in raw
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(Map::keys)
    {
        if !key.starts_with('_') && Tier::parse(key).is_none_or(|t| t.as_str() != key) {
            warnings.push(format!(
                "\"{key}\" is not a tier cdeck routes (T1 to T5), so it was ignored."
            ));
        }
    }
}

/// Node's `bounded`: `Number(value)`, the default when not finite, else clamped with a warning.
fn bounded(
    value: Option<&Value>,
    min: f64,
    max: f64,
    fallback: f64,
    key: &str,
    warnings: &mut Vec<String>,
) -> f64 {
    // `undefined` (a missing key) is NaN in JavaScript, unlike `null`.
    let Some(number) = value.and_then(js::number).filter(|n| n.is_finite()) else {
        return fallback;
    };
    let clamped = number.clamp(min, max);
    if (clamped - number).abs() > 0.0 {
        warnings.push(format!(
            "{key} was {}; using {}.",
            js_text(number),
            js_text(clamped)
        ));
    }
    clamped
}

/// A number as JavaScript prints it in a template string.
fn js_text(n: f64) -> String {
    match js::number_value(n) {
        Value::Number(n) => n.to_string(),
        _ => n.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// Each case: the input file, the written file after load + write, and the verdict. The
    /// outputs were version 0.6.7's until the routes were keyed by tier
    /// (version 3); they are re-recorded with `ZC_RECORD=1` and read over against Node's: the
    /// route keys, the version and the `_readme` wording are what changed.
    fn case(name: &str) -> (Option<&'static str>, &'static str, Value) {
        macro_rules! golden {
            ($n:literal) => {
                (
                    include_str!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/goldens/model/router/",
                        $n,
                        ".out.json"
                    )),
                    include_str!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/goldens/model/router/",
                        $n,
                        ".result.json"
                    )),
                )
            };
        }
        let (input, (out, result)) = match name {
            "custom" => (
                Some(include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/goldens/model/router/custom.in.json"
                ))),
                golden!("custom"),
            ),
            "v2-custom" => (
                Some(include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/goldens/model/router/v2-custom.in.json"
                ))),
                golden!("custom"),
            ),
            "old" => (
                Some(include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/goldens/model/router/old.in.json"
                ))),
                golden!("old"),
            ),
            "broken" => (
                Some(include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/goldens/model/router/broken.in.json"
                ))),
                golden!("broken"),
            ),
            "array" => (
                Some(include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/goldens/model/router/array.in.json"
                ))),
                golden!("array"),
            ),
            _ => (None, golden!("missing")),
        };
        (input, out, serde_json::from_str(result).unwrap())
    }

    #[test]
    fn the_daemon_in_windows_subsystem_has_a_port_beside_that_of_windows() {
        assert!((usual_port(false) - 34_317.0).abs() < f64::EPSILON);
        assert!((usual_port(true) - 34_318.0).abs() < f64::EPSILON);
    }

    #[test]
    fn reads_and_rewrites_every_case_as_node_does() {
        for name in ["custom", "v2-custom", "old", "broken", "array", "missing"] {
            let dir = tempfile::tempdir().unwrap();
            let home = crate::model::paths::Home::at(dir.path());
            let (input, node_out, node) = case(name);
            if let Some(input) = input {
                std::fs::write(home.route_table(), input).unwrap();
            }
            let loaded = RouteTable::load(&home.route_table());
            assert_eq!(Value::Bool(loaded.exists), node["exists"], "{name}: exists");
            assert_eq!(Value::Bool(loaded.ok), node["ok"], "{name}: ok");
            let shown = home.route_table().display().to_string();
            let ours: Vec<String> = loaded
                .warnings
                .iter()
                .map(|w| w.replace(&shown, "<path>"))
                .collect();
            let theirs: Vec<&str> = node["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .collect();
            assert_eq!(ours.len(), theirs.len(), "{name}: {ours:?}");
            for (a, b) in ours.iter().zip(&theirs) {
                // The parser's own words after the colon differ between V8 and serde.
                let prefix = "<path> is not valid JSON, so the built-in defaults are in use: ";
                if b.starts_with(prefix) {
                    assert!(a.starts_with(prefix), "{name}: {a}");
                } else {
                    assert_eq!(a, b, "{name}");
                }
            }
            loaded.table.write(&home).unwrap();
            let written = std::fs::read_to_string(home.route_table()).unwrap();
            if std::env::var_os("ZC_RECORD").is_some() && name != "v2-custom" {
                std::fs::write(
                    concat!(env!("CARGO_MANIFEST_DIR"), "/goldens/model/router/").to_owned()
                        + name
                        + ".out.json",
                    &written,
                )
                .unwrap();
            }
            assert_eq!(written, node_out, "{name}: bytes");
        }
    }

    /// Today's `router.json` on mbp and mini: version 2, routes keyed by class word.
    const TODAYS_FILE: &str = r#"{
      "version": 2, "enabled": true, "anthropic": "sticky", "port": 34317,
      "targets": { "glm": { "kind": "zai", "zaiProfile": null, "model": "latest" } },
      "routes": {
        "fable":   { "to": ["session"] },
        "opus":    { "to": ["session"] },
        "sonnet":  { "to": ["glm", "alternates", "session"] },
        "haiku":   { "to": ["alternates", "session"] },
        "unknown": { "to": ["alternates"] }
      }
    }"#;

    #[test]
    fn a_class_keyed_file_converts_on_read_is_written_back_and_reads_the_same_after() {
        let dir = tempfile::tempdir().unwrap();
        let home = crate::model::paths::Home::at(dir.path());
        std::fs::write(home.route_table(), TODAYS_FILE).unwrap();
        let loaded = RouteTable::load(&home.route_table());
        assert!(loaded.ok, "{:?}", loaded.warnings);
        let route = |t| loaded.table.route(t).to_vec();
        assert_eq!(route(Tier::T1), ["session"]);
        assert_eq!(
            route(Tier::T2),
            ["session"],
            "opus wins over `unknown`, which also meant T2"
        );
        assert_eq!(route(Tier::T3), ["glm", "alternates", "session"]);
        assert_eq!(route(Tier::T4), ["alternates", "session"]);
        assert_eq!(
            route(Tier::T5),
            ["alternates", "session"],
            "no class word meant T5: the default"
        );
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(home.route_table()).unwrap()).unwrap();
        assert_eq!(written["version"], CONFIG_VERSION);
        let keys: Vec<&String> = written["routes"].as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            ["T1", "T2", "T3", "T4", "T5"],
            "no class word is left in the file"
        );
        let again = RouteTable::load(&home.route_table());
        assert_eq!(
            again.table.routes, loaded.table.routes,
            "the written file reads as the converted one"
        );
        assert!(again.ok);
    }

    #[test]
    fn an_unknown_route_alone_becomes_the_t2_route() {
        let dir = tempfile::tempdir().unwrap();
        let home = crate::model::paths::Home::at(dir.path());
        std::fs::write(
            home.route_table(),
            r#"{ "version": 2, "routes": { "unknown": { "to": ["alternates", "session"] }, "weird": { "to": ["session"] } } }"#,
        )
        .unwrap();
        let loaded = RouteTable::load(&home.route_table());
        assert_eq!(loaded.table.route(Tier::T2), ["alternates", "session"]);
        assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
        assert!(loaded.warnings[0].contains("\"weird\""));
    }
}
