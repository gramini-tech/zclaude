//! A session on a plan that only its maker's program may use, with a stand-in for that program.

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use super::*;
use crate::session::event::{Kept, Stop};

/// Writes down what it is started with and told, and says what the test has laid ready: a reply
/// for each prompt, and for each set of calls whose results are all there. As the real one, it
/// does nothing before our tools' server has introduced itself.
const FAKE: &str = r#"#!/bin/bash
cd "${0%/*}"
echo "$*" >>args
echo "$CDECK_SESSION for $CDECK_WHY." >>asks
echo "stays: $CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK" >>stays
waits=0
while IFS= read -r line; do
  printf '%s\n' "$line" >>told
  case $line in
    *'"type":"user"'*) [ $waits = 0 ] || continue;;
    *'"isError"'*) waits=$((waits - 1)); [ $waits = 0 ] || continue;;
    *'"subtype":"interrupt"'*) [ -f stops ] && cat stops && continue; exit 1;;
    *) continue;;
  esac
  if [ -z "$knows" ]; then
    knows=1
    echo '{"type":"control_request","request_id":"hello","request":{"subtype":"mcp_message","server_name":"cdeck","message":{"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}}}'
    until [[ $line == *'"hello"'* ]]; do
      IFS= read -r line || exit 1
      printf '%s\n' "$line" >>told
    done
  fi
  if [ -f forgets ] && [[ $* == *--resume* ]]; then
    rm forgets
    echo '{"type":"result","is_error":true,"errors":["No message found with message.uuid of: a1"]}'
    exit 1
  fi
  n=$(cat n 2>/dev/null || echo 1)
  echo $((n + 1)) >n
  [ -f reply-$n ] || continue
  cat reply-$n
  waits=$(grep -c '"tools/call"' reply-$n)
done
"#;

/// What the program puts out for one reply, its `n`th.
fn put_out(n: usize, says: &Says) -> String {
    let event = |event: Value| json!({ "type": "stream_event", "parent_tool_use_id": null, "event": event });
    let assistant =
        json!({ "type": "assistant", "uuid": format!("a{n}"), "parent_tool_use_id": null });
    let mut out = vec![event(
        json!({"type":"message_start","message":{"id":"m","model":"claude-x","usage":{"input_tokens":40}}}),
    )];
    let (block, delta, last) = match says {
        Says::Words(text) => (
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":text}),
            json!({ "type": "result", "is_error": false, "result": text }),
        ),
        Says::Call(name, input) => {
            let id = format!("toolu_{n}");
            let params = json!({ "name": name, "arguments": input, "_meta": { "claudecode/toolUseId": id } });
            (
                json!({"type":"tool_use","id":id,"name":format!("mcp__cdeck__{name}"),"input":{}}),
                json!({"type":"input_json_delta","partial_json":input.to_string()}),
                json!({ "type": "control_request", "request_id": format!("r{n}"), "request": {
                    "subtype": "mcp_message", "server_name": "cdeck",
                    "message": { "jsonrpc": "2.0", "id": n, "method": "tools/call", "params": params },
                } }),
            )
        }
        // The plan has nothing left.
        _ => {
            return format!(
                "{}\n",
                json!({ "type": "result", "is_error": true, "result": "You've hit your limit" })
            );
        }
    };
    out.extend([
        event(json!({"type":"content_block_start","index":0,"content_block":block})),
        event(json!({"type":"content_block_delta","index":0,"delta":delta})),
        assistant,
        event(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":2}})),
        event(json!({"type":"message_stop"})),
        last,
    ]);
    out.iter()
        .fold(String::new(), |all, line| all + &line.to_string() + "\n")
}

/// A session whose router answers `router`, and whose plan's program says `program`.
fn rig(router: Vec<Says>, program: &[Says]) -> Rig {
    laid(Rig::new(router), program)
}

fn laid(rig: Rig, program: &[Says]) -> Rig {
    let dir = rig.dir.path();
    for (at, says) in program.iter().enumerate() {
        std::fs::write(dir.join(format!("reply-{}", at + 1)), put_out(at + 1, says)).unwrap();
    }
    let path = dir.join("plan");
    std::fs::write(&path, FAKE).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    rig
}

fn lines(rig: &Rig, name: &str) -> Vec<String> {
    let text = std::fs::read_to_string(rig.dir.path().join(name)).unwrap_or_default();
    text.lines().map(str::to_owned).collect()
}

/// The words of what the program was told as the user, one string for each message.
fn told(rig: &Rig) -> Vec<String> {
    let lines = lines(rig, "told");
    let read = lines
        .iter()
        .map(|l| serde_json::from_str::<Value>(l).unwrap());
    read.filter(|l| l["type"] == "user")
        .map(|l| l["message"]["content"].to_string())
        .collect()
}

fn kept(rig: &Rig) -> Vec<Option<Kept>> {
    let kept = |body| match body {
        Body::Replied { kept, .. } => Some(kept),
        _ => None,
    };
    rig.bodies().into_iter().filter_map(kept).collect()
}

async fn say(rig: &mut Rig, text: &str) {
    let content = vec![Block::text(text)];
    rig.order(What::Say { content }).unwrap();
    rig.quiet(0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plans_program_passes_our_requests_on_and_goes_on_where_it_was() {
    let list = json!({ "ops": [{ "list": { "path": "." } }] });
    let mut rig = rig(
        vec![Says::Program("max"), Says::Program("max")],
        &[
            Says::Call("look", list),
            Says::Words("empty"),
            Says::Words("yes"),
            Says::Words("still"),
        ],
    );
    std::fs::write(rig.work.join("one-file.txt"), "x").unwrap();
    say(&mut rig, "what is here?").await;
    assert_eq!(rig.end(), TurnEnd::Done);
    say(&mut rig, "is that all?").await;
    // One program, asked for as the account's, with our text and nothing of its own.
    let args = lines(&rig, "args");
    assert_eq!(args.len(), 1, "{args:#?}");
    for part in [
        "--account max",
        "--tools ",
        "--setting-sources ",
        "--session-id ",
        "--model opus",
    ] {
        assert!(args[0].contains(part), "{part}: {}", args[0]);
    }
    let file = args[0].split("--system-prompt-file ").nth(1).unwrap();
    let system = std::fs::read_to_string(Path::new(file.split(' ').next().unwrap())).unwrap();
    assert!(system.contains("You are cdeck"));
    // It ran nothing: what came of the call is ours, and the router was asked once.
    let results = lines(&rig, "told");
    let result = results.iter().find(|l| l.contains("isError")).unwrap();
    assert!(
        result.contains("one-file.txt") && result.contains("\"r1\""),
        "{result}"
    );
    assert_eq!(rig.requests().len(), 1);
    let session = kept(&rig)[0].clone().unwrap().session;
    let at = |n: usize| {
        Some(Kept {
            by: "max".into(),
            session: session.clone(),
            at: format!("a{n}"),
        })
    };
    assert_eq!(kept(&rig), [at(1), at(2), at(3)]);
    // Another worker goes on from the last reply, and tells it only what is new.
    rig.restart_after(vec![]);
    say(&mut rig, "and now?").await;
    let args = lines(&rig, "args");
    assert!(
        args[1].contains(&format!("--resume {session} --resume-session-at a3")),
        "{}",
        args[1]
    );
    let told = told(&rig);
    let newest = told.last().unwrap();
    assert!(
        newest.contains("and now?") && !newest.contains("is that all?"),
        "{newest}"
    );
    assert_eq!(rig.end(), TurnEnd::Done);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_has_forgotten_a_reply_is_told_the_conversation() {
    let mut rig = rig(
        vec![Says::Program("max"), Says::Program("max")],
        &[Says::Words("a lamp"), Says::Words("blue")],
    );
    say(&mut rig, "what is it?").await;
    rig.restart_after(vec![]);
    std::fs::write(rig.dir.path().join("forgets"), "").unwrap();
    say(&mut rig, "which colour?").await;
    assert_eq!(rig.end(), TurnEnd::Done);
    let args = lines(&rig, "args");
    assert_eq!(args.len(), 3);
    assert!(args[1].contains("--resume ") && !args[2].contains("--resume "));
    let told = told(&rig);
    let newest = told.last().unwrap();
    for part in ["what is it?", "You replied:\\na lamp", "which colour?"] {
        assert!(newest.contains(part), "{part}: {newest}");
    }
    assert_ne!(
        kept(&rig)[0].clone().unwrap().session,
        kept(&rig)[1].clone().unwrap().session
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plan_that_is_used_up_gives_way_and_is_told_what_happened_meanwhile() {
    let mut rig = rig(
        vec![
            Says::Program("max"),
            Says::Words("I am another"),
            Says::Program("max"),
        ],
        &[Says::Words("first"), Says::TooLong, Says::Words("back")],
    );
    say(&mut rig, "one").await;
    say(&mut rig, "two").await;
    assert_eq!(rig.end(), TurnEnd::Done);
    assert!(
        rig.last_words().contains("first"),
        "the other one knows what was said"
    );
    let is_kept: Vec<bool> = kept(&rig).iter().map(Option::is_some).collect();
    assert_eq!(is_kept, [true, false]);
    say(&mut rig, "three").await;
    let args = lines(&rig, "args");
    assert!(args[1].contains("--resume-session-at a1"), "{}", args[1]);
    let told = told(&rig);
    let newest = told.last().unwrap();
    assert!(
        newest.contains("You replied:\\nI am another") && newest.contains("three"),
        "{newest}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_reply_stops_the_program_and_a_failing_one_ends_the_turn() {
    let mut rig = rig(
        vec![
            Says::Program("max"),
            Says::Program("max"),
            Says::Program("max"),
        ],
        &[Says::Words("x")],
    );
    std::fs::remove_file(rig.dir.path().join("reply-1")).unwrap();
    let content = vec![Block::text("go")];
    rig.order(What::Say { content }).unwrap();
    // Stopped before it has counted the prompt, its next start would look for the first reply again.
    while lines(&rig, "n").is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    rig.order(What::Stop).unwrap();
    rig.quiet(0).await;
    assert_eq!(rig.end(), TurnEnd::Stopped);
    let gone = put_out(2, &Says::TooLong);
    std::fs::write(rig.dir.path().join("reply-2"), gone).unwrap();
    say(&mut rig, "again").await;
    let TurnEnd::Failed(fault) = rig.end() else {
        panic!("{:?}", rig.end())
    };
    assert!(fault.what.contains("hit your limit"), "{fault}");
    assert_eq!(lines(&rig, "args").len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn where_a_plans_program_is_not_installed_the_work_goes_on_with_another_account() {
    let another = || Says::Words("I am another");
    let mut rig = rig(vec![Says::Program("max"), another(), another()], &[]);
    let missing = "#!/bin/bash\ncd \"${0%/*}\"\necho \"$*\" >>args\necho 'not found on this machine' >&2\nexit 1\n";
    std::fs::write(rig.dir.path().join("plan"), missing).unwrap();
    for text in ["one", "two"] {
        say(&mut rig, text).await;
        assert_eq!(rig.end(), TurnEnd::Done);
    }
    assert_eq!(lines(&rig, "args").len(), 1, "it is not tried each time");
    let seen = rig.seen.lock().unwrap();
    let turns = seen.iter().filter(|one| !is_unknown(&one.target));
    let without: Vec<_> = turns.map(|one| one.header("x-cdeck-without")).collect();
    assert_eq!(without, [None, Some("max"), Some("max")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_of_the_harness_itself_goes_the_same_way() {
    let verdicts = json!({ "verdicts": [] });
    let rig = rig(
        vec![Says::Program("max")],
        &[Says::Call("record_verdicts", verdicts.clone())],
    );
    let model = model::Model::new(Models {
        base: rig.base.clone(),
        ..Models::default()
    });
    let env: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os().collect();
    let place = crate::harness::plan::Place {
        cdeck: tools::testkit::program(rig.dir.path()),
        env: Arc::new(env.into()),
        cwd: rig.work.clone(),
        folder: rig.dir.path().to_owned(),
        id: "s".into(),
        home: rig.home.clone(),
    };
    let body = crate::router::safeguard::check_request("T4", &[], "nothing", None);
    let asker = drive::Asker::new(model, Some(crate::harness::plan::Reach::Here(place)));
    let reply = asker
        .once("claim check", &body, &Cancel::default())
        .await
        .unwrap();
    let called: Vec<_> = crate::session::event::calls(&reply.parts).collect();
    assert_eq!(called[0].name, "record_verdicts");
    assert_eq!(called[0].input, verdicts);
    assert!(lines(&rig, "args")[0].contains("--model haiku"));
    assert_eq!(lines(&rig, "asks"), ["s for claim check."]);
    assert!(told(&rig)[0].contains("Tool calls to judge"));
    let alone = without_a_place();
    let Err(model::NoReply::Failed(fault)) =
        alone.once("claim check", &body, &Cancel::default()).await
    else {
        panic!("a container has no such program")
    };
    assert_ne!(fault.next, "");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_on_a_plan_is_made_by_its_own_program() {
    let search = json!({ "search": "newest release" });
    let mut rig = rig(
        vec![Says::Program("max"), Says::Program("max")],
        &[
            Says::Call("web", search),
            Says::Words(""),
            Says::Words("found it"),
        ],
    );
    let pages = json!([{ "title": "Releases", "url": "https://a.example" }]);
    let results = json!({ "results": [{ "content": pages }, "It is 2.0."] });
    let line = json!({ "type": "user", "tool_use_result": results });
    std::fs::write(rig.dir.path().join("reply-2"), format!("{line}\n")).unwrap();
    say(&mut rig, "what is the newest release?").await;
    assert_eq!(rig.end(), TurnEnd::Done);
    let args = lines(&rig, "args");
    assert_eq!(args.len(), 2, "{args:#?}");
    assert!(args[0].contains("--allowedTools mcp__cdeck "));
    assert!(args[1].contains("--tools WebSearch "));
    assert!(args[1].contains("--allowedTools WebSearch "));
    assert!(args[1].contains("--model haiku"));
    assert_eq!(lines(&rig, "asks")[1], "s for search.");
    assert!(told(&rig)[1].contains("newest release"));
    let answer = lines(&rig, "told").pop().unwrap();
    assert!(
        answer.contains("It is 2.0.") && answer.contains("https://a.example"),
        "{answer}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pdf_that_a_call_read_is_the_next_message_of_a_plans_program() {
    let read = json!({ "ops": [{ "read": { "path": "code.pdf" } }] });
    let mut rig = rig(
        vec![Says::Program("max")],
        &[
            Says::Call("look", read),
            Says::Words("void"),
            Says::Words("7741"),
        ],
    );
    let line = |value: Value| value.to_string() + "\n";
    let taken = json!({ "type": "user", "message": { "content": [
        { "type": "tool_result", "tool_use_id": "toolu_1" },
    ] } });
    let begun = json!({ "type": "message_start", "message": { "id": "v", "model": "x" } });
    let void = json!({ "type": "stream_event", "event": begun });
    let dir = rig.dir.path().to_owned();
    std::fs::write(dir.join("reply-2"), line(taken) + &line(void)).unwrap();
    let stopped =
        json!({ "type": "result", "is_error": true, "subtype": "error_during_execution" });
    std::fs::write(dir.join("stops"), line(stopped)).unwrap();
    std::fs::write(rig.work.join("code.pdf"), "%PDF-1.4 the code").unwrap();
    say(&mut rig, "what is the code in code.pdf?").await;
    assert_eq!(rig.end(), TurnEnd::Done);
    let replies = rig.bodies().into_iter().filter_map(|body| match body {
        Body::Replied { parts, .. } => turn::text_of(&parts),
        _ => None,
    });
    assert_eq!(replies.collect::<Vec<_>>(), ["7741"]);
    let lines = lines(&rig, "told");
    let result = lines.iter().find(|l| l.contains("isError")).unwrap();
    assert!(result.contains("comes in the next message") && !result.contains("document"));
    let told = told(&rig);
    let newest = told.last().unwrap();
    assert!(newest.contains("\"document\"") && newest.contains("application/pdf"));
    assert!(newest.contains("nobody interrupted you"));
}

/// What the program puts out where the safeguards of a model flag a request in mid-reply.
fn flagged(then: &str) -> String {
    let event = |event: Value| json!({ "type": "stream_event", "event": event });
    let begun = [
        event(json!({"type":"message_start","message":{"id":"r","model":"claude-w"}})),
        event(
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"half"}}),
        ),
        json!({ "type": "system", "subtype": "model_refusal_fallback",
            "original_model": "claude-w", "fallback_model": "claude-x" }),
        event(json!({"type":"message_delta","delta":{"stop_reason":"refusal"}})),
        event(json!({"type":"message_stop"})),
    ];
    let lines: Vec<String> = begun.iter().map(Value::to_string).collect();
    format!("{}\n{then}", lines.join("\n"))
}

#[tokio::test(flavor = "multi_thread")]
async fn where_a_safeguard_flags_a_request_another_model_goes_on_and_it_is_said() {
    let mut rig = rig(vec![Says::Program("max")], &[Says::Words("begun")]);
    let words = put_out(1, &Says::Words("begun"));
    std::fs::write(rig.dir.path().join("reply-1"), flagged(&words)).unwrap();
    say(&mut rig, "solve it").await;
    assert_eq!(rig.end(), TurnEnd::Done);
    let bodies = rig.bodies();
    let said = bodies.iter().find_map(|body| match body {
        Body::Replied { parts, stop, .. } => Some((turn::text_of(parts), stop.clone())),
        _ => None,
    });
    assert_eq!(said, Some((Some("begun".to_owned()), Stop::Done)));
    let told = bodies.iter().find_map(|body| match body {
        Body::Told { key, text, .. } if key == "notice" => Some(text.clone()),
        _ => None,
    });
    let told = told.unwrap();
    assert!(told.contains("claude-w") && told.contains("claude-x goes on"));
    assert_eq!(lines(&rig, "stays"), ["stays: "]);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_other_model_goes_on_where_the_person_does_not_want_it() {
    let settings = json!({ "switchModelsOnFlag": false, "effortLevel": "medium" });
    let files = [("claude/settings.json", &settings)];
    let rig = Rig::with(&files, vec![Says::Program("max")]);
    let mut rig = laid(rig, &[Says::Words("begun")]);
    say(&mut rig, "solve it").await;
    assert_eq!(lines(&rig, "stays"), ["stays: 1"]);
}

fn without_a_place() -> drive::Asker {
    let (base, _) = http_server(|_| stream(&Says::Program("max")));
    drive::Asker::new(
        model::Model::new(Models {
            base,
            ..Models::default()
        }),
        None,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_is_started_again_for_another_model_or_effort() {
    let mut rig = rig(
        vec![Says::Program("max"), Says::Program("max")],
        &[Says::Words("one"), Says::Words("two"), Says::Words("three")],
    );
    say(&mut rig, "go").await;
    say(&mut rig, "on").await;
    let args = lines(&rig, "args");
    assert!(
        args.len() == 1 && args[0].contains("--effort medium"),
        "{args:?}"
    );
    rig.set(&[("tier", json!("T1")), ("effort", json!("low"))]);
    say(&mut rig, "and on").await;
    let args = lines(&rig, "args");
    let session = kept(&rig)[0].clone().unwrap().session;
    for part in [
        "--model fable",
        "--effort low",
        &format!("--resume {session} --resume-session-at a2"),
    ] {
        assert!(args[1].contains(part), "{part}: {}", args[1]);
    }
}
