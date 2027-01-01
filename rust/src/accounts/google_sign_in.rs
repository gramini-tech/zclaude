//! The owner's sign-in to Google for the fleet: it shows who they are, by name and address, and gives
//! cdeck nothing else of theirs. The daemon runs it in the browser, as it runs every sign-in of its own.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use super::login_flow::{self, GOOGLE, ended};
use super::oauth::browser::{Callback, Flow};
use super::oauth::http::{self, Body, CALL, Request};
use super::oauth::login::Tokens;
use super::oauth::refusal::Refusal;
use super::oauth::{Fault, Options, Port};
use crate::fleet::cloud::account::{Place, Program};

const BACK: &str = "/callback";
const NAME: &str = "Google";

/// The address as a person writes it, in full. Without a seal only a deck on this machine is taken.
fn in_full(given: &str) -> Option<String> {
    let given = given.trim().trim_end_matches('/');
    let start = if given.contains("://") {
        ""
    } else {
        "https://"
    };
    let given = format!("{start}{given}");
    let url = url::Url::parse(&given).ok()?;
    let is_here = matches!(url.host_str(), Some("127.0.0.1" | "localhost"));
    let is_safe = url.scheme() == "https" || (url.scheme() == "http" && is_here);
    is_safe.then_some(given)
}

/// What a browser deck says of itself, with the address where it does.
fn place_in(mut said: Value, address: &str) -> Option<Place> {
    let of = said.as_object_mut()?;
    of.insert("address".to_owned(), json!(address));
    serde_json::from_value(said).ok()
}

/// What the browser deck at `address` says of itself.
fn place(address: &str) -> Result<Place, Fault> {
    let wrong = || Fault::Again(format!("{address} is not the address of a browser deck."));
    let address = in_full(address).ok_or_else(wrong)?;
    let answer = http::send(&Request::get(&format!("{address}/cdeck.json"), &[]), CALL)?;
    let said = answer.json().filter(|_| answer.ok());
    let place = said.and_then(|said| place_in(said, &address));
    place.ok_or_else(wrong)
}

/// What shows who the person is, for the code that the browser came back with.
fn exchange(program: &Program, flow: &Asked, back: &Callback) -> Result<String, Fault> {
    let body = Body::form(&[
        ("grant_type", "authorization_code"),
        ("code", &back.code),
        ("redirect_uri", &flow.redirect),
        ("client_id", &program.client_id),
        ("client_secret", &program.client_secret),
        ("code_verifier", &flow.verifier),
    ]);
    let answer = http::send(&Request::post_form(&program.token_uri, body), CALL)?;
    let proof = Tokens::from_reply(&answer).and_then(|tokens| tokens.id_token);
    proof.ok_or_else(|| {
        let why = Refusal::of(&answer).text(answer.status);
        Fault::Again(format!("Google refused the sign-in: {why}"))
    })
}

struct Asked {
    redirect: String,
    verifier: String,
}

fn signed_in(
    program: &Program,
    cancelled: &dyn Fn() -> bool,
    show: &dyn Fn(&str),
) -> Result<String, Fault> {
    let flow = Flow::start(Port::Free, BACK, NAME)?;
    let choose = [("prompt", "select_account")];
    show(&flow.url(
        &program.auth_uri,
        &program.client_id,
        "openid email",
        &choose,
    )?);
    let asked = Asked {
        redirect: flow.redirect.clone(),
        verifier: flow.pkce.verifier.clone(),
    };
    flow.wait(&Options::default(), cancelled, |back| {
        exchange(program, &asked, back)
    })
}

/// Begin a sign-in for the browser deck at `address`; `then` makes of it, and of what shows who the
/// person is, what [`login_flow::view`] shows as its result.
pub fn start(
    address: String,
    then: impl FnOnce(Place, &str) -> Result<Value, String> + Send + 'static,
) -> Value {
    let stop = Arc::new(AtomicBool::new(false));
    let (id, started_at_ms) = login_flow::open(GOOGLE, Arc::clone(&stop));
    std::thread::spawn(move || {
        let cancelled = || stop.load(Ordering::Relaxed);
        let show = |url: &str| login_flow::shown(GOOGLE, id, url, None);
        let signed = place(&address).and_then(|place| {
            let proof = signed_in(&place.client, &cancelled, &show)?;
            Ok((place, proof))
        });
        if login_flow::judging(GOOGLE, id) {
            let signed = signed.map_err(|why| why.to_string());
            let done = signed.and_then(|(place, proof)| then(place, &proof));
            login_flow::done(GOOGLE, id, done.unwrap_or_else(|why| ended(&why)));
        }
    });
    json!({ "state": "waiting", "startedAtMs": started_at_ms })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_taken_as_it_is_typed_and_never_one_that_anybody_could_read_along() {
        let whole = Some("https://deck.example.com".to_owned());
        assert_eq!(in_full(" deck.example.com/ "), whole);
        assert_eq!(in_full("https://deck.example.com"), whole);
        assert_eq!(in_full("http://deck.example.com"), None);
        assert!(in_full("http://127.0.0.1:8787").is_some());
        assert_eq!(in_full("no address"), None);
    }
}
