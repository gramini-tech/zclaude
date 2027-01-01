//! The code that a sign-in page gave, for tokens.

use std::time::Duration;

use super::browser::Callback;
use super::http::{self, Body, CALL, Reply, Request};
use super::login::{Tokens, for_tokens};
use super::refusal::Refusal;
use super::sign_in::{Asked, At};
use super::{Fault, Refresh, Row, dpop};

/// After how long a code is given once more, each time that the company does not know it. The
/// browser brings a code in the moment in which it is made, and a good one was refused so.
const ONCE_MORE: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(3)];

/// What the token endpoint gave, and under which client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Issued {
    pub tokens: Tokens,
    pub client_id: String,
}

/// A code for tokens: the PKCE verifier proves this is the app that asked. `OpenAI` answers
/// with the client it issued on the callback, and that is the one the code is for.
pub(super) fn exchange(at: At<'_>, asked: &Asked, callback: &Callback) -> Result<Issued, Fault> {
    let At { row, urls, app } = at;
    let issued = callback.get("client_id");
    let issued = issued.filter(|_| row.client.app_name().is_some());
    let client_id = issued.unwrap_or(app.id);
    let fields = [
        ("grant_type", "authorization_code"),
        ("code", callback.code.as_str()),
        ("redirect_uri", asked.redirect.as_str()),
        ("client_id", client_id),
        ("code_verifier", asked.verifier.as_str()),
    ];
    let more = [
        app.secret.map(|secret| ("client_secret", secret)),
        (row.refresh == Refresh::Resource).then_some(("resource", row.api_base)),
        callback
            .get("state")
            .filter(|_| row.refresh == Refresh::Json)
            .map(|state| ("state", state)),
    ];
    let fields: Vec<_> = fields
        .into_iter()
        .chain(more.into_iter().flatten())
        .collect();
    let body = Body::form(&fields);
    let reply = match &asked.key {
        Some(key) => dpop::exchange(&urls.token, &body, key, &callback.code)?,
        None => given(&for_tokens(row, &urls.token, body), &ONCE_MORE)?,
    };
    Ok(Issued {
        client_id: client_id.to_owned(),
        tokens: tokens_of(row, &reply)?,
    })
}

/// The answer to a code, which is given again after each of `waits` while nobody knows it.
fn given(request: &Request<'_>, waits: &[Duration]) -> Result<Reply, Fault> {
    let mut reply = http::send(request, CALL)?;
    for wait in waits {
        if reply.ok() || Refusal::of(&reply).error != "invalid_grant" {
            break;
        }
        std::thread::sleep(*wait);
        reply = http::send(request, CALL)?;
        let waited_ms = wait.as_millis();
        tracing::info!(
            status = reply.status,
            waited_ms,
            "a code was given once more"
        );
    }
    Ok(reply)
}

fn tokens_of(row: &Row, reply: &Reply) -> Result<Tokens, Fault> {
    let refused = (!reply.ok()).then(|| refused_by(row, reply));
    refused.map_or(Ok(()), Err)?;
    Tokens::from_reply(reply).ok_or_else(|| {
        Fault::Later(format!(
            "{} answered the sign-in without an access token.",
            row.label
        ))
    })
}

fn refused_by(row: &Row, reply: &Reply) -> Fault {
    let why = Refusal::of(reply).text(reply.status);
    let asked = reply.header("request-id");
    tracing::warn!(company = row.name, status = reply.status, %why, asked, "a sign-in was refused");
    let message = format!("{} refused the sign-in: {why}", row.label);
    if reply.status >= 500 {
        Fault::Later(message)
    } else {
        Fault::Again(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testkit::{Answer, http_server};

    /// What comes of a code that the company knows from the `known`th time on, and how often it was given.
    fn after(known: usize, refusal: &'static str) -> (u16, usize) {
        let times = std::sync::atomic::AtomicUsize::new(1);
        let (base, seen) = http_server(move |_| {
            let time = times.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if time < known {
                Answer::status(400, refusal)
            } else {
                Answer::ok(&serde_json::json!({ "access_token": "t-1" }))
            }
        });
        let body = Body::form(&[("code", "c-1")]);
        let waits = [Duration::from_millis(1); 2];
        let reply = given(&Request::post_form(&base, body), &waits).unwrap();
        let seen = seen.lock().unwrap();
        assert!(
            seen.iter()
                .all(|a| a.form("code").as_deref() == Some("c-1"))
        );
        (reply.status, seen.len())
    }

    #[test]
    fn a_code_that_is_not_known_yet_is_given_twice_more_and_another_refusal_stands() {
        let unknown =
            r#"{"error":"invalid_grant","error_description":"Invalid 'code' in request."}"#;
        assert_eq!(after(1, unknown), (200, 1));
        assert_eq!(after(2, unknown), (200, 2));
        assert_eq!(after(3, unknown), (200, 3));
        assert_eq!(after(4, unknown), (400, 3));
        assert_eq!(after(2, r#"{"error":"invalid_client"}"#), (400, 1));
    }
}
