//! The owner's sign-in to Google for the fleet: to their browser deck, which learns who they are and gets
//! nothing else of theirs, or to a folder of cdeck's own in their Drive ([`super::google_drive`]). The daemon
//! runs it in the browser, as it runs every sign-in of its own.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use super::login_flow::{self, GOOGLE, ended};
use super::oauth::browser::{Callback, Flow};
use super::oauth::http::{self, Body, CALL, Request};
use super::oauth::login::Tokens;
use super::oauth::refusal::Refusal;
use super::oauth::{Fault, Options, Port};
use crate::fleet::cloud::account::Place;
use crate::fleet::google::Program;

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

/// What is asked of Google: the parts of an account, and how it is to ask the person.
pub(super) struct Asks {
    pub(super) scope: &'static str,
    pub(super) how: &'static [(&'static str, &'static str)],
}

/// Who the person is, and no more.
const WHO: Asks = Asks {
    scope: "openid email",
    how: &[("prompt", "select_account")],
};

/// A sign-in that runs: whether it was given up, and where its address is shown.
pub(super) struct Running {
    id: u64,
    stop: Arc<AtomicBool>,
}

impl Running {
    /// What Google gives `program` for the code that the browser came back with.
    fn exchange(program: &Program, sent: [&str; 2], back: &Callback) -> Result<Tokens, Fault> {
        let [redirect, verifier] = sent;
        let body = Body::form(&[
            ("grant_type", "authorization_code"),
            ("code", &back.code),
            ("redirect_uri", redirect),
            ("client_id", &program.client_id),
            ("client_secret", &program.client_secret),
            ("code_verifier", verifier),
        ]);
        let answer = http::send(&Request::post_form(&program.token_uri, body), CALL)?;
        Tokens::from_reply(&answer).ok_or_else(|| {
            let why = Refusal::of(&answer).text(answer.status);
            Fault::Again(format!("Google refused the sign-in: {why}"))
        })
    }

    /// Have the person sign in to `program` in the browser.
    pub(super) fn signs_in(&self, program: &Program, asks: &Asks) -> Result<Tokens, Fault> {
        let flow = Flow::start(Port::Free, BACK, NAME)?;
        let url = flow.url(&program.auth_uri, &program.client_id, asks.scope, asks.how)?;
        login_flow::shown(GOOGLE, self.id, &url, None);
        let (redirect, verifier) = (flow.redirect.clone(), flow.pkce.verifier.clone());
        let is_given_up = || self.stop.load(Ordering::Relaxed);
        flow.wait(&Options::default(), &is_given_up, |back| {
            Self::exchange(program, [&redirect, &verifier], back)
        })
    }
}

/// Begin a sign-in that goes as `signs_in` says; `then` makes of it what [`login_flow::view`] shows as its
/// result.
pub(super) fn start<T>(
    signs_in: impl FnOnce(&Running) -> Result<T, Fault> + Send + 'static,
    then: impl FnOnce(T) -> Result<Value, String> + Send + 'static,
) -> Value {
    let stop = Arc::new(AtomicBool::new(false));
    let (id, started_at_ms) = login_flow::open(GOOGLE, Arc::clone(&stop));
    std::thread::spawn(move || {
        let signed = signs_in(&Running { id, stop });
        if login_flow::judging(GOOGLE, id) {
            let done = signed.map_err(|why| why.to_string()).and_then(then);
            login_flow::done(GOOGLE, id, done.unwrap_or_else(|why| ended(&why)));
        }
    });
    json!({ "state": "waiting", "startedAtMs": started_at_ms })
}

/// A sign-in for the browser deck at `address`; `then` goes on with the deck, and what shows who the person is.
pub fn at_a_deck(
    address: String,
    then: impl FnOnce(Place, &str) -> Result<Value, String> + Send + 'static,
) -> Value {
    let signs_in = move |running: &Running| {
        let place = place(&address)?;
        let proof = running.signs_in(&place.client, &WHO)?.id_token;
        let none = || Fault::Again("Google did not say who you are. Sign in again.".to_owned());
        Ok((place, proof.ok_or_else(none)?))
    };
    start(signs_in, |(place, proof)| then(place, &proof))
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
