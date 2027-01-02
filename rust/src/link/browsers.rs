//! The browsers that were let in, and the key that lets others in, as the surfaces ask about them.

use std::sync::Arc;

use http::{Method, Request, Response};
use hyper::body::Incoming;
use qrcode::QrCode;
use qrcode::render::svg;
use qrcode::render::unicode::Dense1x2;
use serde_json::{Value, json};

use super::Links;
use super::calls::text;
use super::own::IS;
use super::page::By;
use crate::afar::noise::public_of;
use crate::fleet::code::Code;
use crate::fleet::entries::Kind;
use crate::model::api::{ApiError, Reply};
use crate::model::paths::hex;
use crate::model::time::now_ms;
use crate::phone::rings;
use crate::router::server::{Body, Router, json_body, said};

impl Links {
    /// `GET browsers`, `GET browsers/me`, `GET` and `POST browsers/rings`, `POST browsers/open`, `POST browsers/remove` `{browser}`.
    /// `rest` is what follows `browsers`.
    pub(super) async fn about_browsers(
        self: &Arc<Self>,
        router: &Arc<Router>,
        rest: &str,
        request: Request<Incoming>,
    ) -> Response<Body> {
        let me = request.extensions().get::<By>().map(|By(key)| key.clone());
        let method = request.method().clone();
        let body = match json_body(request).await {
            Ok(body) => body,
            Err(refused) => return refused,
        };
        said(match (&method, rest, me) {
            (&Method::GET, "", me) => Ok(self.browsers(me.as_deref())),
            (&Method::GET, "me", Some(me)) => Ok(self.knows(&me)),
            (&Method::GET, "rings", Some(_)) => self.key_of_notices(router).await,
            (&Method::POST, "rings", Some(me)) => self.is_to_ring(router, &me, body).await,
            (&Method::POST, "open", _) => self.opens_to_new_ones(router).await,
            (&Method::POST, "remove", _) => self.puts_out(router, text(&body, "browser")).await,
            _ => Err(ApiError::not_found("no such endpoint")),
        })
    }

    pub(super) fn browsers(&self, me: Option<&str>) -> Value {
        let now = now_ms();
        let kept = self.kept();
        let entries = kept.as_ref().map(|kept| &kept.held.entries);
        let all = entries.map(|entries| entries.browsers(now));
        let rows = all.unwrap_or_default().into_iter().map(|(key, browser)| {
            json!({
                "id": key, "called": browser.called, "since_ms": browser.since_ms,
                "seen_ms": browser.seen_ms, "until_ms": browser.until_ms, "me": me == Some(&key),
                "rings": self.rings_of(&key).as_ref().map(rings::said),
            })
        });
        let code = self.code();
        json!({
            "browsers": rows.collect::<Vec<_>>(),
            "has_code": code.is_some(),
            "closed_until_ms": code.and_then(|code| code.closed_until(now)),
        })
    }

    /// What the browser `me` keeps, so that it opens a line to a machine of the fleet and to nobody else.
    pub(super) fn knows(&self, me: &str) -> Value {
        let Some(kept) = self.kept() else {
            return Value::Null;
        };
        let machines = kept
            .held
            .entries
            .members()
            .into_iter()
            .filter_map(|(id, member)| {
                let key = member.line.raw().map(public_of)?;
                let is = self.news.one(&id, IS).unwrap_or_default();
                let is_always_on = is.get("always_on") == Some(&Value::Bool(true));
                Some(json!({
                    "id": id, "label": member.label, "key": hex(&key), "always_on": is_always_on,
                    "port": member.port,
                }))
            });
        let head = &kept.held.head;
        json!({
            "me": me,
            "fleet": { "id": head.fleet, "name": head.name },
            "machines": machines.collect::<Vec<_>>(),
        })
    }

    async fn puts_out(self: &Arc<Self>, router: &Arc<Router>, key: Option<&str>) -> Reply {
        let browser = key.and_then(|key| {
            let kept = self.kept()?;
            let browser = kept.held.entries.browser(key, now_ms())?;
            Some((key, browser))
        });
        let (key, browser) =
            browser.ok_or_else(|| ApiError::not_found("There is no such browser."))?;
        let gone = vec![(Kind::Browser.of(key), None), (Kind::Push.of(key), None)];
        let done = self.change(router, gone).await;
        done.map_err(ApiError::internal)?;
        self.signs_browsers_out().await;
        Ok(json!({ "removed": browser.called }))
    }

    async fn opens_to_new_ones(self: &Arc<Self>, router: &Arc<Router>) -> Reply {
        let code = self
            .code()
            .ok_or_else(|| ApiError::conflict("There is no key for codes yet."))?;
        self.holds_the_code(router, &code.opened()).await
    }

    async fn holds_the_code(self: &Arc<Self>, router: &Arc<Router>, code: &Code) -> Reply {
        let done = self.change(router, vec![(Kind::Code.alone(), Some(json!(code)))]);
        done.await.map_err(ApiError::internal)?;
        Ok(json!({}))
    }

    /// `POST fleet/code`: `{}` makes a new key, which counts once `{key, code}` has shown that the
    /// authenticator has it.
    pub(super) async fn about_the_code(
        self: &Arc<Self>,
        router: &Arc<Router>,
        body: &Value,
    ) -> Reply {
        let kept = self.kept_or().map_err(ApiError::conflict)?;
        let Some((key, typed)) = text(body, "key").zip(text(body, "code")) else {
            let code = Code::fresh().ok_or_else(|| ApiError::internal("no random numbers"))?;
            let link = code.link(&kept.held.head.name);
            let picture =
                QrCode::new(&link).map_err(|error| ApiError::internal(error.to_string()))?;
            return Ok(json!({
                "key": code.key(), "link": link,
                "svg": picture.render::<svg::Color<'_>>().build(),
                "text": picture.render::<Dense1x2>().build(),
            }));
        };
        let code = Code::of(key);
        let typed: String = typed.chars().filter(|c| !c.is_whitespace()).collect();
        if !code.is_shown_at(now_ms(), &typed) {
            return Err(ApiError::invalid("Those are not the digits of now.")
                .with_hint("Type the six that the authenticator shows, before they change."));
        }
        self.holds_the_code(router, &code).await
    }
}
