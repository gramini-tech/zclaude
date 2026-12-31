//! What a machine that is in no fleet with this one may ask: whether the fleet of a name is here, and
//! to be let in. Whoever asks for that is shown on every deck with six digits, until somebody says yes
//! or no, or a quarter of an hour is over.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::stream::{self, Stream};
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot};
use tonic::{Request, Response, Status, Streaming};

use super::join::unreached;
use super::keeper::PING;
use super::key::Public;
use super::{Kept, Links, share};
use crate::fleet::entries::{Entries, Kind};
use crate::fleet::knock::{Side, digits, fixed};
use crate::fleet::members::Member;
use crate::fleet::store::Sealed;
use crate::model::api::{ApiError, Reply};
use crate::model::cipher;
use crate::model::pool;
use crate::model::time::now_ms;
use crate::router::server::Router;
use crate::wire::made::gate_server::{Gate, GateServer};
use crate::wire::made::{Found, Heard, Host, Knocking, Named, Newcomer, heard, knocking};
use crate::wire::over::answered;

/// What the names of the rows begin with, one for each machine that asks.
pub(super) const KNOCK: &str = "knock/";
/// How long the other side may take for each of its two messages.
const NEXT: Duration = Duration::from_secs(10);
/// How long the leader may take to write it down.
const WRITTEN: Duration = Duration::from_secs(60);
/// So many may ask at a time, and be connected for it.
const MOST_ASKING: usize = 8;
pub(super) const MOST_AT_THE_GATE: usize = 32;
/// What a stranger may say at once.
const MOST_SAID: usize = 64 << 10;
const LABEL: usize = 64;

type Told<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

/// One machine at the gate, by the key of its line.
#[derive(Clone)]
struct Asked {
    links: Arc<Links>,
    router: Arc<Router>,
    key: Public,
}

fn heard(is: heard::Is) -> Heard {
    Heard { is: Some(is) }
}

/// A name that a stranger gave itself, fit to be shown.
fn shown(label: &str) -> String {
    let plain = label.chars().filter(|c| !c.is_control());
    plain.take(LABEL).collect()
}

/// Whether a fleet is meant by `asked`: by its name, or by its id.
fn is_named(asked: &str, name: &str, id: &str) -> bool {
    asked.eq_ignore_ascii_case(name) || asked == id
}

/// Whether a machine with the key `line` was in the fleet and was taken out.
fn was_taken_out(entries: &Entries, line: &Public) -> bool {
    let mut all = entries.all::<Member>(Kind::Member);
    all.any(|(id, member)| member.line == *line && entries.is_gone(id))
}

#[tonic::async_trait]
impl Gate for Asked {
    type KnockStream = Told<Heard>;

    async fn find(&self, asks: Request<Named>) -> Result<Response<Found>, Status> {
        let asked = asks.into_inner().fleet;
        let kept = self.links.kept();
        let found = kept.map(|kept| Found {
            host: is_named(&asked, &kept.held.head.name, &kept.held.head.fleet)
                .then(|| host_of(&kept, &[])),
            is_out: was_taken_out(&kept.held.entries, &self.key),
        });
        Ok(Response::new(found.unwrap_or_default()))
    }

    async fn knock(
        &self,
        asks: Request<Streaming<Knocking>>,
    ) -> Result<Response<Told<Heard>>, Status> {
        let (tell, told) = mpsc::channel(4);
        let (asked, asks) = (self.clone(), asks.into_inner());
        tokio::spawn(async move {
            if let Err(why) = asked.let_in(asks, &tell).await {
                // Nobody hears it who has gone.
                let _ = tell.send(Ok(heard(heard::Is::Refused(why)))).await;
            }
        });
        let told = stream::unfold(told, |mut told| async { Some((told.recv().await?, told)) });
        Ok(Response::new(Box::pin(told)))
    }
}

type Tell = mpsc::Sender<Result<Heard, Status>>;

async fn next(asks: &mut Streaming<Knocking>) -> Result<knocking::Is, String> {
    let said = tokio::time::timeout(NEXT, asks.message()).await;
    let said = said.map_err(|_| "it took too long")?;
    let said = said.map_err(|why| why.message().to_owned())?;
    said.and_then(|said| said.is)
        .ok_or_else(|| "it said nothing".to_owned())
}

async fn tells(tell: &Tell, all: impl IntoIterator<Item = heard::Is>) -> Result<(), String> {
    for is in all {
        let sent = tell.send(Ok(heard(is))).await;
        sent.map_err(|_| "it has gone".to_owned())?;
    }
    Ok(())
}

/// The machine that is asked, as the other one is told of it.
fn host_of(kept: &Kept, random: &[u8]) -> Host {
    Host {
        fleet: kept.held.head.fleet.clone(),
        name: kept.held.head.name.clone(),
        label: kept.book.me.is.label.clone(),
        random: random.to_vec().into(),
    }
}

async fn who_comes(asks: &mut Streaming<Knocking>) -> Result<Newcomer, String> {
    match next(asks).await? {
        knocking::Is::Who(newcomer) => Ok(newcomer),
        knocking::Is::Random(_) => Err("it did not say who it is".to_owned()),
    }
}

/// The random number of the other side, if it is the one that it had `fixed`.
async fn its_number(asks: &mut Streaming<Knocking>, is_fixed: &[u8]) -> Result<Bytes, String> {
    match next(asks).await? {
        knocking::Is::Random(theirs) if fixed(&theirs) == *is_fixed => Ok(theirs),
        _ => Err("it is not the number that it had fixed".to_owned()),
    }
}

impl Asked {
    async fn let_in(&self, mut asks: Streaming<Knocking>, tell: &Tell) -> Result<(), String> {
        let kept = self.links.kept_or()?;
        let newcomer = who_comes(&mut asks).await?;
        let (id, member) = self.who(&newcomer.member, &kept.held.entries)?;
        let digits = self.digits(&kept, &newcomer, &mut asks, tell).await?;
        self.is_wanted(&id, &member, &digits, tell).await?;
        self.gives(id, member, tell).await
    }

    /// Both name their random numbers, the other side the one that it had fixed before it heard
    /// this one's. The digits that are made of them.
    async fn digits(
        &self,
        kept: &Kept,
        newcomer: &Newcomer,
        asks: &mut Streaming<Knocking>,
        tell: &Tell,
    ) -> Result<String, String> {
        let random = cipher::random::<16>().map_err(|error| error.to_string())?;
        tells(tell, [heard::Is::Host(host_of(kept, &random))]).await?;
        let theirs = its_number(asks, &newcomer.fixed).await?;
        let asks = Side {
            key: &self.key,
            random: &theirs,
        };
        let asked = Side {
            key: &kept.store.keys.line,
            random: &random,
        };
        Ok(digits(&kept.held.head.fleet, asks, asked))
    }

    async fn gives(&self, id: String, member: Member, tell: &Tell) -> Result<(), String> {
        let sealed = self.links.take_in(&self.router, id, member).await?;
        let pieces = share::pieces(sealed).into_iter().map(heard::Is::Store);
        tells(tell, pieces).await
    }

    /// Who asks, if it is the one whose key is on the line.
    fn who(&self, said: &[u8], entries: &Entries) -> Result<(String, Member), String> {
        let member: Option<Member> = serde_json::from_slice(said).ok();
        let member = member.filter(|member| member.line == self.key);
        let member = member.ok_or("it cannot be read who asks")?;
        let id = member.id().ok_or("it has no key that can be sealed to")?;
        if entries.is_gone(&id) {
            return Err(
                "this machine was taken out of the fleet; `cdeck fleet leave` there gives it a new key"
                    .to_owned(),
            );
        }
        let label = shown(&member.label);
        Ok((id, Member { label, ..member }))
    }

    /// Ask on every deck, and wait for a yes.
    async fn is_wanted(
        &self,
        id: &str,
        member: &Member,
        digits: &str,
        tell: &Tell,
    ) -> Result<(), String> {
        let (_shown, answer) = self.show(id, member, digits)?;
        let answer = tokio::select! {
            answer = answer => answer.ok(),
            () = tokio::time::sleep(self.links.pace.knock) => None,
            () = tell.closed() => None,
        };
        match answer {
            Some(true) => Ok(()),
            Some(false) => Err("it was refused there".to_owned()),
            None => Err("nobody answered in time".to_owned()),
        }
    }

    fn show(
        &self,
        id: &str,
        member: &Member,
        digits: &str,
    ) -> Result<(Shown, oneshot::Receiver<bool>), String> {
        let (decide, answer) = oneshot::channel();
        {
            let mut state = self.links.state();
            if state.knocks.contains_key(id) {
                return Err("it asks already".to_owned());
            }
            if state.knocks.len() >= MOST_ASKING {
                return Err("too many machines ask at once".to_owned());
            }
            state.knocks.insert(id.to_owned(), decide);
        }
        let now = now_ms();
        let until =
            i64::try_from(self.links.pace.knock.as_millis()).map_or(i64::MAX, |ms| now + ms);
        let row = json!({
            "label": member.label, "digits": digits, "at_ms": now, "until_ms": until,
        });
        self.links.news.say(&format!("{KNOCK}{id}"), Some(&row));
        tell_decks(&self.router);
        let shown = Shown {
            links: Arc::clone(&self.links),
            router: Arc::clone(&self.router),
            id: id.to_owned(),
        };
        Ok((shown, answer))
    }
}

/// Every deck looks at the fleet anew.
pub(super) fn tell_decks(router: &Router) {
    router.control.events.emit(json!({ "kind": "fleet" }));
}

/// A question that is on every deck as long as this lives.
struct Shown {
    links: Arc<Links>,
    router: Arc<Router>,
    id: String,
}

impl Drop for Shown {
    fn drop(&mut self) {
        self.links.state().knocks.remove(&self.id);
        self.links.news.say(&format!("{KNOCK}{}", self.id), None);
        tell_decks(&self.router);
    }
}

impl Links {
    /// Answer what a machine asks that need not be known, for as long as one may knock.
    pub(super) async fn at_the_gate<S>(
        self: &Arc<Self>,
        stream: S,
        key: Public,
        router: &Arc<Router>,
    ) where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let Ok(_place) = self.gate.try_acquire() else {
            return;
        };
        let asked = Asked {
            links: Arc::clone(self),
            router: Arc::clone(router),
            key,
        };
        let gate = GateServer::new(asked).max_decoding_message_size(MOST_SAID);
        let answers = service_fn(move |request| {
            let gate = gate.clone();
            async move { Ok::<_, std::convert::Infallible>(answered(gate, request).await) }
        });
        let connection = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
            .timer(TokioTimer::new())
            .keep_alive_interval(PING)
            .max_concurrent_streams(2)
            .serve_connection(TokioIo::new(stream), answers);
        // Whoever stays longer than anybody has to is cut off.
        let ended = tokio::time::timeout(self.pace.knock + 2 * WRITTEN, connection).await;
        tracing::debug!(?ended, "a machine left the gate");
    }

    /// Write `member` down as let in by this machine. The store with it in it, once the leader made
    /// it.
    pub(super) async fn take_in(
        self: &Arc<Self>,
        router: &Arc<Router>,
        id: String,
        member: Member,
    ) -> Result<Sealed, String> {
        let kept = self.kept_or()?;
        let joined = Member {
            joined_ms: now_ms(),
            ..member
        };
        let signed = joined.let_in_by(&kept.store.keys, &kept.held.head.fleet);
        let signed = signed.and_then(|signed| serde_json::to_value(signed).ok());
        let signed = signed.ok_or("its key cannot be read")?;
        let key = Kind::Member.of(id);
        self.change(router, vec![(key.clone(), Some(signed))])
            .await?;
        let mut renewed = self.renewed.subscribe();
        let written = async {
            loop {
                renewed.mark_unchanged();
                let kept = self.kept();
                let kept = kept.filter(|kept| !kept.held.waiting.0.contains_key(&key));
                if let Some(kept) = kept {
                    return pool::blocking(move || kept.store.sealed()).await;
                }
                // Its other end is held by these links.
                let _ = renewed.changed().await;
            }
        };
        let written = tokio::time::timeout(WRITTEN, written).await;
        let written = written.map_err(|_| {
            "the machine that leads was not reached, so the store could not be written".to_owned()
        })?;
        written.map_err(|trouble| trouble.to_string())
    }

    /// Let in a machine whose key came over a way that is safe already (ssh). What it has to take.
    pub(super) async fn add(self: &Arc<Self>, router: &Arc<Router>, member: Value) -> Reply {
        let member = serde_json::from_value(member).ok();
        let member: Member =
            member.ok_or_else(|| ApiError::invalid("that is not a machine's key"))?;
        let id = member.id();
        let id = id.ok_or_else(|| ApiError::invalid("its key cannot be read"))?;
        let kept = self.kept();
        if kept.is_some_and(|kept| kept.held.entries.is_gone(&id)) {
            return Err(
                ApiError::conflict("That machine was taken out of the fleet.")
                    .with_hint("`cdeck fleet leave` there gives it a new key."),
            );
        }
        let sealed = self.take_in(router, id, member).await;
        let sealed = sealed.map_err(unreached)?;
        let line = self.kept().map(|kept| kept.store.keys.line.clone());
        Ok(share::as_text(&sealed, line.as_ref()))
    }

    /// Answer the machine `id` that knocks here. `false`: none does.
    pub(super) fn decide(&self, id: &str, yes: bool) -> bool {
        let asked = self.state().knocks.remove(id);
        asked.is_some_and(|asked| asked.send(yes).is_ok())
    }

    /// The machines that knock anywhere, each with the machine that it knocks at.
    pub(super) fn knocking(&self) -> Vec<Value> {
        let at = self.known().into_iter().map(|(machine, _)| machine);
        let rows = at.flat_map(|at| {
            let rows = self.news.all(&at, KNOCK).into_iter();
            rows.map(move |(id, row)| {
                let of = |name| row.get(name).cloned().unwrap_or_default();
                json!({
                    "id": id, "at": at, "label": of("label"), "digits": of("digits"),
                    "at_ms": of("at_ms"), "until_ms": of("until_ms"),
                })
            })
        });
        rows.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_stranger_calls_itself_is_shown_in_one_short_line() {
        assert_eq!(shown("lab\n\u{1b}[2J"), "lab[2J");
        assert_eq!(shown(&"x".repeat(500)).len(), LABEL);
        assert!(is_named("Home", "home", "0a") && is_named("0a", "home", "0a"));
        assert!(!is_named("hom", "home", "0a") && !is_named("", "home", "0a"));
    }
}
