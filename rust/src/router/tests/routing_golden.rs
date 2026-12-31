//! The ordered target list per request class and per subagent type, for a fixed machine of
//! today's shape: five Anthropic accounts with windows (one locked, one penalised, one with a
//! model-scoped window nearly full), a Z.ai profile, and a local server standing in for haiku
//! work, with and without roles, sticky and balanced. Recorded from the code before the
//! routing vocabulary moved to tiers (`goldens/router/routing-order.txt`); it must not change
//! except where the commit that changes it says so.
//!
//! Re-record with `ZC_RECORD=1`.

use crate::accounts::oauth::claude;
use crate::accounts::oauth::login::Login;
use crate::accounts::oauth::store::signed_in;
use crate::accounts::store::{ApiKey, save_key};
use crate::accounts::test_support::identity;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::roles::Settings;
use crate::model::route_table::{AnthropicMode, RouteTable};
use crate::model::tiers::Tier;
use crate::router::machine::Machine;
use crate::router::select::{Ask, Penalties, Picker};

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/goldens/router/routing-order.txt"
);

fn hours(from: f64, h: f64) -> f64 {
    from + h * 3_600_000.0
}

/// (name, rate-limit tier, assigned roles, lock).
const ACCOUNTS: [(&str, &str, &[&str], bool); 5] = [
    ("a1", "default_claude_max_20x", &["master"], false),
    ("a2", "default_claude_max_5x", &["master"], false),
    ("a3", "default_claude_pro", &["coding"], false),
    ("a4", "default_claude_pro", &["researcher"], false),
    ("a5", "default_claude_pro", &[], true),
];

/// A Z.ai account that is signed in, as the registry holds it.
fn glm_with_a_key(dir: &std::path::Path) -> serde_json::Value {
    let home = dir.join("glm/home");
    std::fs::create_dir_all(&home).unwrap();
    save_key(&Home::at(dir), "glm", &ApiKey::made_up("made-up-key")).unwrap();
    serde_json::json!({ "name": "glm", "provider": "zai", "login": { "dir": home.to_str() } })
}

/// The login of the Claude account `name`.
fn login(name: &str, tier: &str, now: f64) -> Login {
    let kept = serde_json::json!({ "claudeAiOauth": {
        "accessToken": format!("tok-{name}"), "refreshToken": format!("ref-{name}"),
        "expiresAt": hours(now, 5.0), "refreshTokenExpiresAt": hours(now, 500.0),
        "scopes": ["user:inference", "user:profile"], "rateLimitTier": tier } });
    claude::from_claude_code(&kept.to_string(), Some(identity(name, "o"))).unwrap()
}

pub(super) fn machine(dir: &std::path::Path, roles: bool) -> Machine {
    let home = Home::at(dir);
    let now = crate::model::time::now_js();
    let mut profiles = serde_json::Map::new();
    for (name, tier, assigned, locked) in ACCOUNTS {
        let config = dir.join(name);
        std::fs::create_dir_all(&config).unwrap();
        signed_in(&home, name, &login(name, tier, now)).unwrap();
        let mut record = serde_json::json!({ "name": name, "provider": "anthropic",
            "login": { "dir": config.to_str() } });
        if roles && !assigned.is_empty() {
            record["roles"] = serde_json::json!(assigned);
        }
        if locked {
            record["lock"] = serde_json::json!({ "until": null, "why": "desktop" });
        }
        profiles.insert(name.into(), record);
    }
    let mut glm = glm_with_a_key(dir);
    let mut ml = serde_json::json!({ "name": "ml", "provider": "local",
        "server": { "url": "http://ml:8003", "network": "vpn",
                    "model": { "id": "qwen-local", "contextWindow": 131_072, "tools": true },
                    "standIn": "T4" } });
    if roles {
        glm["roles"] = serde_json::json!(["researcher"]);
        ml["roles"] = serde_json::json!(["documentation"]);
    }
    profiles.insert("glm".into(), glm);
    profiles.insert("ml".into(), ml);
    std::fs::write(
        home.registry(),
        serde_json::json!({ "version": 2, "profiles": profiles }).to_string(),
    )
    .unwrap();
    let window =
        |pct: f64, reset_h: f64| serde_json::json!({ "pct": pct, "resetsAt": hours(now, reset_h) });
    let usage = serde_json::json!({ "version": 2, "backoffUntil": 0, "buckets": {}, "claims": {},
        "accounts": {
            "slot:a1": { "state": "ok", "weekly": window(30.0, 60.0) },
            "slot:a2": { "state": "ok", "fiveHour": window(40.0, 2.0), "weekly": window(55.0, 30.0),
                "scoped": [{ "name": "opus", "pct": 97.0, "resetsAt": crate::model::time::iso_js(hours(now, 20.0)) }] },
            "slot:a3": { "state": "ok", "fiveHour": window(10.0, 4.0), "weekly": window(20.0, 100.0) },
            "slot:a4": { "state": "ok", "fiveHour": window(70.0, 1.0), "weekly": window(80.0, 10.0) },
            "slot:a5": { "state": "ok", "fiveHour": window(5.0, 3.0), "weekly": window(5.0, 50.0) },
            "zai:glm": { "state": "ok", "fiveHour": window(20.0, 3.0) },
        } });
    std::fs::write(home.usage(), usage.to_string()).unwrap();
    Machine::new(
        home,
        Env::from_pairs([("CDECK_NO_KEYCHAIN", "1")]),
        std::path::PathBuf::from("/"),
    )
}

/// The vocabulary the router speaks: what a request is classed as.
type Class = Tier;
pub(super) const REQUESTS: [(&str, Class); 5] = [
    ("fable", Tier::T1),
    ("opus", Tier::T2),
    ("sonnet", Tier::T3),
    ("haiku", Tier::T4),
    // A model id that is not a Claude family: the tier the table gives it, else T2.
    ("non-claude", Tier::T2),
];
pub(super) const PENALISED: Class = Tier::T3;

fn ask_of(
    klass: Class,
    session: Option<&'static str>,
    role: Option<crate::model::roles::Role>,
) -> Ask<'static> {
    Ask {
        tier: klass,
        session_profile: session,
        native: false,
        wanted: None,
        needs_tools: true,
        prompt_tokens: 1000,
        max_tokens: 4096,
        role,
        body: None,
    }
}

pub(super) fn class_named(label: &str) -> Class {
    REQUESTS.iter().find(|(l, _)| *l == label).unwrap().1
}

/// One scenario's lines: every request class, then each subagent type at the classes it asks.
fn lines(
    name: &str,
    roles: bool,
    mode: AnthropicMode,
    session: Option<&'static str>,
) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let machine = machine(dir.path(), roles);
    let snapshot = machine.snapshot();
    let table = RouteTable {
        anthropic: mode,
        ..RouteTable::default()
    };
    let settings = Settings::default();
    let now_ms = crate::model::time::now_ms().unsigned_abs();
    let order = |label: String, ask: Ask<'_>| {
        let mut penalties = Penalties::default();
        penalties.penalise(
            "a3",
            Some(3_600_000),
            "golden",
            now_ms,
            Some(PENALISED),
            None,
        );
        let mut picker = Picker {
            table: &table,
            snapshot: &snapshot,
            penalties: &mut penalties,
            now_ms,
        };
        let targets: Vec<String> = picker
            .choose(&ask, &[], None)
            .iter()
            .map(|t| format!("{}:{}", t.kind(), t.key()))
            .collect();
        format!("{name} {label}: {}", targets.join(" "))
    };
    let mut out: Vec<String> = REQUESTS
        .iter()
        .map(|(label, klass)| order((*label).to_owned(), ask_of(*klass, session, None)))
        .collect();
    for (agent, at) in [
        ("Explore", "haiku"),
        ("Explore", "sonnet"),
        ("Plan", "sonnet"),
        ("general-purpose", "sonnet"),
        ("statusline-setup", "haiku"),
    ] {
        let role = Some(settings.role_of_agent(agent));
        out.push(order(
            format!("subagent {agent} @{at}"),
            ask_of(class_named(at), session, role),
        ));
    }
    out
}

#[test]
fn the_order_of_targets_is_the_recorded_one() {
    let mut all = Vec::new();
    all.extend(lines(
        "plain/sticky/a1",
        false,
        AnthropicMode::Sticky,
        Some("a1"),
    ));
    all.extend(lines(
        "plain/sticky/a3",
        false,
        AnthropicMode::Sticky,
        Some("a3"),
    ));
    all.extend(lines(
        "plain/balanced/a1",
        false,
        AnthropicMode::Balanced,
        Some("a1"),
    ));
    all.extend(lines(
        "roles/sticky/a1",
        true,
        AnthropicMode::Sticky,
        Some("a1"),
    ));
    all.extend(lines(
        "roles/sticky/a2",
        true,
        AnthropicMode::Sticky,
        Some("a2"),
    ));
    all.extend(lines(
        "roles/balanced/a1",
        true,
        AnthropicMode::Balanced,
        Some("a1"),
    ));
    let text = all.join("\n") + "\n";
    if std::env::var_os("ZC_RECORD").is_some() {
        std::fs::write(GOLDEN, &text).unwrap();
    }
    assert_eq!(text, std::fs::read_to_string(GOLDEN).unwrap());
}

const BASE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/goldens/router/routing-order.base.txt"
);

/// `routing-order.base.txt` is the same table recorded from the class-keyed code before the
/// move to tiers. Two kinds of row were meant to change and nothing else: a fable (T1)
/// request goes only to the session's own login or an extreme profile (never a ranked
/// account that is not extreme), and a request whose model is not a Claude family now has a
/// tier (its table tier, else T2) where it had no route at all.
#[test]
fn only_the_intended_rows_differ_from_the_class_keyed_base() {
    let base = std::fs::read_to_string(BASE).unwrap();
    let now = std::fs::read_to_string(GOLDEN).unwrap();
    assert_eq!(base.lines().count(), now.lines().count());
    let mut changed = 0;
    for (was, is) in base.lines().zip(now.lines()) {
        if was == is {
            continue;
        }
        changed += 1;
        let label = was.split(':').next().unwrap();
        assert!(
            label.ends_with(" fable") || label.ends_with(" non-claude"),
            "an unintended change: {was}\n  became {is}"
        );
        if label.ends_with(" fable") {
            assert!(
                is.ends_with(": session:session"),
                "no extreme profile here: {is}"
            );
        }
    }
    assert_eq!(
        changed, 11,
        "the rows that changed are the ones listed above"
    );
}

/// Which plan's program our own harness has to ask, by the session's account and the tier.
fn plan_of(session: Option<&'static str>, tier: Tier, is_left: bool) -> Option<String> {
    plan_without(&[], session, tier, is_left)
}

/// The same where the programs of some plans gave nothing.
fn plan_without(
    without: &[String],
    session: Option<&'static str>,
    tier: Tier,
    is_left: bool,
) -> Option<String> {
    let dir = tempfile::tempdir().unwrap();
    let machine = machine(dir.path(), false);
    let mut picker = Picker {
        table: &RouteTable::default(),
        snapshot: &machine.snapshot(),
        penalties: &mut Penalties::default(),
        now_ms: crate::model::time::now_ms().unsigned_abs(),
    };
    let ask = Ask {
        native: true,
        wanted: None,
        ..ask_of(tier, session, None)
    };
    let direct = picker.choose(&ask, &[], None);
    assert!(
        direct.iter().all(|t| !t.kind().contains("anthropic")),
        "a plan's login is never sent for our own harness: {direct:?}"
    );
    picker.plan_for_native(&ask, is_left, None, without)
}

#[test]
fn our_own_harness_asks_a_plans_program_for_its_session_or_when_nobody_else_is_left() {
    // The account it was started on, wherever it stands in the ranking.
    assert_eq!(plan_of(Some("a1"), Tier::T3, false).as_deref(), Some("a1"));
    assert_eq!(plan_of(Some("a4"), Tier::T3, false).as_deref(), Some("a4"));
    // Another provider's account serves by itself.
    assert_eq!(plan_of(Some("glm"), Tier::T2, false), None);
    // Nobody chose an account: the plan whose window ends in an hour goes before one with three left.
    assert_eq!(plan_of(None, Tier::T2, false).as_deref(), Some("a4"));
    // One that is locked is not used.
    assert_ne!(plan_of(Some("a5"), Tier::T3, true).as_deref(), Some("a5"));
    assert_eq!(plan_of(Some("a5"), Tier::T3, false), None);
    // Whoever else there is has refused.
    assert!(plan_of(None, Tier::T2, true).is_some());
    // The session that asks got nothing from the program of its own plan, and then from no plan's.
    let mut without = vec!["a1".to_owned()];
    while let Some(plan) = plan_without(&without, Some("a1"), Tier::T3, true) {
        assert!(!without.contains(&plan), "{plan} is named again");
        without.push(plan);
    }
    assert!(without.len() > 2, "{without:?}");
}
