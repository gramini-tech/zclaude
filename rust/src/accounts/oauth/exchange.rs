//! The code that a sign-in page gave, for tokens.

use super::browser::Callback;
use super::http::{self, Body, CALL, Reply};
use super::login::{Tokens, for_tokens};
use super::refusal::Refusal;
use super::sign_in::{Asked, At};
use super::{Fault, Refresh, Row, dpop};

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
        None => http::send(&for_tokens(row, &urls.token, body), CALL)?,
    };
    Ok(Issued {
        client_id: client_id.to_owned(),
        tokens: tokens_of(row, &reply)?,
    })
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
    let failure = Refusal::of(reply);
    let label = row.label;
    let message = if failure.error.eq_ignore_ascii_case("invalid_grant") {
        format!(
            "The authorization code was refused (invalid_grant). Codes are single-use and expire quickly; start the {label} sign-in again."
        )
    } else {
        let why = failure.text(reply.status);
        format!("{label} refused the sign-in: {why}")
    };
    if reply.status >= 500 {
        Fault::Later(message)
    } else {
        Fault::Again(message)
    }
}
