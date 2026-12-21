//! The API calls and the model catalogue: what a client of the daemon gets
//! for each call of this area, against a scratch home and a local models server.

use std::path::PathBuf;
use std::sync::Mutex;

use crate::model::api::{Call, Ctx, ErrorKind};
use crate::model::env::Env;
use crate::model::route_table::RouteTable;
use serde_json::{Value, json};

use crate::service::api::api;
use crate::service::keychain::fake::Memory;
use crate::service::lineage::Machine;
use crate::service::models::{Lister, Source, Sources};
use crate::service::testkit::{Fake, Scratch, answer, closed_port_url, login};

fn call(
    scratch: &Scratch,
    method: &str,
    path: &str,
    body: Value,
) -> (Option<crate::model::api::Reply>, Vec<Value>) {
    let events = Mutex::new(Vec::new());
    let emit = |event: Value| events.lock().unwrap().push(event);
    let env = Env::from_pairs([("HOME", scratch.dir.path().to_str().unwrap())]);
    let ctx = Ctx {
        home: &scratch.home,
        env: &env,
        emit: &emit,
    };
    let reply = api(&ctx, &Call::new(method, path, body));
    (reply, events.into_inner().unwrap())
}

#[test]
fn router_on_and_off_switch_routing_in_the_table_and_announce_it() {
    let scratch = Scratch::new(&["work"]);
    let (reply, events) = call(&scratch, "POST", "router/on", json!({"balanced": true}));
    let reply = reply.unwrap().unwrap();
    assert_eq!(reply["enabled"], true);
    assert_eq!(reply["anthropic"], "balanced");
    assert_eq!(events, [json!({"kind": "router", "enabled": true})]);
    let table = RouteTable::load(&scratch.home.route_table()).table;
    assert!(table.enabled);
    let (status, _) = call(&scratch, "GET", "router", Value::Null);
    let status = status.unwrap().unwrap();
    assert_eq!(status["enabled"], true);
    assert_eq!(
        status["running"],
        Value::Null,
        "no daemon on a scratch home"
    );
    assert_eq!(status["risk"]["balanced"].as_array().map(Vec::len), Some(4));
    assert_eq!(status["routes"]["opus"]["pinned"], true);
    assert_eq!(
        status["routes"]["sonnet"]["to"],
        json!(["alternates", "your accounts (balanced)"])
    );
    let (off, events) = call(&scratch, "POST", "router/off", Value::Null);
    assert_eq!(off.unwrap().unwrap()["enabled"], false);
    assert_eq!(events, [json!({"kind": "router", "enabled": false})]);
    assert!(!RouteTable::load(&scratch.home.route_table()).table.enabled);
}

#[test]
fn a_context_window_is_set_by_hand_cleared_and_announced() {
    let scratch = Scratch::new(&["work"]);
    let put = |body: Value| call(&scratch, "PUT", "router/models/context", body);
    for bad in [
        json!({"contextWindow": 100_000}),
        json!({"id": "glm-5.3", "contextWindow": 5}),
        json!({"id": "glm-5.3", "contextWindow": "1M"}),
    ] {
        let (reply, events) = put(bad.clone());
        assert_eq!(
            reply.unwrap().unwrap_err().kind,
            ErrorKind::Invalid,
            "{bad}"
        );
        assert_eq!(events, Vec::<Value>::new());
    }
    let (reply, events) = put(json!({"id": "GLM-5.3[1m]", "contextWindow": 500_000}));
    assert_eq!(
        reply.unwrap().unwrap(),
        json!({"id": "glm-5.3", "contextWindow": 500_000})
    );
    assert_eq!(events, [json!({"kind": "router", "models": "GLM-5.3[1m]"})]);
    let known = crate::service::models::known_context_windows(&scratch.home);
    assert_eq!(known.get("glm-5.3"), Some(&500_000));
    let (cleared, _) = put(json!({"id": "glm-5.3", "contextWindow": null}));
    assert!(cleared.unwrap().is_ok());
    assert!(crate::service::models::known_context_windows(&scratch.home).is_empty());
}

#[test]
fn a_bad_route_is_refused_with_every_problem_and_changes_nothing() {
    let scratch = Scratch::new(&["work"]);
    let (reply, events) = call(
        &scratch,
        "PUT",
        "router/routes",
        json!({"class": "sonnet", "to": ["ghost", "ghost"]}),
    );
    let error = reply.unwrap().unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    assert!(
        error.message.contains("there is no target named \"ghost\""),
        "{}",
        error.message
    );
    assert!(error.message.contains("listed twice"), "{}", error.message);
    assert!(events.is_empty() && !scratch.home.route_table().exists());
    let (no_class, _) = call(&scratch, "PUT", "router/routes", json!({"to": ["session"]}));
    assert_eq!(no_class.unwrap().unwrap_err().kind, ErrorKind::Invalid);
    let (empty, _) = call(
        &scratch,
        "PUT",
        "router/routes",
        json!({"class": "opus", "to": []}),
    );
    assert!(empty.unwrap().is_err());
    let (ok, events) = call(
        &scratch,
        "PUT",
        "router/routes",
        json!({"class": "sonnet", "to": ["alternates"]}),
    );
    assert_eq!(ok.unwrap().unwrap()["to"], json!(["alternates"]));
    assert_eq!(events.len(), 1);
}

#[test]
fn the_log_is_the_ledger_newest_first_or_summed() {
    let scratch = Scratch::new(&[]);
    let path = crate::router::ledger::ledger_path(scratch.home.root());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let rows: Vec<String> = (1..=3)
        .map(|n| json!({"at": n, "klass": "haiku", "target": "alternates", "via": "glm.a", "status": 200, "ms": 10, "model": "m"}).to_string())
        .collect();
    std::fs::write(&path, rows.join("\n") + "\n").unwrap();
    let (log, _) = call(&scratch, "GET", "router/log", Value::Null);
    let log = log.unwrap().unwrap();
    assert_eq!(log["entries"][0]["at"], 3);
    let mut summary_call = Call::new("GET", "router/log", Value::Null);
    summary_call.query = vec![("summary".into(), "1".into())];
    let env = Env::default();
    let ctx = Ctx {
        home: &scratch.home,
        env: &env,
        emit: &|_| {},
    };
    let summary = api(&ctx, &summary_call).unwrap().unwrap();
    assert_eq!(summary["requests"], 3);
    assert_eq!(summary["rows"][0]["answeredBy"], "glm.a");
}

#[test]
fn paths_of_other_areas_are_not_answered_and_a_wrong_method_is_refused() {
    let scratch = Scratch::new(&[]);
    for path in [
        "profiles",
        "use",
        "sync",
        "self",
        "setup/shims",
        "setup/editor",
        "routerx",
    ] {
        assert!(
            call(&scratch, "GET", path, Value::Null).0.is_none(),
            "{path}"
        );
    }
    assert_eq!(
        call(&scratch, "DELETE", "router", Value::Null)
            .0
            .unwrap()
            .unwrap_err()
            .kind,
        ErrorKind::Invalid
    );
    assert_eq!(
        call(&scratch, "GET", "setup/services/nonesuch", Value::Null)
            .0
            .unwrap()
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );
}

#[test]
fn the_daemon_does_not_reload_or_remove_its_own_service() {
    let scratch = Scratch::new(&[]);
    let (reply, _) = call(&scratch, "DELETE", "setup/services", Value::Null);
    let error = reply.unwrap().unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert!(error.hint.unwrap().contains("in a terminal"));
}

#[test]
fn renewal_is_not_scheduled_with_nobody_to_keep_alive_unless_forced() {
    let scratch = Scratch::new(&[]);
    let (reply, events) = call(&scratch, "POST", "setup/renewal", json!({}));
    assert_eq!(
        reply.unwrap().unwrap(),
        json!({"installed": false, "skipped": "no-profiles"})
    );
    assert_eq!(events.len(), 0);
}

#[test]
fn the_config_is_read_and_initialised_without_overwriting_a_file() {
    let scratch = Scratch::new(&[]);
    let (read, _) = call(&scratch, "GET", "router/config", Value::Null);
    let read = read.unwrap().unwrap();
    assert_eq!(read["exists"], false);
    assert_eq!(read["config"]["version"], 2);
    let (init, events) = call(&scratch, "POST", "router/config", json!({}));
    assert_eq!(init.unwrap().unwrap()["written"], true);
    assert_eq!(events.len(), 1);
    let (again, _) = call(&scratch, "POST", "router/config", json!({}));
    let again = again.unwrap().unwrap();
    assert_eq!(
        (again["written"].clone(), again["reason"].clone()),
        (json!(false), json!("it already exists"))
    );
    let (forced, _) = call(&scratch, "POST", "router/config", json!({"force": true}));
    assert_eq!(forced.unwrap().unwrap()["written"], true);
}

// --------------------------------------------------------------- the catalogue

struct Bed {
    scratch: Scratch,
    keychain: Memory,
    env: Env,
}

impl Bed {
    fn new(token_expires_at: u64) -> Self {
        let scratch = Scratch::new(&["work"]);
        let keychain = Memory::default();
        keychain
            .items
            .borrow_mut()
            .insert(scratch.service("work"), login("tok", "r", token_expires_at));
        let env = Env::from_pairs([
            ("HOME", scratch.dir.path().to_str().unwrap()),
            ("USER", "tester"),
        ]);
        Self {
            scratch,
            keychain,
            env,
        }
    }

    fn list(
        &self,
        anthropic: &str,
        zai: Option<&str>,
        now_ms: f64,
        force: bool,
    ) -> Vec<crate::service::models::Catalogue> {
        let ps = |_: &[&str]| Some(String::new());
        let machine = Machine {
            home: &self.scratch.home,
            env: &self.env,
            keychain: &self.keychain,
            ps: &ps,
            token_url: "http://unused.invalid",
            cwd: PathBuf::from("/"),
        };
        Lister {
            home: &self.scratch.home,
            machine: &machine,
            sources: Sources {
                anthropic_url: anthropic,
                zai_url: zai.unwrap_or("http://unused.invalid").to_owned(),
                zai_docs_url: zai.map_or_else(
                    || "http://unused.invalid".to_owned(),
                    |base| format!("{}/docs/overview.md", base.trim_end_matches("/models")),
                ),
                zai_key: zai.map(|_| "zai-key".to_owned()),
            },
            now_ms,
        }
        .list_all(force)
    }
}

fn anthropic_listing() -> Value {
    json!({"data": [
        {"id": "model-old", "display_name": "Old", "created_at": "2025-01-01T00:00:00Z", "max_input_tokens": 200_000},
        {"id": "model-new-haiku", "display_name": "New Haiku", "created_at": "2026-06-01T00:00:00Z"},
        {"display_name": "no id"},
    ]})
}

#[test]
fn the_catalogue_asks_with_a_login_token_caches_for_six_hours_and_never_refreshes() {
    let bed = Bed::new(2_000_000_000_000);
    let anthropic = Fake::start(vec![answer(200, &anthropic_listing())]);
    let zai = Fake::start(vec![answer(
        200,
        &json!({"data": [{"id": "glm-4.5"}, {"id": "glm-5.3-flash"}, {"id": "glm-5.3"}]}),
    )]);
    let now = 1_000_000_000_000.0;
    let first = bed.list(&anthropic.url, Some(&zai.url), now, false);
    assert_eq!(first[0].source, Source::Live);
    assert_eq!(
        first[0]
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["model-new-haiku", "model-old"]
    );
    assert!(first[0].models[0].fast && first[0].models[1].context_window == Some(200_000.0));
    assert_eq!(
        first[1]
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["glm-5.3", "glm-5.3-flash", "glm-4.5"]
    );
    assert!(
        bed.keychain.writes.borrow().is_empty(),
        "listing models never writes a login"
    );
    let cached = bed.list(&anthropic.url, Some(&zai.url), now + 3_600_000.0, false);
    assert_eq!(cached[0].source, Source::Cached);
    assert_eq!(anthropic.calls(), 1, "an hour later the cache answers");
    bed.list(&anthropic.url, Some(&zai.url), now + 3_600_000.0, true);
    assert_eq!(anthropic.calls(), 2, "--force asks again");
    bed.list(
        &anthropic.url,
        Some(&zai.url),
        now + 7.0 * 3_600_000.0,
        false,
    );
    assert_eq!(anthropic.calls(), 3, "past six hours it asks again");
    let on_disk: Value = serde_json::from_str(
        &std::fs::read_to_string(bed.scratch.home.root().join("models.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(on_disk["version"], 1);
    assert_eq!(on_disk["providers"]["anthropic"]["source"], "live");
}

#[test]
fn z_ai_models_get_the_published_window_and_a_window_set_by_hand_wins() {
    let bed = Bed::new(2_000_000_000_000);
    let anthropic = Fake::start(vec![answer(200, &anthropic_listing())]);
    let page = "| Model | Strength | Context |\n|---|---|---|\n| GLM-5.3 | coding | 1M |\n| GLM-4.5 | older | 128K |\n";
    let zai = Fake::start(vec![
        answer(
            200,
            &json!({"data": [{"id": "glm-5.3"}, {"id": "glm-4.5"}, {"id": "glm-x"}]}),
        ),
        crate::model::testkit::Answer::status(200, page),
    ]);
    let home = &bed.scratch.home;
    let listed = bed.list(&anthropic.url, Some(&zai.url), 1.0, false);
    let window = |list: &[crate::service::models::Catalogue], id: &str| {
        list[1]
            .models
            .iter()
            .find(|m| m.id == id)
            .map(|m| (m.context_window, m.context_from.clone()))
            .unwrap()
    };
    assert_eq!(
        window(&listed, "glm-5.3"),
        (Some(1_000_000.0), Some("published".into()))
    );
    assert_eq!(
        window(&listed, "glm-4.5"),
        (Some(128_000.0), Some("published".into()))
    );
    assert_eq!(
        window(&listed, "glm-x"),
        (None, None),
        "not in the table: unknown"
    );
    let known = crate::service::models::known_context_windows(home);
    assert_eq!(
        known.get("glm-5.3"),
        Some(&1_000_000),
        "the launcher reads the cache, no network"
    );
    crate::service::models::set_context_override(home, "GLM-4.5", Some(64_000)).unwrap();
    let cached = bed.list(&anthropic.url, Some(&zai.url), 2.0, false);
    assert_eq!(
        window(&cached, "glm-4.5"),
        (Some(64_000.0), Some("override".into()))
    );
    assert_eq!(
        crate::service::models::known_context_windows(home).get("glm-4.5"),
        Some(&64_000)
    );
    crate::service::models::set_context_override(home, "glm-4.5", None).unwrap();
    let back = bed.list(&anthropic.url, Some(&zai.url), 3.0, false);
    assert_eq!(
        window(&back, "glm-4.5"),
        (Some(128_000.0), Some("published".into())),
        "cleared: the published one"
    );
}

#[test]
fn an_unreachable_provider_answers_from_the_last_live_list_or_says_why_it_has_none() {
    let bed = Bed::new(2_000_000_000_000);
    let down = closed_port_url();
    let empty = bed.list(&down, None, 1.0, false);
    assert_eq!(empty[0].source, Source::Fallback);
    assert!(empty[0].models.is_empty() && empty[0].detail.is_some());
    assert_eq!(empty[1].detail.as_deref(), Some("no Z.ai key is stored"));
    let good = Fake::start(vec![answer(200, &anthropic_listing())]);
    bed.list(&good.url, None, 1_000.0, false);
    let stale = bed.list(&down, None, 1_000.0 + 7.0 * 3_600_000.0, false);
    assert_eq!(
        stale[0].source,
        Source::Cached,
        "a stale live list beats nothing"
    );
    assert!(stale[0].detail.is_some(), "and the reason stays");
    assert_eq!(stale[0].models.len(), 2);
    let refused = Fake::start(vec![answer(503, &json!({}))]);
    let by_status = Bed::new(2_000_000_000_000).list(&refused.url, None, 1.0, false);
    assert_eq!(by_status[0].detail.as_deref(), Some("HTTP 503"));
    let nothing = Fake::start(vec![answer(200, &json!({"data": []}))]);
    assert!(
        Bed::new(2_000_000_000_000).list(&nothing.url, None, 1.0, false)[0]
            .detail
            .clone()
            .unwrap()
            .contains("nothing usable")
    );
}

#[test]
fn an_expired_token_is_not_used_and_not_refreshed() {
    let bed = Bed::new(500);
    let fake = Fake::start(vec![answer(200, &anthropic_listing())]);
    let listed = bed.list(&fake.url, None, 1_000.0, false);
    assert_eq!(
        listed[0].detail.as_deref(),
        Some("no signed-in account has an unexpired token")
    );
    assert_eq!(fake.calls(), 0);
}

#[test]
fn listening_on_the_lan_is_read_and_set_in_the_settings_and_announced() {
    let scratch = Scratch::new(&[]);
    let (reply, _) = call(&scratch, "GET", "setup/listen", Value::Null);
    assert_eq!(reply.unwrap().unwrap(), json!({ "listen": "all" }));
    let (reply, events) = call(
        &scratch,
        "PUT",
        "setup/listen",
        json!({ "listen": "local" }),
    );
    assert_eq!(reply.unwrap().unwrap()["listen"], "local");
    assert_eq!(events, vec![json!({ "kind": "setup", "listen": "local" })]);
    let settings = std::fs::read_to_string(scratch.home.root().join("settings")).unwrap();
    assert!(settings.contains("ZCLAUDE_LISTEN=local"), "{settings}");
    let (reply, _) = call(&scratch, "PUT", "setup/listen", json!({ "listen": "all" }));
    assert_eq!(reply.unwrap().unwrap()["listen"], "all");
    let settings = std::fs::read_to_string(scratch.home.root().join("settings")).unwrap();
    assert!(!settings.contains("ZCLAUDE_LISTEN"), "{settings}");
    let (refused, _) = call(&scratch, "PUT", "setup/listen", json!({ "listen": "lan" }));
    assert_eq!(
        refused.unwrap().unwrap_err().hint.as_deref(),
        Some("One of: all, local.")
    );
}
