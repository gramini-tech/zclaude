//! The person's hooks through whole sessions: which moments they hear of, what they hold back, and those
//! that a model answers.

use std::collections::BTreeMap;
use std::time::Duration;

use super::*;
use crate::session::options::TIER;

const SOON: Duration = Duration::from_millis(25);

/// Writes the moment and one thing of it into `heard`.
const NOTE: &str = "python3 -c 'import json,sys; d=json.load(sys.stdin); k=[\"command_name\",\"to_model\",\"task_subject\",\"trigger\",\"source\"]; print(d[\"hook_event_name\"], next((d[x] for x in k if d.get(x)), \"\"), file=open(\"heard\", \"a\"))'";

fn on(hook: &Value) -> Value {
    json!([{ "hooks": [hook] }])
}

fn command(run: &str) -> Value {
    on(&json!({ "type": "command", "command": run }))
}

fn touch(file: &str) -> Says {
    Says::Call("shell", json!({ "run": format!("touch {file}") }))
}

fn to_tier(tier: &str) -> What {
    What::Set {
        values: BTreeMap::from([(TIER.to_owned(), json!(tier))]),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn hooks_hear_of_each_moment_as_it_comes() {
    let moments = [
        "UserPromptExpansion",
        "PostToolBatch",
        "TaskCreated",
        "PreCompact",
        "PostCompact",
        "PreModelSwitch",
        "PostModelSwitch",
        "InstructionsLoaded",
        "Interrupt",
    ];
    let hooks: serde_json::Map<String, Value> = moments
        .iter()
        .map(|name| ((*name).to_owned(), command(NOTE)))
        .collect();
    let settings = json!({ "hooks": hooks });
    let skill = json!("---\ndescription: Fix it.\n---\nFix $0.");
    let rules = json!("Use tabs.");
    let files = [
        ("claude/settings.json", &settings),
        ("claude/skills/fix/SKILL.md", &skill),
        ("claude/CLAUDE.md", &rules),
    ];
    let item = json!({ "add": [{ "text": "Fix the dates", "kind": "debugging" }] });
    let mut rig = Rig::with(
        &files,
        vec![
            Says::Call("list", item),
            Says::Words("Not yet."),
            Says::Words("Not yet."),
            Says::Words("Not yet."),
            Says::Words("The summary."),
        ],
    );
    rig.ordered(to_tier("T3")).await.unwrap();
    rig.say("/fix 42").await;
    rig.ordered(What::compact()).await.unwrap();
    let file = rig.work.join("heard");
    let read = || std::fs::read_to_string(&file).unwrap_or_default();
    for _ in 0..200 {
        if read().contains("PostCompact") {
            break;
        }
        tokio::time::sleep(SOON).await;
    }
    let heard = read();
    let lines: Vec<&str> = heard.lines().collect();
    for line in [
        "PreModelSwitch T3",
        "PostModelSwitch T3",
        "UserPromptExpansion fix",
        "TaskCreated Fix the dates",
        "PostToolBatch ",
        "PreCompact manual",
        "PostCompact manual",
    ] {
        assert!(lines.contains(&line), "{line}: {heard}");
    }
    assert!(heard.contains("InstructionsLoaded"), "{heard}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hook_holds_back_a_model_an_item_and_the_folding() {
    let no = || command("echo 'not today' >&2; exit 2");
    let settings = json!({ "hooks": {
        "PreModelSwitch": no(), "TaskCreated": no(), "PreCompact": no(),
    } });
    let item = json!({ "add": [{ "text": "Fix the dates", "kind": "debugging" }] });
    let mut rig = Rig::with(
        &[("claude/settings.json", &settings)],
        vec![Says::Call("list", item), Says::Words("I could not.")],
    );
    let refused = rig.ordered(to_tier("T3")).await;
    assert!(format!("{refused:?}").contains("not today"), "{refused:?}");
    rig.say("fix the dates").await;
    let results = rig.results();
    assert!(
        results[0].contains("not listed: a hook refused it: not today"),
        "{results:?}"
    );
    let asked = rig.requests().len();
    rig.ordered(What::compact()).await.unwrap();
    for _ in 0..200 {
        if rig.bodies().contains(&Body::Folding { off: true }) {
            break;
        }
        tokio::time::sleep(SOON).await;
    }
    assert!(rig.bodies().contains(&Body::Folding { off: true }));
    assert_eq!(
        rig.requests().len(),
        asked,
        "nobody was asked for a summary"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_that_change_while_a_session_is_open_count_from_the_next_request_on() {
    let settings = json!({});
    let mut rig = Rig::with(
        &[("claude/settings.json", &settings)],
        vec![touch("a.txt"), Says::Words("Done."), touch("b.txt")],
    );
    rig.say("make a").await;
    let file = rig.work.parent().unwrap().join("claude/settings.json");
    let now = json!({ "permissions": { "deny": ["Bash(touch *)"] } });
    std::fs::write(&file, now.to_string()).unwrap();
    rig.say("make b").await;
    assert!(rig.work.join("a.txt").exists() && !rig.work.join("b.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_answers_a_hook_at_once_or_after_it_has_looked() {
    let asks =
        |kind: &str, only: &str| json!({ "type": kind, "if": only, "prompt": "May this be made?" });
    let hooks = json!([{ "matcher": "Bash", "hooks": [
        asks("prompt", "Bash(touch a.txt)"), asks("agent", "Bash(touch b.txt)"),
    ] }]);
    let settings = json!({ "hooks": { "PreToolUse": hooks } });
    let mut rig = Rig::with(
        &[("claude/settings.json", &settings)],
        vec![
            touch("a.txt"),
            Says::Call(
                "record_verdict",
                json!({ "ok": false, "reason": "a is taken" }),
            ),
            touch("b.txt"),
            Says::Call("look", json!({ "ops": [{ "list": { "path": "." } }] })),
            Says::Words("{\"ok\": true}"),
            Says::Words("One of two."),
        ],
    );
    rig.say("make both").await;
    assert_eq!(rig.end(), TurnEnd::Done, "{:#?}", rig.bodies());
    assert!(!rig.work.join("a.txt").exists() && rig.work.join("b.txt").exists());
    assert!(
        rig.results()[0].contains("a is taken"),
        "{:?}",
        rig.results()
    );
    let asked = rig.requests();
    assert!(asked[1].contains("May this be made?") && asked[1].contains("touch a.txt"));
    assert!(asked[1].contains("\"model\":\"T4\""), "{}", asked[1]);
}
