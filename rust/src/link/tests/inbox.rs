//! The chat between the person and the sessions of a fleet, on two real daemons: it is the same on
//! both, a session hears once what was written anywhere, and nobody outside the fleet gets a word.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::machines::{Joined, is_up, two};
use crate::harness::testkit::program;
use crate::router::tests::deck_contract::{TOKEN, is};

const WITHIN: Duration = Duration::from_secs(15);

impl Joined {
    async fn inbox(&self, path: &str) -> (u16, Value) {
        let path = format!("inbox/{path}");
        self.machine.call("GET", &path, TOKEN, &Value::Null).await
    }

    /// Write in the inbox of this machine, as its page does.
    pub(super) async fn writes(&self, path: &str, body: Value) -> (u16, Value) {
        let path = format!("inbox/{path}");
        self.machine.call("POST", &path, TOKEN, &body).await
    }

    /// The conversation `room` as this machine shows it, once it is as `wanted`.
    pub(super) async fn talk(&self, room: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let until = Instant::now() + WITHIN;
        loop {
            let (_, talk) = self.inbox(room).await;
            if wanted(&talk) {
                return talk;
            }
            assert!(Instant::now() < until, "not so in {talk:#}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Give it a file for a message.
    pub(super) async fn sends(&self, bytes: Vec<u8>) -> (u16, Value) {
        let request = self.machine.request("POST", "inbox/files", TOKEN);
        let said = request.body(bytes).send().await.unwrap();
        (said.status().as_u16(), said.json().await.unwrap())
    }

    pub(super) async fn opens(&self, path: &str) -> (u16, Vec<u8>) {
        let said = self.machine.request("GET", path, TOKEN).send().await;
        let said = said.unwrap();
        (said.status().as_u16(), said.bytes().await.unwrap().into())
    }

    /// The words of the person that `session` has heard.
    fn was_told(&self, session: &str) -> Vec<String> {
        let said = self.said_by("owner", session);
        let words = said.iter().map(|e| e["content"][0]["text"].as_str());
        words.map(|words| words.unwrap().to_owned()).collect()
    }
}

/// The post `id` in what a conversation shows.
pub(super) fn post<'a>(talk: &'a Value, id: &str) -> &'a Value {
    let posts = talk["posts"].as_array().map(Vec::as_slice);
    let mut posts = posts.unwrap_or_default().iter();
    posts.find(|post| post["id"] == id).unwrap_or(&Value::Null)
}

pub(super) fn is_answered(id: &'static str) -> impl Fn(&Value) -> bool {
    move |talk| post(talk, id)["about"]["answer"].is_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_written_on_one_machine_is_heard_and_answered_on_another_and_read_on_both() {
    let (a, b) = two(true).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    b.machine.open("t2", "native").await;
    a.knows(&there, "t2").await;
    let asks = json!({ "id": "p1", "at": "console", "text": "What is here?" });
    let (status, told) = a.writes("t2", asks.clone()).await;
    assert_eq!((status, &told["id"]), (200, &json!("p1")), "{told}");
    assert_eq!(a.writes("t2", asks).await.0, 200, "sent twice it is one");

    let talk = a.talk("t2", is_answered("p1")).await;
    let answer = post(&talk, "p1")["about"]["answer"].as_str().unwrap();
    assert_eq!(post(&talk, "p1")["about"]["is"], json!(["read"]));
    let answer = post(&talk, answer);
    assert_eq!(answer["message"]["content"], "It holds a file.");
    assert_eq!(
        (&answer["thread"], &answer["about"]["is"]),
        (&json!("p1"), &json!(["unread"]))
    );
    assert_eq!(b.was_told("t2"), ["What is here?"]);
    let same = |talk: &Value| talk["posts"].as_array().map(Vec::len);
    let theirs = b.talk("t2", |other| same(other) == same(&talk)).await;
    assert_eq!(theirs["posts"], talk["posts"]);

    // Read there, it is read here.
    assert_eq!(b.writes("read", json!({ "room": "t2" })).await.0, 200);
    a.talk("t2", |talk| talk["head"]["unread"] == 0).await;
    // How it is comes with the news, a little after its last words.
    let is_idle = |list: &Value| list["rooms"][0]["presence"]["state"] == "idle";
    let list = a.talk("", is_idle).await;
    let row = &list["rooms"][0];
    assert_eq!(
        (&row["id"], &row["title"]),
        (&json!("t2"), &json!("What is here?"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_question_there_is_answered_from_here_and_an_answer_too_late_is_told_as_words() {
    let (a, b) = two(true).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    program(b.machine.dir.path(), &b.machine.work(), "t2");
    b.machine.open("t2", "claude-code").await;
    a.knows(&there, "t2").await;
    a.writes("t2", json!({ "id": "p1", "text": "list" })).await;
    let talk = a
        .talk("t2", |talk| talk["head"]["open"][0].is_object())
        .await;
    let asked = talk["head"]["open"][0]["post"].as_str().unwrap().to_owned();
    let answers = |id: &str, value: Value| {
        let path = format!("t2/{asked}/answer");
        let body = json!({ "id": id, "value": value });
        let a = &a;
        async move { a.writes(&path, body).await }
    };
    let (status, why) = answers("a0", json!("sure")).await;
    assert_eq!(status, 400, "only a grant allows: {why}");
    assert_eq!(answers("a1", json!({ "allow": 0 })).await.0, 200);
    let talk = a.talk("t2", is_answered("p1")).await;
    assert_eq!(talk["head"]["open"], json!([]));
    assert_eq!(post(&talk, &asked)["about"]["question"]["is"], "answered");
    // The person changes their mind: the question is closed, so the session is told in words.
    assert_eq!(
        answers("a2", json!({ "deny": "Not that one." })).await.0,
        200
    );
    let until = Instant::now() + WITHIN;
    while b.was_told("t2").len() < 2 {
        assert!(Instant::now() < until, "{:?}", b.was_told("t2"));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let told = b.was_told("t2").remove(1);
    assert!(told.contains("which was closed already"), "{told}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_machine_that_was_away_gets_what_was_written_meanwhile_and_its_session_hears_it_once() {
    let (a, b) = two(false).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    b.machine.open("t2", "native").await;
    a.knows(&there, "t2").await;
    a.relay.cut().await;
    a.sees(&there, |row| row["up"] == false).await;
    let asks = json!({ "id": "p1", "text": "What is here?" });
    assert_eq!(a.writes("t2", asks).await.0, 200, "it waits");
    let talk = a.talk("t2", |talk| post(talk, "p1").is_object()).await;
    assert_eq!(post(&talk, "p1")["about"], json!({}), "nobody has read it");
    assert_eq!(b.was_told("t2"), Vec::<String>::new());
    a.relay.mend().await;
    a.talk("t2", is_answered("p1")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(b.was_told("t2"), ["What is here?"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_order_for_a_session_of_a_machine_that_is_off_waits_in_the_inbox() {
    let (a, b) = two(false).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    program(b.machine.dir.path(), &b.machine.work(), "t3");
    b.machine.open("t2", "native").await;
    b.machine.open("t3", "claude-code").await;
    a.knows(&there, "t2").await;
    a.knows(&there, "t3").await;
    let order = |to: &str, order: Value| {
        let path = format!("at/{there}/sessions/{to}/orders");
        let a = &a;
        async move { a.machine.call("POST", &path, TOKEN, &order).await }
    };
    let says = |id: &str, text: &str| {
        let content = json!([{ "type": "text", "text": text }]);
        json!({ "id": id, "at": "console", "do": "say", "content": content })
    };
    let taken = json!({ "taken": true });
    let (status, told) = order("t3", says("o1", "list")).await;
    assert_eq!((status, told), (200, taken), "as long as it is up");
    let talk = a
        .talk("t3", |talk| talk["head"]["open"][0].is_object())
        .await;
    let asked = talk["head"]["open"][0]["post"].as_str().unwrap().to_owned();
    let ask = asked.strip_prefix("ask.").unwrap();

    a.relay.cut().await;
    a.sees(&there, |row| row["up"] == false).await;
    let left = (200, json!({ "taken": false }));
    for _ in 0..2 {
        assert_eq!(order("t2", says("o2", "What is here?")).await, left);
    }
    let answers = |value: Value| json!({ "id": "o3", "at": "terminal", "do": "answer", "ask": ask, "value": value });
    let (status, why) = order("t3", answers(json!("sure"))).await;
    assert_eq!(
        status, 400,
        "said at once, while the person is there: {why}"
    );
    assert_eq!(order("t3", answers(json!({ "allow": 0 }))).await, left);
    for (to, command) in [
        ("t2", json!({ "id": "o4", "do": "stop" })),
        ("nobody", says("o5", "Hello")),
    ] {
        let (status, why) = order(to, command).await;
        assert_eq!(status, 502, "{to}: {why}");
        assert!(why["error"].as_str().unwrap().contains("does not answer"));
    }
    a.relay.mend().await;
    a.talk("t2", is_answered("o2")).await;
    a.talk("t3", is_answered("o1")).await;
    assert_eq!(b.was_told("t2"), ["What is here?"]);
    assert_eq!(b.was_told("t3"), ["list"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_machine_knows_when_the_person_was_last_at_a_screen() {
    let (a, b) = two(true).await;
    a.sees(&b.id(), is_up).await;
    b.sees(&a.id(), is_up).await;
    assert_eq!(a.links().machines()["you"], Value::Null, "nothing is known");
    assert_eq!(a.writes("here", json!({})).await.0, 400);
    let (status, told) = a.writes("here", json!({ "at": "console" })).await;
    assert_eq!((status, &told["you"]["at"]), (200, &json!("console")));
    let until = Instant::now() + WITHIN;
    while b.links().machines()["you"] != told["you"] {
        assert!(Instant::now() < until, "{}", b.links().machines()["you"]);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Words to a session are a sign as well, wherever they were typed.
    let (c, _) = two(true).await;
    c.machine.open("t1", "native").await;
    c.machine.say("t1", "p1", "What is here?").await;
    c.talk("t1", is_answered("p1")).await;
    assert_eq!(c.links().machines()["you"]["at"], "deck");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_that_is_said_in_the_inbox_goes_to_anybody_outside_the_fleet() {
    let (a, b) = two(true).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    b.sees(&a.id(), is_up).await;
    a.machine.open("t1", "native").await;
    a.writes("t1", json!({ "id": "p1", "text": "Before" }))
        .await;
    b.talk("t1", is_answered("p1")).await;

    // Whom no machine of the fleet has, nobody writes to.
    let (status, why) = a
        .writes("a-stranger", json!({ "text": "Are you there?" }))
        .await;
    assert_eq!(status, 404, "{why}");
    let stranger = a.machine.call("GET", "inbox", "zcr_wrong", &Value::Null);
    assert_eq!(stranger.await.0, 401);

    // Taken out of the fleet, a machine gets no more, and what the others wrote leaves it.
    let (status, _) = a.order("remove", json!({ "name": there })).await;
    assert_eq!(status, 200);
    a.writes("t1", json!({ "id": "p2", "text": "After" })).await;
    a.talk("t1", is_answered("p2")).await;
    b.fleet(|is| is["taken_out_of"].is_string()).await;
    b.talk("t1", |talk| talk["posts"].is_null()).await;
    a.machine.read("t1", 0, is("ended")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_goes_along_gets_to_the_machine_of_the_session_and_opens_on_both() {
    let (a, b) = two(true).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    b.machine.open("t2", "native").await;
    a.knows(&there, "t2").await;
    // As much of a picture as tells that it is one.
    let picture = b"\x89PNG\r\n\x1a\nand more".to_vec();
    let (status, kept) = a.sends(picture.clone()).await;
    assert_eq!(status, 200, "{kept}");
    assert_eq!(kept["is_seen"], true);
    let (_, plain) = a.sends(b"one,two".to_vec()).await;
    assert_eq!(
        (&plain["is_seen"], &plain["len"]),
        (&json!(false), &json!(7))
    );
    let pile = kept["pile"].as_str().unwrap().to_owned();
    let content = json!([
        { "kind": "text", "text": "What is this?" },
        { "kind": "image", "pile": pile, "alt": "a sign" },
        { "kind": "file", "file": { "to": "file", "path": "rows.csv" }, "pile": plain["pile"], "len": 7 },
    ]);
    assert_eq!(
        a.writes("t2", json!({ "id": "p1", "content": content }))
            .await
            .0,
        200
    );
    a.talk("t2", is_answered("p1")).await;
    for (of, path) in [
        (&a, "inbox/files"),
        (&b, "inbox/files"),
        (&b, "sessions/t2/piles"),
    ] {
        let got = of.opens(&format!("{path}/{pile}")).await;
        assert_eq!(got, (200, picture.clone()), "{path}");
    }
    assert_eq!(a.opens("inbox/files/h00").await.0, 404);
    // What is no picture lies there as a file, under its own name.
    let said = b.said_by("owner", "t2");
    let blocks = said.iter().filter_map(|one| one["content"].as_array());
    let path = blocks
        .flatten()
        .find_map(|one| one["file"]["path"].as_str());
    let path = std::path::Path::new(path.unwrap());
    assert!(path.ends_with("2/rows.csv"), "{}", path.display());
    assert_eq!(std::fs::read(path).unwrap(), b"one,two");
}
