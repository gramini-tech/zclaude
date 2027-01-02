//! A session led by any program that speaks AG-UI. Its messages and answers are orders like those of
//! every other surface, and what it is told is one run, under the name that it gave. A line that
//! breaks off stops nothing: whoever comes back begins another run and is shown what there is by then.

use std::sync::Arc;

use bytes::Bytes;
use futures_util::future::join_all;
use futures_util::stream::{self, Stream, StreamExt as _};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use super::ui::Viewer;
use super::{Given, Sessions, Settled, answer_of};
use crate::agui::edits::{Edits, edits};
use crate::agui::input::{Input, background};
use crate::agui::led::{Asked, Led};
use crate::agui::screen::{STRETCH, Screen};
use crate::agui::tell::Teller;
use crate::model::api::ApiError;
use crate::model::paths::hex;
use crate::model::pool;
use crate::session::event::Author;
use crate::session::ids::{OrderId, SessionId};
use crate::session::order::{Refused, What};
use crate::session::pile::Piles;

mod parts;

/// The surface, as the session knows it.
const AT: &str = "app";

/// What a request comes to for the session.
struct Wants {
    /// Something to know, which wakes nobody.
    note: Option<Given>,
    /// The answers, then what is changed in the state, then the messages.
    orders: Vec<Given>,
    left_out: Vec<Value>,
}

fn given(id: String, what: What) -> Given {
    Given {
        id: OrderId(id),
        at: AT.to_owned(),
        what,
    }
}

/// The same thing to know is told once, however often it is sent along.
fn note(text: String) -> Given {
    let name = hex(&Sha256::digest(&text));
    given(format!("app-{name}"), What::Note { text })
}

/// What is said of the parts of a request that nothing here reads.
fn unread(input: &Input) -> impl Iterator<Item = Value> {
    let tools = "The session has tools of its own; the program's are not offered to its agent.";
    let tools = (!input.tools.is_empty()).then_some(tools);
    let props = input.forwarded_props.as_object();
    let props = props.is_some_and(|props| !props.is_empty());
    let props = props.then_some("Nothing here reads `forwardedProps`.");
    tools
        .into_iter()
        .chain(props)
        .map(|why| json!({ "why": why }))
}

impl Wants {
    /// What `input` asks of a session that `teller` has told and `screen` shows.
    fn of(
        input: &Input,
        (teller, screen): (&Teller, &Screen),
        piles: &Piles,
    ) -> Result<Self, ApiError> {
        let mut wants = Self {
            note: background(&input.context).map(note),
            left_out: unread(input).collect(),
            orders: Vec::new(),
        };
        wants.answers(input, teller)?;
        wants.edits(input, edits(&input.state, screen.state(), teller.list()));
        wants.words(input, screen, piles);
        Ok(wants)
    }

    fn answers(&mut self, input: &Input, teller: &Teller) -> Result<(), ApiError> {
        for entry in &input.resume {
            let ask = teller.ask(&entry.interrupt_id.as_str().into());
            let Some(what) = entry.order(ask) else {
                continue;
            };
            if let (What::Answer { value, .. }, Some(ask)) = (&what, ask) {
                ask.check(value).map_err(ApiError::invalid)?;
            }
            let is_told = what == What::Stop && self.orders.iter().any(|one| one.what == what);
            let id = format!("{}.{}", input.run_id, entry.interrupt_id);
            self.orders.extend((!is_told).then(|| given(id, what)));
        }
        Ok(())
    }

    fn edits(&mut self, input: &Input, edits: Edits) {
        let orders = edits.orders.into_iter();
        let orders = orders.map(|(name, what)| given(format!("{}.{name}", input.run_id), what));
        self.orders.extend(orders);
        let left_out = edits.left_out.iter();
        self.left_out
            .extend(left_out.map(|why| json!({ "state": true, "why": why })));
    }

    fn words(&mut self, input: &Input, screen: &Screen, piles: &Piles) {
        for message in input.news(|id| screen.of_item(id).is_some()) {
            let (content, left_out) = parts::blocks(message, piles);
            self.left_out.extend(left_out);
            let says = given(message.id.clone(), What::Say { content });
            let is_empty = matches!(&says.what, What::Say { content } if content.is_empty());
            self.orders.extend((!is_empty).then_some(says));
        }
    }
}

/// An order, and what became of it: `None` while the session has not got to it.
struct Became {
    id: OrderId,
    what: What,
    settled: Option<Settled>,
}

impl Became {
    /// What it stands under in the conversation.
    fn item(&self) -> Option<String> {
        match &self.what {
            What::Answer { ask, .. } => Some(ask.0.clone()),
            What::Say { .. } => Some(self.id.0.clone()),
            _ => None,
        }
    }

    /// What does not count, and why: an answer where somebody was faster, or to a question of another
    /// conversation; a change of the state that cannot be. The rest of the request counts all the same.
    fn left_out(&self) -> Option<Value> {
        let Some(Err(why)) = &self.settled else {
            return None;
        };
        match (&self.what, why) {
            (_, Refused::Answered(_) | Refused::NoAsk(_)) => {
                Some(json!({ "interruptId": self.item(), "why": why.to_string() }))
            }
            (What::List { .. } | What::Set { .. }, _) => {
                Some(json!({ "state": true, "why": why.to_string() }))
            }
            _ => None,
        }
    }
}

/// What the orders have come to, as far as the run has to know.
fn asked(input: Input, orders: Vec<Became>, left_out: Vec<Value>) -> Result<Asked, ApiError> {
    let is_said = |one: &&Became| matches!(one.what, What::Say { .. });
    let said = orders.iter().filter(is_said);
    let waits = orders.iter().filter(|one| one.settled.is_none());
    let refused = orders.iter().filter_map(Became::left_out);
    let asked = Asked {
        thread: input.thread_id,
        run: input.run_id,
        said: said.map(|one| one.id.0.clone()).collect(),
        waits: waits.filter_map(Became::item).collect(),
        left_out: left_out.into_iter().chain(refused).collect(),
    };
    let rest = orders.into_iter().filter(|one| one.left_out().is_none());
    rest.map(|one| answer_of(one.settled))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(asked)
}

/// What is left of a run to be told.
fn goes_on(led: Led, viewer: Viewer) -> Option<(Led, Viewer)> {
    (!led.is_over()).then_some((led, viewer))
}

impl Sessions {
    /// Give the session what `input` holds, and tell the run that comes of it, up to its end.
    pub async fn led(
        self: &Arc<Self>,
        id: &SessionId,
        input: Input,
    ) -> Result<impl Stream<Item = Bytes> + Send + use<>, ApiError> {
        let asked = self.heeds(id, input).await?;
        let record = self.record(id);
        let reading = record.clone();
        let (teller, screen) = pool::blocking(move || reading.screen()).await?;
        let after = teller.seq().saturating_sub(STRETCH);
        let viewer = self.viewer(record, teller)?;
        let mut led = Led::of(asked, screen, after);
        let first = viewer.sent(&led.take(Vec::new()));
        let rest = stream::unfold(goes_on(led, viewer), async |run| {
            let (mut led, viewer) = run?;
            let (told, viewer) = viewer.next().await?;
            let told = viewer.sent(&led.take(told));
            Some((told, goes_on(led, viewer)))
        });
        Ok(stream::iter([first]).chain(rest))
    }

    /// Give the session what `input` asks of it. Nothing is given where one part cannot be.
    async fn heeds(self: &Arc<Self>, id: &SessionId, input: Input) -> Result<Asked, ApiError> {
        let (record, piles) = (self.record(id), self.piles(id)?);
        let (input, wants) = pool::blocking(move || {
            let (teller, screen) = record.screen()?;
            let wants = Wants::of(&input, (&teller, &screen), &piles)?;
            Ok::<_, ApiError>((input, wants))
        })
        .await?;
        let became = self.gives(id, wants.note, wants.orders).await?;
        asked(input, became, wants.left_out)
    }

    /// Give the orders one after the other, and hear what becomes of each.
    async fn gives(
        self: &Arc<Self>,
        id: &SessionId,
        note: Option<Given>,
        orders: Vec<Given>,
    ) -> Result<Vec<Became>, ApiError> {
        let by = Author::Owner { at: AT.to_owned() };
        if let Some(note) = note {
            self.lets_know(id, by.clone(), note).await;
        }
        let all = orders.into_iter().map(|order| {
            let by = by.clone();
            async move {
                let (name, what) = (order.id.clone(), order.what.clone());
                let settled = self.order(id, by, order).await?;
                Ok(Became {
                    id: name,
                    what,
                    settled,
                })
            }
        });
        join_all(all).await.into_iter().collect()
    }
}
