//! What lets a terminal window open terminals on other machines: the six digits, asked for anew at each
//! opening. The router's token is not enough, since each routed window of Claude Code has it among its
//! variables. Right digits give a pass, which the program that asked for it keeps in its memory.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use http::{HeaderName, Request, Response};
use hyper::body::Incoming;
use serde_json::{Value, json};

use super::Links;
use super::enter::Counts;
use super::page::By;
use crate::model::api::{ApiError, ErrorKind, Reply};
use crate::model::cipher::random;
use crate::model::paths::hex;
use crate::model::time::now_ms;
use crate::router::server::{Body, Router, json_body, said};

/// What is called to get one, after `terminals/`.
pub(super) const ENTER: &str = "enter";
const PASS: HeaderName = HeaderName::from_static("x-cdeck-pass");
/// As long as a terminal that nobody uses stays open.
const LASTS_MS: i64 = 12 * 60 * 60 * 1000;

/// Until when each pass holds.
#[derive(Default)]
pub(super) struct Passes(Mutex<HashMap<String, i64>>);

impl Passes {
    fn give(&self, now: i64) -> Option<String> {
        let pass = hex(&random::<32>().ok()?);
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, until| *until > now);
        all.insert(pass.clone(), now + LASTS_MS);
        drop(all);
        Some(pass)
    }

    fn has(&self, pass: &str, now: i64) -> bool {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.get(pass).is_some_and(|until| *until > now)
    }
}

/// Why the digits were not looked at.
fn why(not: &Value) -> ApiError {
    let until = not.get("until_ms").and_then(Value::as_i64);
    until.map_or_else(
        || ApiError::conflict("These digits were used already. Take the next ones."),
        |until| {
            let hours = (until - now_ms()).max(0) / 3_600_000 + 1;
            let why = format!("Too many digits were wrong. None are taken for {hours} h.");
            ApiError::new(ErrorKind::Forbidden, why)
                .with_hint("`cdeck fleet code open` takes them again at once.")
        },
    )
}

impl Links {
    /// Say who calls, where the call shows a pass.
    pub(super) fn knows_by_pass(&self, request: &mut Request<Incoming>) {
        let pass = request.headers_mut().remove(PASS);
        let pass = pass.and_then(|pass| pass.to_str().map(str::to_owned).ok());
        if pass.is_some_and(|pass| self.passes.has(&pass, now_ms())) {
            let here = self.kept().map(|kept| kept.book.me.is.label.clone());
            let by = format!("a terminal on {}", here.unwrap_or_default());
            request.extensions_mut().insert(By(by));
        }
    }

    /// `POST terminals/enter` `{digits}`, answered with `{pass}`.
    pub(super) async fn lets_a_window_in(
        self: &Arc<Self>,
        router: &Arc<Router>,
        request: Request<Incoming>,
    ) -> Response<Body> {
        match json_body(request).await {
            Ok(body) => said(self.gives_a_pass(router, &body).await),
            Err(refused) => refused,
        }
    }

    /// The pass for the digits in `body`, if they are right. The machine that leads counts the tries,
    /// those of browsers with them.
    async fn gives_a_pass(self: &Arc<Self>, router: &Arc<Router>, body: &Value) -> Reply {
        let code = self.code().ok_or_else(|| {
            ApiError::conflict("This fleet has no key for the six digits yet.")
                .with_hint("`cdeck fleet code` makes one.")
        })?;
        let digits = body.get("digits").and_then(Value::as_str);
        let digits = digits.map(str::trim).unwrap_or_default();
        let near = code.near(now_ms(), digits);
        let (Ok(step) | Err(step)) = near;
        self.is_counted(router, Counts::Tries { step }).await?;
        near.map_err(|_| ApiError::new(ErrorKind::Forbidden, "Those are not the digits of now."))?;
        self.is_counted(router, Counts::Uses { step }).await?;
        let pass = self.passes.give(now_ms());
        let pass = pass.ok_or_else(|| ApiError::internal("this system gives no random numbers"))?;
        Ok(json!({ "pass": pass }))
    }

    async fn is_counted(
        self: &Arc<Self>,
        router: &Arc<Router>,
        counts: Counts,
    ) -> Result<(), ApiError> {
        let answer = self.counted(router, counts).await?;
        let is_ok = super::enter::is_ok(&answer);
        is_ok.then_some(()).ok_or_else(|| why(&answer))
    }
}
