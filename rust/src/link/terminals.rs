//! The terminals of this machine, for a person who has shown that they are one: a browser that was let
//! in with a code, here or on the line of another machine of the fleet. The router's token opens none:
//! every routed window of Claude Code has it in its environment, and so has what an agent starts there.

use std::sync::Arc;

use http::{Extensions, HeaderName, HeaderValue, Method, Request, Response, Uri};
use hyper::body::Incoming;
use serde::Deserialize;

use super::Links;
use super::page::By;
use crate::model::api::{ApiError, ErrorKind, Reply};
use crate::model::time::now_ms;
use crate::router::server::{Body, Router, json_body, said};
use crate::session::ids::SessionId;
use crate::terminal::holder::Given;
use crate::terminal::kept::{Terminals, looked_at};
use crate::wire::over::is_call;

/// What the calls begin with, after `/__cdeck/api/`.
pub(super) const AREA: &str = "terminals";
/// Who asks, as one machine of the fleet tells another.
const WHO: HeaderName = HeaderName::from_static("x-cdeck-by");

/// Whether a call, whose path after `/__cdeck/api/` is `rest`, is about terminals.
pub(super) fn is_about(rest: &str) -> bool {
    rest.split('/').next() == Some(AREA)
}

/// Tell another machine who asks it at `uri`, where that is about terminals.
pub(super) fn tell_who(uri: &Uri, known: &Extensions, to: &mut Request<Body>) {
    let about = uri
        .path()
        .strip_prefix("/__cdeck/api/")
        .filter(|rest| is_about(rest));
    let by = about.and_then(|_| HeaderValue::from_str(&known.get::<By>()?.0).ok());
    if let Some(by) = by {
        to.headers_mut().insert(WHO, by);
    }
}

/// Take another machine's word for who asks. Its line is pinned to its key, and no surface has one.
pub(super) fn hear_who(request: &mut Request<Incoming>) {
    let by = request.headers_mut().remove(WHO);
    let by = by.and_then(|by| by.to_str().map(str::to_owned).ok());
    if let Some(by) = by.filter(|by| !by.is_empty()) {
        request.extensions_mut().insert(By(by));
    }
}

fn nobody() -> ApiError {
    let why = "A terminal opens only for somebody who has given the six digits.";
    ApiError::new(ErrorKind::Forbidden, why)
        .with_hint("Open the deck in a browser, or `cdeck resume` in a terminal.")
}

/// What is wanted of a new one.
#[derive(Deserialize)]
struct Wanted {
    session: Option<String>,
    folder: Option<String>,
    cols: u32,
    rows: u32,
}

#[derive(Deserialize)]
struct Opens {
    #[serde(default)]
    password: String,
}

impl Links {
    /// `GET terminals`, `POST terminals`, `POST terminals/{id}/unlock`, `DELETE terminals/{id}`, and the
    /// gRPC call `terminals/{id}/line` of who looks at one. `rest` is what follows `terminals`.
    pub(super) async fn about_terminals(
        &self,
        router: &Arc<Router>,
        rest: &str,
        request: Request<Incoming>,
    ) -> Response<Body> {
        let Some(By(by)) = request.extensions().get::<By>().cloned() else {
            return said(Err(nobody()));
        };
        let Some(all) = &router.terminals else {
            return said(Err(ApiError::not_found("There are no terminals here.")));
        };
        let (id, what) = rest.split_once('/').unwrap_or((rest, ""));
        if what == "line" && is_call(&request) {
            return looked_at(all, id, request).await;
        }
        let method = request.method().clone();
        let body = match json_body(request).await {
            Ok(body) => body,
            Err(refused) => return refused,
        };
        let by = self.name_of(&by);
        said(match (method, id, what) {
            (Method::GET, "", "") => Ok(all.list()),
            (Method::POST, "", "") => opened(router, all, body, by).await,
            (Method::POST, id, "unlock") => match serde_json::from_value(body) {
                Ok(Opens { password }) => all.unlock(id, &password).await,
                // What was sent is a password: it is not said back.
                Err(_) => Err(ApiError::invalid("that is no password")),
            },
            (Method::DELETE, id, "") if !id.is_empty() => all.end(id, &by).await,
            _ => Err(ApiError::not_found("no such endpoint")),
        })
    }

    /// What the browser with the key `by` is called; whoever has none has said their name.
    fn name_of(&self, by: &str) -> String {
        let kept = self.kept();
        let browser = kept.and_then(|kept| kept.held.entries.browser(by, now_ms()));
        browser.map_or_else(|| by.to_owned(), |browser| browser.called)
    }
}

async fn opened(
    router: &Arc<Router>,
    all: &Arc<Terminals>,
    body: serde_json::Value,
    by: String,
) -> Reply {
    let wanted: Wanted =
        serde_json::from_value(body).map_err(|error| ApiError::invalid(error.to_string()))?;
    let sessions = router.sessions.as_ref();
    let sessions = sessions.ok_or_else(|| ApiError::not_found("There are no sessions here."))?;
    let session = wanted.session.unwrap_or_default();
    let of = (!session.is_empty()).then(|| SessionId::from(&*session));
    let folder = sessions.folder_for(of, wanted.folder).await?;
    all.open(Given {
        folder: folder.to_string_lossy().into_owned(),
        by,
        cols: wanted.cols,
        rows: wanted.rows,
        session,
        ..Given::default()
    })
    .await
}
