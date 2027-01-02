//! A browser that was never here shows that its person has the six digits. Neither side says them: the
//! relay, or whoever poses as one of the two, learns nothing and has one guess for each time they are typed.
//! The machine that leads counts the tries for the whole fleet and writes down who came in.

use std::sync::Arc;

use http::{Request, Response};
use hyper::body::Incoming;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Links;
use super::page::Visit;
use crate::afar::cpace::{Given, Proof, Share};
use crate::afar::noise::public_of;
use crate::fleet::browsers::Browser;
use crate::fleet::code::{Code, Not};
use crate::fleet::entries::{Entries, Key, Kind};
use crate::model::api::{ApiError, Reply};
use crate::model::cipher::is_same;
use crate::model::paths::{hex, unhex};
use crate::model::time::now_ms;
use crate::router::server::{Body, Router, json_body, said};

/// The longest name that a browser may give itself.
const NAME: usize = 60;
/// Where the machine that leads is asked.
pub(super) const ENTERS: &str = "enters";

/// What a browser on its line has shown so far.
#[derive(Default)]
pub(super) struct Begun(Option<Shown>);

struct Shown {
    wish: Wish,
    proof: Proof,
}

/// Which digits it has, and what it is.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Wish {
    step: u64,
    called: String,
    /// On a computer that is not its person's.
    #[serde(default)]
    foreign: bool,
}

/// What the machine that leads is asked about the digits of one step.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "do")]
pub(super) enum Counts {
    /// They are about to be tried.
    Tries { step: u64 },
    /// They were right, and opened a terminal.
    Uses { step: u64 },
    /// They were right: let the browser with this key in.
    LetsIn { key: String, wish: Wish },
}

/// How it went, as the page shows it: `{"is": "in"}`, `"wrong"`, `"late"`, `"closed"`, `"none"`.
fn went(is: &str) -> Value {
    json!({ "is": is })
}

fn not(why: Not) -> Value {
    match why {
        Not::Now => went("late"),
        Not::Closed(until) => json!({ "is": "closed", "until_ms": until }),
    }
}

pub(super) fn is_ok(said: &Value) -> bool {
    said.get("is") == Some(&json!("ok"))
}

/// What a browser calls itself, as others can be shown it.
fn name_of(called: &str) -> String {
    let shown = called.chars().filter(|c| !c.is_control()).take(NAME);
    let name = shown.collect::<String>().trim().to_owned();
    if name.is_empty() {
        "a browser".to_owned()
    } else {
        name
    }
}

impl Counts {
    /// What is written down for it.
    fn changes(self, code: &Code, now: i64) -> Result<Vec<(Key, Option<Value>)>, Not> {
        let (code, browser) = match self {
            Self::Tries { step } => (code.tried(step, now)?, None),
            Self::Uses { step } => (code.used(step, now)?, None),
            Self::LetsIn { key, wish } => {
                let browser = Browser::new(name_of(&wish.called), wish.foreign, now);
                (code.used(wish.step, now)?, Some((key, browser)))
            }
        };
        let browser = browser.map(|(key, is)| (Kind::Browser.of(key), Some(json!(is))));
        let code = (Kind::Code.alone(), Some(json!(code)));
        Ok([code].into_iter().chain(browser).collect())
    }
}

impl Links {
    /// Whether new browsers can be let in.
    pub(super) fn has_code(&self) -> bool {
        self.code().is_some()
    }

    pub(super) fn code(&self) -> Option<Code> {
        self.kept()?.held.entries.get(&Kind::Code.alone())
    }

    /// `POST browsers/enter`: first `{step, share, called, foreign}`, answered with this side's share;
    /// then `{proof}`, answered with this side's and with what the browser has to know from now on.
    pub(super) async fn enters(
        self: &Arc<Self>,
        router: &Arc<Router>,
        visit: &Visit,
        request: Request<Incoming>,
    ) -> Response<Body> {
        let body = match json_body(request).await {
            Ok(body) => body,
            Err(refused) => return refused,
        };
        let bytes = |of: &str| unhex(body.get(of)?.as_str()?);
        let share = bytes("share").and_then(|share| <[u8; 32]>::try_from(share).ok());
        let wish = serde_json::from_value::<Wish>(body.clone()).ok();
        said(match (share.zip(wish), bytes("proof")) {
            (Some((share, wish)), _) => self.hears_a_share(router, visit, &share, wish).await,
            (None, Some(proof)) => self.hears_a_proof(router, visit, &proof).await,
            (None, None) => Err(ApiError::invalid("Neither a share nor a proof.")),
        })
    }

    async fn hears_a_share(
        self: &Arc<Self>,
        router: &Arc<Router>,
        visit: &Visit,
        first: &[u8; 32],
        wish: Wish,
    ) -> Reply {
        let Some(digits) = self.code().and_then(|code| code.digits(wish.step)) else {
            return Ok(went("none"));
        };
        let counted = self
            .counted(router, Counts::Tries { step: wish.step })
            .await?;
        if !is_ok(&counted) {
            return Ok(counted);
        }
        let (mine, proof) = self
            .shares(visit, &digits, wish.step, first)
            .ok_or_else(|| ApiError::invalid("That is no share."))?;
        *visit.begun() = Begun(Some(Shown { wish, proof }));
        Ok(json!({ "is": "ok", "share": hex(&mine.public) }))
    }

    /// This side's share for the digits of `step`, and what both sides have to show then. It holds on
    /// this line and for this machine alone.
    fn shares(
        &self,
        visit: &Visit,
        digits: &str,
        step: u64,
        first: &[u8; 32],
    ) -> Option<(Share, Proof)> {
        let own = self.kept()?.store.keys.line.raw().map(public_of)?;
        let about = [&own[..], &step.to_be_bytes()].concat();
        let given = Given {
            digits: digits.as_bytes(),
            about: &about,
            line: &visit.line,
        };
        let mine = given.share()?;
        let proof = given.proven_to(&mine, first)?;
        Some((mine, proof))
    }

    async fn hears_a_proof(
        self: &Arc<Self>,
        router: &Arc<Router>,
        visit: &Visit,
        theirs: &[u8],
    ) -> Reply {
        let Begun(shown) = std::mem::take(&mut *visit.begun());
        let Some(Shown { wish, proof }) = shown else {
            return Ok(went("late"));
        };
        if !is_same(theirs, &proof.of_first) {
            return Ok(went("wrong"));
        }
        let key = visit.key.clone();
        let counted = self.counted(
            router,
            Counts::LetsIn {
                key: key.clone(),
                wish: wish.clone(),
            },
        );
        let counted = counted.await?;
        if !is_ok(&counted) {
            return Ok(counted);
        }
        // The next call comes before the news of the one that leads. It is the same entry, so it has
        // the same time: with another one it would be told as a second browser.
        let at_ms = counted.get("at_ms").and_then(Value::as_i64);
        let at_ms = at_ms.unwrap_or_else(now_ms);
        let browser = Browser::new(name_of(&wish.called), wish.foreign, at_ms);
        let entry = vec![(Kind::Browser.of(key), Some(json!(browser)))];
        self.change(router, entry)
            .await
            .map_err(ApiError::internal)?;
        Ok(json!({ "is": "in", "proof": hex(&proof.of_second), "knows": self.knows(&visit.key) }))
    }

    /// Ask the machine that leads, which may be this one.
    pub(super) async fn counted(self: &Arc<Self>, router: &Arc<Router>, counts: Counts) -> Reply {
        if self.leads() {
            return self.counts(router, counts).await;
        }
        let leader = self.leader().and_then(|one| self.find(&one)?.1);
        let leader = leader.ok_or_else(|| {
            ApiError::conflict(
                "No machine of the fleet leads at the moment. Try again in a minute.",
            )
        })?;
        leader
            .call("POST", &format!("fleet/{ENTERS}"), &json!(counts))
            .await
    }

    /// The same, asked by another machine.
    pub(super) async fn counts_for(self: &Arc<Self>, router: &Arc<Router>, body: Value) -> Reply {
        let counts = serde_json::from_value(body);
        let counts = counts.map_err(|error| ApiError::invalid(error.to_string()))?;
        if !self.leads() {
            return Err(ApiError::conflict("This machine does not lead."));
        }
        self.counts(router, counts).await
    }

    async fn counts(self: &Arc<Self>, router: &Arc<Router>, counts: Counts) -> Reply {
        // Two at once are decided one after the other: the store is changed by one at a time.
        let done = self.with_store(router, move |store| {
            let mut went_so = went("none");
            store.change(|entries: &Entries| {
                let Some(code) = entries.get::<Code>(&Kind::Code.alone()) else {
                    return Vec::new();
                };
                let now = now_ms();
                match counts.changes(&code, now) {
                    Ok(changes) => {
                        went_so = json!({ "is": "ok", "at_ms": now });
                        changes
                    }
                    Err(why) => {
                        went_so = not(why);
                        Vec::new()
                    }
                }
            })?;
            Ok(went_so)
        });
        done.await.map_err(ApiError::internal)
    }
}
