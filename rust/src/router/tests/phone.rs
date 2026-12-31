//! A phone on the deck: signed in with a code over an address with `https`, and told by a push
//! service that is a test's own.

#![cfg(unix)]

use std::time::Duration;

use reqwest::header::{HeaderMap, SET_COOKIE};
use serde_json::{Value, json};

use super::deck_contract::{Machine, TOKEN, is, model};
use crate::link::{Links, Pace};
use crate::model::env::Env;
use crate::model::testkit::web_client;
use crate::model::testkit::{Answer, http_server};
use crate::model::time::now_ms;
use crate::phone::push::{Address, tests::Browser};
use crate::phone::turns::Wish;
use crate::phone::{round, subscribe};

const FRONT: &str = "deck.example.net";

/// A browser that came through the address with `https`: what the proxy passes on.
struct Phone<'a> {
    machine: &'a Machine,
    http: reqwest::Client,
    cookies: String,
    csrf: String,
}

impl<'a> Phone<'a> {
    async fn new(machine: &'a Machine) -> Self {
        let front = json!({ "front": format!("https://{FRONT}/some/where") });
        let set = machine.request("PUT", "devices/front", TOKEN).json(&front);
        let set: Value = set.send().await.unwrap().json().await.unwrap();
        assert_eq!(set["front"], format!("https://{FRONT}"));
        Self {
            machine,
            http: web_client(),
            cookies: String::new(),
            csrf: String::new(),
        }
    }

    fn ask(&self, method: &str, path: &str) -> reqwest::RequestBuilder {
        let method = method.parse().unwrap();
        self.http
            .request(method, format!("{}{path}", self.machine.url))
            .header("host", FRONT)
            .header("cookie", &self.cookies)
            .header("user-agent", "Mozilla/5.0 (iPhone; CPU iPhone OS 19_0)")
    }

    async fn status(&self, method: &str, path: &str) -> u16 {
        self.ask(method, path)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    }

    fn write(&self, method: &str, path: &str, origin: &str) -> reqwest::RequestBuilder {
        self.ask(method, path)
            .header("origin", origin)
            .header("x-cdeck-csrf", &self.csrf)
            .json(&json!({}))
    }

    async fn type_code(&self, code: &str, origin: &str) -> reqwest::Response {
        self.ask("POST", "/__cdeck/app/enter")
            .header("origin", origin)
            .json(&json!({ "code": code }))
            .send()
            .await
            .unwrap()
    }

    fn take(&mut self, headers: &HeaderMap) -> Vec<String> {
        let set: Vec<String> = headers
            .get_all(SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect();
        let pairs: Vec<&str> = set.iter().map(|c| c.split(';').next().unwrap()).collect();
        self.cookies = pairs.join("; ");
        self.csrf = pairs[1].split_once('=').unwrap().1.to_owned();
        set
    }
}

async fn code(machine: &Machine) -> String {
    let (status, said) = machine
        .call("POST", "devices/code", TOKEN, &json!({}))
        .await;
    assert_eq!(status, 200, "{said}");
    said["code"].as_str().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_signs_in_once_with_a_code_and_does_there_what_a_page_does() {
    let machine = Machine::new().await;
    let mut phone = Phone::new(&machine).await;
    let secure = format!("https://{FRONT}");

    let first = phone.ask("GET", "/__cdeck/app").send().await.unwrap();
    assert_eq!(first.status(), 401);
    let csp = first.headers()["content-security-policy"].to_str().unwrap();
    assert!(
        csp.contains("manifest-src 'self'"),
        "it is put on the Home Screen from here"
    );
    let page = first.text().await.unwrap();
    assert!(page.contains("cdeck setup phone") && page.contains("manifest.webmanifest"));
    for open in [
        "manifest.webmanifest",
        "icon-192.png",
        "enter.js",
        "app.css",
    ] {
        assert_eq!(
            phone.status("GET", &format!("/__cdeck/app/{open}")).await,
            200,
            "{open}"
        );
    }
    assert_eq!(phone.status("GET", "/__cdeck/app/shell.js").await, 401);
    assert_eq!(phone.status("GET", "/__cdeck/api/devices").await, 401);

    let code = code(&machine).await;
    let elsewhere = phone.type_code(&code, "https://evil.example").await;
    assert_eq!(elsewhere.status(), 403, "typed on another page");
    assert_eq!(phone.type_code("abcd-efgh", &secure).await.status(), 403);
    let entered = phone.type_code(&code, &secure).await;
    assert_eq!(entered.status(), 200);
    let set = phone.take(entered.headers());
    assert!(
        set.iter().all(|c| c.contains("SameSite=Strict; Secure")),
        "{set:?}"
    );
    assert!(set[0].contains("HttpOnly") && !set[1].contains("HttpOnly"));
    assert_eq!(phone.type_code(&code, &secure).await.status(), 403, "once");

    let page = phone.ask("GET", "/__cdeck/app").send().await.unwrap();
    assert_eq!(page.status(), 200);
    assert_eq!(
        page.headers().get_all(SET_COOKIE).iter().count(),
        2,
        "it stays from now on"
    );
    let csp = page.headers()["content-security-policy"].to_str().unwrap();
    assert!(csp.contains("worker-src 'self'") && csp.contains("manifest-src 'self'"));
    let worker = phone
        .ask("GET", "/__cdeck/app/worker.js")
        .send()
        .await
        .unwrap();
    assert_eq!(worker.headers()["service-worker-allowed"], "/__cdeck/app");
    let list = phone
        .ask("GET", "/__cdeck/api/devices")
        .send()
        .await
        .unwrap();
    let list: Value = list.json().await.unwrap();
    assert_eq!(
        (&list["devices"][0]["name"], &list["devices"][0]["me"]),
        (&json!("iPhone"), &json!(true))
    );

    let path = "/__cdeck/api/devices/notices";
    let plain = phone.write("DELETE", path, &format!("http://{FRONT}"));
    assert_eq!(
        plain.send().await.unwrap().status(),
        403,
        "not this page's origin"
    );
    let own = phone.write("DELETE", path, &secure);
    assert_eq!(own.send().await.unwrap().status(), 200);
    for (method, path) in [("POST", "code"), ("PUT", "front")] {
        let asked = phone.write(method, &format!("/__cdeck/api/devices/{path}"), &secure);
        assert_eq!(
            asked.send().await.unwrap().status(),
            403,
            "{path} by a page"
        );
    }

    let out = machine
        .request("DELETE", "devices/iPhone", TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(out.status(), 200);
    assert_eq!(phone.status("GET", "/__cdeck/api/devices").await, 401);
}

/// A proxy on this machine passes on what anybody on the network asks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_address_with_https_leads_to_the_page_and_to_nothing_else() {
    let machine = Machine::new().await;
    assert_eq!(
        web_client()
            .get(format!("{}/__cdeck/app", machine.url))
            .header("host", FRONT)
            .send()
            .await
            .unwrap()
            .status(),
        403,
        "no such address was set up"
    );
    let phone = Phone::new(&machine).await;
    for (method, path) in [
        ("POST", "/v1/messages"),
        ("GET", "/v1/models"),
        ("POST", "/__cdeck/ticket"),
        ("GET", "/"),
    ] {
        assert_eq!(phone.status(method, path).await, 403, "{path}");
    }
    let none = machine
        .request("PUT", "devices/front", TOKEN)
        .json(&json!({ "front": null }));
    assert_eq!(none.send().await.unwrap().status(), 200);
    assert_eq!(phone.status("GET", "/__cdeck/app").await, 403);
    let bad = machine.request("PUT", "devices/front", TOKEN);
    let bad = bad.json(&json!({ "front": "http://deck.example.net" }));
    assert_eq!(bad.send().await.unwrap().status(), 400);
}

async fn alone() -> Machine {
    Machine::linked(model(), |home, _| {
        let links = Links::new(home.clone(), Env::from_pairs([]), Pace::USUAL);
        Some(std::sync::Arc::new(links))
    })
    .await
}

const fn wish(finished: bool) -> Wish {
    Wish {
        finished,
        quiet: None,
    }
}

fn at(url: &str, path: &str) -> Address {
    Browser::new().at(&format!("{url}/{path}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_team_that_finished_and_stands_still_is_told_once_to_those_who_want_it() {
    let machine = alone().await;
    let (url, seen) = http_server(|_| Answer::status(201, ""));
    let router = machine.router();
    let devices = &router.control.devices;
    // Neither has a cookie of its own yet: a page that was opened by a link.
    for (path, finished) in [("all", true), ("asks", false)] {
        let entered = subscribe(router, None, "Android", (at(&url, path), wish(finished))).await;
        let entered = entered.unwrap().expect("it is signed in to stay with that");
        assert!(devices.known(&entered.id, 1).is_some());
    }
    let took = || -> Vec<String> {
        let all = seen.lock().unwrap();
        all.iter().map(|one| one.target.clone()).collect()
    };
    assert_eq!(
        took(),
        ["/all", "/asks"],
        "a first notice, before it is taken for told"
    );

    machine.open("t1", "native").await;
    machine.say("t1", "p1", "What is here?").await;
    machine.read("t1", 0, is("ended")).await;
    let is_idle = || {
        let deck = router.links.as_ref().unwrap().machines();
        deck["machines"][0]["is"]["teams"][0]["now"]["state"] == "idle"
    };
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while !is_idle() {
        assert!(
            std::time::Instant::now() < until,
            "the deck does not say so"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let next = round(router, devices, now_ms()).unwrap();
    assert!(next > Duration::from_secs(500), "{next:?}");
    let later = now_ms() + 11 * 60_000;
    for _ in 0..2 {
        round(router, devices, later);
    }
    let until = std::time::Instant::now() + Duration::from_secs(5);
    while took().len() < 3 && std::time::Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(took(), ["/all", "/asks", "/all"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_browser_that_no_notice_reaches_is_not_taken_for_told() {
    let machine = alone().await;
    let (url, _) = http_server(|_| Answer::status(403, "no"));
    let router = machine.router();
    let refused = subscribe(router, None, "Android", (at(&url, "x"), wish(true))).await;
    let error = refused.unwrap_err();
    assert!(error.message.contains("403"), "{}", error.message);
    assert_eq!(router.control.devices.list(None)["devices"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_sends_a_file_as_bytes_and_no_page_of_another_site_can() {
    let machine = Machine::new().await;
    let mut phone = Phone::new(&machine).await;
    let secure = format!("https://{FRONT}");
    let code = code(&machine).await;
    let entered = phone.type_code(&code, &secure).await;
    phone.take(entered.headers());
    machine.open("t1", "native").await;
    let give = async |kind: &str, csrf: &str| {
        let ask = phone.ask("POST", "/__cdeck/api/sessions/t1/piles");
        let ask = ask.header("origin", &secure).header("content-type", kind);
        let ask = ask.header("x-cdeck-csrf", csrf).body("%PDF-1.7");
        ask.send().await.unwrap().status().as_u16()
    };
    assert_eq!(give("application/octet-stream", &phone.csrf).await, 200);
    assert_eq!(give("application/octet-stream", "guessed").await, 403);
    assert_eq!(give("text/plain", &phone.csrf).await, 403);
}
