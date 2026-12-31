use std::time::Duration;

use super::*;
use crate::model::testkit::{Answer, http_server};
use crate::native::boot::testkit::{Scratch, scratch};
use crate::native::tools::testkit::{cx, held};

fn hooks(at: &Scratch, hooks: &Value) -> Hooks {
    at.config("settings.json", &json!({ "hooks": hooks }).to_string());
    let settings = Settings::read(&at.places).unwrap();
    let env: Arc<ShellEnv> = Arc::default();
    env.set(std::env::vars_os().collect()).unwrap();
    let log = at.places.config.join("log.jsonl");
    let who = (&"s".into(), log);
    Hooks::read(&settings, &[], &at.places, who, (env, Done::default()))
}

fn before(hooks: &Hooks, act: &Act) -> Heard {
    let more = json!({ "tool_name": act.tool, "tool_input": act.input });
    let moment = Moment {
        act: Some(act),
        ..Moment::of(BEFORE, &act.tool, &more)
    };
    let (_dir, cx) = cx();
    held(hooks.fire(moment, &cx))
}

fn heard(hooks: &Hooks, event: &str, subject: &str, about: &Value) -> Heard {
    let (_dir, cx) = cx();
    held(hooks.fire(Moment::of(event, subject, about), &cx))
}

fn one(matcher: &str, command: &str) -> Value {
    json!({ "matcher": matcher, "hooks": [{ "type": "command", "command": command }] })
}

#[test]
fn a_hook_reads_what_claude_code_would_send_and_the_strictest_wins() {
    let at = scratch("");
    let ask = r#"echo '{"hookSpecificOutput":{"permissionDecision":"ask","permissionDecisionReason":"sure?","additionalContext":"mind the gap"}}'"#;
    let deny = r#"grep -q '"command":"rm a"' && { echo "not that" >&2; exit 2; }; exit 0"#;
    let hooks = hooks(
        &at,
        &json!({ "PreToolUse": [one("Bash", ask), one("Ba.*", deny), one("Bash", ask)] }),
    );
    assert_eq!(hooks.all.len(), 2);
    let heard = before(&hooks, &Act::run("rm a", None));
    assert_eq!(
        (heard.decision, &*heard.reason),
        (Some(Decision::Deny), "not that")
    );
    let heard = before(&hooks, &Act::run("ls", None));
    assert_eq!(
        (heard.decision, &*heard.reason),
        (Some(Decision::Ask), "sure?")
    );
    assert_eq!(heard.context, ["mind the gap"]);
    assert_eq!(before(&hooks, &Act::reads("/a")), Heard::default());
}

#[test]
fn a_hook_that_was_never_there_is_told_and_one_that_goes_away_refuses() {
    let at = scratch("");
    let guard = at.places.root.join("guard.sh");
    std::fs::write(&guard, "exit 0").unwrap();
    let guard = guard.to_str().unwrap();
    let hooks = hooks(
        &at,
        &json!({ "PreToolUse": [one("Bash", "/nowhere/status -q"), one("Read", guard), one("Grep", "/nowhere/status -q")] }),
    );
    assert_eq!(before(&hooks, &Act::run("ls", None)), Heard::default());
    assert_eq!(
        hooks.notes,
        ["A hook on PreToolUse is left out: /nowhere/status is not there."]
    );
    std::fs::remove_file(guard).unwrap();
    assert!(before(&hooks, &Act::reads("/a")).denies());
}

#[test]
fn a_guard_that_fails_or_hangs_refuses_and_another_hook_does_not() {
    let at = scratch("");
    let hanging = json!({ "hooks": [{ "type": "command", "command": "sleep 5", "timeout": 0.2 }] });
    let hooks = hooks(
        &at,
        &json!({
            "PreToolUse": [one("Bash", "exit 7"), { "matcher": "Read", "hooks": hanging["hooks"] },
                { "matcher": "Grep", "hooks": [{ "type": "command", "command": "no-such-program", "args": [] }] }],
            "PostToolUse": [one("", "exit 7")],
            "Stop": [{ "hooks": [{ "type": "carrier pigeon" }] }]
        }),
    );
    let began = std::time::Instant::now();
    for act in [Act::run("ls", None), Act::reads("/a")] {
        let heard = before(&hooks, &act);
        assert!(
            heard.denies() && heard.reason.contains("What it guards"),
            "{heard:?}"
        );
    }
    assert!(began.elapsed() < Duration::from_secs(3));
    let grep = Act::other("Grep", json!({}));
    assert!(before(&hooks, &grep).denies());
    let after = heard(&hooks, AFTER, "Bash", &json!({}));
    assert_eq!((after.decision, after.notes.len()), (None, 1));
    assert_eq!(hooks.notes.len(), 1);
}

#[test]
fn a_rule_limits_a_hook_and_words_are_for_the_model_only_at_the_start() {
    let at = scratch("");
    let mut pushes = one("Bash", "exit 2");
    pushes["hooks"][0]["if"] = json!("Bash(git push *)");
    let hooks = hooks(
        &at,
        &json!({ "PreToolUse": [pushes], "SessionStart": [one("startup", "echo hello; pwd; echo $CLAUDE_PROJECT_DIR")],
            "Stop": [one("", "echo hello")] }),
    );
    assert!(before(&hooks, &Act::run("git push -f", None)).denies());
    assert!(!before(&hooks, &Act::run("git status", None)).denies());
    let root = at.places.root.display();
    let start = heard(&hooks, START, "startup", &json!({}));
    assert_eq!(start.context, [format!("hello\n{root}\n{root}")]);
    let none = heard(&hooks, START, "resume", &json!({}));
    assert_eq!(none.context, Vec::<String>::new());
    assert_eq!(heard(&hooks, STOP, "", &json!({})), Heard::default());
}

#[test]
fn an_address_is_sent_the_moment_and_only_the_variables_that_it_may_have() {
    let at = scratch("");
    let (base, seen) = http_server(|request| match request.target.as_str() {
        "/no" => Answer::ok(&json!({ "decision": "block", "reason": "not today" })),
        _ => Answer::status(500, "broken"),
    });
    let to = |path: &str, matcher: &str| {
        json!({ "matcher": matcher, "hooks": [{ "type": "http", "url": format!("{base}{path}"),
            "headers": { "X-Who": "$HOME/${SHELL}" }, "allowedEnvVars": ["HOME"] }] })
    };
    let hooks = hooks(
        &at,
        &json!({ "PreToolUse": [to("/no", "Bash"), to("/bad", "Read")], "Stop": [to("/bad", "")] }),
    );
    let refused = before(&hooks, &Act::run("ls", None));
    assert_eq!((refused.denies(), &*refused.reason), (true, "not today"));
    let first = seen.lock().unwrap()[0].clone();
    let home = std::env::var("HOME").unwrap();
    assert!(
        first
            .headers
            .contains(&("x-who".to_owned(), format!("{home}/"))),
        "{:?}",
        first.headers
    );
    assert!(
        first.body.contains(r#""tool_name":"Bash""#),
        "{}",
        first.body
    );
    assert!(
        before(&hooks, &Act::reads("/a")).denies(),
        "a guard that broke refuses"
    );
    let stop = heard(&hooks, STOP, "", &json!({}));
    assert_eq!((stop.decision, stop.notes.len()), (None, 1));
}

#[test]
fn what_breaks_refuses_only_where_it_is_to_and_what_a_moment_owns_is_kept() {
    let at = scratch("");
    let with = |command: &str, key: &str, word: &str| json!({ "hooks": [{ "type": "command", "command": command, key: word }] });
    let title = r#"echo '{"hookSpecificOutput":{"sessionTitle":" Dates "}}'"#;
    let hooks = hooks(
        &at,
        &json!({ "PreToolUse": [with("exit 7", "onFailure", "continue")],
            "PreCompact": [with("exit 7", "onFailure", "block"), one("", "echo keep the dates")],
            "UserPromptSubmit": [one("", title)] }),
    );
    assert!(!before(&hooks, &Act::run("ls", None)).denies());
    let compact = heard(&hooks, COMPACT, "auto", &json!({}));
    assert!(compact.denies());
    assert_eq!(compact.context, ["keep the dates"]);
    let prompt = heard(&hooks, PROMPT, "", &json!({}));
    assert_eq!(prompt.word("sessionTitle"), Some("Dates"));
}

#[test]
fn a_hook_leaves_variables_for_the_commands_after_it() {
    let at = scratch("");
    let sets = r#"echo "export DATES='a b'" >> "$CLAUDE_ENV_FILE""#;
    let hooks = hooks(&at, &json!({ "SessionStart": [one("", sets)] }));
    std::fs::create_dir_all(&at.places.config).unwrap();
    assert_eq!(held(hooks.variables()), []);
    heard(&hooks, START, "startup", &json!({}));
    let left = held(hooks.variables());
    assert_eq!(left, [("DATES".into(), "a b".into())]);
}

#[test]
fn nothing_waits_for_a_hook_in_the_background_and_one_may_wake_the_session() {
    let at = scratch("");
    let later = json!({ "hooks": [{ "type": "command", "asyncRewake": true,
        "command": "sleep 0.2; echo 'the build is red' >&2; exit 2" }] });
    let hooks = hooks(&at, &json!({ "PostToolUse": [later] }));
    let (_dir, cx) = cx();
    held(async {
        let began = std::time::Instant::now();
        let about = json!({});
        let heard = hooks.fire(Moment::of(AFTER, "Edit", &about), &cx).await;
        assert_eq!(heard, Heard::default());
        assert!(began.elapsed() < Duration::from_millis(150));
        let mut grew = cx.journal.follow();
        let woken =
            async { while cx.journal.unanswered().is_empty() && grew.changed().await.is_ok() {} };
        tokio::time::timeout(Duration::from_secs(5), woken)
            .await
            .unwrap();
    });
}
