//! The owner's sign-in to Google, which gives cdeck a folder of its own in their Drive and
//! nothing else of it. The daemon runs it in the browser, as it runs every other sign-in of its own.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use super::google_program::program;
use super::login_flow::{self, DRIVE, Running, ended};
use super::oauth::browser::{Callback, Flow};
use super::oauth::http::{self, Body, CALL, Request};
use super::oauth::login::Tokens;
use super::oauth::pkce::jwt_payload;
use super::oauth::refusal::Refusal;
use super::oauth::{Fault, Options, Port};
use crate::fleet::google::{Program, SignIn};
use crate::model::env::Env;
use crate::model::paths::Home;

/// The one part of Drive that is asked for.
const FOLDER: &str = "https://www.googleapis.com/auth/drive.appdata";
const BACK: &str = "/callback";
const NAME: &str = "Google Drive";

/// The code that the browser came back with, for a sign-in that lasts.
fn exchange(program: Program, flow: &Asked, back: &Callback) -> Result<SignIn, Fault> {
    let body = Body::form(&[
        ("grant_type", "authorization_code"),
        ("code", &back.code),
        ("redirect_uri", &flow.redirect),
        ("client_id", &program.client_id),
        ("client_secret", &program.client_secret),
        ("code_verifier", &flow.verifier),
    ]);
    let answer = http::send(&Request::post_form(&program.token_uri, body), CALL)?;
    let tokens = Tokens::from_reply(&answer).ok_or_else(|| {
        let why = Refusal::of(&answer).text(answer.status);
        Fault::Again(format!("Google refused the sign-in: {why}"))
    })?;
    let scope = tokens.scope.unwrap_or_default();
    let is_allowed = scope.split(' ').any(|one| one == FOLDER);
    let not = || {
        let why = "Google Drive was not allowed. Sign in again and tick the box for it.";
        Fault::Again(why.to_owned())
    };
    is_allowed.then_some(()).ok_or_else(not)?;
    let who = tokens.id_token.as_deref().and_then(jwt_payload);
    let email = who.as_ref().and_then(|who| who.get("email")?.as_str());
    let lasts = || Fault::Again("Google gave no lasting sign-in. Sign in again.".to_owned());
    Ok(SignIn {
        refresh_token: tokens.refresh_token.ok_or_else(lasts)?,
        email: email.unwrap_or_default().to_owned(),
        client: program,
    })
}

struct Asked {
    redirect: String,
    verifier: String,
}

fn signed_in(
    program: Program,
    cancelled: &dyn Fn() -> bool,
    show: &dyn Fn(&str),
) -> Result<SignIn, Fault> {
    let flow = Flow::start(Port::Free, BACK, NAME)?;
    let scope = format!("openid email {FOLDER}");
    let lasting = [("access_type", "offline"), ("prompt", "consent")];
    show(&flow.url(&program.auth_uri, &program.client_id, &scope, &lasting)?);
    let asked = Asked {
        redirect: flow.redirect.clone(),
        verifier: flow.pkce.verifier.clone(),
    };
    flow.wait(&Options::default(), cancelled, |back| {
        exchange(program, &asked, back)
    })
}

/// Begin a sign-in; `then` makes of it what [`login_flow::view`] shows as its result.
pub fn start(
    home: &Home,
    env: &Env,
    then: impl FnOnce(SignIn) -> Result<Value, String> + Send + 'static,
) -> Value {
    let stop = Arc::new(AtomicBool::new(false));
    let (id, started_at_ms) = login_flow::open(DRIVE, Running::Ours(Arc::clone(&stop)));
    let (home, env) = (home.clone(), env.clone());
    std::thread::spawn(move || {
        let cancelled = || stop.load(Ordering::Relaxed);
        let show = |url: &str| login_flow::shown(DRIVE, id, url, None);
        let signed = program(&home, &env).and_then(|is| signed_in(is, &cancelled, &show));
        if login_flow::judging(DRIVE, id) {
            let done = signed.map_err(|why| why.to_string()).and_then(then);
            login_flow::done(DRIVE, id, done.unwrap_or_else(|why| ended(&why)));
        }
    });
    json!({ "state": "waiting", "startedAtMs": started_at_ms })
}

/// End the sign-in at Google, wherever a copy of it is.
///
/// # Errors
///
/// Google was not told.
pub fn revoke(is: &SignIn) -> Result<(), String> {
    let at = is.client.revoke_uri.as_deref();
    let at = at.ok_or("it is not known where Google ends a sign-in")?;
    let body = Body::form(&[("token", &is.refresh_token)]);
    let answer = http::send(&Request::post_form(at, body), CALL);
    let answer = answer.map_err(|why| why.to_string())?;
    // A sign-in that has ended already is refused as one that is not known.
    let is_ended = matches!(answer.status, 200..=299 | 400);
    let why = || {
        format!(
            "Google answered {} to the end of the sign-in",
            answer.status
        )
    };
    is_ended.then_some(()).ok_or_else(why)
}
