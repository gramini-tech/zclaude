//! A session that goes on on another machine, with the work that only its own folder had.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use super::machines::{Joined, is_up, two};
use crate::router::sessions::projects::tests::{git_in, repository};
use crate::router::tests::deck_contract::{TOKEN, is};
use crate::session::event::{Body, Later};
use crate::session::ground::beside;
use crate::session::log::Writer;

fn shop(at: &Joined) -> PathBuf {
    at.home.root().parent().unwrap().join("work/shop")
}

/// Two machines that see each other, the first with a project that has work of its own.
async fn with_work() -> (Joined, Joined) {
    let (a, b) = two(true).await;
    a.sees(&b.id(), is_up).await;
    b.sees(&a.id(), is_up).await;
    repository(a.home.root().parent().unwrap());
    let shop = shop(&a);
    std::fs::write(shop.join("web/b.txt"), "b").unwrap();
    git_in(&shop, &["add", "."]);
    git_in(&shop, &["commit", "--quiet", "-m", "two"]);
    std::fs::write(shop.join("web/a.txt"), "changed").unwrap();
    std::fs::write(shop.join(".gitignore"), ".env\n").unwrap();
    std::fs::write(shop.join(".env"), "KEY=1").unwrap();
    (a, b)
}

/// A session in the project that will look at something in ten minutes.
async fn waits(at: &Joined, id: &str) {
    let ground = json!({"is": "known", "project": shop(at).join("web")});
    let open = json!({"id": id, "ground": ground, "harness": "native"});
    let (status, said) = at.machine.call("POST", "start", TOKEN, &open).await;
    assert_eq!(status, 200, "{said}");
    let mut log = Writer::resume(&at.home, &id.into()).unwrap();
    log.append(Body::Later(Later {
        id: "w1".into(),
        due_ms: crate::native::wake::now_ms() + 600_000,
        prompt: "look at the build".into(),
        check: None,
        every_ms: None,
        again: None,
    }))
    .unwrap();
}

async fn moves(at: &Joined, from: &str, to: (&str, &str)) -> (u16, Value) {
    let body = json!({"id": to.0, "at": "deck", "to": to.1});
    let path = format!("sessions/{from}/move");
    at.machine.call("POST", &path, TOKEN, &body).await
}

/// The sessions in the whole list of `at`.
async fn listed(at: &Joined) -> Vec<String> {
    let (_, all) = at
        .machine
        .call("GET", "machines", TOKEN, &Value::Null)
        .await;
    let machines = all["machines"].as_array().unwrap().iter();
    let teams = machines.flat_map(|row| row["is"]["teams"].as_array().into_iter().flatten());
    let ids = teams.map(|team| team["opened"]["id"].as_str().unwrap().to_owned());
    ids.collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_session_goes_on_on_another_machine_with_all_that_was_only_in_its_folder() {
    let (a, b) = with_work().await;
    waits(&a, "s1").await;
    let there = b.id();
    let (status, shown) = moves(&a, "s1", ("s2", &there)).await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(shown["at"]["id"], json!(there));
    assert_eq!(shown["opened"]["moved_from"], "s1");
    assert_eq!(shown["opened"]["cwd"], json!(shop(&b).join("web")));
    assert!(shown["now"]["wakes_ms"].is_u64(), "{shown}");
    let note = shown["note"].as_str().unwrap();
    assert!(note.ends_with(": .env."), "{note}");
    let text = |name: &str| std::fs::read_to_string(shop(&b).join(name)).ok();
    assert_eq!(text("web/a.txt").as_deref(), Some("changed"));
    assert_eq!(text("web/b.txt").as_deref(), Some("b"));
    assert_eq!(text(".env"), None);
    let old = a.machine.read("s1", 0, is("woke")).await;
    assert_eq!(
        old.last().unwrap()["result"],
        "dropped",
        "never two at work"
    );

    // Sent once more, it is the same one.
    let (status, again) = moves(&a, "s1", ("s2", &there)).await;
    assert_eq!((status, &again["opened"]), (200, &shown["opened"]));
    let until = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let all = listed(&a).await;
        if all.contains(&"s2".to_owned()) && !all.contains(&"s1".to_owned()) {
            break;
        }
        assert!(std::time::Instant::now() < until, "{all:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // And back, where it finds its own folder as it was.
    let (status, back) = moves(&b, "s2", ("s3", &a.id())).await;
    assert_eq!(status, 200, "{back}");
    assert_eq!(back["opened"]["cwd"], json!(shop(&a).join("web")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_session_that_another_machine_does_not_take_goes_on_where_it_was() {
    let (a, b) = with_work().await;
    waits(&a, "s1").await;
    let there = b.id();
    let (status, why) = moves(&a, "s1", ("s2", "nobody")).await;
    assert_eq!(status, 404, "{why}");
    let bad = json!({"id": "s2", "to": there, "harness": "nobody"});
    let (status, why) = a
        .machine
        .call("POST", "sessions/s1/move", TOKEN, &bad)
        .await;
    assert!(
        status == 409 && why.to_string().contains("harness"),
        "{why}"
    );
    let wakes = |events: &[Value]| events.iter().any(|event| event["event"] == "woke");
    let so_far = a.machine.read("s1", 0, is("later")).await;
    assert!(!wakes(&so_far), "it was not stopped for that");

    // It is refused once it has stopped: both folders that it could have are something else.
    for folder in [shop(&b), beside(&shop(&b), &"s2".into())] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let (status, why) = moves(&a, "s1", ("s2", &there)).await;
    assert!(
        status == 409 && why.to_string().contains("work of its own"),
        "{why}"
    );
    let on = a.machine.read("s1", 0, is("said")).await;
    let said = on.last().unwrap().to_string();
    for part in ["look at the build", "work of its own", "harness"] {
        assert!(said.contains(part), "{part}: {said}");
    }
    let gone = b.home.root().join("sessions/s2");
    assert!(!gone.exists());
}
