//! A launch on a scratch home with a fake `claude` that records its argv and
//! environment: what zclaude hands Claude Code, per profile kind.

use std::io::{Read as _, Write as _};
use std::net::TcpListener;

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
fn a_named_profile_gets_its_directory_and_loses_the_hijack_keys() {
    let w = world();
    registry(&w, &[login(&w, "work", "anthropic")]);
    std::fs::write(
        w.home.root().join("settings"),
        "ZCLAUDE_NO_BANNER=1\nZCLAUDE_PERMISSION_MODE=edits\nZCLAUDE_MODEL=ignored\n",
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
        s.env.get("ZCLAUDE_NO_BANNER").map(String::as_str),
        Some("1"),
        "the passthrough lines reach claude"
    );
    assert!(!s.env.contains_key("ZCLAUDE_MODEL"), "managed keys do not");
    assert_eq!(s.argv, ["--permission-mode", "acceptEdits", "--resume"]);
    assert!(dir.is_dir(), "the profile's directory is made");
}

#[test]
fn a_routed_session_carries_the_router_and_its_admission_token_in_a_settings_file() {
    let w = world();
    registry(&w, &[login(&w, "work", "anthropic")]);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten().take(4) {
            let mut stream = stream;
            let mut buffer = [0u8; 512];
            let _ = stream.read(&mut buffer);
            let body = r#"{"ok":true}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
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
    assert_eq!(s.env.get("ZCLAUDE_ROUTER"), Some(&port.to_string()));
    assert_eq!(
        s.env.get("ENABLE_TOOL_SEARCH").map(String::as_str),
        Some("true")
    );
    assert_eq!(s.argv.first().map(String::as_str), Some("--settings"));
    let settings = std::fs::read_to_string(s.argv.get(1).unwrap()).unwrap();
    assert!(settings.contains(&format!(
        "x-zclaude-token: {token}\\nx-zclaude-profile: work"
    )));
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
    std::fs::write(w.home.root().join("settings"), "ZCLAUDE_MODEL=glm-5.1\n").unwrap();
    let mut w = w;
    w.vars.insert("ZCLAUDE_NO_KEYCHAIN".into(), "1".into());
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
    w.vars.insert("ZCLAUDE_NO_KEYCHAIN".into(), "1".into());
    w.env = env_of(&w.vars);
    let error = launch(&w, "glm", &[], RoutingPlan::Given(None), false).unwrap_err();
    assert_eq!(error.code, exit::AUTH);
    assert!(error.hint.unwrap().contains("zclaude account login glm"));
    assert!(!w.out.exists(), "claude never started");
}

#[test]
fn a_profile_whose_login_became_another_account_is_refused_before_claude_starts() {
    let w = world();
    let dir = w.home.root().join("profiles/work/home");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".claude.json"), json!({"oauthAccount": {"accountUuid": "a2", "organizationUuid": "o", "emailAddress": "other@x"}}).to_string()).unwrap();
    let entry = format!(
        "\"work\":{{\"name\":\"work\",\"provider\":\"anthropic\",\"dir\":\"{}\",\"share\":{{\"config\":false,\"history\":false}},\"account\":{{\"accountUuid\":\"a1\",\"organizationUuid\":\"o\",\"email\":\"me@x\",\"organization\":null}}}}",
        dir.display()
    );
    registry(&w, &[entry]);
    let error = launch(&w, "work", &[], RoutingPlan::Given(None), false).unwrap_err();
    assert!(
        error.message.contains("\"work\" is for me@x"),
        "{}",
        error.message
    );
    assert!(!w.out.exists());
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
            .contains("ZCLAUDE_ALLOW_SETTINGS_OVERRIDE")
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
fn a_local_model_server_cannot_run_a_session_and_the_error_names_the_classes_it_answers() {
    let error = not_primary("ml", "sonnet");
    assert_eq!(error.code, exit::USAGE);
    assert!(error.hint.unwrap().contains("sonnet- and haiku-class"));
    assert!(
        not_primary("ml", "opus")
            .hint
            .unwrap()
            .contains("opus-, sonnet- and haiku-class")
    );
    assert!(
        not_primary("ml", "haiku")
            .hint
            .unwrap()
            .contains("haiku-class work")
    );
}
