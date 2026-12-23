//! Tests of `routing`.

use super::*;

fn at(n: u64, extra: &Value) -> Value {
    let mut row = json!({ "at": n, "tier": "T3", "status": 200, "kind": "zai", "via": "glm.a", "model": "glm-x", "ms": 100, "attempts": 1 });
    for (k, v) in extra.as_object().into_iter().flatten() {
        row[k] = v.clone();
    }
    row
}

#[test]
fn the_defaults_validate_and_a_broken_table_names_every_problem() {
    let mut table = RouteTable::default();
    assert_eq!(validate(&table, &[]), []);
    table.routes.retain(|(t, _)| *t != Tier::T5);
    table.routes.push((
        Tier::T3,
        vec!["alternates".into(), "alternates".into(), "ghost".into()],
    ));
    let paths: Vec<String> = validate(&table, &[]).into_iter().map(|p| p.path).collect();
    assert!(paths.contains(&"routes.T5".to_owned()));
    assert!(paths.contains(&"routes.T3.to[2]".to_owned()));
    assert!(
        paths.iter().filter(|p| *p == "routes.T3.to").count() >= 1,
        "{paths:?}"
    );
    let mut unknown_profile = RouteTable::default();
    unknown_profile.targets.push((
        "mine".into(),
        Target::Anthropic {
            profile: "gone".into(),
            model: None,
            model_key: true,
        },
    ));
    assert!(
        validate(&unknown_profile, &["work".into()])
            .iter()
            .any(|p| p.path == "targets.mine.profile")
    );
    assert!(
        validate(&unknown_profile, &[]).is_empty(),
        "with no profiles registered a name cannot be checked"
    );
}

#[test]
fn a_tier_with_one_candidate_is_pinned_and_a_missing_target_is_said() {
    let table = RouteTable::default();
    let (targets, pinned, detail) = candidates_for(&table, Tier::T2);
    assert_eq!(targets.len(), 1);
    assert!(pinned && detail.is_none());
    let (targets, pinned, _) = candidates_for(&table, Tier::T3);
    assert_eq!((targets.len(), pinned), (2, false));
    let mut broken = RouteTable::default();
    broken
        .routes
        .iter_mut()
        .find(|(t, _)| *t == Tier::T2)
        .unwrap()
        .1 = vec!["session".into(), "gone".into()];
    assert_eq!(
        candidates_for(&broken, Tier::T2).2.as_deref(),
        Some("gone no longer exists")
    );
}

#[test]
fn serving_reads_answered_requests_in_the_window_only() {
    let now = 1_000_000;
    let entries = vec![
        at(now - 400_000, &json!({"account": "old"})),
        at(
            now - 20_000,
            &json!({"kind": "anthropic", "account": "work", "session": "play"}),
        ),
        at(
            now - 10_000,
            &json!({"kind": "anthropic", "account": "work2", "session": "play"}),
        ),
        at(
            now - 5_000,
            &json!({"status": 429, "kind": "anthropic", "account": "full", "session": "x"}),
        ),
        at(now - 4_000, &json!({"kind": null, "account": "legacy"})),
        at(now - 3_000, &json!({})),
    ];
    let view = serving(&entries, now);
    assert_eq!(
        view.pointer("/accounts/0/account"),
        Some(&json!("work2")),
        "the latest per session"
    );
    assert_eq!(
        view.pointer("/accounts")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(view.pointer("/models/0/via"), Some(&json!("glm.a")));
}

#[test]
fn summarises_per_tier_answerer_and_model() {
    let entries = vec![
        at(
            1,
            &json!({"usage": {"input": 10, "output": 2, "cacheRead": 5}}),
        ),
        at(2, &json!({"status": 500, "attempts": 2})),
        at(
            3,
            &json!({"tier": "T2", "via": null, "target": "session", "model": null}),
        ),
    ];
    let summary = summarise(&entries);
    assert_eq!(summary["requests"], 3);
    assert_eq!(summary["failed"], 1);
    assert_eq!(summary["rows"][0]["tier"], "T2", "tiers in order");
    assert_eq!(summary["rows"][1]["requests"], 2);
    assert_eq!(summary["rows"][1]["moved"], 1);
    assert_eq!(summary["rows"][1]["cacheRead"], 5);
    assert_eq!(summary["answeredBy"], json!(["session", "glm.a"]));
}

#[test]
fn writes_refuse_a_bad_table_and_change_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path());
    let error = set_route(&home, "T3", &["ghost".into()]).unwrap_err();
    assert!(
        error.message.contains("there is no target named \"ghost\""),
        "{}",
        error.message
    );
    assert!(!home.route_table().exists(), "nothing was written");
    assert!(set_route(&home, "weird", &["session".into()]).is_err());
    set_route(&home, "T3", &["alternates".into()]).unwrap();
    assert_eq!(
        RouteTable::load(&home.route_table()).table.route(Tier::T3),
        ["alternates"]
    );
    let on = turn_on(&home, true).unwrap();
    assert!(on.enabled);
    assert_eq!(
        RouteTable::load(&home.route_table()).table.anthropic,
        AnthropicMode::Balanced
    );
    turn_off(&home).unwrap();
    let after = RouteTable::load(&home.route_table()).table;
    assert!(!after.enabled);
    assert_eq!(
        after.anthropic,
        AnthropicMode::Balanced,
        "off keeps the mode for the next on"
    );
    assert_eq!(
        init_config(&home, false).unwrap(),
        (false, Some("it already exists"))
    );
    assert_eq!(init_config(&home, true).unwrap(), (true, None));
}

#[test]
fn groups_tiers_that_go_the_same_way() {
    let routes = json!({
        "T1": {"to": ["own login"]}, "T2": {"to": ["own login"]},
        "T3": {"to": ["alternates", "own login"]}, "T4": {"to": ["alternates", "own login"]},
        "T5": {"to": ["alternates", "own login"]},
    });
    assert_eq!(
        chains(&routes),
        vec![
            ("own login".to_owned(), vec!["T1".to_owned(), "T2".into()]),
            (
                "alternates then own login".to_owned(),
                vec!["T3".to_owned(), "T4".into(), "T5".into()]
            ),
        ]
    );
}

#[test]
fn reads_the_ledger_tail_in_time_order() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path());
    let path = ledger::ledger_path(home.root());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let rows: Vec<String> = [5_u64, 1, 9]
        .iter()
        .map(|n| at(*n, &json!({})).to_string())
        .collect();
    std::fs::write(&path, format!("{}\n{{torn\n", rows.join("\n"))).unwrap();
    let ats: Vec<u64> = recent_entries(&home, 2)
        .iter()
        .filter_map(|e| e["at"].as_u64())
        .collect();
    assert_eq!(ats, [5, 9], "torn line skipped, old row excluded, sorted");
}

/// The daemon's health is asked over a plain connection: its 200 is read, anything else is none.
#[test]
fn health_is_read_from_a_daemon_that_says_ok_and_from_nothing_else() {
    use crate::model::testkit::{Answer, http_server};
    let port = |base: &str| base.rsplit(':').next().unwrap().parse::<u16>().unwrap();
    let ask = |status: u16, body: &'static str| {
        let (base, _seen) = http_server(move |_| Answer::status(status, body));
        health(port(&base))
    };
    assert_eq!(
        ask(200, r#"{"ok":true,"served":3}"#).unwrap()["served"],
        json!(3)
    );
    assert_eq!(ask(200, r#"{"ok":false}"#), None);
    assert_eq!(ask(200, "hello"), None, "another program's port");
    assert_eq!(ask(503, r#"{"ok":true}"#), None);
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    assert_eq!(health(port), None, "nobody there");
}

#[test]
fn a_servers_answer_stands_for_a_while_and_is_asked_once() {
    use crate::model::testkit::{Answer, http_server};
    let (base, seen) = http_server(|_| Answer::status(200, "{}"));
    let url = format!("{base}/v1/models");
    assert!(probe_up(&url) && probe_up(&url) && probe_up(&url));
    assert_eq!(seen.lock().unwrap().len(), 1);
}
