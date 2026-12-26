//! The API end to end on a scratch home: adding, listing, showing, renaming,
//! changing what is shared, and the refusals that protect a login or a live session.

use crate::model::registry::Registry;
use serde_json::{Value, json};

use crate::accounts::test_support::{Scratch, add, call, put};

fn row_of<'a>(rows: &'a [Value], name: &str) -> &'a Value {
    rows.iter()
        .find(|r| r.get("name").and_then(Value::as_str) == Some(name))
        .unwrap()
}

fn registry(scratch: &Scratch) -> Registry {
    Registry::read(&scratch.home.registry(), std::path::Path::new("/")).0
}

#[test]
fn the_listing_carries_what_node_prints_and_the_extension_reads() {
    let scratch = Scratch::new();
    add(
        &scratch,
        "Work",
        "anthropic",
        &json!({ "share": "history" }),
    );
    add(&scratch, "zai", "zai", &json!({}));
    let mut reg = registry(&scratch);
    reg.put(
        &json!({ "name": "ml", "provider": "local", "url": "http://ml.lan:8003/", "model": { "id": "q", "contextWindow": 1000, "tools": false }, "equivalent": "sonnet" }),
        "2026-12-20T09:00:00.000Z",
        std::path::Path::new("/"),
        None,
    )
    .unwrap();
    crate::accounts::create::save_registry(&scratch.home, &reg).unwrap();
    let (reply, _) = call(&scratch, "GET", "profiles", json!({}));
    let rows = reply.unwrap().as_array().unwrap().clone();
    let names: Vec<&str> = rows
        .iter()
        .map(|r| r.get("name").unwrap().as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["claude", "ml", "work", "zai"],
        "the default login first, then by name"
    );
    let first = rows.first().unwrap();
    assert_eq!(first.get("builtin"), Some(&json!(true)));
    assert_eq!(first.get("accountKey"), Some(&json!("slot:claude")));
    assert_eq!(
        first.get("signedIn"),
        Some(&json!(false)),
        "a scratch home has no login"
    );
    assert_eq!(first.get("account"), Some(&json!("not signed in")));
    assert_eq!(first.get("sameAccountAs"), Some(&json!([])));
    let work = row_of(&rows, "work");
    assert_eq!(
        work.get("share"),
        Some(&json!({ "config": false, "history": true }))
    );
    assert_eq!(
        work.get("binding").unwrap().get("state"),
        Some(&json!("unbound"))
    );
    assert_eq!(
        work["account"],
        crate::router::locks::sign_in_here(&scratch.home, "work")
    );
    assert!(
        work.get("accountKey")
            .unwrap()
            .as_str()
            .unwrap()
            .starts_with("slot:work")
    );
    let ml = row_of(&rows, "ml");
    assert_eq!(ml.get("primary"), Some(&json!(false)));
    assert_eq!(ml.get("local"), Some(&json!(false)));
    assert_eq!(
        ml.get("account"),
        Some(&json!("over the internet model server"))
    );
    let zai = row_of(&rows, "zai");
    assert_eq!(
        zai.get("identity"),
        Some(&json!(null)),
        "a Z.ai profile is a key, not an account"
    );
    assert_eq!(
        zai.get("account"),
        Some(&json!("z.ai coding plan, no key stored"))
    );
    assert!(
        zai.get("accountKey")
            .unwrap()
            .as_str()
            .unwrap()
            .starts_with("zai:")
    );
    let text = crate::accounts::list::print_json_string(&rows);
    assert!(
        text.starts_with("claude  default   not signed in    "),
        "{text}"
    );
    let work = text.lines().find(|l| l.starts_with("work")).unwrap();
    assert!(
        work.starts_with("work    anthropic sign in on this machine: `cdeck account login work`")
            && work.ends_with("shares history"),
        "{work}"
    );
    let ml_line = text.lines().find(|l| l.starts_with("ml")).unwrap();
    assert!(
        ml_line.contains("over the internet model server")
            && ml_line.ends_with("load balancing only · q as T3 (1000 tokens, no tools)"),
        "{ml_line}"
    );
}

#[test]
fn add_refuses_a_reserved_or_taken_name_and_a_bad_provider() {
    let scratch = Scratch::new();
    let (reply, _) = call(
        &scratch,
        "POST",
        "profiles",
        json!({ "name": "use", "provider": "anthropic" }),
    );
    let error = reply.unwrap_err();
    assert!(
        error.message == "\"use\" is reserved."
            && error.hint.unwrap().starts_with("Reserved names:")
    );
    let (reply, _) = call(
        &scratch,
        "POST",
        "profiles",
        json!({ "name": "x", "provider": "nobody" }),
    );
    assert!(
        reply
            .unwrap_err()
            .message
            .contains("No provider is called \"nobody\"")
    );
    let (reply, _) = call(
        &scratch,
        "POST",
        "profiles",
        json!({ "name": "Work", "provider": "anthropic" }),
    );
    assert!(reply.is_ok());
    let (reply, _) = call(
        &scratch,
        "POST",
        "profiles",
        json!({ "name": "work", "provider": "anthropic" }),
    );
    assert!(
        reply.unwrap_err().message == "A profile named \"work\" already exists.",
        "a name is one name on every machine that shares it"
    );
}

#[test]
fn rename_keeps_the_directory_and_names_the_routes_that_went_stale() {
    let scratch = Scratch::new();
    let made = add(&scratch, "work", "anthropic", &json!({}));
    put(
        &scratch.home.route_table(),
        "{\n  \"version\": 2,\n  \"version\": 2,
  \"targets\": {\n    \"me\": { \"kind\": \"anthropic\", \"profile\": \"work\" },\n    \"other\": { \"kind\": \"anthropic\", \"profile\": \"x\" }\n  }\n}\n",
    );
    let (reply, events) = call(&scratch, "PATCH", "profiles/work", json!({ "to": "acme" }));
    let done = reply.unwrap();
    assert_eq!(done.get("renamed"), Some(&json!(true)));
    assert_eq!(done.get("routes"), Some(&json!(["target \"me\""])));
    assert_eq!(events.first().unwrap().get("name"), Some(&json!("acme")));
    let registry = registry(&scratch);
    let acme = registry.get("acme").unwrap();
    assert_eq!(acme.dir().unwrap(), made["login"]["dir"].as_str().unwrap());
    assert!(registry.get("work").is_none());
    let (same, _) = call(&scratch, "PATCH", "profiles/acme", json!({ "to": "acme" }));
    assert_eq!(same.unwrap().get("renamed"), Some(&json!(false)));
    let (taken, _) = call(&scratch, "PATCH", "profiles/acme", json!({ "to": "use" }));
    assert!(taken.unwrap_err().message.contains("reserved"));
}

#[test]
fn a_profile_with_a_live_session_is_not_removed_without_force() {
    let scratch = Scratch::new();
    let made = add(&scratch, "busy", "anthropic", &json!({}));
    let record = crate::model::sessions::SessionRecord {
        id: "s1".into(),
        host: "h".into(),
        started_at_ms: 1,
        profile: "busy".into(),
        account: None,
        account_key: None,
        config_dir: made["login"]["dir"].as_str().unwrap().to_owned(),
        cwd: "/".into(),
        routed: false,
        pid: std::process::id(),
        start_token: None,
    };
    record.write(&scratch.home).unwrap();
    let (reply, _) = call(&scratch, "DELETE", "profiles/busy", json!({}));
    let error = reply.unwrap_err();
    assert_eq!(error.kind, crate::model::api::ErrorKind::Conflict);
    assert!(
        error
            .message
            .starts_with("\"busy\" has 1 session running (pid "),
        "{}",
        error.message
    );
    assert!(error.hint.unwrap().starts_with("Quit it first"));
    assert!(std::path::Path::new(made["login"]["dir"].as_str().unwrap()).exists());
    let (reply, _) = call(
        &scratch,
        "DELETE",
        "profiles/busy",
        json!({ "force": true }),
    );
    let done = reply.unwrap();
    assert!(
        done.get("root")
            .unwrap()
            .as_str()
            .unwrap()
            .ends_with("/profiles/busy")
    );
    assert!(!std::path::Path::new(made["login"]["dir"].as_str().unwrap()).exists());
    assert!(registry(&scratch).get("busy").is_none());
}

#[test]
fn changing_what_a_profile_shares_goes_through_the_patch() {
    let scratch = Scratch::new();
    crate::accounts::test_support::rich_default(&scratch);
    let made = add(&scratch, "p", "anthropic", &json!({}));
    let dir = made["login"]["dir"].as_str().unwrap().to_owned();
    assert!(
        std::path::Path::new(&dir)
            .join("skills")
            .read_link()
            .is_ok()
    );
    let (reply, _) = call(
        &scratch,
        "PATCH",
        "profiles/p",
        json!({ "share": { "config": false, "history": false } }),
    );
    let change = reply.unwrap().get("share").cloned().unwrap();
    assert_ne!(
        change.get("madePrivate").unwrap().as_array().unwrap().len(),
        0,
        "settings became private"
    );
    assert!(
        std::path::Path::new(&dir).join("skills").is_dir()
            && std::path::Path::new(&dir)
                .join("skills")
                .read_link()
                .is_err()
    );
    assert_eq!(
        registry(&scratch).get("p").unwrap().share(),
        Some((false, false))
    );
    let (reply, _) = call(&scratch, "PATCH", "profiles/p", json!({ "share": "all" }));
    let change = reply.unwrap().get("share").cloned().unwrap();
    let archived = change.get("archived").unwrap();
    assert!(
        archived
            .get("dir")
            .unwrap()
            .as_str()
            .unwrap()
            .replace('\\', "/")
            .contains("private-archive/")
    );
    assert!(
        std::path::Path::new(&dir)
            .join("skills")
            .read_link()
            .is_ok()
    );
    assert_eq!(
        registry(&scratch).get("p").unwrap().share(),
        Some((true, true))
    );
}

#[test]
fn a_missing_profile_is_named_with_the_ones_that_exist() {
    let scratch = Scratch::new();
    add(&scratch, "work", "anthropic", &json!({}));
    let (reply, _) = call(&scratch, "GET", "profiles/nope", json!({}));
    let error = reply.unwrap_err();
    assert_eq!(error.message, "There is no profile named \"nope\".");
    assert_eq!(error.hint.as_deref(), Some("Known profiles: work."));
    assert!(
        crate::accounts::api::api(
            &crate::model::api::Ctx {
                home: &scratch.home,
                env: &scratch.env,
                emit: &|_| {}
            },
            &crate::model::api::Call::new("GET", "usage", Value::Null)
        )
        .is_none(),
        "another area's path is left to it"
    );
}

/// Two Anthropic profiles and a local model server, none with a role.
fn roles_scratch() -> Scratch {
    let scratch = Scratch::new();
    add(&scratch, "main", "anthropic", &json!({}));
    add(&scratch, "scout", "anthropic", &json!({}));
    let mut reg = registry(&scratch);
    reg.put(
        &json!({ "name": "spark", "provider": "local", "url": "http://spark.lan:8000", "model": { "id": "q", "contextWindow": 131_072, "tools": true }, "equivalent": "sonnet" }),
        "2026-12-21T09:00:00.000Z",
        std::path::Path::new("/"),
        None,
    )
    .unwrap();
    crate::accounts::create::save_registry(&scratch.home, &reg).unwrap();
    scratch
}

#[test]
fn roles_round_trip_through_the_api() {
    let scratch = roles_scratch();
    let (before, _) = call(&scratch, "GET", "roles", json!(null));
    let before = before.unwrap();
    assert_eq!(before["inUse"], json!(false), "nothing assigned yet");
    assert_eq!(before["mode"], json!("balance"));
    assert_eq!(before["agents"]["Explore"], json!("researcher"));

    let (patched, events) = call(
        &scratch,
        "PATCH",
        "profiles/scout",
        json!({ "roles": ["researcher", "coding"] }),
    );
    let patched = patched.unwrap();
    assert_eq!(patched["roles"], json!(["researcher", "coding"]));
    assert_eq!(patched["provider"], json!("anthropic"));
    assert!(events.contains(&json!({ "kind": "roles" })));
    let (refused, _) = call(
        &scratch,
        "PATCH",
        "profiles/spark",
        json!({ "roles": ["master"] }),
    );
    assert!(
        refused
            .unwrap_err()
            .message
            .contains("never runs a main session"),
        "a local model server is never a master"
    );
    let (bad, _) = call(
        &scratch,
        "PATCH",
        "profiles/scout",
        json!({ "roles": ["imagen"] }),
    );
    assert!(bad.is_err(), "imagen was dropped (owner, 21 Dec)");

    let (put, _) = call(
        &scratch,
        "PUT",
        "roles",
        json!({
            "mode": "failover",
            "agents": { "docs-writer": "documentation" },
            "chain": ["main"],
            "profiles": { "main": ["master"], "spark": "researcher" }
        }),
    );
    let put = put.unwrap();
    assert_eq!(put["mode"], json!("failover"));
    assert_eq!(put["inUse"], json!(true));
    assert_eq!(put["ownAgents"], json!({ "docs-writer": "documentation" }));
    assert_eq!(put["chain"], json!(["main"]));
    let (again, _) = call(&scratch, "GET", "roles", json!(null));
    assert_eq!(
        again.unwrap(),
        put,
        "what PUT answered is what GET reads back"
    );
    let reg = registry(&scratch);
    assert_eq!(
        reg.get("spark").unwrap().roles,
        [crate::model::roles::Role::Researcher]
    );
    let (unknown, _) = call(
        &scratch,
        "PUT",
        "roles",
        json!({ "profiles": { "ghost": ["coding"] } }),
    );
    assert!(unknown.is_err());
    let (wrong_mode, _) = call(&scratch, "PUT", "roles", json!({ "mode": "round-robin" }));
    assert!(wrong_mode.is_err());
    let (dropped, _) = call(
        &scratch,
        "PUT",
        "roles",
        json!({ "agents": { "docs-writer": null } }),
    );
    assert_eq!(dropped.unwrap()["ownAgents"], json!({}));
    let (cleared, _) = call(
        &scratch,
        "PATCH",
        "profiles/scout",
        json!({ "roles": null }),
    );
    assert_eq!(cleared.unwrap()["roles"], json!([]));
}

#[test]
fn roles_show_in_list_show_and_the_cli_text() {
    let scratch = roles_scratch();
    let (put, _) = call(
        &scratch,
        "PUT",
        "roles",
        json!({ "mode": "failover", "profiles": { "main": ["master"], "scout": "researcher,coding", "spark": ["researcher"] } }),
    );
    put.unwrap();
    let (rows, _) = call(&scratch, "GET", "profiles", json!(null));
    let rows = rows.unwrap().as_array().unwrap().clone();
    assert_eq!(
        row_of(&rows, "scout")["roles"],
        json!(["researcher", "coding"])
    );
    assert_eq!(row_of(&rows, "main")["roles"], json!(["master"]));
    let listed = crate::accounts::list::print_json_string(&rows);
    assert!(
        listed.contains("roles researcher, coding"),
        "account list shows them: {listed}"
    );
    let (shown, _) = call(&scratch, "GET", "profiles/spark", json!(null));
    assert_eq!(shown.unwrap()["roles"], json!(["researcher"]));

    let (now, _) = call(&scratch, "GET", "roles", json!(null));
    let text = crate::accounts::roles::print_string(&now.unwrap());
    assert!(text.contains("failover"), "{text}");
    assert!(
        text.contains("scout") && text.contains("researcher, coding"),
        "{text}"
    );
    assert!(text.contains("Explore \u{2192} researcher"), "{text}");
}

#[test]
fn the_roles_command_line_is_parsed_into_api_calls() {
    let parse = |line: &str| {
        let argv: Vec<String> = line.split(' ').map(str::to_owned).collect();
        crate::model::cli::parse(&argv).unwrap()
    };
    let parsed = parse("account roles scout researcher,coding");
    assert_eq!(parsed.command, "account");
    assert_eq!(parsed.args, ["roles", "scout", "researcher,coding"]);
    let parsed = parse("account roles mode failover --json");
    assert_eq!(parsed.args, ["roles", "mode", "failover"]);
    assert!(parsed.flag("json"));
}

mod lock {
    use super::*;
    use crate::model::registry::Lock;

    fn status(scratch: &Scratch, name: &str) -> Value {
        let (reply, _) = call(scratch, "GET", &format!("profiles/{name}"), json!({}));
        reply.unwrap().get("locked").cloned().unwrap()
    }

    /// A scratch login has no credential, so an unlocked one reads as a signed-out account.
    fn source(scratch: &Scratch, name: &str) -> Value {
        status(scratch, name)["source"].clone()
    }

    #[test]
    fn locking_answers_with_its_end_and_reason_announces_and_shows_on_the_rows() {
        let scratch = Scratch::new();
        add(&scratch, "work", "anthropic", &json!({}));
        assert_eq!(source(&scratch, "work"), "auth");
        let before = crate::model::time::now_ms();
        let (reply, events) = call(
            &scratch,
            "POST",
            "profiles/work/lock",
            json!({ "forMs": 7_200_000, "why": "  claude desktop  " }),
        );
        let reply = reply.unwrap();
        assert_eq!(reply["name"], "work");
        assert_eq!(reply["locked"], true);
        assert_eq!(reply["why"], "claude desktop");
        let until = reply["until"].as_i64().unwrap();
        assert!(
            (before + 7_200_000..=before + 7_210_000).contains(&until),
            "{until}"
        );
        assert_eq!(events, [json!({ "kind": "profiles", "lock": "work" })]);
        let stored = registry(&scratch)
            .get("work")
            .unwrap()
            .lock
            .clone()
            .unwrap();
        assert_eq!(stored.why.as_deref(), Some("claude desktop"));
        assert_eq!(
            crate::model::time::whole_ms(stored.until_ms().unwrap()),
            u64::try_from(until).unwrap()
        );
        let shown = status(&scratch, "work");
        assert_eq!(shown["source"], "manual");
        assert_eq!(shown["until"], until);
        assert_eq!(shown["why"], "claude desktop");
        let (list, _) = call(&scratch, "GET", "profiles", json!({}));
        let rows = list.unwrap().as_array().unwrap().clone();
        assert_eq!(row_of(&rows, "work")["locked"]["source"], "manual");
        assert_eq!(
            row_of(&rows, "claude").get("locked"),
            None,
            "the default login is not a profile"
        );
    }

    #[test]
    fn unlocking_answers_announces_and_clears_the_record() {
        let scratch = Scratch::new();
        add(&scratch, "work", "anthropic", &json!({}));
        call(&scratch, "POST", "profiles/work/lock", json!({}))
            .0
            .unwrap();
        let (locked, _) = call(&scratch, "GET", "profiles/work", json!({}));
        let locked = locked.unwrap()["locked"].clone();
        assert_eq!(locked["until"], Value::Null, "no length: until unlocked");
        let (reply, events) = call(&scratch, "DELETE", "profiles/work/lock", Value::Null);
        assert_eq!(reply.unwrap(), json!({ "name": "work", "locked": false }));
        assert_eq!(events, [json!({ "kind": "profiles", "lock": "work" })]);
        assert_eq!(registry(&scratch).get("work").unwrap().lock, None);
        assert_eq!(
            source(&scratch, "work"),
            "auth",
            "back to what its login says"
        );
        let (again, _) = call(&scratch, "DELETE", "profiles/work/lock", Value::Null);
        assert_eq!(
            again.unwrap()["locked"],
            false,
            "unlocking an unlocked profile is fine"
        );
    }

    #[test]
    fn an_unknown_profile_and_a_bad_length_are_refused() {
        let scratch = Scratch::new();
        add(&scratch, "work", "anthropic", &json!({}));
        for (method, body) in [("POST", json!({})), ("DELETE", Value::Null)] {
            let (reply, events) = call(&scratch, method, "profiles/nope/lock", body);
            let error = reply.unwrap_err();
            assert_eq!(error.kind, crate::model::api::ErrorKind::NotFound);
            assert_eq!(events.len(), 0);
        }
        for bad in [json!(0), json!(-5), json!("2h"), json!(1.5)] {
            let (reply, _) = call(
                &scratch,
                "POST",
                "profiles/work/lock",
                json!({ "forMs": bad }),
            );
            assert_eq!(
                reply.unwrap_err().kind,
                crate::model::api::ErrorKind::Invalid
            );
        }
        assert_eq!(registry(&scratch).get("work").unwrap().lock, None);
    }

    #[test]
    fn a_z_ai_or_local_profile_locks_too() {
        let scratch = Scratch::new();
        add(&scratch, "glm", "zai", &json!({}));
        let mut reg = registry(&scratch);
        reg.put(
            &json!({ "name": "ml", "provider": "local", "url": "http://ml.lan:8003", "model": { "id": "q", "contextWindow": 1000, "tools": false }, "equivalent": "sonnet" }),
            "2026-12-20T09:00:00.000Z",
            std::path::Path::new("/"),
            None,
        )
        .unwrap();
        crate::accounts::create::save_registry(&scratch.home, &reg).unwrap();
        for name in ["glm", "ml"] {
            let (reply, _) = call(
                &scratch,
                "POST",
                &format!("profiles/{name}/lock"),
                json!({ "forMs": 60_000 }),
            );
            assert_eq!(reply.unwrap()["locked"], true, "{name}");
            assert_eq!(status(&scratch, name)["source"], "manual", "{name}");
        }
    }

    #[test]
    fn a_lock_that_has_ended_is_not_shown_as_one() {
        let scratch = Scratch::new();
        add(&scratch, "work", "anthropic", &json!({}));
        let mut reg = registry(&scratch);
        reg.set_lock(
            "work",
            Some(Lock {
                until: Some("2020-01-01T00:00:00.000Z".into()),
                why: Some("old".into()),
            }),
        );
        crate::accounts::create::save_registry(&scratch.home, &reg).unwrap();
        assert_eq!(
            source(&scratch, "work"),
            "auth",
            "the lock lapsed; the login's own state shows"
        );
    }

    #[test]
    fn a_signed_out_profile_reads_as_an_auth_lock_until_a_hand_lock_names_it() {
        let scratch = Scratch::new();
        add(&scratch, "work", "anthropic", &json!({}));
        assert_eq!(status(&scratch, "work")["source"], "auth");
        assert_eq!(
            status(&scratch, "work")["why"],
            "sign in on this machine: `cdeck account login work` or the console's sign-in"
        );
        call(
            &scratch,
            "POST",
            "profiles/work/lock",
            json!({ "why": "swap" }),
        )
        .0
        .unwrap();
        assert_eq!(status(&scratch, "work")["source"], "manual");
    }

    #[test]
    fn a_synced_record_sets_and_lifts_a_lock() {
        let scratch = Scratch::new();
        add(&scratch, "work", "anthropic", &json!({}));
        let given = json!({ "until": "2999-01-01T00:00:00.000Z", "why": "from the studio" });
        let (reply, events) = call(
            &scratch,
            "PUT",
            "profiles/work/record",
            json!({ "lock": given }),
        );
        reply.unwrap();
        assert_eq!(events, [json!({ "kind": "profiles", "name": "work" })]);
        assert_eq!(
            registry(&scratch)
                .get("work")
                .unwrap()
                .lock
                .as_ref()
                .unwrap()
                .why
                .as_deref(),
            Some("from the studio")
        );
        assert_eq!(source(&scratch, "work"), "manual");
        call(&scratch, "PUT", "profiles/work/record", json!({}))
            .0
            .unwrap();
        assert_eq!(registry(&scratch).get("work").unwrap().lock, None);
    }
}

#[test]
fn a_key_account_says_how_it_is_paid_for_before_anything_is_kept() {
    let scratch = Scratch::new();
    let add = |limits: Value| {
        let body = json!({ "name": "lake", "provider": "databricks", "apiKey": "dapi-not-a-real-key", "asked": { "host": "dbc.example" }, "limits": limits });
        call(&scratch, "POST", "profiles", body).0
    };
    for unsaid in [Value::Null, json!({}), json!({ "plan": "metered" })] {
        let error = add(unsaid.clone()).unwrap_err();
        assert!(
            error.message.contains("plan") || error.message.contains("dailyBudgetUsd"),
            "{unsaid}: {}",
            error.message
        );
    }
    let (listed, _) = call(&scratch, "GET", "profiles", Value::Null);
    assert!(!listed.unwrap().to_string().contains("lake"));
    let made = add(json!({ "plan": "metered", "dailyBudgetUsd": 5 })).unwrap();
    assert_eq!(made["profile"]["name"], "lake");
    assert!(
        !made.to_string().contains("not-a-real"),
        "the key is never said back: {made}"
    );
}

#[test]
fn a_harness_is_set_shown_and_refused_where_it_could_not_run() {
    let scratch = roles_scratch();
    let shown = |name: &str| {
        let (reply, _) = call(&scratch, "GET", &format!("profiles/{name}"), json!(null));
        reply.unwrap()["runs"].clone()
    };
    let (set, events) = call(
        &scratch,
        "PUT",
        "profiles/main/harness",
        json!({ "harness": "native" }),
    );
    assert_eq!(set.unwrap(), json!({ "name": "main", "harness": "native" }));
    assert_eq!(events, [json!({ "kind": "profiles", "name": "main" })]);
    assert_eq!(
        shown("main"),
        json!({ "on": "native", "can": ["claude-code", "native"] })
    );
    let (rows, _) = call(&scratch, "GET", "profiles", json!(null));
    let rows = rows.unwrap().as_array().unwrap().clone();
    assert_eq!(row_of(&rows, "main")["harness"], "native");
    assert_eq!(
        row_of(&rows, "scout").get("harness"),
        None,
        "none was chosen"
    );
    // It outlives what else is changed of the account.
    let (patched, _) = call(
        &scratch,
        "PATCH",
        "profiles/main",
        json!({ "roles": ["coding"] }),
    );
    patched.unwrap();
    assert_eq!(shown("main")["on"], "native");

    assert_eq!(shown("spark"), json!({ "on": "native", "can": ["native"] }));
    for (name, harness) in [
        ("spark", "claude-code"),
        ("main", "nothing-like-it"),
        ("main", "agy"),
    ] {
        let path = format!("profiles/{name}/harness");
        let (refused, events) = call(&scratch, "PUT", &path, json!({ "harness": harness }));
        assert!(refused.is_err(), "{name} on {harness}");
        assert_eq!(events, Vec::<Value>::new());
    }
    let (cleared, _) = call(
        &scratch,
        "PUT",
        "profiles/main/harness",
        json!({ "harness": null }),
    );
    cleared.unwrap();
    assert_eq!(shown("main")["on"], "claude-code");
    assert_eq!(registry(&scratch).get("main").unwrap().harness, None);
}

#[test]
fn a_synced_record_leaves_what_is_this_machines_own() {
    let scratch = Scratch::new();
    add(&scratch, "work", "anthropic", &json!({}));
    let mut reg = registry(&scratch);
    reg.patch(
        "work",
        &json!({ "roles": ["orchestrator"], "account": { "email": "a@b.c" } }),
    )
    .unwrap();
    crate::accounts::create::save_registry(&scratch.home, &reg).unwrap();
    let before = registry(&scratch).get("work").unwrap().clone();
    let record = json!({
        "provider": "anthropic", "label": "Work", "roles": ["research"],
        "login": { "dir": "/elsewhere", "share": { "config": true, "history": true }, "account": null },
    });
    call(&scratch, "PUT", "profiles/work/record", record)
        .0
        .unwrap();
    let after = registry(&scratch).get("work").unwrap().clone();
    assert_eq!(after.label.as_deref(), Some("Work"));
    assert_eq!(after.roles, before.roles);
    assert_eq!(after.login, before.login);
    for (name, body) in [("work", json!([])), ("nobody", json!({}))] {
        let path = format!("profiles/{name}/record");
        assert!(call(&scratch, "PUT", &path, body).0.is_err());
    }
}

#[test]
fn a_profile_that_could_not_be_made_leaves_nothing_behind() {
    let scratch = Scratch::new();
    let shared = std::path::PathBuf::from(crate::accounts::paths::default_config_dir(
        &scratch.home,
        &scratch.env,
    ));
    // A file where the shared setup's folder belongs: nothing can be linked to it.
    std::fs::create_dir_all(shared.parent().unwrap()).unwrap();
    std::fs::write(&shared, "").unwrap();
    let new = json!({ "name": "work", "provider": "anthropic" });
    assert!(call(&scratch, "POST", "profiles", new.clone()).0.is_err());
    let root = scratch.home.root().join("profiles");
    assert!(!root.join("work").exists());
    std::fs::remove_file(&shared).unwrap();
    call(&scratch, "POST", "profiles", new).0.unwrap();
    assert!(root.join("work").exists());
    assert!(!root.join("work-2").exists());
}
