//! An account that was added a moment ago takes the next prompt: the daemon looks again before it
//! says that nobody has room.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::accounts::test_support::{Scratch, call};
use crate::model::env::Env;
use crate::model::testkit::web_client;
use crate::model::testkit::{Answer, http_server};
use crate::model::tiers::Tier;
use crate::providers::ProviderId;
use crate::router::attempt::Logins;
use crate::router::listen;
use crate::router::machine::Machine;
use crate::router::select::{Account, LocalServer};
use crate::router::server::{self, Router};
use crate::router::sessions::testkit::on_threads;

const TOKEN: &str = "zcr_test-token-0123456789abcdef";
const STREAM: &str = concat!(
    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"glm-5.4\",\"usage\":{}}}\n\n",
    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
);

/// A Z.ai that keeps what it was asked for: `lists` answers its model list, the rest are turns.
fn zai(lists: &'static [&'static str]) -> (String, Arc<Mutex<Vec<String>>>) {
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = Arc::clone(&asked);
    let (url, _) = http_server(move |request| {
        if request.path().contains("/models") {
            log.lock().unwrap().push("models".into());
            let rows: Vec<Value> = lists.iter().map(|id| json!({ "id": id })).collect();
            return Answer::status(200, &json!({ "data": rows }).to_string());
        }
        if request.path().contains("/claude") {
            log.lock().unwrap().push("Anthropic".into());
            return Answer::status(401, "{}");
        }
        if request.path().contains("/windows") {
            return Answer::status(200, "| Model | Context |\n|---|---|\n| GLM-5.4 | 1M |\n");
        }
        let body: Value = serde_json::from_str(&request.body).unwrap_or_default();
        let model = body["model"].as_str().unwrap_or_default().to_owned();
        log.lock().unwrap().push(model);
        Answer::status(200, STREAM).with_header("content-type", "text/event-stream")
    });
    (url, asked)
}

struct Rig {
    scratch: Scratch,
    router: Arc<Router>,
    url: String,
    ticket: String,
}

impl Rig {
    /// A daemon that has looked at its machine once, when there was no account on it.
    async fn new(zai: &str) -> Self {
        let mut scratch = Scratch::new();
        let home = scratch.path("home");
        let root = scratch.path("cdeck");
        let windows = format!("{zai}/windows");
        scratch.env = Env::from_pairs([
            ("HOME", home.to_str().unwrap()),
            ("CDECK_HOME", root.to_str().unwrap()),
            ("CDECK_NO_KEYCHAIN", "1"),
            ("CDECK_BASE_URL", zai),
            ("CDECK_ZAI_DOCS_URL", &windows),
        ]);
        let listener = listen::bind(0, listen::Listen::Local).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let machine = Arc::new(Machine::new(
            scratch.home.clone(),
            scratch.env.clone(),
            "/".into(),
        ));
        let sessions = on_threads(
            scratch.home.clone(),
            url.clone(),
            scratch.env.clone(),
            scratch.path("fake"),
            TOKEN,
            |_| {},
        );
        let ticket = sessions.ticket(&"s".into());
        let mut router = Router::new(TOKEN.into(), &format!("{zai}/claude"));
        router.home = Some(scratch.home.root().to_owned());
        router.routing.lock().unwrap().snapshot = machine.snapshot();
        router.logins = machine as Arc<dyn Logins>;
        router.sessions = Some(sessions);
        let router = Arc::new(router);
        tokio::spawn(server::serve(listener, Arc::clone(&router)));
        Self {
            scratch,
            router,
            url,
            ticket,
        }
    }

    fn add_zai(&self) {
        let added = json!({ "name": "glm", "provider": "zai" });
        call(&self.scratch, "POST", "profiles", added).0.unwrap();
        let key = json!({ "key": { "apiKey": "made-up-key" } });
        call(&self.scratch, "POST", "profiles/glm/login", key)
            .0
            .unwrap();
    }

    /// A turn of our own harness: the status, who answered with how large a window, and what
    /// was said.
    async fn turn(&self) -> (u16, String, String) {
        let body = json!({ "model": "T2", "stream": true, "max_tokens": 9,
            "messages": [{ "role": "user", "content": "hello" }] });
        let sent = web_client()
            .post(format!("{}/v1/messages", self.url))
            .header("x-cdeck-token", &self.ticket)
            .body(body.to_string());
        let reply = sent.send().await.unwrap();
        let header = |name: &str| {
            let value = reply.headers().get(name);
            value.map_or("", |v| v.to_str().unwrap()).to_owned()
        };
        let by = format!("{} {}", header("x-cdeck-target"), header("x-cdeck-window"));
        (reply.status().as_u16(), by, reply.text().await.unwrap())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_added_a_moment_ago_takes_the_next_prompt() {
    let (base, asked) = zai(&["glm-5.4", "glm-5.3-flash"]);
    let rig = Rig::new(&base).await;
    let (status, _, said) = rig.turn().await;
    assert_eq!(status, 503, "nobody is signed in: {said}");
    assert_eq!(*asked.lock().unwrap(), Vec::<String>::new());

    rig.add_zai();
    let (status, by, said) = rig.turn().await;
    assert_eq!(
        (status, by.as_str()),
        (200, "glm.glm/glm 1000000"),
        "{said}"
    );
    assert_eq!(rig.turn().await.0, 200);
    assert_eq!(
        *asked.lock().unwrap(),
        ["models", "glm-5.4", "glm-5.4"],
        "the list is read once"
    );
}

/// A Claude Code on the account sends that account's key as its own login.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_key_of_another_company_is_never_sent_to_anthropic() {
    let (base, asked) = zai(&["glm-5.4", "glm-5.3-flash"]);
    let rig = Rig::new(&base).await;
    rig.add_zai();
    let ask = async |token: &str| {
        let body = json!({ "model": "glm-5.4", "stream": true, "max_tokens": 9,
            "messages": [{ "role": "user", "content": "hello" }] });
        let sent = web_client()
            .post(format!("{}/v1/messages", rig.url))
            .header("x-cdeck-token", token)
            .header("x-cdeck-profile", "glm")
            .bearer_auth("made-up-key")
            .body(body.to_string());
        let reply = sent.send().await.unwrap();
        (reply.status().as_u16(), reply.text().await.unwrap())
    };
    // Without the router's token a request may only spend its own login, and this one is not
    // Anthropic's.
    let (status, said) = ask("wrong").await;
    assert_eq!(status, 503);
    assert!(said.contains("an account of Z.ai"), "{said}");
    let (status, said) = ask(TOKEN).await;
    assert_eq!(status, 200, "{said}");
    let asked = asked.lock().unwrap();
    assert!(!asked.iter().any(|a| a == "Anthropic"), "{asked:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_provider_without_a_model_is_a_refusal_that_says_so() {
    let (base, asked) = zai(&[]);
    let rig = Rig::new(&base).await;
    rig.add_zai();
    let (status, _, said) = rig.turn().await;
    assert_eq!(status, 503);
    assert!(said.contains("no Z.ai model"), "{said}");
    assert!(asked.lock().unwrap().iter().all(|a| a == "models"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_check_goes_to_a_claude_plan_before_a_helper() {
    let (base, _) = zai(&["glm-5.4", "glm-5.3-flash"]);
    let rig = Rig::new(&base).await;
    rig.add_zai();
    assert_eq!(rig.turn().await.0, 200);
    let own = LocalServer {
        name: "own".into(),
        url: base.clone(),
        model: "m".into(),
        context_window: None,
        tools: true,
        serves: Tier::T4,
    };
    let has = |accounts: Vec<Account>| {
        let snapshot = &mut rig.router.routing.lock().unwrap().snapshot;
        snapshot.accounts = accounts;
        snapshot.ranked.clear();
        snapshot.local = vec![own.clone()];
    };
    let ask = async |why: &str, from: &str| {
        let body = json!({ "model": "T4", "stream": true, "max_tokens": 9,
            "messages": [{ "role": "user", "content": "hello" }] });
        let sent = web_client()
            .post(format!("{}/v1/messages", rig.url))
            .header("x-cdeck-token", &rig.ticket)
            .header("x-cdeck-why", why)
            .header("x-cdeck-profile", from)
            .body(body.to_string());
        let reply = sent.send().await.unwrap();
        let plan = reply.headers().get("x-cdeck-program");
        let plan = plan.map_or("", |plan| plan.to_str().unwrap()).to_owned();
        (reply.status().as_u16(), plan)
    };
    let plan = Account {
        name: "plan".into(),
        provider: ProviderId::Anthropic,
        eligible: vec![Tier::T4],
    };
    let helper = (200, String::new());
    has(vec![plan]);
    assert_eq!(ask("question", "glm").await, helper);
    assert_eq!(ask("command check", "glm").await, (421, "plan".to_owned()));
    assert_eq!(
        ask("command check", "own").await,
        helper,
        "it stays at home"
    );
    has(vec![]);
    assert_eq!(
        ask("command check", "glm").await,
        helper,
        "no plan has room"
    );
}
