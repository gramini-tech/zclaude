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
        &json!({ "name": "ml", "provider": "vllm", "url": "http://ml.lan:8003/", "model": { "id": "q", "contextWindow": 1000, "tools": false }, "equivalent": "sonnet" }),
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
    assert_eq!(work.get("account"), Some(&json!("signed out")));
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
        work.starts_with("work    anthropic signed out") && work.ends_with("shares history"),
        "{work}"
    );
    let ml_line = text.lines().find(|l| l.starts_with("ml")).unwrap();
    assert!(
        ml_line.contains("over the internet model server")
            && ml_line.ends_with("load balancing only · q as sonnet (1000 tokens, no tools)"),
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
        json!({ "name": "x", "provider": "openai" }),
    );
    assert!(
        reply
            .unwrap_err()
            .message
            .contains("--provider does not accept")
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
        "case folds on this filesystem"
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
    assert_eq!(
        acme.dir().unwrap(),
        made.get("dir").unwrap().as_str().unwrap()
    );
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
        config_dir: made.get("dir").unwrap().as_str().unwrap().to_owned(),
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
    assert!(std::path::Path::new(made.get("dir").unwrap().as_str().unwrap()).exists());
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
    assert!(!std::path::Path::new(made.get("dir").unwrap().as_str().unwrap()).exists());
    assert!(registry(&scratch).get("busy").is_none());
}

#[test]
fn changing_what_a_profile_shares_goes_through_the_patch() {
    let scratch = Scratch::new();
    crate::accounts::test_support::rich_default(&scratch);
    let made = add(&scratch, "p", "anthropic", &json!({}));
    let dir = made.get("dir").unwrap().as_str().unwrap().to_owned();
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
        &json!({ "name": "spark", "provider": "vllm", "url": "http://spark.lan:8000", "model": { "id": "q", "contextWindow": 131_072, "tools": true }, "equivalent": "sonnet" }),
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
    assert_eq!(patched["kind"], json!("anthropic"));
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
