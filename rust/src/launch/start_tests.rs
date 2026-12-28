//! A launch on a scratch home with a fake `claude` that records its argv and
//! environment: what cdeck hands Claude Code, per profile kind.

use crate::model::router_state::{RouterState, hostname};
use serde_json::json;

use super::*;
use crate::launch::env_of;
use crate::launch::test_support::{World, login, registry, seen, world};

fn launch(world: &World, id: &str, input: &[&str], routing: RoutingPlan, lenient: bool) -> Outcome {
    let (choices, _) = list_profiles(&world.home, &world.vars);
    let profile = find_profile(&choices, id).unwrap().clone();
    let layered = layered::load(world.dir.path(), &world.home);
    let ctx = Ctx {
        home: &world.home,
        vars: &world.vars,
        env: &world.env,
        cwd: world.dir.path(),
        interactive: false,
    };
    let request = Request {
        bin: world.claude.clone(),
        profile: &profile,
        claude_input: input.iter().map(|s| (*s).to_owned()).collect(),
        models: ModelFlags::default(),
        layered: &layered,
        lenient,
        forward_signals: false,
        relay: None,
        host: false,
    };
    launch_profile(&ctx, request, routing, || {})
}

#[test]
fn the_default_login_gets_the_environment_as_it_is_and_no_config_dir() {
    let w = world();
    assert_eq!(
        launch(&w, "claude", &["-p", "hi"], RoutingPlan::Given(None), false).unwrap(),
        0
    );
    let s = seen(&w);
    assert_eq!(s.argv, ["-p", "hi"]);
    assert!(
        !s.env.contains_key("CLAUDE_CONFIG_DIR"),
        "setting it at all would move claude off the default login"
    );
    assert_eq!(
        s.env.get("ANTHROPIC_PROFILE").map(String::as_str),
        Some("hijack"),
        "the default login's environment is untouched"
    );
}

#[test]
fn a_family_means_its_newest_model_in_the_catalogue_unless_the_person_names_one() {
    let mut w = world();
    let row = |id: &str| json!({ "id": id, "label": id });
    let rows = [
        row("claude-sonnet-9-1"),
        row("claude-opus-9-1"),
        row("claude-opus-9"),
    ];
    let listed = json!({ "models": rows, "source": "live", "fetchedAt": 1 });
    let file = json!({ "version": 1, "providers": { "anthropic": listed } });
    std::fs::create_dir_all(w.home.root()).unwrap();
    std::fs::write(w.home.root().join("models.json"), file.to_string()).unwrap();
    let own = "ANTHROPIC_DEFAULT_SONNET_MODEL";
    w.vars.insert(own.to_owned(), "claude-sonnet-9".to_owned());
    launch(&w, "claude", &[], RoutingPlan::Given(None), false).unwrap();
    let s = seen(&w);
    let of = |family: &str| s.env.get(&format!("ANTHROPIC_DEFAULT_{family}_MODEL"));
    assert_eq!(of("OPUS").map(String::as_str), Some("claude-opus-9-1"));
    assert_eq!(of("SONNET").map(String::as_str), Some("claude-sonnet-9"));
    assert_eq!(of("HAIKU"), None, "nothing is known of it");
}

#[test]
fn a_named_profile_gets_its_directory_and_loses_the_hijack_keys() {
    let w = world();
    registry(&w, &[login(&w, "work", "anthropic")]);
    std::fs::write(
        w.home.root().join("settings"),
        "CDECK_NO_BANNER=1\nCDECK_PERMISSION_MODE=edits\nCDECK_MODEL=ignored\n",
    )
    .unwrap();
    assert_eq!(
        launch(&w, "work", &["--resume"], RoutingPlan::Given(None), false).unwrap(),
        0
    );
    let s = seen(&w);
    let dir = w.home.root().join("profiles/work/home");
    assert_eq!(
        s.env.get("CLAUDE_CONFIG_DIR"),
        Some(&dir.display().to_string())
    );
    assert!(!s.env.contains_key("ANTHROPIC_PROFILE"));
    assert_eq!(
        s.env.get("CDECK_NO_BANNER").map(String::as_str),
        Some("1"),
        "the passthrough lines reach claude"
    );
    assert!(!s.env.contains_key("CDECK_MODEL"), "managed keys do not");
    assert_eq!(s.argv, ["--permission-mode", "acceptEdits", "--resume"]);
    assert!(dir.is_dir(), "the profile's directory is made");
}

#[test]
fn a_routed_session_carries_the_router_and_its_admission_token_in_a_settings_file() {
    let w = world();
    registry(&w, &[login(&w, "work", "anthropic")]);
    let (base, _) = crate::model::testkit::http_server(|_| {
        crate::model::testkit::Answer::status(200, r#"{"ok":true}"#)
    });
    let port: u16 = base.rsplit(':').next().unwrap().parse().unwrap();
    std::fs::write(w.home.route_table(), r#"{"version":2,"enabled":true}"#).unwrap();
    RouterState {
        pid: std::process::id(),
        port,
        token: "zcr_unused".into(),
        host: hostname(),
        started_at_ms: 1,
    }
    .write(&w.home)
    .unwrap();
    assert_eq!(
        launch(&w, "work", &[], RoutingPlan::Decide, false).unwrap(),
        0
    );
    let s = seen(&w);
    let token = std::fs::read_to_string(w.home.router_dir().join("token")).unwrap();
    let token = token.trim();
    assert_eq!(
        s.env.get("ANTHROPIC_BASE_URL"),
        Some(&format!("http://127.0.0.1:{port}"))
    );
    assert_eq!(s.env.get("CDECK_ROUTER"), Some(&port.to_string()));
    assert_eq!(
        s.env.get("ENABLE_TOOL_SEARCH").map(String::as_str),
        Some("true")
    );
    assert_eq!(s.argv.first().map(String::as_str), Some("--settings"));
    let settings = std::fs::read_to_string(s.argv.get(1).unwrap()).unwrap();
    assert!(settings.contains(&format!("x-cdeck-token: {token}\\nx-cdeck-profile: work")));
    let sessions = crate::model::sessions::read_sessions(&w.home);
    assert!(
        sessions.is_empty(),
        "recorded while it ran, forgotten when it exited"
    );
}

#[test]
fn a_zai_profile_gets_its_key_models_and_endpoint_and_never_the_router() {
    let w = world();
    registry(&w, &[login(&w, "glm", "zai")]);
    let root = w.home.root().join("profiles/glm");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("zai-credentials.json"),
        r#"{"apiKey":"id.secret"}"#,
    )
    .unwrap();
    std::fs::write(w.home.root().join("settings"), "CDECK_MODEL=glm-5.1\n").unwrap();
    let mut w = w;
    w.vars.insert("CDECK_NO_KEYCHAIN".into(), "1".into());
    w.vars
        .insert("ANTHROPIC_API_KEY".into(), "sk-ant-inherited".into());
    w.env = env_of(&w.vars);
    assert_eq!(
        launch(&w, "glm", &[], RoutingPlan::Decide, false).unwrap(),
        0
    );
    let s = seen(&w);
    assert_eq!(
        s.env.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str),
        Some("id.secret")
    );
    assert_eq!(
        s.env.get("ANTHROPIC_BASE_URL").map(String::as_str),
        Some("https://api.z.ai/api/anthropic")
    );
    assert_eq!(
        s.env.get("ANTHROPIC_MODEL").map(String::as_str),
        Some("glm-5.1")
    );
    assert!(!s.env.contains_key("ANTHROPIC_API_KEY"));
    assert_eq!(
        s.env.get("CLAUDE_CONFIG_DIR"),
        Some(&root.join("home").display().to_string())
    );
}

#[test]
fn a_zai_profile_without_a_key_is_the_auth_error_with_the_way_to_fix_it() {
    let mut w = world();
    registry(&w, &[login(&w, "glm", "zai")]);
    w.vars.insert("CDECK_NO_KEYCHAIN".into(), "1".into());
    w.env = env_of(&w.vars);
    let error = launch(&w, "glm", &[], RoutingPlan::Given(None), false).unwrap_err();
    assert_eq!(error.code, exit::AUTH);
    assert!(error.hint.unwrap().contains("cdeck account login glm"));
    assert!(!w.out.exists(), "claude never started");
}

/// It was refused until 23 Dec 2026, which left a person who had just signed in there with no way to
/// start; its usage is filed under the account it is.
#[test]
fn a_profile_whose_login_became_another_account_starts_on_the_login_it_has() {
    let w = world();
    let dir = w.home.root().join("profiles/work/home");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".claude.json"), json!({"oauthAccount": {"accountUuid": "a2", "organizationUuid": "o", "emailAddress": "other@x"}}).to_string()).unwrap();
    let entry = format!(
        "\"work\":{{\"name\":\"work\",\"provider\":\"anthropic\",\"login\":{{\"dir\":\"{}\",\"share\":{{\"config\":false,\"history\":false}},\"account\":{{\"accountUuid\":\"a1\",\"organizationUuid\":\"o\",\"email\":\"me@x\",\"organization\":null}}}}}}",
        dir.display()
    );
    registry(&w, &[entry]);
    launch(&w, "work", &[], RoutingPlan::Given(None), false).unwrap();
    assert!(w.out.exists(), "claude started");
    let kept = std::fs::read_to_string(dir.join(".claude.json")).unwrap();
    assert!(kept.contains("other@x"), "on the login that was there");
}

#[test]
fn a_settings_env_block_that_overrides_the_session_stops_a_scripted_launch_and_only_warns_through_a_shim()
 {
    let w = world();
    registry(&w, &[login(&w, "work", "anthropic")]);
    let dir = w.home.root().join("profiles/work/home");
    std::fs::create_dir_all(&dir).unwrap();
    // The profile's own settings.json (user tier), which Claude Code applies over the environment.
    std::fs::write(
        dir.join("settings.json"),
        r#"{"env":{"ANTHROPIC_MODEL":"x","ANTHROPIC_API_KEY":"k"}}"#,
    )
    .unwrap();
    std::fs::write(w.dir.path().join("proj-marker"), "").unwrap();
    // The conflicting file is checked against the child's environment, which carries no ANTHROPIC_MODEL, so only the API key conflicts.
    let error = launch(&w, "work", &[], RoutingPlan::Given(None), false).unwrap_err();
    assert_eq!(error.code, exit::USAGE);
    assert!(error.message.contains("ANTHROPIC_API_KEY") && !error.message.contains("k\n"));
    assert!(
        error
            .hint
            .unwrap()
            .contains("CDECK_ALLOW_SETTINGS_OVERRIDE")
    );
    assert!(!w.out.exists());
    assert_eq!(
        launch(&w, "work", &[], RoutingPlan::Given(None), true).unwrap(),
        0,
        "a shim starts anyway"
    );
}

#[test]
fn the_exit_code_of_claude_is_the_launchers() {
    let mut w = world();
    w.vars.insert("FAKE_EXIT".into(), "9".into());
    assert_eq!(
        launch(&w, "claude", &[], RoutingPlan::Given(None), false).unwrap(),
        9
    );
}

#[test]
fn an_account_that_serves_models_is_offered_and_holds_no_login() {
    let w = world();
    let server = "\"ml\":{\"name\":\"ml\",\"provider\":\"local\",\"harness\":\"native\",\"server\":{\"url\":\"http://ml.lan:8000\",\"model\":{\"id\":\"q\"}}}";
    registry(&w, &[login(&w, "work", "anthropic"), server.to_owned()]);
    let (choices, warnings) = list_profiles(&w.home, &w.vars);
    assert_eq!(warnings, Vec::<String>::new());
    let ml = find_profile(&choices, "ml").unwrap();
    assert!(!ml.has_login() && find_profile(&choices, "work").unwrap().has_login());
    assert_eq!(ml.harness.as_deref(), Some("native"));
    assert_eq!(usage_key(ml, &w.vars).as_deref(), Some("local:ml"));
}
