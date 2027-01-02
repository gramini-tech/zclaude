use std::sync::Arc;
use std::time::Duration;

use super::super::shell::Keeper;
use super::super::testkit::cx;
use super::*;
use crate::native::boot::skills::Skill;
use crate::native::mcp::tests::fake;
use crate::session::block::say_all;
use crate::session::event::RunEnd;

fn shelf(dir: &std::path::Path) -> Shelf {
    let skill = Skill {
        name: "plan".into(),
        about: "Writes a plan. Long.".into(),
        path: dir.join("SKILL.md"),
        offered: true,
        ..Skill::default()
    };
    std::fs::write(&skill.path, "---\nname: plan\n---\nThink first.").unwrap();
    let way = Way {
        keeper: Keeper::Here,
        env: Arc::default(),
        root: dir.to_owned(),
        cache: dir.join("cache"),
        team: Arc::default(),
        own: "s".into(),
    };
    Shelf::new(vec![fake(true)], vec![skill], way)
}

#[tokio::test]
async fn a_new_server_is_learned_once_and_used_when_wanted() {
    let (dir, mut cx) = cx();
    cx.more = Arc::new(shelf(dir.path()));
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while cx.more.stands().values().any(|s| s == "starting") {
        assert!(std::time::Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let run = async |input: Value| {
        let done = More.run(&input, &cx).await;
        (done.how, say_all(&done.shown))
    };
    let (_, found) = run(json!({"find": "say something back"})).await;
    assert!(
        found.contains("fake.echo: Says it back\n  input: {\"type\":\"object\"}"),
        "{found}"
    );
    let (_, all) = run(json!({"find": ""})).await;
    let there = "fake: echo, hang\nfleet: who, tell, note, recall, start\nskills: plan\nthe user can add with `/mcp add <name>`: atlassian, ";
    assert!(all.starts_with(there), "{all}");
    let (_, found) = run(json!({"find": "browser screenshot"})).await;
    assert!(found.contains("`/mcp add browser`"), "{found}");
    let (_, found) = run(json!({"find": "github issues"})).await;
    assert!(found.contains("`gh` in the shell"), "{found}");
    let echoed = |(how, said): (RunEnd, String)| {
        // It knows the session that it runs for.
        how == RunEnd::Ok && said.starts_with("it, in ") && !said.contains("${")
    };
    assert!(echoed(run(json!({"use": "fake.echo"})).await));
    let (how, _) = run(json!({"use": "fake.die"})).await;
    assert_ne!(how, RunEnd::Ok);
    let again = run(json!({"use": "fake.echo", "input": {"a": 1}})).await;
    assert!(echoed(again), "it is started again");
    // Three calls, and what the server says of itself is passed on once.
    let met = cx.more.met();
    assert_eq!(met.len(), 1, "{met:?}");
    let (_, skill) = run(json!({"skill": "plan"})).await;
    assert!(skill.ends_with("Think first."), "{skill}");
    // The next session knows what it offers without starting it.
    let next = shelf(dir.path());
    assert_eq!(next.stands().get("fake").unwrap(), "2 tools");
    assert!(
        next.servers
            .get()
            .iter()
            .all(|s| s.client.try_lock().unwrap().is_none())
    );
}
