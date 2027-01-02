//! The browsers of the browser deck that ring while their page is closed. The machine that leads
//! reads what is so and tells them; what each was told is in the store, for the one that leads next.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use tokio::sync::broadcast::Receiver;

use super::Links;
use crate::fleet::entries::{Key, Kind};
use crate::model::api::{ApiError, Reply};
use crate::model::p256::Signer;
use crate::model::time::now_ms;
use crate::phone::notices::Notice;
use crate::phone::push::Fault;
use crate::phone::rings::{self, Rings, Turns};
use crate::phone::{self, LONG};
use crate::router::server::Router;

impl Links {
    /// What the store has of the browser `key`, if that one is in.
    pub(super) fn rings_of(&self, key: &str) -> Option<Rings> {
        let entries = &self.kept()?.held.entries;
        entries.browser(key, now_ms())?;
        entries.get(&Kind::Push.of(key))
    }

    /// Those that ring, by their keys.
    pub(super) fn bells(&self) -> Vec<(String, Rings)> {
        let kept = self.kept();
        let all = kept.map(|kept| kept.held.entries.browsers(now_ms()));
        let bells = all.into_iter().flatten().filter_map(|(key, _)| {
            let rings = self.rings_of(&key)?;
            Some((key, rings))
        });
        bells.collect()
    }

    /// What signs the notices of the whole fleet: a browser takes them from one key alone.
    fn signer(&self) -> Option<Signer> {
        let key: String = self.kept()?.held.entries.get(&Kind::Push.alone())?;
        Signer::of(&URL_SAFE_NO_PAD.decode(key).ok()?)
    }

    /// `GET browsers/rings`: the key that a browser is to take notices from, made when one first asks.
    pub(super) async fn key_of_notices(self: &Arc<Self>, router: &Arc<Router>) -> Reply {
        let signer = match self.signer() {
            Some(signer) => signer,
            None => self.new_signer(router).await?,
        };
        Ok(json!({ "key": URL_SAFE_NO_PAD.encode(signer.public) }))
    }

    async fn new_signer(self: &Arc<Self>, router: &Arc<Router>) -> Result<Signer, ApiError> {
        let made = Signer::new().ok_or_else(|| ApiError::internal("no key could be made"))?;
        let kept = json!(URL_SAFE_NO_PAD.encode(made.0));
        self.keeps_push(router, Kind::Push.alone(), Some(kept))
            .await?;
        Ok(made.1)
    }

    async fn keeps_push(
        self: &Arc<Self>,
        router: &Arc<Router>,
        key: Key,
        is: Option<Value>,
    ) -> Result<(), ApiError> {
        let done = self.change(router, vec![(key, is)]).await;
        done.map(drop).map_err(ApiError::internal)
    }

    /// `POST browsers/rings` from the browser `me`: where it is told something and when it is to be
    /// quiet, or `{}` for nothing any more.
    pub(super) async fn is_to_ring(
        self: &Arc<Self>,
        router: &Arc<Router>,
        me: &str,
        body: Value,
    ) -> Reply {
        if body.get("endpoint").is_none() {
            self.keeps_push(router, Kind::Push.of(me), None).await?;
            return Ok(Value::Null);
        }
        let was = self.rings_of(me);
        let rings = rings::asked(body, was.as_ref())?;
        self.rings_from_now(router, me, (rings, was)).await
    }

    /// Once a first notice has reached it, where it was told nothing there before.
    pub(super) async fn rings_from_now(
        self: &Arc<Self>,
        router: &Arc<Router>,
        me: &str,
        (rings, was): (Rings, Option<Rings>),
    ) -> Reply {
        if !rings::is_reached(&rings.at, was.as_ref()) {
            let signer = self.signer();
            let signer = signer.ok_or_else(|| ApiError::conflict("No key signs the notices."))?;
            phone::greet(&router.client, &signer, &rings.at).await?;
        }
        self.keeps_push(router, Kind::Push.of(me), Some(json!(rings)))
            .await?;
        Ok(rings::said(&rings))
    }

    /// Ring for as long as this machine leads. Without a browser that rings nothing is read.
    pub(super) async fn ring_the_browsers(self: Arc<Self>, router: Arc<Router>) {
        let (mut leads, mut kept) = (self.leads.subscribe(), self.renewed.subscribe());
        let mut events = router.control.events.subscribe();
        loop {
            leads.mark_unchanged();
            kept.mark_unchanged();
            let is_leading = self.me().is_some() && self.leader() == self.me();
            let bells = if is_leading { self.bells() } else { Vec::new() };
            let is_any = !bells.is_empty();
            let next = self.round(&router, bells, now_ms()).await;
            tokio::select! {
                _ = leads.changed() => {}
                _ = kept.changed() => {}
                () = moved_if(is_any, &mut events) => {}
                () = tokio::time::sleep(next.unwrap_or(LONG)) => {}
            }
        }
    }

    /// Look once, and tell each of `bells` what is new for it. How long until something more is due.
    pub(super) async fn round(
        self: &Arc<Self>,
        router: &Arc<Router>,
        bells: Vec<(String, Rings)>,
        now: i64,
    ) -> Option<Duration> {
        let signer = self.signer().filter(|_| !bells.is_empty())?;
        let seen = phone::look(router, now)?;
        let turns = Turns::of(bells, &seen);
        let next = turns.next_ms.map(phone::wait);
        // Written down first: a machine that ends in between is silent once, and never nags.
        if !self.writes_what_is_told(router, turns.written).await {
            return next;
        }
        for (key, notice) in turns.new {
            let (links, router, signer) = (Arc::clone(self), Arc::clone(router), signer.clone());
            tokio::spawn(async move { links.rings_at(&router, &signer, &key, &notice).await });
        }
        next
    }

    async fn writes_what_is_told(
        self: &Arc<Self>,
        router: &Arc<Router>,
        written: Vec<(String, Rings)>,
    ) -> bool {
        if written.is_empty() {
            return true;
        }
        let entry = |(key, rings): (String, Rings)| (Kind::Push.of(key), Some(json!(rings)));
        let done = self.change(router, written.into_iter().map(entry).collect());
        let done = done.await;
        if let Err(why) = &done {
            tracing::warn!(%why, "what was told could not be written: nothing is told");
        }
        done.is_ok()
    }

    async fn rings_at(
        self: &Arc<Self>,
        router: &Arc<Router>,
        signer: &Signer,
        key: &str,
        notice: &Notice,
    ) {
        let Some(rings) = self.rings_of(key) else {
            return;
        };
        let went = phone::carries(&router.client, signer, &rings.at, notice).await;
        let change = match went {
            Err(Fault::Gone) => Some(None),
            went => {
                // It may have been told more since.
                let now = self.rings_of(key).unwrap_or(rings);
                let after = rings::after(&now, went.map_err(|why| why.to_string()));
                after.map(|rings| Some(json!(rings)))
            }
        };
        if let Some(is) = change
            && let Err(why) = self.keeps_push(router, Kind::Push.of(key), is).await
        {
            tracing::warn!(why = %why.message, "how a notice went could not be written");
        }
    }
}

/// Until a team changed, where that matters to anybody.
async fn moved_if(it_matters: bool, events: &mut Receiver<Value>) {
    if it_matters {
        phone::moved(events).await;
    } else {
        std::future::pending::<()>().await;
    }
}
