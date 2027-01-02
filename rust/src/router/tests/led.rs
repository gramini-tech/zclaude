//! A program that knows AG-UI and nothing of cdeck leads a session.

use serde_json::{Value, json};

use super::deck_contract::{Machine, TOKEN, is};
use crate::agui::event::{Event as Told, Kind, Message, Outcome, RunFinished};
use crate::agui::screen::Screen;
use crate::harness::testkit::program;

/// The program: what it holds of the conversation, which is what it was told and what it said.
struct Program<'a> {
    machine: &'a Machine,
    session: &'static str,
    messages: Vec<Value>,
}

/// What it was told in one run.
struct Run {
    screen: Screen,
    end: Kind,
    left_out: Vec<Value>,
}

impl Run {
    fn questions(&self) -> Vec<String> {
        match &self.end {
            Kind::RunFinished(RunFinished {
                outcome: Some(Outcome::Interrupt { interrupts }),
                ..
            }) => interrupts.iter().map(|one| one.id.clone()).collect(),
            _ => Vec::new(),
        }
    }
}

/// The events that a stream holds.
fn told(stream: &str) -> Vec<Told> {
    let data = stream
        .lines()
        .filter_map(|line| line.strip_prefix("data: "));
    data.map(|one| serde_json::from_str(one).unwrap()).collect()
}

impl Program<'_> {
    async fn posts(&self, run: &str, more: Value) -> reqwest::Response {
        let mut body = json!({ "threadId": "theirs", "runId": run, "messages": self.messages });
        for (name, value) in more.as_object().unwrap() {
            body[name] = value.clone();
        }
        let path = format!("sessions/{}/ag-ui", self.session);
        let request = self.machine.request("POST", &path, TOKEN).json(&body);
        request.send().await.unwrap()
    }

    fn says(&mut self, id: &str, content: &Value) {
        let message = json!({ "id": id, "role": "user", "content": content });
        self.messages.push(message);
    }

    /// One run, read by the rules of the standard to its end.
    async fn runs(&mut self, run: &str, more: Value) -> Run {
        let answer = self.posts(run, more).await;
        assert_eq!(answer.status(), 200);
        assert_eq!(answer.headers()["content-type"], "text/event-stream");
        // The stream ends by itself.
        let text = answer.text().await.unwrap();
        let told = told(&text);
        let begun = told.iter().filter_map(|one| match &one.is {
            Kind::RunStarted(begun) => Some((&*begun.thread_id, &*begun.run_id)),
            _ => None,
        });
        assert_eq!(begun.collect::<Vec<_>>(), [("theirs", run)]);
        let left_out = told.iter().filter_map(|one| match &one.is {
            Kind::Custom { name, value } if name == "cdeck.left_out" => Some(value.clone()),
            _ => None,
        });
        let left_out = left_out.collect();
        let end = told.last().unwrap().is.clone();
        let mut screen = Screen::default();
        for one in told {
            screen.take(one).unwrap();
        }
        self.messages = screen.messages().iter().map(|m| json!(m)).collect();
        Run {
            screen,
            end,
            left_out,
        }
    }
}

fn is_done(end: &Kind) -> bool {
    matches!(end, Kind::RunFinished(RunFinished { outcome: Some(Outcome::Success { .. }), run_id, .. }) if !run_id.is_empty())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_says_something_and_is_told_the_whole_turn_as_one_run() {
    let machine = Machine::new().await;
    machine.open("t1", "native").await;
    let mut program = Program {
        machine: &machine,
        session: "t1",
        messages: Vec::new(),
    };
    let picture = json!({ "type": "url", "value": "https://example.com/a.png" });
    program.says(
        "m_1",
        &json!([{ "type": "text", "text": "What is here?" }, { "type": "image", "source": picture }]),
    );
    let more = json!({
        "tools": [{ "name": "alert", "description": "Tell the user." }],
        "context": [{ "description": "The page that is open", "value": "/files" }],
    });
    let first = program.runs("r1", more.clone()).await;
    assert!(is_done(&first.end), "{:?}", first.end);
    let words: Vec<String> = first.screen.messages().iter().map(Message::words).collect();
    assert!(
        words.iter().any(|words| words == "It holds a file."),
        "{words:?}"
    );
    assert_eq!(first.left_out.len(), 2, "{:?}", first.left_out);
    assert_eq!(first.left_out[1]["messageId"], "m_1");

    let events = machine.read("t1", 0, is("ended")).await;
    let said = events.iter().find(|e| e["event"] == "said").unwrap();
    assert_eq!(said["id"], "m_1");
    assert_eq!(said["by"], json!({ "is": "owner", "at": "app" }));
    let notes = |events: &[Value]| {
        let is_note = |e: &&Value| e["text"] == "The page that is open: /files";
        events.iter().filter(is_note).count()
    };
    assert_eq!(notes(&events), 1);

    // The whole conversation comes along with the next words, and only those are said.
    program.says("m_2", &json!("And now?"));
    let second = program.runs("r2", more).await;
    assert!(is_done(&second.end));
    let last = events.last().unwrap()["seq"].as_u64().unwrap();
    let events = machine.read("t1", last, is("ended")).await;
    let said: Vec<&Value> = events.iter().filter(|e| e["event"] == "said").collect();
    assert_eq!((said.len(), &said[0]["id"]), (1, &json!("m_2")));
    assert_eq!(notes(&events), 0, "it knows that by now");

    // Sent twice it is said once, and the program is shown where the session stands.
    let shown = machine
        .call("GET", "sessions/t1", TOKEN, &Value::Null)
        .await
        .1;
    program.runs("r2", json!({})).await;
    let after = machine
        .call("GET", "sessions/t1", TOKEN, &Value::Null)
        .await
        .1;
    assert_eq!(shown["now"]["seq"], after["now"]["seq"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_sends_the_state_back_with_an_item_of_its_own_and_a_setting() {
    let machine = Machine::new().await;
    machine.open("t1", "native").await;
    let mut program = Program {
        machine: &machine,
        session: "t1",
        messages: Vec::new(),
    };
    let shown = program.runs("r1", json!({})).await;
    let was = shown.screen.state().clone();
    let mut state = was.clone();
    let rows = state["list"].as_array_mut().unwrap();
    rows.push(json!({ "text": "read the tides" }));
    state["set"]["mode"] = json!("plan");
    state["set"]["effort"] = json!("as never before");
    let changed = program.runs("r2", json!({ "state": state })).await;
    let now = changed.screen.state();
    assert_eq!(now["list"][0]["text"], "read the tides");
    assert_eq!(now["set"]["mode"], "plan");
    let [left_out] = &changed.left_out[..] else {
        panic!("{:?}", changed.left_out)
    };
    assert_eq!(left_out["state"], true, "no such effort");

    // The state from before that is an old one: it takes nothing back.
    let old = program.runs("r3", json!({ "state": was, "forwardedProps": { "a": 1 } }));
    let old = old.await;
    assert_eq!(old.screen.state()["list"], now["list"]);
    assert_eq!(old.left_out.len(), 2, "{:?}", old.left_out);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_is_asked_answers_in_its_next_run_and_hears_who_was_faster() {
    let machine = Machine::new().await;
    program(machine.dir.path(), &machine.work(), "t2");
    machine.open("t2", "claude-code").await;
    let mut program = Program {
        machine: &machine,
        session: "t2",
        messages: Vec::new(),
    };
    program.says("mine", &json!("list"));
    let asked = program.runs("r1", json!({})).await;
    let [ask] = &asked.questions()[..] else {
        panic!("{:?}", asked.end)
    };
    let resolved = |payload: Value| {
        let one = json!({ "interruptId": ask, "status": "resolved", "payload": payload });
        json!({ "resume": [one] })
    };
    // Whoever answers nothing is asked again, and an answer has to be one.
    assert_eq!(
        program.runs("r2", json!({})).await.questions(),
        std::slice::from_ref(ask)
    );
    let wrong = program.posts("r3", resolved(json!("sure"))).await;
    assert_eq!(wrong.status(), 400, "only a grant allows");
    let answered = program.runs("r4", resolved(json!({ "allow": 0 }))).await;
    assert!(is_done(&answered.end), "{:?}", answered.end);

    let late = program.runs("r5", resolved(json!({ "deny": "" }))).await;
    assert!(is_done(&late.end));
    let [left_out] = &late.left_out[..] else {
        panic!("{:?}", late.left_out)
    };
    assert_eq!(left_out["interruptId"], *ask);
    let say = left_out["answer"]["say"].as_str().unwrap();
    assert!(say.contains("answered in the app"), "{say}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_that_a_program_gives_up_is_refused_and_a_line_that_breaks_off_stops_nothing() {
    let machine = Machine::new().await;
    program(machine.dir.path(), &machine.work(), "t2");
    machine.open("t2", "claude-code").await;
    let mut program = Program {
        machine: &machine,
        session: "t2",
        messages: Vec::new(),
    };
    program.says("mine", &json!("list"));
    let asked = program.runs("r1", json!({})).await.questions();
    let gives_up = json!({ "resume": [{ "interruptId": asked[0], "status": "cancelled" }] });
    drop(program.posts("r2", gives_up).await);
    let events = machine.read("t2", 0, is("answered")).await;
    assert_eq!(events.last().unwrap()["value"], json!({ "deny": "" }));

    machine.open("t1", "native").await;
    program.session = "t1";
    program.messages.clear();
    program.says("other", &json!("What is here?"));
    drop(program.posts("r1", json!({})).await);
    let events = machine.read("t1", 0, is("ended")).await;
    assert_eq!(events.last().unwrap()["how"], "done");

    let strangers = json!({ "threadId": "theirs", "runId": "r3" });
    let path = "sessions/t2/ag-ui";
    let (status, _) = machine.call("POST", path, TOKEN, &strangers).await;
    assert_eq!(status, 400, "a request holds messages");
    let (status, _) = machine.call("POST", path, "zcr_not", &strangers).await;
    assert_eq!(status, 401);
}
